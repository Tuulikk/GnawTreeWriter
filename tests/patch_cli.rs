//! P1-A CLI contract for node-scoped patching (`edit-node-patch`): literal
//! find/replace scoped to one AST node, explicit `expected_matches` default 1,
//! preview, receipts, and coded refusals on both preview and apply.

use std::fs;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_gnawtreewriter");

const APP: &str = "fn alpha() {\n    let value = 1;\n}\n\nfn beta() {\n    let other = 2;\n}\n";
const MULTI: &str = "fn alpha() {\n    let x = 1;\n    let x = 1;\n}\n";

fn temp_project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join(".git")).unwrap();
    dir
}

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn stdout_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn run(dir: &tempfile::TempDir, args: &[&str]) -> std::process::Output {
    Command::new(BIN)
        .args(args)
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn edit_node_patch_cli_preview_apply_and_receipts() {
    let dir = temp_project();
    fs::write(dir.path().join("app.rs"), APP).unwrap();
    fs::write(dir.path().join("multi.rs"), MULTI).unwrap();

    // Preview: strict gates, receipt line, nothing written.
    let out = run(
        &dir,
        &[
            "edit-node-patch",
            "app.rs",
            "0",
            "let value = 1;",
            "let value = 2;",
            "--preview",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(stdout.contains("--- Preview of changes ---"), "{stdout}");
    assert!(
        stdout.contains("edit_node_patch preview (nothing written)"),
        "{stdout}"
    );
    assert!(stdout.contains("1 occurrence(s) in node 0"), "{stdout}");
    assert!(stdout.contains("changed_lines: +1 / -1"), "{stdout}");
    assert_eq!(fs::read_to_string(dir.path().join("app.rs")).unwrap(), APP);

    // Apply: file changed, receipt family like edit_node.
    let out = run(
        &dir,
        &[
            "edit-node-patch",
            "app.rs",
            "0",
            "let value = 1;",
            "let value = 2;",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(stdout.contains("edit_node_patch applied (txn "), "{stdout}");
    assert!(stdout.contains("node_path: 0"), "{stdout}");
    assert!(stdout.contains("new_node_path: 0"), "{stdout}");
    assert!(stdout.contains("occurrences: 1"), "{stdout}");
    assert!(stdout.contains("changed_lines: +1 / -1"), "{stdout}");
    assert!(stdout.contains("node_hash: "), "{stdout}");
    assert!(
        stdout.contains("validation: ast+duplicate_definitions"),
        "{stdout}"
    );
    assert!(stdout.contains("verified: true"), "{stdout}");
    let after = fs::read_to_string(dir.path().join("app.rs")).unwrap();
    assert!(after.contains("let value = 2;"), "{after}");
    assert!(
        after.contains("let other = 2;"),
        "beta must be untouched: {after}"
    );

    // Default expected_matches is 1: two matches inside the node refuse,
    // explicit expected_matches=2 accepts both.
    let out = run(
        &dir,
        &[
            "edit-node-patch",
            "multi.rs",
            "0",
            "let x = 1;",
            "let x = 2;",
        ],
    );
    assert_ne!(out.status.code(), Some(0));
    assert!(
        stderr_of(&out).contains("E_TEXT_MATCH_COUNT"),
        "stderr: {}",
        stderr_of(&out)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("multi.rs")).unwrap(),
        MULTI
    );

    let out = run(
        &dir,
        &[
            "edit-node-patch",
            "multi.rs",
            "0",
            "let x = 1;",
            "let x = 2;",
            "--expected-matches",
            "2",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(stdout.contains("occurrences: 2"), "{stdout}");
    assert!(stdout.contains("changed_lines: +2 / -2"), "{stdout}");
    let after = fs::read_to_string(dir.path().join("multi.rs")).unwrap();
    assert_eq!(after.matches("let x = 2;").count(), 2, "{after}");
    assert!(!after.contains("let x = 1;"), "{after}");
}

#[test]
fn edit_node_patch_cli_refusals_are_coded_and_write_nothing() {
    let dir = temp_project();
    fs::write(dir.path().join("app.rs"), APP).unwrap();

    let expect_refusal = |args: &[&str], code: &str| {
        let out = run(&dir, args);
        assert_ne!(out.status.code(), Some(0), "args: {args:?}");
        assert!(
            stderr_of(&out).contains(code),
            "args: {args:?}\nstderr: {}",
            stderr_of(&out)
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("app.rs")).unwrap(),
            APP,
            "refusal wrote to the file: {args:?}"
        );
    };

    // Outside the node (beta's text while addressing alpha), apply and preview.
    expect_refusal(
        &[
            "edit-node-patch",
            "app.rs",
            "0",
            "let other = 2;",
            "let other = 3;",
        ],
        "E_PATCH_OUTSIDE_NODE",
    );
    assert!(stderr_of(&run(
        &dir,
        &[
            "edit-node-patch",
            "app.rs",
            "0",
            "let other = 2;",
            "let other = 3;",
            "--preview",
        ]
    ))
    .contains("E_PATCH_OUTSIDE_NODE"));

    // Count mismatch against explicit expected_matches.
    expect_refusal(
        &[
            "edit-node-patch",
            "app.rs",
            "0",
            "let value = 1;",
            "let value = 2;",
            "--expected-matches",
            "2",
        ],
        "E_TEXT_MATCH_COUNT",
    );
    // Same text in both functions: outside hit refuses even though inside
    // count is exactly 1.
    expect_refusal(
        &[
            "edit-node-patch",
            &app_line(&dir, "same.rs"),
            "0",
            "let same = 1;",
            "let same = 2;",
        ],
        "E_PATCH_OUTSIDE_NODE",
    );

    // Identical patch is a no-op refusal, not a write.
    expect_refusal(
        &[
            "edit-node-patch",
            "app.rs",
            "0",
            "let value = 1;",
            "let value = 1;",
        ],
        "E_TEXT_IDENTICAL_REPLACEMENT",
    );

    // Empty find and zero expected_matches are invalid requests.
    expect_refusal(
        &["edit-node-patch", "app.rs", "0", "", "x"],
        "E_DECLARED_ARGUMENTS",
    );
    expect_refusal(
        &[
            "edit-node-patch",
            "app.rs",
            "0",
            "let value = 1;",
            "let value = 2;",
            "--expected-matches",
            "0",
        ],
        "E_DECLARED_ARGUMENTS",
    );

    // Stale-path guard and unknown node.
    expect_refusal(
        &[
            "edit-node-patch",
            "app.rs",
            "0",
            "let value = 1;",
            "let value = 2;",
            "--expect-name",
            "not_alpha",
        ],
        "E_PATH_STALE",
    );
    expect_refusal(
        &[
            "edit-node-patch",
            "app.rs",
            "9",
            "let value = 1;",
            "let value = 2;",
        ],
        "E_NODE_NOT_FOUND",
    );

    // The normal edit_node syntax gate applies to the patched result.
    expect_refusal(
        &[
            "edit-node-patch",
            "app.rs",
            "0",
            "let value = 1;",
            "let value = ;",
        ],
        "E_EDIT_REJECTED",
    );
}

fn app_line(dir: &tempfile::TempDir, name: &str) -> String {
    let same = "fn alpha() {\n    let same = 1;\n}\n\nfn beta() {\n    let same = 1;\n}\n";
    fs::write(dir.path().join(name), same).unwrap();
    name.to_string()
}
