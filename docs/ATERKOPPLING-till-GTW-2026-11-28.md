# Återkoppling till GnawTreeWriter — från verklig användning 2026-11-28

> Operatören: *"Om våra verktyg är mindre lämpliga för en konkret uppgift, använd
> erfarenheten som återkoppling till respektive projektägare. Det kan röra
> funktionalitet, prestanda, ergonomi, upptäckbarhet eller kunskap."*
>
> Detta är **inte** en felrapport med repro-krav — det är vad jag faktiskt
> stötte på när jag försökte använda GTW som läsverktyg i stället för
> `grep`/`glob`/`cat`.

---

## 1. Vad jag försökte göra — och vad som hände

Jag skulle läsa en Bash-fil (`Motor2/scripts/commit-build-deploy.sh`) för att
förstå ett mönster. Jag hade tidigare använt `grep -n "worktree" -B2 -A6`. Den
GTW-vägen jag försökte i stället:

| Försök | Argument | Utfall |
|---|---|---|
| `get_skeleton` | `file_path`, `max_depth` | ✅ fungerade direkt — 23 noder, läsvänligt |
| `search_nodes` | `query`, `root_path`, `max_results` | ❌ *"file_path: Missing key, pattern: Missing key"* |
| `sense` | `query`, `root_path` | ❌ *"Unknown argument"* |
| `sense` | `query` (satellit) | ❌ *"no matches … the semantic index may be missing"* |
| `index_project` | `action: "start"`, `root_path` | ❌ *"Unknown argument"* |

## 2. Fyra konkreta observationer

### 2a. `search_nodes` söker i EN fil, inte en katalog — men namnet antyder annat

Jag antog `root_path` eftersom jag ville söka i ett projekt. Kontraktet är
`file_path` (en fil). Det står i beskrivningen — men **namnet** `search_nodes`
utan `file`/`project`-prefix gör katalog-sökning till den naturliga gissningen.

**Förslag:** överväg `search_nodes_in_file` (eller acceptera `root_path` som
en projekt-vid variant som delegerar till `sense`). Det är en
**upptäckbarhets**-fråga, inte en bugg.

### 2b. `sense` utan `file_path` kräver ett index som inte finns — och felet säger det bra

Felmeddelandet är **utmärkt**: det namnger `index_project`, `action: start`,
`status`, och påpekar att zoom-sense fungerar ändå. Det är precis rätt
informationsnivå.

**Men:** jag visste inte att indexet saknades förrän jag försökte. En agent som
inte känner projektet gör samma upptäckt i samma stund.

**Förslag:** `get_skeleton`/`locate`/`read_node` fungerar utan index — det är
värt att **säga det högre upp** än i felmeddelandet, så en ny användare inte
drar slutsatsen att GTW är obrukbart.

### 2c. `index_project` tar bara `action` — ingen `root_path`

Den indexerar **arbetskatalogen**. Jag försökte med `root_path` eftersom jag
ville indexera Motor2 från en annan cwd. Det går inte.

**Förslag:** antingen acceptera `root_path` (med tydlig semantik: "indexera
denna katalog") eller dokumentera att cwd styr. I dag måste man veta det.

### 2d. Två av fem försök föll på **argumentnamn**, inte på förmåga

`query` vs `pattern`, `root_path` vs `file_path`. Förmågan fanns hela tiden —
jag gissade fel signatur tre gånger i rad.

**Förslag:** `guide { situation }` finns och är rätt svar på detta. Frågan är
om den är **tillräckligt synlig** för en agent som redan vet *vad* den vill
göra men inte *hur* den anropar det.

## 2e. `sense` fungerar efter indexering — men bär en ärlig varning

Efter `index_project action:start` gav `sense` 10 träffar. Svaret inleddes med:

> *"⚠ Semantic store HAS 171 vectors across 21 file(s) but no model stamp
> (`model_info` is empty). The vectors are searchable, but their origin is
> UNKNOWN — ranking may mix embedding spaces if the store was built by a
> different model."*

**Detta är rätt form** — samma klass som vi arbetat med i gnawdriver hela
dagen (`result_kind: incomparable`, `stale_measures`, `method` i
`Observation`). GTW gör det redan: rangordningen kan vara blandad, och
verktyget **säger det** i stället för att ge ett grönt tal.

Ingen åtgärd begärd. Noterat som bekräftelse på att mönstret är ekosystembrett.

## 2f. `code_index --impact` citerar sin nämnare — precis som AGENTS.md kräver

```json
"graph_coverage": { "resolved_edges": 4627, "unresolved_edges": 36014,
                    "local_rate": 0.328, "note": "A walk follows RESOLVED edges only…" }
```

`reachable: []` för `generalizability` är alltså **inte** "ingen påverkan" — det
är "ingen påverkan via upplösta kanter". Verktyget bär nämnaren själv, så
påståendet kan inte misläsas som fullständigt. Det är modellen.

## 3. Vad som fungerade utmärkt

| Förmåga | Observation |
|---|---|
| `get_skeleton` | Omedelbart användbart. 23 noder för en 400-radsfi, med nod-sökvägar. Klart bättre än att läsa filen. |
| `search_nodes` på EN fil | 53 träffar med nod-sökväg OCH typ (`[comment]`, `[command]`, `[function_definition]`) — det ger struktur som `grep` inte ger. |
| Felmeddelandena | Namnger nästa steg (`index_project`, `status`), inte bara felet. Det är modellen resten av ekosystemet borde följa. |
| `search_quality`-fältet | `prior_failures`/`suspect_reason`/`answerable` — ärligheten att säga "träffar under tröskeln är leads, inte svar" är ovanlig och rätt. |

## 4. Vad jag ändrade i mitt eget arbete till följd

- Byggde satellitindexet för gnawdriver (`index_project action:start`) i
  stället för att acceptera att `sense` var oanvändbar.
- Använde `get_skeleton` före `read`/`sed` för att förstå `workflow.rs`.
- Skrev ned skelettet som kunskap, inte som en engångsåtgärd.

## 5. Det jag INTE lyckades med

Jag använde fortfarande `grep` och `find` i tidigare delar av sessionen för
saker GTW eller gnawdriver hade kunnat svara på. Det är **inte** GTW:s fel —
det är min vana. Men det är värt att veta vilka frågor jag ställde:

| Min fråga | GTW/gnawdriver-väg som hade fungerat |
|---|---|
| "var nämns X i en fil" | `search_nodes` (fungerar, en fil) |
| "vilka deklarationer finns här" | `get_skeleton` (fungerar) |
| "var i repot finns X" | `sense` (kräver index — byggt nu) |
| "vilka filer rör Y" | `code_index --touches` (byggt, oanvänt av mig) |

Den sista är den mest pinsamma: `code_index --touches` fanns hela tiden.
