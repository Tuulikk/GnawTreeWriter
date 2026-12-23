//! P1-C CLI contract: node_hash output from show/skeleton, expect_hash guards
//! (E_NODE_HASH_STALE) across edit/insert/delete/move/edit-node-patch, and
//! receipt parity for delete and move.

use gnawtreewriter::core::transaction_log::calculate_content_hash;
use gnawtreewriter::GnawTreeWriter;
use std::path::Path;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_gnawtreewriter");
const APP: &str = "fn alpha() {\n    let value = 1;\n}\n\nfn beta() {\n    let other = 2;\n}\n";
const DOC: &str = "## Alpha\nAlpha body.\n\n## Beta\nBeta body.\n\n## Gamma\nGamma body.\n";
const BAD_HASH: &str = "00000000000000000000000000000000";

fn temp_project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    dir
}

fn node_hash(path: &Path, node: &str) -> String {
    GnawTreeWriter::new(path.to_str().unwrap())
        .unwrap()
        .node_hash(node)
        .unwrap_or_else(|| panic!("node {node:?} must resolve for hash"))
}

fn run(dir: &tempfile::TempDir, args: &[&str]) -> std::process::Output {
    Command::new(BIN)
        .args(args)
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn stdout_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn cli_show_and_skeleton_return_node_hash() {
    let dir = temp_project();
    let app = dir.path().join("app.rs");
    std::fs::write(&app, APP).unwrap();
    let alpha_hash = node_hash(&app, "0");

    let out = run(&dir, &["show", "app.rs", "0"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(stdout.contains("fn alpha"), "{stdout}");
    assert!(
        stdout.contains(&format!("node_hash: {alpha_hash}")),
        "{stdout}"
    );

    let root_content = GnawTreeWriter::new(app.to_str().unwrap())
        .unwrap()
        .analyze()
        .content
        .clone();
    let root_hash = calculate_content_hash(&root_content);
    let out = run(&dir, &["skeleton", "app.rs"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(
        stdout.contains(&format!("node_hash: {root_hash}")),
        "{stdout}"
    );
    assert!(stdout.contains("alpha"), "{stdout}");
}

#[test]
fn cli_expect_hash_guard_edit_insert_patch() {
    let dir = temp_project();
    let app = dir.path().join("app.rs");
    std::fs::write(&app, APP).unwrap();
    let alpha_hash = node_hash(&app, "0");

    // edit: wrong hash refuses with E_NODE_HASH_STALE and writes nothing.
    let wrong = run(
        &dir,
        &[
            "edit",
            "app.rs",
            "0",
            "fn alpha() {\n    let value = 2;\n}",
            "--expect-hash",
            BAD_HASH,
        ],
    );
    assert_ne!(wrong.status.code(), Some(0));
    assert!(
        stderr_of(&wrong).contains("E_NODE_HASH_STALE"),
        "stderr: {}",
        stderr_of(&wrong)
    );
    assert_eq!(std::fs::read_to_string(&app).unwrap(), APP);

    // edit: correct hash + receipt fields.
    let out = run(
        &dir,
        &[
            "edit",
            "app.rs",
            "0",
            "fn alpha() {\n    let value = 2;\n}",
            "--expect-name",
            "alpha",
            "--expect-kind",
            "function_item",
            "--expect-hash",
            &alpha_hash,
        ],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(stdout.contains("node_hash: "), "{stdout}");
    assert!(stdout.contains("new_node_path: 0"), "{stdout}");
    assert!(stdout.contains("changed_lines:"), "{stdout}");
    assert!(stdout.contains("transaction_id:"), "{stdout}");
    assert!(
        stdout.contains("validation: ast+duplicate_definitions"),
        "{stdout}"
    );
    assert!(stdout.contains("verified: true"), "{stdout}");
    let after_edit = std::fs::read_to_string(&app).unwrap();
    assert!(after_edit.contains("let value = 2;"), "{after_edit}");
    let hash_after_edit = node_hash(&app, "0");
    assert_ne!(hash_after_edit, alpha_hash);

    // edit-node-patch: wrong hash refuses; fresh hash applies.
    let wrong = run(
        &dir,
        &[
            "edit-node-patch",
            "app.rs",
            "0",
            "let value = 2;",
            "let value = 3;",
            "--expect-hash",
            BAD_HASH,
        ],
    );
    assert_ne!(wrong.status.code(), Some(0));
    assert!(
        stderr_of(&wrong).contains("E_NODE_HASH_STALE"),
        "stderr: {}",
        stderr_of(&wrong)
    );
    assert_eq!(std::fs::read_to_string(&app).unwrap(), after_edit);
    let out = run(
        &dir,
        &[
            "edit-node-patch",
            "app.rs",
            "0",
            "let value = 2;",
            "let value = 3;",
            "--expect-hash",
            &hash_after_edit,
        ],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    assert!(stdout_of(&out).contains("edit_node_patch applied"));
    assert!(std::fs::read_to_string(&app)
        .unwrap()
        .contains("let value = 3;"));

    // insert: wrong hash refuses; correct root hash inserts + reports new node.
    let before_insert = std::fs::read_to_string(&app).unwrap();
    let wrong = run(
        &dir,
        &[
            "insert",
            "app.rs",
            "",
            "1",
            "fn gamma() {\n    let g = 9;\n}",
            "--expect-hash",
            BAD_HASH,
        ],
    );
    assert_ne!(
        wrong.status.code(),
        Some(0),
        "stderr: {}",
        stdout_of(&wrong)
    );
    assert!(
        stderr_of(&wrong).contains("E_NODE_HASH_STALE"),
        "stderr: {}",
        stderr_of(&wrong)
    );
    assert_eq!(std::fs::read_to_string(&app).unwrap(), before_insert);
    let root_hash = node_hash(&app, "");
    let out = run(
        &dir,
        &[
            "insert",
            "app.rs",
            "",
            "1",
            "fn gamma() {\n    let g = 9;\n}",
            "--expect-hash",
            &root_hash,
        ],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(stdout.contains("inserted (txn "), "{stdout}");
    assert!(stdout.contains("new_node_path: "), "{stdout}");
    assert!(stdout.contains("node_hash: "), "{stdout}");
    assert!(stdout.contains("changed_lines:"), "{stdout}");
    assert!(
        stdout.contains("validation: ast+duplicate_definitions"),
        "{stdout}"
    );
    assert!(stdout.contains("verified: true"), "{stdout}");
    let after_insert = std::fs::read_to_string(&app).unwrap();
    assert!(after_insert.contains("fn gamma()"), "{after_insert}");
    assert!(after_insert.contains("fn beta()"), "{after_insert}");
}

#[test]
fn cli_delete_receipt_and_expect_hash() {
    let dir = temp_project();
    let app = dir.path().join("app.rs");
    std::fs::write(&app, APP).unwrap();
    let alpha_hash = node_hash(&app, "0");
    let beta_hash = node_hash(&app, "1");

    let wrong = run(&dir, &["delete", "app.rs", "0", "--expect-hash", BAD_HASH]);
    assert_ne!(wrong.status.code(), Some(0));
    assert!(
        stderr_of(&wrong).contains("E_NODE_HASH_STALE"),
        "stderr: {}",
        stderr_of(&wrong)
    );
    assert_eq!(std::fs::read_to_string(&app).unwrap(), APP);

    // Preview writes nothing but reports the removed identity/receipt fields.
    let out = run(
        &dir,
        &[
            "delete",
            "app.rs",
            "0",
            "--preview",
            "--expect-hash",
            &alpha_hash,
        ],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(
        stdout.contains("delete preview (nothing written)"),
        "{stdout}"
    );
    assert!(stdout.contains("removed_name: alpha"), "{stdout}");
    assert!(stdout.contains("removed_kind: function_item"), "{stdout}");
    assert!(
        stdout.contains(&format!("removed_hash: {alpha_hash}")),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("node_hash: {alpha_hash}")),
        "{stdout}"
    );
    assert!(stdout.contains("parent_path: "), "{stdout}");
    assert!(stdout.contains("sibling_anchor: 0 (next)"), "{stdout}");
    assert_eq!(std::fs::read_to_string(&app).unwrap(), APP);

    let out = run(
        &dir,
        &["delete", "app.rs", "0", "--expect-hash", &alpha_hash],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(stdout.contains("deleted node 0"), "{stdout}");
    assert!(stdout.contains("removed_name: alpha"), "{stdout}");
    assert!(stdout.contains("removed_kind: function_item"), "{stdout}");
    assert!(
        stdout.contains(&format!("removed_hash: {alpha_hash}")),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("node_hash: {alpha_hash}")),
        "{stdout}"
    );
    assert!(stdout.contains("parent_path: "), "{stdout}");
    assert!(stdout.contains("sibling_anchor: 0 (next)"), "{stdout}");
    assert!(stdout.contains("transaction_id: txn_"), "{stdout}");
    assert!(stdout.contains("changed_lines:"), "{stdout}");
    assert!(
        stdout.contains("validation: ast+duplicate_definitions"),
        "{stdout}"
    );
    assert!(stdout.contains("verified: true"), "{stdout}");
    let after = std::fs::read_to_string(&app).unwrap();
    assert!(!after.contains("fn alpha"), "{after}");
    assert!(after.contains("fn beta"), "{after}");
    // The next sibling slid into the deleted slot and its hash is unchanged.
    assert_eq!(node_hash(&app, "0"), beta_hash);
}

#[test]
fn cli_move_receipt_and_expect_hash() {
    let dir = temp_project();
    let doc = dir.path().join("doc.md");
    std::fs::write(&doc, DOC).unwrap();
    let gamma_hash = node_hash(&doc, "2");

    let wrong = run(
        &dir,
        &[
            "move",
            "doc.md",
            "2",
            "doc.md",
            "0",
            "--expect-hash",
            BAD_HASH,
        ],
    );
    assert_ne!(wrong.status.code(), Some(0));
    assert!(
        stderr_of(&wrong).contains("E_NODE_HASH_STALE"),
        "stderr: {}",
        stderr_of(&wrong)
    );
    assert_eq!(std::fs::read_to_string(&doc).unwrap(), DOC);

    // Preview writes nothing.
    let out = run(
        &dir,
        &[
            "move",
            "doc.md",
            "2",
            "doc.md",
            "0",
            "--preview",
            "--expect-hash",
            &gamma_hash,
        ],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    assert!(stdout_of(&out).contains("Preview complete"));
    assert_eq!(std::fs::read_to_string(&doc).unwrap(), DOC);

    let out = run(
        &dir,
        &[
            "move",
            "doc.md",
            "2",
            "doc.md",
            "0",
            "--expect-hash",
            &gamma_hash,
        ],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    let stdout = stdout_of(&out);
    assert!(stdout.contains("✓ move applied"), "{stdout}");
    assert!(stdout.contains("source_file: doc.md"), "{stdout}");
    assert!(stdout.contains("source_path: 2"), "{stdout}");
    assert!(stdout.contains("target_file: doc.md"), "{stdout}");
    assert!(stdout.contains("target_path: 0"), "{stdout}");
    assert!(stdout.contains("new_node_path: "), "{stdout}");
    assert!(stdout.contains("node_hash: "), "{stdout}");
    assert!(stdout.contains("moved_name: Gamma"), "{stdout}");
    assert!(stdout.contains("moved_kind: section"), "{stdout}");
    assert!(
        stdout.contains(&format!("removed_hash: {gamma_hash}")),
        "{stdout}"
    );
    assert!(stdout.contains("transaction_id: txn_"), "{stdout}");
    assert!(stdout.contains("transaction_ids: ["), "{stdout}");
    assert!(stdout.contains("changed_lines:"), "{stdout}");
    assert!(
        stdout.contains("validation: ast+duplicate_definitions"),
        "{stdout}"
    );
    assert!(stdout.contains("verified: true"), "{stdout}");
    let after = std::fs::read_to_string(&doc).unwrap();
    let alpha_pos = after.find("## Alpha").unwrap();
    let gamma_pos = after.find("## Gamma").unwrap();
    let beta_pos = after.find("## Beta").unwrap();
    assert!(
        alpha_pos < gamma_pos && gamma_pos < beta_pos,
        "Gamma must land after Alpha and before Beta: {after}"
    );
}
