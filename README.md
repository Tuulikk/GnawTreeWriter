# GnawTreeWriter

**AI-native tree-based code editor** - Edit code files based on AST structure levels with surgical precision, avoiding the common pitfalls of LLM-generated code.


## 🚀 Version 0.30.0: `brief`, Effect Classification, and Tool Boundaries

- **`brief`**: one-call repo overview from the project-local `code_index.db` — languages, modules, graph-ranked key symbols, entry points, candidate endpoints, stats, `query_status`/`index_stale`, and executable next-step hints. Read-only; it never creates the store and contains no line-based slice/patch.
- **Effect classification**: `commands` and `commands --json` expose `effect`, `effects`, `modes`, `group`, `default_effect` and derived `write`. Pure info commands are separated from generators, knowledge writes, code/state writes, admin and mixed commands.
- **Clear tool boundary**: GTW owns repo-local AST/code intelligence and AST-safe edits. Live app/API/runtime tracing belongs to Gnawdriver; Gnawdriver should consume GTW read-only surfaces rather than duplicate the code graph.
- Full details: `CHANGELOG.md`, `RELEASE_NOTES_v0.30.0.md`, `docs/GTW_REFERENCE.md` and `docs/GTW_TOOL_ERGONOMICS_REV3_2026-12-23.md`.

```bash
gnawtreewriter brief . --json
gnawtreewriter commands --json
```

## 🚀 Version 0.29.0: Tool Ergonomics — Safety Gates, Node-Scoped Patches, and Unified Receipts

- **`semantic_edit` safety gate**: opt-in `min_confidence` / `ambiguity_margin` gates refuse ambiguous or low-confidence matches before writing (`E_SEMANTIC_LOW_CONFIDENCE`, `E_SEMANTIC_AMBIGUOUS_MATCH`); `preview` writes nothing and the compact receipt carries path, node hash, changed lines, validation and transaction id.
- **`quick_replace` additive refusal**: a replacement that adds more lines than it removes is refused with `E_QUICK_REPLACE_ADDITIVE` (apply and preview) plus a `route_receipt` naming the right tool; syntax is still diagnosed separately in `syntax_check`.
- **Inline `batch`**: supply `operations` inline instead of a spec file (CLI `--operations` / MCP `operations`); exactly one of `file` or `operations`, 200-operation and 1 MiB caps, atomic validation, preview writes nothing, and compact per-operation receipts.
- **`edit_node_patch`**: literal `find`/`replace` scoped to one AST node — occurrences outside or straddling the node refuse with `E_PATCH_OUTSIDE_NODE`; `expected_matches` defaults to 1; same write path and receipt family as `edit_node`.
- **Stable node handles**: `locate`, `read_node` and `get_skeleton` return a content-derived `node_hash`; write tools accept `expect_hash` and refuse stale paths with `E_NODE_HASH_STALE`; delete/move receipts match the edit receipt family.
- **P2 additions**: `semantic_insert` anchor kinds (`inside_start`, `inside_end`, `before_statement`, `after_statement` + legacy aliases), `rename_symbol` (AST identifier refactor with preview and impact list), structured `get_skeleton` JSON (`--json`), and unified receipt fields across all edit tools — CLI and MCP at 1:1 parity.
- Full details: `CHANGELOG.md`, `RELEASE_NOTES_v0.29.0.md`, `docs/GTW_TOOL_ERGONOMICS_REV3_2026-12-23.md`, `docs/ERROR_CODES.md`.

```bash
gnawtreewriter semantic-edit src/app.rs --query "the backup init" --content "fn init_backup() {}" --preview
gnawtreewriter edit-node-patch src/app.rs 1.2 "old" "new" --expected-matches 1
gnawtreewriter rename-symbol src/app.rs 1.2 new_name --preview
gnawtreewriter skeleton src/app.rs --json --focus main --max-nodes 50
gnawtreewriter batch --operations '[{"type":"replace_text","file":"a.rs","old_string":"x","new_string":"y"}]' --preview
```

## 🚀 Version 0.25.1: parser correctness, graph queries, and CLI hygiene

