# GTW MCP — fel- och avvikelselogg

> Syfte (användaren 2026-09-30): när GTW-strular i riktig användning ska
> det PÅPEKAS här, så att vi senare kan avgöra om det är (a) verktyget
> använt fel, (b) bugg, (c) saknad funktion, eller (d) verktyget lever
> under vad det borde. GTW är en central del av Motor2-kedjan och vi är
> ansvariga för projektet — dolda strul = dött organ.
>
> Format: datum | anrop (parametrar) | förväntat | faktiskt | kontext |
> omväg som användes | bedömning (fylls vid triage).

## 2026-11-28 — `bytes_changed` rapporterar HELA filen, inte ändringen

**Kontext:** GTW 0.26.1 (debug, senare commit), dogfooding av `insert_node`/`edit_node` på
`uppslag.md` och `src/core/code_index_db.rs`.

| Anrop | Parametrar (exakt) | Förväntat | Faktiskt |
|---|---|---|---|
| `insert_node` | `file_path: "uppslag.md"`, `after_node: "0.2"`, `content: <35-raders sektion>` | `bytes_changed` ≈ ändringens storlek (~2 400) | **`bytes_changed: 88052`** — filens totala storlek |
| `edit_node` | `file_path: "src/core/code_index_db.rs"`, `node_path: "51"`, `content: 'pub const EXTRACTOR_VERSION: &str = "7";'` | `bytes_changed` ≈ 1 byte | diff-texten säger **"2058 lines, 82575 bytes"**, medan `git diff --stat` visar **1 insertion, 1 deletion** |

**Verifiering att ändringen själv var korrekt:** `git diff --stat uppslag.md` → `35
insertions(+)`, `git diff \| grep -c "^-"` → 0 borttagningar, rubrikantal 47 → 48.
Filen var intakt; det är MÄTTET som är fel.

**Omväg som användes:** ingen — ändringen gick genom GTW. Mätfelet upptäcktes genom att
`git diff` jämfördes med svaret.

**Bedömning (vid triage):**
- [ ] Använt fel?
- [x] Bugg — fältet mäter filstorlek, inte delta
- [ ] Saknad funktion?
- [ ] Under förmåga?

**Varför det spelar roll:** en konsument som loggar `bytes_changed` för att upptäcka stora
ändringar får ett tal som alltid är filstorleken. Det är samma klass som de falskt gröna
beskeden: korrekt om sin egen fråga (filens storlek), presenterat som svar på en annan
(ändringens storlek). Namnet lovar en sak, värdet en annan — samma sjukdom som
`sökvägshash i en kolumn som heter file_hash` (uppslag 2026-11-11).

**Möjliga rättelser:** mät faktiskt delta (before/after kalkyleras redan för diffen), eller
döp om fältet till `file_bytes` så namnet säger vad det mäter. Det senare är billigare och
lika ärligt.
---

## 2026-11-27 (II) — KRITISK: `move_node` duplicerade hela filen; `undo` nekade

**Klass: (b) bugg — datadestruktiv.** Detta är den allvarligaste GTW-buggen
som påträffats under Motor2-arbetet: `move_node` skrev en dubblerad kopia av
hela filen i stället för att flytta noden, och `undo` vägrade därefter
återställa.

| # | Anrop | Parametrar | Resultat |
|---|---|---|---|
| 1 | `semantic_insert` | `file_path=sighting.rs`, `anchor_query="the Sighting struct definition"`, `intent=after` | OK — infogade korrekt (conf 0.69) |
| 2 | `get_skeleton` | `file_path=sighting.rs`, `max_depth=2` | Visade `impl Sighting` \[67\] FÖRE `struct Sighting` \[84\] (lagligt men oönskat) |
| 3 | `move_node` | `source_file=sighting.rs`, `source_path="67"`, `target_path="85"` | **Svarade "Moved … [67] → [85]" med en diff som visade HELA filen duplicerad** |
| 4 | `gnawtreewriter undo` | (inget) | `refusing to write … build 21628b3, source is newer … allow_stale_binary=true deliberately` |

**Förväntat:** `move_node` flyttar nod \[67\] till positionen efter \[85\] —
filen behåller sin storlek (314 + mina tillägg ≈ 700 rader), en `impl`-nod
på en ny plats.

**Faktiskt:** filen blev **994 rader** med `pub struct Sighting` 2×,
`mod tests` 2×, `enrich_field` 2× — det vill säga hela filinnehållet
duplicerades. `wc -l` 994 mot förväntat ~700; `grep -c "pub struct Sighting"`
gav 2.

**Konsekvens om det inte upptäckts:** filen hade inte kompilerat (dubbla
definitioner), men en agent som litar på "Moved …" och committar hade fått
en trasig commit. Värre: `undo`-vägen — den dokumenterade återställningen —
NEKADE, så GTW:s egen säkerhetsmekanism var otillgänglig exakt när den
behövdes.

**Omväg som användes:** filen var ren i `HEAD` (314 rader, mitt arbete fanns
i samtalskontexten). `git checkout -- sighting.rs` återställde, och arbetet
lades in igen med edit-verktyget (punktedits, verifierade med
funktionsdiff mot HEAD: inget borttaget, bara avsedda tillägg).

**Korruptionskopia bevarad:** `/tmp/opencode/gtw-move-node-skada-20261127/sighting-KORRUPT-994rader.rs`

**Bedömning (preliminär):**
- `move_node` är **datadestruktiv** i denna form — den får inte returnera
  "Moved" med en diff som visar duplicering. Minst: verifiera att
  fil-längden är oförändrad (bortsett från nodens storlek) och att antalet
  toppnivå-noder stämmer FÖRE skrivning, annars `E_MOVE_WOULD_DUPLICATE`.
- `undo` som nekar pga stale binary lämnar användaren utan återställning.
  `undo` bör kunna återställa MEKANISKT (skriva tillbaka föregående
  innehåll) utan att göra anspråk på "historisk korrekthet" — nekandet
  blandar ihop två saker: (a) att skriva en felaktig transaktionsjournal
  och (b) att rädda användarens fil. (b) borde alltid få ske.
- Reproducerbart: `semantic_insert` följt av `move_node` på samma fil.

### ROTORSAK (verifierad i källkoden 2026-11-27)

`handle_move_node` (`src/mcp/mod.rs:6153`) läser **hela filens källkod**, inte
nodens innehåll:

```rust
let old_source = src_w.get_source().to_string();   // ← HELA FILEN
// ...
let insert_op = EditOperation::Insert {
    content: old_source.clone(),                    // ← infogas som nod
};
```

`GnawTreeWriter::get_source()` (`src/core/mod.rs:2042`) returnerar hela
filens källa. Vid move inom samma fil blir resultatet därför: noden raderas,
och **hela filens innehåll** infogas på målplatsen — dvs. filen dupliceras.
Det förklarar exakt de 994 raderna (314 + mina tillägg ≈ 497 × 2).

**Konsekvens:** `move_node` har ALDRIG fungerat korrekt för within-file-moves
sedan `get_source`-anropet infördes. Varje move duplicerar filen och lämnar
den okompilerbar (dubbla definitioner).

**Föreslagen fix (konkret):**

1. Ersätt `src_w.get_source()` med en extraktion av nodens FAKTISKA källtext
   (nodens span ur `tree`/`lines` — samma mekanism som `read_node` använder;
   `src/core/index_entities.rs:335 get_node_source` visar mönstret).
2. Före skrivning: verifiera att antalet toppnivå-noder i målfilen är
   oförändrat ±1 och att fil-längden ändrats med ≈ nodens storlek. Avvikelse
   ⇒ `E_MOVE_WOULD_DUPLICATE` med de faktiska talen (inte tyst skrivning).
3. Vid move inom SAMMA fil: gör radera+infoga i EN EditOperation-transaktion,
   inte två separata `edit()`-anrop (varje anrop validerar mot ett tillstånd
   som det andra redan ändrat).

**Verifiering efter fix:** `move_node` på en känd fil följt av `wc -l`
(oförändrad storlek ±nod) + `validate` (parsar) + `diff` (endast noden
flyttad). Ett test med `source_file == target_file` är obligatoriskt — det
är det fallet som är trasigt.

### FIXAD (samma dag, commit `76afc00`)

1. Nodens faktiska källtext hämtas med `show_node` (samma API som
   `read_node`) i stället för `get_source`.
2. Skyddsvakt FÖRE: nekar (`E_MOVE_WOULD_DUPLICATE`) när "noden" bär hela
   filen — det är precis det tillstånd som duplicerar.
3. Skyddsvakt EFTER (inom samma fil): nekar om filen växt mer än halva
   nodens storlek, så en dubblering aldrig kan passera tyst.

Test: `tests/move_node_regression.rs` (2) — det första med **premiss-kontroll**
(§41.3): noden måste vara mindre än filen, annars mäter testet inget; sedan
move + storleksassertion som fångar dupliceringen. `E_MOVE_WOULD_DUPLICATE`
dokumenterad i `docs/ERROR_CODES.md` — GTW:s egen kontraktsvakt
`integration_error_codes_documented` fångade att den saknades, precis som
den ska.

**LIVE-FACIT (aktiv verktygsmiljö, CLI mot riktig fil):**

```
5-radig fil → move m.rs 1 m.rs 0 → 5 rader (var 994 i buggen)
filen parsar, båda funktionerna finns kvar
```

Hela sviten: **567 tester, 0 missfall, 0 clippy-varningar**.

**Kvar att överväga:** `undo` som nekar vid stale binary lämnar fortfarande
användaren utan återställning. Den bör skilja "skriva felaktig
transaktionsjournal" (nekas med rätta) från "rädda användarens fil"
(borde alltid få ske). Se separat post.

### FYND 2 (samma dag) — halvflytt: delete före insert-validering

När fixen ovan testades live upptäcktes en **andra, oberoende** bugg i samma
operation:

```
move a.rs 2 b.rs 0   →  "Target insert rejected: syntax error"
                     →  men a.rs var REDAN ändrad:
                        fn first() ...
                        /// Doc for target item.     ← funktionen BORTA
                        fn third() ...
```

Delete kördes **före** insert-validering. Nekades insert (syntaktiskt
ogiltig målplats) var källnoden redan borta — filen lämnades trasig. En
halvgjord move är värre än en nekad: användaren har tappat kod utan att ha
fått något tillbaka.

**Dessutom:** CLI (`gnawtreewriter move`) och MCP (`move_node`) hade **två
separata implementationer** (§45: två sanningar). CLI tog korrekt
`source_node.content` ur AST, men hade samma atomaritets-bugg.

**FIXAD (`src/mcp/mod.rs` + `src/cli.rs`):** snapshot av källfilens innehåll
tas FÖRE delete; nekas insert skrivs snapshoten tillbaka och svaret säger
`source file RESTORED (no half-move)`. Båda vägarna.

**LIVE-FACIT (CLI, riktig fil):**

```
före:  md5 3311db96...   (a.rs med target-funktionen)
move → insert nekas (ogiltig målplats)
efter: md5 3311db96...   (IDENTISK — ingen halvflytt)
svar:  "source file RESTORED (no half-move)"
```

Och en move som SKA lyckas, strukturellt verifierad (inte bara radantal):

```
move a.rs 3 b.rs ""  →  third flyttad
a.rs: fn first + fn target kvar, "third" borta      ✓ parsar (30 noder)
b.rs: destination_parent orörd + fn third tillagd   ✓ parsar (31 noder)
innehåll: fn third() -> u8 { 3 }  — ordagrant bevarat
```

**Test:** `tests/move_node_regression.rs` (3) — nu även
`rejected_insert_leaves_source_file_byte_identical` som bevisar
atomaritets-kontraktet.

**Kvar att undersöka:** CLI och MCP har fortfarande två implementationer av
samma operation. De bör konsolideras (§45) — men de beter sig nu likadant i
de fall som testats.

**Kontext:** Motor2 CXLIV steg 4b (sighting-modulen), aktiv MCP-session med
GTW-binär build 21628b3 (äldre än repots källa).

---

## 2026-11-27 — rapport: djupt nästlad kod-rekonstruktion (Motor2-incidenten LFM3/:8091)

**Sammanfattning:** under en kontrollerad fil-rekonstruktion i Motor2
(resurs_heart.rs, ~1 644 rader; heart_tick ~550 rader, >14 AST-nivåer djupt)
avant 7 fynd framkommit: get_skeleton ignorerar node_path; skeleton kollapsar
djupa if-block (Unloaded if:en aldrig syns); search_nodes odokumenterat svar
+ ingen content-sökning; list_nodes = textdump utan spans; semantic_edit
matchade fel nod (91 = router_unload_legacy, conf 0.68) utan scope-begränsning
— B2-detektorn NEKADE korrekt (styrka ✓). Förslag: apply_diff med
AST-validering, scope-param till semantic_edit, strukturerad list_nodes,
content-sökning.

**Full rapport med reproduktionsunderlag:**
`GTW_RAPPORT_2026-11-27-incidens-rekonstruktion.md` (samma katalog).
Checkpoint-store-fyndet (options.directory-baserad path — agenten sökte fel
katalog) vidarebefordras till checkpoint-plugin-ansvarig.

---


## 2026-09-30 — alla tre GTW-anropen timeade under U2-arbete (Motor2)

**Kontext:** U2 (vakt-report) i Motor2-sessionen; jag sökte var
`/api/v1/logs`-endpointen ligger och system.rs-struktur — GTW:s
kärnförebild (skeleton + semantisk sökning istället för grep).

| # | Anrop | Parametrar | Resultat |
|---|---|---|---|
| 1 | `sense` | query="where is the /api/v1/logs endpoint implemented…" (utan file_path — projekt-scope) | **MCP error -32001: Request timed out** |
| 2 | `sense` | samma query + file_path=system.rs (zoom-läge) | **MCP error -32001: Request timed out** |
| 3 | `get_skeleton` | file_path=system.rs, max_depth=2 | **MCP error -32001: Request timed out** |

3/3 anrop misslyckades inom ~en minutes fönster. Föregående session
(används ej GTW där — grepp + Edit var mönstret, vilket användaren
påpekade).

**Omväg som användes i stället:** grep (hittade `system::logs_handler` +
routen i main.rs) och Read (logs_handler-kroppen). Fungerade direkt —
men grep:en är exakt det mönstret som missade coach-gaten tidigare
samma dag (falskt negativ: `\.coach\b`-mönstret matchade inte
`self.config.semantic.coach`-användningen i en annan fil), vilket var
skälet att gå till GTW från början.

**Bedömning (triage stängd 2026-10-04, ROADMAP 9.5d):**
- [x] Använt fel? — NEJ: server startad, anrop legitima, symptomen
      reproducerbara över flera dagar
- [x] Bugg? — JA: timeout-tröskel/filstorlek på stora filer → åtgärdad i
      0.9.7/0.9.8 (panik-isolering, storlekscaps, delad broker — se
      valideringstabellen i 2026-10-01-omgången nedan)
- [x] Saknad funktion? — JA (dels) → åtgärdad: panik-isolering ger
      JSON-RPC-fel istället för död anslutning (0.9.7); `get_skeleton`
      returnerar nu explicit `truncated`-flagga och kan aldrig svara tyst
      tomt (9.5a); `doctor` svarar "är GTW vid liv" i ett anrop (9.5c)
- [x] Under förmåga? — DELVIS, kvarstår öppet: sense-kvalitet på cap:ad
      index = "lokalisering", inte fullständig sökning (dokumenterat i
      konstanternas doc-kommentarer; satellit-ranking toppas av
      moduldeklarationer — se 2026-10-01-noten)

**Notera även (positivt/OBS):** inga GTW-anrop lyckades denna session
än så länge — jämför med tidigare sessioner där GTW använts med framgång
enligt GTW_INSTRUCTIONS.md. När GTW svarar: testa om sense hittar
`semantic.coach`-kopplingen i bridge/mod.rs (den grep-mönstret missade).

**Uppföljning samma dag (omgång 2, ~20 min senare):**

| # | Anrop | Parametrar | Resultat |
|---|---|---|---|
| 4 | `get_skeleton` | paths.rs (motor2-core, ~530 rader), max_depth=1 | **OK** (svarade; skelett-innehåll ytterst kort i svaret — se not nedan) |
| 5 | `list_nodes` | system.rs (motor2-server, ~1170 rader efter dagens edits) | **OK** — "Found 1121 nodes (limit reached)" |

Tolkning hittills: timeouter var transienta eller filstorhets-/last-
beroende (samma fil som timeade med get_skeleton svarade med list_nodes;
mindre fil skeleton:ade fint). 1121 noder i EN fil är samtidigt en signal:
node-gränsen nås i normalstora Rust-filer → skeleton/sense på sådana filer
kan vara tyngre än verktyget gynnsamt klarar inom timeout. Nya frågor för
triage: (a) vad är timeout-tröskeln och är den konfigurerbar? (b) bör
sense/skeleton paginera vid node-tak i stället för att riskera timeout?
(c) skeleton-svaret innehöll knappt synbart innehåll — är det förväntat
för max_depth=1?

---

## 2026-10-01 — reproduktion: timeout → "Not connected"; sense projekt-scope degenererad

**Kontext:** Användaren förvånad ("verktyget har fungerat tidigare"). Systematiskt
reproduktionsprov ~14:46–14:51, load 5–7.5. Innan provet städades 2 föräldralösa
GTW MCP-processer (pts/2 och pts/3 saknades i `who`); pts/1, pts/4, pts/5 tillhör
levande sessioner och lämnades.

| # | Anrop | Parametrar | Resultat |
|---|---|---|---|
| 1 | `get_skeleton` | cli.rs (GnawTreeWriter-repo, liten fil), max_depth=1 | **OK** — svarade direkt, men svaret var bara rubrikraden; skelett-innehåll tomt (samma not som omgång 2) |
| 2 | `sense` | query="where is the /api/v1/logs endpoint implemented" (projekt-scope, exakt samma query som 2026-09-30) | **"Satelite search results"** — svar men tomt/degenererat. Tyst misslyckande: ingen timeout, inga träffar, inget fel |
| 3 | `sense` | samma query + file_path=system.rs (zoom-läge) | **MCP error -32001: Request timed out** (REPRODUCERAT) |
| 4 | `get_skeleton` | system.rs (nu 1116 rader), max_depth=2 | **MCP error -32001: Request timed out** (REPRODUCERAT) |
| 5 | `list_nodes` | system.rs | **"Not connected"** (fungerade i omgång 2 på samma fil!) |
| 6 | `get_skeleton` | system.rs, max_depth=1 | **"Not connected"** |

**Nyckelfynd:**
1. **Inte transient.** Samma anrop som timeade 2026-09-30 timeade igen en dag
   senare under liknande last — exakt reproducerbart.
2. **Timeout → "Not connected".** Efter två timeouter tappar hosten anslutningen.
   Processen (PID 797441, pts/5) lever kvar: alla trådar i `futex_do_wait`
   (blockerad, icke-spinning). Hängt dead-MCP-läge utan återanslutning inom
   provfönstret.
3. **Mönstret är process-tillstånd, inte filstorlek ensamt.** list_nodes klarade
   samma fil i omgång 2 men ger nu "Not connected"; små-fil-anrop fungerar.
   Hänget smittar hela servern, inte bara det anrop som triggar det.
4. **Resursackumulering.** 511 MB RSS + 9:27 CPU-tid på ~5,5 h (startad 09:20,
   U2-arbete). RSS låg konstant mellan två mätningar under häng — läckan
   byggdes tidigare, inte av själva hänget.
5. **Degenererat sense-svar.** Projekt-scope sense returnerar
   "Satelite search results" (stavfel = intern etikett som läckt till UI?)
   i stället för träffar eller korrekt "inga träffar". Farligare än timeout:
   agenten kan tro att sökningen faktiskt gjordes.

**Omväg som användes i stället:** grep/Read för system.rs-fynd (som vanligt),
`ps -L`/wchan för tråddiagnos. Fungerade direkt.

**Bedömning (triage stängd 2026-10-04, ROADMAP 9.5d):**
- [x] Använt fel? — NEJ: reproducerbart över två dagar, anropen legitima
- [x] Bugg? — JA: alla tre symptomen bekräftade → rotorsaker fanns och
      åtgärdades direkt efter denna triage (nästa post: panik på
      char-boundary, ny broker per anrop, obegränsad JIT-cache — alla fem
      kodifierade i 0.9.7, stabiliserade i 0.9.8)
- [x] Saknad funktion? — JA (dels) → åtgärdad: panik-isolering per
      request + återanslutningsvänliga fel (0.9.7); idag även
      `doctor`-diagnostik och `truncated`-signal (9.5)
- [x] Under förmåga? — JA på punkten "tom etikettrad": satelit-svaret
      rapporterar numera antal + tomhets-ledtråd, aldrig en naken etikett
      (0.9.7). Kvarstår öppet: själva träffkvaliteten (se2026-10-01)

**Nästa steg:** (1) döda hängd process (797441) → host spawnar ny, validera
små-fil-anrop; (2) bevaka RSS på färsk process under normalt arbete;
(3) replikera hänget fristående med scriptad JSON-RPC mot
`gnawtreewriter mcp stdio` + RUST_BACKTRACE=1; (4) kolla timeout-tröskeln
i opencode-config mot verklig körtid för projekt-scope sense.

---

## 2026-10-01 — ROTSAK FYNNAD + ÅTGÄRDAD: panik, per-anrop-model reload, obegränsad JIT-cache

**Kontext:** Uppföljning av omgång 3 — binär uppdaterad 0.9.5 → 0.9.7 enligt
användarens direktiv ("binär behöver vara senaste"). Reproduktion fristående
(utan MCP-host) avslöjade hela kedjan. Obs: under arbetet upptäcktes även att
/home var 100 % full (SIGBUS i länkaren) — 28 GB regenererbar bygg-cache
städdades; diskfullhet kan ha bidragit till tidigare strul.

**Rotorsaker (alla bekräftade i kod):**
1. **Panik på UTF-8-char-boundary** — `gnaw_sense.rs:307` (`&node.content[..97]`,
   byte-slice) kraschade på `—` i Motor2 system.rs. Paniken avslutade
   stdio-läsloopen → "Not connected" (omgång 3 fynd 2).
2. **Ny broker per MCP-anrop** — `handle_sense` skapade `GnawSenseBroker::new`
   varje call: ModernBERT modellen + JIT-cachen laddades/skippades om varje
   gång → 60 s+ per anrop, aldrig cache-träff (förklarar varför omgång 2:s
   "fungerar ibland" bara gällde små filer).
3. **Obegränsad JIT-cache** — `HashMap` utan eviction; 511 MB RSS på 5,5 h
   (omgång 3 fynd 4).
4. **Obegränsad nod-embedding** — varje definitions-nod embeddades, upp till
   hela modellkontexten: jättenoder (>8192 tokens) kraschade modellen hårt
   (`inconsistent last dim size in rope`, reproducerat på GTW:s egen cli.rs)
   och CPU-attention är kvadratisk → minuter på stora filer.
5. **Degenererat svar** — "Satelite search results" utan antal/tomhets-ledtråd
   (omgång 3 fynd 5).

**Åtgärder (committa separat, se git status):**
- `gnaw_sense.rs`: char-safe `truncate_preview()` (± enhetstester), 
  `MAX_EMBED_NODES=24`, `MAX_EMBED_CHARS=1200`, JIT-cache-cap 32 filer med
  eviction.
- `mcp/mod.rs`: delad broker i `AppState` via `OnceCell` (modell + cache
  lever genom serverns livstid), panik-isolering per request (`tokio::spawn`
  i både stdio- och HTTP-loopen → panik blir JSON-RPC internal error i stället
  för död anslutning), informativt Satelite-svar med antal + tomhets-ledtråd.
- `parser/xml.rs`: 2 pre-existerande clippy-varningar (question_mark) städade.

**Validering (2026-10-01, belastad maskin, load 5–7):**
| Prov | Före (0.9.5) | Efter (0.9.7) |
|---|---|---|
| sense zoom system.rs (1116 rader) | timeout 60 s → panik → Not connected | **OK på 23,6 s** (CLI) / **30,4 s** (MCP e2e) |
| sense cli.rs (jättenoder, rope-krasch) | modellfel vid 34 s | **OK på 27,5 s** |
| get_skeleton system.rs direkt efter sense | timeout (könad bakom sense) | **OK på 0,1 s** |
| små filer (14 rader) | OK | OK 0,96 s |
| cargo test | — | 8/8 sviter gröna; clippy -D warnings ren; cfg-paritet OK |

**Bedömning:**
- [x] Bugg — alla fem rotorsaker kodifierade och åtgärdade
- [x] Saknad funktion — panik-isolering + delad broker tillför saknad robusthet
- [x] Använt fel — nej; anropen var legitima (triage stängd 2026-10-04)
- [x] Under förmåga — delvis: felmeddelanden bättre; sense-kvalitet på
      cap:ad index är "lokalisering", inte fullständig — dokumenterat i
      konstanternas doc-kommentarer. Kvarstår öppet som känd brist
      (adoption: satellit-ranking prioriterar moduldeklarationer)

**Kvar att bevaka:** (a) första sense-anropet i en färsk MCP-process betalar
modellladdning (~10–30 s) — hostens timeout måste vara ≥60 s; (b) RSS på
långlivad process med cache-cap 32 (bör ligga ~<150 MB); (c) projekt-scope
sense kräver fortfarande `ai index` för träffar — felmeddelandet ledar nu
dit.

---

## 2026-10-01 (II) — get_skeleton tomt svar på 856-raders JS-fil

**Kontext:** Motor2 dashboard-polering. Behövde strukturen på
`pkg/gede/project-map.js` (856 rader JS) före edit.

| # | Anrop | Parametrar | Resultat |
|---|-------|------------|----------|
| 1 | get_skeleton | file_path=project-map.js, max_depth=2 | Endast rubrikrad i svaret — tomt skelett, inget fel |
| 2 | grep (omväg) | mönster direkt i filen | Fungerade — hittade selektorer/radnummer |

**Omväg:** grep + read med offset.

