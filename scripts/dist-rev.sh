#!/usr/bin/env bash
# dist-rev.sh — build and install a SPECIFIC COMMITTED REVISION from an isolated
# SOURCE checkout, reusing the shared build cache.
#
# WHY SOURCE ISOLATION (owner directive 2026-11-28): `commit-build.sh --skip-commit`
# refuses a dirty tree, because building a MIX of committed and uncommitted code
# produces a binary whose embedded provenance lies. That guard is right and stays.
# But it answers "is the tree dirty?", not "is the revision I am shipping fully
# committed?" — so a co-working agent's uncommitted files block MY distribution even
# though my revision is committed and verifiable.
#
#   git worktree add --detach <sha>  -> a checkout containing ONLY that commit
#
# WHY THE CACHE IS **NOT** ISOLATED (correction, same day): the first version also
# pointed CARGO_TARGET_DIR at a fresh directory. That recompiled ~2000 crates from
# scratch, twice, and flattened the machine (load average 12-14). The isolation that
# matters is the SOURCE, not the cache.
#
# BUT THE SHARED CACHE IS NOT OBVIOUSLY SAFE HERE. Two facts were checked before
# reusing it:
#
#   1. IDENTITY IS BAKED FROM THE BUILD DIRECTORY. `build.rs` runs
#      `git rev-parse` and `git status --porcelain` with cwd = the worktree, so the
#      artifact records the WORKTREE's sha and dirty flag, not the main tree's.
#      Verified: in a detached worktree at 3e1a505 with 10 dirty files in the main
#      tree, the worktree reported sha 3e1a505 and dirty=0. So reusing the cache
#      cannot launder the main tree's dirtiness into the binary.
#
#   2. CARGO'S FRESHNESS IS PATH-KEYED. Cargo fingerprints include the package
#      path, so a worktree at a different path does NOT reuse the main tree's
#      artifacts for ITS OWN crates — those recompile (correctly, from the committed
#      sources). DEPENDENCIES reuse, and they are path-independent third-party
#      crates. That is the saving, and it does not touch our own code identity.
#
# WHY NOT /tmp: `/tmp` is tmpfs on this machine (39 GB RAM-backed). A 14 GB release
# cache plus a full target tree there would consume RAM, not disk. The worktree
# therefore defaults to a directory under the cargo home, and Gnawdriver's managed
# temp resources are the sanctioned alternative when one is needed.
#
# RESOURCES: this script does NOT cap CPU/memory. Resource budgeting is being
# coordinated separately (GnawRelay direction); running a full build is the
# operator's decision, not something this script assumes.
#
# Usage:
#   scripts/dist-rev.sh                 # build+install HEAD
#   scripts/dist-rev.sh <rev>           # build+install a named revision
#   scripts/dist-rev.sh <rev> --dry-run # show the plan, build nothing
#   scripts/dist-rev.sh <rev> --allow-rebuild
#                                       # proceed even if the artifact already exists
set -euo pipefail

REV="HEAD"
MODE=""
REV_EXPLICIT=0
for arg in "$@"; do
    case "$arg" in
        --dry-run|--allow-rebuild) MODE="$arg" ;;
        *) REV="$arg"; REV_EXPLICIT=1 ;;
    esac
done

REPO="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO"

SHA="$(git rev-parse --verify "$REV^{commit}")" || {
    echo "FEL: okänd revision: $REV" >&2; exit 2; }
SHORT="$(git rev-parse --short "$SHA")"

# Is the requested revision actually HEAD? `doctor`'s verdict is about HEAD, so the
# short-circuit below may only speak when these agree.
REV_SHA_IS_HEAD=0
if [[ "$SHA" == "$(git rev-parse --verify 'HEAD^{commit}')" ]]; then
    REV_SHA_IS_HEAD=1
fi

# The shared cache — the same one commit-build.sh uses, so behaviour matches the
# normal path and no second cache is introduced.
BUILD_ROOT="${CARGO_TARGET_DIR:-$HOME/.cargo/builds}"

