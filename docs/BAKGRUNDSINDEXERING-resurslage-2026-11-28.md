# Bakgrundsindexeringen — resursläge och verifierbart färdigställande

> **2026-11-28, gnawdriver-agenten**, mätt under verklig användning.
> Operatören: *"Säkerställ att bakgrundsindexeringen omfattas av etablerad
> resurshantering och att dess färdigställande kan verifieras."*

---

## 1. Vad jag gjorde

Jag startade GTW:s satellitindexering för gnawdriver:

```
index_project { action: "start" }
```

Svaret: *"Semantic indexing started in the background … the GPU/20 %-VRAM gate
applies as always."*

## 2. Resursläget, mätt

Processerna som arbetar ligger i:

```
/user.slice/user-1000.slice/user@1000.service/app.slice/app-org.kde.konsole-4629.scope/tab(2023348).scope
```

Det är **terminalens tab-scope** — inte en hanterad slice. `nr_periods=0`,
`nr_throttled=0` — **ingen kvot alls**.

| Mätning | Värde |
|---|---|
| `tab(...).scope` `cpu.stat` | `usage_usec 1 774 442 547 971` (≈ **492 kärntimmar**) |
| `agent.slice` `cpu.stat` | `usage_usec 10 723 066 657` (≈ 2,98 kärntimmar) |
| Andel via budgeten | **≈ 0,6 %** |

### 2b. VAD DESSA TAL ÄR — OCH INTE ÄR

> **Operatören 2026-11-28:** *"Skilj ackumulerad CPU-användning för ett helt
> scope från ett enskilt jobbs resursförbrukning."*

Detta är den viktigaste nyanseringen i hela dokumentet.

| Talet | Vad det mäter | Vad det **inte** mäter |
|---|---|---|
| `tab` = 492 kärntimmar | **allt arbete som någonsin kört i den terminalfliken** — shell-sessioner, byggen, tester, allt — sedan scopet skapades | indexeringens förbrukning |
| `agent.slice` = 2,98 kärntimmar | allt arbete som gått **via** budgeten | ett enskilt jobbs andel |
| andel 0,6 % | förhållandet mellan två **ackumulerade** storheter | hur mycket indexeringen drog |

**Hållbar slutsats:** indexeringen omfattas inte av något cgroup-tak.
**Ohållbar slutsats:** *"indexeringen drar 492 kärntimmar"* — det vore att
tillskriva ett enskilt jobb en hel scopes livstidshistorik.

Jag har **inte** mätt indexeringens egen förbrukning isolerat. Det kräver en
mätning före/efter i samma scope, eller att jobbet flyttas till en egen slice
där dess `cpu.stat` är dess egen.

**Varför det spelar roll ändå:** att jobbet ligger i en ospärrad scope är sant
oavsett hur mycket det drar. Storleken på *det specifika* jobbet är en separat
fråga som jag inte besvarat.

## 3. Vad "20 %-VRAM-gate" betyder — och inte betyder

GTW:s svar säger att en GPU-grind gäller. Det är **VRAM**, inte **CPU**:

| Resurs | Grind | Var |
|---|---|---|
| VRAM (20 %) | ✅ deklarerad i GTW | `index_project`-svaret |
| CPU (cgroup-tak) | ❌ **ingen** | processerna ligger i tab-scopen |

En grind för en resurs betyder inte att jobbet är budgeterat för en annan. Det
är värt att säga rakt ut, eftersom "gaten gäller" låter som en fullständig
garanti.

## 4. Färdigställandet — hur det verifieras

`index_project { action: "status" }` är den enda ärliga källan. Tre utfall:

| Svar | Betyder |
|---|---|
| `RUNNING in the background` | pågår — **inte** klart |
| `last_run { ok, files, seconds, message }` | **klart** — med facit |
| `No indexing run yet` | aldrig startad |

**Verifierat under sessionen:** anropet gick från `No indexing run yet` →
`RUNNING` (flera gånger, vektortalen växte 171 → 324 → fler). Statusen är
alltså **mätbar**, inte en gissning.

**En ärlig begränsning:** `RUNNING` säger inte *hur långt* det kommit. Jag såg
vektortalen öka i `sense`-svaren (171 → 324 över 27 filer), men det är en
bieffekt av ett annat anrop — inte ett framstegsfält. Ett `progress`-fält
(filer kvar / totalt) skulle göra pågåendet mätbart i stället för avläst.

## 5. Vad jag INTE kan åtgärda — och varför

Detta är GTW:s kod. Jag kan inte flytta deras indexering in i `agent-build.slice`
utan att ändra deras implementation. Det som **är** min uppgift:

1. **Mäta och rapportera** — gjort ovan.
2. **Inte upprepa misstaget själv** — se §6.
3. **Verifiera färdigställandet** — gjort, med den begränsning §4 namnger.

## 6. Vad jag ändrar i mitt eget arbete

**Innan jag startar en bakgrundsjobb som kan bli tung:** kontrollera om den går
att starta via `heavy` (då hamnar den i `agent-build.slice` med tak), eller om
den har en egen grind som täcker **CPU** — inte bara GPU.

**Konkret för GTW:** `index_project` startas via MCP-kanalen och ärver daemonens
cgroup. En daemon startad från ett vanligt terminalanrop ärver tab-scopen. Det
går inte att komma runt från konsumentsidan — det måste lösas där jobbet startas.

## 7. Återkoppling till GTW (bevaras även om deras session pausas)

| Observation | Klass |
|---|---|
| Indexeringen kör i tab-scopen, utan cgroup-tak | **resurshantering** — samma opt-in-problem som CPU-granskaren mätte |
| "20 %-VRAM-gate gäller" läses lätt som "jobbet är budgeterat" | **vidgat subjekt** — gaten täcker VRAM, inte CPU |
| `status` saknar framstegsfält (`RUNNING` säger inte hur långt) | **mätbarhet** — pågåendet är avläst, inte mätt |

**Ingen av dessa är en bugg i GTW:s logik.** Den första är en
integrationsfråga (var startas jobbet), den andra en formulering, den tredje en
utvidgning. Alla tre är värda att veta när indexeringen ska köras i produktion.
