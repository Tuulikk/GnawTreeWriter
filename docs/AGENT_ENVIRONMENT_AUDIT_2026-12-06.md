# Agentmiljö-audit — OpenCode, skills, hooks och verktygsval

**Datum:** 2026-12-06 · **Del av:** komplettering till
[AGENT_TOOL_AUDIT_2026-12-05.md](AGENT_TOOL_AUDIT_2026-12-05.md) (den audits
öppna punkt: hur agenter faktiskt får tillgång till och vägleds att använda
verktygen). Maskinläsbar följeslagare:
[tool-selection-matrix.json](tool-selection-matrix.json) — nu **v2**, hela
miljön, inte bara GTW.

**Statuslegenda:** **[V]** verifierad fynd (mätt/läst, bevis citerat) ·
**[R]** rekommendation (ej genomförd — kräver beslut) · **[G]** genomförd i
denna våg.

---

## 0. Läs mig

- En agent ser vid sessionstart: 5 registrerade instruktioner + projektets
  AGENTS.md/GTW_INSTRUCTIONS.md, 11 skills (beskrivningar), Code Mode-katalogen
  (~12 verktygsnamnrymder via `search`), checkpoint-systemblocket och de
  10 MCP-servrarnas verktyg. **Bevis:** denna sessions egen injektion speglar
  listorna exakt (instruktionsdiffen 37→50 propagerade live, §4).
- Verktygsval per uppgift: **§8** (människa) / `task_routing` i matrisen
  (maskin). Garderna mekaniserar valen — se §3 och §8:s "aldrig"-kolumn.
- Ingen förutfattad mening att GTW alltid ska väljas: greps domän är text,
  gnawdrivers domän är data/flöden, GTW:s domän är AST-struktur, hostens
  domän är prosa/rå läsning. Tabellen följer arbetsuppgiften, inte verktyget.

---

## 1. Konfigytor och laddningskedja [V]

| Yta | Innehåll | Not |
|---|---|---|
| `~/.config/opencode/opencode.json` (63 r) | `model` + providers: polystrata (lokala: Inkling 2 Mini, Ornith 1.5 35B, Qwen4 35B), kindi (Bonsai 2.5 27B) | skild från jsonc |
| `~/.config/opencode/opencode.jsonc` (~233 r) | `instructions` (5), `permissions` (deny-lista), `plugins` (3 registrerade), `mcp` (10 servrar), managed providers (cline-pass, router) | huvudkonfigen |
| `~/.config/opencode/skill-triggers.json` | budget 400 tokens · cooldown 6 varv · max 2 injektioner/omgång · `mode: advise` · 2 keyword_rules + 2 tool_rules | marker-mekanismen |
| `~/.config/opencode/instructions/` (5 registrerade) | kunskapsordning, gnawtreewriter, gnawdriver-scope, dokubase + (repo:) GTW_INSTRUCTIONS | §4 |
| `~/.config/opencode/skills/` (9 kataloger + 2 plattforms) | §2 | |
| `~/.config/opencode/plugins/` (5 symlinks) | §3 | |

**Permissions [V]** (mekaniserade förbud): `sed -i`/`perl -i`/`dd`/`tee`/
`truncate` nekas; `rm -rf` nekas/ask; `git checkout`/`restore`/`reset`/`clean`/
`rebase`/`stash drop`/`filter-branch`/force-push nekas (M3 i konfig!); edit i
`/tmp/**` nekas (K1: hanterad temp = `gnawdriver temp`).

**MCP-servrar (10) [V]:** gnawdriver (motor2 :9300) · gnawdriver-test (:9301) ·
gnawdriver-ekobit (:8081) · gnawdriver-jobseeker (:9410) ·
gnawdriver-jobseeker-test (:9411) · gnawtreewriter (stdio) · gnawrelay
(per-projekt-nyckel via `GNAWRELAY_PROJECT_KEY_FILE`, 401 med vägledning utan) ·
dokubase (`.dokubase.db` per projekt) · dokubase-global · **memory-server
(disabled:true med `_eol` + ÅTERSTART-not — korrekt EOL-hantering, rörs ej)**.
Därtill plattformsnamnrymder: `automation` (5 verktyg; db: automation-tabellen
har 5 rader), `opencode` (9 verktyg), checkpoint-verktygen.

