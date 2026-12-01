# Rapport: Varför modeller undviker GTW på Markdown (och varför quick_replace + grep följer)

**Datum:** 2026-12-01
**Uppdrag:** Undersöka varför Inkling 2 Mini (och molnmodeller) uppfattar att GTW inte gäller
Markdown-filer, varför quick_replace väljs, och varför grep används direkt efteråt.
**Metod:** Källkodsläsning (skills, hooks, verktygsbeskrivningar, parser/index-kod) + live-mätning
mot den körande MCP-daemonen. Varje påstående nedan har ett kommando/utskrift eller fil:rad.

---

## Sammanfattning (TL;DR)

1. **GTW stödjer Markdown fullt ut** — parser (tree-sitter-md), skeleton, read_node,
   search_nodes, locate-by-name och edit_node fungerar. Detta är **mätt, inte antaget** (nedan).
2. **Men hela upptäckts-/sök-/påminnelsekedjan är blind för Markdown:**
   strukturindexet (`code_index`), vektorindexet (`sense`), `curate`, `explore`,
   `state` och nudge-hooken har alla extensionlistor utan `md`.
   En modell som frågar "var finns X?" eller "vilka filer ska jag läsa?" får **aldrig**
   en markdown-fil som svar — av alla GTW-verktyg.
3. **Det finns också explicita "emot"-signaler**, som användaren misstänkte:
   AGENTS.md beslutstabell ("Editing prose, README, CHANGELOG → text tools are fine"),
   "code"-språket i nästan alla verktygsbeskrivningar, och att varken guide-katalogen
   eller skill-triggerna nämner markdown/prose.
4. **Därför är Inkling 2 Mini:s beteende rationellt givet ytan:** quick_replace är det
   enda GTW-verktyg som *känns* som ett textverktyg (och det är det enda som nämns för
   textnivå-edits i guide-väljarraden), och grep är den **enda sökning som överhuvudtaget
   ser markdown** eftersom GTW:s egna index exkluderar det. Beteendet är en signal om
   var ytan är blind — inte bara modellsvaghet.
5. Nyans på "quick_replace är nödlösning": för **kod** håller bilden (strukturell
   adressering är säkrare). För **prosa** är textnivå ofta rimligt — och Inkling valde
   åtminstone quick_replace **med** syntaxgrind + undo-spår i stället för rå edit.
   Det som saknas är att den då får det strukturella alternativet presenterat (sektioner är
   adresserbara noder!) — det gör den inte idag, för ingen radar pekar dit.

---

## 1. Vad GTW faktiskt klarar på Markdown — mätt live

| Test | Anrop | Resultat |
|---|---|---|
| Parser finns | `src/parser/markdown.rs` | tree-sitter-md, ext `md`/`markdown` registrerade (mod.rs:491) |
| Skeleton | `get_skeleton {file_path:"CHANGELOG.md"}` | **200 noder**, sektioner namngivna: `0 [section] [Unreleased]`, `0.2 [section] Added — quick_insert …` |
| Läs sektion | `read_node {"0.1"}` | Exakt sektionskällan, 8 rader, ingen fil-dump |
| Sök i fil | `search_nodes {"CHANGELOG.md","quick_insert"}` | **21 träffar** med nodvägar — markdown-sökning på nodnivå fungerar |
| Adressera vid namn | `locate {name:"[Unreleased]"}` | `resolved by name: node 0 [section] [Unreleased]` |
| Adressera vid namn (variant) | `locate {name:"Unreleased"}` | **E_NOT_FOUND** — namnet är rubrikens råtext *inklusive skiljtecken* |

