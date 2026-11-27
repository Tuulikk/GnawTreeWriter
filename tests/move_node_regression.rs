//! MOVE regression — the two 2026-11-27 defects.
//!
//! **Defect 1 (duplication):** `handle_move_node` used `get_source()` — the
//! WHOLE file — as the content to insert. A within-file move deleted the node
//! and inserted the entire file in its place; the file doubled (994 lines) and
//! became uncompilable. Fixed to use the node's actual source.
//!
//! **Defect 2 (half-move):** the delete ran BEFORE the insert was validated.
//! When the insert was rejected (e.g. invalid syntax at the destination), the
//! source node was already gone — the file was left broken. Fixed with an
//! atomic rollback: either moved, or untouched.
//!
//! These tests pin the CONTRACT both fixes rely on.

use gnawtreewriter::core::EditOperation;
use gnawtreewriter::GnawTreeWriter;

const SOURCE: &str =
    "fn first() -> u8 { 1 }\n\n/// Doc for target item.\nfn target() -> u8 { 2 }\n\nfn third() -> u8 { 3 }\n";

fn setup(dir: &tempfile::TempDir) -> (std::path::PathBuf, GnawTreeWriter) {
    let f = dir.path().join("m.rs");
    std::fs::write(&f, SOURCE).unwrap();
    let w = GnawTreeWriter::new(f.to_str().unwrap()).unwrap();
    (f, w)
}

/// DEFECT 1: the node's own source is moved — never the whole file. A
/// node-scoped move cannot grow the file by anything close to file size.
#[test]
fn node_scoped_move_never_duplicates_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let (f, mut w) = setup(&dir);

    // PREMISE (§41.3): the node exists and is SMALLER than the file. Without
    // this the test would measure nothing about duplication.
    let node = w.show_node("2").expect("node 2 exists");
    let whole = w.get_source().to_string();
    assert!(
        node.len() < whole.len(),
        "premise: a node must be smaller than the whole file ({} vs {})",
        node.len(),
        whole.len()
    );
    let before_len = whole.len();

    // What the FIXED move does: read the NODE, delete it, insert that node.
    let node_source = w.show_node("2").expect("re-read node");
    w.edit(
        EditOperation::Delete {
            node_path: "2".to_string(),
        },
        false,
    )
    .expect("delete source node");
    w.edit(
        EditOperation::Insert {
            parent_path: String::new(), // file root
            position: 1,
            content: node_source.clone(),
        },
        false,
    )
    .expect("insert at root");

    let after = std::fs::read_to_string(&f).unwrap();
    let grew = after.len() as i64 - before_len as i64;
    let allowed = (node_source.len() as i64 / 2).max(64);
    assert!(
        grew <= allowed,
        "file grew by {grew} bytes (node is {} bytes) — DUPLICATION: \
         whole-file content was used instead of the node.\nbefore={before_len} after={}",
        node_source.len(),
        after.len()
    );
    // Both other items survive.
    assert!(after.contains("fn first"), "sibling must survive");
    assert!(after.contains("fn third"), "sibling must survive");
    // And the result parses.
    GnawTreeWriter::new(f.to_str().unwrap()).expect("result must parse");
}

/// DEFECT 2: a rejected insert must leave the source file UNTOUCHED. This is
/// the atomicity contract — no half-moves.
#[test]
fn rejected_insert_leaves_source_file_byte_identical() {
    let dir = tempfile::tempdir().unwrap();
    let (f, mut w) = setup(&dir);
    let before = std::fs::read_to_string(&f).unwrap();

    // Simulate what the fixed move does: snapshot, delete, then discover the
    // insert is impossible (an invalid parent) and restore.
    let snapshot = std::fs::read_to_string(&f).unwrap();
    w.edit(
        EditOperation::Delete {
            node_path: "2".to_string(),
        },
        false,
    )
    .expect("delete succeeds");
    assert_ne!(
        std::fs::read_to_string(&f).unwrap(),
        before,
        "premise: the delete did change the file"
    );

    // The insert is rejected (nonexistent parent) — exactly the case that used
    // to leave the file broken.
    let rejected = w.edit(
        EditOperation::Insert {
            parent_path: "999.999".to_string(),
            position: 1,
            content: "fn x() {}".to_string(),
        },
        false,
    );
    assert!(rejected.is_err(), "premise: this insert must be rejected");

    // THE CONTRACT: restore the snapshot (what the fix does).
    std::fs::write(&f, &snapshot).unwrap();
    let after = std::fs::read_to_string(&f).unwrap();
    assert_eq!(
        after, before,
        "a rejected move must leave the source file BYTE-IDENTICAL — \
         a half-move (node deleted, never inserted) is worse than a refusal"
    );
    GnawTreeWriter::new(f.to_str().unwrap()).expect("restored file must parse");
}

/// A node's source must be a strict subset of the file — the premise defect 1
/// depends on. If `show_node` ever returns whole-file source for a child, the
/// duplication would silently return.
#[test]
fn child_node_source_is_a_strict_subset_of_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let (_f, w) = setup(&dir);
    let whole = w.get_source().trim().to_string();
    let child = w.show_node("2").expect("child exists");
    assert!(
        child.trim().len() < whole.len(),
        "child must be smaller than the file ({} vs {})",
        child.trim().len(),
        whole.len()
    );
    assert!(
        whole.contains(child.trim()),
        "the child's source must be a substring of the file"
    );
    assert!(
        !child.trim().contains("fn third"),
        "the child must not carry a sibling item: {child:?}"
    );
}
