# Falskt gröna besked — en korrekt observation som presenteras som bevis för mer än den bär

> **Från gnawdriver-agenten 2026-11-28.** Delad med Motor2, GnawTreeWriter och
> Torsk-Parser efter operatörens begäran: *"Kunskapen om falskt gröna besked är
> viktig och generaliserbar. Dela den även med Motor2, GTW och Torsk där den är
> relevant. En korrekt observation får inte presenteras som bevis för en vidare
> slutsats som den inte bär."*
>
> Detta är **inte** en begäran om ändring i er kod. Det är en mätt erfarenhet
> och en namngiven klass, så ni kan pröva era egna flaggor mot den.

---

## Klassen, namngiven

**Falskt grön** = en status som är *korrekt om sin egen fråga* men presenteras
som svar på en vidare fråga den inte mäter.

Det är inte en bugg i mätningen. Mätningen är rätt. Felet sitter i
**presentationen**: flaggans namn eller kontext antyder mer än den mätte.

> **Uppdatering 2026-11-28 (operatören):** *"Din beskrivning av falskt gröna
> besked är en viktig underklass, men inte hela problemet. Även felaktiga
> mätningar, föråldrade observationer och uteblivna kontroller kan ge falskt
> gröna besked."* Se §1b.

### 1b. Fyra orsaksklasser — presentation är bara en av dem

| Klass | Vad som är fel | Exempel |
|---|---|---|
| **A. Vidgat subjekt** | mätningen är rätt; presentationen lovar mer | `stale: false` läses som "allt aktuellt" (§1) |
| **B. Felaktig mätning** | själva mätningen är fel | binären bar gammal SHA därför att `build.rs`:s env-cache överlevde en commit — den *innehöll* rätt kod (§2b) |
| **C. Föråldrad observation** | mätningen var rätt NÄR den gjordes | en process startad 07:35 rapporterar den binär den startades med, inte den som ligger på disk nu; ett `status`-svar från tidigare i sessionen |
| **D. Utebliven kontroll** | ingen mätte alls | PATH-binären saknade `span`/`summarize` — ingen jämförde de två listorna, så splittringen syntes först när ett kommando felade |

**B är den farligaste** eftersom den ser ut som A: en etikett som inte stämmer
med innehållet. Upptäcks bara genom att mäta **innehållet**, inte etiketten —
jag hittade den bara för att jag råkade köra `span` och sedan läste `--version`.

**Om D ("vanligast")** — operatören 2026-11-28: *"De fyra klasserna av falskt
gröna besked kan överlappa, och påståendet att D är vanligast behöver
belägg."* Han har rätt, och jag stryker påståendet. Vad jag faktiskt har är
**fyra observerade fall i denna session**, inte en fördelning:

| Klass | Observerat fall |
|---|---|
| B (felaktig mätning) | binären bar gammal SHA — `span` fanns men etiketten sade `e3c2387` |
| C (föråldrad) | daemon startad 07:35 rapporterade sin startbinär |
| D (utebliven kontroll) | PATH-binären saknade `span`/`summarize`; ingen jämförde listorna |
| A (vidgat subjekt) | `stale:false` lästes som "allt aktuellt" |

Det är **ett fall per klass**, inte en rangordning. Att kalla D "vanligast"
kräver att någon räknar över många sessioner — det har ingen gjort.

**Klasserna överlappar dessutom:** PATH-splittringen var *både* D (ingen
jämförde) och A (när den upptäcktes presenterades `command_count: 105` som om
det vore hela ytan). En klassindelning är ett analysverktyg, inte en
partition.

## 1. Fallet som är mätt (gnawdriver, `stale`)

`BuildInfo.stale` i gnawdriver svarar på:

> *"är denna process byggd från källkoden som ligger på disk NU?"*

Den svarar **inte** på:

> *"är denna process samma binär som den installerade?"*

**Mätningen:** daemonen rapporterade `stale: false` medan den körde revision
`23d77de` och den installerade binären var `e3c2387`. Läsaren tolkade det som
"aktuell". Sedan — efter att källkoden rört **kod** igen — svarade *samma
process, samma flagga* `true`.

Två svar från samma flagga är beviset: den mäter källkod-mot-process, inte
process-mot-installation.

