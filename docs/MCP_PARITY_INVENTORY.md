# MCP-täckning: inventering och rotorsak

**Datum:** 2026-11-27 · **Binär:** 0.26.1 (`21628b3`) · **Verktyg:** `scripts/mcp-parity.py`

Detta dokument svarar på två frågor: *hur stort är gapet?* och *varför blev det så?*
Implementationen följer i separata steg (§5) eftersom varje post kräver ett medvetet
beslut om säkerhet och form.

---

## 1. Den faktiska ytan

| Yta | Antal | Källa |
|---|---|---|
| CLI-kommandon (clap) | **69** | `gnawtreewriter --help` |
| `commands`-registret | **54** | `gnawtreewriter commands --json` |
| MCP-verktyg (`tools/list`) | **45** | live JSON-RPC mot byggd binär |

`commands`-registret är **självt ofullständigt**: 16 clap-kommandon saknas
(`add-component`, `add-property`, `capabilities`, `claim-scan`, `claims`, `commands`,
`debug-hash`, `describe`, `describe-queue`, `examples`, `head`, `heal`, `help`,
`island-scan`, `move`, `wizard`) och ett namn finns bara där (`nodes`).

## 2. Täckningen idag

**35 av 69** CLI-kommandon har en MCP-motsvarighet. 32 saknar, 2 är omappade
(`help`, `status` — `status` motsvarar `doctor`, `help` saknas helt i MCP).

### 2a. Verkliga förmågor som saknas i MCP (högsta prioritet)

Dessa är **funktioner en agent behöver** och som CLI:t redan har fullt ut:

| CLI | Core-implementation | Varför den behövs i MCP |
|---|---|---|
| `quick-replace` | `cli.rs:handle_quick_replace` | **Den vanligaste redigeringen.** Kräver idag hela noden via `edit_node`. Se audit §3.1. |
| `quick-insert` | `cli.rs:handle_quick_insert` | Textankrad insättning utan nod-jakt. |
| `gnaw-refactor` | `core/gnaw_refactor.rs::refactor` (369 rader, rename/extract/move/change_signature) | Riktig AST-refaktorering — **redan byggd**, når bara CLI. |
| `delete` | `Commands::Delete` | `edit_node` kan inte radera en nod. |
| `rename` | **stub** — skriver "Use 'gnaw-refactor --kind rename'" | Ska ersättas av refactor-vägen, inte exponeras som egen. |
| `gnaw-inspect` | `core/inspect.rs::inspect` (514 rader: callers/metrics/orphans/relations/blast) | Strukturell påverkansanalys. |
| `gnaw-blast` | `core/inspect.rs` (Blast-läge) | "Vad går sönder om jag ändrar X" utan code-index-store. |
| `gnaw-find` | `Commands::GnawFind` | AST-sökning över flera filer. |
| `gnaw-graph` | `core/visualizer.rs` | Graf över relationer. |
| `head` | `core/state_head.rs::project/load/verify` (465 rader) | Vilket innehåll är applicerat per fil — temporal store. |
| `redo` | `core/undo_redo.rs` (1 294 rader) | `undo` finns i MCP, `redo` inte — asymmetri i samma par. |
| `restore`, `restore-project`, `restore-session`, `restore-files` | `core/restoration_engine.rs` (451 rader) + `TransactionLog` | Återställning. `undo` finns men de riktade varianterna inte. |
| `diff-to-batch` | `Commands::DiffToBatch` | Konvertera en diff till säker batch. |
| `tag` | `core/tag_manager.rs` (297 rader) | Namngivna nod-referenser; används av `edit --tag`. |
| `clone` | `cli.rs:handle_clone` | Klona struktur till annan plats. |
| `add-component`, `add-property` | QML-specifika | Låg prioritet (smal domän). |

### 2b. Meta/diagnostik som inte behöver MCP (medvetet undantag)

| CLI | Skäl |
|---|---|
| `mcp` | Hanterar MCP-servern — cirkulärt att exponera via MCP. |
| `version`, `commands`, `capabilities`, `examples`, `wizard`, `help` | Upptäcktsyta. `help` **bör** dock finnas (se §3). |
| `ai`, `alf`, `rules` | Konfiguration/underhåll; `add_rule` finns redan som MCP. |
| `session-start` | `undo`/`batch` sköter transaktioner implicit. |
| `blueprint`, `debug-hash` | Utvecklarverktyg. |

## 3. Varför uppdraget inte blev fullständigt

Tre separata orsaker, alla verifierbara:

**3.1 Ingen täckningsgrind fanns.** `tests/mcp_integration.rs` har ett
`integration_mcp_tools_adoption_contract` som kräver att varje *existerande* MCP-verktyg
har unik namn, beskrivning ≥ 100 tecken och ärligt schema. Det finns **inget** test som
jämför MCP-ytan mot CLI-ytan. Ett verktyg kunde alltså saknas i MCP utan att någon grind
blev röd — och gjorde det.