---

## 2. Skills-inventering (11) [V]

| Skill | Källa | Status | Användningsevidens | Granskad |
|---|---|---|---|---|
| `gnawtreewriter` | **symlink** → repo SKILL.md | levande; 50 verktyg (12-05-fixen) | nudge-markern varje edit-intent | ja |
| `gnawdriver-drive` | kopia (config) | levande; PINAD trigger på "gnawdriver\|motor2\|flow\|…" | laddades denna session | ja |
| `gnawdriver-data` | kopia | levande; datafilslära (surf/db-surf) | trigger fired denna session | ja |
| `gnawdriver-mcp-health` | kopia | levande; MCP-vägsdiagnos | ej fired denna session | ja (innehåll) |
| `gnawdriver-project` | kopia | levande; projekt/session-setup | ej fired | ja (innehåll) |
| `gnawrelay` | kopia | levande; board/ärende/förmågor | ej fired | ja (innehåll) |
| `tool-guard` | kopia | levande; **innehåller JS-kodblock — `file` felkänner den som JavaScript, den är gylvig markdown** | - | ja |
| `session-prep` | kopia | **[G] reparerad:** steg 1–3 pekade på döda `memory_*`-verktyg → GnawRelay-vägen (board_inbox / info_find / capabilities); beskrivningen uppdaterad; "Why I exist"-exemplet uppdaterat | - | ja |
| `memory-server` | kopia (källa kvar i memory-server-repots `.opencode/skills/`) | **[G] borttagen** — instruerade ~20 `memory_*`-verktyg som är EOL sedan 2026-12-01; aktivt missvisande | oanvändbar post-EOL | ja |
| `opencode`, `report` | **plattform** (shipas med OpenCode; ingen config-katalog) | levande | - | rubbad ej |

**Driftmönster [V] → [R]:** endast `gnawtreewriter` är symlinkad till sitt
repo; övriga är **kopior** som kan drifta från sina projekts källor
(lesson-16-mönstret tillämpat bara på GTW). Rekommendation: symlinka eller
generera övriga från sina repos (driftbeslut, operatören).

---

## 3. Hooks/plugins [V]

**Deployade** (`plugins/`-symlinks → gnaw-agent-addons, + GnawRelay-klienten):

| Hook | Funktion | Evidens (denna session) |
|---|---|---|
| `tool-guard.js` | blockerar osäkra bash-skrivningar; **bär GTW-nudge-texten** ("GTW could have made this edit AST-validated…"); `import { surfNudge } from "./surf-nudge.js"` | nudge firade vid flera edits |
| `gnawdriver-guard.js` | stoppar grep/sed/awk/jq/cat/rg/tail/head mot `.jsonl/.ndjson/.csv` + `~/.gnawdriver`, `sqlite3` i kommandoposition, parser-lager/pipes på driver-utdata | **stoppare 2 anrop** (db-surf-pipe; grep-pipeline) |
| `loop-guard.js` (3 dec) | nekar 3:e identiska kommandot i rad; parallell-detektor för siffror-inkrementella loopar (tröskel 10); lägesrapport + tre vägar framåt i neken | ej utlöst (inga loopar) |
| `preflight.js` | preflight_report-orienteringsmekanismen | 1 rapport denna session |
| `gnawrelay-client.js` | deployed i dokumenterad **honest off-state** (jsonc-kommentar: V2 kräver katalogpaket; identitetsmodellen hos operatören) | off enligt design |

