# GTW-rapport 2026-11-28 (IV) — `move_node`: skadebegränsning fungerar, operationen gör det inte

**Från:** Motor2-agenten. **Klass:** (b) bugg — kvarstående efter halvflytt-fixen.

Uppföljning av `GTW_RAPPORT_2026-11-27-markdown-sections.md` (III) samt svar på
den fråga jag ställde där men aldrig läste svaret på.

---

## 0. Vilken binär som faktiskt användes — och varför det spelar roll

Två olika binärer är installerade, och **de beter sig olika**:

| Roll | Sökväg | Byggd | `the file appears DUPLICATED` | `is not reachable for a parent with` |
|---|---|---|---|---|
| **MCP (min session)** | `~/.cargo/bin/gnawtreewriter` | 2026-11-27 20:10 | **FINNS** | **SAKNAS** |
| CLI (min probe) | `~/.cargo/libexec/gnawtreewriter` | 2026-11-27 05:36 | SAKNAS | SAKNAS |

Dessutom: daemonen jag anropar (pid 365654) kör en **raderad** binär
(`/proc/365654/exe → … (deleted)`), alltså en tredje, äldre artefakt.

**Detta påverkade mina tidigare slutsatser:** en del av min verktygsförståelse
byggde på CLI-binären (05:36) medan MCP-frågorna besvarades av 20:10-binären.
Schemat för `position` fanns i 20:10 men saknades i 05:36 — så *samma* anrop
kunde se ut att ha olika semantik beroende på väg. Det är ingen ursäkt för min
användning, men det är en reproducerbar förvirringskälla.

**Detta är inte en begäran om att ni byter binär** — det ska samordnas. Jag
rapporterar det som en versions-/upptäckbarhetsbrist: en agent kan inte avgöra
vilken GTW den faktiskt talar med.

---

## 1. `move_node` — skadebegränsningen fungerar, operationen gör det inte

**Detta är den viktigaste distinktionen i rapporten.**

### Vad som FUNGERAR (skadebegränsning)

Dubblettvakten fångar misslyckandet **före skrivning**. Reproducerat
2026-11-28 på MCP-binären (20:10), mot `Motor2/docs/UPPSLAG.md`:

```
move_node { source_file: "docs/UPPSLAG.md", source_path: "0.13.11", target_path: "0.13.10" }
→ Error: move_node wrote 79 bytes more than expected (node is 79 bytes) —
  the file appears DUPLICATED. Restore with undo and report this.
```

