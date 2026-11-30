//! Regression: `apply_line_insert` anchors are REGEX matched per line, so an
//! anchor with an empty alternation branch (e.g. a literal `"foo | bar |"`
//! whose trailing pipe parses as an empty third branch) matches EVERY line.
//!
//! Live incident 2026-11-29 (Motor2): a `quick_insert` anchor containing raw
//! pipes on a 15 774-line markdown file produced 15 774 inserts — the working
//! tree grew 1.0 MB → 39.5 MB in one call (recovered byte-exact via GTW undo).
//! The empty-pattern gate only caught explicit emptiness; the universal-match
//! gate added in `apply_line_insert` catches the implicit equivalent.

use std::fs;

fn write(path: &std::path::Path, name: &str, body: &str) -> String {
    let p = path.join(name);
    fs::write(&p, body).unwrap();
    p.to_str().unwrap().to_string()
}

const MD: &str = "| Test-binär | `dd8bd6e1` (= HEAD) |\n\n**Prod är orörd** (`84d7a29`).\n";

/// NEGATIVE CONTROL: without the universal-match gate this anchor matched both
/// lines and inserted twice — this test FAILS against pre-gate code.
#[test]
fn anchor_with_empty_alternation_branch_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "doc.md", MD);
    // Literal text with raw pipes: regex-parses as "Test-binär | `x` (= HEAD) | <empty>"
    let anchor = "Test-binär | `dd8bd6e1` (= HEAD) |";
    let res = gnawtreewriter::core::text_edit::apply_line_insert(
        gnawtreewriter::core::text_edit::LineInsertArgs {
            file_path: &p,
            anchor,
            literal: false,
            content: "inserted\n",
            unique: false,
            before: false,
            preview: false,
            filter: None,
        },
    );
    let err = res.expect_err(
        "an anchor that matches the empty string must be refused, not insert everywhere",
    );
    let msg = match err {
        gnawtreewriter::core::text_edit::TextEditError::Other(m) => m,
        other => panic!("expected Other(universal-match guard), got: {other:?}"),
    };
    assert!(
        msg.contains("matches the empty string"),
        "refusal must name the mechanism so the fix is obvious: {msg}"
    );
    // Nothing may have been written.
    assert_eq!(
        fs::read_to_string(&p).unwrap(),
        MD,
        "refused insert must not write"
    );
}

/// The gate must not break legitimate inserts: an ESCAPED anchor matching one
/// line still inserts exactly once.
#[test]
fn escaped_literal_anchor_still_inserts_once() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "doc.md", MD);
    let anchor = r"Test-binär \| `dd8bd6e1` \(= HEAD\) \|";
    let rep = gnawtreewriter::core::text_edit::apply_line_insert(
        gnawtreewriter::core::text_edit::LineInsertArgs {
            file_path: &p,
            anchor,
            literal: false,
            content: "inserted\n",
            unique: false,
            before: false,
            preview: false,
            filter: None,
        },
    )
    .expect("an escaped literal anchor matching one line must insert normally");
    assert_eq!(rep.occurrences, 1, "one matching line = one insert");
    let after = fs::read_to_string(&p).unwrap();
    assert!(
        after.contains("inserted\n"),
        "inserted text must be present"
    );
    assert_eq!(
        after.matches("inserted").count(),
        1,
        "exactly one insertion"
    );
}

/// The explicit empty-pattern gate (pre-existing) stays covered.
#[test]
fn explicitly_empty_anchor_is_still_refused() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "doc.md", MD);
    let res = gnawtreewriter::core::text_edit::apply_line_insert(
        gnawtreewriter::core::text_edit::LineInsertArgs {
            file_path: &p,
            anchor: "",
            literal: false,
            content: "inserted\n",
            unique: false,
            before: false,
            preview: false,
            filter: None,
        },
    );
    assert!(res.is_err(), "empty anchor must stay refused");
}
