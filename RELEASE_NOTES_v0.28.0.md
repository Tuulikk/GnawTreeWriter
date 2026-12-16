# GnawTreeWriter — Release Notes (v0.28.0)

**Datum:** 2026-12-16
**Typ:** Minor release (en ny varningssignal; bakåtkompatibelt)

## Sammanfattning

`GTW_DOC_SECTION` — den sista signalen från verktygsvals-studiens tabell
(docs/TOOL_CHOICE_STUDY.md). Ett **flerradigt dokumentblock** via textankare
i ett rubrikstrukturerat `.md`/`.markdown`-dokument varnas nu: sektioner är
adresserbara med rubriktext (`locate { name: rubrik } → edit_node`), så
blocket har en namngiven hemmaadress som textankaret saknar.

## Nytta

* `quick_replace`-svaret (CLI stderr + MCP `warnings[]`) får koden
  `GTW_DOC_SECTION` när: filen är `.md`/`.markdown`, ersättningen är ≥ 3
  rader, och dokumentet har rubrikrader.
* En-rads-swaps och icke-md-filer förblir tysta — sanksionerade former skjuter
  inte på risklagret (M14-test: `markdown_block_warns_doc_section_but_plain_swap_and_rs_stay_silent`).
* Advisory som tidigare — nekar aldrig.

## Bakgrund

Live-klass från en agentsession 2026-12-15: dokumentredigeringar gjordes via
textankare trots PAYLOAD-varningar. Med alla sju signalerna från studiens
tabell levererade (BLOCK/GROWTH/NARROW/CHAIN/DOC_SECTION + NEAR-MISS-hint +
hint-hierarki) är risklagret komplett på quick_replace-vägen.

## Uppgradering

Ingen brytning, ingen migrering. Övrigt i den här versionen: code-index-
artefakten är omgenererad (självexkluderande render sedan 0.27.0).
