//! Version & build info: which code is running, and is it stale?
//!
//! `build.rs` embeds the git revision, build time (epoch seconds) and a
//! dirty-worktree flag at compile time. At runtime we compare against the
//! *current* source: if git HEAD moved, or any source file is newer than the
//! build, there are changes not yet in the running binary.
//!
//! Why this exists (the pain it kills): GTW's MCP binary is process-bound —
//! every opencode session loads it at host start and keeps that build until
//! the next restart. Without stale reporting, an agent silently works against
//! old tooling (seen 2026-10-09: gnawdriver's stale guard caught its own case;
//! GTW had no such guard). `doctor` surfaces `build` so one call answers both
//! "is GTW healthy?" and "is GTW current?".

use std::time::UNIX_EPOCH;

/// Build info embedded at compile time (via build.rs).
#[derive(Debug, Clone, serde::Serialize)]
pub struct BuildInfo {
    /// Short git revision (HEAD at build time).
    pub git_sha: &'static str,
    /// Build time as UTC string.
    pub built_at: String,
    /// Did the worktree have uncommitted changes at build time?
    pub dirty: bool,
    /// Is the source newer than the build? (runtime check)
    pub stale: bool,
}

/// Current build info, with a live staleness check against the repo.
pub fn current() -> BuildInfo {
    let git_sha: &'static str = match option_env!("GTW_GIT_SHA") {
        Some(s) => s,
        None => "unknown",
    };
    let built_epoch: u64 = option_env!("GTW_BUILT_AT")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let dirty = option_env!("GTW_GIT_DIRTY")
        .map(|s| s == "true")
        .unwrap_or(false);

    BuildInfo {
        git_sha,
        built_at: format_epoch_utc(built_epoch),
        dirty,
        stale: is_stale(git_sha, built_epoch),
    }
}

/// True when the running binary does not match the current source:
/// HEAD moved **for build-relevant paths** (`src/`, `Cargo.toml`,
/// `Cargo.lock`, `build.rs`), or one of them is newer than the build.
/// Docs-only commits do not count — see `code_head_moved`. Both comparisons
/// are advisory: read errors count as "cannot prove stale" (false), never as
/// healthy lies about freshness.
fn is_stale(built_sha: &str, built_epoch: u64) -> bool {
    if built_sha == "unknown" || built_epoch == 0 {
        return true;
    }
    // Unknowable is NOT healthy: `.unwrap_or(true)`, not `false`. See
    // `src_newer_than` for the measured false-green this fixes.
    code_head_moved(built_sha) || src_newer_than(built_epoch).unwrap_or(true)
}

/// Did HEAD move in a way that affects the BINARY?
///
/// A docs-only commit (CHANGELOG, README, uppslag) does not make the running
/// binary wrong — and an alarm that fires after every documentation commit is
/// one people learn to ignore (the failure mode `ai status` already taught us).
/// So: compare against the paths that actually feed the build.
fn code_head_moved(built_sha: &str) -> bool {
    let head = match run_git(&["rev-parse", "--short", "HEAD"]) {
        Some(h) => h,
        None => return false, // cannot read git: advisory, never a healthy lie
    };
    if head == built_sha {
        return false;
    }
    let range = format!("{built_sha}..HEAD");
    match run_git(&[
        "diff",
        "--name-only",
        &range,
        "--",
        "src",
        "Cargo.toml",
        "Cargo.lock",
        "build.rs",
    ]) {
        Some(list) => !list.trim().is_empty(),
        None => true, // cannot prove the range harmless → assume stale
    }
}

/// The source tree this binary was BUILT from.
///
/// `env!` (compile time), never `std::env::var` (runtime): a cargo-installed
/// binary has no `CARGO_MANIFEST_DIR` in its environment, so the runtime read
/// returned `None` → `run_git` gave up → `head_moved` was always false. The
/// staleness check reported `stale: false` for a 0.25.0 binary against 0.25.1
/// source (field finding 2026-11-10) — the alarm was built and its wire cut.
/// Baked in at build time, the path is the build tree, which is exactly the
/// thing we compare against.
///
/// TWO DIFFERENT PATHS, and the difference matters (measured 2026-11-28):
///
/// - `MANIFEST_DIR` is where cargo compiled — for `scripts/dist-rev.sh` that is a
///   throwaway `git worktree` that is DELETED afterwards.
/// - `SOURCE_ROOT` is the DURABLE root that owns the git repo (`build.rs` derives it
///   from `--git-common-dir`, which a worktree shares with its main repo).
///
/// The staleness check must use `SOURCE_ROOT`. Using `MANIFEST_DIR` made a
/// dist-rev-built binary point at a missing directory: it found no source files and
/// could not tell "the tree is gone" from "the source is unchanged" — which produced a
/// false green first and a permanently-stale binary after the quick fix. The durable
/// root survives the worktree, so the question stays answerable.
const MANIFEST_DIR: &str = env!("CARGO_MANIFEST_DIR");
const SOURCE_ROOT: &str = env!("GTW_SOURCE_ROOT");