- **Four new grammars** — PowerShell, CMake, Makefile, Ruby — and four
  parsers moved to tree-sitter (markdown, css, yaml, toml): a heading
  no longer loses its `#`, and css/yaml/toml can be edited node by node.
- **Graph queries (P2)**: `code-index --cycles | --impact | --why` and MCP
  `code_index kind=cycles|impact` — with a `meta` envelope (`index_stale`) so a
  graph answer can be trusted or falsified.
- **Six CLI holes closed**: exit codes (`--version`/`--help` 1 → 0), `analyze`
  non-zero with zero parsed files, the `insert` panic, duplicate flags,
  `--expect-name` refusing a stale path instead of writing the wrong node.
- **`code-index --db` writes `code-index.md`** instead of ~2,300 lines of
  markdown to the terminal (`--stdout` keeps the old behavior).

### 0.24.0 — Code-Index Coverage & Extractor v2

- **`code-index --coverage`** (CLI) and **`code_index mode=coverage`** (MCP):
  graph quality from the store — resolution rate per relation type, D7 source
  classes (matched / synthetic_callsite / function_scope_unmatched / file_scope /
  other), target classes (resolved / unresolved_macro / qualified / plain)
  and a symbols summary. Read-only, JSON, never opens a store.
- **Extractor v2**: method calls (`obj.method()`), scoped-path calls
  (`super::`/`crate::`) and macros (bang suffix) now land as relations;
  `implements` only matches `kind=trait` (wrong-target resolutions removed —
  resolved edges on the GTW repo 890 → 3,848).
- **`E_DUPLICATE_ATTRIBUTE` guard**: replacement content that re-includes the
  attribute above the target node is rejected loudly (the double-`#[test]` trap).
- **Help manifest synced**: `gnawtreewriter commands` now lists all 54.

## 🚀 Version 0.23.x: Edit Reliability & Capability Ladder

This release hardens the edit/search reliability that agent sessions depend on (Motor2 rapport B1–B5, all five bugs handled):

- **B1 path freshness**: `edit_node` takes `expect_name` / `expect_kind` — a stale positional path (invalidated by prior structural edits) rejects with `E_PATH_STALE` instead of writing the wrong node. The success response carries `new_node_path` + `node_content_hash` for the next edit.
- **B2 partial-replacement guard**: an edit that would leave the OLD node's content below the new one (duplicate definitions downstream) is rejected loudly — nothing written.
- **B4 search alternation**: `search_nodes` pattern `"alpha|beta"` is OR — results merge deduped with `matched_pattern` naming the hit; empty alternations error loudly instead of silent 0 hits.
- **B3 skeleton outline**: `skeleton` / `get_skeleton` default to named structure only (comments/uses/attributes collapse into a count); `--raw` / `named_only: false` keeps the old dump.
- **Capability ladder**: `doctor` reports it (`baseline` → `structure` → `semantic`); sense/search_semantic responses carry `level` — tools degrade and name what answered.
- **T4**: NO-OP edits are `Ok(changed: false)` — no longer an error.

```bash
# Search with alternation (OR) — merged results name the matching pattern
gnawtreewriter search src/lib.rs "parse_config|load_settings"

# Guard a replayed path against staleness (MCP)
edit_node { file_path, node_path, content, expect_name: "alpha" }

# Outline skeleton on a big file (named structure, noise collapsed)
gnawtreewriter skeleton src/mcp/mod.rs --depth 1
```

---

## 🚀 Version 0.21.x/0.22.x: Code-Index Store, Knowledge Graph & Self-Running Bits

The project structure index grew into a full **structure layer** (capability ladder: baseline → structure → semantic — tools degrade and name the level that answered; `doctor` reports it).

**The store**: `.gnawtreewriter_ai/code_index.db` (SQLite, gitignored) holds items, entities, relations and symbols — refreshed incrementally (only changed files re-parse), rendered to the committed `code-index.md`. Canonical entity IDs (`gtw:{path}:{type}:{name}`, qualified methods `Foo::new`), honest relation targets (`to_name` always, `to_id` when uniquely resolved), unresolved targets aggregated as symbols. The knowledge graph (impact analysis, blueprint, doctor resolution stats) reads the store — graph JSON is no longer written.

