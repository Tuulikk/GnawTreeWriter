//! P1-B CLI contract for inline `batch`: `--operations` (argument and stdin),
//! apply/preview receipts, and structured selector/cap refusals.

use serde_json::json;
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_gnawtreewriter");

fn temp_project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join(".git")).unwrap();
    dir
}

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn batch_cli_inline_preview_apply_stdin_and_receipts() {
    let dir = temp_project();
    let target = dir.path().join("note.txt");
    fs::write(&target, "old line\n").unwrap();
    let target_arg = target.to_string_lossy().to_string();
    let operations = json!([{
        "type": "edit",
        "file": target_arg,
        "path": "0",
        "content": "new line\n"
    }]);
    let operations_arg = serde_json::to_string(&operations).unwrap();

    // Inline preview: receipt printed, nothing written.
    let out = Command::new(BIN)
        .args(["batch", "--operations", &operations_arg, "--preview"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("Batch preview (inline --operations)"),
        "{stdout}"
    );
    assert!(stdout.contains("operations_receipt:"), "{stdout}");
    assert!(stdout.contains("#0 edit"), "{stdout}");
    assert_eq!(fs::read_to_string(&target).unwrap(), "old line\n");

    // Full inline batch object is also accepted.
    let object_arg = json!({
        "description": "inline object",
        "operations": operations
    })
    .to_string();
    let out = Command::new(BIN)
        .args(["batch", "--operations", &object_arg, "--preview"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    assert_eq!(fs::read_to_string(&target).unwrap(), "old line\n");

    // `--operations -` reads the JSON from stdin.
    let mut child = Command::new(BIN)
        .args(["batch", "--operations", "-", "--preview"])
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(operations_arg.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("operations_receipt:"), "{stdout}");
    assert_eq!(fs::read_to_string(&target).unwrap(), "old line\n");

    // Apply inline: file changes and receipt is printed.
    let out = Command::new(BIN)
        .args(["batch", "--operations", &operations_arg])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Batch applied"), "{stdout}");
    assert!(stdout.contains("operations_receipt:"), "{stdout}");
    assert!(fs::read_to_string(&target).unwrap().contains("new line"));
}

#[test]
fn batch_cli_selector_and_input_refusals_are_coded() {
    let dir = temp_project();

    // Both selectors.
    let out = Command::new(BIN)
        .args(["batch", "missing.json", "--operations", "[]"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_ne!(out.status.code(), Some(0));
    assert!(
        stderr_of(&out).contains("E_BATCH_AMBIGUOUS_INPUT"),
        "stderr: {}",
        stderr_of(&out)
    );

    // Neither selector.
    let out = Command::new(BIN)
        .arg("batch")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_ne!(out.status.code(), Some(0));
    assert!(
        stderr_of(&out).contains("E_BATCH_MISSING_INPUT"),
        "stderr: {}",
        stderr_of(&out)
    );

    // Empty/null selectors.
    for args in [
        vec!["batch", "--operations", ""],
        vec!["batch", "--operations", "null"],
        vec!["batch", "--operations", "[]"],
        vec!["batch", "--preview"],
        vec!["batch", "--operations", "42"],
    ] {
        let out = Command::new(BIN)
            .args(&args)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_ne!(out.status.code(), Some(0), "args={args:?}");
        assert!(
            stderr_of(&out).contains("E_BATCH_MISSING_INPUT"),
            "args={args:?}, stderr: {}",
            stderr_of(&out)
        );
    }

    // Wrong type / malformed JSON / invalid operation object.
    for (args, expected) in [
        (
            vec![
                "batch",
                "--operations",
                "{\"operations\": {\"not\": \"array\"}}",
            ],
            "E_BATCH_INVALID_INPUT",
        ),
        (
            vec!["batch", "--operations", "{not json"],
            "E_BATCH_INVALID_INPUT",
        ),
        (
            vec![
                "batch",
                "--operations",
                "{\"operations\": [{\"type\": \"edit\", \"file\": \"x\"}]}",
            ],
            "E_BATCH_INVALID_INPUT",
        ),
    ] {
        let out = Command::new(BIN)
            .args(&args)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_ne!(out.status.code(), Some(0), "args={args:?}");
        let stderr = stderr_of(&out);
        assert!(stderr.contains(expected), "args={args:?}, stderr: {stderr}");
    }

    // Hard cap: 201 operations.
    let too_many = json!((0..201)
        .map(|_| json!({"type": "delete", "file": "x", "path": "0"}))
        .collect::<Vec<_>>())
    .to_string();
    let out = Command::new(BIN)
        .args(["batch", "--operations", &too_many, "--preview"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_ne!(out.status.code(), Some(0));
    let stderr = stderr_of(&out);
    assert!(
        stderr.contains("E_BATCH_LIMIT_EXCEEDED"),
        "stderr: {stderr}"
    );
    assert!(stderr.contains("200"), "stderr: {stderr}");
}
