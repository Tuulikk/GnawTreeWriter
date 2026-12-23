// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! P2 `semantic_insert` anchor resolution.
//!
//! A semantic anchor is only a proposal until it is resolved to a CONCRETE AST
//! node path and a concrete edit target. This module owns that mapping so the
//! CLI and MCP surfaces cannot disagree about what `inside_start`,
//! `inside_end`, `before_statement` and `after_statement` mean:
//!
//!   * `inside_start` — insert at the START of the anchor's body container
//!     (the brace/block/declaration-list child), or after its heading for a
//!     document section.
//!   * `inside_end`   — insert at the END of the anchor's body container.
//!   * `before_statement` — insert immediately BEFORE the anchor node,
//!     computed as "after the previous sibling" (or prepend when it is first).
//!   * `after_statement`  — insert as a sibling immediately AFTER the anchor
//!     node (`insert_after_node`, which carries the anchor's attached block).
//!
//! Legacy names (`after`, `before`, `inside`) remain accepted and map to
//! `after_statement`, `before_statement` and `inside_end`; `replace` keeps the
//! existing semantic replace behaviour.

use crate::core::{EditOperation, GnawTreeWriter};
use crate::parser::TreeNode;
use serde::Serialize;
use std::fmt;

/// Stable refusal classes for anchor resolution.
#[derive(Debug)]
pub enum AnchorResolveError {
    /// The intent string is not one of the supported anchor kinds.
    UnsupportedIntent(String),
    /// The anchor path does not resolve to a node in the current tree.
    NodeNotFound(String),
    /// The anchor exists but cannot be used with the requested placement
    /// (e.g. it is the file root for before/after_statement).
    InvalidAnchor(String),
    /// `expect_name`/`expect_kind`/`expect_hash` disagreed with the anchor.
    Expectation(crate::core::ExpectNodeError),
    /// The core GTW edit validation rejected the concrete operation.
    EditRejected {
        message: String,
        verdict: Option<serde_json::Value>,
    },
}

impl AnchorResolveError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnsupportedIntent(_) | Self::InvalidAnchor(_) => "E_DECLARED_ARGUMENTS",
            Self::NodeNotFound(_) => "E_NODE_NOT_FOUND",
            Self::Expectation(e) => e.code(),
            Self::EditRejected { .. } => "E_EDIT_REJECTED",
        }
    }
}

impl fmt::Display for AnchorResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedIntent(intent) => write!(
                f,
                "E_DECLARED_ARGUMENTS: unsupported semantic_insert intent {intent:?} — supported: inside_start, inside_end, before_statement, after_statement (legacy aliases: after, before, inside, replace)"
            ),
            Self::NodeNotFound(path) => write!(
                f,
                "E_NODE_NOT_FOUND: anchor {path:?} did not resolve to a concrete node — re-run locate/list_nodes for a fresh path; nothing was written."
            ),
            Self::InvalidAnchor(msg) => write!(f, "E_DECLARED_ARGUMENTS: {msg}"),
            Self::Expectation(e) => write!(f, "{e}"),
            Self::EditRejected { message, .. } => write!(f, "E_EDIT_REJECTED: {message}"),
        }
    }
}

impl std::error::Error for AnchorResolveError {}

impl From<crate::core::ExpectNodeError> for AnchorResolveError {
    fn from(e: crate::core::ExpectNodeError) -> Self {
        Self::Expectation(e)
    }
}

/// Canonical anchor kinds accepted by `semantic_insert`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InsertAnchorKind {
    InsideStart,
    InsideEnd,
    BeforeStatement,
    AfterStatement,
    Replace,
}

impl InsertAnchorKind {
    pub fn parse(intent: &str) -> Option<Self> {
        match intent.trim().to_ascii_lowercase().as_str() {
            "inside_start" => Some(Self::InsideStart),
            "inside_end" | "inside" => Some(Self::InsideEnd),
            "before_statement" | "before" => Some(Self::BeforeStatement),
            "after_statement" | "after" => Some(Self::AfterStatement),
            "replace" => Some(Self::Replace),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::InsideStart => "inside_start",
            Self::InsideEnd => "inside_end",
            Self::BeforeStatement => "before_statement",
            Self::AfterStatement => "after_statement",
            Self::Replace => "replace",
        }
    }
}

