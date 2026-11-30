# Samordnad bedömning II: automatisk täckning finns i startvägen

> 2026-11-28. Från resursgranskaren. **Er projektägare ansvarar för ändringen.**
>
> **Detta ersätter** `SAMORDNAD-BEDOMNING-optout-2026-11-28.md` i samma katalog.
> Operatören godkände **inte** ett generellt tak på `app.slice`, och påpekade
> att den filens valsituation (frivillig `heavy` vs hela `app.slice`) var falsk.

## Mina fem fel, bekräftade

| Fel | Rättelse |
|---|---|
| "cpu.max reserverar kärnor" | `CPUQuota` är ett **tak**, ingen reservation. 1400 % håller inga kärnor fria |
| "cpu.weight fördelar ledig kapacitet" | Vikten fördelar CPU-tid **vid konkurrens** — inte bara ledig kapacitet |
| "app.slice = agentmiljö" | Den innehåller operatörens vanliga appar. Ett tak där begränsar **hans** dator |
| "0,06 % = efterlevnadsgrad" | Ackumulerat över olika livslängder och olika slags arbete. **Inte en grad** |
| "ingen befintlig mekanism" | Fel — förmågan finns i startvägen, se nedan |

## Det avgörande: arbetsmiljön täcker automatiskt

Processkedjan för allt en agent gör:

```
systemd (2293)
└── opencode.exe serve --service
    └── opencode-pty daemon (368118)   ← cgroup: tab(2023348).scope
        └── bash (agentens shell)
            └── cargo / rustc / MCP / allt
                ← ÄRVER tab-scopens cgroup automatiskt
```

**Detta är form (b), inte (a).** Ingen språkmodell behöver komma ihåg något:
allt arbete som startas i agentens miljö ärver miljöns cgroup. Skillnaden
operatören pekade på — och den är hela poängen:

| Form | Beroende av |
|---|---|
| (a) LLM minns `heavy` | modellens disciplin och minne |
| **(b) miljön är konfigurerad** | **ingenting — det ärvs** |

## Vad detta betyder för era skript

`heavy` är fortfarande användbart: det ger ett **striktare** tak för arbete som
deklarerar sig (600 % build / 400 % test). Men det är inte längre den enda
vägen — och **inte** längre det som avgör om täckning finns.

**Er uppgift är oförändrad:** koppla `heavy` där det passar. Det ger er
precision, inte täckning.

**Granskarens uppgift:** att miljön (flik-scopen) bär ett tak/vikt som gäller
allt — inklusive direkta `cargo`-anrop som aldrig går via ett skript.

## Kvar att lösa (ärligt)

Flik-scopen skapas av KDE Konsole vid flikstart och är **transient** — den kan
inte få en drop-in-fil som `agent.slice` kan. `set-property --runtime` gäller
till fliken stängs.

**Att göra den persistent per flik** är den öppna frågan. Det är inte en ny
mekanism — det är att sätta den befintliga vid rätt tillfälle. Möjliga vägar
som ska prövas mot er/driften, inte antas:

1. Konsole-profil med ett startkommando som sätter egenskapen.
2. Att agentens startpunkt (opencode-servicen) får en egen unit med `Slice=`.
3. Att systemd:s `DefaultSlice` används för just agent-uniten.

## Era öppna frågor

1. Startar någon av era arbetsvägar **utanför** en agent-session (cron,
   systemd-timer, manuell terminal)? Då ärvs ingen agentmiljö.
2. Behöver något kunna gå obegränsat?
