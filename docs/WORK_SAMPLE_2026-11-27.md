# Arbetsprov 2026-11-27 — GTW som naturligt arbetsredskap

**Syfte (ägardirektiv punkt 6):** mäta hela arbetskedjan till verifierat resultat,
och undersöka om GTW:s strukturella navigering och redigering gör arbetet enklare.
Målet är **inte** att maximera antalet GTW-anrop.

Allt nedan är mätt i denna session mot den byggda binären över riktig MCP-stdio.

---

## 1. Det arbetsmoment som fick agenter att lämna GTW

Ur audit §3.1: *"jag behöver byta 65 anropsställen inne i en funktion, och att skicka
hela den 127-radiga kroppen genom `edit_node` är den dyra vägen."*

**Mätt på en verklig fil med 65 upprepade `r.get(N)`:**

| Väg | Indata till verktyget | Verktygsanrop |
|---|---|---|
| `edit_node` (läsa noden + skicka tillbaka hela kroppen) | **2 563 byte** | 2 (`show` + `edit`) |
| `quick_replace` (ankare → ersättning) | **12 byte** | 1 |

**214× mindre indata för samma verifierade resultat** (65/65 korrekt ersatta).
Det var det enda sakliga argumentet för `edit` — och det är nu borta.

## 2. Fullständig arbetskedja: hitta och laga en verklig bugg

**Uppgift:** `average()` ger fel värde när rader saknar belopp. Ett test fallerar
(10.0 i stället för 15.0). Hitta orsaken och laga den.

| Steg | Verktyg | Resultat |
|---|---|---|
| 1. Hitta | `search_nodes` "rows.len()" | 6 träffar, `average` bland dem |
| 2. Läsa | `read_node` path `3` | **fel nod** (76 byte, ingen `average`) |
| 3. Fixa | `quick_replace` | syntaktiskt OK — **men semantiskt fel** |
| 4. Verifiera | `cargo test` | **RÖTT**: `NaN` (0/0) |
| 5. Läsa rätt nod | `read_node` path `11` | `average`-kroppen (266 byte) |
| 6. Fixa vakten | `quick_replace` | OK |
| 7. Verifiera | `cargo test` | **GRÖNT** 3/3 |

**Summa:** 6 anrop, ~2 200 byte in, ~0,15 s, verifierat korrekt.

### Vad detta visar — ärligt

**Styrkan:** kedjan är billig. Att hitta rätt funktion via `search_nodes` tog ett
anrop, och fixen var 85 byte i stället för att skicka hela filen. Kompilatorn är
facit, och den användes.

**Svagheten, mätt:** `read_node` på en **gissad** nod-path gav fel nod utan att
säga det. Steg 2 returnerade 76 byte (en `use`-rad) i stället för funktionen. Det
kostade ett extra varv. **Detta är samma klass som Motor2:s Fynd 1** — en agent som
gissar en path får ett svar som ser ut som ett svar.

**Den viktigare svagheten:** `quick_replace` validerar **syntax**, inte
**semantik**. Min första fix var syntaktiskt giltig och semantiskt fel (division
med noll). GTW kunde inte fånga det — bara `cargo test` kunde. Det är inte en bugg
i GTW (ett AST-verktyg kan inte veta vad koden *betyder*), men det betyder att
**"verifierat" alltid måste betyda "kompilatorn/testerna säger det", aldrig
"GTW accepterade skrivningen"**.

**Slutsats om mindre modeller:** en svagare modell hade fastnat på steg 2 (fel nod)
och på steg 4 (NaN). Båda fällorna är mätbara och åtgärdbara:
- steg 2: `read_node` borde svara med nodens *namn* i headern så en fel nod syns direkt
- steg 4: ingen lösning i GTW — det är varför verifieringssteget finns

## 3. Jämförelse med tidigare motsvarande moment

| Moment | Före (audit) | Nu |
|---|---|---|
| Mekaniskt multi-site-byte | `edit_node` med hela kroppen, eller `edit` utanför GTW | `quick_replace`, 214× mindre indata |
| Radera en nod | omöjligt i MCP (`edit_node` lämnar containern) | `delete_node` |
| Ångra en batch | en fil i taget (bugg, fixad idag) | ett steg för hela batchen |
| Fortsätta ett kapat svar | gissa | `page.next_offset` + `delivery.next` |
| Veta om ett svar är komplett | läsa engelsk prosa | `delivery.complete` (boolean) |

## 4. Vad som INTE är löst

- `read_node` på en stale/gissad path ger ett *giltigt men fel* svar. B1-skyddet
  (`expect_name`) finns men måste anges av anroparen. En agent som gissar skyddas inte.
- `semantic_edit` har fortfarande ingen `scope`-parameter (Motor2 Fynd 5).
- `list_nodes` saknar spans (Motor2 Fynd 4), så "if-blocket vid rad ~885" går inte
  att adressera.