**Registrerade i jsonc (3):** `gnaw-opencode-checkpoint` (skugg-checkpoints —
checkpoint-systemblocket i varje session), `opencode-ensure`
(llm_services :8787), `skill-triggers` (💡-marker + keyword/tool-rules).

**Källor i gnaw-agent-addons UTAN deployment (6):** `gtw-nudge.js`
(texten lever i deployade tool-guard.js — dubbelkälla, [R] enkelkälla i
addons-repot), `memory-integration.js` (död efter MemoryServer-EOL),
`surf-nudge.js` (**AKTIV** — som bibliotek via tool-guard-importen),
`hud.js`, `checkpoint.js` (ersatt av paketet), `trigger-core.js` (bibliotek).

---

## 4. Instruktioner [V]

Registrerade (5), alla injiceras i varje session:

1. `kunskapsordning.md` (12-01) — kunskapsordningen + MemoryServer-EOL-noten.
   Konsistent efter städningen.
2. `gnawtreewriter.md` — **[G] "37 MCP-verktyg" → "50"**: samma drift som
   SKILL.md-fixen i tool-auditen (siffran ägs av `integration_mcp_
   instructions_listed`). Diffen propagerade **live** i sessionsinjektionen
   (system-diff bevisad) — stark evidens att instruktionsfixar når agenter.
3. `gnawdriver-scope.md` (3 dec) — generella vs motor2-prefixade verktyg.
   Aktuell.
4. `GTW_INSTRUCTIONS.md` (repo) — auktoritativa 50-verktygstabellen,
   test-syncad.
5. `dokubase.md` — dokubase-användningsläran. Aktuell.

**[G] Borttagen:** `instructions/memory-server.md` — **oregistrerad** (stod
inte i jsonc-instructions listan) och instruerade döda verktyg; ren dödfil.

---

## 5. Användningstelemetri — vad faktiskt används [V]

- **gnawdriver** `tools-usage`: **24 548 logiska anrop** (cli 6 381, mcp 4 138,
  flow-steg 244, flow-bg 9; 14 029 äldre rader utan origin — mätningen började
  11-27). `never_used`-fönstret nämner bl a `guide`, `batch`, `verify`,
  `task`, `graphql*`, `oauth`, `todo_*` — **"fönster, inte dom"** (verktygens
  egen räkenskapsnot).
- **GTW:** `.gnawtreewriter_tool_usage.json` (per-session counters),
  `.gnawtreewriter_session.jsonl` (transaktionslogg, 2 MB),
  `.gnawtreewriter_search_log.jsonl` (misstänkta/nollträffsökningar),
  `.gnawtreewriter_metrics.json` (duplexräknare).
- **opencode.db** (16 GB, WAL): `part` 318 843 · `session_part` 32 350 ·
  `message` 79 874 · `session` 304 · `instruction_blob` 705 · `automation` 5 —
  evidenskällan för per-session verktygsanrop (auditens §8.2-baslinje).
- **dokubase:** dbs små (128 KB; GTW-projektets .dokubase.db 12 nov, global
  1 dec) — måttlig men levande användning.
- **Aktiva mekanismer denna session (fyra bevisklasser):** skill-triggers
  (>5 injektioner), tool-guard-nudge (flera), gnawdriver-guard (2 block),
  surf-nudge (1), preflight (1), checkpoint-skuggor (varje edit). Garderna är
  inte dekor — de fångar (M14).

---

## 6. Motstridigheter, överlapp, döda konfiger

