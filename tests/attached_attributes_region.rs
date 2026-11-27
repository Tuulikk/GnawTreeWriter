//! Regression tests for the two attached-attribute bugs (measured 2026-11-27).
//!
//! Both share one root cause: `#[…]` and `///` are SIBLING nodes in
//! tree-sitter, so an item's span EXCLUDES its attributes. Region/slot
//! arithmetic that works on the item alone therefore lands in the middle of
//! the attribute block — which is valid Rust, so the syntax gate cannot see
//! it, but it produces `#[derive]` twice (E0119) or orphans the neighbour's
//! derive.
use gnawtreewriter::core::EditOperation;

fn make_file(dir: &std::path::Path, name: &str, content: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, content).unwrap();
    path
}

fn temp_dir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

// ── Bug 1: edit_node leaves the old doc + #[derive] above the node ──

/// The live failure: an `enum_item` whose `#[derive]` is a preceding SIBLING.
/// Replacing the enum with content that re-declares its own doc + derive left
/// BOTH derive attributes and both doc blocks on disk — `#[derive]` twice on
/// the same type is `error[E0119]: conflicting implementations`.
#[test]
fn edit_that_redeclares_attributes_replaces_the_old_attached_block() {
    let dir = temp_dir();
    let src = "#[derive(Debug, Clone, Copy)]\n/// Old doc for LinkKind.\npub enum LinkKind {\n    A,\n}\n\n#[derive(Debug, Clone)]\npub struct Trail {\n    pub id: u8,\n}\n";
    let path = make_file(dir.path(), "attr.rs", src);
    let mut w = gnawtreewriter::GnawTreeWriter::new(path.to_str().unwrap()).unwrap();

    w.edit(
        EditOperation::Edit {
            node_path: "2".to_string(),
            content: "/// New doc.\n#[derive(Debug, Clone, Copy, PartialEq, Eq)]\npub enum LinkKind {\n    B,\n}\n".to_string(),
        },
        false,
    )
    .unwrap();

    let out = std::fs::read_to_string(&path).unwrap();
    assert!(
        !out.contains("Old doc for LinkKind"),
        "the old doc block must be swallowed by the region, got:\n{out}"
    );
    assert_eq!(
        out.matches("#[derive").count(),
        2,
        "one derive for LinkKind and one for Trail — a third means the old \
         attribute survived next to the new one:\n{out}"
    );
    assert!(
        out.contains("#[derive(Debug, Clone, Copy, PartialEq, Eq)]"),
        "the NEW derive must be the one attached to LinkKind:\n{out}"
    );
    assert!(
        !out.contains("#[derive(Debug, Clone, Copy)]\n"),
        "the OLD derive must be gone — a plain `#[derive(Debug, Clone, Copy)]` \
         block here means it survived next to the replacement:\n{out}"
    );
    assert!(
        out.contains("#[derive(Debug, Clone)]\npub struct Trail"),
        "the neighbour's derive must stay attached to Trail:\n{out}"
    );
}

/// The guard must still fire when the attribute is NOT part of the region
/// (separated by a blank line, i.e. genuinely a different item's attribute).
#[test]
fn an_attribute_separated_by_a_blank_line_is_not_swallowed() {
    let dir = temp_dir();
    let src = "#[derive(Debug, Clone)]\n\npub enum LinkKind {\n    A,\n}\n";
    let path = make_file(dir.path(), "sep.rs", src);
    let mut w = gnawtreewriter::GnawTreeWriter::new(path.to_str().unwrap()).unwrap();

    // No doc block here, so children are 0 = derive, 1 = enum_item.
    w.edit(
        EditOperation::Edit {
            node_path: "1".to_string(),
            content: "pub enum LinkKind {\n    B,\n}\n".to_string(),
        },
        false,
    )
    .unwrap();

    let out = std::fs::read_to_string(&path).unwrap();
    assert!(
        out.contains("#[derive(Debug, Clone)]"),
        "an attribute separated by a blank line belongs to no item — leave it:\n{out}"
    );
}

// ── Bug 2: insert_node lands between #[derive] and its item ──

/// The live failure: `position: N` addresses a raw child slot, and children
/// INCLUDE `#[…]`/comment nodes. When the addressed sibling is an item, the
/// slot boundary is the ITEM's first line — so the insert landed BETWEEN the
/// derive and the struct, orphaning it (`#[derive]` then applied to nothing,
/// or `New` got two derives in one block).
#[test]
fn slot_insert_never_splits_an_item_from_its_derives() {
    let dir = temp_dir();
    let src = "#[derive(Debug, Clone)]\npub struct Trail {\n    pub id: u8,\n}\n\n#[derive(Debug, Clone)]\npub struct Step {\n    pub id: u8,\n}\n";
    let path = make_file(dir.path(), "ins.rs", src);

    // Children (source order, attributes included):
    //   0 = Trail's derive, 1 = Trail, 2 = Step's derive, 3 = Step.
    // position 4 = slot before child 1 = before `pub struct Trail`.
    // The bug: the new code landed between Trail's derive and Trail.
    let w = gnawtreewriter::GnawTreeWriter::new(path.to_str().unwrap()).unwrap();
    let out = w
        .preview_edit(EditOperation::Insert {
            parent_path: String::new(),
            position: 4,
            content: "/// Doc.\n#[derive(Debug)]\npub struct New { pub x: u8 }\n".to_string(),
        })
        .unwrap();

    assert!(
        out.contains("pub struct New { pub x: u8 }\n#[derive(Debug, Clone)]\npub struct Trail"),
        "the new item must be inserted ABOVE Trail's whole attached block \
         (Trail's derive stays attached to Trail), got:\n{out}"
    );

    // Trail must still own exactly one derive, and it must be immediately
    // above `pub struct Trail` (no blank line, no interleaved item).
    let lines: Vec<&str> = out.lines().collect();
    let trail_idx = lines
        .iter()
        .position(|l| l.contains("pub struct Trail"))
        .expect("Trail must exist");
    let prev = lines[trail_idx - 1].trim();
    assert!(
        prev.starts_with("#["),
        "the line above `pub struct Trail` must be its own derive, got {:?}:\n{out}",
        prev
    );
    assert_eq!(
        out.matches("#[derive(Debug, Clone)]").count(),
        2,
        "each struct keeps exactly its own derive — a third copy means one was \
         duplicated by the insert:\n{out}"
    );
}

/// A slot insert that addresses a non-item sibling must behave as before.
#[test]
fn slot_insert_between_plain_siblings_is_unchanged() {
    let dir = temp_dir();
    let src = "fn alpha() -> u8 {\n    1\n}\n\nfn beta() -> u8 {\n    2\n}\n\nfn gamma() -> u8 {\n    3\n}\n\nfn delta() -> u8 {\n    4\n}\n";
    let path = make_file(dir.path(), "fns.rs", src);
    let w = gnawtreewriter::GnawTreeWriter::new(path.to_str().unwrap()).unwrap();
    let out = w
        .preview_edit(EditOperation::Insert {
            parent_path: String::new(),
            position: 4,
            content: "fn middle() {}".to_string(),
        })
        .unwrap();

    let lines: Vec<&str> = out.lines().collect();
    let alpha = lines.iter().position(|l| l.contains("fn alpha")).unwrap();
    let middle = lines.iter().position(|l| l.contains("fn middle")).unwrap();
    let beta = lines.iter().position(|l| l.contains("fn beta")).unwrap();
    assert!(
        alpha < middle && middle < beta,
        "position 4 must stay BETWEEN alpha and beta:\n{out}"
    );
}
