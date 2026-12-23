// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! P1-A node-scoped patching (`edit_node_patch`): literal `find`/`replace`
//! INSIDE one addressed AST node — never touching text outside it.
//!
//! WHY THIS CORE EXISTS: `quick_replace` is text-anchored over the WHOLE file
//! (it knows nothing about nodes), while `edit_node` needs the complete new
//! node body. A small literal change inside one function should need neither
//! resending the whole body nor accepting file-wide replacement. This core is
//! the single semantics shared by the CLI and MCP surfaces:
//!
//!   * `find` must occur ONLY inside the addressed node's text (per
//!     docs/SPAN_CONTRACT.md: trailing blank lines are boundary, not content).
//!     Any occurrence outside, or straddling the node boundary, is refused
//!     with `E_PATCH_OUTSIDE_NODE` — nothing is written.
//!   * The occurrence count inside the node must equal `expected_matches`
//!     (explicit parameter, default 1). A mismatch is refused with
//!     `E_TEXT_MATCH_COUNT` (expected/actual ride in the result).
//!   * The patched node text goes through the SAME `GnawTreeWriter::edit`
//!     write path as `edit_node`: AST/syntax validation, duplicate-definition
//!     check, structural contract, rules guardian, transaction/undo trail and
//!     the same receipt family (node path, hash, changed lines, transaction
//!     id, validation result). For JS/Python the composite checker runs on the
//!     proposed whole file before the write (same gate as batch/quick_replace).
//!   * Nothing is written on any refusal, on preview, or on an identical patch.

use crate::core::{EditOperation, GnawTreeWriter};
use crate::parser::TreeNode;
use serde::Serialize;
use std::path::Path;

/// Default for `expected_matches` on both surfaces (explicit parameter, never
/// "replace all").
pub const DEFAULT_EXPECTED_MATCHES: usize = 1;

/// Machine-readable refusal classes of `edit_node_patch`.
#[derive(Debug)]
pub enum NodePatchError {
    /// `node_path` did not resolve to a node (stale or unknown path).
    NodeNotFound { node_path: String },
    /// `expect_name`/`expect_kind` disagreed with the node at `node_path`.
    PathStale(String),
    /// `expect_hash` disagreed with the node's current content hash.
    HashStale {
        node_path: String,
        expected: String,
        actual: String,
    },
    /// `find` occurs outside (or straddles) the addressed node's text.
    OutsideNode {
        node_path: String,
        inside_occurrences: usize,
        outside_occurrences: usize,
    },
    /// `find` occurrences inside the node disagree with `expected_matches`.
    MatchCountMismatch {
        node_path: String,
        expected: usize,
        actual: usize,
    },
    /// The patch would change nothing (find == replace, or equivalent text).
    Identical { node_path: String },
    /// Invalid request shape (empty `find`, `expected_matches == 0`).
    InvalidInput(String),
    /// Core `edit_node` validation rejected the patched result.
    EditRejected {
        message: String,
        verdict: Option<serde_json::Value>,
    },
    /// Composite checker refused the whole-file result before writing.
    CompositeRejected { detail: String },
}

impl NodePatchError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NodeNotFound { .. } => "E_NODE_NOT_FOUND",
            Self::PathStale(_) => "E_PATH_STALE",
            Self::HashStale { .. } => "E_NODE_HASH_STALE",
            Self::OutsideNode { .. } => "E_PATCH_OUTSIDE_NODE",
            Self::MatchCountMismatch { .. } => "E_TEXT_MATCH_COUNT",
            Self::Identical { .. } => "E_TEXT_IDENTICAL_REPLACEMENT",
            Self::InvalidInput(_) => "E_DECLARED_ARGUMENTS",
            Self::EditRejected { .. } => "E_EDIT_REJECTED",
            Self::CompositeRejected { .. } => "E_EDIT_REJECTED",
        }
    }
}

