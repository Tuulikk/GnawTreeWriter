//! `quick_insert {literal: true}` — the anchor is TEXT, not a regex.
//!
//! Gnawdriver dogfooding 2026-11-30 (suggestion 2): the regex-per-line anchor
//! is the power path, but agents writing plain text with metacharacters
//! (`mod tests {`, raw pipes) hit refusals or wrong matches before they find
//! the escaping rule. The literal option gives them the exact-text path.
//! Same shared core as the CLI, so both surfaces keep one behaviour.

use gnawtreewriter::core::text_edit::{apply_line_insert, LineInsertArgs};

fn write(dir: &std::path::Path, name: &str, body: &str) -> String {
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    p.to_string_lossy().into_owned()
}

const RS: &str = "mod other;\n\nmod tests {\n    #[test]\n    fn one() {}\n}\n";

/// `mod tests {` written AS A REGEX must keep failing loudly (the negative
/// control); the SAME text with literal:true matches the one line and inserts
/// exactly once. The refusal and the literal path are the same gate — the
/// option changes the anchor's meaning, not the guard's.
#[test]
fn literal_anchor_matches_plain_text_that_regex_rejects() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "lib.rs", RS);

    let as_regex = apply_line_insert(LineInsertArgs {
        file_path: &p,
        anchor: "mod tests {",
        literal: false,
        content: "inserted\n",
        unique: false,
        before: false,
        preview: false,
        filter: None,
    });
    assert!(
        as_regex.is_err(),
        "a raw 'mod tests' anchor is not a valid regex and must be refused loudly"
    );

    // Valid Rust INSIDE the module — the syntax gate must stay silent here;
    // this test is about the anchor's meaning, not the gate (a bare
    // "inserted" line is correctly refused by the parse gate).
    let rep = apply_line_insert(LineInsertArgs {
        file_path: &p,
        anchor: "mod tests {",
        literal: true,
        content: "    use std::io;\n",
        unique: false,
        before: false,
        preview: false,
        filter: None,
    })
    .expect("literal:true must match plain text without any regex escaping");
    assert_eq!(rep.occurrences, 1, "one matching line = one insert");
    let after = std::fs::read_to_string(&p).unwrap();
    assert_eq!(
        after.matches("use std::io;").count(),
        1,
        "exactly one insertion"
    );
}

/// A literal anchor containing `|` must NOT read as an alternation: escaping
/// happens BEFORE the universal-match guard, so `a | b` is one literal needle
/// matched against the one table line — not an empty-branch refusal and not a
/// match-everywhere insert.
#[test]
fn literal_pipes_do_not_read_as_alternation() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(
        dir.path(),
        "doc.md",
        "| Test-bin\u{e4}r | `dd8bd6e1` (= HEAD) |\n\n**Prod \u{e4}r or\u{f6}rd**.\n",
    );

    let rep = apply_line_insert(LineInsertArgs {
        file_path: &p,
        anchor: "Test-bin\u{e4}r | `dd8bd6e1` (= HEAD) |",
        literal: true,
        content: "inserted\n",
        unique: false,
        before: false,
        preview: false,
        filter: None,
    })
    .expect("a literal anchor with pipes must match as text, not parse as alternation");
    assert_eq!(
        rep.occurrences, 1,
        "the literal needle matches exactly the one table line"
    );
    let after = std::fs::read_to_string(&p).unwrap();
    assert_eq!(after.matches("inserted").count(), 1);
}

/// literal:true must not defeat the empty-anchor or empty-content refusals.
#[test]
fn literal_still_refuses_empty_anchor_and_content() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "lib.rs", RS);
    let empty_anchor = apply_line_insert(LineInsertArgs {
        file_path: &p,
        anchor: "",
        literal: true,
        content: "x\n",
        unique: false,
        before: false,
        preview: false,
        filter: None,
    });
    assert!(
        empty_anchor.is_err(),
        "empty anchor stays refused under literal"
    );
    let empty_content = apply_line_insert(LineInsertArgs {
        file_path: &p,
        anchor: "mod tests {",
        literal: true,
        content: "",
        unique: false,
        before: false,
        preview: false,
        filter: None,
    });
    assert!(
        empty_content.is_err(),
        "empty content stays refused under literal"
    );
}