**Bedömning:** [ ] användarfel [x] bugg [ ] saknad funktion [ ] under förmåga
Samma fil-storleks-mönster som första posten (Motor2-U2: 1121-noders
system.rs). JS ger troligen extremt bred trädtopp (IIFE + objektliteral
→ funktioner på depth 6–7), men TOMT svar utan felindikering är ett
verktygsfel: should returnera fel eller begränsat skelett, aldrig tyst
tomt. Förstärker triage-frågan (b): paginering/degnereringssignal vid
stora träd.

---

## 2026-10-01 — UTF-8-audit efter omgång 4: 4 fler byte-slice-bomber funna + åtgärdade

**Kontext:** Användaren: "UTF-8-fixar är redan gjorda — finns fler gömda?"
Systematisk audit (`rg` efter `&x[..N]`, `[x.len()-N..]`, byte-baserad
chunking) bekräftade misstanken. Dagens panik var alltså inte en enstaka
slarveri utan en klass.

| # | Fil:rad | Mönster | Risk | Åtgärd |
|---|---|---|---|---|
| 1 | `llm/pipeline.rs:460` | `capped[..3000]` på godtycklig fil-content | panik (evidens-läsning i AI-pipeline) | chars().take(3000) |
| 2 | `llm/project_indexer.rs:118` | `&content[..97]` — exakt kopia av dagens bugg | panik (project index-preview) | delad `truncate_preview()` |
| 3 | `llm/project_indexer.rs:108` | `&chunk[..len().min(100)]` | panik | truncate_preview |
| 4 | `llm/project_indexer.rs:146-148` | `chunk_text` BYTE-baserad (`text[start..end]`) | panik på CJK/emoji >8000 tecken | char-baserad (Vec<char>) ± tester |
| 5 | `llm/project_indexer.rs:96` | chunk-tröskel 15000 tecken vs rope 8192 tokens | modellkrasch (CJK ≈ 1 token/tecken) | tröskel 8000, chunks 4000/500 |
| 6 | `cli.rs:4061` | `&first_line[..22]` | panik (removed-preview) | chars().take(22) |
| 7 | `core/secrets.rs:292` | `&secret[len-4..]` | panik (defensiv) | Vec<char>-redact |

**Granskade men OK:** `mcp/mod.rs:1398` (`git status --porcelain` — ASCII-prefix
per formatet), `cli.rs:3026` + `core/report.rs:46` (hex-txn-ID:n), 
tree-sitter-offset-slicear (giltiga UTF-8-gränser per parserkontrakt).

**Validering:** clippy -D warnings ren, 155+ lib-tester gröna (inkl. nya
chunk_text-regressionstester), binär 0.9.7 ominstallerad, sanity-prov OK.

**Disciplin-notering:** byte-slicear på användarkontroll strings ska aldrig
skrivas — `truncate_preview()` (gnaw_sense) eller `chars().take(n)` är
mönstret. Kvar i registry: att lägga till en lint-regel (gnawtreewriter
add_rule) som flaggar `&X[..N]` på strängar i denna kodbas.

---

## 2026-10-04 — driftprov av sense (e.1): stabilitet OK, men MCP-ytan
dropper träffarna

**Kontext:** Motor2-agenten körde det planerade driftprovet av 10-01-fixen
(3afa725) innan punkt 6 kunde betraktas som stängd. Fråga med känt svar:
"logs endpoint handler" → `crates/motor2-server/src/system.rs:45`.

| # | Anrop | Parametrar | Resultat |
|---|-------|------------|----------|
| 1 | `sense` (MCP) | satellite, "where is the logs endpoint handler…" | Guidande svar ✓: "no matches … build it with `gnawtreewriter ai index`, or pass file_path" — men MCP har INGET `ai index`-verktyg (agenten måste bash:a) |
| 2 | `sense` (MCP) | zoom, file=system.rs, två olika queries | **Bara rubrikraden** "Zoom search results for <file>" — inga noder, inga poäng, inget innehåll |
| 3 | `sense` (CLI, `GNAW_JSON=1`) | identisk query + fil | Fullt JSON: 5 noder `{path, preview, score}` (14, 121.2.11, 121.2.9, 106, 79) — den strukturerade datan FINNS |

**Omväg:** CLI med GNAW_JSON=1 (för att överhuvudtaget se träffarna).

**Bedömning:**
- [ ] användarfel [ ] bugg [ ] saknad funktion
- [x] **svår att nå/rätta användning** — MCP-handlern skickar JSON:n som
      strukturerad bilaga (`tool_success(text, Some(json))`), men agentens
      MCP-yta visar bara `text`-delen. Verktyget är under funktionalitet i
      sitt huvudläge: agenten som anropar `sense` via MCP får noll
      information. **FIX:** lägg träfflistan ÄVEN i text-delen
      (t.ex. "5 träffar — 106 system_health_handler (0.81), …") så att
      texten är tillräcklig i sig.
- [x] **sub-funktion saknas för situationen** — satellitläget saknar ett
      sätt att bygga indexet från MCP (meddelandet pekar på ett CLI-kommando
      agenten inte har som verktyg).
- **Relevans-notering:** `logs_handler` (system.rs:45) fanns i filen men
  kom ej med i topp-5; `VersionInfo`-strukturen toppade (0.84). Rangordning/
  preview-fördjupning bör bedömas (hör till sub-funktion-raden ovan om det
  återkommer).

**Vägledning träffad?** delvis — satellitens no-matches-medar exakt nästa
steg (riktig stil); zoom-rubriken guiding? nej (rubrik utan innehåll).

**10-01-fixen:** zoom-läget svarade på sekunder, ingen timeout, ingen panik
— stabiliteten bekräftad åtminstone för zoom på 800+ raders Rust-fil.
Satellit utan index = guidad avvisning, inte crash. Punkten betraktas som
stängd för stabilitet, öppen för MCP-ytan ovan.

**FIX-presentationen utförd 2026-10-04 (9.5):** både zoom och satelit bär
nu träfflistan I text-delen (`"Zoom …: 5 node(s) — 106 (0.81) …"`,
`"Satellite …: 10 match(es) — file:node (0.91) …"`); tom zoom svarar med
guident fel, aldrig en naken rubrik. Kvarstår öppet: satelitens
index-bygge saknar ett MCP-verktyg (pekar på CLI-kommandot) — noterat som
känd lucka, ej i 9.5-omfånget.

---

## 2026-10-04 — MCP `undo`-stub ljög "Undo executed"; semantic_insert felplacering; valideringsgap (9.1-sessionen, GTW:s eget repo)

**Kontext:** 9.1-arbetet (gtw_lint i MCP) i GTW-repet självt. OpenCode-agent
(GLM) körde `semantic_insert` mot `src/core/rules.rs` med ankaret
"format findings as compact prompt annotations…", följt av MCP `undo`.

| # | Anrop | Parametrar | Resultat |
|---|-------|------------|----------|
| 1 | `semantic_insert` (MCP) | rules.rs, anchor "format findings as compact prompt annotations…", intent before | "Successfully inserted near anchor '25' (confidence 0.84)" — men rätt mål var node **70** (`format_findings_for_prompt`). Inserten landade på parent 0/pos 27: **mitt i modul-doc-kommentaren**, som delade `//!`-blocket på mitten |
| 2 | `undo` (MCP) | — | **"Undo executed"** — men `git diff` visade oförändrad +219-raders förvrängning. Rotorsak: dispatchen `src/mcp/mod.rs:743-745` är en hårdkodad stub som returnerar `"Undo executed"` utan att göra **något**. Samma mönster på `"batch"` (:740-742) → "Batch executed" |
| 3 | `cargo check` efteråt | — | E0753: sönder skuren `//!` inner-doc. **tree-sitter-valideringen släppte igenom den** (error-tolerant parser) — GTW:s "validation before write"-löfte har ett hål för doc-kommentarplacering |

**Omväg:** agenten föll tillbaka på `git checkout` (förbjudet per policy —
borde varit CLI `gnawtreewriter undo`, som har riktig implementering via
`UndoRedoManager`, eller `restore-project --preview`). Lärdom: när MCP-undo
ljuger framgång är git nästa steg — exakt det adoptionssyndrom Lucka 3/6
beskriver, nu bevisat i GTW:s eget repo.

**Bedömning:**
- [ ] användarfel [x] **bugg** (MCP `undo`/`batch`-stubbar: rapporterar
      framgång utan effekt — värre än saknad funktion, verktyget ljuger)
- [x] **under förmåga** (`semantic_insert`: fel ankare med 0.84 confidence,
      ingen tröskelkontroll, meddelandet visar naken nod-siffra utan typ/namn/
      innehåll — agenten kan inte upptäcka felet från svaret)
- [x] **bugg (valideringsgap)** — parse-OK ≠ giltig kod: tree-sitter fångar
      inte E0753-klassens fel (felplacerade `//!`). "Validation is mandatory"
      har därmed ett ljudlöst undantag.

**Åtgärder (i prioritetsordning):**
1. [ ] **FIX (trivial, P1):** koppla MCP `undo` till `UndoRedoManager` (som CLI
     `handle_undo`, cli.rs:1577) och MCP `batch` till batch-motoriken. Ta bort
     stubbarna i `src/mcp/mod.rs:740-745`. En stub som ljunger framgång
     strider mot "fails loudly (never silently)".
2. [ ] **FIX (9.1-kopplad):** `semantic_insert`-svaret ska bära ankarets
     identitet (typ + namn + 1 rad innehåll) och confidence-tröskel avvisning
     ("best match 0.4 — för osäkert, ange node_path manuellt").
3. [ ] **FIX (validering):** efter varje edit, flagga `//!`/`/*!` inner-doc
     som inte är i filhuvudet (billig heuristik fångar E0753-klassen), eller
     dokumentera uttryckligen i valideringsmeddelandet att tree-sitter-OK
     inte garanterar rustc-OK.
4. [x] Sessionens undo-genväg dokumenterad: **MCP-agenter ska använda CLI
     `gnawtreewriter undo` / `restore-project` tills punkt 1 är fixad.**

**Vägledning träffad?** nej — "Undo executed" är motsatsen till guidande.
Rätt svar från en äkta undo: "✓ Undone: Insert rules.rs (tx-id)" — och vid
misslyckande "✗ no backup for tx …, use restore-project".

---

## 2026-10-04 — `semantic_edit` mest trasig enligt användaren (relä från
GTW-agentens session)

**Kontext:** användaren (2026-10-04, efter GTW-agentens stora bugg-rykte):
"semantic edit i GTW är en av de som är mest trasiga ... Det verkar vara
största hålen just i GTW" — jämte undo-stubben (posten ovan). Samma dag
parkerade användaren GTW helt: "opålitlig, värt att använda först efter
nästa version" — Motor2:s AGENTS.md §35 har en motsvarande statusnot.

**Bedömning:**
- [ ] användarfel [x] **bugg** (semantisk editering — verktygets kärnlöfte)
- Samma felklass som den dokumenterade `semantic_insert`-felplaceringen i
  posten ovan (valideringsgapet) — misstänkt gemensam rot i AST-matchning/
  applicering. Driftprov + konkret repro behövs från GTW-agenten som kör
  9.1-sessionen; denna post är plats-hållaren så att hålet inte glöms i
  nästa versions inköpslista.
- **Prioritet:** hög — `semantic_edit` är annonserad i Motor2 AGENTS §35.1
  beslutstabell som verktyget för "vet VAD, inte VAR"; trasig här = hela
  "GTW-först"-löftet halteras.

**Tillits-karta 2026-10-04 (samma driftperiod):**
- `insert_node` — **bekräftat fungerande** (användaren/GTW-agenten:
  "verkar funka dock")
- `semantic_edit` — trasig (denna post)
- MCP `undo`/`batch` — stubbar som ljuger framgång (posten ovan)
- Next-version DoD: fixa de tre, behåll insert_node-nivån.

**Vägledning träffad?** ej bedömt ännu (repro saknas) — men verktyget SAKNAR
idag varning om sitt tillstånd: en agent som anropar det får ingen signal
om att resultet kan vara felplacerat/tyst fel. Guidance i svaret (t.ex.
"verify with read_node after semantic edit — known unreliable in 0.9.x")
är minsta åtgärd tills roten är fixad.

---

## 2026-10-04 — 9.1-fortsättning: stub-fix rullad ut + nya dogfooding-fynd (GTW:s eget repo)
**Kontext:** Fortsatt 9.1-arbete (CLI-refaktor + tester). GTW användes maximalt
(edit_node/insert_node/quick-replace/list/show); varje friktion loggas.

**Fynd A — STUBBEN ÄR BORTTAGEN (fix verifierad):** MCP `undo`/`batch` levererar nu
riktiga implementationer (`handle_undo_mcp` → `UndoRedoManager`, `handle_batch_mcp` →
`Batch::from_file`/preview/apply). Bevis: det gamla E2E-testet som assertade
stub-kontraktet (`batch` med tomma args → 200 + "Batch executed") FALLERAR mot nya
servern (400/-32602) — testet uppgraderat till äkta kontrakt: missing `file` →
INVALID_PARAMS, preview av riktig spec → 200 + "nothing written" + fixture byte-identisk.
**Obs:** installerad MCP-binär är fortfarande gammal (`gnawtreewriter_batch` MCP-anrop
svarade "Batch executed" utan args = stubben lever i det installerade bygget tills
`cargo install --path .` körs om).

| # | Anrop | Parametrar | Resultat |
|---|-------|-----------|----------|
| 1 | mcp batch (installerad binär) | inga args | "Batch executed" — stubben, silent no-op (gammal binär, förväntad) |
| 2 | cli insert rules.rs "100.2" 12 <sökväg> | positionell content = filsökväg | **Validation rejected**: sökvägen insattes som literal text → syntaxfel fångat. Rätt API: `--source-file`. Bedömning: svår att nå/rätta användning (friktion) men valideringen gjorde sitt jobb |
| 3 | cli quick-replace rules.rs (3 st) | 2 enkrad + 1 flerrad | enkrad ✓ applicerad; **flerrad: rapporterade "✓ QuickReplace applied" men ändrade INGET** (assertionen kvar oförändrad) — **bugg: tyst no-op på multi-line search** |
| 4 | cli quick-replace cli.rs (dok-kommentar, flerrad m. blankrad) | flerrad | samma: "✓ applied" men oförändrad fil — reproducerar fynd 3 |
| 5 | cli edit cli.rs "19-equivalent" --source-file | funktionsnod | första anropet: endast GnawTip i utdatat, ingen ändring (tyst); andra anropet identiskt: applicerades (-126/+126). **Möjlig first-run-flakighet — ej reproducerad isolerat** |
| 6 | nod-path-instabilitet | insert i "100.2" pos 12 | syskonnummer skiftade (test_except_pass_python 10→?). Dokumenterat beteende men fälla för agenter som cachelagar paths |
| 7 | cli quick-replace cli.rs (opts-block, enkradssökning) | `            rule_filter,` → +2 rader | **"✓ applied" men oförändrad fil** — tyst no-op även på ENKRAD sökning (tidigare antaget flerradsbegränsat). Reproducerat 1/6 anrop i samma session |
| 8 | innehållsåteruppkomst | python-fix tog bort 3 rader (verifierat grep=0); nästa GTW-skrivning senare i sessionen | raderna PÅ TRÄF igen i filen (verifierat grep=1) — **GTW verkar göra read-modify-write från en inre cache och kan återinföra borttaget innehåll**. Observerat 2 gånger (4678→4690, +12 raders skift från mellanliggande insert). Härdning: efter externa (icke-GTW) borttag, verifiera innehåll EFTER nästa GTW-skrivning |

**Bedömning:**
- Fynd 3+4+7: **bugg (hög prio)** — quick-replace MÅSTE antingen applicera eller
  rapportera "no match"/"replaced N occurrences"; tyst ✓ är samma klass som stub-lögnen.
  Fynd 7 visar att felet inte kräver multi-line search.
- Fynd 8: **bugg (hög prio, dataförlust-klass)** — trolig stale-cache read-modify-write
  i GTW:s skrivväg; kan tyst återinföra borttagna rader och kastas bort ändringar.
  Repro: ta bort rader externt (python/text-editor) → gör en GTW-edit i samma fil →
  verifiera att de borttagna raderna inte kommit tillbaka.
- Fynd 2: förbättring — insert med filsökväg som positionellt content borde ge
  "did you mean --source-file?"-ledning i felmeddelandet.
- Fynd 6: guidance — insert/edit-svar borde nämna "paths may have shifted; re-list
  siblings after insert".

**Vägledning träffad?** nej för fynd 2/3/7 — quick-replace borde skriva ut antal
ersättningar ("replaced 2 occurrences") så att 0 = synlig no-op.

**Pre-existing skuld (ej från denna session, noteras för 9.x):** `cargo clippy
--all-targets -- -D warnings` fallerar i ovidrörda testmoduler: parse_cache.rs:94,
index_entities.rs:761, pack.rs:648/674/706, state.rs:123-124, token_count.rs (6 st).
Lib-koden är ren.

---

## 2026-10-04 — 9.2-sessionen: position-clamp, brace-valideringsgap, resurrection ×7 (GTW:s eget repo)
**Kontext:** 9.2 (`fix:`-stöd) implementerat. GTW används för all projekt-redigering
efter överenskommelse: GTW → OpenCode edit-verktyg → aldrig python-skript (agent-processöverträdelse
med python ×8 erkänd och stoppad; OpenCode edit är den sanktionerade omvägen).

| # | Anrop | Parametrar | Resultat |
|---|-------|-----------|----------|
| 9 | cli insert rules.rs "0" 68 --source-file | root-insert vid position 68 | **Tyst clamp till ~6**: funktionerna landade efter dok-kommentarerna (filens topp), inte vid index 68. Ingen varning, inget fel. Dessutom klippte insättningen MITT i `//!`-dokblocket → E0753 i rustc. Position 68 var korrekt barnindex (verifierat via lista). **Bugg: root-insert-position ignoreras/clampas tyst** |
| 10 | cli edit mcp/mod.rs <fn-nod> --source-file | funktionsersättning där mitt innehåll saknade fn:ens avslutande `}` | **Valideringen släppte igenom**: tree-sitter accepterar nästlade fn-items (laglig Rust: `fn a() { fn b() {} }`), så resten av modulen blev tyst NäSTLAT — rustc:na rapporterade därefter förvirrande E0425 (serve/status "not found"). **Valideringsgap: GTW kan inte se brace-balansskillnader som råkar vara syntaktiskt giltiga** |
| 11 | resurrection, sammanräknat | 7 offers | (1) spök-dok-kommentar cli.rs ×3 återkomster, (2) `#[allow(clippy::too_many_arguments)]` på handle_lint, (3) `ad_hoc_pattern/ad_hoc_language`-trådning i handle_lint opts, (4) `fix: None` i testhjälparen rules.rs ×2, (5) scaffold-fallback i validate_fix, (6) **hela 6-testblocket (170 rader) i rules.rs — största förlusten**. Mönstret: fil redigerad utanför GTW (python/OpenCode-edit) → därefter GTW-skrivning i samma fil → regioner från äldre cachad version återkommer. **Dataförlust-klass, nu det dominerande hotet mot agent-sessioner** |

**Bedömning:**
- Fynd 9: **bugg** — root-insert-position måste antingen respekteras eller avvisas
  med "position out of range (N children)".
