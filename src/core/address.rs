//! Address resolution: from an OBSERVATION to an exact structural node.
//!
//! WHY THIS MODULE EXISTS (owner directive 2026-11-27, point 2)
//! -------------------------------------------------------------
//! An agent does not start with a node path. It starts with something it READ or
//! SEARCHED: "the if-block around line 885", "the match that grep found at line
//! 1204", "the function this semantic hit points at". Turning that into a node
//! path is the step where sessions lose their footing — the cheap workarounds are
//! to read a large chunk of the file or to guess a path and edit whatever it
//! resolves to.
//!
//! The pieces already existed but were not reachable or not faithful:
//!   * `TreeNode::find_node_at_line` — line containment (used by diff-to-batch);
//!   * `diff_parser::resolve_line_to_node` — private, and it deliberately walks UP
//!     to an "editable ancestor", which throws away exactly the precision this
//!     module needs;
//!   * spans on every node (`start_line`/`end_line`/`start_col`/`end_col`).
//!
//! So this is a NEW COMPOSITION OF EXISTING DATA, not a new representation. It
//! answers three questions with one resolver:
//!
//!   1. `at_line(n)`       — the DEEPEST node covering line n (not an ancestor);
//!   2. `at_position(l,c)` — the deepest node containing a character position;
//!   3. `named(kind,name)` — declaration lookup by type+name.
//!
//! Every answer carries ALTERNATIVES (`container` chain) so the caller can choose
//! granularity without a second call: "the expression at line 885" and "the
//! function containing line 885" are both useful and neither is guessable if the
//! resolver only returns one.

use crate::parser::TreeNode;

/// One step in the ancestry of a resolved node — narrowest first.
#[derive(Debug, Clone)]
pub struct NodeRef {
    pub path: String,
    pub node_type: String,
    pub name: Option<String>,
    pub start_line: usize,
    pub end_line: usize,
}

impl NodeRef {
    fn of(n: &TreeNode) -> Self {
        Self {
            path: n.path.clone(),
            node_type: n.node_type.clone(),
            name: n.get_name(),
            start_line: n.start_line,
            end_line: n.end_line,
        }
    }
}

/// A resolved address: the node itself plus its ancestry, narrowest first.
///
/// `containers` deliberately INCLUDES the resolved node, so a caller that only
/// wants "the outermost declaration" takes the last element and one that wants the
/// exact hit takes the first — no second round trip, no guessing which level a
/// path belongs to.
#[derive(Debug, Clone)]
pub struct ResolvedAddress {
    pub node: NodeRef,
    pub containers: Vec<NodeRef>,
    /// Which query produced this answer, echoed so a caller can verify it asked
    /// what it thinks it asked (line, position, name).
    pub via: &'static str,
}

/// Node types that are never a useful EDIT target even when they are the deepest
/// match: a leaf token or a bare comment. Kept as a deny-list of shapes rather
/// than an allow-list, because grammars name declarations differently per language
/// and an allow-list would silently return nothing for a language nobody listed.
fn is_leafish(t: &str) -> bool {
    let t = t.to_ascii_lowercase();
    t.contains("identifier")
        || t.contains("keyword")
        || t.contains("operator")
        || t.contains("literal")
        || t.contains("string_content")
        || t.contains("comment")
        || matches!(
            t.as_str(),
            "(" | ")" | "{" | "}" | "[" | "]" | "," | ";" | ":" | "."
        )
}

/// The deepest node that CONTAINS (line, col) — used for position-based queries.
fn deepest_at(
    n: &TreeNode,
    line: usize,
    col: Option<usize>,
    chain: &mut Vec<NodeRef>,
) -> Option<Vec<NodeRef>> {
    let covers_line = line >= n.start_line && line <= n.end_line;
    if !covers_line {
        return None;
    }
    // Column check only when the node STARTS and ENDS on the queried line: a
    // multi-line node's columns describe its first and last line, not the middle.
    if let Some(c) = col {
        if n.start_line == n.end_line && (c < n.start_col || c > n.end_col) {
            return None;
        }
    }
    chain.push(NodeRef::of(n));
    for child in &n.children {
        if let Some(found) = deepest_at(child, line, col, chain) {
            return Some(found);
        }
    }
    Some(chain.clone())
}

