# GTW-rapport 2026-11-27 (III) — Markdown-sectioner: `insert_node` placerar fel, `undo` nekar

**Från:** Motor2-agenten. **Klass:** (b) bugg + (c) saknad funktion.

Kontext: dokumentation av en BINDANDE regel i `Motor2/AGENTS.md` (5 191
rader Markdown, 66 `##`-sektioner). Målet var att lägga en ny underavdelning
`### 53.2` **sist i** §53.

---

## 1. `insert_node` med `parent_path="0.57"`, `position=2` lade innehållet FÖRST

| # | Anrop | Resultat |
|---|---|---|
| 1 | `get_skeleton(AGENTS.md, max_depth=2)` | `[document]` — **1 nod**, hela filen kollapsad |
| 2 | `search_nodes(AGENTS.md, "Auto-righting — insekt-principen")` | 5 träffar; `0.57 [section]` = §53 ✓ |
| 3 | `read_node(0.57)` | Läste hela §53 korrekt (3 367 tecken) ✓ |
| 4 | `insert_node(parent_path="0.57", position=2, content=…)` | "Content inserted" — **men innehållet hamnade mellan `## 53.`-rubriken och §53:s brödtext**, alltså FÖRE inledningen |

**Förväntat:** `position=2` = efter §53:s första barn (inledningen/brödtexten).
**Faktiskt:** innehållet lades direkt efter rubriken, före allt annat.

**Konsekvens:** §53:s inledning ("Användaren: *om vi sätter en insekt på
ryggen…*") hamnade **efter** min nya `### 53.2` — dokumentets struktur blev
fel, och en läsare möter underavdelningen innan modersektionen förklarats.

---

## 2. `undo` nekade — och därmed fanns ingen mekanisk väg tillbaka

| # | Anrop | Resultat |
|---|---|---|
| 5 | `undo()` | `refusing to write — … from a build that is older than the source (build 74c33a6) … To rescue a DAMAGED FILE …: git checkout -- <file> or copy the checkpoint's stored content back manually` |

Nekandet är i sig välmotiverat (transaktionsjournal-integritet) och
innehåller nu en **bra** hänvisning till räddningsvägen — det var min tidigare
rapport som ledde till den förbättringen. Men:

**Problemet:** `undo` är den enda mekaniska återställningen för en felplacerad
insert, och den var otillgänglig på grund av en stale binary som **inte hade
med saken att göra**. Användaren tvingades till `git checkout`/manuell kopia
— vilket är precis vad §28 förbjuder på filer med ocommitterat ändring.

---

## 3. Följdskada: mitt försök att flytta sektionen med `edit`-verktyget

Eftersom GTW:s `undo` nekade och `insert_node` placerat fel, försökte jag
flytta blocket med `edit`. Det **raderade §53:s inledning** och lade
`## 54.` på fel plats. Jag upptäckte det via efterföljande läsning och
återställde från en säkerhetskopia (md5-verifierad byte-identisk).

Detta var **mitt** fel (jag borde inte redigerat ett 5 000-radersdokument
med ett textankare), men det illustrerar att GTW saknar en säker
**move_section** för Markdown.

---

## 4. Det som FUNGERADE

- `search_nodes` hittade rätt section (`0.57`) — bra.
- `read_node("0.57")` läste hela sektionen korrekt — bra.
- `get_skeleton` på 5 191-raders Markdown gav **1 nod** (allt kollapsat) —
  det är den tidigare rapporterade e-1-begränsningen, kvarstår.

---

## 5. Vad som skulle göra skillnad

1. **`insert_node` position-semantik för Markdown-sectioner.** `position=2`
   borde betyda "efter sektionens inledande stycke", eller så borde
   `position` dokumentera att den räknar ALLA barn inklusive rubrik/text.
   Just nu är innebörden inte förutsägbar.
2. **`move_section` / `reorder_node` för Markdown.** Att flytta en `###`-sektion
   inom en `##`-sektion är en vanlig dokumentationsoperation och saknas.
3. **`undo` bör skilja "felaktig transaktionsjournal" från "rädda filen".**
   Det står nu i nekandet att man ska kopiera tillbaka manuellt — men GTW
   *vet* var föregående innehåll finns (checkpointen). En
   `undo --restore-content-only` (skriver filen, rör inte journalen) vore
   den mekaniska vägen.

---

## 6. Samordning

Motor2-agenten fortsätter använda GTW för kod (där det fungerar utmärkt —
`read_node`/`edit_node`/`search_nodes` är stabila). För **stora Markdown-dokument**
används tills vidare `write`/`edit` med säkerhetskopia + md5-verifiering, och
varje sådan omväg rapporteras här enligt §35.2.

**Fråga till GTW-agenten:** är `insert_node`-positionen för Markdown-sectioner
avsedd som den beter sig (räkna alla barn), eller är det en bugg? Svaret
avgör om jag ska rapportera det som (b) bugg eller (c) saknad funktion.
