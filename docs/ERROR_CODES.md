# GTW MCP error codes

Stable machine codes on `tool_error` responses (Motor2 plan #25).
Response shape: `{content: [{type: "text", text: <human guidance>}],
isError: true, code: <one of below>}`.

**Contract:** integrations aggregate on `code`; humans read the text.
Codes are append-only — never renamed or removed silently (the
`integration_error_strings_carry_guidance` test keeps docs and code in
sync: every `tool_error_code(..., "CODE")` must appear here).

| Code | Meaning | Typical next step |
|---|---|---|
| `E_FILE_NOT_FOUND` | File missing/unreadable at the given path | verify path (`explore`, `search_nodes`), retry |
| `E_STRICT_PARSE` | Editor refused to open the file: the EXISTING content has syntax errors | read paths (`analyze`/`get_skeleton`/`read_node`) still answer partially with the position — fix the file before editing |
| `E_NODE_NOT_FOUND` | node_path/source/target stale or not a parent | re-run `analyze`/`list_nodes` for fresh paths |
| `E_MOVE_WOULD_DUPLICATE` | `move_node` refused: the addressed "node" carries the whole file (path points at the root, not a child), or the write grew the file far beyond the node's size — the duplication bug of 2026-11-27 would otherwise repeat | re-run `list_nodes`/`get_skeleton` and use a CHILD node path; if the size guard fired, restore with `undo` and report |
| `E_EDIT_REJECTED` | Validation/guardian rejected the write (syntax or error-severity rule) | fix the message's details, `preview_edit` first |
| `E_TEXT_REPLACE_REFUSED` | `quick_replace` catch-all refusal (I/O failure, empty search text, transaction problem) — nothing written. The four common refusal classes have their own codes below (audit 2026-12-05 R1) | read the message; for the class codes below, follow that row's next step |
| `E_TEXT_INSERT_REFUSED` | `quick_insert` catch-all refusal (empty anchor/content, invalid anchor regex, universal-match guard, I/O) — nothing written. The shared refusal classes (anchor absent, count) carry the codes below | read the message; lengthen the anchor or use `literal: true` for plain-text anchors |
| `E_TEXT_ANCHOR_NOT_FOUND` | `quick_replace`/`quick_insert`: the search text / anchor occurs 0 times — the file changed since the caller read it (fmt, another agent) — nothing written | re-read (`read_node`/`search_nodes`) and retry with FRESH text; `file_content_hash` + `file_lines` ride in the result. Never substitute a "closest" match |
| `E_TEXT_IDENTICAL_REPLACEMENT` | `quick_replace`/`edit_node_patch`: old_string equals new_string (or the patch leaves the node unchanged) — 0 bytes would change, nothing written (a no-op refusal, not a failed match) | give a replacement that actually differs; stop probing the same anchor |
| `E_TEXT_MATCH_COUNT` | `quick_replace` (`expected_matches` disagreed), `quick_insert` (`unique` found several), or `edit_node_patch` (`find` occurrences inside the addressed node disagreed with `expected_matches`): the anchor occurs a different number of times than asserted — nothing written; `expected`/`actual` ride in the result | re-read; the anchor is not what you think it is — lengthen it or correct the count |
| `E_TEXT_WOULD_BREAK_SYNTAX` | the replacement/insertion would leave the file unparseable — nothing written; `detail` rides in the result. A multi-step change whose INTERMEDIATE state is invalid is exactly what `batch` exists for | restructure the steps so each intermediate parses, or put them in one `batch` spec (BATCH_USAGE.md) |
| `E_QUICK_REPLACE_ADDITIVE` | `quick_replace` (and batch `replace_text`): the replacement adds more lines than it removes — that is an insertion/expansion, not a literal replacement; additive is checked first, refused on apply AND preview, nothing written; `lines_added`/`lines_removed`, `route_receipt` (enclosing node + concrete suggested call), and a separate `syntax_check` (`valid` or `invalid` with syntax detail) ride in the result | follow `route_receipt.suggested_calls` (`insert_node`, `semantic_insert`, or `quick_insert` only for a literal unique line anchor); use `edit_node` for a named node or `batch` for multi-step changes; inspect `syntax_check` separately when invalid |
| `E_SEMANTIC_LOW_CONFIDENCE` | `semantic_edit`: the caller supplied `min_confidence`, and the best match was below it — nothing written; confidence, threshold, and candidates ride in the result | inspect candidates, narrow `scope`, use `locate` for an exact declaration name, or use `edit_node` with a known path |
| `E_SEMANTIC_AMBIGUOUS_MATCH` | `semantic_edit`: the caller supplied `ambiguity_margin`, and top1-top2 was within it — no implicit winner is chosen; confidence, margin, runner-up, and candidates ride in the result | pick one candidate explicitly, narrow `scope`, use `locate` by exact name, or use `edit_node` with a known path |
| `E_PATCH_OUTSIDE_NODE` | `edit_node_patch`: `find` occurs outside (or straddles the boundary of) the addressed node's text — a node-scoped patch never touches text outside the node; nothing written; `node_path`, `inside_occurrences` and `outside_occurrences` ride in the result | narrow `find` so it matches only inside the addressed node, or use `quick_replace` for a file-wide literal replacement; `read_node` confirms the node's text |
| `E_PATH_STALE` | B1: expect_name/expect_kind mismatched the node at the addressed path — nothing written | re-run `search_nodes` for a fresh path, retry with corrected `expect_*` |
| `E_POSITION_UNREACHABLE` | `insert_node`'s `position` addresses a slot past the last reachable one — nothing written. Positions are 0 = prepend, 1 = append, 2 = after the last ui_property, N >= 3 = before child N-3, so the two highest slots are deliberately NOT reachable: `children.len()+1` is the documented APPEND encoding for the Motor2 bridge, and this tool will not reinterpret one integer as two meanings | use `position: 1` to append, or name the child to insert before |
| `E_VALIDATION` | Proposed code failed syntax validation (model proposal) | adjust request and retry (`edit --ask` style flows) |
| `E_SEMANTIC_NO_MATCH` | semantic_edit/insert found nothing above the relevance floor | different anchor phrase, or `insert_node` with a `parent_path` from `list_nodes` |
| `E_SCOPE_NOT_FOUND` | `semantic_edit`'s `scope` does not resolve to a node path or declaration name in the file — nothing searched, nothing written | get a real path from `locate`/`list_nodes`, or drop `scope` deliberately (the answer refuses to fall back to a whole-file search, since that is the ambiguity `scope` exists to remove) |
| `E_SEMANTIC_NO_MATCH_IN_SCOPE` | The scope resolved, but no node INSIDE it scored; candidates matched elsewhere in the file | widen/remove the scope, or rephrase — the count of out-of-scope candidates is in the message |
| `E_SEMANTIC_SEARCH_FAILED` | The semantic search itself errored (model runtime/index), not "no match": `sense` degrades to lexical search instead of erroring, but `semantic_insert`'s anchor lookup has no fallback and returns this — nothing proposed, nothing written | `gnawtreewriter ai status` checks the model; on repeat fall back to `locate`/`list_nodes` + `insert_node` and log it in GTW_MCP_ISSUE_LOG.md |
| `E_NOT_FOUND` | `locate` could not resolve the given line/position/name (named absence, never a fallback to the file root) | `line` past EOF is reported with the real line count; an unknown `name` needs `get_skeleton`/`list_nodes` to see the names that exist |
| `E_DECLARED_ARGUMENTS` | The request was internally contradictory or incomplete (e.g. `locate` given BOTH `line` and `name`, or neither; `edit_node_patch` with an empty `find`, `expected_matches: 0`, or a non-integer `expected_matches`) — nothing attempted | pick one shape; the message names the two valid forms |
| `E_MODEL_UNAVAILABLE` | Local model missing/disabled (feature gate or `ai setup` needed) | `gnawtreewriter ai setup`, rebuild with `modernbert` feature |
| `E_RULE_REJECTED` | Rule/fix template failed validation (nothing written) | fix pattern/`$NAME` bindings; `rules list` for ids |
| `E_BATCH_ROLLED_BACK` | Batch transaction failed and was fully reverted | fix operations in the spec; `preview: true` first |
| `E_BATCH_AMBIGUOUS_INPUT` | `batch` was given BOTH `file` and `operations` — the selectors are mutually exclusive; nothing written | supply exactly one of `file` or `operations` and retry |
| `E_BATCH_MISSING_INPUT` | `batch` was given neither selector, or a null/empty/wrong-type selector (no arguments, empty `file`, `file: null`, non-string `file`, `operations: null`, non-array `operations`, `operations: []`, empty stdin/`--operations ""`); nothing written | supply a non-empty `file` path or a non-empty `operations` array |
| `E_BATCH_LIMIT_EXCEEDED` | `batch` input exceeded the hard caps: 200 operations or 1 MiB serialized payload; nothing written; `limits` (`max_operations`, `max_payload_bytes`) rides in the result | split the batch into chunks under the caps |
| `E_BATCH_INVALID_INPUT` | `batch` input had malformed JSON, an invalid operation object, or an unreadable file path; nothing written | fix the JSON/operation shape or path; `BATCH_USAGE.md` has examples |

Lines in this file are the registry: `tests/mcp_integration.rs` parses
`tool_error_code` call sites and asserts each code appears above.
