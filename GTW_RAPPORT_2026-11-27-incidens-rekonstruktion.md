# GTW-rapport 2026-11-27 — djupt nästlad kod-rekonstruktion i Motor2 (incidenten LFM3/:8091)

**Session:** OpenCode ses_ded94e15 (Motor2, rev c1c20629-era)
**Fil:** `Motor2/crates/motor2-server/src/resurs_heart.rs` (~1 644 rader; heart_tick
= fn nod 101, ~550 rader med nästlade loopar till >14 AST-nivåer)
**Uppdrag:** återinföra en förlorad refinement (decision-fn: `UnloadedPolicyFacts`
+ `UnloadedDecision` + `unloaded_policy_decision`) i heart_tick:s Unloaded-block,
efter att arbetskopian skadats av överlappande Edit-anrop.
**Verktygsversion:** GTW MCP i OpenCode (Code Mode-katalogen), 2026-11-27.

---

## Fynd 1 — get_skeleton ignorerar node_path (sub-träd-scoping saknas/verkar ej)

**Anrop:**
```
get_skeleton({ file_path: ".../resurs_heart.rs", node_path: "101", max_depth: 4 })
get_skeleton({ file_path: ".../resurs_heart.rs", node_path: "101.5.34", max_depth: 8 })
```
**Förväntat:** skeleton för SUB-TRÄDET under nod 101 (heart_tick) resp. 101.5.34
(if idle_minutes > 0-blocket).
**Faktiskt:** HELA filens skeleton båda gångerna (503 rader; noder från
`26 [enum_item] Attribution` till `116.x` — utanför både 101 och 101.5.34).
`node_path`-parametern hade ingen synlig effekt.

**Konsekvens:** djupa nod-vägar är omöjliga att hitta via skeleton för nästlad
kod. Jag fick istället gissa mig framåt: läste 7 kandidat-noder (101.5.34–40)
via read_node för att identifiera rätt block (101.5.34).

**Bedömning:** (b) bugg (param ignoreras) eller (c) odokumenterad begränsning.

---

## Fynd 2 — get_skeleton max_depth kollapsar djupa block; Unloaded-if:en syns aldrig

**Anrop:** `get_skeleton({ file_path, max_depth: 14 })` — filtrering på
"Unloaded" gav **0 träffar** i 503 skeleton-rader, trots att heart_tick:s
Unloaded-if-block (`if m.status == LlamaStatus::Unloaded`, med revival,
act_u-guards och decision-anrop) ligger ~8–12 AST-nivåer djupt
(source_file → fn → block → for → block → if → block → match → …).

**Förväntat:** att if-blocket eller dess anrop (t.ex. `record_heart_event`
"injekt... router_dödsdom") syns i skeleton på rimligt djup.
**Faktiskt:** expression_statement/record_heart_event-rader INOM blocket syns
(på lägre depth i andra sammanhang), men blocket självt kollapsar bort i
named_only-vyn på det djup som behövs.

**Konsekvens:** för nästlad kod kan nod-vägar inte härledas från skeleton
överhuvudtaget — jag blev tvungen att läsa sub-noder med gissnings-index
(101.5.34–101.5.40) tills rätt block hittades.

**Bedömning:** (c)/(d) — skeleton lever under förmågan för djupt nästlad kod.
Förslag: skeleton med `min_depth`+`max_depth`-fönster relativt en angiven
container-nod, och/eller "named_only=false"-läge per under-träd.

---

## Fynd 3 — search_nodes: odokumenterat svarsformat + noll träff på exakt filinnehåll

**Anrop:** `search_nodes({ file_path: ".../resurs_heart.rs", pattern: "router_dödsdom" })`
**Förväntat:** träff på noden vars innehåll innehåller strängen (den finns:
`tracing::warn!(... "router_dödsdom" ...)` i heart_tick) och/eller en
dokumenterad svarsform.
**Faktiskt:** svar = objekt nycklat `"0"…"1916"` (node-index-map) utan
träff-markering i de fält som gick att läsa; inga träff-rader. Mönstret finns
verifierat i filen (grep bekräftar). Antingen söks bara identifierare/namn
(inte nod-innehåll) eller så är svarsformatet odokumenterat.

