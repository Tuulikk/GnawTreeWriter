# GnawTreeWriter — Release Notes (v0.30.0)

**Date:** 2026-12-26
**Type:** Minor release (new overview tool and command-effect contract; backward compatible)

## Summary

`brief` adds a one-call, read-only repository overview driven by the
project-local `code_index.db`. The CLI/MCP command surface also gains an
explicit effect classification, so information commands are no longer presented
as if they mutate code or state.

## Added

### `brief` — repo overview with guided next steps

`gnawtreewriter brief [PATH] [--json]` and MCP tool `brief {root?}` return:

- languages and module summary
- graph-ranked key symbols
- entry points
- candidate endpoints (heuristic, marked `confidence: "candidate"`)
- basic repository/store statistics
- `query_status` and `index_stale`
- executable next-step hints using real GTW tool calls

Caps are fixed: 8 modules, 12 key symbols, 8 entry points, 8 endpoint
candidates, and 8 next hints. `brief` opens an existing local
`code_index.db`; it never creates the store, never mutates code, and has no
line-based slice/patch path. CLI and MCP share the same core implementation and
are covered by contract tests.

### Explicit command effect classification

`commands` and `commands --json` expose:

- `effect` — default invocation effect
- `effects` — every effect the command can produce
- `modes` — flag/subcommand that changes the effect
- `group` — stable rendering group
- `default_effect` — `null` when a required subcommand means there is no
  default invocation
- `write` — derived from mutating effects

Effects are: `info`, `generator`, `knowledge-write`, `code-write`,
`state-write`, `admin`, and `meta`. Human output separates pure info/generator
commands from knowledge writes, code writes, state writes, admin, meta and
mixed commands.

Examples:

- `lint` defaults to `info`; `--fix` is `code-write`.
- `code-index` defaults to a generator/render; `--db` is `knowledge-write`;
  hook installation is `admin`.
- `heal` defaults to an info proposal; `--apply` is `code-write`.
- `tag list` is info; `tag add/remove/rename` are state writes. Because `tag`
  requires a subcommand, `default_effect` is `null`.

## Documentation

- README now documents `brief`, command-effect metadata and the GTW/Gnawdriver
  boundary.
- `docs/GTW_REFERENCE.md` documents `brief`, command effects and the boundary:
  GTW owns repo-local AST/code intelligence and AST-safe edits; Gnawdriver owns
  live app/API/runtime surfaces and traces.
- Token-cost estimates remain clearly labelled as rough planning estimates, not
  measured guarantees.

## Upgrade

No breaking API change or migration is required. Rebuild/install and reconnect
MCP clients to expose the new `brief` tool and refreshed descriptions. The
command manifest now covers 73 commands with explicit effect metadata.
