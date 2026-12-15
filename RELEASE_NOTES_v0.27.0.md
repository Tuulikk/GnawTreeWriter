# GnawTreeWriter — Release Notes (v0.27.0)

**Datum:** 2026-12-15
**Typ:** Minor release (nya funktioner + två lib-synliga fälttilägg, se BREAKING)

## Sammanfattning

quick_replace svarar nu med **route-varningar** — op:en som passerar alla
grindar kan ändå vara en riskabel RUTT, och det ska sägas i svaret i stället
för att vara tyst (ägarens direktiv, docs/TOOL_CHOICE_STUDY.md §5). Dessutom:
ensam `--fix` reparerar code-index-artefakten, artefakten indexerar inte
längre sig självt, no-match-fel bär NEAR-MISS-hint, och
`usage_steering_hint` namnger rätt verktygshierarki.

## BREAKING (lib)

* `TextEditError::NotFound` fick `near_miss: Option<String>` — exhaustiva
  match-mönster utan `..` slutar kompilera. Lägg `..` i mönstret.
* `TextReplacement` fick `warnings: Vec<UsageWarning>` — exhaustiva
  struct-literaler utan `..Default::default()` slutar kompilera.

## Nytta

* **Route-varningar på `quick_replace`** (CLI stderr + MCP `warnings[]`):
  `GTW_BLOCK` (≥60 rader genom textankare), `GTW_GROWTH` (litet ankare, >3x
  utan reinsert), `GTW_NARROW` (flerträff utan `expected_matches`),
  `GTW_CHAIN` (≥3 quick_replace på filen inom 30 min, ur transaktionsloggen).
  Advisory — nekar aldrig; sanksionerade former (plain swap med
  `expected_matches`) är tysta (M14-tester).
* **`quick-replace --expected-matches N`** (CLI) — samma flagga som MCP;
  gör NARROW-rådet ärligt på båda ytorna.
* **NEAR-MISS på no-match**: feltexten säger när en whitespace-normaliserad
  variant av ankaret FINNS i filen (2026-11-11-klassen: ankare missade på
  indentering → bare retry-loops).
* **usage_steering_hint** namnger hierarkin edit_node (namngiven nod) /
  insert_node (strukturell position) / semantic_edit (avsikt) — multi-steg →
  batch; quick_insert bara för literal, unika rad-ankare.

## Fixat

* **code-index**: ensam `--fix` reparerar (tidigare exit 0 utan att skriva,
  2 mätta observationer); artefakten exkluderas ur sitt eget index — varje
  rendering landade ett steg bakom en självreferentiell fixpunkt (3 renderor
  för stabil hash); exclusioner i `generation_key` (ärlig helombyggnad).
* **mcp utan ai**: kombinationen `--no-default-features --features mcp`
  kompilerar igen + `E_SEMANTIC_SEARCH_FAILED` felkodad korrekt (2026-12-06).
* **usage-steering hint** på anchor-reinsert (2026-12-12).

## Uppgradering

Path-dep:ar (Motor2 m.fl.): uppdatera enligt BREAKING ovan, sedan
`cargo update -p gnawtreewriter` / bumpa path-versionen. Ingen datamigrering —
transaktionsloggar, stores och artefakter är kompatibla (code-index.md
regenereras en gång med `code-index . -o code-index.md` på grund av den nya
självexkluderingen).
