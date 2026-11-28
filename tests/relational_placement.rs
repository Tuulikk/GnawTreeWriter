//! Relational placement: "insert as a sibling after THIS item".
//!
//! The intent is not expressible as a `position` integer (measured 2026-11-28): with N
//! children the slot for "before child k" and the documented Motor2 append encoding
//! (`len + 1`) can be the same number, so the slot is deliberately unreachable and the
//! caller silently gets an append. Three attempts produced three VALID but wrong
//! placements, each syntactically correct so no gate could fire.
//!
//! These tests assert the EXACT resulting file text — a transaction record proves an edit
//! happened, not that the placement matched the caller's intent.

use gnawtreewriter::core::{EditOperation, GnawTreeWriter};

fn write(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    p
}

fn after_item(path: &std::path::Path, node_path: &str, content: &str) -> String {
    let mut w = GnawTreeWriter::new(path.to_str().unwrap()).unwrap();
    w.edit(
        EditOperation::InsertAfterNode {
            node_path: node_path.to_string(),
            content: content.to_string(),
        },
        false,
    )
    .expect("insert-after-node must be accepted");
    std::fs::read_to_string(path).unwrap()
}

const TWO_TESTS: &str = "#[test]\nfn one() {\n    1\n}\n\n#[test]\nfn two() {\n    2\n}\n";

/// The case that motivated the feature: a new item between two existing items, as a
/// SIBLING — not nested inside `one`, which is what quick_insert's line anchor produced.
#[test]
fn a_relation_places_the_item_between_its_siblings() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "t.rs", TWO_TESTS);
    // root children: 0 = #[test], 1 = fn one, 2 = #[test], 3 = fn two
    let after = after_item(&p, "1", "#[test]\nfn middle() {\n    9\n}");

    assert_eq!(
        after,
        "#[test]\nfn one() {\n    1\n}\n#[test]\nfn middle() {\n    9\n}\n\n#[test]\nfn two() {\n    2\n}\n",
        "middle must land as a sibling AFTER one — never inside it"
    );
    let one = after.find("fn one").unwrap();
    let middle = after.find("fn middle").unwrap();
    let two = after.find("fn two").unwrap();
    assert!(
        one < middle && middle < two,
        "order must be one, middle, two"
    );
}

/// AFTER THE LAST ITEM: this is where the integer was ambiguous, and the old call
/// silently appended while reporting so only in a note. The relation is unambiguous.
#[test]
fn a_relation_after_the_last_item_lands_at_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "t.rs", TWO_TESTS);
    let after = after_item(&p, "3", "fn last() {\n    7\n}");
    assert!(
        after.ends_with("fn last() {\n    7\n}\n"),
        "content must be the tail of the file: {after}"
    );
    assert!(
        after.find("fn two").unwrap() < after.find("fn last").unwrap(),
        "last must follow two"
    );
}

/// THE ATTRIBUTE STAYS WITH ITS ITEM. `#[test]` is a SIBLING node above the fn, so an
/// insert that lands between them annotates the wrong thing — and the result is valid
/// Rust, so no gate fires. The relation must place content after the WHOLE item.
#[test]
fn an_attached_attribute_stays_with_its_item() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "t.rs", "#[test]\nfn one() {\n    1\n}\n");
    let after = after_item(&p, "1", "fn after() {\n    5\n}");

    assert!(
        after.starts_with("#[test]\nfn one() {"),
        "the attribute must stay directly above its fn: {after}"
    );
    assert!(
        after.find("fn one").unwrap() < after.find("fn after").unwrap(),
        "content must follow the whole item: {after}"
    );
    assert_eq!(
        after.matches("#[test]").count(),
        1,
        "no attribute may be duplicated or moved: {after}"
    );
}

/// ANCHORING ON A NESTED CHILD WORKS TOO — the relation is "after this node", not
/// "after a top-level item". A statement inside a body is a legitimate anchor.
#[test]
fn a_nested_node_can_be_the_anchor() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(
        dir.path(),
        "t.rs",
        "fn body() {\n    let a = 1;\n    let b = 2;\n}\n",
    );
    let w = GnawTreeWriter::new(p.to_str().unwrap()).unwrap();
    // Find the first statement's path so the test does not hard-code an index.
    let tree = w.analyze();
    fn find_stmt(n: &gnawtreewriter::parser::TreeNode) -> Option<String> {
        if n.node_type == "let_declaration" {
            return Some(n.path.clone());
        }
        n.children.iter().find_map(find_stmt)
    }
    let anchor = find_stmt(tree).expect("fixture has a let declaration");

    let after = after_item(&p, &anchor, "    let inserted = 9;");
    assert!(
        after.contains("let a = 1;\n    let inserted = 9;"),
        "content must follow the statement: {after}"
    );
}

/// AN UNKNOWN ANCHOR IS A NAMED ERROR, never a silent fallback to the file root.
#[test]
fn an_unknown_anchor_is_refused_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "t.rs", "fn one() {\n    1\n}\n");
    let before = std::fs::read_to_string(&p).unwrap();

    let mut w = GnawTreeWriter::new(p.to_str().unwrap()).unwrap();
    let res = w.edit(
        EditOperation::InsertAfterNode {
            node_path: "999.999".to_string(),
            content: "fn nope() {}".to_string(),
        },
        false,
    );
    assert!(res.is_err(), "an unresolvable anchor must be an error");
    assert_eq!(
        std::fs::read_to_string(&p).unwrap(),
        before,
        "a refused insert must leave the file untouched"
    );
}
