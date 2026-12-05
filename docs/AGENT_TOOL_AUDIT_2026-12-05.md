# GTW-verktygsaudit 2026-12-05 — inventering, beslutsmodell, felklasser, ansvarsfördelning

**Beställare:** ägaren. **Omfattning:** full verktygsaudit + fem kompletterande
undersökningsområden, utlöst av det akuta fallet (Qwen 4-session i Gnaw Audio
Explorer, stoppad efter ≥8 misslyckade `quick_replace`-anrop). **Metod:** egna
GTW-/gnawdriver-/GnawRelay-anrop (dogfooding = evidens), `opencode.db` via
`gnawdriver db-surf`, projekttelemetri, tidigare audit
`AGENT_GTW_ADOPTION_AUDIT_2026-11-26.md` (byggs vidare på, dupliceras inte),
tre subagenter (kodimplementation, kodhistorik, dokdrift).

**Evidensnivåer:** `[M]` mätt (utskrift finns) · `[R]` rekonstruerat ·
`[A]` antagande. **Språk:** prosa på svenska, kod/JSON/nycklar på engelska
(AGENTS.md övergångsregel).

> **Komplelementsleverans:** `docs/tool-selection-matrix.json` — kompakt
> maskinläsbar verktygsvalsmatris (beslutsregler, edit-val, felklasser +
> motåtgärder, preventivkontroller, mäthookar). Detta dokument är dess prosa-
> underlag. Matrisen är en beslutsassistent, inte en ersättning för
> `GTW_INSTRUCTIONS.md` (den auktoritativa 50-verktygsytan).

---

## 0. Sammanfattning

1. **Det akuta fallet är utrett. Unicode-hypotesen är avkrävd.** `[M]` Svenska
   tecken (em-dash, å/ä/ö) matchade felfritt i både lyckade och misslyckade
   anrop. Verklig orsak = tre felklasser: gamla ankare, identiska old/new, fel
   träffantal. GTW:s garde functionerade som designat — ingen fel write skedde,
   varje felmeddelande var precist och handlingskraftigt. Modellen följde inte
   "re-read the file"- rådet och prompade tills sessionen dog. (Avsnitt 4.)

2. **Gapet som har etablerat sig: felklasserna är inte maskinläsbara.** `[M]` Kärnan
   har redan en strukturerad `TextEditError` enum (fem varianter) vars doc
   explicit säger att MCP-lagret ska kunna bifoga en error code per klass.
   MCP-lagret krossar dock alla fyra avvisningsklasserna till EN kod
   `E_TEXT_REPLACE_REFUSED`. Agenter tvingas tolka fritext för att skilja
   "ankaret är fel" från "bytet är identiskt" från "antalet stämmer inte" —
   var och en av dem har olika motåtgärd. (Avsnitt 5.)

3. **Annars är verktygytan sund.** `[M]` Alla 50 MCP-verktyg är reala,
   dispatchas från en `match name` och delegerar till samma `core::`-funktion
   som CLI:n — tunna adaptorer, inga tysta stubbar. CLI↔MCP-paritet är
   kontraktssäkrade av `tests/mcp_parity.rs` (69 CLI-kommandon klassade
   `Mcp(tool)` eller `Exempt(reason)`). Felkodregistret `docs/ERROR_CODES.md`
   är append-only och synkas av test. Guidens kunskapskälla är en
   kompilattidskonstant som test förhindrar ruttna i. (Avsnitt 1, 3.)

4. **Dokdrift finns men är begränsad och känd.** `[M]` Verktygrekrysnar i
   live-dok: GTW_INSTRUCTIONS 50 / SKILL.md 37 / README 54 / MCP_PARITY 69 CLI.
   GTW_INSTRUCTIONS är den senaste ytan; SKILL.md och README är inaktella.
   Ingen fil deklarerar vilken räkning som är "sann". (Avsnitt 3.3.)

5. **Ansvarsfördelningen är redan kartlad i GnawRelay (RM-GR-912/913) — den
   här auditen matar den.** `[M]` RM-GR-912 väntade på exakt denna audits
   resultat för gap_1a246bbe8a8b2bbdd3916ad6d60; RM-GR-913 har kedjan
   verktygsfel→feltyp→sökning→upprepning→stöd→eskalering→återhämtning. Denna
   audit levererar grundorsaken + felklassdesignen + mätbarheten dit.
   (Avsnitt 7.)

---

## 1. Verktygsinventering och användningsområden

### 1.1 Ytan: 50 MCP-verktyg, alla reala `[M]`

Verifierat av code-digger-subagenten mot källan: dispatched from a single
`match name` i `process_request` (`src/mcp/mod.rs:776–1461`), varje gren
delegerar till samma `core::`/`llm::`-implementation som CLI:n. MCP-lagret
tillför argumentvalidering, stabla felkoder, staleness/paging/clamp-annotering
och garde-logik (B1 identitetskontroller, root-guards, stale-write-refusal) —
**det är en tunn adapter, inte en omimplementation.** Inga tysta stubbar i
default-byggen; enda icke-funktionella vägar är explicita `#[cfg]`-fallbacker
som returnerade styrda fel (`E_MODEL_UNAVAILABLE` utan `ai`/`mamba`).

