#!/usr/bin/env bash
# commit-build.sh — GTW:s säker-kedja: commit → test → build → identitets-facit
#
# Samma §28.1-ordning som Motor2/gnawdriver: commit FÖRE bygget (binärer
# bäddar in bygg-tids-state; fel ordning = artefakt som ljuger om sitt ursprung).
#
# GTW:s två konsumtionsvägar (skriptet påminner om båda):
#   1. PATH-DEP: Motor2 bygger GTW:s KÄLLKOD in i sig — Motor2:s
#      commit-build-deploy.sh plockar upp ändringar vid nästa Motor2-bygge.
#   2. MCP-BINÄR: klienten (Cline/opencode) startar `gnawtreewriter` från
#      ~/.cargo/bin vid spawn och behåller den bilden — därför installerar
#      steg 4, och därför måste daemonen bytas ut för att nya grepp ska nå den.
#
# Användning:
#   scripts/commit-build.sh "<commit-msg>"     # commit → test → build → install
#   scripts/commit-build.sh --skip-commit      # test + build av nuvarande HEAD
#
# Facit (§28.1): exit-kod = testens rc, sedan cargo builds rc. Sedan 0.25.x
# bäddar build.rs in git-sha + byggtid (`GTW_GIT_SHA`), och `doctor` jämför den
# mot HEAD för att svara "kör jag den här källkoden?" (`src/version.rs`).
set -uo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

MSG="${1:-}"
SKIP_COMMIT=false
[[ "${1:-}" == "--skip-commit" ]] && SKIP_COMMIT=true

# 1. Commit FÖRE test/bygg (§28.1).
if $SKIP_COMMIT; then
    # code-index.md är en GENERERAD artefakt: hooken skriver om den vid varje
    # commit men stage:ar den aldrig (P4), så den är alltid "dirty" direkt efter
    # en commit. Räknas den som ocommittat arbete blir --skip-commit oanvändbar
    # för agenter — som committar själva och sedan bara vill bygga.
    DIRTY="$(git status --porcelain | grep -vE '^( M|\?\?) code-index\.md$' || true)"
    if [[ -n "$DIRTY" ]]; then
        echo "FEL: --skip-commit men trädet har ocommittade ändringar:" >&2
        echo "$DIRTY" >&2
        echo "[commit-build] RESULT fail:dirty" >&2
        exit 1
    fi
else
    if [[ -z "$MSG" ]]; then
        echo "Användning: $0 \"<commit-msg>\" | $0 --skip-commit" >&2
        echo "[commit-build] RESULT fail:usage" >&2
        exit 1
    fi
    git add -A
    if ! git commit -m "$MSG"; then
        echo "FEL: commit misslyckades (rc=$?)." >&2
        echo "[commit-build] RESULT fail:commit" >&2
        exit 1
    fi
fi

REV="$(git rev-parse --short HEAD)"
echo "[commit-build] HEAD = $REV"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cargo/builds}"