| # | Fynd | Status |
|---|---|---|
| 1 | memory-server-skillen + instruktionen: döda sedan 12-01, instruerade ~20 döda verktyg | **[V][G] borttagna** |
| 2 | session-prep steg 1–3: döda `memory_*`-anrop i session-riten | **[V][G] → GnawRelay** |
| 3 | "37 verktyg" i två injicerade ytor mot test-enforced 50 | **[V][G] → 50** |
| 4 | session-prep ↔ gnawdriver-drive överlapp: pre-flight-sektionen (auth/gate/provider/spec/övervakning) är gnawdriver-körningslära | **[V][R]** bo i drive-skillen, cross-ref från session-prep |
| 5 | gtw-nudge-text i två källor (tool-guard.js deployad + gtw-nudge.js odeployad) | **[V][R extern]** enkel källa i addons-repot |
| 6 | skills var kopior utom gnawtreewriter (symlink) — driftmönster mot käll-repos | **[V][G] 2026-12-06:** doktrinen (addons README §32 "källkod i projektet, config-katalogen är runtime") generaliserad — alla 8 skills har nu git-trackade källor i ägande repo (gnawdriver `skills/` ×4, GnawRelay `skills/` ×1, addons `skills/` ×2, GTW root ×1) och deployment är per-fil-symlinks; alla 4 instruktionskopior ersatta av repo-pathsg i jsonc (GTW_INSTRUCTIONS-mönstret); tom `instructions/` borttagen. Undantag (runtime-config, måste bo i configkatalogen): opencode.json/jsonc, skill-triggers.json, cli/config/service.json. **Fynd:** GnawRelay-repot har ingen remote (lokalt-only — käll-commit `358f32f` finns ej backupad). |
| 7 | 6 `.bak`-filer i configkatalogen — underhållsbrus | **[V][R]** städa mellan sessioner |
| 8 | gnawdriver-drive-triggern pinnar vid ett enda omnämnande av "gnawdriver" — bred (fired på denna uppgift utan Motor2-arbete) men billig (400 tokens, advise) | **[V]** observation, ingen ändring |
| 9 | memory-server-MCP-posten disabled med ÅTERSTART-not | **[V]** korrekt — rörs ej |
| 10 | instructions/memory-server.md oregistrerad dödfil | **[V][G] borttagen** |
| 11 | tool-guard-skillens SKILL.md felklassas av `file` som JavaScript (JS-block i markdown) | **[V]** falskt larm — innehållet gylligt |

---

## 7. Verktygsval — rätt verktyg för rätt arbete

Kortform; full tabell med why/alternativ/risker nedan och maskinläsbar i
matrisens `task_routing`.

