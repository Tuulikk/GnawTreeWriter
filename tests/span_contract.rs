//! SPAN CONTRACT (docs/SPAN_CONTRACT.md) — a node's text is its CONTENT;
//! trailing blank lines are the BOUNDARY to the next node, not content.
//!
//! These tests exist because the read side and the write side disagreed about
//! where a Markdown section ends. Measured 2026-11-27 on the real
//! `docs/fardplan.md`: the documented `read_node -> quick_replace(block -> "")`
//! sequence deleted the separator between two sections, and the document still
//! parsed, so no syntax gate could object. The loss was found only by an
//! external word-frequency diff.
//!
//! Every test here asserts ONE of the contract's clauses, so a future change
//! that breaks the contract names which clause it broke.

use std::fs;

/// Two sections separated by a horizontal rule, the shape `docs/fardplan.md`
/// uses between its etapp sections.
const DOC: &str = "# Plan\n\n## Alpha\n\nAlpha body.\n\n---\n\n## Beta\n\nBeta body.\n\n---\n\n## Gamma\n\nGamma body.\n";

fn write(dir: &std::path::Path, name: &str, body: &str) -> String {
    let p = dir.join(name);
    fs::write(&p, body).unwrap();
    p.to_str().unwrap().to_string()
}

fn show(p: &str, node: &str) -> String {
    gnawtreewriter::GnawTreeWriter::new(p)
        .unwrap()
        .show_node(node)
        .unwrap()
}

fn show_raw(p: &str, node: &str) -> String {
    gnawtreewriter::GnawTreeWriter::new(p)
        .unwrap()
        .show_node_raw(node)
        .unwrap()
}

/// CLAUSE: a node's text does not END with blank lines.
///
/// A section whose span swallowed the separator must not hand that separator to
/// the caller as if it were part of the section.
#[test]
fn read_node_does_not_return_trailing_blank_lines() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "doc.md", DOC);

    for node in ["0.1", "0.2"] {
        let text = show(&p, node);
        assert!(
            !text.ends_with("\n\n"),
            "node {node} must not end with a blank line (the separator belongs to the \
             boundary, not the node). Got: {text:?}"
        );
        assert!(
            text.ends_with('\n'),
            "node {node} must still end with its own newline. Got: {text:?}"
        );
    }
}

/// CLAUSE: the last section in a file has no separator to swallow, so reading it
/// must be unchanged by the trimming rule.
#[test]
fn read_node_of_last_section_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "doc.md", DOC);
    assert_eq!(show(&p, "0.3"), "## Gamma\n\nGamma body.\n");
}

/// CLAUSE: `show_node_raw` keeps the separator, because a block that is about to
/// be REINSERTED must carry the blank line that separated it from its neighbour.
#[test]
fn show_node_raw_keeps_the_separator() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "doc.md", DOC);
    let raw = show_raw(&p, "0.1");
    assert!(
        raw.ends_with("\n\n"),
        "show_node_raw is the byte-exact span and must keep the trailing blank \
         line. Got: {raw:?}"
    );
}

/// CLAUSE: read -> write round-trip is byte-identical. This is the symmetry the
/// whole contract exists for: what `read_node` shows is exactly what `edit_node`
/// writes back over.
#[test]
fn read_then_edit_round_trips_byte_identically() {
    let dir = tempfile::tempdir().unwrap();
    for node in ["0.1", "0.2", "0.3"] {
        let p = write(dir.path(), &format!("rt_{node}.md"), DOC);
        let text = show(&p, node);
        let mut w = gnawtreewriter::GnawTreeWriter::new(&p).unwrap();
        w.edit(
            gnawtreewriter::core::EditOperation::Edit {
                node_path: node.to_string(),
                content: text,
            },
            false,
        )
        .unwrap();
        let after = fs::read_to_string(&p).unwrap();
        assert_eq!(
            after, DOC,
            "reading node {node} and writing the same text back must not change \
             the document (a difference means the read span and the write span \
             disagree)"
        );
    }
}

