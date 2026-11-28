//! Relation extraction between entities for knowledge graph indexing.
//!
//! Extracts call relationships, imports, type usage, and other dependencies
//! that a Memory System can store as graph edges.

use crate::core::index_entities::Entity;
use crate::parser::TreeNode;
use crate::GnawTreeWriter;
use anyhow::Result;
use serde::Serialize;

/// A relationship between two entities.
#[derive(Debug, Clone, Serialize)]
pub struct Relation {
    /// Source entity ID: `gtw:{file}:function:{name}` when the relation
    /// originates inside a named function/method (impl methods qualified
    /// `Type::name`, T6), `gtw:{file}:impl:{name}` / `gtw:{file}:file:{stem}`
    /// for the other relation kinds — and for calls without any enclosing
    /// scope (static initializers, top-level expressions) the stable
    /// synthetic `gtw:{file}:callsite:{line}`. NEVER an empty string
    /// (Motor2 report 2026-10-05 — consumers rely on this to key their UIs).
    /// Synthetic callsite ids are NOT entity rows (no FK).
    pub from: String,
    /// T6 honest target, three classes (review decision #12): ALWAYS set —
    /// a bare identifier (calls, uses, implements) or a module path
    /// (imports, `std::fmt`).
    pub to_name: String,
    /// Full `gtw:` entity ID when the target resolves uniquely against the
    /// indexed entity set (same-file match preferred); NULL when the target
    /// is external or ambiguous — those live in the `symbols` store, not as
    /// entity references. FK integrity exists only on this column.
    pub to_id: Option<String>,
    /// Relation type — one of `calls`, `imports`, `implements`, `uses`
    /// (the four the extractor actually emits)
    pub relation_type: String,
    /// Line number where the relation occurs
    pub line: usize,
    /// Source file
    pub file: String,
    /// HOW the target was written at the call site: `identifier`, `qualified`, `method`,
    /// `macro`, or empty for non-call relations. Additive (defaults to empty) so existing
    /// constructors keep working.
    ///
    /// WHY IT IS STORED (measured 2026-11-28): a bare method name (`x.unwrap()`,
    /// `v.iter()`) is not a project function, but once the form was dropped the classifier
    /// could only see a plain name and counted 22 826 of them as `unresolved_plain_name`.
    /// In a 500-edge sample, 46 % were std/library method names that can never resolve
    /// against this repository's definitions. Storing the form turns that from an
    /// unexplained gap into a named class.
    pub call_form: String,
}

/// Syntax observed at a call site, independent of relation resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallForm {
    Identifier,
    Qualified,
    Method,
    Macro,
}

/// Position of the whole call expression or macro invocation.
/// Lines and character columns are 1-based; end positions are exclusive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceAnchor {
    pub file: String,
    pub node_path: String,
    pub start_line: usize,
    pub start_col: usize,
    pub end_line: usize,
    pub end_col: usize,
}

/// One AST call site and the relation it emitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallObservation {
    /// Index in the owning `RelationIndex.relations` vector.
    pub relation_index: usize,
    pub form: CallForm,
    /// Exact callee spelling from the AST, including qualification or `!`.
    pub written_target: String,
    pub anchor: SourceAnchor,
}

/// Additive extraction view for consumers that need AST call sites.
#[derive(Debug, Clone)]
pub struct RelationExtraction {
    pub index: RelationIndex,
    /// Each entry points into `index.relations` by `relation_index`.
    pub call_observations: Vec<CallObservation>,
}

/// Result of relation extraction.
#[derive(Debug, Clone, Serialize)]
pub struct RelationIndex {
    /// File path
    pub file: String,
    /// All extracted relations
    pub relations: Vec<Relation>,
    /// Summary counts by relation type
    pub summary: std::collections::HashMap<String, usize>,
}

/// Extract relations from a file (CLI/MCP path — parses via GnawTreeWriter).
pub fn index_relations(file_path: &str) -> Result<RelationIndex> {
    index_relations_in(file_path, None)
}

/// Boundary-aware relation extraction (2026-11-04, "en bas") — see
/// `index_entities::canonical_path_within`.
pub fn index_relations_in(
    file_path: &str,
    boundary: Option<&std::path::Path>,
) -> Result<RelationIndex> {
    let canon = crate::core::index_entities::canonical_entity_path_in(file_path, boundary);
    let writer = GnawTreeWriter::new_with_boundary(file_path, boundary)?;
    let tree = writer.analyze();
    let source = writer.get_source();
    Ok(extract_relations_from_tree(tree, source, &canon))
}

