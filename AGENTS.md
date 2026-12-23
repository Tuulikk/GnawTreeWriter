# Contributing to GnawTreeWriter as an AI Agent

**Guide for AI agents contributing to the GnawTreeWriter project through dogfooding**

Version: 2.7 | Last Updated: 2026-11-21

---

## 🚨 MÅSTEN (bindande — inte råd)

Skrivna för modeller som är **bättre på att bygga än på att kontrollera**, och
som blir mindre observanta ju längre sessionen blir. Varje regel har ett
**kommando** som bevisar den. **Ett påstående utan kommandots utskrift är inte
ett resultat.**

| # | Måste | Beviset |
|---|---|---|
| **M1** | Verifiera varje skrivning innan nästa steg | `git diff --stat` + `cargo check` (eller `validate <fil>`) |
| **M2** | Aldrig `sed -i`, `python`, `dd`, `tee` på projektfiler | — (förbjudet; använd GTW, annars `editor`) |
| **M3** | Aldrig `git checkout`/`git restore` av GTW-edits | `undo`, `undo --files`, `restore-project --preview` |
| **M4** | "Klart" kräver grön helhet | `scripts/commit-build.sh` → **`RESULT ok`** som sista rad (citera den) |
| **M5** | En grind du inte kört är ingen grind | `clippy --all-targets -- -D warnings`, `code-index . --check`, `pack-skill.sh --check` |
| **M6** | Buggrapport kräver **två** observationer | kör om kommandot, läs **hela** svaret, jämför med `--help` |
| **M7** | Nya tal behöver ägare + nämnare | två procent om samma sak = bugg, inte nyans |
| **M8** | Genererad fil får inte citera sin egen skapelse-rev | stämpla innehåll (body-hash), inte `git rev` |
| **M9** | `heal` lagar **balans**, inte **struktur** | bevisa struktur med `cargo check`, inte med `heal` |
| **M10** | Sparad patch är inte giltig patch | `git apply --check` **och** filen parsar efteråt |
| **M11** | Lång session = avtagande observation; minnet är inte en källa | läs om `git status`, `git diff`, senaste testloggen, `uppslag.md` |
| **M12** | Mät ytan innan du rör den | `--help`, `doctor`, repots testsvit (hermetiska fixtures). Prober skrivs som riktiga tester — aldrig som filer eller arbetsytor i temp-ytor (gem. regelkärnan regl 2–3; Motor2 §57.1) |
| **M13** | Repots hela tillstånd är vårt att äga — även okommittat arbete från tidigare sessioner | påträffade ändringar utreds (diff, mtimes, `history`), bevisas sammanhängande (bygg + test) och committas med ärlig härkomst — eller dokumenteras med motivering i `uppslag.md`; "någon annans WIP" är ingen disposition |
| **M14** | Ett verktyg som ingen använder, eller som inte **läser problem**, är inte klart | bevisa båda: en **trigger** (CI-grind, agent-pekare, session-default) OCH att det **fångar klassen det ämnar fånga** (kör det på en känd dålig indata); plus att **default-ytan inte kan vara tom** — 0 träffar som ser friskt ut är ett fel, inte ett resultat |

**Konkreta fel dessa regler finns för** (imitera inte mönstret):
- *"`insert` ignorerar positionen"* — fel: `0` är **första barnet**, inte roten.
  Felet var en enda grep på första `+`-raden i diffen. (M6)
- *"GTW kan inte skapa filer"* — fel: `scaffold` fanns hela tiden. (M6, M12)
- *"13 % vs 10,2 % — grafens resolver är trasig"* — fel: olika nämnare, samma
  graf. (M7)
- *"patchen applicerar, alltså är den giltig"* — fel: hunk 3 landade inuti en rå
  sträng; 161 rader Rust hamnade i en strängliteral. (M10)
- *"`heal` säger att filen är frisk"* — fel: fem funktioner låg nästlade inuti
  `git()` med balanserade klamrar. (M9)
- *"Någon annans WIP — inte min att röra"* — fel: 855 rader okommitterat arbete
  i två vågor klassades som främmande och lämnades ogjorda; det blockerade
  release-byggets dirty-grind och var ouppspårbart om det tvekas bort.
  Disposition (utred → bevisa → committa) är den aktiva agentens ansvar,
  alltid. (M13)
- *"claim_scan är klar — den byggdes, testades, installerades"* — fel: dess
  default-yta (`src/lib.rs`, `src/main.rs`) fanns men hade noll doc-rader →
  **0 källor, 0 fynd, såg friskt ut**; och `--files` tog inte flera värden.
  Klarhetskravet är inte "den finns" utan "den används OCH läser problem":
  grind i CI + bevisad fångst på känd dålig indata + icke-tom default.
  (M14, 2026-11-19)

### Definition of done — skriv ut den punkt för punkt innan du säger klart

1. `cargo fmt` körd; `clippy --all-targets -- -D warnings` ren
2. tester gröna — **ange antalet**
3. beteendet bevisat på **båda** ytorna (CLI **och** MCP), eller skriv varför inte
4. `code-index . --check` grön
5. `git status` rent och pushat
6. `uppslag.md`/`CHANGELOG` säger vad som är ogjort eller provisoriskt

> M1–M13 gäller **även** när du är trött och kontexten är lång — särskilt då.
> Under ~300k tokens tappar modeller observationen först och självförtroendet
> sist: det är där M11 räddar sessionen.

---

## ⚡ Quick Rule for AI Agents: Use GnawTreeWriter to edit this repo

**Default to GnawTreeWriter for code edits. Text-replace tools (`sed`, `replace`, `write_file`) are fallback only.**

This is the GnawTreeWriter repository. The tool is available to you — use it to
edit the codebase, the way it is meant to be used.

### Decision rule
| Situation | Use |
|---|---|
| Editing a function, struct, class, or named code block | **GnawTreeWriter** (AST edit) |
| Inserting a new node at a structural position | **GnawTreeWriter** (insert) |
| Renaming / refactoring within a file | **GnawTreeWriter** |
| Reading a specific block without dumping the file | **GnawTreeWriter** (read_node / skeleton) |
| Multi-file coordinated change | **GnawTreeWriter** (batch) |
| Editing a parsed doc (README, CHANGELOG, other .md — sections are addressable by their heading text) | **GnawTreeWriter** — same tools: `locate` by heading → `edit_node`, `move_node` to reorder |
| Comments-only tweak inside a code file, or throwaway prose | text tools are fine |
| File type not in the supported list | text tools are fine |
| AST edit failed twice with corrected input | fall back to text tools |

### How to reach the tool
- **Before the first code edit:** choose the edit path below now. Building
  `code-index.md` is indexing, not a substitute for editing code with GTW.
- **In OpenCode 2.x (Code Mode — the primary path)**: MCP tools are reachable
  ONLY via the `execute` tool. Discover with
  `search({ namespace: "gnawtreewriter" })`, call with
  `await tools.gnawtreewriter.<tool>({ ...args })` — group discovery,
  reading and preview in one `execute` call, then inspect the preview
  before a separate write call. Content passes as
  native JS strings: no shell-escaping traps on this path. Direct
  `gnawtreewriter_*` tool calls do not exist any more (since 2026-10-15).
  Full recipe + fallbacks: the `gnawtreewriter` skill and
  `~/.config/opencode/instructions/gnawtreewriter.md`.
- **In Crush**: `AGENTS.md` is the entry point that always works (Crush reads it
  as project context). The `gnawtreewriter-crush.skill` package is **generated**
  from `SKILL.md` by `scripts/pack-skill.sh` — never edit it by hand; run
  `scripts/pack-skill.sh --check` to prove it is not stale.
- **In Cline**: MCP tools surface as **native tools** named
  `gnawtreewriter__<tool>` (double underscore — `gnawtreewriter__analyze`,
  `gnawtreewriter__edit_node`, …), and Cline loads this repo's `SKILL.md`
  through its `skills` tool. The calling convention is a **direct tool call**,
  not `execute` + `tools.gnawtreewriter.*`. See the host matrix in `SKILL.md`.
- **In Codex**: use GTW MCP if its tools are present in the current tool
  catalog. If they are absent, use the `gnawtreewriter` CLI for the same
  analyze → preview → edit sequence. Do not spend the task building the code
  index merely because the MCP namespace is absent.
- **In VSCode / Copilot Chat**: MCP tools prefixed `mcp_gnawtreewrite_*`
  (`edit_node`, `semantic_edit`, `insert_node`, `batch`, `preview_edit`, `compress`, `pack`, `curate`, ...).
- **In a terminal / CLI agent**: the `gnawtreewriter` binary
  (`gnawtreewriter edit <file> <path> -`, `gnawtreewriter batch <spec.json>`, ...).

For the first OpenCode code edit, call `execute` with a native JS string and
preview before writing:

```js
const nodes = await tools.gnawtreewriter.search_nodes({ file_path: "src/cli.rs", pattern: "target_name" });
// Choose the exact path from nodes and supply the complete replacement code.
const node_path = "<path from nodes>";
const replacement = "<complete replacement node>";
const before = await tools.gnawtreewriter.read_node({ file_path: "src/cli.rs", node_path });
const preview = await tools.gnawtreewriter.preview_edit({ file_path: "src/cli.rs", node_path, content: replacement });
// Review preview, then call edit_node with the same file_path, node_path and content.
```

If the namespace is missing, use the CLI immediately and record the MCP
availability issue. After any write, re-read the node or inspect `git diff`.

### 🧠 Lektioner från agent-sessioner (läs detta — det är dyr info)

Dessa är icke-uppenbara fakta som orsakat riktiga problem under
sessioner. De gäller oavsett vilket verktyg du använder.

0. **Spann-kontraktet är bindande: `docs/SPAN_CONTRACT.md`.** En nods text är
   dess INNEHÅLL; avslutande blankrader är BOUNDARY till nästa nod. Därför
   exkluderar `read_node`/`show` dem (så `read_node → quick_replace` inte äter
   separatorn) medan `show_node_raw` behåller dem (för återinsättning — trimmat
   block klistrar ihop rubriker). Samma fråga avgör `insert_node`s `position`:
   `len+1` betyder APPEND för Motor2, så de två sista slotsen är oåtkomliga med
   flit. **Läs dokumentet innan du ändrar en gräns** — kontraktet finns för att
   två operationer inte ska vara oense om var en nod slutar.

