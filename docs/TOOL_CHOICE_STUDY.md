# Studie: verktygsval i GTW-indexerade projekt — GTW vs gnawdriver, grep, sed och övriga

**Datum:** 2026-12-15 (andra passet — omstöpt efter ägarens korrektioner samma dag)
**Syfte:** underlag för skill-, nudge- och GTW-interna förbättringar. Pass 1 hade
två fel som ägaren rättade: (1) frågetypstabellen underskattade överlappen —
grep-användning *inuti redigeringsarbetsflöden* är en reell zon där GTW kan vara
alternativet; (2) missbruk med quick_replace reducerades till "kedjor" — PAYLOAD
i ett enda anrop är en egen riskfaktor, och `quick_insert` är inte automatiska
alternativet.
**Evidensbas:** `GTW_MCP_ISSUE_LOG.md`, `src/core/text_edit.rs`
(usage_steering_hint 2026-12-12), `gnaw-agent-addons/gtw-nudge.js` + `tool-guard.js`
(detektorn `gtwQuickNudge`, implementerad 2026-12-15, tester 34/34 gröna),
telemetri (`.gnawtreewriter_tool_usage.json`, gnawdriver `tools-usage`).

---

## 1. Sammanfattning (pass 2)

1. **Frågetypen ger första ordningen — men inuti ett pågående redigeringsarbete
   konkurrerar grep och GTW direkt.** Grep-loopen ("hitta nästa ställe som
   redigeringen ska göras på → redigera → sök igen, eftersom förra sökningen
   blev oaktuell när redigeringen ändrade strukturen") är en verklig och ofta
   rimlig vana. Det är exakt där GTW verktyg borde kunna vara alternativet:
   en `code_index`-fråga (`items`/`impact`) ger redigeringsställena per symbol
   i EN iteration — med struktur (definition vs anrop) och påverkansbild som
   grep saknar. Vilkoret och priset finns i §2.5.
2. **Missbruk med quick_replace är fel RUTT med tre oberoende faktorer** —
   inte bara serier: (a) **PAYLOAD** — en stor nytolkning genom ett textankare
   är riskabel i ett enda anrop: ingen nod-identitet, inget `expect_name`-skydd,
   spridningsradie från ett litet ankare; (b) **SERIE** — kedjor som bygger
   block inkrementellt (incidentklassen bakom hinten 2026-12-12); (c) **ANKARE**
   — flerträff, whitespace-spröda, prefix-splice. Och: **`quick_insert` är INTE
   automatiska svaret** när quick_replace känns fel — det har egna felformer
   (rad-regex-ankare, insert-after-semantik, dubblett vid retry). Hierarkin för
   block: `edit_node` → `insert_node` → `semantic_edit` → `batch`; quick_insert
   bara för literal, unika rad-ankare.
3. **Tre lager behövs och de ser olika saker.** GTW ser anropets *innehåll*
   (ankare/payload/träffar) på alla värdar och CLI:er. Addons ser *anropsflödet*
   — sedan 2026-12-15 även inuti Code Mode (`execute`-kodens text). Skillen ger
   kunskap före första anropet. Ingen ersätter någon.

---

## 2. Ytor och ägarskap

| Fråga | Rätt ägare | Fel väg (och varför) |
|---|---|---|
| "Var är X implementerat?" (utan filnamn) | GTW `sense` → `code_index` | `grep -rn` — hittar anrop, kommentarer och strängar lika gärna som definitionen |
| "Vad påverkas om jag ändrar X?" | `code_index --impact` | gissa eller läsa hela repot; obs nämnaren (`graph_coverage`) |
| "Var finns NÄSTA redigeringsställe?" (i en pågående edit-uppgift) | `code_index items/impact` — se §2.5 | mekanisk grep-loop per iteration |
| "Vad innehåller filen?" (struktur) | `get_skeleton` / `code_index items` | `cat`/hel-dump — kontextkostnad utan struktur |
| "Finns den här TEXTEN?" (strängliteral, config-nyckel, format) | grep | `sense` för ren textexistens är overkill — grep ÄR rätt |
| Datafil (jsonl/csv/db/logg) | gnawdriver `surf`/`db-surf` | grep/sed/jq/tail/cat, sqlite3 i skalet (garden stoppar — verktyget är svaret) |
| Flödesstart, E2E, evidens | gnawdriver MCP (`motor2_flow_run` m.fl.) | curl/python-loopar, bash-background (dödar flödet) |
| Ändra namngiven nod | GTW `edit_node` (expect_name) | edit/write — ostrukturerad matchning, ingen validering |
| Avsikt utan nod-sökväg | GTW `semantic_edit` | gissad nod-sökväg |
| Strukturell insättning | GTW `insert_node` | quick_replace anchor-reinsert (varnas sedan 2026-12-12) |
| Medveten multi-site literal-sweep | GTW `quick_replace` (EN anrop, `expected_matches`) | N separata edits — quick_replace ERSÄTTER ALLA per design |
| Koordinerad multi-fil-ändring / flera edit-steg | GTW `batch` (atomisk rollback) | sekventiella enskilda skrivningar |
| Filtyp GTW ej stödjer / ren prosa | edit/write | GTW-anrop på ostödd filtyp |
| sed -i / python / dd / tee på projektfiler | **aldrig** (M2, tool-guard) | — |

### 2.5 Överlappszonen: grep inuti redigeringsloopen (pass-2-tillägg)

Mönstret: agenten grep:ar → redigerar → grep:ar igen — den andra sökningen
behövs för att redigeringen ändrade strukturen och förra träfflistan är
oaktuell. Ibland ligger flera redigeringar nära varandra. Detta är
*arbetsflödes*-överlapp, inte frågetyps-overlapp, och här är GTW ett reellt
alternativ:

- **GTW-vägen:** `code_index kind=items` (eller `impact` på symbolen) ger
  redigeringsställena som struktur — med `query_status.index_stale` som
  ärlighet. Efter egna redigeringar: inkrementell refresh (`--db`) är billig;
  `meta.index_stale: true` betyder att svaret gäller ett gammalt träd.
- **Grep-vägen är fortfarande rätt** när frågan är textexistens i ögonblicket
  (config-nyckel, strängliteral, format): grep läser alltid aktuella byte,
  kostar inget index-underhåll och har ingen stale-fråga.
- **Beslutregel:** söker du nästa *site* för en edit-uppgift på en känd symbol
  → en GTW-strukturfråga först, följ listan (och refresha när index_stale);
  grep per iteration är kostnaden du betalar för att se icke-träffar som
  kommentarer och strängar. Verifierar du att en viss text *finns* → grep.
- **Ärlig avvägning:** grep är alltid färsk men brusig och per-iteration;
  GTW är strukturerad men kräver refresh-disciplin. I uppgifter med 3+ förväntade
  redigeringsställen på samma symbol vinner GTW-vägen sammanlagt; engångssök
  efter text vinner grep.

---

## 3. quick_replace: fel rutt har tre oberoende faktorer

**Sanksionerade former (tysta, dokumenterade):**
1. Ren swap (rename, värdebyte) — ankaret försvinner, ersättningen innehåller det inte.
2. Whole-node-rewrite med liten delta: ankare > 200 byte — dokumenterad styrka.
3. Medveten multi-site-sweep ("ändra 65 call sites") — ETT anrop ersätter ALLA,
   med `expected_matches` som intentionell räknare.

**Fel-rutt-faktorerna (med evidens):**

| Faktor | Beskrivning | Evidens | Fångas i dag av |
|---|---|---|---|
| F1 PAYLOAD | stor nytolkning via textankare, ETT anrop: ingen nod-identitet, inget expect_name-skydd | "small anchors + >3x growth is the flagged class"; block > ~60 rader har ingen skyddsnivå alls | addon-nudge `GTW-PAYLOAD` (2026-12-15); GTW-intern signal föreslås (§5) |
| F2 SERIE | kedjor: inkrementellt blockbyggande på samma fil | 2026-12-12: hel session byggde funktioner via anchor-reinsert; 336-radsexplosionen | addon-nudge `GTW-KEDJA` (2026-12-15); GTW-intern kedjeräknare föreslås |
| F3 ANKARE | flerträff ("ALLA" ointentionellt), whitespace-spröda ankare, prefix-splice | fynd 3/4/7 (tyst no-op-eran), 2026-12-11 whitespace-ankare | no-match nekar högljuddt; `expected_matches` finns men används sällan; förhandsvarning saknas |
| F4 PARSE-OK ≠ INTENT-OK | valideringen släpper igenom semantiskt fel uttryck | issue-loggen (validering godkände fel uttryck) | valideringsgrinden — korrekt men räcker inte; risklager är svaret |

**Nyckelinsikt (pass 2):** F1 skiljer sig principiellt från F2 — en rutt kan
vara fel redan i det första anropet. Därför naggar payload-detektorn direkt,
utan tröskel, medan kedjan naggar från fjärde anropet. Och hierarkin i nudgarna
namnger medvetet INTE quick_insert som automatik: dess egna felformer
(per-rad-regex-ankare, insert-after, dubblett vid retry) gör den rätt bara för
literal, unika rad-ankare.

---

## 4. Spår 1 — skill/nudge (status: huvuddelen implementerad 2026-12-15)

### 4.1 gtw-nudge: `gtwQuickNudge` — IMPLEMENTERAD
Ny detektor i `gnaw-agent-addons/gtw-nudge.js`, wirad i `tool-guard.js:s`
`execute.after` (event.tool === "execute" → anropen syns som text i
`input.code`). Två triggers:
- **`GTW-PAYLOAD`** — new_string ≥ 60 rader eller ≥ 3000 byte, naggar direkt.
- **`GTW-KEDJA`** — 4:e quick_replace/quick_insert på samma fil inom 30 min
  (rullande fönster, per fil; quick_insert räknas med; okänd fil-path är egen
  hink). Tröskelvärdena är arbetshypoteser från incidentmönstret — mät mot
  issue-loggens fall innan de låses (M7).
Båda: advisory, debounce 6 h per fil, journalerad som `gtw-quick-nudge`.
Meddelandena namnger edit_node/insert_node/semantic_edit/batch — aldrig
quick_insert som automatik — och nämner `expected_matches`.
Tester: `gtw-nudge.test.mjs` 34/34 (payload, kedja, fönster, per-fil-isolering,
prioritet payload>kedja, debounce).

### 4.2 Beslutstabellerna — UPPDATERADE
- `SKILL.md` quick_replace-raden: fel-rutt-tecknen (payload > ~60 rader,
  ≥ 3 quick_edits på en fil) → edit_node/insert_node/semantic_edit/batch;
  quick_insert inte automatik.
- `GTW_INSTRUCTIONS.md`: ny bullet **"Rutt, inte bara verktyg"** med samma tre
  faktorer + `expected_matches`.

### 4.3 Nudge-metafynd (live, 2026-12-15)
Under pass 1 avfyrade gtw-nudge på `write` av en **helt ny** markdown-fil —
där locate-→-edit_node-tipet är meningslöst (inga noder finns än; `scaffold`
är rätt ord). Förfining: skilj create från modify i nudgen.

### 4.4 loop-guard: oförändrad — medvetet
Identiska loopar (3:e) och siffer-inkrementella (10:e) redan täckta.
quick_replace-kedjor är text-varianta; att sänka DIGIT_THRESHOLD vore falska
positiva på legitim paginering. Rätt hem är 4.1 och spår 2.

---

## 5. Spår 2 — GTW-intern riskvarning ("funkar, men är riskabelt") — EJ implementerat

### 5.1 Design (oförändrat från pass 1)
- **Separerad från valideringen.** Valideringen gate:ar SÄKERHET (parse före
  skrivning — nekar). Risklagret steer:ar ANVÄNDNING (advisory — aldrig nekar,
  principen från 2026-12-12-hinten).
- **I delad kärna** (`core::text_edit`) så CLI och MCP inte driftar.
- **Svarstyp:** `warnings: [{ code, message, suggestion }]` i MCP-svaret,
  stderr på CLI.
- **Räknare:** transaktionsloggen + sessionsstat räcker — GTW vet verktyg, fil
  och ordning.
- **Konfig:** `warnings: warn | quiet | strict` (default warn); strict nekar
  utan ack-parameter.
- **Ärlig redovisning (K1/M14):** avfyrade varningar till metrics; `doctor`
  redovisar per session. Tystnad ska kunna skiljas från "0 anrop".

### 5.2 Signal-tabell (v1)

| Kod | Villkor | Förslag i svaret |
|---|---|---|
| `GTW_CHAIN` | ≥ 4:e text-skrivning på samma fil i sessionen | batch / edit_node |
| `GTW_GROWTH` | ankare ≤ 200 B, ersättning > 3x, EJ reinsert (F1-komplement till hinten) | edit_node på omslutande nod / insert_node |
| `GTW_BLOCK` | ersättning > ~60 rader oavsett ankare (F1) | edit_node/scaffold |
| `GTW_NARROW` | occurrences > 1 i preview och `expected_matches` ej satt (F3) | sätt expected_matches eller förträng ankaret |
| `GTW_NEAR_MISS` | 0 träffar men whitespace-normaliserad match finns (F3) | "menade du X (skillnad: mellanrum)?" |
| `GTW_DOC_SECTION` | .md-edit via quick_replace där rubrikmönster finns | locate på rubriktext → edit_node |

Pass-2-tilägg: **usage_steering_hint:s text bör ses över** — den namnger i dag
quick_insert först för appends; hierarkin (edit_node/insert_node först,
quick_insert bara literal+unique) gäller där också. Ändringen är en
strängändring i delad kärna + testjustering.

### 5.3 M14-krav på varje signal (oförändrat)
1. test som avfyrar den på EXAKT incidentklassen ur issue-loggen,
2. en trigger som gör att den faktiskt körs (default warn + doctor-rapport),
3. icke-tom default-yta (0 varningar på 0 anrop får inte se ut som hälsa).

---

## 6. Spårens ansvarsfördelning (uppdaterad)

| Lager | Ser | Fångar | Begränsning |
|---|---|---|---|
| Skill/instruktioner | inget — läses före anrop | första missbruket (orientering) | ingen tvångskraft |
| GTW risklager (5) | anropets INNEHÅLL: ankare, payload, träffar — på ALLA värdar/CLI:er | F1, F3, F4 per anrop | ser inte edit/grep/cat-val |
| gtw-nudge/addons (4) | anropsflödet över verktygsgränser — sedan 2026-12-15 även inuti execute-kod | F1, F2 (payload + kedja) i OpenCode-sessioner | bara denna session/daemon, grov mätning ur kodtext |

Alla tre behövs: skillen förebygger, GTW varnar per anrop oavsett värd (och
exakt, eftersom den har parametrarna), nudgen ser mönstret över verktygsgränser.

---

## 7. Status och prioritering

1. **Klart 2026-12-15:** `gtwQuickNudge` (payload + kedja) i addons, wirad och
   testad 34/34; SKILL.md- + GTW_INSTRUCTIONS.md-rader; denna studies andra pass.
2. **Klart 2026-12-15 (efterföljande pass):** GTW-interna signaler v1 i
   delad kärna (`usage_warnings` i `text_edit.rs`): `GTW_BLOCK`,
   `GTW_GROWTH`, `GTW_NARROW`, `GTW_CHAIN` (transaktionsloggen) +
   NEAR-MISS-hint på no-match + hint-textens hierarki (edit_node/insert_node
   först, quick_insert bara literal+unique). CLI stderr + MCP `warnings[]`;
   CLI `--expected-matches`. M14 per signal; sanksionerade former tysta.
   `strict`-läge är fortfarande ogjort; `GTW_DOC_SECTION` levererad 2026-12-16.
3. **Senare:** strict-läge + config, tröskelmätning mot issue-loggen,
   create-vs-modify i gtw-nudge (4.3).

## 8. Öppna frågor

- Trösklar MÄTTA 2026-12-15 + FÖRBÄTTRAD 2026-12-16: kedjeincidenterna i
  issue-loggen ligger långt över 4 (2026-12-12-sessionen byggde funktioner via
  anchor-reinsert en hel session; 336-radsexplosionen) — men MOTDATA samma dag:
  4 kirurgiska small-swap quick_replace på EN fil (legitimt) triggade KEDJA.
  Lösning: räkningen är nu INTENT-MEDVETEN — swaps med `expected_matches`
  (deklarerad intent) räknas inte, bara odeklarerade (addons 42b60a9 + GTW
  `[expected:N]`-markör i cd2b867). M7: nämnaren är odeklarerade skrivningar
  per fil per uppgift.
- BATCH ATOMISKITET: LÖST-DOKUMENTERAD 2026-12-16. En CoT-session ville göra
  4 kirurgiska literal-swaps atomiskt men hittade inte `batch`-specens
  `replace_text`-op (delar quick_replace-kärnan; optional `expected_matches`
  per fil — mismatch nekar HELA batchen; BATCH_USAGE.md "replace_text").
  `batch --help` nämnde inte spec-operationerna → fixat i help-texten
  (cd2b867). Facit till agenten: ONE batch med 4 replace_text-ops = den
  atomära vägen, och den deklarerade intenten tystar kedjevarningen.
- GTW_NEAR_MISS: LÖST 2026-12-15 (efterföljande pass) — suggestion byggs in
  i no-match-neken (NEAR-MISS-hint), inte som separat varning.
- GTW_DOC_SECTION: LÖST 2026-12-16 (flerradigt md-block + rubriker → varning;
  en-rads-swaps och .rs tysta, M14-test). `strict`-läget (warn|quiet|strict-
  konfig) är fortfarande ett öppet policy-beslut — v1 är advisory enligt design.
- Registrering i GnawRelay görs med denna version (kunskapsordningen:
  lärdomar ska vara återfunna).
