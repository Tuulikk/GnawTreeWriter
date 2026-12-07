# GnawTreeWriter (GTW) — flyttad (injiceras inte längre)

Denna fil togs 2026-12-07 bort ur OpenCode:s instructions-array
(`~/.config/opencode/opencode.jsonc`) — dess innehåll slogs samman in i
`GTW_INSTRUCTIONS.md` så att GTW-instruktioner inte injiceras dubbelt.
GTW-instruktioner finns nu i:

- **`GnawTreeWriter/GTW_INSTRUCTIONS.md`** (repo-root — den enda filen som
  injiceras): Code Mode-routing, "När GTW — inte edit", verktygstabellen
  (50 GTW-verktyg) och kärnprinciper.
- **`GnawTreeWriter/docs/GTW_REFERENCE.md`** (läs vid behov): anropsrecept,
  char-boundary-panik-notis, full verktygskatalog, parametertabell, fällgropar.
- Skillen `gnawtreewriter` (auto-injiceras vid edit-intent i kod).

Kontraktstestet `integration_mcp_instructions_listed` (repoets
`tests/mcp_integration.rs`) äger kraven mot `GTW_INSTRUCTIONS.md`.