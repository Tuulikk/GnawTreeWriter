//! Behavioural contract for the CLI's process-level signals.
//!
//! Exit codes and streams are an API: agents and scripts branch on them. Three
//! defects were found by probing the built binary and are locked here:
//!
//! 1. `--version`/`--help` exited 1 and wrote to stderr (main.rs mapped EVERY
//!    clap error to exit 1), so `gtw --version || echo missing` printed
//!    "missing" on a working install.
//! 2. `analyze` exited 0 when nothing could be parsed, so the first step of the
//!    diagnostic chain reported success while producing no tree.
//! 3. A cached numeric path silently edits whatever now sits at that position.
//!    `--expect-name` turns that into a rejection (verified: without it, one
//!    insert later, `fn a() {}` became `fn CLOBBERED() {}` with exit 0).
use std::process::Command;

#[test]
fn fix_flag_alone_rewrites_the_artifact() {
    // FIX-ALONE (2026-12-15): a bare --fix used to fall through to the plain
    // stdout render — exit 0, nothing written — while the check hint promised
    // "--fix skriver om artefakten" (measured twice; the repair path only
    // ran under --check --fix).
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".git"), "gitdir: nowhere\n").unwrap();
    std::fs::write(
        dir.path().join("lib.rs"),
        "pub struct Alpha { pub x: u16 }\n\npub fn beta(a: u8) -> u8 { a }\n",
    )
    .unwrap();
    let artifact = dir.path().join("code-index.md");
    // A REAL artifact first (beta state) — a file that is not an artifact at
    // all must keep refusing (the core bails; safety, not the bug here).
    let gen = Command::new(BIN)
        .arg("code-index")
        .arg(".")
        .arg("-o")
        .arg(&artifact)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(gen.status.code(), Some(0));
    // Make the tree DIVERGE from the now-stale artifact.
    std::fs::write(
        dir.path().join("lib.rs"),
        "pub struct Alpha { pub x: u16 }\n\npub fn gamma() -> u8 { 9 }\n",
    )
    .unwrap();
    let out = Command::new(BIN)
        .arg("code-index")
        .arg(".")
        .arg("--fix")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "--fix alone must repair, not render to stdout: {:?} {}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    let doc = std::fs::read_to_string(&artifact).unwrap();
    assert!(
        doc.contains("gamma"),
        "--fix must rewrite the artifact from a fresh render"
    );
    assert!(
        doc.contains("> Body-hash:"),
        "the rewritten artifact must carry the gate header"
    );
}

const BIN: &str = env!("CARGO_BIN_EXE_gnawtreewriter");

fn tmp(name: &str, content: &str) -> std::path::PathBuf {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    std::fs::write(&path, content).unwrap();
    // Keep the directory alive for the test's lifetime by leaking it: the
    // process is short-lived and the OS reclaims /tmp.
    std::mem::forget(dir);
    path
}

#[test]
fn version_exits_zero_and_writes_stdout() {
    let out = Command::new(BIN).arg("--version").output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "--version must not look like a failure"
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("gnawtreewriter"),
        "version must go to stdout, not stderr"
    );
    assert!(
        out.stderr.is_empty(),
        "nothing should go to stderr: {:?}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn a_usage_error_is_exit_two_not_one() {
    let out = Command::new(BIN)
        .arg("--definitely-not-a-flag")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "usage errors exit 2 so callers can tell them from runtime failures (1)"
    );
}

#[test]
fn analyze_of_an_unparseable_file_fails_loudly() {
    let path = tmp("broken.rs", "fn main( {\n");
    let out = Command::new(BIN)
        .arg("analyze")
        .arg(&path)
        .output()
        .unwrap();
    assert_ne!(
        out.status.code(),
        Some(0),
        "analyze must not report success when nothing parsed (skeleton/validate already exit 1)"
    );
}

#[test]
fn analyze_of_a_good_file_still_succeeds() {
    let path = tmp("ok.rs", "fn main() {}\n");
    let out = Command::new(BIN)
        .arg("analyze")
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).contains("function_item"));
}

/// 0.25.1: `--db` (refresh) writes the canonical artifact instead of dumping
/// ~2 300 lines of markdown to stdout. Before this, three places knew the
/// filename (`--check`'s default, the hook's `-o`, the operator) and only one
/// made it a default — so every refresh needed `-o` repeated.
#[test]
fn db_refresh_writes_the_artifact_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();

    let out = Command::new(BIN)
        .args(["code-index", root.to_str().unwrap(), "--db"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let artifact = root.join("code-index.md");
    assert!(
        artifact.exists(),
        "--db must write <root>/code-index.md without -o"
    );
    assert!(std::fs::read_to_string(&artifact)
        .unwrap()
        .contains("CODE-INDEX"));
}

#[test]
fn db_refresh_with_stdout_prints_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();

    let out = Command::new(BIN)
        .args(["code-index", root.to_str().unwrap(), "--db", "--stdout"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("CODE-INDEX"),
        "--stdout must print the document"
    );
    assert!(
        !root.join("code-index.md").exists(),
        "--stdout must not write the artifact"
    );
}

#[test]
fn plain_code_index_still_prints_to_stdout() {
    // No --db: the renderer's pipe behaviour is unchanged (regression guard
    // against the 0.25.1 default leaking into the plain path).
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("a.rs"), "fn a() {}\n").unwrap();

    let out = Command::new(BIN)
        .args(["code-index", root.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).contains("CODE-INDEX"));
    assert!(
        !root.join("code-index.md").exists(),
        "the plain renderer must not start writing files"
    );
}

#[test]
fn expect_name_rejects_a_stale_path_instead_of_editing_the_wrong_node() {
    let path = tmp("shift.rs", "fn a() {}\n\nfn b() {}\n");
    let file = path.to_str().unwrap();

    // "1" is `fn b()`; inserting at position 1 shifts it to `fn a()`.
    let ins = Command::new(BIN)
        .args(["insert", file, "0", "1", "fn c() {}"])
        .output()
        .unwrap();
    assert_eq!(
        ins.status.code(),
        Some(0),
        "insert must work (it used to panic)"
    );

    let before = std::fs::read_to_string(&path).unwrap();

    let edit = Command::new(BIN)
        .args(["edit", file, "1", "fn CLOBBERED() {}", "--expect-name", "b"])
        .output()
        .unwrap();
    assert_ne!(edit.status.code(), Some(0), "stale path must be rejected");
    assert!(
        String::from_utf8_lossy(&edit.stderr).contains("stale path"),
        "error must say so: {:?}",
        String::from_utf8_lossy(&edit.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        before,
        "the file must be untouched when the guard rejects"
    );
}
