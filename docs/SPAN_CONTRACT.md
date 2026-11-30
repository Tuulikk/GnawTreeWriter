# Spann-kontraktet — vad en nods gränser betyder för läsning och skrivning

**Status:** bindande (2026-11-27) · **Gäller:** alla operationer som adresserar en nod

---

## 1. Frågan

En nod har ett **spann** (tree-sitter `start_line..end_line`, `start_col..end_col`).
För Markdown-sektioner slukar spannet den avslutande blankraden, så en sektion
som i filen är

```
## Alpha
Alpha body.
                    <- separator till nästa sektion
## Beta
```

har content `"## Alpha\n\nAlpha body.\n\n\n"` — **tre** avslutande newlines.

Frågan: **ingår separatorn i spannet eller inte?** Svaret måste vara detsamma
för varje operation, annars kan en agent läsa ett block och skriva tillbaka det
och få ett annat dokument.

## 2. Beslutet: separatorn ingår INTE i nodens text

**En nods text är dess innehåll. Avslutande blankrader är BOUNDARY — gränsen
till nästa nod — inte innehåll.**

Motivering:

1. **Strukturell, inte estetisk.** `edit_node` har sedan 2026-11-27 pushat
   trailing blankrader utanför den ersatta regionen (se
   `TRAILING BLANK LINES ARE SEPARATORS` i `edit_node_at_path`). Det var rätt:
   att ersätta en sektions *body* får inte radera *avgränsaren* till nästa
   sektion. Läskontraktet måste säga samma sak, annars är skrivningen och
   läsningen oense om var noden slutar.
2. **Separatorn tillhör paret, inte medlemmen.** Två sektioner delar en
   blankrad. Om båda räknar den som sin egen kan den antingen dubbelräknas
   (två rader kvar vid borttagning) eller försvinna (båda anser att den tillhör
   den andra). En gräns har ingen ägare.
3. **Mätt på riktig data.** `docs/fardplan.md` (1101 rader): med rå content som
   `old_string` åt `quick_replace` upp separatorn —

   ```
   ---
   ## Etapp 20          <- blankraden mellan dem var borta
   ```

   — och dokumentet parsade fortfarande, så ingen grind kunde protestera.
   Trimmad content bevarade separatorn.

## 3. Vad varje operation gör nu

| Operation | Kontrakt | Bevis |
|---|---|---|
| `read_node` / `show` (`show_node`) | returnerar nodens **text**: trailing blankrader borttagna, en avslutande newline kvar | `trim_trailing_blank_lines` (`src/core/mod.rs`) |
| `show_node_raw` | **byte-exakt** spann, separatorn inkluderad — för den som ska ÅTERINSÄTTA | används av `move_node` |
| `edit_node` (`Edit`) | ersätter nodens text; trailing blankrader stannar i dokumentet | `TRAILING BLANK LINES ARE SEPARATORS` (`edit_node_at_path`) |
| `delete_node` (`Delete`) | tar bort nodens text; **kvarvarande separator kan bli hängande** (se §5) | `delete_node_at_path` |
| `move_node` | läser med `show_node_raw` och infogar; separatorn följer med blocket | `handle_move_node` (`src/mcp/mod.rs`) |
| `quick_replace` / `quick_insert` | **textankrade** — de vet inget om spann. En `old_string` som råkar innehålla separatorn raderar den. | `apply_text_replacement` |

### Varför `move_node` använder `raw` och inte den trimmade texten

En flyttad sektion måste bära med sig den blankrad som skilde den från sin
granne, annars landar den dikt an mot målets rubrik. Mätt: trimmat block som
infogades gav

```
Moved body.## 3.16 Sixteen      <- två rubriker på samma rad
```

Samma insättning med blankraden kvar höll dem åtskilda. **Läs-kontraktet och
återinsättnings-kontraktet är därför två namn, inte ett** — `show_node` för "vad
är det här?" och `show_node_raw` för "ge mig exakt det som ska flyttas".

## 4. Regeln för nya operationer

> **En operation som ERSÄTTER eller TAR BORT en nods text får aldrig ändra
> rader utanför nodens spann. En operation som LÄSER en nod returnerar exakt
> den text en ersättning skulle skriva över.**

Konsekvenser att pröva varje ny operation mot:

1. Läser den? → använd `show_node` (eller `show_node_raw` om texten ska
   återinsättas). Hitta inte på en tredje variant.
2. Skriver den? → använd det delade strukturkontraktet (LINE PROVENANCE,
   `src/core/mod.rs`) — rader utanför spannet ska finnas kvar efteråt.
3. Är den textankrad (`quick_*`)? → den kan inte veta om en separator ingår i
   `old_string`. Rapportera därför **hur mycket** som ändrades (rader och
   bytes), så en oavsiktlig förlust syns i svaret i stället för att upptäckas
   med en extern diff efteråt.

## 5. Känt undantag: `delete_node` på sista sektionen

`delete_node` tar bort nodens rader. När målet är den **sista** sektionen blir
en eventuell `---`-avgränsare före den kvar som en hängande rad:

```
## Beta
Beta body.

---          <- kvar efter att sista sektionen tagits bort
```

Detta är **inte** åtgärdat: att ta bort en avgränsare som "ser över" är en
gissning om dokumentets form, och en felaktig gissning tar bort innehåll som
användaren ville behålla. Kontraktet säger att operationen tar bort nodens
spann — inte att den städar markdown-estetik. En framtida operation får göra
städningen explicit och namnmärkt, aldrig som tyst bieffekt.

## 6. Samma princip i `insert_node`: positionen är ett KONTRAKT, inte ett index

Ägarens precisering gäller inte bara separatorer. Samma fråga — "vad betyder en
gräns?" — avgör `insert_node`s `position`:

- `N >= 3` adresserar **sloten före barn N-3**, så giltiga N är `3 ..= len+2`.
- Vakten nekar allt över `len`, så de **två sista slotsen är oåtkomliga**.
  Det ser ut som en off-by-2 och "borde" vara `idx > len + 2`.
- **Det får det inte vara.** Position `len+1` är *samtidigt* Motor2-bryggans
  dokumenterade append-kodning (`children.len() + 1`). För 5 barn är position 6
  både "append" och "före barn 3" — **ett heltal, två betydelser**. Att lätta på
  vakten skulle tyst göra Motor2:s append till en insättning före barn 3.

Beslutet: två oåtkomliga slots är det billigare felet, och det **rapporteras
nu** (`last_insert_note` → `insert_note` + `position_honoured: false` i
verktygssvaret) i stället för att bara gå till `eprintln`. En ärlig fix är en
**ny parameter** för "infoga efter barn N", inte en omtolkning av ett heltal ett
annat system redan förlitar sig på.

Samma regel som §4: en operation får inte ändra betydelsen av en gräns som en
annan konsument redan har avtalat om.

## 7. Var detta mäts

- `tests/span_contract.rs` — låser läs/skriv-symmetrin och `move_node`-regeln.
- `tests/insert_position_contract.rs` — låser att en klampad position rapporteras
  och att de två sista slotsen förblir oåtkomliga med flit.
- `tests/locate_prose.rs` — låser att en Markdown-sektion är en deklaration
  (namngiven av sin rubrik) och att `locate` inte returnerar `##`-token.
- `src/core/text_edit.rs` — `TextReplacement::lines_removed` / `bytes_changed_delta`
  gör textankrade ändringars storlek synlig i svaret.
