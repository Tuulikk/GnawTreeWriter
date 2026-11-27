# Sense och Code Index — arkitektur och rotorsak

**Datum:** 2026-11-27 · **Fråga:** varför saknar `sense` projektindex i Motor2 när
Code Index är aktuellt och modellerna är installerade?

**Svar i en rad:** Motor2:s vektorkälla innehåller **7 633 vektorer som aldrig kom
från en BGE-indexering** — de är migrerade från det gamla ModernBERT-lagret
(onormaliserade, norm ≈ 24) — och `model_info`-raden skrevs aldrig eftersom
migreringen inte hittade någon `model_info.json`. Gaten läser `model_info`, ser
ingenting, och säger "inget index". Vektorerna *finns*, men de är av fel sort.

Allt nedan är mätt i denna session om inte annat anges.

---

## 1. Vad Sense faktiskt gör idag

`sense` har två lägen (`src/llm/gnaw_sense.rs:292-350`):

| Läge | Villkor | Vad som händer |
|---|---|---|
| **Zoom** | `file_path` angivet | Parsar den filen, embeddar dess noder JIT, cosine mot frågan. **Kräver inget projektindex.** |
| **Satellit** | `file_path` utelämnat | Läser HELA projektets `embeddings.db` in i minnet (`load_project_index`), embeddar frågan, cosine mot varje rad, rerank. **Kräver projektindex.** |

Före satellitläget finns en **gate** i CLI-vägen (`src/cli.rs:3563-3575`):

```rust
let model_info = index_mgr.get_model_info()?;
let has_index = if let Some(info) = &model_info { info.dimension > 0 } else { false };
if !has_index { /* "No semantic index found" + prompt */ }
```

Gaten tittar **bara** på `model_info.dimension`. Den tittar inte på om
`embeddings`-tabellen har rader.

## 2. Vilken information Sense behöver

| Behov | Källa | Var |
|---|---|---|
| En vektor per nod | `embeddings(file_hash, file_path, node_path, content_preview, vector)` | `<projekt>/.gnawtreewriter_ai/index/embeddings.db` |
| Vilken modell som byggde vektorerna | `model_info(id, model_name, dimension, created_at)` | samma DB, **en rad** |
| Frågevektorn | `AiManager::load_model(Bge)` + `get_query_embedding` | `<projekt>/.gnawtreewriter_ai/models/bge-base` **eller** `~/.gnawtreewriter_ai/models/bge-base` |
| Filen måste finnas | read-time-filter i `load_project_index` (rad 238) | arbetskoden på disk |
| Grafkanal (valfri) | `code_index.db` | `<projekt>/.gnawtreewriter_ai/code_index.db` |

Modellerna är på plats: `ai status` visar `bge-base-en-v1.5 ✅ (global)` och
`lfm25 ✅ (global)`. Den gamla model-cache-buggen är alltså fixad.

## 3. De fyra lager som blandas ihop

Detta är kärnan i förvirringen — **fyra separata system** med olika syfte, olika
lagring och olika livscykel:

| Lager | Fråga den svarar på | Lagring | Byggs av |
|---|---|---|---|
| **Sense / vektorindex** | "vilken kod handlar om X?" (semantiskt, tål synonymar) | `index/embeddings.db` (SQLite, BLOB-vektorer) | `ai index` / `index_project` |
| **Code Index / strukturlager** | "var ligger symbol X, och vad beror på den?" (exakt, graf) | `code_index.db` (SQLite: entities, items, relations) + `code-index.md` | `code-index --db` |
| **Strukturell sökning** | "vilka noder innehåller strängen X?" | ingen lagring — parsar filen | `search_nodes` / `list_nodes` |
| **Grafkanal (relations)** | "vem anropar X?" | `code_index.db` relationstabeller | `index_relations` |

De är **oberoende**: Code Index kan vara färskt (det är det — `code_index.db` är
43 MB, uppdaterad 27 nov 02:16) medan vektorindexet är dött. Att Code Index
fungerar säger alltså **ingenting** om Sense. Det var den sammankopplingen som
saknades i frågan.

## 4. De 128 `.migrated`-filerna — exakt vad de är

