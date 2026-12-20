GnawTreeWriter MCP-server är registrerad för alla OpenCode-sessioner.
50 GTW-verktyg nås i OpenCode **endast via Code Mode** (`execute` + `search`) —
direkta `gnawtreewriter_*`-anrop finns inte (sedan 2026-10-15). Saknas namespace
`gnawtreewriter` i katalogen → servern är nere:
`opencode api post /api/experimental/mcp/gnawtreewriter/connect`. Verktygen kommer
tillbaka i **nästa** session; till dess gäller CLI-binären `gnawtreewriter`
(samma kommandon, inget Code Mode-beroende).

## När GTW — inte edit

| Situation | Verktyg |
|---|---|
| Ändra funktion/klass/namngivet block i AST-stödd fil (.rs .py .ts .tsx .js .jsx .go .java .c/.cpp .zig .php .css .qml m.fl.) | **GTW** (`edit_node`/`semantic_edit`) |
| Strukturell insättning, rename, flytt, multi-fil batch | **GTW** (`insert_node`/`move_node`/`batch`) |
| "Var är X implementerat?" utan filnamn | **GTW** (`sense`/`search_semantic`) |
| Prosa (README, CHANGELOG, doc), comments-only-ändring | edit/write räcker |
| Filtyp GTW inte stödjer | edit/write |

> Kontraktstest `integration_mcp_instructions_listed`: alla registrerade verktyg
> måste finnas bakticksade i listan nedan; nya verktyg läggs till här samtidigt.

| Steg | Verktyg |
|------|---------|
| Orientera | `guide`, `explore`, `summarize`, `analyze`, `get_skeleton`, `list_nodes` |
| Hitta | `sense`, `search_semantic`, `search_nodes`, `investigate`, `locate` |
| Läsa & claims | `read_node`, `explain`, `validate`, `describe`, `claims`, `describe_queue` |
| Redigera | `edit_node`, `insert_node`, `move_node`, `delete_node`, `preview_edit`, `edit_ask`, `quick_replace`, `quick_insert`, `diff`, `batch`, `undo`, `redo` |
| Semantisk redigering | `semantic_edit`, `semantic_insert` |
| Skapa & laga | `scaffold`, `heal` |
| Historik & status | `history`, `stats`, `doctor` |
| AI-kontext | `compress`, `pack`, `curate`, `diff_since`, `save_state` |
| Indexera | `index_project`, `index_entities`, `index_relations`, `code_index` |
| Lint & regler | `lint`, `add_rule` |
| Skanna | `claim_scan`, `island_scan` |
| AI-rapporter | `get_semantic_report` |

## Kärnprinciper

- **Redigera via AST-nod, aldrig "första träffen" av en sträng.** Nod-sökvägar är
  stabla (radnummer förskjuts vid varje redigering); syntax valideras FÖRE skrivning.
- **Diagnostik kedja:** `get_skeleton`/`analyze` → `sense`/`search_nodes` →
  `read_node` → `preview_edit` (vid risk) → `edit_node`/`semantic_edit` →
  verifiera (`cargo check`/test) → `undo` vid fel. Gissa aldrig radnummer.
- **Välj redigeringsmetod (default-ordning):** namngiven nod/block → `edit_node`
  (med `expect_name`/`expect_kind`); strukturell insättning → `insert_node`
  (`after_node`/`after_name` relativt en nod); avsikt utan nod-sökväg →
  `semantic_edit`/`semantic_insert`; flera filer eller flera steg atomiskt →
  `batch`. `quick_replace`/`quick_insert` är TEXT-NIVÅ-GOLVET — endast för
  literala, unika textankare (en-rads-swap, exakt strängbyte), aldrig standard
  för block, dokumentsektioner eller flerradiga omskrivningar. En strukturell
  förändring genom ett textankare är fel RUTT även om den passerar grindarna.
- **Rutt, inte bara verktyg:** fel RUTT har tre oberoende tecken — stor PAYLOAD
  (> ~60 rader i ett anrop), SERIE (≥ 3 `quick_replace` på samma fil i rad) och
  svaga ANKARE (flerträff, whitespace). Block hör till `edit_node`/`insert_node`/
  `semantic_edit`, multi-steg till `batch`; `quick_insert` är inte automatiska
  svaret — bara för literal, unika rad-ankare. Sätt `expected_matches` när
  antal träffar är intentionellt.
- **`edit_node`/`delete_node` tar `expect_name`/`expect_kind`** — en stale path
  nekas med `E_PATH_STALE` istället för att träffa fel nod.
- **GTW-fel → EN omväg (grep/CLI), gå vidare, logga i `GTW_MCP_ISSUE_LOG.md`.**
  Aldrig blinda retries, aldrig tysta fallbacks.

Detaljerad parametertabell för redigeringsfamilien, fullständiga verktygsbeskrivningar,
fällgropar och diagnostik: **`docs/GTW_REFERENCE.md`** (läs vid behov) + skillen
`gnawtreewriter`.