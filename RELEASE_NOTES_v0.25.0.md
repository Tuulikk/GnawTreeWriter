# GnawTreeWriter — Release Notes (v0.25.0)

**Date:** 2026-11-10
**Type:** Minor Release (new features + behavior changes; no API break in lib)

## Summary

Two tracks in one release: **language and edit correctness** (markdown/css/yaml/toml
moved to tree-sitter, four new grammars) and **planning credibility**
(P2 graph queries, honest resolution, falsifiable answers). In addition, six
CLI holes that fooled agents were closed — among them `--version` looking like a crash and
`insert` panicking on every call in debug builds.

The most important change is not a feature but a **refusal**: the tool
stops claiming things it does not know. Cross-file method calls are no longer resolved by
name uniqueness, and every graph answer now carries its own freshness and uncertainty.

## Changes

### Language
- **Four new grammars:** PowerShell (`.ps1/.psm1/.psd1`), CMake
  (`.cmake` + `CMakeLists.txt`), Makefile (filename), Ruby (`.rb` — previously a
  *silent* fallback to GenericParser via an alias without a parser).
- **Four parsers switched to tree-sitter:** markdown, css, yaml, toml. They were
  position-blind (`start_col`/`end_col` = 0) and `edit_node` fell back to
  whole-line replacement: a heading lost its `#`, a CSS rule was replaced by its
  value, yaml/toml could not be edited at all. Net −1,249/+835 lines.
- **Filename detection** before extension matching (`CMakeLists.txt`, `Makefile`,
  `.bashrc`/`.zshrc`/`.profile`), `.pyi` → Python, `.mts`/`.cts` → TypeScript,
  and the `code_index` default 15 → 32 extensions.

### Planning
- **`code_graph`** (P2): `cycles`, `impact`, `chain`, `reachable` — MCP
  `code_index kind=cycles|impact`, CLI `code-index --cycles|--impact|--why`.
- **`--why <name>`** shows per edge why it exists (`unique_in_index` /
  `ambiguous_pick` / `unresolved`) — a graph answer can be falsified.
- **`meta` envelope** on every graph answer: `store_rev`, `worktree_rev`,
  `index_stale`, `static_only`.

### Correctness
- **Edit path:** `edit_node` lost the file's trailing newline in **all**
  formats (including Rust) — fixed; `generate_sparkline` divided by zero when a
  **leaf** was edited (crash *after* a successful write) — fixed.
- **Six CLI holes:** exit codes for `--version`/`--help` (1 → 0, stdout),
  usage error 2, `analyze` non-zero on zero files parsed, `insert`
  (panic → works), duplicate `-m`/`-i`, the `restore` flag, `quick-replace`
  with `-` values, and **`edit --expect-name`** which rejects a stale path
  instead of silently writing the wrong node.
- **Extractor v3:** cross-file method targets are no longer resolved. Resolved
  call edges 3,898 → 2,064, cross-file method targets 1,848 → 0, multi-node cycles
  338 → 29 (measured on GTW's own store).
- **The hook** can no longer downgrade the store with an older binary.

## Upgrade

```bash
cargo install --path . --features modernbert,mcp
gnawtreewriter code-index . --db     # full rebuild (extractor v3)
```

**Consumers of the index (Motor2 et al.):** `to_id` coverage gets lower. What
disappears is fabricated edges; `coverage` reports them as `unresolved`.
Recalculate any thresholds that rest on the old number (70.7 %).

## Known

- **JSON** stays on serde + `json_semantic_edit` (J1): paths are key names,
  not numeric. `--preview` shows the raw split while a real edit takes the
  semantic path (preview and apply disagree for JSON).
- **`.h` → the C parser** even for C++ headers (heuristic not introduced).
- **73 self-loops** remain in cycle detection (same-file method self-edges).
- `cargo fmt --check` deviates on a number of files (pre-existing drift, not in this
  release).