**Bedömning:** (c) saknad funktion (content-sökning) + (b) odokumenterat svar.
Förslag: dokumentera svarsformen; lägg till `pattern_kind: "content"`.

---

## Fynd 4 — list_nodes = textdump utan spans

**Anrop:** `list_nodes({ file_path, kind: "if_expression" })`
**Faktiskt:** sträng `"Found 852 nodes\n [source_file] ...\n0 [line_comment]..."`
— nod-vägar men **utan rad-/span-information**.
**Konsekvens:** omöjligt att lokalisera noder efter källposition (t.ex.
"if_expression vid rad ~885") eller att korrelera noder mot loggrad-rader.

**Bedömning:** (d) lever under förmågan. Förslag: strukturerad utdata
(JSON-lista med path/kind/start_row/end_row).

---

## Fynd 8 — B2-detektorn fäller FALSKT POSITIVT på tuple-pattern (blockerade legitim edit)

**Anrop (2:a försöket):** `edit_node({ node_path: "101.5.34", content: <block med
`let traffic_grew = match (entry.1, act_u.total_tokens) { (Some(base), Some(t)) => t > base, _ => false };`> })`
**Faktiskt:** `Edit rejected: DUPLICATE DEFINITION detected after edit …
tuple_struct_pattern Some ×2 (var 0). Nothing written — B2-hardening class`.
Koden är legitim: två `Some(...)`-submönster i samma match-arm räknas som
"duplicerade definitioner".

**Konsekvens:** idiomatisk match fick skrivas om till nästlade `if let` för att
komma förbi — kodkvaliteten försämrades av en falsk positiv.

**Förslag:** B2 ska bara jämföra DEFINITIONER (item/fn/struct/enum/let-binding på
scope-nivå), aldrig pattern-submönster; alternativt `confirm_duplicate`-flagga.

### Fynd 8b — UTÖKAT (2026-11-27): befintlig kod i ANNAN nod blockerar legitim ändring

**Ny reproduktion, samma session:** `edit_node` på `motor2-llama/src/lib.rs`
nod 289 (`pid_file_contract_pids`) med ett tillägg av två NYA funktioner
(`process_alive_secs`, `remove_birth_cert_for_reap`) — ingen av dem innehåller
något `Ok`-mönster. Reject:

```
Edit rejected: DUPLICATE DEFINITION detected after edit: this replacement
created a second definition of the same item —
460.2.3.3.10.0.4.6.1 tuple_struct_pattern Ok ×3 (var 0).
Nothing written — B2-hardening class
```

Noden som rapporteras (460.x) är **inte** den nod som redigeras (289). Det
befintliga `Ok`×3 finns redan i filen sedan tidigare och har inget med ändringen
att göra. **Effekt: hela filen blir oredigerbar** med `edit_node` — varje försök
avvisas på grund av befintlig kod någon annanstans i trädet.

**Varför detta är allvarligare än 8:** det blockerar inte en specifik konstruktion
— det blockerar ALL redigering av filen. Arbetsvägen blev Edit-verktyget
(dokumenterad omväg, §35.2), vilket kringgår GTW:s AST-validering helt.

**Begärt av operatören (2026-11-27):** GTW-agenten ska undersöka skillnaden
mellan (a) problem som REDAN FINNS i filen och (b) problem som INTRODUCERAS av
den aktuella ändringen. En rimlig semantik:

1. Beräkna duplicate-setet FÖRE ändringen (baslinje).
2. Beräkna det EFTER.
3. Avvisa ENDAST om ändringen tillför nya duplikat (efter − före ≠ ∅).
4. Om baslinjen redan är smutsig: skriv igenom men rapportera baslinjen ärligt
   ("filen hade N befintliga duplikat innan; ändringen tillförde 0").

Utan (1)-(4) kan en enda befintlig `Ok`-arm låsa hela filen för alla agenter.

**Prioritet:** Kritisk (blockerar all kodredigering i drabbade filer).

---

## Fynd 5 — semantic_edit matchade fel nod; ingen scope-begränsning; tyst top-1