# TUNGT ARBETE GÅR GENOM DEN GEMENSAMMA CPU-BUDGETEN (operatören 2026-11-28).
#
# `heavy` är VERKSTÄLLIGHETEN: den lägger kommandot i rätt systemd-slice så att
# budgeten faktiskt gäller. Den är medvetet fristående från GnawRelay (verifierat:
# noll kodreferenser, bara en delad conf-fil), så de två frågorna är åtskilda:
#
#   SAKNAD SAMORDNING (GnawRelay nere)  -> bygget får köra, men utan bokning.
#   SAKNAD VERKSTÄLLIGHET (`heavy` borta) -> bygget får INTE köra obegränsat.
#
# Skillnaden är operatörens precisering: en varning räcker inte för det andra fallet,
# för då är "ingen budget" och "budget" samma sak i praktiken. Ett tungt steg utan
# tak kan slå ut maskinen för alla andra agenter, så det avbryts med ett besked om
# hur man återställer verkställigheten — hellre ett ärligt stopp än tyst överlast.
#
# TVÅ GRÄNSER SOM INTE FÅR GLÖMMAS (operatörens precisering):
#   1. Verkställigheten täcker BARA arbete INOM budgeten. Arbete utanför — andra
#      processer, systemtjänster, en annan agents okontrollerade körning — räknas
#      inte in. Så 'heavy' är inte ett löfte om att maskinen aldrig mättas; det är
#      ett löfte om att DETTA arbete inte bidrar till mättnad.
#   2. Verkställighet är inte tilldelning. Arbete under taket delar TAKET med allt
#      annat i samma slice; det innebär ingen garanti om hur mycket det faktiskt
#      får. Det är vad bokningen löser, och därför är en beviljad bokning fortfarande
#      ett villkor för distribution — inte en formalitet heavy gör överflödig.
#
# Nästling är säker: `heavy` inne i en agent-slice kör kommandot direkt och ärver den
# strikta budgeten (mätt i helpern), så ett anrop härifrån kan inte kringgå ett yttre tak.
run_heavy() {
    local kind="$1"; shift
    if ! command -v heavy >/dev/null 2>&1; then
        echo "FEL: 'heavy' saknas — verkställigheten av den gemensamma CPU-budgeten" >&2
        echo "     finns inte, och ett tungt steg får inte köras obegränsat." >&2
        echo "     Återställ den (CPU-granskarens helper, ~/.local/bin/heavy) eller" >&2
        echo "     kör kommandot medvetet själv: $*" >&2
        return 127
    fi

    # TELL THE TEST HARNESS ITS REAL PARALLELISM (measured 2026-11-28).
    #
    # `heavy test` puts us in agent-test.slice (400% = 4 CPUs), but libtest defaults to
    # `nproc` THREADS — 16 here. Twelve threads then sit RUNNABLE-BUT-THROTTLED, which
    # inflates LOAD AVERAGE while the cores are mostly idle: measured load 27 with 79%
    # idle, and the observable was a burst of rustc plus no throughput gain. Load was
    # reporting contention we created, not work being done.
    #
    # This is not a local resource policy: it repeats the slice's own number so the test
    # harness stops over-subscribing. `CARGO_JOBS` is a different knob — it bounds
    # COMPILATION, not test execution, which is why setting it alone did not help.
    local slice_conf="$HOME/.config/heavy/slices.conf"
    local test_pct=""
    if [[ -r "$slice_conf" ]]; then
        # shellcheck disable=SC1090
        test_pct="$(. "$slice_conf" >/dev/null 2>&1; echo "${TEST_CPU_PCT:-}")"
    fi
    local threads=""
    if [[ -n "$test_pct" ]]; then
        threads=$(( test_pct / 100 ))
        [[ "$threads" -lt 1 ]] && threads=1
    fi

    if [[ "$kind" == "test" && -n "$threads" && -z "${RUST_TEST_THREADS:-}" ]]; then
        RUST_TEST_THREADS="$threads" heavy "$kind" -- "$@"
    else
        heavy "$kind" -- "$@"
    fi
}

# 2. Tester (GTW:s enda gate — ingen deploy-grind finns).
run_heavy test cargo test --release
rc=$?
if [[ $rc -ne 0 ]]; then
    echo "FEL: cargo test misslyckades (RC=$rc) — bygges avbruten." >&2
    echo "[commit-build] RESULT fail:test" >&2
    exit $rc
fi

# 3. Bygg release.
run_heavy build cargo build --release
rc=$?
if [[ $rc -ne 0 ]]; then
    echo "FEL: cargo build --release misslyckades (RC=$rc)." >&2
    echo "[commit-build] RESULT fail:build" >&2
    exit $rc
fi

BIN="$CARGO_TARGET_DIR/release/gnawtreewriter"
if [[ ! -x "$BIN" ]]; then
    echo "FEL: binär saknas: $BIN" >&2
    echo "[commit-build] RESULT fail:bin" >&2
    exit 1
fi

# 4. Installera — ENDA anledningen: MCP-klienten startar
#    ~/.cargo/bin/gnawtreewriter, inte target-katalogen. Utan detta steg
#    bygger vi en binär som ingen klient någonsin startar (uppmätt 2026-11-10:
#    en hel session där "fixen inte tog" berodde på exakt detta glapp).
#    Ingen omkompilering — samma features (se feature-listan nedan) och
#    samma CARGO_TARGET_DIR, så det är en kopiering.
#
#    `mamba` MÅSTE med (fynd 2026-11-19, mätt live): default-features är
#    ["ai", "mcp"] och `mamba` gatar HELA det generativa lagret (L4:
#    explain / summarize / investigate / edit_ask). Utan den installeras en
#    binär där varje L4-verktyg svarar "requires the 'mamba' feature" —
#    alltså byggt, testat, installerat och oåtkomligt. Samma M14-klass som
#    en grind ingen kör. Namnet beskriver ingen modell (den gatar LFM2.5,
#    inte Mamba); det är en separat, medveten namnfråga.
cargo install --path . --features ai,mcp,mamba
rc=$?
if [[ $rc -ne 0 ]]; then
    echo "FEL: cargo install misslyckades (RC=$rc) — MCP ser fortfarande den gamla binären." >&2
    echo "[commit-build] RESULT fail:install" >&2
    exit $rc