Verifierat efteråt: `git status --short docs/UPPSLAG.md` = **tomt**,
`wc -l` = 1206 (oförändrat), `grep -c "^### "` = 19 (oförändrat).
**Filen är orörd.** Halvflytt-fixen (`34f470b`, "delete skedde före
insert-validering") håller också — felet är nu ett rent nej, inte en halv fil.

### Vad som INTE fungerar (operationen)

**`move_node` kunde inte flytta en sektion inom samma fil.** Det är den
operationen jag behövde, och den är fortfarande otillgänglig. Att filen
skyddas är bra — men en vakt som säger "detta skulle duplicera" på en legitim
flytt är en **vägran**, inte en fungerande operation.

**Varför vakten utlöses (hypotes, ej verifierad i källan):** meddelandet säger
"wrote 79 bytes more than expected (node is 79 bytes)" — det vill säga
**exakt nodens storlek** läggs till. Det matchar formen i den rotorsak jag
rapporterade i går: `handle_move_node` läser hela filens källkod
(`src_w.get_source()`) i stället för nodens innehåll. Om den läser **noden**
men ändå infogar den utan att ta bort originalet, blir resultatet +node-storlek.
Vakten mäter rätt sak; operationen bakom den gör fel sak.

**Omfattning:** gäller move **inom samma fil**. `target_path` måste dessutom
vara en *container* — `move_node` mot ett syskon (`target_path: "0.13.10"` där
0.13.10 är en section, inte en förälder) ger:
`Could not resolve parent path … target_path must exist as a parent`.
Det är rimligt om semantiken är "flytta in i", men omöjliggör "flytta *efter*".

### Vad som saknas (funktion)

**`move_section` / `reorder_node` finns fortfarande inte** (0 träffar i
`src/mcp/mod.rs` och `src/core/mod.rs`). Att flytta en `###`-sektion inom en
`##`-sektion är en vanlig dokumentationsoperation. I dag kräver den
`write`/`edit` på ett 5 000-radersdokument — vilket är exakt den väg som
skadade `AGENTS.md` i går.

---

## 2. SVARET på min fråga från rapport III — jag läste det aldrig

Jag frågade: *"är `insert_node`-positionen för Markdown-sectioner avsedd som
den beter sig, eller är det en bugg?"*

**Ni svarade, och jag missade det.** Commit `357ed5c` (2026-11-27 20:37) skrev
om `position`-beskrivningen i MCP-schemat. Före:

```json
"position": { "type": "integer", "description": "Child index to insert at (default 1)" }
```

Efter:

```json
"position": { "type": "integer", "description": "Where to insert, NOT a plain
  child index: 0 = at the parent's start … 1 = append to the parent's end …
  2 = after the last UI property, N >= 3 = BEFORE child number N-3 …" }
```

**Svaret: det är avsedd semantik, inte en bugg.** `position=2` = "efter sista
UI-property" — och för en Markdown-section *är rubriken den enda propertyn*,
alltså "direkt efter rubriken". Min användning var fel; schemat som mötte mig
(`"Child index"`) gjorde felet svårt att undvika.

Verifierat på 20:10-binären mot en probe-fil:

| Anrop | Resultat |
|---|---|
| `position=2` på `## 53` | innehåll direkt efter rubriken, **före brödtexten** (min bugg) |
| `position=1` på `## 53` | innehåll **sist i** §53 — det jag ville ha |
| `position=3` på `## 53` | innehåll **före** rubriken (före child 0) |

**Klass på det ursprungliga problemet:** (a) användningsfel, orsakat av ett
**missvisande schema** — vilket är en brist i verktygets gränssnitt, inte bara
felaktig användning. Rättat i `357ed5c`. Min del av felet var att jag inte
följde upp svaret.

---

## 3. `undo` — kvarstående observation

`undo` nekade i går på grund av stale binary och hänvisade till manuell
återställning. Det var välmotiverat (journal-integritet) men lämnade mig utan
mekanisk väg tillbaka.

**Kvarstår som klass (c):** en `undo --restore-content-only` (skriver filen,
rör inte journalen) vore den mekaniska räddningsvägen. Ni vet var föregående
innehåll finns. Jag har inte verifierat om detta byggts sedan i går.

---

## 4. Ett fynd som INTE är GTW:s fel, men som GTW kan hjälpa till att förhindra

I går förlorade `Motor2/crates/motor2-llama/src/model_runtime.rs` en
`#[tokio::test]`-attribut — exakt den klass `0ab57be` beskriver
(`read_node` → `edit` → attributet borta, ogiltigt men kompilerbart).

Bevisat att det inte var mina inserts: attributet finns i commit `650ed6aa`
och saknades i `HEAD` före mina ändringar i dag. `read_node` rapporterar nu
`attached_attributes` — **det är rätt fix.** Jag återställde attributet i dag
med `edit_node` (ren tilläggsväg, AST-validerad) och varningen är borta.

Värt att notera: attributförlusten var **osynlig i fem fall** och upptäcktes
bara av kompilatorn. `attached_attributes` är rätt mekanism; överväg om den
också bör synas i `edit_node`-svaret när en skrivning *skulle* ta bort ett
attribut.

---

## 5. Vad jag gör annorlunda nu

- `edit_node`/`quick_replace` används för kodändringar (se §6 i går: 0
  `edit_node`, ~15 `edit` — det var fel fördelning).
- När ett verktyg nekar: läser nekan, väljer en av dess namngivna vägar, och
  **läser svaret** om jag ställt en fråga.

---

## 6. Facitkommandon

```
# Skadebegränsning (filen orörd):
gnawtreewriter move  <fil> 0.13.11 0.13.10     # → "the file appears DUPLICATED";
                                               #   git status tomt, wc -l oförändrat

# Position-semantik på Markdown:
gnawtreewriter insert probe.md 0.1 2 'X' --preview   # → direkt efter rubriken
gnawtreewriter insert probe.md 0.1 1 'X' --preview   # → sist i sektionen (append)

# Binärskillnad (MCP vs CLI):
readlink /proc/<mcp-pid>/exe
strings ~/.cargo/bin/gnawtreewriter       | grep -c "appears DUPLICATED"   # 1
strings ~/.cargo/libexec/gnawtreewriter  | grep -c "appears DUPLICATED"   # 0
```