1. **Verifiera ALLTID GTW-skrivningar efteråt** (grep/omläs noden).
   `quick-replace` har en gång rapporterat "✓ applied" utan att ändra
   ett enda byte (fynd #14 — gardet finns nu i binären, men vanan är
   policy: en opverifierad "framgång" ledde till en hel session felaktigt
   diagnoserade buggar).
2. **`quick-replace` ersätter ALLA förekomster per anrop** — loopa
   ALDRIG ett ersättningssats där den nya texten innehåller den gamla
   (blir exponentiell dubblett-explosion: 336 rader på minuter). Och
   argument som börjar med `-` kräver `--`-avgränsare
   (`quick-replace FIL -- '-sök' 'ersätt'`).
3. **Källkod ≠ installerad binär.** Efter kodändringar är PATH:ens
   `gnawtreewriter` ofta gammal (nytt flagga → "unrecognized subcommand",
   fixar saknas). Bygg om: `scripts/build-gpu.sh` (GPU, podman) eller
   `cargo install --path . --features ai,mcp`. Kontrollera med
   `gnawtreewriter --version` mot `Cargo.toml`. Debug-bin:
   `$CARGO_TARGET_DIR/debug/gnawtreewriter`.
   **Ett kommando räcker: `scripts/commit-build.sh "<msg>"`** — commit → test →
   build → install → frågar om reap, och slutar med `RESULT ok` /
   `RESULT fail:<steg>` (maskinläsbart). **Agentkontrakt:** committa själv och kör
   sedan `scripts/commit-build.sh --skip-commit` (genererade `code-index.md`
   räknas inte som dirty), och kör **aldrig `GTW_REAP=yes` mitt i en session** —
   det dödar din egen MCP-anslutning och klienten återansluter inte själv
   (mätt 2026-11-10).
4. **MCP-daemoner lever kvar** med binären de startade med — de ägs av
   bakgrundstjänsten/klientverktyget, inte av sessionen (se OpenCode
   2.x-sektionen nedan). Symptom: "gamla beteenden trots ny version".
   Kontroll: `readlink /proc/<pid>/exe` → `(deleted)` = stela.
   **Verktyg: `scripts/daemon-hygiene.sh`** listar pid/ålder/cwd/`(deleted)`/RSS;
   `scripts/daemon-hygiene.sh reap --older-than 60 --yes` dödar de stela.
   **Dry-run är default** med flit: den egna klientens daemon ser likadan ut, och
   att döda den kopplar ner sessionens MCP — mätt 2026-11-10, den kom inte
   tillbaka av sig själv ("MCP server is not connected"). Reapa helst mellan
   sessioner. (Åtta daemoner i 95–285 minuter körde samma döda binär den dagen.)
5. **Feature-matrisen:** `default` OCH `mamba` båda har `ai` på (flaggan hette
   `modernbert` före 2026-11-11 — den gatar hela AI-stacken, inte en modell).
   cfg-hål utanför `ai` syns BARA i
   `cargo check --no-default-features --all-targets` (CI kör det;
   kör det lokalt om du rört `#[cfg]`/kommandon). LLM-vägar kräver
   `--features mamba`. Vilka funktioner som kräver modell alls:
   `gnawtreewriter capabilities`.
6. **Integrationstester MÅSTE vara hermetiska.** Aldrig operera på
   repo-root-state (transaktionslogg/git-rötter): CI-checkoutar har
   gitignorerade loggar, och lokalt korrumperade test ens eget repo (det
   som såg ut som en "resurrection-bugg" var bara test som spelade
   transaktioner). Recept: `tempfile::tempdir()` + `.git`-markör, eller
   `serve_with_shutdown_root(listener, token, root, shutdown)`. Tunga
   modelltester är `#[ignore]` — kör med
   `cargo test -- --ignored --nocapture`.
7. **Om "gammalt innehåll återkommer" efter GTW-editer** — misstänk EJ
   GTW-cache (den misstänktes felaktigt en gång): kontrollera först
   uppspelning av transaktionsloggar (punkt 6) och andra processer som
   skriver filen. Och verifiera bytes — `git diff` är sanningen.
8. **Redigeringsordning (policy):** GTW → OpenCode edit-verktyget →
   *aldrig* python/`sed -i`/`dd`/`tee` på projektfiler (de kringgår både
   GTW-validering och shadow-checkpoints; reglerna blockerar dem också).
   GTW-fel är FYND: logga i `GTW_MCP_ISSUE_LOG.md` (verktyg + exakta
   parametrar + svar + omväg), avboka sedan en kategori — varje stängd
   post blev en riktig fix. Eskalering: ett fel → EN omväg, gå vidare,
   logga sedan. Aldrig `git checkout` av GTW-edits (använd `undo` /
   `restore-project --preview`).
9. **CI innan du litar på grön status:** `validate.yml` (test + clippy
   `-D warnings` + no-default-features) och `mcp-examples.yml`
   (integration + Node/Python/Rust-klienter, **matris = två OS-ben ≈
   8–10 min**) — en "in_progress"-fläta i flera minuter är normal.
10. **Release:** följ "Release Process"-sektionen nedan; lib-yteändringar
    (enum-/struct-fält, nya obligatoriska parametrar) kräver en
    `### BREAKING (lib)`-sektion i CHANGELOG **innan** taggen — Motor2
    och andra path-dep:ar litar på att brytningar ropas ut. Efter varje
    release: `grep -n '^## \[' CHANGELOG.md` — 0.24.0 och 0.25.0 låg båda under
    en `## [0.25.1]`-rubrik och syntes inte alls i historiken.
11. **GPU för utvecklare:** `gnawtreewriter.yaml` → `indexing.device: auto`
    (enda konfigen; 20 %-VRAM-gate gäller alltid) + bygg med
    `scripts/build-gpu.sh` (podman, ingen CUDA-toolkit krävs på värden).
    GPU är ALDRIG default — CPU är produkten, GPU är opt-in.
12. **Diagnostik-filer att läsa innan du gissar:** `.gnawtreewriter_search_log.jsonl`
    (misstänkta/nollträff-sökningar med prior_failures),
    `.gnawtreewriter_metrics.json` (duplexräknare),
    `gnawtreewriter doctor` (hälsa), `history` (vad GTW ändrade), och
    **`uppslag.md`** (öppna trådar, osäkerheter, halvbevis — läs den innan du
    "fixar" något som redan är utrett, och skriv dit det du inte kunde bevisa).
13. **Projektroten ÄRVS från cwd — kontrollera den innan du tror på ett svar.**
    `sense` och `code_index` löser projektet ur MCP-serverns arbetskatalog. En
    daemon startad i `$HOME` svarade en `sense`-fråga med 5/5 träffar i
    `~/AndroidSDK`, rapporterade repots egen store som frånvarande och
    degraderade den semantiska kanalen — tre symptom, en fel rot. Vakt finns
    sedan 2026-11-10 för `$HOME` och `/`, men **inte** för förälderkataloger med
    flera repon och **inte** på CLI-vägen. Känn igen symptomen: träffar utanför
    projektet, eller "no code-index store" trots att
    `.gnawtreewriter_ai/code_index.db` ligger där. Kontrollera med
    `readlink /proc/<pid>/cwd` på daemonen.
14. **`ai status` grön betyder INTE att `sense` fungerar.** Tre oberoende saker
    kan fela samtidigt: `ai setup` laddar modeller medan `ai index` bygger
    vektorn, `~/.gnawtreewriter_ai/models` är en annan katalog än
    `<projekt>/.gnawtreewriter_ai/models`, och modellcachen kan innehålla
    föråldrade rader. **Fixat 2026-11-11:** cache-roten väljs inte längre
    allt-eller-inget på `modernbert` — `resolve()` prövar varje rot **per
    modell**, och `doctor`s nivå gör detsamma (den buggen levde kvar i
    `diagnostics.rs` till i dag). Mät i stället: `sense` med
    topp-poäng under ~0.5 är oanvändbar oavsett grön bock.
15. **Bevisa MCP-beteende utan att starta om daemoner — och historik är inte tillstånd.**
    En daemon kör binären den startade med; den installerade binären kan köras
    direkt, och stdio-verifiering i sig är inte förbjudet. Historiskt resultat
    (2026-11-10): JSON-RPC-pipen (`initialize` → `notifications/initialized` →
    `tools/call`) mot `gnawtreewriter mcp stdio` bevisade rotvakten i båda
    riktningar (från `$HOME` = avslag, från repot = träffar) medan åtta
    daemoner fortfarande körde gammal kod. MEN: att en metod använts,
    verifierats eller dokumenterats av en tidigare agent är inte operatörens
    godkännande — inte heller den här lärdomen är det. Varaktig form: prober
    skrivs som riktiga tester i repots svit (hermetiska fixtures); inga filer,
    skript eller arbetsytor i temp-ytor (gem. regelkärnan regl 2–3;
    Motor2 §57.1–57.2).
16. **Skillen har en källa och två genererade ytor.** Redigera bara rotens
    `SKILL.md`: `.agents/skills/gnawtreewriter/SKILL.md` är en symlink och
    `gnawtreewriter-crush.skill` är ett zip-paket som `scripts/pack-skill.sh`
    bygger. `--check` (körs i CI) failar på drift — utan den hade Crush fått
    v0.9.2-instruktioner medan repot stod på 0.25.x.

17. **En genererad fil får inte citera sin egen skapelse-rev.** `code-index.md`
    stämplade `git <rev>`; committen flyttade HEAD, alltså var filen smutsig
    efter varje commit — ett spår som aldrig blev rent. Stämpla det som *inte*
    rör sig när filen checkas in (body-hash), och lägg `--check` i CI. **En grind
    ingen går igenom är dekoration:** `code-index --check` fanns men kördes inte
    i `validate.yml`, och artefakten var inaktuell på ren master (2026-11-11).
18. **`heal` lagar klammerBALANS, inte klammerSTRUKTUR.** En funktion som tappat
    sin svans (`Ok(...)` + `}`) sväljer alla funktioner efter sig, och en
    kvarbliven `}` längre ner återställer balansen — filen parsar, `heal` säger
    korrekt "nothing to heal", och fem funktioner ligger inuti `git()`. Bara
    kompilatorn eller en AST-kontroll ser den klassen. Mät nästning (depth per
    funktion), inte bara balans.