/// Tree-based relation extraction for callers that already hold a parsed
/// tree (the code-index store reuses its own parse — no double parsing).
pub fn extract_relations_from_tree(
    tree: &TreeNode,
    source: &str,
    file_path: &str,
) -> RelationIndex {
    extract_relations_impl(tree, source, file_path, false).index
}

/// Extract call observations alongside relations without changing the legacy result.
pub fn extract_relations_with_observations_from_tree(
    tree: &TreeNode,
    source: &str,
    file_path: &str,
) -> RelationExtraction {
    extract_relations_impl(tree, source, file_path, true)
}

fn extract_relations_impl(
    tree: &TreeNode,
    source: &str,
    file_path: &str,
    capture_observations: bool,
) -> RelationExtraction {
    let lines: Vec<&str> = source.lines().collect();

    let mut relations = Vec::new();
    let mut call_observations = Vec::new();
    let mut summary = std::collections::HashMap::new();

    // Extract imports as relations
    extract_imports(tree, file_path, &lines, &mut relations);

    // Extract function calls
    extract_calls(
        tree,
        file_path,
        &mut relations,
        &mut call_observations,
        capture_observations,
    );

    // Extract type usage (struct, enum references)
    extract_type_usage(tree, file_path, &lines, &mut relations);

    // Extract impl relationships
    extract_impl_relations(tree, file_path, &lines, &mut relations);

    // Count by type
    for rel in &relations {
        *summary.entry(rel.relation_type.clone()).or_insert(0) += 1;
    }

    RelationExtraction {
        index: RelationIndex {
            file: file_path.to_string(),
            relations,
            summary,
        },
        call_observations,
    }
}

/// T6: fill `to_id` where the target resolves uniquely against the entity
/// set — bare-name match on `Entity.name` (impl methods keep their bare
/// `name`, so a call to `new` resolves to `Foo::new`), qualified-name
/// match on the ID tail for `Type::name` callees. Same-file candidates
/// win; everything ambiguous or external stays NULL — a symbol, not an
/// entity reference (review decision #12).
pub fn resolve_relations(relations: &mut [Relation], entities: &[Entity]) {
    // Delmål C (H4, 2026-11-10): implements resolves against kind=trait
    // ONLY — `impl:Speaker` and `trait:Speaker` share the bare name, so
    // the kind-blind candidate set made same-file implements refuse to
    // resolve (fixture F10 sat at 0 % with the right target in-file).
    let mut by_name: std::collections::HashMap<String, Vec<(String, String, String)>> =
        Default::default();
    fn collect(
        e: &Entity,
        by: &mut std::collections::HashMap<String, Vec<(String, String, String)>>,
    ) {
        by.entry(e.name.clone()).or_default().push((
            e.file.clone(),
            e.id.clone(),
            e.entity_type.clone(),
        ));
        for c in &e.children {
            collect(c, by);
        }
    }
    for e in entities {
        collect(e, &mut by_name);
    }
    for rel in relations.iter_mut() {
        let bare = rel
            .to_name
            .rsplit("::")
            .next()
            .unwrap_or(&rel.to_name)
            .to_string();
        let mut cands: Vec<(String, String, String)> =
            by_name.get(&bare).cloned().unwrap_or_default();
        if rel.to_name.contains("::") {
            if let Some(extra) = by_name.get(&rel.to_name) {
                cands.extend(extra.clone());
            }
        }
        if rel.relation_type == "implements" {
            cands.retain(|(_, _, entity_type)| entity_type == "trait");
        }
        let same_file: Vec<&(String, String, String)> =
            cands.iter().filter(|(f, _, _)| f == &rel.file).collect();
        rel.to_id = match (same_file.len(), cands.len()) {
            (1, _) => Some(same_file[0].1.clone()),
            (0, 1) => {
                // Global uniqueness IN OUR INDEX is not uniqueness in reality:
                // `len` is "unique" only because std is not indexed, so every
                // `vec.len()` / `tensor.len()` resolved to `ParseCache::len`.
                // Measured on this repo before the guard: 1 840 resolved
                // call-edges crossed a file boundary AND targeted a method —
                // top names `clone` (612), `len` (284), `is_empty` (255),
                // `get` (245), i.e. std/trait methods we can never resolve
                // without the receiver's type. A fabricated dependency is
                // worse than a missing one for planning, so a cross-file
                // METHOD target stays unresolved (visible in `symbols` and
                // in the coverage report) instead of inventing an edge.
                if is_method_entity_id(&cands[0].1) {
                    None
                } else {
                    Some(cands[0].1.clone())
                }
            }
            _ => None,
        };
    }
}

