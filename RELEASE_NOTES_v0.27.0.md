# GnawTreeWriter — Release Notes (v0.27.0)

**Date:** 2026-12-15
**Type:** Minor release (new features + two lib-visible field additions, see BREAKING)

## Summary

quick_replace now answers with **route warnings** — the op that passes all
gates can still be a risky ROUTE, and that should be said in the answer instead
of staying silent (the owner's directive, docs/TOOL_CHOICE_STUDY.md §5). In addition:
standalone `--fix` repairs the code-index artifact, the artifact no longer
indexes itself, no-match errors carry a NEAR-MISS hint, and
`usage_steering_hint` names the right tool hierarchy.

## BREAKING (lib)

* `TextEditError::NotFound` gained `near_miss: Option<String>` — exhaustive
  match patterns without `..` stop compiling. Add `..` to the pattern.
* `TextReplacement` gained `warnings: Vec<UsageWarning>` — exhaustive
  struct literals without `..Default::default()` stop compiling.

## Benefits

* **Route warnings on `quick_replace`** (CLI stderr + MCP `warnings[]`):
  `GTW_BLOCK` (≥60 lines through text anchor), `GTW_GROWTH` (small anchor, >3x
  without reinsert), `GTW_NARROW` (multiple matches without `expected_matches`),
  `GTW_CHAIN` (≥3 quick_replace on the file within 30 min, from the transaction log).
  Advisory — never denies; sanctioned forms (plain swap with
  `expected_matches`) are silent (M14 tests).
* **`quick-replace --expected-matches N`** (CLI) — the same flag as MCP;
  makes the NARROW advice honest on both surfaces.
* **NEAR-MISS on no-match**: the error text says when a whitespace-normalized
  variant of the anchor EXISTS in the file (the 2026-11-11 class: anchor missed due to
  indentation → bare retry loops).
* **usage_steering_hint** names the hierarchy edit_node (named node) /
  insert_node (structural position) / semantic_edit (intent) — multi-step →
  batch; quick_insert only for literal, unique line anchors.

## Fixed

* **code-index**: standalone `--fix` repairs (previously exit 0 without writing,
  2 measured observations); the artifact is excluded from its own index — every
  rendering landed one step behind a self-referential fixed point (3 renders
  for a stable hash); exclusions in `generation_key` (honest full rebuild).
* **mcp without ai**: the combination `--no-default-features --features mcp`
  compiles again + `E_SEMANTIC_SEARCH_FAILED` error-coded correctly (2026-12-06).
* **usage-steering hint** on anchor-reinsert (2026-12-12).

## Upgrade

Path-dependents (Motor2 et al.): update according to BREAKING above, then
`cargo update -p gnawtreewriter` / bump the path version. No data migration —
transaction logs, stores, and artifacts are compatible (code-index.md
is regenerated once with `code-index . -o code-index.md` because of the new
self-exclusion).
