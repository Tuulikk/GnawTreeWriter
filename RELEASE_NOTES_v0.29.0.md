# GnawTreeWriter — Release Notes (v0.29.0)

**Date:** 2026-12-24
**Type:** Minor release (new safety gates and tools; backward compatible)

## Summary

Tool ergonomics rev 3 (P0-A, P0-B, P1-A, P1-B, P1-C, P2) is delivered with CLI
and MCP parity. The edit surface now refuses wrong-route edits earlier, gives
stable node handles, patches literal text inside one AST node, supports inline
batches, and returns a unified receipt family across all write tools.

## Highlights

### P0-A — `semantic_edit` safety gate and compact receipt
- Opt-in `preview`, `min_confidence`, `ambiguity_margin`, `expect_name`,
  `expect_kind`, `include_diff`, and `diff_mode` (`full` / `compact` / `auto`).
- Low-confidence and ambiguous matches refuse before writing
  (`E_SEMANTIC_LOW_CONFIDENCE`, `E_SEMANTIC_AMBIGUOUS_MATCH`) with candidates
  and a route to `locate`, a narrower scope, or `edit_node`.

### P0-B — `quick_replace` additive refusal and route receipt
- A replacement that adds more lines than it removes is refused on apply and
  preview with `E_QUICK_REPLACE_ADDITIVE`, including when the result would also
  fail syntax parsing (syntax is still reported separately in `syntax_check`).
- The refusal carries a `route_receipt` (first changed line, enclosing
  declaration, suggested tools/calls). Batch `replace_text` shares the core.

### P1-A — `edit_node_patch`
- Literal `find`/`replace` scoped to one addressed AST node; `find` must match
  only inside the node and the count must equal `expected_matches` (explicit,
  default 1). Outside/straddling matches refuse with `E_PATCH_OUTSIDE_NODE`.
- Uses the same write path (AST/syntax, duplicate definitions, structural
  contract, rules, transaction/undo trail) and receipt family as `edit_node`.

### P1-B — Inline `batch`
- Accepts EXACTLY ONE of `file` or `operations` (CLI `--operations`, MCP
  `operations`); both/neither/empty/malformed input get named errors.
- Hard caps: 200 operations and 1 MiB serialized payload
  (`E_BATCH_LIMIT_EXCEEDED`). Atomic validation before any write, preview
  writes nothing, and responses carry a compact `operations_receipt` in spec
  order.

### P1-C — Stable node handles and receipt parity
- `locate`, `read_node` and `get_skeleton` return a content-derived `node_hash`.
- Write tools accept `expect_hash` beside `expect_name`/`expect_kind`; a
  mismatch refuses before writing with `E_NODE_HASH_STALE`.
- `delete_node` and `move_node` receipts match the edit receipt family.

### P2 — Semantic anchors, `rename_symbol`, skeleton JSON, unified receipts
- `semantic_insert` accepts `inside_start`, `inside_end`, `before_statement`,
  `after_statement` (plus legacy aliases) and resolves them through
  `core::insert_anchor` with the same gates and guards as `semantic_edit`.
- `rename_symbol` (MCP + CLI `rename-symbol`) exposes the AST refactor core
  with preview, impact list, and expect guards.
- `get_skeleton` gains structured JSON (`json:true` / CLI `--json`) with
  `focus`, `depth`, `max_nodes`, and `node_hash` per node.
- All edit tools return unified receipt fields and stable machine-readable
  refusal codes.

### Docs and CLI help
- `README.md`, `docs/GTW_REFERENCE.md`, `SKILL.md` +
  `gnawtreewriter-crush.skill`, and `GTW_INSTRUCTIONS.md` describe the 0.29.0
  surface.
- `gnawtreewriter commands` / `commands --json` is synced to the full clap
  command surface (72 commands, including `edit-node-patch`, `rename-symbol`,
  `move`, `heal`, `head`, `describe`/`claims`/`describe-queue`, `claim-scan`,
  `island-scan`, `daemons`, `capabilities`, QML commands and meta commands).

## Upgrade

No breaking change or migration. Rebuild/install the binary and reconnect the
MCP server (or restart the client) so new tools and schemas are loaded. See
`docs/ERROR_CODES.md` for the complete refusal-code list.