impl std::fmt::Display for NodePatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NodeNotFound { node_path } => write!(
                f,
                "E_NODE_NOT_FOUND: node path {node_path:?} did not resolve — paths are positional \
                 and invalidate after structural edits; re-run analyze/list_nodes (or locate) and \
                 retry with a fresh path. Nothing was written."
            ),
            Self::PathStale(msg) => write!(
                f,
                "E_PATH_STALE: {msg} — the addressed node did not match the expectation; nothing \
                 was written."
            ),
            Self::HashStale {
                node_path,
                expected,
                actual,
            } => write!(
                f,
                "E_NODE_HASH_STALE: node at path {node_path} has content hash {actual}, expected \
                 {expected} — the node changed since its hash was read (or the path shifted); \
                 nothing was written. Re-read it (read_node/locate) and retry with the fresh hash."
            ),
            Self::OutsideNode {
                node_path,
                inside_occurrences,
                outside_occurrences,
            } => write!(
                f,
                "E_PATCH_OUTSIDE_NODE: `find` occurs {outside_occurrences} time(s) OUTSIDE the \
                 addressed node {node_path:?} ({inside_occurrences} inside) — a node-scoped patch \
                 must not touch text outside the node, and nothing was written. Narrow `find` so \
                 it matches only inside the node, or use quick_replace for a file-wide literal \
                 replacement."
            ),
            Self::MatchCountMismatch {
                node_path,
                expected,
                actual,
            } => write!(
                f,
                "E_TEXT_MATCH_COUNT: expected {expected} occurrence(s) of `find` inside node \
                 {node_path:?} but found {actual} — nothing was written. Re-read the node \
                 (read_node) and correct `expected_matches` or lengthen `find`."
            ),
            Self::Identical { node_path } => write!(
                f,
                "E_TEXT_IDENTICAL_REPLACEMENT: the patch would leave node {node_path:?} unchanged \
                 (find equals replace, or the replacement is identical) — 0 bytes would change; \
                 nothing was written."
            ),
            Self::InvalidInput(msg) => write!(f, "E_DECLARED_ARGUMENTS: {msg}"),
            Self::EditRejected { message, .. } => write!(f, "E_EDIT_REJECTED: {message}"),
            Self::CompositeRejected { detail } => write!(
                f,
                "E_EDIT_REJECTED: composite check refused the patch before writing: {detail}. \
                 Nothing was written — the file as a WHOLE does not pass the language's own \
                 checker."
            ),
        }
    }
}

impl std::error::Error for NodePatchError {}

/// The validated plan for a node-scoped patch.
#[derive(Debug, Clone, Serialize)]
pub struct NodePatchPlan {
    /// The path the caller addressed (may be a numeric path or an @anchor).
    pub node_path: String,
    /// Number of `find` occurrences replaced inside the node.
    pub occurrences: usize,
    /// Exact text of the node region that the patch applies to (span contract:
    /// trailing blank lines excluded).
    #[serde(skip)]
    pub node_text: String,
    /// Patched node text — what goes through the normal `edit_node` write path.
    #[serde(skip)]
    pub patched_text: String,
    /// Byte range of the node region in the original source.
    pub region_start: usize,
    pub region_end: usize,
}

/// Result of a preview or an applied patch (single shared path for CLI + MCP).
#[derive(Debug, Clone)]
pub struct NodePatchExecution {
    pub node_path: String,
    pub new_node_path: String,
    pub node_content_hash: String,
    pub transaction_id: Option<String>,
    pub verified: bool,
    pub bytes_changed: usize,
    pub changed_added: usize,
    pub changed_removed: usize,
    pub occurrences: usize,
    pub preview: bool,
    pub written: bool,
    pub validation: String,
    pub before_source: String,
    pub after_source: String,
    pub preexisting_duplicates: Vec<String>,
}

fn line_starts(source: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (i, b) in source.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    starts
}

/// 1-based char column -> byte offset on the given 0-based line. Clamps to
/// the line's content end so a degenerate end position can never slice past
/// the line or split a UTF-8 character.
fn byte_at_line_col(source: &str, starts: &[usize], line_idx: usize, col: usize) -> Option<usize> {
    let line_start = *starts.get(line_idx)?;
    let line_end = starts.get(line_idx + 1).copied().unwrap_or(source.len());
    let slice = &source[line_start..line_end];
    let without_nl = slice.strip_suffix('\n').unwrap_or(slice);
    let without_cr = without_nl.strip_suffix('\r').unwrap_or(without_nl);
    let want = col.saturating_sub(1);
    let mut byte = line_start;
    for ch in without_cr.chars().take(want) {
        byte += ch.len_utf8();
    }
    Some(byte)
}