**The gate**: `--check` verifies the committed `code-index.md` against a fresh render via a body content-hash (fast tier: header vs body; full tier: re-render compare) — DB-free, non-zero exit on mismatch, `--fix` rewrites.

**What the graph can and cannot answer** (measured 2026-11-11: 187 files, 23 588 relations): name-based resolution resolves **10,2 % of `calls`** (2 166 / 21 304), 12,2 % of `uses` and ~9,7 % of `imports`. That ceiling is not a resolver bug — the dominant unresolved class is *plain names* (17 131: `self.parse()`, `x.iter()`), and resolving those requires the receiver's **type**, i.e. type inference (LSP-grade, on the roadmap; see "Symbol resolution toward LSP-grade"). So: trust `impl`/`trait`/`struct`-member edges and file-level imports; treat a `calls`-based **impact** result as a *lower bound*, not a complete answer set. `code-index --coverage` prints these numbers for any repo, and `resolution_rate` is resolved/extracted — never recall.

**Self-running**: edits mark the store stale (`doctor` shows the queue); `--install-hook` adds a post-commit refresh (per clone, explicit, never auto-stages).

```bash
# Incremental store refresh + markdown projection
gnawtreewriter code-index . --db -o code-index.md

# Verify the committed artifact (CI-friendly), rewrite when stale
gnawtreewriter code-index . --check
gnawtreewriter code-index . --check --fix

# Post-commit freshness (explicit install, per clone; never stages)
gnawtreewriter code-index . --install-hook

# Store health: capability level, file count, staleness queue
gnawtreewriter doctor
```

**MCP tool `code_index`** — one surface for the layer: `mode: refresh | query | check | coverage`, query payloads `kind: items | relations | symbols` (filtered by `path_prefix`). Relations carry `to_name` + resolved `to_id`; `node_path` chains into `read_node`/`edit_node` (valid at the indexed hash — re-validate the name first). Coverage returns graph-quality metrics (resolution rate per relation type, D7 source-identity classes, unresolved target classes) — read-only.

Design + decisions: `docs/CODE_INDEX_SQLITE_DESIGN.md` (review 2026-11-02, Phases 1–4 complete). Queries also work without GTW: `sqlite3 "file:.gnawtreewriter_ai/code_index.db?mode=ro"`.

---

## 🚀 Version 0.9.7: Rules Engine & LLM Augmentation

**New rules engine** with semgrep-inspired AST pattern matching, expanding `lint` from a syntax checker to a real code quality tool. Rules boost the local LLM's edit capability by injecting code-pattern expertise into prompts — without changing the model.

**70 builtin rules** across 7 languages (10 per language: rust, python, javascript, typescript, go, java, c), written as original anti-pattern formulations. Agents can write rules too (`rules add`, MCP `add_rule`).

**Duplex Loop 2.0**: after every edit, builtin rules check the new code. Error-severity findings block the edit (unless `--force`); warnings are printed. From "does it parse?" to "is it good code?"

```bash
# Real lint (not just parse-check)
gnawtreewriter lint src/ --recursive --severity error
gnawtreewriter lint src/ --discover            # model proposes project rules

# LLM-proposed edits validated against rules
gnawtreewriter edit src/main.rs --ask "fix the self-assignment bug" --force
gnawtreewriter edit src/main.rs --ask "replace every unwrap with expect" --all
```

**MCP tools added**: `explain`, `summarize`, `investigate`, `add_rule`, `lint`, `doctor`, `history`, `stats`, `index_project` — all available to AI agents.

**Roadmap**: Phase 8 (Local LLM) + Rules Engine steps 1–5 all marked complete. Spec at `docs/RULES_ENGINE_SPEC.md`.

---

## 🚀 Version 0.9.6: Explore, Parallel Performance, Smarter Packs

