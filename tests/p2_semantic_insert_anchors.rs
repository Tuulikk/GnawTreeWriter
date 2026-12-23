//! P2 semantic_insert anchor contract: inside_start, inside_end,
//! before_statement, after_statement resolve to concrete AST node paths,
//! apply through the validated write path, and keep the expect guards.

use gnawtreewriter::core::insert_anchor::{
    execute_insert_anchor, resolve_insert_anchor, AnchorResolveError, InsertPlacement,
};
use gnawtreewriter::GnawTreeWriter;

const RUST: &str = "fn alpha() {\n    let x = 1;\n}\n\nfn beta() {\n    let y = 2;\n}\n";
const MD: &str = "## Alpha\nAlpha body.\n\n## Beta\nBeta body.\n";

fn setup(content: &str, name: &str) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    std::fs::write(&path, content).unwrap();
    (dir, path.to_string_lossy().to_string())
}

fn find_path_of(w: &GnawTreeWriter, node_type: &str, name: Option<&str>) -> String {
    fn walk(n: &gnawtreewriter::TreeNode, node_type: &str, name: Option<&str>) -> Option<String> {
        if n.node_type == node_type
            && name
                .map(|want| n.get_name().as_deref() == Some(want))
                .unwrap_or(true)
        {
            return Some(n.path.clone());
        }
        for c in &n.children {
            if let Some(p) = walk(c, node_type, name) {
                return Some(p);
            }
        }
        None
    }
    walk(w.analyze(), node_type, name).expect("node path found")
}

fn assert_parseable(path: &str) {
    GnawTreeWriter::new(path).expect("result must parse cleanly");
}

#[test]
fn inside_start_and_inside_end_use_concrete_body_paths() {
    let (_dir, path) = setup(RUST, "app.rs");
    let mut w = GnawTreeWriter::new(&path).unwrap();
    let block_path = find_path_of(&w, "block", None);
    assert!(!block_path.is_empty());

    let plan = resolve_insert_anchor(&w, "0", "inside_start", None, None, None).unwrap();
    assert_eq!(plan.anchor_path, "0");
    match &plan.placement {
        InsertPlacement::InsertNode {
            parent_path,
            position,
        } => {
            assert_eq!(parent_path, &block_path);
            assert_eq!(*position, 0);
        }
        other => panic!("wrong placement: {other:?}"),
    }

    let preview = execute_insert_anchor(
        &mut w,
        "0",
        "inside_start",
        "let first = 0;",
        true,
        None,
        None,
        None,
    )
    .unwrap();
    assert!(preview.preview);
    assert!(!preview.written);
    assert_eq!(preview.operation, "insert_node");
    assert_eq!(preview.parent_path.as_deref(), Some(block_path.as_str()));
    assert_eq!(preview.position, Some(0));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        RUST,
        "preview must write nothing"
    );

    let applied = execute_insert_anchor(
        &mut w,
        "0",
        "inside_start",
        "let first = 0;",
        false,
        None,
        None,
        None,
    )
    .unwrap();
    assert!(applied.written);
    assert!(applied.verified);
    assert_eq!(applied.validation, "ast+duplicate_definitions");
    assert!(applied.transaction_id.is_some());
    assert_eq!(
        applied.node_hash,
        w.node_hash(&applied.new_node_path).unwrap_or_default()
    );
    assert_parseable(&path);
    let after = std::fs::read_to_string(&path).unwrap();
    let first_pos = after
        .find("let first = 0;")
        .expect("inserted first statement");
    let x_pos = after.find("let x = 1;").unwrap();
    assert!(
        first_pos < x_pos,
        "inside_start must precede the old body: {after}"
    );

    // inside_end on a fresh file: after the old body, before closing brace.
    let (_dir2, path2) = setup(RUST, "app2.rs");
    let mut w2 = GnawTreeWriter::new(&path2).unwrap();
    let applied = execute_insert_anchor(
        &mut w2,
        "0",
        "inside_end",
        "let last = 9;",
        false,
        None,
        None,
        None,
    )
    .unwrap();
    assert!(applied.written);
    assert_eq!(applied.operation, "insert_node");
    assert_eq!(applied.parent_path.as_deref(), Some(block_path.as_str()));
    assert_eq!(applied.position, Some(1));
    assert_parseable(&path2);
    let after = std::fs::read_to_string(&path2).unwrap();
    let x_pos = after.find("let x = 1;").unwrap();
    let last_pos = after
        .find("let last = 9;")
        .expect("inserted last statement");
    let beta_pos = after.find("fn beta()").unwrap();
    assert!(
        x_pos < last_pos && last_pos < beta_pos,
        "inside_end must land inside alpha after its body: {after}"
    );
}