/// Declarations an agent most likely wants when asking for a LINE.
///
/// `find_node_at_line` returns whatever is deepest, which for a line of code is
/// often an `integer_literal`. That is correct containment and useless as an edit
/// target, so the resolver also reports the nearest enclosing DECLARATION.
///
/// PROSE COUNTS (measured 2026-11-27 on `docs/fardplan.md`): a Markdown `section`
/// is a declaration in every sense an agent cares about — it has a name (its
/// heading), a span, and it is the unit that gets moved or rewritten. Before this
/// a `locate {line}` inside a section answered `atx_h2_marker` (the `##` token
/// itself) and could not name the section at all, so prose had no equivalent of
/// "the function containing line N".
///
/// `heading` is deliberately NOT listed: the section CONTAINS its heading, so
/// naming the heading would return the smaller node and lose the body.
fn is_declaration_like(t: &str) -> bool {
    let t = t.to_ascii_lowercase();
    t.contains("function")
        || t.contains("method")
        || t.contains("class")
        || t.contains("struct")
        || t.contains("enum")
        || t.contains("trait")
        || t.contains("interface")
        || t.contains("impl")
        || t.contains("mod")
        || t.contains("block")
        || t.contains("body")
        || t.contains("statement")
        || t == "section"
}

/// Closest declared names to a missed lookup, for the ERROR MESSAGE.
///
/// WHY (P3 of the markdown adoption report, 2026-12-02): skeleton renders a
/// name as `0 [section] [Unreleased]` where the brackets are DISPLAY
/// formatting AND the heading's actual text - an agent that copies
/// "Unreleased" without them got a bare "no declaration named" and read it
/// as "name lookup does not work on prose", then fell back to text tools.
/// Suggesting the nearest real names turns the dead end into the next step.
/// Ordered: prefix matches first, then substring matches, then (stable) by
/// position; capped so the error stays one readable line.
pub fn suggest_names(root: &TreeNode, query: &str, cap: usize) -> Vec<(String, usize)> {
    let q = query.to_lowercase();
    let mut hits: Vec<(String, usize)> = Vec::new();
    fn walk(n: &TreeNode, q: &str, hits: &mut Vec<(String, usize)>, seen: &mut Vec<String>) {
        if let Some(name) = n.get_name() {
            let lower = name.to_lowercase();
            if lower.contains(q) && !seen.contains(&name) {
                seen.push(name.clone());
                hits.push((name, n.start_line));
            }
        }
        for c in &n.children {
            walk(c, q, hits, seen);
        }
    }
    let mut seen = Vec::new();
    walk(root, &q, &mut hits, &mut seen);
    hits.sort_by_key(|(name, line)| {
        let starts = name.to_lowercase().starts_with(&q);
        (!starts, name.chars().count(), *line)
    });
    hits.truncate(cap);
    hits
}

/// Resolve a 1-based line to the deepest node, with its ancestry.
///
/// Returns `None` for a line outside the file — never the root as a silent
/// fallback, because "resolved to the file" reads like a successful answer.
pub fn at_line(root: &TreeNode, line: usize) -> Option<ResolvedAddress> {
    let mut chain = Vec::new();
    let mut chain = deepest_at(root, line, None, &mut chain)?;
    // The chain is root-first; callers want narrowest-first.
    chain.reverse();
    let node = chain.first()?.clone();
    Some(ResolvedAddress {
        node,
        containers: chain,
        via: "line",
    })
}

/// Resolve a 1-based (line, col) to the deepest node containing that position.
pub fn at_position(root: &TreeNode, line: usize, col: usize) -> Option<ResolvedAddress> {
    let mut chain = Vec::new();
    let mut chain = deepest_at(root, line, Some(col), &mut chain)?;
    chain.reverse();
    // Prefer a non-leaf at the position (a leaf token is rarely the intent); fall
    // back to the leaf so the caller still learns what is there.
    let chosen = chain
        .iter()
        .find(|r| !is_leafish(&r.node_type))
        .cloned()
        .or_else(|| chain.first().cloned())?;
    Some(ResolvedAddress {
        node: chosen,
        containers: chain,
        via: "position",
    })
}

