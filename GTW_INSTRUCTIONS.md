The GnawTreeWriter MCP server is registered for all OpenCode sessions.
The 53 GTW tools are reachable in OpenCode **only through Code Mode**
(`execute` + `search`) — direct `gnawtreewriter_*` calls do not exist
(since 2026-10-15). If the `gnawtreewriter` namespace is missing from the
catalog, the server is down:
`opencode api post /api/experimental/mcp/gnawtreewriter/connect`. The tools
return in the **next** session; until then the CLI binary `gnawtreewriter`
is the fallback (same commands, no Code Mode dependency).

## When GTW — not edit

| Situation | Tool |
|---|---|
| Change a function/class/named block in an AST-supported file (.rs .py .ts .tsx .js .jsx .go .java .c/.cpp .zig .php .css .qml etc.) | **GTW** (`edit_node`/`semantic_edit`) |
| Structural insertion, rename, move, multi-file batch | **GTW** (`insert_node`/`move_node`/`rename_symbol`/`batch`) |
| "Where is X implemented?" without a filename | **GTW** (`sense`/`search_semantic`) |
| Prose (README, CHANGELOG, docs), comments-only change | edit/write is enough |
| File type GTW does not support | edit/write |

> Contract test `integration_mcp_instructions_listed`: every registered tool
> must be backticked in the list below; new tools are added here at the same time.

| Step | Tool |
|------|---------|
| Orient | `guide`, `brief`, `explore`, `summarize`, `analyze`, `get_skeleton`, `list_nodes` |
| Find | `sense`, `search_semantic`, `search_nodes`, `investigate`, `locate` |
| Read & claims | `read_node`, `explain`, `validate`, `describe`, `claims`, `describe_queue` |
| Edit | `edit_node`, `edit_node_patch`, `insert_node`, `move_node`, `delete_node`, `rename_symbol`, `preview_edit`, `edit_ask`, `quick_replace`, `quick_insert`, `diff`, `batch`, `undo`, `redo` |
| Semantic editing | `semantic_edit`, `semantic_insert` |
| Create & repair | `scaffold`, `heal` |
| History & status | `history`, `stats`, `doctor` |
| AI context | `compress`, `pack`, `curate`, `diff_since`, `save_state` |
| Index | `index_project`, `index_entities`, `index_relations`, `code_index` |
| Lint & rules | `lint`, `add_rule` |
| Scan | `claim_scan`, `island_scan` |
| AI reports | `get_semantic_report` |

## Core principles

- **Edit through an AST node, never the "first match" of a string.** Node paths are
  stable (line numbers shift on every edit); syntax is validated BEFORE writing.
- **Diagnostic chain:** `get_skeleton`/`analyze` → `sense`/`search_nodes` →
  `read_node` → `preview_edit` (when risky) → `edit_node`/`semantic_edit` →
  verify (`cargo check`/tests) → `undo` on error. Never guess line numbers.
- **Choose the edit method (default order):** named node/block → `edit_node`
  (with `expect_name`/`expect_kind`); structural insertion → `insert_node`
  (`after_node`/`after_name` relative to a node); intent without a node path →
  `semantic_edit`/`semantic_insert`; multiple files or multiple steps atomically →
  `batch`. `quick_replace`/`quick_insert` are the TEXT-LEVEL FLOOR — only for
  literal, unique text anchors (a one-line swap, an exact string change), never the
  default for blocks, document sections, or multi-line rewrites. A structural
  change through a text anchor is the wrong ROUTE even when the gates pass.
  `quick_replace` REFUSES any replacement that adds more lines than it removes
  (`E_QUICK_REPLACE_ADDITIVE`) — growth is an insertion and belongs to
  `edit_node`/`insert_node`/`semantic_edit`, or `quick_insert` for a literal,
  unique line anchor.
- **Route, not just tool:** a wrong ROUTE has three independent signs — large
  PAYLOAD (> ~60 lines in one call), SERIES (>= 3 `quick_replace` on the same
  file in a row) and weak ANCHORS (multi-match, whitespace). Blocks belong to
  `edit_node`/`insert_node`/`semantic_edit`, multi-step to `batch`; `quick_insert`
  is not the automatic answer — only for literal, unique line anchors. Set
  `expected_matches` when the number of matches is intentional.
- **Stale-path guards:** all write tools take `expect_name`/`expect_kind`/`expect_hash` — a stale path is refused with `E_PATH_STALE` or `E_NODE_HASH_STALE` instead of hitting the wrong node; `locate`/`read_node`/`get_skeleton` return the content-derived `node_hash`.
- **GTW error → ONE detour (grep/CLI), move on, log in `GTW_MCP_ISSUE_LOG.md`.**
  Never blind retries, never silent fallbacks.

Full parameter table for the edit family, complete tool descriptions,
pitfalls and diagnostics: **`docs/GTW_REFERENCE.md`** (read when needed) + the
`gnawtreewriter` skill.

**Effect routing:** command metadata carries `effect`, `effects`, `modes`, `group` and `default_effect`. `info`/`generator` only read or derive; `knowledge-write`, `code-write` and `state-write` mutate; `admin` changes infrastructure; `meta` is CLI introspection. Mixed commands list their default and trigger (for example `lint` is info by default and code-write with `--fix`); never treat a mixed command as safe merely because its default is info.

**Tool boundary:** `brief` and `code_index` are repo-local code intelligence and AST-safe next steps. Live app/API/runtime tracing, OpenAPI/GraphQL navigation, browser observation and DB/runtime traces belong to Gnawdriver; Gnawdriver should consume GTW read-only surfaces when it needs code-symbol context, without duplicating `code_index.db`.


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
