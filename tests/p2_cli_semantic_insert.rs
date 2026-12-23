//! P2 CLI parity guard: semantic-insert accepts the new anchor/guard flags and
//! refuses an unsupported anchor kind before any model work or write.

use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_gnawtreewriter");

#[test]
fn sense_insert_rejects_unknown_anchor_before_model_or_write() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    let app = dir.path().join("app.rs");
    let original = "fn alpha() -> u32 { 1 }\n";
    std::fs::write(&app, original).unwrap();
    let out = Command::new(BIN)
        .args([
            "sense-insert",
            "app.rs",
            "the alpha function",
            "fn unrelated() {}",
            "--intent",
            "sideways",
            "--preview",
            "--expect-name",
            "alpha",
            "--expect-hash",
            "deadbeef",
            "--min-confidence",
            "0.90",
            "--ambiguity-margin",
            "0.10",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_ne!(out.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("E_DECLARED_ARGUMENTS"), "stderr: {stderr}");
    assert!(
        stderr.contains("inside_start"),
        "stderr should list valid anchors: {stderr}"
    );
    assert_eq!(std::fs::read_to_string(&app).unwrap(), original);
}