/// `gtw:{file}:function:Type::name` is a method (needs a receiver type);
/// `gtw:{file}:function:name` is a free function.
pub(crate) fn is_method_entity_id(id: &str) -> bool {
    id.rsplit(":function:")
        .next()
        .is_some_and(|tail| tail.contains("::"))
}

#[cfg(test)]
mod resolution_guard_tests {
    use super::*;
    use crate::core::index_entities::Entity;

    fn ent(id: &str, file: &str, name: &str) -> Entity {
        Entity {
            id: id.to_string(),
            entity_type: "function".to_string(),
            name: name.to_string(),
            signature: format!("fn {name}()"),
            file: file.to_string(),
            line: 1,
            visibility: "public".to_string(),
            doc_comment: None,
            tokens: 1,
            path: "0".to_string(),
            children: Vec::new(),
        }
    }

    fn rel(from: &str, file: &str, to_name: &str) -> Relation {
        Relation {
            from: from.to_string(),
            to_name: to_name.to_string(),
            to_id: None,
            relation_type: "calls".to_string(),
            line: 2,
            file: file.to_string(),
            call_form: String::new(),
        }
    }

    /// The guard this test locks: uniqueness inside our index says nothing
    /// about a METHOD name, because std is not indexed (`len`, `clone`,
    /// `is_empty`, `get` are "unique" there). Cross-file method targets must
    /// stay unresolved; free functions and same-file methods still resolve.
    #[test]
    fn cross_file_method_targets_are_not_resolved() {
        let entities = vec![
            ent("gtw:src/a.rs:function:TypeA::helper", "src/a.rs", "helper"),
            ent("gtw:src/b.rs:function:free_fn", "src/b.rs", "free_fn"),
        ];

        let mut rels = vec![
            // cross-file, method target -> NULL (the fabricated-edge class)
            rel("gtw:src/c.rs:function:caller", "src/c.rs", "helper"),
            // cross-file, free function -> still resolved
            rel("gtw:src/c.rs:function:caller", "src/c.rs", "free_fn"),
            // same-file method -> still resolved
            rel("gtw:src/a.rs:function:other", "src/a.rs", "helper"),
        ];

        resolve_relations(&mut rels, &entities);

        assert_eq!(rels[0].to_id, None, "cross-file method must not resolve");
        assert_eq!(
            rels[1].to_id.as_deref(),
            Some("gtw:src/b.rs:function:free_fn"),
            "a free function still resolves across files"
        );
        assert_eq!(
            rels[2].to_id.as_deref(),
            Some("gtw:src/a.rs:function:TypeA::helper"),
            "a same-file method still resolves (receiver is local)"
        );
    }

    #[test]
    fn method_id_detection() {
        assert!(is_method_entity_id("gtw:src/a.rs:function:TypeA::helper"));
        assert!(!is_method_entity_id("gtw:src/a.rs:function:helper"));
        assert!(!is_method_entity_id("gtw:src/a.rs:struct:TypeA"));
    }
}

// ── Extraction helpers ──────────────────────────────────────

fn get_line(lines: &[&str], line_num: usize) -> String {
    let idx = line_num.saturating_sub(1);
    if idx < lines.len() {
        lines[idx].trim().to_string()
    } else {
        String::new()
    }
}

