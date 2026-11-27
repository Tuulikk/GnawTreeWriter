# Varför kodagenter inte använder GTW — utredning 2026-11-26

**Beställare:** ägaren. **Omfattning:** två pågående kodagenter (Motor2, gnawdriver),
undersökning utan ingrepp. **Metod:** `opencode.db` via `gnawdriver db_surf`
(`session_message`, `session_v2`, `instruction_blob`, `instruction_state`), OpenCode-
binärens egen renderarkod, egna GTW-anrop inkl. två skrivningar i `/tmp`.

**Evidensnivåer:** `[M]` mätt (utskrift finns i sessionen) · `[R]` rekonstruerat ·
`[A]` antagande.

> **Metodanmärkning (viktig).** Mina första aggregeringar var fel: `db_surf` kapar
> `returned` till 500 medan `matched` är pre-cap, så en naiv läsning av `records`
> räknade ~20× för lite. Alla siffror nedan är omskrivna med **per-sessions-insamling**
> (`max_rows: 500` + `after_rowid`, itererat över varje session), vilket är den enda
> metod jag kunnat verifiera exhauserar: 413 sessioner, 586 sidor, **1 094 GTW-anrop**
> och **26 567 `edit`-anrop** — identiskt med en oberoende mätning över alla
> assistantsvar (1 094 respektive 26 561, avvikelsen är 6 anrop i sessioner som
> saknar `session_v2`-rad). Kvoterna nedan är stabila mellan metoderna.
> **1 094 inkluderar denna utredningssession; genomgående nedan används 1 080
> (33 sessioner, denna session undantagen).**
>
> Sidning över *hela* tabellen (utan sessionsfilter) är däremot opålitlig:
> `next_after_rowid` blir `null` vid ~93 000 av 111 479 rader, och tre hopp om 2–3
> rowids förekommer. Det påverkade min första analys. Se §7.

---

## 0. Sammanfattning — och en korrigering av min egen första hypotes

**Agenterna känner till GTW. De använder det ibland, och då ordentligt.** 33 sessioner
(denna utredning undantagen) har gjort sammanlagt **1 080 GTW-anrop**; 400 av dem är
skrivningar (`edit_node` 278, `batch` 65, `insert_node` 21, `semantic_insert` 18,
`scaffold` 6). GTW är alltså inte ett verktyg som ligger dött — det är ett verktyg som
**slås på eller inte**, per session.

Fördelningen är tydligt **bimodal**:

| GTW-anrop i sessionen | Antal sessioner |
|---|---|
| 1 (ett försök, sedan aldrig mer) | **9** |
| 2–3 | 3 |
| 4–10 | 6 |
| 11–50 | 9 |
| 51+ | 6 |

Det finns nästan inget mittemellan. En session antingen **fastnar** för GTW eller
**överger** det efter ett anrop.

### Det avgörande: vilket verktyg agenten rör först

Jag mätte varje GTW-sessions **första** anrop och hur många anrop som följde:

| Första GTW-verktyg | Sessioner | Anrop totalt | Fortsatte (≥4 anrop) |
|---|---|---|---|
| **Strukturellt** (`get_skeleton`, `search_nodes`, `read_node`, `edit_node`, `batch`, …) | 16 | **988** | **15 av 16** |
| **Semantiskt/hälsa** (`sense`, `search_semantic`, `doctor`, `code_index`, `help`) | 16 | **88** | **5 av 16** |

**91 % av alla GTW-anrop (988 av 1 080) sker i sessioner som började med ett
strukturellt verktyg.** Skillnaden är inte marginell: 62 anrop i snitt mot 5,5.

Detta **vederlägger min egen första hypotes**, och även min andra. Jag mätte först att
katalogen visar GTW med 0–1 exempel (`doctor`/`add_rule`, aldrig `edit_node`) och antog
att det var huvudorsaken — men **samma** katalog (`802b2c0f`, 0 GTW-exempel) gav 0, 87
och 138 anrop i tre olika sessioner. Sedan mätte jag skillen (77 % mot 15 %) och trodde
att den var nyckeln — men den session som gjorde **flest** anrop (229) laddade **aldrig**
skillen, och Motor2 gjorde 68 anrop utan skill.

Den variabel som håller är **startpunkten**: `get_skeleton`/`search_nodes` ger en nod att
arbeta med, och då följer `read_node` → `edit_node` naturligt. `sense` ger (i Motor2)
"inget index finns" — och då finns ingen nod, ingen handling, ingen anledning att fortsätta.

### Skillen fungerar, men av en annan anledning än jag antog

| | Sessioner | Använde GTW |
|---|---|---|
| Laddade `gnawtreewriter`-skillen | 13 | 10 (**77 %**) |
| Laddade den inte | 145 | 22 (**15 %**) |

Korrelationen är verklig, men `[A]` sannolikt **indirekt**: skillen lär ut just den
strukturella startpunkten (`get_skeleton` → `search_nodes` → `read_node`). Den är alltså
en **proxy för rätt första verktyg**, inte en egen kraft. Detta är viktigt för
rekommendationerna: det som ska förbättras är **startpunkten**, inte antalet påminnelser.

### "Från och till" förklarat

