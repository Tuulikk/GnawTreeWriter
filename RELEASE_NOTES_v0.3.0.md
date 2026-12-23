# GnawTreeWriter — Release Notes (v0.3.0) (DRAFT)

**Date:** 2025-12-28  
**Status:** Draft — create a draft release for the tag `v0.3.0` and use the contents of this file as the release description. Do not publish the package to crates.io yet unless you are ready.

---

## Summary

Release `v0.3.0` focuses on robustness and usability: session management makes the workflow safer (no manual `session-start` is required anymore), a built-in diff view makes changes easy to review, and generic file support lets *all* files in a project be backed up and tracked in history. Named References ("tags") are also introduced, stabilizing automated edits by giving tree paths names.

---

## Highlights

### Implicit Sessions
- Sessions start automatically on the first edit — no more "forgot session-start".
- The session ID is saved between commands in `.gnawtreewriter_session_id`.
- `history`, `restore-session`, and session-based operations work as before, but the UX is simpler for quick edits.

Usage example:
```bash
# The first edit starts a default session automatically
gnawtreewriter edit test.py "0" 'def f(): pass'

# Check history
gnawtreewriter history
```

---

### Built-in Diff View
- New command: `gnawtreewriter diff`
  - `gnawtreewriter diff --last N` — show diffs for the last N transactions
  - `gnawtreewriter diff <txn_id>` — show the diff for a specific transaction
- The diff is based on backup files (before/after) and uses content hashes for reliability.
- If a transaction lacks an "after backup" (the newest transaction), a comparison against the current file is shown instead.

Example:
```bash
# Show the diff for the last 3 transactions
gnawtreewriter diff --last 3

# Show the diff for a specific transaction
gnawtreewriter diff txn_1766948638667822835
```

---

### Generic Parser (backup & editing for all files)
- `GenericParser` treats unknown file types as a single node (path = `0`) so that:
  - All files in the project can be analyzed (`analyze`),
  - All files are backed up in `.gnawtreewriter_backups/`,
  - And they can also be edited as text blobs when appropriate.
- This makes GnawTreeWriter a complete project tool (not just for known languages).

Example:
```bash
# Analyze and edit a Dockerfile or README
gnawtreewriter analyze Dockerfile
gnawtreewriter edit Dockerfile "0" 'FROM python:3.11' --preview
```

---

### Named References (Tags)
- New commands: `tag add/list/remove`
  - `gnawtreewriter tag add <file> "<path>" "<name>" [--force]`
  - `gnawtreewriter tag list <file>`
  - `gnawtreewriter tag remove <file> "<name>"`
- `edit/insert/delete` support the shorthand `tag:<name>` in the positional node-path argument:
  - Example: `gnawtreewriter edit main.rs tag:my_function '...'`
- `tag add` validates that the given path exists in the file's AST.
- Tags are stored in the project root: `.gnawtreewriter-tags.toml`

Example:
```bash
# Create a tag
gnawtreewriter tag add test.py "0" "my_function"

# Edit via inline tag
gnawtreewriter edit test.py tag:my_function 'def my_function():\n  pass' --preview

# List tags
gnawtreewriter tag list test.py

# Remove a tag
gnawtreewriter tag remove test.py "my_function"
---

### Batch Operations (Atomic Multi-File Edits)
- New command: `gnawtreewriter batch <json_file> [--preview]`
- JSON-based batch specification for coordinated changes across multiple files
- Supports three operation types: `edit`, `insert`, `delete`
- **Atomic Validation**: All operations are validated in memory before any write occurs
- **Unified Preview**: Show all changes across all files in a single diff
- **Automatic Rollback**: If an operation fails, all written files are restored from their backups
- **Transaction Logging**: Each file operation is logged individually for undo capability

Batch JSON format:
```json
{
  "description": "Human-readable description",
  "operations": [
    {
      "type": "edit",
      "file": "path/to/file.ext",
      "path": "node.path.here",
      "content": "new content"
    },
    {
      "type": "insert",
      "file": "path/to/file.ext",
      "parent_path": "parent.node.path",
      "position": 1,
      "content": "content to insert"
    },
    {
      "type": "delete",
      "file": "path/to/file.ext",
      "path": "node.to.delete"
    }
  ]
}
```

Position values for insert:
- `0` = Top (after opening brace if present)
- `1` = Bottom
- `2` = After properties (QML-specific)

Example:
```bash
# Create batch file
cat > update.json << 'EOF'
{
  "description": "UI theme update",
  "operations": [
    {"type": "edit", "file": "main.qml", "path": "1.1.3.2.0.1", "content": "darkblue"},
    {"type": "insert", "file": "main.qml", "parent_path": "1.1", "position": 2, "content": "radius: 8"}
  ]
}
EOF

# Preview (recommended first)
gnawtreewriter batch update.json --preview

# Apply atomically
gnawtreewriter batch update.json
```

**Benefits for AI Agents:**
- ✅ Perfect for multi-file refactoring and coordinated changes
- ✅ Built-in safety through validation and rollback
- ✅ Simple integration with the existing undo/history infrastructure
- ✅ See [BATCH_USAGE.md](BATCH_USAGE.md) for complete documentation

---

## Documentation & CLI Help Updates
- README: examples and quick commands updated with `tag` and `batch` examples.
- AGENTS.md: recommendations on add-ons (LSP & MCP) as optional extensions; new batch workflow example added.
- ROADMAP.md: status updated to `v0.3.0` and Batch Operations marked as implemented.
- BATCH_USAGE.md: new documentation for batch operations with a complete user guide and examples.
- CLI help updated: `gnawtreewriter tag --help` and `gnawtreewriter batch --help` describe the new commands.

---

## Compatibility & Migration
- No breaking change for known workflows.
- Automation scripts that rely on numeric paths can be made more robust by switching to Named References (tags). Recommendation:
  - Create tags for important target points (`tag add`) and use `tag:<name>` in scripts.
- By using tags, scripts get more stable targets despite minor AST changes (insert/delete above).
- Batch operations provide a safe and powerful option for multi-file automation with built-in rollback capability.

---

## Tests & Quality Assurance
- Unit tests for TagManager, Batch, and other core features exist under `src` (`cargo test` runs all tests — 19 tests passed locally).
- Manual QA: basic workflows tested (analysis, edit, diff, tag add/list/remove, history/restore, batch operations).

---

## Publishing Instructions (for you)
1. Check the contents of this file.
2. Create a draft release in your Git host (the tag `v0.3.0` already exists).
3. Copy the contents of this file as release notes and mark the release as **Draft** until you are ready to publish.
4. (NOTE: We are not publishing to crates.io yet, per your wish — pending.)

---

## Thanks & Acknowledgements
- Thanks to the tester from Gemini CLI who helped us identify areas for improvement.
- Thank you for the collaboration — these improvements make GnawTreeWriter both safer and more useful in real AI-driven development flows.

---

**NOTE:** This is a release-notes file (DRAFT). Whenever you want, I can create the GitHub release draft for you or publish it (if you give the go-ahead).
