# Undersökning 2026-11-27 — kedjan parsning → nod → adressering → redigering → B2 → skrivning

**Utlösare:** en `write` med 15 rader trunkerade `src/mcp/mod.rs` (7 429 rader).
Försök att återställa via `edit src/mcp/mod.rs 0 -` nekades av B2 med
`handle_describe ×2 (var 0)`.

Frågan ägaren ställde: **nekar B2 en skadlig förändring, eller producerar en annan
del av GTW en felaktig förändring som B2 sedan nekar?** Svaret är det senare — och
B2:s nekande är i det här fallet en **falsk positiv**, inte en räddning.

Allt nedan är mätt i unika temp-kataloger med riktiga git-repos; arbetskopian och
återställningsmaterialet rördes inte.

---

## 1. Fynd: `source_file`-noden saknar filens inledande indrag

Mätt på den skadade filen (16 rader, 911 byte):

```
file bytes : 911   lines 16
root content: 887  lines 16
root span   : lines 1-16, cols 25-29
```

Rotnodens `content` är **24 byte kortare** än filen: tree-sitter låter
`source_file` börja vid första *token*, inte vid byte 0. De inledande 24
blanktecknen ligger utanför varje nod.

Reproducerat i minimal form (`frag.rs`, 62 byte):

```
file bytes: 62  '        // ind'
root bytes: 54  '// indented fr'
span: L1-L3, C9-C1
IDENTICAL? False
```

**Detta är en riktig egenhet, men den förklarar inte B2-nekandet.** Splatt-logiken
(`edit_node_at_path`) använder `prefix` = tecknen före `start_col` på startraden,
så indraget bevaras. Verifierat: den sammansatta filen börjar med
`'                        //! Minimal MCP '` — indraget är kvar.

## 2. Fynd: hel-fils-redigering av nod 0 producerar KORREKT resultat

Simulerad splatt av HEAD-innehållet över den skadade filens nod 0:

```
damaged lines: 16 -> spliced lines: 7430
contains full HEAD: True
HEAD appears 1 time(s)
```

Den sammansatta filen validerad med GTW:s egen parser:

```
✓ splice-result.rs parses cleanly (70964 nodes) — safe to edit
```

Och `grep -c "fn handle_describe"` = **3**, exakt som i HEAD. Ingen duplicering.

**Slutsats: den föreslagna ändringen var giltig.** B2 nekade en korrekt
återställning.

## 3. Varför B2 nekade: baslinjen var tom, inte för att filen var frisk

B2 jämför `original` (den skadade filen) mot `modified` (det sammansatta
resultatet). Den skadade filen innehåller **inga funktioner alls** — bara fem
kommentarsrader. Därför är `o_count = 0` för **varje** nyckel, och varje nyckel
med `m_count > 1` rapporteras som "ny dublett":

```
handle_describe ×2 (var 0)   <- cfg-par, lagligt
handle_explain  ×2 (var 0)   <- cfg-par, lagligt
handle_summarize×2 (var 0)   <- cfg-par, lagligt
```

Paret är alltså inte nya dubletter. De är **sedan länge lagliga cfg-par** som ser
nya ut eftersom baslinjen raderades.

`list` bekräftar att båda ligger under samma förälder:

```
7.3.279 [function_item] handle_describe
7.3.281 [function_item] handle_describe
```

**B2:s regel `m_count > 1 && m_count > o_count` är korrekt formulerad, men den
kan inte skilja "återställt" från "duplicerat" när originalfilen är trunkerad.**
Det är samma klass som ägaren beskrev: en legitim ändring blockeras av ett
befintligt problem — här av att baslinjen är tom snarare än frisk.

## 4. Fynd: `validate` godkänner kod som `rustc` avvisar

En fil med top-level-statements:

```rust
pub fn ok() -> u8 { 1 }

acc.push(1);
```

```
✓ bad2.rs parses cleanly (26 nodes) — safe to edit
```

Nodtyperna innehåller **ingen `ERROR`-nod**: tree-sitter återhämtar sig genom att
linda in uttrycket i `expression_statement`, så `tree.root_node().has_error()` är
`false`. `validate_file` frågar bara `parser.parse()` (som i sin tur frågar
`has_error`), så den svarar "parses cleanly" om en fil som inte kompilerar.

