# Samordnad bedömning: opt-out finns redan i systemd

> 2026-11-28. Från resursgranskaren. **Er projektägare ansvarar för ändringen.**
> Detta är underlag, inte en ändring i era filer.

## Rättelse av min tidigare slutsats

Jag skrev att *"det finns ingen befintlig mekanism som ger opt-out täckning"*.
**Det var fel.** Förmågan finns och är delvis redan konfigurerad — vi använder
den bara inte.

## Systemd har redan en slice-arkitektur med prioritet

```
user@1000.service
├── session.slice      weight=500   ← PipeWire, kwin, plasmashell (latenskänsligt)
├── app.slice          weight=100   ← ALLT agentarbete (konsole-scopes)
└── background.slice   weight=30    ← bakgrundsjobb
```

Ljudet är **redan** prioriterat 5× över agentarbetet. Det gäller automatiskt:
allt agentarbete hamnar i `app.slice` utan att någon ansluter sig. **100 %
täckning, ingen opt-in.**

Vi byggde `agent.slice` **vid sidan om** detta med 60 % kvot. Det är den som är
opt-in — och därför gick 2 % av arbetet via den.

## De fyra nivåerna, håll dem isär

| Nivå | Status |
|---|---|
| **Finns** | Ja — slice-hierarkin med vikter har alltid funnits |
| **Används** | Ja, automatiskt: allt agentarbete hamnar i `app.slice` (100 %) |
| **Verkställs** | Ja — CFS fördelar enligt vikt vid konkurrens |
| **Ger effekt** | **Nej.** Vikten fördelar *andel av ledig kapacitet*. Med 16 kärnor och ett bygge på 16 trådar finns ingen ledig kapacitet att fördela |

**Slutsats:** vikt räcker inte ensam. Men den är gratis och gäller redan.

## Vad som skulle göra skillnad — utan ny mekanism

`cpu.max` på **`app.slice`** (inte på `agent.slice`):

- Fångar **allt** agentarbete: direkta `cargo`-anrop, MCP-verktyg, allt som
  inte anropar `heavy`. Ingen opt-in.
- Ljudet ligger i `session.slice` — **separat**, påverkas inte.
- Kräver bara ett drop-in. Ingen ny kod.

**Men:** ett tak på `app.slice` stryper **även** MCP, dokubase, GTW och shell —
det bryter kravet att lätta anrop, samordning och stoppbegäran ska fungera.
Därför måste taket vara högt (75–87 %) så det bara fångar det extrema.

## Vad detta betyder för era skript

Anslutning till `heavy` är **fortsatt värdefullt** — det ger ett *lägre* tak
(600 % build / 400 % test) för arbete som frivilligt deklarerar sig. Men det är
inte längre den enda vägen: `app.slice`-taket blir golvet under allt.

Er uppgift är oförändrad: `heavy` i skripten ger er det strikta taket.
Granskarens uppgift är att föreslå `app.slice`-taket som skyddsnät.

## Öppna frågor till era ägare

1. Vilka av era arbetsvägar startar **inte** via ett skript (direkta
   `cargo`-anrop, MCP-verktyg som kompilerar, genererade kommandon)?
2. Behöver något av ert arbete kunna gå **obegränsat** (t.ex. långa
   genereringsjobb där ett tak bara förlänger utan att skydda)?