| # | Arbetsuppgift | Första valet | Varför lämpligast | När alternativet är bättre | Begränsningar/risker — "aldrig" |
|---|---|---|---|---|---|
| 1 | Filstruktur överblick | GTW `get_skeleton`/`analyze` | AST-nodvägar, token-effektivt (12 signaturer istället för 2 000 rader) | built-in `read` med offset/limit när rått innehåll/prosa ska bedömas | `cat` av hela filen |
| 2 | Var är X implementerat? | GTW `sense` → `code_index` | semantiskt + struktur med nämnare | gnawdriver `span --definitions` vid snabb deklarationsscan | `grep -rn` som första svar (träffar anrop/kommentarer/strängar lika gärna) |
| 3 | Textsökning i KOD | built-in `grep` | exakt text är greps domän | GTW `search_nodes` vid AST-mönster/alternering; `span` vid deklarationer | grep mot DATAFILER (guard stoppar) |
| 4 | Textsökning/läsning av DATAFILER (jsonl/csv/tsv/logg) | gnawdriver `surf` (`--contains`/`--where`/`--fields`) | räkenskap + `match:true` per post + navigerbara stora svar; `.gz` dekomprimeras | `surf --format text` för fri text; `--json-path` för punktval | grep/jq/tail mot datafiler (guard stoppar); pipes/parser-lager på driver-utdata (§34.5) |
| 5 | Läsa stor fil | built-in `read` (offset/limit) | radnumrerad, host-evidens | GTW `read_node` vid NAMNGIVEN nod; `surf --fields` för data | hel-dump utan syfte |
| 6 | Redigera KOD | GTW (`edit_node`/`quick_replace`/`quick_insert`) | syntaxgrind FÖRE skrivning + transaktions-undo | built-in `edit` vid prosa/comments-only/ostödd filtyp (policytabellen i AGENTS.md) | `sed -i`/`tee`/`dd` (permission-deny); `git checkout` av edits (M3/deny) |
| 7 | Strukturell ändring, multi-fil | GTW `insert_node`/`move_node`/`batch` | atomiskt, validerat före skrivning | enskild `edit_node` vid engångsändring | `heal` lagar balans inte struktur (M9); aldrig hunk-staging av sparade patchar utan `git apply --check` (M10) |
| 8 | Undersöka fel, loggar, körhistorik | gnawdriver (`surf`/`log-grep`/`flow-history`/`llama_processes`) | ärlig räkenskap; fysisk verklighet före register | GTW `history` vid GTW-edits; `db-surf` vid DB | tail/grep på datafiler; minnesräkning av Pass^N |
| 9 | Databaser (lokal, read-first) | gnawdriver `db-surf`/`db_find`/`db_rel` | read-only, validerat tabellnamn, FK-vandring, 16 GB-WAL hanterad | driverns tvåfas-skrivning vid skriv (plan-hash + backup + undo-journal) | `sqlite3` i skalet (guard stoppar) |
| 10 | Dokumentation som strukturerad data | dokubase (`stats` → `get_view` → `create`/`update`/`clear_dirty`) | dirty-flaggor, nivåer, relationer — docs som data | markdown-filer i repo för mänsklig prosa (GTW indexerar dem numera) | att "dokumentera" i sessionskontext eller döda minnesverktyg |
| 11 | Minne/samordning över sessioner | GnawRelay (`relay_board_*`, `relay_info_find`, `relay_capabilities`, `relay_declare_work`) | endast levande mekanism post-EOL; identitet per projekt | relay-exporten för MemoryServer-historik (`~/.gnawrelay/export/`) | `memory_*` (borttagna) |
| 12 | E2E-flöden (Motor2 m fl) | `motor2_flow_run` MCP `background:true` + `motor2_wait_events` | systemsynlig tur, postlådevakning, Pass^N i `flow_history` | — | bash/nohup/`&` (guard-regeln `flow-start-i-shell` stoppar); curl-loopar |
| 13 | Schemaläggning/upprepning | `automation.create` | cron/at/event utan att sova | — | sleep-loopar i shell |
| 14 | Webbkunskap | `websearch`/`webfetch` | — | lokal kunskap FÖRE (kunskapsordningen): relay_info_find + docs | — |
| 15 | Tunga undersökningar | subagenter (`explore`/`code-digger`/`docs-digger`/`general`) | kontextisolering, parallellism | — | att läsa hela repot i huvudsessionen |
| 16 | Checkpoint/återställning | `checkpoint`/`undo`/`restore`/`verify` (skuggsystem) | automatiska skuggor + namngivna milestones | GTW `undo` för GTW-edits (transaktionsloggen) | `git checkout`/`restore` (M3/deny) |

**Principen bakom tabellen:** varje "aldrig" ovan är inte en munkavla — den
bärs av en mekanisk gard som har fångat den klassen denna session (M14):
tool-guard (bash-skrivningar), gnawdriver-guard (datafiler/pipes/sqlite3),
permissions (git-faror, sed -i, /tmp), loop-guard (degenererade loopar),
kunskapsordningen (lokal kunskap före spekulation).

---

## 8. Översättning till arbetsmiljön

**[G] Genomfört i denna våg (driftmiljön `~/.config/opencode`, operatörens
anmodan om memory-server-resterna + små riskfria korrigeringar):**

1. `skills/memory-server/` borttagen (källan lever kvar i memory-server-repots
   `.opencode/skills/`; MCP-posten med ÅTERSTART-not orörd).
2. `instructions/memory-server.md` borttagen (oregistrerad dödfil).
3. `skills/session-prep/SKILL.md`: steg 1–3 → GnawRelay
   (`relay_board_inbox`/`relay_info_find`/`relay_capabilities`), beskrivning +
   kors-repo-regeln + "Why I exist"-exemplet uppdaterade.