`SemanticIndexManager::migrate_legacy_json` (`src/llm/semantic_index.rs:287-355`):

1. Läser alla `<file_hash>.json` i `index/` (det gamla formatet: en JSON-shard per
   fil med `{file_path, node_path, content_preview, vector}`).
2. `INSERT OR REPLACE` in dem i `embeddings`-tabellen.
3. Byter namn på varje shard till `<file_hash>.json.migrated` — **för att
   migreringen ska vara idempotent**, inte för att radera något.

**Vart informationen tog vägen:** in i `embeddings.db`. Mätt:

```
distinct file_hash i db:      127
.migrated-shards:             127
db-hashar som finns i shards: 127
db-hashar som INTE är shards:   0
```

Och en enskild rad jämförd byte för byte:

```
db-rad:        f389e80829929b24 crates/motor2-llama/src/resurs.rs:12  dim=768  norm=27.24
legacy-vektor: samma shard, samma nod                                  dim=768  norm=27.24
identisk: True
```

**Slutsats:** `embeddings.db` i Motor2 är **100 % migrerad legacy-data**. Ingen
BGE-indexering har någonsin skrivit en rad där.

## 5. Varför Sense inte kan använda den

Två oberoende hinder, båda mätta:

### 5a. Gaten läser `model_info` — som är tom

`model_info` har **0 rader** i Motor2 och **1 rad** i GTW-repot (som fungerar):

```
Motor2  model_info rows: 0   -> gaten säger "no index"
GTW     model_info rows: 1   -> gaten släpper igenom, sense svarar
                        (bge-base-en-v1.5, dim 768, 2026-11-11)
```

`save_model_info` anropas **bara i slutet av en lyckad indexeringsrunda**
(`src/llm/project_indexer.rs:147-151`) och bara `if let Some(dim) = dimension` —
dvs. bara om minst en fil faktiskt embeddades. Migreringen skriver `model_info`
endast om `model_info.json` finns (`semantic_index.rs:328`). I Motor2 finns ingen
`model_info.json` (varken som fil eller `.migrated`) — alltså förblir raden tom,
och gaten stängd, trots 7 633 vektorer.

**Bevisat kontrafaktiskt:** kopierade Motor2:s store till en scratch-katalog,
lade till EN `model_info`-rad, och gaten öppnade — `sense` sökte i stället för att
neka:

```
BEFORE: 🧠 GnawSense requires a project index for project-wide search.
AFTER:  🧠 GnawSense is thinking about: …  (ingen prompt, sökning körs)
```

### 5b. Vektorerna är av fel sort — även med öppen gate blir det 0 träffar

Med gaten öppen svarar Sense fortfarande "No relevant results". Orsaken är
modellmismatch, och den är mätbar i vektorformen:

```
                    norm (min/median/max)     värdeintervall
GTW (fungerar)      1.00 / 1.00 / 1.00         [-0.31, 0.15]
Motor2 (svarar ej)  23.86 / 24.04 / 30.37      [-20.34, 18.17]

Motor2-rader med norm ≈ 1: 0 av 7633
```

`bge_embed` (`src/llm/ai_manager.rs:610-629`) **L2-normaliserar** varje vektor
(rad 627-628: `cls.broadcast_div(&norm)`). En äkta BGE-rad har därför alltid
norm 1,0. Motor2:s rader har norm ~24 — de kan inte ha kommit från `bge_embed`.
De kommer från det gamla ModernBERT-lagret (mean-pooled, onormaliserad), vilket
också förklarar varför shardarna är identiska med legacy-filerna (§4).

Cosine-similarity normaliserar visserligen bort normen matematiskt, men
**riktningarna** är producerade av en annan modell: en BGE-frågevektor och en
ModernBERT-dokumentvektor ligger i olika rum. Rankningen blir brus. Det är samma
klass som `store_model_mismatch` varnar för (`semantic_index.rs:99-117`) — men
den vakten kan inte larma, eftersom den läser just den `model_info`-rad som
saknas.

**De två felen döljer varandra:** utan `model_info` säger systemet "inget index"
(ärligt men felaktigt), och med `model_info` hade det sagt "träffar" och gett
brus. Ingen av vägarna avslöjar att vektorerna är från en pensionerad modell.

