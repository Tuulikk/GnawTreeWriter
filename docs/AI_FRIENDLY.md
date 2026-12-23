# GnawTreeWriter AI-Friendly Features

## Quick Reference

### Token-Aware Analysis
```bash
gnawtreewriter analyze src/main.rs --format summary
# Shows estimated tokens per file with context window warnings
```

### Code Compression
```bash
gnawtreewriter compress src/main.rs --stats
# Replaces function bodies with ⋮---- placeholders (~70% reduction)
```

### Project Packing
```bash
gnawtreewriter pack . --compress --format markdown
gnawtreewriter pack src/ --include rs,py --instructions "Focus on auth"
# Packages entire project with token counts and optional compression
```

### Intelligent Context Curation
```bash
gnawtreewriter curate "authentication login" --max-tokens 5000
gnawtreewriter curate "database" --strategy recent
# Selects only relevant files instead of dumping everything
```

### Secret Detection
Secrets are auto-detected and redacted in pack output.
Supports: AWS keys, GitHub tokens, JWT, private keys, Stripe, and more.

## MCP Tools

All features available as MCP tools:
- `compress` - Compress a file
- `pack` - Package entire project
- `curate` - Intelligent file selection
- `code_index` - Structure layer: refresh (incremental SQLite store), query (`kind: items | relations | symbols`, `path_prefix` filter), check (content-hash gate over the committed code-index.md)

## Capability Ladder

Tools degrade, never die — and name the level that answered (`level`
field in sense/search_semantic responses; `doctor` reports it):

- **baseline** — parse/AST/edit/quick-*: always available, no setup.
- **structure** — code-index store + knowledge graph (entities/relations/
  symbols): always available when tree-sitter parses; the store is built
  by `code-index --db` (refresh) and read by impact/blueprint/doctor.
- **semantic** — sense/search_semantic with real ranking: needs the
  bge-base model (`gnawtreewriter ai setup`) and a built index
  (`index_project`). Missing either → those tools DEGRADE to lexical
  matches and say so (`level: structure`, `degraded: true`, reason named).

## Integration with AI Agents

### Claude Code
```json
{
  "mcpServers": {
    "gnawtreewriter": {
      "command": "gnawtreewriter",
      "args": ["mcp", "stdio"]
    }
  }
}
```

### Usage in Prompts
```
Use gnawtreewriter to curate context for this task:
gnawtreewriter curate "implement user authentication" --max-tokens 4000

Then analyze the curated files:
gnawtreewriter analyze <file> --format summary
```