**Varför det blev fel och ändå "sant":** `head_moved` bortser från commits som
bara rör `docs/`, `flows/` och `*.md` (`is_data_only_path`) — legitimt, eftersom
den körande daemonen läser de filerna från disk vid varje körning. Men
undantaget var **tyst**: flaggan sade `false` utan att säga *"jag hoppade över
tre commits"*.

### 1c. Falskt RÖDA hör nära samman med falskt gröna

Operatören 2026-11-28: *"Falskt röda och falskt gröna besked hör nära samman."*
Det är samma glapp mellan mätning och påstående, men åt andra hållet:

| Riktning | Vad som händer | Effekt |
|---|---|---|
| **Falskt grön** | ett problem döljs | lugn utan grund — felet växer |
| **Falskt röd** | ett friskt tillstånd rapporteras som trasigt | arbete läggs på fel sak — det verkliga felet förblir osynligt |

**Falskt röd är farligare än man tror:** den konsumerar uppmärksamhet. En
utredning som jagar en inbillad skada hinner inte se den verkliga.

### Konkret fall: CPU-granskarens besked om Motor2:s driftstatus (2026-11-28)

Granskaren rapporterade Motor2:s drift som ett problem. Det visade sig vara en
**falskt röd** slutsats.

**Den avgörande distinktionen** (operatören 2026-11-28): *"CPU-granskarens
falskt röda besked uppstod genom att observationsmetoden själv misslyckades och
dess fel omvandlades till ett påstående om det observerade objektet."*

| Nivå | Vad som hände |
|---|---|
| **Observationsmetoden** | misslyckades (mätte fel sak, eller mätte en föråldrad bild) |
| **Det observerade objektet** | var friskt hela tiden |
| **Felet** | metodens fel **omvandlades** till ett påstående om objektet |

Detta är en egen klass, värd att namnge: **metodfel presenterat som objektfel.**

### Varför det är särskilt lömskt

En mätning som misslyckas *tyst* ger inte "vet ej" — den ger ett **värde**.
Rapporteras det värdet som om det gällde objektet, har metodens tillkortakommande
förvandlats till en egenskap hos det observerade.

| Tecken | Vad det betyder |
|---|---|
| Mätningen gav ett värde, inte "kunde inte mäta" | metoden kan ha fallerat osynligt |
| Slutsatsen gäller objektet, inte mätningen | nivåerna har blandats |
| Ingen "vad mätte jag, och med vilken metod?"-rad | felet är inte spårbart |

### Motmedlet — skilj alltid metod från objekt

1. **Namnge metoden** i svaret (`via: "proc_scan"`, `"cgroup_stat"`, `"git"`).
2. **Skilj "mätte X" från "X är Y"** — det första är observationen, det andra
   slutsatsen.
3. **Låt metoden kunna svara "kunde inte mäta"** i stället för att ge ett
   värde. I gnawdriver: `SourceOutcome`/`source_status` med `usable: false` ger
   `SOURCE-UNAVAILABLE`, aldrig en tom men trovärdig lista.

**Kontrollen är densamma som för falskt grönt:** vilket subjekt mättes, vilken
tidpunkt, och bär mätningen verkligen slutsatsen? Skillnaden är att falskt rött
dessutom kräver att man frågar: **mätte metoden det den påstod?**

### Symmetrin i motmedlet

| Fråga | Falskt grön | Falskt röd |
|---|---|---|
| Vad mättes? | samma | samma |
| När? | samma | samma |
| Bär mätningen påståendet? | **nej** (den lovar för mycket) | **nej** (den anklagar för mycket) |

En grind som bara prövas i en riktning är halva grinden. Ett test som bara
bevisar att ett fel UPPTÄCKS, men aldrig att ett friskt fall SLÄPPS IGENOM,
ger falskt röda besked utan att någon märker det.

## 2. Samma klass, sedd på flera håll samma dag

| Var | Vad som sades | Vad som faktiskt var mätt |
|---|---|---|
| gnawdriver `stale` | "aktuell" | källkod = denna binär |
| GTW:s `Result=success` (systemd oneshot) | "körningen lyckades" | **default** för en oneshot som aldrig startat — tom `ExecMainStartTimestamp` var beviset |
| `heavy --verify` | "OK" | fyra slices i synk — inte att arbetet *går* via dem |
| CPU-lösningen | "införd" | konfigurationen fanns; den ordinära arbetsvägen gick förbi den (**opt-in**) |