### 5c. Bevisat med mätning: vektorerna är INKOMPATIBLA, inte bara ostämplade

Efter åtgärden (fem tillstånd) rapporteras Motor2 som `OriginUnknown` och är
sökbart. Men "sökbart" är inte "användbart", så kompatibiliteten mättes i stället
för att antas:

**Direkt mätning — samma text, två kanaler `[M]`:**

```
zoom (färsk BGE på båda sidor)      -> 0.85, rätt nod rankad först
      "decide_idle_unload" i resurs.rs

satellit (de lagrade vektorerna)    -> 0 träffar för samma fråga
      "idle unload decision when no requests are in flight"
```

Samma modell, samma kod, samma fråga. Zoom fungerar perfekt (0,85); den lagrade
storen ger noll. Det är inte en svag rankning — det är två olika vektorrum.

**Systematisk mätning — `doctor` `[M]`:**

```
⚠️ [ai_runtime] semantic_store — Store is NOT compatible with the current
   embedder: mean cosine 0.039 over 8 sampled row(s) — identical text would
   score near 1.0 in a matching space. Stored vectors have mean norm 27.32
   (a normalised embedder gives ~1.0). 7633 vectors across 127 files are
   present but produced by a DIFFERENT model, so ranking them against a
   current query would be noise. Reindexing is the only fix, and this
   measurement is the justification.
```

Mean cosine **0,039** över 8 prover. Identisk text i ett matchande rum scorer
~1,0. Det finns inget tolkningsutrymme: vektorerna kommer från en annan modell.

**Detta gör omindexering till en motiverad åtgärd**, inte en gissning — och
därför är den inte gjord än: den ska beslutas av ägaren med detta som underlag.

**Vad som bevaras:** ingenting raderas eller skrivs om. `verify_store_compatibility`
läser bara (embeddar 8 rader i minnet, skriver inget). Om ett projekt visar sig
kompatibelt kan varningen clearas utan åtgärd — det är därför verifieringen finns
och inte en hårdkodad "reindex".


## 6. Använder Sense äldre lagringsvägar?

Delvis, och det är kvarlevan som biter:

| Mekanism | Status | Kommentar |
|---|---|---|
| Per-fil JSON-shards (`<hash>.json`) | **pensionerad**, migreras automatiskt | shardarna ligger kvar som `.migrated` (ofarligt, men 128 filer skräp) |
| `model_info.json` (JSON-fil) | kvar som **legacy-fallback** i `get_model_info` (rad 167-172) | om den finns läses den — men migreringen skriver bara DB-raden om filen finns, vilket är cirkulärt |
| `embeddings.db` (SQLite) | **aktuell** | WAL-läge |
| ModernBERT-vektorer i `embeddings` | **pensionerade men levande** | inget versionsfält på raden; bara `model_info` skiljer dem — och den saknas |

Det finns alltså **ingen per-rad-proveniens**: en vektor bär inte vilken modell som
gjorde den. Hela storen antas vara homogen, och `model_info` är det enda som säger
vilken. När den raden saknas går det inte att skilja en färsk BGE-rad från en
gammal ModernBERT-rad — vilket är precis vad som hänt i Motor2.

## 7. Hur indexering, migrering och redigering hänger ihop

```
ai index / index_project
  └─ ProjectIndexer::index_project
       ├─ walk: för varje fil
       │    ├─ has_content_hash(file, source)?  -> hoppa över om oförändrad
       │    └─ embedda noder (bge_embed_batched, L2-normaliserad) -> save_index
       ├─ prune_missing_files()          (rader för borttagna filer)
       └─ save_model_info(model, dim)    <-- BARA här, BARA vid lyckad runda
```

- **Redigering:** `edit_node`/`edit` rör **inte** vektorindexet. `has_content_hash`
  gör att nästa `ai index` bara embeddar ändrade filer (inkrementellt).
- **Läsning:** `load_project_index` kastar rader vars fil inte längre finns
  (read-time-filter, rad 238) — så ett inaktuellt index degraderar *tyst* till
  färre träffar i stället för att ljuga.
- **Migrering:** körs varje gång `load_project_index` öppnar DB:n, men är
  no-op efter första gången (inga `.json` kvar).

