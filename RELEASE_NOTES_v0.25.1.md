# GnawTreeWriter — Release Notes (v0.25.1)

**Date:** 2026-11-10
**Type:** Patch (CLI behavior; a break for scripts that pipe `--db`)

## Summary

A small but long-awaited cleanup: **`code-index --db` writes
`<root>/code-index.md` instead of dumping the entire document to the terminal.**

The background is an inconsistency visible in the help text: `--check` already had
the default `<root>/code-index.md`, but the *writer* required `-o <path>`. Three
places knew the filename — the gate, the hook, and the operator — and only one of them
made it the default. The result was that every refresh either dumped
~2,300 lines of markdown to stdout or required repeating a path that
the tool already knew.

## Changes

- `code-index <root> --db` → writes `<root>/code-index.md`, one line of confirmation.
- `code-index <root> --db --stdout` → writes nothing, prints (the old mode).
- `code-index <root>` without `--db` → unchanged (stdout, pipeable).
- The hook calls `code-index "$top" --db` without `-o`; regenerated on
  `--install-hook`.

New tests: `db_refresh_writes_the_artifact_by_default`,
`db_refresh_with_stdout_prints_and_writes_nothing` and
`plain_code_index_still_prints_to_stdout` (the last is a regression guard against
the default leaking into the regular renderer).

## Upgrade

```bash
cargo install --path . --features modernbert,mcp
gnawtreewriter code-index . --install-hook   # the hook without -o
gnawtreewriter code-index . --db            # writes code-index.md
```

**Breaking:** `code-index . --db > file.md` no longer writes to stdout.
Use `--stdout` or `-o <path>`.

## Known

Unchanged from 0.25.0: JSON on the interim track, `.h` → the C parser, 73
self-loops in cycle detection, and `cargo fmt --check` drift in older files.