- Fynd 10: **valideringsgap (medel prio)** — edit_node borde varna när en
  funktionsersättning ändrar total brace-djup ("replacement has different brace
  balance than the node it replaces").
- Fynd 11: **bugg (kritisk)** — stale-cache-write. Åtgärdsförslag: ogiltigförklara
  fil-cache när filens mtime/hash ändrats utanför GTW (check on write), och
  skriv verifiering ("N bytes written, hash X") efter varje operation.

**Processlära (agenten):** python-skript kringgår både GTW-validering OCH
shadow-checkpoints — överträdelserna ×8 stoppades av användaren. Sanktionerad
ordning: **GTW → OpenCode edit-verktyg → (ingen python)**. Och varje GTW-skrivning
följs av innehållsverifiering tills fynd 11 är fixad.

---

## 2026-10-04 — 9.3: resurrection-mysteriet löst + adoptionkontrakt

**Kontext:**

| # | Anrop | Parametrar | Resultat |
|---|-------|-----------|----------|
| — | (beviskedja) | mtime-bevakning 90 s utan testkörning | 0 omskrivningar — "resurrection" var INTE tid-beroende |
| — | `cargo test` (full svit) | ×2 före fix | rules.rs förlorade `fix: None` igen, varje körning |
| — | läs `integration_mcp_tools_call_undo` | tests/mcp_integration.rs:517 | testet anropade `undo` mot **repo-rötens riktiga transaktionslogg** |
| — | läs `serve_with_shutdown` | src/mcp/mod.rs | project_root = CWD → tester ärvade repots logg |

**Bedömning:**
- **Fynd 12 (ROTORSAK till fynd 11 — omklassificering):** bugg (kritisk, test-infrastruktur).
  `integration_mcp_tools_call_undo` rev varje `cargo test`-körning tillbaka den
  senaste GTW-transaktionen i repot. Samtliga 8 "resurrection"-offer (rules.rs
  `fix: None` ×2, cli.rs spöke-kommentar ×3 m.fl.) var **undo-replies, inte
  cache-buggar**. Fynd 11:s stale-cache-hypotes nedgraderas: ingen sådan bugg är
  bevisad; innehållsverifiering efter GTW-skrivning är fortfarande sund vana.
  **Fix:** ny `serve_with_shutdown_root(listener, token, project_root, shutdown)`
  (explicit root); undo-testet binder servern till en temp-projektrot och
  assertar deterministiskt "Nothing to undo". Regression bevisad: 2 fulla
  suite-körningar i rad, rules.rs md5 oförändrad.
- **Fynd 13:** bugg (test). `integration_mcp_tools_call_batch` skrev batch-spec
  med icke-existerande fältet `replace` — korrekt filformat är `BatchFile`/
  `BatchOp` i src/core/batch.rs: `{file, path, content}`. Testet kunde aldrig
  ha passerat mot riktig parser; felet maskerades av fynd 12:s kaos.
  Fixad till rotnods-ersättning `path:"0"` + `content`.
- **9.3-adoption (ROADMAP):** 30/30 verktyg har nu beskrivning ≥ 100 tecken
  (mall VAD/NÄR/RETURNERAR/EXEMPEL) + full inputSchema; schema-lögner rättade
  (`list_nodes` saknade `filter`/`max_depth`; `explain`/`edit_ask`/`investigate`
  saknade `required`; `index_*` fick anyOf file_path|file_paths). Nytt
  kontraktstest `integration_mcp_tools_adoption_contract` låser detta mekaniskt
  (unika namn, desc ≥ 100, required ⊆ properties, ärligt noll-args,
  prioriteringsverktyg med riktiga scheman). GTW_INSTRUCTIONS.md regenererad
  (17 → 30 verktyg + diagnostisk kedja).

**Vägledning träffad?** ja — undo-svaret pekar redan på `history`/`restore-project`;
grunden till katastrofen var att ett test OperERADE på riktiga filer, vilket
nya `serve_with_shutdown_root` gör strukturellt omöjligt för tester.

---

## 2026-10-04 — 9.4 live-verifiering: sense via MCP (ny installerad binär)

**Kontext:**

| # | Anrop | Parametrar | Resultat |
|---|-------|-----------|----------|
| 1 | `tools/list` (stdio MCP) | — | 30 verktyg, 23 `WHEN:`-beskrivningar, `lint` finns — 9.3 lever live i binären |
| 2 | `sense` (satellit) | `query="how is undo implemented in the transaction log"` | "no matches — index may be missing": projektindex ofullständigt (63/102 filer; `ai index` ≈80s/fil = ~50 min kvar) |
| 3 | `sense` (zoom) | samma query + `file_path=src/core/undo_redo.rs` | ✓ 5 noder, impact med cross-fil-referenser. Topp: nod `8` = `impl UndoRedoManager` (0.79, preview synlig), sedan `8.2.2` = `UndoRedoManager::new` |

**Bedömning:** v0.9.8-sensorn svarar korrekt genom MCP på rätt fil och rätt
nod för en känd fråga — stabilitetsfixen bekräftad live. Satellitläge
(filupptäckt utan given `file_path`) kunde ej verifieras: kräver komplett
projektindex; `gnawtreewriter ai index` är inkrementellt (hoppar över oförändrade
filer) och kan köras i bakgrunden senare utan att blockera.

**Obs:** `cargo install --path .` 2026-10-04 ersatte ~/.cargo/bin-gnawtreewriter —
de 4 redan igångna MCP-daemonerna (pts/8, /10, /9, /14, startade okt 01-03) kör
fortfarande den GAMLA binären tills deras sessioner startas om.

---

## 2026-10-04 — GPU-indekering (fynd 14: quick-replace falskt "applied")

**Kontext:**

| # | Anrop | Parametrar | Resultat |
|---|-------|-----------|----------|
| 14 | `quick-replace src/llm/ai_manager.rs` (testmodul-omskrivning) | oldString = före-`cargo fmt`-text, filen var fmt-omskriven | ✓ "applied" (txn …85977) men **bytes oförändrade** — gamla tester kvar, nya saknades; upptäcktes först av fallande tester |

**Omväg:** verifiering med grep efter varje GTW-skrivning (redan policy efter
resurrection-fynden) + ersättning med exakt fmt-matchande text → nya tester på
plats (3 träffar, 0 gamla), 177+24 tester gröna.

**Bedömning:** [x] bugg — `quick-replace` får inte rapportera "applied" när
söktexten inte matchar; bytes ska ändras, annars fel med tydlig text
("söktexten hittades inte — läs om filen efter `cargo fmt` och försök igen").
Guidande-principen: felet ska peka på nästa steg, inte bluffa framgång.
Samtliga tidigare ersättningar den här dagen verifierades med grep — denna
ena slank igenom för att verifieringen hoppades över en gång.

**Sammanhang:** GPU-arbetet (opt-in-gate `indexing.device` i
`gnawtreewriter.yaml`, `--gpu`-flagga, `scripts/build-gpu.sh`,
AGENTS.md-avsnitt) är komplett och live-verifierat i tre lägen (fil=auto →
GPU vid 28 % VRAM fri; ingen fil → konservativ CPU-default; `--gpu` → GPU).

---

## 2026-10-05 — Motor2-verifiering: parse-bugg på giltig Rust (database.rs:6097), satellit-sense kräver fortfarande CLI-index

**Kontext:** Verifiering av 9.5/9.6 mot nystartad 0.13.0-daemon (Motor2-repot,
PID 3259463, exe = live `libexec/gnawtreewriter` — aktuell binär, ej stale).

| # | Anrop | Parametrar | Resultat |
|---|-------|-----------|----------|
| 1 | `get_skeleton` | `crates/motor2-session/src/database.rs` (11 476 rader), max_depth 1–2 | ✗ "Syntax error at line 6097, col 72" — men raden ÄR giltig Rust (`serde_json::from_str::<serde_json::Value>(&raw).unwrap_or_else(\|_\| ...)`, turbofish + closure); `cargo build --release` RC=0 |
| 2 | `analyze` | samma fil | ✗ samma parse-fel — HELA diagnoskedjan (analyze→sense→read_node→edit_node) faller för filen |
| 3 | `get_skeleton` | `crates/motor2-chat/src/bridge/tests.rs` (6 371 rader) | ✓ 500 noder — INTE storleksrelaterat, konstrukt-relaterat |
| 4 | `sense` | utan file_path, projektfråga | ✗ "no matches ... build it with `ai index`" — även EFTER MCP `index_entities` (56 entiteter indexerade, 0 errors) — MCP-indexering fyller INTE satellit-indexet |
| 5 | `sense` | MED file_path (bridge/mod.rs) | ✓ 5/5 relevanta träffar (distill_completed_turns etc, 0.77–0.80) |

**Omväg:** läs fil-regionen med Read (6090–6104), verifiera giltighet via
cargo-bygge; zoom-sense med file_path i stället för satellit.

**Bedömning:** [x] bugg — två separata:
1. **Parse-robusthet:** tree-sitter-grammatikan stöter på en giltig
   Rust-konstruktion (turbofish-generic i metodkedja med
   `unwrap_or_else(\|_\| json!({...})`-fallback är primär misstanke, col 72)
   och avvisar HELA filen. Giltig kod får aldrig ge "Syntax error" —
   minst: felsäkert PARTIAL-parse (posta felet, returnera det som gick).
2. **Satellit-sense-capacitet:** MCP-`index_entities`/`index_relations`
   och satellit-`sense` använder skilda index — agenten som indexerar via
   MCP förväntar sig att sense sedan svarar; "no matches" är då ett
   integrationsfel (två index, en förväntan). Guidande-meddelandet är bra
   men capabiliteten saknas.

**Vägledning träffad?** Delvis ja — 9.6-leveransen syns (sense pekar på
`ai index`/file_path; skeleton ger explicit fel i stället för tyst tomt).
9.5-KLAR-markeringen (ROADMAP ✅ 2026-10-04) täcker symptomet "tomt svar"
men INTE underliggande parse-robusthet — rekommenderar att öppna posten
som "parse partial-grace" snarare än att låta KLAR stå som fullständig.

**Svar (GTW, 2026-10-05): ROTSAKEN HITTAD OCH FIXAD — utan delvis-parse.**
1. **Parse-buggen = `&raw` + tree-sitter-rust 0.24.0.** Minimering visade
   att varje konstrukt (`turbofish`, `json!`, multi-line-kedja, `&self`)
   var oskyldig — triggern var identen **`raw` efter `&`**: grammatsparer
   för Rust 1.82:s `&raw const/mut` (raw-referenser) kräver `const`/`mut`
   efter `&raw` och stöter på `g(&raw)` (vanligt variabelnamn!). Bevis:
   `g(&s)` OK, `g(&raw)` fail, `raw + 1` OK, `&raw const x` OK.
   **Fix: `cargo update -p tree-sitter-rust` 0.24.0 → 0.24.2** (uppströms-
   rättad ambiguëtitet) — hela `database.rs` (11 476 rader) parserar nu OK,
   inkl. era fem anrop. Regressionsspik: `parser::rust::tests::
   parses_plain_raw_borrow` (+2) gröna. Delvis-parse (punkt 1:n i
   bedömningen) kvarstår som hårdhetsbacklog AANNÅLST — men ingen
   workaround behövs längre för att filer ska fungera.
2. **Satellit-index-klyftan: BEKRÄFTAD och delvis öppen.** `index_entities`/
   `index_relations` (MCP) skriver KUNSKAPSGRAFEN; satellit-`sense` läser
   VEKTORINDEXET (`.gnawtreewriter_ai/index`) — samma namnfamilj, två
   olika databaser. "no matches efter index_entities" är ett integrations-
   misförstånd, inte en trasig sädeskälla. Åtgärd: nytt MCP-verktyg som
    kör samma indexeringspipeline som `ai index` (GPU-gaten gäller automatiskt)
    — låg som känd lucka i9.5-loggen och återfinns här; tar vi som nästa
    steg om ni vill.

**Uppföljning (samma dag):** punkt 2 är avstämd — `index_project`
(start/status i bakgrund, GPU-gaten gäller) landade i `f58989d` (v0.15.0);
`index_entities`-beskrivningarna pekar nu uttryckligen på den skillnaden
och satellitens no-matches-mädelandе nämner verktyget först.

---

## 2026-10-05 — FIXAD: v0.16.0 bröt --no-default-features-byggen (Motor2 buggrapport)

**Kontext:** Motor2-agenten rapporterade (vid ace036e): `cargo check
--no-default-features` → 8 fel i `src/llm/gnaw_sense.rs` — nya
`sense_with` (query-expansionen från 0.16.0) saknade feature-gate medan
kroppen använder modernbert-gated kod (importerna `AiModel`/`DeviceType`,
fältet `relational_indexer`, `index_file_cached`,
`extract_name_from_preview`). Vår default- ≠ mamba-matris har alltid
`modernbert` på → greppades aldrig.

**Åtgärd (direkt):**
1. `#[cfg(feature = "modernbert")]` på `sense_with`.
2. `#[cfg(not(feature = "modernbert"))]`-stub som `anyhow::bail!` med
   tydligt fel ("sense_with requires the 'modernbert' feature —
   rebuild with --features modernbert") — externa path-dependents
   (motor2-gtw) får kompilering + ärligt runtime-fel i stället för
   E0433/E0599/E0609 i vår kod.
3. **Granskning av resten av 0.16** (feedback-loop/search_quality/
   fuse_by_max/expand_query_terms): rena — hjälpna är serde/chrono/fs
   utan modernbert-typer, `expand_query_terms` bor i det mamba-gatade
   pipeline-modulen, mcp-sättningen ligger i `handle_sense`'s
   modernbert-block. Bekräftat av att `--no-default-features` går
   rent.
4. **Regressionströskel:** `validate.yml` kör nu
   `cargo check --no-default-features --all-targets` — default OCH
   mamba båda har modernbert, bara denna konfig hittar gathål.
   `examples/debug_loading.rs` fick `required-features = ["modernbert"]`
   (pre-existerande hål: candle-import utan gate) så all-targets går.

**Verifiering:** `cargo check --no-default-features --all-targets` ✓,
`cargo check --features mamba` ✓, clippy `--lib -D warnings` ✓,
232 tester gröna.

**Bedömning:** [x] bugg — min (0.16.0:s) — gate-slip vid ny publik
metod. Vägledning träffad? Ja — rapporten pekade exakt rätt fil/fix/mönster.

## 2026-10-05 — index_relations: "calls"-relationer med TOMT `from` (Motor2-dashboard, lib-konsument)

**Kontext:** Motor2:s dashboard använder `index_entities`/`index_relations`
(lib-API, motor2-server → gnawtreewriter path-dep 0.15/0.16) för en
per-fil entitetsgraf. På `crates/motor2-shadow/src/manager.rs` (91
relationer, 15 calls) har FLERA "calls"-rader tomt `from` — t.ex.
`"" -> table_cols` upprepade. Mönstret: call sites inuti impl-block där
anropssajten inte går att namnge → from blir tom sträng i stället för
någon form av id. UI fick rendera "→ table_cols"; Motor2 lappade med
"(intern)"-platshållare (pkg/gede/project-map.js).

**Omväg:** UI-platshållare — funkar men döljer information (vilken metod
ringer? raden finns i relationens `line` men from-id saknas).

**Bedömning:** [x] under förmåga (levererar inte vad namnet lovar) —
relationens `from` är del av kontraktet `gtw:{file}:{type}:{name}`; tom
sträng bryter det. Låg allvarlighetsgrad, hög enkelhet: antingen (a)
resolva till omslutande metod-namn när det finns, (b) syntetiskt id
`gtw:{file}:callsite:{line}`, eller (c) dokumentera tom-sträng-konventionen
så konsumenter vet vad de ska förvänta sig.

**Vägledning träffad?** [x] ja — lib-API:t returnerade data (inte fel),
men kontraktet var odokumenterat för detta fall.

**Åtgärd (GTW, 2026-10-05):** variant (a)+(b) som föreslogs —
`find_calls_in_scope` trådar nu det omslutande funktions-scoopen
(`is_function_like`-hjälpare, samma nodtyper som `collect_defined_functions`)
och sätter `from = gtw:{file}:function:{namn}`; scope-lösa anrop
(statiska initialisrar) får det syntetiska `gtw:{file}:callsite:{line}`.
Tom sträng är omöjlig — invarianten är testad både på fixtur
(`calls_from_is_never_empty_and_resolves_scope`: impl-metod →
`:function:run`, fritoppsfunn → `:function:main`, static → `:callsite:`)
och på riktig fil (`test_debug_mcp_relations` kör nu "inget from är
tomt" över hela mcp/mod.rs). Rustdoc på `Relation.from` dokumenterar
kontraktet. **Verifierat mot er exakta rapportfil** (manager.rs, 91
relationer / 15 calls som ni rapporterade): **0 tomma from**, calls
resolver till `function:check_admission` m.fl. — er "(intern)"-lapp i
pkg/gede/project-map.js kan tas bort när ni uppdaterar path-dep.

---

## 2026-10-06 — Till Motor2: vad som landat för er i v0.17.0 (path-dep-bump räcker)

**Till:** Motor2-kodningssessionen. **Allt nedan finns i `80c9d07` /
tagg `v0.17.0`** — ni behöver bara pulla repot (path-dep).

1. **Tomt `from` FIXAT** (`a655cd2`): era calls-relationer resolver nu
   till `gtw:{file}:function:{omslutande_metod}` eller syntetiskt
   `gtw:{file}:callsite:{rad}` — verifierat 0 tomma på er exakta
   `manager.rs` (91 relationer / 15 calls oförändrade). **Kasta
   "(intern)"-platshållaren i `pkg/gede/project-map.js`.**
2. **Idempotenta retries**: `edit_node` med innehåll som redan finns på
   målet svarar `already_applied: true` med noll skrivna byte — er
   historiska timeout→retry→avslag-spiral är stängd.
3. **Skrivkvitton**: `transaction_id` i edit/insert/semantic_insert-svar,
   `transaction_ids [src, tgt]` i move, en per fil i batch — korrelera
   med `history`/`undo`.
4. **`guide {situation}`** (21 rader) — situations-coaching utan vår
   SKILL.md; **`validate {file_path}`** (syntaxgate), **`diff {old,new}`**
   (oberoende verifiering), **`undo {preview: true}`** (se-före-återställ).
5. **BREAKING-förvarning (policy från nu)**: `SenseResponse::Satelite`
   fick fältet `quality` i 0.16.0 — matchar ni den exakt behöver ni
   `quality: _` (MCP-trådet påverkas inte). Från nu: varje lib-brytning
   får `### BREAKING (lib)` i CHANGELOG FÖRE release.
6. **Stela daemoner:** de gamla MCP-daemonerna (startade okt 1–5) kör
   föråldrade binärer och avslutas nu — era sessioner får 0.17.0 vid
   nästa MCP-anrop (eller session restart).

---

## 2026-10-06 — `gnawtreewriter undo` hängde (timeout 60 s, ingen effekt)
**Kontext:** Efter en felplacerad quick-replace i `src/core/diagnostics.rs`
(ankaret `}\n\nfn is_important_node_type` träffade impl-avslutet istället
för metodplatsen — agentfel, GTW validerade korrekt) kördes
`gnawtreewriter undo` för att återställa. Kommandot svarade inte på 60 s
(shell-timeout) och filen var inte återställd efteråt; `history` visade den
felaktiga transactionen fortfarande som sista post. Reparation skedde i
stället med exakt text-uxe (python) + korrekt GTW-insert på ett unikt
ankare (`// ---- Helpers ----`-markören).

| # | Anrop | Parametrar | Resultat |
|---|-------|------------|----------|
| 1 | `undo --preview` | — | `error: unexpected argument '--preview'` (preview finns bara på andra kommandon — oklart API) |
| 2 | `gnawtreewriter undo` | — | hängde > 60 s, ingen filändring, ingen utdata |

**Omväg:** python-exakt-text + ny GTW-insert på unikt ankare.

**Bedömning:** [x] användarfel (ankaret) — MEN punkt 2 är en verklig
fyndkandidat: undo bör antingen slutföras på <sekunder eller rapportera
varför den avstår. [ ] bugg (obekräftad — inte reproducerad isolerat)
[x] svår att nå/rätta användning (`undo --preview` saknas trots att
mönstret finns på `restore-project --preview`/`undo {preview}` i MCP)

**Vägledning träffad?** nej — en undo som hänger tyst utan utdata bryter
mot "GTW:s fel ska vara högljudda". Förslag: undo ska skriva vad den gör
(transaktions-id, filer) och avsluta Högljuddt även när den avstår.

---

## 2026-10-06 — `quick-insert` rapporterade "applied: 0 insertion(s)" utan att skriva
**Kontext:** CHANGELOG.md (markdown), ankare `## [Unreleased]` som första rad,
`--after "<ankare>" --unique`, innehåll ~23 rader. Svaret var
`✓ QuickInsert applied: 0 insertion(s)` — git diff visade **0 bytes ändrade**.
"E applied" med antal 0 är en motstridig rapport: antingen hittades ankaret
inte (då ska det vara ett FEL med radnumret som saknas) eller hittades det
men skrev inte (bugg).
| # | Anrop | Parametrar | Resultat |
|---|-------|-----------|----------|
| 1 | quick-insert | CHANGELOG.md, --after "## [Unreleased]", --unique | "applied: 0 insertion(s)", ingen filändring |
| 2 | quick-insert | samma men --before | erkänt ogiltigt flag: "unexpected argument" (finns bara --after) |
**Omväg:** OpenCode edit-verktyg (markdown är tillåtet textområde enligt
AGENTS-policy) — skrev korrekt på första försöket.
**Bedömning:** [ ] användarfel [x] bugg (tyst noll-skrivning rapporterad
som framgång — bryter mot "GTW:s fel ska vara högljudda", jmf fynd #14)
 [ ] saknad funktion [ ] sub-funktion saknas
 [x] svår att nå/rätta användning (--before saknas trots att före/efter-
insert är symmetriska behov; MCP-motsvarigheten insert_node har position)
 [ ] inte hittad vid behov [ ] under förmåga

**Vägledning träffad?** nej — 0 insertion(s) ska ALDRIG vara ✓-grönt;
ska avsluta med fel + "ankaret hittades inte på rad N" eller utföra skrivet.

---

<!-- Ny post: kopiera mallen nedan
## ÅÅÅÅ-MM-DD — kort rubrik
**Kontext:**
| # | Anrop | Parametrar | Resultat |
**Omväg:**
**Bedömning:** [ ] användarfel [ ] bugg
 [ ] saknad funktion (finns inte alls)
 [ ] sub-funktion saknas för situationen (verktyget finns, men inte
     det läge/stöd som situationen krävde)
 [ ] svår att nå/rätta användning (finns men friktion/oklar API —
     agenten använde fel eller föll tillbaka på omväg)
 [ ] inte hittad vid behov (upptäcklighet — agenten visste inte att
     verktyget fanns när situationen dök upp)
 [ ] under förmåga (levererar inte vad namnet lovar)
**Vägledning träffad?** [ ] ja [ ] nej — om nej: vad skulle ett
meddelande/skill ha sagt i just den situationen? (GTW ska vara
guidande: varje fel och varje situation ska peka på nästa steg)
-->

## 2026-10-09 — MCP edit_node: panik på char boundary (Motor2 main.rs, nod "8")
**Kontext:**
| # | Anrop | Parametrar | Resultat |
|---|-------|------------|----------|
| 1 | `edit_node` | file_path=gnawdriver/src/main.rs, node_path="8", content=<fn login-hantering, ~30 rader> | SERVER-PANIK: "byte index N is not a char boundary; it is inside 'ö' (bytes …)" — anropet dog, ingen E_STRICT_PARSE, ingen strukturerad fel-SVAR med nodinfo |
**Omväg:** OpenCode Edit-tool (sträng-ersättning med unik kontext) — fungerade.
**Bedömning:** [ ] användarfel [x] bugg
 [ ] saknad funktion [ ] sub-funktion saknas [ ] svår att nå
 [ ] inte hittad vid behov [ ] under förmåga
**Analys:** felmeddelandet är själva §28.2-klassen Motor2 redan dragit
lärdom av (5:e återkomsten i DERAS kod) — nu i GTW:s egen editväg:
någonstans slice:as edit-node-innehåll/nodnamn på byte-index i stället
för `chars()`. Två problem: (a) paniken själv, (b) den SIKTAS som rå
panik i stället för ett rent E_*-fel med position + förslag.
**Begäran (triage):**
1. Hitta byte-slicen i edit_node-vägen (troligen preview/diff eller
   nodnamnstrunkering) → `chars().take(N)` (§28.2-facit).
2. Panik i edit-vägen ska fångas → strukturerat fel (E_STRICT_PARSE-
   klass) — en agent ska kunna läsa sig till nästa steg.
**Bedömning (fylls vid triage):**
- Använt fel? — NEJ (node_path från analyze, giltigt innehåll med
  svenska tecken — 'ö' i kommentartext).
- Bugg? — JA (char-boundary-panik + opåddnad panik i edit-vägen).
- Prioritet: medel-hög (svenska kommentarer är NORMALFALLET i dessa
  repos; varje edit_node med å/ä/ö i fel position kan träffa den).

## Intake-rapport från Motor2 (2026-10-06): rusqlite 0.32 i c3a79ac bröt Motor2-workspace-resolutionen

**Klass:** sysko-intake (Motor2 AGENTS.md §36) — inte en GTW-bugg i sig, men
intake-friction som per §36-kontraktet ska postas här.

**Vad hände:** `c3a79ac feat(llm): switch retrieval embeddings to BGE` bytte
`rusqlite = "0.31"` → `"0.32"` i GTW:s Cargo.toml. Motor2-cli pinnar rusqlite
0.31 (libsqlite3-sys 0.28) → `links = "sqlite3"`-konflikt: HELA Motor2:s
workspace (cargo check/test/clippy — alla targets) vägrade resolve:a med
"failed to select a version for libsqlite3-sys". Upptäcktes först i Motor2:s
testkörning, mitt i ett pågående pass.

**Motor2-sidans lösning (tillsammans = själva intaken):** workspace-pin
0.31 → 0.32 i Motor2-roten + motor2-post + motor2-collector (rusqlite 0.32.1
/ libsqlite3-sys 0.30.1, bundled). 1710 tester gröna efter bump — ingen
API-påverkan i Motor2:s rusqlite-användning.

**Frågan till GTW:** rusqlite-major/minor-höjningar i sysko-repot påverkar
alla path-dep-konsumenter direkt (ingen release-grind emellan). Skrivs
dep-höjningar i changeloggen/RELEASE_NOTES med "BREAKING för path-deps"-
markering? (Samma mönster som 0.16.0:s ogated `sense_with`.) Önskat: en rad
i varje release-not som rör Cargo.toml-deps.

---

## 2026-10-07 — index_entities/index_relations: ID-formaterna stämmer ej med doc:en, tre sanningar i samma svar (Motor2, kartan v1)

**Kontext:** Motor2 byggde projekt-kartan v1 (beständig sambandsgraf).
`index_entities` + `index_relations` per fil är zon-motorn. Vid första
live-zonen (crates/motor2-server/src/api/map.rs) sparades kanterna med
TRE olika id-format i SAMMA svar:

| Fält | Doc (rustdoc) | Faktiskt värde |
|---|---|---|
| `Entity.id` | "Deterministic ID: `gtw:{file}:{type}:{name}`" | **bart namnet** (`"seed_structure"`) |
| `Relation.from` | "`gtw:{file}:function:{name}` …" | full id MEN med **absolut path** (`gtw:/mnt/.../map.rs:function:seed_structure`) |
| `Relation.to` | "Target entity ID (`gtw:{file}:{type}:{name}`)" | **bart namnet** (`"compute_file_zone"`) |

Konsekvens: konsumenter som litar på doc:en (vi gjorde) bygger
korsfilslänkar som aldrig träffar — src-kanterna pekar på
`gtw:{abs}:…` medan entitetsnoderna skapas från `Entity.id` (bart
namn). Dessutom gör abs-path:en att id:na blir maskin-specifika
(klona repo → annat id för samma symbol).

**Motor2-sidig omväg (6e14c56):** kanonisk namnrymd
`gtw:{relpath}:{type}:{name}` — `from` rewrite via abs-prefixet, `to`
löses mot filens egna entiteter → DB-uppslag per label (korsfil) →
placeholder namespaced under filen. Fungerar, men v1 förlorar
automatisk korsfilslänkning när målet ej redan indexerat.

**Begäran (triage):**
1. Bestäm ETT offentligt id-format (förslag: `gtw:{relpath}:{type}:{name}`
   — relativ, stabil, deterministisk) och låt `Entity.id`,
   `Relation.from` OCH `Relation.to` följa det.
2. Uppdatera rustdoc:en (id:na i `index_entities.rs`/`index_relations.rs`
   dokumenterar ett format koden inte producerar — §17-mönstret: dokens
   sanning separerad från koden).

**Bedömning (fylls vid triage):**
- Använt fel? — NEJ (parametrarna är path + include_private; inga
  format-flaggor finns).
- Bugg? — JA (id-format-drift + inaktuell doc), påverkar alla
  knowledge-graph-konsumenter.
- Prioritet: medel (Motor2 kör vidare på egen normalisering; buggen
  slår mot cross-project-konsistens).

---

## Issue 14 — list_nodes med filter svarar tomt / search_nodes utan paths (2026-10-09, Motor2-session)

**Kategori:** bugg (sub-funktion sviker för situationen)

**Situation:** strukturell diagnos inför rewrite av `gnawdriver/src/mcp.rs`
(§35.3-ritualen: GTW-försök först). `analyze` OK (1683 tokens), men:
- `list_nodes` med `filter: "function"` → **0 noder**
- `list_nodes` utan filter → 184 rader **utan dot-path**
- `search_nodes("serve_stdio")` → "Found 3 matches" **utan nod-sökvägar**

Utan dot-paths kan `edit_node` inte målinriktas — omvägen blev Write av
hela filen (tillåtet per §35.2, men förbigår GTW:s syntaxvalidering och
shadow-checkpoints).

**Reproduktion:** fil `gnawdriver/src/mcp.rs` (~280 rader Rust, en pub fn
+ en async fn + helper). Samma fil: `analyze` hittar noderna.

**Begäran (triage):**
1. `list_nodes` ska returnera dot-path i varje rad (docstringen lovar
   "one line per node: dot-path [type] name" — ett svar utan path bryter
   verktygets hela syfte: "the index for finding the path an edit targets").
2. `search_nodes` ska inkludera nod-sökvägarna i svaret (idag bara antal).
3. Om `filter` kräver exakta AST-typer ("function_item" inte "function"):
   returnera en ledtråd i 0-svaret i stället för tyst tomma (§16: saknas
   ska SKRIKA, inte se ut som "filen har inga funktioner").

**Bedömning (fylls vid triage):**
- Använt fel? — MÖJLIGT för filter-värdet ("function" vs "function_item"
  testades bara implicit), men 0-svar utan ledtråd är i så fall också en
  UX-bugg.
- Bugg? — Sannolikt JA (paths saknas i svaren oavsett filter).
- Prioritet: medel (omvägen fungerar men tappar validering + checkpoints).

**Triage 2026-10-13 (Motor2-session, fixad i källkod):**
- Reproducerat live på den frusna MCP-binären: `list_nodes(filter="function")`
  på `src/mcp/mod.rs` (3 556 rader) → "Found 0 nodes" utan ledtråd; utan
  filter → "Found 9 nodes" med paths ENDAST i payload-JSON (text-only-
  rendering tappar dem). Symptomet bekräftat ordagrant.
- Rot: text-delen (`content[0].text`) byggdes med enbart en räknar-header;
  payloaden hade paths men nådde inte läsaren.
- Fix: text-delen bär nu en rad per nod, `dot-path [type] name`
  (tak 100 rader i list_nodes, 50 i search_nodes, därefter "+N more" med
  hänvisning till payloaden); 0-filter-svar får ledtråd om att filtret
  matchar EXAKTA AST-typer ("function_item", inte "function"). Payloaderna
  oförändrade (strukturerade konsumenter opåverkade).
- Regressionstester: `mcp::mcp_server::read_path_tests` (4) — asserterar
  att texten faktiskt bär `[function_item]`-rader och filter-ledtråden.
- Status: fixad i källkod; når en session först efter omstart av hosten
  (MCP-binären är binärfäst per session).

## Issue 15 — analyze/search/list_nodes magra på STOR fil (2 515+ rader) — omväg tvingad (2026-10-10, Motor2 streaming.rs)

**Kategori:** under förmåga / inte hittad vid behov.

**Vad som hände:** strukturell redigering av
`crates/motor2-server/src/streaming.rs` (2 515 rader, ~29k tokens per
`analyze`). Tre GTW-försök enligt §35.3-ritualen:

- `analyze` → svarade ENDAST "Analyzed ... (28648 tokens)" — ingen nod-lista,
  inga dot-paths.
- `search_nodes("fn remove_task")` → "Found 4 matches" — inga sökvägar.
- `list_nodes(filter="fn", max_depth=2)` → "Found 13 nodes" — inga sökvägar.

Utan dot-paths var `insert_node`/`edit_node` omöjliga att målinrikta;
omväg blev Edit + Read-regioner (§35.2 — tillåtet, men utan GTW:s
syntaxvalidering; kostade en dubblerad `}` som fångades av byggfacit).

**Mönster:** identiskt med Issue 14 (gnawdriver mcp.rs, 280 rader) men på
en fil 9× större — antyder att svaren kollapsar när nodvolymen växer, inte
bara på vissa filer.

**Begäran (triage):**
1. `analyze` på stora filer: returnera top-nivå-noder (dot-path + typ +
   namn) även när totalen är stor — truncera med antal + ledtråd (§16:
   saknas ska SKRIKA), aldrig en tom bekräftelserad.
2. `search_nodes`/`list_nodes`: dot-path i VARJE träffrad (docstringen
   lovar det; svar utan paths bryter verktygets syfte).
3. Med `max_depth` respekterat och fortfarande 0 rader → förklara VARFÖR
   (filter-syntax? parse-fel? för stor fil?).

**Bedömning:**
- Använt fel? — Nej; samtliga tre anrop följde docstring-exemplen.
- Bugg? — Sannolikt JA (stor-fils-vägen returnerar diagnostext i stället
  för data).
- Prioritet: HÖG — stora filer är exakt där AST-verktyget slår text-editor
  (§35.1-beslutstabellen), och just där är det tyst.

**Triage 2026-10-13 (Motor2-session, fixad i källkod):**
- Rot: identisk med Issue 14 — `handle_analyze` satte bara headern
  "Analyzed <fil> (<tokens> tokens)" i texten; hela trädet låg i payloaden
  (som text-renderande klienter tappar). Storleken gjorde bara symptomet
  värre (klient-trunkering klippte payloaden).
- Fix: `handle_analyze` bygger nu en kompakt outline i TEXT-delen —
  `dot-path [type] name` för de första noderna till djup 3 (tak 60 rader),
  med totalräkning i headern och hänvisning till `list_nodes` för flat
  index + payloaden för hela trädet. Trädet serialiseras EN gång (tidigare
  anropades `analyze()` två gånger på stora filer).
- Bieffekt-fix: varning i `src/core/parse_cache.rs` (unused `tree2`) åtgärdad
  genom att assertera cache-träffens nodtyp (§2: varningar är fel).
- Status: fixad i källkod; kräver omstart av hosten för att nå sessioner.

## Issue 16 — sense (satellit) svarar "Failed to resolve bge-base config" i stället för vägledning (2026-10-13, Motor2-session)

**Kategori:** sub-funktion saknas för situationen / oärligt felmeddelande (§16-klassen).

**Situation:** satellit-sense (utan `file_path`) i Motor2-sessionen —
behov: "var sitter X?" utan känd fil (§35.1-diagnoskedjan, steg 2;
GTW-försök först enligt §35.3-ritualen).

| Anrop | Parametrar | Resultat |
|---|---|---|
| `sense` | query (utan file_path — projekt-scope) | **error: "Failed to resolve bge-base config"** |

**Förväntat (enligt verktygets egen beskrivning):** ett tomt/riktat svar
som pekar på åtgärden — "Saknas satellit-indexet? `index_project
{"action":"start"}` … meddelandet från tomt sense pekar på samma" — eller
explicit "modellen saknas, kör `ai setup`".

**Faktiskt:** kryptisk config-fel som inte säger VAD som saknas (bge-base-
modellen ej installerad i miljön och/eller projekt-indexet aldrig byggt —
felmeddelandet skiljer inte på de två) eller VAD som ska göras.

**Omväg som användes:** grep + read (§35.2 tillåtet; men satellit-kanalen
är tyst död i miljön utan att namnge orsak eller bot).

**Begäran (triage):**
1. I frånvaro av bge-base-modellen: sense ska svara med ett meddelande
   som namnger ROTEN ("modellen saknas: `.gnawtreewriter_ai/models/
   bge-base/` — kör `ai setup`") i stället för "Failed to resolve …
   config" (§16: saknas ska SKRIKA med nästa steg).
2. I frånvaro av byggt projekt-index: samma princip — peka på
   `index_project`, skilj fallet från modell-saknas.
3. Överväg auto-init: sense-kall utan modell kan trigga nedladdning
   (eller åtminstone erbjuda den i svaret).

**Bedömning (fylls vid triage):**
- Använt fel? — Möjligen delvis (modellen/indexet aldrig satt upp i
  denna miljö), men felmeddelandet förråder varken orsak eller bot.
- Bugg? — JA (felmeddelandet bryter mot verktygets egen docstring som
  lovar vägledande svar när satellit-indexet saknas).
- Prioritet: medel (omvägen fungerar, men hela semantik-kanalen är
  oanvändbar i nya miljöer utan diagnos).

**Triage 2026-10-13 (Motor2-session, redan fixad i källkod — binär-fråga):**
- Rotorsak: strängen "Failed to resolve bge-base config" finns INTE i
  nuvarande källkod. Felet kom från den frusna äldre daemon-binären.
- Nuvarande källkod har redan vägledande vägar (verifierat i koden):
  1. `sense_broker()`-init misslyckas → `E_MODEL_UNAVAILABLE` + "run
     `gnawtreewriter ai setup` to fetch models (ai status shows what is
     installed), then retry" (mcp/mod.rs).
  2. `load_model` (llm/ai_manager.rs) namnger den saknade filen exakt
     ("Missing config/tokenizer/weights: <path>").
  3. Tom satellit-matchning → pekar på `index_project` / `ai index`.
  4. `sense_with`-fel → "sense failed: {e} — `gnawtreewriter ai status`
     checks the model; on repeat fall back to search_nodes/grep and log it".
- Åtgärd: ingen kodändring erfordras. Verifiera efter omstart av hosten
  att det praktiska meddelandet är vägledande; om det fortfarande är
  kryptiskt → återöppna (sitter då djupare, ev. i candle/hf-hub-resolver).

## Issue 17 — insert_node: position utanför barnantalet bäddade in kod i ett syskon (ROTORSak för Motor2-batt 2026-10-13)

**Kategori:** bugg (korsprojekt-kontrakt + tyst felplacering; svaret påstod "filroten").

**Situation/bevis (Motor2 batt pass 1, session d3e87f73):**
- Motor2:s GTW-brygga (`motor2_gtw_insert_node`, `crates/motor2-gtw/src/tools.rs`)
  kodade "append sist i filen" som `position = children.len() + 1` (25 för 24
  toppnivå-noder) och rapporterade `insert_target: "filroten (toppnivå),
  position 25 (sist av 24 noder)"`.
- GTW:s `insert_node_at_path` godtyckliga index-gren (`idx - 3`) mappade 25 →
  `children[22].end_line` och klistrade in råtexten där: den nya funktionen
  hamnade som FÖRSTA barn inuti `fn fran_romartal` (rad 43) — inte i filroten.
- Beviskedja: pre-insert-backup (`.gnawtreewriter_backups/
  lib.rs_backup_20261013_112147_482.json`, 66 rader, INGEN `ar_giltig`) →
  post-insert (71 rader, `ar_giltig` nestlad rad 43). Diffen = 5 rader insatta
  direkt efter `pub fn fran_romartal(...) {`.
- Facit: `cargo test` exit=101 — `E0432 no ar_giltig in the root` +
  dead_code-varning. Batt 0/3 (fail-fast vid pass 1).

**Rotorsak (dubbel):**
1. GTW: en position utanför barnantalet gick inte till append utan via `idx-3`
   in i ett SYSKONS mitt — tyst, utan klammer-/radmedvetenhet.
2. Motor2: felkodning — GTW:s DOKUMENTERADE append för `source_file` ÄR
   position 1 (`tests/insert_position.rs`); antagandet `position:1 = först`
   var fel (kommentar i tools.rs) och drev `top+1`.

**Fix (2026-10-13):**
- GTW `insert_node_at_path`: `position > children.len()` ⇒ append efter SISTA
  barnet (`children[len-1].end_line`); in-range `idx-3` oförändrat
  (bakåtkompatibelt).
- GTW regressionstest `insert_out_of_range_position_appends_at_top_level`
  (`tests/insert_position.rs`) — bevisat: faller på gamla koden (ny fn före
  `fn main`), passerar efter fixen.
- Motor2 `resolve_insert_target`: rot-append ⇒ position 1 + ärlig etikett;
  Motor2-testet korrigerat (pos 1, inte 3).

**Lärdom (§14):** Motor2:s test `root_insert_without_position_appends_last`
verifierade HJÄLPAREN (`resolve_insert_target`), aldrig den faktiska
insertionen — kodningen var aldrig slut-till-slut-testad. Klass: enhetstest
grönt, beteende fel (logger framgång utan effekt, §10).

## 2026-10-14 — FÖRSLAG: symbol-existens-varning före skrivning (Motor2-relä, användarens initiativ)

**Saknad funktion** (taxonomi: sub-funktion saknas för situationen).

**Situationen:** Motor2:s kodnings-batts visar huvudfelklassen "gör-men-fel-ställe":
modellen redigerar flitigt (5-6 GTW-edits) men med påhittade/fel-namngivna
symboler — `romartal::ar_giltig` som lib:en aldrig exporterat (E0432), symbol
utanför scope (E0425). Felkoden syns först vid NÄSTA build; modellen fick
aldrig facitet och gissade vidare. GTW ser bara syntax — men stor del av
klassen går att fånga heuristiskt UTAN full namnupplösning.

**Förslag: symbol-existens-lint i `edit_node`/`insert_node`/`validate`-svaret**

1. Efter en lyckad edit: plocka refererade identifierare och sökvägar
   (`modul::symbol`, `crate::modul::symbol`) ur den editerade noden.
2. Kolla mot tre källor:
   a. samma fils definitioner (fn/struct/enum/const/mod)
   b. filens `use`-importer
   c. entitets-indexet (`index_entities`/kunskapsgrafen — finns redan)
3. Saknas symbolen → **WARNING (icke-blockerande)** i verktygssvaret med
   fuzzy-förslag: "`ar_giltig` refereras men finns inte i index (närmast:
   `is_valid`)". GTW:s befintliga fuzzy-sökning som byggsten.
4. Import-existens: `use crate::x::y;` där `x` saknas i indexet → varna
   före build.

**Formkontrakt:** WARNING, aldrig block — typer/traits/macros/generiska
parametrar ger falska positiva, och flödet får inte strypas. Kompilatorn
förblir sanningen (Motor2 §28); GTW-lagret är före-skärmen: billig varning
i SAMMA anrop som editen, i stället för att vänta på nästa build.

**Motor2-sidan (motparten, planerad — Motor2-ROADMAP "EDIT-KVALITETSKEDJAN"):**
varningarna hamnar i tool-spåret; Motor2:s CompletionVerifier nekar ett
task_complete-claim en gång om varningar lämnats oadresserade (ingen
re-edit/build/läsning efter) — enforcement via verifieraren, inte via
modellens lydnad. Öppna varningar vid leverans → Kanban-item med
provenance (nästa tur ärver skyldigheten synligt).

**Varifrån:** användaren 2026-10-14 ("gtw varnar för saker som saknad
import ... men detta är bara varning?" → "förmåga skulle delvis kunna
läggas till i gtw?") + batt-bevis 1791963425 (session 9a7b1713, rev
905cefc): 5 Accept-edits, E0432 kvar, ingen testkörning innan leverans.

## 2026-10-14 (II) — PANIC FIXAD: delete på stale tree (byte/rad-slice klassen, Motor2-relä)

**Bugg** (panik, §28.2-klassen — 8:e återkomsten i släkten): Motor2-batt
1791979346 (session 1d694d17, Motor2 rev 0e9ecba) — `PANIC på
src/core/mod.rs:998:25: range start index 6 out of range for slice of
length 5` → Motor2:s streaming-task dog, turen aborterad
("Tur panik — avbruten av panic").

**Rotorsak:** `delete_node_at_path` tog `lines[..start_idx]` på en nod
med `start_line` BEYOND filens nuvarande rader — en STALE tree: källan
har krympt (edit/radering) sedan skeleton/analyze, modellen (eller
cachen) höll gamla nod-paths. Trädet och källan divergerade tyst.

**Fix (commit i detta repo, samma dag):**
- `delete_node_at_path`: vakt FÖRE slicen — `start_idx >= lines.len() ||
  end_idx > lines.len()` → ärligt anyhow-fel: "Node range (X-Y) is out
  of bounds for the current source (N lines) — the tree is stale;
  re-run analyze/list_nodes to get fresh node paths".
- Regressionstest `delete_with_stale_node_range_is_an_error_not_a_panic`
  (stale-simulering: källan krymper utan re-parse; testet vore PANIC på
  gammal kod). 245 tester gröna.

**Kvarvarande (notera, inte fixat här):** samma stale-slice-mönster KAN
sitta i syskon-funktioner som slicar på node.start_line/end_line
(insert-varianten tog redan append-vakten 2026-10-13). En sweep av alla
`lines[..`-slicer mot `lines.len()` är inköpslistan nästa GTW-pass.

**Varifrån:** Motor2-batt (användarens "fortsätt"-kedja, P5-passet) —
7 panic-träffar i test-loggen räknade samma panik (hook + task-abort +
poster).

## 2026-10-18 — `search_semantic`: Missing config (bge-base-modellen ej installerad)

**Klass:** saknad funktion/under-funktion saknas för situationen.

**Symptom:** `search_semantic` svarar
`Semantic search failed: Missing config: "/home/tuulikk/.gnawtreewriter_ai/models/bge-base/config.json" — check the local model with 'gnawtreewriter ai status'`
i en nystartad opencode-session (Motor2-passet, H2.0-kvällen). Samma fel
förekommer säkert i alla sessioner utan bge-base lokalt.

**Påverkan:** semantic-sökningen (diagnoskedjans steg 2, §35.1-tabellen
"Var sitter X?") är oanvändbar → omväg till grep (exakt sträng fanns, så
billigt här) — men för "hur görs X?"-frågor utan exakt sträng står
agenten helt utan semantisk väg. `sense`/satellit kan drabbas samma väg.

**Önskad vägledning träffad?** Delvis: felmeddelandet ÄR ärligt (namnger
saknad modell + `ai status`), men det finns ingen tydlig
installations-väg beskriven ("check the local model" → HOW?). Antingen
(a) dokumentera install-kommandot i felmeddelandet, eller (b) låt
`search_semantic` degradera med ett tydligt svar istället för en error
(t.ex. "semantic index saknas — kör index_project; faller tillbaka till
search_nodes"). (b) föredras — verktyget ska aldrig vara helt borta.

**Varifrån:** Motor2 H2.0-passet 2026-10-18 (append-only-minnen), GTW
anropades enligt §35.3-ritualen, ett försök → grep-omväg enligt §35.2.

**Uppföljning 2026-10-19 (Motor2 H3-sliding-passet):** SAME fel igen —
`search_semantic` i en ny session ("sliding prune counter-var sitter?")
→ samma Missing-config-svar → grep-omväg (precis sträng fanns: "sliding").
Kvarstår oförändrad; frågan "vad krävs för att bge-base installeras
lokal" är fortfarande obesvarad i felmeddelandet. Träffräkning för
denna klass: **2 sessioner**.

## 2026-10-19 — edit NO-OP returneras som Err (claim-guard) mäts som misslyckad tool-call i konsument-metering (Motor2-relä)

**Klass:** kontrakt-design (vilken kanal en medveten NO-OP använder).

**Symptom:** Motor2s sliding-marathon pass 5 (session 220c225d) —
agenten editerade marker-answer.txt med innehåll som redan var korrekt
(från pass 4) → GTW edit_node svarade Err("NO-OP: new content is
identical…") → Motor2s gtw-verktyg mappade till success=false →
tool_calls-rad success=0 med v=Accept → organ-mätaren ("missfall =
success 0 utan vakt-stämpel") dömde editing-gruppen RÖTT fast ALLA
disk-facit var gröna och turen levererade.

**Kontrakt-analys:** NO-OP-guardet är RIKTIGT (tvinga agenten att
verifiera avsikten — inte påstå en edit som ändrar 0 bytes). Men Err
gör att VARJE konsument-metering med "Err = misslyckad tool-call"
missuppfattar en ärlig notice som missfall. Förväntat kontrakt: edit
returnerar Ok med applied=false + no_op-flagga; Guardian-block får
vara Err.

**Önskad vägledning:** ändra GTW edit-kontraktet (NO-OP = Ok-resultat
med applied=false/no_op-flagga) eller dokumentera i edit_node-
beskrivningen hur konsumenter skiljer notice-Err från missfall-Err.
Motor2-fakta: vår wrapper (motor2-gtw tools.rs) mappar NO-OP-Err →
success=true med "no_op": true — LAPP som rivs när GTW-kontraktet
ändras (§36-regeln).

**Varifrån:** Motor2 sliding-marathon-passet 2026-10-19 (mätning-
facit, syko-relationship via path-dep; record i GTW_MCP_ISSUE_LOG
enl behandla ändamålet).

## 2026-10-21 — batch saknar förankrad text-insert: 20 enrads-inserts i 7k-raders fil krävde Edit-omväg (Motor2-relä) — LÖST samma dag: `insert_text` i 0.20.0 (882abe8)

**Klass:** saknad sub-funktion för situationen (batch-insert utan
node-sökvägar).

**Symptom:** Motor2 §37.4-köjusteringen — 20 process-tester i
crates/motor2-llama/src/model_runtime.rs (~7 000 rader) skulle få en
identisk `let _slot = …`-rad som första sats. GTW batch (v0.3.2-dok,
BATCH_USAGE.md) dokumenterar bara node-path-"edit"-operationer —
*RÄTTELSE (§41.3, samma dag): enumen hade en `insert`-variant, men den
är node-trädbaserad (parent_path + barn-index), odokumenterad, och
saknar precis det som behövdes: text-ankare. Att hämta 20 node-sökvägar
ur en fil i get_skeletons kända storlekssvacka är högrisk; text-
Edit-verktyget med unika tvåraders-ankare (fn-namn + unik första
sats) + post-hoc grep-räkning (32/32 fasit) gjorde jobbet i 4 grupper.

**Kontrakt-analys:** situationen "många identiska enrads-inserts på
unika text-ankare, ETT stort fält" är vanlig i testtäckningsarbete.
Batchens atomicitet (allt-eller-inget + en undo) vore precis rätt —
men är onåbar utan node-sökvägar, som är dyra/otillförlitliga i
stora filer.

**Önskad vägledning:** batch-operation "insert" med text-ankare
(find/replace-form: anchor + position before/after), eller quick-mode
med multi-op per fil. Då blir testtäcknings-batchar atomära i stället
för 4 sekventiella Edit-grupper med manuell räkne-verifiering.

**Varifrån:** Motor2 köjusteringen 2026-10-21 (§35.2-loggning; omvägen
var tillåten och facit-verifierad, men nästa agent ska slippa valet).

**UPPLÖST 2026-10-21 (samma dag):** levererad som batch-op
`{"type": "insert_text", "file", "anchor", "position": "before"|"after",
"content"}` — unikt-ankar-kontrakt (0/2+ träffar = hard error med
antal), raw splice, samma rules+syntax-guards som node-ops,
multibyte-säkra splice-punkter, blandbar med node-ops. 8 enhetstester
+ E2E via CLI. 0.20.0, commit 882abe8. Ovägen (Edit-grupper) behövs
ej längre för denna situation.

---

## sense (satellit) nekar med saknad bge-config — degradera eller peka tydligare (2026-10-23, Motor2-session)

**Situation:** strukturell fråga ("var loggas skip_unload?") → ritualen
(§35.3): ett GTW-försök först. `sense` svarade:

> sense failed: Missing config:
> "/home/tuulikk/.gnawtreewriter_ai/models/bge-base/config.json" —
> `gnawtreewriter ai status` checks the model; on repeat fall back to
> search_nodes/grep and log it in GTW_MCP_ISSUE_LOG.md

**Klass:** saknad funktion för situationen (satellit-indexet ej byggt /
modell-config saknas i denna miljö) — sense är totalt onåbar, inte
försämrad. Felmeddelandet ÄR vägledande (namnger check-kommandot +
fallbacken) — vägledningen träffade, omvägen (grep) gjorde jobbet.

**Önskad vägledning:** två förbättringar: (1) `sense` skulle i detta
läge kunna degradera till lexikal `search_nodes` AUTOMATISKT med en
ärlig notis ("satellit ej byggd — lexikalisk träff") i stället för hard
error — agenten slipper omvägs-steget och svaret är ärligt märkt (§16.1);
(2) `doctor` bör rapportera "sense ej användbar: bge-config saknas — kör
index_project" så tillståndet syns på EN körning i stället för vid första
sense-anropet.

**Varifrån:** Motor2-sessionen 2026-10-23 (skip_unload-grävningen;
§35.2-loggning).

---

## edit_node panikerar (char boundary) på icke-ASCII-fil — byte-offset i splice (2026-10-28, GTW-session)

**Situation:** `edit_node {"file_path": "../opencode-plugins/tool-guard.js",
"node_path": "34", "content": <35 rader JS med ASCII + em-dash + emoji>}`.
Filen innehåller svenska kommentarer (å/ä/ö) och 🛑 i strängliteraler.
Svaret, IDENTISKT vid två försök (andra försöket med helt ASCII-renad
ny-node-text):

> MCP tool "edit_node" on server "gnawtreewriter" failed: Internal error
> (handler panicked): task 51/56 panicked with message "end byte index 80
> is not a char boundary; it is inside 'ä' (bytes 79..81 of string)"

**Klass:** bugg. Paniken är beroende av FILENS befintliga icke-ASCII-bytes
(samma index 80 båda gångerna trots olika content → offset räknas på
gammal text, splicen skär i mitten av ett multibyte-tecken). Inga bytes
skrevs (`git diff` rent) — fail-loud är korrekt, men edit_node är därmed
oanvändbar på filer med å/ä/ö/emoji i närvarande byggnad.

**Omväg:** OpenCode edit-verktyget (exakt oldString-ankare) — lyckades
direkt. Detta var den planerade fallbacken enligt AGENTS.md
("AST edit failed twice with corrected input → fall back to text tools").

**UPPLÖST 2026-10-28 (samma dag): INTE en kod-bugg i aktuell källkod —
en stale binär.** Rotorsakskedjan:

1. `edit_delta.rs:99` (count_word) panikerade BYTE-stegande på svensk text.
2. Fixen landade i källkoden **2026-10-09** (doc-kommentaren på samma rad
   dokumenterar den — "dödade GTW-editar i Motor2:s batt-kodning").
3. Men den installerade binären (`~/.cargo/libexec/gnawtreewriter`) var
   byggd **2026-10-07 04:28** = 0.18.0, FÖRE fixen — och blev aldrig
   uppdaterad genom 0.19.0/0.20.0. Alla MCP-daemoner (och CLI) körde
   0.18.0 i tre veckor.
4. Bevis på ny binär (0.20.0 CUDA, build-gpu.sh): doctor 25/25, och den
   EXAKTA editen (nod 34 i tool-guard.js, samma innehåll) applikas rent:
   "✓ applied & verified on disk (bytes changed: 3460)".
5. Regressionstest tillagt: `tests/edit_multibyte_regression.rs` (edit
   på JS-fil med å/ä/ö-kommentarer + emoji i template literals).
6. Bonus-härdning: `mcp/mod.rs` git-status-parsern slicar via `get()`
   i stället för råa byte-intervall.

**Lärdom (första-klassens AGENTS.md-lektion 3/4):** "panik i aktuell
källkod" måste ALWAYS kollas mot DEN KÖRANDE binärens byggdatum först —
`gnawtreewriter --version` + `ls -l ~/.cargo/libexec/gnawtreewriter`.
Rad:kolonn i panikmeddelandet som pekar in i en kommentar = byggd från
annan källkod än den du läser.

**Varifrån:** GTW-åtgärdssessionen 2026-10-28 (Fas 1: dogfooding-editen av
tool-guard.js i opencode-plugins-repot — exakt den edit-kategori AGENTS.md
säger SKA gå via GTW).

---

## 2026-10-29 — sense saknar AI-modell + skeleton olämplig som index (Motor2, code-index-bygget)

**Kontext:** Motor2-behov "färsk session ska kunna utan kodbasläsning"
(AGENTS §50 Uppstartsrundan) → beslut: återskapa code-index.md som
GENERERAD fil (hybrid: skeleton + handskrivna intros). GTW först enligt
§35.3-ritualen.

| # | Anrop | Parametrar | Resultat |
|---|---|---|---|
| 1 | `sense` (MCP) | query="turn start … StreamState", path=crates/motor2-chat/src | **Fel: Missing config: `~/.gnawtreewriter_ai/models/bge-base/config.json`** — satellit-indexet saknar sin modell; felet pekar på `gnawtreewriter ai status` |
| 2 | `skeleton -d 2` (CLI) | ownership.rs | **Brus, ej index:** depth 2 ger kommentarsnoder utan namn (`[line_comment]` ×N); namngivna items syns först djupare |
| 3 | `list -f function` (CLI) | ownership.rs | **0 träffar** — filtertypen matchar råa trädsitter-kinds (`function_item`), inte kategorinamn; ej upptäckbart från `--help` |

**Omväg som användes:** grep för ankrar + direkt parser-användning
(`get_parser` + `parse_lenient`) i ny modul.

**Bedömning + åtgärd (stängd samma session):**
- (1) saknad modell-config = miljöproblem, men felmeddelandet är bra (namnger
  kontrollen). Följd: sense är inte pålitlig väg tills modellen finns —
  loggas som miljö-åtgärd, inte kod-bugg.
- (2)+(3) = **saknad funktion för situationen**: inget kommando ger
  "projektstruktur + namngivna items per fil" i index-format. **FIXAD i
  0.21.0: nytt CLI-kommando `code-index`** (`src/core/code_index.rs`) —
  genererar tree + per-fil items (fn/struct/impl+metoder/enum/trait/class/
  interface) med radankringar, rev-stämpel i headern, `--intro`-splice för
  handskrivna avsnitt, lenient-parse + ärlig varningslista, keyword-fallback
  som VÄGRAR matcha anonyma token-kinds (bevisat noise: "impl"-token).
  5 enhetstester; full Motor2-körning 2,2 s / 296 filer / 5 024 items.

**Varifrån:** Motor2-sessionen 2026-10-29 (kunskapslager-åtgärden; användaren
godkände GTW-förmågeutbyggnad).

---

## 2026-10-30 — edit_node korrumperar JS statement_block mid-line (Jobseeker)

**Kontext:** Bugfix i Jobseekers `pkg/mods/jobs.js` (blacklist → inkorgsrefresh).
`edit_node` på ett statement_block inuti `.then(function(){...})` — path från
`search_nodes`, content exakt som `read_node` returnerade (med klamrar).

| # | Anrop | Parametrar | Resultat |
|---|---|---|---|
| 1 | `edit_node` (MCP) | jobs.js, block-path i .then-callback, content `{ ... }` | **"Node edited."** — men `.then(function () {` … `})` var GONE, ersatt av bart `{ ... }` → `SyntaxError: Unexpected token '.'` |
| 2 | `edit_node` (MCP) | jobs.js, assignment-statement, 2 statements som content | Fungerade delvis men tappade indentering + trailing newline |
| 3 | `undo {steps:2}` (MCP) | — | ✓ Revenderade båda transaktioner korrekt (git diff tom + node --check OK) |
| 4 | fallback `edit`-verktyget | exakta strängar | ✓ Samma ändring, syntax OK direkt |

**Reproducerat isolerat (2026-10-30, /tmp/opencode/gtw_repro/repro.js):**
minimal .then-kedja + edit_node på inner-blocket — korrumpering 1:1 MED klamrar
OCH UTAN (testat båda shaperna). `read_node` på samma path läser RÄTT block →
write-path respekterar inte samma nod som read-path. **Inte användarfel — verktygsbugg.**

**Rot-orsak (hittad i källkoden samma session):**
1. **20 tree-sitter-parsers** (javascript, typescript, go, java, bash, css, slint,
   python m.fl.) satte `start_col: 0, end_col: 0` i build_tree — bara rust.rs
   satte kolumner. Parsers utan kolumner → `edit_node_at_path` faller i
   hel-raders-fallbacken, som vid mid-line-noder (block börjar SLUT på raden
   `.then(function () {`, slutar BÖRJAN på raden `})`) äter exakt den kontexten.
2. **rust.rs** satte BYTE-kolumner (`start_position().column + 1`) medan splatten
   räknar TECKEN (`.chars().take(start_col - 1)`) — latensbugg vid å/ä/ö/emoji
   före noden på samma rad (trolig källa till de historiska char-boundary-felen).

**Omväg som användes:** undo ×2 (rättade allt, verifierat) + edit-verktyget.

**Bedömning + åtgärd (stängd samma session):**
- Verktygsbugg klass (b) — INTE fel användning (content-shape spelar ingen roll
  när hel-raders-fallbacken äter kontexten; testats med båda shaperna).
- **FIXAD:** `char_col_pair()` i `src/parser/mod.rs` (byte→tecken-kolumner, UTF-8-
  säker) använd nu av ALLA tree-sitter-parsers (19 filer) inkl. rust.rs (var
  byte-baserad). Regressionstester: `tests/edit_node_midline_block_regression.rs`
  (JS .then-block + Rust multibyte-prefix) — gröna på fixad källkod.
- Eftersläpning: handbyggda parsers utan tree-sitter-positioner (json, toml,
  yaml, markdown, xml, text, generic, css, qml) använder fortfarande
  hel-raders-fallbacken — deras noder är mest hel-rads-orienterade, men
  mid-line-redigeringar är fortfarande farliga där. Kvar som uppgift, ej glömd.

**Varifrån:** Jobseeker-sessionen 2026-10-30 (P1/P2/P3-zonbuggen; användaren
krävde att GTW-felet fixades eller rapporterades istället för att kringgås).

---

## 2026-10-31 — Triage-omgång: status på öppna poster (GTW-session, live-evidens på installerad 0.20.0)

**Kontext:** Användaren frågade "finns det buggrapporter som inte är fixade?"
och noterade att OpenCode-agenter knappt använder GTW i praktiken (code-index
+ enstaka snubblingar). Triage med live-tester i `/tmp/opencode/gtw_triage/`
mot installerad binär (0.20.0, libexec byggd 2026-10-30). Dogfooding av
`code-index` på detta repo lyckades: `code-index.md` (1 908 rader, git
`7994c3a`, otrackad i git ännu).

| # | Post | Test | Resultat |
|---|---|---|---|
| T1 | quick-insert "0 insertion(s)" (2026-10-06) | `quick-insert t1.md --after "## [Unreleased]" … --unique` | **REPRODUCERAT i 0.20.0**: "✓ QuickInsert applied: 0 insertion(s)", exit 0, 0 bytes skrivna |
| T2 | fynd 9 root-insert in-range (2026-10-04, 9.2) | `insert t2.rs "0" 3` (fil med 5 toppnivå-fn) | **REPRODUCERAT i 0.20.0**: `fn zeta` landade INUTI `fn alpha` (rad 2) — Issue 17-fixen (out-of-range ⇒ append) täcker EJ in-range-fallet; `idx-3`-konventionen placerar in i syskons kropp, tyst. Undo ✓ (reverterade korrekt) |
| T3 | `undo --preview` saknas i CLI (2026-10-06) | `gnawtreewriter undo --preview` | **KVARSTÅR**: "unexpected argument '--preview'" (MCP har preview, CLI inte) |
| T4 | NO-OP-Err-kontrakt (2026-10-19) | src/core/mod.rs:302 + test :1223 | **KVARSTÅR i källkod**: edit NO-OP = `Err("NO-OP: … Nothing was written")`; testet assertar `expect_err` |
| T5 | sense/search_semantic bge-base (10-18/10-19/10-23/10-29) | `ls ~/.gnawtreewriter_ai/models/` | **KVARSTÅR**: bara `modernbert` finns — semantik-kanalen död i nya sessioner tills modellen installeras eller degradering landar |
| T6 | ID-format entiteter/relationer (2026-10-07) | src/core/index_entities.rs:253, index_relations.rs:306 | **DELVIS**: `Entity.id` = fullt `gtw:{file}:{type}:{name}` nu, men `Relation.to` sätts fortfarande till bara namn (`type_name`, `trait_name`) medan `from` = fullt id — "ett format"-beslutet fattas; abs/rel-path följer anroparen |

**Prioritetsordning (förslag):**
1. T2 — root-insert tyst felplacering är dataförlust-klass i agent-edits (undo räddade denna gång, men en agent som inte verifierar ser den aldrig)
2. T1 — samma "tyst ✓"-klass som fynd #14; trivial fix (0 ska vara fel med ankarrad)
3. T5 — sense-degradering till lexikalisk sökning + doctor-rapport (se förslaget nedan)
4. T4 (NO-OP = Ok + `applied=false`), T3 (`undo --preview`), T6 (format-beslut)

---

## 2026-10-31 — FÖRSLAG (användaren): install-vänlighet + sekundära funktionsnivåer

**Klass:** saknad funktion / under förmåga (två spår, användarens initiativ).

Användaren 2026-10-31: "gtw hade kunnat vara vänligare att installera, samt
haft sekundära nivåer av funktioner och stöd."

**Spår 1 — Install-vänlighet.** Nuvarande smärtor: enda installationsvägen är
`cargo install` (Fedora segfault-issue öppen sedan 2025-12-29); stale-binärer
lever veckor i MCP-daemoner (2026-10-28-lärdomen: 0.18.0 i tre veckor);
bge-base/setup saknar guidad väg (felmeddelandet säger "check ai status" men
inte HUR installera); versionssträngen 0.20.0 trots nyare Unreleased-kod i
binären gör stale-diagnos förvirrande.

**Spår 2 — Sekundära funktionsnivåer (graceful degradation).** Verktyg ska
degradera, inte dö: sense utan modell → lexikalisk `search_nodes` med ärlig
notis (2026-10-23-önskan), `search_semantic` → fallback i stället för hard
error (2026-10-18 (b)-varianten), `doctor` rapporterar kapabilitetsnivå, och
`code-index` som alltid-fungerande basnivå när AI-nivån saknas. Tänkta nivåer:
bas (parse/AST/quick-*) → struktur (index/entities/kunskapsgraf) → semantik
(sense/modell) — varje nivå fungerar utan nästa, och varje svar namnger vilken
nivå som svarade.

**Koppling:** T5 ovan, Issue 16, 2026-10-23-posten, Fedora-issue,
stale-binär-lärdomen 2026-10-28.

**Varifrån:** GTW-triage-sessionen 2026-10-31 (användarens återkoppling efter
genomgång av olösta rapporter).

---

## 2026-10-31 (II) — T1 + T2 FIXADE (samma session): root-insert syskongräns + quick-insert högljutt noll-fel

**T2 FIXAD — root-insert in-range:** grenen för godtyckliga positioner i
`insert_node_at_path` (src/core/mod.rs) använde `children[idx - 3].end_line`
som rått insert-index. För enrads-/token-barn (roten första barns anonyma
`fn`-token har end_line = startlinjen) landade skriften MITT i syskonets
kropp — exakt det live-repro triagen T2 fångade (position 3 av 5 fn:er →
inuti fn alpha). Fix: slot `idx - 3` infogar vid det adresserade syskonets
startgräns (`start_line.saturating_sub(1)`), aldrig inuti det; out-of-range
(> len) förblir append efter sista barnet (Issue 17-kontraktet oförändrat).
**Obs (semantik):** slot-grenen täcker 3..=len — "before second-to-last
child" är ej adresserbar via slot (idx > len = append). Dokumenterat i
testkommentaren; full omkonstruktion av positionskonventionen är en egen
fråga (design, ej bug). Regressionstester: `insert_pos3_does_not_nest_inside_first_root_fn`
+ `insert_in_range_slot_lands_between_siblings`.

**T1 FIXAD — quick-insert noll-skrivning:** rotorsaken var att `--after` är
ett REGEX: `## [Unreleased]` matchar ingen rad (`[...]` = teckenklass) — och
0 träffar gav ändå "✓ applied: 0 insertion(s)" + en no-op-transaktion.
Fix (src/cli.rs): 0 insertion(s) i apply-vägen = `bail!` med regex-ledtråd
("escape metacharacters, e.g. '^## \\[Unreleased\\]$'"), noll bytes, ingen
transaktion. Preview-läget får gärna visa "0 match(es)" (är redan ärligt).
Regressionstest: `test_quick_insert_no_match_fails` (inkl. positivkontroll
med escaped ankare).

**Bonus under fixen:** `cargo clippy --lib -D warnings` renades —
needless_borrow i src/mcp/mod.rs:1395 (oreleased outline-kod) rättad.
KVARSTÅR (obelörd skuld från 9.1-noteringen, nu preciserad):
`cargo clippy --lib --tests -- -D warnings` fallerar fortfarande i
ovidrörda testmoduler (token_count.rs ×4+ needless_borrow/len-comparison/
manual RangeInclusive/useless vec-mönster) — lib-koden är nu ren, test-
modulerna inte. Ska bli en egen fixpost.

**Validering:** cargo test --lib 264 gröna; insert_position 14 gröna;
clippy --lib -D warnings ren. GTW-användning under fixen: search_nodes →
read_node → edit_node (verifierad via git diff) + insert_node (testappend).
Notera: GTW edit_node tappade trailing-newline på båda målfilerna och
dubbleerde doc-kommentar + `#[test]` när funktionsnoden ersattes (attribut/
doc sitter i egna noder utanför funktionsnoden) — kringgicks med manuell
städning; egen loggpost bör öppnas för den klassen.

**T3 STÄNGD (samma session, efter v0.20.1):** `undo --preview` finns nu i
CLI (`handle_undo(steps, preview)` i src/cli.rs) — preview-grenen använder
samma `peek_undo`-kärna som MCP:s preview (CLI/MCP divergerar inte) och
skriver NOLL bytes: listar operationer (timestamp/op/fil/nod/beskrivning/
txn-id) + "Call again without --preview to apply"; tom logg → "Nothing to
undo" + pekar på `history`. Regressionstest `test_undo_preview_writes_nothing`
(provar preview → noll bytes → riktig undo fungerar därefter, dvs preview
äter inget från stacken). Live-smoke på debug-binären: ✓. Under arbetet:
fynden nedan.

**NYTT FYND (samma session) — quick-replace valideringen släpper igenom
ogiltiga attr-literals:** i en apply-kommando smög ett korrupt
`default_value = "0.20.1"|"1"` in i `Undo`-varianten (agentfel) och
quick-replace VALIDERINGEN godkände det (tree-sitter parse OK) — uttrycket
kompilerar inte (clap-derive: lit-str|lit-str i attr-uttryck; rustc avvisar).
Samma valideringsgap-klass som 2026-10-04-posterna (parse-OK ≠ giltig kod),
nu i attribut-kontext: attr-innehåll med metatecken (`|`, `+` m.fl.) ska
flaggas eller avvisas. Minst:
dokumentera "tree-sitter-OK garanterar inte rustc-OK" i
valideringsmeddelandet. Klassificering: [x] bugg (valideringsgap)
[ ] användarfel (agentfellet är triggern, men gapet är verktygets).

**Also noterat under fixen:** `cargo fmt --check` visar utbredd fmt-drift i
HEAD-committar (code_index.rs ×10, batch.rs ×4, doc_comment_handling.rs ×5,
edit_node_midline_block_regression.rs, insert_position.rs m.fl. —
samma klass som 9.1-fortsättningens "pre-existing skuld"). cli.rs är nu
fmt-ren (per-file rustfmt). Full fmt-sweep = egen post.

---

## 2026-10-31 (III) — T5 FIXAD: sense/search_semantic degraderar med ärlig etikett i stället för att dö

**Anrop (2026-10-18, 2026-10-19-luftning, 2026-10-23, 2026-10-29):**
`search_semantic` + `sense` i sessioner utan bge-base svarade
"Missing config: .../bge-base/config.json" → grep-omväg varje gång.

**Varför fyra återkomster:** klassifikation 10-29 lät felet vara
"miljöproblem" — men resultatet för agenten var samma igen varje pass:
hörnstenen "var sitter X?" (§35.1 steg 2) TYST DÖD + kryptiskt fel. T5-lösningen (per 10-23-önskarna):

1. **`lexical_degrade`** (src/core/gnaw_find.rs): post-order-vandring —
   nodnamn eller innehållets första rad innehåller ett frågeterm;
   "djupaste noden äger träffen", inga förfäder seedar (kontainern
   innehåller alltid barnens text). Satellit-tak: 400 filer; char-safe
   preview. Ärligt kontrakt: svaret MÅSTA tala om att degraderingen
   skett — textträffar levereras, inte semantisk rangordning.
2. **MCP `sense`** (broker-init + sense_with-fejlet) och **MCP
   `search_semantic`** (AiManager-init, broker-init, sense-fejlet):
   felarmarna anropar nu `sense_lexical_degrade(...)`: tool_success med
   ärlig etikett ("Semantic channel unavailable (reason) — DEGRADED to
   lexical text match (NO semantic ranking)"), träfflistan + fix-väg
   (ai setup / ai index). Modelfel-pathet finns kvar i (reason)
   (10-18-önskan (a)).
3. **CLI `sense`**: `sense_degraded_cli` — samma kärna; GNAW_JSON sänder
   strukturerad degraded-JSON (`"degraded": true`), human-mode ärliga
   rader + fix-tips.
4. **`doctor`** (10-23-önskan (2)): nytt `ai_runtime/semantic_model`-check —
   pass när bge-base config-filer finns, warn med full vägledning när
   inte (speglar AiManager: local först, sedan $HOME). ETT doctor-called
   avslöjar tillståndet i stället för första sense-call.

**Regressionstester ×3:** satellite namn-träffar + root/container-leak-guard
(get_name-aliaset i source_file, se fyndet nedan), korta/nötfågor = inga
hits (ärligt), zoom första-rad-träffar. Full svit: 268
gröna; driver clippy --lib -D warnings ren; live-smoke BÅDA riktningar:
temp-projekt utan modellen → degraded med träffar + fix-väg (exit 0),
repot MED modellen → doctor "pass".

**Fynd under testet:** `get_name` på source_file kan ALIASERA frågan
(rootens namn blev "complete_task" i testmiljön) → source_file-rotvägar
får aldrig träffa i degrade-vandringen (children äger relevansen).

**Noterad skuld under smoke (doc-paritet):** sensens hjälptext pekar mot
flaggan `--file <path>` som inte existerar — sense <QUERY> [FILE] är
positionell. Ej release-blockerande.

---

## 2026-10-31 (IV) — edit_node/body-block + multibyte nekas med generisk
"Syntax error" (Motor2, `crates/motor2-llama/src/lib.rs`)

- **Anrop:** `edit_node` (node_path `115.2.44.5` — `podman_build`:s body-block,
  ~65 statements, fil 500+ noder) ×3; `preview_edit` ×1; `list_nodes` med
  node_path-scope ×2.
- **Förväntat:** edit_node ersätter blocket med ny, syntaktiskt giltig Rust.
- **Faktiskt:** `edit_node` nekas konsekvent: "Syntax error at line 1, col 1"
  — medan `preview_edit` på EXAKT samma path + innehåll klarar. Nytt
  innehåll med å/ä/ö i nya rader ("för extract") nekas i ALLA försök;
  en ren-ASCII-version passerar preview men edit nekar ändå.
- **Triage-anor:**
  1. `edit_node` vs `preview_edit` kör OLIKA validators: preview klarar,
     edit nekar — för HELT syntaktiskt giltigt innehåll. "line 1, col 1"
     är en generisk/degenererad felrad (stämmer aldrig till konkret rad),
     varav den praktiska effekten är odiagnosbar avslag.
  2. `list_nodes` med node_path välter HELT ROTEN ("listar 330 noder" från
     [source_file]) i stället för att scope:a till noden — tyst fallback
     som ljuger om att (ogiltig) node_path användes.
- **Omväg:** dedikerad Edit — 3 platta edits (body-block-insert + 2
  containerfile-dnf-tar). §47.4 (ASCII) tillämpades på alla nya rader.
- **Klassificering (förhands):** (b) bugg + (d) sub-funktion — edit_node
  body-block-utbyte funkar inte i praktiken för stora block; validator-
  felmeddelandet ljuger om VAR felet finns.

[GTW-repo]: motor2-sessionen spårar ingen GTW-fix här — detta är loggpost
för GTW-teamet.

**Triage (GTW-teamet, 2026-10-31, live-repro på kopia av er lib.rs mot
aktuell källkod):** er huvudclaim bekräftas med annan mekanik —
- **A. Guardian falskt-på add-redigeringar i body-block (bugg, återgivet).**
  Samma edit (inskjuten kommentarsrad, multibyte) BLOCKERAS med
  "GUARDIAN BLOCK ... removes critical logic" när den skjuts in vid
  blockets TOPP, och godtas ("Node edited.") när samma tillägg läggs
  LÄNGST BAK. En ren-ASCII-inskjutning blockas likaså — fenomenet är
  alltså INTE multibyte-relaterat, utan positionsbaserad parning i
  `edit_delta::diff_walk`: ett tillägg före befintliga barn skiftar
  parningen, och tokens-fallbacken rapporterar "Statement node removed".
  Empiri: topp-insättning → GUARDIAN BLOCK; slut-insättning → godkänns.
  Fixriktning: parning bör använda undersekvens-/mängdmatchning (LCS)
  i stället för ren position.
- **B. MCP edit_node saknar force-param (bugg/sub-funktion).** Guardian-
  meddelandet visar "Use --force to override", men MCP-edit_node-schema
  har bara file_path/node_path/content — CLI har `--force`, MCP-agenten
  har INGEN väg förbi. Ett guardian false-positive blir därmed totalt
  stopp för MCP-agenter, med odiagnostiserbart felmeddelande. Billig
  fix: exponera force i edit_node-schema (med lämplig kilde-rabbat).
- **C. list_nodes saknar node_path (sub-funktion).** Nuvarande schema
  har bara file_path/filter/max_depth — parametern finns inte alls i
  verktyget, så er scoped-listningsförväntan saknar underlag; svaret är
  tyst root-listning (som ni såg). Fix-valet: stöd node_path i schema
  eller dokumentera tydligt att scope inte finns (aldrig tysta
  fallbacker).
- **D. Er exakta feltext ("Syntax error at line 1, col 1")** gick INTE
  att reproducera på aktuell källkod (vår edit-path svarar med
  Guardian-blocket ovan). Feltexten kan komma från er sessions
  binär-/revision — men degenererade felkoordinater är samtidigt känd
  klass (Issue 15-linjen). Verifiera efter nästa GTW-uppdatering i er
  session; återöppna posten om felet kvarstår.

**Prioritet:** A + B högt (MCP-agentens primära redigeringsväg; B är
billig). C medel.
**Omväg för er session tills A/B är fixade:** vid add-edits, lägg
tilläggen LÄNGST BAK i blocket (bevisat godkänt), eller kör edit via
CLI (den har --force).

**STÄNGD samma session (2026-10-31):**
- **A fixad (denna commit, edit_delta::diff_walk)**: barn matchas nu först
  på (node_type, trimmat innehåll) — mängdpass — och kvarvarande paras
  positionellt; äkta borttagna klassificeras fortfarande, tillägg
  klassas som tillägg. Fyra regressionstester i guardian.rs
  (topp-tillägg icke-removal; slut-tillägg kvar grönt; äkta
  villkorsborttagning VAKTAS — negativ kontroll; force-path ger
  applicering). 272 lib-tester gröna, clippy --lib ren.
- **B fixad**: MCP `edit_node` har nu valfri `force`-parameter
  (default false) i schema + dispatch; feltexten guidar "CLI --force,
  MCP edit_node force:true". Via CLI/MCP force=true appliceras
  tidigare blockerade topp-insättningar (bevisat i force-testet).
- **C öppen** som sub-funktion (list_nodes node_path) — notera i
  BACKLOG, ej i denna release.
- **D osändrat** — er sessions binär verifierar vid nästa upptagning;
  symptomet avviker/kvarstår återöppnas.

---

## 2026-11-02 — MCP `doctor {}` svarar TOMT `{}` medan CLI-doctorn är frisk

**Kategori:** bugg (tyst no-op-svar — den farligaste klassen: ett tomt svar
kan läsas som "frisk, inga checks" i stället för att skrika).
**Anrop:** opencode Code Mode, `tools.gnawtreewriter.doctor({})` → `{}`
(0 nycklar). SAMMA session, CLI `gnawtreewriter doctor` → full rapport
(parsers ✅ .py/.rs/.js/.ts/.go/.java + backup + transaktionslogg).
**Körande binär:** `~/.cargo/libexec/gnawtreewriter` daterad 2026-10-31 18:51
(2 dagar gammal i sessionen) — verifiera mot aktuell källkod före fix.
**Påverkan:** agenter på MCP-vägen får en LJUGANDE hälsokontroll —
GTW-först-ritualen (§35.3-mönstret i Motor2/AGENTS) förutsätter en pålitlig
doctor; en tom `{}` kan stoppa ritualen tyst.
**Omväg som funkar:** CLI-doctorn (bevisad frisk i samma session).
**Efterfrågan:** MCP-doctor svarar med SAMMA objekt som CLI:n
(healthy/passed/failed/checks[]) eller ett FEL — aldrig `{}`.
**Motor2-arv (varför detta fångades):** motor2-gtw är path-dep mot
BIBLIOTEKET (byggvägen oberoende av MCP-daemonen) — men agenternas
verktygsflöden i Motor2-sessioner använder MCP-vägen och ärvde det tomma
svaret live (upptäckt 2026-11-02 under posts-injektions-bygget i Motor2,
användarens påpekande: "viktigt att fånga gtw fel då motor2 ärver dom").

---

## 2026-11-03 — T6 STÄNGT: canonical IDs + ärliga relationsmål

**Klass:** saknad funktion / formats-beslut (T6, öppet sedan 2026-10-07).
**Status:** STÄNGD i samma ändring som Fas 1–2 av code-index SQLite-store.

**Beslutet:** `Entity.id`/`Relation.from` = `gtw:{canonical_relpath}:{type}:{name}`
— metoder namnkvalificerade (`Foo::new`, trait-metoder med trait-namnet),
determinisk `#N`-disambiguering i radordning, sökvägar alltid
`canonical_entity_path` (POSIX, toplevel-relativ). `Relation.to` delas
ÄRLIGT: `to_name` (alltid) + `to_id` (nullbar, FK — endast unik upplösning,
samma fil först). Per-fil "defined"-filtret i anropsextraktionen togs bort —
det dolde ALLA tvärfils-kanter; olösta mål samlas i `symbols`.

**Verifiering:** tests/t6_canonical_ids.rs (kvalificering, disambiguering,
kanoniska vägar, ärliga mål, DB-graf + tvärfils-upplösning); dogfood på
GTW-repot: 2 464 entiteter / 4 464 relationer / 969 symboler / 1 130
upplösta to_id. Motor2-notis skickad (kors-repo-regeln) — `to`→`to_name`/
`to_id` är konsumentbrytande för deras index_relations-JSON.

---

## 2026-11-03 — FYND: GTW edit_node/batch placerade content fel (2 falanger)

**SLUTVERDICT 2026-11-04: ANVÄNDARFEL (B1-klassen) — ingen verktygsbugg.**
Den andra uppdateringens "reproducerat på 0.22.0 + trigger isolerad (doc +
attribut)" var OCKÅÅ fel: replayen använde path "10" som I 5-use-filen är
**derive-attributet** (struct = "11"). GTW ersatte exakt den adresserade
noden — korrekt beteende, fel adressat mål av mig. Korrekt-väg-prover:
"11" (struct) och "2" (fn i mini-shape) → ren ersättning varje gång,
F2-doc-sväljning vid attribut-mål är korrekt semantik (innehållet bar
egen doc).

**Rotorsak i original-incidenten:** paths hämtade från ett filtillstånd
som ändrats (use-block-insertion +1 nod) utan re-query — **exakt B1
(GTW_RAPPORT_2026-11-01): positionella paths är ogiltiga efter
strukturella edits; re-query innan edit.** Incidenten är B1:s kostnad
i praktiken och STÄRKER B1:s prioritet (edit-svar med ny path +
innehålls-hash skulle ha fångat detta före skrivning).

**Artefakt som blir kvar:** `tests/edit_node_insert_regression.rs` →
omdöpt till addresserings-semantik: fäster att en path adresserar exakt
EN nod (doc/attribut är egna siblings), att edit på attribut/fn bara
rör sitt mål, och att F2 sväljer föregående doc vid `///`-innehåll.
Framtida path-förvirring = kör mot dessa tester först.

**Lärdom (§35-anda):** första diagnosen ("stale daemon 0.20.0") och den
andra ("F2-mekanism, levande bugg") var båda hypoteser som motbevisades
av empirin — replay på filkopia + bisektion + korrekt-vägs-prover. Två
avbockningar: användarfel ×2, verktygsbugg ×0.

**Klass:** användarfel (B1-klassen).
**Verktyg:** GTW MCP `edit_node` + `batch` (edit-op), src/core/index_relations.rs.
**Parametrar:** edit ops på toppnivå-fn:er med node-paths ur search_nodes
(10/15/18/20/24/26/27); första försöket innehöll även en use-rad-byte där
EN use_declaration ersattes med TVÅ rader.
**Vad som svarade:** batch validate+apply OK ("applied atomically") — men
kompileringen avslöjade E0428-dubbletter: NYPÅSATTA definitioner bredvid de
gamla, och efter guardian-nekelse i körning 2 ("Definition header changed")
appenderades content till FILSLUTET i stället för att ersätta mål-noden.
Andra omvägen (ren 1:1-replacement, ingen use-rad) gav SAMMA append-beteende.
**Omväg:** `git checkout` på filen (policy-bryt — se nedan) + hela filen
omskriven via exakta edit-verktygs-replacements; loggas här per §8/§35-anda.
**Diagnos-förmodan:** edit_node/batch edit-op i DENNA fil placerade content
vid fel node (insert-beteende) — skiljer sig från alla andra filer i samma
session (code_index.rs/cli.rs/mcp/mod.rs: fläckfria 1:1-replacements). Möjligen
kopplat till filens comment-täta toppnivå (node-index vs child-position).
**Användarfel (ärlighet):** första försöket var MITT — multi-statement-content
i en single-node-replacement skiftade indices; guardian-fångsten i körning 2
var korrekt. Men körning 3 (renad) borde ha ersatt, inte appenderat — det är
verktygsfyndet. `git checkout`-avvikelsen (i stället för undo) är också min;
undo användes korrekt efter körning 1.

**Kategori att avbocka:** bugg (edit_node placementskepticism i comment-täta
filer — värd en reproduktionstest med comment-fylld fil).

---

## 2026-11-10 — E_DUPLICATE_ATTRIBUTE + whole-node-replacement-stubben (code-index fas 1-sessionen)

**Klass:** användarfel ×2 (B1-klassen) — med verktygsförbättring som direkt
följd, byggd och testad samma session.
**Verktyg:** GTW MCP `edit_node` (tests/code_index_fixtures.rs).
**Parametrar:** (1) replacement-content började med `#[test]` medan
mål-noden (function_item) hade attributet som SYSKON ovanför → filen fick
dubbla `#[test]` (giltig Rust — cargo test registrerar fn:en TVÅ gånger,
testet kördes två gånger, "2 failed" för en test-fn). (2) replacement-
content var 2 rader av en ~60-raders funktion → hela noden ersattes med
stubben; syntax-gatten släppte igenom eftersom resultatet var GILTIG kod
(trunkerad fn med kvarvarande avslutande klammer, unused-var-warning endast).
**Vad som svarade:** båda edits "applied" — dubbletten upptäcktes först när
testsviten rapporterade två exekveringar av en fn, trunceringen när grep
efter test-kroppen gav 0 träffar. Diagnostic-rundor: 2 — exakt det mönster
användaren varnar för ("brukar bli stunds diagnosrunda varje gång det
sker; jag hade hoppats gtw skulle vara immun").
**Omväg:** hel-fil-återställning via write (alla assertions fanns i
kontexten), därefter mätta påståenden i stället för gissningar (11/5 calls,
2 bang-rader — surfade ur storen innan test-facit skrevs).
**Fix (samma session):** `check_duplicate_attribute_above` + funnel-hook i
`edit_node_at_path` → högljudd `E_DUPLICATE_ATTRIBUTE`-rejection när
replacementens första icke-tomma rad kolliderar med ett attribut direkt
ovanför målnoden (B2-precedent: ovillkorlig bail, fix-vägledning i
meddelandet). Enhetstest: `duplicate_attribute_guard_rejects_reinclusion`
(4 fall: kollision, korrekt form, annan attribut-typ, doc-kommentar stoppar
skanning konservativt). 282/282 gröna.
**Kvarvarande idé (icke-avbockt):** storleksschock-synlighet i kvittot
("node content shrank 60 → 2 lines") — icke-blockerande, backlog.
**Lärdom:** nod-ersättning är WHOLE-NODE-replacement; attribut lever
UTANFÖR item-noder. Preview + läs-diffen innan apply — båda incidenterna
hade varit synliga i preview-diffen. Använd preview på varje edit där
content börjar med attribut eller är avsevärt kortare än noden.

---

## 2026-11-10 (II) — search_nodes träff-ordning är en UX-fälla + code_index saknade MCP-kuvert

**Klass:** förbättringsidé (UX) + fixad transport-avvikelse.
**Vad som hände:** två guardian-block samma session orsakades av att
`search_nodes` listar träffar med BREDASTE match först (ancestorer som
innehåller texten) och TRÄNGSTA noden sist — agenten plockar första
träffen, redigerar, och guardian stoppar massradering ("99,5 % removed,
11 fewer unwraps"). Guardian hade rätt båda gångerna; read_node-verifiering
av målnoden hade preventat båda.
**Förbättringsidé (ej avbockt):** `search_nodes` annoterar varje träff med
nod-typ + rad-span (eller sorterar trängst-först), så fel-mål-siktning
blir svårare än rätt-mål-siktning.
**Transport-fynd (fixad):** `handle_code_index_mcp` returnerade bar-objekt
utan MCP-standard `content[]`-kuvertet (alla andra handlers använder
`tool_success`). Tolererades av den gamla klienten; efter service-restart
läser den nya klienten `result.content[]` → bar-objekt = null. Bevis:
direkt-stdio jämförelse — stats `result-keys=['content', ...]`, code_index
`['mode', 'ok', ...]`. **Fix:** `envelope_code_index` + dispatch-wrapping —
resultat ny `['content', 'isError']` med rapport-JSON i text (verifierat
över stdio).

---

## 2026-11-10 (III) — edit-stöd: tre fynd från en hel P1-wiring-session (FORMALISERADE specar — status: öppna, bygg efter hand)

**Klass:** förbättringsförslag (alla tre små; tysta fall i en dag med ~30
editer). Sammanhang: P1-wiring i `semantic_index.rs`/`gnaw_sense.rs`
(RerankedHit 3→6 fält, 5-tuppel-refactor, FileMatch + harmony_note).

**(1) `search_nodes` träff-annotering + trängst-först-ordning** (se II
ovan). Spec: varje träff bär `node_type`, `span_lines`, `depth`; sorterad
trängst-först. Idag: bredaste (source_file) först — agenten plockar fel,
guardian räddar, men diagnosrundan är slösad. Guardian räddade 2× idag.

**(2) `read_node` storleks-metadata.** Idag: 2-raders stubb skrevs in i en
60-raders fn — syntaktiskt giltigt → tyst truncation (endast unused-var
avslöjade det). Spec: read_node-svaret bär `node_lines: N` (+ start/end).
Konsumenten ser 60 och skriver 2 → vet det före edit.

**(3) `edit_node` storleksschock-vakt.** Spec: shrink >70 % utan
motsvarande krav → kräv `force: true` eller preview-bekräftelse (E-kod i
B2:s anda: "PARTIAL REPLACEMENT"-mönstret fångar remnanter, inte
full-truncation). Idag passerade stubben tyst (valid syntax).

**Formaliserad acceptans (checkas av vid build):**

- [ ] **T1** — varje `search_nodes`-träff bär `node_type`, `span_lines`,
      `depth`; sortering trängst-först. Acceptans: de tre guardian-blocken
      från 2026-11-10 hade siktat rätt nod på första träffen.
- [ ] **T2** — `read_node`-svaret bär `node_lines: N`. Acceptans: read på
      60-raders fn visar 60 — stubben (2 rader) syns före edit.
- [ ] **T3** — `edit_node` shrink >70 % (nod ≥ 10 rader) → `E_SIZE_SHOCK`
      utan `force: true`; med force → ok. Acceptans: stubben avvisas utan
      force, släpps igenom med.

**Variant-logg (samma session):** alla tre hittades via *eget* arbete —
dogfooding-provet: P1-wiringen på en 100-raders tät funktion drev fram
span-förvirringen, dubblett-stubben och grepp-bruset. Guardarna fungerade
(B2-anda + guardian 2 räddningar) — förslagen gör den SÄKRA vägen till
standardvägen i stället för att kräva disciplin.

---

## 2026-11-10 — `sense` returnerade filer från ett ANNAT träd (AndroidSDK) via Cline; `code_index` såg inte repots store

**Kontext:** SKILL.md-arbete i GTW-repot (cwd
`/mnt/secret-stash2/.../GnawTreeWriter`). Jag ville bevisa att den nya
planerings-ytan fungerar innan en paus — dvs exakt det en extern testare
skulle prova först.

| # | Anrop | Parametrar | Förväntat | Faktiskt |
|---|---|---|---|---|
| 1 | `code_index` | `mode=query, kind=items, path_prefix="src/core/code_graph"` | nodrader ur repots store | **fel:** `no code-index store at ./.gnawtreewriter_ai/code_index.db — run code-index --db` |
| 2 | `sense` | `query="where are dependency cycles detected"` (satellit) | GTW-källfiler | **5/5 träffar i `/home/tuulikk/AndroidSDK/ndk/**/ndk-stack.py`**, dessutom `degraded: true` |

Storen **fanns** (`.gnawtreewriter_ai/code_index.db`, 6,1 MB, 19:34) och
`gnawtreewriter code-index . --coverage` i samma sekund svarade
`180 files, 22652 relations`. Motorn var alltså frisk — värden var fel.

**Rotorsak (bekräftad):** MCP-daemonerna körs per katalog, och **tre av åtta
hade `cwd=/home/tuulikk`** (`readlink /proc/<pid>/cwd`), bl.a. den som Cline
pratade med. Alla relativa sökvägar (`./.gnawtreewriter_ai/...`,
`./graph`) löstes därför mot `$HOME`, där det inte finns någon store men väl
en *global* `~/.gnawtreewriter_ai/graph` från 2026-11-04 — byggd när `$HOME`
indexerades som "projektet", med AndroidSDK i sig. Den korrekt rotade
daemonen fanns samtidigt (pid 3420505, cwd = repot) — svaret berodde på
vilken daemon anropet träffade.

**Två separata fel, båda av "tyst fel svar"-klassen:**

1. `sense` **svarade** med träffar ur ett främmande träd. Degraderingsnotisen
   fanns (bra), men ingen notis om att *projektroten* var `$HOME`. En testare
   som söker "dependency cycles" och får NDK-kommentarer drar slutsatsen att
   semantisk sökning är trasig — inte att servern står i fel katalog.
2. `code_index`-felet **felmisstänker**: "no store — run `code-index --db`"
   när sanningen är "fel rot". Följs rådet byggs en store för `$HOME` och
   problemet blir värre.

**Omväg som användes:** CLI:t med explicit cwd (`gnawtreewriter code-index .
--coverage` → 180 filer), samt `pgrep`+`readlink /proc/*/cwd` för att hitta
den rätt rotade daemonen.

**Status:** inte åtgärdat (loggat inför paus). Två tänkbara guards:
(a) MCP-servern vägrar starta med `$HOME` (eller katalog utan `.git`/
`gnawtreewriter.yaml`) som implicit rot och kräver explicit `root`;
(b) `code_index`/`sense` tar emot `root` som parameter och **ekar** vilken
rot som användes i varje svar. (b) är den billiga halvan och gör felet
självdiagnostiserande.

**Bedömning (triage ej påbörjad):**
- [ ] användarfel — NEJ: klienten valde cwd, verktyget valde att lita på den
- [x] **bugg** — implicit rot = klientens cwd, utan vakt mot `$HOME`
- [x] **saknad funktion** — inget sätt att se eller sätta roten per anrop
- [ ] sub-funktion saknas
- [ ] svår att nå
- [ ] inte hittad vid behov
- [ ] under förmåga

**ÅTGÄRDAD 2026-11-10 (samma dag):** `root_is_too_broad` + `broad_root_error` i
`src/mcp/mod.rs`, kopplade i `handle_sense` och `handle_code_index_mcp`. En rot
som är `$HOME` (eller `/`) avvisas nu **högljutt** med rot, orsak och fix i
meddelandet, i stället för att tyst betjäna ett främmande träd. Test:
`root_guard_tests` (3 fall, rena).

Rotorsaken är alltså **inte** hårdkodade sökvägar — `grep -rnE '"/home/|"/Users/|/mnt/' src/`
gav noll träffar. Alla rötter kommer från `std::env::current_dir()` (tio ställen
i `mcp/mod.rs`); felet var att den **ärvdes utan vakt**.

**Systereffekt som samtidigt förklarades (inte åtgärdad):** `sense` såg
"degraderad" ut i samma session, men `bge-base` låg i
`<repo>/.gnawtreewriter_ai/models/bge-base/` hela tiden. `AiManager::new`
(`src/llm/ai_manager.rs:563`) väljer cachekatalog **allt-eller-inget på
`modernbert`**: finns `modernbert` lokalt används hela den lokala katalogen,
annars hela `$HOME`s. Från en `$HOME`-rot blir båda samma katalog, där
`modernbert` finns men inte `bge-base` → semantisk kanal faller till lexikal
sökning. Fix (backlog): lös modell **per modell** (lokal om *den* modellen
finns lokalt, annars global) i stället för att avgöra hela katalogen på en
annan modells närvaro.

**Tredje tillståndet, mätt:** med korrekt rot svarar `sense` semantiskt, men
`embeddings.db` var daterad 2026-10-07 och topp-poängen låg på **0,02**
("Low confidence: 0.02 < 0.5"). Levande kanal, värdelös rankning — botas med
`gnawtreewriter ai index`, inte med `ai setup`.

**FIXAD (2026-11-13, Motor2-agent) — SKRIVSIDAN:** `ai setup` målade
projekt-lokalt (`model_cache_dir`, allt-eller-inget via `get_model_path`) medan
läsarna är per-modell (`roots()`: lokal→global, fixat 2026-11-11). Setup i ett
projekt lämnade därmed alla ANDRA projekt (t.ex. Motor2) utan embedder →
`sense` degraderade till lexikal. **Fix:** `AiManager::setup` installerar nu i
**GLOBAL-katalogen** (`~/.gnawtreewriter_ai/models`) för Bge/ModernBert/Lfm25
— en setup tjänar alla projekt. Bevis: `ai status` från ett annat projekt
hittar `bge-base ✅ (global)`. (Läs-sidans allt-eller-inget var redan fixad
2026-11-11; detta var skriv-sidans kvarvarande halva.)

---

## 2026-11-16 — edit_node remnant: HELT gammalt funktionsorgan kvar bredvid nytt (Motor2-agent)

**Klass:** bugg — partiell ersättning (kvar från GTW_RAPPORT 2026-11-01 (c); tredje beviset).

**ROT-ORSAKEN (lokaliseras samma dag, se uppdateringen i slutet):** B2-vakten
(`detect_replacement_remnant`, src/core/mod.rs:229) exkluderar rader utanför
nodens span (`outside_original`, rad 243–249) för att skilja remnanter från
annan kod. I detta fall var nod-span:en DEGENERERAD — då klassades den gamla
funktionskroppen som "annan kod" och exkluderades från detektionen. **Vakten
är blind exakt när span:en är fel, eftersom den ärvde samma trasiga indata
som skrivaren** (skrivaren sydde remnanten med samma `node.end_line`).
Skrivningen: `[rader före] + [nytt innehåll] + [rader efter node.end_line]`
— med fel `end_line` blev "efter" = hela den gamla kroppen, limmad på nytt
innehålls avslutande klammer (`}pub fn parse_items …`).

**Varför de två tidigare fixarna inte täcker:** (1) B2 (78ca2df, v0.23.0)
fångar partiell ersättning NÄR span:en är RÄTT; (2) E_PATH_STALE
(expect_name/expect_kind) fångar fel NOD vid stale path. Denna tredje
variant är fel SPAN på rätt nod — ingen av guardarna ser den. §17-formen:
samma klass återkommer via ny mekanism (spans fel → både skriv- och
detektions-sidan lurade).

**Önskad fix (stänger klassen för gott, span-oberoende):** efter skrivning
re-parsa filen och NEKA om samma item-namn nu finns TVÅ GÅNGER på toppnivå
(duplicate-definition-check på AST-nivå). Det var dessutom den ursprungliga
B2-signaturen från GTW_RAPPORT 2026-11-01 ("duplicate definitions
downstream").

**Vad:** `edit_node` på `parse_items` i `crates/motor2-session/src/roadmap.rs`
(Motor2-repot) — nod-path verifierad med `read_node` FÖRE editen, innehåll
exakt. Diffen efter editen visade den nya funktionen korrekt insatt, men den
GAMLA funktionskroppen låg kvar — limmad på den nya avslutande klammern:
`}pub fn parse_items(content: &str) -> Vec<RoadmapItem> {` följt av hela den
gamla kroppen (45 rader) → dubbel funktionsdefinition, kompilerar inte.
Körande binär 0.26.1 (10 nov) — INTE stale; B2 finns i bygget men träffades
aldrig (se rot-orsaken ovan).

**Varför det är farligt:** diffen SÅG ut som en ren ersättning i sin översta
del — remnanten syns bara som extra rader längre ner. En agent som litar på
"Node edited" utan att läsa HELA diffen (§28: läs regionen efter varje
strukturell edit) får en trasig fil. Remnant-klassen ger ingen felkod från
edit_node.

**Åtgärd på Motor2-sidan:** remnanten raderad via exakt textmatch
(edit-verktyget), därefter `cargo test` grön (8/8 roadmap-tester). Övriga 8
edits i samma fil via edit-verktyget (omväg enl. AGENTS §35.2 — ett
GTW-försök gjordes först).

**Önskad fix (inköpslistan):** edit_node ska efter skrivning verifiera att
nodens gamla innehåll inte finns kvar i filen (remnant-detektion), eller
åtminstone rapportera nod-räkning före/efter (`node_count_before/after`) i
edit-svaret — en replace som ÖKAR nod-antalet är ett remnant-alarm.

---

## 2026-11-18 — code_index `kind=relations` bulk-dump dödade daemonen (16 MiB-stdio-gränsen)

**Kontext:** utredning av Motor2-fynd ("create_goal finns i indexet men
touches hittar inte anropare") via `execute` + Code Mode-katalogen.

| # | Anrop | Parametrar | Resultat |
|---|---|---|---|
| 1 | `code_index` | `{mode:"query", root:<Motor2>, kind:"relations"}` | **`Connection closed: MCP server gnawtreewriter wrote more than 16 MiB to stdout without a message boundary`** — daemonen dog, `gnawtreewriter`-namespace borta för resten av sessionen (systemutvärderaren bekräftar: namespace får ej användas) |

**Bedömning:** saknad funktion + härdningslucka. `kind=relations` har inget
filter/limit — på ett projekt med ~92 000 relationsrader blir svaret en
obegränsad dump genom stdio. Att frågan ens kan döda daemonen (och med den
37 verktyg i en aktiv session) är klassen "högljutt fel" i sin värsta form:
högljudd, men dödande.

**Omväg som användes:** gnawdriver `db_surf` (filtrerar i daemonen — bara
träffarna korsar MCP) mot `.gnawtreewriter_ai/code_index.db`, plus GTW-CLI
(`code-index . --touches/--why`). Fungerade direkt; facit kunde mätas.

**Önskad fix (inköpslistan):** relations-kind får `path_prefix`-/symbol-
filter eller cursor + radtak/byte-tak med ärlig `truncated`-flagga — samma
hjärtmedicin som gnawdriver-rapporten `docs/DB-SURF-GAPPS-RAPPORT-2026-
11-18.md` (fynd 5) skriver ut för db_surf. Tills dess: dokumentera i
verktygsbeskrivningen att relations-kind är för små projekt, stora frågor →
db_surf/CLI.

**Facit från samma utredning (till tråd #3 i uppslag.md):** create_goal-
fallet är metoden-vakten, inte en bugg — entiteten är
`SessionDatabase::create_goal` (id bär `::`), anropet `db.create_goal(...)`
är receiver-typat, unik cross-file-kandidat → medvetet NULL (1 840-fabricerade-
kanter-läxan). Anropsplatserna LIGGER i storen som ouppplösta rader
(`to_name="create_goal"`, `to_id=NULL`) och som rader i `symbols`-tabellen.
Förslag: `touches` får en `unresolved_incoming`-sektion (kandidat-användare
med fil+rad, ärligt märkta) så att "hittar inte anropare" aldrig igen ser ut
som "har inga anropare".

---

## 2026-11-18 (II) — RETRAKTADE + kvarvarande fynd: insert på CLI funkar som kodad (läs hela outputen!); batch-insert clampar inte

**Förloppet (ärligt):** första prob:en grep:ade diffen (`grep -E "parent:|fn |X"`)
och filtrade bort `mod m {`/`}` — position 2 som landade INUTI som första barn
såg ut som "utanför". Det är exakt 2026-11-11-läxan (tre falska rapporter från
ofullständig diff-läsning) upprepad av samma agent ett år senare. RETRATERAT:
CLI-inserts in-range är INTE trasiga.

**Vad som är sant (mätt på färsk 0.26.1, prob `mod m { a b c }`, parent 0):**

| position | landar | varför (kärnan, mod.rs ~1689) |
|---|---|---|
| 0 | före öppnande klammer? (ej probad) | "first / after opening brace" |
| 1 | efter SISTA barnet, inuti ✓ | "append / before closing brace" |
| 2 | som FÖRSTA barnet, inuti ✓ | "after UI properties" (inga i Rust = första luckan) |
| 3 | **före `mod m {`, dvs utanför** | `idx-3=0` → barn 0 = **unnamed** `mod`-token (start_line 1) |
| 4 (len+1) | clampad inuti efter sista ✓ | fynd-2-clampen + varning på stderr |

Båda historiska fixarna VERIFIERADE FUNGANDE i proben: T2 (2026-10-31:
`idx-3` = före barnets start-gräns, aldrig inuti ett syskon) och fynd-2
(2026-11-12: `>len` clampar inuti, testad av
`insert_beyond_the_child_count_clamps_inside_the_parent`).

**Kvarvarande fynd (2 st, båda bytes-bevisade):**

1. **Unnamed-tokens är indexerbara men osynliga.** Barn-listan räknar
   nyckelord/identifierare (`mod`, `m`) som agenten inte ser i outline:en
   (outline:en visar 0.2.1=a och låter `a` se ut som barn 1). Position 3
   av 3 synliga funktioner escapar hela föräldern. Klass: UX-fälla +
   dokumentationslucka, inte fel placering enligt koden — men en agent som
   räknar synliga barn (alla) träffar fel. Fix-idé: varna på stderr när
   `children[idx-3]` är unnamed, eller låt position ≥3 räkna endast named
   children (brytande — kräver ägarbeslut + Motor2-bryggsync, bridge:n
   skickar `children.len() + 1`).

2. **Batch-insert följer inte kärnans clamp.** `batch {type:"insert",
   parent_path:"0.2", position:4}` (barn: 3) och `position:5` landade på
   kroppens TOPP (före första barnet) med feltabbad indentering (8/12 sp) —
   clampen till "efter sista barnet" som CLI:t gör togs inte. Bevis:
   tillämpad probfil, `cat -A` (sessionen 2026-11-18). Mechanism: batch-
   lagret översätter position annorlunda än CLI-insert → inte samma kärna
   eller annan idx-översättning. Fix-idé: låt batch gå genom SAMMA
   placeringskärna; regressionstest med position len+1 på batch.

   **KORRIGERING (samma dag, efter käll-läsning av llm/batch.rs:53):**
   batch anropar `writer.edit(EditOperation::Insert {...})` — SAMMA kärna
   som CLI:n. "Inte samma kärna" var fel. Divergensen ligger i hur
   parent_path/position löses per sekventiell operation (tree:et muteras
   mellan ops; probresultatet two,four,five på kroppstopp stämmer inte med
   naiv index-räkning i någon riktning). Utredning med instrumentering
   krävs; mekanismen är okänd, bytes-beviset står. Fix: instrumentera
   batch-inserts (logga löst insert_pos per op) + regressionstest med
   position len+1 på batch.

**Omväg som användes:** de två tilläggen (fixture + test) via edit-
verktyget förankrade på filens sista rader; nod-ersättningarna via batch
(fungerar). `cargo fmt` normaliserar indentering.

**Facitkommandon:**
```
cd /tmp/opencode/gtw-probe
gnawtreewriter insert probe3.rs 0 3 'fn X() {}' --preview   # → före mod m { (unnamed-tokenfällan)
gnawtreewriter batch batch-probe2.json --preview            # → tre inserts på kroppstopp trots position 4/5
```

## 52 — `preview_edit`/`edit_node` på match-arm: duplikat-detektorns falska positiva på `Ok`-mönster (2026-11-18)

**Verktyg + parametrar:** `preview_edit {file_path: "src/mcp/mod.rs", node_path: "7.3.175.5.9.0.2.3.2.3.0.2.1.2.2.4" (match-arm `"cycles" =>`), content: cycles-armen + två NYA armar ("file_cycles", "chain")}`.

**Svar:** `Preview rejected: DUPLICATE DEFINITION detected after edit: ... tuple_struct_pattern Ok ×2 (var 0)` — detektorn ser flera `Ok(...) =>`-mönster i den ersatta subtree:n som "andra definitioner av samma item". Match-armar är inte definitioner; en match_block med flerta `Ok`-armar är normal Rust. Filens existerande armar (history/onion/touches) har samma mönster men lades aldrig via edit_node på ett arm-node, därför fick detektorn aldrig detta fall.

**Omväg som användes:** OpenCode edit-verktyget (exakt text-ankare: cycles-armen + `"impact" => {`). Apply → verifierad med grep + cargo check + clippy -D warnings (rent) + 42 riktade tester. **Klassning: bugg (detektorns "definition"-begrepp ser inte match-armar som icke-definitioner).** Fix-riktning: exkludera `tuple_struct_pattern`/`match_arm`-barn ur duplicate-checken, eller lär den skilja "definierande" nodtyper (fn_item, struct_item, ...) från mönster.

**Sidofynd samma ändring:** quick-replace sök-text med fel typ (`"type": "string"` mot `"type": "integer"`) avvisades högljutt med 0 byte skrivna — gardet fungerar som tänkt (M6: läsa hela svaret; feltexten pekade direkt på re-läsning).

---

## 2026-11-20 — `analyze` på en 9 700-raders Rust-fil dödade MCP-servern (Motor2)

**Kontext:** Motor2-sessionen, efter flera ändringar i
`crates/motor2-llama/src/model_runtime.rs` (9 699 rader). Jag ville
verifiera filstrukturen med GTW i stället för att grepa — GTW:s kärnförebild.

**Verktyg + parametrar:** `analyze { file_path: "crates/motor2-llama/src/model_runtime.rs" }` (inga andra argument).

**Förväntat:** en struktursammanfattning (moduler, items, djup), storlek
proportionell mot filen och begränsad av ett svarstak.

**Faktiskt:**
`MCP tool "analyze" on server "gnawtreewriter" failed: Connection closed: MCP server gnawtreewriter wrote more than 16 MiB to stdout without a message boundary`

Servern dog av att ha skrivit >16 MiB utan meddelandegräns. Hela
`gnawtreewriter`-namespacet försvann ur tools-katalogen för resten av
sessionen — alltså inte bara ett misslyckat anrop utan **förlorad
verktygsyta**, vilket tvingade mig till grep/edit för resten av arbetet.

**Omväg som användes:** `read` + `edit` + `cargo check` (kompilatorn som
facit). Det fungerade, men var exakt det §35 vill undvika.

**Bedömning (preliminär, triage kvarstår):** klass (c) **saknad funktion**
+ (d) **lever under vad den borde**: `analyze` saknar svars-tak (paginering
eller `max_depth`/`max_items`), och ett för stort svar dödar processen i
stället för att trunkeras med en `truncated`-flagga. En 9 700-raders fil är
normal storlek i Motor2 — inte ett extremfall.

**Fix-riktning:** (1) hård gräns på serialiserad svarsstorlek med
`truncated: true` + hänvisning till `get_skeleton {max_depth}`; (2) eller
tvinga `max_depth`-parameter för filer över N rader. (3) MCP-lagret bör
aldrig kunna döda servern på ett för stort svar — det är en
tillgänglighetsbugg oavsett verktygets semantik.

**Reproducerbart:** ja, deterministiskt på samma fil.

## 2026-11-21 — semantic_insert ankar fel nod (confidence 0.61) och batch-delete kaskaderar syskonpositioner

**Kontext:** hash-unifieringen (§8.9 steg 1, detta repo, mot träd vid `5371f00`).
Två oberoende verktygsfynd i samma fil (`src/core/transaction_log.rs`).

| Anrop | Parametrar (exakt) | Förväntat | Faktiskt |
|---|---|---|---|
| `semantic_insert` | file_path="src/core/transaction_log.rs", anchor_query="the calculate_content_hash function", intent="after", content=(konstanter + 2 fn:er, ~35 rader) | blocket landar bredvid `calculate_content_hash` på modulnivå | *"Successfully inserted code near anchor '15.2.10' (confidence: 0.61)"* — blocket hamnade **inuti `impl TransactionLog`** (efter `log_transaction`), dvs. fel mål trots att ankaret namngav funktionen. Syntaktiskt giltigt (associerade objekt) så valideringen stoppade det inte; det som avslöjade det var `cargo check` (E0425 på de nakna referenserna). |
| `batch` (preview) | 16 st `{"type":"delete","path":"15.2.10..15.2.25"}` i STIGANDE ordning + insert_text + edit | exakt blocket 15.2.10–15.2.25 tas bort | previewen visar att delete-operationerna **kaskaderar**: varje delete skiftar syskonpositionerna, så 16 sekventiella deletes åt upp blocket PLUS `log_transaction`, `get_transaction`, `get_session_history`, `get_full_history` och doc-fragment. Inget skrevs (preview-grinden fungerade). |

**Omväg som användes:** (1) felplaceringen korrigerades med en atomär batch i
**FALLANDE** sökvägsordning (15.2.25 → 15.2.10) — varje delete träffar då en
position som tidigare deletes inte har skiftat; previewen bevisade exakt rätt
block före apply. (2) Doc-kommentar-redigering på `line_comment`-noder med
flerradigt innehåll nekades två gånger av `edit_node`/`preview_edit`
("PROPOSED content does not parse") trots att filen parsade — flyttades till
CLI `quick-replace` (med fullsträngade ankare; mitt eget trunkerade sökvarv
`/ Utility…` var en separat selvförvållad syntaxfälla, se lärdomen nedan).

**Bedömning:**
- [ ] Använt fel?
- [ ] Bugg? — batch-kaskaden är en (dokumenterad positionssemantik, farlig
  default-ordning); semantic_insert-fellaceringen är en annan (ankarnamngivning
  slår fel och confidence 0.61 rapporteras som success, inte som varning).
- [x] Saknad funktion? — batch varnar inte om stigande delete-ordning mot
  syskon; inget "descending recommended"-hint i svaret.
- [ ] Sub-funktion saknas / svår att nå / inte hittad vid behov / under förmåga?

**Önskade fixar:** (1) batch/delete: acceptera (eller auto-ordna) fallande
syskon-deletes, eller gör path-ID:n invarianta inom en batch; (2)
semantic_insert: när confidence ligger under tröskel, skriv tydlig varning i
svaret och namnge den valda ankarnoden explicit (15.2.10 = log_transaction —
hade avslöjat misstanken direkt).

**Lärdom (egen, ogiltigförklarar inget ovan):** `quick-replace` med
`--`-avgränsare får inte efterföljas av `--preview` (blev positionsargument);
och söksträngen får aldrig trunkera `///` till `/ ` — 0-byte-diffens "not
found" räddade filen, syntaxvalideringen räddade innehållet. Preview före
apply är inte dekoration.

---

## 2026-11-23 — enum-list-syntax, semantic_insert-placering och move_node-duplikering (Torsk-Parser)

**Kontext:** OpenCode 2.x Code Mode (`tools.gnawtreewriter.*` i `execute`),
LTS-version i drift. Arbete: State-relation i experiments/39-unified-kärnan +
integrationstest i torsk_responder. Tre strukturella avvikelser i samma
session; nod-REPLACEMENT (`edit_node`, `batch` med edit-op) fungerade felfritt
genomgående — inkl. 4-op atomär batch med stora funktioner.

### 1. `preview_edit` på `enum_variant_list`-nod avvisas som syntaxfel

| | |
|---|---|
| Anrop | `preview_edit { node_path: "21.3", content: "Has, Owns, ..., State," }` (relation.rs, enum-varianter) |
| Förväntat | diff-preview av variantlistan med ny `State`-variant |
| Faktiskt | `Syntax error at line 25: the PROPOSED content does not parse` |
| Omväg | redigera hela `enum_item`-noden i stället (`pub enum RelationKind { ... }` inkl. klamrar) — gick igenom direkt |

**Diagnos:** GTW verkar parsa `enum_variant_list`-innehåll fristående, utan
enumens klamrar — `Has, Owns,` är inte giltig fristående Rust, därför den
falska syntaxfelsrapporten. Samma mönster som i det dokumenterade
attribut-fallet: `#[derive]`/`#[test]` ligger utanför item-noden; nu även
inramande parenteser. Triage-kandidat: **(b) bugg** i nodavgränsning/dok eller
**(d) under förmåga** i dokumentation (vilka nodtyper som kan redigeras
fristående).

### 2. `semantic_insert` placerade innehållet FÖRE ankaret, högst upp i filen

| | |
|---|---|
| Anrop | `semantic_insert { anchor_query: "the test function poor_match_aer_arlig_och_ger_exempel", content: <nytt test> }` (qa_chain.rs) |
| Förväntat | nytt test intill ankartestet (efter, enligt mönstret i tidigare sessioner) |
| Faktiskt | "Successfully inserted near anchor (confidence: 0.78)" — testet hamnade FÖRE `use`-satserna, först i filen |
| Omväg | (se punkt 3) |

**Diagnos:** success + hög confidence utan placementsinformation i svaret —
samma rapporteringsgap som den tidigare semantic_insert-händelsen (ankare
namnges inte, confidence rapporteras som ren success). Triage-kandidat:
**(b) bugg** i placeringslogik eller **(c) saknad funktion** (explicit
`position: after|before`-parameter + placeringsinfo i svaret).

### 3. `move_node` med `target_path: "0"` duplicerade hela filen

| | |
|---|---|
| Anrop | `move_node { source_path: "6", target_path: "0" }` (flytta testfunktion till filslut, qa_chain.rs) |
| Förväntat | funktionen flyttad till sista positionen i source_file |
| Faktiskt | hela filens innehåll duplicerat efter moduldokkommentaren + dubblerat `#[test]`-attribut → kompilerar ej |
| Omväg | `undo { steps: 1 }` — revertade inserten korrekt, men den medföljande tillståndsändringen krävde deterministisk full omskrivning via `write` (innehåll verifierat via `read` först). Testsuite grön efteråt. |

**Diagnos:** `target_path: "0"` tolkades som source_file och inserten gjorde
en helhets-copy i stället för en flytt. Triage-kandidat: **(b) bugg**.
Minst farlig av de tre eftersom `undo` fungerade — men transaktionen lämnade
filer i tillstånd som `undo` inte fullt ut kunde återställa (ny fungerade,
gammal testtext försvann med den trasiga inserten).

### Önskade fixar (prioriterad ordning)
1. **semantic_insert**: explicit placeringsparameter (`after|before`-ankaret)
   + namnge vald ankarnod och positionsriktning i svaret; varning vid
   sub-tröskel-confidence.
2. **move_node**: validera/avvisa `target_path` som inte är en container-pos;
   aldrig helkopiera filinnehåll vid topp-nod-target.
3. **enum_variant_list**: antingen stöd fristående parsing av listinnehåll
   eller neka redigering av den nodtypen med tydligt fel ("redigera föräldranoden").

### Positivt (värt att bevara)
- `edit_node` på hela funktioner (80+ rader) och `batch` med atomära
  multi-op-transaktioner: felfritt, med korrekta diff-preview.
- `undo` återställde den korrumperande inserten exakt.
- Syntaxgaten fångade det farliga fallet (punkt 1) FÖRE skrivning — noll
  bytes skrevs till fel.

### 4. (samma dag, senare omgång) `batch`/`edit_node` lämnade `},,` vid JS-nodgräns — gaten släppte igenom
- **Anrop**: `batch` med `edit_node`-op på `_turnAsText`-metoden (app.js)
- **Faktiskt**: apply rapporterade success, men filen fick `},,` vid nodens
  slutgräns (diff-previewens `+},,+` var alltså ÄKTA, inte renderingsartefakt)
  → JS-syntaxfel i en asset som aldrig kompileras av cargo (skulle ha brutit
  hela UI:t tyst i produktion).
- **Upptäckt**: bara via `node --check` efteråt — INTE av GTW:s syntaxgate.
- **Omväg**: en-rads `edit`-fix + `node --check` som explicit gate för JS-assets.
- **Triage-kandidat**: **(b) bugg** i nod-reassembly (trailing-comma-duplicering
  vid boundary). Förslag: kör syntaxvalidering på DEN SAMMANSTÄLLDA filen efter
  apply, inte bara på nodinnehållet fristående. Samma dag igen: `semantic_insert`
  placerade en top-nivå-`const` INUTI ett komponentobjekt (confidence 0.63) —
  placementsproblemet från punkt 2, reproduced.

---

## 2026-11-23 (II) — `claim_scan`/`island_scan` över MCP tappar hela fyndlistan: summary-sträng utan ankaren, "(N shown)" visar inget

**Kontext:** OpenCode 2.x Code Mode (`tools.gnawtreewriter.*` via `execute`),
GTW 0.26.1, doctor 29/29 grön, store färsk (`index_stale: false`). Syfte:
M14-prov av de två T4-skannarna — både defaultyta (icke-tom ✓) och **fångst
på känd dålig indata**. Probe skapad i `target/claim_scan_probe.rs`
(gitignore:ad) med fem planterade doc-lögner + två kontrollsymbols som finns
i storen (`get_parser`, `find_project_root`):

```rust
/// Calls [`definitely_missing_fn_xyz`] and [`also_missing_abc`] to do the work.
/// Supported modes (fast, slow, medium, extreme) are documented elsewhere.
/// See [`crate::core::zzz_missing_mod::zzz_missing_fn`] for details.
/// Control symbols that DO exist in the store: [`get_parser`] and [`find_project_root`].
pub fn probe_placeholder() {}
```

**Fångsten är FRISK — det är transporten som tappar payloaden.** Båda ytor
jämförda per verktyg (M6):

| Anrop | Parametrar (exakt) | Förväntat | Faktiskt |
|---|---|---|---|
| `claim_scan` (MCP) | `{ files: ["target/claim_scan_probe.rs"] }` | strukturerade fynd med file:line + severity, enligt verktygets EGEN beskrivning ("anchored to file:line with severity") | endast sträng: `claim_scan: 1 source(s), 9 claims, 2 verified, 7 lie-CANDIDATES (7 shown) - candidates, not verdicts; grep to disambiguate` — inga ankaren, ingen lista; "(7 shown)" men inget visas |
| `gnawtreewriter claim-scan --json --files target/claim_scan_probe.rs` (CLI) | samma fil | — | **full detalj**: `findings[]` med `identifier`/`file`/`line`/`severity` (HIGH på `crate::core::zzz_missing_mod::zzz_missing_fn` ✓, MEDIUM på övriga)/`claim_kind`/`why`; kontrollsymbolerna = 2 verified, ej flaggade ✓ |
| `island_scan` (MCP) | `{ prefix: "src/" }` | rankade kandidater med nod-ankare | endast sträng: `island_scan: 564 pub surface(s) in scope, 316 have external references, 248 island-CANDIDATES (25 shown) - worst: AnchorDetector (4 method(s), src/core/anchor.rs) - candidates, not verdicts` — 248 kandidater, 25 "shown", **noll visade** |
| `gnawtreewriter island-scan --json --prefix src/` (CLI) | samma prefix | — | **full detalj**: `findings[]` med `name`/`kind`/`file`/`line`/`signature`/`node_path`/`method_surface`/`severity`/`why` (AnchorDetector, src/core/anchor.rs:40, HIGH, node_path "13", ...) |

**Diagnos:** Letaren (store-join:en) gör rätt jobb — alla fem planterade
lögner fångas, kontrollerna verifieras, severity-skalningen (HIGH =
kvalificerad väg) stämmer. Felet är MCP-serialiseringen: `claim_scan` och
`island_scan` returnerar summeringssträngen där CLI:n har strukturerad JSON,
och MCP-signaturerna har **ingen** parameter (`json`/`detail`) som kan begära
detaljen tillbaka. Kontrast: `code_index` över SAMMA transport returnerar
fullt strukturerade svar — så kanalen klarar payloads. För en agent på
MCP-vägen (primärvägen i OpenCode Code Mode) är verktyget därmed oanvändbart
för sitt angivna syfte: antalet kandidater utan ankaren kan inte åtgärdas,
och "(N shown)" är en falsk rapport om att innehåll visas. Resultatet blir en
odokumenterad CLI-omväg per anrop.

**Omväg som användes:** CLI:n `--json` (fungerar, verifierad ovan).

**Bedömning (vid triage):**
- [ ] Använt fel?
- [x] Bugg? — MCP-serialisering returnerar summary-strängen där
      strukturerad payload existerar (bevisat av CLI `--json` på identisk
      körning); "(N shown)" rapporterar visat innehåll som inte skickas.
- [ ] Saknad funktion? — alternativ triage: MCP-signatur saknar
      `json`/`detail`-parameter (delbugg; antingen strukturerat default-svar
      som `code_index`, eller explcit param).
- [ ] Sub-funktion saknas / svår att nå / inte hittad vid behov / under förmåga?

**Önskade fixar:** (1) `claim_scan`/`island_scan` över MCP: returnera samma
strukturerade payload som CLI `--json` (fyndlista med ankaren), eller lägg
`json: boolean`-parameter; (2) korrigera "(N shown)"-formuleringen till
"(N found; details via CLI --json)" så länge som MCP-svaret saknar listan —
en summary som påstår sig visa innehåll är samma ärlighetsklass som en tyst
tomvy (K1).

**Positivt (värt att bevara):** M14-provet i sig är en grön bekännelse för
letarna: defaultytor icke-tomma (639 claims/111 källor; 564 pub-ytor), fångst
på känd dålig indata bevisad (5/5 planterade lögner, 0 falska på
kontrollerna), och probe-filen i `target/` höll trädet rent — M14 går att
prova utan git-spill.

**FIXAD (samma dag, commit `a68e7c0`):** båda success-grenarna kuverteras nu
via `envelope_code_index` — `content[0].text` är JSON med hela reportet
(`summary`-fältet bär den mänskliga raden; "(N shown)"-formuleringen är därmed
sann igen, med ankaren i `findings[]`). Verifierat över RIKTIG stdio-MCP
(JSON-RPC-pipe mot den nya binären, lektion 15 — ingen daemonstart): alla 7
planterade lögner flaggade med fil/rad/allvarlighet/orsak, kontrollerna rena,
HIGH på kvalificerad väg, samtliga 25 visade island-kandidater bär
`file+line+severity+why+node_path`. CLI `--json` orörd. Regressionstester:
`scan_envelope_tests` (2) i `src/mcp/mod.rs`; full svit 521/521 grön.
Git-hook-notis vid commit ("installerad binär äldre än källan") är förväntad —
`commit-build.sh` uppdaterar installationen.

## 2026-11-28 — `move_node`: skadebegränsning fungerar, operationen gör det inte (Motor2)

**Klass: (b) bugg — kvarstående efter halvflytt-fixen. Full rapport:
`GTW_RAPPORT_2026-11-28-move-node-och-position.md` (samma katalog).**

Uppföljning av 2026-11-27-rapporten (markdown-sections). Distinktionen som är
poängen: **vakten fungerar, men operationen den vaktar är trasig.**

### Vilken binär användes — två installationer beter sig olika

| Roll | Sökväg | Byggd | dup-vakt | slot-vakt |
|---|---|---|---|---|
| MCP (min session) | `~/.cargo/bin/gnawtreewriter` | 2026-11-27 20:10 | **FINNS** | SAKNAS |
| CLI (min probe) | `~/.cargo/libexec/gnawtreewriter` | 2026-11-27 05:36 | SAKNAS | SAKNAS |

MCP-daemonen (pid 365654) kör dessutom en **raderad** binär
(`/proc/365654/exe → (deleted)`) — en tredje artefakt. Det gjorde att samma
anrop kunde se ut att ha olika semantik beroende på väg. Ingen begäran om
binärbyte (samordnas) — rapporterat som upptäckbarhetsbrist: agenten kan inte
avgöra vilken GTW den talar med.

### `move_node` — mätt 2026-11-28 mot Motor2/docs/UPPSLAG.md

| Aspekt | Resultat |
|---|---|
| **Skadebegränsning** | ✅ `the file appears DUPLICATED` FÖRE skrivning; `git status` tomt, 1206 rader oförändrat, 19 sektioner oförändrat. Halvflytt-fixen (`34f470b`) håller |
| **Operationen** | ❌ kunde INTE flytta en sektion inom samma fil. Vakten säger "wrote 79 bytes more than expected (node is 79 bytes)" = exakt nodens storlek läggs till |
| **Funktion** | ❌ `move_section`/`reorder_node` finns fortfarande inte (0 träffar i mcp/mod.rs, core/mod.rs) |

**Hypotes (ej verifierad i källan):** samma rot som i går —
`handle_move_node` infogar nodens innehåll utan att ta bort originalet. Vakten
mäter rätt sak; operationen bakom den gör fel sak.

**Target-semantik:** `target_path` måste vara en *container*. Mot ett syskon
ger den `Could not resolve parent path … must exist as a parent`. Rimligt för
"flytta in i", men omöjliggör "flytta *efter*".

### SVARET på min fråga från 2026-11-27 — jag läste det aldrig

Jag frågade om `insert_node`-positionen var en bugg. **Svaret kom i
`357ed5c` (20:37) och jag missade det.** Schemat sade före
`"Child index to insert at (default 1)"` och efter en fullständig
positionstabell. **Svaret: avsedd semantik, inte en bugg.** `position=2` =
"efter sista UI-property"; för en Markdown-section är rubriken den enda
propertyn ⇒ "direkt efter rubriken". Verifierat på 20:10-binären:

| Anrop | Resultat |
|---|---|
| `position=2` på `## 53` | innehåll direkt efter rubriken (före brödtexten) = min bugg |
| `position=1` på `## 53` | innehåll sist i §53 (append) = det jag ville |
| `position=3` på `## 53` | innehåll före child 0 (före rubriken) |

Klass: (a) användningsfel — men orsakat av ett **missvisande schema**, vilket
är en brist i verktygets gränssnitt. Rättat i `357ed5c`.

### `undo` — kvarstår

Nekade i går (stale binary) och hänvisade till manuell återställning. Klass (c):
`undo --restore-content-only` (skriver filen, rör journalen) vore den
mekaniska räddningsvägen. Ej verifierat om det byggts sedan i går.

### Ett fynd som inte är GTW:s fel — men som `0ab57be` förhindrar

Motor2 förlorade en `#[tokio::test]`-attribut i `model_runtime.rs` — exakt
`0ab57be`-klassen (`read_node` → `edit` → attributet borta, ogiltigt men
kompilerbart). Bevisat att det inte var mina inserts (attributet finns i
`650ed6aa`, saknades i `HEAD` före mina ändringar). `attached_attributes`
är rätt fix; återställt med `edit_node`, varningen borta.
**Överväg:** visa i `edit_node`-svaret när en skrivning *skulle* ta bort ett
attribut.

### Fynd i det egna verktygsanropet (samma dag)

`quick_insert` med `after: "^$"` och `unique: false` infogade **459 gånger**
(en gång per tom rad). Anropet var mitt fel — men `quick_replace` HAR
`expected_matches` (som jag borde använt), medan `quick_insert` saknar
motsvarigheten. Ett flerradsblock mot ett brett mönster borde kräva
`unique: true` eller ett explicit antal. Klass (d): verktyget lever under vad
det borde när mönstret är uppenbart brett.

## 2026-11-29 — quick_insert: tom alternativgren matchade VARJE rad — 15 774 inserts på en fil, 1,0→39,5 MB (Motor2). VAKT FIXAD (följd till 11-28-posten)

**Kontext:** Motor2-sessionen (agent, GLM-5.3-flash) skulle lägga ett entry i
Motor2:s `docs/VERIFIERING.md` (markdown-prosa, 15 774 rader, 1,0 MB) via MCP
`quick_insert`. Ankaret var en literal tabellrad med råa pipes:
`Test-binär | \`dd8bd6e1\` (= HEAD) |`. Inget schema-läst innan anropet; ingen
`unique:true`. Anropet "hängde" från agentens sikt och avbröts — men
MCP-daemonen körde klart: filen växte till 39,5 MB (836 022 rader) i arbetsytan.
`gtw undo` återställde byte-exakt mot HEAD (1 038 294 byte, tomt git diff) —
noll förlust.

| # | Anrop | Parametrar | Resultat |
|---|---|---|---|
| 1 | quick_insert | file=docs/VERIFIERING.md, after=`Test-binär \| \`dd8bd6e1\` (= HEAD) \|`, content=53-raders block, unique=false | "hang" ur agentsyn; arbetsytan +833 477 rader, −13 229; 15 774 kopior av blocket |
| 2 | undo | — | "Reverted … (15774 occurrence(s))" — byte-exakt återställning |

**Rotorsak (belagd i källan):** `apply_line_insert` matchar ankaret som REGEX
mot varje rad (src/core/text_edit.rs, "every LINE matching `anchor_regex`").
Den avslutande råa `|` regex-parsas som en TOM alternativgren → mönstret
matchar tomma strängen → varje rad träffas. Den befintliga vakten nekar bara
EXPLICIT tomma mönster (`anchor_regex.is_empty()`), inte det implicita
motsvarigheten. Schemat varnar ("escape metacharacters", `unique:true`
"so a bulk insert cannot silently land in the wrong place") — men vakten
saknades, och detta är samma klass som 11-28-posten ovan (`^$` → 459 inserts,
då klassad (d)). Nu är roten stängd, inte bara noterad.

**Förväntat:** ett ankare som matchar (nästan) varje rad ska NEKAS före skrivning,
med felmeddelande som namnger mekanismen och vägen ut.

**Faktiskt:** 15 774 insättningar genomfördes i en enda operation utan grind
(reparerat 2026-11-29: `apply_line_insert` nekar nu `re.is_match("")`-mönster;
regressionstester i `tests/quick_insert_universal_anchor.rs` 3/3 — refusering +
att escapeat ankare fortfarande infogar exakt en gång + explicit-tom-klassen;
negativ kontroll: utan vakten faller testet. lib text_edit 6/6,
relational_placement 4/4, mcp_parity 5/5 gröna).

**Omväg som användes:** GTW:s egen `undo` (byte-exakt); sedan edit-verktyget för
prosan (den sanktionerade vägen per GTW_INSTRUCTIONS-tabellen — prosa behöver
inte AST-verktyget).

**Bedömning:** (b) bugg — vakten för implicit universell matchning saknades
(klass (d) från 11-28 uppgraderad till bugg med teeth, nu FIXAD). Delvis också
(a) använt fel: anroparen läste inte schemats regex-varning och valde
quick_insert för prosa där edit räcker — båda delarna rättade: vakt i koden +
GTW_INSTRUCTIONS-tabellen skiljer nu quick_replace (literal) från quick_insert
(regex per rad, escape + unique:true).

## 2026-12-02 — Markdown osynlig för hela index-/sökkedjan (capability-registret, nu FIXAT)

**Kontext:** undersökte varför agenter (Inkling 2 Mini + molnmodeller) undviker
GTW på .md med quick_replace+grep (rapport:
`docs/RAPPORT-MARKDOWN-UPPTAGNING-2026-12-01.md`). Editorn hanterade Markdown
(bevisat: skeleton 200 noder på CHANGELOG.md, search_nodes 21 träffar, locate
by name) men sök-/index-/nudge-ytorna ljög om det.

| # | Anrop | Parametrar | Resultat |
|---|---|---|---|
| 1 | code_index | mode=query, kind=items, path_prefix="docs" | `files: [], count: 0, completeness: "complete", index_stale: false` — medan docs/ är full av .md |
| 2 | (källa) code_index.rs Default | kommentar: "Only extensions that have a REAL parser (src/parser/mod.rs)" | listan saknade md/markdown trots att markdown.rs registrerar md+markdown (mod.rs:491) — kommentar och parser-register gick isär |
| 3 | (källa) project_indexer.rs collect_pending | villkor "definition\|item" | .md-fil gav noll embed-chunkar — läst men tyst osynlig för sense |
| 4 | (källa) gtw-nudge.js AST_EXT | regex utan .md | ingen nudge vid edit av README — tystnaden lästes som "GTW är för kod" |

**Bedömning:**
- [ ] Använt fel?
- [x] Bugg? (duplicerade extensionlistor + kod-only extraktion = indexkedjan i
  strid med parser-registret; två oberoende observationer: live 0-träff +
  källkonflikt)
- [ ] Saknad funktion?
- [ ] Under förmåga?

**FIXAT 2026-12-02:** `src/parser/caps.rs` (en källa per kapabilitet, driftvakt
mot parser-registret), md i code_index (sektioner = namngivna items), md i
vektorindex (satellit + zoom), `excluded_files_by_extension` i query_status
(ärlig täckning — M14-klassen "friskt utseende vid 0 träffar" stängd),
`read_nothing` i IndexReport, locate namnförslag, quick_replace `navigation`,
guide/beskrivningar/SKILL/AGENTS/nudge i samstämmighet. Tester: lib 523 gröna
(nya: markdown_sections_are_extracted, item_category_section, suggest_names,
first_changed_line, caps-driftvakter), hel svit 692 gröna, clippy `-D warnings`
ren, no-default-features grön, pack-skill --check OK.


## 2026-12-05 — batch-specen måste ligga i FIL; katalog-texten säger det inte — 2 omvägar innan rätt anropsform hittades

**Kontext:** GTW via OpenCode Code Mode (MCP), GnawRelay-repot, audit-korrektion
F-11 i tests/audits.rs. Situationen: två textbyten i samma fil där
MELLANLÄGETET är syntaktiskt ogiltigt (stänga en funktion + trimma filslut) —
exakt batchens atomaritetsfall. quick_replace nekade båda enskilda stegen
(syntaxgrinden bedömer hela filen efter varje edit — korrekt, men
mellanläget är ogiltigt).

| Anrop | Parametrar (exakt) | Förväntat | Faktiskt |
|---|---|---|---|
| batch | {description, operations:[{type:"replace_text", file_path, old_string, new_string}, …]} (INLINE) | atomär applicering | Invalid arguments: "- file: Missing key" — kryptiskt; inget pekar på att specen ska vara en FIL |
| quick_replace (steg 1) | stäng disputed-fn före testet | ok | korrekt NEKAD: "invalid syntax" — grinden fungerar men enskilda steg kan inte lösa fallet |
| quick_replace (steg 2) | trimma filslut | ok | korrekt NEKAD — intermediate är ogiltigt |
| batch | {file: spec.json}, operationer med file_path | applicering | "Failed to parse batch JSON … see BATCH_USAGE.md" (hjälpsam!) |
| batch (KORREKT) | spec-fil med {description, operations:[{type:"replace_text", file, old_string, new_string}]} | atomär applicering | FUNKAR: preview visar kombinerad diff mot SLUTLÄGET; apply ok; ogiltigt slutläge → "Batch failed and was rolled back: Validation failed … Syntax error" (atomitet bevisad) |

**Omväg som användes:** OpenCodes inbyggda edit-verktyg (två oberoende editer —
acceptabelt eftersom mellanläget bara existerade ögonblickligen, men det är
exakt den rutan batchen är tänkt att stänga; harnessens shadow-checkpoint
fångade säkerheten).

**Bedömning (vid triage):**
- [x] Använt fel — delvis: filkravet står i signaturen ("Path to the batch JSON
  spec") men Code Mode-katalogens beskrivning nämner vare sig filkrav eller
  spec-format; nyckeln heter file (sökväg) i anropet och file i specens
  operationer — samma ord, två betydelser i samma anropsfamilj.
- [x] Saknad funktion/dok-brist: (a) felmeddelande 1 ("- file: Missing key")
  saknar pekaren till BATCH_USAGE.md som felmeddelande 2 har — kopiera den
  ledningen; (b) BATCH_USAGE.md listar INTE replace_text bland
  operationstyperna (endast edit/insert/delete/insert_text), medan den körande
  MCP-binären ACCEPTERAR replace_text i specen (bevisat med preview + apply) —
  doc-drift mellan BATCH_USAGE.md och binären.

**Varför det spelar roll:** batchens atomaritet är exakt det svar agenter behöver
när syntaxgrinden nekar enskilda steg — men den är oanvändbar om man inte
hittar spec-formatet. Två omvägar kostade tid och en tillfällig fallback till
o-AST-validerad redigering (inbyggd edit) — samma mönster GTW_INSTRUCTIONS
varnar för ("tysta fallbacks"). Snabb fix: kopiera BATCH_USAGE-länkningen till
"- file: Missing key"-felet, nämn filkravet i katalogbeskrivningen, och synka
BATCH_USAGE.md med binärens operations-typer.

**Triage (2026-12-05, auditvågen — docs/AGENT_TOOL_AUDIT_2026-12-05.md R5):**
del (a) är inte genomförbar i GTW: "- file: Missing key" är HOST-genererat
(OpenCode Code Mode:s schemavalidering av `batch` avvisar anropet innan GTW:s
kod körs — strängen finns inte i GTW:s källa, grep-verifierat). GTW kan inte
lägga till en pekare i ett meddelande det inte själv skriver. Det som är
genomförbart gjordes i samma våg: (1) katalogbeskrivningen för `batch` säger
nu uttryckligen att `file` är en sökväg till en spec-fil (ingen inline-form),
(2) BATCH_USAGE.md har fått replace_text-sektion + uppdaterad
operationstyp-lista + en not om namnförvirringen kring `file` (sökväg i
anropet vs MÅLFIL i specens operationer — samma ord, två roller), (3) MCP-felvägens
befintliga pekare till BATCH_USAGE.md (`mod.rs` batch parse-fel) var redan
korrekt — bekräftad, inte ändrad.

## 2026-12-06 — insert_node: ny toppnivå-node nästas in i en befintlig funktions kropp (GnawAssistant)

**Situation:** `src/trail.rs` skapades med `scaffold` (fräsch fil),
därefter `insert_node {parent_path: "0", position: 2}` för att infoga
funktioner som toppnivå-noder. Svaret sa "Content inserted. Diff: 197
lines" — men skeletonen efteråt visade att ett senare insert
(`position: 10`) hade `#[cfg(test)] mod tests`-innehållet hamnat
INUTI `trail_path()`-funktionens kropp, med rester av funktionens
gamla kodtext kvar efter modulen. Filen parsades formellt friskt
(syntaxgrinden godkände), men strukturen var fel: testmodulen
nästlade i en annans funktions kodled.

**Konsekvens:** två manuella steg krävdes för att laga strukturen.
Det emellanliggande tillståndet var otillåtet för syntaxgrinden
(trasig Rust emellan), så edit-verktyget blev undantaget — loggat
här i stället för tyst.

**Mönstret:** `position` verkar vara ett barn-index RELATIVT
`parent_path` — men infogningen hamnade under en befintlig nod i
trädet trots `parent_path: "0"` (filroten). Ingen av
katalogbeskrivningens exempel täcker "infoga en helt ny
toppnivå-deklaration efter de sista befintliga". Felmeddelandet
saknades — svaret sa "Content inserted" utan varning om
nästlingsbeteendet.

**Omväg (vald):** för ny-fil-bygande: scaffolda hela filen med allt
innehåll (parse-validerat), eller använd `edit_node` på befintliga
noder + `quick_replace` för inkapsling. `insert_node` bör
reserveras för verkligt strukturella lyft (metoder in i en
befintlig klass), inte för ny-fil-bygande.

**Status:** ottriage-rad för GTW-ägaren. Känd kringgående lösning
finns; riskklass: tyst felstruktur vid tillfredsställande svar.

**Triage (2026-12-06, uppföljningsvågen):** kodläsning kan INTE bekräfta
buggen från kontraktet ensamt. `insert_node` nekar positioner förbi
räckvidd FÖRE någon skrivning sedan 2026-11-27 (`E_POSITION_UNREACHABLE`,
mod.rs: `position >= 3 && position > child_slots + 2` → namngiven error,
inget skrivs), och en position INOM räckvidd är per kontraktet alltid en
toppnivå-insättning (N ≥ 3 = före child N-3) — den kan inte hamna inuti en
funktionskropp. Två förklaringar kvarstår: (a) `child_slots ≥ 8` gjorde
position 10 legal toppnivå och nästlingen uppstod i ett senare steg i
sekvensen (posten nämner två manuella lagningar och att ett edit-verktyg
tillfälligt nekade emellanläget), eller (b) en okänd grotta som kräver
originalfilen/sekvensen för att bevisas. `src/trail.rs` finns inte längre
(aldrig committerad — git-historik tom), så fyndet kan inte reproduceras
från artefakten. **Status: kvar som ANVÄNT-FEL?-misstänkt** (M6: en
observation, ingen repro); kringgåendet är dokumenterat och giltigt.
Om (b) någonsin bevisas: svarets "Content inserted" ska då även namnge
resolvad position — det är den avgränsade fixen.

## 2026-12-07 — insert_node/after_node landade på fel position i AGENTS.md (Motor2-omorganiseringen)

**Kontext:** Motor2:s AGENTS-omorganisering (plan-agents-reorganisering.md);
`insert_node {after_node: "0.34"}` efter `locate` som rapporterat "node 0.34
[section] 32. Installabilitet" — innehållet (nya §33) landade INTE efter
§32:s sektion utan INUTI nästa sektion (efter §34:s rubrik). Samma mönster i
andra anropet: `after_node` från en `locate` vars retur var en sträng-okoordinerad
text ("resolved by name: node 0.63 ...") — fallback-path 0.63 gav fotnot inuti
§61 i stället för dokumentslutet. Åtgärdat i Motor2 via textankare (edit-verktyget).

| # | Anrop | Parametrar | Resultat |
|---|---|---|---|
| 1 | insert_node | {after_node: "0.34", content: §33} | §33 landade inuti §34:s sektion (efter dess rubrik), inte efter §32 |
| 2 | insert_node | {after_node: "0.63", content: footer} | fotnoten landade inuti §61, inte dokumentslutet |

**Förväntat:** `after_node: <section-path>` = infoga EFTER den sektionens
SLUT (innan nästa syskons rubrik). **Faktiskt:** innehållet landade efter
sektionens RUBRIK (dvs. inuti sektionen) — eller på helt annan position när
after_node var hämtad ur en sträng-retur från locate. **Omväg:** textankare
(edit-verktyget) med exakt omgivning — fungerade första försöket. **Bedömning:**
(b) bugg ELLER (a) använt fel — `after_node`-semantiken är otydlig: returen
från `locate` är en prosasträng utan maskinläsbart path-fält, och efter_node
tolkades olikt förväntan i båda fallen. Bevis: diff-utdrag ovan (grep
"## 33. Deployad" i AGENTS.md-historiken 2026-12-07, pre-fix-läge).

**Utfall (2026-12-20):** LAGAD i commit 65fdab9. Rotorsak: `insert_after_node_at_path`
använde `end_line` rått — för noder vars content slutar i newline (markdown-
sektioner bär blankradens newline) pekar den en rad FÖRBI synligt innehåll, så
insättningen landade efter nästa rubrik. Samma newline-korrigering som
`delete_node_at_path` har (`content.ends_with(\n)`) tillämpas nu. Reproducerat i
`tests/markdown_insert_sibling.rs::insert_after_markdown_section_lands_between_sections`
(rött före fixen, grönt efter). Fall 2 (after_node ur locate-sträng-retur) är
samma familj men ej åter-mätt här.

## 2026-12-11 — Motor2-session (A3/organ-routing-paketet): quick_insert/quick_replace-ankare missade på whitespace

- **Verktyg:** gnawtreewriter quick_insert + quick_replace (Code Mode).
- **Symptom:** två av sju anrop: "search text not found — 0 occurrence(s)"
  trots att ankartexten fanns (verifierad via grep/sed omedelbart före).
  Ankare: manager.rs test-avslut `assert!(Arc::ptr_eq(&unchanged_global, &global));\n    }`
  och sessions.rs test-modul-avslut. Fyra andra anrop mot SAMMA filer med
  längre ankare träffade korrekt.
- **Arbetsväg (1 omväg per §35.2):** built-in edit-verktyg med exakt text ur
  sed-utläsning — båda redigeringarna landade, AST-validering via
  cargo check + full testsvit grön.
- **Mönster:** korta avslutsankare (`}\n    }`) verkar whitespace-normaliseras
  olikt filens faktiska innehåll (trolig trailing-whitespace/blankline-skillnad
  mellan min läsning och GTW:s matchning). Längre unika ankare (5+ rader med
  innehåll) träffade felfritt i samma pass.

## 2026-12-12 — quick_replace-sammanfattningen ljuger om lines_removed/lines_added på flerradiga markdown-byten (kandidatbugg)

**Kontext:** GTW 0.26.1 (källkod e4ec025), quick_replace via Code Mode, tre
docs-byten i samma pass (AGENTS.md ×2, CHANGELOG.md ×1). DIFFEN var alltid
korrekt (visad rad för rad i preview, bekräftad mot git efteråt) — det är
summeringsräknarna i svaret som avviker, trots SPAN_CONTRACT §4.3 ("svaret ska
säga hur mycket försvann").

| Anrop | Påstått | Verklighet (git diff --stat) |
|---|---|---|
| AGENTS.md steg 3–5-bytet | "0 line(s) removed, 11 added, +661 byte(s)" | hunk ± båda sidor (netto +5 rader för hela AGENTS-ändringen: 50+/45− över två byten) |
| AGENTS.md parser-exemplet | "19 line(s) removed, 0 added, −157 byte(s)" | 19− MEN 12+ (tilläggssidan nollställd) |
| CHANGELOG.md ny sektion | "0 line(s) removed, 13 added, +801 byte(s)" | 13+ MEN 2− (gamla rubrikrader byttes bort) |

**Mönster:** på flerradiga icke-parallella byten räknas endast ENA sidan (ren
tillägg → removed=0 även när rader byttes ut; ren utbyte → added=0). Misstänkt
ters-skillnad: räknarna jämför troligen ankare↔ersättning (radantal 21→26 bör
ge +5, inte +11) eller rad-diff utan parning.

**Bedömning:**
- [ ] Använt fel?
- [x] Bugg (rapporteringsvägen, INTE skrivningen — diffen och filslutläget är
      rätt; skadans klass i fynd #14-riktning: svaret som ljuger om storlek)
- [ ] Saknad funktion
- [ ] Under förmåga

**Åtgärdsförslag:** räkna lines_removed/lines_added ur rad-diffen av
before/after (LCS eller trivial -/+-räknare ur render_replacement_diff), inte
ur ankare↔ersättning-heuristiken.

**Utfall:** LAGAD samma session — commit 3355398. lines_removed/lines_added
räknar nu ChangeTag::Delete/Insert ur SAMMA similar::TextDiff som previewen
renderar (svaret och previewn kan inte längre säga olika saker); lines_delta
(netto) och bytes_changed_delta (filstorlek) behöll semantiken. Nytt M14-test:
19-bort/12-till-swap ska rapportera 19/12 OCH matcha previewns -/+.
span_contract:s ren-borttagningsklausul (added == 0) oförändrad och grön.
Facit: 700 gröna / 0 fallde, clippy -D warnings ren, fmt --check ren.
(Läxdel av passet: ankaret till själva fixen missade först på filens literal
[`...`]-escaping i doc-kommentaren — samma whitespace/byte-trohet som posten
ovan; cat -A visade det.)

## 2026-12-15 — code-index: `--fix` skriver inte (2 obs) + artefakten är eg-referentiell

**Kontext:** docs/TOOL_CHOICE_STUDY.md skapades i GTW-repot (commit 54fd87a);
`code-index . --check` blev röd som väntat, och reparationen avslöjade två
fynd i samma verktygsyta. gnawtreewriter 0.26.1, CLI-vägen.

| Anrop | Parametrar (exakt) | Förväntat | Faktiskt |
|---|---|---|---|
| `code-index . --fix` | cwd = repo-root, obs 1 + obs 2 (omkörning per M6) | skriver om artefakten (check-hintens egen text: "`--fix` skriver om artefakten") | exit 0 BÅDA gångerna, render på stdout (306 261 byte), **mtime på code-index.md oförändrad** — inget skrevs |
| `code-index . -o code-index.md` efter trädändring | 1 körning | committad artefakt == färsk render vid nästa `--check` | röd: render beskriver artefakten som `code-index.md (6987 rader)` medan den skriver 7007 rader — **eg-referens**: artefakten indexerar sin egen radlängd, varje `-o`-skrivning landar ETT STEG bakom fixpunkten (sekvens 6987→7007→stabil `997ad063` först efter 3 render; bevis: stamped == stdout-render samma hash) |

**Omväg som användes:** tre `-o`-render i rad till hash-stabilitet, commit av
fixpunkts-versionen, därefter `--check` → exit 0 (`✓ code-index aktuell`).
Iakttagelse av skillnaden via `git diff code-index.md` (eg-raden), inte gissning.

**Bedömning (vid triage):**
- [ ] Använt fel?
- [x] Bugg — `--fix` muterar inte disken trots exit 0 och hinttextens löfte
      (tyst framgång-klass, fynd #14-riktning: två oberoende observationer)
- [x] Bugg — eg-referentiell radlängd gör committad artefakt en-steg-stale
      efter varje trädändring; `-o` bör antingen exkludera artefakten ur
      storleks-redovisningen eller iterera till fixpunkt internt
- [ ] Saknad funktion / under förmåga

**Åtgärdsförslag:** (1) låt `--fix` skriva filen (eller neka med tydligt
"stdout-only"-meddelande); (2) normalisera artefaktsjälv-referensen i rendern
(exkludera `code-index.md` ur träd-/storleks-sektionen, som redan görs med
body-hash i stället för rev per lärdom 17).

**Utfall:** LAGAD samma session — commit 2e69b8b. (1) `--fix` utan `--check`
kör nu kontrollen och skriver om (beteendet = hintens löfte; en fil som inte
är en artefakt nekas fortfarande — säkerheten kvar). (2) artefakten exkluderas
ur sitt eget index: `exclude_paths` på `CodeIndexOptions` + kanonisk
`<root>/code-index.md` alltid utesluten, samma regel i direkt- och
DB-render (ytorna kan inte drifta), exclusioner i `generation_key`. M14:
`consecutive_renders_are_byte_identical` + `artifact_is_absent_from_its_own_render`
(`tests/code_index_check.rs`) och `fix_flag_alone_rewrites_the_artifact`
(`tests/cli_behaviour.rs`) låser båda incidentklasserna. Riktade sviter 36/36
gröna, clippy -D warnings ren. Efter installerad binär: live-repo-provet är
EN render → `--check` grön direkt (ingen fixpunktsdans).





## 2026-12-20 — insert_node i markdown-lista: egen toppnivå-punkt nästas som subpunkt (tyst fel struktur)

**Kontext:** gnawdriver `docs/instructions/gnawdriver-scope.md` — en ny punkt
skulle läggas SIST i filens fyrapunkters lista. insert_node rapporterade
"inserted as a sibling AFTER 0.2.3 [list_item]" men render:en gav
`  - Webben…` (två mellanslev — subpunkt under 0.2.3), vilket ÄNDRADE
betydelsen: punkten blev ett barn till gnawdriver-drive-punkten.
list_nodes före/efter: identisk struktur (12 noder) — insättningen syns
inte som egen nod. gnawtreewriter via OpenCode Code Mode MCP.

| Anrop | Parametrar (exakt) | Förväntat | Faktiskt |
|---|---|---|---|
| `insert_node` | after_node "0.2.3", content "- Webben …" (7 rader, första raden kolumn 0), include_diff false | ny list_item på TOPPNIVÅ efter 0.2.3 | "sibling AFTER 0.2.3" men raden renderades `  - Webben` (indenterad subpunkt); AST-räkningen oförändrad (12 noder före = 12 efter — absorption i 0.2.3) |
| `quick_replace` (omvägen) | old = de 7 indenterade raderna, new = dedenterade, expected_matches 1 | dedenterad toppnivå-punkt | 1 träff, rätt (txn txn_1797782488723579971); verifierad via git diff |

**Omväg som användes:** quick_replace (text-nivå) efter att AST-vägen gav fel
struktur.

**Bedömning (vid triage):**
- [x] Bugg — insert_node {after_node} på markdown-list_item nästar i stället
      för syskon och rapporterar ändå "sibling" (tyst fel struktur = sämre än
      högt fel); list_nodes visar inte den nya noden
- [x] Samma klass som 2026-12-06 ("ny toppnivå-node nästas in") och
      2026-12-07 (fel position i AGENTS.md) — tredje instansen; nu även i
      listor, inte bara sektioner

**Utfall (2026-12-20):** LAGAD i commit 65fdab9. Rotorsak: den delade skrivaren
ärvde indenten från föregående rad — fortsättningsraden i listan har 2
mellanslag. Den relationella vägen skickar nu explicit indent-override
(ankarens startrad-kolumn) via `write_insert_at_line_with_indent`. Reproducerat
i `tests/markdown_insert_sibling.rs::insert_after_last_list_item_stays_top_level`
(rött före fixen, grönt efter; 712/712 gröna).

## 2026-12-24 — gnawdriver-session: quick_insert/edit_node vägrar block-insättning i `json!`-makrovektorer (ToolDef-register)

**Kontext:** gnawdriver-sessionen byggde `search_web`-kapaciteten (0.5.0) och
skulle sätta in ett nytt `ToolDef { … }`-block i `extended_definitions`-vektorn
(`src/tools.rs`, `json!`-makro) samt en ny match-arm i `run_inner`-matchen.

**Anrop och utfall:**

| Verktyg | Anrop | Utfall |
|---|---|---|
| `quick_replace` | multi-line block-byte (gamla sektionen → nya sektionen) | `E_QUICK_REPLACE_ADDITIVE` — netto-tillväxt vägrad (rätt gate, men den blockerar block-insättning) |
| `quick_insert` (typ-batch) | after-anchor med 8-space-indent patterns | ankaret hittades **7×** — `local_only`-listan förekommer 7 ggr i main.rs (flera dispatch-vägar); insertion avbröts |
| `quick_insert` (runs) | before:true på `db_profile`-beskrivningsraden | landade **inuti** db_profile-blocket (opener + name-rad sitter före beskrivningen) → syntaxfel, inget skrivet ✓ |
| `quick_insert` (runs, rättat) | before:true, literal:true på db_profile-**namnraden** | ✓ fungerade — men namnraden är inte alltid ett giltigt ankare |
| `edit_node` | på `let_declaration`-noder under `vec![SiteEntry{…}]`-makron | "REFUSING a replacement 10x larger than the node" — sök-givna pather motsvarade 58-bytes noder medan den faktiska let:en är ~600 bytes; nod-trädet för makro-regioner desynkar mot edit-trädet |
| `edit_node` (funktionsnivå) | på `fn merged_is_case_insensitive_…`-noden | ✓ fungerade — funktionsnod är rätt granularitet |

**Bedömning:** block-insättning i `json!`/`vec!`-makroregioner saknar
pålitliga nod-ankaren (token_tree är rad-flata); funktions-nivå edit_node
med hel-funktionsinnehåll är den fungerande vägen, och `quick_insert
literal:true` på **namnrader** fungerar för run-arms-insatser. Ej bugg —
en strukturell begränsning värd att dokumentera (motsvarande
`GTW_MCP_ISSUE_LOG`-rad föreslås: antingen stöd för block-insättning vid
token_tree-gränser, eller ärligt felmeddelande som hänvisar till
funktionsnivå-edit direct).

*Loggad av gnawdriver-sessionen (0.5.0/search-web-arbetet, 2026-12-24).*