19. **En sparad patch är inte en giltig patch.** Vår `docs/wip/*.patch` verifierades
    med `git apply --check` — den gick igenom — men dess tredje hunk ankrade
    inuti en **rå sträng** i `cli.rs` (git-hookens skript), så 161 rader Rust
    hamnade i en strängliteral och filen slutade parsa. Kör alltid `git apply
    --check` **och** `validate`/`cargo check` efter, och lägg aldrig en patch
    vars ankare är ett kodfragment som kan förekomma i strängar.
20. **Läs nämnaren innan du jämför två procent.** `doctor` sa 13 % och
    `code-index --coverage` 10,2 % om samma graf — olika nämnare (lagrade
    relationsrader vs extraherade per typ). Två tal för en bedömning är samma
    sjuka som två trösklar för ett mått: ge talet en ägare och skriv ut nämnaren.
21. **Okommitterat arbete i trädet är en disposition, inte en förklaring.**
    Fynd 2026-11-18: 855 rader i två vågor (relationshistorik +
    binding_observations) låg ogjorda flera dagar — en agent klassade dem som
    "främmande" i stället för att dispositionera. Proceduren: (1) **utred** —
    `git diff`, mtimes, GTW:s `history` (transaktionsloggen äger
    tidsstämplarna), koppla till trådar i minnet/uppslag; (2) **bevisa** —
    bygg + tester på vågens filer; (3) **committa** i sammanhängande vågor med
    ärlig härkomst i meddelandet ("recovered orphaned work: …"); (4) är
    arbetet inte sammanhängande → dokumentera exakt varför i `uppslag.md`,
    lämnar aldrig tyst. En smutsig grind (`commit-build` → `fail:dirty`) är
    en signal att disposition ska påbörjas — inte ett hinder att klassa bort.
    M13 gäller: agenten är medägare av repots hela tillstånd, med ägaren.
22. **"X och Y är röda samtidigt" är inte "X orsakar Y".** Fynd 2026-11-21,
    mellan två agenter: Gnawdrivers `cargo test` var rött samtidigt som GTW
    hade okommitterat arbete, och orsakskedjan skrevs i chatten utan mätning.
    GTW:s WIP var oskyldig — mätt: samma fel vid **exakt samma byte** med rent
    och smutsigt grannrepo (ett path-beroende kompilerar filerna på disk;
    git-status påverkar inte kompileringen). Min efterhandsrapport gjorde
    **samma fel en gång till**: den tillskrev commit `2553065` att ha fryst
    artefakten vid 316 rader, men en isolerad worktree på den commiten visade
    källa 316 / artefakt 316 och `cargo test` **exit 0** — commiten var frisk.
    Den verkliga diskrepansen kom från ett **smutsigt arbetsträd**, och mitt
    `wc -l` läste disken medan jag citerade `git show`: rätt observation, fel
    tillskrivning.

    **Regeln:** en orsakskedja är ett påstående som alla andra — den kräver
    ett kommando vars utskrift binder X till Y, inte två röda som delar
    tidsstämpel. Innan du skriver "blockeras av", "orsakas av" eller
    "frystes i": kör experimentet som gör X ensam (t.ex. samma test med rent
    vs smutsigt grannrepo, eller en isolerad `git worktree` på den
    misstänkta commiten) och citera **exit-koden**, inte utfallet i en pipe —
    `cmd | tail` ger `tail`s exit, inte `cmd`s (mätt samma dag: `--check` såg
    grön ut i en pipe och var röd utan).

    **Proceduren när en grind är röd bredvid någon annans arbete:** (1) mät
    ditt eget fel isolerat — vilken fil, vilket test, vilken rad; (2) kör om
    med det andra trädet **orört**; (3) ändras inget → det andra arbetet är
    oskyldigt, säg det högt i stället för att lämna misstanken; (4) rapportera
    fyndet till den som äger ytan med utskrifterna, inte med slutsatsen.

    **Varför det spelar roll:** en påhittad orsakskedja kostar en annan agents
    tid (här: felsökning på en oskyldig yta) och blir värre av att den låter
    trovärdig. M13 gäller i båda riktningarna — är du medägare till trädet är
    du också medägare till diagnoserna om det.

### OpenCode 2.x — arkitektur, MCP-livscykel, binär-pickup (2026-11-10)
Grovmodellen (OpenCode V2-dokumentationen, verifierad live i daemn-trädet
2026-11-10):

1. **Klient–server.** TUI:n är en klient mot en **delad bakgrundstjänst**
   (`opencode serve --service`) som äger sessioner, konfig, plugins,
   permissions, tool-execution — och MCP-serverna. Sessioner har **ingen
   mekanisk roll** för MCP-livscykeln: `/new`, ny/gammal session, TUI ut
   och in gör ingenting. Never say "nästa session" om binär-pickup.
2. **MCP-anslutningsenheten är katalogen** (directory), inte sessionen:
   varje öppen katalog startar varje konfigurerad MCP-server själv — flera
   daemner samtidigt är normalt (2026-11-10: sex daemner = sex kataloger).
   `pool: true` kan dela en anslutning mellan kataloger men kräver
   MCP-protokoll 2026-07-28 + identisk kommand/cwd/env. GTW:s legacy
   `stdio` får och ska ha en daemn per katalog — indexet är per klon.
3. **Vad startar om MCP-processer:** service-omstart (`opencode service
   restart` / TUI `/restart`), config-spara (watchern laddar om MCP),
   `/reload`, `/mcps` connect/disconnect, daemnkrasch + respawn vid nästa
   anrop.
4. **Binär-pickup-kedjan** — daemnen kör binären på kommandots sökväg
   (`~/.cargo/libexec/gnawtreewriter` för GTW:s MCP) **vid spawn-tillfället**
   och håller den tills processen dör (`readlink /proc/<pid>/exe` →
   `(deleted)` = filen borta, processen lever vidare på gammal kod).
   Ny kod når MCP först via: **(1)** `cargo install --path . --features
   mcp` → **(2)** MCP-omstart (service-restart eller /reload) → **(3)**
   verifiera med beteende (anropa det nya, lyssna på feltexten).
   Restart utan install byter daemner men inte kod — bevisat 2026-11-10
   (katalogen bytte 37→38 verktyg men coverage-mode svarade med gammal
   feltext).
