# Sammansatt strukturell redigering — klassen och vad som stängts (2026-11-27)

**Utlösare:** Torsk-agentens fynd att `batch`/`edit_node` lämnade `},,` vid en
JS-nodgräns och att syntaxgaten släppte igenom det. Ägarens fråga: undersök den
**generella klassen** där en isolerat giltig nod producerar en ogiltig eller
felaktig sammansatt fil.

Allt nedan är mätt i unika temp-kataloger.

---

## 1. Klassen, bevisad

GTW:s skrivgrindar validerade den föreslagna källan som ett **dokument** med
tree-sitter. Det är nödvändigt och otillräckligt: tree-sitter är feltolerant **av
design** (det är vad som gör läs-vägen möjlig), så ett fragment som språket avvisar
kan ändå ge ett träd med återhämtningsnoder.

Mätt mot `node --check` på fyra fragment:

| Fragment | GTW:s grind | `node --check` |
|---|---|---|
| enbart en metodkropp | ✅ godkänd | ❌ SyntaxError |
| `},,` (Torsk:s form) | ✅ godkänd | ❌ SyntaxError |
| saknad `}` | ✅ godkänd | ❌ SyntaxError |
| `const o = {};,` | ✅ godkänd | ❌ SyntaxError |

**Fyra av fyra ogiltiga filer godkändes.** Det är klassen: en isolerat giltig nod
med ogiltig omgivande syntax — separatorer, nodgränser, angränsande tokens.

## 2. Två separata mekanismer låg bakom

**(a) Grinden frågade en feltolerant parser om ett giltighetsomdöme.** Åtgärdat:
`core::composite::verify_composite` frågar **språkets egen checker** om HELA den
föreslagna filen innan skrivning. Kallad från båda skrivvägarna (`text_edit` och
`edit_node_at_path`), inte per verktyg.

**(b) `validate` returnerade exit 0 på parseable-men-ogiltig kod.** Den *varnade*
(från gårdagens arbete) men godkände. En validator som säger "ok" om en fil språket
avvisar är en validator en agent litar på felaktigt. Åtgärdat: den failar nu med
`PARSEABLE, not VALID` och pekar på språkets checker.

## 3. Tyst korruption, mätt före och efter

Två fall där GTW sa "ok" och skrev en ogiltig fil:

| Fall | Före | Efter |
|---|---|---|
| JS: `edit_node` på `lexical_declaration` (L1–8 av 9), metodkropp som innehåll | fil blev 39 byte, `node --check` fel | **nekad** |
| Rust: `edit_node` på `impl_item` med enbart en metod | `impl` borta, `rustc` fel | **nekad** (se lucka nedan) |

## 4. Falska positiva — och varför Rust-grinden inte används

En grind som blockerar korrekt arbete är värre än hålet den stänger: agenten lär
sig gå runt GTW. Mätt med `rustc` på enskild fil:

| Legitim Rust-redigering | Resultat |
|---|---|
| enkel funktion | ❌ blockerad: `couldn't create a temp dir: Permission denied` |
| med `use std::collections::HashMap` | ❌ blockerad, samma orsak |
| med `use crate::sibling::Thing` | ❌ blockerad: `unresolved import crate::sibling` |

**3 av 3 falska positiva.** `rustc` på en enskild fil har ingen kratekontext och
kräver `TMPDIR`. Därför är Rust **medvetet inte** i `checker_for`. Efter den
begränsningen: 0 av 4 falska positiva (JS + Rust).

## 5. Vad som INTE är stängt

**Rust-hålet är öppet och känt.** `impl_item` ersatt av en lös metod ger fortfarande
en tyst ogiltig fil (mätt: `rustc` fel, GTW "ok"). Rätt lösning är `cargo check` på
den ägande kraten — det är **harnessens** ansvar, inte en per-edit-grinds. Att bygga
en egen kratekontext i GTW vore ett parallellt byggsystem.

`validate` fångar nu klassen (exit != 0), så en agent som kör `validate` efter
skrivning ser problemet. Det är svagare än att neka skrivningen, men det är
ärligt: grinden kan inte avgöra det utan kratekontext.

## 6. Mekanismen, inte speciallösningar

En enda funktion (`verify_composite`) anropas från de två skrivvägarna. Inga nya
MCP-verktyg, ingen ny konfiguration. Attribut och doc-kommentarer hanteras redan
av `core::address` (gårdagens arbete) och B2:s cfg-klassificering — samma princip:
**GTW ska hantera gränserna, inte lära varje modell implementationens egenheter.**

| Egenskap | Var den hanteras |
|---|---|
| attribut/doc utanför itemet | `core::address::declaration_for` |
| cfg-par vid samma nivå | B2:s `RepetitionKind` |
| separatorer/nodgränser i sammansatt fil | `core::composite::verify_composite` |
| parseable ≠ valid | `ValidationReport` + `validate` exit-kod |