**3.2 Roten är handunderhållna listor i tre lager.** CLI (clap-enum), registret
(`commands`) och MCP (`tool_definitions` + `dispatch`) underhålls var för sig. Registret
har redan drivit 16 poster ifrån clap. MCP:t har drivit 32 ifrån CLI. Ingen av de tre
härleds ur de andra.

**3.3 Prioriteringarna skrevs som "de sex viktigaste".** ROADMAP fas 9 säger
uttryckligen "inte bara prioriteringssexen" om *scheman*, men täckningslistan byggdes
kring sex verktyg (9.1–9.6). `quick-replace`, `gnaw-refactor`, `delete`, `redo` och
`head` föll utanför — och ingen grind saknade dem.

## 4. Parameter- och beteendedivergens (inte bara saknade verktyg)

Inventeringen jämförde också *former*. Mätt:

| Område | CLI | MCP | Bedömning |
|---|---|---|---|
| `edit` | `--node-path`, `--tag`, `--source-file`, `--ask`, `--all`, `--expect-name`, `--preview`, `--force` | `file_path`, `node_path`, `content`, `expect_name`, `expect_kind`, `force` | **MCP saknar** `tag`, `source_file`, `ask`, `preview` (finns som eget verktyg), `all` |
| `analyze` | `--format`, `--recursive` | bara `file_path` | MCP saknar `recursive`; `format` är irrelevant (JSON) |
| `list` | `--filter-type`, `--limit`, `--offset` | `filter`, `max_depth` | **Olika semantik**: `filter_type` (substräng) vs `filter`; CLI har `limit/offset`, MCP har `max_depth` |
| `lint` | `--pattern`, `--language`, `--fix`, `--preview` | samma + `rule_id`, `rules_file`, `severity` | MCP **rikare** — bra |
| `undo` | `--steps`, `--preview`, `--files` | samma | paritet |
| `doctor` | full | full | paritet |

**Säkerhetsmekanismer:** MCP:s `edit_node` har `expect_name`/`expect_kind` (B1) och
`force`, plus stale-build-refusal på `undo`/`code_index`-skrivningar. CLI:t har
`--expect-name` men **inte** stale-build-vakten. Det betyder att den *säkrare* vägen
idag är MCP — vilket är värt att behålla när nya verktyg läggs till, inte späda ut.

## 5. Plan (ordning = risk)

Varje steg återanvänder en befintlig core-funktion. **Ingen ny implementation av samma
funktion** — MCP-handlern ska vara ett tunt skal över `core::*`, precis som `lint`
(9.1) och `doctor` (9.5) redan är.

1. ✅ **Grinden först.** `tests/mcp_parity.rs` läser clap-ytan (`Cli::command()`),
   `commands`-registret och `tools/list` + dispatch, och failar på divergens i båda
   riktningar. Varje CLI-kommando måste ha ett beslut: `Mcp("tool")` eller
   `Exempt("orsak")`. Bevisat att den fångar regression (testade en medveten typo →
   rätt felmeddelande). Körs i `validate.yml`.
2. ✅ **`quick_replace`** — den vanligaste redigeringen och agentens enda sakliga
   invändning (audit §3.1). Delad kärna: `core::text_edit::apply_text_replacement`,
   som **både** CLI:s `quick-replace` och MCP:s `quick_replace` anropar. 6 enhetstester
   + E2E över MCP (upptäckbar, anropbar, korrekt tillämpad, avvisar fel antal).
3. ⬜ `quick_insert`, `delete`, `redo`, `head` — små, väl avgränsade, core finns.
4. ⬜ `gnaw_refactor` (extract/move/change_signature — rename is exposed as
   `rename_symbol` in 0.29.0), `gnaw_inspect` (callers/metrics/orphans/relations/blast), `gnaw_blast`, `gnaw_find`.
5. ⬜ `restore*` (fyra varianter) — kräver omtanke om säkerhet (skrivningar mot
   historik), samma stale-build-vakt som `undo`.
6. ⬜ `tag`, `clone`, `diff_to_batch`, `gnaw_graph`.
7. ⬜ `help` — `guide` finns, men `help` är namnet agenter gissar (audit §3.4).
8. ⬜ `analyze.recursive`, `list` limit/offset — parameterparitet.

Status: **35 → 36 av 69 CLI-kommandon täckta** (46 MCP-verktyg). Resten är antingen
medvetet undantagna med skriven orsak (metayta, QML-specifika) eller listade ovan som
kvarvarande arbete. Grinden gör att ingen av dem kan glömmas tyst igen.

## 6. Vad som INTE ska göras

- **Inte** exponera `mcp`, `version`, `commands`, `wizard`, `alf`, `ai` som
  MCP-verktyg. De är cirkulära eller konfiguration.
- **Do not expose the legacy CLI `rename` stub as an MCP tool.** As of 0.29.0
  the AST refactor rename path is exposed as `rename_symbol` (MCP + CLI
  `rename-symbol`), backed by `core::gnaw_refactor::rename_symbol`.
- **Inte** göra MCP-ytan till en spegel av CLI:ts flaggsoppa. Varje verktyg får det
  schema som *behövs*, och där MCP är striktare (B1, stale-build) behålls det.