**Glappet:** en migrerad store får aldrig `model_info` om inte `model_info.json`
råkade finnas. Då är gaten stängd för alltid — tills någon kör en full
`ai index` som skriver raden. Det förklarar varför det "från och till" fungerar:
en katalog som någonsin indexerats *efter* BGE-bytet fungerar; en som bara
migrerats gör det inte.

## 8. Vad som INTE är orsaken (avfärdat med mätning)

| Hypotes | Mätning | Slutsats |
|---|---|---|
| Modellerna saknas | `ai status`: bge-base ✅ + lfm25 ✅ globalt | **Nej** |
| Indexet saknas helt | `embeddings` har 7 633 rader | **Nej** |
| Code Index är trasigt | `code_index.db` 43 MB, färsk 27 nov | **Nej** — oberoende system |
| Filerna finns inte (read-filter) | 127/127 shard-filer finns på disk | **Nej** |
| Grafen (`code_index.db`) behövs för träffar | kopierade in den till scratch — fortfarande 0 träffar | **Nej** |
| Vektordimensionen är fel | alla 768 f32, konsekvent | **Nej** |
| Cosine är trasig | `cosine_similarity` normaliserar korrekt (rad 388-401) | **Nej** |

## 9. Rekommendation — men beslutet är ägarens

Utredningen pekar på tre separata brister. De är oberoende och kan tas i valfri
ordning, men **2 och 3 måste lösas tillsammans** — annars byter man ett ärligt
fel mot tyst brus.

1. **Gaten ska läsa rätt sak.** `has_index` bör svara på "finns användbara
   vektorer?", inte "finns en model_info-rad?". Minst: om `embeddings` har rader
   men `model_info` saknas, säg *det* (och föreslå omindexering) i stället för
   "inget index".

2. **Per-rad-proveniens eller obligatorisk modellstämpel.** En vektor utan
   modellidentitet kan inte verifieras. Antingen ett `model_name`-fält per rad,
   eller att `save_model_info` skrivs vid *öppning* när rader finns (inte bara i
   slutet av en runda), så att `store_model_mismatch` alltid kan svara.

3. **Migreringen måste antingen stämpla eller rensa.** En migrerad store är
   per definition från den gamla modellen. Att lämna den utan stämpel är att
   lämna en tidsinställd osanning: den ser ut som ett index men kan inte
   användas. Antingen stämpla den med källmodellen (så vakten larmar) eller
   markera den som "needs reindex" — aldrig tyst.

**Vad jag INTE rekommenderar:** att bara köra `ai index` i Motor2 och gå vidare.
Det löser symptomet i ett repo men lämnar fällan i varje annat projekt som
migrerats. Frågan "varför fungerar det inte?" ska besvaras av systemet, inte av
någon som råkar läsa den här filen.

**Vad jag INTE gör utan beslut:** jag bygger inget nytt index i Motor2 och byter
inte ut `sense` mot strukturell sökning. Båda vore att kringgå felet i stället
för att laga det.

## 10. Vad som är gjort sedan utredningen skrevs `[M]`

| Åtgärd | Status |
|---|---|
| Fem tillstånd i stället för en boolean | ✅ `StoreState` (Missing / OriginUnknown / Incompatible / Incomplete / Usable) |
| Saknad metadata döljer inte data | ✅ `OriginUnknown` är **sökbar** och märkt med förtroendenivå; Motor2 söker nu i stället för att neka |
| Saknad metadata godkänner inte data | ✅ `Incompatible` **vägrar** söka med orsak; dimension-0-stämpel räknas inte som stämpel |
| Bevis i stället för antagande | ✅ `verify_store_compatibility` + `doctor`-check; Motor2 mätt till cosine 0,039 |
| Befintligt material bevarat | ✅ inget raderat eller omskrivet; verifieringen är read-only |
| Omindexering som kontrollerad åtgärd | ⬜ **väntar på ägarbeslut** — nu med mätningen som motiv |

Det som **inte** är gjort, och varför: själva omindexeringen av Motor2. Den är nu
motiverad av en mätning (0,039) i stället för av en gissning, men den skriver om
7 633 rader data och ska därför beslutas, inte smygas in i en buggfix.

