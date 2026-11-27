# Stale MCP-daemoner — läget, kostnaden och den säkra vägen (2026-11-27)

**Ägarens punkt 4:** undersök möjligheten till säker uppdatering av GTW:s
MCP-daemoner utan omstart av hela OpenCode. Genomför ingen gemensam tjänsteomstart nu.
Skilj verifiering via installerad CLI från verifiering genom den MCP-väg agenterna
faktiskt använder.

---

## 1. Mätt kostnad (inte en gissning)

Varje lokal MCP-server startas **per öppen katalog** och behåller binären den
startade med. Efter ett antal `cargo install` ligger gamla processer kvar på
`(deleted)`-binärer. Mätt på denna maskin 2026-11-27:

| Binär | Stale processer | RSS |
|---|---|---|
| `dokubase-mcp` | 172 | 386 MB |
| `gnawdriver` (release) | 55 | 707 MB |
| `gnawtreewriter` | 11 | 380 MB |
| `gnawrelay` (debug) | 3 | ~40 MB |
| **Totalt** | **242** | **~1 528 MB** |

**1,5 GB** i processer som kör kod som inte längre finns på disk. Det är den
verkliga motiveringen till att lösa detta — inte estetik.

## 2. Vad som FINNS (verifierat mot `--help` och officiell dokumentation)

| Väg | Vad den gör | Räcker den? |
|---|---|---|
| `opencode mcp list` | Visar **connected/disabled** per server | Nej — säger inget om binärens ålder |
| `/mcps` (TUI) | connect / disconnect / auth | Ja, men **interaktivt** — ingen CLI-väg |
| `opencode service restart` | Startar om HELA bakgrundstjänsten | River alla sessioner — ägaren sa nej |
| `opencode reload` | Laddar om konfiguration | Oklart om den startar om lokala stdio-servrar |
| `opencode api post /api/experimental/mcp/<namn>/connect` | Finns (från GTW-instruktionen) | **Overifierad** — se §4 |

Officiell dokumentation (opencode.ai/docs/mcp-servers) säger uttryckligen:
*"Disconnecting a server in `/mcps` does not change configuration"* och listar
**ingen** CLI-subcommand för reconnect. Slutsatsen är att reconnect är en
TUI-operation i V2, inte en skriptbar sådan.

## 3. Varför en automatisk omstart är FEL väg

En GTW-daemon kan vara **en annan sessions enda MCP-anslutning**. Att döda den
automatiskt är samma klass av misstag som CPU-baserad reap, som ägaren redan fällt:
en observation om ålder är inte bevis på att processen är övergiven.

Dessutom: en omstart mitt i en session tappar Code Mode-katalogen till nästa
session, så agenten förlorar verktyg *under* arbetet. Det är värre än en stale
binär, eftersom stale binär åtminstone är konsekvent.

## 4. Vad som ska MÄTAS innan något byggs

Frågan är om `/api/experimental/mcp/<namn>/connect` startar en **ny process** med
den **nya binären** eller återansluter till den befintliga. Det avgör om vägen är
användbar.

**Mätningen kräver att en MCP-anslutning bryts** — och den här sessionens egen
GTW-anslutning är en av dem. Därför görs den **inte** här utan samordning, så att
den som äger sessionen vet att verktygen kan försvinna en stund.

Procedure (för den som kör den):
1. Notera `readlink /proc/<pid>/exe` för GTW-daemonen (förväntat: `(deleted)`).
2. `opencode api post /api/experimental/mcp/gnawtreewriter/connect`.
3. Notera **ny** pid och `readlink /proc/<ny-pid>/exe`.
   - Pekar den på den **nya** binären (utan `(deleted)`) → vägen fungerar och kan
     dokumenteras som den säkra uppdateringen.
   - Pekar den fortfarande på en `(deleted)`-binär, eller pid är oförändrad →
     connect återanvänder processen, och då finns ingen säker väg utan `/mcps`.

## 5. Vad som GJORDES nu (utan risk)

`gnawtreewriter daemons` visar per process: pid, ålder, CPU, RSS, om binären finns
på disk, om en klientkanal är levande, och en **motiverad dom**. Det gör
problemet synligt utan att röra något:

```
$ gnawtreewriter daemons
PID       AGE    CWD                 CPU  RSS  CHANNEL  VERDICT
365834    58m    GnawTreeWriter      23s  143M live     KEEP: live client channel ...
```

Det som **saknas** är kopplingen till `opencode mcp list`: den vet *connected*,
GTW vet *vilken binär*. Sammanslagningen är den uppenbara nästa förbättringen —
men den hör i en separat, liten ändring, inte i denna etapp.

## 6. Slutsats och rekommendation

1. **Ingen automatisk omstart.** Samma regel som för reap: en observation är inte
   ett bevis.
2. **`/mcps` är den dokumenterade vägen** i V2. En skriptbar väg finns inte
   bekräftad, och ska inte antas fungera.
3. **Mät `connect`-endpointen** i samordnad ordning (§4) innan något byggs på den.
4. **Gör åldern synlig** där utvecklaren redan tittar — det är billigare och
   säkrare än en mekanism som startar om saker.
5. Kostnaden är mätt till **1,5 GB**; det är argumentet som bör driva prioriteringen
   hos den som äger tjänstens livscykel (inte bara GTW).
