//! Import targets must be NAMES a definition could equal.
//!
//! Measured 2026-11-28: the graph stored raw text for braced imports — `"pub use
//! transaction_log::{"` (a multi-line statement truncated at its first line) and
//! `"undo_redo::{A, B, C}"` (one relation for three names). Such a target can never equal
//! a definition, so those imports were counted as unresolvable while being the EASIEST
//! relation to resolve. `imports` sat at 8.8 %, the lowest of any relation type.

use gnawtreewriter::core::index_relations_minimal_test::expand_import_targets_for_test as expand_import_targets;

#[test]
fn a_simple_import_names_its_path() {
    assert_eq!(
        expand_import_targets("use std::collections::HashMap;"),
        vec!["std::collections::HashMap"]
    );
}

#[test]
fn a_braced_import_expands_to_one_target_per_name() {
    let got = expand_import_targets("use undo_redo::{UndoRedoManager, UndoRedoResult};");
    assert_eq!(
        got,
        vec!["undo_redo::UndoRedoManager", "undo_redo::UndoRedoResult"],
        "one relation per imported name, not one for the whole group"
    );
}

#[test]
fn nested_braces_are_expanded_with_their_full_path() {
    let got = expand_import_targets("use core::{a::{B, C}, D};");
    assert_eq!(got, vec!["core::a::B", "core::a::C", "core::D"]);
}

#[test]
fn pub_use_is_handled_like_use() {
    let got = expand_import_targets("pub use crate::x::{Y, Z};");
    assert_eq!(got, vec!["crate::x::Y", "crate::x::Z"]);
}

#[test]
fn a_glob_names_the_module_not_an_item() {
    assert_eq!(expand_import_targets("use std::io::*;"), vec!["std::io"]);
}

#[test]
fn self_inside_braces_names_the_module_itself() {
    let got = expand_import_targets("use a::{self, B};");
    assert_eq!(got, vec!["a", "a::B"]);
}

#[test]
fn python_from_import_yields_qualified_names() {
    let got = expand_import_targets("from os.path import join, exists");
    assert_eq!(got, vec!["os.path::join", "os.path::exists"]);
}

/// The failure mode that produced the broken stored names: a multi-line `use` statement
/// read as its FIRST LINE only. The expansion must not invent a target containing a brace.
#[test]
fn a_truncated_braced_import_never_yields_a_brace_in_the_name() {
    // `pub use transaction_log::{` is exactly what the old code stored.
    let got = expand_import_targets("pub use transaction_log::{");
    for t in &got {
        assert!(
            !t.contains('{') && !t.contains('}'),
            "a stored target must never contain a brace delimiter: {t:?} (all: {got:?})"
        );
    }
}

/// No import statement at all -> empty, so the caller decides the fallback.
#[test]
fn a_non_import_line_yields_nothing() {
    assert!(expand_import_targets("let x = 1;").is_empty());
    assert!(expand_import_targets("").is_empty());
}