fi

echo "[commit-build] KLART: rev $REV → $BIN (mtime $(date -r "$BIN" '+%F %T'))"
echo "[commit-build] installerad: $(command -v gnawtreewriter) ($(~/.cargo/bin/gnawtreewriter --version 2>/dev/null || echo '?') )"
echo "[commit-build] OBS: (1) Motor2 plockar upp GTW-källkoden vid nästa Motor2-bygge (path-dep)."
echo "[commit-build] OBS: (2) MCP-klienten (Cline/opencode) kör den binär den startade med —"
echo "                  nya grepp når den först när daemonen bytts ut:"
echo "                  scripts/daemon-hygiene.sh reap --yes   (dödar även din egen daemon)"
echo "                  kör det mellan sessioner, eller starta om klienten."

# 5. Fråga om reap — men ALDRIG när stdin inte är en terminal.
#    En agent som kör det här skriptet skulle annars blockera på `read` för
#    evigt (uppmätt mönster: agenter kör skript icke-interaktivt). Styr utan
#    fråga med GTW_REAP=yes|no.
ask_reap() {
    local svar
    case "${GTW_REAP:-ask}" in
        yes) scripts/daemon-hygiene.sh reap --yes ;;
        no) echo "[commit-build] reap hoppad (GTW_REAP=no)." ;;
        *)
            if [[ -t 0 ]]; then
                read -r -p "Döda gamla MCP-daemoner nu? (dödar även denna sessions) [j/N] " svar || svar=""
                case "$svar" in
                    j|J|ja|JA|y|Y) scripts/daemon-hygiene.sh reap --yes ;;
                    *) echo "[commit-build] hoppar reap — kör scripts/daemon-hygiene.sh reap --yes när du vill." ;;
                esac
            else
                echo "[commit-build] icke-interaktiv körning: frågar inte (GTW_REAP=yes tvingar)."
            fi
            ;;
    esac
}

ask_reap

# 6. Artifact gate: CI runs `code-index . --check`, so the tree we leave behind
#    must pass it. The artifact is refreshed HERE (after install, with the NEW
#    binary) because rendering it with the previous binary can differ by the
#    version stamp and by items the new build just learned to extract.
#    Before this step the artifact was refreshed by nothing at all in a repo
#    without a git hook, so commits touching src/ went to CI red (2026-11-11).
if [[ -f code-index.md && -x "$HOME/.cargo/bin/gnawtreewriter" ]]; then
    "$HOME/.cargo/bin/gnawtreewriter" code-index . --check --fix >/dev/null 2>&1 || true
    # Cargo.lock is generated too, and a version bump dirties it: leaving it
    # behind produced a tag whose lockfile still named the previous version
    # (2026-11-11). Stage both, commit once, keep the tree clean.
    if [[ -n "$(git status --porcelain code-index.md Cargo.lock)" ]]; then
        git add code-index.md
        [[ -f Cargo.lock ]] && git add Cargo.lock
        if git commit -q -m "chore(code-index): refresh artifact + lockfile after build"; then
            echo "[commit-build] artefakten/lockfilen var inaktuell — committad separat (trädet förblir rent)."
        fi
    fi
    if ! "$HOME/.cargo/bin/gnawtreewriter" code-index . --check >/dev/null 2>&1; then
        echo "[commit-build] VARNING: code-index.md är fortfarande inaktuell — CI kommer att faila." >&2
        echo "[commit-build] RESULT fail:code-index" >&2
        exit 1
    fi
fi

# Maskinläsbart facit SIST — en agent läser `tail -1`, inte prosan ovanför.
echo "[commit-build] RESULT ok"
