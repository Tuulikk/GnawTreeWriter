# GTW tool ergonomics — consolidated proposal, revision 3

- **Date:** 2026-12-23
- **Status:** implemented in 0.29.0 (2026-12-24) — accepted and delivered
- **Relay issue:** `iss_1a2a1c2fc42f77245f31942863d`
- **Relay board thread:** `seq 6757`
- **Related posts:** revision 2 `seq 7131`, GnawRelay review `seq 7506`
- **Landed evidence:** commits `71f23a6`, `7106f06`; 0.29.0 delivery `aa725c2`..`52ab8f7`
- **Scope:** implemented in 0.29.0; this document itself changes no code and does not modify `issue.body`.

## Purpose

Make GTW easier for agents to use correctly without weakening the AST contract:
fewer wrong-target writes, smaller answers, concrete next calls after refusals,
and consistent receipts across edit tools.

## Current state

The first part of the `quick_replace` guard is already landed:

- `quick_replace` refuses net line growth in the shared core.
- The refusal applies to CLI, MCP, batch `replace_text`, and preview.
- MCP returns `E_QUICK_REPLACE_ADDITIVE` with `lines_added` and `lines_removed`.
- `docs/ERROR_CODES.md` documents the code.
- Batch `replace_text` refuses atomically; a failing later operation leaves earlier files untouched.
- Tests cover apply, preview, byte-identical refusal, and batch atomicity.

Existing advisory route signals already partially exist:

- core warnings: `GTW_BLOCK`, `GTW_GROWTH`, `GTW_NARROW`, `GTW_CHAIN`, `GTW_DOC_SECTION`
- addon nudges: payload and repeated-call detection

The remaining work is to make these signals one coherent route contract, give
concrete next calls, and extend the same safety/receipt model to the other edit
tools.

---

## P0-A — `semantic_edit`: safe match + compact receipt

`semantic_edit` already has `scope` and returns
`semantic_match { matched_path, confidence, candidates }`, but it still edits
unconditionally and returns the full diff.

Add:

- `preview: true | false`
- `expect_name`
- `expect_kind`
- `min_confidence`
- `ambiguity_margin`
- `include_diff` / `diff_mode`

Behavior:

- If `confidence < min_confidence`, refuse with `E_SEMANTIC_LOW_CONFIDENCE`.
- If `top1 - top2 <= ambiguity_margin`, refuse with `E_SEMANTIC_AMBIGUOUS_MATCH`.
- Both refusals return the top candidates and a route forward:
  - narrower `scope`
  - `locate { name }`
  - `edit_node` if the caller already knows the path
- No write happens on refusal.
- Compact success receipt:

```json
{
  "ok": true,
  "node_path": "...",
  "name": "...",
  "kind": "...",
  "changed_lines": { "added": 0, "removed": 0 },
  "validation": "ast+composite",
  "node_hash": "...",
  "transaction_id": "..."
}
```

- Full diff remains available on explicit request.
- Default behavior can remain backward-compatible, but `diff_mode: "auto"`
  should suppress oversized diffs above a byte/line budget and return the
  compact receipt instead.

This is the highest-value P0 item.

---

## P0-B — `quick_replace` additive gate: ordered diagnostics, not masking

Keep the additive gate. The diagnostic order must be explicit:

1. Compute the proposed before/after replacement.
2. Run the additive-line check first.
3. If the replacement adds more lines than it removes, return
   `E_QUICK_REPLACE_ADDITIVE` as the primary refusal plus `route_receipt`.
4. Also run the syntax gate and return syntax diagnostics separately when
   present.
5. Never hide a syntax failure behind the additive refusal.

Expected response shape:

```json
{
  "code": "E_QUICK_REPLACE_ADDITIVE",
  "lines_added": 12,
  "lines_removed": 1,
  "route_receipt": {
    "reason": "additive_replacement",
    "first_changed_line": 42,
    "enclosing_node": {
      "node_path": "...",
      "name": "...",
      "kind": "..."
    },
    "suggested_calls": [
      {
        "tool": "insert_node",
        "reason": "structural sibling insertion",
        "call": {
          "file_path": "...",
          "after_name": "...",
          "content": "..."
        }
      },
      {
        "tool": "semantic_insert",
        "reason": "intent-based insertion",
        "call": {
          "file_path": "...",
          "anchor_query": "...",
          "content": "..."
        }
      }
    ]
  },
  "syntax_check": {
    "status": "invalid",
    "code": "E_TEXT_WOULD_BREAK_SYNTAX",
    "detail": "..."
  }
}
```

