# Sense-kalibrering efter omindexeringen — mätt, inte justerad

**Fråga:** efter omindexeringen fungerar `sense` (6/6 frågor med träffar), men varje
parafrasfråga flaggas `Low confidence: best cosine 0.62 < 0.72`. Är tröskeln fel,
eller är flaggan korrekt?

**Svar: flaggan är korrekt.** Tröskeln ändras inte. Detta dokument bevarar mätningen
så att nästa session inte "fixar" den av kosmetiska skäl.

---

## 1. Vad tröskeln vilar på

`SENSE_ANSWERABLE_COSINE = 0.72` (`src/llm/gnaw_sense.rs`) mättes 2026-11-11 mot ett
eval-set (`evals/sense_positives.json` 50 st, `evals/sense_negatives.json` 18 st) med
just bge-base-en-v1.5:

| topp-cosine | positiv (50) | negativ (18) |
|---|---|---|
| min | 0,586 | 0,505 |
| p50 | 0,758 | 0,622 |
| max | 0,927 | 0,714 |

Seten **överlappar** (separation −0,127). Ingen enskild siffra kan avgöra; 0,72 ligger
över negativ-maximum med marginal och valdes för att föredra *"overifierad"* framför
*"självsäkert fel"*. Priset är dokumenterat: 12 av 50 sanna frågor läses som
overifierade (24 %).

## 2. Min oberoende mätning mot den omindexerade storen (2026-11-27)

Samma binär, samma store (16 236 BGE-vektorer, 484 filer, norm 1,0):

| grupp | n | min | median | max |
|---|---|---|---|---|
| A. verbatim/nära symbolnamn | 4 | 0,64 | 0,68 | 0,74 |
| B. parafras (agentens faktiska fall) | 5 | 0,61 | 0,66 | 0,68 |
| C. osammanhängande (kontroll) | 4 | 0,50 | 0,53 | 0,56 |

**Tolkning, ärligt:** min kontrollgrupp C var för *lätt* för att bevisa något — dess
max 0,56 ligger långt under eval-setets negativ-max 0,714. Att sänka tröskeln till
t.ex. 0,60 på grundval av C vore att kalibrera mot fel population: eval-setets negativ
når 0,714, alltså skulle 0,60 släppa igenom dem. **Mätningen ger inget stöd för att
ändra 0,72**, och en sänkning vore precis den kosmetiska justering ägaren varnat för.

Det som *är* värt att veta: parafrasfrågor landar systematiskt i överlappszonen
(0,61–0,68). Det är inte ett fel i indexet — det är cosinus begränsning, dokumenterad
sedan 2026-11-11.

## 3. Signalen är maskinläsbar på båda ytorna

Flagsan är inte bara en CLI-rad. Mätt över MCP:

```json
{"case": "paraphrase",      "answerable": false, "cosine_threshold": 0.72, "top_cosine": 0.62}
{"case": "absent_concept",  "answerable": false, "cosine_threshold": 0.72, "top_cosine": 0.53}
```

En agent kan alltså läsa `search_quality.answerable` och `cosine_threshold` och själv
avgöra — den behöver inte tolka engelsk prosa. Att **båda** får `false` är den
kalibrerade sanningen: cosinus kan inte skilja en nära-miss från ett frånvarande
begrepp, och det är därför fältet rapporteras i stället för att avgöra.

## 4. Vad en agent ska göra med flaggan

`answerable: false` betyder **overifierad ingång**, inte "inget finns". Kedjan är:

1. `sense` → kandidater (även vid `answerable: false` — 10 träffar levererades)
2. `read_node` på den mest lovande kandidaten → **verifiera med källkod**
3. först då är påståendet ett resultat

Det är samma disciplin som gäller överallt i GTW: ett verktygssvar är en hypotes,
kompilatorn/källkoden är facit.
