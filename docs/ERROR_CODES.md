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
| `E_TEXT_REPLACE_REFUSED` | `quick_replace` refused: search text absent, replacement identical, `expected_matches` disagreed, or the result would not parse — nothing written | re-read the file (`read_node`/`search_nodes`); fix the anchor or the count, or use `edit_node` for a structured change |
| `E_TEXT_INSERT_REFUSED` | `quick_insert` refused: no line matched, `unique` found several, content empty, or the result would not parse — nothing written | re-read the file; lengthen the anchor (or drop `unique` for a deliberate bulk insert), or use `insert_node` for a structural position |
| `E_PATH_STALE` | B1: expect_name/expect_kind mismatched the node at the addressed path — nothing written | re-run `search_nodes` for a fresh path, retry with corrected `expect_*` |
| `E_POSITION_UNREACHABLE` | `insert_node`'s `position` addresses a slot past the last reachable one — nothing written. Positions are 0 = prepend, 1 = append, 2 = after the last ui_property, N >= 3 = before child N-3, so the two highest slots are deliberately NOT reachable: `children.len()+1` is the documented APPEND encoding for the Motor2 bridge, and this tool will not reinterpret one integer as two meanings | use `position: 1` to append, or name the child to insert before |
| `E_VALIDATION` | Proposed code failed syntax validation (model proposal) | adjust request and retry (`edit --ask` style flows) |
| `E_SEMANTIC_NO_MATCH` | semantic_edit/insert found nothing above the relevance floor | different anchor phrase, or `insert_node` with a `parent_path` from `list_nodes` |
| `E_SCOPE_NOT_FOUND` | `semantic_edit`'s `scope` does not resolve to a node path or declaration name in the file — nothing searched, nothing written | get a real path from `locate`/`list_nodes`, or drop `scope` deliberately (the answer refuses to fall back to a whole-file search, since that is the ambiguity `scope` exists to remove) |
| `E_SEMANTIC_NO_MATCH_IN_SCOPE` | The scope resolved, but no node INSIDE it scored; candidates matched elsewhere in the file | widen/remove the scope, or rephrase — the count of out-of-scope candidates is in the message |
| `E_NOT_FOUND` | `locate` could not resolve the given line/position/name (named absence, never a fallback to the file root) | `line` past EOF is reported with the real line count; an unknown `name` needs `get_skeleton`/`list_nodes` to see the names that exist |
| `E_DECLARED_ARGUMENTS` | The request was internally contradictory or incomplete (e.g. `locate` given BOTH `line` and `name`, or neither) — nothing attempted | pick one shape; the message names the two valid forms |
| `E_MODEL_UNAVAILABLE` | Local model missing/disabled (feature gate or `ai setup` needed) | `gnawtreewriter ai setup`, rebuild with `modernbert` feature |
| `E_RULE_REJECTED` | Rule/fix template failed validation (nothing written) | fix pattern/`$NAME` bindings; `rules list` for ids |
| `E_BATCH_ROLLED_BACK` | Batch transaction failed and was fully reverted | fix operations in the spec; `preview: true` first |

Lines in this file are the registry: `tests/mcp_integration.rs` parses
`tool_error_code` call sites and asserts each code appears above.