#[test]
fn before_and_after_statement_place_relative_to_concrete_nodes() {
    let (_dir, path) = setup(RUST, "app.rs");
    let mut w = GnawTreeWriter::new(&path).unwrap();
    let let_path = find_path_of(&w, "let_declaration", None);

    let after = execute_insert_anchor(
        &mut w,
        &let_path,
        "after_statement",
        "let after_x = 2;",
        false,
        None,
        None,
        None,
    )
    .unwrap();
    assert!(after.written);
    assert_eq!(after.operation, "insert_after_node");
    assert_eq!(after.anchor_path, let_path);
    assert_eq!(after.anchor_kind, "after_statement");
    assert_parseable(&path);
    let src = std::fs::read_to_string(&path).unwrap();
    assert!(
        src.find("let x = 1;").unwrap() < src.find("let after_x = 2;").unwrap(),
        "{src}"
    );

    let (_dir2, path2) = setup(RUST, "app2.rs");
    let mut w2 = GnawTreeWriter::new(&path2).unwrap();
    let let_path2 = find_path_of(&w2, "let_declaration", None);
    let before = execute_insert_anchor(
        &mut w2,
        &let_path2,
        "before_statement",
        "let before_x = 0;",
        false,
        None,
        None,
        None,
    )
    .unwrap();
    assert!(before.written);
    assert_eq!(before.operation, "insert_after_node");
    assert_parseable(&path2);
    let src = std::fs::read_to_string(&path2).unwrap();
    assert!(
        src.find("let before_x = 0;").unwrap() < src.find("let x = 1;").unwrap(),
        "{src}"
    );

    // Root-level siblings: before first function and after first function.
    let (_dir3, path3) = setup(RUST, "app3.rs");
    let mut w3 = GnawTreeWriter::new(&path3).unwrap();
    let before_root = execute_insert_anchor(
        &mut w3,
        "0",
        "before_statement",
        "fn zero() -> u8 { 0 }",
        false,
        None,
        None,
        None,
    )
    .unwrap();
    assert!(before_root.written);
    let src = std::fs::read_to_string(&path3).unwrap();
    assert!(
        src.find("fn zero()").unwrap() < src.find("fn alpha()").unwrap(),
        "{src}"
    );

    let (_dir4, path4) = setup(RUST, "app4.rs");
    let mut w4 = GnawTreeWriter::new(&path4).unwrap();
    let after_root = execute_insert_anchor(
        &mut w4,
        "0",
        "after_statement",
        "fn middle() -> u8 { 0 }",
        false,
        None,
        None,
        None,
    )
    .unwrap();
    assert!(after_root.written);
    let src = std::fs::read_to_string(&path4).unwrap();
    assert!(
        src.find("fn alpha()").unwrap() < src.find("fn middle()").unwrap()
            && src.find("fn middle()").unwrap() < src.find("fn beta()").unwrap(),
        "{src}"
    );
}

#[test]
fn markdown_inside_start_lands_after_heading_and_legacy_replace_is_ast_edit() {
    let (_dir, path) = setup(MD, "doc.md");
    let mut w = GnawTreeWriter::new(&path).unwrap();
    let plan = resolve_insert_anchor(&w, "0", "inside_start", None, None, None).unwrap();
    match &plan.placement {
        InsertPlacement::InsertAfterNode { anchor_path } => {
            assert!(!anchor_path.is_empty(), "heading path is concrete")
        }
        other => panic!("expected heading anchor path, got {other:?}"),
    }
    let applied = execute_insert_anchor(
        &mut w,
        "0",
        "inside_start",
        "Inserted intro.",
        false,
        None,
        None,
        None,
    )
    .unwrap();
    assert!(applied.written);
    let src = std::fs::read_to_string(&path).unwrap();
    let heading = src.find("## Alpha").unwrap();
    let intro = src.find("Inserted intro.").unwrap();
    let body = src.find("Alpha body.").unwrap();
    assert!(
        heading < intro && intro < body,
        "inside_start must land after the heading and before the section body: {src}"
    );

    let (_dir2, path2) = setup(RUST, "replace.rs");
    let mut w2 = GnawTreeWriter::new(&path2).unwrap();
    let res = execute_insert_anchor(
        &mut w2,
        "0",
        "replace",
        "fn renamed() -> u8 { 7 }",
        false,
        None,
        None,
        None,
    )
    .unwrap();
    assert!(res.written);
    assert_eq!(res.operation, "edit_node");
    assert!(std::fs::read_to_string(&path2)
        .unwrap()
        .contains("fn renamed"));
}

#[test]
fn invalid_intent_unknown_anchor_and_expect_guards_refuse_with_codes() {
    let (_dir, path) = setup(RUST, "app.rs");
    let mut w = GnawTreeWriter::new(&path).unwrap();
    assert_eq!(
        resolve_insert_anchor(&w, "0", "sideways", None, None, None)
            .unwrap_err()
            .code(),
        "E_DECLARED_ARGUMENTS"
    );
    assert_eq!(
        resolve_insert_anchor(&w, "99.9", "after_statement", None, None, None)
            .unwrap_err()
            .code(),
        "E_NODE_NOT_FOUND"
    );
    let hash = w.node_hash("0").unwrap();
    let err = resolve_insert_anchor(&w, "0", "after_statement", None, None, Some("deadbeef"))
        .unwrap_err();
    assert_eq!(err.code(), "E_NODE_HASH_STALE");
    match err {
        AnchorResolveError::Expectation(e) => assert_eq!(e.code(), "E_NODE_HASH_STALE"),
        other => panic!("wrong error: {other:?}"),
    }
    assert_eq!(
        resolve_insert_anchor(&w, "0", "after_statement", Some("beta"), None, None)
            .unwrap_err()
            .code(),
        "E_PATH_STALE"
    );
    assert!(
        execute_insert_anchor(
            &mut w,
            "0",
            "inside_end",
            "let z = 1;",
            false,
            None,
            None,
            Some(&hash),
        )
        .unwrap()
        .written
    );
    assert_eq!(
        std::fs::read_to_string(&path)
            .unwrap()
            .matches("let z = 1;")
            .count(),
        1
    );
    // Wrong intent via the executor still refuses and writes nothing.
    let before = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        execute_insert_anchor(&mut w, "0", "nope", "x", false, None, None, None)
            .unwrap_err()
            .code(),
        "E_DECLARED_ARGUMENTS"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}