fn extract_imports(
    tree: &TreeNode,
    file_path: &str,
    lines: &[&str],
    relations: &mut Vec<Relation>,
) {
    for child in &tree.children {
        if child.node_type == "use_declaration"
            || child.node_type == "import_statement"
            || child.node_type == "import_from_statement"
        {
            let import_line = get_line(lines, child.start_line);
            let source_id = format!(
                "gtw:{}:file:{}",
                file_path,
                std::path::Path::new(file_path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("unknown")
            );

            // EXPAND a braced import into one target per name (measured 2026-11-28).
            //
            // The old code stored the RAW LINE as the target when the extractor failed, so
            // the graph contained `"pub use transaction_log::{"` — a syntactically broken
            // string (a multi-line use statement truncated at its first line) — and
            // `"undo_redo::{A, B, C}"`, which is ONE relation for THREE imported names.
            // Measured in this repo: 186 of 616 `use` statements are braced (30 %), and a
            // sample of six stored targets had three broken ones.
            //
            // A stored name that no definition can ever equal is not "unresolved" — it is
            // not a name at all. That is why `imports` resolution sat at 8.8 %, the lowest
            // of any relation type, while imports are the EASIEST thing to resolve.
            let targets = expand_import_targets(&import_line);
            let fallback = targets.is_empty().then(|| import_line.trim().to_string());

            for target in targets {
                relations.push(Relation {
                    from: source_id.clone(),
                    to_name: target,
                    to_id: None,
                    relation_type: "imports".to_string(),
                    line: child.start_line,
                    file: file_path.to_string(),
                    call_form: String::new(),
                });
            }
            if let Some(raw) = fallback {
                relations.push(Relation {
                    from: source_id,
                    to_name: raw,
                    to_id: None,
                    relation_type: "imports".to_string(),
                    line: child.start_line,
                    file: file_path.to_string(),
                    call_form: String::new(),
                });
            }
            continue;
        }

        // Recurse into children for nested imports
        for grandchild in &child.children {
            if grandchild.node_type == "use_declaration"
                || grandchild.node_type == "import_statement"
                || grandchild.node_type == "import_from_statement"
            {
                let import_line = get_line(lines, grandchild.start_line);
                let source_id = format!(
                    "gtw:{}:file:{}",
                    file_path,
                    std::path::Path::new(file_path)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("unknown")
                );

                let target = if let Some(module) = extract_import_target(&import_line) {
                    module
                } else {
                    import_line
                };

                relations.push(Relation {
                    from: source_id,
                    to_name: target,
                    to_id: None,
                    relation_type: "imports".to_string(),
                    line: grandchild.start_line,
                    file: file_path.to_string(),
                    call_form: String::new(),
                });
            }
        }
    }
}

/// Expand an import statement into the NAMES it actually imports.
///
/// `use a::b;`                       -> ["a::b"]
/// `use a::{B, C};`                  -> ["a::B", "a::C"]
/// `use a::{b::{C, D}, E};`          -> ["a::b::C", "a::b::D", "a::E"]
/// `use a::*;`                       -> ["a"]            (a glob names a module, not an item)
/// `pub use x::{y}` (multi-line)     -> ["x::y"]          (the line is joined by the caller)
///
/// Returns an empty vec when the line is not a recognisable import, so the caller can
/// fall back to storing the raw text ONLY when there is nothing better. A stored target
/// must be a name a definition could equal; `"a::{"` never can, which is why braced
/// imports used to be counted as unresolvable (measured: 186 of 616 use statements here).
pub fn expand_import_targets_for_test(import_line: &str) -> Vec<String> {
    expand_import_targets(import_line)
}

fn expand_import_targets(import_line: &str) -> Vec<String> {
    let body = if let Some(i) = import_line.find("use ") {
        &import_line[i + 4..]
    } else if let Some(i) = import_line.find("from ") {
        // Python: `from pkg.mod import A, B` -> targets are `pkg.mod.A`, `pkg.mod.B`
        let rest = &import_line[i + 5..];
        let (module, names) = match rest.find(" import ") {
            Some(k) => (&rest[..k], Some(&rest[k + 8..])),
            None => (rest, None),
        };
        let module = module.trim();
        return match names {
            Some(n) => n
                .split(',')
                .map(|s| {
                    s.trim()
                        .trim_matches(|c: char| c == '(' || c == ')' || c == ';')
                })
                .filter(|s| !s.is_empty() && *s != "*")
                .map(|s| format!("{module}::{s}"))
                .collect(),
            None => {
                if module.is_empty() {
                    Vec::new()
                } else {
                    vec![module.to_string()]
                }
            }
        };
    } else if let Some(i) = import_line.find("import ") {
        &import_line[i + 7..]
    } else {
        return Vec::new();
    };

    let body = body.trim().trim_end_matches(';').trim();
    if body.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    expand_one(body, "", &mut out);
    out
}

/// Recursive expansion: `prefix` is the module path accumulated so far.
fn expand_one(node: &str, prefix: &str, out: &mut Vec<String>) {
    let node = node.trim();
    if node.is_empty() {
        return;
    }
    // A braced group: `base::{A, B::{C, D}}`
    if let Some(open) = node.find('{') {
        let base = node[..open].trim().trim_end_matches("::").trim();
        let inner_all = &node[open + 1..];
        let inner = match inner_all.rfind('}') {
            Some(k) => &inner_all[..k],
            None => inner_all, // unterminated (a truncated line): expand what we have
        };
        let base_prefix = if base.is_empty() {
            prefix.to_string()
        } else if prefix.is_empty() {
            base.to_string()
        } else {
            format!("{prefix}::{base}")
        };
        for part in split_top_level(inner) {
            expand_one(part, &base_prefix, out);
        }
        return;
    }
    // `a::b::*` — a glob names the MODULE, not an item.
    let cleaned = node.trim_end_matches("::*").trim();
    if cleaned.is_empty() {
        return;
    }
    let full = if prefix.is_empty() {
        cleaned.to_string()
    } else {
        format!("{prefix}::{cleaned}")
    };
    // `self` inside a brace group means the module itself: `a::{self, B}` -> a, a::B
    out.push(full.trim_end_matches("::self").to_string());
}

/// Split on commas that are not inside braces — `A, B::{C, D}, E` -> three parts.
fn split_top_level(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
        .into_iter()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect()
}

fn extract_import_target(import_line: &str) -> Option<String> {
    if let Some(start) = import_line.find("use ") {
        let rest = &import_line[start + 4..];
        if let Some(end) = rest.find(';') {
            return Some(rest[..end].trim().to_string());
        }
    }
    // "from X import Y" -> "X" (check BEFORE plain "import" since it's more specific)
    if let Some(start) = import_line.find("from ") {
        let rest = &import_line[start + 5..];
        let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
        return Some(rest[..end].trim().to_string());
    }
    // "import os" -> "os"
    if let Some(start) = import_line.find("import ") {
        let rest = &import_line[start + 7..];
        let end = rest
            .find(|c: char| c.is_whitespace() || c == ';')
            .unwrap_or(rest.len());
        return Some(rest[..end].trim().to_string());
    }
    None
}

fn extract_calls(
    tree: &TreeNode,
    file_path: &str,
    relations: &mut Vec<Relation>,
    observations: &mut Vec<CallObservation>,
    capture_observations: bool,
) {
    find_calls_in_scope(
        tree,
        file_path,
        relations,
        observations,
        capture_observations,
        None,
        None,
    );
}

/// Function-like nodes whose name (when present) becomes the caller scope.
fn is_function_like(node_type: &str) -> bool {
    matches!(
        node_type,
        "function_item" | "function_definition" | "function_declaration" | "method_definition"
    )
}

fn find_calls_in_scope(
    tree: &TreeNode,
    file_path: &str,
    relations: &mut Vec<Relation>,
    observations: &mut Vec<CallObservation>,
    capture_observations: bool,
    enclosing: Option<&str>,
    impl_of: Option<&str>,
) {
    // The innermost named function/method governs calls in this subtree —
    // scope is threaded while descending (the empty-from bug report
    // 2026-10-05 came from impl-internal call sites with no context at all).
    // T6: inside an impl the scope is qualified `Type::method` so relation
    // from-ids match the (qualified) entity ids — FK-integrity prerequisite.
    //
    // Every identifier-callee is recorded (T6): same-file calls resolve
    // inline; CROSS-FILE calls start unresolved (to_id = NULL) and the
    // full-index resolution pass resolves them — a per-file "defined"
    // filter would hide cross-file edges from the graph entirely.
    // The impl qualifier comes from the PARENT impl_item (threaded via
    // impl_of); this node only CONTRIBUTES one when it is itself an impl.
    //
    // Delmål C (proposal 2026-11-10): callee shapes beyond the bare
    // identifier now land too —
    // - scoped_identifier (super::/crate::/path::call): get_name() supplies
    //   the reduced to_name; it can select the first identifier in a path.
    //   The written qualification is kept separately in the observation;
    // - field_expression (obj.method()): the METHOD name is the LAST
    //   identifier child — never the receiver (get_name would return the
    //   receiver for `w.describe()` — H1, the biggest resolution lift);
    // - macro_invocation: recorded with a `!` suffix, self-identifying as
    //   the unresolved_macro coverage class (H2). The bare-name resolver
    //   will not match it, which is honest — macro expansion needs its own
    //   extractor (proposal §Täckning).
    let owned_impl: Option<String> = if tree.node_type == "impl_item" {
        tree.get_name()
    } else {
        None
    };
    let scope: Option<String> = if is_function_like(tree.node_type.as_str()) {
        match (impl_of, tree.get_name()) {
            (Some(t), Some(n)) => Some(format!("{t}::{n}")),
            (_, n) => n,
        }
    } else {
        None
    };
    let current: Option<&str> = scope.as_deref().or(enclosing);
    let impl_next: Option<&str> = owned_impl.as_deref().or(impl_of);

    if tree.node_type == "call_expression" {
        for child in &tree.children {
            // The FORM is known here and must survive into the table: a bare method name
            // (`x.unwrap()`) is not a project function, and dropping the form forced the
            // classifier to report 22 826 such targets as `unresolved_plain_name`.
            let (callee, form): (Option<String>, &str) = match child.node_type.as_str() {
                "identifier" => {
                    // ENUM VARIANTS ARE NOT PROJECT FUNCTIONS (measured 2026-11-28).
                    //
                    // `Some(x)`, `Ok(v)` and `Err(e)` are written as plain CALLS of an
                    // identifier, so they landed in `unresolved_plain_name` — and in a
                    // sample of that class they were the TOP three names: Some 168x,
                    // Ok 101x, Err 14x. They can never resolve here: they are std.
                    //
                    // Classified by the language's own vocabulary, not by a list of
                    // projects: a capitalised single identifier that is a known std enum
                    // VARIANT is a constructor, not a call to this codebase.
                    let name = child.get_name();
                    let is_variant = name
                        .as_deref()
                        .map(|n| matches!(n, "Some" | "Ok" | "Err" | "None"))
                        .unwrap_or(false);
                    (name, if is_variant { "variant" } else { "identifier" })
                }
                "scoped_identifier" => (child.get_name(), "qualified"),
                "field_expression" => {
                    // The method name is the LAST identifier child of the
                    // field expression (receiver first, method last).
                    let mut method: Option<String> = None;
                    for f in &child.children {
                        if f.node_type == "identifier" || f.node_type == "field_identifier" {
                            method = f.get_name().or(method);
                        }
                    }
                    (method, "method")
                }
                _ => (None, ""),
            };
            if let Some(callee) = callee {
                let callee = callee.trim().to_string();
                if !callee.is_empty() {
                    // NEVER empty (contract gtw:{file}:{type}:{name}): resolve
                    // the enclosing function/method, else a stable synthetic
                    // callsite id for scope-less calls (static initializers etc).
                    let from = match current {
                        Some(name) => format!("gtw:{}:function:{}", file_path, name),
                        None => format!("gtw:{}:callsite:{}", file_path, tree.start_line),
                    };
                    let relation_index = relations.len();
                    relations.push(Relation {
                        from,
                        to_name: callee,
                        to_id: None,
                        relation_type: "calls".to_string(),
                        line: tree.start_line,
                        file: file_path.to_string(),
                        call_form: form.to_string(),
                    });
                    if capture_observations {
                        let form = match child.node_type.as_str() {
                            "identifier" => CallForm::Identifier,
                            "scoped_identifier" => CallForm::Qualified,
                            "field_expression" => CallForm::Method,
                            _ => unreachable!(),
                        };
                        observations.push(CallObservation {
                            relation_index,
                            form,
                            written_target: child.content.clone(),
                            anchor: SourceAnchor {
                                file: file_path.to_string(),
                                node_path: tree.path.clone(),
                                start_line: tree.start_line,
                                start_col: tree.start_col,
                                end_line: tree.end_line,
                                end_col: tree.end_col,
                            },
                        });
                    }
                }
                break;
            }
        }
    } else if tree.node_type == "macro_invocation" {
        // H2 (delmål C): macros land with a `!` suffix — self-identifying
        // as the unresolved_macro coverage class.
        let mut name: Option<String> = None;
        for child in &tree.children {
            if child.node_type == "identifier" {
                name = child.get_name();
                break;
            }
        }
        if let Some(name) = name {
            if !name.is_empty() {
                let from = match current {
                    Some(n) => format!("gtw:{}:function:{}", file_path, n),
                    None => format!("gtw:{}:callsite:{}", file_path, tree.start_line),
                };
                let relation_index = relations.len();
                relations.push(Relation {
                    from,
                    to_name: format!("{name}!"),
                    to_id: None,
                    relation_type: "calls".to_string(),
                    line: tree.start_line,
                    file: file_path.to_string(),
                    call_form: "macro".to_string(),
                });
                if capture_observations {
                    if let Some(bang) = tree.content.find('!') {
                        observations.push(CallObservation {
                            relation_index,
                            form: CallForm::Macro,
                            written_target: tree.content[..=bang].to_string(),
                            anchor: SourceAnchor {
                                file: file_path.to_string(),
                                node_path: tree.path.clone(),
                                start_line: tree.start_line,
                                start_col: tree.start_col,
                                end_line: tree.end_line,
                                end_col: tree.end_col,
                            },
                        });
                    }
                }
            }
        }
    }

    for child in &tree.children {
        find_calls_in_scope(
            child,
            file_path,
            relations,
            observations,
            capture_observations,
            current,
            impl_next,
        );
    }
}

fn extract_type_usage(
    tree: &TreeNode,
    file_path: &str,
    lines: &[&str],
    relations: &mut Vec<Relation>,
) {
    // Only look at top-level function signatures for type references,
    // not inside function bodies (too noisy)
    for child in &tree.children {
        if child.node_type == "function_item"
            || child.node_type == "function_definition"
            || child.node_type == "function_declaration"
        {
            // Check parameters and return type for type references
            for param in &child.children {
                if param.node_type == "parameters"
                    || param.node_type == "type_annotation"
                    || param.node_type == "return_type"
                {
                    extract_type_refs(param, file_path, lines, relations, child);
                }
            }
        }
        // Also check struct fields and enum variants
        if child.node_type == "struct_item"
            || child.node_type == "enum_item"
            || child.node_type == "trait_item"
        {
            extract_type_refs(child, file_path, lines, relations, child);
        }
    }
}

fn extract_type_refs(
    node: &TreeNode,
    file_path: &str,
    _lines: &[&str],
    relations: &mut Vec<Relation>,
    context: &TreeNode,
) {
    if node.node_type == "type_identifier" || node.node_type == "scoped_type_identifier" {
        let type_name = node.get_name().unwrap_or(node.content.trim().to_string());
        let context_name = context.get_name().unwrap_or_default();
        if !context_name.is_empty() && type_name != context_name {
            relations.push(Relation {
                from: format!("gtw:{}:function:{}", file_path, context_name),
                to_name: type_name,
                to_id: None,
                relation_type: "uses".to_string(),
                line: node.start_line,
                file: file_path.to_string(),
                call_form: String::new(),
            });
        }
    }
    for child in &node.children {
        extract_type_refs(child, file_path, _lines, relations, context);
    }
}

fn extract_impl_relations(
    tree: &TreeNode,
    file_path: &str,
    lines: &[&str],
    relations: &mut Vec<Relation>,
) {
    if tree.node_type == "impl_item" {
        let impl_text = get_line(lines, tree.start_line);
        // "impl Display for Foo" or "impl Foo" or "impl<T> Display for Foo<T>"
        if let Some(trait_name) = extract_trait_from_impl(&impl_text) {
            let type_name = tree.get_name().unwrap_or_else(|| {
                // Try to extract from "impl Foo" or "impl<T> Foo"
                if let Some(start) = impl_text.find("impl") {
                    let after = &impl_text[start + 4..].trim();
                    let end = after.find('{').unwrap_or(after.len());
                    let text = after[..end].trim();
                    // Skip generic parameters
                    if let Some(gt) = text.find('>') {
                        text[gt + 1..].trim().to_string()
                    } else {
                        text.to_string()
                    }
                } else {
                    "Unknown".to_string()
                }
            });

            relations.push(Relation {
                from: format!("gtw:{}:impl:{}", file_path, type_name),
                to_name: trait_name,
                to_id: None,
                relation_type: "implements".to_string(),
                line: tree.start_line,
                file: file_path.to_string(),
                call_form: String::new(),
            });
        }
    }

    for child in &tree.children {
        extract_impl_relations(child, file_path, lines, relations);
    }
}

fn extract_trait_from_impl(impl_text: &str) -> Option<String> {
    // "impl Display for Foo" -> Some("Display")
    // "impl<T> Display for Foo<T>" -> Some("Display")
    // "impl Foo" -> None (inherent impl)
    if let Some(for_pos) = impl_text.find(" for ") {
        let before_for = &impl_text[..for_pos];
        // Find the last identifier before " for "
        if let Some(impl_pos) = before_for.rfind("impl") {
            let between = &before_for[impl_pos + 4..].trim();
            // Skip generic parameters <T>
            let after_generics = if let Some(gt) = between.find('>') {
                between[gt + 1..].trim()
            } else {
                between.trim()
            };
            if !after_generics.is_empty() {
                return Some(after_generics.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn test_index_relations_basic() {
        let source = r#"
use std::collections::HashMap;

pub fn validate(input: &str) -> bool {
    let map = HashMap::new();
    process(map)
}

fn process(data: HashMap<String, String>) -> bool {
    !data.is_empty()
}
"#;

        let dir = tempdir().unwrap();
        let path = dir.path().join("test.rs");
        fs::write(&path, source).unwrap();

        let result = index_relations(path.to_str().unwrap()).unwrap();

        assert!(result.summary.contains_key("imports"));
        assert!(result.summary.contains_key("calls"));
        assert!(result.summary["imports"] >= 1);
    }

    /// Motor2 report 2026-10-05: call sites inside impl blocks got an
    /// EMPTY `from`, breaking the gtw:{file}:{type}:{name} contract.
    /// from must always resolve to the enclosing function/method or a
    /// stable synthetic callsite id — never "".
    #[test]
    fn calls_from_is_never_empty_and_resolves_scope() {
        let source = r#"
struct S;
impl S {
    fn helper() {}
    fn run(&self) {
        helper();
    }
}
fn main() {
    helper();
}
static TOP: i32 = seed();
fn seed() -> i32 { 1 }
"#;
        let dir = tempdir().unwrap();
        let path = dir.path().join("scope_calls.rs");
        fs::write(&path, source).unwrap();

        let result = index_relations(path.to_str().unwrap()).unwrap();
        let calls: Vec<&Relation> = result
            .relations
            .iter()
            .filter(|r| r.relation_type == "calls")
            .collect();
        assert!(!calls.is_empty(), "expected call relations");

        for r in &calls {
            assert!(
                !r.from.is_empty(),
                "empty from at line {} (to={}) — contract broken",
                r.line,
                r.to_name
            );
            assert!(
                r.from.starts_with("gtw:"),
                "from must be a gtw id, got {:?}",
                r.from
            );
        }
        // Enclosing method resolved for the impl-internal call — T6
        // qualified: the method scope is `S::run`.
        assert!(
            calls.iter().any(|r| r.from.ends_with(":function:S::run")),
            "impl-internal call must resolve to its qualified method: {:?}",
            calls.iter().map(|r| &r.from).collect::<Vec<_>>()
        );
        // Free-function scope resolves too.
        assert!(calls.iter().any(|r| r.from.ends_with(":function:main")));
        // Scope-less call (static initializer) gets the synthetic id.
        assert!(
            calls.iter().any(|r| r.from.contains(":callsite:")),
            "static-init call must get a synthetic callsite id: {:?}",
            calls.iter().map(|r| &r.from).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_index_relations_impl_trait() {
        let source = r#"
impl std::fmt::Display for MyStruct {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "MyStruct")
    }
}
"#;

        let dir = tempdir().unwrap();
        let path = dir.path().join("test.rs");
        fs::write(&path, source).unwrap();

        let result = index_relations(path.to_str().unwrap()).unwrap();

        let implements = result
            .relations
            .iter()
            .filter(|r| r.relation_type == "implements")
            .collect::<Vec<_>>();
        assert!(!implements.is_empty(), "Should find implements relation");
        assert!(implements[0].to_name.contains("Display"));
    }

    #[test]
    fn test_index_relations_empty_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("empty.rs");
        fs::write(&path, "").unwrap();

        let result = index_relations(path.to_str().unwrap()).unwrap();
        assert!(result.relations.is_empty());
        assert!(result.summary.is_empty());
    }

    #[test]
    fn test_index_relations_python_imports() {
        let source = r#"
import os
from pathlib import Path

def main():
    print(os.getcwd())
"#;

        let dir = tempdir().unwrap();
        let path = dir.path().join("test.py");
        fs::write(&path, source).unwrap();

        let result = index_relations(path.to_str().unwrap()).unwrap();

        assert!(result.summary.contains_key("imports"));
        assert!(result.summary["imports"] >= 2);
    }

    #[test]
    fn test_extract_import_target() {
        assert_eq!(
            extract_import_target("use std::collections::HashMap;"),
            Some("std::collections::HashMap".to_string())
        );
        assert_eq!(extract_import_target("import os"), Some("os".to_string()));
        assert_eq!(
            extract_import_target("from pathlib import Path"),
            Some("pathlib".to_string())
        );
    }

    #[test]
    fn test_extract_trait_from_impl() {
        assert_eq!(
            extract_trait_from_impl("impl Display for Foo"),
            Some("Display".to_string())
        );
        assert_eq!(
            extract_trait_from_impl("impl<T> Display for Foo<T>"),
            Some("Display".to_string())
        );
        assert_eq!(extract_trait_from_impl("impl Foo"), None);
    }

    #[test]
    fn test_debug_mcp_relations() {
        let result = index_relations("src/mcp/mod.rs").unwrap();
        // Sanity cap that survives legitimate file growth: the extractor
        // must not run away relative to the input size (a fixed 200 broke
        // as mcp/mod.rs accumulated real features).
        let src = std::fs::read_to_string("src/mcp/mod.rs").unwrap();
        let lines = src.lines().count();
        assert!(
            // Sanity cap that survives legitimate file growth AND the
            // richer delmål-C extractor (2026-11-10): method calls,
            // scoped-path calls and macros are relations now, and dense
            // handler code measures ~0.41 rows/line on mcp/mod.rs. The
            // cap moved from lines/4 (bare-identifier era, ~0.25/line)
            // to lines/2 — still tight enough to catch runaway/duplicate
            // bugs, which would blow far past one row per two lines.
            result.relations.len() < (lines / 2).max(200),
            "Too many relations: {} for {} lines",
            result.relations.len(),
            lines
        );
        assert!(result.relations.iter().any(|r| r.relation_type == "calls"));
        // Real-file invariant (Motor2 report 2026-10-05): NO relation of
        // any kind may carry an empty `from` — consumers key UIs on it.
        for r in &result.relations {
            assert!(
                !r.from.is_empty(),
                "empty from in {}:{} ({})",
                r.file,
                r.line,
                r.relation_type
            );
        }
    }
}