The AI-facing tooling gets a major upgrade in this release — faster, more explorable, and more flexible:

- **`explore` command**: Map-like navigation with zoom levels. `overview (0)` → project tree with token counts, `directory (1)` → per-file summaries, `file (2)` → structural signatures, `full (3)` → complete source. Drill through a codebase like a map, not a file dump.
- **Parallel processing (rayon)**: The heavy AST workflows now run across all CPU cores:
  - `pack --compress` is **50% faster** (676ms → 335ms)
  - `explore --level 1` is **59% faster** (318ms → 130ms)
  - `index_entities` batch is **40% faster** on 20 files (177ms → 107ms)
  - `index_relations` batch is **52% faster** on 20 files (84ms → 40ms)
  - Output order is preserved — results stay byte-identical to the sequential versions.
- **`pack --compress-threshold N`**: Compress only files larger than N tokens. Small files stay readable, big files get the ⋮---- treatment. Useful for huge repos where compression of small files costs more than it saves.
- **Session-level parse cache**: Files parsed once are reused across tool calls in the same session — no redundant AST parses when multiple tools touch the same file.

## 🚀 Version 0.9.5: Move, MacroDispatcher, Candle 0.9

This release brings three major improvements:

- **`move` command**: Atomically delete a node and reinsert it at a new location. Works cross-file. `gnawtreewriter move <src_file> <src_path> [tgt_file] <tgt_path>`. MCP: `move_node`.
- **MacroDispatcher**: Parses `json!()` macro bodies with a JSON parser, injecting 2600+ virtual AST nodes. Lays foundation for other macro-aware parsing (SQL, TOML, etc.).
- **Candle 0.9.2**: Fixes ModernBERT rope dimension mismatch. `sense`, `semantic_edit`, `semantic_insert` now work reliably.

## 🚀 Version 0.9.1: The Surgical Update

We've just released v0.9.1, a major refinement that brings **surgical inline precision** to your editing workflow. This update bridges the gap between high-level structural editing and the need for microscopic changes within a single line.

### 🎯 Surgical Inline Editing
No more replacing entire lines just to change one variable! GnawTreeWriter v0.9.1 introduces column-aware editing (starting with Rust), allowing you to:
- **Edit a single parameter** in a dense function call without disturbing surrounding code.
- **Rename a variable** while preserving trailing comments on the same line.
- **Update types or values** with character-level accuracy within the AST.

### 💡 Pedagogical Validation
The **Duplex Loop** is now more than just a gatekeeper; it's a teacher. If an edit fails syntax validation, you get **language-specific tips** to help you or your agent fix the issue:
- **Rust**: Detects missing semicolons `;` or unbalanced braces `{}`.
- **QML**: Ensures properties have colons `:` and objects are correctly closed.
- **Python**: Checks indentation and colon placement.

---

## 🧠 GnawSense: AI-Powered Navigation & Action
Powered by a **retrieval-tuned embedding model (BGE base v1.5)**, GnawSense transforms GnawTreeWriter from a precision editor into a **semantically-aware cognitive infrastructure**. Search quality is tracked by a recall@k harness (`ai recall-eval`): recall@5 went from 0% (raw MLM features) to ~54% after the model switch. The index lives in a single SQLite file (`.gnawtreewriter_ai/index/embeddings.db`) — atomic per-file upserts, automatic migration from the old JSON shards.

- **Semantic Search (`sense`)**: Search for logic by description (e.g., "how is backup handled?"). Includes *Satelite View* for project-wide discovery and *Zoom View* for file-specific focus.
- **Semantic Insertion (`sense-insert`)**: Insert code near a landmark without knowing its path. Just describe the anchor point (e.g., "after the login function") and let GnawSense find the correct AST position.
- **MCP Native**: All GnawSense features are exposed via the MCP server, enabling AI agents to navigate and edit your project autonomously and safely.

### 🏗️ Structural Scaffolding
Stop starting with empty files. Use the `scaffold` command to create new files with a predefined AST structure.
```bash
# Create a new Rust module with a struct and start function
gnawtreewriter scaffold src/network.rs --schema "rust:mod(name:server, struct:Config, fn:start)"
```
This ensures your files are syntactically correct from the very first byte.

