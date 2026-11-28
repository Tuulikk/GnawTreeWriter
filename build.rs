//! Build script: embed git revision, build time and dirty-worktree flag into
//! the binary. Consumed by `src/version.rs` to report which code is running —
//! and to detect when the source is newer than the build (stale binary).
//!
//! §33 trap (seen in gnawdriver 3× and GTW 2026-10-09): building BEFORE the
//! commit bakes a stale rev into the binary. Watching .git/HEAD and .git/refs
//! directly makes cargo re-run this script when HEAD moves, so a post-commit
//! build always embeds the right sha.

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/refs");

    let git_sha = run("git", &["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=GTW_GIT_SHA={git_sha}");

    let dirty = run("git", &["status", "--porcelain"])
        .map(|out| !out.trim().is_empty())
        .unwrap_or(false);
    println!("cargo:rustc-env=GTW_GIT_DIRTY={dirty}");

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    println!("cargo:rustc-env=GTW_BUILT_AT={now}");

    // THE TREE THIS BUILD CAME FROM MAY BE TEMPORARY — so embed the tree that owns
    // the source as well as the path we compiled in.
    //
    // `CARGO_MANIFEST_DIR` is a COMPILE-TIME path. `scripts/dist-rev.sh` builds in a
    // throwaway `git worktree` and removes it, so a binary built that way pointed at a
    // deleted directory: the runtime staleness check found no source files, and while
    // it answered `false` a binary four commits behind reported "matches source"
    // (measured 2026-11-28). Making that `true` fixed the false green but left every
    // dist-rev binary PERMANENTLY stale — the opposite broken state, and just as
    // misleading.
    //
    // A worktree SHARES the main repo's `.git`, so the parent of `--git-common-dir` is
    // the durable root even when the worktree goes away. Verified from inside a
    // detached worktree: it answers the main repo's path, not its own.
    let durable_root = run(
        "git",
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .and_then(|common| {
        std::path::Path::new(&common)
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
    })
    .unwrap_or_else(|| std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    println!("cargo:rustc-env=GTW_SOURCE_ROOT={durable_root}");
}

fn run(cmd: &str, args: &[&str]) -> Option<String> {
    Command::new(cmd)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
}
