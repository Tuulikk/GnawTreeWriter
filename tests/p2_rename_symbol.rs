//! P2 rename_symbol: existing refactor core exposed with preview + impact,
//! AST identifier edits (no text-search rename), expect_hash guards, and CLI
//! parity.

use gnawtreewriter::core::gnaw_refactor::{rename_symbol, RenameSymbolError};
use gnawtreewriter::GnawTreeWriter;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_gnawtreewriter");
const APP: &str = "fn alpha() -> u32 { 1 }\n\nfn caller() -> u32 { alpha() }\n";

fn setup(content: &str, name: &str) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    let p = dir.path().join(name);
    std::fs::write(&p, content).unwrap();
    (dir, p.to_string_lossy().to_string())
}

#[test]
fn rename_preview_and_apply_use_ast_identifiers_with_impact() {
    let (_dir, path) = setup(APP, "app.rs");
    let w = GnawTreeWriter::new(&path).unwrap();
    let old_hash = w.node_hash("0").unwrap();

    let preview = rename_symbol(&path, "0", "omega", false, true, None, None, None).unwrap();
    assert!(preview.ok);
    assert!(preview.preview);
    assert!(!preview.written);
    assert_eq!(preview.old_name, "alpha");
    assert_eq!(preview.new_name, "omega");
    assert_eq!(preview.node_path, "0");
    assert_eq!(preview.node_hash, old_hash);
    assert_eq!(preview.files_changed, 1);
    assert!(preview.total_changes >= 2, "{:?}", preview.changes);
    assert_eq!(preview.changes.len(), preview.total_changes);
    assert!(preview.impact.definition.is_some());
    assert!(!preview.impact.references.is_empty());
    assert!(preview.diff.contains("-fn alpha"), "{}", preview.diff);
    assert!(preview.diff.contains("+fn omega"), "{}", preview.diff);
    assert!(preview.transaction_id.is_none());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        APP,
        "preview writes nothing"
    );

    let applied = rename_symbol(&path, "0", "omega", false, false, None, None, None).unwrap();
    assert!(applied.ok);
    assert!(applied.written);
    assert!(!applied.preview);
    assert!(applied.verified);
    assert_eq!(applied.validation, "ast+duplicate_definitions");
    assert!(applied.transaction_id.is_some());
    assert!(!applied.transaction_ids.is_empty());
    let updated = std::fs::read_to_string(&path).unwrap();
    assert!(updated.contains("fn omega() -> u32 { 1 }"), "{updated}");
    assert!(
        updated.contains("omega()"),
        "reference must be renamed: {updated}"
    );
    assert!(
        !updated.contains("alpha"),
        "old identifier must vanish: {updated}"
    );
    let fresh = GnawTreeWriter::new(&path).unwrap();
    assert_eq!(applied.node_hash, fresh.node_hash("0").unwrap());
    assert_ne!(applied.node_hash, old_hash);
    assert_eq!(applied.changes.len(), applied.total_changes);
}

#[test]
fn rename_expect_guards_and_invalid_requests_refuse_nothing_written() {
    let (_dir, path) = setup(APP, "app.rs");
    let before = std::fs::read_to_string(&path).unwrap();
    let hash = GnawTreeWriter::new(&path).unwrap().node_hash("0").unwrap();

    let err = rename_symbol(
        &path,
        "0",
        "omega",
        false,
        false,
        None,
        None,
        Some("deadbeef"),
    )
    .unwrap_err();
    assert_eq!(err.code(), "E_NODE_HASH_STALE");
    assert!(matches!(err, RenameSymbolError::Expectation(_)));
    let err =
        rename_symbol(&path, "0", "omega", false, false, Some("nope"), None, None).unwrap_err();
    assert_eq!(err.code(), "E_PATH_STALE");
    let err = rename_symbol(&path, "0", "alpha", false, false, None, None, None).unwrap_err();
    assert_eq!(err.code(), "E_DECLARED_ARGUMENTS");
    let err = rename_symbol(&path, "0", "has space", false, false, None, None, None).unwrap_err();
    assert_eq!(err.code(), "E_DECLARED_ARGUMENTS");
    let err = rename_symbol(&path, "99", "omega", false, false, None, None, None).unwrap_err();
    assert_eq!(err.code(), "E_NODE_NOT_FOUND");
    let err =
        rename_symbol(&path, "0", "omega", false, false, None, None, Some("nope")).unwrap_err();
    assert_eq!(err.code(), "E_NODE_HASH_STALE");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

    // Correct guards apply cleanly.
    let applied = rename_symbol(
        &path,
        "0",
        "omega",
        false,
        false,
        Some("alpha"),
        Some("function_item"),
        Some(&hash),
    )
    .unwrap();
    assert!(applied.written);
}

