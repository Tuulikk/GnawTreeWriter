//! `locate` could not name a Markdown section: a line inside one resolved to the
//! `atx_h2_marker` (the `##` token) and `name` lookup said "no declaration named".
//! Measured 2026-11-27 while maintaining `docs/fardplan.md`, where prose sections
//! are the unit an agent reorders.

use std::fs;

const DOC: &str = "# Plan\n\nIntro.\n\n## Etapp 14\n\nEtapp 14 body.\n\n### Etapp 14.1\n\nDeep body.\n\n## Etapp 15\n\nEtapp 15 body.\n";

fn write(dir: &std::path::Path, name: &str, body: &str) -> String {
    let p = dir.join(name);
    fs::write(&p, body).unwrap();
    p.to_str().unwrap().to_string()
}

fn tree(p: &str) -> gnawtreewriter::parser::TreeNode {
    gnawtreewriter::GnawTreeWriter::new(p)
        .unwrap()
        .analyze()
        .clone()
}

/// A line inside a section must name THAT SECTION, not the `##` token.
#[test]
fn line_inside_a_section_resolves_to_the_section() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "doc.md", DOC);
    let t = tree(&p);

    // Line 7 is "Etapp 14 body." — inside "## Etapp 14".
    let addr = gnawtreewriter::core::address::at_line(&t, 7).expect("line 7 is inside the file");
    let decl = gnawtreewriter::core::address::declaration_for(&t, &addr)
        .expect("a prose line must have an enclosing declaration");
    assert_eq!(
        decl.node_type, "section",
        "the enclosing declaration of a body line must be the SECTION, got {} at {}",
        decl.node_type, decl.path
    );
    assert_eq!(
        decl.name.as_deref(),
        Some("Etapp 14"),
        "the section must be named by its heading"
    );
}

/// A markdown section is addressable by name.
#[test]
fn section_is_resolvable_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "doc.md", DOC);
    let t = tree(&p);

    let addr = gnawtreewriter::core::address::named(&t, "section", "Etapp 15")
        .expect("a section must be addressable by its heading text");
    assert_eq!(addr.node.node_type, "section");
    assert!(
        addr.node.start_line >= 13,
        "Etapp 15 starts at line 13, got {}",
        addr.node.start_line
    );
}

/// The heading itself must NOT become the declaration — naming it would lose the
/// body, which is the whole point of asking for the enclosing declaration.
#[test]
fn heading_is_not_the_declaration() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(dir.path(), "doc.md", DOC);
    let t = tree(&p);

    let addr = gnawtreewriter::core::address::at_line(&t, 5).expect("line 5 is a heading");
    let decl = gnawtreewriter::core::address::declaration_for(&t, &addr)
        .expect("a heading line must still resolve to its section");
    assert_eq!(
        decl.node_type, "section",
        "a heading line resolves to the SECTION that contains it, not the heading node"
    );
}

/// Code resolution must be unchanged by the prose addition.
#[test]
fn rust_code_resolution_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let p = write(
        dir.path(),
        "a.rs",
        "fn alpha() {\n    1\n}\n\nfn beta() {\n    2\n}\n",
    );
    let t = tree(&p);
    let addr = gnawtreewriter::core::address::at_line(&t, 2).expect("line 2 is inside alpha");
    let decl = gnawtreewriter::core::address::declaration_for(&t, &addr)
        .expect("a code line must have an enclosing declaration");
    assert_eq!(decl.name.as_deref(), Some("alpha"));
    assert!(
        decl.node_type.contains("function"),
        "got {}",
        decl.node_type
    );
}