Det här är **inte** samma sak som B2-fyndet, men det är samma rot: *"parsar"* har
använts som synonym till *"giltig"*. Tree-sitter är feltolerant — det är därför
läs-vägen kan ge en partiell träd, men det gör `validate` till en svagare grind än
namnet antyder.

## 5. Fynd: innehåll som slutar med newline ger en extra tomrad

`edit_node` med innehåll som slutar på `\n` på en nod vars sista rad slutar med
`}` producerar **två** tomma rader där filen hade en:

```
 8: ''
 9: ''
10: 'pub fn beta() -> u8 {'
```

Mekanism: `combined.split('\n')` på `"...}\n"` ger en tom sista sträng *utöver*
den rad som redan följer i `lines[node.end_line..]`. Kostnaden är kosmetisk men
ackumuleras över många redigeringar, och en agent som diffar ser brus som inte
kom från dess ändring.

---

## Vad som INTE är fel

- **Splatt-aritmetiken.** Indrag bevaras via `prefix`; radnummerstestet ovan
  bekräftade att resultatet är korrekt.
- **B2:s regelformulering.** `m_count > 1 && m_count > o_count` är rätt; felet
  ligger i att baslinjen kan vara tom utan att det syns.
- **Att B2 stoppade skrivningen.** Inget skrevs till disk i något av
  experimenten — det är rätt beteende även när domen är fel.

## Vad som behöver åtgärdas

1. **B2 måste kunna uttala sig om baslinjen är meningsfull.** När
   originalfilen inte innehåller den aktuella definitionen alls är `var 0` inte
   bevis för att ändringen skapade den — det kan vara en återställning.
2. **`validate` ska inte kalla en feltolerant parsning för "parses cleanly"** när
   trädet innehåller återhämtade konstruktioner.
3. **Tomrads-buggen** i splatt när innehållet slutar med newline.

## 6. FYND: rotnoden var oadresserbar — `"0"` är första BARNET

Detta upptäcktes när fixarna ovan skulle verifieras. Rotnodens `path` är `""`,
och `find_node_by_path` matchar på sträng:

```
resolve_path("0")   ->  första barnet   (etablerad användning: insert <fil> 0 <pos>)
resolve_path("")    ->  roten           (men ingen anropare skickar tom sträng)
```

Det fanns alltså **ingen adress för filen själv**. `edit <fil> 0 <innehåll>`
redigerade en kommentarsnod och rapporterade "node 0 edited".

Konsekvens i praktiken, mätt: en hel-fils-återställning via `edit 0` gav
**7 443 rader** i stället för 7 429 — rad 1 fick 24 inledande blanksteg (rotens
span börjar vid första *token*, inte byte 0) och filens 15 skräprader hängdes på
efter det återställda innehållet. Redigeringen "lyckades".

**Åtgärd:** `.` adresserar roten, och en redigering av roten ersätter hela filen
(ingen prefix/suffix-aritmetik, slutnewline bevarad). `"0"` är oförändrat första
barnet. Verifierat: återställningen är nu **byte-identisk** med den committade
filen.

## Vad som åtgärdats

| Fynd | Åtgärd | Bevis |
|---|---|---|
| B2 dömde utifrån tom baslinje | Hoppar över med förklaring när originalfilen saknar definitioner | 2 tester (tom baslinje tillåts, användbar baslinje nekar fortfarande) |
| `validate` kallade parseable för "clean" | `ValidationReport` + ärligt CLI-svar som namnger klassen | Före/efter på samma fil |
| Extra tomrad vid avslutande newline | En trailing empty-element droppas när suffix är tomt | Minimalt reproducerat fall |
| Rotnoden oadresserbar | `.` = roten; hel-fils-ersättning | Byte-identisk återställning av `src/mcp/mod.rs` |
| `mnt/`-katalogen | Bevarad, dokumenterad i `docs/MNT_DIRECTORY_EXPLAINED.md` | Redundant checkpoint-kopia, verifierad mot 110 commits |

**Arbetskopian är återställd** (7 429 rader, byte-identisk med HEAD) med den
mekanism som fixen införde — inte med git. Återställningsmaterialet i
`/tmp/opencode/recovery/` är intakt.