/// Resolve a declaration by node type and name (e.g. `function_item`, `main`).
///
/// Type matching is a CONTAINS on the lowercased type so `function` finds both
/// `function_item` (Rust) and `function_definition` (Python/C) — the caller should
/// not have to know which language it is in to ask "where is `main`".
pub fn named(root: &TreeNode, kind: &str, name: &str) -> Option<ResolvedAddress> {
    fn walk<'a>(
        n: &'a TreeNode,
        kind: &str,
        name: &str,
        chain: &mut Vec<&'a TreeNode>,
        best: &mut Option<Vec<&'a TreeNode>>,
    ) {
        chain.push(n);
        let kind_matches = kind.is_empty() || n.node_type.to_ascii_lowercase().contains(kind);
        let name_matches = n.get_name().as_deref() == Some(name);
        if kind_matches && name_matches && !n.path.is_empty() {
            // A DECLARATION always wins over a leaf/reference.
            //
            // Two traps measured 2026-11-27:
            //   1. depth-first first-hit returned an [identifier] call site instead
            //      of the function -- so `locate {name: "handle_daemons"}` pointed
            //      into another function's body;
            //   2. `get_name()` on a CONTAINER returns its first child's name, so a
            //      `block` holding a call to `beta` also "is named" beta.
            // So a declaration must be a declaration TYPE and must not be leafish;
            // a container that merely inherits a name is not a declaration.
            let is_decl = is_named_item(&n.node_type);
            let take = match best {
                None => true,
                Some(prev) => {
                    let prev_is_decl = prev
                        .last()
                        .map(|p| is_named_item(&p.node_type))
                        .unwrap_or(false);
                    is_decl && !prev_is_decl
                }
            };
            if take {
                *best = Some(chain.clone());
            }
        }
        for c in &n.children {
            walk(c, kind, name, chain, best);
        }
        chain.pop();
    }

    let mut best: Option<Vec<&TreeNode>> = None;
    walk(
        root,
        &kind.to_ascii_lowercase(),
        name,
        &mut Vec::new(),
        &mut best,
    );
    let chain = best?;
    let containers: Vec<NodeRef> = chain.iter().rev().map(|n| NodeRef::of(n)).collect();
    let node = containers.first()?.clone();
    Some(ResolvedAddress {
        node,
        containers,
        via: "name",
    })
}
/// Is this node type an ITEM that owns its name (as opposed to a container that
/// merely inherits the name of its first child)?
///
/// Measured 2026-11-27: `get_name()` on a `block` returns its first child's name,
/// so a name lookup for `beta` matched the block CONTAINING a call to `beta` before
/// it matched `fn beta`. Requiring an item type is what makes "where is X declared?"
/// answerable -- `block`, `statement` and `body` are containers, never answers.
fn is_named_item(t: &str) -> bool {
    let t = t.to_ascii_lowercase();
    if is_leafish(&t) || t.contains("block") || t.contains("statement") || t.contains("body") {
        return false;
    }
    t.contains("function")
        || t.contains("method")
        || t.contains("class")
        || t.contains("struct")
        || t.contains("enum")
        || t.contains("trait")
        || t.contains("interface")
        || t.contains("impl")
        || t.contains("mod")
        || t.contains("const")
        || t.contains("static")
        || t.contains("type")
        // Prose: a Markdown section is named by its own heading, so
        // `locate {name: "Etapp 15"}` resolves to the section rather than
        // failing with "no declaration named" (measured 2026-11-27). `heading`
        // stays out on purpose — see `is_declaration_like`.
        || t == "section"
}

/// The nearest enclosing DECLARATION of a resolved node — the "edit this function"
/// answer when the caller pointed at a line inside it.
///
/// A declaration is identified by having a NAME, not only by its type. Measured
/// 2026-11-27: a line inside a function resolved to its `block` (type match, but
/// no name), so an answer keyed on type alone could not say WHICH function the
/// caller was in. Preferring the nearest NAMED declaration makes the answer
/// usable without a second lookup.
pub fn enclosing_declaration(addr: &ResolvedAddress) -> Option<&NodeRef> {
    addr.containers
        .iter()
        .find(|r| r.name.is_some() && is_declaration_like(&r.node_type))
        .or_else(|| {
            addr.containers
                .iter()
                .find(|r| is_declaration_like(&r.node_type))
        })
}