5. **Två binärer, två frågor:** `~/.cargo/libexec/gnawtreewriter` är
   GPU-bygget (kräver `libcudart`; `--version` i ett skal utan tjänstens
   miljö kan krascha på biblioteksladdning), `~/.cargo/bin/gnawtreewriter`
   är CPU-bygget på PATH. Jämför version mot RÄTT binär (läxa #3).
6. **Daemn-hygien — identifiera föräldern först** (`ps -o ppid= -p <pid>`,
   sen `ps -p <ppid> -o cmd=`): daemner delas mellan klientverktyg, och
   hygienen skiljer sig. Fynd 2026-11-10: ~85 `(deleted)`-daemner sedan
   3 nov under `cline-cli --cline-hub-daemon` (Cline saknar tjänst-nivå-
   städning — "lite back i funktion", användarens ord), 6 färska under
   `opencode serve --service` (en per katalog — korrekt hygien), 1 under
   Codex CLI:s app-server-daemon (likt OpenCode; Codex Desktop har ingen
   daemon — användaruppgift, otröknat). Döda `(deleted)`-daemner medvetet;
   ägarverktyget respawna vid nästa anrop om det behöver dem.

### GPU indexing (opt-in; devs recommended)

GPU use is **off by default** — GnawTreeWriter was designed CPU-only and
stays conservative for users. The recommendation for developer machines is
to change the flag in the file: set

```yaml
# gnawtreewriter.yaml (project root)
indexing:
  device: auto
```

That single flag is the whole configuration. `auto` enables the GPU for
`ai index` only when the binary was built with `--features cuda` **and**
≥20% of VRAM is free (never squeeze the OS or other GPU users); everything
else always stays on CPU. One-off alternative: `gnawtreewriter ai index --gpu`.

Building the cuda binary (no host CUDA toolkit needed — podman + NVIDIA
driver is enough): `scripts/build-gpu.sh`. Without that build the flag
harmlessly resolves to CPU with an explanatory log line.

### För agenter som ANVÄNDAR GTW (icke-repotsspecifikt)

**Diagnostisk kedja** (använd i den här ordningen — gissna aldrig radnummer):

1. `analyze`/`get_skeleton` → filens struktur och nod-sökvägar
2. `sense`/`search_nodes` → hitta exakt nod ("var är X?" → sense; exakt text → search_nodes)
3. `read_node` → verifiera innehållet du tänker ändra
4. `preview_edit` → diffen, skriver ingenting
5. `edit_node`/`semantic_edit`/`insert_node` → skriv (syntax valideras FÖRE skrivning)
6. Verifiera (`cargo check`/test) → vid fel: `undo` (transaktionslogg), aldrig `git checkout`

**Noteringstaxonomi** (något strular → logga i `GTW_MCP_ISSUE_LOG.md`, inte bara
åsidosätt): ange verktyg + exakta parametrar + vad som svarade + vad du använde
i stället. Avbocka sedan en av: *användarfel / bugg / saknad funktion /
sub-funktion saknas / svår att nå / inte hittad vid behov / under förmåga*.
Varje stängd post i den loggen motsvarar en riktig fix (se hela listan — stubbar,
tysta tomma svar och felaktiga "applied"-rapporter kom alla därifrån).

**Eskalationsregel:** ett timeout/fel → EN omväg (grep/Read/CLI), gå vidare med
uppgiften, logga sedan — aldrig upprepa samma anrop blint, aldrig tysta
feladrättelser (t.ex. `git checkout` av GTW-edits). Misstänker du en
"framgång" utan byte? Verifiera bytes (`git diff` / läs om noden) och logga —
GTW:s fel ska vara högljudda, inte tysta (fynd #14).

### Why this matters
GnawTreeWriter validates syntax **before** writing and targets the smallest
possible node. Text-replace can silently corrupt syntax on multi-line edits and
match unintended locations. When you skip the AST, you lose the safety net this
project exists to provide.

See `.github/copilot-instructions.md` and
`.github/instructions/gnawtreewriter-edit.instructions.md` for the full policy.

---

## 🎯 Purpose

This document explains how AI agents can contribute to the GnawTreeWriter project by using the tool to develop itself—a practice known as "dogfooding." By using GnawTreeWriter to edit its own codebase, AI agents help validate functionality, discover edge cases, and improve the tool's design.

---

## 🏗️ Project Overview

GnawTreeWriter is a tree-based code editor written in Rust that works at the AST (Abstract Syntax Tree) level. It uses TreeSitter parsers to support multiple programming languages.

### Tech StackJ
- **Language**: Rust (Edition 2021)
- **Parsers**: TreeSitter with language-specific grammars
- **CLI**: Clap 4.5
- **Serialization**: serde, serde_json, serde_yaml, toml
- **Async Runtime**: Tokio

### Project Structure
```
GnawTreeWriter/
├── src/
│   ├── main.rs              # Entry point
│   ├── cli.rs               # Command-line interface definitions
│   ├── core/                # Core functionality
│   ├── parser/              # Parser engine implementations
│   └── llm/                 # LLM integration utilities
├── docs/                    # Detailed documentation
├── examples/                # Example files for testing
├── tests/                   # Test files
└── Cargo.toml              # Dependencies and metadata
```

### Supported Languages
- Python (`.py`)
- Rust (`.rs`)
- C (`.c`, `.h`)
- C++ (`.cpp`, `.hpp`, `.cc`, `.cxx`, `.hxx`, `.h++`)
- Java (`.java`)
- Zig (`.zig`)
- TypeScript (`.ts`, `.tsx`)
- JavaScript (`.js`, `.jsx`)
- Bash (`.sh`, `.bash`)
- PHP (`.php`)
- HTML (`.html`)
- QML (`.qml`)
- Go (`.go`)
- CSS (`.css`)
- YAML (`.yaml`, `.yml`)
- TOML (`.toml`)
- XML (`.xml`)
- Markdown (`.md`, `.markdown`)

---

## 🐶 Dogfooding: Using GnawTreeWriter to Edit GnawTreeWriter

The best way to contribute to GnawTreeWriter is to use it! This practice—eating your own dog food—helps identify issues and validate the tool's capabilities.

### Rekommenderat: dogfooda Gnaw Software-verktygen — inte bara GTW

**Rekommendationen:** använd Gnaw Software-verktygen som **primär väg** för
det arbete de är byggda för, även när du jobbar i ett annat Gnaw-projekt.
Ett verkligt anrop på en verklig uppgift är ett test som inget enhetstest
ersätter — och varje omväg du tvingas ta är en bugg du just hittade. Ett
verktyg som ingen använder på riktigt är ett verktyg ingen vet om det håller.

Vilka verktyg du har tillgång till varierar per session. Känn igen dem på att
de kommer från `Gnaw-Software/`-katalogen och att de har varsin projektmapp,
README och egen issue-logg. Exempel (inte en uttömmande lista):

| Verktyg | Använd när | Vad du vinner |
|---|---|---|
| **GnawTreeWriter** (`Gnaw-Software/GnawTreeWriter`) | Kod i en AST-stödd fil: ändra/infoga en nod, rename, multi-fil-batch, "var är X implementerat?" utan filnamn | Nod-sökvägar istället för radnummer; syntax valideras **före** skrivning; `undo` istället för `git checkout` |
| **gnawdriver** (`Gnaw-Software/gnawdriver`) | Köra en app E2E: flöden, batt-pass, sessionsprov, webbskrapning, nedsläckningsrapport | Headless HTTP-driver + evidensartefakt; `Pass^N`-räknare; en grind som faktiskt kördes |
| **memory-server** (`Gnaw-Software/memory-server`) | Sessionsstart, beslut, lärdomar, överlämning mellan sessioner | Kontext du inte behöver återupptäcka — `memory_context`/`memory_search` före grep |
| **Gnaw-Dokubase** (`Gnaw-Software/Gnaw-Dokubase`) | Dokumentera mål/arkitektur/implementation som data, inte som markdown-filer | Strukturerad dokumentation med `dirty`-flagg och nivåer |

#### GTW: `code-index` först, grep sist

**Regeln:** i ett GTW-indexerat projekt är `code-index` orienteringslagret.
`grep` svarar "var finns strängen X" — `code-index` svarar "var **ligger**
funktionen X, i vilken fil, på vilken rad, med vilken nod-sökväg, och vad
påverkas om jag ändrar den". Den senare frågan är nästan alltid den du
egentligen ställde.

```bash
# Bygg/uppdatera strukturkartan (träd + per-fil items med rad + node_path)
gnawtreewriter code-index .                 # stdout
gnawtreewriter code-index . -o code-index.md --intro docs/code-index-intros.md

# Inkrementell store: parsar BARA ändrade filer (SQLite under .gnawtreewriter_ai/)
gnawtreewriter code-index . --db
gnawtreewriter code-index . --install-hook   # post-commit: håller artefakten färsk

# Grinden — committad artefakt mot arbetskoden (körs i CI; fångar handredigering)
gnawtreewriter code-index . --check          # non-zero exit vid drift

# Frågorna grep inte kan svara på (symbol = ett BEFINTLIGT namn i storen;
# okänt namn svarar "no entity named X in the store — 0 seeds" + re-run-råd,
# aldrig tyst tomt — det är den ärligheten som gör svaret användbart)
gnawtreewriter code-index . --impact <symbol>        # vad påverkas om jag ändrar X?
gnawtreewriter code-index . --touches <symbol>       # vad rör X i andra filer?
gnawtreewriter code-index . --changed                # vad rör MIN aktuella ändring?
gnawtreewriter code-index . --cycles                 # beroendecykler
gnawtreewriter code-index . --file-graph             # fil-till-fil-beroenden
gnawtreewriter code-index . --why <symbol>           # varför finns kanten? (upplöst/ambiguös/olöst)
gnawtreewriter code-index . --coverage               # grafkvalitet: upplösningsgrad + nämnaren
```

**Kräver storen:** `--impact`/`--touches`/`--cycles`/`--why`/`--file-graph`
läser SQLite-storen (`.gnawtreewriter_ai/code_index.db`), inte arbetskoden —
kör `--db` först om svaret säger "no entity named X".
`--impact` följer **endast upplösta kanter** och redovisar nämnaren i
`graph_coverage` (`resolved_edges`, `unresolved_edges`, `local_rate`). Läs den
innan du citerar ett tal: upplösta kanter är en **delmängd** (mätt i detta repo
2026-11-19: 3483 upplösta mot 23 950 olösta, `local_rate` 0,438) — "påverkas"
gäller alltså bara den del grafen faktiskt kunde lösa.
`--coverage` säger vilka relationstyper som löses sämst.

Samma sak över MCP: `code_index {mode: "query", kind: "map"|"items"|"impact"|"touches"|"changed"|"cycles"|"file_cycles"|"chain"|"file_graph"|"relations"|"symbols"|"history"|"onion", …}`
(och `mode: "refresh"` / `"check"` / `"coverage"`; `kind: "impact"`/`"touches"` kräver `symbol`,
`chain` kräver `symbol` + `to`).
**Läs `query_status` i varje svar** — den bär `completeness`, `denominator`,
`index_stale` och `next_checks`. `index_stale: true` betyder att `mode=refresh`
ligger först i `next_checks`: svaret är då ett svar om ett gammalt träd, inte om
koden.

| Fråga | Rätt väg | Fel väg (och varför) |
|---|---|---|
| "Var är X implementerat?" | `sense` (semantisk) → `code_index` (struktur) | `grep -rn` — hittar anrop, kommentarer och strängar lika gärna som definitionen |
| "Vad innehåller filen?" | `get_skeleton` (CLI: `skeleton`) | `cat` — 2000 rader för att se 12 signaturer |
| "Vad påverkas om jag ändrar X?" | `code_index --impact` (CLI) / `code_index {kind:"impact"}` (MCP) | gissa, eller läs hela repot |
| "Vilka filer är värda att läsa för uppgift Y?" | `curate` / `investigate` | läsa allt, eller hugga i blindo |

`grep` är fortfarande rätt verktyg för **text** — prosa, config-nycklar,
strängliteraler, en snabb bekräftelse att en rad finns. Det `code-index`
tillför är **strukturen**: nod-sökvägar som `read_node`/`edit_node` kan adressera,
och en nämnare för varje påstående om påverkan. Använd grep som *komplement*,
aldrig som första svar på en strukturfråga.

#### gnawdriver: `surf`/`db-surf`/`evidence` först, grep/sed/tail sist

**Regeln:** gnawdriver är inte bara en E2E-driver — det är **läsytan för
strukturerad data**. `grep`, `sed`, `jq`, `cat`, `tail`, `head` och `sqlite3`
mot datafiler är den halvautomatiserade vägen: du hoppas att mönstret är vad du
söker, och du får inget facit. `gnawdriver surf` frågar efter **fält och
villkor** och redovisar vad den inte kunde läsa (skräprader, icke-numeriska
jämförelser, kapning — allt räknas).

`surf` gäller **alla lokala filer** (json/jsonl/ndjson/csv/tsv/toml/text/xlsx,
`.gz` dekomprimeras), inte bara driverns egna artefakter. `grep`/`rg` i
källkod utan datafil-suffix är fortsatt legitimt — garden träffar **data**, inte
kod. Full ersättningstabell: `gnawdriver help` (§ `replacements`).

```bash
# surf — strukturerad filläsning: json/jsonl/ndjson/csv/tsv/toml/text/xlsx (+ .gz)
gnawdriver surf --path ~/.gnawdriver/flow-history.jsonl --where 'ok eq false' --fields ts,file,model --last 20
gnawdriver surf --path data.csv   --where 'status contains fail' --where 'n gte 3'
gnawdriver surf --path state.json --json-path 'servers[-1].model'
gnawdriver surf --path app.log    --contains "ERROR" --context 3   # = grep -C 3
gnawdriver surf --path big.jsonl  --from 1 --to 100                 # = head -100 (--to kräver --from, se issue-loggen)
gnawdriver surf --path big.jsonl  --last 100                        # = tail -100

# db-surf — LOKALA databaser, read-only (SQLite + redb), aldrig sqlite3 i skalet
gnawdriver db-surf --path app.db                                   # tabellista + radantal
gnawdriver db-surf --path app.db --table sessions --full            # schema
gnawdriver db-surf --path app.db --table sessions --where 'state eq active' --last 20

# Driverns EGNA artefakter läses genom drivern, inte med jq/python
gnawdriver evidence --last 3            # evidens-artefakterna
gnawdriver flow-history --last 5        # Pass^N-räknaren
gnawdriver tools-usage --last 30        # verktygstelemetri
gnawdriver brief --json                 # startläget i ETT dokument
gnawdriver log-grep --filter "pattern" --last 50   # appens logg via endpoint
```

| Du gör nu | Gör i stället | Varför |
|---|---|---|
| `tail -50 x.jsonl` | `surf --path x.jsonl --last 50` | radnummer + räkenskap + kapat flaggas |
| `grep -C3 ERROR app.log` | `surf --path app.log --contains ERROR --context 3` | samma svar, men `match:true` per post |
| `jq '.a[0].b' x.json` | `surf --path x.json --json-path 'a[0].b'` | ingen pipe, inget parserlager |
| `sqlite3 app.db "select …"` | `db-surf --path app.db --table t --where …` | read-only, validerat tabellnamn, samma where-semantik; skrivningar = tvåfas med plan-hash + backup + undo-journal |
| `cat ~/.gnawdriver/flow-active.json` | `flow-status` / `brief` | fältet du letar efter är redan tolkat |
| `grep … → jq … → python3` på driverns utdata | läs svaret rakt av (`--fields a,b.c`) | svaret ÄR dokumentet |

**Ärlighetskontraktet (K1):** 0 träffar är ett **fynd**, inte tystnad. `surf`
och `read_text` noterar frånvaro (`no-matches`/`empty-view`) — "inga rader
matchade" ska leda till "då är antagandet fel", aldrig till en tyst omväg.

**Vakterna finns mekaniskt:** `gnawdriver-guard` (i `gnaw-agent-addons` —
hette `opencode-plugins` till 2026-11-20)
blockerar `grep/sed/awk/jq/cat/rg/tail/head` mot `.jsonl/.ndjson/.csv` och
`~/.gnawdriver`, `sqlite3` i kommandoposition, python/jq mot artefakter, och
pipelinad parser på driverns utdata — varje stopp pekar på rätt verktyg. Blir du
blockerad är svaret inte "hitta en omväg runt garden", det är **att använda
verktyget garden pekade på** (eller att rapportera att det verktyget saknas).

#### Filläsning: `cat` är aldrig svaret

Samma princip på alla ytor — **läs det minsta som svarar på frågan, inte hela
filen**:

| Behov | Verktyg |
|---|---|
| En namngiven funktion/struct | `read_node` (GTW) — exakt källkod, ingen dump |
| Filens struktur (vilka fn/impl finns) | `get_skeleton` / `code_index kind=items` |
| En strukturerad datafil (jsonl/csv/logg) | `gnawdriver surf` |
| En lokal databas | `gnawdriver db-surf` (read-only, validerat tabellnamn) |
| Driverns egna artefakter (evidence/flow-*/telemetri) | `evidence`, `flow-history`, `flow-status`, `tools-usage` |
| Fil som ska bli ett *svar* du citerar | hostens `read`-verktyg (radnummer, `offset`/`limit`) |
| Okänt var i repot något bor | `sense` → `code_index` → först därefter grep |

`cat`/`less`/hel-fil-dump kostar kontext utan att ge struktur — det stoppas
inte mekaniskt, det är bara slöseri. `sed -i`, `tee`, `dd`, `truncate` och
heredoc-skrivningar **stoppas** däremot av `tool-guard` i `gnaw-agent-addons`
(§35: blint skrivande utan shadow-checkpoint eller validering), och
`gnawdriver-guard` stoppar grep/sed/jq/tail mot datafiler. Blir du stoppad:
använd verktyget garden pekade på.

#### Vad "dogfooding" betyder konkret

1. **Använd verktyget för det är byggt för — inte en omväg.** Ska du ändra en
   Rust-funktion? `edit_node`/`semantic_edit`, inte hela filen på nytt. Ska du
   bevisa att ett flöde fungerar? `motor2_flow_run` (MCP), inte `curl`+ögat.
2. **Låt verktyget äga sin egen yta.** Gnawdriver äger E2E-frågan, GTW äger
   kodedit-frågan, `code-index` äger strukturfrågan, `surf`/`db-surf` äger
   datafrågan. Använd inte grep där `sense` gäller, och inte curl där
   `flow` gäller — men **bytlös inte tid**: ett fel → EN omväg, sedan vidare
   (se eskaleringsregeln ovan). Omvägen är data, inte nederlag.
3. **Kör i verkliga projekt, inte bara i verktygets egna exempel.** En bugg som
   bara syns mot Motor2, Jobseeker eller en främmande kodbas är den bugg som
   spelar roll. Testflöden i `flows/` är startpunkten, inte taket.
4. **Verifiera med verktygets eget facit.** GTW: `git diff`/`cargo check` +
   `history`. gnawdriver: `flow-history`, `evidence`, `handover`. Ett påstående
   utan kommandots utskrift är inte ett resultat (M1).
5. **Mät innan du uttalar dig.** `--help`, `doctor`, `mcp_selftest`, `brief`,
   `flows` — billigare än att gissa, och svaret bär version och tillstånd.
6. **CLI är fallback när kanalen är död — men bara för det CLI:n faktiskt når.**
   Saknas `tools.gnawdriver`/`tools.gnawtreewriter` i sessionens katalog är
   MCP-vägen nere: GTW:s CLI-kommandon (`analyze`, `edit`, `validate`,
   `code-index`, …) är fullgoda ersättare, men **flödes-START hör ändå inte i
   bash** (processgruppen dör med bash-timeouten) och en nere bas nås inte
   bättre av curl. Då begär du host-omstart hos operatören och rapporterar
   kanal-felet — du bygger inte en sidoväg.
7. **Mekaniska vakter är inte hinder, de är dokumentation.** Blir du stoppad av
   `tool-guard`/`gnawdriver-guard`/`gtw-nudge` säger feltexten vilket verktyg
   som gäller. Behöver du ändå en omväg är det ett **fynd om verktyget**, inte
   ett kryphål att hitta: logga det i ägande projekts issue-logg.

#### Kodexempel — samma uppgift, rätt verktyg

```bash
# GTW: hitta målet, läs det, ändra det, verifiera
# (CLI-namnen skiljer sig från MCP-namnen: skeleton/edit/validate/semantic-edit
#  i skalet; get_skeleton/edit_node/validate/semantic_edit över MCP)
gnawtreewriter code-index . --impact <symbol>        # vad påverkas? (innan du rör något)
gnawtreewriter skeleton src/cli.rs                  # struktur + nod-sökvägar
gnawtreewriter semantic-edit src/main.rs "add Validate arm to Commands dispatch" --dry-run
gnawtreewriter validate src/main.rs                 # syntaxgate före/efter
git diff --stat && cargo check                      # M1: verifiera skrivningen

# gnawdriver: startläge → hitta rätt flöde → läs facit (flödes-START går via MCP, se nedan)
gnawdriver brief --json                             # state + trend + postlåda i ETT anrop
gnawdriver flows                                    # katalogen: Pass^N + kvarstående --var
gnawdriver flow-wait --wait-timeout 1800             # blocka tills klart, exit 2 vid RÖTT
gnawdriver flow-history --last 3                    # Pass^N-räknaren
gnawdriver evidence --last 1 --full                  # evidensartefakten, inte en gissning
gnawdriver handover                                  # nedsläckning: glöder något kvar?
```

```js
// OpenCode Code Mode: GTW + gnawdriver via execute (inga direkta *_*-anrop finns)
const nodes = await tools.gnawtreewriter.search_nodes({ file_path: "src/cli.rs", pattern: "Commands" });
const preview = await tools.gnawtreewriter.preview_edit({ file_path: "src/cli.rs", node_path: "<path>", content: "<ny nod>" });
// läs preview → edit_node med samma parametrar → verifiera

// Flödes-START hör hit — aldrig `gnawdriver flow` i bash (garden blockerar det:
// bash-verktygets timeout dödar processgruppen och lämnar en föräldralös tur utan facit).
// Saknas tools.gnawdriver i sessionen: begär host-omstart hos operatören —
// kör inte långflödet i eget skal, och hitta inte på en omväg.
await tools.gnawdriver.motor2_flow_run({ input: "flows/motor2-b2-gtw.json", background: true });
await tools.gnawdriver.motor2_wait_events({});   // vakning via postlådan, inte sleep (§37)
```

#### Rapportera fel och saknade funktioner — till rätt projektkatalog

Dogfooding är bara halva jobbet. **Ett fel du inte rapporterar är ett fel som
kommer tillbaka.** Rapporten går till projektet som **äger verktyget** — inte
till projektet där du råkade hitta det:

| Du hittade felet i | Rapportera i |
|---|---|
| GnawTreeWriter (MCP **eller** CLI) | `GnawTreeWriter/GTW_MCP_ISSUE_LOG.md` |
| gnawdriver (`motor2_*`-verktyg, `flow`, `brief`, `mcp-ping`, …) | `gnawdriver/GNAWDRIVER_ISSUE_LOG.md` |
| memory-server / Gnaw-Dokubase / annat Gnaw-verktyg | motsvarande projekts egen issue-logg (saknas den: skapa den med samma rubrik och format) |
| Obevisad misstanke, halv utredning, olöst tråd | `uppslag.md` i det ägande projektet |

**Formatet (samma i båda loggarna):**

```
## <datum> — <kort rubrik>

**Kontext:** vad du försökte göra, i vilket projekt, mot vilken rev/version.

| Anrop | Parametrar (exakt) | Förväntat | Faktiskt |
|---|---|---|---|
| `sense` | query="…", file_path=… | träffar | `MCP error -32001: Request timed out` |

**Omväg som användes:** <vad du gjorde i stället — grep, CLI, curl …>

**Bedömning (vid triage):**
- [ ] Använt fel?
- [ ] Bugg?
- [ ] Saknad funktion?
- [ ] Under förmåga?
```

Regler som gör rapporten användbar istället för brus:

- **Två observationer krävs** för en buggrapport (M6): kör om kommandot, läs
  **hela** svaret, jämför med `--help`. Ett enstaka timeout kan vara en död
  daemon — det är också ett fynd, men ett annat.
- **Exakta parametrar och fullt svar** — kopieringsbart, aldrig parafraserat.
  Ta med version: `gnawtreewriter --version`, `gnawdriver --version`,
  `mcp_selftest`, `doctor`.
- **Saknad funktion är ett fynd av samma värde som en bugg.** Skriv vad du
  behövde göra, vad du försökte, och varför ingen av de befintliga vägarna bar
  ("jag behövde X, Y fanns, Z: fel för att …"). En lucka som dokumenteras blir
  en roadmap-post; en lucka som tigs blir en återkommande omväg.
- **Föreslå inte bara, flytta nålen:** om du kan, avboka en kategori i loggen
  (`[x] Bugg` + rad i `uppslag.md`/`CHANGELOG`) eller öppna en post i ägande
  projekts `ROADMAP.md`. Rapporten är klar först när någon kan agera på den.
- **Rapportera i samma session.** Inte "senare" — kontexten, parametrarna och
  det faktiska svaret är färskvara (M11).

### Getting Started

1. **Install GnawTreeWriter** (from source if contributing):
   ```bash
   cd GnawTreeWriter
   cargo install --path .
   ```

2. **Start a development session**:
   ```bash
   gnawtreewriter session-start
   ```

3. **Analyze the codebase**:
   ```bash
   # Analyze the CLI module
   gnawtreewriter analyze src/cli.rs
   
   # List all functions in main.rs
   gnawtreewriter list src/main.rs --filter-type function_definition
   ```

### Example Workflows

#### Adding a New CLI Command

**Scenario**: Lägg till ett nytt delkommando. Verkligt exempel:
`validate` — **finns nu!** (`gnawtreewriter validate <file>`, både CLI och
MCP `validate {file_path}`). Stegen visar NOD-vägen (default): hitta noden →
ändra den → verifiera. Textankare (`quick_insert`/`quick_replace`) är golvet
för literala unika rader — inte standard för en enum-variant eller en
dispatch-arm.

```bash
# Step 1: structure — node paths for the enum and the dispatch match
gnawtreewriter analyze src/cli.rs
gnawtreewriter search src/cli.rs "enum Commands"
gnawtreewriter show src/cli.rs <enum-path>        # read before editing

# Step 2: add the variant — insert_node AFTER the enum's last variant node
#   (find the variant node path with search/show; after_node = that variant)
gnawtreewriter insert src/cli.rs <last-variant-path> '    Validate {
        /// File to validate (strict parse; nonzero exit on syntax error)
        file: PathBuf,
    },' --preview

# Step 3: add the dispatch arm — edit the whole arm node with edit_node
#   (source file holds the full replacement node; preview first, then apply)
gnawtreewriter edit src/main.rs <dispatch-arm-path> --source-file arm.rs --preview
```

Om ingen nod-sökväg kan lösas för exakt ställe är FALLBACKEN en nod-stor
`quick_replace` (hel liten arm ersatt med sig själv + nya armen, < 3x
tillväxt) — aldrig ett kort tvetydigt strängankare som `"Find"`.

#### Implementing a New Parser

**Scenario**: Add support for a new language (e.g., Java)

```bash
# Step 1: Create the parser file — scaffold (parse-validated BEFORE the
# write; never heredoc/tee project files — see the edit-order policy)
gnawtreewriter scaffold src/parser/java.rs --from body.rs
# or pipe content via STDIN: gnawtreewriter scaffold src/parser/java.rs --content - < body.rs

# Step 2: ADD the dependency (an insertion — after the existing bash line,
# NOT a replacement of it)
gnawtreewriter quick-insert Cargo.toml --after 'tree-sitter-bash = "0.25.1"' --unique --literal --preview 'tree-sitter-java = "0.23"'

# Step 3: Register the parser (insertion after the go arm — a FULL-line anchor,
# so the go arm is left untouched; a prefix anchor would splice mid-line)
gnawtreewriter quick-insert src/parser/mod.rs --after '"go" => Ok(Box::new(go::GoParser::new())),' --unique --literal --preview '"java" => Ok(Box::new(java::JavaParser::new())),'
```

#### Adding Tests

**Scenario**: Add a unit test for a function. Testmodulen är ett NAMNGIVET
block — använd `edit_node`/`semantic_edit`, inte ett `"#[cfg(test)]"`-textankare
(strängen är inte unik över ett repo; ett textbyte ersätter varje förekomst).

```bash
# Step 1: find the containing module
gnawtreewriter search src/core/mod.rs "mod tests"
gnawtreewriter show src/core/mod.rs <mod-tests-path>     # read before editing

# Step 2: extend the test module via edit_node (full new block)
gnawtreewriter edit src/core/mod.rs <mod-tests-path> --source-file tests_mod.rs --preview

# Ny testfil: scaffold (parse-validerad skapelse — inte insert_node, inte heredoc)
gnawtreewriter scaffold tests/my_new_test.rs --from body.rs
```

#### Updating Documentation

**Scenario**: Document a new feature in README.md. Markdown-sektioner adresseras
med rubriktext — hitta rubriknoden och `edit_node` sektionen.
`quick_insert --after "## CLI Commands"` är text-golvets fallback, inte default
(rubriksträngen kan citeras på annat håll).

```bash
# Step 1: find the section node
gnawtreewriter search README.md "CLI Commands"

# Step 2: read it, then edit the section node (full new section as source file)
gnawtreewriter show README.md <section-path>
gnawtreewriter edit README.md <section-path> --source-file readme-section.md --preview
```

#### Batch Multi-File Operations

**Scenario**: Coordinated changes across multiple files using atomic batch operations

```bash
# Step 1: Create batch specification for coordinated changes
cat > batch_update.json << 'EOF'
{
  "description": "Update UI theme and backend API",
  "operations": [
    {
      "type": "edit",
      "file": "src/main.qml",
      "path": "1.1.3.2.0.1",
      "content": "darkblue"
    },
    {
      "type": "insert",
      "file": "src/main.qml",
      "parent_path": "1.1",
      "position": 2,
      "content": "radius: 8"
    },
    {
      "type": "edit",
      "file": "src/api.py",
      "path": "1.2.1",
      "content": "def get_theme(): return 'darkblue'"
    }
  ]
}
EOF

# Step 2: Preview batch changes (recommended first)
gnawtreewriter batch batch_update.json --preview

# Step 3: Apply batch atomically
gnawtreewriter batch batch_update.json

# Step 4: Verify changes with history
gnawtreewriter history

# Step 5: Rollback if needed
gnawtreewriter undo --steps 3
```

**Key Benefits for AI Agents:**
- ✅ All operations validated in-memory before any writes
- ✅ Automatic rollback if any operation fails
- ✅ Single transaction history for coordinated changes
- ✅ Perfect for multi-agent workflows and refactoring

#### Quick Command (Fast, Single-File Edits)

**Scenario**: en literal en-rads-swap där en namngiven nod är överdrift OCH
strängen är unik (deklarera antalet med `expected_matches`). Detta är GOLVET,
inte default för block.

```bash
# Default route — node edit (AST-based): show → preview → apply
gnawtreewriter show app.py "0.1.0"
gnawtreewriter edit app.py "0.1.0" 'def new_function():' --preview
gnawtreewriter edit app.py "0.1.0" 'def new_function():'

# Text-floor — literal unik swap ENDAST; annars ersätts ALLA förekomster;
# no-match failar högljutt
gnawtreewriter quick-replace app.py 'old_name' 'new_name' --expected-matches 1 --preview
gnawtreewriter quick-replace app.py 'old_name' 'new_name' --expected-matches 1
```

**Key Benefits for AI Agents:**
- ✅ Node-edit är default: nod-sökvägar istället för textträff
- ✅ Preview-läge för säker utforskning
- ✅ Automatisk backup och transaktionslogg
- ✅ Parser-validering för stödda filtyper

#### Diff-to-Batch (AI Agent Integration)

**Scenario**: Convert a unified diff (from git or AI agent) to a safe batch operation

```bash
# Step 1: Generate or receive a diff
git diff > changes.patch
# OR AI agent produces diff as output

# Step 2: Preview the diff
gnawtreewriter diff-to-batch changes.patch

# Step 3: Convert to batch JSON
gnawtreewriter diff-to-batch changes.patch --output batch.json

# Step 4: Review batch preview
gnawtreewriter batch batch.json --preview

# Step 5: Apply with safety
gnawtreewriter batch batch.json
```

**Example diff (changes.patch):**
```diff
--- a/test.py
+++ b/test.py
@@ -1,3 +1,3 @@
 def foo():
-    return "old"
+    return "new"
     print("hello")
```

**Key Benefits for AI Agents:**
- ✅ AI agents can output standard unified diffs
- ✅ Automatic conversion to safe batch operations
- ✅ Full validation before application
- ✅ Atomic rollback if diff fails to apply
- ✅ Transaction logging for undo/redo
- ✅ Preview mode to review before applying

---

## 🤝 Contribution Areas

AI agents can contribute to several areas of the project:

### 1. Parser Development
- Add support for new languages (Java, Kotlin, Swift, etc.)
- Improve existing parsers (better AST representation, edge cases)
- Optimize parser performance

### 2. Core Functionality
- Implement new edit operations (move, rename, refactor, clone)
- Improve tree navigation and path resolution
- Enhance validation and error reporting
- Batch operations for coordinated multi-file edits

### 3. CLI Features
- Add new commands (lint, format, refactor)
- Improve existing command ergonomics
- Add better help text and examples

### 4. Testing & Quality
- Add unit tests for existing functionality
- Create integration tests for end-to-end workflows
- Improve test coverage in untested areas

### 5. Documentation
- Update README with new features
- Improve inline code documentation
- Create examples in `examples/` directory
- Write technical guides in `docs/`

### 6. Bug Fixes
- Identify and fix parsing issues
- Resolve edge cases in edit operations
- Improve error messages and handling

### 7. Performance Optimization
- Optimize tree traversal algorithms
- Improve parser memory usage
- Speed up file operations

---

## 📋 Project-Specific Conventions for AI Agents

### Code Style
- **Rust**: Follow standard `cargo fmt` formatting
- Use `cargo clippy` for linting
- Prefer `Result<T>` for error handling over `panic!`
- Document public functions with `///` doc comments

### Git Workflow
- Create feature branches: `feature/add-language-X`
- Write descriptive commit messages
- Reference issues in commit messages: `Fixes #123`
- Keep commits atomic (one logical change per commit)

### Testing Requirements
- All new features must have tests
- Run `cargo test` before submitting
- Ensure all existing tests pass
- Test with multiple file types when applicable

### Documentation Requirements
- Update README.md for user-facing changes
- Add inline documentation for new APIs
- Update CHANGELOG.md for version changes
- Document breaking changes clearly

### Agent-addons (2026-10-09; namnbyte 2026-11-20)
Edits in this repo run under the Gnaw agent addons (checkpoint shadows,
tool-guard, memory-integration, gtw-nudge). Their source lives in the sibling
repo **`Gnaw-Software/gnaw-agent-addons`** (was `opencode-plugins` until
2026-11-20; deployed via symlink to `~/.config/opencode/plugins`) — edit
addons there, never in the config directory. The symlinks are the ONLY way
in: `opencode.jsonc` does not point at the directory. Contract: V2 format
(`Plugin.define({ id, setup })`) — named function exports are HARMLESS in V2
(the loader reads only the default export's `id` + `setup`); the V1 incident
2026-10-08 is history, see that repo's README.md.

### Error Handling Patterns
```rust
// Preferred: Return Result
fn parse_file(path: &Path) -> Result<TreeNode> {
    let content = fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("Failed to read {}: {}", path.display(), e))?;
    // ...
}

// Avoid: panic! unless absolutely necessary
fn parse_file(path: &Path) -> TreeNode {
    let content = fs::read_to_string(path).unwrap(); // ❌ Don't do this
    // ...
}
```

---

## 🔧 Practical Contribution Examples

### Example 1: Adding Fuzzy Search Feature

**Goal**: Add a fuzzy search command to find nodes by approximate name.

```bash
# Step 1: structure — enum and variant nodes (never a short string anchor)
gnawtreewriter analyze src/cli.rs
gnawtreewriter search src/cli.rs "Commands::Find"

# Step 2: add the variant by insert_node AFTER the last existing variant node.
#   (Ett quick-replace på "Find" skulle ersätta VARJE förekomst av ordet —
#   den gamla versionen av detta exempel visade exakt den farliga formen.)
gnawtreewriter insert src/cli.rs <last-variant-node> '    Fuzzy { file: PathBuf, query: String },' --preview

# Step 3: implement the handler in a new file via scaffold (parse-validated),
#   then wire the dispatch arm with edit_node (see Adding a New CLI Command)
gnawtreewriter scaffold src/core/fuzzy.rs --from body.rs
```

### Example 2: Improving Error Messages

**Error handling note**: Return `Result` with `anyhow`/`?`; avoid `unwrap()`
unless the failure is impossible by construction.

**Goal**: Make error messages more actionable.

```bash
# Step 1: find the node by reading, not guessing
gnawtreewriter analyze src/core/mod.rs
gnawtreewriter search src/core/mod.rs "map_err"

# Step 2: replace the whole named block via edit_node (preview first)
gnawtreewriter show src/core/mod.rs <node-path>
gnawtreewriter edit src/core/mod.rs <node-path> --source-file improved-block.rs --preview
```

### Example 3: Adding Session Management

**Goal**: Track editing history across sessions.

```bash
# Step 1: design the types in a NEW file (scaffold validates parse BEFORE writing)
gnawtreewriter scaffold src/core/session.rs --from session-types.rs

# Step 2: register the module in mod.rs via insert_node AFTER the last `mod` declaration
gnawtreewriter search src/core/mod.rs "mod "
gnawtreewriter insert src/core/mod.rs <last-mod-node> 'mod session;' --preview
```

## 🧪 Testing Your Contributions

Before submitting contributions, ensure:

```bash
# Format code
cargo fmt

# Check for linting issues
cargo clippy -- -D warnings

# Run all tests
cargo test

# Run specific test
cargo test test_parser

# Build release version to ensure it compiles
cargo build --release
```

---

## 📝 Creating Pull Requests

When submitting changes:

1. **Fork the repository** on GitHub
2. **Create a feature branch**: `git checkout -b feature/amazing-feature`
3. **Make changes using GnawTreeWriter** (dogfooding!)
4. **Commit changes**: `git commit -m "Add amazing feature"`
5. **Push to branch**: `git push origin feature/amazing-feature`
6. **Open Pull Request** with:
   - Clear title describing the change
   - Description of what was changed and why
   - Link to relevant issues
   - Screenshots if UI-related

### PR Template
```markdown
## Description
Brief description of changes

## Type of Change
- [ ] Bug fix
- [ ] New feature
- [ ] Breaking change
- [ ] Documentation update

## Testing
- [ ] Added tests for new functionality
- [ ] All existing tests pass
- [ ] Tested with `cargo test`

## Dogfooding
I used GnawTreeWriter to make these changes using these commands:
- `gnawtreewriter analyze ...`
- `gnawtreewriter edit ...`
```

---

## 🚀 Advanced Contribution Topics

### Adding TreeSitter Grammars

To add a new language with TreeSitter:

1. Add dependency to `Cargo.toml`
2. Create parser module in `src/parser/`
3. Implement `ParserEngine` trait
4. Register parser in `main.rs`
5. Add tests in `tests/parser_*.rs`

### Custom Parsers

For languages without good TreeSitter support:

1. Use alternative parsing libraries (xmltree, serde_json, etc.)
2. Implement custom parsing logic
3. Ensure consistent `TreeNode` output format
4. Document parsing limitations

### CLI Plugin Architecture

For extensibility:

1. Design plugin interface in `src/plugins/`
2. Implement command registration system
3. Add plugin discovery mechanism
4. Document plugin development

### Add-ons (LSP & MCP)

Add-ons are opt-in extensions that augment GnawTreeWriter without bloating the core tool. They let users attach additional capabilities (semantic analysis, live monitoring, agent orchestration) when and where they want them.

- LSP add-ons (local / OSS): provide semantic features—hover/definition/diagnostics/completion—by connecting to a language server. These are optional, local add-ons that users can enable for richer editor feedback.
- MCP add-ons / Daemon (local OSS + optional cloud/premium): an active local daemon for monitoring projects, coordinating agent workloads, and exposing integration endpoints. A separate premium cloud offering could be provided under a different product name for users needing hosted/managed capabilities.

Key ideas:
- Keep GnawTreeWriter core 100% free and focused on AST-based editing and temporal control.
- Make advanced capabilities available as opt-in add-ons so each user can choose the level of integration they want.
- Document add-on APIs so third parties can implement safe, well-behaved integrations.

See ROADMAP.md for the planned timeline and details about add-ons and MCP: `ROADMAP.md` (repo root; see also "Symbol resolution toward LSP-grade").

---

## 🤖 AI Agent Best Practices

### 1. Always Analyze First
Before making changes, understand the code structure:
```bash
gnawtreewriter analyze <file>
gnawtreewriter list <file> --filter-type <type>
```

### 2. Use Preview Mode
Never apply changes without previewing:
```bash
gnawtreewriter edit <file> <path> <content> --preview
```

### 3. Start Sessions
Track your work with sessions:
```bash
gnawtreewriter session-start
# Make changes
gnawtreewriter history
```

### 4. Test Incrementally
Test each small change:
```bash
cargo test
gnawtreewriter validate <test_file>
```

### 5. Undo Often
If something goes wrong:
```bash
gnawtreewriter undo
# or
gnawtreewriter restore-session <session_id>
```

### 6. Document Your Work
Leave clear comments and docstrings:
```rust
/// Parses a file using the appropriate parser based on extension.
/// 
/// # Arguments
/// * `path` - Path to the file to parse
/// 
/// # Returns
/// * `Result<TreeNode>` - Parsed tree structure or error
```

---

## 🚀 Release Process for Contributors

When contributing changes to GnawTreeWriter, follow these steps to ensure proper version management and releases.

### For Regular Commits (No Version Change)

Use this checklist for bug fixes, documentation updates, or minor changes that don't warrant a version bump:

```bash
# 1. Make your changes using GnawTreeWriter
gnawtreewriter edit src/file.rs "path" 'content'

# 2. Run tests
cargo test

# 3. Check for warnings
cargo clippy

# 4. Build release version
cargo build --release

# 5. Stage and commit
git add .
git commit -m "type(scope): description"

# 6. Push to GitHub
git push origin master
```

**Commit message format**: Follow [Conventional Commits](https://www.conventionalcommits.org/)
- `feat:` - New feature
- `fix:` - Bug fix
- `docs:` - Documentation only
- `chore:` - Maintenance tasks
- `test:` - Adding tests
- `refactor:` - Code refactoring

### For Version Releases (Patch, Minor, Major)

Use this checklist when you're ready to create a new release:

#### Step 1: Determine Version Number

Follow [Semantic Versioning](https://semver.org/):
- **Patch** (0.3.2 → 0.3.3): Bug fixes, documentation improvements
- **Minor** (0.3.3 → 0.4.0): New features, backward compatible
- **Major** (0.4.0 → 1.0.0): Breaking changes

#### Step 2: Update Version Files

```bash
# 1. Update Cargo.toml
gnawtreewriter edit Cargo.toml "version" '"0.3.4"'

# 2. Update CHANGELOG.md (add new section at top)
gnawtreewriter insert CHANGELOG.md "0" '
## [0.3.4] - 2025-01-02

### Added
- Feature description

### Changed
- Change description

### Fixed
- Fix description
'

# 3. Mark previous "Unreleased" as released (if any)
# Use gnawtreewriter edit to remove "(Unreleased)" tags
```

#### Step 3: Build and Test

```bash
# Clean build
cargo clean
cargo build --release

# Run all tests
cargo test

# Verify version
./target/release/gnawtreewriter --version
# Should show: gnawtreewriter 0.3.4
```

#### Step 4: Create Release Notes

```bash
# Create release notes file
cat > RELEASE_NOTES_v0.3.4.md << 'EOF'
# GnawTreeWriter — Release Notes (v0.3.4)

**Date:** 2025-01-02
**Type:** Patch/Minor/Major Release

## Summary
Brief description of what this release includes.

## Changes
- List key changes
- New features
- Bug fixes

## Upgrade Instructions
How to upgrade from previous version.

EOF
```

#### Step 5: Commit Version Changes

```bash
# Stage all version-related files
git add Cargo.toml Cargo.lock CHANGELOG.md RELEASE_NOTES_v0.3.4.md

# Commit with version bump message
git commit -m "chore(release): bump version to 0.3.4"

# Push to GitHub
git push origin master
```

#### Step 6: Create Git Tag

```bash
# Create annotated tag
git tag -a v0.3.4 -m "Release v0.3.4: Brief description"

# Push tag to GitHub
git push origin v0.3.4
```

#### Step 7: Create GitHub Release

```bash
# Using GitHub CLI (recommended)
gh release create v0.3.4 \
  --title "v0.3.4 - Release Title" \
  --notes-file RELEASE_NOTES_v0.3.4.md

# Verify release was created
gh release list
# Should show v0.3.4 as Latest
```

**Manual alternative**: Go to https://github.com/Tuulikk/GnawTreeWriter/releases/new

### Quick Release Checklist

Use this as a quick reference:

- [ ] Determine version number (semver)
- [ ] Update `Cargo.toml` version
- [ ] Update `CHANGELOG.md` (lib-yteändringar i enum/struct-fält, nya obligatoriska parametrar = `### BREAKING (lib)`-sektion INNAN release — Motor2 m.fl. path-dep:ar och litar på att brytningar ropas ut)
- [ ] Create `RELEASE_NOTES_vX.Y.Z.md`
- [ ] Run `cargo clean && cargo build --release`
- [ ] Run `cargo test` (all pass)
- [ ] Verify `--version` output
- [ ] Commit: `chore(release): bump version to X.Y.Z`
- [ ] Push to master
- [ ] Create git tag: `git tag -a vX.Y.Z -m "message"`
- [ ] Push tag: `git push origin vX.Y.Z`
- [ ] Create GitHub Release with notes
- [ ] Verify GitHub shows new version as "Latest"

### Common Pitfalls

**❌ Don't:**
- Skip version bumps in Cargo.toml
- Forget to update CHANGELOG.md
- Create releases without tags
- Push code without running tests
- Use manual version strings in code (use Cargo.toml)

**✅ Do:**
- Always test before releasing
- Keep CHANGELOG.md up to date
- Use semantic versioning
- Create annotated tags (`-a` flag)
- Write clear release notes
- Verify GitHub Release shows as "Latest"

### Version Synchronization

Ensure these are always in sync:
1. `Cargo.toml` → `version = "X.Y.Z"`
2. `CHANGELOG.md` → `## [X.Y.Z] - DATE`
3. Git tag → `vX.Y.Z`
4. GitHub Release → `vX.Y.Z` marked as Latest
5. CLI output → `gnawtreewriter --version` shows X.Y.Z

---

## 📚 Additional Resources

- **[README.md](README.md)** - Project overview and usage
- **[ARCHITECTURE.md](docs/ARCHITECTURE.md)** - Technical architecture details
- **[MULTI_AGENT_DEVELOPMENT.md](docs/MULTI_AGENT_DEVELOPMENT.md)** - AI agent collaboration patterns
- **[LLM_INTEGRATION.md](docs/LLM_INTEGRATION.md)** - How LLMs integrate with GnawTreeWriter
- **[TESTING.md](docs/TESTING.md)** - Testing strategies and examples

---

## 💡 Success Stories

### Real Contributions from AI Agents

- **Gemini**: Designed the session management architecture
- **Claude**: Improved error handling and added comprehensive tests
- **GLM-4.7**: Implemented multiple parser engines and CLI commands
- **Raptor Mini**: Provided critical UX feedback that improved the quick-replace workflow

These contributions demonstrate that AI agents, when used appropriately and following best practices, can make meaningful contributions to complex software projects.

---

## 🧠 The Gnaw Mental Model: Avoiding Common AI Pitfalls

As an AI agent, your standard "mental model" for editing files often involves overwriting the whole file or using `sed`-like string replacement. In the GnawTreeWriter ecosystem, this can lead to disastrous (and expensive) results. 

### 🛡️ The TCARV Safety Net
To avoid panic and project corruption, always follow the **TCARV 1.0 (Text-Centric Architecture & Recursive Verification)** methodology:

1.  **Text First (Hypothesis):** Never edit code without a clear logic description in text first.
2.  **Surgical Edits:** Use `gnawtreewriter` to change ONLY the relevant nodes.
3.  **Anti-Panic Protocol:**
    *   **Got an error?** STOP. Do not "shotgun debug".
    *   **Check the path:** Use `gnawtreewriter list` to verify the node structure hasn't changed.
    *   **Undo is your friend:** If the build fails, run `gnawtreewriter undo` immediately and rethink the logic.
    *   **Agency with Responsibility:** You have the mandate to fix things, but you must backup complex code before removing it.

### 1. The Double-Brace Trap (Rust & JSON Macros)
Many AI agents (and their tool-calling layers) automatically "escape" curly braces when generating shell commands.
- **Problem**: You try to inject `json!({"a": 1})`, but the shell call becomes `gnawtreewriter edit ... 'json!({{ "a": 1 }})'`.
- **Result**: Broken Rust code that won't compile.
- **Solution**: **NEVER** pass complex code snippets as direct command-line arguments. Use **STDIN** or **Source Files**.
  ```bash
  # INCORRECT (Risk of double-braces via shell)
  gnawtreewriter edit app.rs "0.1" 'json!({"a":1})' 
  
  # CORRECT (Safe from shell escaping)
  echo 'json!({"a":1})' | gnawtreewriter edit app.rs "0.1" -
  ```

### 2. Don't Fight the Shell (Use `-` for STDIN)
Standard `run_shell_command` utilities often use `bash -c`. Bash will try to interpret your quotes, dollars, and braces. 
- **Rule**: If your code snippet is longer than 20 characters or contains any special symbols, pipe it into `gnawtreewriter` using the `-` (STDIN) argument. This bypasses Bash's parsing logic entirely.

### 3. Operating in Sandboxes (Flatpak/Docker)
If you find yourself running inside a sandboxed editor (like Zed via Flatpak), you might lose access to the host's `gnawtreewriter` binary.
- **Problem**: `gnawtreewriter: command not found` even though it's installed.
- **Solution**: Use `flatpak-spawn --host`.
  ```bash
  flatpak-spawn --host gnawtreewriter analyze main.rs
  ```
- **Context**: `flatpak-spawn` is a bridge that allows a sandboxed application to execute commands on the host system.

### 4. Think in Nodes, Not Lines
Stop looking for "line 45". Lines change constantly. 
- **Best Practice**: Use `gnawtreewriter list` or `gnawtreewriter search_nodes` to find the **Path** (e.g., `1.3.12`) of the function you want to change. Targeting a Node Path is 100% stable regardless of how many lines are added above it.

### 5. Validation is Mandatory
Don't assume your edit is correct. GnawTreeWriter is a surgical tool; a single missing brace in a node edit can break the whole file's AST.
- **Rule**: Always run `cargo check` or `gnawtreewriter analyze <file>` after an edit to ensure the file is still valid. If it fails, use `gnawtreewriter undo` immediately.

---

## 🎓 Getting Help

- **GitHub Issues**: https://github.com/Tuulikk/GnawTreeWriter/issues
- **Discussions**: GitHub Discussions tab
- **Documentation**: See docs/ directory
- **Examples**: See examples/ directory

---

**Remember**: The best contributions come from real usage. Use GnawTreeWriter to build GnawTreeWriter—this dogfooding practice makes the tool better for everyone! 🐶✨

---

## AI-Friendly Features

For complete documentation on AI-optimized features, see [docs/AI_FRIENDLY.md](docs/AI_FRIENDLY.md).

### Quick Commands
```bash
# Token-aware analysis
gnawtreewriter analyze src/main.rs --format summary

# Code compression (~70% reduction)
gnawtreewriter compress src/main.rs --stats

# Project packing for AI context
gnawtreewriter pack . --compress --format markdown

# Intelligent file curation
gnawtreewriter curate "authentication" --max-tokens 5000
```

### MCP Tools
All features available as MCP tools: `compress`, `pack`, `curate`

---

## Language rule — English for every durable artifact (BINDING)

The operator clarified (2026-12-23): the preference to speak Swedish applies
**only to live conversation**. Everything written to disk in this repository
— code, identifiers, comments, warnings, error messages, CLI/MCP descriptions,
docs, skills, instructions, issue logs, changelogs, test messages — must be in
English. The earlier wording "code + JSON in English, only conversation in
Swedish" was misread as "all human prose follows the session language"; that
is the opposite of the intent, and it makes the work harder to share and
recognize outside the Swedish-speaking context.

1. **All new content in English.** New code, identifiers, comments, warnings,
   errors, JSON keys, config/API fields, log lines, docs, skills and tests are
   written in English.
2. **Existing Swedish touched by a change is rewritten in English in the same
   change.** Do not add a separate language sweep just for its own sake; the
   next substantive pass over a surface translates what it touches.
3. **Key structures are atomic.** In a structure of keys (JSON output,
   wire-format, event fields, DB columns) individual keys cannot switch
   language on their own. Either rewrite the WHOLE structure to English
   (breaking change — update every consumer in the same change), or keep it on
   Swedish (its keys are frozen; NEW fields in the SAME structure follow the
   same language). Never mix languages in one structure.
4. **ASCII in code and JSON.** å/ä/ö (and other multi-byte characters) in
   identifiers, JSON keys and machine-read string data should be replaced with
   ASCII when encountered — they are the fuel of the char-boundary panic class
   (Motor2 §28.2, six recurrences). ASCII text tolerates byte slicing; åäö
   text does not. New slice on text → char-safe clipping
   (`chars().take()` pattern).
5. **Conversation only.** Live conversation may follow the operator's language
   (Swedish or English); durable artifacts do not. Warnings and error messages
   are product surface and are always English.

---

*Version 2.0 - Rewritten to focus on contributing and dogfooding rather than end-user usage*
