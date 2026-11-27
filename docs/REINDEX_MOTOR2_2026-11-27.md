# Omindexering av Motor2 — kontrollerad åtgärd, löpande bevis

**Beslut:** ägaren godkände 2026-11-27 omindexeringen av de 7 633 posterna efter att
inkompatibiliteten bevisats (mean cosine 0,039 över 8 prover, norm 27,32 mot
BGE:s 1,0). Detta dokument redovisar hur den genomförs och verifieras.

---

## 1. Data bevaras tills det nya indexet verifierats

```
/tmp/opencode/motor2-index-backup/embeddings.db.pre-reindex   32 MB, 7 633 rader
<projekt>/.gnawtreewriter_ai/index/*.json.migrated            127 shards, orörda
```

Backupen togs **före** första skrivningen och rörs inte. `.migrated`-shardarna är
orörda — de är den ursprungliga legacy-datan och raderas inte av omindexeringen
(eftersom filerna heter `.migrated` och migreringen redan kört).

## 2. Modellidentitet, dimension, normalisering, proveniens

Mätt på de **nyaste** raderna under omindexeringen (inte stickprov tagna ur början
av tabellen, vilket var mitt första misstag):

| Egenskap | Legacy (före) | Nytt (under omindexering) |
|---|---|---|
| Vektornorm | 23,9 – 30,4 (median 24,0) | **1,0 exakt** |
| Rader med norm ≈ 1 | 0 av 300 | **50 av 50 nyaste** |
| Dimension | 768 f32 | 768 f32 |
| Modell | ModernBERT, mean-pooled, onormaliserad | BGE-base-en-v1.5, CLS-pooled, L2-normaliserad |

**Proveniens:** `save_model_info` skrivs i slutet av en lyckad runda med
`AiManager::index_model().id()` — dvs den modell som faktiskt embeddade, inte ett
hårdkodat namn. Under en pågående runda är `model_info` tom, vilket är korrekt: en
halvfärdig store ska inte hävda en stämpel den ännu inte förtjänar.

**Migreringen är nu självstämplande** (fixat i dag): en legacy-store utan
`model_info.json` får en **härledd** stämpel ur vektornormerna
(`legacy-unnormalised-768d`) med orsaken utskriven, så tillståndet "okänt ursprung"
inte längre kan bli permanent och tyst.

## 3. Löpande framsteg (mätt, ej estimerat)

```
total_rows           7 120
old_legacy_norm>5    2 277
new_bge_norm_1       4 843   (68,0 %)
distinct_new_hashes    127
```

Indexeringen kör på CPU (binären är CPU-byggd; GPU är opt-in enligt projektets
princip). Framsteg mäts genom att klassificera varje rads norm — en ny rad har
norm 1,0, en legacy-rad norm > 5 — vilket är ett direkt mått på hur mycket av
storen som är ombyggd, inte en gissning.

## 4. Jämförande sökprov före/efter

**Före (legacy-store, mätt):** 6 semantiska frågor som **inte** är identiska med
den indexerade texten, t.ex. *"when should an unused model be evicted from memory"*:

```
queries: 6   queries_with_hits: 0   total_hits: 0
```

**Efter (samma 6 frågor, mot den omindexerade storen — 16 236 BGE-vektorer, 484 filer,
0 legacy kvar):**

```
queries: 6   queries_with_hits: 6   total_hits: 60
```

Träffarna är semantiskt relevanta, inte bara närvarande:

| Fråga (parafras) | Toppträffar |
|---|---|
| "when should an unused model be evicted from memory" | `models_dev.rs`, `guardian/src/context.rs` |
| "decide what to free when GPU memory is running out" | `core/src/hw.rs`, `server/src/shadow_gpu.rs`, `shadow/src/resource.rs` |
| "how do we know a running server process belongs to us" | `server/src/llm_monitor.rs`, `server/src/sighting.rs`, `llama/src/model_runtime.rs` |
| "deliver a message to an agent session while it is idle" | `chat/src/bridge/post.rs`, `server/src/sessions.rs`, `server/src/streaming.rs` |
| "how much of the context window has been used so far" | `chat/src/context.rs` (×3), `chat/src/bridge/lifecycle.rs` |

Detta är mätt med samma frågeset som gav 0 träffar före, så siffrorna är jämförbara.

## 5. Varför metadata saknades — och hur det förhindras

**Rotorsak:** `migrate_legacy_json` skrev `model_info` **endast** om
`model_info.json` fanns, och bytte namn på shardarna till `.migrated` **oavsett**.
Glappet blev därmed permanent: migreringen kunde aldrig köras igen för att fylla det.

**Tre skydd nu:**

1. **Härledd stämpel.** Saknas sidofilen, läses normen ur de importerade vektorerna
   och stämpeln skrivs som `legacy-unnormalised-<dim>d` med proveniensnoten
   "derived from vector norms". En härledd stämpel presenteras aldrig som inspelad.
2. **Verifiering i stället för antagande.** `doctor` (semantic_store) embeddar 8
   rader med aktuell modell och jämför cosine. `compatible: false` är ett mätt
   påstående, inte en varning om att något "kan vara fel".
3. **Diagnostik skild från sökning.** `OriginUnknown` ger `access_class:
   diagnostic-only` — raderna är inspekterbara, men svaret märks
   `scores_verified: false` så okänt ursprung aldrig ser ut som verifierad
   kompatibilitet.

## 6. Vad som INTE ändras

- Ingen befintlig rad raderas i förtid; backup + `.migrated` finns kvar.
- Ingen automatisk omindexering startas av ett vanligt `sense`-anrop.
- CPU är fortfarande default; omindexeringen är ett medvetet, motiverat anrop.
