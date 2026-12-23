// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! P2 `get_skeleton` structured JSON mode: focus, depth, max_nodes and a
//! content-derived `node_hash` per returned node.
//!
//! This is the same tree walk as the text skeleton, but returns DATA instead
//! of a rendered outline so agents can address results by concrete node path
//! and compare hashes without re-reading each node.

use crate::core::transaction_log::calculate_content_hash;
use crate::parser::TreeNode;
use serde::Serialize;

/// Hard default for the node cap, matching the text skeleton's 500-node cap.
pub const DEFAULT_MAX_NODES: usize = 500;

#[derive(Debug, Clone, Serialize)]
pub struct SkeletonNode {
    pub path: String,
    pub node_type: String,
    pub name: Option<String>,
    pub start_line: usize,
    pub end_line: usize,
    pub depth: usize,
    pub node_hash: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkeletonJson {
    /// Concrete node path the walk started at ("" = file root).
    pub focus_path: String,
    /// Content-derived hash of the focus node.
    pub node_hash: String,
    pub depth: usize,
    pub max_nodes: usize,
    pub named_only: bool,
    pub nodes: Vec<SkeletonNode>,
    pub count: usize,
    pub truncated: bool,
    pub collapsed: usize,
}

/// Resolve `focus` (node path, `.`/empty for root, or declaration name) to a
/// concrete node path in the tree. Unknown focus is a named error, never a
/// silent whole-file fallback.
pub fn resolve_focus_path(tree: &TreeNode, focus: Option<&str>) -> Result<String, String> {
    match focus {
        None => Ok(tree.path.clone()),
        Some(f) if f == "." || f.is_empty() => Ok(tree.path.clone()),
        Some(f) if tree.find_path(f).is_some() => Ok(f.to_string()),
        Some(f) => crate::core::address::named(tree, "", f)
            .map(|addr| addr.node.path.clone())
            .ok_or_else(|| {
                format!(
                    "focus {f:?} did not resolve to a node path or declaration name in this file — use list_nodes/get_skeleton for paths or locate for a name; refusing to fall back to the whole file"
                )
            }),
    }
}

fn is_noise(n: &TreeNode) -> bool {
    let t = n.node_type.as_str();
    t.contains("comment")
        || t == "use_declaration"
        || t == "import_statement"
        || t == "import_from_statement"
        || t == "attribute_item"
        || t.contains("empty")
}

/// Build the structured skeleton for `focus_path` (already resolved by
/// `resolve_focus_path`). `depth` is relative to the focus node; `max_nodes`
/// caps the returned node list and sets `truncated` when more printable nodes
/// exist.
pub fn build_skeleton_json(
    tree: &TreeNode,
    focus_path: &str,
    depth: usize,
    named_only: bool,
    max_nodes: usize,
) -> Result<SkeletonJson, String> {
    let focus = tree.find_path(focus_path).ok_or_else(|| {
        format!(
            "focus path {focus_path:?} is not in this tree — node paths are positional and shift after structural edits; re-run list_nodes/locate"
        )
    })?;
    let max_nodes = max_nodes.max(1);

    struct Walk<'a> {
        nodes: Vec<SkeletonNode>,
        collapsed: usize,
        truncated: bool,
        depth: usize,
        max_nodes: usize,
        named_only: bool,
        _marker: std::marker::PhantomData<&'a ()>,
    }

    fn walk(w: &mut Walk<'_>, n: &TreeNode, d: usize) {
        if w.truncated {
            return;
        }
        if w.named_only && d > 0 && is_noise(n) {
            w.collapsed += 1;
            return;
        }
        let printable = !w.named_only || d == 0 || n.get_name().is_some();
        if !printable {
            w.collapsed += 1;
        } else if d > w.depth {
            w.collapsed += 1;
            return;
        } else if w.nodes.len() >= w.max_nodes {
            w.truncated = true;
            return;
        } else {
            w.nodes.push(SkeletonNode {
                path: n.path.clone(),
                node_type: n.node_type.clone(),
                name: n.get_name(),
                start_line: n.start_line,
                end_line: n.end_line,
                depth: d,
                node_hash: calculate_content_hash(&n.content),
            });
        }
        if d >= w.depth {
            if !n.children.is_empty() {
                w.collapsed += n.children.len();
            }
            return;
        }
        for c in &n.children {
            walk(w, c, d + 1);
            if w.truncated {
                return;
            }
        }
    }

    let mut w = Walk {
        nodes: Vec::new(),
        collapsed: 0,
        truncated: false,
        depth,
        max_nodes,
        named_only,
        _marker: std::marker::PhantomData,
    };
    walk(&mut w, focus, 0);
    let count = w.nodes.len();
    Ok(SkeletonJson {
        focus_path: focus.path.clone(),
        node_hash: calculate_content_hash(&focus.content),
        depth,
        max_nodes,
        named_only,
        nodes: w.nodes,
        count,
        truncated: w.truncated,
        collapsed: w.collapsed,
    })
}
