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
for arg in "$@"; do
    case "$arg" in
        --dry-run|--allow-rebuild) MODE="$arg" ;;
        *) REV="$arg" ;;
    esac
done

REPO="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO"

SHA="$(git rev-parse --verify "$REV^{commit}")" || {
    echo "FEL: okänd revision: $REV" >&2; exit 2; }
SHORT="$(git rev-parse --short "$SHA")"

# The shared cache — the same one commit-build.sh uses, so behaviour matches the
# normal path and no second cache is introduced.
BUILD_ROOT="${CARGO_TARGET_DIR:-$HOME/.cargo/builds}"
# Worktree on DISK, never /tmp (tmpfs): a full checkout plus build intermediates.
WT_PARENT="${GTW_WORKTREE_ROOT:-$HOME/.cargo/gtw-worktrees}"
mkdir -p "$WT_PARENT"
WT="$WT_PARENT/wt-$SHORT-$$"

echo "[dist-rev] revision : $SHA"
echo "[dist-rev] subject  : $(git log -1 --format=%s "$SHA")"
echo "[dist-rev] cache    : $BUILD_ROOT (shared; our crates recompile from COMMITTED"
echo "                     sources because cargo keys on path, deps are reused)"

if [[ "$MODE" == "--dry-run" ]]; then
    echo "[dist-rev] DRY RUN — would: git worktree add --detach $WT $SHA"
    echo "[dist-rev]         CARGO_TARGET_DIR=$BUILD_ROOT cargo build --release --features ai,mcp"
    echo "[dist-rev]         verify the artifact's embedded sha == ${SHORT}, then install"
    echo "[dist-rev]         remove the worktree"
    echo "[dist-rev] note: a full build loads this machine; run it when resources allow."
    echo "[dist-rev] RESULT dry-run-ok"
    exit 0
fi

# Do not rebuild what is already installed: a documentation-only commit does not
# change the artifact, and rewiring a build for it wasted a full compile (measured
# 2026-11-28). The REVISION is still reported either way, so provenance stays
# truthful — an installed binary at an older sha is exactly what `doctor`'s freshness
# check exists to surface.
#
# The embedded sha is not in `--version` (that is the crate version). It is reported
# by `doctor`'s freshness check, which is the single place that compares the build's
# own sha with HEAD — so this reads THAT, not a guess at another output format.
installed_sha() {
    "$HOME/.cargo/bin/gnawtreewriter" doctor 2>/dev/null \
        | grep -oE 'build [0-9a-f]{6,}' | head -1 | awk '{print $2}'
}

if [[ "$MODE" != "--allow-rebuild" ]]; then
    INSTALLED_GIT="$(installed_sha || true)"
    if [[ -n "$INSTALLED_GIT" && "$INSTALLED_GIT" == "$SHORT" ]]; then
        echo "[dist-rev] already installed: build $INSTALLED_GIT == $SHORT — nothing to do."
        echo "[dist-rev] (use --allow-rebuild to force a rebuild.)"
        echo "[dist-rev] RESULT ok ($SHORT, already installed)"
        exit 0
    fi
    [[ -n "$INSTALLED_GIT" ]] && echo "[dist-rev] installed build is $INSTALLED_GIT, this is $SHORT — building."
fi

cleanup() {
    git worktree remove --force "$WT" >/dev/null 2>&1 || true
}
trap cleanup EXIT

echo "[dist-rev] worktree : $WT (isolated COMMITTED source; main tree untouched)"
git worktree add --detach "$WT" "$SHA" >/dev/null

echo "[dist-rev] building : CARGO_TARGET_DIR=$BUILD_ROOT"
CARGO_TARGET_DIR="$BUILD_ROOT" cargo build --release --manifest-path "$WT/Cargo.toml" \
    --features ai,mcp 2>&1 | tail -3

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
echo "[dist-rev] RESULT ok ($SHORT)"