Kategorier (fullständig lista i `docs/tool-selection-matrix.json`):

| Klass | Verktyg | Användning |
|---|---|---|
| Orientera | guide, explore, summarize, analyze, get_skeleton, list_nodes | förstå struktur före ändring |
| Hitta | sense, search_semantic, search_nodes, investigate, locate | hitta mål utan filnamn |
| Läsa | read_node, explain, validate | exakt innehåll / syntaxgate |
| Beskriva | describe, claims, describe_queue | L2-modellbeskrivning (valfri berikning, aldrig en grind) |
| Redigera | edit_node, insert_node, move_node, delete_node, preview_edit, edit_ask, quick_replace, quick_insert, diff | validerad precision |
| Semantisk redigering | semantic_edit, semantic_insert | avsikt utan sökväg |
| Koordinera | batch, undo, redo | atomärt multi-fil / återhämtning |
| Skapa & laga | scaffold, heal | ny fil / parse-reparation (heal lagar BALANS inte STRUKTUR, M9) |
| Historik & status | history, stats, doctor | vad ändrades / är GTW frisk |
| AI-kontext | compress, pack, curate, diff_since, save_state | token-medveten analys |
| Indexera | index_project, index_entities, index_relations, code_index | strukturgf / kunskapsgraf |
| Lint & regler | lint, add_rule | mönsterlintning / egna regler |
| Skanna | claim_scan, island_scan | doc-claims mot store / pub-ytor utan koppling |
| Rapporter | get_semantic_report | kodkvalitetsrapport med källcitat |

### 1.2 Paritet CLI↔MCP↔dok `[M]`

`tests/mcp_parity.rs` är det auktoritativa kontraktet: alla 69 CLI-
underkommandon klassas `Mcp("tool")` eller `Exempt("reason")`, och fyra gate-
test tvingar (a) varje CLI-kommando beslutat, (b) varje Mcp-mål annonserat OCH
dispatchat, (c) schemas↔arms överens i båda riktningarna, (d) inga
bindestStreks-nätra verktygsnamn. Dispatch-name-listan är kompilatorkontrollerad.

**Dokdrift (docs-digger, mätt):**

| Källa | Verktygrekning | Status |
|---|---|---|
| `GTW_INSTRUCTIONS.md` | 50 | **senaste ytan — auktoritativ** |
| `SKILL.md` (root) | 37 (":60") | inaktuell |
| `README.md` | 54 | inaktuell; guide/locate/describe_queue/claim_scan/island_scan saknas |
| `docs/MCP_PARITY_INVENTORY.md` | 69 CLI / 45–46 MCP | parity-gap; 16 kommandon saknas i registry |

Ingen fil deklarerar vilken verktygrekning som är "sann". `GTW_INSTRUCTIONS.md`
ägs av kontraktstestet `integration_mcp_instructions_listed` (varje
registrerat verktyg måste finnas i tabellen) — därför är den-ytan den som
aldrig glipper. SKILL.md/README driver inte ett sånt test.

### 1.3 Användningsstatistik `[M]`

Från tidigare audit (2026-11-26, `opencode.db`): 1 080 GTW-anrop / 33
sessioner; bimodal — 9 sessioner fastnade efter 1 anrop; **91 % av anropen
skedde i sessioner som började med ett strukturellt verktyg**. Skillen är en
proxy för startpunkten. `edit_node` 278 (mest used write), `quick_replace`
endast 4 — alltså var quick_replace nästan oanvänd vid förra mättillfället;
Qwen-fallet (66 anrop) är första stora bruket och avslöjade felklassgapet.

Från gnawdriver `tools_usage`: 24 483 logiska anrop totalt; 49 verktyg
never_used; `db_surf` 9 510 anrop (snitt 810 KB); `exec_api` 2 902/84 fel.

---

## 2. Beslutsmodell — vilket verktyg för vilket behov

### 2.1 Beslutstabellen (prosa)

Grundregeln: **struktur före text, namn före gissning, validering före
skrivning.** `[M]`

| Fråga/behov | Först | Sedan | Fel väg |
|---|---|---|---|
| "Var är X implementerat?" (utan filnamn) | `sense` | `code_index`, `search_nodes` | `grep -rn` (träffar anrop/kommentarer/strängar lika gärna) |
| "Vad innehåller filen?" | `get_skeleton` | `analyze` | `cat` (2000 rader för att se 12 signaturer) |
| "Exakt nod för rad/namn" | `locate` | — | gissa `node_path` ur minnet (stale) |
| "Läs en funktion/sektion" | `read_node` | — | läs hela filen |
| "Syntaxgate före ändring" | `validate` | — | editera och upptäck sedan |
| "Vad påverkas om jag ändrar X?" | `code_index impact` | `code_index touches` | gissa / läs hela repot |
| "Vilka filer spelar roll för uppgift Y?" | `curate` | `investigate` | läs allt |
| "Vilket verktyg för ändringen?" | `guide situation=edit method` | — | välj quick_replace av vana |