#[test]
fn rename_recursive_updates_other_files_in_project() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    let a = dir.path().join("a.rs");
    let b = dir.path().join("b.rs");
    std::fs::write(&a, "fn shared() -> u32 { 1 }\n").unwrap();
    std::fs::write(&b, "fn consumer() -> u32 { shared() }\n").unwrap();
    let a_str = a.to_string_lossy().to_string();
    let preview = rename_symbol(&a_str, "0", "renamed", true, true, None, None, None).unwrap();
    assert!(preview.preview);
    assert_eq!(preview.files_changed, 2);
    assert!(preview.total_changes >= 2);
    assert!(std::fs::read_to_string(&b).unwrap().contains("shared()"));
    let applied = rename_symbol(&a_str, "0", "renamed", true, false, None, None, None).unwrap();
    assert!(applied.written);
    assert_eq!(applied.files_changed, 2);
    assert!(std::fs::read_to_string(&a).unwrap().contains("fn renamed"));
    assert!(std::fs::read_to_string(&b).unwrap().contains("renamed()"));
    assert!(!std::fs::read_to_string(&b).unwrap().contains("shared()"));
}

#[test]
fn cli_rename_symbol_preview_apply_and_expect_hash() {
    let (dir, path) = setup(APP, "app.rs");
    let hash = GnawTreeWriter::new(&path).unwrap().node_hash("0").unwrap();

    let preview = Command::new(BIN)
        .args(["rename-symbol", "app.rs", "0", "omega", "--preview"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(
        preview.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&preview.stderr)
    );
    let out = String::from_utf8_lossy(&preview.stdout);
    assert!(
        out.contains("rename_symbol preview (nothing written)"),
        "{out}"
    );
    assert!(out.contains("alpha → omega"), "{out}");
    assert!(out.contains("-fn alpha"), "{out}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), APP);

    let wrong = Command::new(BIN)
        .args([
            "rename-symbol",
            "app.rs",
            "0",
            "omega",
            "--expect-hash",
            "deadbeef",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_ne!(wrong.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("E_NODE_HASH_STALE"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), APP);

    let apply = Command::new(BIN)
        .args([
            "rename-symbol",
            "app.rs",
            "0",
            "omega",
            "--expect-hash",
            &hash,
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(
        apply.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&apply.stderr)
    );
    let out = String::from_utf8_lossy(&apply.stdout);
    assert!(out.contains("✓ rename_symbol applied (txn "), "{out}");
    assert!(out.contains("node_path: 0"), "{out}");
    assert!(out.contains("new_node_path: 0"), "{out}");
    assert!(out.contains("node_hash: "), "{out}");
    assert!(out.contains("changed_lines:"), "{out}");
    assert!(
        out.contains("validation: ast+duplicate_definitions"),
        "{out}"
    );
    assert!(out.contains("verified: true"), "{out}");
    assert!(
        out.contains("change") && out.contains("definition") && out.contains("reference"),
        "{out}"
    );
    let updated = std::fs::read_to_string(&path).unwrap();
    assert!(
        updated.contains("fn omega") && updated.contains("omega()"),
        "{updated}"
    );
}
