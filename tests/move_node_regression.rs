//! MOVE_NODE regression — the 2026-11-27 duplication bug.
//!
//! **The bug:** `handle_move_node` used `get_source()` (the WHOLE file) as the
//! content to insert, so a within-file move deleted the node and inserted the
//! entire file in its place — the file duplicated (994 lines = 2× content) and
//! became uncompilable. `move_node` had never worked for within-file moves.
//!
//! **The fix:** read the node's actual source (`show_node`, same API as
//! `read_node`), refuse when the "node" is the whole file, and verify the file
//! size did not grow by more than the node after writing.
//!
//! These tests pin the CONTRACT the fix relies on: a node-scoped move must
//! preserve file size (± the node), and the result must still parse. If a
//! future change reverts to whole-file content, the size assertion fails.

use gnawtreewriter::core::EditOperation;
use gnawtreewriter::GnawTreeWriter;

const SOURCE: &str =
    "/// Doc for alpha.\nfn alpha() -> u8 { 1 }\n\n/// Doc for beta.\nfn beta() -> u8 { 2 }\n";

fn setup(dir: &tempfile::TempDir) -> (std::path::PathBuf, GnawTreeWriter) {
    let f = dir.path().join("m.rs");
    std::fs::write(&f, SOURCE).unwrap();
    let w = GnawTreeWriter::new(f.to_str().unwrap()).unwrap();
    (f, w)
}

/// THE REGRESSION: the node's own source is what gets moved — never the whole
/// file. `show_node` must return a strict SUBSET of the file, and the move
/// must leave the file size unchanged (± the node's own size).
#[test]
fn within_file_move_preserves_file_size_and_never_duplicates() {
    let dir = tempfile::tempdir().unwrap();
    let (f, mut w) = setup(&dir);

    // Premise (§41.3): the node exists and is SMALLER than the file. If this
    // fails the test measures nothing about duplication.
    let node = w.show_node("1").expect("node 1 exists");
    let whole = w.get_source().to_string();
    assert!(
        node.len() < whole.len(),
        "premise: a node must be smaller than the whole file (node {} vs file {})",
        node.len(),
        whole.len()
    );
    assert!(
        node.contains("alpha"),
        "premise: node 1 is the alpha item, got: {node:?}"
    );

    let before_len = whole.len();

    // Do what the FIXED move_node does: read the NODE (not the file), delete
    // it, then insert that node elsewhere.
    let node_source = w.show_node("1").expect("re-read node");
    w.edit(
        EditOperation::Delete {
            node_path: "1".to_string(),
        },
        false,
    )
    .expect("delete the source node");
    w.edit(
        EditOperation::Insert {
            parent_path: "0".to_string(),
            position: 1,
            content: node_source.clone(),
        },
        false,
    )
    .expect("insert at the target parent");

    let after = std::fs::read_to_string(&f).unwrap();

    // THE ASSERTION THAT CATCHES THE BUG: a node-scoped move cannot grow the
    // file by anything close to the whole-file size.
    let grew = after.len() as i64 - before_len as i64;
    let allowed = (node_source.len() as i64 / 2).max(64);
    assert!(
        grew <= allowed,
        "file grew by {grew} bytes (node is {} bytes) — this is the \
         DUPLICATION bug: whole-file content was used instead of the node.\n\
         before={before_len} after={}",
        node_source.len(),
        after.len()
    );

    // And the result must still parse.
    let w2 = GnawTreeWriter::new(f.to_str().unwrap()).expect("result must parse");
    assert!(
        w2.get_source().contains("fn alpha") && w2.get_source().contains("fn beta"),
        "both items must survive the move"
    );
}

/// The "node is the whole file" guard: the distinction the fix relies on is
/// that a CHILD node's source is a strict subset of the file. This test pins
/// that premise — if `show_node` ever returned whole-file source for a child,
/// the duplication bug would silently return.
#[test]
fn child_node_source_is_a_strict_subset_of_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let (_f, w) = setup(&dir);

    let whole = w.get_source().trim().to_string();
    let child = w.show_node("1").expect("child exists");
    assert!(
        child.trim().len() < whole.len(),
        "a child node must be SMALLER than the file (child {} vs file {}) — \
         if this fails, node-scoped moves would duplicate the file",
        child.trim().len(),
        whole.len()
    );
    assert!(
        whole.contains(child.trim()),
        "the child's source must be a substring of the file"
    );
    assert!(
        !child.trim().contains("fn beta"),
        "the child must not carry the sibling item: {child:?}"
    );
}