/// CLAUSE: the documented `read_node -> quick_replace(text -> "")` sequence must
/// not destroy the separator.
///
/// This is the exact sequence that lost a paragraph in a real reorder. With the
/// trimmed span the separator survives; before the fix the raw span (three
/// newlines) matched the separator too and took it with the section.
#[test]
fn quick_replace_of_the_read_span_keeps_the_separator() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "doc.md", DOC);
    let text = show(&p, "0.1");

    let rep =
        gnawtreewriter::core::text_edit::apply_text_replacement(&p, &text, "", Some(1), false)
            .unwrap();
    assert_eq!(rep.occurrences, 1);

    let after = fs::read_to_string(&p).unwrap();
    assert!(
        after.contains("Alpha body.") || !after.contains("## Alpha"),
        "sanity: the Alpha section text is either gone or intact, never half-trimmed: {after:?}"
    );
    // The sections that remain must stay intact and must not be glued together.
    // NOTE: the `---` that preceded `## Beta` belonged to ALPHA's span, so it
    // correctly leaves with Alpha. What the contract protects is that the
    // REMAINING document keeps its own shape — headings on their own lines,
    // separated by a blank line — rather than the separator being eaten out of a
    // neighbour's span.
    assert!(
        after.contains("## Beta") && after.contains("## Gamma"),
        "both remaining sections must survive: {after:?}"
    );
    assert!(
        after.contains("\n\n## Beta"),
        "a heading must still be preceded by a blank line, never glued to the \
         previous line. Got: {after:?}"
    );
    assert!(
        !after.contains("body.## ") && !after.contains("body.\n## "),
        "no heading may end up flush against the previous line: {after:?}"
    );
}

/// CLAUSE: a text-anchored change reports HOW MUCH it removed, so a silent loss
/// is visible in the answer instead of being discovered by an external diff.
#[test]
fn quick_replace_reports_lines_and_bytes_removed() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "doc.md", DOC);
    let text = show(&p, "0.1");

    let rep =
        gnawtreewriter::core::text_edit::apply_text_replacement(&p, &text, "", Some(1), false)
            .unwrap();

    assert!(
        rep.lines_removed() > 0,
        "deleting a 5-line section must report lines_removed > 0, got {}",
        rep.lines_removed()
    );
    assert!(
        rep.bytes_changed_delta() < 0,
        "a deletion must report a negative byte delta, got {}",
        rep.bytes_changed_delta()
    );
    assert_eq!(
        rep.lines_added(),
        0,
        "a pure deletion adds no lines, got {}",
        rep.lines_added()
    );
}

/// CLAUSE: `edit_node` does not push a trailing blank line INTO the node's place
/// (that would double the separator), and does not eat the neighbour's.
#[test]
fn edit_node_of_a_section_body_keeps_neighbours_intact() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "doc.md", DOC);
    let mut w = gnawtreewriter::GnawTreeWriter::new(&p).unwrap();
    w.edit(
        gnawtreewriter::core::EditOperation::Edit {
            node_path: "0.1".to_string(),
            content: "## Alpha\n\nREWRITTEN body.\n".to_string(),
        },
        false,
    )
    .unwrap();
    let after = fs::read_to_string(&p).unwrap();
    assert!(
        after.contains("REWRITTEN body."),
        "the new body must be present: {after:?}"
    );
    assert!(
        after.contains("## Beta") && after.contains("## Gamma"),
        "both neighbours must survive: {after:?}"
    );
    assert!(
        !after.contains("Alpha body."),
        "the old body must be gone: {after:?}"
    );
}

/// CLAUSE: `move_node` carries the separator with the block, so the moved
/// section does not land flush against its new neighbour's heading.
///
/// Measured 2026-11-27: inserting a section whose trailing blank line had been
/// trimmed produced `Moved body.## 3.16 Sixteen` — two headings on one line.
#[test]
fn moved_block_does_not_glue_onto_the_next_heading() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "doc.md", DOC);
    let raw = show_raw(&p, "0.1");
    assert!(
        raw.ends_with("\n\n"),
        "premise: the moved block carries its separator. Got: {raw:?}"
    );

    // Simulate what move_node does: delete the span, then insert the raw block
    // just before the next section's heading.
    let mut w = gnawtreewriter::GnawTreeWriter::new(&p).unwrap();
    w.edit(
        gnawtreewriter::core::EditOperation::Delete {
            node_path: "0.1".to_string(),
        },
        false,
    )
    .unwrap();
    let mut w = gnawtreewriter::GnawTreeWriter::new(&p).unwrap();
    w.edit(
        gnawtreewriter::core::EditOperation::Insert {
            parent_path: "0".to_string(),
            position: 1,
            content: raw,
        },
        false,
    )
    .unwrap();

    let after = fs::read_to_string(&p).unwrap();
    assert!(
        !after.contains("body.## "),
        "a heading must never be glued onto the previous line: {after:?}"
    );
    assert!(
        after.contains("## Alpha"),
        "the moved section must still be present: {after:?}"
    );
}
