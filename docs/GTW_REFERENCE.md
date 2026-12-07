# GTW — Detaljerad referens (läs vid behov)

> Detaljerad referens för GnawTreeWriters MCP-verktyg. Den här filen injectas
> **inte** automatiskt — läs den när du behöver verktygsdetaljer, fällgropar
> eller parametervokabulär. Lean-routing + kärnprinciper finns i
> `GTW_INSTRUCTIONS.md` (repo-root). Alla verktyg har full `inputSchema` +
> självförklarande beskrivning (VAD/NÄR/RETURNERAR/EXEMPEL) — fråga `tools/list`
> för detaljer.

## Anropsrecept (inuti `execute`-verktyget)

Hela arbetskedjan i ETT `execute`-anrop. Content passerar som nativa JS-strängar
— inga shell-escaping-fällor på den här vägen:

```js
const skel = await tools.gnawtreewriter.get_skeleton({ file_path: "src/cli.rs", max_depth: 2 });
await tools.gnawtreewriter.edit_node({ file_path: "a.rs", node_path: "35.2.105", content: "fn x() {}" });
```

**Char-boundary-panik (å/ä/ö i felmeddelandet)?** Kolla den körande binärens ålder
först: `gnawtreewriter --version` + `ls -l ~/.cargo/libexec/gnawtreewriter` mot
repo-CHANGELOG. En stale binär kan föregå utgivna UTF-8-fixar (bevisat 2026-10-28:
0.18.0 höll en fixad bugg vid liv i 3 veckor; `scripts/build-gpu.sh` + MCP-reconnect
löste det). Verklig panik i aktuell källkod: fallback till edit-verktyget och logga
i `GTW_MCP_ISSUE_LOG.md`.

## Verktygskatalog med användning

