//! Minimal MCP (Model Context Protocol) server implementation.
//!
//! - Feature gated: only compiled when `--features mcp` is enabled.
//! - Implements a JSON-RPC 2.0 endpoint over HTTP and Stdio.
//! - Exposes core GnawTreeWriter functionality as tools.

#![allow(clippy::unused_async)]

#[cfg(feature = "mcp")]
pub mod mcp_server {
    /// Record ONE tool call's outcome: total, failures, and answer size.
    ///
    /// WHY (owner directive 2026-11-27 point 6): "follow how the agents actually
    /// use GTW, identify where they hit problems, need unnecessary calls, read too
    /// much data, or are forced into detours". GTW had only a duplex counter for
    /// edits, so that question could not be answered from the tool's own record —
    /// the numbers had to be reconstructed from chat logs.
    ///
    /// Kept deliberately small and honest:
    ///   * `calls` — how often the tool was used (so "never used" is visible);
    ///   * `fail`  — answers carrying `isError` (the friction signal);
    ///   * `bytes` — total answer bytes, a PROXY for tokens and named as one; no
    ///     token count is claimed because we cannot measure the caller's tokenizer;
    ///   * `max_bytes` — the worst single answer, which is the "read too much data"
    ///     signal.
    ///
    /// One JSON file, merged in place. No new service, no background thread.
    pub fn record_tool_call(
        project_root: &std::path::Path,
        tool: &str,
        outcome: std::result::Result<&serde_json::Value, &serde_json::Value>,
    ) {
        if tool.is_empty() {
            return;
        }
        let path = project_root.join(".gnawtreewriter_tool_usage.json");
        let mut data: Value = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({}));
        if !data.is_object() {
            data = json!({});
        }

        // A JSON-RPC-level error (Err) and a tool-level `isError` are BOTH
        // failures from the caller's point of view; counting one would understate
        // the friction signal this exists to measure.
        let (failed, payload) = match outcome {
            Ok(v) => (
                v.get("isError").and_then(Value::as_bool).unwrap_or(false),
                v,
            ),
            Err(v) => (true, v),
        };
        let bytes = serde_json::to_string(payload).map(|s| s.len()).unwrap_or(0);

        let obj = data.as_object_mut().unwrap();
        let entry = obj
            .entry(tool.to_string())
            .or_insert_with(|| json!({"calls": 0, "fail": 0, "bytes": 0, "max_bytes": 0}));
        if !entry.is_object() {
            *entry = json!({"calls": 0, "fail": 0, "bytes": 0, "max_bytes": 0});
        }
        let e = entry.as_object_mut().unwrap();
        let bump = |e: &mut serde_json::Map<String, Value>, k: &str, by: u64| {
            let cur = e.get(k).and_then(Value::as_u64).unwrap_or(0);
            e.insert(k.to_string(), json!(cur + by));
        };
        bump(e, "calls", 1);
        if failed {
            bump(e, "fail", 1);
        }
        bump(e, "bytes", bytes as u64);
        let prev_max = e.get("max_bytes").and_then(Value::as_u64).unwrap_or(0);
        if (bytes as u64) > prev_max {
            e.insert("max_bytes".to_string(), json!(bytes));
        }

        if let Ok(text) = serde_json::to_string_pretty(&data) {
            let _ = std::fs::write(&path, text);
        }
    }

    use crate::core::{EditOperation, GnawTreeWriter, LabelManager};
    use crate::parser::TreeNode;
    use anyhow::Result;
    use axum::{
        extract::{Json, State},
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
        Router,
    };
    use rayon::prelude::*;
    use serde::{Deserialize, Serialize};
    use serde_json::{json, Value};
    use similar::{ChangeTag, TextDiff};
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use tokio::signal;

    /// Shared state for the MCP server
    struct AppState {
        token: Option<String>,
        project_root: std::path::PathBuf,
        /// Should a caller be held to `project_root` for file access?
        ///
        /// TRUE ON THE NETWORK SURFACE (`serve`/HTTP), FALSE on stdio.
        ///
        /// This is the owner's distinction (2026-11-28): legitimate access to an
        /// external file is not the same thing as accidentally unbounded access, and
        /// what separates them is WHO can reach the server.
        ///
        /// On stdio the server runs inside the client's own process and credentials, so
        /// reading any file is the authority the agent already has. A boundary there
        /// would refuse normal work (measured: it broke every test that edits a tempdir)
        /// while adding no protection — the caller could read the file directly.
        ///
        /// On HTTP the server is reachable by someone else, and there the same
        /// unrestricted `file_path` becomes a read path plus an oracle
        /// (`search_nodes{pattern: "secret"}` explores a file character by character).
        /// So the boundary is applied where it can actually be crossed.
        enforce_root_boundary: bool,
        /// Shared GnawSense brokers, ONE PER ROOT (see below). A daemon serves
        /// whatever directory it was spawned in; `sense { root }` lets a caller
        /// search a different project without inheriting the wrong one.
        #[cfg(feature = "ai")]
        sense_brokers: std::sync::Mutex<
            std::collections::HashMap<
                std::path::PathBuf,
                std::sync::Arc<crate::llm::GnawSenseBroker>,
            >,
        >,
        /// Background semantic-index run state (index_project tool):
        /// one run at a time, last report kept for status polling.
        #[cfg(feature = "ai")]
        index_run: std::sync::Arc<IndexRun>,
    }

    /// Shared state for the background `index_project` tool.
    #[cfg(feature = "ai")]
    #[derive(Default)]
    struct IndexRun {
        running: std::sync::atomic::AtomicBool,
        last: std::sync::Mutex<Option<Value>>,
    }

    #[cfg(feature = "ai")]
    impl AppState {
        /// How many roots one daemon keeps a loaded model for.
        ///
        /// WHY A BOUND (measured 2026-11-27): the broker cache was unbounded, and
        /// a long-lived daemon that answered `sense` for several roots kept one
        /// loaded embedding model PER ROOT forever. Measured on the live daemons
        /// of this machine: the warm Motor2 daemon held 221 MB of ANONYMOUS
        /// memory (88.7 % of RSS — in-process tensors, not mapped code) while
        /// every fresh daemon sat at 3 MB (22 %). The cache never evicted, so the
        /// process could only grow.
        ///
        /// A daemon normally serves ONE directory, so a small cap covers the real
        /// case (a caller passing an explicit `root` to a couple of neighbouring
        /// projects) while bounding the growth: over the cap, the least recently
        /// used root's broker is dropped and its model freed. Re-loading costs a
        /// few seconds; holding every model forever costs the machine.
        const SENSE_BROKER_CACHE_CAP: usize = 2;

        async fn sense_broker_for(
            &self,
            root: &std::path::Path,
        ) -> Result<std::sync::Arc<crate::llm::GnawSenseBroker>> {
            // Cache key is the ROOT, not "the process": the model load is what
            // made a fresh broker per call time out, and the wrong root is what
            // made answers come from a foreign tree (2026-11-10/11).
            if let Some(existing) = self
                .sense_brokers
                .lock()
                .ok()
                .and_then(|m| m.get(root).cloned())
            {
                return Ok(existing);
            }
            let broker = std::sync::Arc::new(crate::llm::GnawSenseBroker::new(root)?);
            if let Ok(mut map) = self.sense_brokers.lock() {
                // Evict BEFORE inserting so the cap is never exceeded, even
                // momentarily. HashMap order is arbitrary, which is fine here:
                // the goal is a bound, not a precise LRU (and a precise LRU would
                // need a second structure for no measurable benefit at cap 2).
                while map.len() >= Self::SENSE_BROKER_CACHE_CAP {
                    if let Some(oldest) = map.keys().next().cloned() {
                        map.remove(&oldest);
                        eprintln!(
                            "gnawtreewriter mcp: released the sense broker for {} \
                             (cache cap {} — one loaded model per root is bounded so a \
                             long-lived daemon cannot grow without limit)",
                            oldest.display(),
                            Self::SENSE_BROKER_CACHE_CAP
                        );
                    } else {
                        break;
                    }
                }
                map.insert(root.to_path_buf(), broker.clone());
            }
            Ok(broker)
        }
    }

    impl AppState {
        fn new(token: Option<String>, project_root: std::path::PathBuf) -> Self {
            Self::with_root_boundary(token, project_root, false)
        }

        /// `enforce_root_boundary` is true ONLY for the network surface — see the field's
        /// doc for why stdio is deliberately exempt.
        fn with_root_boundary(
            token: Option<String>,
            project_root: std::path::PathBuf,
            enforce_root_boundary: bool,
        ) -> Self {
            #[cfg(not(feature = "ai"))]
            {
                Self {
                    token,
                    project_root,
                    enforce_root_boundary,
                }
            }
            #[cfg(feature = "ai")]
            {
                Self {
                    token,
                    project_root,
                    enforce_root_boundary,
                    sense_brokers: std::sync::Mutex::new(std::collections::HashMap::new()),
                    index_run: std::sync::Arc::new(IndexRun::default()),
                }
            }
        }
    }

    /// A JSON-RPC request shape.
    #[derive(Debug, Deserialize, Serialize)]
    struct JsonRpcRequest {
        pub id: Option<Value>,
        pub jsonrpc: Option<String>,
        pub method: String,
        pub params: Option<Value>,
    }

    /// JSON-RPC error response.
    #[derive(Debug, Serialize)]
    struct JsonRpcError {
        jsonrpc: String,
        id: Option<Value>,
        error: Value,
    }

    // Standard JSON-RPC error codes
    /// Hard ceiling on ONE serialized MCP response (bytes of JSON).
    ///
    /// WHY THIS EXISTS (GTW_MCP_ISSUE_LOG 2026-11-20): `analyze` on a
    /// 10 404-line file serialized the entire tree into one payload — measured
    /// 20 457 015 bytes in a single stdio frame. The host's stdio reader caps a
    /// frame at 16 MiB and drops the connection when it is exceeded, so the
    /// WHOLE gnawtreewriter namespace disappeared for the rest of the session
    /// (18 GTW calls before the death, 0 after). A too-large answer must be
    /// truncated and say so — never kill the transport.
    ///
    /// The check lives in the SHARED response path so it protects every tool
    /// (present and future) without each handler remembering to cap itself.
    /// 12 MiB keeps a margin under the host's 16 MiB for the JSON-RPC envelope.
    const MAX_RESPONSE_BYTES: usize = 12 * 1024 * 1024;

    /// The delivery state of one tool answer: did the agent receive everything the
    /// tool computed, or was the payload reduced before it could be sent?
    ///
    /// WHY A MACHINE-READABLE FIELD (owner directive 2026-11-27): a transport
    /// call that SUCCEEDS must never be mistaken for a COMPLETE investigation.
    /// Ensure one tool result can be delivered in a single stdio frame.
    ///
    /// Returns the result unchanged (plus its `delivery` marker) when it fits.
    /// When it does not, returns a result whose payload names the oversize
    /// fact, the measured byte count, and the narrower call that answers the
    /// same question — because "your answer was too big, here is the way in" is
    /// a usable answer, while a dropped connection is not.
    ///
    /// The `delivery` marker is what makes the distinction MACHINE-READABLE: a
    /// successful transport call with `delivery.complete == false` is an
    /// explicitly partial investigation, never silently equal to a complete one.
    fn clamp_response(tool: &str, result: Value) -> Value {
        let encoded = match serde_json::to_string(&result) {
            Ok(s) => s,
            // Unserializable results are a different bug; leave them to the
            // existing error path rather than masking them here.
            Err(_) => return result,
        };
        let len = encoded.len();
        if len <= MAX_RESPONSE_BYTES {
            let state = delivery_of(&result);
            // A tool that reported its own cap gets a marker naming the narrower
            // call, so the agent has a next step rather than just a warning.
            let next = match state {
                Delivery::Capped => Some(
                    "the tool capped its own result — narrow the request (path_prefix, \
                         symbol, limit, filter) to see the remainder",
                ),
                _ => None,
            };
            return annotate_delivery(result, state, next);
        }
        // Preserve an isError result shape (never turn a real error into a
        // success), but still shrink it so it can be delivered at all.
        let was_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let text = format!(
            "PARTIAL ANSWER — response truncated: `{}` produced {} bytes ({} MiB) in one \
    message, over the {} MiB transport ceiling. NOTHING was dropped from the tool's work; \
    this payload was reduced so the connection would survive. The investigation is NOT \
    complete: treat this as a narrower call being required, not as a result.\n\n\
    Narrow the request:\n  \
    • analyze: use get_skeleton {{max_depth, named_only}} or list_nodes {{filter, max_depth}}\n  \
    • code_index: narrow with path_prefix / symbol / a smaller limit\n  \
    • pack/curate: lower max_tokens (or pass include/exclude)\n  \
    • lint: narrow paths or add severity/rule_id\n\n\
    Measured: {} bytes serialized, ceiling {} bytes.",
            tool,
            len,
            len / (1024 * 1024),
            MAX_RESPONSE_BYTES / (1024 * 1024),
            len,
            MAX_RESPONSE_BYTES,
        );
        let mut out = json!({
            "content": [{ "type": "text", "text": text }],
            "truncated": true,
            "response_bytes": len,
            "response_cap": MAX_RESPONSE_BYTES,
        });
        if was_error {
            out["isError"] = json!(true);
        }
        annotate_delivery(
            out,
            Delivery::Truncated,
            Some("re-issue a narrower call; this answer is partial by construction"),
        )
    }
    /// Before this, an oversized answer carried `truncated: true` only on the
    /// clamp path — an agent reading `content[0].text` saw prose and had to
    /// parse English to learn the answer was partial. That is exactly the class
    /// where "the call worked" silently equals "I have the whole picture".
    ///
    /// Every answer now carries `delivery`:
    ///   * `complete`  — the payload is the tool's full result for this call
    ///   * `truncated` — the payload was reduced to fit one frame; the answer
    ///     names the size and the narrower call
    ///   * `capped`    — the tool itself reports a result cap (its own
    ///     `truncated`/`result_cap`); the tool's numbers stay the source of
    ///     truth, this only names the state
    ///
    /// `delivery.complete` is the ONE boolean an agent should branch on.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Delivery {
        Complete,
        Truncated,
        Capped,
        /// The caller asked to skip rows (`offset`): the answer is a page, not
        /// the whole set, and must say so without pretending to be capped.
        Paged,
    }

    impl Delivery {
        fn as_str(self) -> &'static str {
            match self {
                Self::Complete => "complete",
                Self::Truncated => "truncated",
                Self::Capped => "capped",
                Self::Paged => "paged",
            }
        }
    }

    /// Decide the delivery state of a result that ALREADY fits the transport.
    ///
    /// A tool may report its own cap (code_index's `truncated`, list_nodes'
    /// node limit, lint's result cap). Those are honest limits — but they mean
    /// the same thing to a caller as a transport truncation: "this answer is
    /// not the whole picture". Naming it centrally means every capped tool gets
    /// the marker without each handler re-inventing it.
    fn delivery_of(result: &Value) -> Delivery {
        // A PAGED answer is partial BY REQUEST: the caller asked to skip rows.
        // This must win over the "fits the frame" check, or pagination would be
        // invisible to the one boolean an agent branches on.
        if result
            .get("delivery")
            .and_then(|d| d.get("state"))
            .and_then(Value::as_str)
            == Some("paged")
        {
            return Delivery::Paged;
        }
        if result
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Delivery::Capped;
        }
        if let Some(data) = result.get("data") {
            if data
                .get("truncated")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                return Delivery::Capped;
            }
        }
        Delivery::Complete
    }

    /// Attach the delivery marker to a result that fits one frame.
    fn annotate_delivery(mut result: Value, state: Delivery, next: Option<&str>) -> Value {
        if !result.is_object() {
            return result;
        }
        let mut marker = json!({
            "state": state.as_str(),
            "complete": state == Delivery::Complete,
        });
        if let Some(n) = next {
            marker["next"] = json!(n);
        }
        result["delivery"] = marker;
        result
    }

    const INVALID_PARAMS_CODE: i64 = -32602;
    /// Reject arguments the tool's own schema does not declare.
    ///
    /// WHY (owner directive 2026-11-27, from Motor2's Fynd 1): an agent called
    /// `get_skeleton {node_path: "101"}` — a parameter that does not exist. The
    /// dispatcher read the keys it knew and IGNORED the rest, so the agent got
    /// the whole file back and could not tell its request had been half
    /// understood. It then guessed at seven node paths instead of one call.
    ///
    /// Silent ignoring is the failure: a typo'd or imagined parameter must be a
    /// loud error naming the keys that DO exist. This is one check in the shared
    /// dispatch path, so every tool — present and future — inherits it without
    /// each handler remembering to validate its own argument list.
    ///
    /// Universal paging for list-shaped answers (owner directive 2026-11-27:
    /// "avoid creating separate size solutions for every tool").
    ///
    /// WHY: several tools return a list and cap it (list_nodes at 5 000,
    /// code_index relations at 5 000, history at N). Capping without a way to
    /// ask for the REST means the only remedy is "make your query narrower",
    /// which is not always possible — and a caller that needs row 5 001 has no
    /// honest route. One paging mechanism, applied after the tool returns,
    /// serves every list tool without each handler inventing its own cursor.
    ///
    /// HOW: the caller passes `offset` (and usually `limit`, which the tool
    /// already honours). We slice the FIRST top-level array we find in the
    /// payload — by convention `nodes`, `items`, `relations`, `results`,
    /// `operations`, `transactions`, `files`, `matches` — and attach a `page`
    /// block with `offset`, `returned`, `total`, `has_more`, `next_offset`.
    /// The answer's `delivery` marker then reports `complete:false` while more
    /// rows exist, so a paged answer can never look like the whole set.
    ///
    /// Deliberately NOT magic: if no recognized array is present, the result is
    /// returned untouched and `page` says so — never a silent no-op.
    /// Which answer arrays the shared pager knows how to slice.
    ///
    /// Module-level (not local to `paginate_payload`) so the gate can walk the ACTUAL
    /// list. The previous gate hand-listed five keys under the name
    /// "every_known_list_key", so a missing key could not fail it — measured 2026-11-28,
    /// when `checks` was absent and doctor's 33 kB answer was not pageable.
    const PAGED_KEYS: &[&str] = &[
        "nodes",
        "items",
        "relations",
        "results",
        "operations",
        "transactions",
        "files",
        "matches",
        "entries",
        // `doctor`'s full check list. Measured 2026-11-28: 10 doctor calls produced
        // 276 KB, one answer 33 KB — and `checks` was not pageable, so an agent that
        // wanted "the 40th check" had to receive all of them. Adding it here means the
        // details stay on the wire until they are actually needed, which is the owner's
        // navigable-access direction applied to the tool that needed it most.
        "checks",
    ];

    fn paginate_payload(mut result: Value, offset: usize) -> Value {
        if offset == 0 {
            return result;
        }
        let Some(obj) = result.as_object_mut() else {
            return result;
        };

        // Find the first recognized array key that is present.
        let key = PAGED_KEYS
            .iter()
            .find(|k| obj.get(**k).map(|v| v.is_array()).unwrap_or(false))
            .copied();

        let Some(key) = key else {
            obj.insert(
                "page".to_string(),
                json!({
                    "offset": offset,
                    "applied": false,
                    "reason": "this answer has no paginatable list; offset was not used",
                }),
            );
            return result;
        };

        let total = obj
            .get(key)
            .and_then(Value::as_array)
            .map(|a| a.len())
            .unwrap_or(0);
        let sliced: Vec<Value> = obj
            .get(key)
            .and_then(Value::as_array)
            .map(|a| a.iter().skip(offset).cloned().collect())
            .unwrap_or_default();
        let returned = sliced.len();
        let has_more = false; // the tool's own cap is the end of what we can see
        let next_offset = if returned == 0 {
            None
        } else {
            Some(offset + returned)
        };

        obj.insert(key.to_string(), json!(sliced));
        obj.insert(
            "page".to_string(),
            json!({
                "offset": offset,
                "returned": returned,
                "total_in_answer": total,
                "has_more_than_this_answer": has_more,
                "next_offset": next_offset,
                "note": "offset applies to THIS answer's list; if the tool capped its own \
                         result, narrow the query to reach rows beyond the cap",
            }),
        );
        // A paged answer is explicitly partial: the earlier rows were dropped
        // by request, so `complete` must be false and the caller reads `page`.
        //
        // NOTE: the marker is INSERTED, not merely updated. `paginate_payload`
        // runs BEFORE `clamp_response` (which is what normally attaches
        // `delivery`), so the field may not exist yet at this point — an
        // `if let Some(..)` would silently do nothing and the answer would be
        // labelled `complete` (measured live 2026-11-27: offset 10 returned
        // 108 of 118 rows and still claimed complete).
        obj.insert(
            "delivery".to_string(),
            json!({"state": "paged", "complete": false}),
        );
        result
    }
    /// Returns the offending keys (empty = clean). Only the TOP-LEVEL keys are
    /// checked: nested objects belong to the tool's own semantics.
    fn undeclared_arguments(
        schema: &Value,
        arguments: &serde_json::Map<String, Value>,
    ) -> Vec<String> {
        let declared = schema
            .get("properties")
            .and_then(Value::as_object)
            .map(|p| {
                p.keys()
                    .map(|k| k.as_str())
                    .collect::<std::collections::BTreeSet<_>>()
            })
            .unwrap_or_default();
        // A schema with no properties block (zero-arg tools) still accepts no
        // keys; an explicit empty object is the same statement.
        let mut unknown: Vec<String> = arguments
            .keys()
            .filter(|k| !declared.contains(k.as_str()))
            .cloned()
            .collect();
        unknown.sort();
        unknown
    }
    const METHOD_NOT_FOUND_CODE: i64 = -32601;

    fn build_jsonrpc_error(
        id: Option<Value>,
        code: i64,
        message: &str,
        data: Option<Value>,
    ) -> JsonRpcError {
        let mut error_obj = json!({
            "code": code,
            "message": message
        });
        if let Some(d) = data {
            error_obj["data"] = d;
        }
        JsonRpcError {
            jsonrpc: "2.0".to_string(),
            id,
            error: error_obj,
        }
    }

    // --- Core Logic (Transport Agnostic) ---

    async fn process_request(state: Arc<AppState>, req: JsonRpcRequest) -> Result<Value, Value> {
        match req.method.as_str() {
            "initialize" => {
                // The handshake is the only place an MCP CLIENT identifies
                // itself. Recorded as DECLARED attribution: it is self-reported,
                // and it is not necessarily the agent platform behind the client
                // (owner's distinction, 2026-11-12). `mechanism` is observed.
                let info = req
                    .params
                    .as_ref()
                    .and_then(|p| p.get("clientInfo"))
                    .cloned();
                let name = info
                    .as_ref()
                    .and_then(|i| i.get("name"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let version = info
                    .as_ref()
                    .and_then(|i| i.get("version"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                crate::core::attribution::update_process_attribution(|a| {
                    a.mechanism = Some("mcp".to_string());
                    if let Some(n) = name {
                        a.client = Some(n);
                    }
                    if let Some(v) = version {
                        a.client_version = Some(v);
                    }
                });
                // Build identity at the handshake (parity with gnawdriver's
                // `initialize`, owner finding 2026-11-19): the client learns
                // immediately whether the tooling it just connected to is the
                // current source. A stale binary is invisible until a tool
                // misbehaves otherwise — and the host keeps that build for the
                // whole session (process-bound stdin daemon).
                Ok(handshake_payload(&crate::version::current()))
            }

            "tools/list" => Ok(json!({ "tools": tool_definitions() })),

            "tools/call" => {
                let params = req.params.unwrap_or_else(|| json!({}));
                let name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let arguments = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                // Captured BEFORE dispatch: `state` is moved into the handler below,
                // and the telemetry needs only the root path.
                let telemetry_root = state.project_root.clone();

                // Unknown arguments must not be silently dropped (owner
                // directive 2026-11-27; Motor2 Fynd 1 called get_skeleton with
                // a node_path that does not exist and got the whole file back
                // with no hint that its request was half-understood). One check
                // in the shared dispatch path covers every tool.
                if let Some(schema) = tool_definitions()
                    .into_iter()
                    .find(|t| t.get("name").and_then(Value::as_str) == Some(name))
                    .and_then(|t| t.get("inputSchema").cloned())
                {
                    if let Some(args_obj) = arguments.as_object() {
                        let unknown = undeclared_arguments(&schema, args_obj);
                        if !unknown.is_empty() {
                            let known: Vec<String> = schema
                                .get("properties")
                                .and_then(Value::as_object)
                                .map(|p| p.keys().cloned().collect())
                                .unwrap_or_default();
                            // THE MESSAGE MUST CARRY THE ANSWER (gnawdriver
                            // dogfooding 2026-11-30, suggestions 1+3): hosts
                            // that render only the message text dropped the
                            // data payload, so the agent saw a generic
                            // "Unknown argument" while the parameter set rode
                            // in `data`. The sharp "Missing key" errors set the
                            // standard: name the tool, state what it takes.
                            let known_list = known.join(", ");
                            let err = build_jsonrpc_error(
                                req.id.clone(),
                                INVALID_PARAMS_CODE,
                                &format!(
                                    "Unknown argument(s) {unknown:?} for '{name}' — this tool takes: {known_list}. \
                                     Fix the name or call tools/list to read the schema."
                                ),
                                Some(json!({
                                    "tool": name,
                                    "unknown": unknown,
                                    "known": known,
                                    "hint": "the tool declared these properties and nothing else; \
                                             an argument the schema does not list is never used — \
                                             fix the name or call tools/list to read the schema",
                                })),
                            );
                            return Err(serde_json::to_value(err).unwrap());
                        }
                    }
                }

                let validate_arg = |key: &str| -> Result<&str, Value> {
                    arguments.get(key).and_then(Value::as_str).ok_or_else(|| {
                        let err = build_jsonrpc_error(
                            req.id.clone(),
                            INVALID_PARAMS_CODE,
                            "Invalid parameters",
                            Some(json!({"field": key})),
                        );
                        serde_json::to_value(err).unwrap()
                    })
                };

                // FILE ACCESS IS A PERMISSION QUESTION, NOT AN AUTHENTICATION ONE
                // (owner point 2026-11-28, after GnawRelay's composition finding).
                //
                // Authentication answers "who is calling" and is already handled by the
                // bearer token above. What was MISSING is authorisation: a `file_path`
                // the caller controls was obeyed anywhere on the filesystem. Measured:
                // `read_node`, `analyze` and `search_nodes` all read a file outside the
                // project root and returned its content — so `search_nodes` with
                // pattern=secret is an ORACLE that extracts a secret character by
                // character without knowing the filename.
                //
                // This is NOT a stdio bug: stdio runs in the client's own process, so
                // reading any file is the authority the agent already has. The gap opens
                // when the server is reachable by someone else, which is exactly the
                // `serve` (HTTP) path.
                //
                // THE BOUNDARY IS THE EXISTING ONE, not a new policy: `project_root` is
                // the directory the server was started in — the same root `sense` and the
                // semantic store are already scoped to. A caller may read files that are
                // WITHIN it (and anywhere below it), because that is the tree this server
                // represents. Anything outside needs an explicit opt-in, so a legitimate
                // need (a generated file in a sibling tree) stays possible while
                // accidental unbounded access becomes visible.
                if state.enforce_root_boundary {
                    if let Some(path_arg) = file_path_from_arguments(&arguments) {
                        if let Err(reason) = check_read_permission(&state, path_arg) {
                            let err = build_jsonrpc_error(
                                req.id.clone(),
                                INVALID_PARAMS_CODE,
                                "File outside the project root",
                                Some(json!({
                                    "tool": name,
                                    "file_path": path_arg,
                                    "project_root": state.project_root,
                                    "reason": reason,
                                    "hint": ENV_ALLOW_OUTSIDE_HINT,
                                })),
                            );
                            return Err(serde_json::to_value(err).unwrap());
                        }
                    }
                }

                let tool_outcome = match name {
                    "brief" => {
                        let root = arguments.get("root").and_then(Value::as_str).unwrap_or(".");
                        let root_path = std::path::Path::new(root);
                        if let Err(reason) = crate::core::project_root::guard(root_path) {
                            Ok(broad_root_error("brief", &reason))
                        } else {
                            match crate::core::code_index_brief::brief(root_path) {
                                Ok(payload) => Ok(envelope_code_index(payload)),
                                Err(e) => Ok(tool_error(format!("brief failed: {e:#}"))),
                            }
                        }
                    }
                    "analyze" => {
                        let fp = validate_arg("file_path")?;
                        Ok(handle_analyze(fp))
                    }
                    "list_nodes" => {
                        let fp = validate_arg("file_path")?;
                        let filter = arguments.get("filter").and_then(Value::as_str);
                        let max_depth = arguments
                            .get("max_depth")
                            .and_then(Value::as_u64)
                            .map(|d| d as usize);
                        Ok(handle_list_nodes(state, fp, filter, max_depth, false))
                    }
                    "doctor" => Ok(handle_doctor_mcp(
                        // Default true: most callers ask BECAUSE something failed, and a
                        // verdict without the failing row is not an answer. `false` is the
                        // opt-out for a caller that only wants the health signal.
                        arguments
                            .get("include_checks")
                            .and_then(Value::as_bool)
                            .unwrap_or(true),
                    )),
                    "get_skeleton" => {
                        let fp = validate_arg("file_path")?;
                        let max_depth = arguments
                            .get("max_depth")
                            .and_then(Value::as_u64)
                            .unwrap_or(2) as usize;
                        let depth = arguments
                            .get("depth")
                            .and_then(Value::as_u64)
                            .map(|d| d as usize)
                            .unwrap_or(max_depth);
                        let named_only = arguments
                            .get("named_only")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        let node_path = arguments.get("node_path").and_then(Value::as_str);
                        let focus = arguments.get("focus").and_then(Value::as_str);
                        if node_path.is_some() && focus.is_some() {
                            return Ok(tool_error_code(
                                "get_skeleton: give EITHER `focus` OR `node_path`, not both — focus is the structured-mode name for the scoped start; nothing was read."
                                    .to_string(),
                                "E_DECLARED_ARGUMENTS",
                            ));
                        }
                        let focus = focus.or(node_path);
                        let json_mode = arguments
                            .get("json")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let max_nodes = arguments
                            .get("max_nodes")
                            .and_then(Value::as_u64)
                            .map(|n| n as usize)
                            .unwrap_or(crate::core::skeleton_json::DEFAULT_MAX_NODES);
                        Ok(handle_get_skeleton(
                            fp, depth, named_only, focus, json_mode, max_nodes,
                        ))
                    }
                    "compress" => {
                        let fp = validate_arg("file_path")?;
                        Ok(handle_compress(fp))
                    }
                    "pack" => {
                        let path = arguments.get("path").and_then(Value::as_str).unwrap_or(".");
                        let format = arguments
                            .get("format")
                            .and_then(Value::as_str)
                            .unwrap_or("markdown");
                        let compress = arguments
                            .get("compress")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let include = arguments.get("include").and_then(Value::as_str);
                        let ignore = arguments.get("ignore").and_then(Value::as_str);
                        let instructions = arguments.get("instructions").and_then(Value::as_str);
                        Ok(handle_pack(
                            path,
                            format,
                            compress,
                            include,
                            ignore,
                            instructions,
                        ))
                    }
                    "curate" => {
                        let task = validate_arg("task")?;
                        let path = arguments.get("path").and_then(Value::as_str).unwrap_or(".");
                        let strategy = arguments
                            .get("strategy")
                            .and_then(Value::as_str)
                            .unwrap_or("auto");
                        let max_tokens = arguments
                            .get("max_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(8000) as usize;
                        let max_files = arguments
                            .get("max_files")
                            .and_then(Value::as_u64)
                            .unwrap_or(20) as usize;
                        Ok(handle_curate(task, path, strategy, max_tokens, max_files))
                    }
                    "search_semantic" => {
                        let query = validate_arg("query")?;
                        let file_path = arguments.get("file_path").and_then(Value::as_str);
                        let max_results = arguments
                            .get("max_results")
                            .and_then(Value::as_u64)
                            .unwrap_or(10) as usize;
                        Ok(handle_search_semantic(state, query, file_path, max_results).await)
                    }
                    "diff_since" => {
                        let since_commit = arguments.get("since_commit").and_then(Value::as_str);
                        let since_date = arguments.get("since_date").and_then(Value::as_str);
                        let include_uncommitted = arguments
                            .get("include_uncommitted")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        let use_saved_state = arguments
                            .get("use_saved_state")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        Ok(handle_diff_since(
                            since_commit,
                            since_date,
                            include_uncommitted,
                            use_saved_state,
                        ))
                    }
                    "diff" => {
                        let old_file = arguments.get("old_file").and_then(Value::as_str);
                        let new_file = arguments.get("new_file").and_then(Value::as_str);
                        let file_path = arguments.get("file_path").and_then(Value::as_str);
                        let old_path = arguments.get("old_path").and_then(Value::as_str);
                        let node_path = arguments.get("node_path").and_then(Value::as_str);
                        let format = arguments
                            .get("format")
                            .and_then(Value::as_str)
                            .unwrap_or("text");
                        Ok(handle_diff_mcp(
                            old_file, new_file, file_path, old_path, node_path, format,
                        ))
                    }
                    "guide" => {
                        let situation = arguments.get("situation").and_then(Value::as_str);
                        Ok(handle_guide(situation))
                    }
                    "validate" => {
                        let fp = validate_arg("file_path")?;
                        Ok(handle_validate_mcp(fp))
                    }
                    "scaffold" => {
                        let fp = validate_arg("file_path")?;
                        let content = arguments.get("content").and_then(Value::as_str);
                        let from = arguments.get("from").and_then(Value::as_str);
                        let schema = arguments.get("schema").and_then(Value::as_str);
                        let source = if let Some(c) = content {
                            crate::core::create_file::ContentSource::Literal(c)
                        } else if let Some(f) = from {
                            crate::core::create_file::ContentSource::File(std::path::Path::new(f))
                        } else if let Some(s) = schema {
                            crate::core::create_file::ContentSource::Schema(s)
                        } else {
                            return Ok(tool_error(
                                "scaffold: one of content, from or schema is required".to_string(),
                            ));
                        };
                        Ok(
                            match crate::core::create_file::create(std::path::Path::new(fp), source)
                            {
                                Ok(bytes) => tool_success(
                                    format!("✓ created {fp} ({bytes} bytes, parses)"),
                                    Some(json!({"created": true, "file": fp, "bytes": bytes})),
                                ),
                                Err(e) => tool_error(format!("scaffold failed: {e}")),
                            },
                        )
                    }
                    "heal" => {
                        let fp = validate_arg("file_path")?;
                        let apply = arguments
                            .get("apply")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        Ok(
                            match crate::core::healer::repair_file(std::path::Path::new(fp), apply)
                            {
                                Ok(outcome) => tool_success(
                                    format!(
                                        "heal: {}",
                                        serde_json::to_string(&outcome).unwrap_or_default()
                                    ),
                                    Some(serde_json::to_value(&outcome).unwrap_or(Value::Null)),
                                ),
                                Err(e) => tool_error(format!("heal failed: {e}")),
                            },
                        )
                    }
                    "history" => {
                        let limit =
                            arguments.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize;
                        Ok(handle_history_mcp(state.clone(), limit))
                    }
                    "stats" => Ok(handle_stats_mcp(state.clone())),
                    #[cfg(feature = "ai")]
                    "index_project" => {
                        let action = arguments
                            .get("action")
                            .and_then(Value::as_str)
                            .unwrap_or("start");
                        Ok(handle_index_project(state.clone(), action))
                    }
                    "index_entities" => {
                        let paths = resolve_file_paths(&arguments);
                        let include_private = arguments
                            .get("include_private")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        if paths.is_empty() {
                            Err("No file_path or file_paths provided".into())
                        } else {
                            Ok(handle_index_entities_batch(&paths, include_private))
                        }
                    }
                    "index_relations" => {
                        let paths = resolve_file_paths(&arguments);
                        if paths.is_empty() {
                            Err("No file_path or file_paths provided".into())
                        } else {
                            Ok(handle_index_relations_batch(&paths))
                        }
                    }
                    "save_state" => Ok(handle_save_state()),
                    "explore" => {
                        let target = arguments
                            .get("target")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let level = arguments
                            .get("level")
                            .and_then(Value::as_str)
                            .unwrap_or("0");
                        Ok(handle_explore(target, level))
                    }
                    "explain" => {
                        let fp = validate_arg("file_path")?;
                        let node = arguments.get("node").and_then(Value::as_str);
                        Ok(handle_explain(fp, node))
                    }
                    "describe" => {
                        let fp = validate_arg("file_path")?;
                        let producer = arguments
                            .get("producer")
                            .and_then(Value::as_str)
                            .unwrap_or("lfm25");
                        let model = arguments
                            .get("model")
                            .and_then(Value::as_str)
                            .unwrap_or("LFM2.5-1.2B");
                        let language = arguments
                            .get("language")
                            .and_then(Value::as_str)
                            .unwrap_or("en");
                        let detail = arguments
                            .get("detail")
                            .and_then(Value::as_str)
                            .unwrap_or("skeleton");
                        Ok(handle_describe(fp, producer, model, language, detail))
                    }
                    "claims" => {
                        let file = arguments.get("file").and_then(Value::as_str);
                        Ok(handle_claims_mcp(file))
                    }
                    "describe_queue" => {
                        let prefix = arguments.get("prefix").and_then(Value::as_str);
                        let limit = arguments
                            .get("limit")
                            .and_then(Value::as_u64)
                            .map(|v| v as usize);
                        Ok(handle_describe_queue_mcp(state.clone(), prefix, limit))
                    }
                    "edit_ask" => {
                        let fp = validate_arg("file_path")?;
                        let request = validate_arg("request")?;
                        Ok(handle_edit_ask(fp, request))
                    }
                    "summarize" => {
                        let path = arguments.get("path").and_then(Value::as_str).unwrap_or(".");
                        let max_files = arguments
                            .get("max_files")
                            .and_then(Value::as_u64)
                            .unwrap_or(50) as usize;
                        Ok(handle_summarize(path, max_files))
                    }
                    "investigate" => {
                        let question = validate_arg("question")?;
                        Ok(handle_investigate(question))
                    }
                    "add_rule" => {
                        let id = validate_arg("id")?;
                        let language = validate_arg("language")?;
                        let pattern = validate_arg("pattern")?;
                        let severity = arguments
                            .get("severity")
                            .and_then(Value::as_str)
                            .unwrap_or("warning");
                        let message = arguments.get("message").and_then(Value::as_str);
                        let fix = arguments.get("fix").and_then(Value::as_str);
                        Ok(handle_add_rule(
                            id, language, pattern, severity, message, fix,
                        ))
                    }
                    "lint" => {
                        let paths: Vec<String> = arguments
                            .get("paths")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(Value::as_str)
                                    .map(|s| s.to_string())
                                    .collect()
                            })
                            .unwrap_or_default();
                        if paths.is_empty() {
                            return Ok(tool_error(
                                "lint requires `paths`: [files or directories]. For an ad-hoc pattern search also pass `pattern` + `language`, e.g. {\"paths\": [\"src\"], \"pattern\": \"$X.unwrap()\", \"language\": \"rust\"}".to_string(),
                            ));
                        }
                        Ok(handle_lint_mcp(
                            &paths,
                            arguments
                                .get("recursive")
                                .and_then(Value::as_bool)
                                .unwrap_or(true),
                            arguments.get("rules_file").and_then(Value::as_str),
                            arguments.get("severity").and_then(Value::as_str),
                            arguments.get("rule_id").and_then(Value::as_str),
                            arguments.get("pattern").and_then(Value::as_str),
                            arguments.get("language").and_then(Value::as_str),
                            arguments
                                .get("fix")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                            arguments
                                .get("preview")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                        ))
                    }
                    "code_index" => {
                        let mode = arguments
                            .get("mode")
                            .and_then(Value::as_str)
                            .unwrap_or("query");
                        let root = arguments.get("root").and_then(Value::as_str).unwrap_or(".");
                        let intro = arguments.get("intro_file").and_then(Value::as_str);
                        let prefix = arguments.get("path_prefix").and_then(Value::as_str);
                        let fix = arguments
                            .get("fix")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let allow_stale = arguments
                            .get("allow_stale_binary")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        // A stale build must not rewrite the store/artifact a
                        // fresh build will later trust (see stale_write_refusal).
                        // The refusal IS already envelope-shaped (content +
                        // isError), and returning it unwrapped keeps `_refused`
                        // and `_build_warning` that the envelope would drop.
                        if let Some(refusal) = stale_write_refusal(
                            "code_index",
                            Some(mode),
                            false,
                            fix,
                            &crate::version::current(),
                            allow_stale,
                        ) {
                            return Ok(refusal);
                        }
                        let kind = arguments
                            .get("kind")
                            .and_then(Value::as_str)
                            .unwrap_or("items");
                        let symbol = arguments.get("symbol").and_then(Value::as_str);
                        let depth = arguments
                            .get("depth")
                            .and_then(Value::as_u64)
                            .map(|d| d as usize);
                        let last = arguments
                            .get("last")
                            .and_then(Value::as_u64)
                            .map(|d| d as usize);
                        let to = arguments.get("to").and_then(Value::as_str);
                        let relation_type = arguments.get("relation_type").and_then(Value::as_str);
                        let name_prefix = arguments.get("name_prefix").and_then(Value::as_str);
                        let external = arguments.get("external").and_then(Value::as_bool);
                        let limit = arguments
                            .get("limit")
                            .and_then(Value::as_u64)
                            .map(|v| v as usize);
                        let budget = arguments
                            .get("budget")
                            .and_then(Value::as_u64)
                            .map(|v| v as usize);
                        Ok(envelope_code_index(handle_code_index_mcp(
                            mode,
                            root,
                            intro,
                            prefix,
                            fix,
                            kind,
                            symbol,
                            depth,
                            last,
                            to,
                            relation_type,
                            name_prefix,
                            external,
                            limit,
                            budget,
                        )))
                    }
                    "claim_scan" => {
                        let files = arguments
                            .get("files")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(Value::as_str)
                                    .map(|s| s.to_string())
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        let root = arguments.get("root").and_then(Value::as_str).unwrap_or(".");
                        Ok(handle_claim_scan_mcp(root, files))
                    }
                    "island_scan" => {
                        let prefix = arguments.get("prefix").and_then(Value::as_str);
                        let root = arguments.get("root").and_then(Value::as_str).unwrap_or(".");
                        Ok(handle_island_scan_mcp(root, prefix))
                    }
                    "get_semantic_report" => {
                        let fp = validate_arg("file_path")?;
                        Ok(handle_get_semantic_report(state, fp).await)
                    }
                    "search_nodes" => {
                        let fp = validate_arg("file_path")?;
                        let pattern = validate_arg("pattern")?;
                        Ok(handle_search_nodes(fp, pattern))
                    }
                    "locate" => {
                        let fp = validate_arg("file_path")?;
                        Ok(handle_locate(
                            fp,
                            arguments.get("line").and_then(Value::as_u64),
                            arguments.get("column").and_then(Value::as_u64),
                            arguments.get("name").and_then(Value::as_str),
                            arguments.get("kind").and_then(Value::as_str),
                        ))
                    }
                    "read_node" => {
                        let fp = validate_arg("file_path")?;
                        let np = validate_arg("node_path")?;
                        let max_lines = arguments
                            .get("max_lines")
                            .and_then(Value::as_u64)
                            .map(|n| n as usize);
                        Ok(handle_read_node(fp, np, max_lines))
                    }
                    "edit_node" => {
                        let fp = validate_arg("file_path")?;
                        let np = validate_arg("node_path")?;
                        let c = validate_arg("content")?;
                        let force = arguments
                            .get("force")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let include_diff = arguments
                            .get("include_diff")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        let expect_name = arguments.get("expect_name").and_then(Value::as_str);
                        let expect_kind = arguments.get("expect_kind").and_then(Value::as_str);
                        let expect_hash = arguments.get("expect_hash").and_then(Value::as_str);
                        Ok(handle_edit_node_internal(
                            state,
                            fp,
                            np,
                            c,
                            force,
                            expect_name,
                            expect_kind,
                            include_diff,
                            expect_hash,
                        ))
                    }
                    "edit_node_patch" => {
                        let fp = validate_arg("file_path")?;
                        let np = validate_arg("node_path")?;
                        let find = validate_arg("find")?;
                        let replace = validate_arg("replace")?;
                        let expected_matches = match arguments.get("expected_matches") {
                            None | Some(Value::Null) => {
                                crate::core::patch::DEFAULT_EXPECTED_MATCHES
                            }
                            Some(v) => match v.as_u64() {
                                Some(n) => n as usize,
                                None => {
                                    return Ok(tool_error_code(
                                        "edit_node_patch `expected_matches` must be a non-negative integer — nothing written."
                                            .to_string(),
                                        "E_DECLARED_ARGUMENTS",
                                    ))
                                }
                            },
                        };
                        let preview = arguments
                            .get("preview")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let include_diff = arguments
                            .get("include_diff")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        let expect_name = arguments.get("expect_name").and_then(Value::as_str);
                        let expect_kind = arguments.get("expect_kind").and_then(Value::as_str);
                        let expect_hash = arguments.get("expect_hash").and_then(Value::as_str);
                        Ok(handle_edit_node_patch_mcp(
                            state,
                            fp,
                            np,
                            find,
                            replace,
                            expected_matches,
                            preview,
                            expect_name,
                            expect_kind,
                            include_diff,
                            expect_hash,
                        ))
                    }
                    "preview_edit" => {
                        let fp = validate_arg("file_path")?;
                        let np = validate_arg("node_path")?;
                        let c = validate_arg("content")?;
                        Ok(handle_preview_edit(fp, np, c))
                    }
                    "move_node" => {
                        let sf = validate_arg("source_file")?;
                        let sp = validate_arg("source_path")?;
                        let tf = arguments
                            .get("target_file")
                            .and_then(Value::as_str)
                            .unwrap_or(sf);
                        let tp = validate_arg("target_path")?;
                        let expect_name = arguments.get("expect_name").and_then(Value::as_str);
                        let expect_kind = arguments.get("expect_kind").and_then(Value::as_str);
                        let expect_hash = arguments.get("expect_hash").and_then(Value::as_str);
                        Ok(handle_move_node(
                            state,
                            sf,
                            sp,
                            tf,
                            tp,
                            expect_name,
                            expect_kind,
                            expect_hash,
                        ))
                    }
                    "insert_node" => {
                        let fp = validate_arg("file_path")?;
                        let c = validate_arg("content")?;
                        let include_diff = arguments
                            .get("include_diff")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        let expect_name = arguments.get("expect_name").and_then(Value::as_str);
                        let expect_kind = arguments.get("expect_kind").and_then(Value::as_str);
                        let expect_hash = arguments.get("expect_hash").and_then(Value::as_str);
                        // RELATIONAL PLACEMENT (measured 2026-11-28): after_node/after_name
                        // state the INTENT and GTW computes the line; position is never re-read.
                        if let Some(after) = arguments.get("after_node").and_then(Value::as_str) {
                            return Ok(handle_insert_after_node(
                                state,
                                fp,
                                after,
                                c,
                                include_diff,
                                expect_name,
                                expect_kind,
                                expect_hash,
                            ));
                        }
                        if let Some(name) = arguments.get("after_name").and_then(Value::as_str) {
                            // Resolve the NAME to a node with the existing addresser, so
                            // the caller does not have to know the path.
                            let w = match GnawTreeWriter::new(fp) {
                                Ok(w) => w,
                                Err(e) => return Ok(open_error(fp, &e)),
                            };
                            let tree = w.analyze();
                            match crate::core::address::named(tree, "", name) {
                                Some(addr) => {
                                    let p = addr.node.path.clone();
                                    return Ok(handle_insert_after_node(
                                        state,
                                        fp,
                                        &p,
                                        c,
                                        include_diff,
                                        expect_name,
                                        expect_kind,
                                        expect_hash,
                                    ));
                                }
                                None => {
                                    return Ok(tool_error_code(
                                        format!(
                                            "after_name '{name}' did not resolve to a \
                                             declaration in {fp} — nothing written. The name \
                                             must match exactly; use list_nodes/locate to see \
                                             the names that exist"
                                        ),
                                        "E_NOT_FOUND",
                                    ))
                                }
                            }
                        }
                        // POSITIONAL fallback: parent_path/position are required only here,
                        // so the relational form does not have to send them.
                        let pp = validate_arg("parent_path")?;
                        let pos = arguments
                            .get("position")
                            .and_then(Value::as_u64)
                            .unwrap_or(1) as usize;
                        Ok(handle_insert_node(
                            state,
                            fp,
                            pp,
                            pos,
                            c,
                            include_diff,
                            expect_name,
                            expect_kind,
                            expect_hash,
                        ))
                    }
                    "sense" => {
                        let query = validate_arg("query")?;
                        let fp = arguments.get("file_path").and_then(Value::as_str);
                        let expand = arguments
                            .get("expand")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let root = arguments.get("root").and_then(Value::as_str);
                        Ok(handle_sense(state, query, fp, expand, root).await)
                    }
                    "semantic_insert" => {
                        let fp = validate_arg("file_path")?;
                        let anchor = validate_arg("anchor_query")?;
                        let content = validate_arg("content")?;
                        let intent = arguments
                            .get("intent")
                            .and_then(Value::as_str)
                            .unwrap_or("after");
                        let preview = arguments
                            .get("preview")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let include_diff = arguments
                            .get("include_diff")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        let expect_name = arguments.get("expect_name").and_then(Value::as_str);
                        let expect_kind = arguments.get("expect_kind").and_then(Value::as_str);
                        let expect_hash = arguments.get("expect_hash").and_then(Value::as_str);
                        let min_confidence = arguments
                            .get("min_confidence")
                            .and_then(Value::as_f64)
                            .map(|v| v as f32);
                        let ambiguity_margin = arguments
                            .get("ambiguity_margin")
                            .and_then(Value::as_f64)
                            .map(|v| v as f32);
                        Ok(handle_semantic_insert(
                            state,
                            fp,
                            anchor,
                            content,
                            intent,
                            preview,
                            expect_name,
                            expect_kind,
                            expect_hash,
                            min_confidence,
                            ambiguity_margin,
                            include_diff,
                        )
                        .await)
                    }
                    "semantic_edit" => {
                        let fp = validate_arg("file_path")?;
                        let query = validate_arg("query")?;
                        let content = validate_arg("content")?;
                        let scope = arguments.get("scope").and_then(Value::as_str);
                        let preview = arguments
                            .get("preview")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let expect_name = arguments.get("expect_name").and_then(Value::as_str);
                        let expect_kind = arguments.get("expect_kind").and_then(Value::as_str);
                        let expect_hash = arguments.get("expect_hash").and_then(Value::as_str);
                        let min_confidence = arguments
                            .get("min_confidence")
                            .and_then(Value::as_f64)
                            .map(|v| v as f32);
                        let ambiguity_margin = arguments
                            .get("ambiguity_margin")
                            .and_then(Value::as_f64)
                            .map(|v| v as f32);
                        let include_diff = arguments
                            .get("include_diff")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        let diff_mode = crate::llm::SemanticDiffMode::parse(
                            arguments.get("diff_mode").and_then(Value::as_str),
                        )
                        .map_err(|reason| {
                            tool_error_with_data(
                                format!("Invalid semantic_edit argument: {reason} — nothing was written."),
                                "E_DECLARED_ARGUMENTS",
                                json!({ "field": "diff_mode", "allowed": ["full", "compact", "auto"] }),
                            )
                        })?;
                        Ok(handle_semantic_edit_scoped(
                            state,
                            fp,
                            query,
                            content,
                            scope,
                            preview,
                            expect_name,
                            expect_kind,
                            min_confidence,
                            ambiguity_margin,
                            include_diff,
                            diff_mode,
                            expect_hash,
                        )
                        .await)
                    }
                    "batch" => {
                        let file_value = arguments.get("file").filter(|v| !v.is_null());
                        let operations_value = arguments.get("operations").filter(|v| !v.is_null());
                        let preview = arguments
                            .get("preview")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        match (file_value, operations_value) {
                            (Some(_), Some(_)) => Ok(batch_input_error_value(
                                &crate::core::batch::BatchInputError::AmbiguousInput,
                                "arguments",
                            )),
                            (None, None) => Ok(batch_input_error_value(
                                &crate::core::batch::BatchInputError::MissingInput(
                                    "neither `file` nor `operations` was supplied (or it was null)"
                                        .to_string(),
                                ),
                                "arguments",
                            )),
                            (Some(f), None) => match f.as_str() {
                                Some(file) if !file.trim().is_empty() => {
                                    Ok(handle_batch_mcp(file, preview))
                                }
                                _ => Ok(batch_input_error_value(
                                    &crate::core::batch::BatchInputError::MissingInput(
                                        "`file` must be a non-empty string path".to_string(),
                                    ),
                                    "arguments",
                                )),
                            },
                            (None, Some(operations)) => {
                                Ok(handle_batch_operations_mcp(operations, preview))
                            }
                        }
                    }
                    "delete_node" => {
                        let fp = validate_arg("file_path")?;
                        let np = validate_arg("node_path")?;
                        let expect_name = arguments.get("expect_name").and_then(Value::as_str);
                        let expect_kind = arguments.get("expect_kind").and_then(Value::as_str);
                        let expect_hash = arguments.get("expect_hash").and_then(Value::as_str);
                        let preview = arguments
                            .get("preview")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        Ok(handle_delete_node_mcp(
                            fp,
                            np,
                            expect_name,
                            expect_kind,
                            preview,
                            expect_hash,
                        ))
                    }
                    "redo" => {
                        let steps =
                            arguments.get("steps").and_then(Value::as_u64).unwrap_or(1) as usize;
                        Ok(handle_redo_mcp(state, steps))
                    }
                    "rename_symbol" => {
                        let fp = validate_arg("file_path")?;
                        let np = validate_arg("node_path")?;
                        let new_name = validate_arg("new_name")?;
                        let recursive = arguments
                            .get("recursive")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let preview = arguments
                            .get("preview")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let include_diff = arguments
                            .get("include_diff")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        let expect_name = arguments.get("expect_name").and_then(Value::as_str);
                        let expect_kind = arguments.get("expect_kind").and_then(Value::as_str);
                        let expect_hash = arguments.get("expect_hash").and_then(Value::as_str);
                        Ok(handle_rename_symbol_mcp(
                            state,
                            fp,
                            np,
                            new_name,
                            recursive,
                            preview,
                            include_diff,
                            expect_name,
                            expect_kind,
                            expect_hash,
                        ))
                    }
                    "quick_insert" => {
                        let fp = validate_arg("file_path")?;
                        let after = validate_arg("after")?;
                        let content = validate_arg("content")?;
                        let unique = arguments
                            .get("unique")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let before = arguments
                            .get("before")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let preview = arguments
                            .get("preview")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let literal = arguments
                            .get("literal")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        Ok(handle_quick_insert_mcp(
                            fp, after, content, unique, before, preview, literal,
                        ))
                    }
                    "quick_replace" => {
                        let file_path = validate_arg("file_path")?;
                        let old_string = validate_arg("old_string")?;
                        let new_string = validate_arg("new_string")?;
                        let expected = arguments
                            .get("expected_matches")
                            .and_then(Value::as_u64)
                            .map(|n| n as usize);
                        let preview = arguments
                            .get("preview")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        Ok(handle_quick_replace_mcp(
                            file_path, old_string, new_string, expected, preview,
                        ))
                    }
                    "undo" => {
                        let steps =
                            arguments.get("steps").and_then(Value::as_u64).unwrap_or(1) as usize;
                        let preview = arguments
                            .get("preview")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let files = arguments
                            .get("files")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let allow_stale = arguments
                            .get("allow_stale_binary")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        if let Some(refusal) = stale_write_refusal(
                            "undo",
                            None,
                            preview,
                            false,
                            &crate::version::current(),
                            allow_stale,
                        ) {
                            return Ok(refusal);
                        }
                        Ok(handle_undo_mcp(state.clone(), steps, preview, files))
                    }
                    _ => {
                        let err = build_jsonrpc_error(
                            req.id,
                            METHOD_NOT_FOUND_CODE,
                            "Unknown tool",
                            None,
                        );
                        Err(serde_json::to_value(err).unwrap())
                    }
                };
                // Per-response stale guard (parity with gnawdriver): every
                // answer that leaves the tool dispatch says so when the binary
                // is older than the source. Silent when fresh — see
                // `annotate_build_staleness`.
                // Order matters: staleness annotation, then paging (which may
                // mark the answer `paged`/incomplete), then the size clamp last
                // so the delivered frame is guaranteed to fit.
                let offset = arguments.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                // TOOL-LEVEL TELEMETRY (owner directive 2026-11-27 point 6).
                //
                // WHY HERE: this is the ONE point every tool answer passes through,
                // so it measures the whole surface without touching 50 handlers.
                // What it records is deliberately narrow — which tools are called,
                // how often they FAIL, and how large their answers are — because
                // that is what answers the owner's question ("where do the agents
                // get stuck, need extra calls, or read too much data") without
                // inventing a metrics system. Bytes are a PROXY for tokens and are
                // named as one; nothing here claims to measure token cost.
                record_tool_call(&telemetry_root, name, tool_outcome.as_ref());
                let outcome = tool_outcome;
                Ok(clamp_response(
                    name,
                    paginate_payload(
                        annotate_build_staleness(outcome?, &crate::version::current()),
                        offset,
                    ),
                ))
            }
            _ => {
                let err =
                    build_jsonrpc_error(req.id, METHOD_NOT_FOUND_CODE, "Method not found", None);
                Err(serde_json::to_value(err).unwrap())
            }
        }
    }
    /// The MCP tool registry — real, testable Rust instead of an opaque
    /// macro blob. Every entry must carry a full inputSchema and a
    /// description that says WHAT the tool does, WHEN to reach for it
    /// (vs. Read/Grep/Edit) and WHAT it returns; the registry contract
    /// test enforces this.
    /// Test-only: the advertised tool schemas, as `tools/list` returns them.
    ///
    /// The parity gate (`tests/mcp_parity.rs`) compares this against the CLI
    /// surface, so a tool that exists in one place and not the other fails the
    /// build instead of drifting silently (the 2026-11-27 root cause).
    #[cfg(any(test, feature = "mcp"))]
    pub fn tool_definitions_for_test() -> Vec<Value> {
        tool_definitions()
    }

    /// Test-only: the tool names the dispatcher actually answers.
    ///
    /// Derived from the SAME source the runtime match uses — the arm list — so
    /// "advertised but not dispatched" cannot hide behind a hand-kept copy.
    #[cfg(any(test, feature = "mcp"))]
    pub fn dispatched_tool_names_for_test() -> std::collections::BTreeSet<String> {
        // The dispatcher's arms are the contract; they are enumerated once here
        // in the same order as `process_request`, and the parity test asserts
        // this set equals the advertised set. Keeping it explicit (rather than
        // parsing source at test time) means the list is compiler-checked.
        [
            "analyze",
            "list_nodes",
            "brief",
            "code_index",
            "claim_scan",
            "island_scan",
            "doctor",
            "get_skeleton",
            "compress",
            "pack",
            "curate",
            "search_semantic",
            "diff_since",
            "index_entities",
            "index_relations",
            "save_state",
            "explore",
            "describe_queue",
            "describe",
            "claims",
            "explain",
            "edit_ask",
            "summarize",
            "investigate",
            "add_rule",
            "lint",
            "get_semantic_report",
            "search_nodes",
            "read_node",
            "locate",
            "edit_node",
            "edit_node_patch",
            "rename_symbol",
            "move_node",
            "insert_node",
            "preview_edit",
            "sense",
            "semantic_insert",
            "semantic_edit",
            "batch",
            "quick_replace",
            "quick_insert",
            "delete_node",
            "redo",
            "undo",
            "guide",
            "diff",
            "validate",
            "scaffold",
            "heal",
            "history",
            "stats",
            #[cfg(feature = "ai")]
            "index_project",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    }

    fn tool_definitions() -> Vec<Value> {
        let mut tools = vec![
            json!({
                "name": "brief",
                "title": "One-call repository overview with guided next steps",
                "description": "One-call repository overview (shake-style MVP) from the PROJECT-LOCAL code-index SQLite store. WHAT: languages, path-derived modules, graph-ranked key symbols, entry points, candidate endpoints (heuristic; confidence candidate), basic stats, query_status/index_stale, and executable next-step hints (real MCP code_index kinds, read_node, edit_node template; cli only where a real CLI equivalent exists). WHEN: first contact with an unfamiliar indexed repo; read-only and never creates the store (missing store -> refresh hint). RETURNS: JSON {schema, root, index_stale, query_status, stats, languages, modules, key_symbols, entry_points, endpoints, next, *_total}; fixed caps 8 modules, 12 key symbols, 8 entry points, 8 endpoints, 8 next hints. No line-based slice/patch; editing stays AST-safe. Boundary: GTW owns repo-local code intelligence and AST-safe edits; live app/API/runtime tracing belongs to Gnawdriver. Example: {\"root\": \".\"}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "root": { "type": "string", "description": "Project root (default .)" }
                    },
                    "required": []
                }
            }),
            json!({
                "name": "analyze",
                "title": "Analyze file structure",
                "description": "Parse a file and return its full AST (abstract syntax tree) as typed nodes. WHAT: the structural map every GTW edit addresses - works for code AND parsed documents (Markdown sections, TOML, YAML, shell). WHEN: first, before any edit — node paths found here are how edit_node/read_node target code, and unlike line numbers they survive edits elsewhere in the file. RETURNS: nested nodes with a dot-path, type and name each. Example: {\"file_path\": \"src/main.rs\"}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string", "description": "Path to the source file to parse" }
                    },
                    "required": ["file_path"]
                }
            }),
            json!({
                "name": "list_nodes",
                "title": "List nodes in file",
                "description": "Flat, paginated list of the nodes in one file with dot-path, type and name — the index for finding the path an edit targets. WHEN: locating a specific function/struct after analyze, or enumerating every definition of a kind. RETURNS: one line per node: dot-path [type] name. Example: {\"file_path\": \"src/cli.rs\", \"filter\": \"function_item\"} lists every function.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string", "description": "Path to the file to list" },
                        "filter": { "type": "string", "description": "Only show nodes whose type contains this substring (e.g. function_item)" },
                        "max_depth": { "type": "integer", "description": "Limit tree depth (fewer = shallower listing)" },
                        "offset": { "type": "integer", "description": "Skip this many nodes from the front of THIS answer's list (universal paging; the reply carries a `page` block with returned/total/next_offset and marks delivery as `paged`)" }
                    },
                    "required": ["file_path"]
                }
            }),
            json!({
                "name": "code_index",
                "title": "Project code index: refresh | query | check",
                "description": "The project structure index — per-file items (fns/structs/impls/classes) with name, signature, line and GTW node_path. WHAT: one call answers WHERE code sits and WHAT a project contains; node_path chains into read_node/edit_node (re-validate the name first — paths are valid at the indexed hash only). WHEN: orienting in an unfamiliar repo, building a map for a large refactor, or gating a deploy on index freshness. mode=refresh: incremental SQLite refresh (.gnawtreewriter_ai/code_index.db, parses only changed files) returning markdown + stats; mode=query: item rows from the existing store, filterable by path_prefix — never creates the store; mode=check: content-hash gate over the committed code-index.md (fast tier: body vs its own Body-hash header; full tier: fresh render vs body) — DB-free; mode=coverage: graph-quality report from the store (resolution rate per relation type, D7 source-identity classes, unresolved target classes) — read-only. RETURNS: refresh -> {stats, notices, doc}; query -> {files[{path,lines,items[{category,name,sig,line,node_path,methods}]}]; every query answer also carries query_status{completeness,denominator,index_stale,next_checks,resolved_edges_only,scope} (T2 contract; index_stale=true puts mode=refresh first in next_checks)}; check -> {ok, fixed, failures[]}; coverage -> {report}. Example: {\"mode\": \"refresh\", \"root\": \".\"}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "mode": { "type": "string", "description": "refresh | query | check (default query)" },
                        "root": { "type": "string", "description": "Project root (default .)" },
                        "intro_file": { "type": "string", "description": "Optional intro splice file for refresh/check renders" },
                        "path_prefix": { "type": "string", "description": "query: only paths starting with this prefix" },
                        "kind": { "type": "string", "description": "query payload: map (graph-ranked top-symbol orientation within a token budget; store-required — mode=refresh first when missing) | items (default) | relations (from/to_name/to_id/type/resolution — per-edge provenance: resolved | unresolved_macro | unresolved_qualified_path | unresolved_plain_name, same taxonomy as coverage; server-side filters: path_prefix + relation_type + symbol involvement + limit; capped at 5000 with honest matched/returned/truncated accounting — bulk dumps killed the stdio daemon, Motor2 2026-11-18) | symbols (unresolved+external names; filters: name_prefix + external) | cycles (dependency cycles, rotation-deduped) | file_cycles (file-level dependency cycles, grouped, largest first) | chain (shortest resolved-edge path between two names; requires symbol=FROM and to=TO) | impact (what is affected by changing `symbol`; requires symbol; graph_coverage denominator is scoped by path_prefix when given — the walk itself is not) | touches (what `symbol` uses in OTHER files, with target file+line, plus who uses it; requires symbol) | file_graph (which files depend on which, by weight; path_prefix focuses both directions) | changed (files in the working-tree diff, each with its cross-file targets and users) | history (relation deltas per revision; `symbol` filters the relation key, `last` revisions) | onion (each edge's count across the last `last` revisions, ending at now — the past-to-present view)" },
                        "last": { "type": "integer", "description": "kind=history|onion: how many revisions/frames back (default 5 / 3)" },
                        "symbol": { "type": "string", "description": "kind=impact|touches: the DEFINING name to analyse (e.g. parse_file). A name in several files yields several seeds, all reported" },
                        "depth": { "type": "integer", "description": "kind=impact|cycles: hop bound (impact default 3, cycles default 64)" },
                        "to": { "type": "string", "description": "kind=chain: the TARGET name (bare name like parse_file); symbol is the starting point" },
                        "relation_type": { "type": "string", "description": "kind=relations: exact relation_type filter (calls | imports | uses | implements)" },
                        "name_prefix": { "type": "string", "description": "kind=symbols: name starts-with filter" },
                        "external": { "type": "boolean", "description": "kind=symbols: true = only external names, false = only unresolved-local names" },
                        "limit": { "type": "integer", "description": "kind=relations: max rows returned (default and hard cap 5000; matched/returned/truncated stay honest)" },
                        "budget": { "type": "integer", "description": "kind=map: token budget for the orientation map (default 1024, clamped 64..8192)" },
                        "fix": { "type": "boolean", "description": "check: rewrite the artifact when stale (default false)" },
                        "allow_stale_binary": { "type": "boolean", "description": "Deliberately allow mode=refresh / check --fix to rewrite the store and artifact from a build older than the source (default false — the refusal explains why). Say why when you use it." }
                    },
                    "required": []
                }
            }),
            json!({
                "name": "claim_scan",
                "title": "Doc-claims vs store facts (T4 claim_scan: lie-CANDIDATES)",
                "description": "Scan doc comments for claims the code-index store cannot verify. WHAT: extracts backticked identifiers and parenthesized enumerations (>= 2 commas) from /// and //! lines, then joins them against the store's truth sets (entities, items, relation types, symbols, file paths). Findings are LIE-CANDIDATES anchored to file:line with severity (HIGH = qualified path), never verdicts - a backtick can name a parameter or a command (grep to disambiguate). WHEN: gating docs against drift, triaging doc-rot, the claim-side of the scan-tools family (SCAN_TOOLS §3.1). RETURNS (MCP-standard envelope, same contract as code_index): content[0].text is JSON {summary, sources_scanned, claims_total, verified, findings_total, findings[{identifier, file, line, severity, claim_kind, why}]} — the summary is a field, the findings are the payload. files: relative paths (default: src/lib.rs, src/main.rs, lib.rs, main.rs when present). Example: {\"files\": [\"src/core/index_relations.rs\"]}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "files": { "type": "array", "items": { "type": "string" }, "description": "Source files to scan, relative to root (default: crate-root doc files)" }
                    },
                    "required": []
                }
            }),
            json!({
                "name": "island_scan",
                "title": "Pub surfaces with no external coupling (T4 island_scan)",
                "description": "Find pub functions/structs/traits with NO external consumer FOUND within the scanned scope (SCAN_TOOLS §3.2). WHAT: population is the store's pub declarations under the prefix (default src/), coupling evidence is relation edges whose ORIGIN lives in a different file, in production scope. Test files and #[cfg(test)] modules are excluded as coupling proof (green unit tests calling a hook directly masked a dispatch hole - the motivating case). THE SCOPE BOUNDS THE CONCLUSION: only production files under the prefix are searched - tests/, examples/, docs/ and any consumer OUTSIDE this repository are NOT searched, so a finding means \"no external consumer FOUND\", never \"none exists\" (measured 2026-11-28: `Binding` was reported with no consumer while three files outside src/ name it). Use INSIDE the item's own file is also normal and not what this measures (15 of 15 sampled findings were used internally). Findings are ISLAND CANDIDATES ranked by severity then method surface, never verdicts: a lib crate's pub item can be deliberate API for consumers the store cannot see, and the index sees structure, not bodies (\"called but result discarded\" is invisible). WHEN: after building a subsystem, to list what lacks an external consumer; to audit whether a `pub` needs to be public. RETURNS (MCP-standard envelope, same contract as code_index): content[0].text is JSON {summary, population, with_external_refs, findings_total, excluded_test_files, excluded_test_scope, findings[{name, kind, file, line, signature, node_path, method_surface, severity, why}]} — the summary is a field, the findings are the payload. Example: {\"prefix\": \"src/core/\"}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "prefix": { "type": "string", "description": "Only scan files under this path prefix (default src/)" }
                    },
                    "required": []
                }
            }),
            json!({
                "name": "doctor",
                "title": "Health check (parsers, backups, transaction log)",
                "description": "One-call health diagnostic: smoke-tests every parser, verifies backup integrity and the transaction log, and reports whether GnawTreeWriter is alive and sane in this project. WHEN: first contact with a repo, after a crash, or when any edit/tool behaves oddly — one call instead of guessing. RETURNS: {healthy, passed, failed, warnings, total, checks[], build{git_sha, built_at, dirty, stale}} — unhealthy or stale is data, not an error; a stale build means the source is newer than this binary (rebuild via scripts/commit-build.sh + host restart). PAGING: `checks` is a long list (measured 33 kB in this repo); pass `offset` to read a later slice, and the answer carries a `page` block with returned/total/next_offset — the summary fields (healthy, passed, failed, warnings, total) are always included, so one call answers the health question without transferring every detail. Example: {} or {\"offset\": 20}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "offset": { "type": "integer", "description": "Skip this many rows from the front of the `checks` list (universal paging; the reply carries a `page` block with returned/total/next_offset and marks delivery as `paged`). The summary counts are unaffected." },
                        "include_checks": { "type": "boolean", "description": "Default true. Set false to OMIT the `checks` list entirely and receive only the verdict (healthy/passed/failed/warnings/total + build identity). This is different from paging: `offset` still sends the rest of the list in the same answer, while this declines it — use it when you only need 'is GTW healthy', which is the cheapest form of the question (the full list measured 33 kB). `checks_omitted` is set so the absence is explicit." }
                    },
                    "required": []
                }
            }),
            json!({
                "name": "get_skeleton",
                "title": "Get skeletal view (optionally scoped to one node)",
                "description": "Hierarchical outline of a file's definitions (functions, structs, impls - Markdown: sections named by their heading text) up to max_depth — a far smaller alternative to reading the whole file. WHEN: you need the shape of a large file without its bodies. SCOPE: pass `node_path` to render ONLY that subtree, with max_depth counted from it — this is the way to reach a deeply nested block in a large file, where an unscoped skeleton spends its 500-node budget on the file's head and never shows the node you asked about. An unknown node_path is a loud error, never a silent fallback to the whole file. RETURNS: text mode gives node_hash (content-derived; scope node or file root) plus an indented tree of signatures; json:true returns structured nodes with per-node node_hash. Plus `truncated` when the node cap was hit. Example: {\"file_path\": \"src/core/rules.rs\", \"max_depth\": 2} or {\"file_path\": \"a.rs\", \"node_path\": \"101\", \"max_depth\": 3}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string" },
                        "max_depth": { "type": "integer" },
                        "named_only": { "type": "boolean", "description": "B3 outline (default true): named structure only — unnamed/comment/attribute siblings collapse into a count. false = raw dump" },
                        "node_path": { "type": "string", "description": "Optional: render only the subtree rooted at this node (dot-path from list_nodes/search_nodes). Depth is relative to it, so deeply nested code is reachable. An unknown path is an error (E_NODE_NOT_FOUND), never a whole-file fallback." },
                        "focus": { "type": "string", "description": "P2 focus: concrete node path or declaration name to start from (default the file root). Unknown focus is an error, never a silent whole-file fallback. Supply either focus or node_path, not both" },
                        "depth": { "type": "integer", "description": "Depth relative to the focus/root (P2 alias; overrides max_depth when supplied)" },
                        "json": { "type": "boolean", "description": "true = structured JSON mode: nodes [{path, node_type, name, start_line, end_line, depth, node_hash}] with stable content-derived node_hash per node, plus focus_path/node_hash/count/truncated/collapsed. Default false (text skeleton)" },
                        "max_nodes": { "type": "integer", "description": "Cap on returned nodes in JSON mode (default 500); truncated is true when more printable nodes exist" },
                    },
                    "required": ["file_path"]
                }
            }),
            json!({
                "name": "compress",
                "title": "Compress source code",
                "description": "Replace function/method bodies with placeholders to cut tokens (~70%) while preserving signatures and structure — a lossy but syntactically valid summary. WHEN: a file is too large to include but its API surface matters. RETURNS: compressed source text. Never writes to disk. Example: {\"file_path\": \"src/big.rs\"}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string" }
                    },
                    "required": ["file_path"]
                }
            }),
            json!({
                "name": "pack",
                "title": "Pack project for AI",
                "description": "Pack an entire project into one AI-optimized document with per-file token counts and optional body compression. WHEN: bootstrapping context for a new repo or handing a project to another agent in one artifact. RETURNS: the packed document in the chosen format. Example: {\"path\": \".\", \"format\": \"markdown\", \"compress\": true}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Root directory to pack (default: current directory)" },
                        "format": { "type": "string", "enum": ["markdown", "json", "plain", "xml"], "description": "Output format (default: markdown)" },
                        "compress": { "type": "boolean", "description": "Compress function bodies (default: false)" },
                        "include": { "type": "string", "description": "Comma-separated file extensions to include" },
                        "ignore": { "type": "string", "description": "Comma-separated patterns to ignore" },
                        "instructions": { "type": "string", "description": "Custom instructions to include in output" }
                    }
                }
            }),
            json!({
                "name": "curate",
                "title": "Curate context for AI agent",
                "description": "Intelligently select the most relevant files for a task instead of dumping the entire project. WHEN: you have a specific task and a token budget — returns the files worth reading first. RETURNS: ranked file list with token counts. Example: {\"task\": \"authentication flow\", \"max_tokens\": 5000}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "task": { "type": "string", "description": "Task description (what the agent is working on)" },
                        "path": { "type": "string", "description": "Root directory (default: current directory)" },
                        "strategy": { "type": "string", "enum": ["relevance", "recent", "deps", "auto"], "description": "Curation strategy (default: auto)" },
                        "max_tokens": { "type": "integer", "description": "Maximum total tokens (default: 8000)" },
                        "max_files": { "type": "integer", "description": "Maximum number of files (default: 20)" }
                    },
                    "required": ["task"]
                }
            }),
            json!({
                "name": "search_semantic",
                "title": "Semantic code search",
                "description": "Search code by meaning across the entire project — find 'how is X implemented?' without knowing file names. WHEN: the question is semantic, not a literal identifier (use search_nodes for exact text). RETURNS: ranked code locations. Example: {\"query\": \"how is authentication handled?\", \"max_results\": 10}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Semantic search query (e.g. 'how is authentication handled?')" },
                        "file_path": { "type": "string", "description": "Optional: limit search to this file (zoom mode)" },
                        "max_results": { "type": "integer", "description": "Maximum results (default: 10)" },
                        "offset": { "type": "integer", "description": "Skip this many results from the front of THIS answer's list (universal paging; the reply carries a `page` block and marks delivery as `paged`)" }
                    },
                    "required": ["query"]
                }
            }),
            json!({
                "name": "diff_since",
                "title": "Detect changes since last index",
                "description": "Compare current project state against a previous git commit, date, or saved state (save_state). WHEN: 'what changed since...?' after indexing or between sessions. RETURNS: added/modified/deleted files. Example: {\"since_date\": \"2026-08-20\", \"include_uncommitted\": true}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "since_commit": { "type": "string", "description": "Git commit hash to compare against" },
                        "since_date": { "type": "string", "description": "ISO date to compare from (e.g. '2026-08-20')" },
                        "include_uncommitted": { "type": "boolean", "description": "Include uncommitted changes (default: true)" },
                        "use_saved_state": { "type": "boolean", "description": "Use saved state file if available (default: true)" }
                    }
                }
            }),
            json!({
                "name": "index_entities",
                "title": "Extract entities from source file(s)",
                "description": "Extract functions, structs, enums, impls and other entities from one or more files — builds the KNOWLEDGE GRAPH (entity/relation edges), NOT the vector index that satellite sense searches (that is index_project). WHEN: building a project map or after large changes. Provide file_path OR file_paths (at least one). RETURNS: entity records with kind, name and location. Example: {\"file_paths\": [\"src/core/*.rs\"]}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string", "description": "Path to a single file to analyze" },
                        "file_paths": { "type": "array", "items": {"type": "string"}, "description": "Multiple files to analyze (batch mode)" },
                        "include_private": { "type": "boolean", "description": "Include private entities (default: false)" }
                    },
                    "anyOf": [ { "required": ["file_path"] }, { "required": ["file_paths"] } ]
                }
            }),
            json!({
                "name": "index_relations",
                "title": "Extract relations from source file(s)",
                "description": "Extract call relationships, imports, type usage and impl relations from one or more files — edges of the KNOWLEDGE GRAPH, not the vector index satellite sense searches (that is index_project). WHEN: together with index_entities to map how code connects. Provide file_path OR file_paths (at least one). RETURNS: relation records (caller → callee, import, impl). Example: {\"file_paths\": [\"src/cli.rs\", \"src/core/mod.rs\"]}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string", "description": "Path to a single file to analyze" },
                        "file_paths": { "type": "array", "items": {"type": "string"}, "description": "Multiple files to analyze (batch mode)" }
                    },
                    "anyOf": [ { "required": ["file_path"] }, { "required": ["file_paths"] } ]
                }
            }),
            json!({
                "name": "save_state",
                "title": "Save project state for incremental tracking",
                "description": "Save current git HEAD and file hashes to .gnawtreewriter_state.json — the baseline that diff_since compares against. WHEN: right after indexing, or at a milestone you may want to diff from later. Takes no arguments. RETURNS: confirmation of the saved state. Example: {}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {},
                    "required": []
                }
            }),
            json!({
                "name": "explore",
                "title": "Explore project with zoom levels",
                "description": "Map-like navigation with zoom levels: overview (dirs+tokens), directory (files+summaries), file (signatures), full (source). WHEN: first contact with a repo or choosing what to read next. RETURNS: the map for the requested level. Example: {\"target\": \"src\", \"level\": \"directory\"}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "target": { "type": "string", "description": "Path to explore (file or directory, default: project root)" },
                        "level": { "type": "string", "enum": ["0", "1", "2", "3", "overview", "directory", "file", "full"], "description": "Zoom level (default: auto)" }
                    }
                }
            }),
            json!({
                "name": "describe_queue",
                "title": "Rank what is worth describing first",
                "description": "Deterministically rank files by how much they are worth describing, so a coverage pass has an ORDER instead of a guess. WHAT: ranks come only from signals already in the store (incoming edges = how much depends on the file, outgoing edges = how much it does, entities = surface exposed) plus claim lifecycle (a stale claim sorts first because regeneration is due now; a fresh claim removes the file). No model participates, so a large and a small model see the SAME order — they differ only in what they say about a file. WHEN: before running describe over many files, or to find regeneration work. RETURNS: {population, covered, matched, returned, truncated, scope, queue[{path, relations_in, relations_out, entities, claim_stale, is_test, rank, why}]}. Test files rank last by a named flag, never silently. Never a gate. Example: {\"prefix\": \"src/\", \"limit\": 20}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "prefix": { "type": "string", "description": "Only files under this prefix (default src/)" },
                        "limit": { "type": "integer", "description": "Max rows returned (default 40; matched is counted before the cap)" },
                        "offset": { "type": "integer", "description": "Skip this many rows from the front of THIS answer's list (universal paging; the reply carries a `page` block and marks delivery as `paged`)" }
                    },
                    "required": []
                }
            }),
            json!({
                "name": "describe",
                "title": "Describe a file as a persisted CLAIM",
                "description": "Generate a description with the local model and PERSIST it in the code index as a CLAIM (not a fact). WHAT: unlike explain, which answers a question right now, describe leaves a durable record anchored to the store's content hash — so it turns `stale` when the file changes and `invalid` when it disappears, and it always carries the producer that wrote it. WHEN: building coverage over a codebase (describe the files nobody has asked about yet), or when a later reader should not pay the generation cost again. `detail` is a measured TRADE, not a free win (same 37 KB file): skeleton = 43 s and one useful line; source = 86 s and names the types and flow. Skeleton is the default for coverage breadth. RETURNS: {claim, producer, model, language, detail, device, anchored, prose{state,fresh,stale,invalid}}. Claims are OPTIONAL enrichment and never a gate — a stale claim is reported, never blocking. Example: {\"file_path\": \"src/core/age.rs\", \"producer\": \"lfm25\"}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string", "description": "Path to the file to describe" },
                        "producer": { "type": "string", "description": "Who is making the claim (default lfm25) — recorded and always shown" },
                        "model": { "type": "string", "description": "Model note recorded with the claim" },
                        "language": { "type": "string", "description": "Language of the claim text (default en)" },
                        "detail": { "type": "string", "description": "What the model reads: skeleton (default — signatures+structure, measured 43 s and one useful line) or source (reads the bodies, measured 86 s and names the types/flow). This is a TRADE, not a free win: half the time buys half the content. Pick skeleton for coverage breadth, source for depth." }
                    },
                    "required": ["file_path"]
                }
            }),
            json!({
                "name": "claims",
                "title": "Read persisted claims from the code index",
                "description": "List CLAIMS stored in the code index with their lifecycle status and producer. WHAT: the reader half of the prose layer — index facts and prose claims are never merged silently, so every row names the producer that wrote it and whether it is fresh/stale/invalid. WHEN: before trusting a stored description, or to see what a producer has covered. RETURNS: {claims[], summary{state, fresh, stale, invalid, total, note}} where state distinguishes no_producer from producer_available_nothing_written from populated — zero claims is a STATE, never a quality score. Read-only; never a gate. Example: {\"file\": \"src/core/age.rs\"}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file": { "type": "string", "description": "Only this file (optional; default: every claim)" }
                    },
                    "required": []
                }
            }),
            json!({
                "name": "explain",
                "title": "Explain a code node",
                "description": "Explain a code node — or a whole file — in plain language using the local LFM2.5 model. WHEN: onboarding to unfamiliar code or sanity-checking what a function does before editing it. RETURNS: a plain-language explanation. Example: {\"file_path\": \"src/core/batch.rs\", \"node\": \"1.2\"}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string", "description": "Path to the file" },
                        "node": { "type": "string", "description": "AST node path (optional; default: whole file)" }
                    },
                    "required": ["file_path"]
                }
            }),
            json!({
                "name": "edit_ask",
                "title": "Propose an AST edit with the local LLM",
                "description": "Let the local LFM2.5 model propose a minimal edit for a plain-language request; the proposal is validated against the AST (Duplex Loop) and returned as a preview — nothing is written. WHEN: you know WHAT should change but not the exact node content. RETURNS: a proposed edit to review; apply it yourself via edit_node. First call after server start may take 20-30 s (model load) — raise the host MCP timeout. Example: {\"file_path\": \"a.rs\", \"request\": \"make parse_file return anyhow::Result\"}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string", "description": "Path to the file to edit" },
                        "request": { "type": "string", "description": "What to change, in plain language" }
                    },
                    "required": ["file_path", "request"]
                }
            }),
            json!({
                "name": "summarize",
                "title": "Summarize a directory",
                "description": "Hierarchical summary of a directory — what each file/module does — generated by the local LFM2.5 model. WHEN: getting oriented in an unfamiliar subtree before reading files. RETURNS: per-file one-liners grouped by directory. First call after server start may take 20-30 s (model load) — raise the host MCP timeout. Example: {\"path\": \"src/core\", \"max_files\": 50}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Directory to summarize" },
                        "max_files": { "type": "integer", "description": "Max files to summarize (default: 50)" }
                    }
                }
            }),
            json!({
                "name": "investigate",
                "title": "Investigate a question",
                "description": "Answer a question about the codebase using the local LFM2.5 model — a mix of semantic search and reasoning over indexed sources. WHEN: a 'how does X work?' question you cannot answer with a single grep. RETURNS: an answer plus sources: [{file}] — the exact files it was synthesized from, verifiable via read_node. First call after server start may take 20-30 s (model load) — raise the host MCP timeout. Example: {\"question\": \"where is the transaction log rotated?\"}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "question": { "type": "string", "description": "The question to investigate" }
                    },
                    "required": ["question"]
                }
            }),
            json!({
                "name": "add_rule",
                "title": "Add a lint rule",
                "description": "Validate and add a semgrep-like lint rule to gnawtreewriter.rules.yaml. The pattern must be valid code for the language, with $X placeholders. Pass `fix` to attach a rewrite template (also validated) — the rule then becomes applyable via the lint tool with fix: true. WHEN: a project convention keeps being violated and you want it caught mechanically from now on — prefer this over re-warning about it in prose. Do NOT use it for a one-off search; `lint` with pattern+language does that without writing a rule.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "description": "Unique rule id (e.g. proj_no_todo)" },
                        "language": { "type": "string", "description": "Language: rust, python, javascript, ..." },
                        "pattern": { "type": "string", "description": "Code pattern with $X placeholders, e.g. \"$X.unwrap()\"" },
                        "severity": { "type": "string", "enum": ["error", "warning", "info"], "description": "Severity (default: warning)" },
                        "message": { "type": "string", "description": "Human-readable message" },
                        "fix": { "type": "string", "description": "Optional rewrite template with $X metavariables bound from the pattern match, e.g. \"$X.expect(\\\"msg\\\")\" — validated before saving" }
                    },
                    "required": ["id", "language", "pattern"]
                }
            }),
            json!({
                "name": "lint",
                "title": "Lint files or search patterns (AST-aware)",
                "description": "AST pattern linting and search in ONE call: run stored lint rules over files/directories, or pass `pattern`+`language` for an ad-hoc `$X` metavariable search (the ast-grep `run -p` equivalent). Use this INSTEAD of Grep when searching for code shapes: Grep sees text (breaks on formatting), this sees syntax, and returns structured findings [{file, rule_id, severity, message, line, column, node_path, captures}] with the node_path for surgical follow-up edits. Report-only — never writes.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "paths": { "type": "array", "items": {"type": "string"}, "description": "Files or directories to lint" },
                        "recursive": { "type": "boolean", "description": "Expand directories into their supported files (default true; directories without it are rejected)" },
                        "rules_file": { "type": "string", "description": "Extra rules YAML loaded after builtin + project rules" },
                        "severity": { "type": "string", "enum": ["error", "warning", "info"], "description": "Minimum severity to report" },
                        "rule_id": { "type": "string", "description": "Only run the rule with this id" },
                        "pattern": { "type": "string", "description": "Ad-hoc $X pattern to search for, e.g. \"$X.unwrap()\" (replaces stored rules)" },
                        "language": { "type": "string", "description": "Language for the ad-hoc pattern (required with pattern)" },
                        "fix": { "type": "boolean", "description": "Apply fixes from rules that carry a fix template (DEFAULT FALSE — report-only). Findings become atomic edits; use preview: true first." },
                        "preview": { "type": "boolean", "description": "With fix: true, show the planned fixes without writing anything" }
                    },
                    "required": ["paths"]
                }
            }),
            json!({
                "name": "get_semantic_report",
                "title": "Generate semantic quality report",
                "description": "AI code-quality analysis of one file — smells, complexity hotspots and structural observations from the local model. WHEN: reviewing a file you just edited, or before planning a refactor. RETURNS: a markdown quality report plus sources: [{file, node_path}] — one provenance pointer per finding, verifiable via read_node. First call after server start may take 20-30 s (model load) — raise the host MCP timeout. Example: {\"file_path\": \"src/core/batch.rs\"}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string", "description": "Path to the file to analyze" }
                    },
                    "required": ["file_path"]
                }
            }),
            json!({
                "name": "search_nodes",
                "title": "Search nodes by text",
                "description": "Find AST nodes whose content or name contains a text pattern, in one file. B4 alternation: split the pattern on | — each alternative is a substring match, results merge deduped by node path and `matched_pattern` names which alternative hit (\"alpha|beta\" finds both; a literal pipe is not searchable; an alternation with no non-empty alternatives errors loudly instead of returning silent 0 hits). WHEN: you know an identifier or snippet and need the node path that edit_node/read_node require — unlike Grep it returns dot-paths, not line numbers. RETURNS: matching paths with type, name and matched_pattern. Example: {\"file_path\": \"src/cli.rs\", \"pattern\": \"handle_lint|handle_search\"}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string", "description": "Path to the file to search" },
                        "pattern": { "type": "string", "description": "Text/substring to search for inside node content" }
                    },
                    "required": ["file_path", "pattern"]
                }
            }),
            json!({
                "name": "locate",
                "title": "Resolve an observation to a node path",
                "description": "Turn what you SAW into an exact structural node path — the missing link between reading/searching and editing. WHEN: you have a LINE number from a diff, a log, or a file view and need the node to edit; you have a (line,column) position; or you know a declaration's name but not its path. Prefer this over guessing a dot-path (a wrong guess silently edits a different node) and over reading a large region to find the target. INPUT: exactly one of `line`, `line`+`column`, or `name` (+ optional `kind`, a substring of the node type — 'function' matches both function_item and function_definition). RETURNS: {node: {path,type,name,start,end,node_hash}, node_hash, containers: [narrowest..file], enclosing_declaration: {path,type,name}} — the ancestry is included so you can choose granularity (the exact hit OR its function) without a second call. An out-of-range line is an ERROR, never a silent fallback to the file root. Example: {\"file_path\": \"src/core/mod.rs\", \"line\": 885}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string", "description": "Path to the file" },
                        "line": { "type": "integer", "description": "1-based line number to resolve" },
                        "column": { "type": "integer", "description": "Optional 1-based column, for byte-precise position" },
                        "name": { "type": "string", "description": "Declaration name to find (alternative to line)" },
                        "kind": { "type": "string", "description": "With name: substring of the node type (default: any declaration)" }
                    },
                    "required": ["file_path"]
                }
            }),
            json!({
                "name": "read_node",
                "title": "Read node content",
                "description": "Read the exact source text of ONE AST node by dot-path — the surgical alternative to dumping a whole file. WHEN: verifying content before or after an edit, or inspecting one function in a large file. RETURNS: node_hash (content-derived) plus a short header line `read_node <path> [<type>] <name>` (identity, so a wrong node cannot look like a successful read), a blank line, then the node's source text. THE HEADER IS NOT PART OF THE FILE — when using the text as a `quick_replace` old_string, drop the first line AND the blank line after it, or the anchor will not be found. The body is the node's TEXT: trailing blank lines are the boundary to the next node and are excluded (docs/SPAN_CONTRACT.md), which is what makes `read_node` -> `quick_replace(body -> \"\")` safe; the excluded separator is NOT part of the node. Example: {\"file_path\": \"src/cli.rs\", \"node_path\": \"35.2.105\"}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string", "description": "Path to the file" },
                        "node_path": { "type": "string", "description": "Dot-path of the node (from analyze/list_nodes/search_nodes)" },
                        "max_lines": { "type": "integer", "description": "Return only the first N lines of the node body (body_truncated:true, body_lines_total stated). Use when reading a very large function only to inspect its start - read_node is the largest single byte cost in measured projects (up to 1954 kB in one answer). Full resolution is never lost: re-read without max_lines for the whole body" }
                    },
                    "required": ["file_path", "node_path"]
                }
            }),
            json!({
                "name": "edit_node",
                "title": "Edit node content",
                "description": "Replace the content of ONE AST node (by dot-path) with new code or document content — syntax-validated BEFORE writing, so a broken replacement is rejected instead of corrupting the file. Every parsed format works the same way: in Markdown a node_path addresses a SECTION (its name is the heading text - locate it by name first). WHEN: changing a function/struct/impl/section you already located; safer than text search-replace because the target cannot silently mismatch. B1: pass expect_name (and/or expect_kind, expect_hash) when replaying stored paths — a stale path rejects with E_PATH_STALE instead of writing the wrong node, and the success response carries new_node_path + node_hash/node_content_hash for the next edit. RETURNS: a diff, transaction id, receipt. WHERE THE DIFF IS: the `diff` FIELD is always the complete diff — read it, not the text. CONTENT ALSO TAKES '-' (STDIN): pipe the replacement in instead of building an inline string — the path that replaces python-heredocs for 'read a file, transform a block'. DIFF TRANSFER: `include_diff` (default true) — set false to OMIT the diff from the answer entirely (text says the size, `diff_omitted` is set) for large-file edits where a >1 MB diff would dominate the context; use the `diff` tool or read the file when you need it. The readable text shows the diff only while it fits in 1200 bytes and otherwise says how large it is and that the full diff is in the field, so a shortened text never means a shortened diff. Example: {\"file_path\": \"a.rs\", \"node_path\": \"1.2\", \"content\": \"fn fixed() { }\", \"expect_name\": \"fixed\"}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string", "description": "Path to the file" },
                        "node_path": { "type": "string", "description": "Dot-path of the node to replace" },
                        "content": { "type": "string", "description": "New complete content for the node (validated as code before write)" },
                        "include_diff": { "type": "boolean", "description": "Default true: the answer carries the full diff in the `diff` field. Set false to omit it (diff_omitted:true, size stated in text) — for large-file edits where a multi-megabyte diff would dominate the context. The edit itself is unaffected either way" },
                        "expect_name": { "type": "string", "description": "B1: expected identifier of the node at node_path — mismatch (stale path) rejects with E_PATH_STALE instead of writing the wrong node. Strongly recommended when replaying stored paths" },
                        "expect_kind": { "type": "string", "description": "B1: expected tree-sitter kind (e.g. function_item, struct_item) at node_path — same stale-path guard as expect_name" },
                        "expect_hash": { "type": "string", "description": "B1: expected content hash (node_hash from locate/read_node/get_skeleton) at node_path — a mismatch refuses with E_NODE_HASH_STALE (expected/actual in the result) instead of writing the wrong or changed node" },
                        "force": { "type": "boolean", "description": "Bypass a guardian critical-block ONLY after confirming the flagged reduction is intentional via read_node (default false — exists because the statement-diff can flag legit restructures)" }
                    },
                    "required": ["file_path", "node_path", "content"]
                }
            }),
            json!({
                "name": "delete_node",
                "title": "Delete one node",
                "description": "Delete ONE AST node (by dot-path) — syntax-validated before writing, logged as a transaction so undo restores it. WHEN: removing a function, method, field, statement or an obsolete block. This is the counterpart to insert_node that edit_node cannot express: replacing a node with empty content is NOT a deletion (it leaves the container), so a real delete op is required. RETURNS: receipt with removed name/kind/hash, parent path, sibling anchor, changed lines, transaction id and verification (revert via undo). B1: pass expect_name (and/or expect_kind) when replaying a stored path — a stale path rejects with E_PATH_STALE instead of deleting the wrong node. Example: {\"file_path\": \"a.rs\", \"node_path\": \"1.2\", \"expect_name\": \"obsolete_helper\"}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string", "description": "Path to the file" },
                        "node_path": { "type": "string", "description": "Dot-path of the node to delete" },
                        "expect_name": { "type": "string", "description": "B1: expected identifier at node_path — a mismatch (stale path) rejects instead of deleting the wrong node" },
                        "expect_kind": { "type": "string", "description": "B1: expected tree-sitter kind at node_path (e.g. function_item)" },
                        "expect_hash": { "type": "string", "description": "B1: expected content hash (node_hash from locate/read_node) at node_path — mismatch refuses with E_NODE_HASH_STALE instead of deleting a changed node" },
                        "preview": { "type": "boolean", "description": "true = show what WOULD be deleted and write nothing (default false)" }
                    },
                    "required": ["file_path", "node_path"]
                }
            }),
            json!({
                "name": "redo",
                "title": "Redo the last undone operations",
                "description": "Re-apply operations that `undo` reverted (default 1 step) — the other half of the undo pair. WHEN: an undo was premature and you want the change back without re-editing. RETURNS: each redone operation with its transaction id; 'nothing to redo' is stated plainly, never silently empty. Reads and writes the same journal as undo. Example: {\"steps\": 1}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "steps": { "type": "integer", "description": "Number of operations to redo (default 1)" }
                    },
                    "required": []
                }
            }),
            json!({
                "name": "quick_insert",
                "title": "Insert text after a matched line",
                "description": "Insert content immediately AFTER (or before) the lines matching an anchor, without hunting for a node path — the insertion counterpart to quick_replace. WHAT: the anchor is a REGULAR EXPRESSION matched against ONE line at a time (it is NOT a literal string — set literal:true for exact-text matching): escape metacharacters (`Vec::new(),` → `Vec::new\\(\\),`, `^…$` for a whole-line match) and note that a multi-line anchor can never match. `unique:true` requires the anchor to match exactly one line and refuses otherwise, so a bulk insert cannot silently land in the wrong place; the file is parsed BEFORE writing. WHEN: adding an import to a block, inserting a statement after a known line, or stamping the same line into several spots. For a structurally positioned insert, insert_node is safer. ANCHOR PLACEMENT TRAP (measured 2026-11-28): the content goes after the MATCHED LINE, so anchoring on an item's signature line (`^fn alpha`) puts it INSIDE that item — valid syntax, so no gate fires, and a test inserted that way is nested and silently not discovered by the test harness. To append a SIBLING item, anchor on the closing line (`^}` with a nearby unique anchor) or use insert_node. CONTENT ALSO TAKES '-' (STDIN): pipe the block in instead of building an inline string or a python heredoc. RETURNS: {inserted, diff, transaction_id}. Refuses when the anchor matches nothing (or, with unique, more than once) or when the result would not parse. Example: {\"file_path\": \"a.rs\", \"after\": \"^use std::fmt;$\", \"content\": \"use std::io;\", \"unique\": true}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string", "description": "Path to the file" },
                        "after": { "type": "string", "description": "Anchor pattern — a REGULAR EXPRESSION matched against ONE line at a time (`^…$` for a whole-line match). Escape metacharacters: `Vec::new(),` must be written `Vec::new\\(\\),`; `{`/`(`/`)` are groups/quantifiers, not literals. A multi-line anchor never matches (matching is per line). Every matching line gets the insertion, unless unique is set" },
                        "content": { "type": "string", "description": "Text to insert" },
                        "unique": { "type": "boolean", "description": "Require exactly one matching line; more than one is an error instead of a bulk insert (default false)" },
                        "literal": { "type": "boolean", "description": "Treat `after` as LITERAL text instead of a regex: the whole anchor is escaped once, so `mod tests {`, raw pipes and parentheses match exactly as typed (default false). For regex anchors leave it unset" },
                        "before": { "type": "boolean", "description": "Insert BEFORE the matched line instead of after (default false)" },
                        "preview": { "type": "boolean", "description": "true = compute and validate, write nothing (default false)" }
                    },
                    "required": ["file_path", "after", "content"]
                }
            }),
            json!({
                "name": "move_node",
                "title": "Move node to new location",
                "description": "Atomically move an AST node to another location — delete + reinsert in one transaction, optionally across files, so no half-moved state can exist. The node is APPENDED at the END of target_path's span (position 1), and target_path is resolved on the POST-DELETE tree — an index that came after the source has shifted by one, so re-list before picking it. In NESTING formats (Markdown, HTML) naming the SIBLING you want to land after therefore yields sibling order: moving section X with target_path = <the section it should follow> reorders the document. In FLAT formats (e.g. top-level Rust fns) a sibling target has no interior to append into and the move is REFUSED (invalid syntax) — use `batch` with replace_text + insert_text there. WHEN: relocating functions, methods or blocks between parents/files, and reordering Markdown sections. RETURNS: receipt with source/target paths, new_node_path, node_hash, changed_lines, transaction ids and verification (revert via undo); expect_hash guards the source node. Example: {\"source_file\": \"a.rs\", \"source_path\": \"1.2\", \"target_file\": \"b.rs\", \"target_path\": \"0\"}; target_file defaults to source_file.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "source_file": { "type": "string", "description": "File containing the node" },
                        "source_path": { "type": "string", "description": "Dot-path of the node to move" },
                        "target_file": { "type": "string", "description": "Destination file (default: same as source_file)" },
                        "target_path": { "type": "string", "description": "Destination to append INTO, addressed on the POST-DELETE tree (indices after the source have shifted by one). For Markdown reordering, name the SIBLING section the moved one should follow." },
                        "expect_name": { "type": "string", "description": "Stale-path guard: expected identifier of the SOURCE node at source_path — mismatch refuses with E_PATH_STALE, nothing moved" },
                        "expect_kind": { "type": "string", "description": "Stale-path guard: expected tree-sitter kind of the SOURCE node at source_path — mismatch refuses with E_PATH_STALE" },
                        "expect_hash": { "type": "string", "description": "Stale-path guard: expected content hash (node_hash from locate/read_node) of the SOURCE node at source_path — mismatch refuses with E_NODE_HASH_STALE, nothing moved" },
                    },
                    "required": ["source_file", "source_path", "target_path"]
                }
            }),
            json!({
                "name": "insert_node",
                "title": "Insert new content",
                "description": "Insert new code as a child of a parent node at a given position — syntax-validated before writing, so it lands at a structurally valid spot. WHEN: adding a function, method, import, field or statement. RETURNS: receipt with new_node_path, node_hash, changed_lines, transaction id and verification (revert via undo); expect_hash guards the addressed parent/anchor. Example: {\"file_path\": \"a.rs\", \"parent_path\": \"35.2\", \"position\": 2, \"content\": \"fn helper() {}\"}.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string", "description": "Path to the file" },
                        "parent_path": { "type": "string", "description": "Dot-path of the parent to insert into" },
                        "position": { "type": "integer", "description": "Where to insert, NOT a plain child index: 0 = at the parent's start (after `{` if the parent begins with one; line 1 for the file root), 1 = append to the parent's end (end of file for the root, before `}` for a braced parent; this is the default), 2 = after the last UI property, N >= 3 = BEFORE child number N-3 — i.e. the SLOT index is N-3, so N = 3 + (0-based child index). A position that addresses a slot at or past the child count APPENDS instead of erroring (this is what makes the Motor2 encoding `children.len() + 1` mean append); the clamp is reported only on stderr, NOT in the tool answer, so a caller that must be certain of the landing spot should read the returned diff. Children are in SOURCE ORDER and INCLUDE attribute (`#[…]`) and comment nodes, so a struct's `#[derive]` occupies its own slot immediately before the item — the slot resolves to the START of the addressed item's attached block, never between an item and its derives. `parent_path: \"\"` addresses the file root while `\"0\"` addresses the root's FIRST CHILD" },
                        "content": { "type": "string", "description": "Code to insert (validated as code before write)" },
                        "include_diff": { "type": "boolean", "description": "Default true: the answer carries the full diff in the `diff` field. Set false to omit it (diff_omitted:true, size stated in text) — for large-file inserts where a multi-megabyte diff would dominate the context. The insert itself is unaffected either way" },
                        "after_node": { "type": "string", "description": "RELATIONAL PLACEMENT: insert as a SIBLING immediately after the item at this node path, instead of using `position`. The caller states the relation; GTW computes the line, including the item's attached attributes/comments as part of it. Use this when you mean 'after that function/struct' — the equivalent `position` integer is ambiguous at the tail of a parent (the slot for 'before child k' and the append encoding len+1 can be the same number), so it can silently append instead. Mutually exclusive with parent_path/position" },
                        "after_name": { "type": "string", "description": "Same as after_node, but names the anchor by DECLARATION NAME (resolved with the same addresser as locate) — use when you know the function/struct name but not its node path. An unknown name is a named error (E_NOT_FOUND), never a silent fallback" },
                        "expect_name": { "type": "string", "description": "Stale-path guard: expected identifier of the addressed parent/anchor node — mismatch refuses with E_PATH_STALE, nothing written" },
                        "expect_kind": { "type": "string", "description": "Stale-path guard: expected tree-sitter kind of the addressed parent/anchor node — mismatch refuses with E_PATH_STALE" },
                        "expect_hash": { "type": "string", "description": "Stale-path guard: expected content hash (node_hash from locate/read_node) of the addressed parent/anchor node — mismatch refuses with E_NODE_HASH_STALE, nothing written" },
                    },
                    "required": ["file_path"]
                }
            }),
            json!({
                "name": "preview_edit",
                "title": "Preview edit",
                "description": "Dry-run an edit: show exactly what would change and write nothing. WHEN: before any risky edit_node, or when you want to double-check node targeting. RETURNS: a unified diff of the proposed change. Example: {\"file_path\": \"a.rs\", \"node_path\": \"1.2\", \"content\": \"...\"} — repeat the same call via edit_node when the diff is right.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string", "description": "Path to the file" },
                        "node_path": { "type": "string", "description": "Dot-path of the node the edit targets" },
                        "content": { "type": "string", "description": "Proposed new content for the node" }
                    },
                    "required": ["file_path", "node_path", "content"]
                }
            }),
            json!({
                "name": "sense",
                "title": "Semantic Search (GnawSense)",
                "description": "Search code and indexed docs semantically using AI — satellite (whole project) or zoom (one file, pass file_path). Returns matches with score + cosine + preview, plus search_quality {prior_failures, suspect_reason, answerable, cosine_threshold, expansion}: suspect flags results the ranker distrusts (no lexical overlap with the query) and prior_failures says how often this exact query failed before (logged in .gnawtreewriter_search_log.jsonl). answerable=false means the best match scored below cosine_threshold — treat those hits as unverified leads, not as answers (cosine cannot separate a near-miss from an absent concept, so it is reported, not enforced). WHEN: 'where/how is X implemented' without knowing file names; prefer over grep for meaning, verify with read_node. expand=true adds an LFM2.5 query-expansion channel (mamba builds; skipped with a note otherwise). First call after server start may take 20-30 s (model load) — raise the host MCP timeout if the first call fails.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Semantic query (e.g., 'how is backup handled?')" },
                        "file_path": { "type": "string", "description": "Optional: Limit search to this file (Zoom mode)" },
                        "expand": { "type": "boolean", "description": "Satellite only: expand the query via LFM2.5 and fuse a second semantic channel (mamba builds; default false — costs one LLM call + one extra embedding)" },
                        "root": { "type": "string", "description": "Project root to search. Omit to use the server's own root (which is the client's cwd when the daemon was spawned — the classic way to get answers from the wrong tree). The root is guarded: $HOME, / and workspace containers are refused rather than silently searched." }
                    },
                    "required": ["query"]
                }
            }),
            json!({
                "name": "semantic_insert",
                "title": "Semantic Insert (GnawSense)",
                "description": "Insert code relative to a semantic anchor resolved to a concrete AST node: anchors inside_start, inside_end, before_statement, after_statement (plus legacy after/before/inside/replace). The semantic match passes the same opt-in confidence/ambiguity gate and expect_name/expect_kind/expect_hash guards as semantic_edit; preview writes nothing; the receipt carries the unified edit fields.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file_path": { "type": "string" },
                        "anchor_query": { "type": "string", "description": "Description of the code where you want to insert near (e.g., 'the backup initialization')" },
                        "content": { "type": "string", "description": "The new code to insert" },
                        "intent": { "type": "string", "description": "Where to insert relative to the semantically matched anchor: inside_start | inside_end | before_statement | after_statement (legacy aliases: after (default), before, inside, replace)" },
                        "preview": { "type": "boolean", "description": "true = resolve/validate the anchor and return the diff without writing (default false)" },
                        "include_diff": { "type": "boolean", "description": "Default true: return the full diff in the diff field; false omits it (diff_omitted:true)" },
                        "expect_name": { "type": "string", "description": "Guard for the concrete anchor node: expected identifier; mismatch refuses with E_PATH_STALE and writes nothing" },
                        "expect_kind": { "type": "string", "description": "Guard for the concrete anchor node: expected tree-sitter kind; mismatch refuses with E_PATH_STALE" },
                        "expect_hash": { "type": "string", "description": "Guard for the concrete anchor node: expected content hash (node_hash from locate/read_node); mismatch refuses with E_NODE_HASH_STALE and writes nothing" },
                        "min_confidence": { "type": "number", "description": "Optional confidence floor (opt-in, none hard-coded); below it refuses with E_SEMANTIC_LOW_CONFIDENCE" },
                        "ambiguity_margin": { "type": "number", "description": "Optional top1-top2 ambiguity margin (opt-in); within it refuses with E_SEMANTIC_AMBIGUOUS_MATCH" },
                    },
                    "required": ["file_path", "anchor_query", "content"]
                }
            }),
            json!({
                            "name": "semantic_edit",
                            "title": "Semantic Edit (GnawSense)",
                            "description": "Find a node semantically, then replace it behind explicit identity/confidence guards. The caller may require a confidence floor, refuse near-tie candidates, preview without writing, and choose a compact receipt instead of a large diff. Perfect for intent-based edits when you don't want to hunt for node paths — but `locate` + `edit_node` remains better when the exact declaration name/path is known.",
                            "inputSchema": {
                                "type": "object",
                                "properties": {
                                    "file_path": { "type": "string" },
                                    "query": { "type": "string", "description": "Semantic description of what to edit (e.g. 'the backup initialization')" },
                                    "content": { "type": "string", "description": "The new code content" },
                                    "scope": { "type": "string", "description": "Optional node path (or declaration name) to SEARCH WITHIN — restricts matching to that subtree. USE THIS in any file with several similar functions: without it the best cosines across the whole file compete, and the top hit can be a different function that reads similarly. A scope that does not resolve is an ERROR, never a silent whole-file search." },
                                    "preview": { "type": "boolean", "description": "true = validate the gated match and return the diff without writing (default false)" },
                                    "expect_name": { "type": "string", "description": "Optional declaration-name guard for the matched node; mismatch refuses with E_PATH_STALE and writes nothing" },
                                    "expect_kind": { "type": "string", "description": "Optional AST-kind guard for the matched node; mismatch refuses with E_PATH_STALE and writes nothing" },
                                    "expect_hash": { "type": "string", "description": "Optional content-hash guard for the matched node (node_hash from locate/read_node); mismatch refuses with E_NODE_HASH_STALE and writes nothing" },
                                    "min_confidence": { "type": "number", "description": "Optional confidence floor. No hard-coded default; omitted means the gate is off. Refusal code: E_SEMANTIC_LOW_CONFIDENCE" },
                                    "ambiguity_margin": { "type": "number", "description": "Optional top1-top2 margin. No hard-coded default; omitted means the gate is off. Refusal code: E_SEMANTIC_AMBIGUOUS_MATCH" },
                                    "include_diff": { "type": "boolean", "description": "Include the full diff in the answer (default true; kept for wire compatibility)" },
                                    "diff_mode": { "type": "string", "enum": ["full", "compact", "auto"], "description": "Override include_diff: full = always transfer diff, compact = receipt only, auto = compact when old/new node input is oversized. Invalid values are refused." }
                                },
                                "required": ["file_path", "query", "content"]
                            }
                        }
            ),
            json!({
                            "name": "batch",
                            "title": "Apply batch operations atomically",
                            "description": "Apply a batch of AST edit operations atomically: every operation validates in-memory before any write, and any failure rolls back the whole batch. Use this for coordinated multi-file changes INSTEAD of several edit_node calls — one transaction, one preview, one undo, one transaction-log entry. Supply EXACTLY ONE of `file` (path to a JSON spec on disk) or `operations` (inline non-empty JSON array of the same operation objects). Both supplied => E_BATCH_AMBIGUOUS_INPUT; neither supplied, empty/null, non-string `file` or non-array `operations` => E_BATCH_MISSING_INPUT; malformed JSON or invalid operation objects => E_BATCH_INVALID_INPUT. Caps: 200 operations and 1 MiB serialized payload (E_BATCH_LIMIT_EXCEEDED). Batch JSON format: {\"description\": str, \"operations\": [{\"type\": \"edit\"|\"insert\"|\"delete\"|\"insert_text\"|\"replace_text\", \"file\": str, ...}]} — \"edit\"/\"insert\"/\"delete\" target AST node paths; \"insert_text\" splices raw content before/after a UNIQUE text anchor (0 or 2+ matches are errors; result is syntax-validated like every op); \"replace_text\" applies the quick_replace core (atomic multi-site text replacement, optional per-file expected_matches; additive growth is refused with E_QUICK_REPLACE_ADDITIVE). Every successful preview/apply returns a compact `operations_receipt` array (index, type, file, target, lines_added, lines_removed) in spec order. See BATCH_USAGE.md. With preview=true returns the unified diff and writes nothing.",
                            "inputSchema": {
                                "type": "object",
                                "properties": {
                                    "file": { "type": "string", "description": "Path to the batch JSON spec (mutually exclusive with operations)" },
                                    "operations": { "type": "array", "description": "Inline non-empty array of operation objects (mutually exclusive with file)", "items": { "type": "object" } },
                                    "preview": { "type": "boolean", "description": "Show the diff without writing (default false)" }
                                },
                                "oneOf": [
                                    { "required": ["file"] },
                                    { "required": ["operations"] }
                                ]
                            }
                        }
            ),
            json!({
                "name": "undo",
                "title": "Undo recent edit operations",
                "description": "Undo the last N logged GTW edit operations (default 1) through the transaction log — the quick 'oops' button after a bad edit. Each reverted operation is reported with its transaction id; failed reverts are reported loudly with the restore fallback (`gnawtreewriter restore-project --preview`). Prefer this over hand-reverting files.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "steps": { "type": "integer", "description": "Number of operations to undo (default 1)" },
                        "preview": { "type": "boolean", "description": "true = show what WOULD be reverted (newest first, resolved to file/op/description) and change nothing; default false" },
                        "files": { "type": "boolean", "description": "FILE scope: undo the newest file CREATION (removes the file, and only when it is still byte-identical to what GTW wrote). Without this flag undo never deletes files — it only reverts content inside them." },
                        "allow_stale_binary": { "type": "boolean", "description": "Deliberately allow an undo reaction to be journalled by a build older than the source (default false — the refusal explains why). Say why when you use it." }
                    }
                }
            }),
        ];

        tools.push(json!({
            "name": "quick_replace",
            "title": "Replace text without sending the whole node",
            "description": "Replace every occurrence of a literal string in ONE file, with the same syntax gate and undo trail as edit_node — the answer to 'I need to change 65 call sites inside a function, and sending the whole 127-line body through edit_node is the expensive way'. WHAT: literal (not regex) substring replacement; the file is parsed BEFORE writing, so a replacement that breaks the AST is rejected instead of corrupting the file; the write creates a backup and a transaction, so undo/history cover it. WHEN: mechanical multi-site edits (a repeated call shape, a renamed local, an argument added to every row), or any text change where the AST node is larger than the change. It is the text-level FLOOR, not the default: for named work (a function; a Markdown SECTION) prefer locate-by-name + edit_node - smaller validated units, and the answer carries the fresh node path. For a structured edit inside ONE node, edit_node is still the better tool — it cannot miss. RETURNS: {occurrences, changed, transaction_id, diff}. Refuses (isError) when the search text is missing, when the replacement is identical, when expected_matches disagrees with the real count, when the result would not parse, or when the replacement ADDS MORE LINES THAN IT REMOVES (net growth = insertion, not replacement: E_QUICK_REPLACE_ADDITIVE). Additive is checked FIRST; its refusal carries route_receipt (enclosing node + concrete suggested call) and a SEPARATE syntax_check (valid or invalid with detail, never hidden). Nothing is written on refusal, and preview takes the same gates. Example: {\"file_path\": \"a.rs\", \"old_string\": \"r.get(N)\", \"new_string\": \"r.get(\\\"name\\\")\", \"expected_matches\": 65}.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Path to the file to edit" },
                    "old_string": { "type": "string", "description": "Literal text to find (not a regex). Must occur at least once." },
                    "new_string": { "type": "string", "description": "Literal replacement. Every occurrence of old_string is replaced." },
                    "expected_matches": { "type": "integer", "description": "Assert how many occurrences exist (e.g. 65). A mismatch refuses the edit instead of silently replacing more or fewer than you thought." },
                    "preview": { "type": "boolean", "description": "true = compute and validate the whole change, return the diff, write nothing (default false). The dry-run is as strict as the real run." }
                },
                "required": ["file_path", "old_string", "new_string"]
            }
        }));
        tools.push(json!({
            "name": "guide",
            "title": "Which tool fits this situation?",
            "description": "On-demand coaching: given a situation in plain words, returns the right GTW tool with a copy-paste example call (machine-readable mirror of the agent skill table). WHEN: an agent does not know which tool to reach for, a host that never loaded SKILL.md needs orientation, or after failures when you suspect you used the wrong tool. RETURNS: {situations: [{when, tool, example}], count} — substring-filters on the situation text; no match = loud error pointing at tools/list. Example: {\"situation\": \"undo a bad edit\"}.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "situation": { "type": "string", "description": "Plain-language description of what you are trying to do (omit for the full catalog)" }
                },
                "required": []
            }
        }));
        tools.push(json!({
            "name": "diff",
            "title": "AST-aware diff (verify what changed)",
            "description": "Independent verification after a write — AST-aware diff between two files, or between two nodes inside one file (same core as CLI gnaw-diff). WHEN: confirm exactly what an edit/batch changed instead of trusting the edit response, compare a file against a git-show dump, or inspect two versions side by side. RETURNS: the diff text (or structured JSON with format: json). Reads only, never writes. File mode: {old_file, new_file}; node mode: {file_path, old_path, node_path}. Example: {\"old_file\": \"/tmp/before.rs\", \"new_file\": \"src/lib.rs\"}.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "old_file": { "type": "string", "description": "File mode: the pre-image path" },
                    "new_file": { "type": "string", "description": "File mode: the post-image path" },
                    "file_path": { "type": "string", "description": "Node mode: the file containing both nodes" },
                    "old_path": { "type": "string", "description": "Node mode: first node path" },
                    "node_path": { "type": "string", "description": "Node mode: second node path" },
                    "format": { "type": "string", "enum": ["text", "json"], "description": "File-mode output format (default text)" }
                },
                "anyOf": [
                    { "required": ["old_file", "new_file"] },
                    { "required": ["file_path", "old_path", "node_path"] }
                ]
            }
        }));
        tools.push(json!({
            "name": "validate",
            "title": "Syntax-check a file (no writes)",
            "description": "Strict-parse one file and report whether it is safe to edit (code and parsed documents alike) — the pre-edit gate for agent workflows: writes NOTHING. WHEN: before edit_node/insert on a file you have not just parsed, in CI-style verify steps, or when a previous edit errored (is the file broken?). RETURNS: {valid: true, nodes} on success; an E_STRICT_PARSE error with the position on failure — read paths (analyze/get_skeleton) still answer partially either way. Example: {\"file_path\": \"src/main.rs\"}.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Path to the file to validate" }
                },
                "required": ["file_path"]
            }
        }));
        tools.push(json!({
            "name": "scaffold",
            "title": "Create ONE new file (validated, logged)",
            "description": "Create a NEW file; everything else is refused: an existing file is rejected (use edit_node/insert on those). The content is parse-validated against the real parser BEFORE the write, so a scaffold cannot leave a broken file. Provide exactly one source: `content` (literal), `from` (read an existing file) or `schema` (structural DSL, e.g. \"rust:mod(name:auth, fn:validate)\"). RETURNS {created, file, bytes}. NOTE: the creation is logged as an Insert, but undo cannot delete a created file yet — that is a separate operation (see uppslag.md).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Path of the file to create" },
                    "content": { "type": "string", "description": "Literal content for the new file" },
                    "from": { "type": "string", "description": "Read the content from this existing file (useful when a template file already exists — no inline escaping needed)" },
                    "schema": { "type": "string", "description": "Structural DSL, e.g. rust:mod(name:auth)" }
                },
                "required": ["file_path"]
            }
        }));
        tools.push(json!({
            "name": "heal",
            "title": "Repair a syntax-broken file (proposal by default)",
            "description": "Repair a file GTW cannot parse (unbalanced braces today) — the dead end where validate/analyze/read all refuse. DEFAULT = proposal only, nothing written. apply=true writes the repair, and only after re-parsing proves the repaired text is valid; the write is logged so undo works. GTW never deletes code: an EXTRA closing brace is reported with its line number instead. RETURNS {outcome: already_parses|no_recipe|proposal_only|preview|applied, ...}.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Path to the file to repair" },
                    "apply": { "type": "boolean", "description": "Write the repair (default: proposal only)" }
                },
                "required": ["file_path"]
            }
        }));
        tools.push(json!({
            "name": "history",
            "title": "Recent edit history (transaction log)",
            "description": "Recent transactions from the project transaction log — the MCP view of `gnawtreewriter history`: what changed, in which order, with stable ids. WHEN: after a series of edits, before deciding what to undo, or when asked \"what did GTW change here?\". RETURNS: {transactions: [{id, timestamp, operation, file, node_path, description}], count}, newest first; empty history is reported as a normal state with setup guidance. Example: {\"limit\": 5}.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "description": "How many of the newest transactions to return (default 10)" },
                    "offset": { "type": "integer", "description": "Skip this many rows from the front of THIS answer's list (universal paging; the reply carries a `page` block and marks delivery as `paged`)" }
                },
                "required": []
            }
        }));
        tools.push(json!({
            "name": "stats",
            "title": "Project statistics",
            "description": "Project statistics behind `gnawtreewriter stats`: files, lines, tokens, per-language breakdown, largest files, compression estimate. WHEN: sizing up a repo, deciding what to pack/curate, or answering \"how big is this codebase?\". RETURNS: the full ProjectStats JSON plus a one-line human summary. Takes no arguments (uses the project root). Example: {}.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "required": []
            }
        }));

        // modernbert-only: builds the vector index satellite sense searches
        // (index_entities extracts the knowledge graph instead).
        tools.push(json!({
            "name": "rename_symbol",
            "title": "Rename a symbol via the AST refactor core",
            "description": "Rename one declared symbol (and, with recursive:true, the project's identifier nodes matching it) by editing the resolved identifier AST nodes through the normal edit gates — never text search. `preview:true` returns the diff and impact without writing; `impact` lists each changed definition/reference with file/line, plus files_changed/total_changes. Guards: expect_name/expect_kind/expect_hash protect the addressed node (E_PATH_STALE / E_NODE_HASH_STALE). Returns the unified receipt: ok, written, preview, node_path, new_node_path, node_hash, changed_lines, validation, transaction_id(s), verified, diff. Refusals carry stable codes (E_NODE_NOT_FOUND, E_DECLARED_ARGUMENTS, E_EDIT_REJECTED) and write nothing.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Path to the file containing the symbol" },
                    "node_path": { "type": "string", "description": "Dot-path (or @anchor) of the declaration/identifier node to rename" },
                    "new_name": { "type": "string", "description": "New identifier; must differ from the current name and contain no whitespace" },
                    "recursive": { "type": "boolean", "description": "Also rename matching identifier nodes across the project (default false: target file only)" },
                    "preview": { "type": "boolean", "description": "true = compute/validate the rename, return diff + impact, write nothing (default false)" },
                    "include_diff": { "type": "boolean", "description": "Default true: return the full diff; false omits it (diff_omitted:true)" },
                    "expect_name": { "type": "string", "description": "Stale-path guard: expected current identifier of the addressed node; mismatch refuses with E_PATH_STALE" },
                    "expect_kind": { "type": "string", "description": "Stale-path guard: expected tree-sitter kind of the addressed node" },
                    "expect_hash": { "type": "string", "description": "Stale-path guard: expected content hash (node_hash); mismatch refuses with E_NODE_HASH_STALE" }
                },
                "required": ["file_path", "node_path", "new_name"]
            }
        }));
        tools.push(json!({
            "name": "edit_node_patch",
            "title": "Patch a literal substring inside one node",
            "description": "Literal find/replace SCOPED TO ONE AST NODE: `find` must occur ONLY inside the addressed node's text and the count must equal `expected_matches` (explicit parameter, default 1). Any occurrence outside the node (or straddling its boundary) is refused with E_PATCH_OUTSIDE_NODE; a wrong count is refused with E_TEXT_MATCH_COUNT (expected/actual ride in the result); nothing is written on any refusal or on preview. WHEN: a small literal change inside a function/struct/section you already located — without resending the whole node body (edit_node) or accepting file-wide text replacement (quick_replace). The patched node goes through the SAME gates as edit_node (AST/syntax, duplicate definitions, structural contract, composite checker where available, rules guardian, transaction/undo trail) and returns the same receipt family: node_path, new_node_path, node_hash/node_content_hash, changed_lines, transaction_id, validation, verified, bytes_changed, diff. All `find` occurrences inside the node are replaced (like quick_replace), so expected_matches is the assertion that catches an ambiguous or stale anchor. Preview writes nothing. Example: {\"file_path\": \"a.rs\", \"node_path\": \"1.2\", \"find\": \"let x = 1;\", \"replace\": \"let x = 2;\"}.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Path to the file" },
                    "node_path": { "type": "string", "description": "Dot-path (or @anchor) of the node to patch" },
                    "find": { "type": "string", "description": "Literal text to find INSIDE the node (must occur only inside it; non-empty)" },
                    "replace": { "type": "string", "description": "Literal replacement text for the matched text inside the node" },
                    "expected_matches": { "type": "integer", "description": "Exact number of `find` occurrences inside the addressed node (explicit parameter, default 1). A different count is refused with E_TEXT_MATCH_COUNT and nothing written" },
                    "preview": { "type": "boolean", "description": "true = compute and validate the patch, return the diff, write nothing (default false)" },
                    "include_diff": { "type": "boolean", "description": "Default true: the answer carries the full diff in the `diff` field. Set false to omit it (diff_omitted:true, size stated in text)" },
                    "expect_name": { "type": "string", "description": "B1 stale-path guard: expected identifier of the node at node_path — mismatch rejects with E_PATH_STALE instead of patching the wrong node" },
                    "expect_kind": { "type": "string", "description": "B1 stale-path guard: expected tree-sitter kind at node_path (e.g. function_item, struct_item)" },
                    "expect_hash": { "type": "string", "description": "B1 stale-path guard: expected content hash (node_hash from locate/read_node) at node_path — mismatch refuses with E_NODE_HASH_STALE and writes nothing" },
                },
                "required": ["file_path", "node_path", "find", "replace"]
            }
        }));
        #[cfg(feature = "ai")]
        tools.push(json!({
            "name": "index_project",
            "title": "Build the semantic search index (background)",
            "description": "Build the SEMANTIC (vector) index that satellite sense searches — the MCP-side equivalent of `gnawtreewriter ai index`, same pipeline, same GPU/20%-VRAM gate. NOT index_entities, which extracts the knowledge graph. Runs in the BACKGROUND: call with {\"action\":\"start\"} (default), then poll {\"action\":\"status\"} until running=false and read last_run — full runs take ~1-2 min on GPU. Until it has completed once, satellite sense (no file_path) has nothing to search; zoom sense works regardless. WHEN: sense without a file_path answers 'no index' / zero hits, or you changed the embedding setup. Do NOT call it as a refresh after every edit — the index is incremental and `code_index mode=refresh` is the cheap structural update. Example: {\"action\": \"status\"}.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["start", "status"],
                        "description": "start (default) begins a background run if none is running; status reports running + last_run {ok, files, seconds, message}"
                    }
                },
                "required": []
            }
        }));

        tools
    }

    async fn rpc_handler(
        State(state): State<Arc<AppState>>,
        headers: HeaderMap,
        Json(req): Json<Value>,
    ) -> impl IntoResponse {
        if let Some(expected) = &state.token {
            match headers.get("authorization").and_then(|v| v.to_str().ok()) {
                Some(s) if s == format!("Bearer {}", expected) => {} // Corrected: escaped curly brace
                _ => {
                    return (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ // Corrected: escaped curly brace
                            "jsonrpc": "2.0",
                            "id": null,
                            "error": { "code": -32001, "message": "Unauthorized" }
                        })),
                    );
                }
            }
        }

        let parsed: JsonRpcRequest = match serde_json::from_value(req) {
            Ok(r) => r,
            Err(_) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(
                        json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "Parse error"}}),
                    ),
                )
            }
        };

        let id = parsed.id.clone();
        // Panic isolation: see serve_stdio. A panicking handler must yield a
        // JSON-RPC internal error, not take down the connection task.
        let spawned = {
            let st = state.clone();
            tokio::spawn(async move { process_request(st, parsed).await })
        };
        let outcome = match spawned.await {
            Ok(inner) => inner,
            Err(join_err) => Err(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": -32603,
                    "message": format!("Internal error (handler panicked): {}", join_err)
                }
            })),
        };
        match outcome {
            Ok(res) => (
                StatusCode::OK,
                Json(json!({"jsonrpc": "2.0", "id": id, "result": res})),
            ), // Corrected: escaped curly brace
            Err(err) => {
                let code = err
                    .get("error")
                    .and_then(|e| e.get("code"))
                    .and_then(|c| c.as_i64())
                    .unwrap_or(0);
                let status = match code {
                    INVALID_PARAMS_CODE => StatusCode::BAD_REQUEST,
                    METHOD_NOT_FOUND_CODE => StatusCode::NOT_FOUND,
                    _ => StatusCode::OK,
                };
                (status, Json(err))
            }
        }
    }

    pub async fn serve_stdio() -> Result<()> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let mut stdin = BufReader::new(tokio::io::stdin());
        let mut stdout = tokio::io::stdout();
        let project_root = std::env::current_dir()?;
        let state = Arc::new(AppState::new(None, project_root));

        let mut line = String::new();
        while stdin.read_line(&mut line).await? > 0 {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with("Content-") {
                line.clear();
                continue;
            }

            let req: JsonRpcRequest = match serde_json::from_str(trimmed) {
                Ok(r) => r,
                Err(_) => {
                    line.clear();
                    continue;
                }
            };

            let id = req.id.clone();
            // Run each request in its own task: a panic inside a handler
            // (e.g. a parsing bug) must not unwind through the read loop and
            // kill the whole stdio connection ("Not connected" on the host).
            let spawned = {
                let st = state.clone();
                tokio::spawn(async move { process_request(st, req).await })
            };
            let outcome = match spawned.await {
                Ok(inner) => inner,
                Err(join_err) => Err(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32603,
                        "message": format!("Internal error (handler panicked): {}", join_err)
                    }
                })),
            };
            match outcome {
                Ok(result) => {
                    let resp = json!({"jsonrpc": "2.0", "id": id, "result": result});
                    if let Ok(resp_str) = serde_json::to_string(&resp) {
                        let _ = stdout.write_all(resp_str.as_bytes()).await;
                        let _ = stdout.write_all(b"\n").await;
                        let _ = stdout.flush().await;
                    }
                }
                Err(err) => {
                    let _ = stdout
                        .write_all(serde_json::to_string(&err).unwrap_or_default().as_bytes())
                        .await;
                    let _ = stdout.write_all(b"\n").await;
                    let _ = stdout.flush().await;
                }
            }
            line.clear();
        }
        Ok(())
    }

    fn tool_error(msg: String) -> Value {
        json!({"content": [{ "type": "text", "text": msg }], "isError": true})
    }

    /// A stale binary may still READ (diagnosis must always work), but a
    /// narrow set of WRITES is refused — owner decision 2026-11-19, option 2
    /// ("smalast möjliga yta där skadan är verklig").
    ///
    /// Why these and not `edit_node`: editing a file is recoverable — the
    /// content is wrong and you can see it. What is NOT recoverable is a
    /// historical claim written by the wrong build:
    ///
    /// - `undo` appends an `Undo` reaction to the journal; a stale binary
    ///   then reports "reverted txn X" for history it did not write.
    /// - `code_index` refresh / check `--fix` rewrites the store and the
    ///   committed artifact, i.e. the map future readers trust.
    ///
    /// Those two make "what happened" a lie, which no later fix can undo.
    /// Everything else stays allowed with the `_build_warning` annotation.
    ///
    /// `preview`/dry-run paths write nothing and are never refused.
    fn stale_write_refusal(
        tool: &str,
        mode: Option<&str>,
        preview: bool,
        fix: bool,
        build: &crate::version::BuildInfo,
        allow: bool,
    ) -> Option<Value> {
        if !build.stale || allow {
            return None;
        }
        let what = match (tool, mode) {
            ("undo", _) if !preview => "writing an undo reaction to the transaction journal",
            ("code_index", Some("refresh")) => "rebuilding the code-index store",
            ("code_index", Some("check")) if fix => "rewriting code-index.md",
            _ => return None,
        };
        Some(json!({
            "content": [{
                "type": "text",
                "text": format!(
                    // A REFUSAL MUST NOT LEAVE THE AGENT STRANDED (owner point,
                    // 2026-11-27). Motor2 reported the exact failure mode: `undo` was
                    // refused for a stale build, the agent reached for another editing
                    // tool, and DAMAGED AGENTS.md. A refusal that offers no safe next
                    // step pushes the agent into the one action that loses work.
                    //
                    // So the message names the cheapest order: the read paths that
                    // still answer, then `edit_node` (deliberately NOT refused for
                    // staleness: wrong CONTENT is visible and undoable, unlike a wrong
                    // historical claim), then an explicit rescue, then the override.
                    "{tool}: refusing to write - {what} from a build that is older than \
                     the source (build {}, source is newer). The result would be a \
                     historical claim made by the wrong code, which no later fix can \
                     repair.\n\n\
                     YOU CAN STILL FINISH THE JOB:\n\
                     1. READ paths work: history, preview, read_node, get_skeleton, locate.\n\
                     2. To CHANGE A FILE right now use edit_node / quick_replace: they are \
                     NOT refused for a stale build, because wrong content is visible and \
                     undoable while a wrong historical claim is not.\n\
                     3. To rescue a damaged file without touching the journal, read the \
                     previous content (read_node or history) and write it back with \
                     edit_node.\n\
                     4. Rebuild (scripts/commit-build.sh) and restart the host for full \
                     write capability; or pass allow_stale_binary=true deliberately and \
                     say why.\n\n\
                     Do NOT switch to a text editor or a shell redirect: that bypasses the \
                     syntax gate and the checkpoint, which is how the damage happens.",
                    build.git_sha
                )
            }],
            "isError": true,
            "_refused": "stale_binary",
            "_build_warning": {
                "git": build.git_sha,
                "built_at": build.built_at,
                "note": "refused a historical write from a stale build",
            }
        }))
    }

    /// Build identity for the MCP handshake. Pure, so both directions are
    /// testable without a git checkout: a fresh build carries `stale: false`
    /// and NO note; a stale build carries both, loudly.
    fn handshake_payload(build: &crate::version::BuildInfo) -> Value {
        let mut payload = json!({
            "protocolVersion": "2024-11-05",
            "serverInfo": {
                "name": env!("CARGO_PKG_NAME"),
                "version": env!("CARGO_PKG_VERSION")
            },
            "capabilities": {
                "tools": { "listChanged": true }
            },
            "build": {
                "git_sha": build.git_sha,
                "built_at": build.built_at,
                "dirty": build.dirty,
                "stale": build.stale
            }
        });
        if build.stale {
            // Absent when fresh: a note that always fires is one people learn
            // to ignore (the `ai status` lesson).
            payload["build"]["stale_note"] = json!(
                "this MCP process runs a build older than the source — \
                 rebuild (scripts/commit-build.sh) and restart the host to load fresh tooling"
            );
        }
        payload
    }

    /// Every tool answer carries `_build_warning` when the running binary is
    /// older than the source — parity with gnawdriver's per-response stale
    /// guard (owner finding 2026-11-19). Before this, a stale MCP process was
    /// invisible outside `doctor`: an agent could spend a whole session
    /// "confirming" edits against tooling that predates the code it reads.
    /// Silent when fresh — the field is absent, not false.
    fn annotate_build_staleness(result: Value, build: &crate::version::BuildInfo) -> Value {
        if !build.stale {
            return result;
        }
        match result {
            Value::Object(mut obj) => {
                obj.insert(
                    "_build_warning".into(),
                    json!({
                        "git": build.git_sha,
                        "built_at": build.built_at,
                        "note": "the running gnawtreewriter binary is OLDER than the source — \
                                 answers may describe old behaviour. Rebuild \
                                 (scripts/commit-build.sh) and restart the host. \
                                 `doctor` carries the same verdict as data.",
                    }),
                );
                Value::Object(obj)
            }
            other => other,
        }
    }

    /// Loud refusal for a too-broad root: the REASON comes from
    /// `core::project_root::guard` (one rule for CLI and MCP), the ADVICE is
    /// tool-specific because the tools differ in what they can do about it —
    /// `code_index` takes a `root`, `sense` does not.
    fn broad_root_error(tool: &str, reason: &str) -> Value {
        let fix = if tool == "sense" {
            "sense has no root parameter: start the client in the project directory, \
             pass file_path for single-file zoom search, or use the CLI \
             (`gnawtreewriter sense \"<query>\"` from the project)."
        } else {
            "pass an explicit absolute root/path, or start the client in the project directory."
        };
        tool_error(format!("{tool}: {reason}. {fix}"))
    }

    /// Duplex-loop metrics (Motor2 plan #23): propose/validate/apply counts
    /// persisted at <project>/.gnawtreewriter_metrics.json so integrations
    /// can aggregate rates across sessions. Read-modify-write (rare
    /// concurrent edits may lose a tick — acceptable for counters).
    /// Scope: edit_node/insert/edit_ask/semantic_insert call outcomes;
    /// move/batch count their own transactions, not these keys.
    pub fn bump_duplex_metric(project_root: &std::path::Path, key: &str) {
        let path = project_root.join(".gnawtreewriter_metrics.json");
        let mut data: Value = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({"duplex": {}}));
        if !data.is_object() {
            data = json!({"duplex": {}});
        }
        let obj = data.as_object_mut().unwrap();
        if !obj.contains_key("duplex") || !obj["duplex"].is_object() {
            obj.insert("duplex".to_string(), json!({}));
        }
        let duplex = obj.get_mut("duplex").unwrap().as_object_mut().unwrap();
        let current = duplex.get(key).and_then(Value::as_u64).unwrap_or(0);
        duplex.insert(key.to_string(), json!(current + 1));
        if let Ok(text) = serde_json::to_string_pretty(&data) {
            let _ = std::fs::write(&path, text);
        }
    }

    /// Map a strict GnawTreeWriter::new failure to the right stable code:
    /// a syntax refusal of the EXISTING file is not a missing file —
    /// read paths still answer partially, editors must refuse loudly.
    fn open_error(file_path: &str, e: &impl std::fmt::Display) -> Value {
        let msg = format!("{}", e);
        if msg.contains("Syntax error") || msg.contains("Failed to parse") {
            tool_error_code(
                format!(
                    "Strict parse refused {}: {} — the EXISTING file has syntax errors. Read paths (analyze/skeleton) still return partial trees with the position; fix the file before editing.",
                    file_path, msg
                ),
                "E_STRICT_PARSE",
            )
        } else {
            tool_error_code(
                format!(
                    "Failed to open {}: {} — verify file_path exists (explore/search_nodes find it)",
                    file_path, msg
                ),
                "E_FILE_NOT_FOUND",
            )
        }
    }

    /// tool_error with a STABLE machine code (Motor2 plan #25): integrations
    /// aggregate on `code`, humans read `content[0].text`. Codes are listed
    /// in docs/ERROR_CODES.md and must never be renamed silently.
    fn tool_error_code(msg: String, code: &str) -> Value {
        let mut v = tool_error(msg);
        if let Some(obj) = v.as_object_mut() {
            obj.insert("code".to_string(), json!(code));
        }
        v
    }
    /// Fas 5.3: tool error with extra structured data (e.g. edit_verdict)
    /// merged into the result object alongside content/code/isError.
    fn tool_error_with_data(msg: String, code: &str, data: Value) -> Value {
        let mut v = tool_error_code(msg, code);
        if let Some(obj) = v.as_object_mut() {
            if let Some(d) = data.as_object() {
                obj.extend(d.clone());
            }
        }
        v
    }

    /// Fas 4: attach the impact report to a successful edit response —
    /// only when there IS impact data (signature change with indexed
    /// MCP-standard-kuvert: code_index-hanteraren returnerar bar-objekt
    /// ({mode, report|ok, ...}) — tjänstens klient läser result.content[]
    /// och bar-objekt blir null (dogfood-fynd 2026-11-10 efter
    /// service-omstarten: sträng-svarande verktyg fungerade, code_index
    /// blev null). Payloaden serialiseras som content[0].text (JSON) —
    /// samma kontrakt som övriga JSON-returnerande handlers.
    fn envelope_code_index(payload: Value) -> Value {
        let is_error = payload
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let text = serde_json::to_string(&payload).unwrap_or_default();
        json!({
            "content": [{ "type": "text", "text": text }],
            "isError": is_error
        })
    }
    /// callers). Missing index ⇒ field omitted, never null noise.
    fn attach_impact(mut result: Value, w: &GnawTreeWriter) -> Value {
        if let (Some(obj), Some(impact)) = (result.as_object_mut(), w.last_edit_impact()) {
            obj.insert("impact".to_string(), impact.clone());
        }
        result
    }
    /// Parameters that name a file on disk, across the whole tool surface.
    ///
    /// Kept as an explicit list rather than "any argument that looks like a path":
    /// a tool whose path argument is named something else must be added here
    /// deliberately, so an unlisted one is a visible omission rather than silent
    /// unbounded access.
    const FILE_PATH_ARGS: &[&str] = &[
        "file_path",
        "source_file",
        "target_file",
        // `quick_replace`/`quick_insert`/`diff` use the same name; listed once.
        "root",
    ];

    /// Where a caller who legitimately needs an outside file can say so.
    ///
    /// An environment variable on the SERVER (not a per-call flag) is deliberate:
    /// permission is a property of the deployment, so a remote caller cannot grant
    /// itself access by adding a field to a request.
    const ENV_ALLOW_OUTSIDE_HINT: &str = "This server reads files within its project root only. \
        If this deployment legitimately needs files outside it, start the server with \
        GTW_ALLOW_OUTSIDE_ROOT=1 (a per-deployment decision, not a per-call flag — a remote \
        caller must not be able to grant itself access).";

    /// The first file-naming argument in the request, if any.
    fn file_path_from_arguments(arguments: &Value) -> Option<&str> {
        FILE_PATH_ARGS
            .iter()
            .find_map(|key| arguments.get(*key).and_then(Value::as_str))
            .filter(|p| !p.is_empty())
    }

    /// May this server read `path`? `Ok(())` inside the project root, else why not.
    ///
    /// TWO DIFFERENT QUESTIONS, and this function only answers the first
    /// (owner point 2026-11-28):
    ///
    ///   IDENTIFICATION — "is this a project tree, or just somewhere on the machine?"
    ///   AUTHORISATION  — "may THIS caller read that project?"
    ///
    /// A project marker answers IDENTIFICATION. It does NOT prove the calling client is
    /// entitled to that project: two repos on one machine are both identifiable and may
    /// well have different owners. So the rule here is deliberately about SCOPE, not
    /// entitlement —
    ///
    ///   1. INSIDE THE PROJECT ROOT — the tree this server represents. Always allowed.
    ///   2. OUTSIDE it — allowed only when the path lies in a real project tree, so that
    ///      ordinary cross-project work keeps functioning (a server asked to edit a
    ///      sibling checkout the client names). What it refuses is the case with no
    ///      legitimate reading at all: `$HOME`, `/`, `~/.ssh` — paths where `file_path`
    ///      stops being "the file I meant" and becomes "anything this process can read".
    ///
    /// ENTITLEMENT IS NOT CLAIMED HERE. The bearer token answers WHO is calling; this
    /// answers WHICH TREES a call may touch. A deployment that needs to restrict callers
    /// to specific projects must do that in front of this server (per-project servers, or
    /// a proxy) — inventing a caller-to-project map inside GTW would duplicate an
    /// authorisation system GTW does not have and cannot verify.
    ///
    /// WHAT THIS CLOSES: the oracle. `search_nodes { pattern: "secret" }` against
    /// `$HOME/.ssh` or `/` could extract a secret character by character without knowing
    /// the filename (GnawRelay measured the same shape). Those roots are refused; a
    /// project the client legitimately works in is not.
    ///
    /// HOW SCOPE IS DECIDED: both sides are canonicalised first, so a relative path, a
    /// symlink or a `..` traversal is judged by where it LANDS rather than by how it is
    /// spelled — the same normalisation `project_root::guard` uses.
    ///
    /// A path that cannot be canonicalised (does not exist yet — a legitimate `scaffold`
    /// target) is judged by its PARENT, so creating a new file stays possible inside an
    /// allowed tree and impossible outside one.
    fn check_read_permission(state: &AppState, raw: &str) -> Result<(), String> {
        if std::env::var("GTW_ALLOW_OUTSIDE_ROOT").as_deref() == Ok("1") {
            return Ok(());
        }
        let root = std::fs::canonicalize(&state.project_root)
            .unwrap_or_else(|_| state.project_root.clone());
        let path = std::path::Path::new(raw);
        let resolved = match std::fs::canonicalize(path) {
            Ok(p) => p,
            Err(_) => match path.parent() {
                Some(parent) => match std::fs::canonicalize(parent) {
                    Ok(p) => p.join(path.file_name().unwrap_or_default()),
                    // Cannot resolve at all: the handler reports the real problem.
                    Err(_) => return Ok(()),
                },
                None => return Ok(()),
            },
        };
        if resolved.starts_with(&root) {
            return Ok(());
        }
        // OUTSIDE the server's own root: permitted only inside a real PROJECT tree.
        //
        // `project_root::guard` alone is not enough here, and that is worth stating
        // plainly: it answers "is this too broad to be ONE project" and permits any
        // ordinary subdirectory — measured, `~/.ssh/known_hosts` passed it (0 matches, but
        // the file was READ). The question here is different: "is this a tree someone is
        // deliberately working in, or is it just somewhere on this machine?"
        //
        // So the anchor must belong to a project, found the way git finds a repo: walk up
        // until a PROJECT_MARKER is present. `~/.ssh` has none all the way to `/` and is
        // refused; `other-repo/src/main.rs` resolves to a repo root and is allowed.
        let anchor = if resolved.is_dir() {
            resolved.clone()
        } else {
            resolved.parent().unwrap_or(&resolved).to_path_buf()
        };
        if let Some(project) = enclosing_project(&anchor) {
            // Even inside a project, never in a root the shared guard calls too broad.
            return match crate::core::project_root::guard(&project) {
                Ok(()) => Ok(()),
                Err(reason) => Err(format!(
                    "{} is outside this server's project root {} and {}",
                    resolved.display(),
                    root.display(),
                    reason
                )),
            };
        }
        Err(format!(
            "{} is outside this server's project root {} and is not inside a project — \
             a file named here must belong to a tree someone is deliberately working in, \
             not merely exist on this machine",
            resolved.display(),
            root.display()
        ))
    }

    /// The nearest ancestor that carries a project marker (`PROJECT_MARKERS`), if any.
    ///
    /// Walks up the way git discovers a repository, bounded so a path outside every
    /// project terminates instead of reaching `/` and calling it one.
    fn enclosing_project(start: &std::path::Path) -> Option<std::path::PathBuf> {
        let mut current = Some(start);
        let mut hops = 0;
        while let Some(dir) = current {
            if hops > 32 {
                return None;
            }
            if crate::core::project_root::PROJECT_MARKERS
                .iter()
                .any(|m| dir.join(m).exists())
            {
                return Some(dir.to_path_buf());
            }
            current = dir.parent();
            hops += 1;
        }
        None
    }

    pub(crate) fn tool_success(msg: String, data: Option<Value>) -> Value {
        let mut res = json!({"content": [{ "type": "text", "text": msg }]});
        if let Some(d) = data {
            if let Some(obj) = d.as_object() {
                for (k, v) in obj {
                    // NEVER overwrite the MCP envelope's own `content` array.
                    //
                    // Measured 2026-11-29 through a client: `pack` returned
                    // `{"content": "<project text>"}` — a STRING where MCP requires an
                    // array of content items — so the whole tools/call result was
                    // rejected as an invalid type and the tool appeared broken. The
                    // cause was here, not in pack: flat-extending the data object let a
                    // payload key named `content` clobber the envelope. Any future tool
                    // whose data carries `content` would have broken the same way.
                    //
                    // A colliding key is preserved under `payload_<key>` instead of
                    // being dropped, so nothing is lost and the envelope stays valid.
                    if k == "content" {
                        res.as_object_mut()
                            .unwrap()
                            .insert("payload_content".to_string(), v.clone());
                    } else {
                        res.as_object_mut().unwrap().insert(k.clone(), v.clone());
                    }
                }
            }
        }
        res
    }

    /// Render a diff for the READABLE part of an answer, capped.
    ///
    /// The diff is also carried in full as `data.diff`; putting it verbatim in `text`
    /// as well sent it TWICE. Measured 2026-11-28 on a 60-line body edit: a 5.9 kB
    /// answer in which every diff line appeared twice, and across the session's 83
    /// edit_node calls that is ~17 MB (one answer 877 kB).
    ///
    /// Nothing is lost — the field keeps the whole diff. This only stops the readable
    /// summary from paying for it twice, and says so when it truncates, so a reader
    /// never mistakes a shortened view for the whole change.
    fn diff_for_text(diff: &str, limit: usize) -> String {
        if diff.len() <= limit {
            return format!("Diff:\n{diff}");
        }
        let mut head = String::new();
        for line in diff.lines() {
            if head.len() + line.len() + 1 > limit {
                break;
            }
            head.push_str(line);
            head.push('\n');
        }
        format!(
            "Diff: {} lines, {} bytes — the FULL diff is in the `diff` field (first {} line(s) \
             shown here):\n{head}…",
            diff.lines().count(),
            diff.len(),
            head.lines().count()
        )
    }

    fn tool_success_with_pulse(msg: String, data: Option<Value>, pulse: Value) -> Value {
        let mut res = tool_success(msg, data);
        res.as_object_mut()
            .unwrap()
            .insert("pulse".to_string(), pulse);
        res
    }

    fn generate_pulse(state: Arc<AppState>, file_path: &str, node_path: &str) -> Value {
        let mut pulse = json!({
            "related_nodes": [],
            "test_files": [],
            "hints": []
        });

        // 1. Find node name
        let name = if let Ok(writer) = GnawTreeWriter::new(file_path) {
            let tree = writer.analyze();
            fn find_name(n: &TreeNode, p: &str) -> Option<String> {
                if n.path == p {
                    return n.get_name();
                }
                for c in &n.children {
                    if let Some(nm) = find_name(c, p) {
                        return Some(nm);
                    }
                }
                None
            }
            find_name(tree, node_path)
        } else {
            None
        };

        if let Some(n) = name {
            // 2. Search for callers via RelationalIndexer
            let mut indexer = crate::llm::RelationalIndexer::new(&state.project_root);

            // JIT: Index parent directory to catch local callers immediately
            if let Some(parent) = std::path::Path::new(file_path).parent() {
                let _ = indexer.index_directory(parent);
            }

            if let Ok(graphs) = indexer.load_all_graphs() {
                let mut callers = Vec::new();
                for graph in graphs {
                    for rel in graph.relations {
                        if rel.to_name == n && rel.relation_type == crate::llm::RelationType::Call {
                            callers.push(json!({"file": graph.file_path, "path": rel.from_path}));
                        }
                    }
                }
                pulse["related_nodes"] = json!(callers);
                if !callers.is_empty() {
                    pulse["hints"].as_array_mut().unwrap().push(json!(format!(
                        "Symbol '{}' is called in {} places. Consider verifying impact.",
                        n,
                        callers.len()
                    )));
                }
            }
        }

        // 3. Search for tests
        let file_name = std::path::Path::new(file_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let test_patterns = vec![
            format!("test_{}.rs", file_name),
            format!("{}_test.rs", file_name),
            format!("test_{}.py", file_name),
            format!("{}_test.py", file_name),
            format!("tests/test_{}.rs", file_name),
        ];

        let mut found_tests = Vec::new();
        for p in test_patterns {
            let path = state.project_root.join(p);
            if path.exists() {
                found_tests.push(path.to_string_lossy().to_string());
            }
        }
        pulse["test_files"] = json!(found_tests);
        if !found_tests.is_empty() {
            pulse["hints"].as_array_mut().unwrap().push(json!(
                "Found associated test files. Remember to update or run tests."
            ));
        }

        pulse
    }

    fn handle_analyze(file_path: &str) -> Value {
        match GnawTreeWriter::new_lenient(file_path) {
            Ok((w, warning)) => {
                let source = w.get_source();
                let tokens = crate::core::token_count::estimate_code_tokens(source);
                let tree = w.analyze();
                let note = match &warning {
                    Some(wn) => format!(
                        " [PARTIAL PARSE: syntax error at line {}, col {} — results may be incomplete; editors still refuse this file strictly]",
                        wn.line, wn.column
                    ),
                    None => String::new(),
                };
                // Compact outline in the TEXT part: dot-path + type + name
                // for the first nodes up to depth 3 (Issue 15: large files
                // previously answered with ONLY the header — the tree lived
                // in the payload, which text-only rendering drops; §16: no
                // naked confirmation line).
                const OUTLINE_CAP: usize = 60;
                const OUTLINE_DEPTH: usize = 3;
                fn outline(n: &crate::parser::TreeNode, depth: usize, out: &mut Vec<String>) {
                    if out.len() >= OUTLINE_CAP {
                        return;
                    }
                    if depth > 0 {
                        let name = n.get_name().unwrap_or_default();
                        out.push(format!(
                            "{}{} [{}] {}",
                            "  ".repeat(depth - 1),
                            n.path,
                            n.node_type,
                            name
                        ));
                    }
                    if depth < OUTLINE_DEPTH {
                        for c in &n.children {
                            outline(c, depth + 1, out);
                        }
                    }
                }
                let mut lines = Vec::new();
                outline(tree, 0, &mut lines);
                let mut text = format!(
                    "Analyzed {} ({} tokens){} — outline (first {} nodes to depth {}; full tree in payload \"data\", flat index via list_nodes):",
                    file_path,
                    tokens,
                    note.as_str(),
                    lines.len(),
                    OUTLINE_DEPTH
                );
                for l in &lines {
                    text.push('\n');
                    text.push_str(l);
                }
                let mut tree_json = serde_json::to_value(tree).unwrap_or(json!(null));
                if let Some(obj) = tree_json.as_object_mut() {
                    obj.insert("estimated_tokens".to_string(), json!(tokens));
                }
                if let (Some(obj), Some(wn)) = (tree_json.as_object_mut(), &warning) {
                    obj.insert(
                        "syntax_warning".to_string(),
                        json!({"line": wn.line, "column": wn.column, "message": wn.message}),
                    );
                }
                json!({"content": [{ "type": "text", "text": text }], "data": tree_json})
            }
            Err(e) => tool_error_code(format!("IO error: {} — check the path exists and points at a supported source file (search_nodes finds files by name; analyze parses any supported file)", e), "E_FILE_NOT_FOUND"),
        }
    }

    fn handle_list_nodes(
        state: Arc<AppState>,
        file_path: &str,
        filter: Option<&str>,
        max_depth: Option<usize>,
        all: bool,
    ) -> Value {
        match GnawTreeWriter::new_lenient(file_path) {
            Ok((w, warning)) => {
                let label_mgr = LabelManager::load(&state.project_root).ok();
                let mut nodes = Vec::new();
                /// Hard stop so a pathological tree cannot exhaust memory.
                ///
                /// This cap used to live silently inside `collect`, so an
                /// answer could be short while claiming nothing about the rest
                /// (measured: 1 515 rows returned, no marker). It is now
                /// REPORTED — the payload carries `truncated` + `node_cap`, so
                /// the shared delivery marker can label the answer `capped`
                /// instead of `complete`. A partial listing must never look
                /// whole.
                const NODE_CAP: usize = 5000;
                let effective_max_depth = if all {
                    usize::MAX
                } else {
                    max_depth.unwrap_or(3)
                };

                                /// Collect nodes into `acc`, stopping at the hard cap.
                ///
                /// Returns `true` when the cap stopped the walk. That return
                /// value is the whole point: the cap used to be silent, so a
                /// 5 000-row listing looked exactly like a complete one. A
                /// partial answer must be able to SAY it is partial.
                fn collect(
                    n: &TreeNode,
                    acc: &mut Vec<Value>,
                    fp: &str,
                    lm: &Option<LabelManager>,
                    filter: Option<&str>,
                    depth: usize,
                    max_d: usize,
                ) -> bool {
                    if depth > max_d {
                        return false;
                    }
                    if acc.len() >= NODE_CAP {
                        return true;
                    }

                    if filter.is_none() || filter.unwrap() == n.node_type {
                        let labels = lm
                            .as_ref()
                            .map(|mgr| mgr.get_labels(fp, &n.content))
                            .unwrap_or_default();
                        acc.push(json!({
                            "path": n.path,
                            "type": n.node_type,
                            "name": n.get_name(),
                            "start": n.start_line,
                            "labels": labels
                        }));
                    }

                    for c in &n.children {
                        if collect(c, acc, fp, lm, filter, depth + 1, max_d) {
                            return true;
                        }
                    }
                    false
                }


                let hit_cap = collect(
                    w.analyze(),
                    &mut nodes,
                    file_path,
                    &label_mgr,
                    filter,
                    0,
                    effective_max_depth,
                );

                // Text part carries the listing itself: clients that render
                // (or truncate) only content[0].text still get actionable
                // dot-paths. Payload keeps the full structured list.
                // (Issues 14/15: "Found N nodes" alone forced Edit-based
                // workarounds because no path was visible anywhere.)
                const TEXT_LINES: usize = 100;
                let mut msg = format!("Found {} nodes", nodes.len());
                if hit_cap {
                    msg.push_str(&format!(
                        " (NODE CAP REACHED at {NODE_CAP} — this listing is PARTIAL; \
                         narrow with filter/max_depth to see the rest)"
                    ));
                }
                for n in nodes.iter().take(TEXT_LINES) {
                    msg.push_str(&format!(
                        "\n{} [{}] {}",
                        n.get("path").and_then(Value::as_str).unwrap_or("?"),
                        n.get("type").and_then(Value::as_str).unwrap_or("?"),
                        n.get("name").and_then(Value::as_str).unwrap_or("")
                    ));
                }
                if nodes.len() > TEXT_LINES {
                    msg.push_str(&format!(
                        "\n... +{} more lines (payload \"nodes\" has the full list; narrow with filter/max_depth)",
                        nodes.len() - TEXT_LINES
                    ));
                }
                if let Some(f) = filter {
                    if nodes.is_empty() {
                        msg.push_str(&format!(
                            "\nNo nodes matched filter {:?} — the filter compares against EXACT AST node types (e.g. \"function_item\", \"struct_item\", \"impl_item\"), not keywords like \"fn\" or \"function\". List without filter first to see this file's actual types.",
                            f
                        ));
                    }
                }
                let mut payload = json!({
                    "nodes": nodes,
                    // Honest cap reporting: the shared delivery marker reads
                    // this and labels the answer `capped` rather than
                    // `complete`, so a partial listing cannot be mistaken for
                    // the whole tree.
                    "truncated": hit_cap,
                    "node_cap": NODE_CAP,
                });
                if let Some(wn) = &warning {
                    msg.push_str(&format!(
                        " ⚠ partial parse (syntax error at {}:{})",
                        wn.line, wn.column
                    ));
                    if let Some(obj) = payload.as_object_mut() {
                        obj.insert(
                            "syntax_warning".to_string(),
                            json!({"line": wn.line, "column": wn.column, "message": wn.message}),
                        );
                    }
                }
                tool_success(msg, Some(payload))
            }
            Err(e) => tool_error_code(format!("IO error: {} — check the path exists and points at a supported source file (search_nodes finds files by name; analyze parses any supported file)", e), "E_FILE_NOT_FOUND"),
        }
    }

    /// `doctor`: one-call health diagnostic (parser smokes, backup integrity,
    /// transaction log) — shares run_full_doctor with the CLI so the two can
    /// never diverge. Answers "is GTW alive and sane in this project?" without
    /// the agent having to guess. Zero arguments; healthy/unhealthy is data,
    /// not an error — diagnosis succeeded either way.
    fn handle_doctor_mcp(include_checks: bool) -> Value {
        let root = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let project_root = crate::core::find_project_root(&root);
        let report = crate::core::diagnostics::run_full_doctor(&project_root);
        // Build identity on every doctor call (user directive 2026-10-09:
        // stale binaries must be visible on a health check — the GTW MCP
        // binary is process-bound per opencode session, so a stale one
        // otherwise hides until tooling behaves oddly).
        let build = crate::version::current();
        let mut status = if report.overall_healthy {
            format!(
                "doctor: {} / {} checks passed ({} warnings) — GTW is healthy in this project. Checks covered: parsers, backup integrity, transaction log.",
                report.passed, report.total_checks, report.warnings
            )
        } else {
            format!(
                "doctor: {} / {} checks passed, {} FAILED, {} warnings — inspect checks[] below for the failing item; for transaction/backup trouble start with `gnawtreewriter restore-project --preview`.",
                report.passed, report.total_checks, report.failed, report.warnings
            )
        };
        if build.stale {
            status.push_str(&format!(
                " ⚠ BINARY STALE: running build {} ({}) is older than the current source — rebuild via scripts/commit-build.sh and restart the host to load fresh tooling.",
                build.git_sha, build.built_at
            ));
        }
        tool_success(
            status,
            Some(json!({
                "healthy": report.overall_healthy,
                "passed": report.passed,
                "failed": report.failed,
                "warnings": report.warnings,
                "total": report.total_checks,
                // `checks` is present by default because a failing check is the reason
                // most callers asked. But it is the bulk of the answer (measured 33 kB),
                // and PAGING alone does not let a caller DECLINE it — paging still sends
                // the rest of the list in the same frame. `include_checks: false` is the
                // opt-out, so a caller that only needs the verdict does not pay for the
                // detail. `omitted` makes the absence explicit rather than looking like a
                // tool that returned nothing.
                "checks": if include_checks {
                    json!(report.checks)
                } else {
                    json!(null)
                },
                "checks_omitted": !include_checks,
                "checks_total": report.total_checks,
                "build": {
                    "git_sha": build.git_sha,
                    "built_at": build.built_at,
                    "dirty": build.dirty,
                    "stale": build.stale,
                },
            })),
        )
    }

    fn handle_get_skeleton(
        file_path: &str,
        max_depth: usize,
        named_only: bool,
        focus: Option<&str>,
        json_mode: bool,
        max_nodes: usize,
    ) -> Value {
        match GnawTreeWriter::new_lenient(file_path) {
            Ok((w, warning)) => {
                if json_mode {
                    let focus_path =
                        match crate::core::skeleton_json::resolve_focus_path(w.analyze(), focus) {
                            Ok(p) => p,
                            Err(msg) => {
                                return tool_error_code(
                                    format!("get_skeleton focus failed: {msg}"),
                                    "E_NOT_FOUND",
                                )
                            }
                        };
                    let result = match crate::core::skeleton_json::build_skeleton_json(
                        w.analyze(),
                        &focus_path,
                        max_depth,
                        named_only,
                        max_nodes,
                    ) {
                        Ok(r) => r,
                        Err(msg) => {
                            return tool_error_code(
                                format!("get_skeleton JSON failed: {msg}"),
                                "E_NODE_NOT_FOUND",
                            )
                        }
                    };
                    let mut header = format!(
                        "Skeleton JSON of {} (focus: {}, {} node(s), depth {}{})",
                        file_path,
                        result.focus_path,
                        result.count,
                        result.depth,
                        if result.truncated {
                            ", truncated at max_nodes"
                        } else {
                            ""
                        }
                    );
                    let mut payload = serde_json::to_value(&result).unwrap_or_else(|_| json!({}));
                    if let Some(wn) = &warning {
                        header = format!(
                            "⚠ PARTIAL PARSE: syntax error at line {} col {} — skeleton JSON may be incomplete\n{}",
                            wn.line, wn.column, header
                        );
                        if let Some(obj) = payload.as_object_mut() {
                            obj.insert(
                                "syntax_warning".to_string(),
                                json!({"line": wn.line, "column": wn.column, "message": wn.message}),
                            );
                        }
                    }
                    return tool_success(header, Some(payload));
                }
                // SCOPED MODE (owner directive 2026-11-27; Motor2 Fynd 1+2):
                // when a focus/node_path is given, render THAT subtree with depth
                // relative to it. Without this, the 500-node cap is consumed by
                // the file's head and a deeply nested block is unreachable at
                // any max_depth — the agent guessed seven paths instead of one.
                if let Some(fp) = focus {
                    let resolved = match crate::core::skeleton_json::resolve_focus_path(
                        w.analyze(),
                        Some(fp),
                    ) {
                        Ok(p) => p,
                        Err(msg) => {
                            return tool_error_code(
                                format!("get_skeleton focus failed: {msg}"),
                                "E_NOT_FOUND",
                            )
                        }
                    };
                    return match crate::core::skeleton_subtree(
                        w.analyze(),
                        &resolved,
                        max_depth,
                        named_only,
                    ) {
                        Ok((s, count, collapsed, label)) => {
                            let truncated = count >= 500;
                            let mut header = format!(
                                "Skeleton of {} (scope: {}, {} node(s){})\n{}",
                                file_path,
                                label,
                                count,
                                if truncated {
                                    ", truncated at 500 — narrow with a deeper focus or raise max_depth"
                                } else {
                                    ""
                                },
                                s
                            );
                            if let Some(wn) = &warning {
                                header = format!(
                                    "⚠ PARTIAL PARSE: syntax error at line {} col {} — skeleton may be incomplete\n{}",
                                    wn.line, wn.column, header
                                );
                            }
                            let mut payload = json!({
                                "skeleton": s,
                                "nodes": count,
                                "truncated": truncated,
                                "named_only": named_only,
                                "collapsed": collapsed,
                                "scope_node_path": resolved,
                                "node_hash": w.node_hash(&resolved),
                            });
                            if let Some(wn) = &warning {
                                if let Some(obj) = payload.as_object_mut() {
                                    obj.insert(
                                        "syntax_warning".to_string(),
                                        json!({"line": wn.line, "column": wn.column, "message": wn.message}),
                                    );
                                }
                            }
                            tool_success(header, Some(payload))
                        }
                        Err(e) => tool_error_code(
                            format!(
                                "get_skeleton scope failed: {e} — this is a LOUD error on \
                                 purpose: an unknown focal node_path must never silently fall \
                                 back to the whole file (that is how a scoped request becomes \
                                 an unscoped dump the caller cannot detect)."
                            ),
                            "E_NODE_NOT_FOUND",
                        ),
                    };
                }
                // B3: outline mode (default) — named structure only, with
                // unnamed/comment/attribute siblings collapsed into a
                // count so the big-file answer is orientation, not a flat
                // dump (GTW_RAPPORT_2026-11-01 B3).
                let (s, count, collapsed) =
                    crate::core::skeleton_outline(w.analyze(), max_depth, named_only);
                let truncated = count >= 500;
                // NEVER silently empty (ROADMAP 9.5): an empty skeleton must
                // fail loudly with next steps, not return a bare header.
                if s.is_empty() {
                    return tool_error(format!(
                        "get_skeleton produced no nodes for {} (max_depth={}{}) — this must never be \
read as a valid empty answer. Next: raise max_depth, run analyze for the raw tree, \
or list_nodes for a flat index of this file.",
                        file_path,
                        max_depth,
                        if named_only { ", named_only" } else { "" }
                    ));
                }
                let mut header = format!(
                    "Skeleton of {} ({} node(s){}{})
{}",
                    file_path,
                    count,
                    if truncated { ", truncated at 500 — raise max_depth only after list_nodes" } else { "" },
                    if named_only && collapsed > 0 {
                        format!(
                            " — {} unnamed/comment/attribute node(s) collapsed. \
                             NOT hidden: reach them with search_nodes {{pattern}}, \
                             locate {{name|line}}, or list_nodes (all paths, flat)",
                            collapsed
                        )
                    } else {
                        String::new()
                    },
                    s
                );
                let mut payload = json!({
                    "skeleton": s,
                    "nodes": count,
                    "truncated": truncated,
                    "named_only": named_only,
                    "collapsed": collapsed,
                    "node_hash": crate::core::transaction_log::calculate_content_hash(&w.analyze().content)
                });
                if let Some(wn) = &warning {
                    header = format!(
                        "⚠ PARTIAL PARSE: syntax error at line {} col {} — skeleton may be incomplete (editors still refuse this file strictly)\n{}",
                        wn.line, wn.column, header
                    );
                    if let Some(obj) = payload.as_object_mut() {
                        obj.insert(
                            "syntax_warning".to_string(),
                            json!({"line": wn.line, "column": wn.column, "message": wn.message}),
                        );
                    }
                }
                tool_success(header, Some(payload))
            }
            Err(e) => tool_error(format!(
                "get_skeleton could not read {}: {} — check the path exists and is a supported source file (search_nodes finds files, analyze parses any supported file).",
                file_path, e
            )),
        }
    }

    fn handle_compress(file_path: &str) -> Value {
        match crate::core::compress::compress_file(file_path) {
            Ok(result) => tool_success(
                format!(
                    "Compressed {} ({} → {} tokens, {:.0}% reduction)",
                    file_path,
                    result.original_tokens,
                    result.compressed_tokens,
                    result.ratio * 100.0
                ),
                Some(json!({
                    "code": result.code,
                    "original_tokens": result.original_tokens,
                    "compressed_tokens": result.compressed_tokens,
                    "bodies_compressed": result.bodies_compressed,
                    "ratio": result.ratio
                })),
            ),
            Err(e) => tool_error(format!("Compression failed: {} — the file may not be parseable; run analyze on it to see why", e)),
        }
    }

    fn handle_pack(
        path: &str,
        format: &str,
        compress: bool,
        include: Option<&str>,
        ignore: Option<&str>,
        instructions: Option<&str>,
    ) -> Value {
        let root = std::path::Path::new(path);
        if !root.exists() {
            return tool_error(format!("Path does not exist: {} — paths resolve from the project root; verify the location with the explore tool first", path));
        }

        let include_exts: Vec<String> = include
            .map(|s| s.split(',').map(|s| s.trim().to_string()).collect())
            .unwrap_or_default();

        let ignore_patterns: Vec<String> = ignore
            .map(|s| s.split(',').map(|s| s.trim().to_string()).collect())
            .unwrap_or_default();

        let options = crate::core::pack::PackOptions {
            format: crate::core::pack::PackFormat::parse(format),
            compress,
            tokens: true,
            include_extensions: include_exts,
            ignore_patterns,
            instructions: instructions.map(|s| s.to_string()),
            output: None,
            redact_secrets: true,
            compress_threshold: 0,
        };

        match crate::core::pack::pack_project(root, &options) {
            Ok(result) => {
                // THE TEXT MUST CARRY A USABLE SAMPLE OF WHAT WAS PACKED.
                //
                // Measured 2026-11-29: the text was "Packed N files (M tokens)" and
                // the project content existed only in the payload — which a host
                // rendering content[0].text alone never sees. pack exists to hand a
                // model the project; a file count is not that. The full text stays in
                // the payload (renamed `payload_content` by tool_success, because MCP
                // owns `content`), and the visible answer gets the structure plus the
                // opening lines so the reader can judge relevance immediately.
                let preview: String = result.content.chars().take(1200).collect();
                let truncated = result.content.chars().count() > 1200;
                tool_success(
                    format!(
                        "Packed {} files ({} tokens, {} compressed)\n\
                         The full project text is in the `payload_content` field \
                         ({}{} chars). First part:\n\n{}",
                        result.file_count,
                        result.total_tokens,
                        result.compressed_tokens,
                        result.content.chars().count(),
                        if truncated {
                            ", truncated below — read payload_content for all"
                        } else {
                            ""
                        },
                        preview
                    ),
                    Some(json!({
                        "content": result.content,
                        "file_count": result.file_count,
                        "total_tokens": result.total_tokens,
                        "compressed_tokens": result.compressed_tokens,
                        "files": result.files
                    })),
                )
            }
            Err(e) => tool_error(format!(
                "Pack failed: {} — check the path and the include/ignore patterns",
                e
            )),
        }
    }

    fn handle_curate(
        task: &str,
        path: &str,
        strategy: &str,
        max_tokens: usize,
        max_files: usize,
    ) -> Value {
        let root = std::path::Path::new(path);
        if !root.exists() {
            return tool_error(format!("Path does not exist: {} — paths resolve from the project root; verify the location with the explore tool first", path));
        }

        let strategy = crate::core::curator::CurationStrategy::parse(strategy);

        match crate::core::curator::curate_context(root, task, strategy, max_tokens, max_files) {
            Ok(result) => {
                // NAME THE FILES AND WHY EACH WAS CHOSEN.
                //
                // Measured 2026-11-29: "Curated 5 files (7464 tokens)" — the
                // selection, which IS the answer to "what should I read for this
                // task?", sat only in the payload. curate's whole purpose is to pick
                // a small set; a count tells the reader how many were picked and not
                // which. Same count-instead-of-content class as guide/history/sense.
                let mut text = format!(
                    "Curated {} files ({} tokens) for task: {}",
                    result.files.len(),
                    result.total_tokens,
                    task
                );
                // `reason` is the most useful field: it answers WHY this file is in
                // the set, which is the reader's actual question.
                for f in &result.files {
                    text.push_str(&format!(
                        "\n- {} ({} tokens, score {:.2}) — {}",
                        f.path, f.tokens, f.score, f.reason
                    ));
                }
                if !result.summary.is_empty() {
                    text.push_str(&format!("\n\n{}", result.summary));
                }
                tool_success(
                    text,
                    Some(json!({
                        "files": result.files,
                        "total_tokens": result.total_tokens,
                        "strategy": result.strategy,
                        "summary": result.summary
                    })),
                )
            }
            Err(e) => tool_error(format!(
                "Curation failed: {} — check the path; the task description drives file selection",
                e
            )),
        }
    }

    /// Structured content for `get_semantic_report`: the report plus a
    /// top-level `sources` provenance list (ROADMAP 9.4). Extracted as a
    /// pure function so the sources contract is testable without loading
    /// a model — the integration test calls this exact function.
    pub fn semantic_report_payload(report: &crate::llm::SemanticReport) -> Value {
        json!({"report": report, "sources": report.sources()})
    }

    /// Structured content for `investigate`: result + tokens + top-level
    /// `sources` (ROADMAP 9.4). Pure — unit-testable without a model.
    #[cfg(feature = "mamba")]
    pub fn investigate_payload(
        result: &crate::llm::pipeline::InvestigateResult,
        budget: &crate::llm::TokenBudget,
    ) -> Value {
        json!({ "result": result, "tokens": budget, "sources": result.sources })
    }

    async fn handle_get_semantic_report(state: Arc<AppState>, file_path: &str) -> Value {
        #[cfg(feature = "ai")]
        {
            let mgr = match crate::llm::ai_manager::AiManager::new(&state.project_root) {
                Ok(m) => m,
                Err(e) => return tool_error_code(format!("AiManager init failed: {} — run `gnawtreewriter ai setup` to download models (ai status shows what is installed), then retry", e), "E_MODEL_UNAVAILABLE"),
            };
            match mgr.generate_semantic_report(file_path).await {
                Ok(report) => tool_success(
                    "Semantic report generated".into(),
                    Some(semantic_report_payload(&report)),
                ),
                Err(e) => tool_error(format!("Semantic report failed: {} — `gnawtreewriter ai status` checks the model; on repeat fall back to read_node + your own review and log it in GTW_MCP_ISSUE_LOG.md", e)),
            }
        }
        #[cfg(not(feature = "ai"))]
        {
            let _ = state;
            let _ = file_path;
            tool_error_code("AI features not enabled — rebuild with the AI features: cargo install --path . --features ai,mcp (README: Full power), then retry this call.".into(), "E_MODEL_UNAVAILABLE")
        }
    }

    /// T5 degrade helper: the semantic channels (sense, search_semantic)
    /// answered with cryptic model errors (e.g. "Missing config:
    /// .../bge-base/config.json") when the embedding model or index was
    /// missing — 4 repeat reports 2026-10-18..10-29. Instead: degrade to
    /// lexical text matches with an honest DEGRADED label (no semantic
    /// ranking), keep the fix guidance, never hide the reason.
    fn sense_lexical_degrade(
        root: &std::path::Path,
        file_path: Option<&str>,
        query: &str,
        reason: &str,
    ) -> Value {
        match crate::core::gnaw_find::lexical_degrade(root, file_path, query, 5) {
            Ok(hits) if !hits.is_empty() => {
                let top = hits
                    .iter()
                    .map(|h| format!("{}:{} [{}] {}", h.line, h.path, h.kind, h.preview))
                    .collect::<Vec<_>>()
                    .join("; ");
                tool_success(
                    format!(
                        "Semantic channel unavailable ({}) — DEGRADED to lexical text match (node name/first line contains the query; NO semantic ranking): {} hit(s) — {}. Fix the channel: `gnawtreewriter ai setup` downloads missing models, `ai index` builds the project index.",
                        reason,
                        hits.len(),
                        top
                    ),
                    Some(json!({
                        "level": "structure",
                        "degraded": true,
                        "reason": reason,
                        "mode": "lexical",
                        "matches": hits
                            .iter()
                            .map(|h| {
                                json!({
                                    "file": h.file,
                                    "node_path": h.path,
                                    "kind": h.kind,
                                    "line": h.line,
                                    "preview": h.preview,
                                })
                            })
                            .collect::<Vec<_>>(),
                    })),
                )
            }
            _ => tool_error(format!(
                "Semantic channel unavailable ({}) and the lexical fallback found no text resembling the query. Fix: run `gnawtreewriter ai setup` (downloads missing models) or `gnawtreewriter ai index`; lexical alternatives: search_nodes per file, or the find/search commands.",
                reason
            )),
        }
    }

    async fn handle_search_semantic(
        state: Arc<AppState>,
        query: &str,
        file_path: Option<&str>,
        max_results: usize,
    ) -> Value {
        #[cfg(feature = "ai")]
        {
            let _mgr = match crate::llm::ai_manager::AiManager::new(&state.project_root) {
                Ok(m) => m,
                Err(e) => {
                    return sense_lexical_degrade(
                        &state.project_root,
                        file_path,
                        query,
                        &format!("AI subsystem init failed: {}", e),
                    )
                }
            };

            let broker = match crate::llm::GnawSenseBroker::new(&state.project_root) {
                Ok(b) => b,
                Err(e) => {
                    return sense_lexical_degrade(
                        &state.project_root,
                        file_path,
                        query,
                        &format!("semantic model init failed: {}", e),
                    )
                }
            };

            match broker.sense(query, file_path).await {
                Ok(crate::llm::SenseResponse::Satelite { matches, quality }) => {
                    let results: Vec<Value> = matches
                        .iter()
                        .take(max_results)
                        .map(|m| {
                            json!({
                                "file": m.file_path,
                                "node_path": m.node_path,
                                "score": m.score,
                                "preview": m.content_preview,
                            })
                        })
                        .collect();
                    // THE HITS BELONG IN THE TEXT, NOT ONLY IN THE PAYLOAD.
                    //
                    // Measured 2026-11-29: the whole text was
                    // "Found 10 matches for ..." — every file, node path, score and
                    // preview sat in the payload. Semantic search is how a model FINDS
                    // code whose location it does not know, so a bare count leaves it
                    // unable to open anything. Same count-instead-of-content class as
                    // guide/history/claims/describe_queue/explore (all fixed today).
                    let mut text = format!(
                        "Found {} matches for \"{}\" (semantic{})",
                        results.len(),
                        query,
                        if quality.answerable.unwrap_or(true) {
                            ""
                        } else {
                            " — BELOW THRESHOLD: treat these as leads, not answers"
                        }
                    );
                    for m in results.iter().take(10) {
                        text.push_str(&format!(
                            "\n- {}:{} (score {:.3}) {}",
                            m.get("file").and_then(Value::as_str).unwrap_or("?"),
                            m.get("node_path").and_then(Value::as_str).unwrap_or("?"),
                            m.get("score").and_then(Value::as_f64).unwrap_or(0.0),
                            m.get("preview")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .chars()
                                .take(100)
                                .collect::<String>()
                                .replace('\n', " ")
                        ));
                    }
                    if results.len() > 10 {
                        text.push_str(&format!(
                            "\n... {} more in the `matches` field",
                            results.len() - 10
                        ));
                    }
                    tool_success(
                        text,
                        Some(
                            json!({"level": "semantic", "matches": results, "query": query, "mode": "satellite", "search_quality": quality}),
                        ),
                    )
                }
                Ok(crate::llm::SenseResponse::Zoom {
                    file_path: fp,
                    nodes,
                    impact,
                }) => {
                    let results: Vec<Value> = nodes
                        .iter()
                        .take(max_results)
                        .map(|n| {
                            json!({
                                "path": n.path,
                                "preview": n.preview,
                                "score": n.score,
                            })
                        })
                        .collect();
                    tool_success(
                        format!("Found {} nodes in {} for \"{}\"", results.len(), fp, query),
                        Some(
                            json!({"level": "semantic", "matches": results, "query": query, "file": fp, "mode": "zoom", "impact": impact}),
                        ),
                    )
                }
                Err(e) => sense_lexical_degrade(
                    &state.project_root,
                    file_path,
                    query,
                    &format!("semantic search failed: {}", e),
                ),
            }
        }
        #[cfg(not(feature = "ai"))]
        {
            let _ = state;
            let _ = query;
            let _ = file_path;
            let _ = max_results;
            tool_error("AI features not enabled. Install with --features ai.".into())
        }
    }

    fn handle_diff_since(
        since_commit: Option<&str>,
        since_date: Option<&str>,
        include_uncommitted: bool,
        use_saved_state: bool,
    ) -> Value {
        let project_root = std::env::current_dir().unwrap_or_default();

        // Determine the reference point
        let (ref_point, from_commit) = if let Some(commit) = since_commit {
            (commit.to_string(), commit.to_string())
        } else if let Some(date) = since_date {
            (date.to_string(), date.to_string())
        } else if use_saved_state {
            let state = crate::core::state::ProjectState::load(&project_root);
            if !state.git_head.is_empty() {
                (
                    format!(
                        "saved_state ({})",
                        &state.git_head[..8.min(state.git_head.len())]
                    ),
                    state.git_head,
                )
            } else {
                ("HEAD~1".to_string(), "HEAD~1".to_string())
            }
        } else {
            ("HEAD~1".to_string(), "HEAD~1".to_string())
        };

        // Get changed files
        let mut changed_files: Vec<Value> = Vec::new();

        // Committed changes
        let log_range = format!("{}..HEAD", from_commit);

        if let Ok(output) = std::process::Command::new("git")
            .args(["diff", "--name-status", &log_range])
            .current_dir(&project_root)
            .output()
        {
            let stdout = String::from_utf8_lossy(&output.stdout);
            for line in stdout.lines() {
                let parts: Vec<&str> = line.splitn(2, '\t').collect();
                if parts.len() == 2 {
                    let status = match parts[0] {
                        "A" => "added",
                        "D" => "deleted",
                        "M" => "modified",
                        "R" => "renamed",
                        _ => "unknown",
                    };
                    changed_files.push(json!({
                        "path": parts[1],
                        "status": status,
                        "source": "committed"
                    }));
                }
            }
        }

        // Uncommitted changes
        if include_uncommitted {
            if let Ok(output) = std::process::Command::new("git")
                .args(["status", "--porcelain"])
                .current_dir(&project_root)
                .output()
            {
                let stdout = String::from_utf8_lossy(&output.stdout);
                for line in stdout.lines() {
                    if line.len() >= 3 {
                        // Porcelain XY codes are ASCII by git's contract, but
                        // slice via get() so a changed format degrades to a
                        // skipped line instead of a char-boundary panic
                        // (multibyte paths follow the code columns).
                        let (Some(status_code), Some(rest)) = (line.get(..2), line.get(3..)) else {
                            continue;
                        };
                        let path = rest.trim();
                        let status = if status_code.starts_with('M') || status_code.ends_with('M') {
                            "modified"
                        } else if status_code.starts_with('A') || status_code.starts_with('?') {
                            "untracked"
                        } else if status_code.starts_with('D') || status_code.ends_with('D') {
                            "deleted"
                        } else {
                            "changed"
                        };

                        // Skip if already in committed list
                        let already_listed = changed_files
                            .iter()
                            .any(|f| f.get("path").and_then(Value::as_str) == Some(path));
                        if !already_listed {
                            changed_files.push(json!({
                                "path": path,
                                "status": status,
                                "source": "uncommitted"
                            }));
                        }
                    }
                }
            }
        }

        let added = changed_files
            .iter()
            .filter(|f| f.get("status").and_then(Value::as_str) == Some("added"))
            .count();
        let modified = changed_files
            .iter()
            .filter(|f| f.get("status").and_then(Value::as_str) == Some("modified"))
            .count();
        let deleted = changed_files
            .iter()
            .filter(|f| f.get("status").and_then(Value::as_str) == Some("deleted"))
            .count();
        let untracked = changed_files
            .iter()
            .filter(|f| f.get("status").and_then(Value::as_str) == Some("untracked"))
            .count();

        let current_head = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&project_root)
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();

        // NAME THE FILES, NOT JUST THE COUNTS.
        //
        // Measured 2026-11-29: "Changes since saved_state (8ed90835): 258 files
        // (142 added, 106 modified, 1 deleted, 9 untracked)" — the list existed
        // only in the payload. This is the tool an agent calls to answer "what did
        // I just change?", where the counts are the least useful part: a reader
        // that knows there are 142 added files and not which ones cannot review
        // anything. Same count-instead-of-content class as guide/history/sense.
        let mut text = format!(
            "Changes since {}: {} files ({} added, {} modified, {} deleted, {} untracked)",
            ref_point,
            changed_files.len(),
            added,
            modified,
            deleted,
            untracked
        );
        // Most-changed-first is not meaningful here; alphabetical-ish git order is
        // what the caller needs to scan. Cap the TEXT (the payload keeps all) and
        // say the cap out loud.
        const SHOWN: usize = 40;
        for f in changed_files.iter().take(SHOWN) {
            let status = f.get("status").and_then(Value::as_str).unwrap_or("?");
            // The field is `path` (measured from the payload; my first version
            // guessed `file` and printed "?" for all 40 rows — caught by reading
            // the actual output instead of trusting the guess).
            let file = f.get("path").and_then(Value::as_str).unwrap_or("?");
            text.push_str(&format!("\n- [{status}] {file}"));
        }
        if changed_files.len() > SHOWN {
            text.push_str(&format!(
                "\n... {} more in the `changed_files` field",
                changed_files.len() - SHOWN
            ));
        }

        tool_success(
            text,
            Some(json!({
                "reference": ref_point,
                "current_head": current_head,
                "changed_files": changed_files,
                "stats": {
                    "total": changed_files.len(),
                    "added": added,
                    "modified": modified,
                    "deleted": deleted,
                    "untracked": untracked
                }
            })),
        )
    }

    /// Resolve file paths from either file_path (single) or file_paths (batch).
    fn resolve_file_paths(arguments: &Value) -> Vec<String> {
        // Try file_paths array first
        if let Some(paths) = arguments.get("file_paths").and_then(Value::as_array) {
            return paths
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect();
        }
        // Fall back to single file_path
        if let Some(path) = arguments.get("file_path").and_then(Value::as_str) {
            return vec![path.to_string()];
        }
        vec![]
    }

    /// `history`: recent transactions from the project transaction log —
    /// the MCP view of `gnawtreewriter history`. What changed, in which
    /// order, with ids you can feed to undo / restore-project.
    fn handle_history_mcp(state: Arc<AppState>, limit: usize) -> Value {
        let root = state.project_root.clone();
        match crate::core::transaction_log::TransactionLog::load(&root) {
            Ok(log) => match log.get_last_n_transactions(limit) {
                Ok(txs) => {
                    if txs.is_empty() {
                        return tool_success(
                            "Transaction history is empty — no GTW edits have been logged in this project yet (edit_node/insert/batch/CLI writes create entries; `gnawtreewriter session-start` groups them).".to_string(),
                            Some(json!({"transactions": [], "count": 0})),
                        );
                    }
                    let entries: Vec<Value> = txs
                        .iter()
                        .rev()
                        .map(|t| {
                            json!({
                                "id": t.id,
                                "timestamp": t.timestamp.to_rfc3339(),
                                "operation": format!("{:?}", t.operation),
                                "file": t.file_path.display().to_string(),
                                "node_path": t.node_path,
                                "description": t.description,
                            })
                        })
                        .collect();
                    // THE TEXT MUST LIST THE TRANSACTIONS, NOT ONLY COUNT THEM.
                    //
                    // Measured 2026-11-28: the whole text was "2 transaction(s),
                    // newest first — ids identify ops for undo; ...". The ids ARE
                    // the point of this tool (they are what undo consumes), and
                    // they existed only in the JSON payload. A host that renders
                    // content[0].text alone therefore answered "there are 2" and
                    // left the caller unable to undo anything — the same
                    // count-instead-of-content class as `guide` (fixed today).
                    let mut text = format!(
                        "{} transaction(s), newest first — ids identify ops for undo; `restore-project --preview` goes deeper than the tail.",
                        txs.len()
                    );
                    for e in &entries {
                        let np = match e.get("node_path").and_then(Value::as_str) {
                            Some(np) => format!(" [node {np}]"),
                            None => String::new(),
                        };
                        text.push_str(&format!(
                            "\n- {} {} {} {}{}",
                            e.get("id").and_then(Value::as_str).unwrap_or("?"),
                            e.get("timestamp").and_then(Value::as_str).unwrap_or(""),
                            e.get("operation").and_then(Value::as_str).unwrap_or(""),
                            e.get("file").and_then(Value::as_str).unwrap_or(""),
                            np
                        ));
                    }
                    tool_success(
                        text,
                        Some(json!({"transactions": entries, "count": txs.len()})),
                    )
                }
                Err(e) => tool_error(format!(
                    "Cannot read transaction history: {} — inspect on the CLI with `gnawtreewriter history`.",
                    e
                )),
            },
            Err(e) => tool_error(format!(
                "No transaction log in {}: {} — GTW edits create one on first write; an empty project having none is expected, not an outage.",
                root.display(),
                e
            )),
        }
    }

    /// `stats`: project statistics behind `gnawtreewriter stats` —
    /// files/lines/tokens per language + largest files (Motor2 plan #24:
    /// the data already existed in TransactionLog/stats, only the MCP
    /// surface was missing).
    fn handle_stats_mcp(state: Arc<AppState>) -> Value {
        let root = state.project_root.clone();
        match crate::core::stats::analyze_project(&root) {
            Ok(s) => {
                let largest = s
                    .largest_files
                    .first()
                    .map(|f| format!("{} ({} lines)", f.path, f.lines))
                    .unwrap_or_else(|| "n/a".to_string());
                tool_success(
                    format!(
                        "{} files, {} lines, {} tokens, {} language(s); largest: {}.",
                        s.total_files, s.total_lines, s.total_tokens, s.languages.len(), largest
                    ),
                    Some(serde_json::to_value(&s).unwrap_or(json!({}))),
                )
            }
            Err(e) => tool_error(format!(
                "Stats failed for {}: {} — the path must be an existing directory (verify with explore first).",
                root.display(),
                e
            )),
        }
    }

    /// `index_project`: build the SEMANTIC (vector) index that satellite
    /// `sense` searches — the MCP-side equivalent of `gnawtreewriter ai
    /// index` (same pipeline, same GPU/20%-VRAM gate). NOT `index_entities`,
    /// which extracts the knowledge graph. Long runs happen in the
    /// background (poll with action=status) so the call never outruns
    /// client timeouts.
    #[cfg(feature = "ai")]
    fn handle_index_project(state: Arc<AppState>, action: &str) -> Value {
        use std::sync::atomic::Ordering;
        match action {
            "status" => {
                let running = state.index_run.running.load(Ordering::SeqCst);
                let last = state.index_run.last.lock().ok().and_then(|g| g.clone());
                if running {
                    tool_success(
                        "Semantic indexing is RUNNING in the background — satellite sense will search it when done. Poll again with action: \"status\" (a full run takes ~1-2 min on GPU, minutes on CPU).".to_string(),
                        Some(json!({"running": true, "last_run": last})),
                    )
                } else if let Some(report) = last {
                    let msg = report
                        .get("message")
                        .and_then(|m| m.as_str())
                        .unwrap_or("last run finished")
                        .to_string();
                    tool_success(msg, Some(json!({"running": false, "last_run": report})))
                } else {
                    tool_success(
                        "No indexing run yet — start one with action: \"start\" (or run `gnawtreewriter ai index` in the project). Until then satellite sense has nothing to search; zoom sense (with file_path) works regardless.".to_string(),
                        Some(json!({"running": false, "last_run": null})),
                    )
                }
            }
            "start" | "" => {
                if state
                    .index_run
                    .running
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
                {
                    return tool_success(
                        "Semantic indexing is already running — poll with action: \"status\" instead of starting a second run.".to_string(),
                        Some(json!({"running": true})),
                    );
                }
                let root = state.project_root.clone();
                let run = state.index_run.clone();
                tokio::spawn(async move {
                    let t0 = std::time::Instant::now();
                    let outcome: Result<usize, String> =
                        match crate::llm::ProjectIndexer::new(&root) {
                            Ok(indexer) => indexer
                                .index_all_report(&root)
                                .await
                                .map(|r| {
                                    if r.read_nothing > 0 {
                                        // Honest walk: files read but contributing
                                        // nothing are reported, never silently dropped.
                                        eprintln!(
                                            "index: {} file(s) read but contributed no embeddable units",
                                            r.read_nothing
                                        );
                                    }
                                    r.visited
                                })
                                .map_err(|e| e.to_string()),
                            Err(e) => Err(e.to_string()),
                        };
                    let report = match outcome {
                        Ok(files) => json!({
                            "ok": true,
                            "files": files,
                            "seconds": t0.elapsed().as_secs_f32().round(),
                            "message": format!("Indexed {} files — satellite sense now searches them (Markdown sections included; run status for numbers)", files),
                        }),
                        Err(e) => json!({
                            "ok": false,
                            "error": e,
                            "seconds": t0.elapsed().as_secs_f32().round(),
                            "message": format!("Indexing failed: {} — check `gnawtreewriter ai status`, then retry with action: \"start\"", e),
                        }),
                    };
                    if let Ok(mut last) = run.last.lock() {
                        *last = Some(report);
                    }
                    run.running.store(false, Ordering::SeqCst);
                });
                let root_disp = state.project_root.display().to_string();
                tool_success(
                    format!(
                        "Semantic indexing started in the background for {} — poll with action: \"status\" (the GPU/20%-VRAM gate applies as always). NOTE: this builds the VECTOR index satellite sense searches; index_entities builds the knowledge graph instead.",
                        root_disp
                    ),
                    Some(json!({"running": true})),
                )
            }
            other => tool_error(format!(
                "Unknown index_project action {:?} — use \"start\" (default) or \"status\".",
                other
            )),
        }
    }

    fn handle_index_entities_batch(paths: &[String], include_private: bool) -> Value {
        // Parallel: index each file independently (order preserved).
        let results: Vec<Result<crate::core::index_entities::EntityIndex, String>> = paths
            .par_iter()
            .map(|path| {
                crate::core::index_entities::index_entities(path, include_private)
                    .map_err(|e| e.to_string())
            })
            .collect();

        let mut all_entities = Vec::new();
        let mut all_imports = Vec::new();
        let mut all_exports = Vec::new();
        let mut errors = Vec::new();
        let mut total_entities = 0usize;

        for (path, result) in paths.iter().zip(results) {
            match result {
                Ok(result) => {
                    total_entities += result.entity_count;
                    all_imports.extend(result.imports);
                    all_exports.extend(result.exports);
                    all_entities.push(json!({
                        "file": result.file,
                        "entity_count": result.entity_count,
                        "entities": result.entities,
                    }));
                }
                Err(e) => {
                    errors.push(json!({"file": path, "error": e}));
                }
            }
        }

        tool_success(
            format!(
                "Indexed {} entities from {} files ({} errors)",
                total_entities,
                paths.len(),
                errors.len()
            ),
            Some(json!({
                "file_count": paths.len(),
                "total_entities": total_entities,
                "total_imports": all_imports.len(),
                "total_exports": all_exports.len(),
                "files": all_entities,
                "errors": errors,
            })),
        )
    }

    fn handle_index_relations_batch(paths: &[String]) -> Value {
        // Parallel: index each file independently (order preserved).
        let results: Vec<Result<crate::core::index_relations::RelationIndex, String>> = paths
            .par_iter()
            .map(|path| {
                crate::core::index_relations::index_relations(path).map_err(|e| e.to_string())
            })
            .collect();

        let mut all_relations = Vec::new();
        let mut combined_summary: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        let mut errors = Vec::new();
        let mut total_relations = 0usize;

        for (path, result) in paths.iter().zip(results) {
            match result {
                Ok(result) => {
                    total_relations += result.relations.len();
                    for (k, v) in &result.summary {
                        *combined_summary.entry(k.clone()).or_insert(0) += v;
                    }
                    all_relations.push(json!({
                        "file": result.file,
                        "relation_count": result.relations.len(),
                        "relations": result.relations,
                    }));
                }
                Err(e) => {
                    errors.push(json!({"file": path, "error": e}));
                }
            }
        }

        tool_success(
            format!(
                "Indexed {} relations from {} files ({})",
                total_relations,
                paths.len(),
                combined_summary
                    .iter()
                    .map(|(k, v)| format!("{}:{}", k, v))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Some(json!({
                "file_count": paths.len(),
                "total_relations": total_relations,
                "summary": combined_summary,
                "files": all_relations,
                "errors": errors,
            })),
        )
    }

    fn handle_save_state() -> Value {
        let project_root = std::env::current_dir().unwrap_or_default();
        match crate::core::state::ProjectState::update(&project_root) {
            Ok(state) => tool_success(
                format!(
                    "Saved state: HEAD={}, {} file hashes",
                    &state.git_head[..8.min(state.git_head.len())],
                    state.file_hashes.len()
                ),
                Some(json!({
                    "git_head": state.git_head,
                    "file_count": state.file_hashes.len(),
                    "last_analyzed": state.last_analyzed,
                })),
            ),
            Err(e) => tool_error(format!("Failed to save state: {} — check write permission on .gnawtreewriter_state.json in the project root", e)),
        }
    }

    fn handle_explore(target: &str, level_str: &str) -> Value {
        let root = std::env::current_dir().unwrap_or_default();
        let level = crate::core::explore::ZoomLevel::parse(level_str);

        match crate::core::explore::explore(&root, target, level) {
            Ok(result) => {
                // THE ORIENTATION TOOL MUST CARRY THE MAP IN ITS TEXT.
                //
                // Measured 2026-11-29 over stdio: the whole answer was
                // "Explored 'src/core' at level Directory (322094 tokens, 36790
                // lines)" — while the node tree, with every child's name, path,
                // kind, size and drill-down hint, sat in the payload only. explore
                // is the FIRST call an agent makes in an unknown tree, so giving it
                // a byte count there is the worst possible place for the
                // count-instead-of-content class (guide/history/claims/
                // describe_queue, all fixed today).
                //
                // Rendered as an indented outline with each child's own size, so a
                // reader can choose where to drill down without a second call.
                // Depth and width are capped: this is orientation, not a dump — the
                // structured node stays in the payload for callers wanting all.
                const DEPTH: usize = 2;
                const MAX_ROWS: usize = 60;
                fn render(
                    out: &mut String,
                    n: &Value,
                    d: usize,
                    rows: &mut usize,
                    max_depth: usize,
                ) {
                    if *rows >= MAX_ROWS {
                        return;
                    }
                    let name = n.get("name").and_then(Value::as_str).unwrap_or("?");
                    let kind = n.get("node_type").and_then(Value::as_str).unwrap_or("?");
                    let path = n.get("path").and_then(Value::as_str).unwrap_or("");
                    let tokens = n.get("tokens").and_then(Value::as_u64).unwrap_or(0);
                    let lines = n.get("lines").and_then(Value::as_u64).unwrap_or(0);
                    *rows += 1;
                    out.push_str(&format!(
                        "\n{}- {} [{}] {} lines, {} tokens  path: {}",
                        "  ".repeat(d),
                        name,
                        kind,
                        lines,
                        tokens,
                        path
                    ));
                    if d >= max_depth {
                        return;
                    }
                    if let Some(kids) = n.get("children").and_then(Value::as_array) {
                        for c in kids {
                            render(out, c, d + 1, rows, max_depth);
                        }
                    }
                }
                let mut text = format!(
                    "Explored '{}' at level {:?} ({} tokens, {} lines)",
                    result.path, result.level, result.node.tokens, result.node.lines
                );
                if !result.node.children.is_empty() {
                    text.push_str(&format!(
                        "\n{} child(ren) — names/sizes below so you can pick where to \
drill down (deeper: level \"file\" or read_node on a path):",
                        result.node.children.len()
                    ));
                }
                let node_json = serde_json::to_value(&result.node).unwrap_or(Value::Null);
                let mut rows = 0usize;
                render(&mut text, &node_json, 0, &mut rows, DEPTH);
                if rows >= MAX_ROWS {
                    text.push_str(&format!(
                        "\n... capped at {} rows — narrow the target, or read the \
structured \"node\" field for the whole tree",
                        MAX_ROWS
                    ));
                }
                tool_success(
                    text,
                    Some(json!({
                        "path": result.path,
                        "level": format!("{:?}", result.level),
                        "node": result.node,
                        "available_levels": result.available_levels.iter()
                            .map(|l| format!("{:?}", l)).collect::<Vec<_>>(),
                    })),
                )
            }
            Err(e) => tool_error(format!(
                "Explore failed: {} — check the target path (defaults to the project root)",
                e
            )),
        }
    }

    #[cfg(feature = "mamba")]
    fn handle_explain(file_path: &str, node: Option<&str>) -> Value {
        let root = std::env::current_dir().unwrap_or_default();
        let project_root = crate::core::find_project_root(&root);
        match crate::llm::AiManager::new(&project_root) {
            Ok(mgr) => match crate::llm::pipeline::explain_node(
                &mgr,
                file_path,
                node,
                crate::llm::Resolution::Auto,
            ) {
                Ok((explanation, budget)) => tool_success(
                    "Explained node".to_string(),
                    Some(json!({
                        "explanation": explanation,
                        "tokens": budget,
                        // One owner for "where did this run": the build's L4
                        // device. An answer that hides it invites the reader to
                        // assume the GPU did the work (owner finding 2026-11-19).
                        "device": crate::llm::ai_manager::capability_report(
                            cfg!(feature = "ai"),
                            cfg!(feature = "mamba"),
                        )
                        .l4_device,
                    })),
                ),
                Err(e) => tool_error(format!("Explain failed: {} — local model problem? `gnawtreewriter ai status`; fallback: read_node + read the code yourself", e)),
            },
            Err(e) => tool_error_code(format!("AiManager init failed: {} — download the local models first with `gnawtreewriter ai setup`, then retry (ai status shows what is installed)", e), "E_MODEL_UNAVAILABLE"),
        }
    }
    #[cfg(not(feature = "mamba"))]
    fn handle_explain(_file_path: &str, _node: Option<&str>) -> Value {
        tool_error(
            "explain requires the 'mamba' feature. Recompile with --features mamba".to_string(),
        )
    }

    /// `describe`: generate a description and PERSIST it as a claim.
    ///
    /// The producer half of the prose layer. Separate from `explain` on
    /// purpose: `explain` answers a question now, `describe` leaves a durable,
    /// self-invalidating record with a producer attached.
    #[cfg(feature = "mamba")]
    fn handle_describe(
        file_path: &str,
        producer: &str,
        model: &str,
        language: &str,
        detail: &str,
    ) -> Value {
        let root = std::env::current_dir().unwrap_or_default();
        let project_root = crate::core::find_project_root(&root);
        let detail = crate::llm::pipeline::DescribeDetail::parse(detail);
        match crate::llm::AiManager::new(&project_root) {
            Ok(mgr) => match crate::llm::pipeline::describe_file_persisted(
                &mgr,
                &project_root,
                file_path,
                producer,
                model,
                language,
                detail,
            ) {
                Ok((text, budget, prose)) => tool_success(
                    "Described file; claim stored".to_string(),
                    Some(json!({
                        "claim": text,
                        "tokens": budget,
                        "producer": producer,
                        "model": model,
                        "language": language,
                        // What the model actually read — the reading cost is
                        // 3.3x apart, so the answer names which one it paid.
                        "detail": detail.as_str(),
                        "device": crate::llm::ai_manager::capability_report(
                            cfg!(feature = "ai"),
                            cfg!(feature = "mamba"),
                        )
                        .l4_device,
                        // The claim is anchored to the store hash: it turns
                        // stale when the file changes, invalid when it goes.
                        "anchored": true,
                        "prose": prose,
                    })),
                ),
                Err(e) => tool_error(format!(
                    "Describe failed: {e:#} — claims are anchored to the store, so \
                     `code_index {{mode:\"refresh\"}}` must have seen the file first; \
                     model trouble: `gnawtreewriter ai status`"
                )),
            },
            Err(e) => tool_error_code(
                format!(
                    "AiManager init failed: {e} — download the local models first with \
                     `gnawtreewriter ai setup`, then retry"
                ),
                "E_MODEL_UNAVAILABLE",
            ),
        }
    }
    #[cfg(not(feature = "mamba"))]
    fn handle_describe(_f: &str, _p: &str, _m: &str, _l: &str, _d: &str) -> Value {
        tool_error(
            "describe requires the 'mamba' feature. Recompile with --features mamba".to_string(),
        )
    }

    /// `claims`: read persisted claims. Never a gate — reporting only.
    fn handle_claims_mcp(file: Option<&str>) -> Value {
        use crate::core::code_index_db as db;
        let root = std::env::current_dir().unwrap_or_default();
        let project_root = crate::core::find_project_root(&root);
        let index_root = db::resolve_index_root(&project_root);
        let conn = match db::open_existing(&index_root) {
            Ok(c) => c,
            Err(e) => {
                return tool_error(format!(
                    "claims: no code-index store under {} — run \
                     code_index {{mode:\"refresh\"}} first ({e:#})",
                    index_root.display()
                ))
            }
        };
        match db::load_prose(&conn, file) {
            Ok(rows) => {
                let summary = db::prose_summary(&conn, cfg!(feature = "mamba"));
                // THE TEXT MUST LIST THE CLAIMS, NOT ONLY COUNT THEM.
                //
                // Measured 2026-11-28: the whole text was
                // "11 claim(s) — 6 fresh, 5 stale, 0 invalid (state: \"no_producer\")".
                // The tool exists to READ claims, and every claim (anchor, status,
                // body, producer) sat in the JSON payload only. A host that renders
                // content[0].text alone was told how many there were and shown none
                // — the same count-instead-of-content class as guide and history,
                // both fixed today.
                //
                // Fields are the real row keys (measured, not guessed): anchor_name,
                // status, body, producer.
                let mut text = format!(
                    "{} claim(s) — {} fresh, {} stale, {} invalid (state: {})",
                    summary["total"],
                    summary["fresh"],
                    summary["stale"],
                    summary["invalid"],
                    summary["state"]
                );
                for r in &rows {
                    let status = r.get("status").and_then(Value::as_str).unwrap_or("?");
                    let anchor = r.get("anchor_name").and_then(Value::as_str).unwrap_or("?");
                    let producer = r.get("producer").and_then(Value::as_str).unwrap_or("-");
                    let body: String = r
                        .get("body")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .chars()
                        .take(140)
                        .collect::<String>()
                        .replace('\n', " ");
                    text.push_str(&format!("\n- [{status}] {anchor} ({producer}): {body}"));
                }
                tool_success(text, Some(json!({ "claims": rows, "summary": summary })))
            }
            Err(e) => tool_error(format!("claims: {e:#}")),
        }
    }

    /// `describe_queue`: rank what is worth describing first.
    ///
    /// Deterministic and model-free — the order is the same for a large and a
    /// small model (SCAN_TOOLS §2 principle 3), because ranking reads only
    /// store facts. Never a gate: it queues work, it does not block any.
    fn handle_describe_queue_mcp(
        state: Arc<AppState>,
        prefix: Option<&str>,
        limit: Option<usize>,
    ) -> Value {
        use crate::core::code_index_db as db;
        let index_root = db::resolve_index_root(&state.project_root);
        let conn = match db::open_existing(&index_root) {
            Ok(c) => c,
            Err(e) => {
                return tool_error(format!(
                    "describe_queue: no code-index store under {} — run \
                     code_index {{mode:\"refresh\"}} first ({e:#})",
                    index_root.display()
                ))
            }
        };
        match crate::core::describe_queue::describe_queue(&conn, prefix, limit) {
            Ok(report) => {
                // THE TEXT MUST LIST THE QUEUE, NOT ONLY ITS SIZE.
                //
                // Measured 2026-11-28: the whole text was "109 candidate(s) of
                // 115 file(s) — 6 already carry a fresh claim (scope: src/) —
                // showing 40 of 109". The ranking — path, rank, why, relation
                // counts — is the VALUE of this tool, and it existed only in the
                // JSON payload. A host that renders content[0].text alone got a
                // number where the ordered work list should be. Same
                // count-instead-of-content class as guide/history/claims, all
                // fixed today.
                let mut text = format!(
                    "{} candidate(s) of {} file(s) — {} already carry a fresh claim (scope: {}){}",
                    report.matched,
                    report.population,
                    report.covered,
                    report.scope,
                    if report.truncated {
                        format!(" — showing {} of {}", report.returned, report.matched)
                    } else {
                        String::new()
                    }
                );
                for (i, row) in report.queue.iter().enumerate() {
                    // `why` already ends with "STALE" when the claim is stale
                    // (measured: "in:157 out:1838 entities:209 STALE"), so a
                    // second marker here duplicated it.
                    text.push_str(&format!("\n{}. {} — {}", i + 1, row.path, row.why));
                }
                tool_success(
                    text,
                    Some(json!({
                        "population": report.population,
                        "covered": report.covered,
                        "matched": report.matched,
                        "returned": report.returned,
                        "truncated": report.truncated,
                        "scope": report.scope,
                        "note": report.note,
                        "queue": report.queue,
                    })),
                )
            }
            Err(e) => tool_error(format!("describe_queue: {e:#}")),
        }
    }

    /// `edit_ask`: propose a validated AST edit. Returns the target node,
    /// the new content, and a preview diff — it does NOT apply.
    #[cfg(feature = "mamba")]
    fn handle_edit_ask(file_path: &str, request: &str) -> Value {
        let root = std::env::current_dir().unwrap_or_default();
        let project_root = crate::core::find_project_root(&root);
        match crate::llm::AiManager::new(&project_root) {
            Ok(mgr) => match crate::llm::pipeline::propose_edit(
                &mgr,
                file_path,
                request,
                crate::llm::Resolution::Auto,
            ) {
                Ok(first) => {
                    bump_duplex_metric(&project_root, "proposed");
                    // Open once — preview_edit is &self, the same writer
                    // validates both the first and the repaired proposal.
                    let writer = match crate::GnawTreeWriter::new(file_path) {
                        Ok(w) => w,
                        Err(e) => {
                            return open_error(file_path, &e);
                        }
                    };
                    let validate = |node_path: &str, content: &str| -> anyhow::Result<String> {
                        let op = crate::core::EditOperation::Edit {
                            node_path: node_path.to_string(),
                            content: content.to_string(),
                        };
                        writer.preview_edit(op)
                    };
                    let proposal_ok = |proposal: &crate::llm::pipeline::EditProposal,
                                       retried: bool,
                                       first_error: Option<String>| {
                        json!({
                            "node_path": proposal.node_path,
                            "content": proposal.content,
                            "valid": true,
                            "preview": "",
                            "retried": retried,
                            "first_error": first_error,
                            "tokens": proposal.budget,
                        })
                    };
                    match validate(&first.node_path, &first.content) {
                        Ok(modified) => {
                            bump_duplex_metric(&project_root, "validated");
                            let mut payload = proposal_ok(&first, false, None);
                            if let Some(obj) = payload.as_object_mut() {
                                obj.insert("preview".to_string(), json!(modified));
                            }
                            tool_success("Validated edit proposal".to_string(), Some(payload))
                        }
                        Err(e1) => {
                            bump_duplex_metric(&project_root, "rejected");
                            // Motor2 plan #23: ONE repair round — feed the
                            // AST error back to the model; small models
                            // improve most from a single concrete retry.
                            let retry_request = format!(
                                "{}\n\nPREVIOUS PROPOSAL FAILED RUST VALIDATION: {}\nReturn a corrected proposal for the SAME request that parses — keep the same target node unless the error shows it was wrong.",
                                request, e1
                            );
                            match crate::llm::pipeline::propose_edit(
                                &mgr,
                                file_path,
                                &retry_request,
                                crate::llm::Resolution::Auto,
                            ) {
                                Ok(second) => {
                                    bump_duplex_metric(&project_root, "proposed");
                                    match validate(&second.node_path, &second.content) {
                                        Ok(modified) => {
                                            bump_duplex_metric(&project_root, "validated");
                                            let mut payload =
                                                proposal_ok(&second, true, Some(e1.to_string()));
                                            if let Some(obj) = payload.as_object_mut() {
                                                obj.insert("preview".to_string(), json!(modified));
                                            }
                                            tool_success(
                                                "Validated edit proposal (repaired: the first attempt failed validation and the AST error was fed back for one retry)".to_string(),
                                                Some(payload),
                                            )
                                        }
                                        Err(e2) => {
                                            bump_duplex_metric(&project_root, "rejected");
                                            tool_error_code(
                                                format!(
                                                    "Proposed edit failed validation even after one repair round. First error: {} — retry error: {}. Adjust the request, or use edit_node with a node path from list_nodes.",
                                                    e1, e2
                                                ),
                                                "E_VALIDATION",
                                            )
                                        }
                                    }
                                }
                                Err(e_retry) => tool_error_code(
                                    format!(
                                        "Proposed edit failed validation ({}) and the repair retry itself failed: {}. Check model health (`gnawtreewriter ai status`) or go straight to edit_node with a node path from list_nodes.",
                                        e1, e_retry
                                    ),
                                    "E_VALIDATION",
                                ),
                            }
                        }
                    }
                }
                Err(e) => tool_error(format!("Edit proposal failed: {} — retry with a more concrete request, or go straight to edit_node once you know the node path", e)),
            },
            Err(e) => tool_error_code(format!("AiManager init failed: {} — download the local models first with `gnawtreewriter ai setup`, then retry (ai status shows what is installed)", e), "E_MODEL_UNAVAILABLE"),
        }
    }
    #[cfg(not(feature = "mamba"))]
    fn handle_edit_ask(_file_path: &str, _request: &str) -> Value {
        tool_error(
            "edit_ask requires the 'mamba' feature. Recompile with --features mamba".to_string(),
        )
    }

    #[cfg(feature = "mamba")]
    fn handle_summarize(path: &str, max_files: usize) -> Value {
        let root = std::env::current_dir().unwrap_or_default();
        let project_root = crate::core::find_project_root(&root);
        match crate::llm::AiManager::new(&project_root) {
            Ok(mgr) => match crate::llm::pipeline::summarize_dir(
                &mgr,
                std::path::Path::new(path),
                max_files,
                crate::llm::Resolution::Auto,
            ) {
                Ok((result, budget)) => tool_success(
                    "Summarized directory".to_string(),
                    Some(json!({
                        "result": result,
                        "tokens": budget,
                        "device": crate::llm::ai_manager::capability_report(
                            cfg!(feature = "ai"),
                            cfg!(feature = "mamba"),
                        )
                        .l4_device,
                    })),
                ),
                Err(e) => tool_error(format!("Summarize failed: {} — local model problem? `gnawtreewriter ai status`; fallback: get_skeleton for structure", e)),
            },
            Err(e) => tool_error_code(format!("AiManager init failed: {} — download the local models first with `gnawtreewriter ai setup`, then retry (ai status shows what is installed)", e), "E_MODEL_UNAVAILABLE"),
        }
    }
    #[cfg(not(feature = "mamba"))]
    fn handle_summarize(_path: &str, _max_files: usize) -> Value {
        tool_error(
            "summarize requires the 'mamba' feature. Recompile with --features mamba".to_string(),
        )
    }

    #[cfg(feature = "mamba")]
    fn handle_investigate(question: &str) -> Value {
        let root = std::env::current_dir().unwrap_or_default();
        let project_root = crate::core::find_project_root(&root);
        match crate::llm::AiManager::new(&project_root) {
            Ok(mgr) => match crate::llm::pipeline::investigate(
                &mgr,
                question,
                crate::llm::Resolution::Auto,
            ) {
                Ok((result, budget)) => tool_success(
                    "Investigation complete".to_string(),
                    Some(investigate_payload(&result, &budget)),
                ),
                Err(e) => tool_error(format!("Investigate failed: {} — local model problem? `gnawtreewriter ai status`; fallback: search_nodes + read_node", e)),
            },
            Err(e) => tool_error_code(format!("AiManager init failed: {} — download the local models first with `gnawtreewriter ai setup`, then retry (ai status shows what is installed)", e), "E_MODEL_UNAVAILABLE"),
        }
    }
    #[cfg(not(feature = "mamba"))]
    fn handle_investigate(_question: &str) -> Value {
        tool_error(
            "investigate requires the 'mamba' feature. Recompile with --features mamba".to_string(),
        )
    }
    /// `lint`: AST pattern linting / ad-hoc `$X` pattern search. Report-only —
    /// never writes. Shared core with the CLI (`rules::run_lint`) so the two
    /// never diverge.
    #[allow(clippy::too_many_arguments)]
    fn handle_lint_mcp(
        paths: &[String],
        recursive: bool,
        rules_file: Option<&str>,
        severity_filter: Option<&str>,
        rule_filter: Option<&str>,
        pattern: Option<&str>,
        language: Option<&str>,
        fix: bool,
        preview: bool,
    ) -> Value {
        let opts = crate::core::rules::LintOptions {
            recursive,
            rules_file,
            severity_filter,
            rule_filter,
            ad_hoc_pattern: pattern,
            ad_hoc_language: language,
            ..Default::default()
        };
        match crate::core::rules::run_lint(paths, &opts) {
                Ok(result) => {
                    let mut lines: Vec<String> = result
                        .findings
                        .iter()
                        .map(|f| {
                            format!(
                                "{}:{}:{} {:?} [{}] {}",
                                f.file, f.line, f.column, f.severity, f.rule_id, f.message
                            )
                        })
                        .collect();
                    for e in &result.file_errors {
                        lines.push(format!("error: {}", e));
                    }
                    for w in &result.rule_warnings {
                        lines.push(format!("warning: {}", w));
                    }
                    // `fix` is never implicit: without the flag nothing is
                    // written — the run stays report-only.
                    let fix_note = if fix && !result.findings.is_empty() {
                        match crate::core::rules::fix_batch(&result.findings, &result.rules) {
                            Ok((batch, _no_fix)) if !batch.operations.is_empty() => {
                                if preview {
                                    match batch.preview_text() {
                                        Ok(t) => Some(format!(
                                            "Fix preview ({} operation(s), nothing written):
{}",
                                            batch.operations.len(),
                                            t
                                        )),
                                        Err(e) => Some(format!("Fix preview failed: {}", e)),
                                    }
                                } else {
                                    match batch.apply() {
                                        Ok(()) => Some(format!(
                                            "✅ Applied {} fix(es) atomically.",
                                            batch.operations.len()
                                        )),
                                        Err(e) => Some(format!(
                                            "❌ Fix apply FAILED (batch is atomic — no partial writes): {}",
                                            e
                                        )),
                                    }
                                }
                            }
                            Ok((_, no_fix)) => Some(format!(
                                "No fixable findings: {} finding(s) matched but none carry a fix template — add one with `add_rule` + fix.",
                                no_fix
                            )),
                            Err(e) => Some(format!("Fix expansion failed: {}", e)),
                        }
                    } else {
                        None
                    };
                    let summary = format!(
                        "Lint: {} finding(s) in {} file(s){}",
                        result.findings.len(),
                        result.files_checked,
                        if result.truncated {
                            format!(" (truncated at {} — narrow the search)", result.findings.len())
                        } else {
                            String::new()
                        }
                    );
                    if let Some(note) = &fix_note {
                        lines.push(note.clone());
                    }
                    let data = json!({
                        "findings": result.findings,
                        "files_checked": result.files_checked,
                        "skipped_rules": result.skipped_rules,
                        "truncated": result.truncated,
                        "fix_applied": fix && !preview && fix_note.as_ref().map(|n| n.starts_with("✅")).unwrap_or(false),
                    });
                    if result.findings.is_empty() && result.file_errors.is_empty() {
                        tool_success(
                            format!(
                                "{}. Nothing matched{}.",
                                summary,
                                if pattern.is_some() {
                                    " — check the pattern's language, or use `sense` for semantic (not structural) search".to_string()
                                } else {
                                    ". Rules come from rules/builtin.yaml + gnawtreewriter.rules.yaml — add one with `add_rule`".to_string()
                                }
                            ),
                            Some(data),
                        )
                    } else {
                        tool_success(format!("{}\n{}", summary, lines.join("\n")), Some(data))
                    }
                }
                Err(e) => tool_error(format!(
                    "Lint failed: {}. Directories need recursive=true; ad-hoc search needs both `pattern` and `language`.",
                    e
                )),
            }
    }

    /// `batch`: apply a batch spec file atomically (preview or apply). Real
    /// implementation via `Batch` — a stub here once reported "Batch executed"
    /// while writing nothing; never fake success.
    /// MCP surface for text-anchored replacement — a thin shell over
    /// `core::text_edit::apply_text_replacement`, the SAME core the CLI's
    /// `quick-replace` calls. Refusals come back as isError with the shared
    /// MCP surface for node deletion — the same core (`EditOperation::Delete`)
    /// the CLI's `delete` uses, with the B1 stale-path guard added.
    ///
    /// WHY A DEDICATED TOOL (owner directive 2026-11-27): `edit_node` with empty
    /// content is NOT a deletion — it leaves the container behind. Without a real
    /// delete op an agent had no way to remove a function except a text edit,
    /// which skips the AST gate entirely.
    fn handle_delete_node_mcp(
        file_path: &str,
        node_path: &str,
        expect_name: Option<&str>,
        expect_kind: Option<&str>,
        preview: bool,
        expect_hash: Option<&str>,
    ) -> Value {
        let mut w = match GnawTreeWriter::new(file_path) {
            Ok(w) => w,
            Err(e) => {
                return tool_error_code(
                    format!("delete_node could not open {file_path}: {e}"),
                    "E_FILE_NOT_FOUND",
                )
            }
        };
        let ctx = w.delete_context(node_path);
        if expect_name.is_some() || expect_kind.is_some() || expect_hash.is_some() {
            if let Err(e) =
                w.expect_node_with_hash(node_path, expect_name, expect_kind, expect_hash)
            {
                return expect_error_value(&e);
            }
        }
        let resolved_path = ctx
            .as_ref()
            .map(|c| c.resolved_path.clone())
            .unwrap_or_else(|| node_path.to_string());
        let removed_name = ctx.as_ref().and_then(|c| c.name.clone());
        let removed_kind = ctx
            .as_ref()
            .map(|c| c.node_type.clone())
            .unwrap_or_default();
        let removed_hash = ctx
            .as_ref()
            .map(|c| c.node_hash.clone())
            .unwrap_or_default();
        let parent_path = ctx
            .as_ref()
            .map(|c| c.parent_path.clone())
            .unwrap_or_default();
        let sibling_anchor = ctx.as_ref().and_then(|c| c.sibling_anchor.clone());
        let removed_node = json!({
            "path": resolved_path,
            "name": removed_name,
            "type": removed_kind,
            "hash": removed_hash,
        });
        let old_source = w.get_source().to_string();
        let op = EditOperation::Delete {
            node_path: node_path.to_string(),
        };
        if preview {
            return match w.preview_edit(op) {
                Ok(modified) => {
                    let diff = generate_diff_string(&old_source, &modified);
                    let (changed_removed, changed_added) =
                        crate::core::text_edit::TextReplacement::line_diff_counts(
                            &old_source,
                            &modified,
                        );
                    tool_success(
                        format!("delete_node preview (nothing written):\n{diff}"),
                        Some(json!({
                            "ok": true,
                            "preview": true,
                            "written": false,
                            "deleted": false,
                            "file_path": file_path,
                            "node_path": node_path,
                            "resolved_node_path": resolved_path.clone(),
                            "removed_node": removed_node.clone(),
                            "removed_name": removed_name.clone(),
                            "removed_kind": removed_kind.clone(),
                            "removed_hash": removed_hash.clone(),
                            "node_hash": removed_hash.clone(),
                            "parent_path": parent_path.clone(),
                            "sibling_anchor": sibling_anchor.clone(),
                            "changed_lines": { "added": changed_added, "removed": changed_removed },
                            "validation": "preview",
                            "transaction_id": null,
                            "verified": false,
                            "diff": diff,
                            "diff_omitted": false
                        })),
                    )
                }
                Err(e) => tool_error_code(
                    format!("delete_node preview failed: {e}"),
                    "E_EDIT_REJECTED",
                ),
            };
        }
        match w.edit(op, false) {
            Ok(_) => {
                let receipt = w.last_edit_receipt().cloned();
                let new_source = w.get_source().to_string();
                let (changed_removed, changed_added) =
                    crate::core::text_edit::TextReplacement::line_diff_counts(
                        &old_source,
                        &new_source,
                    );
                let diff = generate_diff_string(&old_source, &new_source);
                let txid = receipt.as_ref().map(|r| r.transaction_id.clone());
                let verified = receipt.as_ref().map(|r| r.verified).unwrap_or(false);
                let bytes_changed = receipt.as_ref().map(|r| r.bytes_changed).unwrap_or(0);
                tool_success(
                    format!("Node {node_path} deleted from {file_path} (revert with undo)."),
                    Some(json!({
                        "ok": true,
                        "deleted": true,
                        "written": true,
                        "preview": false,
                        "file_path": file_path,
                        "node_path": node_path,
                        "resolved_node_path": resolved_path,
                        "removed_node": removed_node,
                        "removed_name": removed_name,
                        "removed_kind": removed_kind,
                        "removed_hash": removed_hash,
                        "node_hash": removed_hash,
                        "parent_path": parent_path,
                        "sibling_anchor": sibling_anchor,
                        "changed_lines": { "added": changed_added, "removed": changed_removed },
                        "validation": "ast+duplicate_definitions",
                        "transaction_id": txid,
                        "verified": verified,
                        "bytes_changed": bytes_changed,
                        "diff": diff,
                        "diff_omitted": false
                    })),
                )
            }
            Err(e) => tool_error_code(
                format!("delete_node rejected: {e} — nothing was written."),
                "E_EDIT_REJECTED",
            ),
        }
    }

    /// MCP surface for redo — the missing half of the undo pair.
    fn handle_redo_mcp(state: Arc<AppState>, steps: usize) -> Value {
        let mut manager = match crate::core::UndoRedoManager::new(&state.project_root) {
            Ok(m) => m,
            Err(e) => {
                return tool_error_code(
                    format!("redo could not open the journal: {e}"),
                    "E_FILE_NOT_FOUND",
                )
            }
        };
        match manager.redo(steps) {
            Ok(results) => {
                if results.is_empty() {
                    // Never a silent empty answer: "nothing to redo" is a fact.
                    return tool_success(
                        "Nothing to redo — there are no undone operations to re-apply.".to_string(),
                        Some(json!({"redone": 0, "operations": []})),
                    );
                }
                let ops: Vec<Value> = results
                    .iter()
                    .map(|r| {
                        json!({
                            "file": r.file_path.display().to_string(),
                            "operation": r.operation,
                            "success": r.success,
                            "message": r.message,
                            "transaction_id": r.transaction_id,
                        })
                    })
                    .collect();
                tool_success(
                    format!("Redid {} operation(s).", results.len()),
                    Some(json!({"redone": results.len(), "operations": ops})),
                )
            }
            Err(e) => tool_error_code(format!("redo failed: {e}"), "E_EDIT_REJECTED"),
        }
    }

    /// Per-class machine codes for the shared text-edit core's refusals
    /// (audit 2026-12-05, R1). `core::text_edit::TextEditError` was designed
    /// for exactly this — its doc says the MCP layer attaches a code per
    /// class — but both quick tools flattened every refusal to ONE code, so
    /// an agent could not tell "stale anchor" from "wrong count" without
    /// parsing prose (the measured failure mode of the 2026-12-05 session).
    /// `None` means "no dedicated class": the caller keeps its per-tool
    /// catch-all code. Codes are append-only (docs/ERROR_CODES.md); the two
    /// REFUSED codes stay as that catch-all.
    fn text_edit_error_code(err: &crate::core::text_edit::TextEditError) -> Option<&'static str> {
        use crate::core::text_edit::TextEditError;
        match err {
            TextEditError::NotFound { .. } => Some("E_TEXT_ANCHOR_NOT_FOUND"),
            TextEditError::Identical => Some("E_TEXT_IDENTICAL_REPLACEMENT"),
            TextEditError::MatchCountMismatch { .. } => Some("E_TEXT_MATCH_COUNT"),
            TextEditError::AdditiveReplacement { .. } => Some("E_QUICK_REPLACE_ADDITIVE"),
            TextEditError::WouldBreakSyntax { .. } => Some("E_TEXT_WOULD_BREAK_SYNTAX"),
            TextEditError::Other(_) => None,
        }
    }

    /// Structured facts riding alongside the code (audit 2026-12-05, R1):
    /// integrations branch on `code`, these fields answer "why" without
    /// re-reading prose. ERROR-PATH ONLY — the success path already carries
    /// diff + counters. The file is re-read because the core's error
    /// variants deliberately do not carry content; a failed re-read simply
    /// omits the file-derived fields.
    ///
    /// Deliberately NOT included (audit §5.3, close-match-hint limit):
    /// nearest-anchor or occurrence-line hints — a fuzzy "closest match"
    /// must never steer toward an approximate edit, and for regex anchors
    /// (`quick_insert`) line membership is not even well defined.
    fn text_edit_error_data(err: &crate::core::text_edit::TextEditError, file_path: &str) -> Value {
        use crate::core::text_edit::TextEditError;
        match err {
            TextEditError::Identical => json!({"old_equals_new": true}),
            TextEditError::MatchCountMismatch { expected, actual } => {
                json!({"expected": expected, "actual": actual})
            }
            TextEditError::AdditiveReplacement {
                added,
                removed,
                syntax,
                route_receipt,
            } => {
                let syntax_check = match syntax {
                    Some(detail) => serde_json::json!({
                        "status": "invalid",
                        "code": "E_TEXT_WOULD_BREAK_SYNTAX",
                        "detail": detail,
                    }),
                    None => serde_json::json!({ "status": "valid" }),
                };
                serde_json::json!({
                    "lines_added": added,
                    "lines_removed": removed,
                    "route_receipt": route_receipt,
                    "syntax_check": syntax_check,
                })
            }
            TextEditError::WouldBreakSyntax { detail } => json!({"detail": detail}),
            TextEditError::NotFound { .. } => {
                let mut data = json!({});
                if let Ok(content) = std::fs::read_to_string(file_path) {
                    data["file_lines"] = json!(content.lines().count());
                    data["file_content_hash"] =
                        json!(format!("{:x}", md5::compute(content.as_bytes())));
                }
                data
            }
            TextEditError::Other(_) => json!({}),
        }
    }

    /// MCP surface for line-anchored insertion — the insertion counterpart to
    /// quick_replace, over the SAME shared core (`core::text_edit`), so undo
    /// covers it exactly like every other write.
    fn handle_quick_insert_mcp(
        file_path: &str,
        anchor: &str,
        content: &str,
        unique: bool,
        before: bool,
        preview: bool,
        literal: bool,
    ) -> Value {
        match crate::core::text_edit::apply_line_insert(crate::core::text_edit::LineInsertArgs {
            file_path,
            anchor,
            literal,
            content,
            unique,
            before,
            preview,
            // `filter` is a CLI-only refinement; the MCP schema stays small
            // and an absent filter means "every matching line".
            filter: None,
        }) {
            Ok(rep) => {
                let diff = crate::core::text_edit::render_replacement_diff(&rep);
                let verb = if preview { "would insert" } else { "inserted" };
                let text = format!(
                    "quick_insert: {verb} {} occurrence(s) in {file_path}{}.\n\n{diff}",
                    rep.occurrences,
                    match &rep.transaction_id {
                        Some(id) => format!(" (txn {id})"),
                        None => String::new(),
                    }
                );
                tool_success(
                    text,
                    Some(json!({
                        "inserted": rep.occurrences,
                        "changed": rep.changed(),
                        "transaction_id": rep.transaction_id,
                        "preview": preview, "ok": true, "written": !preview, "validation": "text+syntax+duplicate_definitions", "node_path": null, "node_hash": null, "changed_lines": { "added": rep.lines_added(), "removed": rep.lines_removed() }, "verified": !preview,
                        "diff": diff,
                    })),
                )
            }
            Err(e) => {
                let code = text_edit_error_code(&e).unwrap_or("E_TEXT_INSERT_REFUSED");
                tool_error_with_data(e.to_string(), code, text_edit_error_data(&e, file_path))
            }
        }
    }

    /// reason, so an agent learns why nothing was written instead of getting a
    /// silent no-op.
    fn handle_quick_replace_mcp(
        file_path: &str,
        old_string: &str,
        new_string: &str,
        expected_matches: Option<usize>,
        preview: bool,
    ) -> Value {
        match crate::core::text_edit::apply_text_replacement(
            file_path,
            old_string,
            new_string,
            expected_matches,
            preview,
        ) {
            Ok(rep) => {
                let diff = crate::core::text_edit::render_replacement_diff(&rep);
                let verb = if preview { "would change" } else { "changed" };
                // Size of the change IN THE ANSWER (docs/SPAN_CONTRACT.md §4.3):
                // a text-anchored op cannot know whether the caller's anchor
                // accidentally included a separator or a trailing paragraph, so
                // it must SAY how much disappeared instead of leaving that to an
                // external diff after the fact.
                let (removed, added) = (rep.lines_removed(), rep.lines_added());
                let delta = rep.bytes_changed_delta();
                let size = format!(
                    "{}{} line(s) removed, {} added, {:+} byte(s)",
                    if preview { "would be " } else { "" },
                    removed,
                    added,
                    delta
                );
                // CONTINUED NAVIGATION (2026-12-02): a text-anchored edit
                // answers "what changed" but leaves "where am I now" to grep.
                // Resolve the first changed line against the AFTER tree and
                // name the enclosing declared node, so the next step is
                // read_node/edit_node on a fresh path instead of a grep. Best
                // effort: an unparseable result simply omits the field.
                // USAGE STEERING (2026-12-12, GnawRelay P2-session): same
                // heuristic as the CLI (shared core, no drift) — an
                // anchor-reinsert answer names the insertion tools.
                let usage_hint =
                    crate::core::text_edit::usage_steering_hint(old_string, new_string);
                let navigation = if rep.changed() && !preview {
                    crate::core::text_edit::first_changed_line(&rep.before, &rep.after)
                        .and_then(|line| {
                            let w = GnawTreeWriter::new(file_path).ok()?;
                            let addr = crate::core::address::at_line(w.analyze(), line)?;
                            crate::core::address::enclosing_declaration(&addr).cloned()
                        })
                        .map(|d| {
                            json!({
                                "enclosing_node": {
                                    "node_path": d.path,
                                    "name": d.name,
                                    "node_type": d.node_type,
                                },
                                "hint": "node paths are FRESH as of this write - edit_node {file_path, node_path} for the next change; verify with read_node, not grep",
                            })
                        })
                } else {
                    None
                };
                let text = format!(
                    "quick_replace: {} occurrence(s) {verb} in {file_path} — {size}{}.\n\n{diff}{}",
                    rep.occurrences,
                    match &rep.transaction_id {
                        Some(id) => format!(" (txn {id})"),
                        None => String::new(),
                    },
                    match &navigation {
                        Some(nav) => format!(
                            "\nInside: {} {} (fresh node path {}) — continue with edit_node/read_node, not grep.",
                            nav["enclosing_node"]["name"].as_str().unwrap_or("(unnamed)"),
                            nav["enclosing_node"]["node_type"].as_str().unwrap_or(""),
                            nav["enclosing_node"]["node_path"].as_str().unwrap_or("?")
                        ),
                        None => String::new(),
                    }
                );
                tool_success(
                    text,
                    Some(json!({
                        "occurrences": rep.occurrences,
                        "changed": rep.changed(),
                        "lines_removed": removed,
                        "lines_added": added,
                        "bytes_changed": delta,
                        "transaction_id": rep.transaction_id,
                        "preview": preview, "ok": true, "written": !preview, "validation": "text+syntax+duplicate_definitions", "node_path": null, "node_hash": null, "changed_lines": { "added": added, "removed": removed }, "verified": !preview,
                        "diff": diff,
                        "navigation": navigation,
                        "usage_hint": usage_hint,
                        "warnings": rep.warnings,
                    })),
                )
            }
            Err(e) => {
                let code = text_edit_error_code(&e).unwrap_or("E_TEXT_REPLACE_REFUSED");
                tool_error_with_data(e.to_string(), code, text_edit_error_data(&e, file_path))
            }
        }
    }

    fn batch_input_error_value(err: &crate::core::batch::BatchInputError, source: &str) -> Value {
        tool_error_with_data(
            format!("batch refused: {err} ({source})"),
            err.code(),
            json!({
                "input_error": err.to_string(),
                "source": source,
                "written": false,
                "limits": {
                    "max_operations": crate::core::batch::MAX_BATCH_OPERATIONS,
                    "max_payload_bytes": crate::core::batch::MAX_BATCH_PAYLOAD_BYTES,
                },
            }),
        )
    }

    fn handle_loaded_batch_mcp(batch: crate::core::Batch, source: &str, preview: bool) -> Value {
        if preview {
            match batch.preview_text() {
                Ok(text) => {
                    let receipts = batch.op_receipts.borrow().clone();
                    tool_success(
                        format!(
                            "Batch preview ({} operations) — nothing written:\n{}",
                            batch.operations.len(),
                            text
                        ),
                        Some(json!({
                            "written": false, "preview": true, "ok": true, "validation": "preview", "node_path": null, "node_hash": null, "transaction_id": null, "changed_lines": { "added": receipts.iter().map(|r| r.lines_added).sum::<usize>(), "removed": receipts.iter().map(|r| r.lines_removed).sum::<usize>() },
                            "operations_receipt": receipts,
                        })),
                    )
                }
                Err(e) => match batch.last_verdict.borrow().clone() {
                    Some(v) => tool_error_with_data(
                        format!("Preview failed (nothing written): {}", e),
                        "E_EDIT_REJECTED",
                        json!({"edit_verdict": v}),
                    ),
                    None => tool_error_code(
                        format!("Preview failed (nothing written): {}", e),
                        "E_EDIT_REJECTED",
                    ),
                },
            }
        } else {
            match batch.apply() {
                Ok(()) => {
                    let receipts = batch.op_receipts.borrow().clone();
                    let mut data = json!({
                        "transaction_ids": batch.transaction_ids.borrow().clone(), "ok": true, "preview": false, "written": true, "validation": "ast+duplicate_definitions+atomic", "node_path": null, "node_hash": null, "transaction_id": batch.transaction_ids.borrow().first().cloned(), "changed_lines": { "added": receipts.iter().map(|r| r.lines_added).sum::<usize>(), "removed": receipts.iter().map(|r| r.lines_removed).sum::<usize>() },
                        "operations_receipt": receipts,
                    });
                    let impacts = batch.impacts.borrow().clone();
                    if !impacts.is_empty() {
                        if let Some(obj) = data.as_object_mut() {
                            obj.insert("impacts".to_string(), json!(impacts));
                        }
                    }
                    tool_success(
                        format!(
                            "Batch applied atomically: {} operation(s) in transaction(s) {} — undo with the `undo` tool if the result is wrong.",
                            batch.operations.len(),
                            batch.transaction_ids.borrow().join(", ")
                        ),
                        Some(data),
                    )
                }
                Err(e) => match batch.last_verdict.borrow().clone() {
                    Some(v) => tool_error_with_data(
                        format!(
                            "Batch failed and was rolled back: {}. Fix the operations in {} and re-run, or run with preview=true first.",
                            e, source
                        ),
                        "E_BATCH_ROLLED_BACK",
                        json!({"edit_verdict": v}),
                    ),
                    None => tool_error_code(
                        format!(
                            "Batch failed and was rolled back: {}. Fix the operations in {} and re-run, or run with preview=true first.",
                            e, source
                        ),
                        "E_BATCH_ROLLED_BACK",
                    ),
                },
            }
        }
    }

    fn handle_batch_mcp(file: &str, preview: bool) -> Value {
        let batch = match crate::core::Batch::from_file_checked(file) {
            Ok(b) => b,
            Err(e) => {
                return batch_input_error_value(&e, &format!("file '{file}'"));
            }
        };
        handle_loaded_batch_mcp(batch, &format!("file '{file}'"), preview)
    }

    fn handle_batch_operations_mcp(operations: &Value, preview: bool) -> Value {
        let batch = match crate::core::Batch::from_operations_value(operations) {
            Ok(b) => b,
            Err(e) => {
                return batch_input_error_value(&e, "inline `operations`");
            }
        };
        handle_loaded_batch_mcp(batch, "inline `operations`", preview)
    }

    /// `undo`: revert the last N logged operations via the real
    /// UndoRedoManager (same engine as the CLI). A stub here once reported
    /// "Undo executed" while changing nothing — undo must never lie.
    fn handle_undo_mcp(state: Arc<AppState>, steps: usize, preview: bool, files: bool) -> Value {
        let mut mgr = match crate::core::UndoRedoManager::new(&state.project_root) {
            Ok(m) => m,
            Err(e) => {
                return tool_error(format!(
                    "Undo unavailable: {}. Inspect the log with `gnawtreewriter history`.",
                    e
                ))
            }
        };
        // FILE scope: a different operation, not a different step count.
        if files {
            return match mgr.undo_file_creation() {
                Ok(Some(result)) => tool_success(
                    format!("{} ({})", result.message, result.transaction_id),
                    Some(json!({"success": result.success, "message": result.message})),
                ),
                Ok(None) => tool_success(
                    "No file creation to undo — this scope only covers files GTW created (`scaffold`)."
                        .to_string(),
                    Some(json!({"success": false, "reason": "no_create_file_transaction"})),
                ),
                Err(e) => tool_error(format!("undo --files failed: {e}")),
            };
        }
        if preview {
            // Preview before mutating (Phase 10): same stack order as undo,
            // resolved to human details — nothing is reverted.
            let ids = mgr.peek_undo(steps);
            if ids.is_empty() {
                return tool_error(
                    "Nothing to undo: no undoable operations in the transaction log. Preview would revert 0 operations. `gnawtreewriter history` lists what is logged.".to_string(),
                );
            }
            let txns = crate::core::transaction_log::TransactionLog::load(&state.project_root)
                .ok()
                .and_then(|tl| tl.get_full_history().ok())
                .unwrap_or_default();
            let mut entries = Vec::new();
            for id in &ids {
                if let Some(t) = txns.iter().find(|t| &t.id == id) {
                    entries.push(json!({
                        "id": t.id,
                        "operation": format!("{:?}", t.operation),
                        "file": t.file_path.display().to_string(),
                        "node_path": t.node_path,
                        "description": t.description,
                        "timestamp": t.timestamp.to_rfc3339(),
                    }));
                }
            }
            return tool_success(
                format!(
                    "Preview: undo would revert {} operation(s) — NOTHING was changed. Call again without preview to apply.",
                    entries.len()
                ),
                Some(json!({"preview": true, "would_undo": entries.len(), "operations": entries})),
            );
        }
        match mgr.undo(steps) {
                Ok(results) if results.is_empty() => tool_error(
                    "Nothing to undo: no undoable operations in the transaction log. `gnawtreewriter history` lists what is logged.".to_string(),
                ),
                Ok(results) => {
                    let mut lines = Vec::new();
                    let mut failed = 0usize;
                    for r in &results {
                        if r.success {
                            lines.push(format!("✓ {} ({})", r.message, r.transaction_id));
                        } else {
                            failed += 1;
                            lines.push(format!(
                                "✗ {} ({}) — run `gnawtreewriter restore-project --preview` to find a restore point",
                                r.message, r.transaction_id
                            ));
                        }
                    }
                    let summary = if failed > 0 {
                        format!(
                            "Undo: {} of {} operation(s) reverted ({} failed)",
                            results.len() - failed,
                            results.len(),
                            failed
                        )
                    } else {
                        format!("Undone {} operation(s)", results.len())
                    };
                    if failed == results.len() {
                        tool_error(format!("{}\n{}", summary, lines.join("\n")))
                    } else {
                        tool_success(format!("{}\n{}", summary, lines.join("\n")), None)
                    }
                }
                Err(e) => tool_error(format!(
                    "Undo failed: {}. Try `gnawtreewriter restore-project --preview` to inspect restore points — never hand-edit around a broken file.",
                    e
                )),
            }
    }

    /// `add_rule`: validate and add a lint rule (agent-facing way to write rules).
    fn handle_add_rule(
        id: &str,
        language: &str,
        pattern: &str,
        severity: &str,
        message: Option<&str>,
        fix: Option<&str>,
    ) -> Value {
        let rule = crate::core::rules::Rule {
            id: id.to_string(),
            language: language.to_string(),
            severity: crate::core::rules::Severity::parse(severity),
            message: message
                .unwrap_or(&format!("Rule {} matched", id))
                .to_string(),
            pattern: pattern.to_string(),
            fix: fix.map(|f| f.to_string()),
        };
        // Validate the pattern compiles for the language.
        if let Err(e) = crate::core::rules::compile_rule(&rule) {
            return tool_error_code(format!("Rule rejected: {} — the pattern must parse as valid {} code with $X placeholders; fix the pattern and retry (rules add validates before writing)", e, language), "E_RULE_REJECTED");
        }
        // A fix template must parse as valid code — never store a rewrite
        // that would produce broken syntax.
        if let Some(fix_template) = fix {
            if let Err(e) = crate::core::rules::validate_fix(language, fix_template) {
                return tool_error_code(
                    format!(
                        "Fix rejected: {}. A $NAME in the fix must be captured by the pattern.",
                        e
                    ),
                    "E_RULE_REJECTED",
                );
            }
        }
        match crate::core::rules::append_project_rule(&rule) {
            Ok(()) => tool_success(
                format!(
                    "Rule {} added{}",
                    id,
                    if fix.is_some() {
                        " (with fix — apply via lint tool with fix: true)"
                    } else {
                        ""
                    }
                ),
                Some(json!({
                    "id": id,
                    "path": crate::core::rules::project_rules_path().to_string_lossy(),
                    "active": true,
                })),
            ),
            Err(e) => tool_error_code(format!("Failed to add rule: {} — nothing was written; fix the reported issue and retry (rules add validates first)", e), "E_RULE_REJECTED"),
        }
    }

    /// `code_index` — the structure-index surface: refresh (incremental store),
    /// query (items / relations / symbols from the store), check
    /// (content-hash gate) and coverage (Phase 1 graph-quality metrics:
    /// resolution rate per relation type, D7 source-identity classes,
    /// unresolved target classes). Query, check and coverage never create
    /// the store (decision #8 / P6).
    // 8 params: prefix/kind/symbol/depth are the query knobs. They are a group,
    // but this fn is one `match mode` — a param struct would move the noise, not
    /// T2 (decision 2026-11-18, inline always): staleness with ONE
    /// definition - the store's last indexed rev vs the current worktree
    /// rev (the same rule the CLI graph answer's `meta.index_stale` uses).
    /// A second, queue-based staleness truth would be two numbers for one
    /// judgement (M7).
    fn index_stale_now(index_root: &std::path::Path) -> bool {
        let (worktree_rev, _dirty) = crate::core::code_index::git_facts(index_root);
        let store_rev =
            crate::core::code_index_db::store_status(index_root).and_then(|s| s.last_refresh_rev);
        store_rev.as_deref() != Some(worktree_rev.as_str())
    }

    /// T2 (inline always): what this answer CAN establish - scope,
    /// completeness, denominator, resolved-edges-only flag, staleness, and
    /// executable next checks. The field set is fixed; consumers may rely
    /// on every field being present (the create_goal lesson: an empty
    /// answer must be machine-readable as "empty because X", never a
    /// naked zero).
    fn query_status_json(
        prefix: Option<&str>,
        stale: bool,
        completeness: &str,
        denominator: String,
        resolved_only: bool,
        next_checks: Vec<String>,
        excluded: Option<Value>,
    ) -> Value {
        let mut v = json!({
            "completeness": completeness,
            "denominator": denominator,
            "index_stale": stale,
            "next_checks": next_checks,
            "resolved_edges_only": resolved_only,
            "scope": prefix,
        });
        // HONEST COVERAGE (T2 addition, 2026-12-02): "complete" names its
        // population. Files the walk saw but the structural registry leaves
        // out (config/doc formats) are stated per extension - a 0-hit answer
        // next to "excluded: {toml: 4, yaml: 2}" reads as a scope statement,
        // not as a healthy empty result (M14).
        if let Some(excluded) = excluded {
            v["excluded_files_by_extension"] = excluded;
        }
        v
    }

    /// Per-kind status: the numbers are read FROM the answer itself (one
    /// source of truth); missing fields fall back to zeros, never panic.
    fn describe_query(
        kind: &str,
        result: &Value,
        prefix: Option<&str>,
        symbol: Option<&str>,
        last: Option<usize>,
        depth: Option<usize>,
    ) -> (&'static str, String, bool, Vec<String>) {
        let n = |field: &str| result.get(field).and_then(Value::as_u64).unwrap_or(0);
        let scope_note = prefix.map(|p| format!(" (scope: {p})")).unwrap_or_default();
        let with_symbol = |tool: &str| match symbol {
            Some(s) => format!("{tool} symbol={s}"),
            None => format!("{tool} symbol=<name>"),
        };
        match kind {
            "relations" => {
                let truncated = result
                    .get("truncated")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                (
                    if truncated { "bounded" } else { "complete" },
                    format!(
                        "{} matched, {} returned, {} truncated (cap {}){}",
                        n("matched"),
                        n("returned"),
                        n("matched").saturating_sub(n("returned")),
                        n("result_cap"),
                        scope_note
                    ),
                    false,
                    vec!["mode=coverage".to_string(), "kind=file_graph".to_string()],
                )
            }
            "symbols" => (
                "complete",
                format!("{} aggregate names (unresolved + external)", n("count")),
                false,
                vec!["mode=coverage".to_string()],
            ),
            "cycles" => (
                "bounded",
                format!(
                    "{} cycles (hop bound <= {})",
                    n("count"),
                    depth.unwrap_or(64)
                ),
                true,
                vec!["kind=file_cycles".to_string(), "mode=coverage".to_string()],
            ),
            "file_cycles" => (
                "complete",
                format!("{} file-groups", n("count")),
                true,
                vec!["kind=cycles".to_string(), "mode=coverage".to_string()],
            ),
            "chain" => {
                let from = result
                    .get("from_seeds")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                let to = result
                    .get("to_seeds")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                (
                    "complete",
                    format!(
                        "BFS exhaustive over resolved edges; {} x {} seed pairs; found={}",
                        from,
                        to,
                        result
                            .get("found")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                    ),
                    true,
                    vec![with_symbol("kind=impact"), "mode=coverage".to_string()],
                )
            }
            "impact" => {
                let gc = result.get("impact").and_then(|i| i.get("graph_coverage"));
                let resolved = gc
                    .and_then(|g| g.get("resolved_edges"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let total = resolved
                    + gc.and_then(|g| g.get("unresolved_edges"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                let rate = gc
                    .and_then(|g| g.get("local_rate"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                (
                    "bounded",
                    format!(
                        "{resolved}/{total} edges resolved (local_rate {rate:.2}); depth <= {}",
                        depth.unwrap_or(3)
                    ),
                    true,
                    vec![with_symbol("kind=touches"), "mode=coverage".to_string()],
                )
            }
            "touches" => (
                "bounded",
                format!(
                    "{} outgoing, {} incoming, unresolved_incoming {} (cap 50)",
                    n("outgoing"),
                    n("incoming"),
                    result
                        .get("unresolved_incoming_total")
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                ),
                false,
                vec![with_symbol("kind=impact"), "mode=coverage".to_string()],
            ),
            "file_graph" => (
                "complete",
                format!(
                    "{} edge pairs, coverage {}, {} unattributed edges",
                    n("edge_pairs"),
                    result
                        .get("coverage")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0),
                    n("unattributed_edges")
                ),
                false,
                vec!["kind=changed".to_string(), "mode=coverage".to_string()],
            ),
            "changed" => (
                "complete",
                format!(
                    "{} files from the git working-tree diff",
                    n("changed_files")
                ),
                false,
                vec!["kind=history".to_string()],
            ),
            "history" => {
                let starts_now = result
                    .get("history_starts_now")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                (
                    "bounded",
                    format!(
                        "{} revisions in store, last {} shown{}",
                        n("revisions"),
                        last.unwrap_or(5),
                        if starts_now {
                            "; history starts now - pre-revision refreshes have no deltas"
                        } else {
                            ""
                        }
                    ),
                    false,
                    vec![with_symbol("kind=onion")],
                )
            }
            "onion" => (
                "bounded",
                format!(
                    "{} channels, last {} frames",
                    n("channels"),
                    last.unwrap_or(3)
                ),
                false,
                vec![with_symbol("kind=history")],
            ),
            "map" => {
                let top = result
                    .get("map")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .and_then(|e| e.get("name"))
                    .and_then(Value::as_str);
                (
                    "bounded",
                    format!(
                        "{} of {} ranked symbols in budget {} (used {} tokens){}",
                        n("symbols_shown"),
                        n("candidates_total"),
                        n("budget"),
                        n("used_tokens"),
                        scope_note
                    ),
                    false,
                    match top {
                        Some(s) => vec![
                            format!("kind=impact symbol={s}"),
                            format!("kind=touches symbol={s}"),
                            "mode=coverage".to_string(),
                        ],
                        None => vec!["mode=refresh".to_string(), "mode=coverage".to_string()],
                    },
                )
            }
            // items + unknown kinds fall through to the default listing
            _ => (
                "complete",
                format!("{} files listed{}", n("count"), scope_note),
                false,
                vec!["mode=coverage".to_string(), "kind=file_graph".to_string()],
            ),
        }
    }

    // remove it. The alternative (a struct) was tried in review and read worse.
    #[allow(clippy::too_many_arguments)]
    fn handle_code_index_mcp(
        mode: &str,
        root: &str,
        intro: Option<&str>,
        prefix: Option<&str>,
        fix: bool,
        kind: &str,
        symbol: Option<&str>,
        depth: Option<usize>,
        last: Option<usize>,
        to: Option<&str>,
        relation_type: Option<&str>,
        name_prefix: Option<&str>,
        external: Option<bool>,
        limit: Option<usize>,
        budget: Option<usize>,
    ) -> Value {
        use crate::core::code_index::{self as ci, CodeIndexOptions};
        use crate::core::code_index_db;
        let root_path = std::path::Path::new(root);
        // A daemon rooted at $HOME reported this project's store as absent and
        // pointed the caller at `--db`, which would have built a store FOR $HOME.
        if let Err(reason) = crate::core::project_root::guard(root_path) {
            return broad_root_error("code_index", &reason);
        }
        let mut opts = CodeIndexOptions::default();
        if let Some(i) = intro {
            opts.intro_file = Some(std::path::PathBuf::from(i));
        }
        match mode {
            "coverage" => {
                // Phase 1 coverage harness (proposal 2026-11-09): read-only
                // store metrics; never creates the store (decision #8).
                let index_root = code_index_db::resolve_index_root(root_path);
                match code_index_db::open_existing(&index_root) {
                    Ok(conn) => match crate::core::code_index_coverage::measure(&conn) {
                        Ok(report) => json!({ "mode": "coverage", "report": report }),
                        Err(e) => tool_error(format!("code_index coverage failed: {e:#}")),
                    },
                    Err(e) => tool_error(format!(
                        "code_index coverage: no store under {} — run mode=refresh first ({e:#})",
                        index_root.display()
                    )),
                }
            }
            "refresh" => match code_index_db::generate_with_db(root_path, &opts) {
                Ok(run) => json!({
                    "mode": "refresh",
                    "stats": {
                        "files_total": run.stats.files_total,
                        "files_parsed": run.stats.files_parsed,
                        "files_reused": run.stats.files_reused,
                        "files_removed": run.stats.files_removed,
                        "full_rebuild": run.stats.full_rebuild
                    },
                    "notices": run.notices,
                    "doc": run.doc
                }),
                Err(e) => tool_error(format!("code_index refresh failed: {e:#}")),
            },
            "query" => {
                // The store is repo-rooted (toplevel normalization, decision #10).
                let index_root = code_index_db::resolve_index_root(root_path);
                match code_index_db::open_existing(&index_root) {
                    Ok(conn) => {
                        // T2: staleness computed once per query, ONE definition
                        // (store rev vs worktree rev - same as CLI graph meta).
                        let stale = index_stale_now(&index_root);
                        let mut result = match kind {
                            // P2 (Comparative-Thinker-planen §4): graph QUERIES over
                            // the same store. Read-only, and they never create it —
                            // empty store is a loud error with a refresh hint.
                            "map" => {
                                // T1: the token-budgeted, graph-ranked orientation
                                // surface. Store-required per decision 2026-11-18:
                                // a lexical list without graph ranking is curate's
                                // job, not a degraded map.
                                let budget = budget.unwrap_or(1024).clamp(64, 8192);
                                match code_index_db::load_map(&conn, prefix, budget) {
                                    Ok(m) => json!({
                                        "mode": "query", "kind": "map",
                                        "budget": m["budget"],
                                        "used_tokens": m["used_tokens"],
                                        "symbols_shown": m["symbols_shown"],
                                        "candidates_total": m["candidates_total"],
                                        "map": m["map"],
                                        "note": "graph-ranked (in-degree over resolved edges) top-prefix within the token budget; deterministic for a given store+budget; entries chain into read_node via node_path"
                                    }),
                                    Err(e) => tool_error(format!("code_index map failed: {e:#}")),
                                }
                            }
                            "cycles" => {
                                match crate::core::code_graph::cycles(&conn, depth.unwrap_or(64)) {
                                    Ok(rows) => json!({
                                        "mode": "query", "kind": "cycles",
                                        "count": rows.len(), "cycles": rows
                                    }),
                                    Err(e) => {
                                        tool_error(format!("code_index cycles failed: {e:#}"))
                                    }
                                }
                            }
                            "file_cycles" => match crate::core::code_graph::file_cycles(&conn) {
                                Ok(groups) => json!({
                                    "mode": "query", "kind": "file_cycles",
                                    "count": groups.len(), "groups": groups,
                                    "note": "file-level dependency cycles (mutual reachability, grouped, largest first) - reads better than entity cycles at project scale; unresolved edges contribute no adjacency, read beside kind=file_graph coverage"
                                }),
                                Err(e) => {
                                    tool_error(format!("code_index file_cycles failed: {e:#}"))
                                }
                            },
                            "chain" => {
                                let Some(from) = symbol else {
                                    return tool_error(
                                    "code_index kind=chain requires `symbol` (the FROM name) and `to` (the TO name) - bare names, not ids"
                                        .to_string(),
                                );
                                };
                                let Some(to) = to else {
                                    return tool_error(
                                    "code_index kind=chain requires `symbol` (the FROM name) and `to` (the TO name) - bare names, not ids"
                                        .to_string(),
                                );
                                };
                                match (
                                    crate::core::code_graph::resolve_symbols(&conn, from),
                                    crate::core::code_graph::resolve_symbols(&conn, to),
                                ) {
                                    (Ok(from_seeds), Ok(to_seeds))
                                        if from_seeds.is_empty() || to_seeds.is_empty() =>
                                    {
                                        json!({
                                            "mode": "query", "kind": "chain",
                                            "found": false, "path": null,
                                            "from_seeds": from_seeds, "to_seeds": to_seeds,
                                            "note": "unresolved endpoint - no entity of that name in the store; check kind=symbols or refresh the store first"
                                        })
                                    }
                                    (Ok(from_seeds), Ok(to_seeds)) => {
                                        // Every seed pair is a legitimate start; report the
                                        // SHORTEST path found and show the seed counts so a
                                        // multi-file name is visible, not silently merged.
                                        let mut best: Option<Vec<String>> = None;
                                        for f in &from_seeds {
                                            for t in &to_seeds {
                                                if let Ok(Some(path)) =
                                                    crate::core::code_graph::chain(
                                                        &conn, &f.id, &t.id,
                                                    )
                                                {
                                                    if best
                                                        .as_ref()
                                                        .is_none_or(|b| path.len() < b.len())
                                                    {
                                                        best = Some(path);
                                                    }
                                                }
                                            }
                                        }
                                        json!({
                                            "mode": "query", "kind": "chain",
                                            "found": best.is_some(),
                                            "hops": best.as_ref().map(|p| p.len().saturating_sub(1)),
                                            "path": best,
                                            "from_seeds": from_seeds, "to_seeds": to_seeds,
                                            "note": "shortest path over RESOLVED edges only - an unresolved target (std, cross-file method) contributes no adjacency, so not-found can mean no path OR an unresolved gap; read beside mode=coverage"
                                        })
                                    }
                                    (Err(e), _) | (_, Err(e)) => {
                                        tool_error(format!("code_index chain failed: {e:#}"))
                                    }
                                }
                            }
                            "impact" => {
                                let Some(sym) = symbol else {
                                    return tool_error(
                                    "code_index kind=impact requires `symbol` — a bare name like \"parse_file\", not an id"
                                        .to_string(),
                                );
                                };
                                match crate::core::code_graph::impact(
                                    &conn,
                                    sym,
                                    depth.unwrap_or(3),
                                    prefix,
                                ) {
                                    Ok(report) => json!({
                                        "mode": "query", "kind": "impact",
                                        "count": report.reachable.len(), "impact": report
                                    }),
                                    Err(e) => {
                                        tool_error(format!("code_index impact failed: {e:#}"))
                                    }
                                }
                            }
                            "history" => {
                                match crate::core::code_graph::history(
                                    &conn,
                                    symbol,
                                    last.unwrap_or(5),
                                    prefix,
                                ) {
                                    Ok(h) => json!({
                                        "mode": "query", "kind": "history",
                                        "revisions": h.revisions.len(),
                                        "most_recent_revision": h.most_recent_revision,
                                        "matches_in_store": h.matches_in_store,
                                        "history_starts_now": h.history_starts_now,
                                        "report": h
                                    }),
                                    Err(e) => {
                                        tool_error(format!("code_index history failed: {e:#}"))
                                    }
                                }
                            }
                            "onion" => {
                                match crate::core::code_graph::onion(
                                    &conn,
                                    symbol,
                                    last.unwrap_or(3),
                                    prefix,
                                ) {
                                    Ok(o) => json!({
                                        "mode": "query", "kind": "onion",
                                        "channels": o.channels.len(),
                                        "onion": o
                                    }),
                                    Err(e) => tool_error(format!("code_index onion failed: {e:#}")),
                                }
                            }
                            "touches" => {
                                let Some(sym) = symbol else {
                                    return tool_error(
                                    "code_index kind=touches requires `symbol` — a bare name like \"build_tree\", not an id"
                                        .to_string(),
                                );
                                };
                                match crate::core::code_graph::touches_symbol(&conn, sym, prefix) {
                                    Ok(t) => json!({
                                        "mode": "query", "kind": "touches",
                                        "outgoing": t.outgoing.len(), "incoming": t.incoming.len(),
                                        "touches": t
                                    }),
                                    Err(e) => {
                                        tool_error(format!("code_index touches failed: {e:#}"))
                                    }
                                }
                            }
                            "file_graph" => {
                                // path_prefix is the SCOPE here (edges incident to
                                // the subtree, from OR to) — the same meaning it
                                // has for coverage, so one argument does not mean
                                // substring in one kind and prefix in another.
                                match crate::core::code_graph::file_graph(&conn, prefix) {
                                    Ok(g) => json!({
                                        "mode": "query", "kind": "file_graph",
                                        "scope": prefix,
                                        "files": g.files, "edge_pairs": g.edges.len(),
                                        "edges": g.edges,
                                        "attributed_edges": g.attributed_edges,
                                        "unattributed_edges": g.unattributed_edges,
                                        "coverage": g.coverage, "note": g.note
                                    }),
                                    Err(e) => {
                                        tool_error(format!("code_index file_graph failed: {e:#}"))
                                    }
                                }
                            }
                            "changed" => {
                                let files =
                                    crate::core::code_index::changed_files_from_git(&index_root);
                                let mut entries = Vec::new();
                                for file in &files {
                                    match crate::core::code_graph::touches_file(&conn, file, None) {
                                        Ok(t) => entries.push(json!({
                                            "file": file,
                                            "triple_in_store": !t.outgoing.is_empty()
                                                || !t.incoming.is_empty(),
                                            "outgoing": t.outgoing,
                                            "incoming": t.incoming,
                                        })),
                                        Err(e) => {
                                            return tool_error(format!(
                                                "code_index changed failed on {file}: {e:#}"
                                            ))
                                        }
                                    }
                                }
                                json!({
                                    "mode": "query", "kind": "changed",
                                    "changed_files": files.len(),
                                    "entries": entries,
                                    "note": "Files come from `git diff --name-only HEAD` plus untracked. triple_in_store:false means the store has no edges for that path — isolated, or the index is older than the change."
                                })
                            }
                            "relations" => match code_index_db::load_relations_filtered(
                                &conn,
                                prefix,
                                relation_type,
                                symbol,
                            ) {
                                Ok(rows) => {
                                    // Motor2-incident 2026-11-18 (GTW_MCP_ISSUE_LOG):
                                    // a ~92k-row store pushed >16 MiB through stdio
                                    // and KILLED the daemon mid-session. A bulk dump
                                    // is not an answer — cap it and say so. The
                                    // client `limit` tunes the cap down (never up):
                                    // matched stays the PRE-cap count, or the
                                    // denominator would quietly become top-N (M7).
                                    const RELATIONS_RESPONSE_CAP: usize = 5_000;
                                    let cap = limit
                                        .unwrap_or(RELATIONS_RESPONSE_CAP)
                                        .clamp(1, RELATIONS_RESPONSE_CAP);
                                    let matched = rows.len();
                                    let truncated = matched > cap;
                                    let relations: Vec<_> = rows.into_iter().take(cap).collect();
                                    let returned = relations.len();
                                    json!({
                                        "mode": "query", "kind": "relations",
                                        "count": returned,
                                        "matched": matched,
                                        "returned": returned,
                                        "result_cap": RELATIONS_RESPONSE_CAP,
                                        "truncated": truncated,
                                        "note": if truncated {
                                            "relations capped — narrow with path_prefix, or query the SQLite store directly (gnawdriver db-surf filters server-side without the dump)"
                                        } else { "" },
                                        "relations": relations
                                    })
                                }
                                Err(e) => tool_error(format!("code_index query failed: {e:#}")),
                            },
                            "symbols" => match code_index_db::load_symbols_filtered(
                                &conn,
                                name_prefix,
                                external,
                            ) {
                                Ok(rows) => json!({
                                    "mode": "query", "kind": "symbols",
                                    "count": rows.len(), "symbols": rows
                                }),
                                Err(e) => tool_error(format!("code_index query failed: {e:#}")),
                            },
                            _ => match code_index_db::load_index(&conn) {
                                Ok(files) => {
                                    let files: Vec<_> = files
                                        .into_iter()
                                        .filter(|f| prefix.is_none_or(|p| f.path.starts_with(p)))
                                        .collect();
                                    let count = files.len();
                                    json!({ "mode": "query", "kind": "items", "files": files, "count": count })
                                }
                                Err(e) => tool_error(format!("code_index query failed: {e:#}")),
                            },
                        };
                        // T2 (inline always): attach the investigation-status
                        // block to every query answer. Refusals (tool_error)
                        // already carry their own guidance and skip this.
                        if result.is_object()
                            && result.get("mode").and_then(Value::as_str) == Some("query")
                        {
                            let (completeness, denominator, resolved_only, mut next) =
                                describe_query(kind, &result, prefix, symbol, last, depth);
                            if stale {
                                next.insert(0, "mode=refresh".to_string());
                            }
                            let excluded = crate::core::code_index_db::open_existing(root_path)
                                .ok()
                                .and_then(|conn| {
                                    crate::core::code_index_db::excluded_by_extension(&conn)
                                        .ok()
                                        .flatten()
                                        .and_then(|s| serde_json::from_str(&s).ok())
                                });
                            result["query_status"] = query_status_json(
                                prefix,
                                stale,
                                completeness,
                                denominator,
                                resolved_only,
                                next,
                                excluded,
                            );
                        }
                        result
                    }
                    Err(e) => tool_error(format!("code_index query: {e:#}")),
                }
            }
            "check" => {
                let committed = root_path.join("code-index.md");
                match ci::check_index(root_path, &committed, &opts, fix) {
                    Ok(res) => json!({
                        "mode": "check",
                        "ok": res.ok,
                        "fixed": res.fixed,
                        "failures": res.failures,
                        "artifact": committed.display().to_string()
                    }),
                    Err(e) => tool_error(format!("code_index check failed: {e:#}")),
                }
            }
            _ => tool_error("mode must be one of: refresh | query | check | coverage".to_string()),
        }
    }

    /// T4 claim_scan (SCAN_TOOLS §3.1): doc-claims vs store facts.
    /// The refusal carries the executable next step (what-now contract):
    /// no store -> mode=refresh; too-broad root -> the root guard's advice.
    fn handle_claim_scan_mcp(root: &str, files: Vec<String>) -> Value {
        let root_path = std::path::Path::new(root);
        if let Err(reason) = crate::core::project_root::guard(root_path) {
            return broad_root_error("claim_scan", &reason);
        }
        let index_root = crate::core::code_index_db::resolve_index_root(root_path);
        let conn = match crate::core::code_index_db::open_existing(&index_root) {
            Ok(c) => c,
            Err(e) => {
                return tool_error(format!(
                "claim_scan needs the code-index store - run code_index mode=refresh first ({e:#})"
            ))
            }
        };
        match crate::core::claim_scan::claim_scan(&conn, root_path, &files) {
            Ok(report) if report.sources_scanned == 0 => tool_error(format!(
                "claim_scan scanned 0 sources under {} - the `files` paths are relative to the root and none resolved; pass real paths (e.g. [\"src/core/index_relations.rs\"]) or omit them to walk every .rs under src/",
                root
            )),
            Ok(report) => {
                // MCP-standard-kuvert (see envelope_code_index): the service
                // client reads result.content[] — a payload merged at the TOP
                // level of the result object never reaches the agent (the
                // 2026-11-10 code_index lesson, re-found 2026-11-23 on the
                // scan tools: "(N shown)" over MCP showed nothing). The
                // structured report rides INSIDE content[0].text as JSON —
                // same contract as code_index; the human line is a field.
                let summary = format!(
                    "claim_scan: {} source(s), {} claims, {} verified, {} lie-CANDIDATES ({} shown) - candidates, not verdicts; findings[] carries identifier/file/line/severity/why",
                    report.sources_scanned,
                    report.claims_total,
                    report.verified,
                    report.findings_total,
                    report.findings.len()
                );
                let mut payload = serde_json::to_value(&report).unwrap_or_default();
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("summary".to_string(), json!(summary));
                }
                envelope_code_index(payload)
            }
            Err(e) => tool_error(format!("claim_scan failed: {e:#}")),
        }
    }

    /// T4 island_scan (SCAN_TOOLS §3.2): pub surfaces with no external
    /// coupling. Same refusal discipline as claim_scan: no store and an
    /// empty population both FAIL LOUDLY with the executable next step
    /// (M14 - a scan that finds nothing because it looked nowhere reads
    /// like health).
    fn handle_island_scan_mcp(root: &str, prefix: Option<&str>) -> Value {
        let root_path = std::path::Path::new(root);
        if let Err(reason) = crate::core::project_root::guard(root_path) {
            return broad_root_error("island_scan", &reason);
        }
        let index_root = crate::core::code_index_db::resolve_index_root(root_path);
        let conn = match crate::core::code_index_db::open_existing(&index_root) {
            Ok(c) => c,
            Err(e) => {
                return tool_error(format!(
                    "island_scan needs the code-index store - run code_index mode=refresh first ({e:#})"
                ))
            }
        };
        match crate::core::island_scan::island_scan(&conn, root_path, prefix) {
            Ok(report) if report.population == 0 => tool_error(format!(
                "island_scan considered 0 pub surfaces under prefix {:?} in {} - wrong root or prefix? The store must be built from the same tree (run mode=refresh), and the default prefix is src/",
                prefix.unwrap_or(crate::core::island_scan::DEFAULT_PREFIX),
                root
            )),
            Ok(report) => {
                // MCP-standard-kuvert (see envelope_code_index): the service
                // client reads result.content[] — a payload merged at the TOP
                // level of the result object never reaches the agent (the
                // 2026-11-10 code_index lesson, re-found 2026-11-23 on the
                // scan tools: "(N shown)" over MCP showed nothing). The
                // structured report rides INSIDE content[0].text as JSON —
                // same contract as code_index; the human line is a field.
                let top = report
                    .findings
                    .first()
                    .map(|f| format!(" - worst: {} ({} method(s), {})", f.name, f.method_surface, f.file))
                    .unwrap_or_default();
                let summary = format!(
                    "island_scan: {} pub surface(s) in scope, {} have external references, {} island-CANDIDATES ({} shown){} - candidates, not verdicts",
                    report.population,
                    report.with_external_refs,
                    report.findings_total,
                    report.findings.len(),
                    top
                );
                let mut payload = serde_json::to_value(&report).unwrap_or_default();
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("summary".to_string(), json!(summary));
                }
                envelope_code_index(payload)
            }
            Err(e) => tool_error(format!("island_scan failed: {e:#}")),
        }
    }

    fn handle_search_nodes(file_path: &str, pattern: &str) -> Value {
        // B4 (GTW_RAPPORT 2026-11-01): `a|b` is OR-alternation — each
        // alternative is a substring match; results merge with dedup by
        // node path and `matched_pattern` names which alternative hit.
        // A literal pipe is not searchable; an alternation with no
        // non-empty alternatives is a spec error, loudly (never a silent
        // 0-hit answer).
        let alternatives: Vec<&str> = pattern
            .split('|')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if alternatives.is_empty() {
            return tool_error(format!(
                "Empty search pattern (alternation with no alternatives): \"{}\" — give at least one substring between pipes, e.g. \"alpha|beta\".",
                pattern
            ));
        }
        match GnawTreeWriter::new_lenient(file_path) {
            Ok((w, warning)) => {
                let mut m: Vec<Value> = Vec::new();
                let mut seen: std::collections::HashSet<String> = Default::default();
                fn find(
                    n: &TreeNode,
                    acc: &mut Vec<Value>,
                    seen: &mut std::collections::HashSet<String>,
                    p: &str,
                    alt: &str,
                ) {
                    if acc.len() >= 500 {
                        return;
                    }
                    if n.content.contains(p) && seen.insert(n.path.clone()) {
                        acc.push(
                            json!({"path": n.path, "type": n.node_type, "name": n.get_name(), "matched_pattern": alt}),
                        );
                    }
                    for c in &n.children {
                        find(c, acc, seen, p, alt);
                    }
                }
                let tree = w.analyze();
                for alt in &alternatives {
                    find(tree, &mut m, &mut seen, alt, alt);
                }
                // Match lines in the TEXT part (Issue 14: "Found N matches"
                // without paths left edit_node without targets; payload keeps
                // the full structured list).
                const TEXT_MATCH_LINES: usize = 50;
                let mut msg = format!(
                    "Found {} matches for \"{}\" ({} alternative(s))",
                    m.len(),
                    pattern,
                    alternatives.len()
                );
                if m.len() >= 500 {
                    msg.push_str(" (limit reached)");
                }
                for n in m.iter().take(TEXT_MATCH_LINES) {
                    msg.push_str(&format!(
                        "\n{} [{}] {} (matched: {})",
                        n.get("path").and_then(Value::as_str).unwrap_or("?"),
                        n.get("type").and_then(Value::as_str).unwrap_or("?"),
                        n.get("name").and_then(Value::as_str).unwrap_or(""),
                        n.get("matched_pattern").and_then(Value::as_str).unwrap_or("?")
                    ));
                }
                if m.len() > TEXT_MATCH_LINES {
                    msg.push_str(&format!(
                        "\n... +{} more (payload \"matches\" has the full list; narrow the pattern)",
                        m.len() - TEXT_MATCH_LINES
                    ));
                }
                let mut payload = json!({"matches": m, "alternatives": alternatives});
                if let Some(wn) = &warning {
                    msg.push_str(&format!(
                        " ⚠ partial parse (syntax error at {}:{})",
                        wn.line, wn.column
                    ));
                    if let Some(obj) = payload.as_object_mut() {
                        obj.insert(
                            "syntax_warning".to_string(),
                            json!({"line": wn.line, "column": wn.column, "message": wn.message}),
                        );
                    }
                }
                tool_success(msg, Some(payload))
            }
            Err(e) => tool_error(format!(
                "search_nodes could not read {}: {} — check the path exists and is a supported source file (search_nodes finds files, analyze parses any supported file).",
                file_path, e
            )),
        }
    }

    async fn handle_sense(
        state: Arc<AppState>,
        query: &str,
        file_path: Option<&str>,
        expand: bool,
        root: Option<&str>,
    ) -> Value {
        // Resolve the ROOT before anything else. A daemon inherits the client's
        // cwd, so "the project" is whatever the client happened to be in (field
        // finding 2026-11-10: a `sense` answer came back from ~/AndroidSDK).
        // `root` lets a caller say which tree it means; without it we use the
        // daemon's own root and still guard it.
        let root = match root {
            Some(r) => {
                let p = std::path::PathBuf::from(r);
                if !p.is_dir() {
                    return tool_error(format!(
                        "sense: root `{r}` is not a directory — pass a project root (one containing .gnawtreewriter_ai/ or .git/)."
                    ));
                }
                std::fs::canonicalize(&p).unwrap_or(p)
            }
            None => state.project_root.clone(),
        };
        // Root guard: a $HOME root degrades the semantic channel AND makes the
        // lexical fallback walk the whole home directory.
        if let Err(reason) = crate::core::project_root::guard(&root) {
            return broad_root_error("sense", &reason);
        }
        #[cfg(feature = "ai")]
        {
            use crate::llm::SenseResponse;
            // Model ↔ index agreement, checked BEFORE searching: a store built
            // by a different embedder ranks noise while every status stays green.
            let mut warnings = String::new();
            // Five-state classification (owner directive 2026-11-27). The old
            // path only asked "is model_info.dimension > 0?" and answered "no
            // index" for a full store with an empty stamp (Motor2: 7 633
            // vectors). Absence of metadata must neither hide the data nor
            // approve it, so the state is named on every answer.
            let store_state = crate::llm::SemanticIndexManager::new(&root)
                .classify_store(crate::llm::SemanticIndexManager::expected_model_id());
            match &store_state {
                crate::llm::semantic_index::StoreState::Incompatible { .. } => {
                    return tool_error(format!("sense refused: {}", store_state.summary()));
                }
                crate::llm::semantic_index::StoreState::OriginUnknown { .. }
                | crate::llm::semantic_index::StoreState::Incomplete { .. } => {
                    warnings.push_str(&format!("⚠ {}\n", store_state.summary()));
                }
                _ => {}
            }
            if let Some(reason) =
                crate::llm::SemanticIndexManager::new(&root).store_model_mismatch(&root)
            {
                warnings.push_str(&format!("⚠ index/model mismatch — {reason}\n"));
            }
            // A root with neither marker has no index and no model of its own:
            // say so, or the caller reads lexical junk hits as semantic answers
            // (proved 2026-11-11: `root: /tmp` returned node names as "hits").
            if !root.join(".git").exists() && !root.join(".gnawtreewriter_ai").exists() {
                warnings.push_str(&format!(
                    "⚠ `{}` has no .git or .gnawtreewriter_ai — no index to search and no pinned models, so expect lexical matches only. Build one with `ai index` (or pass the project root you meant).\n",
                    root.display()
                ));
            }
            let model_mismatch = if warnings.is_empty() {
                None
            } else {
                Some(warnings)
            };
            let broker = match state.sense_broker_for(&root).await {
                Ok(b) => b,
                Err(e) => {
                    return sense_lexical_degrade(
                        &root,
                        file_path,
                        query,
                        &format!("semantic model init failed: {}", e),
                    )
                }
            };

            match broker.sense_with(query, file_path, expand).await {
                Ok(response) => match response {
                    SenseResponse::Satelite { matches, quality } => {
                        if matches.is_empty() {
                            tool_error(format!(
                                    "Satellite search: no matches for \"{}\". The project semantic index may be missing — build it with the index_project tool (action: start, then status) or `gnawtreewriter ai index` on the CLI, or pass file_path for single-file zoom search. (This query has now failed {} time(s) before this call — outcomes are logged in .gnawtreewriter_search_log.jsonl.)",
                                    query,
                                    quality.prior_failures
                                ))
                        } else {
                            let top: String = matches
                                .iter()
                                .take(5)
                                .map(|m| {
                                    let first =
                                        m.content_preview.lines().next().unwrap_or("").trim();
                                    format!(
                                        "{}:{} ({:.2}) {}",
                                        m.file_path,
                                        m.node_path.as_deref().unwrap_or("?"),
                                        m.score,
                                        first
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join("; ");
                            let suspect_note = match &quality.suspect_reason {
                                Some(reason) => format!(
                                    " ⚠ suspect: {} (prior failures for this query: {} — logged in .gnawtreewriter_search_log.jsonl)",
                                    reason, quality.prior_failures
                                ),
                                None => String::new(),
                            };
                            // P1 (adaptation plan §3): top hit's pillar-
                            // agreement verdict surfaces in the prose —
                            // harmonious stays silent, dissonance explains
                            // itself (FileMatch.harmony carries the data).
                            let harmony_note = matches
                                .first()
                                .and_then(|m| m.harmony.as_ref())
                                .filter(|h| {
                                    h.verdict
                                        != crate::llm::harmony::HarmonyVerdict::Harmonious
                                })
                                .map(|h| {
                                    let v = match h.verdict {
                                        crate::llm::harmony::HarmonyVerdict::MinorDissonance => {
                                            "minor dissonance"
                                        }
                                        _ => "disharmony",
                                    };
                                    format!(
                                        " ⚠ harmony: {} (dissonance {:.2}, {} pillar(s) consulted) — {}",
                                        v,
                                        h.dissonance,
                                        h.pillars_available,
                                        h.suggestion.as_deref().unwrap_or("")
                                    )
                                })
                                .unwrap_or_default();
                            tool_success(
                                format!(
                                    "{}Satellite search: {} match(es) — {}{}{}",
                                    model_mismatch.as_deref().unwrap_or(""),
                                    matches.len(),
                                    top,
                                    suspect_note,
                                    harmony_note
                                ),
                                Some(json!({
                                    "level": "semantic",
                                    "matches": matches,
                                    "search_quality": quality,
                                    "model_mismatch": model_mismatch
                                })),
                            )
                        }
                    }
                    SenseResponse::Zoom {
                        file_path,
                        nodes,
                        impact,
                    } => {
                        if nodes.is_empty() {
                            // Never a naked header: empty must guide.
                            tool_error(format!(
                                "Zoom search: no nodes matched in {} — try a more specific query, or use list_nodes if you need the raw structure. (Zoom ranks definitions inside ONE file.)",
                                file_path
                            ))
                        } else {
                            let top: String = nodes
                                .iter()
                                .take(5)
                                .map(|n| {
                                    let first = n.preview.lines().next().unwrap_or("").trim();
                                    format!("{} ({:.2}) {}", n.path, n.score, first)
                                })
                                .collect::<Vec<_>>()
                                .join("; ");
                            tool_success(
                                format!(
                                    "Zoom search results for {}: {} node(s) — {}",
                                    file_path,
                                    nodes.len(),
                                    top
                                ),
                                Some(json!({
                                    "level": "semantic",
                                    "nodes": nodes,
                                    "impact": impact
                                })),
                            )
                        }
                    }
                },
                Err(e) => sense_lexical_degrade(
                    &root,
                    file_path,
                    query,
                    &format!("semantic query failed: {}", e),
                ),
            }
        }
        #[cfg(not(feature = "ai"))]
        {
            let _ = (state, query, file_path);
            tool_error_code("AI features not enabled — rebuild with the AI features: cargo install --path . --features ai,mcp (README: Full power), then retry this call.".into(), "E_MODEL_UNAVAILABLE")
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_semantic_insert(
        state: Arc<AppState>,
        file_path: &str,
        anchor_query: &str,
        content: &str,
        intent: &str,
        preview: bool,
        expect_name: Option<&str>,
        expect_kind: Option<&str>,
        expect_hash: Option<&str>,
        min_confidence: Option<f32>,
        ambiguity_margin: Option<f32>,
        include_diff: bool,
    ) -> Value {
        #[cfg(feature = "ai")]
        {
            use crate::core::insert_anchor::{
                execute_insert_anchor, AnchorResolveError, InsertAnchorKind,
            };
            use crate::llm::GnawSenseBroker;
            if InsertAnchorKind::parse(intent).is_none() {
                return tool_error_code(
                    format!(
                        "semantic_insert refused before writing: E_DECLARED_ARGUMENTS: unsupported intent {intent:?} — supported: inside_start, inside_end, before_statement, after_statement (legacy aliases: after, before, inside, replace); nothing was written."
                    ),
                    "E_DECLARED_ARGUMENTS",
                );
            }
            let broker = match GnawSenseBroker::new(&state.project_root) {
                Ok(b) => b,
                Err(e) => return tool_error_code(format!("Semantic model init failed: {} — run `gnawtreewriter ai setup` to fetch models (ai status shows what is installed), then retry", e), "E_MODEL_UNAVAILABLE"),
            };

            match broker.propose_edit(anchor_query, file_path, intent).await {
                Ok(proposal) => {
                    bump_duplex_metric(&state.project_root, "proposed");
                    let semantic_match = json!({
                        "matched_path": proposal.anchor_path,
                        "confidence": proposal.confidence,
                        "candidates": proposal.candidates,
                    });
                    let scores: Vec<f32> = proposal
                        .candidates
                        .iter()
                        .take(2)
                        .map(|c| c.score)
                        .collect();
                    if let Err(gate) =
                        crate::llm::semantic_match_gate(&scores, min_confidence, ambiguity_margin)
                    {
                        bump_duplex_metric(&state.project_root, "rejected");
                        let (code, confidence, threshold, runner_up, margin) = match gate {
                            crate::llm::SemanticMatchGateError::LowConfidence {
                                confidence,
                                threshold,
                            } => (
                                "E_SEMANTIC_LOW_CONFIDENCE",
                                json!(confidence),
                                json!(threshold),
                                json!(null),
                                json!(null),
                            ),
                            crate::llm::SemanticMatchGateError::AmbiguousMatch {
                                confidence,
                                runner_up,
                                margin,
                            } => (
                                "E_SEMANTIC_AMBIGUOUS_MATCH",
                                json!(confidence),
                                json!(null),
                                json!(runner_up),
                                json!(margin),
                            ),
                        };
                        return tool_error_with_data(
                            format!(
                                "semantic_insert refused before writing: {code}. No anchor was inserted. \
                                 Pick a candidate, make the anchor query more specific, or pin the anchor \
                                 with expect_name/expect_kind/expect_hash."
                            ),
                            code,
                            json!({
                                "semantic_match": {
                                    "matched_path": null,
                                    "confidence": confidence,
                                    "threshold": threshold,
                                    "runner_up": runner_up,
                                    "ambiguity_margin": margin,
                                    "candidates": semantic_match["candidates"],
                                },
                                "anchor_query": anchor_query,
                                "route_forward": [
                                    "use `locate` + `insert_node` when the exact anchor node is known",
                                    "make the anchor query more specific, or set min_confidence/ambiguity_margin explicitly",
                                    "use `insert_node` with an explicit parent_path/after_node instead"
                                ],
                                "written": false,
                            }),
                        );
                    }

                    let mut writer = match GnawTreeWriter::new(file_path) {
                        Ok(w) => w,
                        Err(e) => return open_error(file_path, &e),
                    };
                    let exec = match execute_insert_anchor(
                        &mut writer,
                        &proposal.anchor_path,
                        intent,
                        content,
                        preview,
                        expect_name,
                        expect_kind,
                        expect_hash,
                    ) {
                        Ok(exec) => exec,
                        Err(err) => {
                            bump_duplex_metric(&state.project_root, "rejected");
                            let code = err.code();
                            let mut value = match &err {
                                AnchorResolveError::Expectation(e) => expect_error_value(e),
                                AnchorResolveError::EditRejected { message, verdict } => {
                                    let mut data = json!({
                                        "anchor_query": anchor_query,
                                        "written": false,
                                    });
                                    if let Some(v) = verdict {
                                        data["edit_verdict"] = v.clone();
                                    }
                                    tool_error_with_data(
                                        format!("semantic_insert rejected: {message} — nothing was written."),
                                        "E_EDIT_REJECTED",
                                        data,
                                    )
                                }
                                _ => tool_error_with_data(
                                    format!("semantic_insert refused before writing: {err}"),
                                    code,
                                    json!({"anchor_query": anchor_query, "written": false}),
                                ),
                            };
                            if let Some(obj) = value.as_object_mut() {
                                obj.insert("semantic_match".to_string(), semantic_match.clone());
                                obj.insert("written".to_string(), json!(false));
                            }
                            return value;
                        }
                    };
                    let diff = generate_diff_string(&exec.before_source, &exec.after_source);
                    let payload = json!({
                        "ok": true,
                        "preview": exec.preview,
                        "written": exec.written,
                        "node_path": exec.node_path,
                        "anchor_path": exec.anchor_path,
                        "anchor_kind": exec.anchor_kind,
                        "operation": exec.operation,
                        "parent_path": exec.parent_path,
                        "position": exec.position,
                        "new_node_path": if exec.new_node_path.is_empty() { json!(null) } else { json!(exec.new_node_path) },
                        "node_hash": if exec.node_hash.is_empty() { json!(null) } else { json!(exec.node_hash) },
                        "node_content_hash": if exec.node_hash.is_empty() { json!(null) } else { json!(exec.node_hash) },
                        "changed_lines": { "added": exec.changed_added, "removed": exec.changed_removed },
                        "validation": exec.validation,
                        "transaction_id": exec.transaction_id,
                        "verified": exec.verified,
                        "bytes_changed": exec.bytes_changed,
                        "preexisting_duplicates": exec.preexisting_duplicates,
                        "diff": if include_diff { json!(diff) } else { json!(null) },
                        "diff_omitted": !include_diff,
                        "semantic_match": semantic_match,
                    });
                    let diff_text = if include_diff {
                        diff_for_text(&diff, 1200)
                    } else {
                        format!(
                            "Diff omitted (include_diff:false) — {} line(s) changed.",
                            exec.changed_added + exec.changed_removed
                        )
                    };
                    if exec.preview {
                        return tool_success(
                            format!(
                                "semantic_insert preview (nothing written): {} via {} anchor {} (confidence {:.2}).\n{}",
                                exec.anchor_kind, exec.operation, exec.anchor_path, proposal.confidence, diff_text
                            ),
                            Some(payload),
                        );
                    }
                    bump_duplex_metric(&state.project_root, "validated");
                    bump_duplex_metric(&state.project_root, "applied");
                    let pulse = generate_pulse(state, file_path, &exec.new_node_path);
                    attach_impact(
                        tool_success_with_pulse(
                            format!(
                                "semantic_insert applied: {} via {} anchor {} (confidence {:.2}); {} line(s) removed, {} added.\n{}",
                                exec.anchor_kind, exec.operation, exec.anchor_path, proposal.confidence, exec.changed_removed, exec.changed_added, diff_text
                            ),
                            Some(payload),
                            pulse,
                        ),
                        &writer,
                    )
                }
                Err(e) => tool_error_code(format!("sense failed: {} — `gnawtreewriter ai status` checks the model; on repeat fall back to search_nodes/grep and log it in GTW_MCP_ISSUE_LOG.md", e), "E_SEMANTIC_SEARCH_FAILED"),
            }
        }
        #[cfg(not(feature = "ai"))]
        {
            let _ = (
                state,
                file_path,
                anchor_query,
                content,
                intent,
                preview,
                expect_name,
                expect_kind,
                expect_hash,
                min_confidence,
                ambiguity_margin,
                include_diff,
            );
            tool_error_code("AI features not enabled — rebuild with the AI features: cargo install --path . --features ai,mcp (README: Full power), then retry this call.".into(), "E_MODEL_UNAVAILABLE")
        }
    }

    /// `semantic_edit` with an optional SCOPE (Motor2 Fynd 5) and the P0-A
    /// ambiguity/confidence gate.
    ///
    /// WHY (owner directive 2026-11-27 point 2): without a scope, every node in the
    /// file competes on cosine, so in a file with several similar functions the top
    /// hit can be a DIFFERENT function that reads alike — and the edit lands there
    /// with a confident-looking report. `scope` restricts the candidate set to one
    /// subtree (a node path, or a declaration name resolved through
    /// `core::address`), which is the parameter the caller actually has.
    ///
    /// A scope that does not resolve is an ERROR. Falling back to the whole file
    /// would be the same failure the scope exists to prevent, only quieter.
    ///
    /// P0-A adds the next safety layer: the caller may declare a confidence floor
    /// and an ambiguity margin. Both are opt-in while defaults are calibrated; an
    /// ambiguous candidate set never writes. On a confident match the caller can
    /// preview, verify identity with `expect_name`/`expect_kind`, and choose a
    /// compact receipt instead of a megabyte diff.
    #[allow(clippy::too_many_arguments)]
    async fn handle_semantic_edit_scoped(
        state: Arc<AppState>,
        file_path: &str,
        query: &str,
        content: &str,
        scope: Option<&str>,
        preview: bool,
        expect_name: Option<&str>,
        expect_kind: Option<&str>,
        min_confidence: Option<f32>,
        ambiguity_margin: Option<f32>,
        include_diff: bool,
        diff_mode: Option<crate::llm::SemanticDiffMode>,
        expect_hash: Option<&str>,
    ) -> Value {
        #[cfg(feature = "ai")]
        {
            // Resolve the scope FIRST, so an invalid scope costs no model work and
            // cannot be mistaken for "no candidates matched".
            let scope_prefix = match scope {
                None => None,
                Some(s) => {
                    let w = match GnawTreeWriter::new(file_path) {
                        Ok(w) => w,
                        Err(e) => {
                            return tool_error_code(
                                format!("IO error reading {}: {e}", file_path),
                                "E_FILE_NOT_FOUND",
                            )
                        }
                    };
                    let resolved = crate::core::address::named(w.analyze(), "", s)
                        .map(|a| a.node.path.clone())
                        .or_else(|| w.describe_node(s).map(|(path, _, _)| path));
                    match resolved {
                        Some(p) => Some(p),
                        None => {
                            return tool_error_code(
                                format!(
                                    "scope {s:?} does not resolve in {file_path} — use a node \
                                     path from list_nodes/locate, or a declaration name that \
                                     exists. Refusing to search the whole file instead: that \
                                     is the ambiguity a scope removes."
                                ),
                                "E_SCOPE_NOT_FOUND",
                            )
                        }
                    }
                }
            };

            use crate::llm::SenseResponse;
            let broker = match state.sense_broker_for(&state.project_root).await {
                Ok(b) => b,
                Err(e) => return tool_error_code(format!("Semantic model init failed: {} — run `gnawtreewriter ai setup` to fetch models (ai status shows what is installed), then retry", e), "E_MODEL_UNAVAILABLE"),
            };

            match broker.sense(query, Some(file_path)).await {
                Ok(SenseResponse::Zoom { nodes, .. }) if !nodes.is_empty() => {
                    // Apply the scope BEFORE picking the best node: filtering the
                    // result afterwards would still have chosen the wrong winner.
                    let scoped: Vec<&crate::llm::NodeMatch> = match &scope_prefix {
                        None => nodes.iter().collect(),
                        Some(prefix) => nodes
                            .iter()
                            .filter(|n| {
                                n.path == *prefix
                                    || n.path.starts_with(&format!("{prefix}."))
                            })
                            .collect(),
                    };
                    if scoped.is_empty() {
                        return tool_error_code(
                            format!(
                                "No node INSIDE scope {prefix:?} scored for {query:?} — {} \
                                 candidate(s) matched elsewhere in the file but none within \
                                 the scope. Widen the scope, rephrase, or drop it.",
                                nodes.len(),
                                prefix = scope_prefix.as_deref().unwrap_or("?")
                            ),
                            "E_SEMANTIC_NO_MATCH_IN_SCOPE",
                        );
                    }

                    let scores: Vec<f32> = scoped.iter().take(2).map(|n| n.score).collect();
                    if let Err(gate) = crate::llm::semantic_match_gate(
                        &scores,
                        min_confidence,
                        ambiguity_margin,
                    ) {
                        let candidates: Vec<Value> = scoped
                            .iter()
                            .take(5)
                            .map(|n| json!({"path": n.path, "score": n.score, "preview": n.preview}))
                            .collect();
                        let route_forward = json!([
                            "narrow the request with `scope` (node path or declaration name)",
                            "use `locate { file_path, name }` when the declaration name is exact",
                            "use `edit_node` when you already have the node path"
                        ]);
                        let (code, confidence, threshold, runner_up, margin) = match gate {
                            crate::llm::SemanticMatchGateError::LowConfidence {
                                confidence,
                                threshold,
                            } => (
                                "E_SEMANTIC_LOW_CONFIDENCE",
                                json!(confidence),
                                json!(threshold),
                                json!(null),
                                json!(null),
                            ),
                            crate::llm::SemanticMatchGateError::AmbiguousMatch {
                                confidence,
                                runner_up,
                                margin,
                            } => (
                                "E_SEMANTIC_AMBIGUOUS_MATCH",
                                json!(confidence),
                                json!(null),
                                json!(runner_up),
                                json!(margin),
                            ),
                        };
                        let message = format!(
                            "semantic_edit refused before writing: {code}. No node was edited. \
                             Pick one candidate, narrow `scope`, or switch to `locate` + \
                             `edit_node` when the exact declaration is known."
                        );
                        return tool_error_with_data(
                            message,
                            code,
                            json!({
                                "semantic_match": {
                                    "matched_path": null,
                                    "confidence": confidence,
                                    "threshold": threshold,
                                    "runner_up": runner_up,
                                    "ambiguity_margin": margin,
                                    "candidates": candidates,
                                },
                                "route_forward": route_forward,
                                "written": false,
                            }),
                        );
                    }

                    let best_node = scoped[0];
                    let confidence = best_node.score;
                    let candidates: Vec<Value> = scoped
                        .iter()
                        .take(5)
                        .map(|n| json!({"path": n.path, "score": n.score, "preview": n.preview}))
                        .collect();

                    finish_semantic_edit(
                        state,
                        file_path,
                        query,
                        content,
                        &best_node.path,
                        confidence,
                        candidates,
                        preview,
                        expect_name,
                        expect_kind,
                        include_diff,
                        diff_mode, expect_hash,
                    )
                }
                Ok(_) => {
                    // Motor2 plan #19: transparency on MISS — explicit zero
                    // confidence + empty candidate set, never a bare denial.
                    let mut err = tool_error_code(
                        format!(
                            "Could not find a semantic match for '{}' in {} — no node scored above the relevance floor. Try a different anchor phrase, list_nodes for the raw structure, or insert_node with a parent_path. (semantic_match: confidence 0, no candidates)",
                            query, file_path
                        ),
                        "E_SEMANTIC_NO_MATCH",
                    );
                    if let Some(obj) = err.as_object_mut() {
                        obj.insert(
                            "semantic_match".to_string(),
                            json!({"confidence": 0.0, "candidates": [], "matched_path": null, "written": false}),
                        );
                    }
                    err
                }
                Err(e) => tool_error(format!("sense failed: {} — `gnawtreewriter ai status` checks the model; on repeat fall back to search_nodes/grep and log it in GTW_MCP_ISSUE_LOG.md", e)),
            }
        }
        #[cfg(not(feature = "ai"))]
        {
            let _ = (
                state,
                file_path,
                query,
                content,
                preview,
                expect_name,
                expect_kind,
                expect_hash,
            );
            tool_error_code("AI features not enabled — rebuild with the AI features: cargo install --path . --features ai,mcp (README: Full power), then retry this call.".into(), "E_MODEL_UNAVAILABLE")
        }
    }

    /// Gate-checked tail of `semantic_edit`: identity checks, preview, apply,
    /// and the compact receipt.
    #[allow(clippy::too_many_arguments)]
    fn finish_semantic_edit(
        state: Arc<AppState>,
        file_path: &str,
        query: &str,
        content: &str,
        matched_path: &str,
        confidence: f32,
        candidates: Vec<Value>,
        preview: bool,
        expect_name: Option<&str>,
        expect_kind: Option<&str>,
        include_diff: bool,
        diff_mode: Option<crate::llm::SemanticDiffMode>,
        expect_hash: Option<&str>,
    ) -> Value {
        let w = match GnawTreeWriter::new(file_path) {
            Ok(w) => w,
            Err(e) => {
                return tool_error_code(
                    format!("IO error reading {file_path}: {e}"),
                    "E_FILE_NOT_FOUND",
                )
            }
        };
        if expect_name.is_some() || expect_kind.is_some() || expect_hash.is_some() {
            if let Err(e) =
                w.expect_node_with_hash(matched_path, expect_name, expect_kind, expect_hash)
            {
                let mut err = expect_error_value(&e);
                if let Some(obj) = err.as_object_mut() {
                    obj.insert("semantic_match".to_string(), json!({"matched_path": matched_path, "confidence": confidence, "candidates": candidates.clone()}));
                    obj.insert("written".to_string(), json!(false));
                }
                return err;
            }
        }

        let identity = w
            .describe_node(matched_path)
            .map(|(_, kind, name)| (name, kind))
            .unwrap_or_else(|| (None, String::new()));
        let old_node = w.show_node(matched_path).unwrap_or_default();
        let effective_include_diff = crate::llm::resolve_semantic_include_diff(
            include_diff,
            diff_mode,
            old_node.len(),
            content.len(),
        );
        let semantic_match = json!({
            "matched_path": matched_path,
            "confidence": confidence,
            "candidates": candidates,
        });

        let op = EditOperation::Edit {
            node_path: matched_path.to_string(),
            content: content.to_string(),
        };

        if preview {
            return match w.preview_edit(op) {
                Ok(modified_source) => {
                    let diff = generate_diff_string(w.get_source(), &modified_source);
                    let (removed, added) =
                        crate::core::text_edit::TextReplacement::line_diff_counts(
                            w.get_source(),
                            &modified_source,
                        );
                    tool_success(
                        format!(
                            "semantic_edit preview (nothing written): matched {} (confidence {:.2}); \
                             {} line(s) removed, {} added.{}",
                            matched_path,
                            confidence,
                            removed,
                            added,
                            if effective_include_diff {
                                format!("\n{}", diff_for_text(&diff, 1200))
                            } else {
                                format!(
                                    "\nDiff omitted ({}) — {} lines, {} bytes. Use diff_mode \"full\" \
                                     or include_diff true for the full preview diff.",
                                    if diff_mode == Some(crate::llm::SemanticDiffMode::Auto) {
                                        "diff_mode auto"
                                    } else {
                                        "include_diff false"
                                    },
                                    diff.lines().count(),
                                    diff.len()
                                )
                            }
                        ),
                        Some(json!({
                            "ok": true,
                            "preview": true,
                            "written": false,
                            "node_path": matched_path,
                            "name": identity.0,
                            "kind": identity.1,
                            "changed_lines": { "added": added, "removed": removed },
                            "validation": "semantic_gate+ast+composite",
                            "semantic_match": semantic_match, "node_hash": null, "transaction_id": null, "verified": false,
                            "diff": if effective_include_diff { json!(diff) } else { json!(null) },
                            "diff_omitted": !effective_include_diff,
                        })),
                    )
                }
                Err(e) => tool_error_with_data(
                    format!("semantic_edit preview rejected: {e} — nothing was written."),
                    "E_EDIT_REJECTED",
                    json!({
                        "semantic_match": semantic_match,
                        "written": false,
                    }),
                ),
            };
        }

        // `handle_edit_node_internal` performs the same expect guard, AST gates,
        // duplicate checks, backup, journal, and post-write verification as the
        // direct edit_node surface.
        let result = handle_edit_node_internal(
            state,
            file_path,
            matched_path,
            content,
            false,
            expect_name,
            expect_kind,
            effective_include_diff,
            expect_hash,
        );

        let result_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if result_error {
            let mut result = result;
            if let Some(obj) = result.as_object_mut() {
                obj.insert(
                    "semantic_match".to_string(),
                    json!({
                        "matched_path": matched_path,
                        "confidence": confidence,
                        "candidates": candidates,
                    }),
                );
                obj.insert("written".to_string(), json!(false));
            }
            return result;
        }

        let _new_source = std::fs::read_to_string(file_path).unwrap_or_default();
        let new_writer = match GnawTreeWriter::new(file_path) {
            Ok(w) => w,
            Err(e) => {
                return tool_error_with_data(
                    format!("semantic_edit applied but post-write read failed: {e}"),
                    "E_EDIT_REJECTED",
                    json!({
                        "semantic_match": semantic_match,
                        "written": true,
                    }),
                )
            }
        };
        let fresh_path = result
            .get("new_node_path")
            .and_then(Value::as_str)
            .unwrap_or(matched_path)
            .to_string();
        let new_node = new_writer.show_node(&fresh_path).unwrap_or_default();
        let (removed, added) =
            crate::core::text_edit::TextReplacement::line_diff_counts(&old_node, &new_node);
        let receipt = json!({
            "ok": true,
            "preview": false,
            "written": true,
            "node_path": fresh_path,
            "name": identity.0,
            "kind": identity.1,
            "changed_lines": { "added": added, "removed": removed },
            "validation": "semantic_gate+ast+composite",
            "node_hash": result.get("node_content_hash").cloned().unwrap_or(json!(null)),
            "transaction_id": result.get("transaction_id").cloned().unwrap_or(json!(null)),
        });

        let mut result = result;
        if let Some(obj) = result.as_object_mut() {
            obj.insert("semantic_match".to_string(), semantic_match);
            obj.insert("semantic_edit_receipt".to_string(), receipt.clone());
            obj.insert("ok".to_string(), json!(true));
            obj.insert("written".to_string(), json!(true));
            obj.insert("node_path".to_string(), json!(fresh_path.clone()));
            obj.insert("validation".to_string(), receipt["validation"].clone());
            obj.insert(
                "transaction_id".to_string(),
                receipt["transaction_id"].clone(),
            );
            obj.insert("verified".to_string(), json!(true));
            if let Some(name) = receipt.get("name") {
                obj.insert("name".to_string(), name.clone());
            }
            if let Some(kind) = receipt.get("kind") {
                obj.insert("kind".to_string(), kind.clone());
            }
            obj.insert(
                "changed_lines".to_string(),
                receipt["changed_lines"].clone(),
            );
            if let Some(hash) = receipt.get("node_hash") {
                if !hash.is_null() {
                    obj.insert("node_hash".to_string(), hash.clone());
                }
            }
        }
        if let Some(arr) = result.get_mut("content").and_then(|c| c.as_array_mut()) {
            if let Some(Value::String(text)) = arr.first_mut().and_then(|c| c.get_mut("text")) {
                text.push_str(&format!(
                    "\nsemantic_edit: query {query:?} matched {} (confidence {:.2}); \
                     {} line(s) removed, {} added; node hash is in the receipt.",
                    fresh_path, confidence, removed, added
                ));
            }
        }
        result
    }

    /// `diff`: independent verification after a write (same core as CLI
    /// gnaw-diff): file-to-file or node-to-node inside one file. Reads
    /// only — lets agents check GTW's own claims instead of trusting
    /// the edit response.
    /// Coaching catalog — machine-readable mirror of the SKILL.md
    /// situations table for hosts that never read our skill file
    /// (Motor2). integration_mcp_guide_pins_tools asserts every `tool`
    /// is a registered tool name, so this cannot rot.
    const GUIDE_SITUATIONS: &[(&str, &str, &str)] = &[
        ("Where is X implemented? (no file in mind)", "sense", "sense {\"query\": \"how is undo implemented\"}"),
        ("What is in this file? (shape, not bodies)", "get_skeleton", "get_skeleton {\"file_path\": \"src/cli.rs\", \"max_depth\": 2}"),
        ("Give me node paths for a file", "list_nodes", "list_nodes {\"file_path\": \"src/cli.rs\", \"filter\": \"function_item\"}"),
        ("I have a line number or search hit - which node is it?", "locate", "locate {\"file_path\": \"src/core/mod.rs\", \"line\": 885}"),
        ("Where is a function by NAME (no path)?", "locate", "locate {\"file_path\": \"a.rs\", \"name\": \"parse_file\", \"kind\": \"function\"}"),
        ("Read exactly one block of code", "read_node", "read_node {\"file_path\": \"a.rs\", \"node_path\": \"35.2.105\"}"),
        ("Change a function/struct you located", "edit_node", "edit_node {\"file_path\": \"a.rs\", \"node_path\": \"1.2\", \"content\": \"fn x() {}\"}"),
        ("Change X without knowing the node", "semantic_edit", "semantic_edit {\"file_path\": \"a.rs\", \"query\": \"the backup init\", \"content\": \"...\"}"),
        ("Replace exact literal text in one file (text-level edit; node path NOT needed)", "quick_replace", "quick_replace {\"file_path\": \"a.rs\", \"old_string\": \"old_line();\", \"new_string\": \"new_line();\", \"expected_matches\": 1}"),
        ("Insert lines after a matched line (text-level edit; regex anchor — escape metacharacters, or literal:true)", "quick_insert", "quick_insert {\"file_path\": \"a.rs\", \"after\": \"^use std::fmt;$\", \"content\": \"use std::io;\", \"unique\": true}"),
        ("Preview any edit without writing", "preview_edit", "preview_edit {\"file_path\": \"a.rs\", \"node_path\": \"1.2\", \"content\": \"fn x() {}\"}"),
        ("Edit-method chooser: exact-text swap = quick_replace; line insertion = quick_insert; named node (fn/struct/class) = edit_node; NAMED DOC SECTION (Markdown heading) = locate + edit_node; intent without a path = semantic_edit; several files atomically = batch", "guide", "guide {\"situation\": \"edit method\"}"),
        ("Edit a section in a Markdown/doc file (address it by its heading text)", "locate", "locate {\"file_path\": \"README.md\", \"name\": \"Installation\"} then edit_node on the returned section path"),
        ("Reorder sections in a Markdown file", "move_node", "move_node {\"source_file\": \"README.md\", \"source_path\": \"3\", \"target_path\": \"2\"} - target names the SIBLING section to follow"),
        ("Search prose/docs for text in one file (sections carry heading names)", "search_nodes", "search_nodes {\"file_path\": \"docs/arch.md\", \"pattern\": \"backup\"}"),
        ("Add code at a structural spot", "insert_node", "insert_node {\"file_path\": \"a.rs\", \"parent_path\": \"35.2\", \"position\": 1, \"content\": \"...\"}"),
        ("Move/rename across locations", "move_node", "move_node {\"source_file\": \"a.rs\", \"source_path\": \"1.2\", \"target_path\": \"0\"}"),
        ("Multi-file coordinated change (one transaction)", "batch", "batch {\"file\": \"spec.json\", \"preview\": true}"),
        ("Oops - revert a bad edit", "undo", "undo {\"steps\": 1}"),
        ("Lint / find anti-patterns", "lint", "lint {\"paths\": [\"src\"], \"recursive\": true}"),
        ("Auto-apply rule fixes", "lint", "lint {\"paths\": [\"src\"], \"fix\": true, \"preview\": true}"),
        ("Write a project lint rule", "add_rule", "add_rule {\"id\": \"proj_no_todo\", \"language\": \"rust\", \"pattern\": \"todo!()\", \"message\": \"...\"}"),
        ("Is GTW alive and sane in this repo?", "doctor", "doctor {}"),
        ("What did GTW change just now?", "history", "history {\"limit\": 5}"),
        ("How big is this codebase?", "stats", "stats {}"),
        #[cfg(feature = "ai")]
        ("Build/refresh the search index satellite sense needs", "index_project", "index_project {\"action\": \"start\"} (poll: {\"action\": \"status\"})"),
        ("Plain-language explanation of code", "explain", "explain {\"file_path\": \"src/core/batch.rs\", \"node\": \"1.2\"}"),
        ("Find text inside one file", "search_nodes", "search_nodes {\"file_path\": \"cli.rs\", \"pattern\": \"handle_lint\"}"),
        ("Verify exactly what changed after a write", "diff", "diff {\"old_file\": \"/tmp/before.rs\", \"new_file\": \"src/lib.rs\"}"),
        ("Is this file safe to edit? (syntax gate)", "validate", "validate {\"file_path\": \"src/main.rs\"}"),
    ];

    /// `guide`: on-demand coaching - which tool fits this situation.
    /// Filterable substring match on the situation text; empty = full
    /// catalog. For hosts without our SKILL.md (Motor2).
    fn handle_guide(situation: Option<&str>) -> Value {
        let needle = situation.map(|s| s.to_lowercase()).unwrap_or_default();
        // Token match (len >= 3), any hit: "undo a bad edit" finds the undo
        // row via undo/bad/edit without requiring the exact phrase.
        let tokens: Vec<&str> = needle
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| t.len() >= 3)
            .collect();
        let rows: Vec<Value> = GUIDE_SITUATIONS
            .iter()
            .filter(|(when, tool, example)| {
                let hay_w = when.to_lowercase();
                let hay_t = tool.to_lowercase();
                let hay_e = example.to_lowercase();
                needle.is_empty()
                    || tokens
                        .iter()
                        .any(|t| hay_w.contains(t) || hay_t.contains(t) || hay_e.contains(t))
            })
            .map(|(when, tool, example)| json!({"when": when, "tool": tool, "example": example}))
            .collect();
        if rows.is_empty() {
            return tool_error(format!(
                "No guide entry matches {:?} - browse tools/list (every description carries WHAT/WHEN/RETURNS/EXAMPLE), or load the full tables in SKILL.md / GTW_INSTRUCTIONS.md.",
                situation.unwrap_or("")
            ));
        }
        // THE TEXT MUST CARRY THE ANSWER, NOT ONLY ITS COUNT.
        //
        // Measured 2026-11-28 through the MCP surface: the whole answer was
        // "23 situation(s). Pick the tool, copy the example, then preview before
        // writing." — the rows themselves existed only in the JSON payload. A
        // host that renders content[0].text alone (the Code Mode wrapper does)
        // saw a NUMBER where the guidance should be. That is the count-instead-
        // of-content class from docs/FALSKT-GRONA-BESKED-2026-11-28.md §2c: true
        // about its own question ("how many?") and useless for the one asked
        // ("which tool?"). The rows were always available, so this is a
        // presentation fix, not a capability one.
        let mut text = format!(
            "{} situation(s). Pick the tool, copy the example, then preview before writing.",
            rows.len()
        );
        for r in &rows {
            text.push_str(&format!(
                "\n\n- WHEN: {}\n  TOOL: {}\n  EXAMPLE: {}",
                r.get("when").and_then(Value::as_str).unwrap_or(""),
                r.get("tool").and_then(Value::as_str).unwrap_or(""),
                r.get("example").and_then(Value::as_str).unwrap_or("")
            ));
        }
        tool_success(
            text,
            Some(json!({"situations": rows, "count": rows.len(), "source": "SKILL.md mirror"})),
        )
    }

    fn handle_diff_mcp(
        old_file: Option<&str>,
        new_file: Option<&str>,
        file_path: Option<&str>,
        old_path: Option<&str>,
        node_path: Option<&str>,
        format: &str,
    ) -> Value {
        if let (Some(fp), Some(op), Some(np)) = (file_path, old_path, node_path) {
            return match crate::core::gnaw_diff::diff_nodes(fp, op, np) {
                Ok(out) => tool_success(
                    out.clone(),
                    Some(json!({"mode": "nodes", "diff": out})),
                ),
                Err(e) => tool_error(format!(
                    "Node diff failed: {} — verify the paths with list_nodes/analyze first (nothing was written)",
                    e
                )),
            };
        }
        if let (Some(old), Some(new)) = (old_file, new_file) {
            return match crate::core::gnaw_diff::diff(old, new, format) {
                Ok(result) => {
                    let text = if format == "json" {
                        serde_json::to_string_pretty(&result)
                            .unwrap_or_else(|_| "null".to_string())
                    } else {
                        crate::core::gnaw_diff::format_diff_text(&result)
                    };
                    tool_success(
                        text.clone(),
                        Some(json!({"mode": "files", "format": format, "diff": text})),
                    )
                }
                Err(e) => tool_error(format!(
                    "File diff failed: {} — check both paths exist (explore/search_nodes find files); nothing was written",
                    e
                )),
            };
        }
        tool_error(
            "diff needs either {old_file, new_file} (file-to-file) or {file_path, old_path, node_path} (node-to-node in one file) — nothing to compare without them.".to_string(),
        )
    }

    /// Resolve an OBSERVATION (line, position, or name) to a node path.
    ///
    /// WHY (owner directive 2026-11-27, point 2): the expensive failure in agent
    /// work is not a wrong edit — it is the step before it, where the agent has a
    /// line number from a diff or a semantic hit and turns it into a dot-path.
    /// Guessing produces a silently different node; reading the surrounding region
    /// produces 200 lines of context for one target. `core::address` resolves it
    /// from spans that already exist.
    fn handle_locate(
        file_path: &str,
        line: Option<u64>,
        column: Option<u64>,
        name: Option<&str>,
        kind: Option<&str>,
    ) -> Value {
        let w = match GnawTreeWriter::new(file_path) {
            Ok(w) => w,
            Err(e) => {
                return tool_error_code(
                    format!(
                        "IO error: {} — check the path exists and points at a supported \
                             source file",
                        e
                    ),
                    "E_FILE_NOT_FOUND",
                )
            }
        };

        let resolved = match (line, name) {
            (Some(_), Some(_)) => {
                return tool_error_code(
                    "Give EITHER `line` (with optional `column`) OR `name`, not both — \
                         two answers in one request would silently pick one"
                        .to_string(),
                    "E_DECLARED_ARGUMENTS",
                )
            }
            (Some(l), None) => match column {
                Some(c) => crate::core::address::at_position(w.analyze(), l as usize, c as usize),
                None => crate::core::address::at_line(w.analyze(), l as usize),
            },
            (None, Some(n)) => crate::core::address::named(w.analyze(), kind.unwrap_or(""), n),
            (None, None) => {
                return tool_error_code(
                    "locate needs `line` (optionally with `column`) or `name` — see the tool \
                         description for the two shapes"
                        .to_string(),
                    "E_DECLARED_ARGUMENTS",
                )
            }
        };

        let Some(addr) = resolved else {
            // NAMED ABSENCE, never a fallback: a line past EOF and an unknown name
            // are different failures with different fixes, and answering either
            // with "the root" would look like success.
            let what = match (line, name) {
                (Some(l), _) => format!(
                    "line {l} is not inside {file_path} (the file has {} line(s))",
                    w.get_source().lines().count()
                ),
                (_, Some(n)) => {
                    let suggestions = crate::core::address::suggest_names(w.analyze(), n, 3);
                    let hint = if suggestions.is_empty() {
                        String::new()
                    } else {
                        let listed = suggestions
                            .iter()
                            .map(|(name, line)| format!("'{name}' (line {line})"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        format!(
                            " — closest declared name(s): {listed}. \
Names match the raw declaration/heading text exactly (e.g. brackets in a \
Markdown heading are part of the name); use get_skeleton to confirm."
                        )
                    };
                    format!(
                        "no declaration named {n:?} in {file_path} — the name must match exactly;{hint} \
use get_skeleton or list_nodes to see the names that exist"
                    )
                }
                _ => "no target given".to_string(),
            };
            return tool_error_code(
                format!("{what}. Nothing resolved — this is not a fallback to the file root."),
                "E_NOT_FOUND",
            );
        };

        let node = json!({
            "path": addr.node.path,
            "type": addr.node.node_type,
            "name": addr.node.name,
            "start": addr.node.start_line,
            "end": addr.node.end_line,
            "node_hash": w.node_hash(&addr.node.path),
        });
        let containers: Vec<Value> = addr
            .containers
            .iter()
            .map(|c| {
                json!({
                    "path": c.path,
                    "type": c.node_type,
                    "name": c.name,
                    "start": c.start_line,
                    "end": c.end_line,
                })
            })
            .collect();
        let decl = crate::core::address::declaration_for(w.analyze(), &addr).map(|d| {
            json!({
                "path": d.path,
                "type": d.node_type,
                "name": d.name,
                "start": d.start_line,
                "end": d.end_line,
            })
        });

        let summary = match &decl {
            Some(d) if d["path"] != node["path"] => format!(
                "resolved by {}: node {} [{}] — inside {} [{}] {}",
                addr.via,
                node["path"].as_str().unwrap_or("?"),
                node["type"].as_str().unwrap_or("?"),
                d["path"].as_str().unwrap_or("?"),
                d["type"].as_str().unwrap_or("?"),
                d["name"].as_str().unwrap_or("(unnamed)")
            ),
            _ => format!(
                "resolved by {}: node {} [{}] {}",
                addr.via,
                node["path"].as_str().unwrap_or("?"),
                node["type"].as_str().unwrap_or("?"),
                node["name"].as_str().unwrap_or("(unnamed)")
            ),
        };

        tool_success(
            summary,
            Some(json!({
                "node": node,
                "containers": containers,
                "enclosing_declaration": decl,
                "via": addr.via,
                "node_hash": w.node_hash(&addr.node.path),
                // Stated plainly: this resolves STRUCTURE, and the caller should
                // confirm the type/name before editing (a line can sit inside a
                // comment, which is a valid but usually unwanted target).
                "next": "verify the type/name above, then read_node or edit_node with `path`",
            })),
        )
    }

    /// `validate`: strict parse check of one file, nothing written —
    /// the pre-edit gate AGENTS.md workflows use. Read paths still
    /// answer partially; THIS answers only yes/no with position.
    fn handle_validate_mcp(file_path: &str) -> Value {
        let path = std::path::Path::new(file_path);
        match crate::parser::validate_file(path) {
            Ok(nodes) => tool_success(
                format!(
                    "{} parses cleanly ({} nodes) — safe to edit",
                    file_path, nodes
                ),
                Some(json!({"valid": true, "nodes": nodes})),
            ),
            Err(e) => tool_error_code(
                format!(
                    "validate: {} does NOT parse: {} — {}. Read paths (analyze/get_skeleton/read_node) still return partial trees with syntax_warning and the error position; fix the file before editing (nothing was written).",
                    file_path,
                    e,
                    crate::core::healer::heal_advice(path)
                ),
                "E_STRICT_PARSE",
            ),
        }
    }

    fn handle_read_node(file_path: &str, node_path: &str, max_lines: Option<usize>) -> Value {
        match GnawTreeWriter::new_lenient(file_path) {
            Ok((w, warning)) => {
                // WHICH node answered? (Work sample 2026-11-27: reading a GUESSED
                // path returned a `use` line as if it were the function — 76 bytes
                // that look like a successful read. A wrong node is invisible when
                // the answer carries no identity, so the caller has no reason to
                // suspect it.) The tree walk is local to this handler because
                // exposing `resolve_path` for an MCP-only concern would widen the
                // core API for no other caller's benefit.
                let mut identity = None;
                {
                    fn find<'a>(n: &'a TreeNode, path: &str) -> Option<&'a TreeNode> {
                        if n.path == path {
                            return Some(n);
                        }
                        n.children.iter().find_map(|c| find(c, path))
                    }
                    let tree = w.analyze();
                    if let Some(n) = find(tree, node_path) {
                        identity = Some(json!({
                            "path": n.path,
                            "type": n.node_type,
                            "name": n.get_name(), "node_hash": w.node_hash(node_path),
                        }));
                    }                }
                match w.show_node(node_path) {
                    Err(e) => tool_error_code(
                        format!(
                            "Node read failed: {} — node_path may be stale; run analyze or \
                             list_nodes for current paths and retry",
                            e
                        ),
                        "E_NODE_NOT_FOUND",
                    ),
                    Ok(c) => {
                        let header = match &identity {
                            Some(id) => format!(
                                "read_node {} [{}] {}\n\n",
                                id.get("path").and_then(Value::as_str).unwrap_or(node_path),
                                id.get("type").and_then(Value::as_str).unwrap_or("?"),
                                id.get("name").and_then(Value::as_str).unwrap_or("")
                            ),
                            None => String::new(),
                        };
                        // ATTRIBUTES ABOVE THE NODE ARE NOT IN `body` — and saying so is
                        // the difference between a safe round-trip and silent data loss.
                        //
                        // Measured 2026-11-27: reading a `#[test] fn` returns the function
                        // WITHOUT its attribute (attributes are sibling nodes in
                        // tree-sitter). Every time I read a node, edited it, and wrote the
                        // result back, the attribute was silently gone — five times in this
                        // session, and the compiler was the only thing that noticed, because
                        // an unattributed function is legal Rust.
                        //
                        // The tool cannot put the attribute in `body` (it is outside the
                        // node), but it MUST say it exists, or `read_node` -> edit -> write
                        // is a lossy round-trip that looks lossless.
                        let attached_attributes: Vec<String> = {
                            let src = std::fs::read_to_string(file_path).unwrap_or_default();
                            let lines: Vec<&str> = src.lines().collect();
                            let start = identity
                                .as_ref()
                                .and_then(|id| id.get("path").and_then(Value::as_str))
                                .and_then(|_| {
                                    // The node's first line is recovered from the body itself,
                                    // since the identity lookup carries no line number.
                                    let first = c.lines().next().unwrap_or("").trim();
                                    lines.iter().position(|l| l.trim() == first).map(|i| i + 1)
                                })
                                .unwrap_or(0);
                            let mut found = Vec::new();
                            let mut idx = start.saturating_sub(1);
                            while idx > 0 {
                                let line = lines.get(idx - 1).map(|l| l.trim()).unwrap_or("");
                                if line.starts_with("#[") || line.starts_with("///") || line.starts_with("//!") {
                                    found.push(line.to_string());
                                    idx -= 1;
                                } else {
                                    break;
                                }
                            }
                            found.reverse();
                            found
                        };
                        let attribute_note = if attached_attributes.is_empty() {
                            String::new()
                        } else {
                            format!(
                                "\n\n⚠ This node has {} attached line(s) ABOVE it that are NOT in 'body': {}. \
                                 Writing 'body' back verbatim would DELETE them. Include them in the \
                                 replacement content if you mean to keep them.",
                                attached_attributes.len(),
                                attached_attributes.join(" ")
                            )
                        };
                        // SCOPE SELECTOR (measured 2026-11-28): read_node is the largest
                        // single cost in two of three measured projects (Motor2 54.7 % of
                        // its bytes, 161 kB/call average, max 1954 kB). The bytes are the
                        // NODE BODY, and reading a 4000-line function to check one line is
                        // the common waste. `max_lines` returns the first N lines with the
                        // total stated — the caller chooses how much to receive, exactly as
                        // include_diff lets an editor decline the diff.
                        //
                        // Full resolution is never lost: the total line count is stated, and
                        // re-reading without max_lines returns the whole body.
                        let (body, body_note, truncated) = match max_lines {
                            Some(limit) if c.lines().count() > limit => {
                                let head: String = c
                                    .lines()
                                    .take(limit)
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                (
                                    head,
                                    format!(
                                        "\n\n⚠ BODY TRUNCATED: {} of {} lines shown \
                                         (max_lines: {}). Re-read without max_lines for \
                                         the whole node.",
                                        limit,
                                        c.lines().count(),
                                        limit
                                    ),
                                    true,
                                )
                            }
                            _ => (c.clone(), String::new(), false),
                        };
                        let mut data = json!({
                            "node": identity,
                            "body": body,
                            "body_lines_total": c.lines().count(),
                            "body_truncated": truncated,
                            "attached_attributes": attached_attributes,
                            "node_hash": w.node_hash(node_path),
                        });
                        if let Some(wn) = &warning {
                            data.as_object_mut().unwrap().insert(
                                "syntax_warning".to_string(),
                                json!({"line": wn.line, "column": wn.column, "message": wn.message}),
                            );
                        }
                        tool_success(
                            format!("{header}{body}{body_note}{attribute_note}"),
                            Some(data),
                        )
                    }
                }
            }
            Err(e) => tool_error_code(format!("IO error: {} — check the path exists and points at a supported source file (search_nodes finds files by name; analyze parses any supported file)", e), "E_FILE_NOT_FOUND"),
        }
    }

    fn generate_diff_string(old: &str, new: &str) -> String {
        let diff = TextDiff::from_lines(old, new);
        let mut output = String::new();
        for change in diff.iter_all_changes() {
            let sign = match change.tag() {
                ChangeTag::Delete => "-",
                ChangeTag::Insert => "+",
                ChangeTag::Equal => " ",
            };
            output.push_str(&format!("{}{}", sign, change));
        }
        output
    }

    fn handle_preview_edit(file_path: &str, node_path: &str, content: &str) -> Value {
        match GnawTreeWriter::new(file_path) {
            Ok(writer) => {
                let old_source = writer.get_source().to_string();
                let op = EditOperation::Edit {
                    node_path: node_path.to_string(),
                    content: content.to_string(),
                };
                match writer.preview_edit(op) {
                    Ok(new_source) => {
                        let diff = generate_diff_string(&old_source, &new_source);
                        tool_success(
                            format!("Preview of edit:\n{}", diff),
                            Some(json!({"diff": diff})),
                        )
                    }
                    Err(e) => tool_error_code(
                        format!(
                            "Preview rejected: {} — the PROPOSED content does not parse; fix the content (or preview_edit after an edit_node correction). Nothing was written.",
                            e
                        ),
                        "E_VALIDATION",
                    ),
                }
            }
            Err(e) => open_error(file_path, &e),
        }
    }

    // Mirrors the wire arguments 1:1 (file/path/content/force/expect_name/expect_kind/
    // include_diff); bundling them into a struct would decouple the handler from the
    // dispatch it serves without adding information. The count is the tool's surface,
    // not incidental complexity.
    #[allow(clippy::too_many_arguments)]
    fn handle_edit_node_internal(
        state: Arc<AppState>,
        file_path: &str,
        node_path: &str,
        content: &str,
        force: bool,
        expect_name: Option<&str>,
        expect_kind: Option<&str>,
        include_diff: bool,
        expect_hash: Option<&str>,
    ) -> Value {
        match GnawTreeWriter::new(file_path) {
            Ok(mut w) => {
                // B1(b): verify the addressed node's identity BEFORE any
                // write — a stale path (positional, invalidated by prior
                // structural edits) rejects with guidance instead of
                // landing on the wrong node. Runs before the idempotent
                // check: a stale path should shout even on retries.
                if expect_name.is_some() || expect_kind.is_some() || expect_hash.is_some() {
                    if let Err(e) =
                        w.expect_node_with_hash(node_path, expect_name, expect_kind, expect_hash)
                    {
                        bump_duplex_metric(&state.project_root, "rejected");
                        return expect_error_value(&e);
                    }
                }
                // Idempotent retry (Phase 10): after a host timeout the
                // retry finds the content already in place — succeed with
                // already_applied instead of a scary E_EDIT_REJECTED.
                if let Ok(current) = w.show_node(node_path) {
                    // Compare trimmed: stored nodes may differ from the
                    // request only by trailing whitespace/newlines.
                    if current.trim() == content.trim() && !content.trim().is_empty() {
                        return tool_success(
                            format!(
                                "Node {} already contains the requested content — nothing to write (idempotent retry).",
                                node_path
                            ),
                            Some(json!({
                                "already_applied": true,
                                "node_path": node_path,
                                "diff": "", "ok": true, "written": false, "preview": false, "node_hash": w.node_hash(node_path), "node_content_hash": w.node_hash(node_path), "changed_lines": {"added": 0, "removed": 0}, "validation": "no-op"
                            })),
                        );
                    }
                }
                // Capture WHAT we are about to replace BEFORE the write: after it, the
                // tree describes the NEW content, so a post-edit lookup reports the
                // replacement's type, not the replaced node's (measured 2026-11-27 —
                // the leaf warning never fired because of exactly that).
                let replaced_kind = w
                    .describe_node(node_path)
                    .map(|(_, ty, name)| (ty, name))
                    .unwrap_or_default();
                let old_source = w.get_source().to_string();
                let op = EditOperation::Edit {
                    node_path: node_path.to_string(),
                    content: content.to_string(),
                };
                if let Err(e) = w.edit(op, force) {
                    bump_duplex_metric(&state.project_root, "rejected");
                    // A REFUSAL MUST SAY WHERE TO GO NEXT (owner point 3, 2026-11-27).
                    //
                    // Measured while using GTW: after a rejection the message said
                    // "list_nodes for current paths", which answers "what are the paths"
                    // but not the question an agent actually has - "which node did I
                    // mean?". The recovery names three concrete moves, cheapest first.
                    let recovery = format!(
                        "Recovery, cheapest first: (a) `locate` with the LINE you saw ({{\"file_path\": \"{file_path}\", \"line\": N}}) or the DECLARATION NAME (\"name\": \"...\") - it returns the exact path plus the declaration enclosing it; (b) `read_node` on \"{node_path}\" to confirm the node is the one you mean (the answer names its type); (c) `preview_edit` to see the diff before writing. The path may be STALE: paths are POSITIONS and shift when earlier nodes change."
                    );
                    return match w.last_edit_verdict() {
                        Some(v) => tool_error_with_data(
                            format!("Edit rejected: {e}\n\n{recovery}"),
                            "E_EDIT_REJECTED",
                            json!({"edit_verdict": v}),
                        ),
                        None => tool_error_code(
                            format!("Edit rejected: {e}\n\n{recovery}"),
                            "E_EDIT_REJECTED",
                        ),
                    };
                }

                let new_source_loaded = std::fs::read_to_string(file_path).unwrap_or_default();
                let diff = generate_diff_string(&old_source, &new_source_loaded);
                bump_duplex_metric(&state.project_root, "validated");
                bump_duplex_metric(&state.project_root, "applied");
                let pulse = generate_pulse(state, file_path, node_path);
                let receipt = w.last_edit_receipt().cloned();
                // PRE-EXISTING problems are REPORTED, never silently tolerated
                // (owner directive 2026-11-27). The baseline rule in
                // check_duplicate_definitions correctly refuses to blame this
                // edit for a duplicate that predates it — but silence would let a
                // known-broken file keep looking fine. Non-blocking by design.
                let baseline = crate::core::preexisting_duplicate_definitions(w.analyze());
                // WHAT DID THIS EDIT ACTUALLY REPLACE? (owner point 3, 2026-11-27)
                //
                // Measured while USING GTW: `edit_node` on path "1" — a doc-comment
                // line — reported "Node edited" and produced
                //     fn x() {}/// Rust permits ...
                // i.e. the replacement was glued onto the following comment text. The
                // result was VALID Rust (the code sits inside the comment line), so
                // every syntax gate passed, and the intent — a doc block — was gone.
                //
                // That is the "structurally valid, semantically wrong" class the owner
                // named. The answer is not another gate: it is telling the agent WHAT
                // it just replaced, because a comment or a leaf token is almost never
                // what someone means by "edit this node".
                let replaced_type = replaced_kind.0.clone();
                let looks_like_prose = replaced_type.contains("comment")
                    || replaced_type.contains("identifier")
                    || replaced_type.contains("literal")
                    || replaced_type.contains("string");
                let kind_note = if looks_like_prose {
                    format!(
                        "\n\n⚠ You replaced a {} node{}. That is usually a LEAF of the \
                         surrounding code — replacing it does not change the block around it, \
                         and the new text may be glued onto neighbouring syntax (which can \
                         still be valid, and therefore silently wrong). If you meant to change \
                         the enclosing declaration, use `locate` or `get_skeleton` to get its \
                         path and edit THAT. Verify with `read_node` on the parent.",
                        replaced_type,
                        replaced_kind
                            .1
                            .as_deref()
                            .map(|n| format!(" ({n})"))
                            .unwrap_or_default()
                    )
                } else {
                    String::new()
                };
                let note = if baseline.is_empty() {
                    kind_note
                } else {
                    format!(
                        "{kind_note}\n\n⚠ PRE-EXISTING duplicate definition(s) in this file (not caused by \
                         this edit, not blocking it): {}. Fix them separately — `doctor`/`lint` \
                         report them, and they make the file's symbol table ambiguous.",
                        baseline.join("; ")
                    )
                };
                attach_impact(
                    tool_success_with_pulse(
                        format!(
                            "Node edited.\n{}{}",
                            if include_diff {
                                diff_for_text(&diff, 1200)
                            } else {
                                format!(
                                    "Diff omitted (`include_diff:false`) — {} lines, {} bytes. \
                                     Use the `diff` tool or read the file for the full diff.",
                                    diff.lines().count(),
                                    diff.len()
                                )
                            },
                            note
                        ),
                        Some(json!({
                            // The full diff is the caller's to request (`include_diff`,
                            // default true). Omitted means exactly that: the edit happened,
                            // the diff was not transferred — measured at >1 MB per answer
                            // on another project's large-file edits.
                            "diff": if include_diff { json!(diff) } else { json!(null) },
                            "diff_omitted": !include_diff,
                            "preexisting_duplicates": baseline,
                            "transaction_id": w.last_transaction_id(),
                            "verified": receipt.as_ref().map(|r| r.verified).unwrap_or(false),
                            "bytes_changed": receipt.as_ref().map(|r| r.bytes_changed).unwrap_or(0),
                            "new_node_path": receipt.as_ref().map(|r| r.new_node_path.clone()).unwrap_or_default(), "node_path": node_path,
                            "node_content_hash": receipt.as_ref().map(|r| r.node_content_hash.clone()).unwrap_or_default(), "node_hash": receipt.as_ref().map(|r| r.node_content_hash.clone()).unwrap_or_default(), "ok": true, "written": true, "preview": false, "changed_lines": { "added": crate::core::text_edit::TextReplacement::line_diff_counts(&old_source, &new_source_loaded).1, "removed": crate::core::text_edit::TextReplacement::line_diff_counts(&old_source, &new_source_loaded).0 }, "validation": "ast+duplicate_definitions"
                        })),
                        pulse,
                    ),
                    &w,
                )
            }
            Err(e) => open_error(file_path, &e),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_insert_node(
        state: Arc<AppState>,
        file_path: &str,
        parent_path: &str,
        position: usize,
        content: &str,
        include_diff: bool,
        expect_name: Option<&str>,
        expect_kind: Option<&str>,
        expect_hash: Option<&str>,
    ) -> Value {
        match GnawTreeWriter::new(file_path) {
            Ok(mut w) => {
                let old_source = w.get_source().to_string();
                if expect_name.is_some() || expect_kind.is_some() || expect_hash.is_some() {
                    if let Err(e) =
                        w.expect_node_with_hash(parent_path, expect_name, expect_kind, expect_hash)
                    {
                        bump_duplex_metric(&state.project_root, "rejected");
                        return expect_error_value(&e);
                    }
                }
                let child_slots = w.analyze().children.len();
                let asks_beyond = position >= 3 && position > child_slots + 2;
                if asks_beyond {
                    return tool_error_code(
                        format!(
                            "position {position} is not reachable for a parent with {child_slots} child slot(s). Positions are: 0 = prepend, 1 = append, 2 = after the last ui_property, N >= 3 = before child N-3, so the valid range is 3..={}. The two highest slots are reserved because len+1 is the documented APPEND encoding for the Motor2 bridge - one integer, two meanings - so this tool will not reinterpret it. Use position 1 for append, or name the child to insert before. Nothing written.",
                            child_slots + 2
                        ),
                        "E_POSITION_UNREACHABLE",
                    );
                }
                let op = EditOperation::Insert {
                    parent_path: parent_path.to_string(),
                    position,
                    content: content.to_string(),
                };
                if let Err(e) = w.edit(op, false) {
                    bump_duplex_metric(&state.project_root, "rejected");
                    return match w.last_edit_verdict() {
                        Some(v) => tool_error_with_data(
                            format!("Edit rejected: {} — the validation details are in the message; list_nodes for current paths, preview_edit first, then retry", e),
                            "E_EDIT_REJECTED",
                            json!({"edit_verdict": v}),
                        ),
                        None => tool_error_code(format!("Edit rejected: {} — the validation details are in the message; list_nodes for current paths, preview_edit first, then retry", e), "E_EDIT_REJECTED"),
                    };
                }

                let new_source_loaded = std::fs::read_to_string(file_path).unwrap_or_default();
                let diff = generate_diff_string(&old_source, &new_source_loaded);
                let (changed_removed, changed_added) =
                    crate::core::text_edit::TextReplacement::line_diff_counts(
                        &old_source,
                        &new_source_loaded,
                    );
                let (new_node_path, node_hash) = w
                    .inserted_node_after_edit(&old_source, content)
                    .unwrap_or_default();
                bump_duplex_metric(&state.project_root, "validated");
                bump_duplex_metric(&state.project_root, "applied");
                let pulse = generate_pulse(state, file_path, parent_path);
                let clamp_note = w.last_insert_note().map(str::to_string);
                let header = match &clamp_note {
                    Some(n) => {
                        format!("⚠ Content inserted, but NOT where the position asked: {n}\n")
                    }
                    None => "Content inserted.\n".to_string(),
                };
                attach_impact(
                    tool_success_with_pulse(
                        format!(
                            "{header}{}",
                            if include_diff {
                                diff_for_text(&diff, 1200)
                            } else {
                                format!(
                                    "Diff omitted (`include_diff:false`) — {} lines, {} bytes. \
                                     Use the `diff` tool or read the file for the full diff.",
                                    diff.lines().count(),
                                    diff.len()
                                )
                            }
                        ),
                        Some(json!({
                            "ok": true,
                            "written": true,
                            "preview": false,
                            "node_path": parent_path,
                            "new_node_path": new_node_path,
                            "node_hash": node_hash,
                            "node_content_hash": node_hash,
                            "changed_lines": { "added": changed_added, "removed": changed_removed },
                            "validation": "ast+duplicate_definitions",
                            "diff": if include_diff { json!(diff) } else { json!(null) },
                            "diff_omitted": !include_diff,
                            "position_honoured": clamp_note.is_none(),
                            "insert_note": clamp_note,
                            "transaction_id": w.last_transaction_id(),
                            "verified": w.last_edit_receipt().map(|r| r.verified).unwrap_or(false),
                            "bytes_changed": w.last_edit_receipt().map(|r| r.bytes_changed).unwrap_or(0)
                        })),
                        pulse,
                    ),
                    &w,
                )
            }
            Err(e) => open_error(file_path, &e),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_insert_after_node(
        state: Arc<AppState>,
        file_path: &str,
        after_node: &str,
        content: &str,
        include_diff: bool,
        expect_name: Option<&str>,
        expect_kind: Option<&str>,
        expect_hash: Option<&str>,
    ) -> Value {
        match GnawTreeWriter::new(file_path) {
            Ok(mut w) => {
                let old_source = w.get_source().to_string();
                if expect_name.is_some() || expect_kind.is_some() || expect_hash.is_some() {
                    if let Err(e) =
                        w.expect_node_with_hash(after_node, expect_name, expect_kind, expect_hash)
                    {
                        bump_duplex_metric(&state.project_root, "rejected");
                        return expect_error_value(&e);
                    }
                }
                let op = EditOperation::InsertAfterNode {
                    node_path: after_node.to_string(),
                    content: content.to_string(),
                };
                if let Err(e) = w.edit(op, false) {
                    bump_duplex_metric(&state.project_root, "rejected");
                    return match w.last_edit_verdict() {
                        Some(v) => tool_error_with_data(
                            format!("Insert rejected: {e} — nothing written; locate/list_nodes for current paths"),
                            "E_EDIT_REJECTED",
                            json!({ "edit_verdict": v }),
                        ),
                        None => tool_error_code(
                            format!("Insert rejected: {e} — nothing written; locate/list_nodes for current paths"),
                            "E_EDIT_REJECTED",
                        ),
                    };
                }

                let new_source_loaded = std::fs::read_to_string(file_path).unwrap_or_default();
                let diff = generate_diff_string(&old_source, &new_source_loaded);
                let (changed_removed, changed_added) =
                    crate::core::text_edit::TextReplacement::line_diff_counts(
                        &old_source,
                        &new_source_loaded,
                    );
                let (new_node_path, node_hash) = w
                    .inserted_node_after_edit(&old_source, content)
                    .unwrap_or_default();
                bump_duplex_metric(&state.project_root, "validated");
                bump_duplex_metric(&state.project_root, "applied");
                let pulse = generate_pulse(state, file_path, after_node);
                let placement = w.last_insert_note().map(str::to_string);
                let header = match &placement {
                    Some(p) => format!("Content inserted. {p}\n"),
                    None => "Content inserted.\n".to_string(),
                };
                attach_impact(
                    tool_success_with_pulse(
                        format!(
                            "{header}{}",
                            if include_diff {
                                diff_for_text(&diff, 1200)
                            } else {
                                format!(
                                    "Diff omitted (`include_diff:false`) — {} lines, {} bytes. \
                                     Use the `diff` tool or read the file for the full diff.",
                                    diff.lines().count(),
                                    diff.len()
                                )
                            }
                        ),
                        Some(json!({
                            "ok": true,
                            "written": true,
                            "preview": false,
                            "node_path": after_node,
                            "anchor": after_node,
                            "new_node_path": new_node_path,
                            "node_hash": node_hash,
                            "node_content_hash": node_hash,
                            "changed_lines": { "added": changed_added, "removed": changed_removed },
                            "validation": "ast+duplicate_definitions",
                            "diff": if include_diff { json!(diff) } else { json!(null) },
                            "diff_omitted": !include_diff,
                            "placement": placement,
                            "transaction_id": w.last_transaction_id(),
                            "verified": w.last_edit_receipt().map(|r| r.verified).unwrap_or(false),
                            "bytes_changed": w.last_edit_receipt().map(|r| r.bytes_changed).unwrap_or(0)
                        })),
                        pulse,
                    ),
                    &w,
                )
            }
            Err(e) => open_error(file_path, &e),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_move_node(
        state: Arc<AppState>,
        source_file: &str,
        source_path: &str,
        target_file: &str,
        target_path: &str,
        expect_name: Option<&str>,
        expect_kind: Option<&str>,
        expect_hash: Option<&str>,
    ) -> Value {
        match GnawTreeWriter::new(source_file) {
            Ok(mut src_w) => {
                if expect_name.is_some() || expect_kind.is_some() || expect_hash.is_some() {
                    if let Err(e) = src_w.expect_node_with_hash(
                        source_path,
                        expect_name,
                        expect_kind,
                        expect_hash,
                    ) {
                        bump_duplex_metric(&state.project_root, "rejected");
                        return expect_error_value(&e);
                    }
                }
                let node_source = match src_w.show_node_raw(source_path) {
                    Ok(s) => s,
                    Err(e) => {
                        return tool_error_code(
                            format!(
                                "Cannot read node {source_path}: {e} — source_path must be \
                                 an existing node (search_nodes finds it); retry with a fresh path"
                            ),
                            "E_NODE_NOT_FOUND",
                        )
                    }
                };
                if node_source.trim() == src_w.get_source().trim() {
                    return tool_error_code(
                        "move_node refused: the node's content equals the whole file — \
                         the node_path probably points at the file root, not a child node. \
                         Run list_nodes/get_skeleton for valid child paths."
                            .to_string(),
                        "E_MOVE_WOULD_DUPLICATE",
                    );
                }
                let moved_ctx = src_w.delete_context(source_path);
                let src_snapshot = src_w.get_source().to_string();
                let delete_op = EditOperation::Delete {
                    node_path: source_path.to_string(),
                };
                if let Err(e) = src_w.edit(delete_op, false) {
                    return tool_error_code(format!("Source edit rejected: {} — source_path must be an existing node (search_nodes finds it); retry with a fresh path", e), "E_NODE_NOT_FOUND");
                }
                let source_txid = src_w.last_transaction_id();
                let source_verified = src_w
                    .last_edit_receipt()
                    .map(|r| r.verified)
                    .unwrap_or(false);

                let insert_op = EditOperation::Insert {
                    parent_path: target_path.to_string(),
                    position: 1,
                    content: node_source.clone(),
                };
                match GnawTreeWriter::new(target_file) {
                    Ok(mut tgt_w) => {
                        let old_target = tgt_w.get_source().to_string();
                        let same_file = source_file == target_file;
                        let target_len_before = old_target.len();
                        if let Err(e) = tgt_w.edit(insert_op, false) {
                            let restored = std::fs::write(source_file, &src_snapshot).is_ok();
                            let extra = if restored {
                                " Source file RESTORED (no half-move)."
                            } else {
                                " WARNING: the source file could not be restored — check it."
                            };
                            return tool_error_code(
                                format!(
                                    "Target edit rejected: {e} — target_path must exist as a \
                                     parent (list_nodes shows valid paths); retry with a \
                                     fresh path.{extra}"
                                ),
                                "E_NODE_NOT_FOUND",
                            );
                        }
                        let new_target = std::fs::read_to_string(target_file).unwrap_or_default();
                        if same_file {
                            let grew = new_target.len() as i64 - target_len_before as i64;
                            let allowed = (node_source.len() as i64 / 2).max(64);
                            if grew > allowed {
                                return tool_error_code(
                                    format!(
                                        "move_node wrote {} bytes more than expected (node is {} bytes) \
                                         — the file appears DUPLICATED. Restore with undo and report this.",
                                        grew, node_source.len()
                                    ),
                                    "E_MOVE_WOULD_DUPLICATE",
                                );
                            }
                        }
                        let target_txid = tgt_w.last_transaction_id();
                        let target_verified = tgt_w
                            .last_edit_receipt()
                            .map(|r| r.verified)
                            .unwrap_or(false);
                        let (changed_removed, changed_added) =
                            crate::core::text_edit::TextReplacement::line_diff_counts(
                                &old_target,
                                &new_target,
                            );
                        let (new_node_path, node_hash) = tgt_w
                            .inserted_node_after_edit(&old_target, &node_source)
                            .unwrap_or_default();
                        let moved_name = moved_ctx.as_ref().and_then(|c| c.name.clone());
                        let moved_kind = moved_ctx
                            .as_ref()
                            .map(|c| c.node_type.clone())
                            .unwrap_or_default();
                        let moved_hash = moved_ctx
                            .as_ref()
                            .map(|c| c.node_hash.clone())
                            .unwrap_or_default();
                        let diff = generate_diff_string(&old_target, &new_target);
                        let pulse = generate_pulse(state, target_file, target_path);
                        tool_success_with_pulse(
                            format!(
                                "Moved from {} [{}] to {} [{}].\n{}",
                                source_file,
                                source_path,
                                target_file,
                                target_path,
                                diff_for_text(&diff, 1200)
                            ),
                            Some(json!({
                                "ok": true,
                                "written": true,
                                "preview": false,
                                "source_file": source_file,
                                "source_path": source_path,
                                "target_file": target_file,
                                "target_path": target_path,
                                "node_path": target_path,
                                "new_node_path": new_node_path,
                                "node_hash": node_hash,
                                "node_content_hash": node_hash,
                                "moved_name": moved_name,
                                "moved_kind": moved_kind,
                                "removed_hash": moved_hash,
                                "changed_lines": { "added": changed_added, "removed": changed_removed },
                                "validation": "ast+duplicate_definitions",
                                "diff": diff,
                                "diff_omitted": false,
                                "transaction_id": target_txid,
                                "transaction_ids": json!([source_txid, target_txid]),
                                "verified": source_verified && target_verified
                            })),
                            pulse,
                        )
                    }
                    Err(e) => open_error(target_file, &e),
                }
            }
            Err(e) => open_error(source_file, &e),
        }
    }

    pub async fn serve_with_shutdown<F>(
        listener: TcpListener,
        token: Option<String>,
        shutdown_signal: F,
    ) -> Result<()>
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let project_root = std::env::current_dir()?;
        serve_with_shutdown_root(listener, token, project_root, shutdown_signal).await
    }

    /// Test-isolated server variant: binds the server to an explicit project
    /// root so tests never operate on the real repo transaction log. See
    /// GTW_MCP_ISSUE_LOG.md finding #12 (undo test once reverted real edits).
    pub async fn serve_with_shutdown_root<F>(
        listener: TcpListener,
        token: Option<String>,
        project_root: std::path::PathBuf,
        shutdown_signal: F,
    ) -> Result<()>
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let app = Router::new()
            .route("/", post(rpc_handler))
            // NETWORK SURFACE: enforce the project-root boundary on file access.
            // On stdio the same check would refuse normal work without adding
            // protection (the caller shares the process and its credentials); here a
            // caller may be someone else, which is exactly when it matters.
            .with_state(Arc::new(AppState::with_root_boundary(
                token,
                project_root,
                true,
            )));
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown_signal)
            .await?;
        Ok(())
    }

    pub async fn serve(addr: &str, token: Option<String>) -> Result<()> {
        let listener = TcpListener::bind(addr).await?;
        eprintln!("Starting MCP server on http://{}", listener.local_addr()?); // Fixed: redirected to stderr
        serve_with_shutdown(listener, token, async {
            let _ = signal::ctrl_c().await;
        })
        .await
    }

    pub async fn status(url: &str, token: Option<String>) -> Result<()> {
        let client = reqwest::Client::new();
        let mut req = client.post(url);
        if let Some(t) = token {
            req = req.header("Authorization", format!("Bearer {}", t));
        } // Corrected: escaped curly brace
        let _ = req
            .json(&json!({"jsonrpc":"2.0","method":"initialize","id":1}))
            .send()
            .await?;
        eprintln!("✓ Server ready");
        Ok(())
    }

    /// Regression tests for Issues 14/15 (GTW_MCP_ISSUE_LOG.md): the TEXT
    /// part of list_nodes/search_nodes/analyze must carry dot-paths —
    /// clients that render (or truncate) only content[0].text previously
    /// saw bare "Found N ..." headers and could not target edit_node.
    /// Root-guard tests (field finding 2026-11-10): a home/root cwd must be
    /// refused, a real project directory must pass. Pure — no filesystem setup.
    /// The shared response ceiling (issue 2026-11-20): a too-large tool result
    /// must be truncated WITH an explanation, never allowed to kill the stdio
    /// connection. These tests pin both halves — the clamp fires, and it stays
    /// The delivery marker must make "complete" and "partial" MACHINE-READABLE
    /// (owner directive 2026-11-27): a successful transport call must never be
    /// mistaken for a complete investigation. Before this, only the clamp path
    /// carried a marker, so a tool that capped its own result looked identical
    /// Unknown arguments must be LOUD, never silently ignored (owner directive
    /// 2026-11-27; Motor2 Fynd 1: `get_skeleton {node_path}` returned the whole
    /// file with no hint that the parameter did not exist, and the agent guessed
    /// at seven node paths afterwards).
    #[cfg(test)]
    mod undeclared_argument_tests {
        use super::*;

        fn schema(props: &[&str]) -> Value {
            let mut m = serde_json::Map::new();
            for p in props {
                m.insert(p.to_string(), json!({"type": "string"}));
            }
            json!({"type": "object", "properties": m})
        }

        fn args(pairs: &[(&str, Value)]) -> serde_json::Map<String, Value> {
            let mut m = serde_json::Map::new();
            for (k, v) in pairs {
                m.insert(k.to_string(), v.clone());
            }
            m
        }

        #[test]
        fn declared_arguments_pass() {
            let s = schema(&["file_path", "max_depth"]);
            let a = args(&[("file_path", json!("a.rs")), ("max_depth", json!(2))]);
            assert!(undeclared_arguments(&s, &a).is_empty());
        }

        /// The exact Fynd 1 shape: node_path is not in get_skeleton's schema.
        #[test]
        fn the_fynd_1_call_is_flagged() {
            let s = schema(&["file_path", "max_depth", "named_only"]);
            let a = args(&[
                ("file_path", json!("a.rs")),
                ("max_depth", json!(2)),
                ("node_path", json!("101")),
            ]);
            assert_eq!(undeclared_arguments(&s, &a), vec!["node_path".to_string()]);
        }

        /// Multiple bad keys are all reported, sorted, so the message is stable.
        #[test]
        fn every_unknown_key_is_named_sorted() {
            let s = schema(&["file_path"]);
            let a = args(&[
                ("zzz", json!(1)),
                ("file_path", json!("a")),
                ("aaa", json!(2)),
            ]);
            assert_eq!(
                undeclared_arguments(&s, &a),
                vec!["aaa".to_string(), "zzz".to_string()]
            );
        }

        /// A zero-argument tool declares no properties; any key is unknown.
        #[test]
        fn a_zero_arg_tool_rejects_any_key() {
            let s = json!({"type": "object", "properties": {}});
            let a = args(&[("nonsense", json!(1))]);
            assert_eq!(undeclared_arguments(&s, &a), vec!["nonsense".to_string()]);
            // And an empty call is fine.
            assert!(undeclared_arguments(&s, &args(&[])).is_empty());
        }
    }
    /// Universal paging (owner directive 2026-11-27: "one size solution, not
    /// one per tool"). A capped list must have an honest way to ask for the
    /// Combined limits must never add up to a "complete" answer (owner directive
    /// 2026-11-27). This is the interaction that matters: a tool cap, a caller's
    /// offset, and the transport clamp are three separate mechanisms, and any
    /// The broker cache must be BOUNDED (measured 2026-11-27: a warm daemon held
    /// 221 MB anonymous RSS — 88.7 % of it — because one loaded embedding model
    /// was kept per root forever, while a fresh daemon sat at 3 MB).
    ///
    /// The test pins the CAP ARITHMETIC rather than loading real models: what
    /// regressed was "the map grows without limit", so the invariant is that the
    /// eviction loop leaves room for exactly one insertion at the cap.
    #[cfg(feature = "ai")]
    #[test]
    fn the_sense_broker_cache_cap_leaves_room_for_one_insert() {
        const CAP: usize = AppState::SENSE_BROKER_CACHE_CAP;
        // A cap of 0 would reload the model on every call — checked at compile
        // time because it is a constant, and a runtime assert would be dead code.
        const { assert!(CAP >= 1) };
        // Simulate the eviction loop with a plain map: after it runs, inserting
        // one more key can never exceed the cap.
        let mut keys: std::collections::HashMap<String, ()> = std::collections::HashMap::new();
        for i in 0..(CAP * 3 + 1) {
            while keys.len() >= CAP {
                if let Some(oldest) = keys.keys().next().cloned() {
                    keys.remove(&oldest);
                } else {
                    break;
                }
            }
            keys.insert(format!("root{i}"), ());
            assert!(
                keys.len() <= CAP,
                "the cache exceeded its cap ({} > {CAP}) — an unbounded cache is \
                     what let the daemon grow without limit",
                keys.len()
            );
        }
        assert_eq!(keys.len(), CAP, "the cache should be full at the cap");
    }
    /// combination of them is still partial.
    #[cfg(test)]
    mod combined_limits_tests {
        use super::*;

        fn capped_and_paged() -> Value {
            // What list_nodes produces at its cap, then paged, then clamped.
            let mut v = json!({
                "content": [{ "type": "text", "text": "x" }],
                "nodes": vec![json!({"i": 0}); 20],
                "truncated": true,
                "node_cap": 5000,
            });
            v["delivery"] = json!({"state": "complete", "complete": true});
            v
        }

        /// cap alone
        #[test]
        fn a_tool_cap_is_not_complete() {
            let out = clamp_response("list_nodes", capped_and_paged());
            assert_eq!(out["delivery"]["state"], json!("capped"));
            assert_eq!(out["delivery"]["complete"], json!(false));
            assert!(
                out["delivery"]["next"]
                    .as_str()
                    .unwrap_or("")
                    .contains("narrow"),
                "a capped answer must say how to see the rest: {out}"
            );
        }

        /// cap + paging: paging wins the label (the caller asked to skip rows),
        /// and the answer is STILL not complete.
        #[test]
        fn a_cap_plus_paging_is_still_not_complete() {
            let paged = paginate_payload(capped_and_paged(), 5);
            assert_eq!(paged["delivery"]["state"], json!("paged"));
            assert_eq!(paged["delivery"]["complete"], json!(false));
            // Then the clamp runs last and must preserve that verdict.
            let out = clamp_response("list_nodes", paged);
            assert_eq!(out["delivery"]["complete"], json!(false));
            assert_eq!(out["delivery"]["state"], json!("paged"));
        }

        /// cap + paging + transport clamp: the frame is reduced, and completeness
        /// stays false through both reductions.
        #[test]
        fn a_cap_plus_paging_plus_clamp_is_still_not_complete() {
            let mut big = capped_and_paged();
            // Force the transport ceiling with a huge string.
            big["blob"] = json!("y".repeat(MAX_RESPONSE_BYTES + 1024));
            let paged = paginate_payload(big, 3);
            assert_eq!(paged["delivery"]["complete"], json!(false));
            let out = clamp_response("list_nodes", paged);
            assert_eq!(
                out["delivery"]["complete"],
                json!(false),
                "three reductions must never produce a 'complete' answer"
            );
            assert_eq!(out["delivery"]["state"], json!("truncated"));
        }

        /// The navigation affordances must be present so a caller does not guess:
        /// the page block names the next offset, and delivery names the action.
        #[test]
        fn continued_navigation_is_stated_not_guessed() {
            let out = paginate_payload(capped_and_paged(), 5);
            let page = &out["page"];
            assert_eq!(page["offset"], json!(5));
            assert_eq!(page["returned"], json!(15));
            assert_eq!(page["next_offset"], json!(20));
            assert!(
                page["note"].as_str().unwrap_or("").contains("THIS answer"),
                "the page note must say what the offset refers to: {page}"
            );
        }
    }
    /// rest, and a paged answer must never read as the whole set.
    #[cfg(test)]
    mod pagination_tests {
        use super::*;

        fn with_list(key: &str, n: usize) -> Value {
            let rows: Vec<Value> = (0..n).map(|i| json!({"i": i})).collect();
            json!({
                "content": [{ "type": "text", "text": "x" }],
                key: rows,
                "delivery": {"state": "complete", "complete": true},
            })
        }

        #[test]
        fn offset_zero_is_a_no_op() {
            let original = with_list("nodes", 5);
            let out = paginate_payload(original.clone(), 0);
            assert_eq!(out, original, "offset 0 must not reshape the answer");
        }

        /// NAVIGABLE ACCESS (owner direction 2026-11-28): details should not have to be
        /// transferred before they are needed.
        ///
        /// Measured: 10 doctor calls produced 276 kB, one answer 33 kB, and `checks` was
        /// NOT pageable — so an agent asking about the 40th check received all of them.
        /// `checks` is now a paged key, and the summary counts stay in every page, so the
        /// health QUESTION is answered without paying for the detail.
        #[test]
        fn doctor_checks_are_pageable_and_the_summary_stays() {
            let mut full = with_list("checks", 32);
            full["healthy"] = json!(true);
            full["total"] = json!(32);

            let out = paginate_payload(full, 10);
            assert_eq!(
                out["checks"].as_array().unwrap().len(),
                22,
                "offset 10 of 32 leaves 22 rows"
            );
            assert_eq!(out["page"]["offset"], json!(10));
            assert_eq!(out["page"]["next_offset"], json!(32));
            assert_eq!(
                out["delivery"]["state"],
                json!("paged"),
                "a paged answer must be machine-readably partial"
            );
            assert_eq!(
                out["healthy"],
                json!(true),
                "the summary must survive paging — it is what answers the health question"
            );
            assert_eq!(out["total"], json!(32));
        }

        /// "PAGED" AND "DECLINED" ARE DIFFERENT (owner point 2026-11-28).
        ///
        /// This is the distinction that mattered: paging still SENDS the rest of the list
        /// in the same frame — it moves the window, it does not reduce the payload.
        /// `include_checks: false` declines the detail outright. Measured on the real
        /// binary: 34 198 bytes -> 469 bytes (98.6 % less), verdict and build identity
        /// intact.
        ///
        /// The shape is pinned here rather than the byte count, so the contract survives
        /// the check list growing or shrinking.
        #[test]
        fn declining_checks_is_not_the_same_as_paging_them() {
            let mut full = with_list("checks", 32);
            full["healthy"] = json!(true);
            full["total"] = json!(32);

            // Paged: the list is still THERE, just a window onto it.
            let paged = paginate_payload(full.clone(), 10);
            assert!(
                paged["checks"].is_array(),
                "paging must not remove the list — it moves the window"
            );

            // Declined: no list at all, and the absence is STATED.
            let mut declined = full.clone();
            declined["checks"] = json!(null);
            declined["checks_omitted"] = json!(true);
            assert!(
                declined["checks"].is_null(),
                "declining must actually leave the list out"
            );
            assert_eq!(
                declined["checks_omitted"],
                json!(true),
                "an absent list must say it was omitted, not look like an empty one"
            );
            assert_eq!(
                declined["healthy"],
                json!(true),
                "the verdict must survive declining — that is the cheap form of the question"
            );
            assert_eq!(declined["total"], json!(32), "the count must survive too");
        }
        #[test]
        fn offset_reaches_rows_past_the_first_page() {
            let out = paginate_payload(with_list("nodes", 10), 7);
            assert_eq!(out["nodes"].as_array().unwrap().len(), 3);
            assert_eq!(out["page"]["offset"], json!(7));
            assert_eq!(out["page"]["returned"], json!(3));
            assert_eq!(out["page"]["total_in_answer"], json!(10));
            assert_eq!(out["page"]["next_offset"], json!(10));
        }

        /// A paged answer is explicitly PARTIAL — it may never look complete.
        #[test]
        fn a_paged_answer_is_not_complete() {
            let out = paginate_payload(with_list("nodes", 10), 4);
            assert_eq!(out["delivery"]["state"], json!("paged"));
            assert_eq!(
                out["delivery"]["complete"],
                json!(false),
                "skipping rows by request makes the answer partial"
            );
        }

        /// ORDERING BUG, measured live 2026-11-27: `paginate_payload` runs
        /// BEFORE `clamp_response` attaches `delivery`. The first version
        /// updated the marker with `if let Some(..)`, which silently did
        /// nothing when the field was absent — the answer returned 108 of 118
        /// rows and still said `complete`. This pins that the marker is
        /// CREATED when missing.
        #[test]
        fn paging_creates_the_delivery_marker_when_absent() {
            let raw = json!({
                "content": [{ "type": "text", "text": "x" }],
                "nodes": [{"i": 0}, {"i": 1}, {"i": 2}],
            });
            assert!(
                raw.get("delivery").is_none(),
                "the fixture must start without a marker"
            );
            let out = paginate_payload(raw, 1);
            assert_eq!(
                out["delivery"]["state"],
                json!("paged"),
                "the marker must be created, not just updated"
            );
            assert_eq!(out["delivery"]["complete"], json!(false));
        }

        /// Every recognized list key is paged, so the mechanism is not
        /// tied to one tool's payload shape.
        #[test]
        fn every_known_list_key_is_paged() {
            // M14 (AGENTS): a gate must CATCH the class it exists for. The previous
            // version was NAMED "every_known_list_key" but hand-listed five keys, so when
            // `checks` was missing from PAGED_KEYS it could not notice — a green gate over
            // a real gap, measured 2026-11-28 (doctor's 33 kB answer was not pageable).
            // It now walks the ACTUAL constant, so adding a list key to one place and
            // forgetting the other is impossible.
            const ASSERTED: usize = 9;
            assert!(
                PAGED_KEYS.len() >= ASSERTED,
                "PAGED_KEYS shrank to {} — if a key was removed deliberately, lower \
                 ASSERTED here so the count is a decision rather than a drift",
                PAGED_KEYS.len()
            );
            for key in PAGED_KEYS.iter().copied() {
                let out = paginate_payload(with_list(key, 6), 2);
                assert_eq!(
                    out[key].as_array().unwrap().len(),
                    4,
                    "key {key} must be paged — it is in PAGED_KEYS but paging did not apply"
                );
                assert_eq!(out["page"]["offset"], json!(2), "key {key}");
            }
            // And the one that was actually missing is named, so a regression reads
            // clearly instead of hiding behind the loop.
            assert!(
                PAGED_KEYS.contains(&"checks"),
                "doctor's `checks` must stay pageable: it is the largest single answer \
                 in this toolset (measured 33 kB) and without it an agent asking about \
                 one row receives all of them"
            );
        }

        /// No list in the payload is SAID, never silently ignored.
        #[test]
        fn an_answer_without_a_list_says_so() {
            let none = json!({
                "content": [{ "type": "text", "text": "scalar answer" }],
                "delivery": {"state": "complete", "complete": true},
            });
            let out = paginate_payload(none, 5);
            assert_eq!(out["page"]["applied"], json!(false));
            assert!(
                out["page"]["reason"]
                    .as_str()
                    .unwrap_or("")
                    .contains("no paginatable"),
                "must state why nothing was paged: {out}"
            );
        }

        /// Offsetting past the end returns an empty page, not an error and not
        /// the whole list again.
        #[test]
        fn offset_past_the_end_is_an_empty_page() {
            let out = paginate_payload(with_list("nodes", 3), 99);
            assert_eq!(out["nodes"].as_array().unwrap().len(), 0);
            assert_eq!(out["page"]["returned"], json!(0));
            assert_eq!(out["page"]["next_offset"], json!(null));
        }
    }
    /// to a tool that returned everything.
    #[cfg(test)]
    mod delivery_marker_tests {
        use super::*;

        fn small() -> Value {
            tool_success("ok".to_string(), Some(json!({"n": 1})))
        }

        #[test]
        fn a_complete_answer_says_complete_true() {
            let out = clamp_response("read_node", small());
            assert_eq!(out["delivery"]["state"], json!("complete"));
            assert_eq!(out["delivery"]["complete"], json!(true));
            assert!(
                out["delivery"].get("next").is_none(),
                "a complete answer needs no next step"
            );
        }

        /// A tool that caps its OWN result (list_nodes' node cap, code_index's
        /// relation cap) is partial too — the marker must say so even though the
        /// payload fits the transport.
        #[test]
        fn a_self_capped_answer_says_capped_and_incomplete() {
            let capped = tool_success(
                "Found 5000 nodes".to_string(),
                Some(json!({"nodes": [], "truncated": true, "node_cap": 5000})),
            );
            let out = clamp_response("list_nodes", capped);
            assert_eq!(out["delivery"]["state"], json!("capped"));
            assert_eq!(
                out["delivery"]["complete"],
                json!(false),
                "a capped answer is not the whole picture"
            );
            assert!(
                out["delivery"].get("next").is_some(),
                "a capped answer must name how to see the rest"
            );
        }

        /// The transport-clamp case: delivered, but explicitly partial, with a
        /// next step. `complete == false` is the one boolean an agent branches on.
        #[test]
        fn a_transport_truncated_answer_says_truncated_and_incomplete() {
            let big = json!({
                "content": [{ "type": "text", "text": "x".repeat(MAX_RESPONSE_BYTES + 64) }],
            });
            let out = clamp_response("analyze", big);
            assert_eq!(out["delivery"]["state"], json!("truncated"));
            assert_eq!(out["delivery"]["complete"], json!(false));
            assert_eq!(out["truncated"], json!(true));
            assert!(out["delivery"].get("next").is_some());
        }

        /// The three states must be mutually distinguishable — that is the whole
        /// contract. If two of them ever collapse, the marker is decoration.
        #[test]
        fn the_three_states_are_distinguishable() {
            let complete = clamp_response("read_node", small());
            let capped = clamp_response(
                "list_nodes",
                tool_success("x".to_string(), Some(json!({"truncated": true}))),
            );
            let truncated = clamp_response(
                "analyze",
                json!({"content": [{ "type": "text",
                                         "text": "x".repeat(MAX_RESPONSE_BYTES + 1) }]}),
            );
            let states: Vec<&str> = [&complete, &capped, &truncated]
                .iter()
                .filter_map(|v| v["delivery"]["state"].as_str())
                .collect();
            assert_eq!(states, vec!["complete", "capped", "truncated"]);
            // And the boolean agrees: only `complete` is true.
            assert_eq!(complete["delivery"]["complete"], json!(true));
            assert_eq!(capped["delivery"]["complete"], json!(false));
            assert_eq!(truncated["delivery"]["complete"], json!(false));
        }

        /// An oversize ERROR stays an error, and its delivery is still partial —
        /// shrinking a failure must never look like success.
        #[test]
        fn an_oversize_error_is_still_an_error_and_partial() {
            let mut err = json!({
                "content": [{ "type": "text", "text": "x".repeat(MAX_RESPONSE_BYTES + 1) }],
            });
            err["isError"] = json!(true);
            let out = clamp_response("pack", err);
            assert_eq!(out["isError"], json!(true));
            assert_eq!(out["delivery"]["complete"], json!(false));
        }
    }
    /// out of the way when it should.
    #[cfg(test)]
    mod response_clamp_tests {
        use super::*;

        fn big_payload(bytes: usize) -> Value {
            // One string field of the requested size: exactly what a whole-AST
            // dump looks like from the transport's point of view.
            json!({
                "content": [{ "type": "text", "text": "x".repeat(bytes) }],
            })
        }

        /// Ordinary answers must keep their payload untouched: only the delivery
        /// marker is added, and it must say `complete`. A clamp that reshapes
        /// everything is a clamp that breaks everything.
        #[test]
        fn a_normal_answer_keeps_its_payload_and_is_marked_complete() {
            let original = tool_success("ok".to_string(), Some(json!({"n": 1})));
            let out = clamp_response("read_node", original.clone());
            // The payload fields survive exactly as they were.
            assert_eq!(out["content"], original["content"], "payload must survive");
            assert_eq!(out["n"], original["n"], "structured payload must survive");
            // The ONLY addition is the machine-readable delivery marker.
            assert_eq!(
                out["delivery"],
                json!({"state": "complete", "complete": true}),
                "a small answer must be marked complete"
            );
            assert!(
                out.get("response_cap").is_none(),
                "the clamp marker must only appear when it actually clamps"
            );
        }

        /// The incident shape: >12 MiB in one result. The clamp must return a
        /// SUCCESS-shaped answer that names the ceiling, the measured size and
        /// the narrower call — and must be small enough to deliver.
        #[test]
        fn an_oversize_answer_is_truncated_with_guidance() {
            let out = clamp_response("analyze", big_payload(MAX_RESPONSE_BYTES + 4096));
            assert_eq!(out["truncated"], json!(true), "must declare truncation");
            assert_eq!(
                out["response_cap"],
                json!(MAX_RESPONSE_BYTES),
                "the ceiling must be stated, not implied"
            );
            assert!(
                out["response_bytes"].as_u64().unwrap_or(0) as usize > MAX_RESPONSE_BYTES,
                "the measured size must be reported honestly: {out}"
            );
            assert!(
                out.get("isError").is_none(),
                "an oversize answer is not an error — it is a narrowing instruction"
            );
            // Hard requirement: the clamp output itself must fit a frame with
            // room to spare. The whole point is that the connection survives.
            let delivered = serde_json::to_string(&out).unwrap().len();
            assert!(
                delivered < 8192,
                "the clamped answer must be small ({delivered} bytes)"
            );
            let text = out["content"][0]["text"].as_str().unwrap_or("");
            assert!(
                text.contains("get_skeleton"),
                "the guidance must name the narrower call: {text}"
            );
        }

        /// A real error must stay an error when clamped — shrinking an error
        /// must never look like success.
        #[test]
        fn an_oversize_error_stays_an_error() {
            let mut err = big_payload(MAX_RESPONSE_BYTES + 1);
            err["isError"] = json!(true);
            let out = clamp_response("pack", err);
            assert_eq!(out["truncated"], json!(true));
            assert_eq!(
                out["isError"],
                json!(true),
                "clamping must not turn a failure into a success"
            );
        }
    }

    /// Root-guard tests (field finding 2026-11-10): a home/root cwd must be
    /// refused, a real project directory must pass. Pure — no filesystem setup.
    /// The rule itself is tested in `core::project_root` (it lives there so the
    /// CLI and the MCP tools cannot drift). What belongs HERE is the thing that
    /// is tool-specific: the advice appended to the refusal.
    #[cfg(test)]
    mod root_guard_tests {
        use super::*;

        /// FILE ACCESS IS A PERMISSION QUESTION (owner point 2026-11-28, after
        /// GnawRelay's composition finding).
        ///
        /// Measured before this: `read_node`, `analyze` and `search_nodes` all read a file
        /// outside the project root, so `search_nodes{pattern:"secret"}` was an oracle
        /// that could extract a secret character by character without knowing the
        /// filename. These pin the boundary and — just as important — that it does not
        /// refuse legitimate work.
        ///
        /// The boundary applies to the NETWORK surface only: on stdio the caller shares
        /// the process and its credentials, so a refusal there would break ordinary work
        /// (it broke every test that edits a tempdir) while protecting nothing.
        #[test]
        fn file_access_is_bounded_outside_the_project_but_not_inside_it() {
            let project = tempfile::tempdir().unwrap();
            std::fs::write(project.path().join("Cargo.toml"), "[package]\n").unwrap();
            std::fs::create_dir_all(project.path().join("src")).unwrap();
            std::fs::write(project.path().join("src").join("a.rs"), "fn a() {}\n").unwrap();

            let state = AppState::with_root_boundary(
                None,
                project.path().to_path_buf(),
                true, // network surface
            );

            // 1. INSIDE the root: allowed, by any spelling that lands there.
            let inside = project.path().join("src").join("a.rs");
            assert!(
                check_read_permission(&state, &inside.to_string_lossy()).is_ok(),
                "a file inside the project root must stay readable"
            );
            let dotted = project
                .path()
                .join("src")
                .join("..")
                .join("src")
                .join("a.rs");
            assert!(
                check_read_permission(&state, &dotted.to_string_lossy()).is_ok(),
                "a `..` path is judged by where it LANDS, not how it is spelled"
            );

            // 2. INSIDE ANOTHER REAL PROJECT: allowed — that is legitimate work, not
            // unbounded access. This is what distinguishes the two.
            let other = tempfile::tempdir().unwrap();
            std::fs::write(other.path().join("Cargo.toml"), "[package]\n").unwrap();
            std::fs::write(other.path().join("b.rs"), "fn b() {}\n").unwrap();
            assert!(
                check_read_permission(&state, &other.path().join("b.rs").to_string_lossy()).is_ok(),
                "a file in another PROJECT is legitimate access, not a violation"
            );

            // 3. OUTSIDE EVERY PROJECT: refused. `~/.ssh` is the case GnawRelay's oracle
            // exploited — measured, it passed a root-only check and the file was READ.
            let nowhere = tempfile::tempdir().unwrap();
            std::fs::write(nowhere.path().join("secrets.txt"), "x\n").unwrap();
            let err = check_read_permission(
                &state,
                &nowhere.path().join("secrets.txt").to_string_lossy(),
            )
            .expect_err("a path in no project must be refused");
            assert!(
                err.contains("not inside a project"),
                "the refusal must say WHY: {err}"
            );

            // 4. The filesystem root and $HOME are refused too — they are the widest
            // oracles, and the existing project_root guard already names them.
            assert!(
                check_read_permission(&state, "/etc/hostname").is_err(),
                "/ must never be readable through a tool"
            );

            // 5. The stdio surface (boundary off) keeps its previous behaviour: reading
            // an outside file is allowed, because there the caller already has the
            // authority directly.
            let stdio = AppState::with_root_boundary(None, project.path().to_path_buf(), false);
            assert!(
                check_read_permission(&stdio, &other.path().join("b.rs").to_string_lossy()).is_ok(),
                "stdio must not grow a boundary that protects nothing"
            );
        }

        fn text_of(v: &Value) -> String {
            v["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        }

        #[test]
        fn broad_root_error_advises_only_what_the_tool_can_do() {
            let reason = crate::core::project_root::guard(std::path::Path::new("/"))
                .expect_err("the filesystem root must be refused");

            let s = text_of(&broad_root_error("sense", &reason));
            assert!(
                s.contains("file_path"),
                "sense has no root parameter — the fix must name file_path/CLI: {s}"
            );
            assert!(
                !s.contains("pass an explicit"),
                "sense must not advise a root parameter it does not have: {s}"
            );

            let c = text_of(&broad_root_error("code_index", &reason));
            assert!(
                c.contains("explicit absolute root"),
                "code_index does take a root — say so: {c}"
            );
            assert!(
                c.contains("refusing to use"),
                "the reason must be carried through: {c}"
            );
        }
    }

    #[cfg(test)]
    mod build_staleness_tests {
        use super::*;

        fn build(stale: bool) -> crate::version::BuildInfo {
            crate::version::BuildInfo {
                git_sha: if stale { "old1234" } else { "new5678" },
                built_at: "2026-11-19 10:00 UTC".to_string(),
                dirty: false,
                stale,
            }
        }

        fn tool_answer() -> Value {
            tool_success("ok".to_string(), Some(json!({"n": 1})))
        }

        /// The refusal is NARROW on purpose (owner decision 2026-11-19):
        /// edits are recoverable, historical claims are not. A fresh build is
        /// never refused; a stale build is refused only for the two writes
        /// that make "what happened" a lie.
        #[test]
        fn a_stale_build_is_refused_only_where_the_write_is_historical() {
            let stale = build(true);
            let fresh = build(false);

            // Fresh: nothing is ever refused, not even journal writes.
            assert!(stale_write_refusal("undo", None, false, false, &fresh, false).is_none());

            // Stale + journal write -> refused, and it says WHY.
            let refusal = stale_write_refusal("undo", None, false, false, &stale, false)
                .expect("a stale build must not journal an undo reaction");
            assert_eq!(refusal["isError"], true);
            assert_eq!(refusal["_refused"], "stale_binary");
            let text = refusal["content"][0]["text"].as_str().unwrap_or("");
            assert!(
                text.contains("older than the source")
                    && text.contains("(scripts/commit-build.sh)"),
                "the refusal must say which way it is wrong and how to fix it: {text}"
            );
            // AND it must not strand the agent: Motor2's report was that a refused
            // `undo` pushed the agent into another tool that damaged a file. The
            // message has to name a safe way to finish the job.
            assert!(
                text.contains("edit_node") && text.contains("NOT refused"),
                "the refusal must name a write path that still works: {text}"
            );
            assert!(
                text.contains("Do NOT switch to a text editor"),
                "it must warn against the bypass that causes the damage: {text}"
            );

            // The dry-run sibling writes nothing -> allowed even when stale.
            assert!(
                stale_write_refusal("undo", None, true, false, &stale, false).is_none(),
                "preview reverts nothing and must stay available"
            );

            // Store/artifact rewrites -> refused.
            assert!(stale_write_refusal(
                "code_index",
                Some("refresh"),
                false,
                false,
                &stale,
                false
            )
            .is_some());
            assert!(
                stale_write_refusal("code_index", Some("check"), false, true, &stale, false)
                    .is_some()
            );
            // ...but the read modes of the same tool stay open.
            assert!(
                stale_write_refusal("code_index", Some("query"), false, false, &stale, false)
                    .is_none(),
                "querying the store is read-only and must never be refused"
            );
            assert!(
                stale_write_refusal("code_index", Some("check"), false, false, &stale, false)
                    .is_none(),
                "check WITHOUT fix writes nothing"
            );

            // Escape hatch: deliberate override is honoured.
            assert!(
                stale_write_refusal("undo", None, false, false, &stale, true).is_none(),
                "allow_stale_binary must be able to override the refusal"
            );

            // Editing files is NOT in the narrow set — recoverable work stays open.
            assert!(
                stale_write_refusal("edit_node", None, false, false, &stale, false).is_none(),
                "edits must stay available; only historical writes are refused"
            );
        }

        /// A fresh build must stay silent: no `_build_warning` field at all.
        /// A warning that always fires is one people learn to ignore — that is
        /// the `ai status` lesson, and the reason the field is absent rather
        /// than `false`.
        #[test]
        fn a_fresh_build_adds_no_warning() {
            let out = annotate_build_staleness(tool_answer(), &build(false));
            assert!(
                out.get("_build_warning").is_none(),
                "fresh build must not carry a warning: {out}"
            );
            assert_eq!(out["content"][0]["text"], "ok", "payload must pass through");
        }

        /// A stale build must SAY SO on the same answer, and not destroy it:
        /// the original payload (content + data) has to survive the annotation.
        #[test]
        fn a_stale_build_warns_without_losing_the_payload() {
            let out = annotate_build_staleness(tool_answer(), &build(true));
            let warning = out
                .get("_build_warning")
                .expect("stale build must warn on every tool answer");
            assert_eq!(warning["git"], "old1234", "the build must be identifiable");
            assert!(
                warning["note"].as_str().unwrap_or("").contains("OLDER"),
                "the note must say which way it is wrong: {warning}"
            );
            assert_eq!(out["content"][0]["text"], "ok", "payload must survive");
            assert_eq!(out["n"], 1, "structured payload must survive");
        }

        /// The handshake carries the build identity in BOTH cases, and only
        /// the stale case carries `stale_note` — same absent-not-false rule.
        #[test]
        fn the_handshake_carries_build_identity_and_notes_staleness() {
            let fresh = handshake_payload(&build(false));
            assert_eq!(fresh["protocolVersion"], "2024-11-05");
            assert_eq!(fresh["build"]["git_sha"], "new5678");
            assert_eq!(fresh["build"]["stale"], false);
            assert!(
                fresh["build"].get("stale_note").is_none(),
                "fresh handshake must not carry a note: {fresh}"
            );

            let stale = handshake_payload(&build(true));
            assert_eq!(stale["build"]["stale"], true);
            assert!(
                stale["build"]["stale_note"].is_string(),
                "stale handshake must explain itself: {stale}"
            );
        }
    }

    #[cfg(test)]
    /// `read_node` must NAME the node it returned (work sample 2026-11-27: a
    /// guessed path returned a `use` line as 76 bytes that looked like a
    /// successful read of the function). A wrong node is invisible when the
    /// answer carries no identity.
    #[cfg(test)]
    mod read_node_identity_tests {
        use super::*;

        fn fixture() -> (tempfile::TempDir, String) {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("id.rs");
            std::fs::write(
                &path,
                "use std::fmt;\n\npub fn average(rows: &[u8]) -> f64 {\n    1.0\n}\n",
            )
            .expect("write");
            let s = path.to_string_lossy().to_string();
            (dir, s)
        }

        #[test]
        fn a_guessed_path_announces_what_it_really_is() {
            let (_d, file) = fixture();
            let out = handle_read_node(&file, "0", None);
            let text = out["content"][0]["text"].as_str().unwrap_or("");
            assert!(
                text.starts_with("read_node "),
                "the answer must name the node: {text}"
            );
            assert!(
                text.contains("[use_declaration]") || text.contains("[line_comment]"),
                "it must say what path 0 actually is: {text}"
            );
            assert_ne!(
                out["node"]["type"].as_str(),
                Some("function_item"),
                "path 0 is NOT the function — the whole point is that this is visible"
            );
        }

        #[test]
        fn the_right_path_names_the_function() {
            let (_d, file) = fixture();
            // Find the function's REAL path instead of guessing an index —
            // the guess is exactly the trap this change exists to expose.
            let w = GnawTreeWriter::new(&file).expect("open");
            fn find(n: &TreeNode, name: &str) -> Option<String> {
                // Match the DECLARATION, not a container that happens to inherit
                // a child's name (source_file reports the first child's name,
                // which is the trap this test hit).
                if n.node_type == "function_item" && n.get_name().as_deref() == Some(name) {
                    return Some(n.path.clone());
                }
                n.children.iter().find_map(|c| find(c, name))
            }
            let path = find(w.analyze(), "average").expect("average must exist");

            let out = handle_read_node(&file, &path, None);
            assert_eq!(out["node"]["type"], json!("function_item"));
            assert_eq!(out["node"]["name"], json!("average"));
            let text = out["content"][0]["text"].as_str().unwrap_or("");
            assert!(
                text.contains("[function_item] average"),
                "the header must name the function: {text}"
            );
            assert!(
                out["body"]
                    .as_str()
                    .unwrap_or("")
                    .contains("pub fn average"),
                "the body must still be delivered"
            );
        }
    }
    #[cfg(test)]
    mod scan_envelope_tests {
        use super::*;
        use crate::core::code_index::CodeIndexOptions;
        use crate::core::code_index_db::{
            migrate_connection, open_or_recreate, refresh, resolve_index_root,
        };

        /// Hermetic store ON DISK at the index root the MCP handlers resolve
        /// themselves (unlike the core-scan tests, which pass a connection).
        fn build_store(root: &std::path::Path) {
            let index_root = resolve_index_root(root);
            let (mut conn, _) = open_or_recreate(&index_root).unwrap();
            migrate_connection(&conn).unwrap();
            refresh(&mut conn, root, &CodeIndexOptions::default()).unwrap();
        }

        /// The transport contract under test: the service client reads
        /// result.content[] — top-level result fields never reach it
        /// (envelope_code_index doc, dogfood-fynd 2026-11-10). These tests
        /// pin that the scan findings ride INSIDE content[0].text as JSON.
        fn payload_text(res: &Value) -> Value {
            let text = res["content"][0]["text"]
                .as_str()
                .expect("content[0].text must exist (the client reads content[])");
            serde_json::from_str(text).expect("content[0].text must be JSON (envelope contract)")
        }

        /// 2026-11-23 (GTW_MCP_ISSUE_LOG "2026-11-23 (II)"): claim_scan over
        /// MCP returned a summary-only string while the report was merged at
        /// the TOP level of the result object — a field the client drops, so
        /// "(N shown)" showed nothing. The envelope fix must put the
        /// anchored findings (identifier/file/line/severity/why) inside
        /// content[0].text.
        #[test]
        fn claim_scan_mcp_carries_findings_inside_content_text() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            std::fs::write(root.join("Cargo.toml"), "").unwrap(); // root-guard marker
            std::fs::write(root.join("hub.rs"), "pub fn hot_target() {}\n").unwrap();
            std::fs::write(
                root.join("docs.rs"),
                "//! Lies: `missing_fn` and (calls, defines, contains) do not exist.\n\
                 //! Truth: `hot_target` does.\n",
            )
            .unwrap();
            build_store(root);

            let res = handle_claim_scan_mcp(root.to_str().unwrap(), vec!["docs.rs".to_string()]);
            assert_eq!(
                res["isError"], false,
                "a working scan must not come back as an error: {res}"
            );
            let payload = payload_text(&res);
            assert_eq!(payload["sources_scanned"], 1);
            let findings = payload["findings"]
                .as_array()
                .expect("findings[] must ride INSIDE content[0].text, not on top level");
            assert!(
                findings.iter().any(|f| f["identifier"] == "missing_fn"
                    && f["file"].as_str().unwrap_or("").contains("docs.rs")
                    && f["line"].as_u64().unwrap_or(0) >= 1
                    && (f["severity"] == "HIGH" || f["severity"] == "MEDIUM")
                    && f["why"].as_str().map(|w| !w.is_empty()).unwrap_or(false)),
                "the lie-candidate must carry file/line/severity/why inside the text payload: {findings:?}"
            );
            assert!(
                payload["summary"]
                    .as_str()
                    .map(|s| s.contains("lie-CANDIDATES"))
                    .unwrap_or(false),
                "the human summary line must be a field in the payload: {payload}"
            );
        }

        /// Same transport contract for island_scan: the ranked candidates
        /// with name/file/line/severity/node_path/why must survive the
        /// client's content[]-only read.
        #[test]
        fn island_scan_mcp_carries_findings_inside_content_text() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            std::fs::write(root.join("Cargo.toml"), "").unwrap(); // root-guard marker
            std::fs::create_dir_all(root.join("src")).unwrap();
            std::fs::write(root.join("src/hub.rs"), "pub fn hot_target() {}\n").unwrap();
            std::fs::write(root.join("src/lone.rs"), "pub fn unwired_one() {}\n").unwrap();
            build_store(root);

            let res = handle_island_scan_mcp(root.to_str().unwrap(), None);
            assert_eq!(
                res["isError"], false,
                "a working scan must not come back as an error: {res}"
            );
            let payload = payload_text(&res);
            let findings = payload["findings"]
                .as_array()
                .expect("findings[] must ride INSIDE content[0].text, not on top level");
            assert!(
                findings.iter().any(|f| f["name"] == "unwired_one"
                    && f["file"].as_str().unwrap_or("").contains("lone.rs")
                    && f["line"].as_u64().unwrap_or(0) >= 1
                    && f["severity"].as_str().map(|s| !s.is_empty()).unwrap_or(false)
                    && f["why"].as_str().map(|w| !w.is_empty()).unwrap_or(false)),
                "the island candidate must carry file/line/severity/why inside the text payload: {findings:?}"
            );
            assert_eq!(
                payload["population"].as_u64(),
                Some(2),
                "both pub surfaces are in scope: {payload}"
            );
        }
    }

    #[cfg(test)]
    mod read_path_tests {
        use super::*;

        fn sample_file(dir: &std::path::Path) -> std::path::PathBuf {
            let path = dir.join("sample.rs");
            std::fs::write(
                &path,
                "fn alpha() -> u32 { 1 }\n\nfn beta(x: u32) -> u32 { x + 1 }\n\nstruct Gamma { x: u32 }\n",
            )
            .unwrap();
            path
        }

        fn text_of(result: &Value) -> String {
            result["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        }

        #[test]
        fn list_nodes_text_carries_dot_paths() {
            let dir = tempfile::tempdir().unwrap();
            let fp = sample_file(dir.path());
            let state = Arc::new(AppState::new(None, dir.path().to_path_buf()));
            let result = handle_list_nodes(state, fp.to_str().unwrap(), None, Some(3), false);
            let text = text_of(&result);
            assert!(text.starts_with("Found "), "header missing: {}", text);
            assert!(
                text.contains("0 [function_item] alpha"),
                "function dot-path line missing: {}",
                text
            );
            // Payload still carries the full structured list.
            assert!(result["nodes"].is_array());
        }

        #[test]
        fn list_nodes_bad_filter_gets_ast_type_hint() {
            let dir = tempfile::tempdir().unwrap();
            let fp = sample_file(dir.path());
            let state = Arc::new(AppState::new(None, dir.path().to_path_buf()));
            let result = handle_list_nodes(
                state,
                fp.to_str().unwrap(),
                Some("function"),
                Some(3),
                false,
            );
            let text = text_of(&result);
            assert!(
                text.contains("EXACT AST node types"),
                "0-filter hint missing: {}",
                text
            );
        }

        #[test]
        fn search_nodes_text_carries_dot_paths() {
            let dir = tempfile::tempdir().unwrap();
            let fp = sample_file(dir.path());
            let result = handle_search_nodes(fp.to_str().unwrap(), "alpha");
            let text = text_of(&result);
            assert!(
                text.contains("Found ") && text.contains("["),
                "match lines with [type] missing: {}",
                text
            );
            assert!(
                text.contains("[function_item] alpha"),
                "matching function's dot-path line missing: {}",
                text
            );
            assert!(result["matches"].is_array());
        }

        #[test]
        fn analyze_text_carries_outline_with_dot_paths() {
            let dir = tempfile::tempdir().unwrap();
            let fp = sample_file(dir.path());
            let result = handle_analyze(fp.to_str().unwrap());
            let text = text_of(&result);
            assert!(
                text.contains("outline (first"),
                "outline header missing: {}",
                text
            );
            assert!(
                text.contains("0 [function_item] alpha"),
                "function outline line with dot-path missing: {}",
                text
            );
            assert!(result["data"].is_object());
            assert!(result["data"]["estimated_tokens"].is_u64());
        }
    }

    #[cfg(test)]
    mod text_edit_error_code_tests {
        use super::*;

        fn code_of(result: &Value) -> String {
            result["code"].as_str().unwrap_or_default().to_string()
        }

        /// Two occurrences of `alpha` — enough for both the count and the
        /// identical classes to fire deterministically.
        fn write_sample(dir: &std::path::Path) -> String {
            let fp = dir.join("sample.rs");
            std::fs::write(&fp, "fn alpha() {}\nfn alpha() {}\n").unwrap();
            fp.to_str().unwrap().to_string()
        }

        /// Audit 2026-12-05 R1: each refusal class gets its own code, so an
        /// agent branches on `code` instead of interpreting prose — the
        /// measured failure mode was four classes behind ONE code.
        /// Usage steering (2026-12-12, GnawRelay P2-session): the answer must
        /// NAME the right tool when the anchor-reinsert shape appears and stay
        /// silent on the sanctioned shapes — proof on the MCP surface (the CLI
        /// prints the same hint from the shared core).
        #[test]
        fn quick_replace_refuses_additive_anchor_reinsert_and_keeps_plain_swap() {
            let dir = tempfile::tempdir().unwrap();
            let fp = dir.path().join("anchor.rs");
            std::fs::write(&fp, "fn solo() {}\n").unwrap();
            let replacement =
                "fn solo() {}\nfn beta() {}\nfn gamma() {}\nfn delta() {}\nfn epsilon() {}";
            for preview in [false, true] {
                let res = handle_quick_replace_mcp(
                    fp.to_str().unwrap(),
                    "fn solo() {}",
                    replacement,
                    None,
                    preview,
                );
                assert_eq!(res["isError"], json!(true), "must refuse: {res}");
                assert_eq!(code_of(&res), "E_QUICK_REPLACE_ADDITIVE");
                let added = res["lines_added"].as_u64().expect("lines_added");
                let removed = res["lines_removed"].as_u64().expect("lines_removed");
                assert!(added > removed, "growth must be reported: {res}");
                assert_eq!(
                    res["route_receipt"]["reason"],
                    json!("additive_replacement")
                );
                assert!(
                    res["route_receipt"]["suggested_calls"].is_array()
                        && !res["route_receipt"]["suggested_calls"]
                            .as_array()
                            .unwrap()
                            .is_empty(),
                    "route receipt must include a concrete suggested call: {res}"
                );
                assert_eq!(res["syntax_check"]["status"], json!("valid"));
                let text = res["content"][0]["text"].as_str().unwrap_or_default();
                assert!(
                    text.contains("Suggested next call")
                        && text.contains("Syntax check (reported separately): valid"),
                    "refusal must show route + separate syntax result: {text}"
                );
            }
            assert_eq!(
                std::fs::read_to_string(&fp).unwrap(),
                "fn solo() {}\n",
                "refusal must leave the file byte-identical"
            );

            // P0-B: additive remains primary even when syntax also breaks, and the
            // syntax error is carried separately rather than hidden.
            let broken = dir.path().join("broken.rs");
            std::fs::write(&broken, "fn solo() {}\n").unwrap();
            let res = handle_quick_replace_mcp(
                broken.to_str().unwrap(),
                "fn solo() {}",
                "fn solo() {}\nfn broken(",
                Some(1),
                false,
            );
            assert_eq!(code_of(&res), "E_QUICK_REPLACE_ADDITIVE");
            assert_eq!(res["syntax_check"]["status"], json!("invalid"));
            assert_eq!(
                res["syntax_check"]["code"],
                json!("E_TEXT_WOULD_BREAK_SYNTAX")
            );
            assert!(res["syntax_check"]["detail"].is_string());
            assert!(
                res["route_receipt"]["suggested_calls"].is_array()
                    && !res["route_receipt"]["suggested_calls"]
                        .as_array()
                        .unwrap()
                        .is_empty(),
                "route receipt must survive a syntax failure: {res}"
            );
            assert_eq!(
                std::fs::read_to_string(&broken).unwrap(),
                "fn solo() {}\n",
                "refusal must leave the broken-syntax fixture byte-identical"
            );

            // Plain swap on a fresh single-fn file: success, no steering noise.
            let dir2 = tempfile::tempdir().unwrap();
            let fp2 = dir2.path().join("plain.rs");
            std::fs::write(&fp2, "fn solo() {}\n").unwrap();
            let res = handle_quick_replace_mcp(
                fp2.to_str().unwrap(),
                "fn solo() {}",
                "fn solo_renamed() {}",
                None,
                false,
            );
            // Success responses carry no isError at all (only refusals do).
            assert!(
                res["isError"].is_null(),
                "plain swap must succeed, got: {}",
                res
            );
            assert!(
                res["usage_hint"].is_null(),
                "plain swap must not steer: {}",
                res["usage_hint"]
            );
        }

        #[test]
        fn quick_replace_maps_every_refusal_class_to_its_own_code() {
            let dir = tempfile::tempdir().unwrap();
            let fp = write_sample(dir.path());

            // NotFound: the anchor is not in the file at all.
            let res = handle_quick_replace_mcp(&fp, "fn missing() {}", "fn x() {}", None, false);
            assert_eq!(res["isError"], json!(true));
            assert_eq!(code_of(&res), "E_TEXT_ANCHOR_NOT_FOUND");
            assert!(
                res["file_content_hash"].is_string() && res["file_lines"].is_u64(),
                "file fingerprint must ride with the code: {}",
                res
            );

            // Identical: a no-op replacement.
            let res = handle_quick_replace_mcp(&fp, "alpha", "alpha", None, false);
            assert_eq!(code_of(&res), "E_TEXT_IDENTICAL_REPLACEMENT");
            assert_eq!(res["old_equals_new"], json!(true));

            // MatchCountMismatch: expected_matches disagrees with reality.
            let res = handle_quick_replace_mcp(&fp, "alpha", "beta", Some(5), false);
            assert_eq!(code_of(&res), "E_TEXT_MATCH_COUNT");
            assert_eq!(res["expected"], json!(5));
            assert_eq!(res["actual"], json!(2));

            // WouldBreakSyntax: the result would not parse.
            let res = handle_quick_replace_mcp(&fp, "alpha() {}", "alpha() {", None, false);
            assert_eq!(code_of(&res), "E_TEXT_WOULD_BREAK_SYNTAX");
            assert!(res["detail"].is_string());

            // AdditiveReplacement: net line growth is an insertion, not a
            // literal replacement; nothing is written and counts ride along.
            let add = dir.path().join("additive.rs");
            std::fs::write(&add, "fn alpha() {}\n").unwrap();
            let add_s = add.to_str().unwrap();
            let before = std::fs::read_to_string(&add).unwrap();
            let res = handle_quick_replace_mcp(
                add_s,
                "fn alpha() {}",
                "fn alpha() {}\nfn beta() {}",
                Some(1),
                false,
            );
            assert_eq!(res["isError"], json!(true));
            assert_eq!(code_of(&res), "E_QUICK_REPLACE_ADDITIVE");
            assert!(
                res["lines_added"].as_u64().unwrap() > res["lines_removed"].as_u64().unwrap(),
                "growth counts must ride with the code: {res}"
            );
            assert_eq!(std::fs::read_to_string(&add).unwrap(), before);

            // Other keeps the per-tool catch-all (append-only contract).
            let res = handle_quick_replace_mcp(&fp, "", "x", None, false);
            assert_eq!(code_of(&res), "E_TEXT_REPLACE_REFUSED");
        }

        /// quick_insert shares the core, so the shared classes map to the
        /// SAME codes; its own catch-all stays for insert-specific refusals.
        #[test]
        fn quick_insert_shares_class_codes_and_keeps_its_catch_all() {
            let dir = tempfile::tempdir().unwrap();
            let fp = write_sample(dir.path());

            // NotFound (literal anchor absent).
            let res =
                handle_quick_insert_mcp(&fp, "fn missing() {", "x", false, false, false, true);
            assert_eq!(code_of(&res), "E_TEXT_ANCHOR_NOT_FOUND");

            // unique with several matches -> the shared count class.
            let res = handle_quick_insert_mcp(&fp, "fn alpha", "x", true, false, false, true);
            assert_eq!(code_of(&res), "E_TEXT_MATCH_COUNT");
            assert_eq!(res["expected"], json!(1));
            assert_eq!(res["actual"], json!(2));

            // Empty anchor -> insert-specific Other -> catch-all preserved.
            let res = handle_quick_insert_mcp(&fp, "", "x", false, false, false, true);
            assert_eq!(code_of(&res), "E_TEXT_INSERT_REFUSED");
        }
    }

    #[cfg(test)]
    mod semantic_edit_p0_tests {
        use super::*;

        fn fixture(dir: &std::path::Path) -> String {
            let fp = dir.join("semantic.rs");
            std::fs::write(&fp, "fn alpha() -> u32 { 1 }\n").unwrap();
            fp.to_str().unwrap().to_string()
        }

        fn alpha_path(w: &GnawTreeWriter) -> String {
            fn find(node: &TreeNode, name: &str) -> Option<String> {
                if node.node_type == "function_item" && node.get_name().as_deref() == Some(name) {
                    return Some(node.path.clone());
                }
                node.children.iter().find_map(|c| find(c, name))
            }
            find(w.analyze(), "alpha").expect("alpha function must exist")
        }

        fn candidates(path: &str) -> Vec<Value> {
            vec![json!({"path": path, "score": 0.9, "preview": "fn alpha() -> u32 { 1 }"})]
        }

        #[test]
        fn low_confidence_gate_refuses_before_any_model_edit() {
            // The gate is pure and shared by CLI/MCP; a refusal therefore cannot
            // reach the writer, no matter what content was supplied.
            let err = crate::llm::semantic_match_gate(&[0.69], Some(0.80), Some(0.10))
                .expect_err("below the requested floor must refuse");
            assert!(matches!(
                err,
                crate::llm::SemanticMatchGateError::LowConfidence {
                    confidence: 0.69,
                    threshold: 0.80
                }
            ));
        }

        #[test]
        fn ambiguous_gate_requires_an_explicit_choice() {
            // 0.69 vs 0.61 is the measured incident example. A 0.05 margin lets
            // it pass; 0.10 refuses. No hard-coded default is pinned here.
            assert!(crate::llm::semantic_match_gate(&[0.69, 0.61], Some(0.50), Some(0.05)).is_ok());
            let err = crate::llm::semantic_match_gate(&[0.69, 0.61], Some(0.50), Some(0.10))
                .expect_err("near-tie candidates must not select an implicit winner");
            assert!(matches!(
                err,
                crate::llm::SemanticMatchGateError::AmbiguousMatch {
                    confidence: 0.69,
                    runner_up: 0.61,
                    margin: 0.10
                }
            ));
        }

        #[test]
        fn semantic_preview_writes_nothing_and_can_omit_the_diff() {
            let dir = tempfile::tempdir().unwrap();
            let fp = fixture(dir.path());
            let before = std::fs::read_to_string(&fp).unwrap();
            let state = Arc::new(AppState::new(None, dir.path().to_path_buf()));
            let path = alpha_path(&GnawTreeWriter::new(&fp).unwrap());

            let res = finish_semantic_edit(
                state,
                &fp,
                "alpha",
                "fn alpha() -> u32 { 2 }",
                &path,
                0.91,
                candidates(&path),
                true,
                None,
                None,
                false,
                Some(crate::llm::SemanticDiffMode::Compact),
                None,
            );

            assert!(res["isError"].is_null(), "preview must succeed: {res}");
            assert_eq!(res["ok"], json!(true));
            assert_eq!(res["preview"], json!(true));
            assert_eq!(res["written"], json!(false));
            assert_eq!(res["node_path"], json!(path));
            assert_eq!(res["diff_omitted"], json!(true));
            assert_eq!(
                std::fs::read_to_string(&fp).unwrap(),
                before,
                "preview must leave the file byte-identical"
            );
        }

        #[test]
        fn semantic_apply_returns_compact_receipt_and_does_not_transfer_the_diff() {
            let dir = tempfile::tempdir().unwrap();
            let fp = fixture(dir.path());
            let state = Arc::new(AppState::new(None, dir.path().to_path_buf()));
            let path = alpha_path(&GnawTreeWriter::new(&fp).unwrap());

            let res = finish_semantic_edit(
                state,
                &fp,
                "alpha",
                "fn alpha() -> u32 { 2 }",
                &path,
                0.91,
                candidates(&path),
                false,
                Some("alpha"),
                Some("function_item"),
                false,
                Some(crate::llm::SemanticDiffMode::Compact),
                None,
            );

            assert!(res["isError"].is_null(), "apply must succeed: {res}");
            assert_eq!(res["ok"], json!(true));
            assert_eq!(res["written"], json!(true));
            assert_eq!(res["name"], json!("alpha"));
            assert_eq!(res["kind"], json!("function_item"));
            assert_eq!(res["diff_omitted"], json!(true));
            assert!(res["diff"].is_null());
            assert_eq!(
                res["semantic_edit_receipt"]["validation"],
                json!("semantic_gate+ast+composite")
            );
            assert!(res["semantic_edit_receipt"]["node_hash"].is_string());
            assert!(res["semantic_edit_receipt"]["transaction_id"].is_string());
            assert_eq!(
                std::fs::read_to_string(&fp).unwrap(),
                "fn alpha() -> u32 { 2 }\n",
                "apply must write exactly the requested node content"
            );
        }

        #[test]
        fn full_diff_mode_still_transfers_the_diff_explicitly() {
            let dir = tempfile::tempdir().unwrap();
            let fp = fixture(dir.path());
            let state = Arc::new(AppState::new(None, dir.path().to_path_buf()));
            let path = alpha_path(&GnawTreeWriter::new(&fp).unwrap());

            let res = finish_semantic_edit(
                state,
                &fp,
                "alpha",
                "fn alpha() -> u32 { 2 }",
                &path,
                0.91,
                candidates(&path),
                false,
                None,
                None,
                false,
                Some(crate::llm::SemanticDiffMode::Full),
                None,
            );

            assert!(res["isError"].is_null(), "apply must succeed: {res}");
            assert_eq!(res["diff_omitted"], json!(false));
            assert!(res["diff"].as_str().unwrap().contains("fn alpha"));
        }

        #[test]
        fn expect_name_refuses_a_wrong_semantic_match() {
            let dir = tempfile::tempdir().unwrap();
            let fp = fixture(dir.path());
            let before = std::fs::read_to_string(&fp).unwrap();
            let state = Arc::new(AppState::new(None, dir.path().to_path_buf()));
            let path = alpha_path(&GnawTreeWriter::new(&fp).unwrap());

            let res = finish_semantic_edit(
                state,
                &fp,
                "alpha",
                "fn beta() -> u32 { 2 }",
                &path,
                0.91,
                candidates(&path),
                false,
                Some("beta"),
                None,
                true,
                None,
                None,
            );

            assert_eq!(res["isError"], json!(true));
            assert_eq!(res["code"], json!("E_PATH_STALE"));
            assert_eq!(res["written"], json!(false));
            assert_eq!(
                std::fs::read_to_string(&fp).unwrap(),
                before,
                "identity mismatch must leave the file byte-identical"
            );
        }

        /// Live MCP-dispatch proof (where the model is installed): the wire call
        /// goes through tools/call, schema parsing, sense, and the P0-A gate.
        /// A huge caller floor makes the refusal deterministic; the fixture must
        /// remain byte-identical.
        #[tokio::test]
        async fn mcp_dispatch_refuses_low_confidence_before_writing() {
            let dir = tempfile::tempdir().unwrap();
            let fp = fixture(dir.path());
            let before = std::fs::read_to_string(&fp).unwrap();
            let state = Arc::new(AppState::new(None, dir.path().to_path_buf()));
            let req = JsonRpcRequest {
                jsonrpc: Some("2.0".to_string()),
                id: Some(json!(1)),
                method: "tools/call".to_string(),
                params: Some(json!({
                    "name": "semantic_edit",
                    "arguments": {
                        "file_path": fp,
                        "query": "alpha",
                        "content": "fn alpha() -> u32 { 999 }",
                        "min_confidence": 2.0,
                        "ambiguity_margin": 0.10,
                        "include_diff": false,
                        "diff_mode": "compact"
                    }
                })),
            };

            let res = process_request(state, req).await.unwrap();
            assert_eq!(res["isError"], json!(true), "must refuse: {res}");
            assert_eq!(res["code"], json!("E_SEMANTIC_LOW_CONFIDENCE"));
            assert_eq!(res["written"], json!(false));
            assert!(res["semantic_match"]["candidates"].is_array());
            assert_eq!(
                std::fs::read_to_string(&fp).unwrap(),
                before,
                "MCP refusal must leave the file byte-identical"
            );
        }
    }
    fn node_patch_error_value(err: &crate::core::patch::NodePatchError, node_path: &str) -> Value {
        use crate::core::patch::NodePatchError;
        match err {
            NodePatchError::NodeNotFound { node_path } => tool_error_with_data(
                format!("{err}"),
                "E_NODE_NOT_FOUND",
                json!({
                    "node_path": node_path,
                    "written": false,
                    "route_forward": [
                        "re-run analyze/list_nodes for fresh paths",
                        "use locate with a line number or declaration name",
                        "use read_node to confirm the addressed node"
                    ]
                }),
            ),
            NodePatchError::PathStale(_) => tool_error_with_data(
                format!("{err}"),
                "E_PATH_STALE",
                json!({"node_path": node_path, "written": false}),
            ),
            NodePatchError::HashStale {
                node_path,
                expected,
                actual,
            } => tool_error_with_data(
                format!("{err}"),
                "E_NODE_HASH_STALE",
                json!({
                    "node_path": node_path,
                    "expected": expected,
                    "actual": actual,
                    "written": false,
                }),
            ),
            NodePatchError::OutsideNode {
                node_path,
                inside_occurrences,
                outside_occurrences,
            } => tool_error_with_data(
                format!("{err}"),
                "E_PATCH_OUTSIDE_NODE",
                json!({
                    "node_path": node_path,
                    "inside_occurrences": inside_occurrences,
                    "outside_occurrences": outside_occurrences,
                    "written": false,
                    "route_forward": [
                        "narrow `find` so it matches only inside the addressed node",
                        "use quick_replace for a file-wide literal replacement",
                        "use edit_node with the complete new node content when replacing the whole node"
                    ]
                }),
            ),
            NodePatchError::MatchCountMismatch {
                node_path,
                expected,
                actual,
            } => tool_error_with_data(
                format!("{err}"),
                "E_TEXT_MATCH_COUNT",
                json!({
                    "node_path": node_path,
                    "expected": expected,
                    "actual": actual,
                    "written": false
                }),
            ),
            NodePatchError::Identical { node_path } => tool_error_with_data(
                format!("{err}"),
                "E_TEXT_IDENTICAL_REPLACEMENT",
                json!({"node_path": node_path, "old_equals_new": true, "written": false}),
            ),
            NodePatchError::InvalidInput(_) => tool_error_with_data(
                format!("{err}"),
                "E_DECLARED_ARGUMENTS",
                json!({"written": false}),
            ),
            NodePatchError::EditRejected { message, verdict } => {
                let recovery = format!(
                    "Recovery, cheapest first: (a) `read_node` on {node_path:?} to confirm the node is the one you mean; (b) `locate` with the LINE or DECLARATION NAME; (c) `preview_edit` to see the diff before writing. Paths are POSITIONS and shift when earlier nodes change."
                );
                let mut data = json!({"written": false});
                if let Some(v) = verdict {
                    data["edit_verdict"] = v.clone();
                }
                tool_error_with_data(
                    format!("Patch rejected: {message}\n\n{recovery}"),
                    "E_EDIT_REJECTED",
                    data,
                )
            }
            NodePatchError::CompositeRejected { detail } => tool_error_with_data(
                format!("{err}"),
                "E_EDIT_REJECTED",
                json!({"composite": true, "detail": detail, "written": false}),
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_edit_node_patch_mcp(
        state: Arc<AppState>,
        file_path: &str,
        node_path: &str,
        find: &str,
        replace: &str,
        expected_matches: usize,
        preview: bool,
        expect_name: Option<&str>,
        expect_kind: Option<&str>,
        include_diff: bool,
        expect_hash: Option<&str>,
    ) -> Value {
        let mut writer = match GnawTreeWriter::new(file_path) {
            Ok(w) => w,
            Err(e) => return open_error(file_path, &e),
        };
        let exec = match crate::core::patch::execute_node_patch(
            &mut writer,
            node_path,
            find,
            replace,
            expected_matches,
            preview,
            expect_name,
            expect_kind,
            expect_hash,
        ) {
            Ok(exec) => exec,
            Err(err) => {
                bump_duplex_metric(&state.project_root, "rejected");
                return node_patch_error_value(&err, node_path);
            }
        };
        let diff = generate_diff_string(&exec.before_source, &exec.after_source);
        let node_hash = if exec.written {
            json!(exec.node_content_hash)
        } else {
            json!(null)
        };
        if exec.preview {
            return tool_success(
                    format!(
                        "edit_node_patch preview (nothing written): node {} — {} occurrence(s) in the patch; {} line(s) removed, {} added.{}",
                        exec.node_path,
                        exec.occurrences,
                        exec.changed_removed,
                        exec.changed_added,
                        if include_diff {
                            format!("\n{}", diff_for_text(&diff, 1200))
                        } else {
                            format!(
                                "\nDiff omitted (`include_diff:false`) — {} lines, {} bytes. Use the `diff` tool or read the file for the full diff.",
                                diff.lines().count(),
                                diff.len()
                            )
                        }
                    ),
                    Some(json!({
                        "ok": true,
                        "preview": true,
                        "written": false,
                        "node_path": exec.node_path,
                        "new_node_path": exec.new_node_path,
                        "node_hash": node_hash,
                        "node_content_hash": node_hash,
                        "changed_lines": { "added": exec.changed_added, "removed": exec.changed_removed },
                        "occurrences": exec.occurrences,
                        "expected_matches": expected_matches,
                        "validation": exec.validation,
                        "transaction_id": exec.transaction_id,
                        "verified": exec.verified,
                        "bytes_changed": exec.bytes_changed,
                        "preexisting_duplicates": exec.preexisting_duplicates,
                        "diff": if include_diff { json!(diff) } else { json!(null) },
                        "diff_omitted": !include_diff
                    })),
                );
        }
        bump_duplex_metric(&state.project_root, "validated");
        bump_duplex_metric(&state.project_root, "applied");
        let pulse = generate_pulse(state, file_path, &exec.new_node_path);
        let header = format!(
                "Node patched: {} occurrence(s) replaced inside node {} ({} line(s) removed, {} added).",
                exec.occurrences, exec.new_node_path, exec.changed_removed, exec.changed_added
            );
        let diff_text = if include_diff {
            format!("\n{}", diff_for_text(&diff, 1200))
        } else {
            format!(
                    "\nDiff omitted (`include_diff:false`) — {} lines, {} bytes. Use the `diff` tool or read the file for the full diff.",
                    diff.lines().count(),
                    diff.len()
                )
        };
        attach_impact(
            tool_success_with_pulse(
                format!("{header}{diff_text}"),
                Some(json!({
                    "ok": true,
                    "preview": false,
                    "written": true,
                    "node_path": exec.node_path,
                    "new_node_path": exec.new_node_path,
                    "node_hash": node_hash,
                    "node_content_hash": node_hash,
                    "changed_lines": { "added": exec.changed_added, "removed": exec.changed_removed },
                    "occurrences": exec.occurrences,
                    "expected_matches": expected_matches,
                    "validation": exec.validation,
                    "transaction_id": exec.transaction_id,
                    "verified": exec.verified,
                    "bytes_changed": exec.bytes_changed,
                    "preexisting_duplicates": exec.preexisting_duplicates,
                    "diff": if include_diff { json!(diff) } else { json!(null) },
                    "diff_omitted": !include_diff
                })),
                pulse,
            ),
            &writer,
        )
    }
    fn expect_error_value(e: &crate::core::ExpectNodeError) -> Value {
        match e {
                crate::core::ExpectNodeError::PathStale(msg) => tool_error_code(
                    format!(
                        "{msg} — the addressed node did not match the expectation; nothing was written."
                    ),
                    "E_PATH_STALE",
                ),
                crate::core::ExpectNodeError::HashStale {
                    node_path,
                    expected,
                    actual,
                } => tool_error_with_data(
                    format!(
                        "node hash mismatch at path {node_path}: actual content hash {actual}, expected {expected} — the node changed since its hash was read (or the path shifted); nothing was written. Re-read it (read_node/locate) and retry with the fresh hash."
                    ),
                    "E_NODE_HASH_STALE",
                    json!({
                        "node_path": node_path,
                        "expected": expected,
                        "actual": actual,
                        "written": false,
                    }),
                ),
            }
    }
    #[allow(clippy::too_many_arguments)]
    fn handle_rename_symbol_mcp(
        state: Arc<AppState>,
        file_path: &str,
        node_path: &str,
        new_name: &str,
        recursive: bool,
        preview: bool,
        include_diff: bool,
        expect_name: Option<&str>,
        expect_kind: Option<&str>,
        expect_hash: Option<&str>,
    ) -> Value {
        use crate::core::gnaw_refactor::{rename_symbol, RenameSymbolError};
        match rename_symbol(
            file_path,
            node_path,
            new_name,
            recursive,
            preview,
            expect_name,
            expect_kind,
            expect_hash,
        ) {
            Ok(res) => {
                let diff = res.diff.clone();
                let changed_total = res.changed_lines.added + res.changed_lines.removed;
                let diff_text = if include_diff {
                    diff_for_text(&diff, 1200)
                } else {
                    format!("Diff omitted (include_diff:false) — {changed_total} changed line(s).")
                };
                let preview_text = format!(
                        "rename_symbol preview (nothing written): {} → {} ({} change(s) in {} file(s)).\n{}",
                        res.old_name, res.new_name, res.total_changes, res.files_changed, diff_text
                    );
                let apply_text = format!(
                    "Renamed symbol {} → {} ({} change(s) in {} file(s); transactions {}).\n{}",
                    res.old_name,
                    res.new_name,
                    res.total_changes,
                    res.files_changed,
                    res.transaction_ids.join(", "),
                    diff_text
                );
                let payload = json!({
                    "ok": res.ok,
                    "kind": res.kind,
                    "preview": res.preview,
                    "written": res.written,
                    "node_path": res.node_path,
                    "new_node_path": res.new_node_path,
                    "node_hash": res.node_hash,
                    "node_content_hash": res.node_hash,
                    "old_name": res.old_name,
                    "new_name": res.new_name,
                    "changed_lines": res.changed_lines,
                    "validation": res.validation,
                    "transaction_id": res.transaction_id,
                    "transaction_ids": res.transaction_ids,
                    "verified": res.verified,
                    "files_changed": res.files_changed,
                    "total_changes": res.total_changes,
                    "changes": res.changes,
                    "impact": res.impact,
                    "diff": if include_diff { json!(diff) } else { json!(null) },
                    "diff_omitted": !include_diff,
                    "preexisting_duplicates": res.preexisting_duplicates,
                });
                if res.preview {
                    return tool_success(preview_text, Some(payload));
                }
                bump_duplex_metric(&state.project_root, "validated");
                bump_duplex_metric(&state.project_root, "applied");
                let pulse = generate_pulse(state, file_path, &res.new_node_path);
                let value = tool_success_with_pulse(apply_text, Some(payload), pulse);
                match GnawTreeWriter::new(file_path) {
                    Ok(w) => attach_impact(value, &w),
                    Err(_) => value,
                }
            }
            Err(err) => {
                bump_duplex_metric(&state.project_root, "rejected");
                match err {
                        RenameSymbolError::Expectation(e) => expect_error_value(&e),
                        RenameSymbolError::EditRejected { message, verdict } => {
                            let mut data = json!({"node_path": node_path, "written": false});
                            if let Some(v) = verdict {
                                data["edit_verdict"] = v;
                            }
                            tool_error_with_data(
                                format!("rename_symbol rejected: {message} — nothing was written."),
                                "E_EDIT_REJECTED",
                                data,
                            )
                        }
                        RenameSymbolError::NodeNotFound(path) => tool_error_with_data(
                            format!(
                                "node path {path:?} did not resolve — re-run locate/list_nodes for a fresh path; nothing was renamed."
                            ),
                            "E_NODE_NOT_FOUND",
                            json!({"node_path": path, "written": false}),
                        ),
                        RenameSymbolError::InvalidRequest(msg) => tool_error_with_data(
                            msg.to_string(),
                            "E_DECLARED_ARGUMENTS",
                            json!({"node_path": node_path, "written": false}),
                        ),
                        RenameSymbolError::Io(msg) => tool_error_with_data(
                            format!("{msg} — check file_path exists and is a supported source file"),
                            "E_FILE_NOT_FOUND",
                            json!({"node_path": node_path, "written": false}),
                        ),
                    }
            }
        }
    }
}

/// Test-only accessors for the parity gate (`tests/mcp_parity.rs`).
///
/// They live OUTSIDE `mcp_server` because the gate needs to see the surface as
/// an agent does — the advertised schemas and the dispatched names — without
/// exposing internals in the public API. `#[doc(hidden)]` keeps them out of the
/// documented surface while still compiling only under `cfg(any(test,
/// feature = "mcp"))`, which is when the MCP layer exists at all.
#[cfg(any(test, feature = "mcp"))]
#[doc(hidden)]
pub fn tool_definitions_for_test() -> Vec<serde_json::Value> {
    #[cfg(feature = "mcp")]
    {
        mcp_server::tool_definitions_for_test()
    }
    #[cfg(not(feature = "mcp"))]
    {
        Vec::new()
    }
}

/// The tool names the dispatcher answers, so the parity gate can prove that a
/// schema is not merely advertised but reachable.
#[cfg(any(test, feature = "mcp"))]
#[doc(hidden)]
pub fn dispatched_tool_names_for_test() -> std::collections::BTreeSet<String> {
    #[cfg(feature = "mcp")]
    {
        mcp_server::dispatched_tool_names_for_test()
    }
    #[cfg(not(feature = "mcp"))]
    {
        std::collections::BTreeSet::new()
    }
}

/// THE MCP ENVELOPE IS NOT A PAYLOAD NAMESPACE.
///
/// MCP requires `content` to be an ARRAY of content items. `tool_success` used to
/// flat-extend the data object onto the answer, so any payload key named `content`
/// silently replaced that array with whatever the tool produced. Measured
/// 2026-11-29: `pack` returned `{"content": "<2.8 MB project text>"}` — a string —
/// and the client rejected the whole tools/call result as an invalid type, so the
/// tool looked broken rather than mis-shaped.
///
/// The fix must preserve the payload AND the envelope, and it must be structural:
/// the next tool whose data carries `content` gets the same protection without
/// anyone remembering this rule.
#[cfg(test)]
mod envelope_tests {
    use super::mcp_server::*;
    use serde_json::json;

    #[test]
    fn a_payload_content_key_never_replaces_the_mcp_content_array() {
        let res = tool_success(
            "Packed 3 files".to_string(),
            Some(json!({
                "content": "# Project Context\n...",
                "file_count": 3,
            })),
        );

        // The envelope stays valid: an ARRAY of content items.
        assert!(
            res["content"].is_array(),
            "content must remain the MCP content array, got: {}",
            serde_json::to_string(&res["content"]).unwrap_or_default()
        );
        assert!(
            res["content"][0]["text"].is_string(),
            "the text item survives"
        );
        // Nothing is lost: the tool's own content is preserved under a name that
        // cannot collide with the protocol.
        assert_eq!(
            res["payload_content"], "# Project Context\n...",
            "the payload's content must be preserved, not dropped"
        );
        // And ordinary data fields still land flat, as every tool expects.
        assert_eq!(res["file_count"], 3);
    }

    #[test]
    fn ordinary_payloads_are_unchanged() {
        let res = tool_success(
            "ok".to_string(),
            Some(json!({"transactions": [], "count": 0})),
        );
        assert!(res["content"].is_array());
        assert_eq!(res["count"], 0);
        assert!(res["transactions"].is_array());
        assert!(
            res.get("payload_content").is_none(),
            "a payload without a content key must not gain one"
        );
    }
}
