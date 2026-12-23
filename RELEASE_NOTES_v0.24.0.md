# GnawTreeWriter — Release Notes (v0.24.0)

**Date:** 2026-11-10
**Type:** Minor Release (new features, backward compatible)

## Summary

Code-index phase 1 delivered: the **coverage surface** (CLI + MCP), **extractor v2**
(method calls, scoped-path calls, macros, honest implements resolution) and
the **E_DUPLICATE_ATTRIBUTE guard** in the edit funnel. Help manifest synced
(was 28 of 54 commands). Resolved call edges on the GTW repo: 890 → 3,848.

## Changes

### Added

- `code-index --coverage` (CLI) and `code_index mode=coverage` (MCP):
  graph quality from `.gnawtreewriter_ai/code_index.db` — resolution rate per
  relation type, D7 source classes (matched / synthetic_callsite /
  function_scope_unmatched / file_scope_unmatched / other), target classes
  (resolved / unresolved_macro / unresolved_qualified_path /
  unresolved_plain_name), symbols summary. Read-only — never opens
  a store, loud error with refresh hint when it is missing.
- Extractor v2 (`EXTRACTOR_VERSION = "2"`; the next refresh rebuilds completely):
  method calls (`obj.method()`), scoped-path calls (`super::`/`crate::`),
  macros with bang suffix (the `unresolved_macro` class) and
  relation-type-aware implements resolution (`kind=trait` only).
- `E_DUPLICATE_ATTRIBUTE` guard: replacement content that re-includes
  the attribute above the target node is rejected loudly — the double-`#[test]` trap
  (valid syntax, the test runs twice) no longer occurs silently.
- Hermetic fixture suite `tests/code_index_fixtures.rs` + hand-labeled
  expected-result project (`testprojekt/code-index-fixture/`).
- Docs: revision-graph proposal (D1–D10 + T1–T5), HANDOVER-LATEST,
  AGENTS.md OpenCode 2.x section (client–server, per-directory daemons,
  the binary pickup chain).

### Changed

- The relation inventory grows sharply (GTW repo: 4,650 → 22,095 rows;
  calls 2,555 → 19,996). Consumers of the relations table should expect
  method-call, macro- (bang suffix), and scoped-path rows.
- Resolution rate per type FELL (calls 34.8 → 19.2 %) — the denominator grew with
  honestly unresolvable items (stdlib + macros). QUALITY rose: implements
  88.5 → 39.7 % with 100 % correctly targeted targets (31/31 kind=trait,
  SQL-verified); the old 69 included wrong-target resolutions.
- `gnawtreewriter commands` synced: 28 → 54 commands (code-index,
  validate, the gnaw-* family and the AI family had been missing since an earlier
  push). A durable fix (clap-generated introspection) is backlog.

### Fixed

- `migrate_connection` shared between file-backed opening and in-memory
  test schema — one DDL source of truth.

## Upgrade

```sh
cargo install --path . --features modernbert,mcp
# GPU build (the MCP daemon's binary): scripts/build-gpu.sh
```

The next `code-index --db` refresh rebuilds the store (extractor v2 —
the generation key changes). Readers of the relations table: expect new
row shapes (method calls/macros/bang suffix) and see the coverage report for
your repo's own before/after numbers.
