# GnawTreeWriter (GTW) — AST-medveten kodeditering

GTW:s 50 MCP-verktyg nås i OpenCode **endast via Code Mode-katalogen**
(`execute` + `search`) — direkta `gnawtreewriter_*`-anrop finns inte längre
(sedan 2026-10-15). Verktygen är friska och nåbara; anropskonventionen ändrades.

## Anropsrecept (inuti `execute`-verktyget)

```js
// hela arbetskedjan i ETT execute-anrop:
const skel = await tools.gnawtreewriter.get_skeleton({ file_path: "src/cli.rs", max_depth: 2 });
await tools.gnawtreewriter.edit_node({ file_path: "a.rs", node_path: "35.2.105", content: "fn x() {}" });
```

- Saknas namespace `gnawtreewriter` i katalogen → servern är nere:
  `opencode api post /api/experimental/mcp/gnawtreewriter/connect`.
  Verktygen kommer tillbaka i **nästa** session; till dess gäller CLI-binären
  `gnawtreewriter` (samma kommandon, inget Code Mode-beroende).
- Inga shell-escaping-fällor på den här vägen — content är nativa JS-strängar.
- Char-boundary-panik (å/ä/ö i felmeddelandet)? Kolla **den körande binärens ålder först**:
  `gnawtreewriter --version` + `ls -l ~/.cargo/libexec/gnawtreewriter` mot repo-CHANGELOG.
  En stale binär kan föregå utgivna UTF-8-fixar (bevisat 2026-10-28: 0.18.0 höll en fixad
  bugg vid liv i 3 veckor; `scripts/build-gpu.sh` + MCP-reconnect löste det). Verklig panik
  i aktuell källkod: fallback till edit-verktyget och logga i `GTW_MCP_ISSUE_LOG.md`.

## När GTW — inte edit

| Situation | Verktyg |
|---|---|
| Ändra funktion/klass/namngivet block i AST-stödd fil (.rs .py .ts .tsx .js .jsx .go .java .c/.cpp .zig .php .css .qml m.fl.) | **GTW** (`edit_node`/`semantic_edit`) |
| Strukturell insättning, rename, flytt, multi-fil batch | **GTW** (`insert_node`/`move_node`/`batch`) |
| "Var är X implementerat?" utan filnamn | **GTW** (`sense`/`search_semantic`) |
| Prosa (README, CHANGELOG, doc), comments-only-ändring | edit/write räcker |
| Filtyp GTW inte stödjer | edit/write |

**Diagnostisk kedja:** `get_skeleton` → `sense`/`search_nodes` → `read_node` →
`edit_node` (`preview_edit` vid riskfull ändring) → verifiera (`cargo check`/test)
→ `undo` vid fel.

**Eskalering:** ett GTW-fel → EN omväg, gå vidare, logga sedan i
`GTW_MCP_ISSUE_LOG.md` — aldrig blinda retries, aldrig tysta fallbacks.

Fullständiga recept, felmeddelandestabell och fallgropar: skillen
`gnawtreewriter` (auto-injiceras vid edit-intent i kod).