/// Attached trivia — doc comments and attributes are SIBLINGS of the item they
/// describe, not children of it.
///
/// This is the shared root cause behind several separate reports (Torsk-agenten:
/// attributes left outside the node; Motor2: spans missing): tree-sitter attaches
/// `///`, `//!`, `#[...]` as siblings at the same level as the item, so an item's
/// span EXCLUDES its documentation and attributes. An agent that resolves a line
/// inside a doc block therefore lands on a COMMENT, and asks "which function is
/// this?" — the answer is "the next sibling that is a declaration".
fn is_attached_trivia(t: &str) -> bool {
    let t = t.to_ascii_lowercase();
    // `attribute_item` is the Rust grammar's name for a whole `#[...]` line;
    // `attribute` is its INNER node. Both must count, or a line inside `#[derive]`
    // resolves to the attribute and never reaches the item it annotates.
    t.contains("comment") || t.contains("attribute")
}

/// The declaration a resolved node belongs to, INCLUDING the case where the node
/// is attached trivia (a doc comment or attribute) of the NEXT sibling declaration.
///
/// Returns the declaration's own NodeRef; `None` when nothing qualifies.
pub fn declaration_for(root: &TreeNode, addr: &ResolvedAddress) -> Option<NodeRef> {
    // Normal case: the node sits INSIDE a declaration.
    if let Some(d) = enclosing_declaration(addr) {
        if d.name.is_some() {
            return Some(d.clone());
        }
    }

    // Trivia case: the resolved node is a comment/attribute, OR any leaf INSIDE
    // one. A line beginning with `#[derive(...)]` resolves to the literal `#`
    // token first (measured: path `0.0`, type `#`), so the walk must recognise
    // that it is inside trivia and climb out to the block before looking at
    // siblings.
    let inside_trivia = addr
        .containers
        .iter()
        .any(|c| is_attached_trivia(&c.node_type));
    if is_attached_trivia(&addr.node.node_type) || inside_trivia {
        // Find the OUTERMOST trivia node in the ancestry: the chain is
        // narrowest-first, so the last trivia entry is the one whose parent is the
        // shared container.
        let mut block_index = 0usize;
        let mut found_trivia = false;
        for (i, c) in addr.containers.iter().enumerate() {
            if is_attached_trivia(&c.node_type) {
                block_index = i;
                found_trivia = true;
            }
        }
        if !found_trivia {
            return None;
        }
        let block = &addr.containers[block_index];
        // The container just outside the trivia block is the shared parent.
        let parent = addr.containers.get(block_index + 1)?;

        // Re-resolve the parent as a real node so its children are available.
        let parent_node = find_by_path(root, &parent.path)?;
        let mut past_current = false;
        for child in &parent_node.children {
            if child.path == block.path {
                past_current = true;
                continue;
            }
            // Still inside the same trivia run (the block spans several siblings
            // when each `///` line is its own node).
            if past_current && is_attached_trivia(&child.node_type) {
                continue;
            }
            if past_current {
                return if is_declaration_like(&child.node_type) || child.get_name().is_some() {
                    Some(NodeRef::of(child))
                } else {
                    None
                };
            }
        }
        return None;
    }
    None
}