/// Whole-line fallback for parsers without column information (text/XML/QML):
/// mirrors `edit_node`'s line-based replacement branch, so the region is the
/// content of lines start_line..=end_line.
fn line_range(source: &str, starts: &[usize], node: &TreeNode) -> (usize, usize) {
    let first_idx = node.start_line.saturating_sub(1);
    let start = starts.get(first_idx).copied().unwrap_or(0);
    let last_idx = node.end_line.saturating_sub(1);
    let mut end = starts.get(last_idx + 1).copied().unwrap_or(source.len());
    if end > start {
        let bytes = source.as_bytes();
        if bytes[end - 1] == b'\n' {
            end -= 1;
            if end > start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
        }
    }
    (start, end.max(start))
}

/// The node's text region per docs/SPAN_CONTRACT.md: the exact source span
/// `edit_node` would replace, with trailing blank lines treated as boundary
/// (excluded from the node text and from the scoped patch region).
fn node_region(source: &str, node: &TreeNode) -> (usize, usize, String) {
    // The root is the FILE (same special case as edit_node_at_path): patching
    // the root scopes to the whole document.
    if node.node_type == "source_file" && node.path.is_empty() {
        return (0, source.len(), source.to_string());
    }
    let starts = line_starts(source);
    let span = if node.start_col > 0 && node.end_col > 0 {
        let start = byte_at_line_col(
            source,
            &starts,
            node.start_line.saturating_sub(1),
            node.start_col,
        )
        .unwrap_or(0);
        let end = byte_at_line_col(
            source,
            &starts,
            node.end_line.saturating_sub(1),
            node.end_col,
        )
        .unwrap_or(source.len());
        if start <= end && end <= source.len() {
            (start, end)
        } else {
            line_range(source, &starts, node)
        }
    } else {
        line_range(source, &starts, node)
    };
    let raw = &source[span.0..span.1];
    let text = super::trim_trailing_blank_lines(raw);
    (span.0, span.0 + text.len(), text)
}

/// Compute the patch plan from the source and a resolved node. Pure function:
/// no I/O and no writes — unit-testable and the single place where the
/// scoping/count rules live.
pub fn compute_node_patch(
    source: &str,
    node: &TreeNode,
    addressed_path: &str,
    find: &str,
    replace: &str,
    expected_matches: usize,
) -> Result<NodePatchPlan, NodePatchError> {
    if find.is_empty() {
        return Err(NodePatchError::InvalidInput(
            "`find` must not be empty — an empty pattern matches everywhere".to_string(),
        ));
    }
    if expected_matches == 0 {
        return Err(NodePatchError::InvalidInput(
            "`expected_matches` must be at least 1 — a patch replaces at least one occurrence"
                .to_string(),
        ));
    }
    let (region_start, region_end, node_text) = node_region(source, node);
    let inside = node_text.matches(find).count();
    let outside = source
        .match_indices(find)
        .filter(|(pos, _)| {
            let m_end = pos.saturating_add(find.len());
            !(*pos >= region_start && m_end <= region_end)
        })
        .count();
    if outside > 0 {
        return Err(NodePatchError::OutsideNode {
            node_path: addressed_path.to_string(),
            inside_occurrences: inside,
            outside_occurrences: outside,
        });
    }
    if inside != expected_matches {
        return Err(NodePatchError::MatchCountMismatch {
            node_path: addressed_path.to_string(),
            expected: expected_matches,
            actual: inside,
        });
    }
    let patched_text = node_text.replace(find, replace);
    if patched_text == node_text {
        return Err(NodePatchError::Identical {
            node_path: addressed_path.to_string(),
        });
    }
    Ok(NodePatchPlan {
        node_path: addressed_path.to_string(),
        occurrences: inside,
        node_text,
        patched_text,
        region_start,
        region_end,
    })
}

/// Resolve `node_path` in the writer's current tree and compute the plan.
pub fn plan_node_patch(
    writer: &GnawTreeWriter,
    node_path: &str,
    find: &str,
    replace: &str,
    expected_matches: usize,
) -> Result<NodePatchPlan, NodePatchError> {
    let node = writer
        .resolve_path(node_path)
        .ok_or_else(|| NodePatchError::NodeNotFound {
            node_path: node_path.to_string(),
        })?;
    compute_node_patch(
        writer.get_source(),
        node,
        node_path,
        find,
        replace,
        expected_matches,
    )
}

