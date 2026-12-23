//! P1-C core contract: content-derived node hashes, expect_hash guarding
//! (E_NODE_HASH_STALE), delete context (removed identity + sibling anchor) and
//! inserted-node receipt resolution.

use gnawtreewriter::core::transaction_log::calculate_content_hash;
use gnawtreewriter::core::{EditOperation, ExpectNodeError};
use gnawtreewriter::GnawTreeWriter;

const APP: &str = "fn alpha() {\n    let value = 1;\n}\n\nfn beta() {\n    let other = 2;\n}\n";

fn setup(content: &str) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.rs");
    std::fs::write(&path, content).unwrap();
    let p = path.to_string_lossy().to_string();
    (dir, p)
}

#[test]
fn node_hash_is_content_derived_and_expect_hash_guards_identity() {
    let (_dir, path) = setup(APP);
    let w = GnawTreeWriter::new(&path).unwrap();
    let hash = w.node_hash("0").expect("node 0 hash");
    let raw = w.show_node_raw("0").expect("raw node 0");
    assert_eq!(
        hash,
        calculate_content_hash(&raw),
        "node_hash must be derived from the node's CONTENT, never a revision"
    );
    w.expect_node_with_hash("0", Some("alpha"), Some("function_item"), Some(&hash))
        .expect("matching name/kind/hash passes");
    // Case-insensitive hex comparison is accepted; whitespace trimmed.
    w.expect_node_with_hash("0", None, None, Some(&hash.to_uppercase()))
        .expect("uppercase hex hash is the same content hash");

    let err = w
        .expect_node_with_hash("0", Some("beta"), None, Some(&hash))
        .unwrap_err();
    assert_eq!(err.code(), "E_PATH_STALE", "wrong name stays PATH_STALE");

    let err = w
        .expect_node_with_hash("0", None, None, Some("deadbeef"))
        .unwrap_err();
    assert_eq!(err.code(), "E_NODE_HASH_STALE");
    match err {
        ExpectNodeError::HashStale {
            expected, actual, ..
        } => {
            assert_eq!(expected, "deadbeef");
            assert_eq!(actual, hash);
        }
        other => panic!("wrong error: {other:?}"),
    }
    assert!(w.node_hash("999").is_none(), "unknown path has no hash");
}

#[test]
fn delete_context_reports_removed_identity_parent_and_sibling_anchor() {
    let (_dir, path) = setup(APP);
    let w = GnawTreeWriter::new(&path).unwrap();
    let alpha_hash = w.node_hash("0").unwrap();

    let ctx = w.delete_context("0").expect("alpha context");
    assert_eq!(ctx.resolved_path, "0");
    assert_eq!(ctx.name.as_deref(), Some("alpha"));
    assert_eq!(ctx.node_type, "function_item");
    assert_eq!(ctx.node_hash, alpha_hash);
    assert_eq!(ctx.parent_path, "");
    let anchor = ctx.sibling_anchor.expect("next sibling anchor");
    assert_eq!(anchor.relation, "next");
    assert_eq!(anchor.name.as_deref(), Some("beta"));
    assert_eq!(anchor.node_type, "function_item");
    assert_eq!(anchor.path, "0", "beta slides into the deleted slot");

    let ctx = w.delete_context("1").expect("beta context");
    let anchor = ctx.sibling_anchor.expect("previous sibling anchor");
    assert_eq!(anchor.relation, "previous");
    assert_eq!(anchor.name.as_deref(), Some("alpha"));
    assert_eq!(anchor.path, "0", "previous sibling path is unchanged");
}

#[test]
fn inserted_node_after_edit_resolves_new_path_and_hash() {
    let (_dir, path) = setup(APP);
    let mut w = GnawTreeWriter::new(&path).unwrap();
    let old_source = w.get_source().to_string();
    let content = "fn gamma() {\n    let g = 3;\n}";
    w.edit(
        EditOperation::Insert {
            parent_path: String::new(),
            position: 1,
            content: content.to_string(),
        },
        false,
    )
    .expect("insert gamma at root");
    let (new_path, hash) = w
        .inserted_node_after_edit(&old_source, content)
        .expect("inserted node resolved");
    assert_eq!(new_path, "2");
    assert_eq!(hash, w.node_hash(&new_path).unwrap());
    assert_eq!(
        w.show_node(&new_path).unwrap().trim(),
        content.trim(),
        "receipt path addresses the inserted node"
    );
}