### 🔒 File access over HTTP (`mcp serve`)

The MCP server can run over stdio (the normal case) or HTTP (`mcp serve --addr ...`).
The two differ in who can reach it, and the file-access rule follows that difference:

| Surface | Who can call it | What `file_path` may name |
|---|---|---|
| **stdio** | the client's own process | anything the process can read — the caller already has that authority directly |
| **HTTP** (`serve`) | possibly someone else | a file inside the server's project root, or inside **another real project** (a directory with a project marker such as `.git`/`Cargo.toml`) |

Over HTTP, `$HOME`, `/`, folders that merely *contain* several projects, and directories
with no project marker at all are refused — because an unrestricted `file_path` there
stops being "the file I meant" and becomes an oracle: `search_nodes {pattern: "secret"}`
can extract a secret character by character without knowing the filename.

**Scope is not entitlement.** The rule above decides *which trees* a call may touch. A
project marker identifies a project; it does not prove the calling client is entitled to
it — two repos on one machine are both identifiable and may have different owners. Who is
calling is answered by the bearer token, separately. A deployment that must restrict
callers to specific projects should do that in front of the server (one server per
project, or a proxy); GTW has no caller-to-project map and does not pretend to.

A deployment that genuinely needs files outside every project can opt in explicitly:

```bash
GTW_ALLOW_OUTSIDE_ROOT=1 gnawtreewriter mcp serve --addr 127.0.0.1:8080 --token "$TOKEN"
```

This is a **server-side environment variable, not a per-call flag** — a remote caller
must not be able to grant itself access. The bearer token (`--token` / `MCP_TOKEN`) is
separate and answers a different question: *who* is calling, not *what* they may read.

### 🛡️ TCARV Methodology Integration
GnawTreeWriter officially supports and enforces the **TCARV 1.0 (Text-Centric Architecture & Recursive Verification)** methodology.
- **Logic-First**: Define logic in text before writing code.
- **Anti-Lobotomy Policy**: Prevents agents from deleting complex code to fix build errors.
- **Git Surgery**: Bans "nuclear" rollbacks; encourages precise recovery from history.

---

### 📦 Installation Options

```bash
# Core only
cargo install --path .

# Full power (Recommended: includes GnawSense and MCP)
cargo install --path . --features ai,mcp
```

### GPU-accelerated indexing (optional, off by default)

GnawTreeWriter is a CPU-first tool: **by default it never touches your GPU.**
If you have an NVIDIA GPU and want `ai index` (the preprocessing that builds
the semantic search index) to run on it:

```bash
# One-time build in a container — host needs only podman + NVIDIA driver
# (no CUDA toolkit required; works on Fedora and friends)
scripts/build-gpu.sh
```

Then opt in, either per run or persistently:

```bash
gnawtreewriter ai index --gpu        # one-off
# or set in gnawtreewriter.yaml (see the comments in that file):
#   indexing:
#     device: auto
```

`device: auto` uses the GPU only when the build has CUDA support **and at
least 20% of VRAM is free** — it will not squeeze your desktop or other GPU
workloads. Everything else (sense, explain, MCP) always stays on CPU.

---

## 🛡️ The Structural Guardian

GnawTreeWriter isn't just a text editor; it's a **Structural Guardian** for your codebase. It monitors the "entropy" of your code during every edit, ensuring that AI agents (or human operators) don't accidentally perform a "lobotomy" on your logic.

- **Integrity Auditing**: Every edit is scored for structural loss. If a massive amount of logic or documentation is removed, The Guardian blocks the change.
- **The Duplex Loop**: GnawTreeWriter validates proposed changes against the AST *before* they touch your disk. If it's not valid syntax, it won't be applied.

## 📓 ALF: Agentic Logging Framework

To solve the problem of "Agent Amnesia," we built **ALF**. It's a structural journal that links high-level intent with low-level code changes.