/// The concrete operation an anchor resolves to (all inputs are concrete AST
/// node paths, never text anchors).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsertPlacement {
    InsertNode {
        parent_path: String,
        position: usize,
    },
    InsertAfterNode {
        anchor_path: String,
    },
    ReplaceNode {
        node_path: String,
    },
}

/// A resolved semantic anchor: concrete node path + concrete edit operation.
#[derive(Debug, Clone)]
pub struct ResolvedInsertAnchor {
    pub anchor_kind: InsertAnchorKind,
    /// Concrete resolved node path of the anchor itself.
    pub anchor_path: String,
    pub placement: InsertPlacement,
}

impl ResolvedInsertAnchor {
    /// Convert the resolved placement into the normal, validated GTW edit
    /// operation (so the caller goes through the same AST/duplicate/syntax
    /// gates and transaction trail as every other write).
    pub fn edit_operation(&self, content: &str) -> EditOperation {
        match &self.placement {
            InsertPlacement::InsertNode {
                parent_path,
                position,
            } => EditOperation::Insert {
                parent_path: parent_path.clone(),
                position: *position,
                content: content.to_string(),
            },
            InsertPlacement::InsertAfterNode { anchor_path } => EditOperation::InsertAfterNode {
                node_path: anchor_path.clone(),
                content: content.to_string(),
            },
            InsertPlacement::ReplaceNode { node_path } => EditOperation::Edit {
                node_path: node_path.clone(),
                content: content.to_string(),
            },
        }
    }

    pub fn operation_name(&self) -> &'static str {
        match self.placement {
            InsertPlacement::InsertNode { .. } => "insert_node",
            InsertPlacement::InsertAfterNode { .. } => "insert_after_node",
            InsertPlacement::ReplaceNode { .. } => "edit_node",
        }
    }
}

fn body_container(node: &TreeNode) -> Option<&TreeNode> {
    node.children.iter().find(|c| {
        matches!(
            c.node_type.as_str(),
            "block"
                | "statement_block"
                | "declaration_list"
                | "suite"
                | "class_body"
                | "compound_statement"
                | "statement_list"
                | "function_body"
        ) || (c.content.trim_start().starts_with('{') && c.content.trim_end().ends_with('}'))
    })
}

fn split_parent_index(path: &str) -> Option<(String, usize)> {
    match path.rsplit_once('.') {
        Some((parent, last)) => last.parse::<usize>().ok().map(|i| (parent.to_string(), i)),
        None => path.parse::<usize>().ok().map(|i| (String::new(), i)),
    }
}