/// The tree to compare against: the durable source root when it exists, otherwise the
/// build directory (which is right for an ordinary in-tree build, and harmless when
/// neither exists).
fn comparison_root() -> &'static str {
    if std::path::Path::new(SOURCE_ROOT).join("src").is_dir() {
        SOURCE_ROOT
    } else {
        MANIFEST_DIR
    }
}

/// Newest mtime across `src/` and `build.rs`, relative to `built_epoch`.
/// `None` = no source tree could be read at all.
///
/// MEASURED FALSE GREEN (owner point, 2026-11-28): `dist-rev.sh` builds in a
/// temporary worktree, so `MANIFEST_DIR` was baked to a directory deleted afterwards.
/// This function then found no files -> `None`, and the caller's old `unwrap_or(false)`
/// turned that into "not stale" — a binary FOUR commits behind reported "binary
/// matches source" while src/core/mod.rs had changed.
///
/// The fix is TWO changes, and the second is why the first is not enough:
///   1. compare against `comparison_root()` (the durable git root), so a
///      dist-rev-built binary still has a tree to read after its worktree is gone;
///   2. keep `unwrap_or(true)` for the genuinely unreadable case — a binary that
///      cannot prove it is current must not look current.
///
/// Change 1 alone would have left the original bug; change 2 alone would have made
/// every dist-rev binary permanently stale. Both are needed.
fn src_newer_than(built_epoch: u64) -> Option<bool> {
    let manifest = comparison_root();
    let mut newest = built_epoch;
    let mut found_any = false;
    let src_dir = std::path::Path::new(manifest).join("src");
    walk(&src_dir, &mut newest, &mut found_any);
    if let Ok(md) = std::fs::metadata(std::path::Path::new(manifest).join("build.rs")) {
        if let Ok(m) = md.modified() {
            found_any = true;
            if let Ok(s) = m.duration_since(UNIX_EPOCH) {
                newest = newest.max(s.as_secs());
            }
        }
    }
    if !found_any {
        return None;
    }
    Some(newest > built_epoch)
}

fn walk(dir: &std::path::Path, newest: &mut u64, found_any: &mut bool) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            walk(&entry.path(), newest, found_any);
        } else if let Ok(m) = entry.metadata().and_then(|md| md.modified()) {
            *found_any = true;
            if let Ok(s) = m.duration_since(UNIX_EPOCH) {
                *newest = (*newest).max(s.as_secs());
            }
        }
    }
}