| Steg | Verktyg | Användning |
|------|---------|------------|
| Orientera | `guide`, `explore`, `summarize`, `analyze`, `get_skeleton`, `list_nodes` | `guide {situation}` → vilket verktyg passar; Kartlägg projekt/fil utan att läsa hela källor |
| Hitta | `sense`, `search_semantic`, `search_nodes`, `investigate` | "Var är X?" utan att veta filnamn — returnerar nod-sökvägar; `search_nodes` stödjer alternation (`"alpha|beta"` = ELLER, svaret bär `matched_pattern`; B4); satellit-svar har `search_quality` (suspect/prior_failures), `expand: true` lägger en LFM2.5-kanal |
| Adressera | `locate` | En OBSERVATION → exakt nod: `line` (från diff/logg/filvy), `line`+`column`, eller `name` (+ `kind`-delsträng, så `function` matchar både `function_item` och `function_definition`). Svaret bär `node` + `containers` (snävaste först) + `enclosing_declaration`, så granulariteten väljs utan ett andra anrop. Rad utanför filen och okänt namn är NAMNGIVNA fel — aldrig tyst fallback till rotnoden. Doc-kommentarer/attribut är SYSKON till itemet (tree-sitter), så en rad i ett `///`-block resolvar till deklarationen det dokumenterar |
| Läsa | `read_node`, `explain`, `validate` | Exakt en nods källkod eller förklaring — ingen fil-dump (trasiga filer svarar delvis med `syntax_warning`); `validate` = strikt syntaxgate före edit |
| Claims (L2-tillägg) | `describe`, `claims`, `describe_queue` | `describe` genererar EN beskrivning och sparar den som CLAIM anknuten till storens innehållshash (`stale` vid ändring, `invalid` vid borttagning) med `producer`/`model` — aldrig som fakta. `detail` är ett MÄTT byte, inte en gratis vinst: `skeleton` (default) = 43 s/en rad, `source` = 86 s/namnger typerna (samma 37 KB-fil). `claims` läser dem read-only; `state` skiljer `no_producer` från `producer_available_nothing_written` från `populated` (noll claims är ett TILLSTÅND, inte ett betyg). `describe_queue` rangordnar vilka filer som är värda att beskriva först — deterministiskt ur storen (in-kanter, ut-kanter, entiteter + claim-livscykel), ingen modell deltar, så stor och liten modell ser SAMMA ordning. Optional enrichment — ROADMAP: "never a gate" |
| Redigera | `edit_node`, `insert_node`, `move_node`, `delete_node`, `preview_edit`, `edit_ask`, `quick_replace`, `quick_insert`, `diff` | AST-validerad precision — syntax kontrolleras FÖRE skrivning; `edit_node` tar `expect_name`/`expect_kind` (B1: stale path nekas med E_PATH_STALE i stället för fel nod; svaret bär `new_node_path` + `node_content_hash`); **`delete_node` = riktig radering** (`edit_node` med tomt innehåll lämnar containern kvar) med samma B1-vakt; **`quick_replace` = LITERAL textankrad ersättning** med SAMMA syntaxgrind och undo-spår; **`quick_insert` = anchor tolkas som REGEX PER RAD** (escape metatecken — råa `|`/`(` blir alternering, en tom gren matchar varje rad; universal-match-vakten nekar sådana; `unique:true` kräver exakt en träff; **`literal: true` gör ankaret till exakt text** — escapad en gång i kärnan, för ankare som `mod tests {`) — för mekaniska byten där noden är mycket större än ändringen; `diff` = oberoende verifiering efter skrivning |
| Semantisk redigering | `semantic_edit`, `semantic_insert` | Beskriv VAD ska ändras, GTW hittar noden (svarar med `semantic_match`: nod + confidence + kandidater) |
| Koordinera | `batch`, `undo`, `redo` | Atomära multi-fil-transaktioner (`batch` har även `replace_text` som delar quick_replace-kärnan); snabb återställning och dess motsats |
| Skapa & laga | `scaffold`, `heal` | `scaffold` skapar EN ny fil (`content`/`from`/`schema`) — pars-validerad FÖRE skrivning, loggad som Insert (**`undo` kan inte ta bort en skapad fil än**); `heal` reparerar en fil GTW inte kan parsa (obalanserade klammer) — default är **förslag**, `apply: true` skriver först efter att reparationen bevisats parsa, och raderar aldrig kod (extra `}` rapporteras med radnummer) |
| Historik & status | `history`, `stats`, `doctor` | Vad ändrades nyss / hur stort är projektet / är GTW vid liv OCH aktuell (hälsa + build/stale i ett anrop) |
| AI-kontext | `compress`, `pack`, `curate`, `diff_since`, `save_state` | Token-medveten analys, projekt-paketering, ändringsspårning |
| Indexera | `index_project`, `index_entities`, `index_relations`, `code_index` | `index_project` bygger VEKTORINDEXET som satellit-`sense` söker (start/status i bakgrund); de två andra bygger KUNSKAPSGRAFEN; `code_index` är strukturlagret — refresh (inkrementell SQLite-store, parsar bara ändrade filer) / query via `kind`: **map (T1-orientering: grafrankad top-symbol-lista inom token-budget, `budget` param; store-krävande — deterministisk för givet store+budget)**, items, relations, symbols, cycles, file_cycles, chain (kortaste vägen, `symbol`=FRÅN + `to`=TILL), impact (graph_coverage-nämnaren scopas av `path_prefix`; själva walken gör inte det), touches, file_graph, changed, history, onion — **varje query-svar bär `query_status`** (completeness/denominator/index_stale/next_checks/resolved_edges_only/scope — T2-kontraktet; index_stale → `mode=refresh` ligger först i next_checks); relations har server-side-filter (`relation_type`, `symbol`-inblandning, klient-`limit` — matched räknas FÖRE cap) och per-kant-provenans i `resolution`-fältet (resolved \| unresolved_macro \| unresolved_qualified_path \| unresolved_plain_name — samma taxonomi som coverage); symbols har `name_prefix` + `external`; relations bär `to_name`+`to_id` enligt T6; walks följer ENDAST upplösta kanter (impact bär `graph_coverage`, touches bär `unresolved_incoming`) / check (content-hash-grind mot committad code-index.md) / coverage (fas 1-kvalitetsmätning av store-grafen: upplösningsgrad per relationstyp + D7-källklasser + unresolved-targetklasser; read-only) |
| Lint & regler | `lint`, `add_rule` | Mönsterlintering (`fix`/`preview` för automatisering); skriv egna regler |
| Skanna | `claim_scan` | T4 §3.1: doc-claims mot store-fakta — backticks + parentes-uppräkningar (≥2 komman) joinas mot entiteter/items/relationstyper/symboler/filer; **lie-KANDIDATER** med fil:rad-ankare och severity, aldrig domar (en backtick kan namna en parameter — grep för att skilja). Store-krävande. |
| Skanna | `island_scan` | T4 §3.2: pub-ytor utan extern koppling — population = pub-deklarationer under prefixet (default `src/`), bevis = namngiven edge ELLER verbatim omnämnande i annan produktionsfil. Test-filer och `#[cfg(test)]` räknas inte som koppling (gröna tester maskerade extensions-hålet). Rankade efter metod-yta; **kandidater, aldrig domar** (pub i ett lib-crate kan vara medveten extern API). Store-krävande. |
| AI-rapporter | `get_semantic_report` | Kodkvalitetsrapport med källcitat (`sources`) |