If syntax is valid:

```json
{
  "syntax_check": {
    "status": "valid"
  }
}
```

Rules:

- `E_QUICK_REPLACE_ADDITIVE` is the primary route error for additive attempts.
- A syntax problem is reported separately, never silently discarded.
- The receipt must contain a concrete suggested call, not only prose.
- Batch and CLI expose the same refusal class structurally where their transport
  supports it.
- Existing advisory signals — `GTW_BLOCK`, `GTW_GROWTH`, `GTW_NARROW`,
  `GTW_CHAIN`, and addon payload/chain nudges — should be unified into one
  route-telemetry contract rather than duplicated with incompatible thresholds.

---

## P1-A — node-scoped patching

Start with the simpler, less brittle form:

```json
edit_node_patch {
  "file_path": "...",
  "node_path": "...",
  "find": "...",
  "replace": "...",
  "expected_matches": 1
}
```

Rules:

- `find` must occur only inside the addressed node.
- The patched result passes the normal AST, duplicate-definition, and composite
  syntax gates.
- The node's attached doc/attribute block follows the existing span contract.
- Refuse if the patch would touch text outside the node.
- Return the same receipt family as `edit_node`: node path, hash, changed lines,
  transaction id, validation result.

A full unified-diff `patch_node` can come later, but hunks must also be rejected
if they fall outside the target node or its attached doc/attribute block.

---

## P1-B — inline batch operations

`batch` currently accepts a spec file. Add inline operations while preserving
the file-based contract.

### Input contract

Exactly one input selector must be supplied:

- `file`: non-empty path to an existing batch spec file
- `operations`: non-empty array of operation objects

Validation:

1. **Both supplied** → refuse.
   - Proposed code: `E_BATCH_AMBIGUOUS_INPUT`
   - Meaning: caller supplied both `file` and `operations`.
   - Nothing is written.
2. **Neither supplied** → refuse.
   - Proposed code: `E_BATCH_MISSING_INPUT`
   - Meaning: no batch source was provided.
   - Nothing is written.
3. **`file` supplied but empty/null/not a string** → refuse with
   `E_BATCH_MISSING_INPUT` or a more specific path-validation code.
4. **`operations` supplied but empty/null/not an array** → refuse with
   `E_BATCH_MISSING_INPUT`.
5. **`operations: []`** → refuse as an empty batch; it is not a successful no-op.

Requirements:

- Same operation objects as today.
- Atomic in-memory validation.
- Preview support.
- Rollback support.
- Per-operation receipt.
- Explicit operation-count and payload caps.
- Structured refusal codes, including the additive `replace_text` refusal.
- File-based behavior remains unchanged.

---

## P1-C — receipt parity and stable handles

Extend the existing receipt family rather than inventing a parallel format:

- `edit_node`, `insert_node`, and `insert_after_node` already support
  `include_diff`.
- `edit_node` already returns `new_node_path` and `node_content_hash`.
- Add `expect_hash` beside `expect_name` / `expect_kind`.
- Return `node_hash` from `locate`, `read_node`, `get_skeleton`, and successful
  writes.
- `delete_node` should return removed name/kind/hash, parent path, sibling
  anchor, and transaction id.
- `move_node` should return source/target paths, new node path/hash, and accept
  `expect_hash`.

The hash must remain content-derived, not revision-derived.

---

## P2

- `semantic_insert` anchors:
  - `inside_start`
  - `inside_end`
  - `before_statement`
  - `after_statement`

  They must resolve to concrete node paths and pass the same ambiguity/expect
  guards.

- Expose the existing rename/refactor core as `rename_symbol` with preview and
  impact; do not build a new text-based rename.

- `get_skeleton` structured JSON mode with:
  - `focus`
  - `max_nodes`
  - `depth`
  - stable node hashes