/// Resolve an anchor path + intent into a concrete `ResolvedInsertAnchor`.
///
/// `expect_name`/`expect_kind`/`expect_hash` are checked against the RESOLVED
/// anchor node before any placement is returned — the same guards as
/// `edit_node` (E_PATH_STALE / E_NODE_HASH_STALE).
pub fn resolve_insert_anchor(
    writer: &GnawTreeWriter,
    anchor_path: &str,
    intent: &str,
    expect_name: Option<&str>,
    expect_kind: Option<&str>,
    expect_hash: Option<&str>,
) -> Result<ResolvedInsertAnchor, AnchorResolveError> {
    let kind = InsertAnchorKind::parse(intent)
        .ok_or_else(|| AnchorResolveError::UnsupportedIntent(intent.to_string()))?;
    let node = writer
        .resolve_path(anchor_path)
        .ok_or_else(|| AnchorResolveError::NodeNotFound(anchor_path.to_string()))?;
    let resolved = node.path.clone();
    if expect_name.is_some() || expect_kind.is_some() || expect_hash.is_some() {
        writer.expect_node_with_hash(anchor_path, expect_name, expect_kind, expect_hash)?;
    }

    let placement = match kind {
        InsertAnchorKind::Replace => InsertPlacement::ReplaceNode {
            node_path: resolved.clone(),
        },
        InsertAnchorKind::InsideStart => {
            if let Some(body) = body_container(node) {
                InsertPlacement::InsertNode {
                    parent_path: body.path.clone(),
                    position: 0,
                }
            } else if let Some(heading) = node
                .children
                .first()
                .filter(|c| c.node_type.to_ascii_lowercase().contains("heading"))
            {
                // Document section (Markdown): start of the section body is
                // immediately after the heading line.
                InsertPlacement::InsertAfterNode {
                    anchor_path: heading.path.clone(),
                }
            } else {
                InsertPlacement::InsertNode {
                    parent_path: resolved.clone(),
                    position: 0,
                }
            }
        }
        InsertAnchorKind::InsideEnd => {
            let parent_path = body_container(node)
                .map(|b| b.path.clone())
                .unwrap_or_else(|| resolved.clone());
            InsertPlacement::InsertNode {
                parent_path,
                position: 1,
            }
        }
        InsertAnchorKind::BeforeStatement | InsertAnchorKind::AfterStatement => {
            if resolved.is_empty() {
                return Err(AnchorResolveError::InvalidAnchor(
                    "the anchor is the file root — before_statement/after_statement need a statement or member node".to_string(),
                ));
            }
            let (parent_path, index) = split_parent_index(&resolved).ok_or_else(|| {
                AnchorResolveError::InvalidAnchor(format!(
                    "anchor path {resolved:?} is not a positional node path"
                ))
            })?;
            let parent = if parent_path.is_empty() {
                writer.resolve_path("")
            } else {
                writer.resolve_path(&parent_path)
            }
            .ok_or_else(|| AnchorResolveError::NodeNotFound(parent_path.clone()))?;
            if parent.children.get(index).map(|c| c.path.as_str()) != Some(resolved.as_str()) {
                return Err(AnchorResolveError::InvalidAnchor(format!(
                    "resolved anchor {resolved:?} does not match its parent's child index"
                )));
            }
            if kind == InsertAnchorKind::AfterStatement {
                InsertPlacement::InsertAfterNode {
                    anchor_path: resolved.clone(),
                }
            } else if index == 0 {
                InsertPlacement::InsertNode {
                    parent_path: parent_path.clone(),
                    position: 0,
                }
            } else {
                let previous = &parent.children[index - 1];
                InsertPlacement::InsertAfterNode {
                    anchor_path: previous.path.clone(),
                }
            }
        }
    };

    Ok(ResolvedInsertAnchor {
        anchor_kind: kind,
        anchor_path: resolved,
        placement,
    })
}
/// Unified receipt for a semantic insert/replace after concrete anchor
/// resolution (shared by CLI and MCP).
#[derive(Debug, Clone)]
pub struct SemanticInsertExecution {
    pub anchor_kind: String,
    pub anchor_path: String,
    pub operation: String,
    pub parent_path: Option<String>,
    pub position: Option<usize>,
    pub preview: bool,
    pub written: bool,
    pub node_path: String,
    pub new_node_path: String,
    pub node_hash: String,
    pub changed_added: usize,
    pub changed_removed: usize,
    pub validation: String,
    pub transaction_id: Option<String>,
    pub verified: bool,
    pub bytes_changed: usize,
    pub before_source: String,
    pub after_source: String,
    pub preexisting_duplicates: Vec<String>,
}