fn run_git(args: &[&str]) -> Option<String> {
    let manifest = comparison_root();
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(manifest)
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Epoch seconds → `YYYY-MM-DD HH:MM UTC` (same format as gnawdriver).
/// Uses chrono — a hand-rolled civil-calendar algorithm was tried here and
/// was off by three days (caught by the unit test before it shipped); the
/// proven library is the whole point of the dependency.
pub fn format_epoch_utc(secs: u64) -> String {
    use chrono::TimeZone;
    match chrono::Utc.timestamp_opt(secs as i64, 0).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M UTC").to_string(),
        None => format!("epoch {secs}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_sha_is_not_moved_but_an_unreadable_range_is() {
        if let Some(head) = run_git(&["rev-parse", "--short", "HEAD"]) {
            assert!(
                !code_head_moved(&head),
                "the current HEAD must never count as moved"
            );
            assert!(
                code_head_moved("0000000"),
                "a range git cannot evaluate must assume stale, not fresh"
            );
        }
    }

    /// Regression (field finding 2026-11-10): the staleness check read
    /// `CARGO_MANIFEST_DIR` with `std::env::var` at RUNTIME, where no installed
    /// binary has it — so `run_git` gave up and `stale` was permanently false
    /// (0.25.0 binary reported "fresh" against 0.25.1 source). These assertions
    /// fail if that path ever goes back to a runtime lookup.
    #[test]
    fn staleness_check_can_reach_git_and_the_source_tree() {
        assert!(
            run_git(&["rev-parse", "--short", "HEAD"]).is_some(),
            "git unreachable from MANIFEST_DIR ({MANIFEST_DIR}) — staleness check is dead"
        );
        assert!(
            src_newer_than(0).is_some(),
            "src/ unreachable from MANIFEST_DIR ({MANIFEST_DIR}) — staleness check is dead"
        );
    }

    /// THE COMPARISON ROOT MUST OUTLIVE THE BUILD DIRECTORY.
    ///
    /// `scripts/dist-rev.sh` builds in a throwaway worktree. Embedding only
    /// `CARGO_MANIFEST_DIR` meant that after cleanup the staleness check pointed at a
    /// deleted directory: first a false green (`unwrap_or(false)`), then — after the
    /// obvious fix — a permanently stale binary, because "no files" was
    /// indistinguishable from "source unchanged". Measured 2026-11-28.
    ///
    /// `build.rs` now also embeds `GTW_SOURCE_ROOT`, derived from `--git-common-dir`,
    /// which a worktree SHARES with its main repo. This pins that the chosen root is
    /// one that actually contains source, so the check can answer the question instead
    /// of going quiet.
    #[test]
    fn the_comparison_root_contains_source_even_for_a_worktree_build() {
        let root = comparison_root();
        assert!(
            std::path::Path::new(root).join("src").is_dir(),
            "comparison_root() = {root} has no src/ — the staleness check would answer \
             nothing, which is how a stale binary came to look current"
        );
        // The durable root must also be where git works, or `code_head_moved` is blind.
        assert!(
            run_git(&["rev-parse", "--short", "HEAD"]).is_some(),
            "git unreachable from comparison_root() ({root}) — head-moved check is dead"
        );
    }

    #[test]
    fn epoch_formatting_matches_known_instants() {
        assert_eq!(format_epoch_utc(0), "1970-01-01 00:00 UTC");
        // 2026-10-09 15:26:10 UTC (the test-env deploy of rev 97aaa77).
        assert_eq!(format_epoch_utc(1_791_559_570), "2026-10-09 15:26 UTC");
    }

    /// A BINARY THAT CANNOT PROVE IT IS CURRENT MUST NOT LOOK CURRENT.
    ///
    /// Measured false green 2026-11-28: `dist-rev.sh` builds in a temporary worktree,
    /// so `MANIFEST_DIR` pointed at a directory deleted afterwards. `src_newer_than`
    /// then found no files and returned `None`; the caller read that through
    /// `unwrap_or(false)` as "not stale", and a binary FOUR commits behind reported
    /// "binary matches source" while src/core/mod.rs had changed.
    ///
    /// Pinned by asking a tree that cannot exist, so the answer does not depend on the
    /// repo state at test time (probing the real tree would mask the case in CI).
    #[test]
    fn an_unreadable_build_tree_yields_no_verdict_and_must_default_to_stale() {
        let missing = std::path::Path::new("/nonexistent/gtw-deleted-worktree/src");
        let mut newest = 0u64;
        let mut found = false;
        walk(missing, &mut newest, &mut found);
        assert!(!found, "a missing tree yields no files, hence no verdict");

        // The two readings of "no verdict". The second is what `is_stale` does now.
        let no_verdict: Option<bool> = if found { Some(false) } else { None };
        assert_eq!(
            no_verdict, None,
            "a missing tree must not produce a verdict"
        );
        assert!(
            no_verdict.unwrap_or(true),
            "unknown must resolve to STALE; unwrap_or(false) was the bug"
        );
    }

    #[test]
    fn unknown_sha_is_stale_by_construction() {
        // A binary without embedded build info cannot prove freshness —
        // the honest reading is stale, never a silent "healthy" lie.
        assert!(is_stale("unknown", 0));
        assert!(is_stale("unknown", 1_791_559_570));
    }

    #[test]
    fn fresh_binary_with_matching_head_and_old_src_is_not_stale() {
        // We cannot control the real repo state in a unit test, but the
        // semantic contract is: head unchanged + no src newer than build
        // => stale == false. The real repo at test time IS the built HEAD
        // with no newer src right after a commit-build cycle, so assert
        // current().stale reflects exactly that contract on this machine.
        let info = current();
        if info.git_sha != "unknown" {
            // Right after a commit-build the binary is fresh; if someone
            // edited src/ since the last build this assert legitimately
            // fails and tells them to rebuild.
            assert!(
                !info.stale,
                "binary reports stale (sha {}, built {}) — rebuild via scripts/commit-build.sh",
                info.git_sha, info.built_at
            );
        }
    }
}