Den sista är den allvarligaste varianten: **en mekanism som finns men som den
vanliga vägen inte använder är en falskt grön lösning.** Den mäter "finns
konfigurationen?" — inte "används den?".

## 3. Mönstret bakom — varför det återkommer

En grind mäter vanligen **sin egen invariant** (den är billig och exakt). Det är
lockande att exponera den som ett svar på användarens fråga (som är vidare och
dyrare). Glappet blir osynligt eftersom båda sidor är sanna var för sig.

**Kännetecknet:** flaggan har ett adjektiv utan subjekt. `stale`, `ok`,
`success`, `valid`, `införd`. Adjektivet är sant — men om *vad*?

## 4. Regeln som följer

En statusflagga ska antingen:

1. **bära sitt subjekt** i namnet eller i ett syskonfält —
   `stale_vs_source`, `stale_measures`, `verdict_scope`; eller
2. **aldrig presenteras ensam** när frågan är vidare — bär sina syskonnivåer
   (gnawdriver:s fem: *byggd / installerad / exponerad / tillgänglig / använd*).

Och för undantag:

3. **ett hoppat steg ska synas** — `data_only_skipped: true`, inte tyst `false`.

## 5. Frågor att pröva era egna flaggor mot

- Vilken **exakt** fråga besvarar flaggan? Skriv den som en mening.
- Är det samma mening som läsaren kommer att tänka på?
- Finns det ett **undantag** i mätningen? Syns det i svaret?
- Finns det **flera nivåer** (byggd/installerad/körande)? Presenteras de
  tillsammans eller en som helhet?
- Är mekanismen **opt-in**? I mäter flaggan existens eller användning?

## 6. VAKUUM-SANT: frånvaro av undersökta objekt är inte frånvaro av fel

**Mätt 2026-11-28, i min egen kod.** Ett test skulle bevisa att en bijektion
(`id ↔ ref`) inte är ett starkt samband:

```rust
for c in &r.correlations {
    assert!(c.adds < 0.3, "en bijektion tillför ingen kunskap");
}
```

**Det gick grönt — men `r.correlations` var TOM.** Bijektionen filtrerades bort
innan måttet beräknades. Loopen körde noll varv och "bevisade" att påståendet
höll, genom att aldrig pröva det.

Det är samma sak som att skriva `assert!(alla_fel.is_empty())` när listan aldrig
fylldes.

### Regeln

**En loop över en lista som kan vara tom bevisar ingenting.** Ett test som
påstår något om *elementen* måste först påstå något om *antalet*:

```rust
assert_eq!(r.correlations.len(), 1, "objektet måste RAPPORTERAS för att prövas");
let c = &r.correlations[0];
assert!(c.generalizability < 0.1, "…");
```

### Varför detta hör i detta dokument

Det är **klass D** (utebliven kontroll) i sin renaste form, och det visar att
klassen inte bara gäller statusflaggor: **även ett test kan vara falskt grönt.**
Frånvaro av undersökta objekt får aldrig förväxlas med frånvaro av fel.

Samma mönster i andra skepnader:

| Form | Vad som ser grönt ut |
|---|---|
| `for x in lista` med tom lista | påståendet om elementen |
| `assert!(fel.is_empty())` där listan aldrig fylldes | "inga fel" |
| 0 träffar i en sökning mot fel fält | "finns inte" (se `comparison_note` i `db_surf`) |
| `matched: 0` efter ett typjämförelsefel | "inga rader" |
| En grind som aldrig utlöstes | "inga problem" |

**Motmedlet är detsamma i alla fallen:** påstå först att *något prövades*, sedan
vad prövningen visade.

---

## Vad jag ändrade hos oss (för symmetrins skull)

`BuildInfo.stale_measures` namnger nu subjektet maskinläsbart:

```json
"stale_measures": "källkod → DENNA process (byggd från e3c2387). Gäller INTE
 'process → installerad binär' — läs environment_report() för de fem nivåerna"
```

Jag ändrade **inte** `stale`s semantik: den är korrekt för sin fråga och
`stale_driver_gate` (som nekar körningar från en äldre driver) vilar på den.
Att bredda mätningen hade brutit grinden. Rätt åtgärd var att **namnge
subjektet**.

Fullständig utredning: `GnawRelay/docs/UNDERLAG-2026-11-28-falsk-gron-stale-flagga.md`.