fn find_by_path<'a>(n: &'a TreeNode, path: &str) -> Option<&'a TreeNode> {
    if n.path == path {
        return Some(n);
    }
    n.children.iter().find_map(|c| find_by_path(c, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(src: &str, ext: &str) -> TreeNode {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(format!("t.{ext}"));
        std::fs::write(&path, src).expect("write");
        let parser = crate::parser::get_parser(&path).expect("parser");
        parser.parse(src).expect("parse")
    }

    const RS: &str =
        "//! doc\n\npub fn alpha() -> u8 {\n    1\n}\n\npub fn beta() -> u8 {\n    2\n}\n";

    #[test]
    fn a_line_resolves_to_the_deepest_node_and_names_its_declaration() {
        let t = tree(RS, "rs");
        // Line 4 is `    1` inside alpha.
        let addr = at_line(&t, 4).expect("line 4 must resolve");
        assert!(!addr.node.path.is_empty(), "never the root as a fallback");
        let decl = enclosing_declaration(&addr).expect("a declaration must enclose line 4");
        assert_eq!(
            decl.name.as_deref(),
            Some("alpha"),
            "line 4 sits inside alpha, got {decl:?}"
        );
    }

    #[test]
    fn a_line_outside_the_file_does_not_fall_back_to_the_root() {
        let t = tree(RS, "rs");
        assert!(
            at_line(&t, 9999).is_none(),
            "a line past EOF must be None, not a silent root"
        );
    }

    #[test]
    fn a_declaration_is_found_by_name_without_knowing_the_exact_type() {
        let t = tree(RS, "rs");
        // "function" is a PREFIX of function_item — the caller should not need the
        // grammar's exact spelling.
        let addr = named(&t, "function", "beta").expect("beta must resolve by name");
        assert_eq!(addr.node.name.as_deref(), Some("beta"));
        assert_eq!(addr.via, "name");
    }

    /// A name lookup must return the DECLARATION, not a reference to it.
    ///
    /// Measured 2026-11-27: `locate {name: "handle_daemons"}` without a `kind`
    /// returned `[identifier]` at a call site inside another function, because the
    /// search was depth-first first-hit and a call can precede the definition. Every
    /// caller asking "where is X?" got a use, not the thing they wanted to edit.
    #[test]
    fn a_name_lookup_prefers_the_declaration_over_a_reference() {
        let src = "pub fn alpha() -> u8 { beta() }\n\npub fn beta() -> u8 { 1 }\n";
        let t = tree(src, "rs");
        // `beta` is CALLED inside alpha and DECLARED at top level.
        let addr = named(&t, "", "beta").expect("beta must resolve");
        assert_eq!(
            addr.node.node_type, "function_item",
            "the declaration must win over the call site, got {:?}",
            addr.node
        );
        assert_eq!(addr.node.name.as_deref(), Some("beta"));
    }

    #[test]
    fn an_unknown_name_is_none_rather_than_a_near_miss() {
        let t = tree(RS, "rs");
        assert!(
            named(&t, "function", "gamma").is_none(),
            "an absent name must not resolve to something else"
        );
    }

    #[test]
    fn positions_resolve_for_a_multibyte_file_without_panicking() {
        // å/ä/ö are multi-byte: a byte-based column computation would slice mid
        // character. The resolver must simply not panic and must land on a node.
        let src = "//! dokumentation med åäö\n\npub fn gamma() -> u8 {\n    3\n}\n";
        let t = tree(src, "rs");
        let addr = at_position(&t, 3, 1).expect("line 3 col 1 must resolve");
        assert!(!addr.node.path.is_empty());
    }

    /// Trailing trivia with no following declaration must resolve to nothing —
    /// never to an unrelated item.
    #[test]
    fn trailing_trivia_does_not_resolve_to_a_wrong_declaration() {
        let src = "pub fn alpha() -> u8 { 1 }\n\n// a trailing note with no owner\n";
        let t = tree(src, "rs");
        let addr = at_line(&t, 3).expect("line 3 must resolve");
        assert!(
            declaration_for(&t, &addr).is_none(),
            "a trailing comment has no following declaration — answering with alpha \
             would be a wrong answer that looks like a right one"
        );
    }

    /// Doc comments and attributes are SIBLINGS of the item they describe, so a
    /// line inside a doc block resolves to a COMMENT — and the caller's real
    /// question is "which declaration does this belong to?".
    ///
    /// This is the shared root cause behind the Torsk-agent's report (attributes
    /// left outside the node) and Motor2's missing spans: tree-sitter attaches
    /// `///`, `//!` and `#[...]` at the SAME level as the item, so the item's span
    /// excludes them.
    #[test]
    fn a_line_in_a_doc_block_resolves_to_the_declaration_it_documents() {
        let src = "/// Explains alpha.\n///\n/// More detail.\npub fn alpha() -> u8 { 1 }\n";
        let t = tree(src, "rs");
        let addr = at_line(&t, 2).expect("line 2 must resolve");
        assert!(
            addr.node.node_type.contains("comment"),
            "line 2 IS a comment — the resolver must say so, got {:?}",
            addr.node.node_type
        );
        let decl = declaration_for(&t, &addr).unwrap_or_else(|| {
            panic!(
                "the comment documents the NEXT declaration; returning None leaves the \
                 caller to guess. node={:?} containers={:?}",
                addr.node,
                addr.containers
                    .iter()
                    .map(|c| (&c.path, &c.node_type, &c.name))
                    .collect::<Vec<_>>()
            )
        });
        assert_eq!(decl.name.as_deref(), Some("alpha"));
        assert_eq!(decl.node_type, "function_item");
    }

    /// An attribute block belongs to the item AFTER it, not before.
    #[test]
    fn attributes_resolve_forward_to_their_item() {
        let src = "#[derive(Debug)]\n#[allow(dead_code)]\npub struct Point { pub x: u8 }\n";
        let t = tree(src, "rs");
        let addr = at_line(&t, 1).expect("line 1 must resolve");
        let decl = declaration_for(&t, &addr).unwrap_or_else(|| {
            panic!(
                "an attribute block belongs to the struct that follows it. node={:?} \
                 containers={:?}",
                addr.node,
                addr.containers
                    .iter()
                    .map(|c| (&c.path, &c.node_type, &c.name))
                    .collect::<Vec<_>>()
            )
        });
        assert_eq!(decl.name.as_deref(), Some("Point"));
    }

    /// A line INSIDE a function must not be sent forward to the next one.
    #[test]
    fn a_line_inside_a_function_stays_in_that_function() {
        let src = "pub fn alpha() -> u8 {\n    1\n}\n\npub fn beta() -> u8 {\n    2\n}\n";
        let t = tree(src, "rs");
        let addr = at_line(&t, 2).expect("line 2 must resolve");
        let decl = declaration_for(&t, &addr).expect("must resolve");
        assert_eq!(
            decl.name.as_deref(),
            Some("alpha"),
            "line 2 is inside alpha; it must not jump to beta"
        );
    }

    #[test]
    fn every_answer_carries_its_ancestry_narrowest_first() {
        let t = tree(RS, "rs");
        let addr = at_line(&t, 4).expect("resolve");
        assert!(
            addr.containers.len() >= 2,
            "an inner line must report at least node + file, got {:?}",
            addr.containers
        );
        // Narrowest first: the first entry is the node itself.
        assert_eq!(addr.containers[0].path, addr.node.path);
        // The last is the root.
        assert!(
            addr.containers
                .last()
                .map(|r| r.path.is_empty())
                .unwrap_or(false),
            "the outermost container must be the file root"
        );
    }

    /// The skeleton-vs-locate papercut (adoption report 2026-12-02): a name
    /// copied without its heading punctuation must produce a SUGGESTION in
    /// the error, not a bare "no declaration named".
    #[test]
    fn suggest_names_finds_heading_substrings_ordered() {
        let md = "# Install\n\nbody.\n\n## Installation Guide\n\nbody.\n\n## Unreleased\n\nbody.\n";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.md");
        std::fs::write(&path, md).unwrap();
        let parser = crate::parser::get_parser(&path).unwrap();
        let tree = parser.parse(md).unwrap();

        let hits = suggest_names(&tree, "Unreleased", 3);
        assert_eq!(
            hits.first().map(|(n, _)| n.as_str()),
            Some("Unreleased"),
            "the exact name is the top suggestion"
        );

        let hits = suggest_names(&tree, "install", 3);
        assert!(
            hits.iter().any(|(n, _)| n == "Install"),
            "case-insensitive substring matches suggested: {hits:?}"
        );
        assert!(
            hits.iter().any(|(n, _)| n == "Installation Guide"),
            "prefix and substring hits both appear: {hits:?}"
        );

        assert!(
            suggest_names(&tree, "zzz-nothing", 3).is_empty(),
            "no false suggestions for a name nothing contains"
        );
    }
}