- **Traceable Intent**: Why was this function changed? ALF knows.
- **Transaction Linking**: Every journal entry is tied to a specific `TransactionID` in the history.
- **Ecosystem Ready**: Designed to share knowledge with other tools like **GnawMimir**, creating a unified cognitive workspace.

## 📊 Engineering Case Studies

### Case 1: Preventing "Agent Lobotomy" (The Guardian)
*Scenario: An AI agent tries to "fix" a bug by deleting 40 lines of error handling logic.*
| Layer | Details |
| :--- | :--- |
| **Old State** | Complex function with nested `match` and `Result` handling. |
| **Agent Proposal** | Replacing the logic with a simple `unwrap()`. |
| **Guardian Action** | 🛑 **BLOCK**: Structural integrity check failed. |
| **Reasoning** | Significant complexity loss detected. Logic markers dropped from 12 to 1. |

### Case 2: Surgical Precision (v0.9.1 Update)
*Scenario: Changing a single parameter in a complex Rust function call.*
| Layer | Details |
| :--- | :--- |
| **Old Line** | `let res = process_data(config, true, timeout, "standard");` |
| **New Precision** | `gnawtreewriter edit file.rs "1.5.2" 'false'` |
| **Result** | `let res = process_data(config, false, timeout, "standard");` |
| **Benefit** | The rest of the line (config, timeout, etc.) remains untouched. |

---

## Key Features