### 2.2 Edit-val — metodvalet avgör misslyckandetrycket `[M]`

Det akuta fallet visar att **verktygsvalet är den enda avgörande parametern
för om en redigering blir en loop eller inte.** Mätning ur Qwen-sessionen:
`quick_replace` 66 anrop / 10 fel; `read_node` 128/61 (48 % fel — ankaret lästes
in men matchade inte); `edit_node` 46/9. Sessionens sista två `quick_replace`
**lyckades** — via `mechanism:"cli"`, dvs. efter byte till CLI-ytan.

| Ändringsbehov | Rätt verktyg | Varför | Fälla |
|---|---|---|---|
| Exakt textbyte, ändring < nod | `quick_replace` | text-FLOOR, ingen nodväg behövs; syntaxgate + undo | ersätter ALLa förekomster; loopa aldrig ett byte vars new text innehåller old text |
| Radinsättning efter mönster | `quick_insert` | anchor är REGEX per rad; `unique:true` nekar bulk-landning | escape meta-tecken; `literal:true` för exakt text; content lander EFTER matchad rad (sibling-append-fälla) |
| Ändra en namngiven nod | `edit_node` | målet kan inte tyst mismatcha; `expect_name`/`expect_kind` ger stale-path-garde (E_PATH_STALE) | måste skicka HELA nodinnehållet |
| Strukturell insättning | `insert_node` | `parent_path`+`position`; 0=prepend, 1=append | två högsta slots onåbara per design |
| Avsikt utan sökväg | `semantic_edit` | GTW hittar noden; svaret bär confidence + kandidater | verifiera `semantic_match` innan lita på det |
| Flera filer atomiskt | `batch` | alla-eller-inga; valideras före skrivning | specen måste vara en FIL (BATCH_USAGE.md); `file`-nyckeln meaningspec + per-op-mål |
| Riktigt radera nod | `delete_node` | `edit_node` med tomt innehåll lämnar containern | samma B1-garde |

**Nyckelinsikt:** `quick_replace` är rätt för mekaniska multi-site-byten men
**fel när ändringen hör till en namngiven nod** — då är `edit_node` bättre
eftersom det inte kan missa. Qwen-sessionen blandade de två: den använde
`quick_replace` för strukturella ändringar vars ankare bleknade fort.

### 2.3 Maskinläsbar matris

`docs/tool-selection-matrix.json` bär: `decision_rules` (behov→verktyg),
`edit_choice` (ändringsbehov→verktyg→fälla), `tool_classes` (14 klasser),
`error_recovery` (6 felklasser med signal/orsak/motåtgärd/agentdom/never),
`preventive_checks_before_edit` (5 kontroller med ägare), `measurement_hooks`
(befintliga + föreslagna fält).

---

## 3. Historik — vad som redan hänt (subagentsamidlat)

### 3.1 Dupa/olydliga incidenter (explore-subagent, git + issue-loggar) `[M]`

| Incident | Datum | Klass | Status |
|---|---|---|---|
| `move_node` duplicerade hel fil | 11-27 | root-guard nu `E_MOVE_WOULD_DUPLICATE` | åtgärdad |
| MCP undo/batch-stubs ljög "Undo executed" (hårdkodade stubbar `src/mcp/mod.rs:740-745`) | 10-04 | riktiga handlers nu | åtgärdad |
| Fynd #14: quick-replace "✓ applied" 0 bytes | — | garde i binären nu | åtgärdad |
| "Resurrection"-mystiken | — | test som spelade transactions mot riktiga repot (icke-hermetiska tester) | åtgärdad (hermetiska fixtures) |
| tree-sitter-rust 0.24.0 `&raw`-parsebugg | — | dep-bugg, fix 0.24.2 | åtgärdad |
| `sense` svarade från fel tree ($HOME-root) | 11-10 | root-vakt nu | delvis (förälderkataloger med flera repon + CLI-vägen saknar vakt) |
| `edit_node` remnant degenerate span | 11-16 | — | utredd |
| Obegränsade payloads dödade MCP-servern | 11-18/20 | clamp/paging nu | åtgärdad |
| `quick_insert` universal match 15 774 inserts (GLM-5.3-flash) | 11-29 | universal-match-vakt + regressionstest | åtgärdad |
| batch-ärende (spec måste ligga i FIL; "- file: Missing key" kryptiskt) | 12-05 | **öppen — M13-disposition krävs (avsnitt 11)** | offen |

Git-historik: 836 commits, nov 2026 = 414; fix≈feat; 75 code-index-refresh-
commits. Search-logg endast 7 rader; ingen `prior_failures`-rad på disk trots
source-stöd (doc-vs-data-drift). `code_index.db` 60,6 MB (från 6,1 MB 11-10).

### 3.2 Modellobservationer (explore-subagent) `[R]`

- **Ornith:** noll träffar (semantic-kanalen).
- **GLM:** `semantic_insert`-misplacering @0.84; `quick_insert`-incidenten (ovan).
- **Qwen3.5-0.8B via Cera:** vinner read-uppgifter, `propose_edit` fel rad,
  loops på `expand_query_terms`.
