//! `code-index --json` — the flag was a NO-OP for the whole subcommand.
//!
//! Reported 2026-11-30 by GnawRelay after direct CLI use: the help promises
//! "Machine-readable JSON output", but `json` never reached
//! `handle_code_index`, so `--json --db` wrote the artifact and printed three
//! status lines. This file is an integration test because the flag only exists
//! on the CLI; the MCP surface (`code_index`) already returns structured data.
//!
//! Asserted in the order a consumer needs: JSON that PARSES, the refresh
//! stats, the rendered document, and NO artifact written as a side effect.

fn cli_exe() -> String {
    env!("CARGO_BIN_EXE_gnawtreewriter").to_string()
}

/// `code-index --json` WAS A NO-OP FOR THE WHOLE SUBCOMMAND.
///
/// Reported 2026-11-30 by GnawRelay: the help promises "Machine-readable
/// JSON output", but `json` was never passed into `handle_code_index`, so
/// `--json --db` wrote the artifact and printed three status lines — the
/// flag did nothing at all. A consumer cannot tell "unimplemented" from
/// "worked" when the promise sits in --help.
///
/// This is a CLI test because the flag only exists there; the MCP surface
/// (`code_index`) already returns structured data.
///
/// The assertions are ordered by what a consumer actually needs: JSON that
/// PARSES, the refresh stats, and NO artifact written as a side effect —
/// machine-readable output must not also drop a 480 kB file.
#[test]
fn code_index_json_flag_emits_json_and_writes_no_artifact() {
    use std::process::Command;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("lib.rs"),
        "pub fn alpha() -> u8 { 1 }\n\npub fn beta(a: u8) -> u8 { alpha() }\n",
    )
    .unwrap();

    let exe = cli_exe();
    let out = Command::new(&exe)
        .args(["code-index", dir.path().to_str().unwrap(), "--json", "--db"])
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .expect("the CLI must run");
    assert!(
        out.status.success(),
        "the run must succeed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // JSON that parses — the promise, literally.
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let v: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {stdout}"));

    // The refresh data a consumer needs to judge the run.
    let refresh = v
        .get("refresh")
        .unwrap_or_else(|| panic!("refresh stats must be present: {stdout}"));
    assert!(
        refresh.get("files_total").is_some() && refresh.get("files_reused").is_some(),
        "refresh stats must carry the counts: {refresh}"
    );
    assert!(
        v.get("doc")
            .and_then(|d| d.as_str())
            .is_some_and(|d| d.contains("alpha")),
        "the rendered document must ride in the payload"
    );

    // AND THE ARTIFACT MUST NOT BE A SIDE EFFECT.
    let artifact = dir.path().join("code-index.md");
    assert!(
        !artifact.exists(),
        "--json must not also write {} — machine-readable output with a \
         side-effect file is the opposite of machine-readable",
        artifact.display()
    );

    // The plain (non-json) path still writes it: the hook depends on that.
    let out2 = Command::new(&exe)
        .args(["code-index", dir.path().to_str().unwrap(), "--db"])
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .expect("plain --db must run");
    assert!(out2.status.success());
    assert!(
        artifact.exists(),
        "plain --db must still write the artifact (the hook depends on it)"
    );
}
