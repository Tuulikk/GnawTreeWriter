//! Markdown relational inserts: `insert_node { after_node }` on a list item or a
//! section must land as a TOP-LEVEL SIBLING at the anchor's own structural level.
//!
//! Two live reports (GTW_MCP_ISSUE_LOG.md):
//! - 2026-12-20: a new top-level bullet after the last list item landed as an
//!   INDENTED sub-item (`  - ...`), because the shared writer inherited the
//!   indentation of the anchor's indented CONTINUATION line (the previous line
//!   heuristic) instead of the anchor item's own column.
//! - 2026-12-07 (Motor2): after_node on a markdown section landed INSIDE the
//!   next section (after its heading) instead of between the two sections.
//!
//! Hermetic: tempfile::tempdir only.

use gnawtreewriter::core::{EditOperation, GnawTreeWriter};
use gnawtreewriter::parser::TreeNode;
use std::path::Path;

fn write(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    p
}

fn collect_paths<'a>(node: &'a TreeNode, node_type: &str, out: &mut Vec<&'a TreeNode>) {
    if node.node_type == node_type {
        out.push(node);
    }
    for c in &node.children {
        collect_paths(c, node_type, out);
    }
}

fn last_path_of_type(tree: &TreeNode, node_type: &str) -> Option<String> {
    let mut v = Vec::new();
    collect_paths(tree, node_type, &mut v);
    v.last().map(|n| n.path.clone())
}

fn after_item(path: &Path, node_path: &str, content: &str) -> String {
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

const LIST_WITH_CONTINUATION: &str = "- one\n- two\n  continuation line of two\n";

/// 2026-12-20: the anchor's LAST line is an indented continuation line. The new
/// top-level bullet must stay at column 0 — not inherit the continuation's indent.
#[test]
fn insert_after_last_list_item_stays_top_level() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "list.md", LIST_WITH_CONTINUATION);
    let w = GnawTreeWriter::new(p.to_str().unwrap()).unwrap();
    let item = last_path_of_type(w.analyze(), "list_item").expect("list_item node");

    let after = after_item(&p, &item, "- new top-level item\n  its continuation");

    assert!(
        after.contains("\n- new top-level item\n  its continuation"),
        "the new bullet must be a TOP-LEVEL sibling at column 0: {after:?}"
    );
    assert!(
        !after.contains("  - new top-level item"),
        "the 2026-12-20 sub-item nesting must be gone: {after:?}"
    );
}

const TWO_SECTIONS: &str = "## A\n\ntext a\n\n## B\n\ntext b\n";

/// 2026-12-07: after_node on a section must insert BETWEEN the sections — never
/// inside the following section (after its heading).
#[test]
fn insert_after_markdown_section_lands_between_sections() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "sections.md", TWO_SECTIONS);
    let w = GnawTreeWriter::new(p.to_str().unwrap()).unwrap();
    let mut sections = Vec::new();
    collect_paths(w.analyze(), "section", &mut sections);
    let a = sections
        .iter()
        .find(|n| n.content.contains("## A"))
        .expect("section A node");
    assert!(
        !a.content.contains("## B"),
        "fixture check: section A must not already swallow section B"
    );

    let after = after_item(&p, &a.path, "## A2\n\ninserted body");

    let pos_inserted = after.find("inserted body").expect("inserted body present");
    let pos_b = after.find("## B").expect("heading B present");
    assert!(
        pos_inserted < pos_b,
        "inserted body must land BEFORE heading B (between the sections): {after:?}"
    );
    assert!(
        pos_inserted > after.find("text a").expect("text a present"),
        "inserted body must land AFTER section A's body: {after:?}"
    );
}