Sektioner och rubriker namngavs explicit för prosa 2026-11-27
(`src/parser/mod.rs:183-204`, `src/core/address.rs:272-276`: *"PROSE HEADINGS ARE
NAMES TOO … an agent maintaining LEARNINGS/färdplan had to count dot-paths"*).
Slutsats: **kapabilitet är inte problemet.** Problemet är att modellen aldrig får
veta att den finns.

### Papercut: namnvisningens tvetydighet
Skelettraden `0 [section] [Unreleased]` går inte att avgöra om klamrarna är
visningsdekoration (som kring `[section]`) eller del av namnet. Svar: de är del av
namnet (rubriken heter bokstavligen `[Unreleased]`). En modell som kopierar
"Unreleased" från skeleton får E_NOT_FOUND och en signal om att "namnadressering
fungerar inte på markdown" — och går tillbaka till textverktyg.

---

## 2. Root causes — varför modellerna drar slutsatsen "GTW = kod"

### RC1 (tungast): Hela index-/sökkedjan exkluderar markdown

| Yta | Källa | Extensionlista | md med? |
|---|---|---|---|
| Strukturindex | `src/core/code_index.rs:247` | rs, py, ts … sh, bash | **nej** |
| Vektorindex (sense) | `src/llm/pipeline.rs:320, 668` | rs, py, js … kt | **nej** |
| curate ("vilka filer ska jag läsa?") | `src/core/curator.rs:83` | rs … hpp | **nej** |
| diff_since/state | `src/core/state.rs:62` | rs … kt | **nej** |
| explore (katalogkartor) | `src/core/explore.rs:127, 240` | rs … cs | **nej** |

Live-bekräftat (andra observationen, M6):

```
code_index {mode:"query", kind:"items", path_prefix:"docs"} →
  files: [], count: 0, query_status.completeness: "complete", index_stale: false
```

`docs/` är full av `.md` — svaret är **0 filer och "complete"**. Det är exakt den
klass M14 varnar för: *0 träffar som ser friskt ut är ett fel, inte ett resultat.*

**Särskilt ironiskt:** kommentaren ovanför listan påstår att den bara innehåller
"extensions that have a REAL parser (src/parser/mod.rs)" — men markdown **har** en
riktig parser i just den registret (mod.rs:491), med bevisat strukturrika träd
(200 noder på CHANGELOG). Kommentar och register går isär; duplicerade listor är
själva buggklassen.

**Konsekvenskedjan för modellen:** "var är X?" → sense/code_index kan aldrig svara
med en `.md`-fil → "GTW täcker inte markdown" → grep blir den enda prosasökningen
som fungerar → vanan befästs.

### RC2: Nudge-hooken triggas inte för markdown

`gnaw-agent-addons/gtw-nudge.js:14`:

```js
const AST_EXT = /\.(rs|py|ts|tsx|js|jsx|mjs|cjs|c|h|cpp|hpp|cc|cxx|java|go|zig|php|css|qml)$/i;
```

Ingen `.md`, `.sh`, `.toml`, `.yaml`, `.json`, `.html`. Nudgen är byggd för att
motverka exakt det beteende användaren ser ("GTW usage collapsed to ~zero", rad 5),
men den sover på alla dokument- och config-filer — och förstärker med sitt tystnad
att "GTW är bara för kod".

### RC3: guide-katalogen saknar markdown-rader

`src/mcp/mod.rs:6743` — 24 situationer, **noll** omnämnanden av markdown/prose/
heading/dokument; samtliga exempel är `.rs`. Mätt live:

```
guide {situation: "edit a heading in a markdown file"} → 20 rader, ingen markdown-rad
```

Substrängfiltret matchar "edit"/"file" mot generiska rader, så modellen får en
katalog där **varje exempel är kod** — kraftfull indoktrinering i fel riktning.

### RC4: SKILL.md — en rad säger rätt, allt annat säger "kod"

- Rad 113 har faktiskt raden: *"Editing Bash / Markdown / TOML / YAML → the SAME
  tools — these are parsed formats"* — men exemplet är `scripts/x.sh`, inte `.md`.
- Själva skill-beskrivningen (rad 3–19, det som hosts matchar för att läsa in
  skillen) säger *"Load before the first **code edit**"* — triggers innehåller
  "edit code", "fix bug", "refactor". En modell som ska redigera README matchar
  aldrig triggerna och läser aldrig rad 113.
- Mindre drift: rad 127 säljer quick-replace som "(CLI)" — MCP `quick_replace`
  finns och är i guide-katalogen.

### RC5: AGENTS.md talar explicit EMOT GTW på prosa (användarens misstanke: riktig)

Beslutstabellen i "Quick Rule for AI Agents":

| Situation | Use |
|---|---|
| **Editing prose, README, CHANGELOG, comments-only** | **text tools are fine** |

Det är det starkaste "emot"-yttrandet som finns, och det står i det dokument som
varje agent i repot läser först. Att den var menad som "text tools är *tillåtna*"
läses av modeller som "text tools är *rätta*".

### RC6: Verktygsbeskrivningarna säger "code" överallt

Detta är det format modeller faktiskt läser (tools/list). Exempel från den live
hämtade katalogen:

- `edit_node`: "Replace the content of ONE AST node … with **new code**"
- `analyze`: "Parse a file and return its full AST … how edit_node/read_node target **code**"
- `sense`: "Search for **code** semantically using AI"
- `get_skeleton`: "outline of a file's definitions (**functions, structs, impls**)"
- `insert_node`: "Insert **new code** …"

Endast `move_node` nämner Markdown ("For Markdown reordering, name the SIBLING
section…"). En liten modell som Inkling 2 Mini, som litar nästan uteslutande på
beskrivningar och guide (den läser inte 253 rader SKILL.md), mönstermatchar
"code" → "gäller mig inte".

---

## 3. Varför quick_replace, och varför grep direkt efteråt

### quick_replace
1. **guide-väljarraden legitimerar den:** "exact-text swap = quick_replace".
   För prosa känns *alla* edits som exact-text swaps — katalogen pekar alltså på
   quick_replace för praktiskt taget varje markdown-edited.
2. **Den liknar modellernas pretrained Edit-verktyg** (old_string/new_string) —
   minsta friktion, inga nodvägar behövs.
3. **Den är inte farlig:** samma syntaxgrind och undo-spår som edit_node
   (beskrivningen lovar det, och no-match failar högt). Inkling gjorde alltså
   *rätt* GTW-val av de textlika — men den valdes för att ytan inte visade det
   strukturella alternativet: `locate {name: sektionsrubrik}` → `edit_node` på
   sektionen, eller `move_node` för att flytta sektioner.

### grep
1. **GTW:s egna sökindex ser inte markdown (RC1)** — `sense` och `code_index`
   kan *aldrig* svara på en prosafråga, `search_nodes` kräver att man redan vet
   filen. grep är därmed den enda projektvida prosasökningen som fungerar.
   Att välja grep är inte lathet — det är den korrekta slutsatsen av RC1.
2. **Väktarna blockerar inte grep på källkod** (gnawdriver-guard gäller
   datafiler: `.jsonl/.csv/~/ .gnawdriver`), så inget mekaniskt motstånd finns.
3. **Verifikationsvanan:** efter quick_replace grep:ar modellen för att bevisa
   bytet. GTW svarar redan med diff och `diff`-verktyget finns — men det står
   ingenstans i quick_replace-svaret "du behöver inte grep:a; svaret äger diffen".

---

## 4. Rekommendationer (prioriterat)

### P1 — kod (åtgärda blindheten, inte bara dokumentera den)

1. **Härleda extensionlistorna från parser-registret** i stället för att duplicera
   dem på fem ställen. `get_supported_extensions()` finns per parser; en enda
   källa täcker klassen "kommentar säger X, lista säger Y". Minimum: lägg
   `md`/`markdown` i `code_index.rs:247` (bevisat parserad med strukturrika träd).
2. **`pipeline.rs` (vektorindex)**: lägg till `md`/`markdown` så `sense` kan svara
   på prosafrågor. (För toml/yaml/json: mät först — strukturen kan vara mindre
   "item-rik"; md är det säkra, bevisade steget.)
3. **`curator.rs` + `explore.rs` + `state.rs`**: md är ofta *de filer man ska läsa
   först* (README!) — "vilka filer ska jag läsa för auth-flow?" ska kunna svara
   `docs/AUTH.md`.
4. **`gtw-nudge.js`**: lägg `md|sh|toml|yaml|json|html` i `AST_EXT` (eller härled
   från registret), och formatera nudgen filtypsmedvetet för markdown:
   *"GTW: locate sektionen vid namn → edit_node; sektioner är adresserbara."*

### P2 — pedagogik på de ytor modellerna faktiskt läser

5. **guide-katalogen**: lägg till 3 rader —
   - ("Edit a section in a Markdown file (address it by its heading)", locate → edit_node)
   - ("Reorder Markdown sections", move_node)
   - ("Search prose/docs for X in one file", search_nodes)
6. **SKILL.md**: beskrivning/triggers utökas med markdown/dokument ("edit docs",
   "markdown section"); rad 113 får `.md`-exempel; rad 127 uppdateras till
   MCP `quick_replace` (doc drift).
7. **AGENTS.md-tabellen**: "Editing prose, README, CHANGELOG" → *"parsed formats in
   GTW: get_skeleton/locate-by-heading/edit_node work; text tools are the fallback,
   quick_replace (with syntax gate) the floor — never raw sed."*
8. **Verktygsbeskrivningar** (`edit_node`, `sense`, `analyze`, `get_skeleton`,
   `validate`): lägg "code **or parsed documents (Markdown/TOML/YAML)**" — en mening
   per beskrivning når de modeller som aldrig läser skills.

### P3 — finlogg (UX-papercuts som mätts)

9. **locate**: vid E_NOT_FOUND på exakt namn, kontrollera substrängträff bland
   namngivna noder och föreslå: *"no exact name 'Unreleased' — heading '[Unreleased]'
   exists; names are the heading's raw text."*
10. **get_skeleton**: citera namn i svaret (t.ex. `name:"[Unreleased]"`) så att
    visningsklamrar och namnklamrar inte kan förväxlas.

---

## 5. Att städa bort

- **De duplicerade extensionlistorna** (fem+ ställen) är själva roten till problemet — en källa
  i parser-registret tar bort hela buggklassen (se P1:1). Detta är rapportens
  enda "ta bort"-rekommendation av struktur.
- **SKILL.md rad 127 "(CLI) quick-replace"** — inaktuell drift, MCP-verktyget finns.
- Inget verktyg eller hook bedöms skadligt i sig; gtw-nudge är rätt medicin med
  fel täckning, inte fel medicin.

---

## 6. Om Inkling 2 Mini specifikt

Små lokala modeller följer **beskrivningar + guide + hooks** nästan uteslutande,
eftersom de inte har kontextbudgeten att läsa in långa skills. Därför slår P1–P2
extra hårt på dem: samma ändringar som hjälper Inkling att välja
`locate → edit_node` på markdown gör också molnmodellerna mer konsekventa.
Inklings beteende (quick_replace + grep) bör läsas som **telemetri från ytan** —
den följde exakt de ledtrådar systemet gav den.

---

## 7. Issue-logg-poster (klara att lyftas till GTW_MCP_ISSUE_LOG.md)

```
## 2026-12-01 — code_index/sense/curate/state/explore exkluderar markdown trots riktig parser

**Kontext:** undersökte varför modeller (Inkling 2 Mini + moln) undviker GTW på .md.

| Anrop | Parametrar | Förväntat | Faktiskt |
|---|---|---|---|
| code_index | mode=query, kind=items, path_prefix="docs" | docs/*.md som items | files: [], count: 0, completeness: "complete" |
| (motbevis) get_skeleton | file_path=CHANGELOG.md, max_depth=2 | — | 200 noder, sektioner namngivna → parsern ÄR riktig |

**Omväg som användes:** search_nodes (fungerar per fil), grep för projektvid sökning.

**Bedömning:**
- [ ] Använt fel?
- [x] Bugg? (kommentaren "only extensions that have a REAL parser" motsägs av mod.rs:491)
- [ ] Saknad funktion?
- [ ] Under förmåga?

## 2026-12-01 — gtw-nudge triggas inte för .md/.sh/.toml/.yaml

**Kontext:** samma undersökning. AST_EXT (gtw-nudge.js:14) saknar filtyper som GTW
parser och som edit/write ofta används på. Nudgen sover där den behövs mest för
dokument-tyngra projekt.
**Bedömning:** [x] Under förmåga? (täckningslucka, inte bugg i kärnan)
```

---

## 8. Ogjort / provisoriskt

- Har **inte** ändrat någon kod eller hook — rapporten är förslag, ägandeskapet är
  repo-ägarens att disponera. P1-punkterna behöver tester (hermetiska
  fixtures, M12) innan de committas.
- toml/yaml/json som indexkandidater är **omätt** — föreslagna som uppföljande mätning,
  inte som färdiga beslut.
- Inkling 2 Mini:s faktiska promptloggar har inte analyserats — slutsatserna om dess
  beteende härleds från ytans signaler + användarens beskrivning, inte från loggar.