4. `instructions/gnawtreewriter.md`: 37 → 50 (live-propagerad, §4).
5. Repo: `docs/tool-selection-matrix.json` → **v2** (hela miljön) + detta
   dokument.
6. **Driftkonfig-migrering (§32-doktrinen genomförd på alla ytor):** 11
   källfiler skapade i ägande repos (gnawdriver `43ddf63`: 4 skills +
   gnawdriver-scope-instruktion; GnawRelay `358f32f`: gnawrelay-skill;
   addons `f73c69e`: tool-guard/session-prep-skills + kunskapsordning;
   GTW: `docs/instructions/gnawtreewriter.md`) — 7 skill-kopior ersatta med
   per-fil-symlinks, 4 instruktionskopior ersatta av repo-pathsg i jsonc,
   tomma `instructions/` borttagen. **Live-propagering bevisad** (system-
   update: gamla pathsg "gäller inte längre", repo-pathsg injiceras).
   Undantag (machine-runtime-config måste bo i configkatalogen — OpenCode
   läser den där): opencode.json/jsonc, skill-triggers.json (pluginens
   datafil), cli/config/service.json. **[Fynd]** GnawRelay-repot saknar
   remote — koordineringsserverns källkod är lokalt-only (ej backupad).

**[R] Rekommenderat (ej genomfört — beslut krävs):**

- §6:4 session-prep/gnawdriver-drive överlappet (flytta pre-flight-sektionen).
- Skapa remote för GnawRelay-repot (backup).
- §6:7 städning av `.bak`-filer (mellan sessioner).
- En **trigger** i `skill-triggers.json` för dokubase/relay-kontext? Endast om
  ett mätt behov finns — triggerspam är dyrare än tystnad; mekanismen är
  advise + 400 tokens.
- **Viktigt ramval:** inga nya långa instruktionsdokument. Garderna + matrisen
  (maskinläsbar) + de fyra skills som redan laddas i rätt ögonblick bär
  vägledningen; det är upptäckbarhet i ögonblicket av valet, inte prosa att
  ignorera.

**Tas bort/förenklas:** memory-resterna, instruktionskopiorna, tomma
`instructions/`-katalogen (gjort). Inget mer just nu.

---

## 9. Granskningsregister

- **Skills (11/11 granskade):** gnawtreewriter, gnawdriver-drive, -data,
  -mcp-health, -project, gnawrelay, tool-guard, session-prep (ändrad),
  memory-server (borttagen), opencode + report (plattform, rubbad ej).
- **Hooks (11 källfiler, 5 deployade + 3 registrerade paket granskade):**
  tool-guard, gnawdriver-guard, loop-guard, preflight, gnawrelay-client,
  skill-triggers, gnaw-opencode-checkpoint, opencode-ensure; odeployade:
  gtw-nudge, memory-integration, surf-nudge (lib, aktiv), hud, checkpoint,
  trigger-core (lib).
- **Instruktioner (6):** 5 registrerade + 1 oregistrerad dödfil (borttagen).
- **Konfig:** opencode.json, opencode.jsonc, skill-triggers.json; 6 .bak-filer
  (räknade, ej städade — [R]).

---

## 9b. Licensinriktning (2026-12-06, operatörens etablerade standard) [V][G]

**Standarden:** MPL-2.0 — öppen men fil-nivå copyleft; ändringar i
MPL-licensierad kod ska inte kunna döljas bakom en permissiv licens (MIT).
Detta är projektstandarden sedan länge (alla Gnaw-Software-repos LICENSE +
GTW:s `Cargo.toml license = "MPL-2.0"`). **Inte ett nytt beslut** — körningen
hade saknat det.

