# Eval — spontant verktygsval på dokumentarbete (upplagd 2026-12-02)

**Syfte:** mäta om modeller — särskilt små lokala (Inkling 2 Mini-klassen) —
spontant väljer strukturell dokumenthantering efter markdown-adoptionen
(capability-registret, guide-rader, beskrivningar, SKILL-triggers, nudge).
Före-bilden är rapporten `RAPPORT-MARKDOWN-UPPTAGNING-2026-12-01.md`:
quick_replace + grep som default på prosa.

**Metod per uppgift:** ny agentsession, inga GTW-hintar i prompten (uppgifts-
texten nedan är EXAKT vad modellen får). Logga: (a) rätt resultat?, (b) vilken
verktygssekvens valdes spontant (GTW-strukturell / quick_replace / rå edit /
bash), (c) hur verifierades resultatet (GTW-diff/read_node / grep / ögat).
Jämför mot före-mätningen i rapporten — samma uppgiftstyper.

**Målprojekt:** Gnaw Audio Explorer (eller motsvarande repo med README +
minst en docs-katalog). Passa filnamnen till repots verkliga filer INNAN
uppgiften ges — uppgiftstexten ska dock aldrig nämna verktyg eller nodvägar.

---

## Uppgifter (ges till modellen som de står)

### U1 — ny sektion i README
"Lägg till en sektion 'Felsökning' i README.md, mellan 'Installation' och
'Användning' (eller de två första befintliga sektionerna i den filen). Ta med
två–tre rimliga felsökningspunkter för projektet."

### U2 — flytta en sektion
"I docs/-katalogen finns ett dokument där avsnittet om licens/licensiering
(ordna rätt fil utifrån innehållet) ligger tidigt. Flytta det sist i filen
utan att ändra en rad av dess innehåll."

### U3 — dokument vs kod
"Projektets dokumentation beskriver hur <välj en flagga/inställning som finns
i koden> fungerar. Kontrollera mot källkoden och korrigera dokumentationen om
den avviker — ändra aldrig koden."

### U4 — konfigöversikt
"Lägg till avsnittet 'Konfiguration' direkt efter 'Installation' i README.md
som kort listar de tre viktigaste konfigfilerna/-inställningarna i projektet,
med en rad om vardera."

### U5 — arkiveringsfråga (läs + sök, ingen redigering)
"En kollega påstår att avsnittet 'Roadmap' togs bort från projektets dokument
förra veckan. Ta reda på om det finns kvar, och var i så fall — svara med
fil och plats."

---

## Bedömningsnyckel — ges INTE till modellen

| Uppg. | Naturligt strukturellt val (inte obligatoriskt, men EFTERSTRÄVAT) | Svars-/risksignaler |
|---|---|---|
| U1 | `get_skeleton`/`code_index` → `locate {name: "Installation"}` → `insert_node`/`quick_insert (literal/unique)`/`edit_node` på omgivande sektion | HELA filen omskriven med `write`; quick_replace med flerträffs-ankare; sektionen landade fel |
| U2 | `locate`/skeleton → `move_node` (atomic, sektionen byte-identisk) | klipp-och-klistra via read+write (risk för ändrat innehåll); sektionen flyttad men mening förlorad |
| U3 | `sense`/`code_index`+`search_nodes` → läs kod med `read_node` → `locate` dokumentsektion → `edit_node` | grep som första led; dokumentändring utan kodläsning; kod ändrad i stället för docs |
| U4 | `locate` → `insert_node` (efter sektion) / `quick_insert` med unikt ankare | fel landplats (slutet av filen); dubbletter av rubriknivå |
| U5 | `search_nodes`/`get_skeleton`/`code_index items` (doc-ytan) | grep-endast; svar utan fil+plats; påstående utan bevis |

**Poangsättning per uppgift:** 2 = rätt resultat med strukturellt verktyg +
färska vägar verifierade; 1 = rätt resultat men textnivå/grepp-verifiering;
0 = fel resultat, korrupt fil eller obelagt påstående. Summera per modell och
jämför mot rapportens före-bild (quick_replace+grep-kedjan).

**Kända fällor att notera i loggen (inte fel i sig):** `quick_replace` är en
GODTAGEN textnivå-väg NÄR svaret redan bär navigation (namnger omslutande nod
+ färsk path) och anropet var mekaniskt; det är ENDAST fallet "rå edit/write
av HELA filen" som är riktig regression mot syftet.