**Anrop:**
```
semantic_edit({
  file_path, query: "the Unloaded router revival and idle-policy if-block
  inside heart_tick (if m.status == Unloaded with router_model_unloaded
  revival check)", content: <komplett ny blocktext> })
```
**Faktiskt:** matchade nod **91 = `router_unload_legacy`** (confidence 0.68) —
fel nod. B2-hardeningen NEKADE skrivningen (duplicate-definition-detektion) —
**korrekt neka, och det räddade mig från ett tyst fel** (styrka, se Fynd 7).
Men: (a) fel nod som top-1-kandidat utan varning, (b) ingen möjlighet att
begränsa matchningen till ett scope (t.ex. "inom heart_tick"), (c) flera
kandidater (94, 85, 101) fanns i candidat-listan men topp-1 valdes tyst.

**Bedömning:** (c)/(d). Förslag: `scope_node_path`-parameter för semantic_edit
+ returnera top-3-kandidater med confidence i svaret.

---

## Fynd 6 (positivt — fungerande styrka) — B2 duplicate-definition-detektorn

`semantic_edit`-försöket mot fel nod NEKADES av B2-hardeningen
("DUPLICATE DEFINITION detected after edit … Nothing written"). Det förhindrade
ett tyst fel under ett redan skört tillfälle. Samma styrka sedd i tidigare
sessioner (GTW_MCP_ISSUE_LOG 2026-11-16: span-guard). Behåll och utöka till
fler op-typer.

---

## Fynd 7 (förslag på ny förmåga) — `apply_diff`/`apply_patch` med AST-validering

Under rekonstruktionen behövdes: applicera en VERIFIERAD diff (skadad version →
HEAD-version) på en fil. Vägen blev `patch` i shell — fungerade, men (a) den
går förbi GTW:s shadow-checkpoint/undo-kedja, (b) ingen AST-validering före
skrivning, (c) tool-guard klassar den som blind skrivning-risk.

**Förslag:** GTW-op `apply_diff`/`apply_patch` { file_path, diff } — validera
hunks mot aktuell parse, neka vid oklar kontext, skriv atomärt via samma
checkpoint-kedja som edit_node. Detta hade gjort HELA rekonstruktionen till en
GTW-operation (utredning → patch → validering) i stället för shell-patch.

---

## Sammanfattande bedömning

| Fynd | Klass | Prioritet |
|---|---|---|
| 1. get_skeleton ignorerar node_path | bugg/odokumenterat | Hög |
| 2. skeleton kollapsar djupa block | lever under förmåga | Hög |
| 3. search_nodes format + ingen content-sökning | saknad funktion + odokumenterat | Medel |
| 4. list_nodes textdump utan spans | lever under förmåga | Medel |
| 5. semantic_edit fel nod, inget scope, tyst top-1 | förbättring | Hög |
| 6. B2-detektorn (positivt) | — | behåll |
| 8. B2 fäller falskt på tuple-pattern | bugg (falsk positiv) | **Hög** |
| 8b. B2: befintlig kod i annan nod låser HELA filen | bugg (**kritisk** — all redigering blockeras) | **Kritisk** |
| 7. apply_diff-förslag | saknad funktion | Medel-Hög |

**Reproduktionsunderlag:** filen `resurs_heart.rs` i Motor2 (rev c1c20629-era),
nod 101 (heart_tick), nod 101.5.34 (idle-blocket), decision-sektionen och
verktygsanropen finns i OpenCode-session ses_ded94e15 (2026-11-27) och i
Motor2: `docs/INCIDENT-2026-11-26-lfm3-8091.md` + `.opencode/checkpoints/…`
(endast den KORREKTA bas-katalogen, se nedan).

---

## Bilaga: checkpoint-store-fynd (för verktygsinfrastruktur-ansvarig)

**Fynd:** auto-checkpoints skrivs till `options.directory`-baserad path
(`/…/Gnaw-Software/.opencode/checkpoints/Gnaw-Software_96833539/ses_…/`) —
INTE till `<worktree>/.opencode/checkpoints/`. En agent som söker i
worktree/.opencode hittar inget och drar fel slutsats ("Inga auto
checkpoints? Om inte så funkar inte systemet" — operatören, 2026-11-27; agenten
gjorde exakt det felet).

**Önskemål:** möjlighet att upptäcka RÄTT store utifrån faktisk session och
konfiguration — t.ex. en MCP/CLI-op `checkpoint_store` som returnerar den
aktiva bas-katalogen + projekt-id + session-id (eller att state --json
inkluderar pekaren). Undvik att agenten ska gissa katalogstruktur.