- **Qwen 4 35B (det akuta fallet):** se avsnitt 4.

### 3.3 Dokdrift (docs-digger) `[M]`

Se avsnitt 1.2. Ytterligare: ROADMAP är åldrad före v0.10; den auktoritativa
planen är `CODE_INDEX_SQLITE_DESIGN.md` + CHANGELOG. Båda edit-dokumenten
(`GTW_INSTRUCTIONS.md`, `SKILL.md`) är struktur-först (quick_replace = FLOOR,
aldrig default). Gaps: ingen fil deklarerar sann verktygrekning; README-tyst-
nadens frånvaro är odokumenterad; guide-läges-idén parkerad utan
återbesöksdatum; ingen quick_replace-missbruksmätning i stor skala före detta
fall.

### 3.4 Implementationen är sund (code-digger) `[M]`

- Dispatch: en `match name` (`src/mcp/mod.rs:776`), 50 grenar, okänt verktyg →
  `METHOD_NOT_FOUND`. Post-dispatch: staleness → paging → clamp, fast ordning.
- Varje handler anropar delad `core::`/`llm::`-funktion (samma som CLI).
- Felkonventioner: `tool_error_code` med append-only koder i `ERROR_CODES.md`,
  synkas av `integration_error_codes_documented`. Två tvingade policyer:
  (a) varje fel bär guidance (rå `e.to_string()`-passthrough förbjuden av
  `integration_error_strings_carry_guidance`); (b) honesty-markörer
  (staleness, delivery complete/capped/truncated, `query_status`, "noll
  träffar är ett fynd, aldrig tystnad").
- `guide` har ingen dynamisk kunskapskälla — den serverar
  `GUIDE_SITUATIONS`-konstanten (~30 rader), rot-förhindrad av
  `integration_mcp_phase10_surfaces`.
- **Latent risk (code-digger, otestad):** `index_project`-dispatch/schema är
  `#[cfg(feature = "ai")]` men `dispatched_tool_names_for_test` enumerar det
  villkorslöst — i ett `--features mcp`-utan-`ai`-testförlöp skulle
  `schema_and_dispatch_agree_in_both_directions` faila. Default-features
  inkluderar `ai`; CI:s no-default-features-lede kompilierar parity-filen till
  ingenting. Latent, inte observerat failande.

---

## 4. Det akuta fallet — Qwen 4-session i Gnaw Audio Explorer

### 4.1 Område 1: Unicode-hypotesen är avkrävd `[M]`

**Påstående som avkrävdes:** "Unicode-tecken (em-dash, å/ä/ö) i ankare gör
`quick_replace` misslyckas." **Resultat: AVKRÄFDAT.**

Bevis — lyckade anrop med Unicode i Gnaw Audio Explorer (ur `session_part` i
`~/.local/share/opencode/opencode.db`, session
`ses_dc1b1734bffeTI6buozAKiX8gP`, "Continue project", qwen4-35b-a3b-ud-q4_k_xl,
2 114 meddelanden, aktiv 3–5 dec, dog 14:42):

| Datum | Ankare (exempel) | Tecken | Resultat |
|---|---|---|---|
| 4 dec | `HANDOVER-LATEST.md` (stort byte) | em-dash + å/ä/ö | **LYCKADES** (+1102, +713 bytes) |
| 5 dec | `"Trigger/NoteGenerator — ej migrerade (2026-12-04):"` | em-dash | **LYCKADES** (1 occurrence, +3 bytes) |
| 5 dec | `"båda är\n kontroll/event-generatorer"` | å + newline | **LYCKADES** |
| 5 dec | `"neutral gain-nod"` | ö | **LYCKADES** |

Svenska tecken matchade filen felfritt. Grundade tecken är ALLtså INTE orsaken
till misslyckandena. (Detta skiljer sessionsspecifik mätning från generella
slutsatser om Unicode-hantering: detta bevisar att *dessa* ankare matchades;
det bevisar inte att GTW saknar Unicode-buggar generellt — men det fanns inget
spår av sådan i dessa data.)

### 4.2 Verkliga felklasser `[M]`

Tre felklasser, ingen Unicode:

1. **`search text not found` (stale anchor):** ankare tagna ur minnet; filen
   hade redan självändrats (egen tidigare edit, fmt, eller annan agent).
2. **`replacement is identical to the search text`:** identiska old/new — en
   probe, eller ett no-op-omförsök.
3. **`expected 5 occurrence(s) but found 8`:** `expected_matches` stämmer inte
   mot verkligheten; ankaret är inte vad modellen tror.

Dessutom ett paramateringsfel tidigare (4 dec): `oldString` vs `old_string`
(camelCase vs snake_case). GTW fångade korrekt ("Invalid arguments"), modellen
fixade på 8 sekunder — det är så här det ska fungera.

### 4.3 GTW:s garde fungerade — modellen följde inte råden `[M]`

Varje felmeddelande var precist och handlingskraftigt (se `text_edit.rs`
Display-impl, avsnitt 5). Ingen fel write skedde. Men modellen följde inte
"re-read the file"- rådet — den prompade samma anrop i ändring av old/new tills
sessionen dog 14:42. Telemetri: 10/66 `quick_replace`-fel; session_parterna
bär full feltext, så en detector kan klassa dessa.

**Slutsats:** verktyget skyddade korrektheten men kunde inte bryta loopen,
eftersom (a) felklasserna inte var maskinläsbara (avsnitt 5) och (b) ingen
yttre tröskel fångade upprepningen (RM-GR-913, avsnitt 7).

---

## 5. Område 2: Maskinläsbara felklasser istället för fritextstolkning

### 5.1 Vad GTW redan har `[M]`

Kärnan `src/core/text_edit.rs` har redan en strukturerad enum vars doc
explicit säger designintenten:

```rust
/// Errors that a caller must be able to distinguish, so the CLI can print a
/// sentence and the MCP layer can attach an error code.
pub enum TextEditError {
    NotFound { occurrences: usize },
    Identical,
    MatchCountMismatch { expected: usize, actual: usize },
    WouldBreakSyntax { detail: String },
    Other(String),
}
```

Och MCP-lagret har redan mekanismen: `tool_error_code(msg, code)` bifogar en
stabil maskinkod, listad i `docs/ERROR_CODES.md` (append-only, synkas av test).

### 5.2 Gapet: alla klasser krossas till en kod `[M]`

`handle_quick_replace_mcp` (`src/mcp/mod.rs:5235`) gör:

```rust
Err(e) => tool_error_code(e.to_string(), "E_TEXT_REPLACE_REFUSED"),
```

Alltså: `NotFound`, `Identical`, `MatchCountMismatch`, `WouldBreakSyntax` —
fyra åtskilda klasser med fyra olika motåtgärder — får samma kod. Endast
fritexten skiljer dem. En agent (eller detector) som vill agera deterministiskt
måste tolka fritext, vilket är exakt det Qwen-sessionen misslyckades med.

### 5.3 Design: per-klass kod + struktur + deterministisk motåtgärd

**Förslag (avgränsad, bekräftad gap — se avsnitt 10 R1):** mapga varje
`TextEditError`-variant till en egen kod i `handle_quick_replace_mcp`, och
bifoga struktur via `tool_error_with_data`:

| Variant | Ny kod | Struktur som bifogas | Deterministisk motåtgärd |
|---|---|---|---|
| `NotFound` | `E_TEXT_ANCHOR_NOT_FOUND` | `file_content_hash`, `file_lines` | re-read; retry med FRESH text |
| `Identical` | `E_TEXT_IDENTICAL_REPLACEMENT` | `old_equals_new: true` | ge replacement som skiljer; stoppa probing |
| `MatchCountMismatch` | `E_TEXT_MATCH_COUNT` | `expected`, `actual` | re-read; ankaret är fel |
| `WouldBreakSyntax` | `E_TEXT_WOULD_BREAK_SYNTAX` | `detail` | använd batch / omordna steg |
| `Other` | `E_TEXT_REPLACE_REFUSED` (behåll) | — | läs meddelandet |

**Implementeringsnot (2026-12-05, R1 genomförd):** de två fuzzfält som
ursprupsdesignen nämnde — `nearest_anchors` och `occurrence_lines` —
genomfördes MEDVETET INTE: close-match-hint-gränsen nedan utesluter dem
(en hint får aldrig peka mot en ungefärlig ändring), och för regexankare
(`quick_insert`) är medlemskap per rad inte ens väldefinierat. Det
deterministiska delmängden implementerades i stället: per-klass kod via
`text_edit_error_code` + struktur via `text_edit_error_data`
(`tool_error_with_data`), regressionstestet
`text_edit_error_code_tests` i `src/mcp/mod.rs`, och fyra nya rader i
`docs/ERROR_CODES.md` (de två REFUSED-koderna behålls som catch-all för
`Other` — append-only-kontraktet).

**Close-match-hint-gränsen (uttryckligt krav):** `nearest_anchors`/hints får
INTE leda till ungefärlig ändring. Hints redovisar *var* ankaret kan vara,
aldrig en automatisk substitution. Motåtgärden för `NotFound` förblir "re-read
and retry with fresh text" — aldrig "apply the closest match".

### 5.4 Vad agenten ändå måste bedöma `[M]`

Maskinläsbara klasser tar bort *tolknings*arbetet, inte *dömet*:

- Är filen förändrad sedan jag läste den? (agenten måste re-reada)
- Borde alla förekomster ändras, eller måste ankaret snävas in? (kontextbeslut)
- Vilka mellanlägen måste vara syntaxgiltiga vid multi-stegsändring? (planeringsbeslut)
- Är detta en bekräftad bugg (eskalera) eller felaktig användning (recept)?

### 5.5 När skill/hook/extern styrning är lämplig `[M]`

- **Skill (`gnawtreewriter`):** bär beslutsmodellen + felklass-recepten. Lämplig
  när agenten behöver veta *varför* en klass inträffade och rätt verktygsval.
- **Hook (`.github/hooks/block-text-replace.json`):** blockerar text-replace på
  AST-filer. Lämplig som hård grind, men en grind som inte *läser* problemet är
  dekoration (M14) — hooken måste peka på rätt verktyg per felklass.
- **Extern styrning (RM-GR-913, GnawRelay):** lämplig för *upprepningsbedömning*
  — en deterministisk räknare per (session, verktyg, felklass) som nudgar efter
  tröskel. GTW kan inte se tvärs över anrop; GnawRelay/OpenCode-hooken kan.

---

## 6. Område 3: Förebyggande kontroller före ändringsförsök

Målet: göra det lättare att agera korrekt och svårare att fastna — inte bara
bättre instruktioner. Tre kontrollerbarbara felklasser ur det akuta fallet:

### 6.1 Identiska old/new (`identical_replacement`) `[M]`

- **Vad GTW redan har:** `TextEditError::Identical` — nekar före skrivning, exakt.
- **Vad GTW kunde returnera:** kod `E_TEXT_IDENTICAL_REPLACEMENT` +
  `old_equals_new: true`, så att en detector ser klassen utan fritexttolkning.
- **Deterministisk motåtgärd:** stoppa probingen; om ändringen redan applicerats
  är svaret "done", annars ge ett replacement som skiljer.
- **Agenten dömer:** om intensionen redan är uppfylld.

### 6.2 Felaktiga parametrar (`param_naming`) `[M]`

- **Vad GTW redan har:** "Invalid arguments / Missing key" (host-schema-nivå).
  Batch-exemplet: inline-spec ger "- file: Missing key" utan BATCH_USAGE-pekare
  (det okommitterade issue-logg-ärendet, avsnitt 11).
- **Vad GTW kunde returnera:** kod + pekare till inputSchema/BATCH_USAGE.md.
- **Deterministisk motåtgärd:** läs schema vid första verktygsbruket per session.
- **Agenten dömer:** ingenting när schemat är läst — detta är ren misstagklass.

### 6.3 Ändring baserad på tidigare filrevision (`stale_anchor`) `[M]`

- **Vad GTW redan har:** `TextEditError::NotFound` — nekar före skrivning, med
  "re-read it and retry with fresh text".
- **Vad GTW kunde returnera:** kod `E_TEXT_ANCHOR_NOT_FOUND` + `file_content_hash`
  (så agenten kan bevisa att filen ändrats sedan läsningen) + aktuella
  närliggande ankare.
- **Deterministisk motåtgärd:** re-read före retry; aldrig approximation.
- **Agenten dömer:** hur filen ser ut nu.

### 6.4 Var ett annat GTW-verktyg var mer lämpligt `[M]`

Per faktiskt ändringsbehov i Qwen-sessionen:

| Faktiskt behov | Valdes | Mer lämpligt | Varför |
|---|---|---|---|
| Ändra en namngiven funktion/sektion | quick_replace | `locate` + `edit_node` | noden kan inte tyst mismatcha; färre stale-ankare |
| Flera sammanhängande byte med ogiltigt mellanläge | quick_replace ×N | `batch` | atomärt; varje committad state måste parsa |
| Hitta var ankaret finns nu | (gissade ur minnet) | `search_nodes`/`locate` | ger fresh text/path i stället för minnesankare |
| Verifiera innan write | (hoppade över) | `preview_edit` | diff utan write |

Mönstret: **quick_replace för strukturella ändringar var fel verktyg.** Det
hör till mekaniska multi-site-byten; för named work är `edit_node` (via locate)
robustare. Beslutsregeln "struktur före text" (avsnitt 2.1) hade gett rätt val.

---

## 7. Område 4: Ansvarsfördelning + RM-GR-912/913

### 7.1 Fördelningen (redan kartlad i GnawRelay, här ifrån GTW-sidan) `[M]`

| System | Äger | I detta fall |
|---|---|---|
| **GTW** | säkra operationer, felklassificering, användbara resultat | per-klass felkoder + struktur (avsnitt 5); garde som redan fungerar |
| **Gnawdriver** | observation + historisk analys | `session_part`-evidens, telemetri, lessons-butik (hits-räknare) |
| **GnawRelay** | återkommande problem, erfarenheter, kunskapsprodukter, samordning | gaps/lessons/board; mottar auditfynden (RM-GR-912 e9) |
| **Motor2/OpenCode** | aktiv styrning + återhämtning i agentsessioner | upprepningströskel/nudge (RM-GR-913); hooks |

### 7.2 Gemensamma datakontrakt utan duplicerad implementation `[M]`

- **Felkodkontraktet finns redan:** `docs/ERROR_CODES.md` (append-only) +
  `tool_error_code` + synk-test. Ny per-klass-kod *utökar* kontraktet, duplicerar
  det inte.
- **Observationskontraktet finns redan:** `session_part` bär full feltext per
  anrop; GTW-telemetri (`.gnawtreewriter_tool_usage.json`) räknar
  calls/failures. Detectorn som klassar fel behöver INTE ny datakälla — den
  läser befintlig.
- **Kunskapskontraktet finns redan:** GnawRelay lessons (hits) + board
  (eskalering). Auditfynden dit = receiving-end av audit-livscykeln (e9).

**Slutsats:** ingen ny struktur behövs. GTW lägger till koder i befintligt
felkodsregister; GnawRelay/Gnawdriver läser befintliga observationsregister.
Det enda som saknas är *kopplingen* — en detector som klassar och en tröskel
som nudgar (RM-GR-913).

### 7.3 Konkreta fynd till RM-GR-912 `[M]`

RM-GR-912 experiment 1 väntade på denna audits resultat för
gap_1a246bbe8a8b2bbdd3916ad6d60 (≥8 misslyckade quick_replace, grundorsak okänd).
**Leverans:**

- **Grundorsak fastställd:** INTE Unicode. Tre felklasser: stale anchor,
  identical replacement, wrong match count (+ ett paramateringsfel). Bevis i
  avsnitt 4.1–4.2.
- **Hypoteserna prövas:** H-a (ankarsemantik) — delvis; det var INTE regex-vs-
  literal utan stale-ankare. H-b (syntaxgrind avslår mellanlägen) — inte
  observerat i detta fall. H-c (verktygsval) — **BEKRÄFTAT**: quick_replace för
  strukturella ändringar (avsnitt 6.4). H-d (lärande-sökning vid upprepning) —
  bekräftat av frånvaron; ledde till RM-GR-913.
- **Nivåmarkering:** grundorsaken nu `uppmätt` (var `okänd`).

### 7.4 Konkreta fynd till RM-GR-913 `[M]`

RM-GR-913-kedjan (verktygsfel→feltyp→sökning→upprepning→stöd→eskalering→
återhämtning) får sina första konkreta komponenter:

- **Steg 2 (feltyp, D):** per-klass felkoder (avsnitt 5.3) gör feltypen
  deterministisk istället för fritextmönster.
- **Steg 4 (upprepningsbedömning, D):** mätbarheten i avsnitt 8 ger räknaren
  per (session, verktyg, felklass).
- **Steg 5 (riktat stöd, D):** felklassens `deterministic_action` i matrisen är
  receptet som nudgen kan injicera.
- **Ansvarsgräns bekräftad:** GTW kan inte se tvärs över anrop — tröskeln måste
  bo i GnawRelay/OpenCode-hooken, inte i GTW.

---

## 8. Område 5: Verifierbar förbättring — mätbarhet

Målet: senare testa om ändrade felresultat/skills/hooks/återhämtning hjälper
samma modell undvika loopar.

### 8.1 Mätvärden `[M]`

| Mått | Källa (befintlig) | Fält som saknas |
|---|---|---|
| Misslyckade anrop | `.gnawtreewriter_tool_usage.json` | `error_class` per felat anrop |
| Återhämtningsförmåga | `session_part` (full feltext) | `recovery_attempted` (re-read ja/nej) |
| Antal försök per edit | `session_part` | `attempts_to_resolution` per uppgift |
| Verktygsbyten | `session_part` | `tool_switches` per uppgift |
| Tidsåtgång | `session_part` tidsstämplar | `time_to_resolved_edit` |
| Tokenförbrukning | OpenCode session-kontext | `tokens_per_task` |
| Korrekt slutresultat | fildiff / test | (bedöms mot uppgift) |

### 8.2 Baslinje (nuvarande telemetri) `[M]`

Qwen-sessionen: quick_replace 66/10, read_node 128/61 (48 %), edit_node 46/9.
Sessionens sista två quick_replace lyckades via CLI. Detta är baslinjen att
jämföra mot.

### 8.3 Experimentdesign (för framtida verifiering) `[A]`

1. **Infra:** lägg `error_class` + `recovery_attempted` i GTW-telemetrin
   (per-klass-koden gör klassificeringen gratis).
2. **Tröskel:** GnawRelay/OpenCode-räknare per (session, verktyg, felklass);
   nudge vid ≥3 identiska fel under oförändrade förutsättningar.
3. **A/B:** samma redigeringsuppgift körd av likvärdig modell med/under
   förändringen (RM-GR-912 steg 6). Mätpunkter: misslyckade anrop per uppgift,
   tid till löst redigering, verktygsbyten.
4. **Utvärdering:** kvalitet (resultat), effektivitet (anrop/tid), faktisk
   användning (learnings-hits) — INTE "mer GTW-användning" (operatörens ram).

**Varför detta är lättare att agera korrekt:** per-klass-koden tar bort
tolkningssteget; tröskeln bryter loopen innan den blir oändlig; receptet i
matrisen ger rätt nästa steg deterministiskt.

---

## 9. Skills/hooks — granskning `[M]`

- **`SKILL.md` (root-skill):** räknar "37 tools" (:60), quick_replace = "text-
  level FLOOR" (:130). Inaktuell mot 50-verktygsytan; ägs av
  `scripts/pack-skill.sh` (genererad fil — redigera bara root-SKILL.md).
- **`GTW_INSTRUCTIONS.md`:** auktoritativ 50-verktygstabell + redigeringsmetod-
  tabell; synkas av `integration_mcp_instructions_listed`.
- **`.github/hooks/block-text-replace.json`:** PreToolUse-hook som blockerar
  text-replace på AST-filer. Enligt M14 måste en grind som inte *läser* problemet
  peka på rätt verktyg per felklass — annars är den dekoration.
- **`guide`-verktyget:** serverar `GUIDE_SITUATIONS`-konstanten; `guide {"situation":
  "edit method"}` returnerar gränsen live (chooser-raden). Rot-förhindrad av test.

**Gap:** ingen gemensam felklass-recept-yta som hooks och skills delar.
`tool-selection-matrix.json` är första förslaget till en maskinläsbar yta
som både hook (blockera + peka) och skill (recept) kan läsa.

---

## 10. Rekommendationer (prioriterade)

| # | Rekommendation | Omfattning | Motivering |
|---|---|---|---|
| **R1** | Per-klass felkoder för quick_replace/quick_insert (`E_TEXT_ANCHOR_NOT_FOUND`, `E_TEXT_IDENTICAL_REPLACEMENT`, `E_TEXT_MATCH_COUNT`, `E_TEXT_WOULD_BREAK_SYNTAX`) + struktur (file_content_hash, räknare) i `handle_quick_replace_mcp`/`handle_quick_insert_mcp`; lägg till i `ERROR_CODES.md` | **Avgränsad, bekräftad gap — IMPLEMENTERAD 2026-12-05** | enum:en designade för detta — dess doc säger att MCP-lagret ska kunna bifoga en felkod per klass; Qwen-fallet visar att fritexttolkning misslyckas. Ger deterministisk detektion |
| **R2** | `error_class` + `recovery_attempted` i GTW-telemetrin | Litet | Gör RM-GR-913:s räknare möjlig utan ny datakälla |
| **R3** | Upprepningströskel i GnawRelay/OpenCode-hook (≥3 identiska fel) | Medel (extern) | Bryter loopen; GTW kan inte se tvärs över anrop |
| **R4** | Synka SKILL.md/README verktygrekning mot GTW_INSTRUCTIONS (eller deklarerad sann yta) | Litet dok | Dokdrift gör att agenter ser olika verktygytor |
| **R5** | Batch-felmeddelandet pekar på BATCH_USAGE.md + spec-i-fil | Mycket litet | Det okommitterade issue-ärendet (avsnitt 11). **Genomförd 2026-12-05 med justerad omfattning:** "- file: Missing key" är HOST-genererat (OpenCode Code Mode:s schemavalidering — finns inte i GTW:s källa, verifierat med grep), så GTW kan inte ändra det meddelandet. Det GTW kan göra gjordes: katalogbeskrivningen för `batch` säger nu uttryckligen att `file` är en SÖKVÄG till en spec-fil (ingen inline-form) och listar `replace_text`; `BATCH_USAGE.md` har fått replace_text-sektion, uppdaterad operationstyp-lista och en not om namnförvirringen kring `file` (sökväg i anropet vs målfil i specen). MCP-felvägens pekare till BATCH_USAGE.md (`mod.rs` batch parse-fel) fanns redan — bekräftat, inte ändrad. |
| **R6** | `index_project` test-asymmetri (cfg ai vs villkorlig enumerering) | Litet | Latent risk från code-digger; verifiera CI |

**R1 är den enda som är en bekräftad, avgränsad GTW-förbättring som får
implementeras nu** (enum:ens doc säger "MCP layer can attach an error code" —
implementationen håller inte det löftet). R2–R6 är förslag som beskrivits och
motiverats här INNAN omfattande implementation, enligt beställarens ram.

---

## 11. M13-disposition — okommitterad issue-logg-post

`GTW_MCP_ISSUE_LOG.md` har en okommitterad post (batch-ärende 2026-12-05):
batch kräver spec-FIL; "- file: Missing key" är kryptiskt utan BATCH_USAGE-pekare;
BATCH_USAGE.md listar inte `replace_text`; nyckeln heter `file` i båda betydelserna.

**Disposition (M13):** posten är sammanhängande och ärlig i härkomst (ett
dokumenterat verktygsproblem från dogfooding). Den ska committas som en
självständig våg med ärlig härkomst, ELLER — om den hänger samman med R5 —
implementeras R5 (batch-felmeddelandet pekar på BATCH_USAGE.md) och posten
committas tillsammans med fixen + regressions test. **Val:** implementera R5 +
committa posten + fix i en våg (de är samma ärende).

---

## 12. Vad som INTE är ett problem (avfärdat med mätning)

- **Unicode/tecken:** avkrävd (avsnitt 4.1).
- **GTW:s garde:** fungerar som designat — ingen fel write, precisa fel (4.3).
- **Implementationen:** sund, tunna adaptorer, parity-säkrade (3.4, 1.2).
- **Felkodregistret:** append-only + synk-test finns (5.1).

---

*Leveranser: detta dokument + `docs/tool-selection-matrix.json`. Evidens:
session_part (opencode.db), projekttelemetri, git, tre subagentrapporter,
egna GTW-/gnawdriver-/GnawRelay-anrop.*