/// Execute the resolved anchor through the normal write path (AST/syntax,
/// duplicate-definition, structural contract, transaction/undo, verification).
#[allow(clippy::too_many_arguments)]
pub fn execute_insert_anchor(
    writer: &mut GnawTreeWriter,
    anchor_path: &str,
    intent: &str,
    content: &str,
    preview: bool,
    expect_name: Option<&str>,
    expect_kind: Option<&str>,
    expect_hash: Option<&str>,
) -> Result<SemanticInsertExecution, AnchorResolveError> {
    let resolved = resolve_insert_anchor(
        writer,
        anchor_path,
        intent,
        expect_name,
        expect_kind,
        expect_hash,
    )?;
    let before_source = writer.get_source().to_string();
    let op = resolved.edit_operation(content);
    let (parent_path, position) = match &resolved.placement {
        InsertPlacement::InsertNode {
            parent_path,
            position,
        } => (Some(parent_path.clone()), Some(*position)),
        InsertPlacement::InsertAfterNode { anchor_path } => (Some(anchor_path.clone()), None),
        InsertPlacement::ReplaceNode { node_path } => (Some(node_path.clone()), Some(0)),
    };
    let operation = resolved.operation_name().to_string();
    let anchor_kind = resolved.anchor_kind.as_str().to_string();

    if preview {
        let after_source = match writer.preview_edit(op) {
            Ok(s) => s,
            Err(e) => {
                return Err(AnchorResolveError::EditRejected {
                    message: e.to_string(),
                    verdict: writer.last_edit_verdict().cloned(),
                })
            }
        };
        let (changed_removed, changed_added) =
            crate::core::text_edit::TextReplacement::line_diff_counts(
                &before_source,
                &after_source,
            );
        return Ok(SemanticInsertExecution {
            anchor_kind,
            anchor_path: resolved.anchor_path.clone(),
            operation,
            parent_path,
            position,
            preview: true,
            written: false,
            node_path: resolved.anchor_path,
            new_node_path: String::new(),
            node_hash: String::new(),
            changed_added,
            changed_removed,
            validation: "preview".to_string(),
            transaction_id: None,
            verified: false,
            bytes_changed: 0,
            before_source,
            after_source,
            preexisting_duplicates: crate::core::preexisting_duplicate_definitions(
                writer.analyze(),
            ),
        });
    }

    if let Err(e) = writer.edit(op, false) {
        return Err(AnchorResolveError::EditRejected {
            message: e.to_string(),
            verdict: writer.last_edit_verdict().cloned(),
        });
    }
    let receipt = writer.last_edit_receipt().cloned();
    let after_source = writer.get_source().to_string();
    let (changed_removed, changed_added) =
        crate::core::text_edit::TextReplacement::line_diff_counts(&before_source, &after_source);
    let (new_node_path, node_hash) = match &resolved.placement {
        InsertPlacement::ReplaceNode { .. } => (
            receipt
                .as_ref()
                .map(|r| r.new_node_path.clone())
                .unwrap_or_else(|| resolved.anchor_path.clone()),
            receipt
                .as_ref()
                .map(|r| r.node_content_hash.clone())
                .unwrap_or_else(|| writer.node_hash(&resolved.anchor_path).unwrap_or_default()),
        ),
        _ => writer
            .inserted_node_after_edit(&before_source, content)
            .unwrap_or_else(|| {
                let p = receipt
                    .as_ref()
                    .map(|r| r.new_node_path.clone())
                    .unwrap_or_default();
                let h = writer.node_hash(&p).unwrap_or_default();
                (p, h)
            }),
    };
    Ok(SemanticInsertExecution {
        anchor_kind,
        anchor_path: resolved.anchor_path.clone(),
        operation,
        parent_path,
        position,
        preview: false,
        written: true,
        node_path: resolved.anchor_path,
        new_node_path,
        node_hash,
        changed_added,
        changed_removed,
        validation: "ast+duplicate_definitions".to_string(),
        transaction_id: receipt.as_ref().map(|r| r.transaction_id.clone()),
        verified: receipt.as_ref().map(|r| r.verified).unwrap_or(false),
        bytes_changed: receipt.as_ref().map(|r| r.bytes_changed).unwrap_or(0),
        before_source,
        after_source,
        preexisting_duplicates: crate::core::preexisting_duplicate_definitions(writer.analyze()),
    })
}