Sessioner som börjar i en **strukturell** fråga ("hur ser filen ut?", "var sitter X i
den här filen?") fastnar för GTW. Sessioner som börjar i en **semantisk** fråga ("var
sitter X någonstans?") möter `sense` — som i Motor2 saknar index (§1.9) — och ger upp.
Vilken sorts fråga sessionen råkar börja med avgör alltså utfallet, inte agentens vilja.

---

## 1. Verifierade observationer

### 1.1 De två pågående agenterna `[M]`

| Session | Katalog | Modell | edit | write | shell | execute | GTW |
|---|---|---|---|---|---|---|---|
| `ses_ded94e15` Motor2 "Quick wins" | Motor2 | glm-5.3-flash | **116** | 2 | 253 | 6 | **0** |
| `ses_de83f06f` gnawdriver "Verktyg för Motor2" | gnawdriver | deepseek-v4.1-flash | 0 | 1 | 198 | 35 | **4** |

Motor2-agenten redigerade 82 `.rs`-filer, 32 `.md`, 2 `.sh` — alltså huvudsakligen
kod, inte dokumentation. Den gjorde **noll** GTW-anrop.

gnawdriver-agentens 4 GTW-anrop var alla **läsning**: `get_skeleton` ×2, `list_nodes`,
`help`. Den redigerade ingenting med GTW (1 `write` på `/tmp/tio.txt`).

### 1.2 Motor2-agenten visste var verktygen låg `[M]`

Egen reasoning, seq 52:

> "§35: use GTW first for code edits. The ritual: one GTW attempt for structural
> questions. **GTW tools are available via execute (Code Mode) under
> tools.gnawtreewriter.**"

### 1.3 Den valde bort GTW med ett skäl ur sin egen AGENTS.md `[M]`

Reasoning seq 108:

> "this is a **mechanical multi-site change (65 `r.get(N)` → `r.get("name")`)** — per
> §35.1 notes, mechanical multi-site swaps via GTW are expensive; **edit tool is the
> sanctioned detour**"

Seq 124:

> "for a mechanical multi-site swap **GTW batch is missing** (known, logged). I'll use
> edit tool and note it"

Detta är ett korrekt val givet GTW:s yta — se §3.2. Resultatet blev godkänt:
commit `15bc89d2`, 141 rader, 269 tester gröna.

### 1.4 GTW används — och skrivs med `[M]`

**1 080 anrop över 33 sessioner** (verifierat med per-sessions-insamling, §0).
37 % är skrivningar:

```
read  691   search_nodes 341 · read_node 189 · get_skeleton 37 · code_index 32
            list_nodes 22 · preview_edit 21 · doctor 13 · sense 6 · validate 5
write 400   edit_node 278 · batch 65 · insert_node 21 · semantic_insert 18
            scaffold 6 · undo 5 · quick_replace 4 · semantic_edit 2
```

`edit_node` är det **näst mest använda** GTW-verktyget totalt. GTW:s kärna fungerar
och används när agenten väl är inne.

### 1.5 Skillen korrelerar — men som proxy för startpunkten `[M]`

| | Sessioner | Använde GTW |
|---|---|---|
| Laddade `gnawtreewriter`-skillen | 13 | 10 (**77 %**) |
| Laddade den inte | 145 | 22 (**15 %**) |

Korrelationen är verklig, men det finns **motextempel som fäller "skillen är kraften"**:

- `ses_e40195d07f` ("Relationshistorik-förslag för code index"): **229 GTW-anrop**,
  laddade **aldrig** GTW-skillen.
- `ses_e01dad330f` ("Vad som borde göras härnäst"): **138 GTW-anrop**, laddade bara
  `session-prep`.
- `ses_e6de48267f` (Motor2, "Återuppta föregående session"): **68 anrop** utan skill.

Samtidigt laddade 3 sessioner skillen **utan** att använda GTW. Skillen är alltså
varken nödvändig eller tillräcklig.

### 1.6 Det som faktiskt skiljer: första verktyget `[M]`

Jag klassade varje GTW-sessions **första** anrop och mätte hur många som följde:

| Första verktyg | Sessioner | Anrop totalt | Fortsatte (≥4) | Genomsnitt |
|---|---|---|---|---|
| **Strukturellt** — `get_skeleton`, `search_nodes`, `read_node`, `edit_node`, `batch`, `preview_edit`, `insert_node`, `semantic_insert`, `validate`, `scaffold` | 16 | **988** | **15/16** | 62 |
| **Semantiskt/hälsa** — `sense`, `search_semantic`, `doctor`, `code_index`, `help` | 16 | **88** | 5/16 | 5,5 |
| övrigt | 1 | 4 | 1/1 | 4 |

**91 % av alla GTW-anrop (988 av 1 080) sker i sessioner som började strukturellt.**
Skillnaden är inte marginell: 62 anrop i snitt mot 5,5.

De fyra största sessionerna började alla med `get_skeleton` eller `search_nodes`:

```
GnawTreeWriter/get_skeleton  229
GnawTreeWriter/search_nodes  138
GnawTreeWriter/search_nodes  137
GnawTreeWriter/get_skeleton  106
```

**Mekanismen `[R]`:** `get_skeleton` ger en **nod** — och en nod är ett mål. Därifrån
är `read_node` → `preview_edit` → `edit_node` en naturlig fortsättning. `sense` ger
i bästa fall en fil, i Motor2 inte ens det (§1.9). Utan nod finns ingen nästa
handling, och sessionen går tillbaka till `read`/`edit`.

**Detta är den bästa förklaringen till "från och till":** en session som råkar börja
med en strukturell fråga fastnar; en som börjar med en semantisk fråga överger.

### 1.7 De tolv sessioner som stannade vid 1–3 anrop — och varför `[M]`

Detta är den avgörande gruppen. Fullständig insamling per session:

| Datum | Katalog | Anrop | Första anropets utfall |
|---|---|---|---|
| 10-15 | Motor2 | 1 | `sense` → **"Missing config … bge-base"** |
| 10-18 | Motor2 | 1 | `search_semantic` → **"Missing config … bge-base"** |
| 10-19 | Motor2 | 1 | `search_semantic` → **"Missing config … bge-base"** |
| 10-23 | Motor2 | 1 | `sense` → **"Missing config … bge-base"** |
| 10-29 | Motor2 | 1 | `sense` → **"Missing config … bge-base"** |
| 10-24 | Motor2 | 1 | `doctor` → lyckades, men agenten gick vidare |
| 11-16 | gnawdriver | 2 | `doctor` → lyckades |
| 11-18 | GnawTreeWriter | 3 | `code_index` → **16 MiB, servern dog** |
| 11-18 | Motor2 | 1 | `code_index touches` → **0 incoming, 0 outgoing** |
| 11-19 | GnawTreeWriter | 1 | `help` → **"Unknown tool 'gnawtreewriter.help'"** |
| 11-19 | Motor2 | 1 | `doctor` → lyckades |
| 11-22 | Motor2 | 2 | `search_nodes` → **"Found 0 matches"** |

**Fem av tolv** dog på model-cache-buggen (fixad 2026-11-11/13). **En** på
16 MiB-döden. **En** på ett verktyg som inte finns i MCP (`help`). **Två** på
korrekta-men-tomma svar (`touches` 0/0, `search_nodes` 0 träffar). **Tre** på
`doctor` som lyckades men inte ledde vidare.

**Slutsats:** elva av tolv ett-anrops-sessioner är **19 november eller äldre** —
dvs. före de fixar som nu är aktiva (§1.11). Ett-anrops-mönstret är till stor del
ett **historiskt** spår, inte ett aktuellt. Det som återstår som aktivt fel är
`sense`-indexet (§1.9) och `analyze`/`code_index`-capen (§1.10).

### 1.8 Katalogen visar aldrig handlingsverktygen `[M]`

Mätt över alla 32 katalogversioner i `instruction_state`:

| GTW-exempel renderade | Kataloger |
|---|---|
| 0 (`none shown`) | 10 |
| 1 | 22 |
| 4 (äldre form) | 3 |

När budgeten är 1 är verktyget `doctor` eller `add_rule` — **22 av 22 gånger**.
Aldrig `edit_node`, `get_skeleton`, `search_nodes`, `code_index`. Den äldre
fyra-exempelformen visade `diff`, `doctor`, `save_state`, `stats`.

Renderaren (ur OpenCode-binärens strängtabell, verifierad här):

```js
r = e === L.tools.length ? f
  : e === 0 ? `${f}, none shown`
  : `${f}, ${e} shown`;
```

`none shown` är ett uttryckligt tillstånd. **Men** §0 visar att **samma** katalog
(`802b2c0f`, 0 exempel) gav 0, 87 och 138 GTW-anrop i tre olika sessioner. Katalogen
är alltså inte en grind — den förklarar inte varför agenter använder GTW. Det är en
**förbättringsmöjlighet**, inte orsaken. Den bör därför rangordnas **under** R1–R4.

### 1.9 `sense` är oanvändbart i Motor2 — bekräftat idag `[M]`

```
$ cd Motor2 && gnawtreewriter sense "resurs heart"
🧠 GnawSense requires a project index for project-wide search.
📂 No semantic index found for: .../Motor2
```

`ai status` visar att **modellerna är på plats** (bge-base, lfm25, globalt) — den
gamla model-cache-buggen är alltså fixad (§1.11). Det som saknas är **projektindexet**:
`Motor2/.gnawtreewriter_ai/index/` innehåller 128 filer, **alla `.migrated`**.

`sense`/`search_semantic` är GTW:s svar på "var sitter X?" och det **första** verktyget
i den diagnostiska kedjan. I Motor2 svarar det med en instruktion, inte ett svar.

`[M]` 7 sessioner har träffat detta. Det är det enda av de gamla första-felen som
**fortfarande är aktivt** — de fem model-cache-felen är fixade, men indexet är inte
byggt i Motor2.

### 1.10 `analyze` dödar GTW-ytan — mätt, reproducerat `[M]`

`model_runtime.rs`: 10 404 rader. `analyze` returnerar hela AST:n i payloaden
(`handle_analyze`, `src/mcp/mod.rs:1892` — `OUTLINE_CAP` gäller bara *text*-delen).

```
$ gnawtreewriter analyze crates/motor2-llama/src/model_runtime.rs | wc -c
67575736                       # 67,5 MB (CLI)

# isolerad MCP-daemon, JSON-RPC över stdio:
STDOUT_BYTES: 20457015
STDOUT_FRAMES: 3               # 20,4 MB i ETT frame — gränsen är 16 MiB
```

I drift (`ses_e0b06b66`, 2026-11-19):

> `MCP tool "analyze" on server "gnawtreewriter" failed: Connection closed: MCP server
> gnawtreewriter wrote more than 16 MiB to stdout without a message boundary`

GTW:s egen issue-logg (rad 2160):

> "Hela `gnawtreewriter`-namespacet försvann ur tools-katalogen för resten av
> sessionen … vilket tvingade mig till grep/edit för resten av arbetet."

`[M]` I den sessionen: 18 GTW-anrop före dödsfallet, **0 efteråt**, 64 `edit` totalt.

**Samma klass är fixad på annat håll:** `code_index kind=relations` fick
`RELATIONS_RESPONSE_CAP: 5_000` + `truncated` (`src/mcp/mod.rs:4283`). `analyze`
har ingen motsvarande cap.

**Rotorsaken i kod (verifierad):** `serve_stdio` (`src/mcp/mod.rs:1493-1548`) skriver
`serde_json::to_string(&resp)` till stdout utan någon storleksgräns. Handlers bygger
hela svaret i minnet först. Det finns alltså **ingen plats** i protokollagret som kan
trunkera — varje handler måste komma ihåg det själv, och `analyze` gör det inte.
Det är därför fixen hör hemma i den **delade svarsvägen**, inte i det enskilda
verktyget (se §5 R3).

### 1.11 Kostnadsanalys av Motor2-incidenten `[M]` + `[U]`

Detta är den faktiska kostnaden för GTW:s fel — mätt ur sessionsdatabasen, inte
uppskattad. Incidenten är remnant-buggen 2026-11-16 (`ses_e19a10c58f`, "Roadmap med
sektioner och avkryssningar"), där `edit_node` på `parse_items` lämnade den gamla
funktionskroppen kvar (`}pub fn parse_items` på rad 137) bredvid den nya.

**Mätt kronologi (faser, ur meddelanderader och tidsstämplar — inkl. reasoning):**

| Fas | Rad | Tid | Msgs | input | output | **reasoning** | cache-read |
|---|---|---|---|---|---|---|---|
| **A. GTW-försök** `get_skeleton`→`edit_node` | 107450–107458 | 22:05:00–22:07:47 (**167 s**) | 6 | 30 376 | 1 694 | **11 470** | 991 552 |
| **B. Upptäckt + reparation** | 107459–107470 | 22:08:30–22:09:38 (**68 s**) | 4 | 16 482 | 2 863 | **6 943** | 781 056 |
| **C. Resten av uppgiften** (edits + tester) | 107471–107500 | 22:11:01–22:15:47 (**285 s**) | 19 | 31 987 | 12 011 | **6 798** | 4 206 848 |
| **A+B (GTW-försöket + dess skada)** | | **235 s** | **10** | **46 858** | **4 557** | **18 413** | **1 772 608** |
| **Hela uppgiften till verifierat commit** (`ee30da9`) | 107450–107510 | **17,5 min** | 36 | **111 214** | **30 349** | **34 919** | **7 752 704** |

`reasoning`-kolumnen är tillagd: Motor2-agentens egen eftertanke kostade **18 413**
tokens i A+B — nästan lika mycket som all input tillsammans. Att bara räkna
input+output underskattar en incidents kostnad med ~40 %.

**Ett mått som tillkommit efteråt — B2-felsökningen `[M]`:** agenten lade
ytterligare **10 meddelanden / 20 743 input / 15 306 reasoning / 2 725 312
cache-read / 4,1 min** på att läsa `detect_replacement_remnant`, `git show
78ca2df`, `core/mod.rs:229-303` och `:1495-1559`, och verifiera binärens version
— för att förstå varför vakten inte slog till. Det arbetet är en ren
följdkostnad av defekten: utan remnanten hade det aldrig behövts. Det ledde
direkt till mitt Fynd 8-fix (den falska positivan) och till den verkliga
rotorsaken (span-degenerering), så det var inte förgäves — men det var inte
planerat arbete.
| **Summa A+B** (GTW-försöket + dess skada) | | **177 s** | **9** | **43 015** | **4 426** | **1 618 432** | |

**Vad reparationen konkret kostade (fas B, mätt rad för rad):**

```
107461  shell   grep -n "pub fn parse_items" ... ; grep -c ...     13 330 in
107466  read    roadmap.rs 130..214                                   65 in
107468  edit    old=1 788 B → new=9 B     (radera gamla kroppen)    2 163 in
107469  edit    old=77 B → new=546 B      (helper)                    924 in
107469  edit    old=1 245 B → new=1 354 B (move_line→toggle)          924 in
107469  edit    old=846 B → new=1 271 B   (apply_card_back)           924 in
```

Lägg till det som **inte** syns i tabellen men som blev följdarbete:

- **Fyra extra `edit`-anrop** för att laga det GTW skrev sönder (`old=1 788 B →
  new=9 B` är raderingen av den kvarvarande gamla kroppen).
- **En felsökningstråd** (107514–107520): agenten fick läsa B2-vaktens källkod,
  `git show 78ca2df`, `read src/core/mod.rs:229-303` och `:1495-1559`, samt
  verifiera binärens version — för att förstå varför skyddet inte slog till.
- **En issue-logg-post** i GTW-repot (`GTW_MCP_ISSUE_LOG.md`, +29 rader) som
  agenten skrev i en **annan** commit (`d4df7b5`).
- **En efterföljande GTW-fix** (`7645237` + `bd5a1ff`, 2026-11-16) som krävde en
  egen implementation och test.

**Hela sessionens kostnad `[M]`:** 603 meddelanden, 461 assistantsvar,
1 723 276 input-tokens, 171 458 output-tokens, **216 905 536 cache-read**,
151 `edit`-anrop, 236 `shell`-anrop (varav 50 `cargo test` och 22 `cargo check`),
25 `git commit`, och 4 GTW-anrop. Aktiv arbetstid **5,0 timmar** (303 minuter
exklusive två idle-gap på 768 och 517 minuter); väggtid 26,5 h.

**Andel av sessionen som var incident `[M]`:** fas A+B är 177 s av 303 aktiva
minuter ≈ **1 %**. Det låter litet — och det är det, *mätt i den här sessionen*.
Incidenten var billig att reparera eftersom agenten upptäckte remnanten direkt i
diffen. Det är den viktigaste nyanseringen: **kostnaden låg inte i reparationen,
den låg i att GTW-editén inte kunde litas på.**

**Varför det spelar roll trots 1 % `[R]`:** efter incidenten gjorde agenten
**147 av 151 `edit`-anrop med text-verktyget** (4 GTW-anrop totalt i hela
sessionen, alla före remnanten). En enda felaktig GTW-skrivning flyttade resten av
sessionens redigeringsarbete till en väg utan syntaxvalidering — i ett repo där
`roadmap.rs` är ett parserkontrakt. Kostnaden är alltså inte de 177 sekunderna,
utan de 147 redigeringar som skedde utan skyddsnät.

**Mot jämförelse: den ursprungliga uppgiften genom GTW `[U]`**

Kontrafaktiskt, och därför explicit uppskattat: om `edit_node` hade fungerat på
`parse_items` (som den gjorde på `column_for_section` strax innan) hade fas A räckt
— **167 s, 30 376 input, 1 694 output, 11 470 reasoning**.

| | Mätt (faktiskt) | Uppskattat (utan defekt) | Skillnad |
|---|---|---|---|
| Tid till verifierat commit | 17,5 min | ~17,0 min | **~30 s** |
| input-tokens | 111 214 | ~95 000 | ~16 000 |
| reasoning-tokens | 34 919 | ~24 000 | ~11 000 |
| Meddelanden / GTW-anrop | 36 / 3 | 33 / 2 | 4 `edit` + felsökning |

**Det viktiga är inte den besparingen — den är liten.** Det viktiga är att
**GTW:s egen kostnad måste räknas med fel, upptäckt, rekonstruktion och
återverifiering** — och att den kedjan i detta fall var billig **av tur**
(agenten läste hela diffen). Hade remnanten gått till commit hade den kostat en
trasig build i `roadmap.rs` — ett parserkontrakt med 70 tester — plus den
efterföljande B2-utredningen (10 msgs, 20 743 input, 15 306 reasoning) som nu
blev en separat, lyckosam rotorsaksjakt i stället.

**Varför procentsatsen är missvisande som mått:** A+B är 235 s av 303 aktiva
minuter (~1,3 %). Men **efter** incidenten gjorde agenten 147 av 151
`edit`-anrop med textverktyget — GTW-ytan var i praktiken stängd resten av
sessionen. Den verkliga kostnaden är inte de 235 sekunderna, utan de
redigeringar som skedde utan syntaxvalidering i ett repo där `roadmap.rs` är ett
parserkontrakt.

**Mot jämförelse: `analyze`-dödsfallet `[M]`**

Samma räkning för 16 MiB-incidenten (`ses_e0b06b66`, 2026-11-19): **18 GTW-anrop
före dödsfallet, 0 efter**, 8 `edit` i de 55 meddelanden som följde. Sessionen
hade 444 `edit` och 1 248 `shell` totalt — GTW-ytan försvann alltså i början och
var borta resten av ett 28,6-timmarsförlopp. Kostnaden där är inte mätbar som
"extra anrop"; den är **frånvaron av en förmåga under 444 redigeringar**.


### 1.11 De gamla första-felsfällorna är åtgärdade `[M]`

Av 33 sessioners **första** GTW-anrop: 24 lyckades, 9 misslyckades (27 %). Men de
9 är nästan alla **historiska**:

| Datum | Fel | Status idag |
|---|---|---|
| 10-15, 10-18, 10-19, 10-23, 10-29 | `sense`: "Missing config … bge-base/config.json" | **fixad** — `ai status` visar modellen globalt |
| 10-27, 10-31 | `semantic_edit`/`search_nodes`: "Missing key" | **fixad** — schemana är nu ärliga |
| 11-18 | `code_index`: 16 MiB | **fixad** för `relations` |
| 11-19 | `sense`: "no matches … semantic index" | **kvarstår** (§1.9) |

De två som återstår är alltså `sense`-indexet och `analyze`-capen.

### 1.12 GTW:s skydd är byggda, installerade och AKTIVA `[M]`

Verifierat live mot körande binär (0.26.1, `doctor`: "binary matches source"):

- **B1 (`expect_name`/`expect_kind`) — aktivt.** Fel nod → `PATH STALE: node at path 1
  is 'beta' … expected name 'alpha'`.
- **B2-hardening (span-oberoende dubblettkontroll) — aktivt.** En ersättning som skapar
  `beta ×2` → `EDIT rejected: DUPLICATE DEFINITION detected … Nothing written`.
  Filen verifierad orörd. Fixarna `7645237`/`bd5a1ff` (2026-11-16) **efter** remnant-
  buggen samma dag — klassen är stängd.
- `preview_edit`, `get_skeleton`, `search_nodes`, `read_node`: 17–279 ms på Motor2:s
  verkliga filer.

### 1.13 Nudgen levereras — men efter valet `[M]`

19 leveranser i Motor2-sessionen; nästa verktygsanrop var `edit` 8 av 8 gånger.
Jag reproducerade den själv: den visas direkt efter `write`, korrekt formaterad.
Den säger *vad* GTW är, aldrig *vilken nod* som är målet.

### 1.14 `session-prep` nämner aldrig GTW `[M]`

Den mest laddade skillen (42 av 101 skill-anrop) etablerar ritualen vid sessionstart —
minne, dokubase, checkpoint, MCP-livskontroll — men **noll** omnämnanden av GTW.
Det är den naturliga ingången, och den pekar inte mot redigeringsverktyget.

### 1.15 `code-index.md` underhålls men läses inte `[M]`

`code_index` gjorde 32 anrop över alla sessioner (av 1 080). I de två pågående
sessionerna: **0** `sense`, **0** `code_index`, **0** läsningar av `code-index.md`,
**0** shell-anrop mot den.

Samtidigt är artefakten färsk och stor: `Motor2/code-index.md` 358 KB (26 nov 14:14),
`gnawdriver/code-index.md` 108 KB (26 nov 08:11). Indexet **byggs** — det används
bara inte som orientering. Det är samma mönster som §1.4: förmågan finns, kanalen
till den används inte.

### 1.16 Egen friktionsmätning med GTW `[M]`

```
get_skeleton  18 ms · search_nodes 17 ms · preview_edit 18 ms · edit_node 279 ms
```

**GTW är inte långsamt.** Friktionen är **form**: `edit_node` kräver hela nodens nya
kropp, och rätt väg är fem anrop där `edit` är ett.

`tool-guard` blockerade mitt `printf > demo.rs` **korrekt** — men hänvisade till
Write/Edit, inte GTW. Rätt prioritering (skydda filen), men den **belönar** Write/Edit.

---

## 2. Rekonstruerat förlopp `[R]` — tröskeln, inte oviljan

1. **Sessionstart.** `session-prep` laddas. Den etablerar allt utom redigeringsverktyg
   (§1.14).
2. **Första kodarbetet.** Agenten läser §35: "GTW först när möjligt". Men §35:s egen
   statusnotis (2026-11-01, rad 2534) säger att GTW är "fortfarande dyr" för
   mekaniska multi-site-swaps och att `edit` är "det NEKANDE omväget". **Regeln ger
   själv ett undantag som täcker den vanligaste redigeringen** — och det är den mening
   Motor2-agenten citerar (seq 108/124).
3. **Agenten prövar GTW om skillen laddats** (77 %) — eller gör ett enda anrop om den
   inte laddats (15 %).
4. **Första anropet är nästan alltid läsning** (9/9 i ett-anrops-gruppen). Det är
   lågrisk och kräver ingen nod-jakt.
5. **Här avgörs sessionen.** Lyckas läsningen (som i Torsk: `get_skeleton` → 87 anrop)
   fortsätter agenten till `edit_node`. Misslyckas den (`sense` utan index i Motor2)
   finns ingen anledning att investera i nästa steg.
6. **Om agenten ändå når `analyze` på en stor fil** dör ytan (§1.10) — och då är
   sessionen förlorad oavsett motivation.

**Det är steg 5 som är "från och till".** Inte katalogen, inte nudgen, inte modellen.

---

## 3. GTW:s praktiska begränsningar (mätta)

### 3.1 `edit_node` kräver hela noden — textankrad ersättning saknas i MCP `[M]`

45 MCP-verktyg. CLI har 42 kommandon som **inte** når MCP, däribland `quick-replace`,
`quick-insert`, `rename`, `delete`. En agent som vill byta 65 förekomster måste skicka
in hela den 127-radiga funktionskroppen, eller använda `batch` (som bara har
nod-operationer + `insert_text`, inte text-replace), eller lämna GTW.

`[M]` En agent försökte: `Unknown tool 'gnawtreewriter.quick_replace'`.

### 3.2 `analyze` saknar svarsgräns `[M]` — se §1.10

### 3.3 `sense` kräver projektindex som inte finns `[M]` — se §1.9

### 3.4 MCP- och CLI-ytorna har olika förmåga `[M]` — se §3.1

Konkret symmetriproblem: `help` finns som **CLI**-kommando och som **skill-rad**
("Which tool fits this situation? → `guide`"), men inte i MCP-ytan. En agent som
söker efter det får:

```
Unknown tool 'gnawtreewriter.help'. Did you mean tools.gnawtreewriter.insert_node?
```

`guide` finns och gör jobbet — men agenten gissade `help`, vilket är det naturliga
namnet. Det kostade en session dess enda GTW-anrop (§1.7, 11-19).

### 3.5 `code_index kind=touches` kan ge ett korrekt men tomt svar `[M]`

`touches` för `create_goal` i Motor2 svarade `outgoing: 0, incoming: 0` — sant enligt
grafen, men ett `graph_coverage`-svar (§GTW:s kontrakt) hade visat att nämnaren är
liten: bara upplösta kanter följs, och `local_rate` är ~0,44 i det här repot.
Ett "0 anropare" utan nämnare läses som "ingen anropar den" — vilket var exakt den
felaktiga slutsatsen i `ses_e0fc4dbe8f`. `query_status`/`graph_coverage` finns nu
i svaret, men agenten behöver veta att den ska läsa det.

---

## 4. Vad som INTE är problemet (avfärdat, med mätning)

| Hypotes | Mätning | Slutsats |
|---|---|---|
| Agenterna känner inte till GTW | reasoning seq 52 citerar rätt anropsväg | **Nej** |
| GTW är långsamt | 17–279 ms | **Nej** |
| GTW används inte alls | 1 080 anrop, 33 sessioner | **Nej** |
| Katalogens 0 exempel är huvudorsaken | samma katalog ger 0, 87, 138 anrop | **Nej — ej avgörande** |
| Nudgen är trasig | 19 leveranser, korrekt | **Nej** |
| B2-remnant-buggen lever | aktiv, verifierad live | **Nej — stängd** |
| Binären är gammal | `doctor`: matches source | **Nej** |
| Modellerna är för små | glm-5.3 *och* deepseek använder GTW | **Nej** |
| Motor2-agenten redigerade bara dokumentation | 82 `.rs` av 116 edits | **Nej** |

---

## 5. Rekommendationer

Princip: **ingen ny hook, ingen hårdare blockering.** Det avgörande fyndet är att
sessionen antingen **fastnar eller överges vid första verktyget** (§0): strukturell
start → 988 anrop; semantisk start → 88 anrop. Rekommendationerna riktar sig därför
mot **startpunkten**, inte mot påminnelser.

### R1 — Gör `sense` fungerande i Motor2 (eller ta bort det ur första steget). *Högst.*

`sense`/`search_semantic` är det första verktyget i den rekommenderade kedjan och det
vanligaste första-anropet i de sessioner som ger upp (16 sessioner började semantiskt,
11 gick aldrig vidare). I Motor2 svarar det "inget index finns" — modellerna är på
plats, indexet är inte byggt (`index/` innehåller 128 `.migrated`-filer). `[M]` §1.9.

Två vägar, båda billiga:
- **Bygg indexet** i Motor2: `gnawtreewriter ai index` (engångs; modellerna finns redan).
- **Byt första steget** i skillen till `search_nodes` där index saknas.

En rekommendation som svarar "finns inte" lär agenten att GTW inte håller — och det
är den enskilt vanligaste orsaken till att en session bara gör ett anrop.

### R2 — Låt `session-prep` peka på den strukturella startpunkten. *Hög.*

Den mest laddade skillen (42 gånger) etablerar ritualen vid sessionstart och nämner
aldrig redigeringsverktyg (§1.14). En rad räcker — men den ska peka på **rätt**
startpunkt: `get_skeleton` → `search_nodes` → `read_node` → `edit_node`. Det är den
sekvens som i mätningen ger 988 av 1 080 anrop.

Detta är exakt vad beställaren efterfrågar: GTW aktualiseras **när agenten börjar
arbeta med kod**, i en befintlig skill, utan ny mekanism.

### R3 — `analyze`-cap, som `relations` redan fick. *Hög, litet arbete.*

20,4 MB > 16 MiB. Trunkera med `truncated: true` + hänvisning till
`get_skeleton {max_depth}`. Mönstret finns i `RELATIONS_RESPONSE_CAP` — samma klass,
redan löst. Ett för stort svar ska aldrig kunna döda servern.

Notera: `analyze` är ett **strukturellt** verktyg — men just detta anrop är ett
*undantag* som dödar ytan. Det slår alltså mot den grupp som annars lyckas.

### R4 — Textankrad ersättning i MCP (`quick_replace`). *Hög.*

Agentens enda sakliga invändning (seq 108/124) var att mekaniska multi-site-swaps inte
går att göra billigt. Med `quick_replace` i `tools.*` — med samma syntaxvalidering före
skrivning — försvinner det argumentet. `insert_text` i `batch` har redan
ankarsemantik och hård felkod vid 0 eller 2+ träffar; mönstret är byggt.

### R5 — Sortera GTW:s katalogexempel. *Låg — katalogen är inte avgörande.*

22/22 visar `doctor`/`add_rule`; aldrig `edit_node`. Men samma 0-exempelkatalog gav
0, 87 och 138 GTW-anrop (§0) — katalogen förklarar inte användning. Åtgärden är gratis
och bör inte motarbeta R1–R2, men den ska inte förväntas lösa problemet.

### R6 — Stryk §35-undantaget i Motor2:s AGENTS.md. *Medel, EFTER R4.*

Regeln säger "GTW först" **och** "mekaniska multi-site-swaps är GTW fortfarande dyr —
edit är det nekande omväget". Den andra meningen är vad agenten citerar (seq 108/124).
Så länge den står där är `edit` **dokumenterat sanktionerat** för den vanligaste
redigeringen. **Ordningen spelar roll:** R4 först, annars tar man bort ett riktigt
undantag.

---

## 6. Vad jag INTE rekommenderar

- **Fler hooks / hårdare blockering.** `tool-guard` fungerar. En blockerande GTW-vakt
  skulle tvinga agenten in i en väg som R3 kan döda och R4 gör dyr — ökad friktion.
- **Starkare nudge.** 19 leveranser utan effekt: problemet är tidpunkten (efter valet)
  och innehållet (ingen nodinformation). Att skrika högre ändrar ingetdera.
- **Ny parallell mekanism.** Den befintliga kanalen (skillen) fungerar när den används.
  Problemet är att den inte används (42 laddar `session-prep`, 13 laddar GTW-skillen).
- **Att behandla storlek och antal anrop som skäl att frångå instruktionerna.**
  Stora svar och fler verktygsanrop är **förbättringsområden för GTW**, inte
  dispens från GTW-först. Ett stort svar ska trunkeras avservern (§5 R3), inte
  motivera en omväg. Fler anrop är en kostnad att mäta och sänka (R4:s
  `quick_replace`, kompaktare svar), inte ett argument för `edit`.

---

## 7. Öppna frågor / ej bevisat — samt ett fynd om `db_surf`

- **`[M]` FYND: `gnawdriver db_surf` sidning över hela tabellen är opålitlig.**
  `matched` är **pre-cap** medan `returned` kapas till 500 — en agent som läser
  `records` i stället för att sidra får ~2 % av svaret utan varning. Värre: över
  hela `session_message` (111 479 assistant-rader) blir `next_after_rowid` `null`
  vid ~93 000, och tre hopp om 2–3 rowids förekommer. Med sessionsfilter
  (`session_id eq …`) exhauserar samma loop korrekt (2 203 = 2 203). Det påverkade
  min egen första analys och är värt en issue-rad — klassen är "tyst avkortning
  som ser komplett ut".
- `[A]` **Kausalitet mellan skill och användning.** 77 % mot 15 % är korrelation, och
  den har motextempel (§1.5): sessionen med flest anrop (229) laddade aldrig skillen.
  Min tolkning är att skillen är en **proxy för den strukturella startpunkten** (§1.6),
  inte en egen kraft. Ett kontrollerat experiment — samma uppgift med och utan skill —
  skulle avgöra.
- `[A]` **Vilken regel som ger katalogurvalet.** Mönstret är deterministiskt
  (`doctor`/`add_rule` 22/22), men jag har inte läst urvalskoden.
- `[A]` **Om `edit_node`-formen är en tröskel även med levande yta.** Agentens reasoning
  pekar på multi-site-svaret; jag har inte kört en en-nods-uppgift i stor fil med
  fungerande `sense` som kontroll.
- `[R]` **Tidslinjen i §1.5** är rekonstruerad ur meddelandeordning, inte ur en logg
  över exakt när skillen trädde i kraft.
- `[A]` **Att klassificeringen strukturell/semantisk är den rätta uppdelningen.**
  Den bygger på vilket verktyg som råkade komma först, vilket delvis speglar vilken
  *fråga* sessionen började med — inte nödvändigtvis ett fritt val. Det gör R1–R2
  viktigare: om startpunkten styr allt, är den värd att styra.
- `[M]` **De pågående agenterna är orörda:** deras sessioner är `suspended`; jag har
  bara läst deras data och inte skrivit i deras kataloger. Repot är rent
  (`git status --short` tomt).

---

## 8. Föreslagen ordning

| # | Åtgärd | Klass | Bevis |
|---|---|---|---|
| 1 | `sense`: bygg index i Motor2, eller byt första steget till `search_nodes` | under förmåga | semantisk start → 88 anrop; strukturell start → 988 |
| 2 | En rad i `session-prep` om den strukturella startpunkten | upptäckt | 0 omnämnanden; 42 laddningar |
| 3 | `analyze`-cap (trunkera + `truncated`) | bugg | 20,4 MB > 16 MiB, reproducerat |
| 4 | `quick_replace` i MCP med syntaxvalidering | saknad funktion | agentens enda invändning |
| 5 | `help` i MCP (eller släpp namnet i instruktionerna) | saknad funktion | `Unknown tool 'gnawtreewriter.help'` |
| 6 | Sortera GTW:s katalogexempel | upptäckt | 22/22 `doctor`/`add_rule` (låg prioritet) |
| 7 | Stryk §35-undantaget (efter #4) | felaktig regel | citeras i seq 108/124 |

Steg 1–2 gör att sessionen **fastnar** i stället för att överges — det är där
91 % av anropen avgörs. Steg 3 skyddar ytan när agenten redan är igång. Steg 4–7
tar bort det som aktivt lär agenten att GTW inte håller.