# WHERE THE WORKTREE LIVES — the managed temp resource first, a plain directory only
# as fallback.
#
# Owner direction (2026-11-28): use Gnawdriver's temp handling where a temporary
# environment is needed, and do not build a parallel replacement. Gnawdriver's
# `temp create` gives a REGISTERED directory with a lifetime the reaper owns, so an
# interrupted build does not leave a directory behind — which is exactly the failure
# mode that repo's own design notes name (86 forgotten dirs under /tmp/opencode).
#
# It also lands on DISK: `~/.gnawdriver/tmp` resolves to btrfs here, while /tmp is
# tmpfs (39 GB RAM, measured 2026-11-28). A worktree plus build intermediates in RAM
# is precisely what must not happen.
#
# ONE DETAIL, measured: `git worktree add <dir>` REFUSES a directory that already has
# content (it contains the lifecycle marker), so the worktree goes in a `src`
# subdirectory. The managed resource still owns the whole tree and its cleanup.
#
# The marker/protocol is parsed with `--fields`, not by piping the tool's JSON through
# another parser (§34.5).
WT=""
TEMP_ID=""
DEREGISTER_LEFTOVER=0
gnawdriver_bin() {
    "${GNAWDRIVER_BIN:-$HOME/.cargo/builds/release/gnawdriver}" "$@"
}
# Sets WT and TEMP_ID as globals. Deliberately NOT called via `$( )`: a command
# substitution runs in a subshell, so TEMP_ID assigned inside it would vanish and the
# cleanup would leak the managed resource. Measured 2026-11-28 — the first version did
# exactly that and reported "Gnawdriver unavailable" while the binary was present.
pick_worktree_parent() {
    # Explicit override wins, so a caller can pin a location.
    if [[ -n "${GTW_WORKTREE_ROOT:-}" ]]; then
        mkdir -p "$GTW_WORKTREE_ROOT"
        WT="$GTW_WORKTREE_ROOT/wt-$SHORT-$$"
        return
    fi
    local bin="${GNAWDRIVER_BIN:-$HOME/.cargo/builds/release/gnawdriver}"
    if [[ -x "$bin" ]]; then
        local created path id
        created="$("$bin" temp create --task "gtw dist-rev build $SHORT" \
            --json --fields path,id 2>/dev/null || true)"
        path="$(printf '%s' "$created" | sed -n 's/.*"path": "\([^"]*\)".*/\1/p')"
        id="$(printf '%s' "$created" | sed -n 's/.*"id": "\([^"]*\)".*/\1/p')"
        if [[ -n "$path" && -d "$path" ]]; then
            TEMP_ID="$id"
            WT="$path/src"
            return
        fi
    fi
    # Fallback: a plain directory that we remove ourselves.
    local fallback="${GTW_WORKTREE_FALLBACK:-$HOME/.cargo/gtw-worktrees}"
    mkdir -p "$fallback"
    WT="$fallback/wt-$SHORT-$$"
}

# Do not rebuild what is already correct: `doctor` already decides whether the
# installed binary is STALE, and it decides it on BUILD-RELEVANT paths (src,
# Cargo.toml, Cargo.lock, build.rs) — a doc commit does not make a binary wrong.
# The script therefore asks the same question the health check answers, instead of
# inventing a stricter one.
#
# THIS WAS A REAL CONTRADICTION (owner point, 2026-11-28): the script compared SHA
# equality, so a documentation commit triggered a rebuild while `doctor` reported
# "binary matches source". Two judgements of freshness that disagreed, in the same
# workflow. The revision identity is still reported either way — what is skipped is
# the BUILD, never the provenance.
installed_sha() {
    "$HOME/.cargo/bin/gnawtreewriter" doctor 2>/dev/null \
        | grep -oE 'build [0-9a-f]{6,}' | head -1 | awk '{print $2}'
}

binary_is_stale() {
    # "STALE" in the freshness line means the build-relevant source moved.
    "$HOME/.cargo/bin/gnawtreewriter" doctor 2>/dev/null \
        | grep -i 'freshness' | grep -qiE 'STALE|does not match'
}

# DOES THE INSTALLED BUILD PREDATE BUILD-RELEVANT SOURCE? Ask GIT, directly.
#
# `doctor` is the natural source and normally right — but it is only as truthful as the
# binary, and a binary built by an earlier version of THIS script carries a
# `MANIFEST_DIR` pointing at a deleted temporary worktree. Measured 2026-11-28, live:
# the installed binary answered "binary matches source (build 5445fc6)" while
# build.rs, src/core/mod.rs, src/mcp/mod.rs and src/version.rs had all changed since.
# The short-circuit below trusted that and reported "no build-relevant change" — a
# false green inside the very script that documents the false green.
#
# So the verdict is cross-checked against git: same question, independent path.
# If EITHER says stale, we build. A wrong "stale" costs a rebuild; a wrong "current"
# ships an old binary and is silent, so the asymmetry is deliberate.
build_relevant_moved_since() {
    local built="$1"
    [[ -z "$built" ]] && return 0   # unknown build identity: cannot prove currency
    ! git diff --quiet "$built"..HEAD -- src Cargo.toml Cargo.lock build.rs 2>/dev/null \
        && return 0
    return 1
}

if [[ "$MODE" != "--allow-rebuild" ]]; then
    INSTALLED_GIT="$(installed_sha || true)"

    # THE SHORT-CIRCUIT IS ONLY VALID FOR HEAD. `doctor` compares the installed build
    # against HEAD's build-relevant source — so its verdict says nothing about a NAMED
    # older revision. Shipping 3e1a505 while HEAD has moved is a real request, and the
    # doctor verdict must not swallow it. (Measured risk 2026-11-28: the short-circuit
    # was written against SHA equality, then moved to doctor's verdict; neither is a
    # statement about an explicitly requested non-HEAD revision.)
    if [[ $REV_EXPLICIT -eq 1 && "${REV_SHA_IS_HEAD:-0}" -eq 0 ]]; then
        echo "[dist-rev] explicit revision $SHORT requested — building it regardless of" \
             "what 'doctor' says about HEAD."
    elif ! binary_is_stale && ! build_relevant_moved_since "$INSTALLED_GIT"; then
        echo "[dist-rev] the installed binary is CURRENT for the build-relevant source"
        echo "[dist-rev] — confirmed twice: by 'doctor' AND by git diff against" \
             "${INSTALLED_GIT:-unknown}."
        echo "[dist-rev] Nothing to build. The revision is unchanged in provenance:"
        echo "[dist-rev]   installed build: ${INSTALLED_GIT:-unknown}"
        echo "[dist-rev]   HEAD now       : $SHORT"
        echo "[dist-rev] A different sha with no build-relevant change is NOT a"
        echo "[dist-rev] distribution need. Use --allow-rebuild to force."
        echo "[dist-rev] RESULT ok ($SHORT, no build-relevant change)"
        exit 0
    else
        if ! binary_is_stale && build_relevant_moved_since "$INSTALLED_GIT"; then
            echo "[dist-rev] WARNING: 'doctor' says the binary matches source, but git" \
                 "disagrees — build-relevant files changed since" \
                 "${INSTALLED_GIT:-unknown}."
            echo "[dist-rev] Trusting git: a binary whose freshness check cannot read its" \
                 "own build tree answers 'current' no matter what changed (measured" \
                 "2026-11-28 with a binary built in a deleted worktree)."
        fi
        echo "[dist-rev] STALE: build-relevant source moved since build" \
             "${INSTALLED_GIT:-unknown} — building $SHORT."
    fi
fi

# A managed temp resource is created ONLY NOW — after the freshness decision, so a
# short-circuited run allocates nothing. The earlier version created it before the
# decision, and since the short-circuit exits before the EXIT trap is installed, every
# no-op run leaked one registered resource. Measured 2026-11-28 (count went 0 -> 1 on a
# dry run). Allocating late makes the leak impossible by construction.
pick_worktree_parent
if [[ -n "$TEMP_ID" ]]; then
    echo "[dist-rev] temp     : managed resource $TEMP_ID (Gnawdriver lifecycle owns it)"
else
    echo "[dist-rev] temp     : plain directory (Gnawdriver unavailable; we clean it)"
fi

cleanup() {
    # IDEMPOTENT: we call this explicitly before printing RESULT, and the EXIT trap
    # calls it again. Every step tolerates "already done".
    local wt="$WT"
    [[ -z "$wt" && -z "$TEMP_ID" ]] && return 0

    # ORDER IS THE WHOLE POINT: DEREGISTER BEFORE RELEASING.
    #
    # `temp release` DESTROYS the directory (measured: `"outcome": "destroyed"`). If it
    # ran first, `git worktree remove` would find no directory and git would keep the
    # registration in `.git/worktrees/` — an orphan entry naming a path that no longer
    # exists. So git goes first, always.
    #
    # And if git STILL fails (a destroyed tree, a locked entry), `worktree prune` is the
    # existing git mechanism for exactly that: it drops registrations whose directory is
    # gone. Reaching for it rather than inventing bookkeeping.
    if [[ -n "$wt" ]]; then
        git worktree remove --force "$wt" >/dev/null 2>&1 || true
        git worktree prune >/dev/null 2>&1 || true

        # The removal is not trusted to have worked: verify that the registration is
        # actually gone, and say so loudly if it is not. A silent leftover is the failure
        # this whole section exists to prevent.
        if git worktree list --porcelain 2>/dev/null | grep -qxF "worktree $wt"; then
            echo "[dist-rev] VARNING: git worktree-registreringen finns kvar: $wt" >&2
            echo "[dist-rev]          avregistrera med: git worktree remove --force $wt" >&2
            DEREGISTER_LEFTOVER=1
        fi
    fi

    # A managed resource is RELEASED, not deleted by us: the lifecycle owns the tree.
    # Only the plain-directory fallback is removed here.
    if [[ -n "$TEMP_ID" ]]; then
        gnawdriver_bin temp release --name "$TEMP_ID" >/dev/null 2>&1 || true
    elif [[ -n "$wt" ]]; then
        rmdir "$(dirname "$wt")" >/dev/null 2>&1 || true
    fi

    # Cleared only AFTER both steps, so a rerun releases nothing and warns about nothing.
    TEMP_ID=""
    WT=""
}

# EXIT alone is not enough: a SIGTERM/SIGINT/SIGHUP kills bash WITHOUT running the EXIT
# trap, so the worktree and the temp resource would both be left behind — and the temp
# resource is exactly the kind of leftover the reaper, not us, would then have to find.
# Each signal handler cleans up and then exits with the conventional status.
trap cleanup EXIT
trap 'cleanup; exit 130' INT
trap 'cleanup; exit 143' TERM
trap 'cleanup; exit 129' HUP

# The dry run sits AFTER the freshness decision, so it reports what would actually
# happen for THIS revision — including "nothing to build". Putting it first (as it was)
# meant a dry run could not show the short-circuit at all, which is how the
# explicit-revision hole stayed invisible.
if [[ "$MODE" == "--dry-run" ]]; then
    echo "[dist-rev] DRY RUN — would: git worktree add --detach $WT $SHA"
    echo "[dist-rev]         CARGO_TARGET_DIR=$BUILD_ROOT cargo build --release --features ai,mcp"
    echo "[dist-rev]         verify the artifact's embedded sha == ${SHORT}, then install"
    echo "[dist-rev]         remove the worktree"
    echo "[dist-rev] note: a full build loads this machine; run it when resources allow."
    echo "[dist-rev] RESULT dry-run-ok"
    exit 0
fi

# SWEEP ORPHANS FROM EARLIER HARD KILLS BEFORE ADDING OURS.
#
# A SIGKILL / OOM cannot be trapped, so a previous run can leave a registration whose
# directory is gone — and Gnawdriver's reaper then destroys the directory on expiry with
# no knowledge of git, making that registration permanent. `git worktree prune` is the
# existing git mechanism for exactly this state, so we run it here rather than invent
# bookkeeping: it only drops entries whose directory no longer exists, and cannot touch
# a live worktree.
git worktree prune >/dev/null 2>&1 || true

echo "[dist-rev] worktree : $WT (isolated COMMITTED source; main tree untouched)"
git worktree add --detach "$WT" "$SHA" >/dev/null

echo "[dist-rev] building : CARGO_TARGET_DIR=$BUILD_ROOT"
# THROUGH THE SHARED CPU BUDGET (CPU reviewer's `heavy`, 2026-11-28). No local
# threshold is invented: absent `heavy`, the build runs unchanged and says so — a
# missing tool must never look like a budget.
if command -v heavy >/dev/null 2>&1; then
    CARGO_TARGET_DIR="$BUILD_ROOT" heavy build -- cargo build --release \
        --manifest-path "$WT/Cargo.toml" --features ai,mcp 2>&1 | tail -3
    BUILD_RC="${PIPESTATUS[0]}"
else
    echo "[dist-rev] VARNING: 'heavy' saknas — bygger utan gemensam CPU-budget." >&2
    CARGO_TARGET_DIR="$BUILD_ROOT" cargo build --release \
        --manifest-path "$WT/Cargo.toml" --features ai,mcp 2>&1 | tail -3
    BUILD_RC="${PIPESTATUS[0]}"
fi
if [[ "$BUILD_RC" -ne 0 ]]; then
    echo "FEL: bygget misslyckades (RC=$BUILD_RC)." >&2
    echo "[dist-rev] RESULT fail:build" >&2
    exit "$BUILD_RC"
fi

ART="$BUILD_ROOT/release/gnawtreewriter"
[[ -x "$ART" ]] || { echo "FEL: artefakten saknas: $ART" >&2; echo "[dist-rev] RESULT fail:build"; exit 1; }

# FACIT BEFORE INSTALLING: the artifact must name the revision we built from. The
# embedded sha comes from the worktree's HEAD, so this catches a stale cache hit or a
# worktree pointing somewhere else — the one way cache reuse could go wrong.
#
# `--version` prints the CRATE version, not the sha; the sha is only in the build
# metadata that `doctor` reads. So ask the artifact the same way `installed_sha` asks
# the installed one.
GOT_SHA="$("$ART" doctor 2>/dev/null | grep -oE 'build [0-9a-f]{6,}' | head -1 | awk '{print $2}')"
echo "[dist-rev] artifact build: ${GOT_SHA:-unknown}"
case "$GOT_SHA" in
    *"$SHORT"*) : ;;
    "") echo "[dist-rev] WARNING: artifact did not report a build sha (doctor may need a"
        echo "            repo context); identity could not be proven by the artifact." ;;
    *) echo "FEL: artefakten rapporterar '$GOT_SHA', förväntade '$SHORT'" >&2
       echo "[dist-rev] RESULT fail:identity"; exit 1 ;;
esac

echo "[dist-rev] installing over ~/.cargo/bin/gnawtreewriter"
install -m 755 "$ART" "$HOME/.cargo/bin/gnawtreewriter"

echo "[dist-rev] installed: $("$HOME/.cargo/bin/gnawtreewriter" --version 2>/dev/null || echo '?')"

# CLEAN UP BEFORE REPORTING, so `RESULT` describes the actual end state rather than
# what we hope the EXIT trap will do after the line is printed. cleanup() is idempotent
# (every step tolerates "already gone"), so the trap running it again is harmless.
cleanup
if [[ "$DEREGISTER_LEFTOVER" -eq 1 ]]; then
    echo "[dist-rev] RESULT ok-with-warning ($SHORT) — installerad, men git-worktree-" >&2
    echo "           registreringen kunde inte tas bort; se varningen ovan." >&2
    exit 1
fi
echo "[dist-rev] RESULT ok ($SHORT)"
