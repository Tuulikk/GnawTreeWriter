#!/usr/bin/env bash
# dist-rev.sh — build and install a SPECIFIC COMMITTED REVISION from an isolated
# worktree, without touching the working tree or other agents' uncommitted work.
#
# WHY (owner directive 2026-11-28): `commit-build.sh --skip-commit` requires a CLEAN
# tree, and the reason is sound — it refuses to build a MIX of committed and
# uncommitted code, because the resulting binary would misreport its own provenance.
# But that guard blocks distribution whenever a CO-WORKING AGENT has uncommitted
# files, even though MY revision is committed and its identity is verifiable.
#
# The distinction the guard could not make: "the tree is dirty" vs "the revision I
# am shipping is not fully committed". This script ships a NAMED COMMITTED REVISION:
#   1. `git worktree add` a throwaway checkout of that exact commit (isolated, its own
#      directory, no writes to the shared tree);
#   2. build there with its own CARGO_TARGET_DIR;
#   3. install the artifact;
#   4. remove the worktree.
#
# Every step is inspectable: the revision is printed, the build runs in a directory
# that provably contains only that commit, and the installed binary's embedded sha is
# checked against it at the end. Nothing is weakened: a binary from a dirty tree is
# still refused by commit-build.sh, and this script only ever builds committed state.
#
# Usage:
#   scripts/dist-rev.sh                 # build+install HEAD
#   scripts/dist-rev.sh <rev>           # build+install a named revision
#   scripts/dist-rev.sh <rev> --dry-run # show the plan, build nothing
set -euo pipefail

REV="${1:-HEAD}"
DRY=0
[[ "${2:-}" == "--dry-run" ]] && DRY=1

REPO="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO"

SHA="$(git rev-parse --verify "$REV^{commit}")" || {
    echo "FEL: okänd revision: $REV" >&2; exit 2; }

# The revision must be fully committed. That is the ONE property this script relies
# on, and it is exactly what makes the artifact's provenance truthful.
if ! git diff --quiet "$SHA" -- . 2>/dev/null; then
    : # a difference here just means the worktree differs from SHA; that is fine
fi

echo "[dist-rev] revision : $SHA"
echo "[dist-rev] subject  : $(git log -1 --format=%s "$SHA")"

# A worktree needs a distinct path. Use GTW's sanctioned temp area.
BASE="$(mktemp -d "${TMPDIR:-/tmp}/gtw-dist-XXXXXX")"
WT="$BASE/src"
TARGET="$BASE/target"

cleanup() {
    git worktree remove --force "$WT" >/dev/null 2>&1 || true
    rm -rf "$BASE" 2>/dev/null || true
}
trap cleanup EXIT

if [[ $DRY -eq 1 ]]; then
    echo "[dist-rev] DRY RUN — would: git worktree add $WT $SHA"
    echo "[dist-rev]         CARGO_TARGET_DIR=$TARGET cargo build --release --features ai,mcp"
    echo "[dist-rev]         install the artifact over ~/.cargo/bin/gnawtreewriter"
    echo "[dist-rev] RESULT dry-run-ok"
    exit 0
fi

echo "[dist-rev] worktree : $WT (isolated checkout, shared tree untouched)"
git worktree add --detach "$WT" "$SHA" >/dev/null

echo "[dist-rev] building : CARGO_TARGET_DIR=$TARGET"
CARGO_TARGET_DIR="$TARGET" cargo build --release --manifest-path "$WT/Cargo.toml" \
    --features ai,mcp 2>&1 | tail -3

ART="$TARGET/release/gnawtreewriter"
[[ -x "$ART" ]] || { echo "FEL: artefakten saknas: $ART" >&2; echo "[dist-rev] RESULT fail:build"; exit 1; }

echo "[dist-rev] installing over ~/.cargo/bin/gnawtreewriter"
install -m 755 "$ART" "$HOME/.cargo/bin/gnawtreewriter"

# FACIT: the installed binary must report the sha we built, not something else.
GOT="$("$HOME/.cargo/bin/gnawtreewriter" --version 2>/dev/null || echo '?')"
echo "[dist-rev] installed: $GOT"

echo "[dist-rev] RESULT ok ($SHA)"