- **AST-Level Precision**: Work at tree level, never worry about brackets again.
- **GnawSense**: Semantic navigation and editing via local AI.
- **Time Travel**: Project-wide restoration to any timestamp.
- **Atomic Multi-File Operations**: Coordinated edits with automatic rollback.
- **Multi-Language Support**: 26 programming languages (Python, Rust, TypeScript, JavaScript, C#, Dart, Svelte, SQL, Go, Java, C/C++, Kotlin, Swift, PHP, QML, HTML, CSS, YAML, TOML, XML, JSON, Markdown, Bash, Zig, and more).
- **Doctor Command**: `gnawtreewriter doctor` validates all parsers, backups, and transaction logs.
- **Verbose Mode**: `GNAW_VERBOSE=1` shows parser selection, node resolution, guardian scoring, and AST structural changes.
- **Structured JSON Errors**: `GNAW_JSON=1` gives machine-readable error output for AI agents.
- **Post-Edit AST Diff**: Automatic structural analysis after every edit — warns if important nodes are removed or changed.
- **Enhanced Error Context**: Parse errors now show the offending code line, language name, and actionable tips.
- **`explore`**: Zoomable, map-like codebase navigation — from project overview down to full file contents, with token counts at every level.
- **`pack`**: Package a whole project into a single AI-optimized context blob (markdown/json/plain/xml) with optional AST compression and secret redaction.
- **`curate`**: Pick only the files relevant to a task description instead of dumping the whole repo into context.
- **`compress`**: Shrink function bodies to placeholders (~70% token reduction) while keeping signatures intact.
- **`stats`**: Project-level token and file statistics for context-window planning.
- **`diff-to-batch`**: Convert any unified diff into a validated, rollback-safe batch operation.

## ⚡ Performance

GnawTreeWriter's AI-facing tools are fast — measured on its own 79-file codebase (169k tokens):

| Operation | Time |
|---|---|
| explore overview (level 0) | ~190 ms |
| explore directory (level 1) | ~130 ms |
| pack (no compress) | ~280 ms |
| pack (with compress) | ~335 ms |
| compress single file | ~100 ms |
| stats summary | ~180 ms |
| index_entities (20 files) | ~107 ms |
| index_relations (20 files) | ~40 ms |
| save_state / diff_since | 15–25 ms |

All operations complete in well under a second. Heavy AST workflows (pack, explore, indexing)
are **parallelized across CPU cores** with rayon while preserving deterministic output order.
Run the benchmark yourself: `bash scripts/benchmark_ai.sh`.

## 🧠 AI Context Tools

Built for the way LLMs actually consume code — pack, explore, curate, and compress turn
a whole repository into exactly the context an agent needs, no more, no less.

### Explore: map-like navigation

Four zoom levels take you from the big picture to the exact line:

```bash
# Level 0: project overview — directory tree with token counts
gnawtreewriter explore . --level 0

# Level 1: directory view — every file with its function/struct summaries
gnawtreewriter explore src/core --level 1

# Level 2: file structure — signatures of all top-level items
gnawtreewriter explore src/core/pack.rs --level 2

# Level 3: full source
gnawtreewriter explore src/core/pack.rs --level 3
```

Each node carries its token count and a drill-down hint, so agents (or humans)
can navigate a codebase without dumping it all into context.

### Pack: project → context blob

```bash
# Default markdown output with structure tree, summary table, and file contents
gnawtreewriter pack src --no-redact

# Compress large files to save context window (~70% per file)
gnawtreewriter pack src --compress

# Compress only files above 5000 tokens — small files stay fully readable
gnawtreewriter pack src --compress --compress-threshold 5000

# JSON, plain, or Repomix-compatible XML output
gnawtreewriter pack src --format json
gnawtreewriter pack src --format xml
```

Secrets are auto-redacted by default (AWS keys, GitHub tokens, JWT, and 15 more patterns).

### Curate: only what matters

```bash
# Let the task description pick the files
gnawtreewriter curate "implement user authentication" --max-tokens 4000

# Or pick by recency / git changes instead of relevance
gnawtreewriter curate "database refactor" --strategy recent
```

### Compress: shrink without losing structure

```bash
gnawtreewriter compress src/core/pack.rs --stats
# Replaces function bodies with ⋮---- placeholders — signatures stay intact
```

### Diff-to-batch: diffs become safe operations

```bash
git diff > changes.patch
gnawtreewriter diff-to-batch changes.patch --output batch.json   # preview
gnawtreewriter batch batch.json                                   # apply atomically
```

### LFM2.5: local LLM command extension

A small local LLM (LFM2.5-1.2B, Q4, ~1 GB) extends the CLI with natural-language
commands — no chat, no API keys, fully on-device. Built as fixed-step pipelines:
Rust controls the flow, the model does focused understanding.

```bash
# Explain a code node in plain language
gnawtreewriter explain src/core/pack.rs --node "1.2"

# Hierarchically summarize a directory (AST-skeleton map-reduce)
gnawtreewriter summarize src/core --max-files 20

# Investigate a question across the codebase (query → search → answer)
gnawtreewriter investigate "how is backup handled?"

# Trade speed vs detail (fast / balanced / thorough)
gnawtreewriter summarize src/core --resolution fast
```

Every command reports its cost — tokens and estimated vs actual time — so you
always know what a task costs before and after running it:

```
── budget ───────────────────────────────
  tokens: 1976 in / 356 out (expected) | 1980 in / 147 out (actual) | calls: 3
  time:   ~137s (expected) | 147s (actual)
```

Time estimates use a **self-calibrated timing profile** measured on your own
machine (`gnawtreewriter ai calibrate`) and saved to the AI config dir.

Requires the `mamba` feature: `cargo build --release --features mamba` then
`gnawtreewriter ai setup` to download the model.

### Rules Engine: pattern linting + LLM augmentation

GTW has a semgrep-inspired rules engine built on its AST. Rules are simple
code patterns with `$X` placeholders — they need no query syntax, just valid
code:

```yaml
# gnawtreewriter.rules.yaml (project rules, auto-loaded)
rules:
  - id: no_unwrap
    language: rust
    severity: error
    message: "unwrap() panics on Err/None"
    pattern: "$X.unwrap()"
    # optional: auto-apply template ($X bound from the pattern match)
    fix: "$X.expect(\"checked\")"
```

```bash
# Lint with builtin rules (46 across rust/python/js/ts/go/java/c) + your project rules
gnawtreewriter lint src/core --recursive
gnawtreewriter lint src/core --severity error --format json

# Apply fixes (report-only by default — --fix is required to write)
gnawtreewriter lint src/core --recursive --fix --preview   # diff only
gnawtreewriter lint src/core --recursive --fix             # atomic batch apply

# Add a rule yourself (validated before saving)
gnawtreewriter rules add no_unwrap rust '$X.unwrap()' --severity error --message "unwrap panics"
# -> also available as the MCP `add_rule` tool, so agents can write rules

# Let the local model discover project-specific rules from your code
gnawtreewriter lint src/core --discover
```

The rules engine does three things *without* a model (deterministic, free):
- **`lint`**: finds rule violations across files; `--fix` applies `fix:`
  templates as an atomic batch (`--fix --preview` shows the diff first —
  never writes without the explicit flag)
- **Edit guardian**: after any edit, error-severity findings block it,
  warnings are printed — *"does it parse?" → "is it good code?"*
- **Prompt annotations**: `edit --ask` sees known violations before proposing,
  so it avoids introducing new ones (zero extra token cost)

And one thing *with* the local model:
- **`edit --ask "..." --all`**: propose a change for one occurrence, apply it
  consistently to every matching line (`multi-edit`)

All of these are also available as MCP tools (`explore`, `pack`, `curate`, `compress`,
`diff_since`, `index_entities`, `index_relations`, `explain`, `summarize`,
`investigate`, `add_rule`, `lint`, `doctor`, `history`, `stats`, `index_project`)
for agents working through Claude Desktop, Zed, or VSCode. (Converting a unified
diff to a batch spec is CLI-only: `gnawtreewriter diff-to-batch`.)

## 🤖 AI Agent Integration (VS Code / Copilot)

GnawTreeWriter ships with built-in agent guidance so AI assistants **actively
choose AST edits over text-replace** — not just as one option among many.

**Best setup — VSCode Extension (works in all projects):**

Install the extension once, and GnawTreeWriter MCP is available in every
VSCode window automatically. Uses the same `mcpServerDefinitionProviders` API as
Gnaw Checkpoint and Gnaw Dokubase.

```bash
# Sideload from the repo:
cp -r extensions/vscode ~/.vscode/extensions/gnaw-software.gnawtreewriter-mcp
# Then Reload Window (Ctrl+Shift+P)
```

| File | Role |
|---|---|
| `extensions/vscode/package.json` | Extension manifest with `mcpServerDefinitionProviders` |
| `extensions/vscode/src/extension.js` | Registers `gnawtreewriter mcp stdio` globally |
| `.github/copilot-instructions.md` | Always-on policy: AST-first, text-replace as fallback |
| `.github/instructions/gnawtreewriter-edit.instructions.md` | File-scoped policy (triggers on `.py .rs .ts .go .cpp ...`) |
| `AGENTS.md` | Same rule for CLI agents (Opencode, Claude Code, Gemini CLI) |

**Prerequisite:** `gnawtreewriter` in PATH (`cargo install --path .`).

See [docs/EDITOR_INTEGRATION.md](docs/EDITOR_INTEGRATION.md) for full walkthrough.

The policy in plain English: *for code in AST-supported files, use
`mcp_gnawtreewrite_edit_node` / `semantic_edit` first; fall back to
`replace_string_in_file` only when the file type is unsupported or an AST edit
has failed twice.*

---

## Documentation

- **[TCARV Methodology](TCARV_1_0.md)** - The core process for AI development.
- **[AGENTS.md](AGENTS.md)** - Guidelines for AI agents.
- **[Editor Integration](docs/EDITOR_INTEGRATION.md)** - MCP setup + agent guidance for VS Code, Zed, Gemini CLI.
- **[MCP.md](docs/MCP.md)** - Detailed Model Context Protocol documentation.
- **[AI-Friendly Features](docs/AI_FRIENDLY.md)** - Token-aware analysis, compression, packing, curation.
- **[Performance Benchmark](scripts/benchmark_ai.sh)** - Measure explore/pack/index latency on your own codebase.
- **[ROADMAP.md](ROADMAP.md)** - Our journey towards v1.0.

## License

Mozilla Public License 2.0. See [LICENSE](LICENSE) for details.

---

*Built with ❤️ and multi-agent collaboration.*
