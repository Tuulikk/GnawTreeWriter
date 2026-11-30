# Anslutning till gemensam CPU-budget — information till GnawTreeWriter

> 2026-11-28. Från Motor2-sessionen som byggde den gemensamma
> resursbegränsningen. **Er projektägare ansvarar för ändringen** — detta är
> underlaget, inte en ändring gjord i era filer.
>
> Full bakgrund: `Motor2/docs/plan-gemensam-resursbegransning.md`

## Vad som finns installerat (maskinnivå, inte projektnivå)

| Mekanism | Verkan |
|---|---|
| `~/.cargo/config.toml` → `[build] jobs = 6` | gäller **automatiskt** alla cargo-byggen på maskinen |
| `~/.config/systemd/user/agent*.slice.d/` | cgroup-tak: `agent.slice` 960 %, `agent-build.slice` 600 %, `agent-test.slice` 400 %, `agent-inference.slice` 600 % |
| `~/.local/bin/heavy` | startpunkt som placerar ett arbetssteg i rätt slice |
| `~/.config/heavy/slices.conf` | **EN källa** för siffrorna; `heavy --verify` jämför mot systemd |

## Vad GTW behöver göra

### 1. `scripts/commit-build.sh` — redan delvis automatiskt

`jobs = 6` gäller redan, eftersom cargo läser `~/.cargo/config.toml` själv.
**Men** CPU-taket (cgroup) gäller inte förrän arbetet startas i en slice.

Minsta ändring (två rader vardera):

```bash
# före:  cargo test --release
heavy test  -- cargo test --release

# före:  cargo build --release
heavy build -- cargo build --release
```

`heavy` bevarar cwd, argument, miljö, stdin/stdout, exit-status och signaler
(verifierat). Exit-koden propagerar exakt — era `rc=$?`-kontroller fungerar
oförändrat.

### 2. `scripts/dist-rev.sh` — den som tog ~750 % CPU 2026-11-27

```bash
# före:  CARGO_TARGET_DIR="$BUILD_ROOT" cargo build --release --manifest-path "$WT/Cargo.toml" ...
heavy build -- env CARGO_TARGET_DIR="$BUILD_ROOT" cargo build --release \
    --manifest-path "$WT/Cargo.toml" --features ai,mcp
```

Notera: `heavy` bevarar miljön, så `CARGO_TARGET_DIR=` kan stå kvar där det står
— men `env`-formen ovan är tydligare.

### 3. `scripts/build-gpu.sh` — om den kör cargo

Samma mönster.

## Vad `heavy` INTE löser

- **Testbinärernas egen parallellism.** `cargo test` startar testbinärer;
  `jobs = 6` begränsar *kompileringen*, inte hur många testtrådar som körs.
  En test som själv spawnar N arbetare omfattas bara om den startas via
  `heavy test` (då gäller cgroup-taket 400 %).
- **Nästlade anrop** ärver (skapar inget nytt scope), så ett inre `heavy`
  kan inte kringgå ett yttre tak.

## Fällor

- `Slice=` i `[Slice]` i en `.slice`-fil är **ogiltigt** (systemd avvisar).
  Hierarkin kommer från namnet — `agent-build.slice` ligger i `agent.slice`.
- Slice-cgroupen finns inte förrän arbete körs i den. `cpu.max` läses som
  "SAKNAS" före det — normalt, inte ett fel.
- Läs `cpu.stat` på **alla** nivåer: föräldern kan kappa medan barnet visar 0.

## Om `heavy` inte finns

`heavy` faller tillbaka till att köra kommandot direkt om slicen saknas — men
då utan tak. Skydda mot det i skriptet:

```bash
if command -v heavy >/dev/null 2>&1; then
    exec heavy build -- cargo build "$@"
fi
cargo build "$@"   # fallback: ingen budget, men jobs=6 gäller
```
