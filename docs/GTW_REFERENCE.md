# GTW — Detailed Reference (read when needed)

> Detailed reference for GnawTreeWriter's MCP tools. This file is **not**
> injected automatically — read it when you need tool details, pitfalls, or
> parameter vocabulary. Lean routing + core principles live in
> `GTW_INSTRUCTIONS.md` (repo root). Every tool carries a full `inputSchema` +
> a self-explanatory description (WHAT/WHEN/RETURNS/EXAMPLE) — ask `tools/list`
> for details.

## Calling recipe (inside the `execute` tool)

The whole workflow in ONE `execute` call. Content passes as native JS strings —
no shell-escaping traps on this path:

```js
const skel = await tools.gnawtreewriter.get_skeleton({ file_path: "src/cli.rs", max_depth: 2 });
await tools.gnawtreewriter.edit_node({ file_path: "a.rs", node_path: "35.2.105", content: "fn x() {}" });
```

**Char-boundary panic (multi-byte characters in the error message)?** Check the
RUNNING binary's age first: `gnawtreewriter --version` + `ls -l
~/.cargo/libexec/gnawtreewriter` against the repo CHANGELOG. A stale installed
binary can predate released UTF-8 fixes (measured 2026-10-28: 0.18.0 kept a
fixed bug alive for 3 weeks; `scripts/build-gpu.sh` + MCP reconnect solved it).
A real panic in current source: fall back to the edit tool and log it in
`GTW_MCP_ISSUE_LOG.md`.

## Tool catalog with usage

| Step | Tool | Usage |
|------|------|---------|
| Orient | `guide`, `explore`, `summarize`, `analyze`, `get_skeleton`, `list_nodes` | `guide {situation}` → which tool fits; map the project/file without reading whole sources. `get_skeleton` defaults to named structure only; `json:true` (CLI `--json`) returns a structured walk with `focus`, `depth`, `max_nodes` and a content-derived `node_hash` per node |
| Orient (one call) | `brief` | Read-only one-call repo overview from the project-local code_index.db: languages, modules, graph-ranked key symbols, entry points, candidate endpoints, stats, query_status/index_stale, and executable next-step hints (real MCP kinds; CLI where an equivalent exists). Never creates the store; no line-based slice/patch |
| Find | `sense`, `search_semantic`, `search_nodes`, `investigate`, `locate` | "Where is X?" without a filename — returns node paths. `search_nodes` supports alternation (`"alpha\|beta"` = OR, answer carries `matched_pattern`) and satellite answers carry `search_quality`; `expand: true` adds the LFM2.5 channel. `locate` resolves a line/column or name to an exact node (with `node` + `containers` + `enclosing_declaration`); unknown names and out-of-range lines are named errors, never a silent fallback |
| Read | `read_node`, `explain`, `validate` | Exactly one node's source or explanation — never a file dump (broken files answer partially with `syntax_warning`); `validate` is the strict syntax gate before edits. `read_node` and `locate` return the node's content-derived `node_hash` |
| Claims (L2) | `describe`, `claims`, `describe_queue` | `describe` generates ONE description and persists it as a CLAIM tied to the store content hash (`stale` on change, `invalid` on removal) with `producer`/`model` — never as fact. `claims` reads them read-only; `describe_queue` ranks files deterministically from the store |
| Edit | `edit_node`, `edit_node_patch`, `insert_node`, `move_node`, `delete_node`, `rename_symbol`, `preview_edit`, `edit_ask`, `quick_replace`, `quick_insert`, `diff` | AST-validated precision — syntax is checked BEFORE writing. `edit_node` and the other write tools take `expect_name`/`expect_kind`/`expect_hash` guards (stale guards refuse instead of editing the wrong node; `E_NODE_HASH_STALE` on hash mismatch); receipts carry `ok`, `validation`, `node_path`, `node_hash`, `changed_lines`, `transaction_id`, plus `written`/`preview`/`verified`/`diff` where applicable. **`edit_node_patch`** does literal `find`/`replace` INSIDE one addressed node; `find` outside or straddling the node refuses with `E_PATCH_OUTSIDE_NODE`, and `expected_matches` (explicit, default 1) must match inside the node. **`delete_node`** is a real deletion; **`move_node`** returns source/target paths and `new_node_path`; **`rename_symbol`** exposes the AST refactor core (preview + impact list; edits identifier nodes through validation). **`quick_replace`** = literal text-anchor replacement with the same syntax gate and undo trail, but refuses net line growth with `E_QUICK_REPLACE_ADDITIVE` + a `route_receipt`; **`quick_insert`** = anchor is a REGEX PER LINE (escape metacharacters; a raw `\|`/`(` becomes an alternation; universal-match guard rejects empty branches; `unique:true` requires exactly one match; use `literal: true` for exact text) — the text-level floor only, never the default for blocks; **`diff`** = independent verification after writing |
| Semantic editing | `semantic_edit`, `semantic_insert` | Describe WHAT to change; GTW finds the node and returns `semantic_match` (node + confidence + candidates). `semantic_edit` supports `preview`, `min_confidence`, `ambiguity_margin`, `expect_name`/`expect_kind`/`expect_hash`, `include_diff`, `diff_mode` (`full`/`compact`/`auto`); low confidence or ambiguity refuses with candidates and a route to `locate`/narrower `scope`/`edit_node`. `semantic_insert` accepts `anchor_kind` values `inside_start`, `inside_end`, `before_statement`, `after_statement` (plus legacy aliases) and resolves them to a concrete node path/operation through `core::insert_anchor`; preview writes nothing |
| Coordinate | `batch`, `undo`, `redo` | Atomic multi-file transactions. `batch` accepts EXACTLY ONE of `file` (spec path) or `operations` (inline array; CLI `--operations` or stdin); both/neither/empty/malformed input get named errors (`E_BATCH_AMBIGUOUS_INPUT`, `E_BATCH_MISSING_INPUT`, `E_BATCH_INVALID_INPUT`); hard caps 200 operations / 1 MiB (`E_BATCH_LIMIT_EXCEEDED`); preview writes nothing; responses carry `operations_receipt` in spec order. Supports `edit`, `insert`, `delete`, `insert_text`, `replace_text` (shared quick_replace core) |
| Create & repair | `scaffold`, `heal` | `scaffold` creates ONE new file (`content`/`from`/`schema`) — parse-validated BEFORE writing, logged as Insert (`undo` cannot remove a created file yet). `heal` repairs unbalanced brackets — default is a proposal; `apply: true` writes only after the repair parses and never deletes code (an extra `}` is reported with its line) |
| History & status | `history`, `stats`, `doctor` | What changed recently / how large the project is / whether GTW is alive and current (health + build/stale in one call) |
| AI context | `compress`, `pack`, `curate`, `diff_since`, `save_state` | Token-aware analysis, project packing, change tracking |
| Index | `index_project`, `index_entities`, `index_relations`, `code_index` | `index_project` builds the vector index satellite `sense` queries (start/status in background); the next two build the knowledge graph; `code_index` is the structure layer — `refresh` (incremental SQLite store, parses only changed files) / `query` via `kind`: `map`, `items`, `relations`, `symbols`, `cycles`, `file_cycles`, `chain`, `impact`, `touches`, `file_graph`, `changed`, `history`, `onion` — every query answer carries `query_status` (completeness/denominator/index_stale/next_checks/resolved_edges_only/scope); `check` = content-hash gate against committed `code-index.md`; `coverage` = graph-quality metrics (resolution rate per relation type + source/target classes; read-only) |
| Lint & rules | `lint`, `add_rule` | Pattern linting (`fix`/`preview` for automation); write project rules |
| Scan | `claim_scan`, `island_scan` | `claim_scan`: doc-claims vs store facts — lie-CANDIDATES with file:line anchors and severity, never verdicts (store-required). `island_scan`: pub surfaces with no external connection — island-CANDIDATES ranked by method surface, never verdicts (store-required) |
| AI reports | `get_semantic_report` | Code-quality report with source citations (`sources`) |

Error codes live in `docs/ERROR_CODES.md`; every refusal carries a stable code and next-step guidance.


## Effect classification

Command metadata exposes an explicit effect model so discovery does not mix
information with mutation:

- `effect` — the default invocation.
- `effects` — every effect the command can produce.
- `modes` — the flag/subcommand that changes the effect.
- `group` — stable rendering group.
- `default_effect` — `null` when the command requires a subcommand and has no
  default invocation.

Effects are `info`, `generator`, `knowledge-write`, `code-write`,
`state-write`, `admin`, and `meta`. Commands with more than one effect are
rendered in the **Mixed** group and must list their modes. For example:
`lint` is `info` by default and `code-write` with `--fix`;
`code-index` is generator/read/info for normal renders and checks,
`knowledge-write` for `--db`, and `admin` for hook installation.
The legacy `write` boolean is derived from any mutating effect.


## Boundary: GTW versus Gnawdriver

GTW owns **repo-local code intelligence**: AST parsing, symbols, relations,
`node_path`s, deterministic queries and AST-safe edits. Its code graph is
project-local and stored in `code_index.db`; it does not observe or trace a
running application.

Gnawdriver owns the **app/API/runtime surface**: discovered live endpoints,
OpenAPI/GraphQL contracts, browser/UI observation, database surfaces, flows and
runtime evidence. A Gnawdriver app/API map should consume GTW read-only surfaces
when code-symbol context is needed, but must not build a parallel
`code_index.db` or duplicate GTW AST editing.

Practical split:

- `brief` = repo-local code overview and AST-safe next steps.
- Gnawdriver app/API tools = live endpoints, contracts, UI surfaces, databases
  and traces.
- Cross-layer traces should combine both, with provenance for each fact.


## Rough output-token estimates (planning only — not measured guarantees)

**Rough output-token estimates for tool selection (planning only — not measured guarantees).** Actual cost depends on repo size, filters, node size and diff settings; tool answers carry their own accounting (`used_tokens`, `matched/returned`, `query_status.denominator`). Choose the cheapest sufficient tool first.

| Tool / operation | Rough output cost | Selection hint |
|---|---|---|
| `guide` | ~100–250 | first: situation -> tool |
| `brief` | ~500–1 200 (per spec cap) | first in an unfamiliar codebase; overview + next |
| `get_skeleton` / `skeleton` | ~100–600 | before `analyze` / whole-file reads |
| `search_nodes` | ~150–600 | targeted hits, not whole files |
| `analyze` | ~200–1 200+ | grows with tree size; `skeleton` first |
| `read_node` | ~50–800 typical (proportional to node) | pick the node; use `max_lines`; never whole files |
| `code_index kind=map` | ~= `budget` (default 1024; exact `used_tokens` in answer) | graph-ranked orientation |
| `code_index kind=items` | ~200–2 000 typical; filter with `path_prefix` | unfiltered tree can be large |
| `code_index kind=relations` | ~200–1 500 filtered; cap 5 000 rows | always filter `symbol`/`relation_type`/`path_prefix` |
| `code_index impact/touches/cycles/chain/file_graph/changed` | ~150–1 500 typical; grows with graph | `graph_coverage`/`query_status` shows reach |
| `code_index symbols/coverage` | ~150–1 000 | quality/name questions |
| `quick_replace` | ~100–400; refusal with `route_receipt` ~200–500 | 1->1 swap only; never additive |
| `edit_node`/`insert_node`/`delete_node`/`move_node`/`edit_node_patch`/`rename_symbol` | ~150–700 with compact receipt; full diff can add thousands | `include_diff:false` / `diff_mode:"compact"` when needed; preview only when risky |
| `semantic_edit`/`semantic_insert` | ~200–800 + candidates | `diff_mode:"compact"` / preview when needed |
| `validate` | ~50–150 | before/after writes |
| `doctor` | ~500–2 000 per page; full checks list may exceed several thousand | use `offset`/paging, not everything at once |
| `pack`/`compress`/`curate`/`investigate` | budget-driven; can be large | only when the task needs whole-project context |

## Edit-family parameter table

Three parameter vocabularies for three tasks was the biggest source of friction —
choose the method by INTENT, not convenience:

| Tool | Anchor/target | New content | Guards |
|---|---|---|---|
| `quick_replace` | `old_string`/`new_string` — LITERAL | `new_string` | `expected_matches`, syntax gate, additive refusal + `route_receipt` |
| `quick_insert` | `after` — REGEX per line, or `literal: true` | `content` | `unique`, syntax gate, universal-match guard |
| `edit_node` | `node_path` — named AST node | `content` | `expect_name`/`expect_kind`/`expect_hash`, syntax gate |
| `edit_node_patch` | `node_path` + literal `find`/`replace` INSIDE it | `replace` | `expected_matches` (default 1), `E_PATCH_OUTSIDE_NODE`, same AST write path + guards |
| `rename_symbol` | `node_path` + `new_name` (identifier AST refactor) | `new_name` | `preview`, `recursive`, `impact`, expect guards |
| `semantic_edit` | `query` — intent in prose | `content` | opt-in confidence + ambiguity gates, candidates in the answer |
| `semantic_insert` | `anchor_query` + `anchor_kind` | `content` | same confidence/ambiguity + expect guards; preview writes nothing |
| `insert_node` | `parent_path`+`position` / `after_node`/`after_name` | `content` | position clipping reported, syntax gate |
| `batch` | per-operation spec or inline `operations` | — | atomic all-or-nothing, input/caps contracts, per-op receipts |

**Choose:** exact literal text swap in a file → `quick_replace` (one-line/exact
swap only; net growth is refused); literal string inside one named node →
`edit_node_patch`; insert a line after a known pattern → `quick_insert` (literal
unique anchor preferred); change a named node (fn/struct/class) → `edit_node`;
rename an identifier with references → `rename_symbol`; intent without a path →
`semantic_edit`/`semantic_insert`; several files atomically → `batch`. The fast
path must not hide the structural path: `guide {"situation": "edit method"}`
returns the boundary live.

**Stable handles:** reuse a numeric path only with `expect_name`/`expect_kind`
and ideally `expect_hash` (from `locate`/`read_node`/`get_skeleton`'s
`node_hash`). A mismatch refuses with `E_PATH_STALE` or `E_NODE_HASH_STALE`
instead of silently editing a shifted node.

## Diagnostic chain (standard workflow)

1. **Understand the structure**: `analyze`/`get_skeleton` → see the file's AST and node paths
2. **Find the target**: `sense`/`search_nodes` or `locate` → exact node to change
3. **Read the target**: `read_node` → verify content and `node_hash` before changing
4. **Change**: `edit_node`/`semantic_edit`/`edit_node_patch`/`insert_node` → preview first (`preview_edit` or tool `preview`) when risky
5. **Verify**: run the build/tests (`cargo check`), diff if needed; on error → `undo`

Missing the satellite index? `index_project {"action":"start"}` (poll with
`"status"`) — the message from an empty `sense` points to the same path.

## Why AST-level instead of text-level

- Node paths (e.g. `35.2.105`) are stable — line numbers shift on every edit
- Syntax is validated before writing: a broken replacement is refused instead of silently corrupting the file
- The target cannot mismatch: `edit_node` replaces the content of ONE named node, never "the first match" of a string
- Write receipts are uniform across CLI and MCP: `ok`, `validation`,
  `node_path`, `node_hash`, `changed_lines`, `transaction_id` (plus
  `written`/`preview`/`verified`/`diff` where applicable), so a caller can
  verify without parsing prose