## Redigeringsmetod: parametertabell för redigeringsfamiljen (gnawdriver dogfooding 2026-11-30)

Tre parametervokabulär för tre sysslor var den mättaste friktionskällan —
välj metod utifrån AVSIKTEN, inte bekvämligheten:

| Verktyg | Ankare/mål | Nytt innehåll | Garder |
|---|---|---|---|
| `quick_replace` | `old_string`/`new_string` — LITERAL | `new_string` | `expected_matches` (räknare), syntaxgrind |
| `quick_insert` | `after` — REGEX per rad, eller `literal: true` | `content` | `unique`, syntaxgrind, universal-match-vakt |
| `edit_node` | `node_path` — namngiven AST-nod | `content` | `expect_name`/`expect_kind`, syntaxgrind |
| `semantic_edit` | `query` — avsikt i prosa | `content` | confidence + kandidater i svaret |
| `insert_node` | `parent_path`+`position` / `after_node`/`after_name` | `content` | position-klamp rapporteras, syntaxgrind |
| `batch` | per-operation-spec | — | atomisk: alla eller inga |

**Välj:** exakt textbyte i en fil → `quick_replace`; radinsättning efter
känt mönster → `quick_insert`; ändra en namngiven nod (fn/struct/klass) →
`edit_node`; avsikt utan sökväg → `semantic_edit`; flera filer atomiskt →
`batch`. Snabbvägen ska inte dölja den strukturella: `guide {"situation":
"edit method"}` returnerar gränsen live (chooser-raden i guide-katalogen).

## Diagnostisk kedja (standard-arbetsflöde)

1. **Förstå strukturen**: `analyze`/`get_skeleton` → se filens AST och nod-sökvägar
2. **Hitta målet**: `sense`/`search_nodes` → hitta exakt nod att ändra
3. **Läs målet**: `read_node` → verifiera innehåll före ändring
4. **Ändra**: `edit_node`/`semantic_edit`/`insert_node` → förhandsgranska med
   `preview_edit` vid riskfyllda ändringar
5. **Verifiera**: kör bygg/test (`cargo check`), diffa vid behov; vid fel → `undo`

Saknas satellit-indexet? `index_project {"action":"start"}` (polla med
`"status"`) — meddelandet från tomt `sense` pekar på samma.

## Varför AST-nivå istället för textnivå

- Nod-sökvägar (t.ex. `35.2.105`) är stabila — radnummer förskjuts vid varje redigering
- Syntax valideras före skrivning: en trasig ersättning avvisas istället för att
  tyst korrumpera filen
- Målet kan inte missmatcha: `edit_node` byter innehåll på EN namngiven nod,
  aldrig "första träffen" av en sträng