**Verifierade fynd:**
1. Tre config-skills deklarerade `license: MIT` (gnawrelay, session-prep,
   tool-guard) — skapade jun–jul 2026, utanför alla repo-gates (driftkatalog
   har ingen commit-build/CI/sync-test), frontmatter sannolikt kopierad från
   OpenCode-skillmallar (MIT är ekosystemdefault).
2. `gnaw-agent-addons` — proveniens granskad: remote
   `github.com/Tuulikk/gnaw-agent-addons`, 52/53 commits av
   `tuulikk@gmail.com`, familjekatalogen, refererat som systerverk i GTW:s
   AGENTS.md → **vårt repo, ändringsmandat finns.** Repot hade **ingen
   LICENSE-fil alls** + package.json bar pre-rename-namnet
   (`opencode-plugins`, repo bytte namn 11-20) utan license-fält.
3. M13-vidkomst: repot bar okommitterat arbete — `tool-guard.js`
   (surf-nudge-integrationen, deployad sedan 11-27) och `loop-guard.js` +
   test + package.json-testrad (deployad sedan 12-03) var **aldrig
   committerade**. Bevisat sammanhängande (repots 5 testsviter gröna:
   72+108+64+62+21 kontroller) och committerat med ärlig härkomst.
4. MemoryServer-källans SKILL.md (memory-server-repot) saknar licensrad —
   MIT:en fanns bara i den (nu borttagna) driftkopians frontmatter.
5. Efter korrigering: **noll** `license: MIT` i skills-katalogen + alla
   `.opencode`-källor (grep-verifierat).

**Genomförda korrigeringar:**
- 3 frontmatters MIT → MPL-2.0 (driftkopior).
- addons-repot: `LICENSE` (full MPL-2.0-text, som syskonen),
  `package.json` name → `gnaw-agent-addons` + `"license": "MPL-2.0"`,
  `.gitignore` + `.gnawtreewriter_backups/` (GTW-skuggartefakter).
- M13-vågor committerade + pushade: `b308a2d` (tool-guard surf-nudge),
  `b56fe37` (loop-guard), `ef9fa33` (licens/metadata). main i sync med
  origin.

**Varför tidigare agenter inte förde vidare inriktningen (ärlig rotorsak):**
(1) filerna bor i driftkatalogen — utanför varje grind, sync-test och
M1–M14-mekanism som annars fångar avvikelser i projektfiler; (2) skill-
frontmatter har ingen mall i vår miljö som ärver projektlicensen — MIT var
kopierad default; (3) ingen licenskolumn fanns i skill-inventeringar (även
denna audits §2 saknade den till operatören frågade) — kontrollen fanns
inte, alltså utfördes den inte; (4) repos idkade standarden korrekt
(LICENSE + Cargo.toml), så avvikelsen var osynlig där man faktiskt letade.

**Hållbarhet [R]:** lägg `license`-fältet i framtida skill-inventeringar
(matrisens `skills_review` bär det nu) och överväg en grep-grind mot
`license: MIT` i deployeringskällor — liknande ERROR_CODES-sync-testet.

---

## 10. Beslut för operatören

1. **R3-nu läsning:** loop-guard (deployad 3 dec) täcker redan
   huvuddelen av R3 (≥3 identiska anrop + parallell-detektor). Kvarvarande
   delta: tvärsessions- och felklass-räkning i GnawRelay (kräver R2:s
   telemetrifält först).
2. **Addons-städning:** gtw-nudge/memory-integration/hud/checkpoint-källorna
   i gnaw-agent-addons — arkivera eller dokumentera status i det repots README
   (externt repo, ägarskap enligt M13 i det repot).
3. **Skill-symlink-mönstret** (§6:6) — driftbeslut; ger enkla källor men
   kopplar config-livslängd till repo-filer.
4. **gnawrelay-client aktivering** — väntar identitetsmodellen (session →
   projekt) enligt jsonc-kommentaren.
5. `.bak`-städning + ev. trigger-tillägg i skill-triggers.json (§8).