/// Execute a preview or an apply through the shared core. Refusals happen
/// before any write; success returns the receipt family shared with
/// `edit_node` (node path, hash, changed lines, transaction id, verification).
#[allow(clippy::too_many_arguments)]
pub fn execute_node_patch(
    writer: &mut GnawTreeWriter,
    node_path: &str,
    find: &str,
    replace: &str,
    expected_matches: usize,
    preview: bool,
    expect_name: Option<&str>,
    expect_kind: Option<&str>,
    expect_hash: Option<&str>,
) -> Result<NodePatchExecution, NodePatchError> {
    if expect_name.is_some() || expect_kind.is_some() || expect_hash.is_some() {
        writer
            .expect_node_with_hash(node_path, expect_name, expect_kind, expect_hash)
            .map_err(|e| match e {
                crate::core::ExpectNodeError::PathStale(msg) => NodePatchError::PathStale(msg),
                crate::core::ExpectNodeError::HashStale {
                    node_path,
                    expected,
                    actual,
                } => NodePatchError::HashStale {
                    node_path,
                    expected,
                    actual,
                },
            })?;
    }
    let plan = plan_node_patch(writer, node_path, find, replace, expected_matches)?;
    let before_source = writer.get_source().to_string();
    let edit_op = EditOperation::Edit {
        node_path: node_path.to_string(),
        content: plan.patched_text.clone(),
    };
    if preview {
        let after_source =
            writer
                .preview_edit(edit_op)
                .map_err(|e| NodePatchError::EditRejected {
                    message: e.to_string(),
                    verdict: writer.last_edit_verdict().cloned(),
                })?;
        let (removed, added) = crate::core::text_edit::TextReplacement::line_diff_counts(
            &before_source,
            &after_source,
        );
        return Ok(NodePatchExecution {
            node_path: node_path.to_string(),
            new_node_path: node_path.to_string(),
            node_content_hash: String::new(),
            transaction_id: None,
            verified: false,
            bytes_changed: 0,
            changed_added: added,
            changed_removed: removed,
            occurrences: plan.occurrences,
            preview: true,
            written: false,
            validation: "preview".to_string(),
            before_source,
            after_source,
            preexisting_duplicates: crate::core::preexisting_duplicate_definitions(
                writer.analyze(),
            ),
        });
    }
    // Composite gate on the proposed WHOLE file (JS/Python). verify_composite
    // writes the proposal and restores the previous bytes; a missing checker
    // is reported, never treated as approval.
    let proposed_source = writer
        .preview_edit(EditOperation::Edit {
            node_path: node_path.to_string(),
            content: plan.patched_text.clone(),
        })
        .map_err(|e| NodePatchError::EditRejected {
            message: e.to_string(),
            verdict: writer.last_edit_verdict().cloned(),
        })?;
    let validation = match crate::core::composite::verify_composite(
        Path::new(&writer.file_path),
        &proposed_source,
    ) {
        crate::core::composite::CompositeVerdict::Invalid(why) => {
            return Err(NodePatchError::CompositeRejected { detail: why });
        }
        crate::core::composite::CompositeVerdict::Valid => "ast+duplicate_definitions+composite",
        _ => "ast+duplicate_definitions",
    };
    writer
        .edit(edit_op, false)
        .map_err(|e| NodePatchError::EditRejected {
            message: e.to_string(),
            verdict: writer.last_edit_verdict().cloned(),
        })?;
    let receipt = writer.last_edit_receipt().cloned();
    let after_source = writer.get_source().to_string();
    let (removed, added) =
        crate::core::text_edit::TextReplacement::line_diff_counts(&before_source, &after_source);
    Ok(NodePatchExecution {
        node_path: node_path.to_string(),
        new_node_path: receipt
            .as_ref()
            .map(|r| r.new_node_path.clone())
            .unwrap_or_else(|| node_path.to_string()),
        node_content_hash: receipt
            .as_ref()
            .map(|r| r.node_content_hash.clone())
            .unwrap_or_default(),
        transaction_id: receipt.as_ref().map(|r| r.transaction_id.clone()),
        verified: receipt.as_ref().map(|r| r.verified).unwrap_or(false),
        bytes_changed: receipt.as_ref().map(|r| r.bytes_changed).unwrap_or(0),
        changed_added: added,
        changed_removed: removed,
        occurrences: plan.occurrences,
        preview: false,
        written: true,
        validation: validation.to_string(),
        before_source,
        after_source,
        preexisting_duplicates: crate::core::preexisting_duplicate_definitions(writer.analyze()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(
        path: &str,
        node_type: &str,
        content: &str,
        start_line: usize,
        start_col: usize,
        end_line: usize,
        end_col: usize,
    ) -> TreeNode {
        TreeNode {
            id: path.to_string(),
            path: path.to_string(),
            node_type: node_type.to_string(),
            content: content.to_string(),
            start_line,
            end_line,
            start_col,
            end_col,
            children: Vec::new(),
        }
    }

    const RUST_SOURCE: &str =
        "fn alpha() {\n    let value = 1;\n}\n\nfn beta() {\n    let other = 2;\n}\n";

    fn alpha_on(source: &str) -> TreeNode {
        let content = "fn alpha() {\n    let value = 1;\n}";
        let start = source.find(content).unwrap();
        assert_eq!(start, 0);
        node("0", "function_item", content, 1, 1, 3, 2)
    }

    #[test]
    fn patch_inside_the_node_replaces_all_expected_occurrences() {
        let n = alpha_on(RUST_SOURCE);
        let plan = compute_node_patch(RUST_SOURCE, &n, "0", "let value = 1;", "let value = 2;", 1)
            .expect("patch inside node must pass");
        assert_eq!(plan.occurrences, 1);
        assert_eq!(plan.patched_text, "fn alpha() {\n    let value = 2;\n}");
        assert!(!plan.patched_text.contains("other"));
    }

    #[test]
    fn occurrence_outside_the_node_is_refused_with_counts() {
        let source = "fn alpha() {\n    let x = 1;\n}\n\nfn beta() {\n    let x = 1;\n}\n";
        let content = "fn alpha() {\n    let x = 1;\n}";
        let n = node("0", "function_item", content, 1, 1, 3, 2);
        let err = compute_node_patch(source, &n, "0", "let x = 1;", "let x = 2;", 1)
            .expect_err("outside occurrence must refuse");
        assert_eq!(err.code(), "E_PATCH_OUTSIDE_NODE");
        match err {
            NodePatchError::OutsideNode {
                inside_occurrences,
                outside_occurrences,
                ..
            } => {
                assert_eq!(inside_occurrences, 1);
                assert_eq!(outside_occurrences, 1);
            }
            other => panic!("wrong error: {other:?}"),
        }
    }

    #[test]
    fn find_that_exists_only_outside_the_node_is_refused() {
        let n = alpha_on(RUST_SOURCE);
        let err = compute_node_patch(RUST_SOURCE, &n, "0", "let other = 2;", "let other = 3;", 1)
            .expect_err("outside-only find must refuse");
        assert_eq!(err.code(), "E_PATCH_OUTSIDE_NODE");
        match err {
            NodePatchError::OutsideNode {
                inside_occurrences,
                outside_occurrences,
                ..
            } => {
                assert_eq!(inside_occurrences, 0);
                assert_eq!(outside_occurrences, 1);
            }
            other => panic!("wrong error: {other:?}"),
        }
    }

    #[test]
    fn count_mismatch_is_refused_with_expected_and_actual() {
        let source = "fn alpha() {\n    let x = 1;\n    let x = 1;\n}\n";
        let content = "fn alpha() {\n    let x = 1;\n    let x = 1;\n}";
        let n = node("0", "function_item", content, 1, 1, 4, 2);
        let err = compute_node_patch(source, &n, "0", "let x = 1;", "let x = 2;", 1)
            .expect_err("two matches against expected 1 must refuse");
        assert_eq!(err.code(), "E_TEXT_MATCH_COUNT");
        match err {
            NodePatchError::MatchCountMismatch {
                expected, actual, ..
            } => {
                assert_eq!(expected, 1);
                assert_eq!(actual, 2);
            }
            other => panic!("wrong error: {other:?}"),
        }
        // Explicit expected_matches=2 accepts both occurrences.
        let plan = compute_node_patch(source, &n, "0", "let x = 1;", "let x = 2;", 2)
            .expect("two matches against expected 2 must pass");
        assert_eq!(plan.occurrences, 2);
        assert_eq!(
            plan.patched_text,
            "fn alpha() {\n    let x = 2;\n    let x = 2;\n}"
        );
    }

    #[test]
    fn absent_find_is_a_count_mismatch() {
        let n = alpha_on(RUST_SOURCE);
        let err = compute_node_patch(RUST_SOURCE, &n, "0", "no-such-text", "x", 1)
            .expect_err("absent find must refuse");
        assert_eq!(err.code(), "E_TEXT_MATCH_COUNT");
        match err {
            NodePatchError::MatchCountMismatch { actual, .. } => assert_eq!(actual, 0),
            other => panic!("wrong error: {other:?}"),
        }
    }

    #[test]
    fn identical_patch_is_refused() {
        let n = alpha_on(RUST_SOURCE);
        let err = compute_node_patch(RUST_SOURCE, &n, "0", "let value = 1;", "let value = 1;", 1)
            .expect_err("identical patch must refuse");
        assert_eq!(err.code(), "E_TEXT_IDENTICAL_REPLACEMENT");
    }

    #[test]
    fn invalid_inputs_are_refused() {
        let n = alpha_on(RUST_SOURCE);
        assert_eq!(
            compute_node_patch(RUST_SOURCE, &n, "0", "", "x", 1)
                .unwrap_err()
                .code(),
            "E_DECLARED_ARGUMENTS"
        );
        assert_eq!(
            compute_node_patch(RUST_SOURCE, &n, "0", "let value = 1;", "x", 0)
                .unwrap_err()
                .code(),
            "E_DECLARED_ARGUMENTS"
        );
    }

    #[test]
    fn attached_doc_block_is_outside_the_addressed_node() {
        // Span contract: the node's text is its content; the '///' doc block
        // is a sibling/boundary region, so a patch matching only there must
        // refuse rather than silently rewriting text outside the node.
        let source = "/// Doc line.\nfn alpha() {}\n";
        let content = "fn alpha() {}";
        let n = node("1", "function_item", content, 2, 1, 2, 14);
        let err = compute_node_patch(source, &n, "1", "Doc line.", "Other line.", 1)
            .expect_err("find in doc block must refuse");
        assert_eq!(err.code(), "E_PATCH_OUTSIDE_NODE");
        match err {
            NodePatchError::OutsideNode {
                inside_occurrences,
                outside_occurrences,
                ..
            } => {
                assert_eq!(inside_occurrences, 0);
                assert_eq!(outside_occurrences, 1);
            }
            other => panic!("wrong error: {other:?}"),
        }
    }

    #[test]
    fn trailing_blank_lines_are_boundary_not_content() {
        let source = "## Alpha\n\nAlpha body.\n\n\n## Beta\nBeta body.\n";
        let raw = &source[0..24];
        assert_eq!(raw, "## Alpha\n\nAlpha body.\n\n\n");
        // tree-sitter end position: row 5 (line 6), column 0 -> char col 1.
        let n = node("0", "section", raw, 1, 1, 6, 1);
        let plan = compute_node_patch(source, &n, "0", "Alpha body.", "Alpha body rewritten.", 1)
            .expect("body patch must pass");
        assert_eq!(plan.patched_text, "## Alpha\n\nAlpha body rewritten.\n");
        assert_eq!(plan.node_text, "## Alpha\n\nAlpha body.\n");
        // Text outside the section's own text (next section) is refused.
        let err = compute_node_patch(source, &n, "0", "Beta body.", "X", 1)
            .expect_err("next section must be outside");
        assert_eq!(err.code(), "E_PATCH_OUTSIDE_NODE");
    }

    #[test]
    fn root_node_patches_the_whole_file() {
        let source = "alpha\nbeta\n";
        let root = node("", "source_file", source, 1, 1, 1, 1);
        let plan = compute_node_patch(source, &root, "", "beta", "gamma", 1).expect("root patch");
        assert_eq!(plan.patched_text, "alpha\ngamma\n");
        assert_eq!(plan.region_start, 0);
        assert_eq!(plan.region_end, source.len());
    }
}
