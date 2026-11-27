# `mnt/` — vad katalogen är och varför den finns

**Skapad:** 2026-11-27, av en checkpoint-återställning jag gjorde under felsökningen
av `src/mcp/mod.rs`.

## Vad som hände

1. Jag trunkerade `src/mcp/mod.rs` med `write`-verktyget (mitt fel — jag använde
   `write` där `edit` krävdes; filen blev 15 rader i stället för 7 429).
2. Jag försökte återställa via checkpoint-systemet: `restore checkpoint="auto:mod.rs"`.
3. Checkpoint-verktyget tolkade den **absoluta** sökvägen
   `/mnt/secret-stash2/.../src/mcp/mod.rs` som en **relativ** sökväg och skapade
   därför `mnt/secret-stash2/.../src/mcp/mod.rs` inuti repo-roten.
4. Resultatet blev en kopia av en checkpoint från **före** arbetet — 6 809 rader.

## Är den unik?

Nej. Verifierat mot hela git-historiken (110 commits som rört filen):

- Alla "unika" rader jag först hittade visade sig finnas i nuvarande fil på andra
  radnummer (t.ex. `"Nothing to redo — there are no undone operations to re-apply."`
  finns på rad 4 097 i `mnt/` och rad 4 269 i `src/mcp/mod.rs`).
- Checkpointen innehåller **inga** av de ändringar som gjorts sedan dess
  (`structural_parent_chain`, `chain_key`, `read_node {}`-headern,
  `preexisting_duplicates` — alla 0 förekomster).
- Den är alltså en **äldre, redundant** kopia.

## Varför den ligger kvar

Ägarens instruktion: *"Radera inte mnt. Undersök först vad katalogen innehåller och
varför den finns."* Undersökningen är gjord (ovan). Katalogen bevaras tills ägaren
tar ställning — den är oregistrerad i git (`git ls-files mnt` är tom).

## Vad som SKA hända med den

Antingen `rm -rf mnt` (den är redundant), eller att checkpoint-verktyget lär sig
hantera absoluta sökvägar så att felet inte kan upprepas. Det senare är den
egentliga åtgärden — se `uppslag.md`.

## Rotorsaken i checkpoint-verktyget

`restore`/`switch`/`pick` tar emot sökvägar och skriver dem relativt
projektroten utan att normalisera absoluta sökvägar. En absolut sökväg blir då
`<repo>/mnt/secret-stash2/...` i stället för `<repo>/src/...`. Det är samma klass
som ett path-traversal-skydd ska fånga: en sökväg utanför projektet ska avvisas,
inte återskapas inuti det.