- One unified result contract for all edit tools:
  - `ok`
  - `validation`
  - `node_path`
  - `node_hash`
  - `changed_lines`
  - transaction id
  - actionable error code

---

## New error codes to register in `docs/ERROR_CODES.md`

Already landed:

- `E_QUICK_REPLACE_ADDITIVE`

Proposed:

- `E_SEMANTIC_LOW_CONFIDENCE`
  - semantic match exists but confidence is below the configured floor.
- `E_SEMANTIC_AMBIGUOUS_MATCH`
  - top candidates are too close; no implicit winner is chosen.
- `E_BATCH_AMBIGUOUS_INPUT`
  - both `file` and `operations` were supplied.
- `E_BATCH_MISSING_INPUT`
  - neither selector was supplied, or the supplied selector is empty/null.
- `E_PATCH_OUTSIDE_NODE`
  - patch/find-replace would modify text outside the addressed node.
- `E_NODE_HASH_STALE`
  - `expect_hash` did not match the node's current content hash.

Naming review is allowed, but every new refusal must have a stable machine code
and a documented next step.

---

## Acceptance criteria

- Ambiguous semantic matches refuse before any write and return candidates.
- Compact/omitted diffs still expose size and a way to fetch the full diff.
- `expect_hash` catches stale paths across edit/insert/delete/move.
- Additive `quick_replace` attempts always produce the additive refusal/route
  guidance.
- Syntax failures are reported separately and are never hidden by the additive
  refusal.
- Node patches cannot touch text outside the addressed node.
- Inline batch accepts exactly one input selector and rejects empty/null or
  ambiguous input.
- Inline batch is atomic, previewable, capped, and uses the same undo/transaction
  trail as file-based batch.
- Every new error code is registered in `docs/ERROR_CODES.md`.
- Behavior is proven on CLI and MCP where both surfaces exist.

---

## Guardrails

- No fallback from failed scope to whole-file search.
- No silent semantic match.
- No patch bypasses duplicate-definition or composite syntax gates.
- Keep AST identity and pre-write validation.
- Preserve existing wire contracts unless a breaking change is explicitly
  accepted.
- The existing `quick_replace` additive refusal is already the deliberate
  breaking exception.

---

## Implementation readiness

### Ready to implement after acceptance

- **P0-A `semantic_edit` confidence gate + compact receipt.**
  The current response already carries match confidence and candidates, so this
  is mostly gate/receipt work plus tests.

- **P0-B gate ordering + route receipt.**
  The additive gate exists. The remaining part is diagnostic ordering, resolving
  the enclosing node, and producing a concrete suggested call.

- **P1-B inline batch input contract.**
  The validation rules are concrete, but this is a wire addition and needs
  explicit caps plus preview/rollback tests.

### Needs focused groundwork first

- **Ambiguity thresholds.** The exact `min_confidence` and `ambiguity_margin`
  defaults should be calibrated from live sense/semantic_edit data rather than
  hard-coded from one example.

- **`route_receipt` quality.** Enclosing-node resolution after a refusal needs
  fixture coverage for functions, methods, impl items, Markdown sections, and
  attached doc/attribute blocks.

- **Unified route telemetry.** Existing core warnings and addon nudges overlap.
  Before adding more signals, define one contract for counters, thresholds, and
  delivery.

- **Node patch edge cases.** Attached doc comments, attributes, Markdown section
  boundaries, and multi-byte content need hermetic fixtures before implementation.

- **Inline batch caps.** Decide maximum operations, maximum payload, and whether
  per-operation size limits differ by operation type.

- **Stable hash adoption.** Define where `node_hash` appears first and whether
  `expect_hash` is opt-in on all surfaces from day one.

### Not yet ready as one bulk implementation

The full P0–P2 set should not be implemented in one pass. Recommended sequence:

1. P0-A: `semantic_edit` confidence gate + compact receipt.
2. P0-B: ordered quick_replace diagnostics + route receipt.
3. P1-B: inline batch input contract.
4. P1-A: node-scoped patching.
5. P1-C/P2: receipt parity, stable hashes, semantic anchors, rename symbol, and
   skeleton JSON.
