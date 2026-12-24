/// Classify a repeated definition by whether its occurrences are DISTINGUISHABLE.
///
/// Rust permits the same name at the same level only when the occurrences cannot
/// coexist — in practice a `#[cfg(...)]` on each. That is the one property that
/// separates a legal pair from a genuine duplicate, and it is visible in the tree
/// WITHOUT any baseline: attributes are preceding siblings.
///
/// Measured 2026-11-27 against rustc on four cases:
///   both occurrences cfg'd   -> compiles   (distinguishable)
///   three-way cfg            -> compiles   (distinguishable)
///   one occurrence cfg'd     -> depends on the feature set (NOT provable)
///   no occurrence cfg'd      -> rejected   (genuine duplicate)
///
/// So "every occurrence carries a cfg" means the repetition is PLAUSIBLY legal,
/// and "no occurrence does" means it is a genuine duplicate regardless of history.
/// The middle case cannot be decided from the file alone, and is reported as such
/// rather than guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RepetitionKind {
    /// Every occurrence carries a distinguishing attribute (`#[cfg ...]`).
    Guarded,
    /// At least one occurrence is unguarded -> a real duplicate a compiler rejects.
    Genuine,
    /// Mixed: some guarded, some not. Legal only under specific feature sets.
    Indeterminate,
}

impl RepetitionKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            RepetitionKind::Guarded => "guarded",
            RepetitionKind::Genuine => "genuine",
            RepetitionKind::Indeterminate => "indeterminate",
        }
    }
}

/// What a `#[cfg(...)]` on one occurrence says about WHEN that item exists.
///
/// The previous version asked only "does it carry a cfg?" and treated that as
/// proof the repetition was legal. The owner corrected that, and rustc confirms the
/// correction was needed (measured 2026-11-27; all four reject with E0428):
///
/// | condition A     | condition B         | both active? | verdict  |
/// |-----------------|---------------------|--------------|----------|
/// | `feature="a"`   | `feature="a"`       | YES          | COLLIDES |
/// | `feature="a"`   | `not(feature="a")`  | impossible   | SAFE     |
/// | `feature="a"`   | `feature="b"`       | YES (a+b)    | COLLIDES |
/// | `feature="a"`   | none                | YES          | COLLIDES |
///
/// So "both have cfg" proves NOTHING. What is provable from the file alone: a
/// NEGATION pair cannot both hold, and IDENTICAL conditions hold together. Everything
/// else — independent features, all()/any(), target and toolchain cfgs — is
/// UNDETERMINED, because it depends on a feature set GTW cannot see. Claiming
/// otherwise makes the guard either a hole or a nuisance.
///
/// Deliberately NOT a compiler: no cfg evaluation, no feature resolution, no algebra
/// beyond the one pattern that is safe. The owner asked for the opposite of building
/// a Rust compiler here.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CfgCondition {
    /// No `#[cfg]`: the item always exists.
    Always,
    /// The predicate text, normalised for comparison.
    Predicate(String),
}

/// Extract the cfg predicates attached to one declaration.
///
/// `cfg_attr(...)` is deliberately NOT collected: it conditionally applies an
/// ATTRIBUTE, it does not remove the item. Counting it as a guard would excuse a
/// real collision.
fn cfg_conditions(attrs: &[String]) -> Vec<CfgCondition> {
    let mut out = Vec::new();
    for a in attrs {
        let t = a.trim();
        if let Some(rest) = t.strip_prefix("#[cfg(") {
            // Strip EXACTLY one closing `]` and one closing `)`, in that order.
            // MEASURED 2026-11-27: rstrip("]") then rstrip(")") removed EVERY
            // trailing paren, so `not(feature = a))` became `not(feature = a` and the
            // negation pattern could never match — a legal cfg pair was then reported
            // as INSUFFICIENT BASIS. strip_suffix is the character-exact operation.
            let without_bracket = rest.strip_suffix(']').unwrap_or(rest);
            let body = without_bracket.strip_suffix(')').unwrap_or(without_bracket);
            out.push(CfgCondition::Predicate(normalise_cfg(body)));
        }
    }
    if out.is_empty() {
        out.push(CfgCondition::Always);
    }
    out
}

/// Drop whitespace so `feature="a"` and `feature = "a"` compare equal.
fn normalise_cfg(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Can BOTH conditions hold simultaneously? `None` = undetermined.
///
/// Only two cases are decidable from the file: a negation pair (never together) and
/// identical predicates (together whenever the predicate holds). Anything else must
/// be reported as undetermined rather than guessed.
fn can_coexist(a: &CfgCondition, b: &CfgCondition) -> Option<bool> {
    match (a, b) {
        (CfgCondition::Always, _) | (_, CfgCondition::Always) => Some(true),
        (CfgCondition::Predicate(x), CfgCondition::Predicate(y)) => {
            if x == y {
                return Some(true);
            }
            if let Some(inner) = y.strip_prefix("not(").and_then(|r| r.strip_suffix(')')) {
                if normalise_cfg(inner) == *x {
                    return Some(false);
                }
            }
            if let Some(inner) = x.strip_prefix("not(").and_then(|r| r.strip_suffix(')')) {
                if normalise_cfg(inner) == *y {
                    return Some(false);
                }
            }
            None
        }
    }
}
use crate::parser::{get_parser, TreeNode};
/// Report duplicate definitions that were ALREADY present before an edit.
///
/// WHY (owner directive 2026-11-27: "report such problems without hiding
/// them"): `check_duplicate_definitions` correctly refuses to blame an edit for
/// a duplicate that predates it — the baseline rule `m_count > o_count` is what
/// stops a broken file from blocking every unrelated change. But the corollary
/// was silence: the file stays broken and nothing tells the caller. A guard that
/// neither blocks nor mentions is how a known-broken file keeps looking fine.
///
/// Returns one line per pre-existing duplicate, sorted for a stable message.
/// Deliberately NOT an error: the edit is legitimate, the pre-existing state is
/// a separate fact.
pub(crate) fn preexisting_duplicate_definitions(original_tree: &TreeNode) -> Vec<String> {
    fn parent_of(path: &str) -> &str {
        match path.rfind('.') {
            Some(i) => &path[..i],
            None => "",
        }
    }
    fn collect(n: &TreeNode, out: &mut std::collections::HashMap<(String, String, String), usize>) {
        const DECLARATION_TYPES: &[&str] = &[
            "function_item",
            "function_definition",
            "method_definition",
            "method_declaration",
            "constructor_declaration",
            "struct_item",
            "enum_item",
            "trait_item",
            "interface_declaration",
            "class_declaration",
            "class_definition",
            "type_item",
            "union_item",
            "mod_item",
            "macro_definition",
            "const_item",
            "static_item",
            // `let_declaration` is deliberately absent — shadowing is legal, and
            // reporting it would make the warning noise on correct code (measured
            // 2026-11-27: "let_declaration doc ×3" over three unrelated functions).
        ];
        fn is_pattern_type(t: &str) -> bool {
            t.contains("pattern") || t.starts_with("match_") || t == "binding_pattern"
        }
        let t = n.node_type.as_str();
        let is_def = DECLARATION_TYPES.contains(&t)
            && !is_pattern_type(t)
            && !t.contains("impl")
            && !t.contains("attribute");
        if is_def {
            if let Some(name) = n.get_name() {
                if !name.is_empty() {
                    *out.entry((parent_of(&n.path).to_string(), n.node_type.clone(), name))
                        .or_insert(0) += 1;
                }
            }
        }
        for c in &n.children {
            collect(c, out);
        }
    }

    let mut counts: std::collections::HashMap<(String, String, String), usize> =
        std::collections::HashMap::new();
    collect(original_tree, &mut counts);
    let mut out: Vec<String> = counts
        .into_iter()
        .filter(|(_, n)| *n > 1)
        .map(|((scope, kind, name), n)| format!("{scope} {kind} {name} ×{n}"))
        .collect();
    out.sort();
    out
}

/// Skeleton of a SUBTREE, addressed by node path.
///
/// WHY (owner directive 2026-11-27; Motor2 Fynd 1+2): `get_skeleton` could only
/// render from the file root. On a 1 644-line file the 500-node cap was reached
/// long before the interesting block, so `heart_tick` (node 101) and its nested
/// `Unloaded` if-block were INVISIBLE at any `max_depth` — the agent guessed at
/// seven node paths instead of one call. Scoping to a named subtree fixes both
/// halves: the cap applies to what you asked for, and depth is relative to it.
///
/// The header states the scope and the cap honestly, so a partial view can
/// never read as the whole file.
pub(crate) fn skeleton_subtree(
    tree: &TreeNode,
    node_path: &str,
    max_depth: usize,
    outline: bool,
) -> Result<(String, usize, usize, String)> {
    const NODE_LIMIT: usize = 500;

    // Find the requested node anywhere in the tree.
    fn find<'a>(n: &'a TreeNode, path: &str) -> Option<&'a TreeNode> {
        if n.path == path {
            return Some(n);
        }
        for c in &n.children {
            if let Some(hit) = find(c, path) {
                return Some(hit);
            }
        }
        None
    }

    let root = find(tree, node_path).ok_or_else(|| {
        anyhow::anyhow!(
            "no node at path '{node_path}' — a node path is POSITIONAL and shifts after \
             structural edits. Get a fresh path with list_nodes (filter by type) or \
             search_nodes (by name/content), then retry."
        )
    })?;

    let label = format!(
        "{} [{}] {}",
        root.path,
        root.node_type,
        root.get_name().unwrap_or_default()
    );

    let mut out = String::new();
    let mut visible = 0usize;
    let mut collapsed = 0usize;

    fn is_noise(n: &TreeNode) -> bool {
        let t = n.node_type.as_str();
        t.contains("comment")
            || t == "use_declaration"
            || t == "import_statement"
            || t == "import_from_statement"
            || t == "attribute_item"
            || t.contains("empty")
    }

    fn build(
        n: &TreeNode,
        out: &mut String,
        d: usize,
        md: usize,
        visible: &mut usize,
        collapsed: &mut usize,
        outline: bool,
    ) {
        if *visible >= NODE_LIMIT {
            return;
        }
        // Depth is relative to the SCOPED root, so max_depth means what the
        // caller expects ("show me three levels inside heart_tick").
        if d > md {
            *collapsed += 1;
            return;
        }
        if outline && d > 0 && is_noise(n) {
            *collapsed += 1;
            return;
        }
        *visible += 1;
        out.push_str(&format!(
            "{}{} [{}] {}\n",
            "  ".repeat(d),
            n.path,
            n.node_type,
            n.get_name().unwrap_or_default()
        ));
        if *visible >= NODE_LIMIT {
            out.push_str("... (limit of 500 nodes reached)\n");
            return;
        }
        for c in &n.children {
            build(c, out, d + 1, md, visible, collapsed, outline);
        }
    }

    build(
        root,
        &mut out,
        0,
        max_depth,
        &mut visible,
        &mut collapsed,
        outline,
    );
    Ok((out, visible, collapsed, label))
}

use anyhow::{Context, Result};
use chrono::Utc;
use std::collections::HashMap;
pub mod binding_observations;
pub mod claim_scan;
pub mod island_scan;
use std::fs;
use std::path::{Path, PathBuf};

pub mod address;
pub mod age;
pub mod alf;
pub mod anchor;
pub mod attribution;
pub mod composite;
pub mod daemon_identity;

pub mod backup;
pub mod batch;
pub mod blast;
pub mod blueprint;
pub mod code_graph;
pub mod code_index;
pub mod code_index_brief;
pub mod code_index_coverage;
pub mod code_index_db;
pub mod compress;
pub mod create_file;
pub mod curator;
pub mod describe_queue;
pub mod diagnostics;

pub mod capabilities;
pub mod diff_parser;
pub mod edit_delta;
pub mod experiment;
pub mod explore;
pub mod file_walker;
pub mod gnaw_diff;
pub mod gnaw_find;
pub mod gnaw_graph;
pub mod gnaw_refactor;
pub mod guardian;
pub mod healer;
pub mod index_entities;
pub mod index_levels;
pub mod index_relations;

/// Test-only surface for the import expander: the function is intentionally private
/// (one caller, no external contract), but its rules are worth pinning independently of a
/// full index run.
#[doc(hidden)]
pub mod index_relations_minimal_test {
    pub use super::index_relations::expand_import_targets_for_test;
}
pub mod insert_anchor;
pub mod inspect;
pub mod label_manager;
pub mod macro_dispatcher;
pub mod pack;
pub mod parse_cache;
pub mod patch;
pub mod project_root;
pub mod report;
pub mod restoration_engine;
pub mod rules;
pub mod scaffold;
pub mod secrets;
pub mod skeleton_json;
pub mod state;
pub mod state_head;
pub mod stats;
pub mod tag_manager;
pub mod text_edit;
pub mod token_count;
pub mod transaction_log;
pub mod undo_redo;
pub mod visualizer;

pub use batch::{Batch, BatchEdit, BatchOp};
pub use gnaw_refactor::{
    format_refactor_text, refactor, Change, RefactorKind, RefactorResult, RefactorSummary,
};
pub use label_manager::LabelManager;
pub use restoration_engine::{RestorationEngine, RestorationResult, RestorationStats};
pub use scaffold::ScaffoldEngine;
pub use tag_manager::TagManager;
pub use transaction_log::{
    calculate_content_hash, content_hash_for_scheme, legacy_content_hash, FileRestorationPlan,
    OperationType, ProjectRestorationPlan, Transaction, TransactionLog, HASH_SCHEME_LEGACY,
    HASH_SCHEME_MD5,
};
pub use undo_redo::{UndoRedoManager, UndoRedoResult, UndoRedoState};

pub struct GnawTreeWriter {
    file_path: String,
    source_code: String,
    tree: TreeNode,
    transaction_log: TransactionLog,
    /// Senast skapade backup-sökväg (spec-gtw-backup-id.md, Väg A).
    /// Sätts i create_backup efter lyckad write. None om ingen edit skett.
    last_backup: Option<PathBuf>,
    /// Receipt: id of the last transaction THIS writer logged (Phase 10 —
    /// MCP callers correlate writes with history/undo). None until edit().
    last_transaction_id: Option<String>,
    /// Receipt of the last completed edit (Fas 3). None until edit() ran.
    last_receipt: Option<EditReceipt>,
    /// Structured rejection verdict (Fas 5.1). Set when edit() rejects;
    /// None while the last edit succeeded.
    last_verdict: Option<serde_json::Value>,
    /// Fas 4: impact report when an edit changed a symbol signature and
    /// the knowledge graph has callers. None otherwise (omitted, not an
    /// error — missing index is normal).
    last_impact: Option<serde_json::Value>,
    /// A fact about the LAST edit the caller must not have to guess: today only
    /// an insert whose requested `position` could not be honoured and was
    /// clamped to append.
    ///
    /// WHY (measured 2026-11-27): the clamp warning went to `eprintln!` only, so
    /// a `insert_node {position: 8}` that silently landed at the end of the file
    /// answered `Content inserted.` and nothing else. The caller's only clue was
    /// reading the returned diff — and a tool answer that looks identical to a
    /// precise success is exactly the class M14 forbids. The note travels in the
    /// receipt so every surface (MCP, CLI, library) can report it.
    last_insert_note: Option<String>,
    /// Declared attribution for this writer's transactions (see
    /// `core::attribution`). Empty by default = unknown, never invented, and it
    /// lives in `metadata` so old journals and library callers keep working.
    attribution: crate::core::attribution::Attribution,
    /// Set by `edit()` from its own `force` argument, so a guard INSIDE this
    /// module can honour a deliberate override without re-plumbing every call.
    ///
    /// WHY (owner point, 2026-11-28): the structural-role guard must refuse an
    /// ACCIDENTAL role change and allow a deliberate one. Threading `force` through
    /// every internal call would change many signatures for one flag; a field is
    /// set at the single entry point and read where the guard needs it.
    role_change_allowed: bool,
}

#[derive(Debug, Clone)]
pub enum EditOperation {
    Edit {
        node_path: String,
        content: String,
    },
    Clone {
        source_path: String,
        target_path: String,
        target_node: Option<String>,
    },
    Insert {
        parent_path: String,
        position: usize,
        content: String,
    },
    /// Insert `content` as a SIBLING immediately after the item at `node_path`.
    ///
    /// A distinct variant, not a re-reading of `Insert`'s integer: with N children the
    /// target slot and the Motor2 append encoding can be the same integer (measured
    /// 2026-11-28 — 4 children, "before child 2" = 5 = `len + 1`), so the relation has to
    /// be expressible directly. The caller states the RELATION; GTW computes the line.
    InsertAfterNode {
        node_path: String,
        content: String,
    },
    Delete {
        node_path: String,
    },
}

/// Receipt for a completed edit (Fas 3, docs/GUARDIAN_V2_PLAN.md): proves
/// bytes actually landed on disk and reports how much changed. Finding #14
/// class: a "success" without byte change must be loud, never silent.
#[derive(Debug, Clone, serde::Serialize)]
pub struct EditReceipt {
    pub transaction_id: String,
    /// Disk content re-read and matched the intended content.
    pub verified: bool,
    /// Whole-file content hash differed before vs after.
    pub changed: bool,
    /// Position-aligned byte difference (see count_changed_bytes).
    pub bytes_changed: usize,
    /// B1(a): the node path AFTER the edit, re-resolved from the fresh
    /// tree. Content-replacement keeps the ordinal position, so this is
    /// normally the input path — structural multi-item content is where
    /// it diverges. Sibling paths AFTER the node may shift (B1).
    pub new_node_path: String,
    /// B1(a): content hash of the edited node post-write — the freshness
    /// key for consumers replaying stored paths (compare before trusting).
    pub node_content_hash: String,
}

/// B3 (GTW_RAPPORT_2026-11-01): outline skeleton — named structure only.
/// Comments, use/import statements, attributes and unnamed siblings
/// collapse into a count, so the big-file answer is orientation instead
/// of a 289-row flat dump. `outline=false` keeps the raw everything.
/// Returns (rendered text, visible nodes, collapsed nodes).
pub(crate) fn skeleton_outline(
    tree: &TreeNode,
    max_depth: usize,
    outline: bool,
) -> (String, usize, usize) {
    const NODE_LIMIT: usize = 500;
    // Consecutive siblings that render IDENTICALLY (same type + same name) are
    // shown as a range once the run reaches this length.
    const REPEAT_RUN: usize = 3;

    // The walk's mutable state, so the recursive step takes two arguments
    // instead of eight (the renderer is the same shape in skeleton_subtree).
    struct Walk {
        out: String,
        visible: usize,
        collapsed: usize,
        max_depth: usize,
        outline: bool,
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

    /// Will this node be PRINTED in outline mode at this depth?
    fn printed_at(n: &TreeNode, d: usize, outline: bool) -> bool {
        !outline || d == 0 || n.get_name().is_some()
    }

    /// The rendering key: two siblings with the same (type, name) produce the
    /// same line, so a run of them carries no extra information.
    fn render_key(n: &TreeNode) -> (String, Option<String>) {
        (n.node_type.clone(), n.get_name())
    }

    fn emit(w: &mut Walk, n: &TreeNode, vd: usize) {
        w.visible += 1;
        w.out.push_str(&format!(
            "{}{} [{}] {}\n",
            "  ".repeat(vd),
            n.path,
            n.node_type,
            n.get_name().unwrap_or_default()
        ));
    }

    // OUTLINE DECIDES WHAT TO PRINT, NOT WHERE TO STOP.
    //
    // Measured 2026-11-28 against two independent consumers, both blocked by it:
    //   * Motor2/scripts/commit-build-deploy.sh — 341 lines, ONE visible node.
    //   * GnawRelay/clients/opencode/gnawrelay-client.js — 382 lines, 3 nodes; the
    //     four functions inside `export default Plugin.define({...})` were invisible.
    //
    // Cause: this used to `return` for any node without a name, which also
    // skipped its CHILDREN. Unnamed CONTAINERS therefore hid everything inside
    // them (`export_statement`, bash `function_definition`, `declaration_list`).
    // Scaffolding is not a leaf — collapsing it must not prune what it wraps.
    //
    // So: unnamed nodes are not PRINTED, but the walk continues. `d` stays the RAW
    // depth so `max_depth` keeps the meaning the caller expects; `vd` is the
    // VISIBLE depth, so skipping a container does not leave a phantom indent.
    //
    // AND: a run of IDENTICAL siblings is one fact, not N.
    //
    // Measured 2026-11-29 on real files: 47 % of commit-build-deploy.sh's rows and
    // 46 % of verify-real-session.sh's were runs of >= 3 identical siblings
    // (`[command] say` 32 times, `[command] die` 11 times). Every row costs the
    // reader's context and adds nothing after the first. The range keeps BOTH
    // ENDPOINTS, so every path stays known and any middle node is still reachable
    // with read_node — nothing becomes unreachable, only unlisted.
    fn build(w: &mut Walk, n: &TreeNode, d: usize, vd: usize) {
        if w.visible >= NODE_LIMIT {
            return;
        }
        if w.outline && is_noise(n) {
            w.collapsed += 1;
            return;
        }
        if d > w.max_depth {
            w.collapsed += 1;
            return;
        }
        let printed = printed_at(n, d, w.outline);
        if printed {
            emit(w, n, vd);
            if w.visible >= NODE_LIMIT {
                w.out.push_str("... (limit of 500 nodes reached)\n");
                return;
            }
        } else {
            w.collapsed += 1;
        }
        let child_vd = if printed { vd + 1 } else { vd };
        let child_d = d + 1;

        // Group the children into runs of identical, printable siblings.
        //
        // ONLY IN OUTLINE MODE. `--raw` / `named_only: false` promises the whole
        // dump; summarising there would be a silent lie about what was asked for
        // (the raw_mode_never_compresses_runs test caught that, because the
        // grouping first ran unconditionally). Raw still HAS to walk the
        // children — it just must not group them.
        if !w.outline {
            for c in &n.children {
                build(w, c, child_d, child_vd);
            }
            return;
        }
        let mut i = 0;
        while i < n.children.len() {
            if w.visible >= NODE_LIMIT {
                return;
            }
            let first = &n.children[i];
            let groupable = printed_at(first, child_d, w.outline)
                && child_d <= w.max_depth
                && !(w.outline && is_noise(first));
            let mut end = i + 1;
            if groupable {
                let key = render_key(first);
                while end < n.children.len() {
                    let c = &n.children[end];
                    if !printed_at(c, child_d, w.outline)
                        || child_d > w.max_depth
                        || (w.outline && is_noise(c))
                        || render_key(c) != key
                    {
                        break;
                    }
                    end += 1;
                }
            }
            let run = end - i;
            if groupable && run >= REPEAT_RUN {
                let last = &n.children[end - 1];
                emit(w, first, child_vd);
                w.out.push_str(&format!(
                    "{}... {} more identical [{}] {} ({}..{}) — every address is valid; \
read_node any of them\n",
                    "  ".repeat(child_vd),
                    run - 2,
                    first.node_type,
                    first.get_name().unwrap_or_default(),
                    first.path,
                    last.path
                ));
                emit(w, last, child_vd);
                w.collapsed += run - 2;
                i = end;
                continue;
            }
            for c in &n.children[i..end] {
                build(w, c, child_d, child_vd);
            }
            i = end;
        }
    }

    let mut w = Walk {
        out: String::new(),
        visible: 0,
        collapsed: 0,
        max_depth,
        outline,
    };
    build(&mut w, tree, 0, 0);
    (w.out, w.visible, w.collapsed)
}

/// B2 (GTW_RAPPORT_2026-11-01): partial-replacement detector — if the OLD
/// node's distinctive content ends up AFTER the new content's last line,
/// the edit degraded to insertion (duplicate definitions downstream while
/// the tool reported success). Soundness rules: distinctive = trimmed,
/// ≥ 12 chars (braces/one-liners too generic), absent from the new
/// content AND absent from the original file OUTSIDE the node's span —
/// lines that already lived before/after the node are other code, not
/// remnants. Returns the remnant lines when found.
pub(crate) fn detect_replacement_remnant(
    modified: &str,
    original_source: &str,
    old_content: &str,
    new_content: &str,
    region_start_line: usize,
    node_end_line: usize,
) -> Option<Vec<String>> {
    let new_set: std::collections::HashSet<&str> = new_content
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    // Original lines OUTSIDE the node's own span — other code, never remnants.
    let outside_original: std::collections::HashSet<&str> = original_source
        .lines()
        .enumerate()
        .filter(|(i, _)| *i + 1 < region_start_line || *i + 1 > node_end_line)
        .map(|(_, l)| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    let distinctive: Vec<&str> = old_content
        .lines()
        .map(|l| l.trim())
        .filter(|l| l.len() >= 12 && !new_set.contains(l) && !outside_original.contains(l))
        .collect();
    if distinctive.is_empty() {
        return None;
    }
    let last_new_trim = new_content
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(|l| l.trim().to_string())?;
    let lines: Vec<&str> = modified.lines().collect();
    let start_idx = lines
        .iter()
        .enumerate()
        .skip(region_start_line.saturating_sub(1))
        .find_map(|(i, l)| {
            if l.trim() == last_new_trim {
                Some(i)
            } else {
                None
            }
        })?;
    let remnants: Vec<String> = distinctive
        .iter()
        .filter(|d| lines.iter().skip(start_idx + 1).any(|l| l.trim() == **d))
        .map(|d| (*d).to_string())
        .collect();
    if remnants.is_empty() {
        None
    } else {
        Some(remnants)
    }
}

/// B2-HARDENING (2026-11-16, Motor2-agent — tredje remnant-varianten i
/// GTW_MCP_ISSUE_LOG): span-oberoende duplicate-definition check. B2:s
/// remnant-detektor klassificerar "remnant vs annan kod" med nodens EGNA
/// span — ett degenererat span gör vaken blind exakt när den behövs
/// (skrivaren ärvde samma felaktiga span och sydde tillbaka den gamla
/// kroppen som syskon). Denna kontroll ignorerar span helt: räkna
/// (strukturell förälder, node_type, namn) för definitions-noder i ORIGINAL och
/// MODIFIERAD källa; ett antal som ÖKAT förbi 1 betyder att DENNA editen
/// skapade en dubbel definition — högljudd nekande, inget skrivs.
///
/// Soundness (det som legitimt ska passera):
/// - samma metodnamn i OLIKA impl-block (olika föräldrar → olika nycklar);
/// - omtituleringar/renames (antalet oförändrat);
/// - redan existerande dubbletter (ingen ökning).
///
/// Impl-blocken själva är containrar och EXKLUDERAS ur nyckelmängden
/// (delbara inherent impl-block är laglig Rust; metoderna under dem vaktas
/// som egna defs).
pub(crate) fn check_duplicate_definitions(
    original_tree: &TreeNode,
    modified_tree: &TreeNode,
) -> Result<()> {
    // A definition is an ITEM or a BINDING — never a pattern.
    //
    // The old predicate was substring-based on the node type and matched
    // "struct" inside "tuple_struct_pattern", so two legitimate Some(..)
    // sub-patterns in one match arm looked like a duplicated definition and
    // a valid edit was rejected (reproduced 2026-11-27 from Motor2 Fynd 8;
    // the workaround was to rewrite idiomatic match as nested if-let, i.e.
    // worse code to satisfy a wrong check).
    //
    // Two independent guards, because either alone can regress:
    //   1. an explicit ALLOW-LIST of declaration node types (not substrings);
    //   2. a PATTERN deny-list, so a future grammar that names a pattern
    //      something struct-like still cannot reach the counting below.
    const DECLARATION_TYPES: &[&str] = &[
        "function_item",
        "function_definition",
        "method_definition",
        "method_declaration",
        "constructor_declaration",
        "struct_item",
        "enum_item",
        "trait_item",
        "interface_declaration",
        "class_declaration",
        "class_definition",
        "type_item",
        "union_item",
        "mod_item",
        "macro_definition",
        "const_item",
        "static_item",
        // NOTE: `let_declaration` is deliberately ABSENT.
        //
        // Measured 2026-11-27: a struct rewrite was refused with
        // "let_declaration doc ×3". Shadowing (`let v = 1; let v = v + 1;`) is
        // legal in every language whose AST we call `let_declaration`, and plain
        // shadowing is not a symbol-table ambiguity at all — the outer binding is
        // no longer reachable by that name, by definition. Counting bindings made
        // ordinary code unfixable (the same class as the tuple_struct_pattern
        // false positive: a guard that rejects valid code teaches agents to work
        // around it). A NAME CLASH between real items is what this guard is for,
        // and that is covered by the item types above.
    ];
    fn is_pattern_type(t: &str) -> bool {
        t.contains("pattern") || t.starts_with("match_") || t == "binding_pattern"
    }

    // The ancestor chain that identifies WHERE a definition lives.
    //
    // A positional path (`10.2`, `21.2`) moves when ANY earlier sibling is added,
    // removed or resized — and then a pre-existing, legitimate pair of definitions
    // reads as newly created (measured 2026-11-27: two cfg-gated
    // `expected_model_id` functions blocked a struct rewrite that touched
    // neither). Types plus the container's own name do not move.
    fn chain_key(chain: &[(String, Option<String>)]) -> String {
        chain
            .iter()
            .map(|(ty, name)| match name {
                Some(n) if !n.is_empty() => format!("{ty}:{n}"),
                _ => ty.clone(),
            })
            .collect::<Vec<_>>()
            .join("/")
    }

    fn collect(
        n: &TreeNode,
        chain: &mut Vec<(String, Option<String>)>,
        out: &mut std::collections::HashMap<(String, String, String), usize>,
    ) {
        let t = n.node_type.as_str();
        let is_def = DECLARATION_TYPES.contains(&t)
            && !is_pattern_type(t)
            // impl blocks are containers, excluded on purpose (inherent impls
            // may legally repeat; their methods are guarded individually).
            && !t.contains("impl")
            // attributes may repeat freely (a #[derive(..)] on two items).
            && !t.contains("attribute");
        if is_def {
            if let Some(name) = n.get_name() {
                if !name.is_empty() {
                    *out.entry((chain_key(chain), n.node_type.clone(), name))
                        .or_insert(0) += 1;
                }
            }
        }
        // Push a CONTEXT frame for containers so a definition knows its home.
        // Only nodes that can hold definitions need a frame; pushing every leaf
        // would make the chain depend on expression shape, which is the same
        // instability in a new place.
        let is_container = is_def
            || t.contains("impl")
            || t == "source_file"
            || t.ends_with("_list")
            || t.ends_with("_body")
            || t.ends_with("_block");
        if is_container {
            chain.push((n.node_type.clone(), n.get_name()));
        }
        for c in &n.children {
            collect(c, chain, out);
        }
        if is_container {
            chain.pop();
        }
    }

    let mut original: std::collections::HashMap<(String, String, String), usize> =
        std::collections::HashMap::new();
    let mut modified: std::collections::HashMap<(String, String, String), usize> =
        std::collections::HashMap::new();
    collect(original_tree, &mut Vec::new(), &mut original);
    collect(modified_tree, &mut Vec::new(), &mut modified);

    // Which occurrences of each name carry a distinguishing `#[cfg(...)]`?
    //
    // This is BASELINE-INDEPENDENT, and that is the whole point: it answers "is
    // this repetition distinguishable at all?", not "did it exist before?". A
    // truncated original cannot testify about history (measured 2026-11-27: a
    // 15-line remnant made every legal `#[cfg]` pair read as newly created and
    // blocked a byte-identical restore), but it does not stop the MODIFIED file
    // from showing whether its two `pick` functions can coexist.
    const DECLARATION_TYPES_REF: &[&str] = &[
        "function_item",
        "function_definition",
        "method_definition",
        "method_declaration",
        "constructor_declaration",
        "struct_item",
        "enum_item",
        "trait_item",
        "interface_declaration",
        "class_declaration",
        "class_definition",
        "type_item",
        "union_item",
        "mod_item",
        "macro_definition",
        "const_item",
        "static_item",
    ];

    // Direct sibling walk: inside each container, collect each declaration's
    // ATTACHED cfg CONDITIONS (attributes are preceding siblings in tree-sitter).
    fn scan_container(
        container: &TreeNode,
        chain: &mut Vec<(String, Option<String>)>,
        out: &mut std::collections::HashMap<(String, String, String), Vec<Vec<CfgCondition>>>,
    ) {
        fn chain_key(chain: &[(String, Option<String>)]) -> String {
            chain
                .iter()
                .map(|(ty, name)| match name {
                    Some(x) if !x.is_empty() => format!("{ty}:{x}"),
                    _ => ty.clone(),
                })
                .collect::<Vec<_>>()
                .join("/")
        }
        // Mirror `collect` exactly: a container pushes ITS OWN frame before its
        // children are keyed, or the two maps disagree on the top-level key.
        chain.push((container.node_type.clone(), container.get_name()));
        let mut preceding_attrs: Vec<String> = Vec::new();
        for child in &container.children {
            if child.node_type.contains("attribute") {
                preceding_attrs.push(child.content.clone());
                continue;
            }
            let conditions = cfg_conditions(&preceding_attrs);
            preceding_attrs.clear();
            if DECLARATION_TYPES_REF.contains(&child.node_type.as_str()) {
                if let Some(name) = child.get_name() {
                    if !name.is_empty() {
                        let key = (chain_key(chain), child.node_type.clone(), name);
                        out.entry(key).or_default().push(conditions);
                    }
                }
            }
            let nt = child.node_type.as_str();
            let is_container = DECLARATION_TYPES_REF.contains(&nt)
                || nt.contains("impl")
                || nt == "source_file"
                || nt.ends_with("_list")
                || nt.ends_with("_body")
                || nt.ends_with("_block");
            if is_container {
                scan_container(child, chain, out);
            }
        }
        chain.pop();
    }
    let mut occurrences: std::collections::HashMap<
        (String, String, String),
        Vec<Vec<CfgCondition>>,
    > = std::collections::HashMap::new();
    let mut scan_chain: Vec<(String, Option<String>)> = Vec::new();
    scan_container(modified_tree, &mut scan_chain, &mut occurrences);

    let mut genuine: Vec<String> = Vec::new();
    let mut indeterminate: Vec<String> = Vec::new();
    let mut excused: Vec<String> = Vec::new();
    let mut preexisting: Vec<String> = Vec::new();

    for (key, m_count) in &modified {
        if *m_count <= 1 {
            continue;
        }
        let conds = occurrences.get(key).cloned().unwrap_or_default();
        let o_count = original.get(key).copied().unwrap_or(0);
        let increased = *m_count > o_count;
        let label = format!("{} {} {} x{}", key.0, key.1, key.2, m_count);

        // PAIRWISE coexistence, not a count of cfg attributes.
        //
        // "both carry a cfg" proves nothing: the SAME feature twice, or two
        // independent features enabled together, is E0428 (measured against
        // rustc 2026-11-27). Only a NEGATION PAIR is provably disjoint.
        let mut any_collide = false;
        let mut any_unknown = false;
        for i in 0..conds.len() {
            for j in (i + 1)..conds.len() {
                for a in &conds[i] {
                    for b in &conds[j] {
                        match can_coexist(a, b) {
                            Some(false) => {}
                            Some(true) => any_collide = true,
                            None => any_unknown = true,
                        }
                    }
                }
            }
        }

        let kind = if any_collide {
            RepetitionKind::Genuine
        } else if any_unknown {
            RepetitionKind::Indeterminate
        } else {
            RepetitionKind::Guarded
        };

        if kind == RepetitionKind::Guarded {
            excused.push(format!(
                "{label} (every pair is a negation pair - cannot both be active)"
            ));
        } else if !increased {
            preexisting.push(format!(
                "{label} ({}, predates this edit: {o_count} before)",
                kind.as_str()
            ));
        } else if kind == RepetitionKind::Genuine {
            genuine.push(format!(
                "{label} (conditions can be active together - a compiler rejects this)"
            ));
        } else {
            indeterminate.push(format!(
                "{label} ({m_count} occurrences whose cfg conditions could hold at the same time - GTW cannot resolve the feature set)"
            ));
        }
    }
    // VERDICT, by severity:
    //   genuine       -> refuse. A compiler rejects this whatever the history.
    //   indeterminate -> refuse, but SAY the basis is insufficient rather than
    //                    pretending a duplicate was proven.
    //   excused       -> allow. Every occurrence is cfg-guarded, which rustc
    //                    accepts; reporting it would block legal cfg pairs.
    if !genuine.is_empty() || !indeterminate.is_empty() {
        genuine.sort();
        indeterminate.sort();
        let mut msg = String::from(
            "DUPLICATE DEFINITION detected: this edit leaves repeated definitions in \
             the same container. Nothing written.",
        );
        if !genuine.is_empty() {
            msg.push_str(&format!(
                "\n  GENUINE (no #[cfg] on any occurrence — a compiler rejects this \
                 regardless of what the file contained before): {}",
                genuine.join("; ")
            ));
        }
        if !indeterminate.is_empty() {
            msg.push_str(&format!(
                "\n  INSUFFICIENT BASIS (some occurrences guarded, some not — legal only \
                 for specific feature sets, which this file cannot prove): {}. Add a \
                 #[cfg] to every occurrence if the repetition is intended, or remove one.",
                indeterminate.join("; ")
            ));
        }
        if !excused.is_empty() {
            msg.push_str(&format!(
                "\n  Allowed (every occurrence under #[cfg]): {}",
                excused.join("; ")
            ));
        }
        anyhow::bail!(msg);
    }
    if !excused.is_empty() {
        // Not silence: an agent should know a repetition exists and why it passed.
        eprintln!(
            "gnawtreewriter: repeated definition(s) allowed — every occurrence is \
             #[cfg]-guarded, which rustc accepts: {}",
            excused.join("; ")
        );
    }
    if !preexisting.is_empty() {
        // Reported, never silently tolerated, and never blamed on this edit.
        eprintln!(
            "gnawtreewriter: PRE-EXISTING repeated definition(s) in this file — NOT \
             caused by this edit and not blocking it: {}. Fix them separately; they \
             make the symbol table ambiguous.",
            preexisting.join("; ")
        );
    }
    Ok(())
}

/// E_DUPLICATE_ATTRIBUTE (dogfood finding 2026-11-10): when the lines
/// directly above the target node are attributes (`#[...]`) and the
/// replacement content re-includes the SAME attribute line, the write
/// stacks a second copy. Valid Rust — the syntax gate cannot see it — but
/// doubled behaviour (a doubled `#[test]` registers the test twice: the
/// diagnostic-round trap this guard exists to kill). Loud rejection,
/// nothing written. The fix is mechanical: node content starts at the
/// item — attributes live OUTSIDE the node, so drop them from the
/// replacement. Attributes are scanned upward while they are directly
/// adjacent; a doc comment or blank line stops the scan (conservative —
/// attribute-above-doc layouts are missed rather than false-positived).
pub(crate) fn check_duplicate_attribute_above(
    source_lines: &[&str],
    node_start_line: usize,
    new_content: &str,
) -> Result<()> {
    let mut attr_above: Vec<String> = Vec::new();
    let mut idx = node_start_line.saturating_sub(2);
    loop {
        if idx >= source_lines.len() {
            break;
        }
        let trimmed = source_lines[idx].trim();
        if trimmed.starts_with("#[") {
            attr_above.push(trimmed.to_string());
            if idx == 0 {
                break;
            }
            idx -= 1;
        } else {
            break;
        }
    }
    if attr_above.is_empty() {
        return Ok(());
    }
    let first_new = new_content.lines().map(str::trim).find(|l| !l.is_empty());
    if let Some(first_new) = first_new {
        if attr_above.iter().any(|a| a == first_new) {
            anyhow::bail!(
                "DUPLICATE ATTRIBUTE: the replacement content re-includes '{}' which is                  already attached directly above the target node — writing it would stack                  a second copy (valid syntax, doubled behaviour, e.g. a doubled #[test]                  registers the test twice). Nothing written — E_DUPLICATE_ATTRIBUTE                  (dogfood finding 2026-11-10). Fix: node content starts at the item;                  attributes live OUTSIDE the node — drop the attribute line from the                  replacement.",
                first_new
            );
        }
    }
    Ok(())
}

/// Comments are LEAVES in this tree, whatever the grammar says.
///
/// `tree-sitter-rust` 0.21 → 0.24 (bumped in 0.25.0) started giving
/// `line_comment` children: `outer_doc_comment_marker` and `doc_comment`, plus
/// the literal `//` / `/` tokens. That silently reshaped what consumers walk:
/// in a flat node list the entry immediately BEFORE a function became a
/// grandchild (`1.2 [doc_comment]`) instead of the sibling `1 [line_comment]`,
/// so a consumer scanning backwards for attached comments — and verifying
/// siblinghood via the parent path — stopped finding them. Measured effect:
/// Motor2's `delete_node` left the doc comment on disk after a successful
/// delete (FEEDBACK_FRAN_MOTOR2_2026-11-12 §1).
///
/// The internals of a comment carry no tree value (nobody edits `//` as a
/// node), and one rule here beats teaching every consumer about every grammar
/// bump: comments stay single nodes with one path and one line range.
fn flatten_comment_children(node: &mut TreeNode) {
    if node.node_type.contains("comment") {
        node.children.clear();
        return;
    }
    for child in &mut node.children {
        flatten_comment_children(child);
    }
}

/// Strip blank lines that TRAIL a node's text, keeping exactly the final
/// newline that terminates its last non-blank line.
///
/// WHY (measured 2026-11-27 on a real `docs/fardplan.md` reorder): a Markdown
/// section's tree-sitter span swallows the blank line that separates it from the
/// next section, so the node's content ends in `text\n\n\n` instead of
/// `text\n\n`. That is not the node's text — it is the BOUNDARY to the next
/// node, and `edit_node_at_path` already treats it that way when it writes
/// (it pushes trailing blank lines back outside the replaced region).
///
/// Handing the swallowed blank line to a caller made the documented
/// `read_node -> quick_replace(block -> "")` sequence delete the separator
/// together with the section:
///
/// ```text
/// ---
/// ## Etapp 20          <- the blank line between them was gone
/// ```
///
/// The document still parsed, so no gate could object. Trimming here (and
/// using `GnawTreeWriter::show_node_raw` when the text is going to be
/// REINSERTED) keeps the read contract and the write contract from disagreeing.
///
/// A node with no trailing blank lines is returned unchanged, so code nodes
/// (`fn f() {}\n`) are byte-identical to before — only prose-like spans that
/// swallowed a separator differ.
fn trim_trailing_blank_lines(content: &str) -> String {
    if !content.ends_with('\n') {
        // No line structure to trim; a node that ends mid-line is returned as-is.
        return content.to_string();
    }
    // Find the end of the last NON-blank line, then keep its terminator.
    let without_trailing_lines = content.trim_end_matches(['\n', '\r']);
    if without_trailing_lines.is_empty() {
        // The node is nothing but blank lines — no text to preserve.
        return content.to_string();
    }
    if !content[without_trailing_lines.len()..].contains('\n') {
        return content.to_string();
    }
    let terminator = if content.ends_with("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut out = without_trailing_lines.to_string();
    out.push_str(terminator);
    out
}

impl GnawTreeWriter {
    pub fn new(file_path: &str) -> Result<Self> {
        Self::new_with_boundary(file_path, None)
    }

    /// Boundary-aware constructor (2026-11-04, "en bas").
    ///
    /// The transaction log — and therefore the backups and the session marker —
    /// is anchored at the caller's workspace root, and discovery NEVER walks
    /// above it. Without a boundary the legacy discovery applies, so CLI/editor
    /// callers keep today's behaviour.
    pub fn new_with_boundary(file_path: &str, boundary: Option<&Path>) -> Result<Self> {
        let path = Path::new(file_path);
        let source_code =
            fs::read_to_string(path).context(format!("Failed to read file: {}", file_path))?;

        let parser = get_parser(path)?;
        let mut tree = parser.parse(&source_code)?;
        flatten_comment_children(&mut tree);

        // Initialize transaction log for the project root
        // Use find_project_root to ensure we log to the correct centralized location
        let project_root = find_project_root_in(path, boundary);
        let transaction_log = TransactionLog::load(project_root)?;

        Ok(Self {
            file_path: file_path.to_string(),
            source_code,
            tree,
            transaction_log,
            last_backup: None,
            last_transaction_id: None,
            last_receipt: None,
            last_verdict: None,
            last_impact: None,
            last_insert_note: None,
            attribution: crate::core::attribution::process_attribution(),
            role_change_allowed: false,
        })
    }

    /// Read-path constructor (partial-grace): like `new`, but uses the
    /// parser's `parse_lenient` — a localized syntax error yields a
    /// PARTIAL tree plus the warning instead of refusing the file. Only
    /// read-only MCP tools (analyze/skeleton/list/read) opt in; editors
    /// (`new` + edit/insert/quick-replace) stay strict. Parsers without
    /// a lenient override behave exactly like `new`.
    pub fn new_lenient(file_path: &str) -> Result<(Self, Option<crate::parser::SyntaxError>)> {
        Self::new_lenient_with_boundary(file_path, None)
    }

    /// Boundary-aware read-path constructor — same contract as
    /// `new_with_boundary`: the transaction log/marker never escapes the
    /// caller's workspace root.
    pub fn new_lenient_with_boundary(
        file_path: &str,
        boundary: Option<&Path>,
    ) -> Result<(Self, Option<crate::parser::SyntaxError>)> {
        let path = Path::new(file_path);
        let source_code =
            fs::read_to_string(path).context(format!("Failed to read file: {}", file_path))?;

        let parser = get_parser(path)?;
        let (tree_result, warning) = parser.parse_lenient(&source_code);
        let mut tree = tree_result?;
        flatten_comment_children(&mut tree);

        let project_root = find_project_root_in(path, boundary);
        let transaction_log = TransactionLog::load(project_root)?;

        Ok((
            Self {
                file_path: file_path.to_string(),
                source_code,
                tree,
                transaction_log,
                last_backup: None,
                last_transaction_id: None,
                last_receipt: None,
                last_verdict: None,
                last_impact: None,
                last_insert_note: None,
                attribution: crate::core::attribution::Attribution::default(),
                role_change_allowed: false,
            },
            warning,
        ))
    }

    /// Senast skapade backup-sökväg (None om ingen edit skett).
    /// Exponerar backup-id:t som motor2-gtw behöver (spec-gtw-backup-id.md).
    pub fn last_backup_path(&self) -> Option<PathBuf> {
        self.last_backup.clone()
    }

    /// Receipt (Phase 10): id of the last transaction this writer logged —
    /// None if nothing went through edit().
    pub fn last_transaction_id(&self) -> Option<String> {
        self.last_transaction_id.clone()
    }

    /// Receipt of the last completed edit (Fas 3, docs/GUARDIAN_V2_PLAN.md).
    /// None until a successful edit() ran. MCP callers attach this to edit
    /// responses so agents can verify bytes landed (breaks no-op loops).
    pub fn last_edit_receipt(&self) -> Option<&EditReceipt> {
        self.last_receipt.as_ref()
    }

    /// Structured rejection verdict (Fas 5.1, docs/GUARDIAN_V2_PLAN.md):
    /// findings + suggestions for the last rejected edit. None while the
    /// last edit() succeeded. MCP edit responses attach this as
    /// `edit_verdict` so agents get machine-readable next steps.
    pub fn last_edit_verdict(&self) -> Option<&serde_json::Value> {
        self.last_verdict.as_ref()
    }

    fn set_verdict(
        &mut self,
        level: &str,
        score: f32,
        findings: Vec<serde_json::Value>,
        suggestions: Vec<String>,
    ) {
        self.last_verdict = Some(crate::core::verdict_json(
            level,
            score,
            findings,
            suggestions,
        ));
    }

    /// Fas 4: impact report for the last edit (changed signature with
    /// known callers), or None when the edit did not change a signature,
    /// was rejected, or the index is missing.
    pub fn last_edit_impact(&self) -> Option<&serde_json::Value> {
        self.last_impact.as_ref()
    }

    /// A fact about the last edit the caller must not have to infer from the
    /// diff — today: an insert position that was clamped to append because it
    /// exceeded the parent's child slots.
    ///
    /// `None` when the last edit honoured its request. Surfaces should print it
    /// on SUCCESS, because a silent clamp is a wrong-spot write that looks
    /// exactly like a precise one.
    pub fn last_insert_note(&self) -> Option<&str> {
        self.last_insert_note.as_deref()
    }

    /// Store a v2 blob for ARBITRARY content and return its basename.
    ///
    /// The pre-edit blob cannot cover the NEWEST state (owner's rule #3: a hash
    /// is not storage). Writing the post-edit state gives the head a content
    /// source that can be read back and re-hashed, so a file clobbered by
    /// another tool — or by a destructive experiment — is still recoverable.
    ///
    /// Same directory and JSON shape as `create_backup` (v2: source only), so
    /// the existing reader (`backup::parse_backup_file`, `find_backup_by_hash`)
    /// resolves these blobs too.
    pub(crate) fn store_content_blob(&self, content: &str) -> Result<String> {
        let project_root = find_project_root(Path::new(&self.file_path));
        crate::core::backup::write_after_blob(&project_root, &self.file_path, content)
    }

    /// Declare who is involved in this writer's changes. Merged with whatever
    /// the write path itself knows (mechanism), so a caller cannot claim a
    /// different code path than the one that ran.
    pub fn set_attribution(&mut self, attribution: crate::core::attribution::Attribution) {
        self.attribution = attribution;
    }

    pub fn attribution(&self) -> &crate::core::attribution::Attribution {
        &self.attribution
    }

    pub(crate) fn create_backup(&mut self) -> Result<PathBuf> {
        let timestamp = Utc::now().format("%Y%m%dT%H%M%S%3f");
        // v3 (2026-11-19): the name carries the content hash AND the mangled
        // original path, so a lookup costs one directory listing and ZERO
        // content reads. Two measured defects in the old name:
        //   1. <basename>_backup_<ts>.json collided: two files named mod.rs
        //      edited within the same millisecond wrote the SAME filename and
        //      the second overwrote the first (silent history loss).
        //   2. find_backup_by_hash had to open and HASH every backup in the
        //      directory - 3m21s for two undos at 1147 files (measured).
        // The hash is calculate_content_hash, the SAME function the
        // transaction log uses for before_hash, so name and log agree by
        // construction. It is still DefaultHasher (unstable across Rust
        // versions) - unifying it with the store MD5 is step 1 of
        // docs/HISTORY_STORAGE_DESIGN.md and is NOT this change.
        let content_hash = crate::core::transaction_log::calculate_content_hash(&self.source_code);
        let mangled = crate::core::backup::mangle_path_for_name(&self.file_path);
        let backup_name = format!("{mangled}_backup_{content_hash}_{timestamp}.json");

        // Backup should also be in project root to avoid scattering
        let project_root = find_project_root(Path::new(&self.file_path));
        let backup_dir = project_root.join(".gnawtreewriter_backups");

        fs::create_dir_all(&backup_dir)?;

        let backup_path = backup_dir.join(&backup_name);

        // v2 (2026-11-12): the AST is deliberately NOT stored.
        //
        // It is derivable by parsing source_code, and it measured 15.31 of
        // 15.45 GiB (99.1%) of every backup ever written here - a frozen claim
        // about what a PAST parser said, read by TODAY extractor. Readers
        // only ever used source_code (undo_redo.rs:953, backup.rs:93/169),
        // so v1 blobs (with "tree") remain readable byte for byte.
        // Measured and argued in docs/BACKUP_STORAGE_AND_TIME_TRAVEL.md.
        let backup_data = serde_json::json!({
            "format": "gtw-backup-v3",
            "file_path": self.file_path,
            "content_hash": content_hash,
            "hash_scheme": HASH_SCHEME_MD5,
            "timestamp": Utc::now().to_rfc3339(),
            "source_code": self.source_code
        });
        fs::write(&backup_path, serde_json::to_string_pretty(&backup_data)?)
            .context(format!("Failed to write backup: {}", backup_path.display()))?;

        // Spec-gtw-backup-id.md (Vag A): spara sokvagen sa last_backup_path()
        // kan exponera backup-id:t for motor2-gtw (work_unit -> gtw_backup).
        self.last_backup = Some(backup_path.clone());

        Ok(backup_path)
    }

    pub fn analyze(&self) -> &TreeNode {
        &self.tree
    }

    /// The node's source text AS AN AGENT READS IT.
    ///
    /// Trailing blank lines belong to the BOUNDARY between this node and the
    /// next one, not to the node — the same rule `edit_node` applies when it
    /// writes (they stay in the document; see the TRAILING BLANK LINES ARE
    /// SEPARATORS note in `edit_node_at_path`).
    ///
    /// WHY THIS IS NOT COSMETIC (measured 2026-11-27 on a real `docs/fardplan.md`
    /// reorder): a Markdown section's tree-sitter span swallows the blank line
    /// that separates it from the next section. `quick_replace` locates its
    /// anchor by exact substring, so the documented `read_node ->
    /// quick_replace(block -> "")` sequence matched the swallowed blank line
    /// too and DELETED the separator:
    ///
    /// ```text
    /// ---
    /// ## Etapp 20          <- the blank line between them was gone
    /// ```
    ///
    /// The result still parses, so no gate saw it. Measured on the real
    /// 1101-line file: raw content ate the separator, content trimmed to one
    /// terminal newline kept it.
    ///
    /// Use [`Self::show_node_raw`] when the text will be REINSERTED — there the
    /// trailing blank line is the separator the DESTINATION needs, and trimming
    /// it would glue the moved block onto the next heading.
    pub fn show_node(&self, node_path: &str) -> Result<String> {
        let node = self
            .resolve_path(node_path)
            .context(format!("Node not found: {}", node_path))?;
        Ok(trim_trailing_blank_lines(&node.content))
    }

    /// The node's source text BYTE-EXACT — trailing blank lines included.
    ///
    /// The WRITE-side twin of `show_node`: a block that is about to be inserted
    /// somewhere else must carry the blank line that separated it from its
    /// neighbour, or the insert lands flush against the next heading. Measured
    /// 2026-11-27: inserting a section whose trailing blank line had been
    /// trimmed produced `Moved body.## 3.16 Sixteen` — two headings glued on one
    /// line — while the same insert with the blank line kept them apart.
    ///
    /// Callers: `move_node` (MCP + CLI) and anything else that reinserts.
    pub fn show_node_raw(&self, node_path: &str) -> Result<String> {
        let node = self
            .resolve_path(node_path)
            .context(format!("Node not found: {}", node_path))?;
        Ok(node.content.clone())
    }

    /// Number of nodes in the parsed tree — a STRUCTURE measurement.
    ///
    /// Measurement kinds are kept apart on purpose (2026-11-11): GTW measures
    /// structure (does it parse, which nodes exist, how many); behaviour is
    /// reported by the agent; appearance is nobody's to judge. `experiment`
    /// depends on this split, so the counter lives here rather than in it.
    pub fn node_count(&self) -> usize {
        fn count(node: &TreeNode) -> usize {
            1 + node.children.iter().map(count).sum::<usize>()
        }
        count(&self.tree)
    }

    /// Does a node exist at this dot-path? Structural fact, no content read —
    /// safe to call after a destructive change to see what survived.
    pub fn node_exists(&self, node_path: &str) -> bool {
        self.resolve_path(node_path).is_some()
    }

    /// B1(b): declare the expected identity of the node at `node_path`
    /// BEFORE editing — a mismatch rejects with "PATH STALE" instead of
    /// writing the wrong node. Paths are positional (B1,
    /// GTW_RAPPORT_2026-11-01): they invalidate after every structural
    /// edit, so callers replaying stored paths MUST verify first.
    /// `expect_name` compares the node's identifier, `expect_kind` the
    /// raw tree-sitter kind (e.g. "function_item", "struct_item").
    pub fn expect_node(
        &self,
        node_path: &str,
        expect_name: Option<&str>,
        expect_kind: Option<&str>,
    ) -> Result<()> {
        // Canonical resolver: numeric dot-paths AND @kind:name anchors.
        // Anchors are self-validating (resolved BY name) — the stale-path
        // guard matters for positional paths, which is exactly what the
        // callers replaying stored paths use.
        let node = self.resolve_path(node_path).ok_or_else(|| {
            anyhow::anyhow!(
                "Node not found at path: {} — node paths are positional and invalidate after structural edits; re-run search_nodes.",
                node_path
            )
        })?;
        let name = node.get_name().unwrap_or_default();
        if let Some(want) = expect_name {
            if name != want {
                anyhow::bail!(
                    "PATH STALE: node at path {} is '{}' (kind '{}'), expected name '{}'. Node paths are positional and invalidate after structural edits — re-run search_nodes and retry with the fresh path.",
                    node_path,
                    name,
                    node.node_type,
                    want
                );
            }
        }
        if let Some(want) = expect_kind {
            if node.node_type != want {
                anyhow::bail!(
                    "PATH STALE: node at path {} has kind '{}', expected kind '{}'. Re-run search_nodes and retry with the fresh path.",
                    node_path,
                    node.node_type,
                    want
                );
            }
        }
        Ok(())
    }

    // Test indent insert
    pub fn edit(&mut self, operation: EditOperation, force: bool) -> Result<()> {
        // Calculate before hash
        let before_hash = calculate_content_hash(&self.source_code);
        let pre_edit_source = self.source_code.clone();
        self.last_verdict = None;
        self.last_impact = None;
        self.last_insert_note = None;
        // A guard INSIDE the module reads this instead of taking `force` as a
        // parameter: the structural-role check must refuse an accidental role change
        // and allow a deliberate one (owner point, 2026-11-28).
        self.role_change_allowed = force;

        // J1 (2026-11-08, rapport 2026-11-05): JSON redigeras SEMANTISKT —
        // den legacy-JSON-parsern är positionsblind (alla noder rad 1..1,
        // kolumn 0), så edit_node_at_path:s rad-splicing kan aldrig fungera
        // för JSON (båda citat-formerna nekades: "expected ident" med rå
        // text, "trailing characters" med citerad). Värde-nivån är rätt
        // abstraktion för JSON: navigera nod-pathen, ersätt värdet,
        // re-serialisera hela dokumentet (pretty 2-space; preserve_order
        // håller nyckelordningen).
        let is_json = self.is_json_document();

        // B1(a): the receipt carries the addressed path — consumers diff
        // intent (expect) vs outcome (new path + hash).
        let target_for_receipt = match &operation {
            EditOperation::Edit { node_path, .. } => Some(node_path.clone()),
            EditOperation::Delete { node_path } => Some(node_path.clone()),
            _ => None,
        };

        let modified_code = match &operation {
            EditOperation::Edit { node_path, content } => {
                let resolved = self
                    .resolve_path(node_path)
                    .context(format!("Could not resolve node path: {}", node_path))?;
                let resolved_path = resolved.path.clone();
                let resolved_content = resolved.content.clone();
                // A REPLACEMENT MANY TIMES THE NODE IS ALMOST ALWAYS THE WRONG PATH
                // (owner point: the lost sibling attributes — attributed by
                // measurement, 2026-11-27).
                //
                // Measured: replacing a function preserves its #[test] whether or not
                // the content repeats it. The loss came from passing the WHOLE FILE as
                // the content of a NESTED node: `edit 0.2.2 <whole file>` returned 0 and
                // wrote a nested, duplicated, NON-COMPILING file while reporting
                // "applied & verified on disk".
                //
                // That shape is detectable without a compiler: content 8x the node size
                // (and over 400 chars) is a wrong-path signature. Refusing it names the
                // mistake instead of leaving the agent to rediscover it. `force` still
                // allows a deliberate large replacement such as a stub becoming an
                // implementation.
                if !force {
                    let node_chars = resolved_content.chars().count().max(1);
                    let new_chars = content.chars().count();
                    // Two independent signals, because neither alone fits small files:
                    // SIZE (>=4x and over 200 chars) and SPAN (the replacement is a
                    // multi-line block while the node is a single line). Measured: a
                    // 126-char file sent for a 41-char node is only 3x, so a pure ratio
                    // missed it; the SPAN signal catches exactly that shape.
                    let node_lines = resolved_content.lines().count().max(1);
                    let new_lines = content.lines().count();
                    let far_larger = new_chars > node_chars.saturating_mul(4) && new_chars > 200;
                    let spans_far_more = new_lines > node_lines.saturating_mul(3) && new_lines > 4;
                    if far_larger || spans_far_more {
                        anyhow::bail!(
                            "REFUSING a replacement {}x larger than the node it replaces \
                             ({} vs {} chars): that is almost always the wrong path — content \
                             written for the FILE was sent for a NESTED node. Nothing written. \
                             Use `locate`/`read_node` to confirm which node this path addresses; \
                             if the large replacement is deliberate, resend with force and say why.",
                            new_chars / node_chars,
                            new_chars,
                            node_chars
                        );
                    }
                }
                if resolved_content == *content {
                    self.set_verdict(
                        "notice",
                        1.0,
                        vec![serde_json::json!({
                            "rule": "no_op",
                            "severity": "warning",
                            "message": "edit was a NO-OP (0 bytes would change)"
                        })],
                        vec![
                            "Verify the node path and the intended change".to_string(),
                            "Use preview_edit to inspect the target node".to_string(),
                        ],
                    );
                    // T4 (issue log 2026-10-19): a NO-OP is a successful
                    // edit that changed nothing — Ok + changed=false, not
                    // an Err. Callers branch on the receipt; the verdict
                    // and the history row still tell the story. (The MCP
                    // edit_node tool already shielded its users via the
                    // idempotent-retry path — this harmonizes CLI,
                    // library and batch flows with that behavior.)
                    let transaction_id = self.transaction_log.log_transaction(
                        OperationType::Edit,
                        PathBuf::from(&self.file_path),
                        Some(resolved_path.clone()),
                        Some(resolved_content.clone()),
                        Some(resolved_content.clone()),
                        "NO-OP (identical content) — nothing written".to_string(),
                        HashMap::new(),
                    )?;
                    self.last_transaction_id = Some(transaction_id.clone());
                    self.last_receipt = Some(EditReceipt {
                        transaction_id,
                        verified: true,
                        changed: false,
                        bytes_changed: 0,
                        new_node_path: resolved_path.clone(),
                        node_content_hash: crate::core::transaction_log::calculate_content_hash(
                            &resolved_content,
                        ),
                    });
                    return Ok(());
                }
                if is_json {
                    self.json_semantic_edit(&resolved.path, content)?
                } else {
                    self.edit_node_at_path(&resolved.path, content)?
                }
            }
            EditOperation::Insert {
                parent_path,
                position,
                content,
            } => {
                let resolved = self
                    .resolve_path(parent_path)
                    .context(format!("Could not resolve parent path: {}", parent_path))?;
                // Record a clamped position as a FACT OF THE ANSWER, not just an
                // eprintln the caller never sees (measured 2026-11-27: an insert
                // at position 8 of a 6-child parent landed at the end of the file
                // and answered `Content inserted.` — the only clue was the diff).
                // The clamp itself is unchanged: see the `idx > children.len()`
                // guard's note for why the bound is not relaxed.
                let resolved_path = resolved.path.clone();
                let clamp_note = if *position >= 3 {
                    let child_count = resolved.children.len();
                    let parent_node_type = resolved.node_type.clone();
                    if !resolved.children.is_empty() && *position > child_count {
                        Some(format!(
                            "position {position} exceeds the {child_count} child slot(s) of \
                             {parent_path} [{parent_node_type}] — inserted at the END of it \
                             instead. Read the diff: the content did NOT land where the \
                             position suggested."
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                };
                self.last_insert_note = clamp_note;
                self.insert_node_at_path(&resolved_path, *position, content)?
            }
            EditOperation::InsertAfterNode { node_path, content } => {
                let resolved = self
                    .resolve_path(node_path)
                    .context(format!("Could not resolve anchor path: {}", node_path))?;
                let (new_source, landed_line, anchor_type) =
                    self.insert_after_node_at_path(&resolved.path, content)?;
                // Record where it actually landed so the caller can verify the placement
                // against its intent — the transaction log records THAT an edit happened,
                // not that it matched the requested relation.
                self.last_insert_note = Some(format!(
                    "inserted as a sibling AFTER {} [{}] — content starts on line {}",
                    resolved.path, anchor_type, landed_line
                ));
                new_source
            }
            EditOperation::Delete { node_path } => {
                let resolved = self
                    .resolve_path(node_path)
                    .context(format!("Could not resolve node path: {}", node_path))?;
                self.delete_node_at_path(&resolved.path)?
            }
            EditOperation::Clone {
                source_path,
                target_path,
                target_node,
            } => {
                // Clone is handled in CLI layer, not in core edit
                let _ = (source_path, target_path, target_node);
                return Err(anyhow::anyhow!(
                    "Clone operation should be handled in CLI layer"
                ));
            }
        };

        // GUARDIAN INTEGRITY CHECK: Analyze the impact of the change
        if let EditOperation::Edit { node_path, content } = &operation {
            if !force {
                let resolved = self
                    .resolve_path(node_path)
                    .context("Guardian could not resolve node")?;
                let guardian = crate::core::guardian::GuardianEngine::new();
                let ext = Path::new(&self.file_path)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("");
                let report = guardian.audit_edit_with_language(resolved, content, ext);

                // Fas 4: signature-aware impact via the knowledge graph.
                // Missing index ⇒ None ⇒ field omitted, never an error.
                // (Runs before set_verdict: resolved borrows self, so it
                // must not be used after the mutable verdict write.)
                self.last_impact = signature_impact_for(&self.file_path, resolved, &report.deltas);

                // Fas 5.1: structured verdict for the rejection path.
                let level_str = match report.level {
                    crate::core::guardian::IntegrityLevel::Critical => "critical",
                    crate::core::guardian::IntegrityLevel::Warning => "warning",
                    crate::core::guardian::IntegrityLevel::Notice => "notice",
                    crate::core::guardian::IntegrityLevel::Safe => "safe",
                };
                let sev_str = if matches!(
                    report.level,
                    crate::core::guardian::IntegrityLevel::Critical
                ) {
                    "error"
                } else {
                    "warning"
                };
                self.set_verdict(
                    level_str,
                    report.score,
                    report
                        .messages
                        .iter()
                        .map(|m| {
                            serde_json::json!({
                                "rule": "structural_delta",
                                "severity": sev_str,
                                "message": m
                            })
                        })
                        .collect(),
                    vec![
                        "Inspect the target with read_node before retrying".to_string(),
                        "If the reduction is intentional, retry with force".to_string(),
                    ],
                );

                match report.level {
                    crate::core::guardian::IntegrityLevel::Critical => {
                        return Err(anyhow::anyhow!("🛑 GUARDIAN BLOCK: This edit removes critical logic or structure.\nMessages: {}\nOverride deliberately after confirming the flagged reduction is intentional: CLI `--force`, MCP edit_node `force: true`.", report.messages.join(", ")));
                    }
                    crate::core::guardian::IntegrityLevel::Warning => {
                        eprintln!(
                            "⚠️  GUARDIAN WARNING: Significant structural loss detected: {}",
                            report.messages.join(", ")
                        );
                    }
                    crate::core::guardian::IntegrityLevel::Notice => {
                        eprintln!("ℹ️  Guardian Note: Minor structural reduction observed.");
                    }
                    _ => {}
                }
            } else {
                eprintln!("🛡️  Guardian bypassed via --force.");
            }
        }

        // VALIDATION: Try to parse the modified code in memory before saving
        let path = Path::new(&self.file_path);
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let parser = get_parser(path)?;

        let modified_code = match parser.parse(&modified_code) {
            Ok(_) => modified_code,
            Err(e) => {
                // TRY TO HEAL (Duplex Loop)
                let healer = crate::core::healer::Healer::new();
                if let Some(action) = healer.suggest_fix(&modified_code, &e, extension) {
                    let mut healed_code = modified_code.clone();
                    // Basic healing: append the fix
                    healed_code.push_str(&action.fix);

                    // Validate healed code
                    if parser.parse(&healed_code).is_ok() {
                        eprintln!(
                            "✨ Duplex Loop: Automatically healed syntax error: {}",
                            action.description
                        );
                        healed_code
                    } else {
                        self.set_verdict(
                            "critical",
                            0.0,
                            vec![serde_json::json!({
                                "rule": "syntax",
                                "severity": "error",
                                "message": e.to_string()
                            })],
                            vec![format!(
                                "Automatic healing attempt ({}) did not resolve the syntax error",
                                action.description
                            )],
                        );
                        return Err(anyhow::anyhow!(
                            "Validation failed: The proposed edit would result in invalid syntax.\nError: {}\nAutomatic healing attempt ({}) did not resolve it.\n\nChange was NOT applied.",
                            e, action.description
                        ));
                    }
                } else {
                    let tip = match extension {
                        "rs" => "\n\n💡 Tip: In Rust, check for missing semicolons ';' at the end of statements, or unbalanced braces '{}'.",
                        "qml" => "\n\n💡 Tip: In QML, ensure properties have a colon ':' and that braces '{}' and brackets '[]' are balanced.",
                        "py" => "\n\n💡 Tip: In Python, check your indentation levels and ensure colons ':' are present after def/if/for/while.",
                        _ => "\n\n💡 Tip: Ensure you included all necessary punctuation and punctuation is balanced for this file type.",
                    };

                    let mut msg = format!("Validation failed: The proposed edit would result in invalid syntax.\nError: {}", e);
                    if e.line > 0 {
                        msg.push_str(&format!("\nCheck near line {}.", e.line));
                    }
                    msg.push_str(tip);
                    msg.push_str("\nChange was NOT applied.");
                    self.set_verdict(
                        "critical",
                        0.0,
                        vec![serde_json::json!({
                            "rule": "syntax",
                            "severity": "error",
                            "message": e.to_string()
                        })],
                        vec![tip.trim().to_string()],
                    );
                    return Err(anyhow::anyhow!(msg));
                }
            }
        };

        // Calculate after hash
        let after_hash = calculate_content_hash(&modified_code);

        // RULES GUARDIAN: run builtin rules on the new code. Error-severity
        // findings block the edit (unless --force); warnings are printed.
        if !force {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            let (findings, _skipped, has_error) =
                crate::core::rules::check_code_with_builtin(&modified_code, ext);
            let describe = |f: &crate::core::rules::Finding| {
                let fix = crate::core::rules::fix_for_finding(f)
                    .map(|fx| fx.split_whitespace().collect::<Vec<_>>().join(" "))
                    .map(|fx| format!(" — suggested fix: `{}`", fx))
                    .unwrap_or_default();
                format!("{} [{}:{}]{}", f.message, f.rule_id, f.line, fix)
            };
            if has_error {
                let findings_json: Vec<serde_json::Value> = findings
                    .iter()
                    .filter(|f| f.severity == crate::core::rules::Severity::Error)
                    .map(|f| {
                        serde_json::json!({
                            "rule": f.rule_id,
                            "severity": "error",
                            "message": f.message,
                            "fix": crate::core::rules::fix_for_finding(f)
                        })
                    })
                    .collect();
                self.set_verdict(
                    "critical",
                    0.0,
                    findings_json,
                    vec!["Rule fixes can be applied via `lint --fix` (preview first)".to_string()],
                );
                let msgs: Vec<String> = findings
                    .iter()
                    .filter(|f| f.severity == crate::core::rules::Severity::Error)
                    .map(describe)
                    .collect();
                return Err(anyhow::anyhow!(
                    "🛑 RULES GUARDIAN BLOCK: edit would introduce rule violations.\n- {}\nRule fixes can be applied via `lint --fix` (preview first).\nUse --force to override.",
                    msgs.join("\n- ")
                ));
            }
            for f in &findings {
                let sev = match f.severity {
                    crate::core::rules::Severity::Error => "error",
                    crate::core::rules::Severity::Warning => "warning",
                    crate::core::rules::Severity::Info => "info",
                };
                eprintln!("⚠️  RULES GUARDIAN {}: {}", sev, describe(f));
            }
        }

        // Only create backup and write if validation passed
        self.create_backup()?;

        // Log the transaction
        let (operation_type, node_path, description) = match &operation {
            EditOperation::Edit {
                node_path,
                content: _,
            } => (
                OperationType::Edit,
                Some(node_path.clone()),
                format!("Edited node: {}", node_path),
            ),
            EditOperation::Insert {
                parent_path,
                position,
                content: _,
            } => (
                OperationType::Insert,
                Some(parent_path.clone()),
                format!("Inserted content at {}, position {}", parent_path, position),
            ),
            EditOperation::InsertAfterNode {
                node_path,
                content: _,
            } => (
                OperationType::Insert,
                Some(node_path.clone()),
                format!("Inserted content as a sibling after {}", node_path),
            ),
            EditOperation::Delete { node_path } => (
                OperationType::Delete,
                Some(node_path.clone()),
                format!("Deleted node: {}", node_path),
            ),
            EditOperation::Clone {
                source_path,
                target_path,
                target_node,
            } => {
                let _ = (source_path, target_path, target_node);
                return Err(anyhow::anyhow!(
                    "Clone operation should be handled in CLI layer"
                ));
            }
        };

        // Give the NEWEST state a verifiable content source (owner's rule #3:
        // a content hash is not storage — the pre-edit blob cannot cover the
        // state this edit creates). Failure does NOT block the edit: the head
        // then reports `journal:no-blob`, which is a fact, not a lie.
        let mut txn_meta: HashMap<String, String> = HashMap::new();
        // Declared attribution first; `mechanism` is forced by the code path so
        // a caller can never claim a different one (owner's rule: mechanism is
        // observed, not asserted). Empty attribution writes NO keys.
        self.attribution.clone().apply_to(&mut txn_meta);
        txn_meta.insert(
            crate::core::attribution::MECHANISM.to_string(),
            self.attribution
                .mechanism
                .clone()
                .unwrap_or_else(|| "library".to_string()),
        );
        match self.store_content_blob(&modified_code) {
            Ok(blob) => {
                txn_meta.insert("after_blob".to_string(), blob);
            }
            Err(e) => {
                eprintln!(
                    "⚠️  after-blob not written ({e:#}) — the newest state will have no stored content source"
                );
            }
        }

        let transaction_id = self.transaction_log.log_transaction(
            operation_type,
            PathBuf::from(&self.file_path),
            node_path,
            Some(before_hash.clone()),
            Some(after_hash.clone()),
            description.clone(),
            txn_meta,
        )?;
        self.last_transaction_id = Some(transaction_id.clone());

        // ALF INTEGRATION: Automatically log the tool use
        let project_root = find_project_root(Path::new(&self.file_path));
        if let Ok(mut alf) = crate::core::alf::AlfManager::load(&project_root) {
            let _ = alf.log(
                crate::core::alf::AlfType::Auto,
                &format!("Tool Use: {} - {}", description, self.file_path),
                Some(transaction_id.clone()),
            );
        }

        fs::write(&self.file_path, &modified_code)
            .context(format!("Failed to write file: {}", self.file_path))?;

        // Post-write verification (Fas 3): re-read and prove the bytes
        // landed. verified=false is an error, never a silent OK.
        let written = fs::read_to_string(&self.file_path)
            .context(format!("Failed to re-read after write: {}", self.file_path))?;
        let verified = written == modified_code;

        // Refresh internal state to reflect the changes on disk
        self.source_code = modified_code;
        let parser = get_parser(Path::new(&self.file_path))?;
        self.tree = parser.parse(&self.source_code)?;
        flatten_comment_children(&mut self.tree);

        // B1(a): re-resolve the addressed node in the FRESH tree — content
        // replacement keeps the ordinal position, so this path is
        // authoritative for the next edit; the hash is the freshness key
        // for stored-path consumers (compare before trusting).
        let (new_node_path, node_content_hash) = match &target_for_receipt {
            Some(p) => match self.find_node_by_path(&self.tree, p) {
                Some(found) => (
                    found.path.clone(),
                    crate::core::transaction_log::calculate_content_hash(&found.content),
                ),
                None => (p.clone(), String::new()),
            },
            None => (String::new(), String::new()),
        };
        let receipt = EditReceipt {
            transaction_id,
            verified,
            changed: before_hash != after_hash,
            bytes_changed: count_changed_bytes(&pre_edit_source, &self.source_code),
            new_node_path,
            node_content_hash,
        };
        let verified = receipt.verified;
        self.last_receipt = Some(receipt);

        if !verified {
            return Err(anyhow::anyhow!(
                "Post-write verification FAILED: file on disk does not match the intended content. The write may not have landed — inspect with history/doctor before retrying."
            ));
        }

        // Phase 4: staleness bookkeeping — the store (when it exists)
        // learns which file was just edited (decision #8: open-existing,
        // never create; best-effort, never fails the edit).
        let proj_root = find_project_root(Path::new(&self.file_path));
        crate::core::code_index_db::mark_stale(&proj_root, &self.file_path);

        Ok(())
    }

    /// Is this document a JSON file? JSON edits navigate **key names**
    /// (`json_semantic_edit`), everything else uses the numeric/text split.
    ///
    /// ONE predicate on purpose: apply and preview each had their own copy of
    /// this test, and preview's copy was missing — so `--preview` rendered the
    /// raw split while the apply rewrote the value semantically. A preview of a
    /// document that will never exist is worse than no preview (field finding
    /// 2026-11-10).
    fn is_json_document(&self) -> bool {
        Path::new(&self.file_path)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("json"))
            .unwrap_or(false)
    }

    pub fn preview_edit(&self, operation: EditOperation) -> Result<String> {
        match operation {
            EditOperation::Edit { node_path, content } => {
                let resolved = self
                    .resolve_path(&node_path)
                    .context(format!("Could not resolve node path: {}", node_path))?;
                // Same branch as the real edit — see is_json_document().
                if self.is_json_document() {
                    self.json_semantic_edit(&resolved.path, &content)
                } else {
                    self.edit_node_at_path(&resolved.path, &content)
                }
            }
            EditOperation::Insert {
                parent_path,
                position,
                content,
            } => {
                let resolved = self
                    .resolve_path(&parent_path)
                    .context(format!("Could not resolve parent path: {}", parent_path))?;
                self.insert_node_at_path(&resolved.path, position, &content)
            }
            EditOperation::InsertAfterNode { node_path, content } => {
                let resolved = self
                    .resolve_path(&node_path)
                    .context(format!("Could not resolve anchor path: {}", node_path))?;
                self.insert_after_node_at_path(&resolved.path, &content)
                    .map(|(src, _, _)| src)
            }
            EditOperation::Delete { node_path } => {
                let resolved = self
                    .resolve_path(&node_path)
                    .context(format!("Could not resolve node path: {}", node_path))?;
                self.delete_node_at_path(&resolved.path)
            }
            EditOperation::Clone {
                source_path,
                target_path,
                target_node,
            } => {
                // Clone is handled in CLI layer, not core layer
                // This is just a placeholder for preview
                let _ = (source_path, target_path, target_node);
                Ok(self.source_code.clone())
            }
        }
    }

    /// Resolves a path string which can be either a numeric path (1.2.3)
    /// or a semantic query (@fn:name, @struct:name, @name).
    fn resolve_path<'a>(&'a self, query: &str) -> Option<&'a TreeNode> {
        if let Some(name_query) = query.strip_prefix('@') {
            // Semantic search
            if let Some((kind, name)) = name_query.split_once(':') {
                self.find_node_by_name(&self.tree, name, Some(kind))
            } else {
                // Generic name search
                self.find_node_by_name(&self.tree, name_query, None)
            }
        } else {
            // Standard numeric path
            self.find_node_by_path(&self.tree, query)
        }
    }

    #[allow(clippy::only_used_in_recursion)]
    fn find_node_by_path<'a>(&self, tree: &'a TreeNode, path: &str) -> Option<&'a TreeNode> {
        // THE ROOT IS ADDRESSABLE, WITHOUT STEALING "0" (measured 2026-11-27).
        //
        // The root's `path` is `""`, so there was no way to address the FILE at
        // all — `"0"` is the first CHILD and must stay that way (it is established
        // usage: `insert <file> 0 <pos>` inserts into the first child). A caller
        // that tried to replace the whole file with `edit <file> 0` therefore
        // replaced a different node while the answer said "node 0 edited".
        //
        // `"."` is the conventional "this node" and cannot collide with a numeric
        // child path, so it names the root explicitly. The empty string works too
        // (it IS the root's own path).
        if (path.is_empty() || path == ".") && tree.path.is_empty() {
            return Some(tree);
        }
        if tree.path == path {
            return Some(tree);
        }

        for child in &tree.children {
            if let Some(node) = self.find_node_by_path(child, path) {
                return Some(node);
            }
        }

        None
    }

    #[allow(clippy::only_used_in_recursion)]
    fn find_node_by_name<'a>(
        &self,
        tree: &'a TreeNode,
        name: &str,
        kind: Option<&str>,
    ) -> Option<&'a TreeNode> {
        // Does this node match?
        if let Some(node_name) = tree.get_name() {
            if node_name == name {
                // If kind is specified, check node type
                if let Some(k) = kind {
                    let nt = tree.node_type.to_lowercase();
                    match k {
                        "fn" | "func" | "function" | "method" => {
                            if nt.contains("function") || nt.contains("method") {
                                return Some(tree);
                            }
                        }
                        "struct" | "class" | "type" => {
                            if nt.contains("struct") || nt.contains("class") || nt.contains("type")
                            {
                                return Some(tree);
                            }
                        }
                        _ => {
                            if nt.contains(k) {
                                return Some(tree);
                            }
                        }
                    }
                } else {
                    return Some(tree);
                }
            }
        }

        // Recursively check children
        for child in &tree.children {
            if let Some(node) = self.find_node_by_name(child, name, kind) {
                return Some(node);
            }
        }

        None
    }

    /// F2 (batt 2026-10-13): doc-kommentarer (///) är EGNA syskon-noder i
    /// tree-sitter-trädet — de är inte barn till funktionen de dokumenterar.
    /// Vid replace/delete av en definition ska därför det omedelbart
    /// föregående ///-blocket följa med i regionen, annars blir gamla doc
    /// kvar (dubletter) när nytt innehåll bär egen doc. Returnerar 1-baserad
    /// första raden i doc-blocket (eller nodens egen start vid inget block).
    fn doc_block_start_line(&self, node: &TreeNode) -> usize {
        let lines: Vec<&str> = self.source_code.lines().collect();
        let mut first = node.start_line;
        let mut idx = node.start_line as isize - 2;
        while idx >= 0 {
            let trimmed = lines.get(idx as usize).map(|l| l.trim()).unwrap_or("");
            if trimmed.starts_with("///") {
                first = idx as usize + 1;
                idx -= 1;
            } else {
                break;
            }
        }
        first
    }

    /// F2-utökning (2026-11-27): HELA det bifogade blocket — doc OCH attribute.
    ///
    /// Varför (mätt två gånger i Torsk-Parser): derive-, cfg-attribut och
    /// doc-kommentarer är SYSKON till item-noden, så en enum_item/struct_item
    /// spann börjar vid "pub" — inte vid sina attribut (list visar
    /// 0=attribute_item, 1=line_comment, 2=enum_item). Att ersätta enbart
    /// item-spannet lämnade därför den GAMLA deriven kvar och lade den NYA
    /// under den: derive två gånger på samma typ ⇒
    /// "error[E0119]: conflicting implementations".
    ///
    /// Returnerar 1-baserad första rad i det sammanhängande blocket, eller
    /// nodens egen start om inget bifogat block finns. En blankrad avbryter:
    /// ett attribut som skiljs av en blankrad tillhör ingen item och får
    /// aldrig slukas (då äter vi grannens derive).
    fn attached_block_start_line(&self, node: &TreeNode) -> usize {
        let lines: Vec<&str> = self.source_code.lines().collect();
        let parent_path = match node.path.rfind('.') {
            Some(i) => &node.path[..i],
            None => "",
        };
        let parent = if parent_path.is_empty() {
            &self.tree
        } else {
            match self.find_node_by_path(&self.tree, parent_path) {
                Some(p) => p,
                None => return node.start_line,
            }
        };
        let Some(idx) = parent.children.iter().position(|c| c.path == node.path) else {
            return node.start_line;
        };
        let mut first = node.start_line;
        let mut i = idx;
        while i > 0 {
            let sib = &parent.children[i - 1];
            let attachable =
                sib.node_type.contains("attribute") || sib.node_type.contains("comment");
            // end_line är "raden med sista byten", inte sista synliga rad: för
            // en kommentar som slutar med newline pekar den på raden EFTER.
            // Samma kompensation som delete_node_at_path redan gör — annars ser
            // ett bifogat ///-block ut att ha en lucka och sväljs aldrig.
            let sib_end = if sib.content.ends_with('\n') {
                sib.end_line.saturating_sub(1).max(sib.start_line)
            } else {
                sib.end_line
            };
            if !attachable || sib_end >= first {
                break;
            }
            // En verklig blankrad mellan syskonet och blocket = inte bifogat.
            if (sib_end..first - 1)
                .any(|l| lines.get(l).map(|s| s.trim().is_empty()).unwrap_or(false))
            {
                break;
            }
            first = sib.start_line;
            i -= 1;
        }
        first
    }

    /// Identitets-eko (F3, batt 2026-10-13): numeriska paths är POSITIONER
    /// som skiftar vid varje edit — en modell som återanvänt en gammal path
    /// kan träffa fel nod (bevis: "11" resolve:ade till doc_comment efter en
    /// tidigare edit, och ersatte den tyst i stället för staticen). Verktygs-
    /// svaret ska kunna redovisa VAD som faktiskt resolve:ades: path, typ,
    /// namn. None = path resolve:ar inte (fel-redovisningen tar vid).
    pub fn describe_node(&self, query: &str) -> Option<(String, String, Option<String>)> {
        let node = self.resolve_path(query)?;
        Some((node.path.clone(), node.node_type.clone(), node.get_name()))
    }

    /// J1 (2026-11-08): semantisk JSON-redigering — rad-splicing är
    /// meningslöst för en positionsblind parser, så JSON-edit går på
    /// VÄRDE-nivå: nod-pathen navigeras (nycklar + array-index, samma
    /// form som JsonParser bygger), värdet ersätts, hela dokumentet
    /// re-serialiseras deterministiskt (pretty 2-space, preserve_order
    /// bevarar nyckelordningen). Sträng-noder tar BÅDA formerna:
    /// citerad JSON (`"text"`) tolkas som JSON-värde, ociterad text
    /// blir literal-strängen (ergonomin ur rapporten — ingen agent ska
    /// behöva gissa citat-form).
    ///
    /// **INTERIM (användaren 2026-11-08):** detta är en tillfällig lösning.
    /// JSON ska ha en riktig AST-parser med span som de andra språken
    /// (tree-sitter-json eller egen span-spårare) — då återfår JSON
    /// kirurgisk byte-precision och re-renderingen försvinner. Kostnaden
    /// idag: formateringsnormalisering (pretty 2-space) vid avvikande
    /// underlag. Parkerad uppföljning, se CHANGELOG 0.23.1.
    fn json_semantic_edit(&self, node_path: &str, new_content: &str) -> Result<String> {
        let mut root: serde_json::Value = serde_json::from_str(&self.source_code)
            .map_err(|e| anyhow::anyhow!("JSON-edit: source file is not valid JSON: {e}"))?;

        // Tom path = roten (JsonParser ger roten id "").
        if node_path.is_empty() {
            let v = Self::json_new_value(new_content, true)
                .ok_or_else(|| Self::json_content_error(new_content, "the document (root)"))?;
            return Ok(Self::json_render(&v));
        }

        // Navigera till föräldern, segment för segment.
        let segments: Vec<&str> = node_path.split('.').collect();
        let (last, parents) = segments
            .split_last()
            .expect("icke-tom path har minst ett segment");
        let mut cursor = &mut root;
        for (i, seg) in parents.iter().enumerate() {
            cursor = match cursor {
                serde_json::Value::Object(map) => map.get_mut(*seg).ok_or_else(|| {
                    anyhow::anyhow!(
                        "JSON-edit: segment {} ('{}') does not exist — the path points nowhere",
                        i + 1,
                        seg
                    )
                })?,
                serde_json::Value::Array(arr) => {
                    let idx: usize = seg.parse().map_err(|_| {
                        anyhow::anyhow!(
                            "JSON-edit: segment {} ('{}') is not an array index",
                            i + 1,
                            seg
                        )
                    })?;
                    arr.get_mut(idx).ok_or_else(|| {
                        anyhow::anyhow!(
                            "JSON-edit: array index {} out of bounds (segment {})",
                            idx,
                            i + 1
                        )
                    })?
                }
                _ => {
                    return Err(anyhow::anyhow!(
                        "JSON-edit: segment {} ('{}') traverses a scalar value",
                        i + 1,
                        seg
                    ))
                }
            };
        }

        // Målets nuvarande typ styr vad ociterat innehåll får vara.
        let target_is_string = match cursor {
            serde_json::Value::Object(map) => {
                matches!(map.get(*last), Some(serde_json::Value::String(_)))
            }
            serde_json::Value::Array(arr) => last
                .parse::<usize>()
                .ok()
                .and_then(|i| arr.get(i))
                .is_some_and(|v| v.is_string()),
            _ => false,
        };
        let new_value = Self::json_new_value(new_content, target_is_string)
            .ok_or_else(|| Self::json_content_error(new_content, "the node"))?;

        match cursor {
            serde_json::Value::Object(map) => {
                if !map.contains_key(*last) {
                    return Err(anyhow::anyhow!(
                        "JSON-edit: key '{}' does not exist in the object — edit modifies, it does not create (use insert_node to add)",
                        last
                    ));
                }
                map.insert(last.to_string(), new_value);
            }
            serde_json::Value::Array(arr) => {
                let idx: usize = last
                    .parse()
                    .map_err(|_| anyhow::anyhow!("JSON-edit: '{}' is not an array index", last))?;
                if idx >= arr.len() {
                    return Err(anyhow::anyhow!(
                        "JSON-edit: array index {} out of bounds (length {})",
                        idx,
                        arr.len()
                    ));
                }
                arr[idx] = new_value;
            }
            _ => {
                return Err(anyhow::anyhow!(
                    "JSON-edit: the parent of '{}' is a scalar value",
                    last
                ))
            }
        }
        Ok(Self::json_render(&root))
    }

    /// Nytt värde ur edit-innehållet: giltig JSON först (citerade
    /// strängar, tal, objekt, arrayer); ociterad text = literal sträng
    /// NÄR målet är en sträng-nod (allow_string).
    fn json_new_value(content: &str, allow_string: bool) -> Option<serde_json::Value> {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(content) {
            return Some(v);
        }
        if allow_string {
            return Some(serde_json::Value::String(content.to_string()));
        }
        None
    }

    fn json_content_error(content: &str, target: &str) -> anyhow::Error {
        anyhow::anyhow!(
            "JSON-edit: content is not valid JSON and the target ({}) is not a string node \
             (string nodes take unquoted text as a literal; objects/arrays/numbers require valid JSON: \
             {{…}}, […], 42, true). The content begins with: '{}'",
            target,
            content.chars().take(40).collect::<String>()
        )
    }

    /// Deterministisk rendering: pretty 2-space + avslutande radbrytning
    /// (samma form som flödesfilerna skrivs i).
    fn json_render(v: &serde_json::Value) -> String {
        let mut s = serde_json::to_string_pretty(v).unwrap_or_default();
        if !s.ends_with('\n') {
            s.push('\n');
        }
        s
    }

    /// Re-join split lines WITHOUT losing the file's final newline.
    ///
    /// `str::lines()` drops the trailing terminator and `join("\n")` never puts
    /// it back, so every edit silently removed the last newline: git then
    /// reported "no newline at end of file" on content nobody had touched, and
    /// the byte-level contract behind `bytes_changed` was off by one. Restore
    /// exactly the terminator the source used (LF or CRLF).
    fn join_preserving_newline<S: AsRef<str>>(lines: &[S], source: &str) -> String {
        let mut out = lines
            .iter()
            .map(|l| l.as_ref())
            .collect::<Vec<&str>>()
            .join("\n");
        let term = if source.ends_with("\r\n") {
            "\r\n"
        } else if source.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        if !term.is_empty() && !out.ends_with(term) {
            out.push_str(term);
        }
        out
    }

    fn edit_node_at_path(&self, node_path: &str, new_content: &str) -> Result<String> {
        let node = self
            .find_node_by_path(&self.tree, node_path)
            .context(format!("Node not found at path: {}", node_path))?;

        // THE ROOT NODE IS THE FILE (measured 2026-11-27).
        //
        // tree-sitter's `source_file` starts at the first TOKEN, not at byte 0, and
        // ends at its last token. Verified: a 911-byte file produced an 887-byte
        // root content with span `L1-L16, C25-C29` — the leading 24 spaces and
        // whatever follows the last token live OUTSIDE every node.
        //
        // Splicing a root replacement through the normal prefix/suffix path
        // therefore keeps that stray prefix AND whatever trailed the node. Measured
        // on a real recovery: restoring a truncated file by editing node 0 produced
        // 7 443 lines instead of 7 429 — line 1 gained 24 leading spaces and the 15
        // junk lines the file still contained were appended after the restored
        // content. The edit "succeeded" and left a file that is not what was asked
        // for, which is exactly the class a validation gate should prevent.
        //
        // Replacing the whole file with the supplied content is what editing the
        // root MEANS, so it is handled explicitly rather than through an arithmetic
        // path that cannot express it.
        if node.node_type == "source_file" && node.path.is_empty() {
            // `lines()` drops the terminator, so joining must restore the one the
            // SOURCE used — and when the replacement itself carries a trailing
            // newline that is the caller's stated intent (measured 2026-11-27: a
            // whole-file restore lost the final newline and differed from the
            // committed file by exactly that byte).
            let terminator = if self.source_code.ends_with("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            let mut out = new_content.lines().collect::<Vec<_>>().join(terminator);
            if (new_content.ends_with('\n') || self.source_code.ends_with('\n'))
                && !out.is_empty()
                && !out.ends_with(terminator)
            {
                out.push_str(terminator);
            }
            return Ok(out);
        }
        let lines: Vec<&str> = self.source_code.lines().collect();

        // F2: när nytt innehåll bär egen doc ska gamla ///-blocket swallas.
        let region_start = {
            // F2-utökning (2026-11-27): ett item och dess bifogade block är
            // EN enhet. När det nya innehållet bär egen doc/attribut är
            // avsikten att ERSÄTTA blocket — inte att lägga ett andra under
            // det gamla (som gav "#[derive] två gånger" ⇒ E0119).
            let wants_own_block = {
                let first = new_content.lines().map(str::trim).find(|l| !l.is_empty());
                matches!(first, Some(l) if l.starts_with("///") || l.starts_with("#["))
            };
            if wants_own_block {
                self.attached_block_start_line(node)
            } else if new_content.trim_start().starts_with("///") {
                self.doc_block_start_line(node)
            } else {
                node.start_line
            }
        };

        // E_DUPLICATE_ATTRIBUTE funnel hook — see check_duplicate_attribute_above.
        // E_DUPLICATE_ATTRIBUTE funnel hook — see check_duplicate_attribute_above.
        // Mätt mot REGIONENS start, inte nodens: när regionen redan svalde det
        // bifogade blocket (new content bär egen doc/attribut) ersätts det, och
        // då finns ingen dubblett att skydda mot. Att mäta mot node.start_line
        // gjorde att den korrekta ersättningen nekades medan den felaktiga
        // (som lämnade gamla deriven kvar) släpptes igenom — exakt bakvänt.
        check_duplicate_attribute_above(&lines, region_start, new_content)?;

        // If we have column information, use it for surgical precision
        let modified = if node.start_col > 0 && node.end_col > 0 {
            let mut new_lines: Vec<String> = Vec::new();

            // Lines before the node's start line
            for i in 0..region_start - 1 {
                if i < lines.len() {
                    new_lines.push(lines[i].to_string());
                }
            }

            // Handle the start line (with prefix) — endast när regionen börjar
            // på nodens egen rad; en utvidgad region (doc-rader) är hel-rader.
            let start_line_idx = region_start - 1;
            let prefix: String = if region_start == node.start_line {
                let start_line_text = lines[start_line_idx];
                start_line_text.chars().take(node.start_col - 1).collect()
            } else {
                String::new()
            };

            // Handle the end line (with suffix)
            //
            // MEASURED 2026-11-27 — the multi-line comment trap. A node whose span
            // ENDS AT THE START of the line after its text (a doc-comment block is
            // `L1-2, C1-1`) must not consume that next line as a suffix: doing so
            // swallowed the following statement's line and glued the replacement onto
            // it. Measured on
            //     /// Doc line one.
            //     /// Doc line two.
            //     pub fn real() ...
            // editing node 0 produced `fn x() {}pub fn real() -> u8 {` — the second
            // doc line AND the function's opening line were lost, and the result was
            // still valid Rust, so no syntax gate could see it.
            //
            // A span ending at column 1 of a line it does not start on means "the node
            // ends where that line BEGINS", so there is no suffix to carry.
            // CLAMP to the real line count: a tree-sitter root that ends after the
            // file final newline reports row+1 as an extra line (a 7-line Markdown
            // file produced end_line 8). Indexing blindly PANICKED here — measured
            // 2026-11-27: `edit a.md 0 '# New Title'` crashed with
            // 'index out of bounds: the len is 7 but the index is 7'.
            // A span past EOF is a parser fact, not a licence to index past the end.
            let end_line_idx = (node.end_line - 1).min(lines.len().saturating_sub(1));
            let end_line_text = lines.get(end_line_idx).copied().unwrap_or("");
            let ends_at_line_start = node.end_col <= 1 && node.end_line > node.start_line;
            let suffix: String = if ends_at_line_start {
                String::new()
            } else {
                end_line_text.chars().skip(node.end_col - 1).collect()
            };

            // Combine prefix, new_content, and suffix
            let mut combined = prefix;
            combined.push_str(new_content);
            combined.push_str(&suffix);

            // NOT ONE EXTRA BLANK LINE (measured 2026-11-27): when the replacement
            // content ends with a newline, `split('\n')` yields a trailing empty
            // string IN ADDITION to the lines that follow the node — so one blank
            // line became two after every such edit. Verified on a minimal file:
            // `new_content = "...\n}\n"` produced
            //     '}' '' '' 'pub fn beta...'
            // instead of
            //     '}' '' 'pub fn beta...'
            // Cosmetic per edit, but it accumulates and shows up in an agent's diff
            // as noise it did not author. Drop exactly one trailing empty element,
            // and only when the suffix is empty (a suffix means the node ended
            // mid-line, where the empty element is part of the reconstructed text).
            let mut parts: Vec<&str> = combined.split('\n').collect();
            if new_content.ends_with('\n')
                && suffix.is_empty()
                && parts.len() > 1
                && parts.last() == Some(&"")
            {
                parts.pop();
            }

            // Since combined might be multi-line if new_content is, we push its lines
            // We use a custom splitting to preserve empty lines at the end if needed
            for line in parts {
                new_lines.push(line.to_string());
            }

            // Lines after the node's end line. When the span ends at the NEXT line's
            // column 1, that line belongs AFTER the node, not to it.
            let after_from = if ends_at_line_start {
                node.end_line - 1
            } else {
                node.end_line
            };
            // TRAILING BLANK LINES ARE SEPARATORS, NOT CONTENT (measured 2026-11-27).
            //
            // A Markdown section's span swallows the blank line that separates it
            // from the next section, so replacing the section BODY silently REMOVED
            // the separator and glued the next heading on:
            //     Alpha body REWRITTEN.
            //     ## Beta                      <- was separated by a blank line
            // The result is still valid Markdown, which is exactly why no gate saw it,
            // and it is precisely the owner's rule: a structural operation must not
            // change unrelated parts just because the result is still syntactically
            // valid. A trailing blank line belongs to the BOUNDARY, so it stays after
            // the node instead of being consumed by it.
            let mut after_from = after_from;
            while after_from > region_start && after_from > 0 {
                match lines.get(after_from - 1) {
                    Some(l) if l.trim().is_empty() => after_from -= 1,
                    _ => break,
                }
            }
            for line in lines.iter().skip(after_from) {
                new_lines.push(line.to_string());
            }

            Self::join_preserving_newline(&new_lines, &self.source_code)
        } else {
            let mut new_lines: Vec<String> = Vec::new();

            // Lines before the node (F2: inklusive swalltat doc-block)
            for i in 0..region_start - 1 {
                if i < lines.len() {
                    new_lines.push(lines[i].to_string());
                }
            }

            // Add the new content
            // Note: new_content might be multi-line
            for line in new_content.lines() {
                new_lines.push(line.to_string());
            }

            // Lines after the node
            for line in lines.iter().skip(node.end_line) {
                new_lines.push(line.to_string());
            }

            Self::join_preserving_newline(&new_lines, &self.source_code)
        };

        // B2 (GTW_RAPPORT 2026-11-01): partial-replacement guard — the
        // old node's distinctive content must not survive after the new
        // content. Loud rejection, nothing written (the funnel converts
        // this to a rejection with the B2 class named).
        if let Some(remnants) = detect_replacement_remnant(
            &modified,
            &self.source_code,
            &node.content,
            new_content,
            region_start,
            node.end_line,
        ) {
            anyhow::bail!(
                "PARTIAL REPLACEMENT detected: the old node's content survives after the replacement ({} distinctive line(s), first: '{}'). Nothing written — B2 class (GTW_RAPPORT_2026-11-01); inspect with preview_edit and re-check the node path/content.",
                remnants.len(),
                remnants[0]
            );
        }
        // B2-HARDENING (GTW_MCP_ISSUE_LOG 2026-11-16): the span-based B2
        // detector above is blind when the node span itself is degenerate —
        // this sibling check is span-independent: re-parse the modified
        // source and reject any duplicate definition THIS edit introduced.
        let modified_tree = get_parser(Path::new(&self.file_path))?.parse(&modified)?;
        check_duplicate_definitions(&self.tree, &modified_tree)?;

        // THE SHARED STRUCTURAL CONTRACT (owner point, 2026-11-27): "unrelated
        // content must be preserved by structural operations, and that must not
        // depend on a compiler, parser or clippy noticing the damage".
        //
        // Measured across Rust, Python, JavaScript and Markdown: the failures were all
        // cases where the addressed node covered MORE than the caller meant (a comment
        // block, a whole document, the wrong level). The result was still valid, so
        // every downstream gate was blind.
        //
        // DEFINED BY LINE PROVENANCE, not by text containment. An earlier version asked
        // "does this line still appear somewhere?", which wrongly refused edits that
        // rewrite the node's own line (`let n = 1; // ändra denna rad` ->
        // `let n = 42; // ändrad`) — the old text legitimately vanishes because the LINE
        // is the node. The honest invariant is about lines the edit has no business
        // touching: everything OUTSIDE the node's line span (and outside its attached
        // attribute block) must still be there afterwards.
        {
            let node_first = node.start_line;
            let node_last = node.end_line;
            // The attribute/doc run directly above the node is part of its region:
            // F2 swallows that block when the new content carries its own, and
            // replacing a `#[derive(...)]` with a new derive is a legitimate edit.
            let mut region_first = node_first;
            let mut idx = node_first.saturating_sub(1);
            while idx > 0 {
                let line = lines.get(idx - 1).map(|l| str::trim(l)).unwrap_or("");
                if line.starts_with("#[") || line.starts_with("///") || line.starts_with("//!") {
                    region_first = idx;
                    idx -= 1;
                } else {
                    break;
                }
            }
            let before_lines: Vec<&str> = lines
                .iter()
                .take(region_first.saturating_sub(1))
                .map(|l| str::trim(l))
                .filter(|l| !l.is_empty())
                .collect();
            let after_lines: Vec<&str> = lines
                .iter()
                .skip(node_last)
                .map(|l| str::trim(l))
                .filter(|l| !l.is_empty())
                .collect();
            let surviving: std::collections::HashSet<&str> = modified
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            let lost: Vec<&&str> = before_lines
                .iter()
                .chain(after_lines.iter())
                .filter(|l| !surviving.contains(*l))
                .collect();
            if !lost.is_empty() {
                anyhow::bail!(
                    "STRUCTURAL CONTRACT VIOLATED: {} line(s) OUTSIDE the replaced node \
                     disappeared. Nothing written. First missing: {:?}. A structural edit \
                     must not change unrelated content, even when the result would still \
                     parse. Confirm the node path addresses the intended level \
                     (locate / read_node).",
                    lost.len(),
                    lost.first()
                );
            }

            // `force` SCOPE — what it may and may not override (owner point, 2026-11-28).
            //
            // Measured: `force` reaches EXACTLY two guards in this function — this one
            // and the oversized-replacement check — and NEITHER of the unrelated safety
            // guarantees:
            //   DUPLICATE ATTRIBUTE          refused with and without force
            //   GENUINE duplicate (B2)       refused with and without force
            //   syntax error                 refused with and without force
            // So `force` does not weaken the file-integrity gates; it only expresses
            // "I know this looks wrong, do it anyway" for the two judgements that are
            // about INTENT (this node changes role; this replacement is deliberately
            // large than the node).
            //
            // STRUCTURAL ROLE PRESERVATION (replaces the delimiter table).
            //
            // The previous version listed "([{" and ")]}" and demanded the replacement
            // keep them. It caught `call(alpha, beta)` -> `callgamma`, but a table of
            // punctuation is not a general guarantee: it would grow one special case per
            // language and still miss a node whose role is carried by something other
            // than a bracket.
            //
            // GTW already knows the node ROLE: its node TYPE. If the replacement destroys
            // it, the reparsed tree at the SAME path no longer has that type. That is
            // language-independent, needs no punctuation list, and is measured to catch a
            // loss the delimiter table MISSED:
            //     md section replaced by plain paragraph text: parses, exit 0, and the
            //     path that was `section` is now `paragraph`.
            //
            // A DELIBERATE structural change must stay possible, so this is a refusal
            // WITH A REASON plus a force override. The message names both types.
            {
                let before_type = node.node_type.clone();
                if let Some(tree) = get_parser(Path::new(&self.file_path))
                    .ok()
                    .and_then(|p| p.parse(&modified).ok())
                {
                    // Return TYPE AND NAME: same type at the same path is not the same
                    // NODE — another node of that type can slide into the path (owner
                    // point). The name is the identity GTW already carries via
                    // `get_name`, so this needs no new mechanism.
                    fn identity_at(n: &TreeNode, path: &str) -> Option<(String, Option<String>)> {
                        if n.path == path {
                            return Some((n.node_type.clone(), n.get_name()));
                        }
                        n.children.iter().find_map(|c| identity_at(c, path))
                    }
                    // A path that no longer RESOLVES is a role loss too: the node is
                    // gone entirely. Measured: `call(alpha, beta)` -> `callgamma` left no
                    // node at 0.0.1 at all, and treating a missing path as "no opinion"
                    // let the exact case this guard exists for through (rc 0).
                    let before_name = node.get_name();
                    // WHICH NODE DID THE EDIT ACTUALLY PRODUCE? Two roads, and BOTH must
                    // be considered, because either can be right depending on what the
                    // path addressed.
                    //
                    // 1. THE PATH, re-resolved in the new tree — the strict answer, and
                    //    the one that catches a genuinely lost node.
                    // 2. THE IDENTITY (type + name) of the edited node. Doc comments are
                    //    SIBLING nodes in tree-sitter, so an edit that replaces a function
                    //    TOGETHER WITH its `///` block — the documented F2 behaviour —
                    //    legitimately removes siblings above it and SHIFTS the path.
                    //    Measured 2026-11-29 on the F2 fixture: `@fn:till` is path 3
                    //    before the edit and path 1 after; the function is intact and
                    //    correctly edited, yet path 3 now lands on a `line_comment`, so the
                    //    guard refused a documented, correct edit with "turns a
                    //    `function_item` into NO NODE AT ALL". A false refusal is the same
                    //    class as a missed one: it teaches callers to reach for `force`
                    //    reflexively.
                    //
                    // THE EDIT PASSES IF EITHER ROAD LANDS ON THE EXPECTED TYPE. Identity
                    // cannot simply REPLACE the path: addressing `#[derive(Clone)]` (path 1)
                    // and sending new content legitimately turns that attribute into a
                    // function, and the identity road would then hunt for an ATTRIBUTE that
                    // no longer exists — refusing a correct edit. So neither road is the
                    // answer alone; the question is "is the node the caller edited still the
                    // type it was?", and one road proving it is enough. A rename still
                    // passes (the type is what is compared), which is the rule the path
                    // branch already documented.
                    let by_path = identity_at(&tree, node_path);
                    let mut after_ident = by_path.clone();
                    if after_ident.as_ref().map(|(t, _)| t.as_str()) != Some(before_type.as_str()) {
                        if let Some(name) = &before_name {
                            fn find_named<'a>(
                                n: &'a TreeNode,
                                t: &str,
                                name: &str,
                            ) -> Option<&'a TreeNode> {
                                if n.node_type == t && n.get_name().as_deref() == Some(name) {
                                    return Some(n);
                                }
                                n.children.iter().find_map(|c| find_named(c, t, name))
                            }
                            if let Some(found) = find_named(&tree, &before_type, name) {
                                after_ident = Some((found.node_type.clone(), found.get_name()));
                            }
                        }
                    }
                    let after_type = after_ident.as_ref().map(|(t, _)| t.clone());
                    // A RENAME IS LEGITIMATE and must pass: measured, refusing
                    // `alpha` -> `renamed` broke ordinary work. The dangerous case is a
                    // node ARRIVING at this path without the caller asking — but when a
                    // same-type node slides in, the caller caused it by changing how many
                    // siblings precede the path, and that is visible in the diff they are
                    // shown. A name-based refusal would make every rename impossible,
                    // which is the unnecessary blocking the owner warned against.
                    //
                    // So the guard covers what it can PROVE from the type alone. It does
                    // not pretend to decide identity, and the name is kept only for the
                    // refusal message so a type change can name what was there.
                    let _ = &before_name;
                    let type_shifted = after_type.as_deref() != Some(before_type.as_str());
                    // TRIVIA MAY BE REPLACED BY ANYTHING — that is a documented edit,
                    // not a role loss.
                    //
                    // `#[derive(...)]` and `///` are attributes/comments: their OWN role
                    // is to precede an item, and F2 explicitly documents replacing an
                    // attribute with a new function carrying its own doc
                    // (edit_node_insert_regression pins it). Refusing that turned a
                    // supported, tested workflow into one that needs `force`, measured
                    // 2026-11-29 when the identity road above started catching it.
                    //
                    // The guard exists for the opposite direction: a node that IS a
                    // declaration losing its role (a call that is no longer a call, a
                    // function that became a comment). Trivia has no declaration role to
                    // lose, so it is exempt.
                    let before_is_trivia = {
                        let t = before_type.to_ascii_lowercase();
                        t.contains("comment") || t.contains("attribute")
                    };
                    if type_shifted && !before_is_trivia && !self.role_change_allowed {
                        {
                            let after_label = after_type
                                .as_deref()
                                .map(|t| format!("`{t}`"))
                                .unwrap_or_else(|| "NO NODE AT ALL".to_string());
                            let detail = if type_shifted {
                                format!("this edit turns a `{before_type}` node into {after_label}")
                            } else {
                                format!(
                                    "the node at this path was `{}` and is now `{}` — the type is the same but a DIFFERENT node occupies the path, which happens when a replacement changes how many siblings precede it",
                                    before_name.clone().unwrap_or_else(|| "(unnamed)".to_string()),
                                    after_ident.as_ref().and_then(|(_, n)| n.clone()).unwrap_or_else(|| "(unnamed)".to_string())
                                )
                            };
                            anyhow::bail!(
                                "STRUCTURAL NODE IDENTITY CHANGED: {detail}. Nothing written. The result may still parse, but the node no longer plays its structural role (a call that is no longer a call, a section that is now a paragraph). If the change is INTENTIONAL: to REMOVE this node use `delete_node` (the correct operation - it removes the whole node cleanly); to REPLACE it with a different kind of node resend with force and say why. Otherwise keep the node syntax, or address the ENCLOSING node."
                            );
                        }
                    }
                }
            }
            // The block is a statement, so it must not be the returned value.
        };

        Ok(modified)
    }

    fn insert_node_at_path(
        &self,
        node_path: &str,
        position: usize,
        content: &str,
    ) -> Result<String> {
        let parent = self
            .find_node_by_path(&self.tree, node_path)
            .context(format!("Parent node not found at path: {}", node_path))?;

        let lines: Vec<&str> = self.source_code.lines().collect();

        let insert_pos = {
            // ── Annotation guard (2026-11-19) ───────────────────────────
            // A comment node has no INTERIOR: it annotates what follows it.
            // Positions 0/1/2 used to compute an offset INSIDE the node, which
            // split the comment block. Measured 2026-11-19 on four languages,
            // same operation (insert <file> 0 1):
            //   Rust  //! header      -> E0753, the doc header split in two
            //   Bash  #!/usr/bin/env  -> the code landed ABOVE the shebang
            //   Go    //go:build      -> the build constraint is ignored
            //   JS    /* block */     -> the code landed INSIDE the comment:
            //                            valid syntax, exit 0, edit does nothing
            // The predicate reads the PARSE TREE, never a language comment
            // token, so one rule covers every parser.
            let is_annotation = parent.node_type.contains("comment");

            // ATTACHED ATTRIBUTES ARE PART OF THE ITEM (owner point, 2026-11-27).
            //
            // `#[test]` and `#[cfg(...)]` are SIBLING nodes above the item in
            // tree-sitter, so an insert that lands between an item and its own
            // attributes ANNOTATES THE WRONG THING. Measured while inserting a new
            // test function above an existing one: position 0 resolved to the line
            // above the item, which is INSIDE its attribute block, so the new
            // function received the old `#[test]` and the original lost it — valid
            // Rust (an unattributed helper is legal), so no gate saw it. That is the
            // documented sibling-attribute class, reached through INSERT.
            //
            // Same tree-based rule as the comment guard above: read the parse tree,
            // never a language token. If the lines immediately above the item are
            // attributes, start the insertion ABOVE the whole block.
            let attribute_block_start = {
                let mut start = parent.start_line;
                let mut idx = parent.start_line.saturating_sub(1);
                while idx > 0 {
                    let line = lines.get(idx - 1).map(|l| l.trim()).unwrap_or("");
                    if line.starts_with("#[") {
                        start = idx;
                        idx -= 1;
                    } else {
                        break;
                    }
                }
                start
            };

            // The file-leading comment block (shebang, doc header, build tags,
            // license banner) as a 1-based end line, read from the ROOT
            // children: the same tree-based rule, no per-language tokens.
            let mut header_end = 0usize;
            for child in &self.tree.children {
                if child.node_type.contains("comment") {
                    header_end = header_end.max(child.end_line);
                } else {
                    break;
                }
            }

            let computed = if is_annotation {
                // end_line is the last line of the comment (a block comment is
                // ONE node spanning every line), so this is the 0-based index
                // immediately AFTER it.
                let end = parent.end_line.min(lines.len());
                eprintln!(
                    "⚠️  insert: parent {} is a {} — a comment has no interior; inserting AFTER it (line {})",
                    node_path, parent.node_type, end
                );
                end
            } else {
                match position {
                    0 => {
                        // If it starts with a brace, insert after it
                        if parent.content.trim_start().starts_with('{') {
                            parent.start_line
                        } else {
                            // Never BETWEEN an item and its attributes.
                            attribute_block_start
                                .saturating_sub(1)
                                .min(attribute_block_start)
                        }
                    }
                    1 => {
                        // Insert at the end of the parent node.
                        // For source_file: TreeSitter end_line can exceed lines.len()
                        // (trailing newline counted as extra line), so we clamp.
                        // For other nodes (blocks, etc.): end_line points to the closing
                        // delimiter line, so we subtract 1 to insert BEFORE it.
                        if parent.node_type == "source_file" {
                            parent.end_line.min(lines.len())
                        } else {
                            parent.end_line.saturating_sub(1)
                        }
                    }
                    2 => {
                        let mut last_prop_line = parent.start_line;
                        let mut found = false;
                        for child in &parent.children {
                            if (child.node_type == "ui_property" || child.node_type == "ui_binding")
                                && child.end_line < parent.end_line
                            {
                                last_prop_line = child.end_line;
                                found = true;
                            }
                        }
                        if found {
                            last_prop_line
                        } else {
                            // Fallback to top (after brace if exists)
                            parent.start_line
                        }
                    }
                    // SUPPORT FOR ARBITRARY INDICES
                    idx => {
                        // Documented modes are 0 (first / after opening brace),
                        // 1 (append to parent / before closing brace) and 2 (after
                        // UI properties). Larger values address a sibling slot:
                        // idx - 3 is the 0-based child to insert BEFORE, at that
                        // child start boundary — never inside a sibling. A position
                        // BEYOND the child count is the common append-at-the-end
                        // encoding (Motor2 bridge sends children.len() + 1) and must
                        // land AFTER the LAST child.
                        // History: this branch previously used
                        // children[idx - 3].end_line as a raw insert index, which
                        // landed in the MIDDLE of a sibling for single-line or token
                        // children (anonymous fn/identifier nodes): Motor2 batt
                        // 2026-10-13, and triage 2026-10-31 (T2), where position 3
                        // of 5 root fns nested the new fn inside the first one.
                        //
                        // WHY THE GUARD IS `idx > children.len()` AND NOT `len + 2`
                        // (measured 2026-11-27, do not "fix" this to +2):
                        //
                        // The slot rule makes N = 3 + childIndex valid, so a parent
                        // with 5 children has slots 3..=7 — yet the guard rejects
                        // 6 and 7. That looks like an off-by-2 and "should" be
                        // `idx > len + 2`. It is not, because position `len + 1` is
                        // ALSO the Motor2 bridge's documented APPEND encoding
                        // (`children.len() + 1`, see tests/insert_position.rs and the
                        // commit that introduced it). For 5 children, position 6 is
                        // simultaneously "append" (Motor2) and "before child 3"
                        // (slot rule) — one integer, two meanings.
                        //
                        // Relaxing the guard would silently turn Motor2's append
                        // into an insert BEFORE child 3: a cross-project contract
                        // break with no error, in a direction the caller cannot
                        // detect. Two unreachable slots at the tail is the cheaper
                        // defect, and it is REPORTED (the warning below). The
                        // honest fix is a NEW parameter for "insert after child N"
                        // rather than a reinterpretation of an integer another
                        // system already relies on.
                        if parent.children.is_empty() {
                            // A LEAF parent has no slot to insert INTO. This used to
                            // fall back to start_line - 1 — the top of the file — and
                            // still report success (Motor2 finding 2026-11-12: a
                            // position beyond the child count inside an identifier put
                            // the new code above everything). Insert AFTER the leaf,
                            // which is the only reading that leaves the parent intact,
                            // and SAY SO instead of silently choosing.
                            eprintln!(
                                "⚠️  insert: parent {} ({}) has no children — inserting AFTER it, not inside it",
                                node_path, parent.node_type
                            );
                            parent.end_line
                        } else if idx > parent.children.len() {
                            // Clamp to the parent own end AND SAY SO. For a braced
                            // container that is BEFORE its closing brace; for the file
                            // it is the end of the file. Previously the raw end_line of
                            // the last child was used, which for mod m { … } placed the
                            // content AFTER the closing brace — outside the parent —
                            // while reporting success (Motor2 finding 2026-11-12).
                            eprintln!(
                                "⚠️  insert: position {idx} exceeds {} child slot(s) — clamped to append",
                                parent.children.len()
                            );
                            if parent.node_type == "source_file" {
                                lines.len()
                            } else if parent.content.trim_end().ends_with('}') {
                                parent.end_line.saturating_sub(1)
                            } else {
                                parent.end_line
                            }
                        } else {
                            // start_line is 1-based, so start_line - 1 is the
                            // 0-based insert index of the line BEFORE the sibling.
                            //
                            // 2026-11-27: siblingens BIFOGADE block räknas med.
                            // Children är källordning INKLUSIVE attribute_item/
                            // line_comment, så children[idx-3] är ofta en
                            // struct_item vars `#[derive]` ligger som barnet
                            // före. Att sätta in på itemets start_line lade då
                            // koden MELLAN deriven och structen: Trail tappade
                            // sin derive och den nya structen fick två
                            // (error[E0119]). Ett item är en enhet med sitt
                            // block — därför startar sloten vid blockets början.
                            let anchor = &parent.children[idx - 3];
                            self.attached_block_start_line(anchor).saturating_sub(1)
                        }
                    }
                }
            };

            // An insert landing at or above the file-leading comment block would
            // split it (E0753, a lost shebang, an ignored build tag, code swallowed
            // by a block comment). Move it to the first line after the block.
            if computed < header_end {
                eprintln!(
                    "⚠️  insert: position lands inside the file header (lines 1-{}) — moving it after the header",
                    header_end
                );
                header_end
            } else {
                computed
            }
        };

        Ok(self.write_insert_at_line(insert_pos, content))
    }

    /// Write `content` into the source at `insert_pos` (0-based line index), reusing the
    /// indentation and document-start rules the position modes depend on.
    ///
    /// Extracted so the RELATIONAL entry point (`insert_after_node_at_path`) shares one
    /// implementation of "how a line insert lands" instead of a second copy drifting.
    fn write_insert_at_line(&self, insert_pos: usize, content: &str) -> String {
        self.write_insert_at_line_with_indent(insert_pos, content, None)
    }

    /// As `write_insert_at_line`, but an explicit indent override wins over the
    /// neighbour heuristic. The RELATIONAL writer knows the anchor item's own
    /// column — for a markdown list whose last line is an indented CONTINUATION
    /// line the heuristic inherited that continuation's 2 spaces and turned a
    /// top-level sibling into a sub-item (GTW_MCP_ISSUE_LOG.md 2026-12-20;
    /// locked by tests/markdown_insert_sibling.rs).
    fn write_insert_at_line_with_indent(
        &self,
        insert_pos: usize,
        content: &str,
        indent_override: Option<&str>,
    ) -> String {
        let lines: Vec<&str> = self.source_code.lines().collect();
        let mut new_lines: Vec<String> = lines.iter().map(|s| s.to_string()).collect();

        // Detect indentation from parent or siblings — unless the caller stated it.
        let indentation = if let Some(stated) = indent_override {
            stated.to_string()
        } else if !lines.is_empty() {
            let ref_line = if insert_pos < lines.len() {
                lines[insert_pos]
            } else {
                lines[lines.len() - 1]
            };
            let ws: String = ref_line.chars().take_while(|c| c.is_whitespace()).collect();
            if ws.is_empty() {
                let prev_idx = if insert_pos > 0 && insert_pos <= lines.len() {
                    insert_pos - 1
                } else {
                    lines.len() - 1
                };
                lines[prev_idx]
                    .chars()
                    .take_while(|c| c.is_whitespace())
                    .collect()
            } else {
                ws
            }
        } else {
            String::new()
        };

        // A DOCUMENT-SCOPE INSERT IS NOT INDENTED (measured 2026-11-27).
        //
        // Motor2 reported that GTW "cannot prepend", and the real defect was here:
        // inserting at the START of a file inherited the indentation of the node that
        // followed it. Measured on Python: `insert m.py 0 0` with a top-level
        // comment produced
        //     "    # WARNING"      <- indented by the function body below it
        //     "def a():"
        // Valid Python (a comment may be indented) but a WRONG placement, and the
        // same rule applies to a Rust line comment before an indented item.
        //
        // An insert that lands at column 1 of the document must stay at column 1:
        // it is the caller's spelling of "top of the file", and inheriting a
        // neighbour's indent silently re-scopes it.
        let at_document_start = insert_pos == 0;
        let effective_indent: &str = if at_document_start { "" } else { &indentation };

        let indented_content: Vec<String> = content
            .lines()
            .map(|line| format!("{}{}", effective_indent, line))
            .collect();

        if insert_pos >= new_lines.len() {
            new_lines.extend(indented_content);
        } else {
            for (i, line) in indented_content.into_iter().enumerate() {
                new_lines.insert(insert_pos + i, line);
            }
        }
        Self::join_preserving_newline(&new_lines, &self.source_code)
    }

    /// Insert `content` as a SIBLING immediately after the item at `node_path`.
    ///
    /// WHY THIS EXISTS (measured 2026-11-28): the intent "put this after function X" is
    /// NOT expressible as a `position` integer. With 4 root children, "before child 2" is
    /// slot 5 and the documented Motor2 append encoding is ALSO 5 (`len + 1`) — one
    /// integer, two meanings — so the slot is deliberately unreachable and the caller
    /// silently gets an append (verified: `insert_note` says it clamped). Three probe
    /// attempts produced three VALID but WRONG placements, each syntactically correct so
    /// no gate could fire.
    ///
    /// The relation is the caller's to state; the deterministic line arithmetic is GTW's.
    /// The sibling's ATTACHED block (`#[test]`, doc comments) counts as part of the item,
    /// so inserting after `one` lands after `one` AND its attributes — never between them.
    ///
    /// Returns the new source plus the line the content landed on, so a caller can verify
    /// the placement against its intent (a transaction log alone does not prove that).
    pub fn insert_after_node_at_path(
        &self,
        node_path: &str,
        content: &str,
    ) -> Result<(String, usize, String)> {
        let anchor = self
            .find_node_by_path(&self.tree, node_path)
            .with_context(|| format!("Anchor node not found at path: {}", node_path))?;

        // The anchor's own end, including any attached attribute/comment block that
        // belongs to it. `end_line` is 1-based and names the line of the node's LAST
        // BYTE — for a node whose content ends in a newline (markdown sections carry
        // the blank line's newline; comments/uses end in one) that byte maps one line
        // PAST the visible text, so used raw it landed the insert AFTER the next
        // section's heading (GTW_MCP_ISSUE_LOG.md 2026-12-07; locked by
        // tests/markdown_insert_sibling.rs). The same correction delete_node_at_path
        // already applies is used here.
        let visible_end = if anchor.content.ends_with('\n') {
            anchor.end_line.saturating_sub(1).max(anchor.start_line)
        } else {
            anchor.end_line
        };
        let after = visible_end.min(self.source_code.lines().count());

        // INDENTATION IS APPLIED ONCE (measured 2026-11-28).
        //
        // The shared writer prepends the neighbour's indentation to every line — that is
        // what positional callers expect, and they pass unindented content. A caller
        // stating a RELATION naturally writes content at the anchor's own level, and
        // prepending then DOUBLED it: a statement inserted after `    let a = 1;` came out
        // at 8 spaces, valid Rust so no gate fired, but not where the author meant.
        //
        // So: if the content's first non-empty line already begins with the anchor's
        // indentation, strip exactly that prefix and let the writer re-apply it. One
        // indentation either way, whichever way the caller wrote it.
        let anchor_indent: String = self
            .source_code
            .lines()
            .nth(anchor.start_line.saturating_sub(1))
            .map(|l| l.chars().take_while(|c| c.is_whitespace()).collect())
            .unwrap_or_default();
        let content_owned;
        let effective = if !anchor_indent.is_empty() {
            let first = content.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
            if first.starts_with(&anchor_indent) {
                content_owned = content
                    .lines()
                    .map(|l| l.strip_prefix(anchor_indent.as_str()).unwrap_or(l))
                    .collect::<Vec<_>>()
                    .join("\n");
                content_owned.as_str()
            } else {
                content
            }
        } else {
            content
        };

        // The stated relation carries its own column: the anchor item's start line.
        // The neighbour heuristic would read a markdown continuation line's deeper
        // indent and nest a top-level sibling (GTW_MCP_ISSUE_LOG.md 2026-12-20).
        let new_source =
            self.write_insert_at_line_with_indent(after, effective, Some(&anchor_indent));
        Ok((new_source, after + 1, anchor.node_type.clone()))
    }

    fn delete_node_at_path(&self, node_path: &str) -> Result<String> {
        let node = self
            .find_node_by_path(&self.tree, node_path)
            .context(format!("Node not found at path: {}", node_path))?;

        // OBS: doc-kommentarer ovanför målet raderas INTE här — det sköts av
        // Motor2-sidans F2d (attached_comment_paths, motor2-gtw/src/lib.rs)
        // som äger hela kedjan målet → bifogade kommentarer. En sanning per
        // regel (§45): core håller ren region-logik, F2d håller kedjan.
        let lines: Vec<&str> = self.source_code.lines().collect();
        let start_idx = node.start_line - 1;
        // `end_line` is "the line containing the node's LAST BYTE". For a node
        // whose text ends in a newline — every comment, every `use` — that byte
        // sits at the START of the next line, so `end_line` is one PAST the
        // visible text. Using it as an exclusive slice bound therefore deleted
        // one extra line, and when that line was code the syntax guard did not
        // always see it: `/// doc` immediately above `use std::fmt;` took the
        // `use` with it and the file still parsed (Motor2 finding 2026-11-12,
        // reproduced 2026-11-12). A function does not end in a newline, which
        // is why [5,7] happened to be correct and the bug hid.
        let end_idx = if node.content.ends_with('\n') {
            node.end_line.saturating_sub(1).max(node.start_line)
        } else {
            node.end_line
        };
        // Vakt (Motor2-batt 2026-10-14, panic mod.rs:998): en nod-path från
        // en STALE tree (filen har krympt sedan skeleton/analyze) panikade
        // med byte/rad-slice out of range — ärligt fel i stället: tvinga
        // fram re-analyze, korrumpiera aldrig källan.
        if start_idx >= lines.len() || end_idx > lines.len() {
            anyhow::bail!(
                "Node range ({}-{}) is out of bounds for the current source ({} lines) — the tree is stale; re-run analyze/list_nodes to get fresh node paths",
                node.start_line, node.end_line, lines.len()
            );
        }

        let new_lines: Vec<_> = lines[..start_idx]
            .iter()
            .chain(lines[end_idx..].iter())
            .copied()
            .collect();

        Ok(Self::join_preserving_newline(&new_lines, &self.source_code))
    }
    pub fn get_source(&self) -> &str {
        &self.source_code
    }
    /// Content-derived hash (md5 hex) of the node's source text — the stable
    /// handle returned by locate/read_node/get_skeleton and verified by
    /// `expect_hash`. None when `node_path` does not resolve.
    pub fn node_hash(&self, node_path: &str) -> Option<String> {
        self.resolve_path(node_path)
            .map(|n| crate::core::transaction_log::calculate_content_hash(&n.content))
    }

    /// Combined identity + content-hash guard. `expect_name`/`expect_kind`
    /// behave exactly like `expect_node`; `expect_hash` compares the node's
    /// content hash (the `node_hash` from locate/read_node/get_skeleton and
    /// the receipt hash of writes) and distinguishes a stale hash
    /// (`E_NODE_HASH_STALE`) from a stale path (`E_PATH_STALE`).
    pub fn expect_node_with_hash(
        &self,
        node_path: &str,
        expect_name: Option<&str>,
        expect_kind: Option<&str>,
        expect_hash: Option<&str>,
    ) -> std::result::Result<(), ExpectNodeError> {
        self.expect_node(node_path, expect_name, expect_kind)
            .map_err(|e| ExpectNodeError::PathStale(e.to_string()))?;
        if let Some(want) = expect_hash {
            let node = self.resolve_path(node_path).ok_or_else(|| {
                    ExpectNodeError::PathStale(format!(
                        "Node not found at path: {} — node paths are positional and invalidate after structural edits; re-run search_nodes.",
                        node_path
                    ))
                })?;
            let actual = crate::core::transaction_log::calculate_content_hash(&node.content);
            let want = want.trim();
            if !actual.eq_ignore_ascii_case(want) {
                return Err(ExpectNodeError::HashStale {
                    node_path: node.path.clone(),
                    expected: want.to_string(),
                    actual,
                });
            }
        }
        Ok(())
    }

    /// Everything `delete_node` reports BEFORE the write: the removed node's
    /// identity/hash, its parent path, and the nearest surviving sibling
    /// anchor (previous preferred because its path is stable after the delete).
    pub fn delete_context(&self, node_path: &str) -> Option<NodeDeleteContext> {
        let node = self.resolve_path(node_path)?;
        let resolved_path = node.path.clone();
        let node_hash = crate::core::transaction_log::calculate_content_hash(&node.content);
        if resolved_path.is_empty() {
            return Some(NodeDeleteContext {
                resolved_path,
                name: node.get_name(),
                node_type: node.node_type.clone(),
                node_hash,
                parent_path: String::new(),
                sibling_anchor: None,
            });
        }
        let parent_path = match resolved_path.rsplit_once('.') {
            Some((parent, _)) => parent.to_string(),
            None => String::new(),
        };
        let parent = if parent_path.is_empty() {
            self.resolve_path("")?
        } else {
            self.resolve_path(&parent_path)?
        };
        let position = parent
            .children
            .iter()
            .position(|c| c.path == resolved_path)?;
        fn is_punctuation_token(n: &TreeNode) -> bool {
            n.node_type
                .chars()
                .all(|ch| !ch.is_alphanumeric() && ch != '_')
        }
        let mut anchor: Option<SiblingAnchor> = None;
        for sib in parent.children[..position].iter().rev() {
            if is_punctuation_token(sib) {
                continue;
            }
            anchor = Some(SiblingAnchor {
                path: sib.path.clone(),
                node_type: sib.node_type.clone(),
                name: sib.get_name(),
                relation: "previous",
            });
            break;
        }
        if anchor.is_none() {
            for sib in parent.children.iter().skip(position + 1) {
                if is_punctuation_token(sib) {
                    continue;
                }
                // The next sibling slides into the deleted slot.
                let path = if parent_path.is_empty() {
                    position.to_string()
                } else {
                    format!("{parent_path}.{position}")
                };
                anchor = Some(SiblingAnchor {
                    path,
                    node_type: sib.node_type.clone(),
                    name: sib.get_name(),
                    relation: "next",
                });
                break;
            }
        }
        Some(NodeDeleteContext {
            resolved_path,
            name: node.get_name(),
            node_type: node.node_type.clone(),
            node_hash,
            parent_path,
            sibling_anchor: anchor,
        })
    }

    /// Identify the node introduced by an insert write, for the receipt: the
    /// inserted line range is derived from `old_source` vs the current source,
    /// then resolved to the matching node in the fresh tree.
    pub fn inserted_node_after_edit(
        &self,
        old_source: &str,
        content: &str,
    ) -> Option<(String, String)> {
        use similar::{ChangeTag, TextDiff};
        let new_source = self.get_source();
        if old_source == new_source {
            return None;
        }
        let mut new_line = 0usize;
        let mut added_first: Option<usize> = None;
        let mut added_last: Option<usize> = None;
        for change in TextDiff::from_lines(old_source, new_source).iter_all_changes() {
            match change.tag() {
                ChangeTag::Equal => new_line += 1,
                ChangeTag::Insert => {
                    let line_no = new_line + 1;
                    if added_first.is_none() {
                        added_first = Some(line_no);
                    }
                    added_last = Some(line_no);
                    new_line += 1;
                }
                ChangeTag::Delete => {}
            }
        }
        let first = added_first?;
        let last = added_last?;
        let desired = content.trim();
        let tree = self.analyze();

        fn collect<'a>(n: &'a TreeNode, out: &mut Vec<&'a TreeNode>) {
            if !n.path.is_empty() {
                out.push(n);
            }
            for c in &n.children {
                collect(c, out);
            }
        }

        fn pick_largest<'a>(
            cands: Vec<&'a TreeNode>,
            first: usize,
            out: &mut Option<&'a TreeNode>,
        ) {
            for n in cands {
                let take = match out {
                    None => true,
                    Some(b) => {
                        n.content.len() > b.content.len()
                            || (n.content.len() == b.content.len()
                                && n.start_line.abs_diff(first) < b.start_line.abs_diff(first))
                    }
                };
                if take {
                    *out = Some(n);
                }
            }
        }

        let mut all = Vec::new();
        collect(tree, &mut all);

        let overlapping = |n: &TreeNode| n.end_line >= first && n.start_line <= last;

        let mut best: Option<&TreeNode> = None;
        if !desired.is_empty() {
            // 1. Exact content match (compare trimmed text: inserted content is
            //    the node's content, while trailing separators are boundary).
            let exact: Vec<&TreeNode> = all
                .iter()
                .copied()
                .filter(|n| n.content.trim() == desired)
                .collect();
            pick_largest(
                exact.iter().copied().filter(|n| overlapping(n)).collect(),
                first,
                &mut best,
            );
            if best.is_none() {
                pick_largest(exact, first, &mut best);
            }
            // 2. A node whose content CONTAINS the inserted text and overlaps
            //    the added lines (several statements inserted in one block).
            if best.is_none() {
                let containing: Vec<&TreeNode> = all
                    .iter()
                    .copied()
                    .filter(|n| overlapping(n) && n.content.contains(desired))
                    .collect();
                pick_largest(containing, first, &mut best);
            }
        }
        // 3. Fallback: smallest node covering the inserted line range.
        let node = best.or_else(|| {
            let mut acc: Option<&TreeNode> = None;
            for n in &all {
                if n.start_line <= first && n.end_line >= last {
                    let take = match acc {
                        None => true,
                        Some(a) => (n.end_line - n.start_line) < (a.end_line - a.start_line),
                    };
                    if take {
                        acc = Some(*n);
                    }
                }
            }
            acc
        })?;
        Some((
            node.path.clone(),
            crate::core::transaction_log::calculate_content_hash(&node.content),
        ))
    }
}

/// Helper function to find the project root
/// Searches upwards for .gnawtreewriter_session.json or .git
pub fn find_project_root(start_path: &Path) -> PathBuf {
    find_project_root_in(start_path, None)
}

/// Boundary-bounded project-root discovery (2026-11-04, "en bas").
///
/// Same marker rules (session file / `.git`) as `find_project_root`, but the
/// search NEVER walks above `boundary`. A caller that owns a workspace root
/// (Motor2: the session's workspace root) states it here, so a stray marker
/// file in a parent directory cannot capture the project — the class that put
/// 172 backups in `Gnaw-Software/` instead of in the project the agent worked
/// in (the lying rollback track, 2026-10-28). Discovery without a boundary
/// keeps the legacy behaviour for CLI/editor callers.
pub fn find_project_root_in(start_path: &Path, boundary: Option<&Path>) -> PathBuf {
    let mut current = if start_path.is_file() {
        start_path.parent().unwrap_or(Path::new(".")).to_path_buf()
    } else {
        start_path.to_path_buf()
    };

    // Try to make it absolute if possible, but don't fail if we can't
    if let Ok(abs) = fs::canonicalize(&current) {
        current = abs;
    }

    // The ceiling: canonicalised once so symlinked/relative boundaries match.
    let stop = boundary.map(|b| fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf()));
    let start = current.clone();

    loop {
        // Check for session file or git
        if current.join(".gnawtreewriter_session.json").exists() || current.join(".git").exists() {
            return current;
        }

        if let Some(stop) = &stop {
            if &current == stop {
                // Boundary reached without a marker: the boundary IS the root.
                return current;
            }
        }

        if !current.pop() {
            // Reached root without finding anything, return start path (fallback)
            return start;
        }
    }
}

/// Position-aligned byte difference between two source texts (Fas 3):
/// differing bytes at shared positions, plus the length delta.
fn count_changed_bytes(before: &str, after: &str) -> usize {
    before
        .bytes()
        .zip(after.bytes())
        .filter(|(a, b)| a != b)
        .count()
        + before.len().abs_diff(after.len())
}

/// Canonical shape of a rejection verdict (Fas 5.1) — shared by
/// GnawTreeWriter::set_verdict and batch validation so agents get the
/// identical edit_verdict contract from both paths.
pub(crate) fn verdict_json(
    level: &str,
    score: f32,
    findings: Vec<serde_json::Value>,
    suggestions: Vec<String>,
) -> serde_json::Value {
    serde_json::json!({
        "level": level,
        "score": score,
        "findings": findings,
        "suggestions": suggestions,
    })
}

/// Fas 4 shared helper: impact report when `deltas` contain a
/// SignatureChange on a named node with indexed callers, based on the
/// knowledge graph under the project root of `file_path`. None when the
/// edit does not change a signature, the node is unnamed, or the index
/// has no callers — omitted downstream, never an error.
pub(crate) fn signature_impact_for(
    file_path: &str,
    resolved: &TreeNode,
    deltas: &[crate::core::edit_delta::EditDelta],
) -> Option<serde_json::Value> {
    let signature_changed = deltas
        .iter()
        .any(|d| matches!(d.kind, crate::core::edit_delta::DeltaKind::SignatureChange));
    if !signature_changed {
        return None;
    }
    let name = resolved.get_name()?;
    let root = find_project_root(Path::new(file_path));
    let analyzer = crate::llm::ImpactAnalyzer::new_with_root(&root);
    let ir = analyzer.analyze_impact(&name, file_path).ok()?;
    let mut sites = Vec::new();
    for af in &ir.affected_files {
        for cp in &af.call_paths {
            sites.push(format!("{}:{}", af.file_path, cp));
        }
    }
    let callers = sites.len();
    if callers == 0 {
        return None;
    }
    let mut payload = serde_json::json!({
        "symbol": name,
        "callers": callers,
        "sites": sites,
    });
    // Fas 4.2 step 1: surface how much of the count is conservative
    // (unknown definition sites) so agents can scale their confidence.
    if ir.unresolved_calls > 0 {
        payload["unresolved"] = serde_json::json!(ir.unresolved_calls);
    }
    Some(payload)
}

#[cfg(test)]
mod annotation_insert_regression {
    use super::*;

    #[test]
    fn insert_into_a_comment_lands_after_it_never_inside() {
        // ── Regression (2026-11-19) ────────────────────────────────────────
        // A comment node has no interior. Positions 0/1/2 used to compute an
        // offset INSIDE it, which broke four languages at once (measured:
        // Rust //! header -> E0753; Bash -> code above the shebang; Go ->
        // build tag ignored; JS -> code swallowed by the block comment,
        // valid syntax and exit 0). The fix reads node_type (tree-based, no
        // per-language tokens), and MUST keep saying so on stderr.
        let cases: [(&str, &str, &str, &str); 4] = [
            (
                "doc.rs",
                "//! Header one.\n//! Header two.\n//! Header three.\n\npub fn a() {}\n",
                "pub fn appended() {}",
                "//! Header one.",
            ),
            (
                "s.sh",
                "#!/usr/bin/env bash\n# Deploy helper.\n\necho one\n",
                "echo injected",
                "#!/usr/bin/env bash",
            ),
            (
                "g.go",
                "//go:build linux\n\npackage main\n",
                "var injected = 1",
                "//go:build linux",
            ),
            (
                "j.js",
                "/* Block header.\n * Second line.\n */\n\nfunction alpha() {}\n",
                "const injected = 1;",
                "/* Block header.",
            ),
        ];

        for (name, code, payload, header_line) in cases {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(name);
            std::fs::write(&path, code).unwrap();
            let path_str = path.to_str().unwrap().to_string();

            let mut gtw = GnawTreeWriter::new(&path_str).unwrap();
            // Path "0" is the FIRST CHILD (the header comment), which is the
            // exact call that used to split the header.
            gtw.edit(
                EditOperation::Insert {
                    parent_path: "0".to_string(),
                    position: 1,
                    content: payload.to_string(),
                },
                false,
            )
            .unwrap_or_else(|e| panic!("{name}: insert must not fail: {e}"));

            let after = std::fs::read_to_string(&path).unwrap();
            let lines: Vec<&str> = after.lines().collect();

            assert_eq!(
                lines[0].trim(),
                header_line,
                "{name}: the header line must stay FIRST (got {after:?})"
            );

            let header_end = lines
                .iter()
                .position(|l| l.trim() == header_line)
                .expect("header present");
            let payload_at = lines
                .iter()
                .position(|l| l.contains(payload))
                .unwrap_or_else(|| panic!("{name}: payload missing: {after:?}"));
            assert!(
                payload_at > header_end,
                "{name}: payload must land AFTER the header, not inside/before it: {after:?}"
            );

            // The payload must never sit inside a block comment: the closing
            // marker has to come BEFORE it.
            if let Some(close) = lines.iter().position(|l| l.contains("*/")) {
                assert!(
                    payload_at > close,
                    "{name}: payload swallowed by the block comment: {after:?}"
                );
            }
        }
    }

    /// The file header is a RUN of comment nodes: a shebang plus a license
    /// banner, or a doc header plus blank-ish continuation. Landing between two
    /// lines of that run is the same defect, so the whole run must be cleared.
    #[test]
    fn insert_clears_the_whole_leading_comment_run() {
        let code = "# one\n# two\n# three\n\nset -e\n";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.sh");
        std::fs::write(&path, code).unwrap();
        let path_str = path.to_str().unwrap().to_string();

        let mut gtw = GnawTreeWriter::new(&path_str).unwrap();
        gtw.edit(
            EditOperation::Insert {
                parent_path: "0".to_string(),
                position: 1,
                content: "echo injected".to_string(),
            },
            false,
        )
        .unwrap();

        let after = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = after.lines().collect();
        let last_header = lines
            .iter()
            .position(|l| l.trim() == "# three")
            .expect("third header line present");
        let payload = lines
            .iter()
            .position(|l| l.contains("echo injected"))
            .expect("payload present");
        assert!(
            payload > last_header,
            "payload must clear the WHOLE comment run, not just the first node: {after:?}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A comment is ONE node, whatever the grammar nests inside it.
    ///
    /// tree-sitter-rust 0.24 gave `line_comment` children (`outer_doc_comment_marker`,
    /// `doc_comment`, `//`, `/`). In a flat node list that moved the entry before
    /// a function from the sibling `0 [line_comment]` to the grandchild
    /// `0.2 [doc_comment]`, and Motor2's attached-comment deletion — which
    /// verifies siblinghood by parent path — stopped finding it, leaving doc
    /// comments on disk after a delete (FEEDBACK_FRAN_MOTOR2_2026-11-12 §1).
    /// The Writer flattens them at construction, so every consumer sees the old
    /// shape again; this test pins it at the SOURCE rather than at one tool.
    #[test]
    fn comment_nodes_are_leaves_after_construction() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.rs");
        std::fs::write(
            &path,
            "/// Doc line one.\n/// Doc line two.\nfn target() {}\n\nfn other() {}\n",
        )
        .unwrap();

        let writer = GnawTreeWriter::new(path.to_str().unwrap()).unwrap();
        let tree = writer.analyze();

        let comment = tree
            .children
            .iter()
            .find(|c| c.node_type.contains("comment"))
            .expect("the doc comment must be a direct child of the root");
        assert!(
            comment.children.is_empty(),
            "comment must be a leaf, has {} child(ren): {:?}",
            comment.children.len(),
            comment
                .children
                .iter()
                .map(|c| c.node_type.as_str())
                .collect::<Vec<_>>()
        );

        // The consumer's walk: the node BEFORE the function, by index, is the
        // comment — and it is a sibling (same parent), not a descendant.
        let idx = tree
            .children
            .iter()
            .position(|c| c.node_type == "function_item")
            .expect("target function");
        assert!(idx > 0, "a comment must precede the function");
        let before = &tree.children[idx - 1];
        assert!(
            before.node_type.contains("comment"),
            "entry before the function is {:?}, not a comment",
            before.node_type
        );
        assert_eq!(before.path.rsplit_once('.').map(|(p, _)| p), None);
    }

    fn parse_tree(code: &str) -> TreeNode {
        let parser = crate::parser::get_parser(Path::new("x.rs")).unwrap();
        parser.parse_lenient(code).0.unwrap()
    }

    /// Parse a snippet as a specific language, by giving the router a filename
    /// whose extension picks that grammar. Needed because the skeleton/naming
    /// rules are per-grammar: a bash function names itself with a `word` child
    /// and a JS method with a `property_identifier`, and only a real file of
    /// that language proves the rule.
    fn parse_tree_in(code: &str, file_name: &str) -> TreeNode {
        let parser = crate::parser::get_parser(Path::new(file_name)).unwrap();
        parser.parse_lenient(code).0.unwrap()
    }

    /// Depth-first search for the first node of a given type — the same walk a
    /// consumer does when it resolves a name or a path.
    fn find_kind<'a>(n: &'a TreeNode, kind: &str) -> Option<&'a TreeNode> {
        if n.node_type == kind {
            return Some(n);
        }
        n.children.iter().find_map(|c| find_kind(c, kind))
    }

    /// Field finding 2026-11-10: `--preview` for JSON rendered the raw text
    /// split while the apply went through `json_semantic_edit` — a preview of a
    /// document that would never exist. The invariant that pins the fix:
    /// **after applying an edit, previewing the same edit must show no change.**
    #[test]
    fn json_preview_and_apply_agree() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cfg.json");
        std::fs::write(&path, "{\n  \"name\": \"old\",\n  \"keep\": 1\n}\n").unwrap();

        let op = || EditOperation::Edit {
            node_path: "name".to_string(), // JSON navigates key names, not positions
            content: "\"new\"".to_string(),
        };

        let writer = GnawTreeWriter::new(path.to_str().unwrap()).unwrap();
        let before = writer.get_source().to_string();
        let preview_before = writer.preview_edit(op()).unwrap();
        assert_ne!(
            preview_before, before,
            "preview of a pending change must show a change"
        );

        let mut writer = GnawTreeWriter::new(path.to_str().unwrap()).unwrap();
        writer.edit(op(), false).unwrap();
        let applied = std::fs::read_to_string(&path).unwrap();
        assert!(
            applied.contains("\"new\""),
            "the apply wrote the value: {applied}"
        );

        // Fresh handle: the claim is about what a caller sees on disk.
        let reread = GnawTreeWriter::new(path.to_str().unwrap()).unwrap();
        let preview_after = reread.preview_edit(op()).unwrap();
        assert_eq!(
            preview_after, applied,
            "preview and apply disagree for JSON — the preview showed a document that does not exist"
        );
    }

    fn temp_rust_file(code: &str) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.rs");
        std::fs::write(&path, code).unwrap();
        let path_str = path.to_str().unwrap().to_string();
        (dir, path_str)
    }

    /// J1 (2026-11-08, rapport 2026-11-05): JSON-strängnoder ska kunna
    /// redigeras i BÅDA citat-formerna (ociterad = literal; citerad =
    /// JSON-värde) — förr nekades båda ("expected ident"/"trailing
    /// characters") eftersom rad-splicing aldrig kan fungera mot den
    /// positionsblinda JSON-parsern. Nu: värde-nivå + re-serialisering.
    #[test]
    fn json_edit_both_quote_forms_and_nesting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flow.json");
        let original = concat!(
            "{\n",
            "  \"name\": \"gammal\",\n",
            "  \"steps\": [\n",
            "    {\"path\": \"/a\", \"expect_status\": 200}\n",
            "  ]\n",
            "}\n"
        );
        std::fs::write(&path, original).unwrap();
        let path_str = path.to_str().unwrap().to_string();

        // OCITERAD text → literal sträng (ergonomin ur rapporten).
        let mut w = GnawTreeWriter::new(&path_str).unwrap();
        w.edit(
            EditOperation::Edit {
                node_path: "name".into(),
                content: "ny rubrik".into(),
            },
            false,
        )
        .unwrap();
        let doc: serde_json::Value = serde_json::from_str(w.get_source()).unwrap();
        assert_eq!(doc["name"], serde_json::json!("ny rubrik"));

        // CITERAD JSON → tolkas som JSON-värde (samma resultat).
        let mut w = GnawTreeWriter::new(&path_str).unwrap();
        w.edit(
            EditOperation::Edit {
                node_path: "name".into(),
                content: "\"citerad form\"".into(),
            },
            false,
        )
        .unwrap();
        let doc: serde_json::Value = serde_json::from_str(w.get_source()).unwrap();
        assert_eq!(doc["name"], serde_json::json!("citerad form"));

        // Nästlad path med array-index.
        let mut w = GnawTreeWriter::new(&path_str).unwrap();
        w.edit(
            EditOperation::Edit {
                node_path: "steps.0.path".into(),
                content: "/b".into(),
            },
            false,
        )
        .unwrap();
        let doc: serde_json::Value = serde_json::from_str(w.get_source()).unwrap();
        assert_eq!(doc["steps"][0]["path"], serde_json::json!("/b"));

        // Tal-nod: giltig JSON krävs (ociterad text nekas med vägledning).
        let mut w = GnawTreeWriter::new(&path_str).unwrap();
        let err = w
            .edit(
                EditOperation::Edit {
                    node_path: "steps.0.expect_status".into(),
                    content: "tvåhundra".into(),
                },
                false,
            )
            .unwrap_err();
        assert!(err.to_string().contains("not valid JSON"), "{err}");
        assert!(err.to_string().contains("string nodes"), "{err}");
    }

    /// J1: nyckelordningen bevaras vid re-serialisering (preserve_order)
    /// — utan den vore varje JSON-edit diff-brus över hela filen.
    #[test]
    fn json_edit_preserves_key_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ordning.json");
        std::fs::write(
            &path,
            "{\n  \"zeta\": 1,\n  \"alpha\": 2,\n  \"middle\": {\n    \"z_last\": \"x\",\n    \"a_first\": \"y\"\n  }\n}\n",
        )
        .unwrap();
        let path_str = path.to_str().unwrap().to_string();
        let mut w = GnawTreeWriter::new(&path_str).unwrap();
        w.edit(
            EditOperation::Edit {
                node_path: "middle.z_last".into(),
                content: "ändrad".into(),
            },
            false,
        )
        .unwrap();
        let src = w.get_source();
        let zeta = src.find("\"zeta\"").unwrap();
        let alpha = src.find("\"alpha\"").unwrap();
        assert!(
            zeta < alpha,
            "nyckelordningen bevaras (zeta före alpha): {src}"
        );
        let z_last = src.find("\"z_last\"").unwrap();
        let a_first = src.find("\"a_first\"").unwrap();
        assert!(z_last < a_first, "nästlade nycklar orörda i ordning: {src}");
    }

    /// J1: edit ändrar ALDRIG struktur i smyg — okänd nyckel och utanför-
    /// gräns-index nekas högt (samma kontrakt som kod-språken: edit ≠ insert).
    #[test]
    fn json_edit_refuses_structural_sneak() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vakt.json");
        std::fs::write(&path, "{\"a\": [1, 2]}\n").unwrap();
        let path_str = path.to_str().unwrap().to_string();

        let mut w = GnawTreeWriter::new(&path_str).unwrap();
        let err = w
            .edit(
                EditOperation::Edit {
                    node_path: "saknad_nyckel".into(),
                    content: "\"x\"".into(),
                },
                false,
            )
            .unwrap_err();
        // Okänd nyckel nekas HÖGT — antingen i path-upplösningen (trädet
        // känner bara existerande noder) eller i den semantiska editen.
        let m = err.to_string();
        assert!(
            m.contains("does not exist") || m.contains("Could not resolve"),
            "okänd nyckel ska nekas högt: {m}"
        );

        let mut w = GnawTreeWriter::new(&path_str).unwrap();
        let err = w
            .edit(
                EditOperation::Edit {
                    node_path: "a.5".into(),
                    content: "9".into(),
                },
                false,
            )
            .unwrap_err();
        let m = err.to_string();
        assert!(
            m.contains("out of bounds") || m.contains("Could not resolve"),
            "utanför-gräns-index ska nekas högt: {m}"
        );
    }

    /// Regression: the Guardian must compare the old NODE content with the
    /// new NODE content. It was wired against the whole modified file,
    /// which made the volume/complexity checks dead code.
    #[test]
    fn guardian_blocks_drastic_node_reduction() {
        // `helper` keeps whole-file volume/complexity high after the edit:
        // the pre-fix wiring (Guardian comparing node vs WHOLE FILE) passed
        // this edit; node-vs-node correctly blocks it.
        let code = concat!(
            "fn big() {\n",
            "    // alpha comment\n",
            "    // beta comment\n",
            "    // gamma comment\n",
            "    if true { } else { }\n",
            "    for i in 0..10 { }\n",
            "    match 1 { _ => {} }\n",
            "}\n",
            "fn helper() {\n",
            "    if true { } else { }\n",
            "    for i in 0..10 { }\n",
            "    match 1 { _ => {} }\n",
            "}\n",
        );
        let (_dir, path) = temp_rust_file(code);
        let mut gtw = GnawTreeWriter::new(&path).unwrap();

        let result = gtw.edit(
            EditOperation::Edit {
                node_path: "@fn:big".to_string(),
                content: "fn big() {}\n".to_string(),
            },
            false,
        );

        let msg = format!(
            "{}",
            result.expect_err("Guardian should block a drastic reduction")
        );
        assert!(
            msg.contains("GUARDIAN BLOCK"),
            "expected GUARDIAN BLOCK, got: {}",
            msg
        );
    }

    #[test]
    fn guardian_allows_equal_size_edit() {
        let code = concat!(
            "fn small() {\n",
            "    // alpha comment\n",
            "    let x = 1;\n",
            "}\n",
        );
        let (_dir, path) = temp_rust_file(code);
        let mut gtw = GnawTreeWriter::new(&path).unwrap();

        let result = gtw.edit(
            EditOperation::Edit {
                node_path: "@fn:small".to_string(),
                content: "fn small() {\n    // beta comment\n    let x = 1;\n}\n".to_string(),
            },
            false,
        );

        assert!(
            result.is_ok(),
            "benign edit should pass: {:?}",
            result.err()
        );
    }

    /// T4 (issue log 2026-10-19): an edit whose content equals the node
    /// content is a SUCCESSFUL no-change — Ok + changed=false, verdict
    /// notice set, nothing written, history row recorded.
    #[test]
    fn edit_noop_reports_changed_false() {
        let code = "fn small() {\n    let x = 1;\n}\n";
        let (_dir, path) = temp_rust_file(code);
        let mut gtw = GnawTreeWriter::new(&path).unwrap();
        let current = gtw.show_node("@fn:small").unwrap();
        let before = std::fs::read_to_string(&path).unwrap();

        let result = gtw.edit(
            EditOperation::Edit {
                node_path: "@fn:small".to_string(),
                content: current,
            },
            false,
        );

        assert!(
            result.is_ok(),
            "NO-OP must not be an error: {:?}",
            result.err()
        );
        let receipt = gtw.last_receipt.clone().expect("receipt present");
        assert!(!receipt.changed, "changed=false on a NO-OP");
        assert!(receipt.verified);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before,
            "file must be untouched after a NO-OP"
        );
        // The verdict notice still tells the story.
        let verdict = gtw.last_edit_verdict().expect("verdict present");
        assert_eq!(verdict["level"], "notice");
        assert_eq!(verdict["findings"][0]["rule"], "no_op");
    }

    /// B3: outline skeleton — noise kinds collapse into a count, named
    /// Scoped skeleton (owner directive 2026-11-27; Motor2 Fynd 1+2): a deep
    /// block in a large file must be reachable by naming its subtree. Unscoped,
    /// the 500-node budget is spent on the file's head and the block is
    /// invisible at ANY max_depth — measured on Motor2's resurs_heart.rs, where
    /// `heart_tick` (node 105) and its `Unloaded` if-block never appeared.
    #[test]
    fn skeleton_subtree_reaches_a_deep_block() {
        // Build a file where the interesting function sits AFTER enough items
        // that an unscoped 500-node walk would spend its budget before reaching
        // it. 200 small structs is plenty without making the test slow.
        let mut src = String::new();
        for i in 0..200 {
            src.push_str(&format!("pub struct Fill{i} {{ a: u16 }}\n"));
        }
        src.push_str(
                "pub fn deep_target() -> u8 {\n    if true {\n        7\n    } else {\n        8\n    }\n}\n",
            );
        let tree = parse_tree(&src);

        // Find the function by NAME — a positional guess is exactly the trap
        // this feature removes, so the test must not fall into it either.
        fn find<'a>(n: &'a TreeNode, name: &str) -> Option<&'a TreeNode> {
            if n.get_name().as_deref() == Some(name) {
                return Some(n);
            }
            n.children.iter().find_map(|c| find(c, name))
        }
        let target = find(&tree, "deep_target").expect("deep_target must exist in the fixture");

        let (text, visible, _collapsed, label) = skeleton_subtree(&tree, &target.path, 3, true)
            .expect("deep_target must be addressable by its own path");
        assert!(
            label.contains("deep_target"),
            "the label must name the scoped node: {label}"
        );
        assert!(visible > 0, "the scoped walk must render something");
        assert!(
            text.contains("deep_target"),
            "the scoped subtree must render the function: {text}"
        );
    }

    /// An unknown node path is a LOUD error, never a silent whole-file fallback
    /// — that fallback is how a scoped request becomes an unscoped dump the
    /// caller cannot detect.
    #[test]
    fn skeleton_subtree_refuses_an_unknown_path() {
        let tree = parse_tree("pub fn a() -> u8 { 1 }\n");
        let err = skeleton_subtree(&tree, "999999", 2, true)
            .expect_err("an unknown path must not fall back to the whole file");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("no node at path"),
            "the error must name the problem: {msg}"
        );
        assert!(
            msg.contains("list_nodes") || msg.contains("search_nodes"),
            "the error must name the recovery: {msg}"
        );
    }

    /// Scoped depth is RELATIVE to the scoped root, so "max_depth: 2" inside a
    /// function means two levels inside that function — not two from the file.
    #[test]
    fn scoped_depth_is_relative_to_the_scoped_root() {
        let src = "pub fn outer() -> u8 {\n    if true {\n        let x = 1;\n        x\n    } else {\n        0\n    }\n}\n";
        let tree = parse_tree(src);
        // Node 0 is the function (the first named item).
        let (text, _n, _c, _l) = skeleton_subtree(&tree, "0", 2, true).expect("scoped");
        // The outer function line is depth 0 and must be present.
        assert!(
            text.contains("outer"),
            "the scoped root itself must render: {text}"
        );
        // At depth 2 we should not yet see deep grandchildren.
        let deepest = text
            .lines()
            .map(|l| l.len() - l.trim_start().len())
            .max()
            .unwrap_or(0);
        assert!(
            deepest <= 4,
            "depth must be relative (<=2 levels = 4 spaces), saw {deepest}: {text}"
        );
    }
    /// structure stays; raw mode keeps everything.
    #[test]
    fn skeleton_outline_collapses_noise_but_keeps_named() {
        let code = "//! Module doc.\nuse std::fmt;\n\n/// Doc.\n#[derive(Clone)]\npub struct Widget { pub a: u16 }\n\npub fn make() -> Widget { Widget { a: 1 } }\n";
        let tree = parse_tree(code);
        let (text, visible, collapsed) = skeleton_outline(&tree, 5, true);
        assert!(text.contains("Widget"), "named stays: {text}");
        assert!(text.contains("make"), "named fn stays: {text}");
        assert!(!text.contains("use_declaration"), "use collapsed: {text}");
        assert!(!text.contains("line_comment"), "comment collapsed: {text}");
        assert!(collapsed >= 2, "noise counted: collapsed={collapsed}");
        assert!(visible >= 2);
        // Raw keeps everything — the old behavior, one flag away.
        let (raw_text, raw_visible, raw_collapsed) = skeleton_outline(&tree, 5, false);
        assert!(raw_text.contains("use_declaration"));
        assert!(raw_text.contains("line_comment"));
        assert!(raw_visible > visible || raw_collapsed == 0);
    }

    /// AN UNNAMED CONTAINER MUST NOT HIDE ITS NAMED CHILDREN.
    ///
    /// Measured 2026-11-28 against two independent consumers, both of whom
    /// reported it as "GTW cannot see my code":
    ///   * Motor2, scripts/commit-build-deploy.sh (341 lines, bash) -> ONE node.
    ///   * GnawRelay, clients/opencode/gnawrelay-client.js -> the four functions
    ///     inside `export default Plugin.define({...})` were invisible.
    ///
    /// The cause was one early return: a node without a name was not printed AND
    /// its children were skipped. Scaffolding is not a leaf.
    ///
    /// This test fails if that early return comes back. It also pins that
    /// crossing a container does not invent a phantom indent level.
    #[test]
    fn unnamed_containers_do_not_hide_their_named_children() {
        // The GnawRelay shape: the code lives in a CALL ARGUMENT, so it sits
        // under export_statement -> call_expression -> arguments -> object.
        let js = r#"import { Plugin } from "x";

const DEFAULT_BASE = "http://localhost:9630";

export default Plugin.define({
  id: "relay-client",
  async setup(ctx) {
    function fetchInbox() {
      return ctx.storage.get("inbox");
    }
    return { fetchInbox };
  },
});
"#;
        let tree = parse_tree_in(js, "x.js");
        // max_depth counts RAW levels, by contract: a skipped container still
        // consumes its level, so `max_depth` keeps the meaning the caller
        // expects. `fetchInbox` is 7 raw levels down (program, export_statement,
        // call_expression, arguments, object, method_definition, statement_block)
        // — WITH the fix it is reachable at 7, and before it was unreachable at
        // ANY depth because the walk stopped at export_statement.
        let (text, _v, _c) = skeleton_outline(&tree, 7, true);

        assert!(
            text.contains("fetchInbox"),
            "a function nested in a call argument must be visible at its raw depth:\n{text}"
        );
        assert!(
            text.contains("setup"),
            "the enclosing method must be named:\n{text}"
        );
        assert!(
            text.contains("DEFAULT_BASE"),
            "top-level declarations must stay — do not trade one blind spot for another:\n{text}"
        );
        // THE REGRESSION GUARD: at a depth that reaches the method but not its
        // body, the container is crossed, not obstructive.
        let (shallow, _v2, _c2) = skeleton_outline(&tree, 6, true);
        assert!(
            shallow.contains("setup"),
            "the method itself must be visible one level shallower:\n{shallow}"
        );
        // Skipped containers must not contribute indentation: `setup` sits 5 raw
        // levels deep, but only PRINTED ancestors may indent.
        let line = text
            .lines()
            .find(|l| l.trim_end().ends_with("[method_definition] setup"))
            .unwrap_or_else(|| panic!("setup not visible:\n{text}"));
        let indent = line.len() - line.trim_start().len();
        assert!(
            indent <= 4,
            "a skipped container must not indent its children (indent={indent}):\n{text}"
        );
    }

    /// The Motor2 shape: bash declares a function's name as a plain `word`
    /// child, and the whole body hangs off `function_definition`. Before the fix
    /// a 341-line script rendered as a single node — in BOTH modes.
    #[test]
    fn bash_functions_are_named_and_their_bodies_reached() {
        let bash = r#"#!/usr/bin/env bash
set -euo pipefail

build_release() {
  echo building
  cargo build --release
}

deploy() {
  build_release
}

deploy
"#;
        let tree = parse_tree_in(bash, "x.sh");
        let (text, _v, _c) = skeleton_outline(&tree, 4, true);

        for name in ["build_release", "deploy"] {
            assert!(
                text.contains(name),
                "a bash function must be named — {name} missing:\n{text}"
            );
        }
        // More than the root: the walk went INTO the functions, it did not just
        // print a name and stop.
        assert!(
            text.lines().filter(|l| l.contains('[')).count() > 3,
            "a shell script must not collapse to one node:\n{text}"
        );
    }

    /// A NODE'S NAME IS ITS NAME — never the first identifier found inside it.
    ///
    /// The old deep fallback scanned grandchildren and invented names: a Rust
    /// `block` was called "a" (a local variable) and a JS `method_definition`
    /// was called "ctx" (its first parameter). A wrong name is worse than no
    /// name, because name-addressed lookups then target a neighbour.
    #[test]
    fn a_nodes_name_is_not_borrowed_from_a_child() {
        let rust = "fn one() {\n    let a = 1;\n    println!(\"{a}\");\n}\n";
        let tree = parse_tree(rust);
        let block = find_kind(&tree, "block").expect("the fn body is a block");
        assert_eq!(
            block.get_name(),
            None,
            "a block is not named after a local variable inside it"
        );
        assert_eq!(
            find_kind(&tree, "function_item")
                .unwrap()
                .get_name()
                .as_deref(),
            Some("one")
        );

        // The JS method keeps its real name, not its parameter's.
        let js = "export default Plugin.define({ id: \"x\", async setup(ctx) { return ctx; } });\n";
        let jt = parse_tree_in(js, "x.js");
        let m = find_kind(&jt, "method_definition").expect("a method");
        assert_eq!(m.get_name().as_deref(), Some("setup"), "not the parameter");
    }

    /// A RUN OF IDENTICAL SIBLINGS IS ONE FACT, NOT N — and the range must keep
    /// every address usable.
    ///
    /// Measured 2026-11-29 on real consumer files: 47 % of
    /// Motor2/scripts/commit-build-deploy.sh's skeleton rows and 46 % of
    /// GnawRelay's verify-real-session.sh were runs of >= 3 identical siblings
    /// (`[command] say` 32 times, `[command] die` 11 times). Every repeated row
    /// costs the reader's context and says nothing new after the first, which is
    /// exactly what a small model cannot afford.
    ///
    /// The compression must NOT trade context for reachability: both endpoints
    /// stay, so every path is still known and a middle node is still addressable.
    /// The second half of this test proves that claim instead of asserting it.
    #[test]
    fn identical_sibling_runs_are_a_range_but_stay_addressable() {
        let bash = r#"#!/usr/bin/env bash
set -euo pipefail
say one
say two
say three
say four
say five
say six
echo distinct-a
echo distinct-b
"#;
        let tree = parse_tree_in(bash, "x.sh");
        let (text, _v, _c) = skeleton_outline(&tree, 2, true);

        // The run is summarised...
        assert!(
            text.contains("more identical [command] say"),
            "a 6-long identical run must be summarised, not repeated:\n{text}"
        );
        // ...as at most the endpoints plus the note.
        assert!(
            text.matches("[command] say").count() <= 3,
            "the six `say` rows must collapse to at most endpoints + note:\n{text}"
        );
        // ...and DISTINCT siblings next to them are untouched: two \`echo\` calls
        // are below the threshold and carry different content, so they stay.
        assert_eq!(
            text.matches("[command] echo").count(),
            2,
            "siblings that are NOT identical must not be merged:\n{text}"
        );

        // REACHABILITY IS THE POINT: the endpoints are printed, and a node in
        // the MIDDLE of the hidden range is still a valid address.
        assert!(
            text.contains("2..7"),
            "the range names both endpoints:\n{text}"
        );
        let middle = tree
            .find_path("5")
            .expect("a middle node of the range must still exist in the tree");
        assert_eq!(middle.node_type, "command");
        assert!(
            middle.content.contains("say four"),
            "the middle node is intact: {:?}",
            middle.content
        );
    }

    /// The compression must never fire in RAW mode — `--raw` promises the whole
    /// dump, and a summary there would be a silent lie about what was asked for.
    #[test]
    fn raw_mode_never_compresses_runs() {
        let bash = "say one\nsay two\nsay three\nsay four\n";
        let tree = parse_tree_in(bash, "x.sh");
        let (text, _v, _c) = skeleton_outline(&tree, 3, false);
        assert!(
            !text.contains("more identical"),
            "raw mode must not summarise anything:\n{text}"
        );
        assert_eq!(
            text.matches("[command] say").count(),
            4,
            "raw mode lists every node:\n{text}"
        );
    }

    /// B2 detector: lines that ALREADY lived outside the node's span are
    #[test]
    fn duplicate_attribute_guard_rejects_reinclusion() {
        // Dogfood finding 2026-11-10: replacing a node whose leading
        // sibling is #[test] with content that STARTS with #[test] must
        // be rejected loudly (E_DUPLICATE_ATTRIBUTE) — valid Rust, so the
        // syntax gate cannot catch it, and a doubled #[test] registers the
        // test twice.
        let lines: Vec<&str> = vec!["#[test]", "fn t() { let a = 1; }"];
        let err = check_duplicate_attribute_above(&lines, 2, "#[test]\nfn t() { let a = 2; }")
            .expect_err("re-included attribute must be rejected");
        assert!(format!("{err:#}").contains("E_DUPLICATE_ATTRIBUTE"));

        // Replacement WITHOUT the attribute passes (the correct fix shape).
        check_duplicate_attribute_above(&lines, 2, "fn t() { let a = 2; }").unwrap();

        // Different attribute above: still rejected (same-line collision).
        let lines2: Vec<&str> = vec!["#[cfg(test)]", "fn t() {}"];
        let err2 = check_duplicate_attribute_above(&lines2, 2, "#[cfg(test)]\nfn t() {}")
            .expect_err("must reject");
        assert!(format!("{err2:#}").contains("E_DUPLICATE_ATTRIBUTE"));

        // No attribute above: anything goes.
        let lines3: Vec<&str> = vec!["pub struct S;", "fn t() {}"];
        check_duplicate_attribute_above(&lines3, 2, "#[test]\nfn t() {}").unwrap();

        // Doc comment between attribute and node stops the scan conservatively
        // (attribute-above-doc layout is missed, never false-positived).
        let lines4: Vec<&str> = vec!["#[test]", "/// docs", "fn t() {}"];
        check_duplicate_attribute_above(&lines4, 3, "#[test]\nfn t2() {}").unwrap();
    }
    /// other code, not remnants; true insertion remnants fire.
    #[test]
    fn replacement_remnant_detector_is_sound() {
        let old = "fn big() {\n    if true { } else { }\n    for i in 0..10 { }\n}\n";
        let new = "fn big() {}\n";
        // The reported B2 signature: new content + the OLD body surviving
        // below — no other code existed outside the node span.
        let original_solo = old;
        let modified_solo = "fn big() {}\n    if true { } else { }\n    for i in 0..10 { }\n}\n";
        let detected = detect_replacement_remnant(modified_solo, original_solo, old, new, 1, 4);
        assert!(
            detected.is_some(),
            "insertion remnant must fire: {detected:?}"
        );

        // The same lines living in a HELPER below the node: other code —
        // must NOT fire (this was the guardian-test false positive).
        let original =
            "fn big() {\n    if true { } else { }\n    for i in 0..10 { }\n}\n\nfn helper() {\n    if true { } else { }\n    for i in 0..10 { }\n}\n";
        let modified_helper = "fn big() {}\n\nfn helper() {\n    if true { } else { }\n    for i in 0..10 { }\n    match 1 { _ => {} }\n}\n";
        let detected = detect_replacement_remnant(modified_helper, original, old, new, 1, 4);
        assert!(
            detected.is_none(),
            "other code is not a remnant: {detected:?}"
        );
    }

    /// B2-HARDENING regression (2026-11-16, GTW_MCP_ISSUE_LOG): the
    /// degenerate-span variant — the old body survives as a SIBLING (the
    /// Motor2 incident signature: `}pub fn parse_items {` glued to the new
    /// closing brace). The span-based remnant detector can't see it (its
    /// classification excludes lines outside the broken span); the
    /// span-independent duplicate check must.
    #[test]
    fn duplicate_definition_check_rejects_new_same_name_sibling() {
        let original_tree = parse_tree("pub fn alpha() -> u8 { 1 }\n\npub fn beta() -> u8 { 2 }\n");
        let modified_tree = parse_tree(
            "pub fn alpha() -> u8 { 9 }\n\npub fn alpha() -> u8 { 1 }\n\npub fn beta() -> u8 { 2 }\n",
        );
        let err = check_duplicate_definitions(&original_tree, &modified_tree)
            .expect_err("dubbel definition ska nekas");
        let msg = format!("{err:#}");
        assert!(msg.contains("DUPLICATE DEFINITION"), "{msg}");
        assert!(msg.contains("alpha"), "{msg}");
    }

    /// Legitima fall ska PASSERA: samma metodnamn i olika impl-block är
    /// The baseline rule (owner directive 2026-11-27): a legitimate change must
    /// not be blocked by an ALREADY-EXISTING, unrelated problem — and that
    /// problem must be REPORTED rather than hidden.
    #[test]
    fn preexisting_duplicates_are_reported_without_blocking() {
        let broken = parse_tree(
            "pub fn dup() -> u8 { 1 }\npub fn dup() -> u8 { 2 }\npub fn fine() -> u8 { 3 }\n",
        );
        let reported = preexisting_duplicate_definitions(&broken);
        assert_eq!(
            reported.len(),
            1,
            "the pre-existing duplicate must be reported"
        );
        assert!(reported[0].contains("dup"), "{reported:?}");
        assert!(reported[0].contains("×2"), "{reported:?}");

        // The unrelated edit is ALLOWED: same tree before and after for the
        // duplicate key, so the baseline rule leaves it alone.
        let edited = parse_tree(
            "pub fn dup() -> u8 { 1 }\npub fn dup() -> u8 { 2 }\npub fn fine() -> u8 { 30 }\n",
        );
        check_duplicate_definitions(&broken, &edited)
            .expect("editing an unrelated function must not be blamed for a pre-existing dup");
    }

    /// A CLEAN file reports nothing — the warning must not be noise.
    #[test]
    fn a_clean_file_reports_no_preexisting_duplicates() {
        let clean = parse_tree("pub fn a() -> u8 { 1 }\npub fn b() -> u8 { 2 }\n");
        assert!(
            preexisting_duplicate_definitions(&clean).is_empty(),
            "a clean file must produce no warning"
        );
    }

    /// The baseline rule must not become a loophole: a NEW duplicate is still
    /// The duplicate key must be STRUCTURAL, not positional (measured 2026-11-27).
    ///
    /// A struct rewrite that touched nothing else was refused with
    /// "21.2 function_item expected_model_id ×2" because the positional parent
    /// index had moved. Two cfg-gated functions are LEGAL and were already there;
    /// a valid edit must not be blocked by them, and `quick_replace` must agree
    /// with `edit_node` about what counts as a duplicate.
    #[test]
    fn a_positional_shift_does_not_look_like_a_new_duplicate() {
        // The same two cfg-gated definitions, at DIFFERENT positional depths, plus
        // an unrelated struct that an edit would resize.
        let before = parse_tree(
            "pub struct Keep { pub n: u32 }\n\
                 #[cfg(feature = \"a\")]\n\
                 pub fn pick() -> u32 { 1 }\n\
                 #[cfg(not(feature = \"a\"))]\n\
                 pub fn pick() -> u32 { 2 }\n",
        );
        let after = parse_tree(
            "pub struct Keep { pub n: u32, pub label: String }\n\
                 #[cfg(feature = \"a\")]\n\
                 pub fn pick() -> u32 { 1 }\n\
                 #[cfg(not(feature = \"a\"))]\n\
                 pub fn pick() -> u32 { 2 }\n",
        );
        check_duplicate_definitions(&before, &after).expect(
            "resizing an unrelated struct must not be blamed for a pre-existing, \
                 legal cfg-gated pair",
        );
    }

    /// Shadowed `let` bindings are legal Rust and must never count as duplicates.
    ///
    /// Measured 2026-11-27: a struct rewrite was refused with
    /// "let_declaration doc ×3" — three unrelated `let doc = ...` in DIFFERENT
    /// functions, grouped by a positional key. `let x = 1; let x = x + 1;` in ONE
    /// function is also legal and must pass.
    #[test]
    fn shadowed_let_bindings_are_not_duplicate_definitions() {
        let before = parse_tree(
            "pub fn a() -> u32 { let v = 1; let v = v + 1; v }\n\
                 pub fn b() -> u32 { let v = 2; v }\n\
                 pub fn c() -> u32 { let v = 3; v }\n",
        );
        let after = parse_tree(
            "pub fn a() -> u32 { let v = 1; let v = v + 1; let v = v + 1; v }\n\
                 pub fn b() -> u32 { let v = 2; v }\n\
                 pub fn c() -> u32 { let v = 3; v }\n",
        );
        check_duplicate_definitions(&before, &after)
            .expect("shadowed let bindings are legal and must not be refused");
    }

    /// Same-named methods in DIFFERENT impl blocks are legal Rust. The positional
    /// key rejected them; the structural key allows them. This pins the direction
    /// that the old key got WRONG (it also still catches a real duplicate below).
    #[test]
    fn same_named_methods_in_different_impls_are_allowed() {
        let before = parse_tree(
            "pub struct A;\npub struct B;\n\
                 impl A { pub fn go(&self) -> u32 { 1 } }\n\
                 impl B { pub fn go(&self) -> u32 { 2 } }\n",
        );
        let after = parse_tree(
            "pub struct A;\npub struct B;\npub struct C;\n\
                 impl A { pub fn go(&self) -> u32 { 1 } }\n\
                 impl B { pub fn go(&self) -> u32 { 2 } }\n",
        );
        check_duplicate_definitions(&before, &after)
            .expect("the same method name on two different types is legal Rust");
    }
    /// The ROOT node is addressable as `.`, and `"0"` remains the FIRST CHILD.
    ///
    /// Measured 2026-11-27 during a real recovery: `edit <file> 0 <content>` was
    /// reported as "node 0 edited" while a different node was replaced, because
    /// the root's path is `""` and `0` names its first child. There was no way to
    /// address the FILE at all — so a whole-file restore silently edited a
    /// comment.
    #[test]
    fn the_root_is_addressable_and_zero_stays_the_first_child() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("root.rs");
        std::fs::write(&path, "// lead\n\npub fn a() -> u8 { 1 }\n").expect("write");
        let w = crate::core::GnawTreeWriter::new(&path.to_string_lossy()).expect("open");

        // `0` = the first child (established usage, unchanged).
        let first = w.describe_node("0").expect("path 0 must resolve");
        assert_eq!(first.0, "0", "0 must stay the first child, got {first:?}");

        // `.` = the root/file.
        let root = w.describe_node(".").expect("`.` must address the root");
        assert_eq!(
            root.1, "source_file",
            "`.` must resolve to source_file, got {root:?}"
        );
    }

    /// A Markdown section swallows the blank line that separates it from the next
    /// section, so replacing the section BODY must not delete the separator.
    ///
    /// Measured 2026-11-27 on a LEARNINGS-shaped document: the blank line between
    /// the rewritten body and `## Beta` disappeared. Still valid Markdown, which is
    /// why no gate saw it. Owner rule: a structural operation must not change
    /// unrelated parts just because the result stays syntactically valid.
    #[test]
    fn a_section_edit_keeps_the_blank_line_that_separates_sections() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("L.md");
        std::fs::write(
            &path,
            "# Title\n\n## Alpha\n\nAlpha body.\n\n## Beta\n\nBeta body.\n",
        )
        .expect("write");
        let w = crate::core::GnawTreeWriter::new(&path.to_string_lossy()).expect("open");
        // edit_node_at_path COMPUTES the new source; it does not write.
        let after = w
            .edit_node_at_path("0.1", "## Alpha\n\nAlpha body REWRITTEN.")
            .expect("section edit must work");
        assert!(
            after.contains("Alpha body REWRITTEN.\n\n## Beta"),
            "the blank separator before the next section must survive: {after:?}"
        );
        assert!(after.contains("## Beta"), "the next section must survive");
        assert!(after.starts_with("# Title"), "the title must survive");
    }

    /// A document-scope insert must land at column 1, not inherit a neighbour indent.
    ///
    /// Motor2 reported "GTW cannot prepend". The capability existed (`insert` at the
    /// root with position 0), but the placement was wrong: inserting at the START of a
    /// Python file inherited the indentation of the function below it, so
    /// `# WARNING` became `    # WARNING` — valid Python, wrong scope. Same rule for
    /// a Rust line comment before an indented item.
    #[test]
    fn a_document_scope_insert_is_not_indented() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("m.py");
        std::fs::write(&path, "def a():\n    return 1\n").expect("write");
        let w = crate::core::GnawTreeWriter::new(&path.to_string_lossy()).expect("open");
        let out = w
            .insert_node_at_path("0", 0, "# WARNING\n")
            .expect("a document-scope insert must work");
        assert!(
            out.starts_with("# WARNING"),
            "a document-scope insert must stay at column 1, got: {out:?}"
        );
        assert!(
            out.contains("def a():"),
            "the existing content must survive: {out:?}"
        );
    }

    /// A replacement that DESTROYS the node role is refused, and `force` allows it.
    ///
    /// The owner rejected a growing table of per-language punctuation: a node role is
    /// its TYPE, which GTW already knows. Measured, the type rule catches a loss the
    /// delimiter table missed: a Markdown `section` replaced by plain paragraph text
    /// parses, exits 0, and the path that was `section` is now `paragraph`.
    ///
    /// A deliberate structural change must remain possible, so the guard refuses with
    /// a stated reason and `force` overrides it.
    #[test]
    fn a_destroyed_node_role_is_refused_unless_forced() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("c.js");
        std::fs::write(&path, "call(alpha, beta);\n").expect("write");

        let mut w = crate::core::GnawTreeWriter::new(&path.to_string_lossy()).expect("open");
        let err = w
            .edit(
                crate::core::EditOperation::Edit {
                    node_path: "0.0.1".to_string(),
                    content: "gamma".to_string(),
                },
                false,
            )
            .expect_err("dropping the parentheses destroys the `arguments` role");
        assert!(
            format!("{err:#}").contains("STRUCTURAL NODE IDENTITY CHANGED"),
            "the refusal must name the role change: {err:#}"
        );

        let mut w2 = crate::core::GnawTreeWriter::new(&path.to_string_lossy()).expect("reopen");
        w2.edit(
            crate::core::EditOperation::Edit {
                node_path: "0.0.1".to_string(),
                content: "gamma".to_string(),
            },
            true,
        )
        .expect("force must allow an intentional role change");
        assert!(
            std::fs::read_to_string(&path)
                .expect("read")
                .contains("gamma"),
            "the forced edit must land"
        );
    }

    #[test]
    fn unrelated_content_survives_a_structural_edit() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("m.rs");
        let src = "mod m {\n    pub fn a() -> u8 { 1 }\n    pub fn b() -> u8 { 2 }\n}\n\npub fn outside() -> u8 { 3 }\n";
        std::fs::write(&path, src).expect("write");
        let mut w = crate::core::GnawTreeWriter::new(&path.to_string_lossy()).expect("open");

        // Replace the module; `outside` is NOT part of it and must survive.
        w.edit(
            crate::core::EditOperation::Edit {
                node_path: "0".to_string(),
                content: "mod m { pub fn a() -> u8 { 1 } }".to_string(),
            },
            false,
        )
        .expect("replacing the module is legal");
        let after = std::fs::read_to_string(&path).expect("read");
        assert!(
            after.contains("fn outside"),
            "content outside the replaced node must survive: {after:?}"
        );
    }

    #[test]
    fn a_replacement_far_larger_than_its_node_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("big.rs");
        let whole = "mod t {\n    #[test]\n    fn alpha() {\n        assert!(true);\n    }\n\n    #[test]\n    fn beta() {\n        assert!(true);\n    }\n}\n";
        std::fs::write(&path, whole).expect("write");
        let mut w = crate::core::GnawTreeWriter::new(&path.to_string_lossy()).expect("open");

        // Send the WHOLE FILE as the content of the nested `alpha` function.
        let err = w
            .edit(
                crate::core::EditOperation::Edit {
                    node_path: "0.2.2".to_string(),
                    content: whole.to_string(),
                },
                false,
            )
            .expect_err("a whole-file content for a nested node must be refused");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("larger than the node"),
            "the refusal must name the wrong-path shape: {msg}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            whole,
            "nothing may be written when the shape is refused"
        );
    }

    /// A span ending at the NEXT line start must not swallow that line.
    ///
    /// A doc-comment block has the span `L1-2, C1-1` — it ends where line 2 BEGINS.
    /// Measured: replacing node 0 with `fn x() {}` turned
    ///     /// Doc line one.
    ///     /// Doc line two.
    ///     pub fn real() -> u8 {
    /// into `fn x() {}pub fn real() -> u8 {` — the second doc line and the function
    /// opening were lost and glued on, and the result was still valid Rust.
    ///
    /// The replacement here KEEPS the node role (a line comment), because the point
    /// is the LINE BOUNDARY, not the role: the newer role check correctly refuses a
    /// comment turned into a function, and testing two properties in one case made
    /// the failure ambiguous.
    #[test]
    fn a_span_ending_at_the_next_line_start_does_not_swallow_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("doc.rs");
        std::fs::write(
            &path,
            "/// Doc line one.\n/// Doc line two.\npub fn real() -> u8 {\n    1\n}\n",
        )
        .expect("write");
        let w = crate::core::GnawTreeWriter::new(&path.to_string_lossy()).expect("open");

        // A COMMENT replaced by a COMMENT: same role, so only the boundary is under test.
        let computed = w
            .edit_node_at_path("0", "/// Doc line ZERO.")
            .expect("comment edit must work");

        assert!(
            computed.contains("/// Doc line two."),
            "the SECOND doc line must survive as its own line: {computed:?}"
        );
        assert!(
            computed.contains("\npub fn real()"),
            "the next statement must start on its own line, not be glued on: {computed:?}"
        );
    }

    #[test]
    fn editing_the_root_replaces_the_whole_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("whole.rs");
        // Deliberately: leading indentation (outside the root's span) and junk
        // after the content (also outside it).
        std::fs::write(&path, "        // junk head\n        stale();\n").expect("write");
        let w = crate::core::GnawTreeWriter::new(&path.to_string_lossy()).expect("open");

        let new_source = "pub fn real() -> u8 {\n    7\n}\n";
        // `edit_node_at_path` COMPUTES the new source; the write happens in the
        // caller. Assert on the computed result, which is what reaches disk.
        let resolved = w.describe_node(".").expect("`.` must resolve");
        let computed = w
            .edit_node_at_path(&resolved.0, new_source)
            .expect("root edit must produce new source");
        assert_eq!(
            computed, new_source,
            "editing the root must produce EXACTLY the supplied file — no preserved \
                 indentation prefix, no leftover tail"
        );
        // And the same through the public preview path (what CLI/MCP call).
        let via_preview = w
            .preview_edit(crate::core::EditOperation::Edit {
                node_path: ".".to_string(),
                content: new_source.to_string(),
            })
            .expect("preview_edit must work on the root");
        assert_eq!(via_preview, new_source);
    }

    /// A duplicate check must not fire when the baseline cannot testify.
    ///
    /// Measured 2026-11-27: restoring a truncated file (zero definitions left) was
    /// refused with `handle_describe ×2 (var 0)` — three legal `#[cfg]` pairs that
    /// had been in the file for weeks. `var 0` is not evidence of a new duplicate
    /// when the original contained no definitions at all.
    #[test]
    fn a_cfg_pair_is_excused_only_when_the_conditions_are_negations() {
        // rustc, measured 2026-11-27:
        //   feature=a  +  not(feature=a)   -> compiles (never both active)  SAFE
        //   feature=a  +  feature=a        -> E0428 when `a` is on         COLLIDES
        //   feature=a  +  feature=b        -> E0428 when a AND b are on    COLLIDES
        let empty = parse_tree("// truncated remnant\n");

        // 1. A negation pair cannot both hold — provably safe.
        let safe = parse_tree(
            "#[cfg(feature = \"a\")]\npub fn pick() -> u32 { 1 }\n\
             #[cfg(not(feature = \"a\"))]\npub fn pick() -> u32 { 2 }\n",
        );
        check_duplicate_definitions(&empty, &safe)
            .expect("a negation pair can never both be active, so it is a legal repetition");

        // 2. The SAME condition twice is a real collision, not a cfg pair.
        let same = parse_tree(
            "#[cfg(feature = \"a\")]\npub fn pick() -> u32 { 1 }\n\
             #[cfg(feature = \"a\")]\npub fn pick() -> u32 { 2 }\n",
        );
        let err = check_duplicate_definitions(&empty, &same).expect_err(
            "the same cfg predicate on both occurrences means they exist together, \
             which rustc rejects with E0428",
        );
        assert!(
            format!("{err:#}").contains("GENUINE"),
            "the collision must be named: {err:#}"
        );

        // 3. Two INDEPENDENT features can be enabled simultaneously -> not provable.
        let indep = parse_tree(
            "#[cfg(feature = \"a\")]\npub fn pick() -> u32 { 1 }\n\
             #[cfg(feature = \"b\")]\npub fn pick() -> u32 { 2 }\n",
        );
        let err = check_duplicate_definitions(&empty, &indep)
            .expect_err("two features can be on at once; GTW cannot resolve the feature set");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("INSUFFICIENT BASIS"),
            "the answer must say the basis is insufficient rather than claim a \
             proven duplicate: {msg}"
        );
    }

    /// A truncated baseline must NOT excuse a genuine duplicate.
    ///
    /// This is the distinction the first fix got wrong: "the baseline cannot tell
    /// us" was treated as "nothing can". A duplicate with no `#[cfg]` on any
    /// occurrence is rejected by a compiler whatever the file contained before, so
    /// the honest answer is refusal — not a silent pass.
    #[test]
    fn a_truncated_baseline_does_not_excuse_a_genuine_duplicate() {
        let empty = parse_tree("// only a comment survives\n");
        let broken = parse_tree("pub fn pick() -> u32 { 1 }\npub fn pick() -> u32 { 2 }\n");
        let err = check_duplicate_definitions(&empty, &broken).expect_err(
            "two unguarded definitions of the same name are rejected by rustc \
             regardless of history — an unusable baseline must not excuse them",
        );
        let msg = format!("{err:#}");
        assert!(msg.contains("GENUINE"), "the class must be named: {msg}");
    }

    /// A MIXED repetition (some occurrences guarded, some not) is refused with the
    /// basis stated — it is legal only for specific feature sets, which the file
    /// alone cannot prove.
    #[test]
    fn a_half_guarded_repetition_is_a_collision_not_an_unknown() {
        // rustc, measured 2026-11-27: one `#[cfg(feature = "a")]` occurrence plus
        // one UNGUARDED occurrence compiles with the feature OFF and is E0428 with it
        // ON. The unguarded item always exists, so the two CAN be active together —
        // that is a collision, not an absence of evidence.
        //
        // The previous version called this INSUFFICIENT BASIS, which understated the
        // problem: "I cannot tell" and "these can collide" are different answers and
        // the second one is provable here.
        let empty = parse_tree("// truncated remnant\n");
        let mixed = parse_tree(
            "#[cfg(feature = \"a\")]\npub fn pick() -> u32 { 1 }\n\
             pub fn pick() -> u32 { 2 }\n",
        );
        let err = check_duplicate_definitions(&empty, &mixed)
            .expect_err("an unguarded item always exists, so it can collide");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("GENUINE"),
            "the collision must be named as provable: {msg}"
        );
    }

    /// …but a real duplicate in a file that HAD definitions is still refused.
    /// The skip above must not become a loophole.
    #[test]
    fn a_usable_baseline_still_refuses_a_new_duplicate() {
        let before = parse_tree("pub fn keep() -> u32 { 1 }\npub fn other() -> u32 { 2 }\n");
        let after = parse_tree(
            "pub fn keep() -> u32 { 1 }\npub fn other() -> u32 { 2 }\n\
                 pub fn fresh() -> u32 { 3 }\npub fn fresh() -> u32 { 4 }\n",
        );
        let err = check_duplicate_definitions(&before, &after)
            .expect_err("a NEW duplicate must still be refused");
        assert!(format!("{err:#}").contains("fresh"), "{err:#}");
    }
    /// refused even when the file already had a different one.
    #[test]
    fn a_new_duplicate_is_still_refused_even_with_a_broken_baseline() {
        let broken = parse_tree("pub fn dup() -> u8 { 1 }\npub fn dup() -> u8 { 2 }\n");
        let worse = parse_tree(
                "pub fn dup() -> u8 { 1 }\npub fn dup() -> u8 { 2 }\npub fn fresh() -> u8 { 3 }\npub fn fresh() -> u8 { 4 }\n",
            );
        let err = check_duplicate_definitions(&broken, &worse)
            .expect_err("a NEWLY introduced duplicate must still be refused");
        let msg = format!("{err:#}");
        assert!(msg.contains("DUPLICATE DEFINITION"), "{msg}");
        assert!(
            msg.contains("fresh"),
            "the new offender must be named: {msg}"
        );
    }
    /// laglig Rust (olika föräldrar), och en omtitulering skapar ingen
    #[test]
    fn duplicate_definition_check_ignores_pattern_subnodes() {
        let original = parse_tree("pub fn f() -> bool { false }\n");
        let modified = parse_tree(
                "pub fn f() -> bool {\n    match (Some(1), Some(2)) {\n        (Some(base), Some(current)) => current > base,\n        _ => false,\n    }\n}\n",
            );
        check_duplicate_definitions(&original, &modified).expect(
            "two Some(..) sub-patterns in one match arm are not duplicate definitions \
                 — rejecting this forces agents to write worse code (B2 false positive)",
        );

        // Same shape with a nested tuple pattern and a guard: still patterns.
        let more_patterns = parse_tree(
                "pub fn g() -> u8 {\n    match (Some((1, 2)), Some(3)) {\n        (Some((a, b)), Some(c)) if a == b => c,\n        (Some(_), None) => 0,\n        _ => 1,\n    }\n}\n",
            );
        check_duplicate_definitions(&original, &more_patterns)
            .expect("nested tuple patterns are patterns, not definitions");
    }
    /// dubbel. (Detta är falsk-positiv-vakten för hårdningen.)
    #[test]
    fn duplicate_definition_check_allows_impl_siblings_and_renames() {
        let original_tree = parse_tree(
            "struct W { a: u16 }\nimpl W { fn run(&self) {} }\nimpl W { fn walk(&self) {} }\n",
        );
        let modified_tree = parse_tree(
            "struct W { a: u16 }\nimpl W { fn sprint(&self) {} }\nimpl W { fn run(&self) {} }\n",
        );
        check_duplicate_definitions(&original_tree, &modified_tree)
            .expect("legitima metoder i olika impls + rename ska släppa igenom");

        // Attribut får repeteras fritt: två strukter med var sin
        // #[derive(..)] är laglig Rust (falsk-positiv från full-svit-ronden
        // 2026-11-16: attribute_item derive ×2 nekades felaktigt).
        let with_attrs = parse_tree(
            "#[derive(Clone)]\npub struct A { x: u8 }\n\n#[derive(Clone)]\npub struct B { y: u8 }\n",
        );
        let with_attrs_after_edit = parse_tree(
            "#[derive(Clone)]\npub struct A { x: u8 }\n\n#[derive(Clone, Debug)]\npub struct B { y: u8 }\n",
        );
        check_duplicate_definitions(&with_attrs, &with_attrs_after_edit)
            .expect("upprepade attribut ska släppa igenom");
    }

    /// Fas 3: a successful edit produces a receipt proving bytes landed
    /// on disk (verified) and how much changed (bytes_changed).
    #[test]
    fn edit_receipt_reports_verified_bytes() {
        let code = "fn small() {\n    let x = 1;\n}\n";
        let (_dir, path) = temp_rust_file(code);
        let mut gtw = GnawTreeWriter::new(&path).unwrap();

        gtw.edit(
            EditOperation::Edit {
                node_path: "@fn:small".to_string(),
                content: "fn small() {\n    let y = 2;\n}\n".to_string(),
            },
            false,
        )
        .expect("edit should succeed");

        let receipt = gtw
            .last_edit_receipt()
            .expect("successful edit must leave a receipt");
        assert!(receipt.verified, "disk content must match intent");
        assert!(
            receipt.changed,
            "content hash must differ after a real edit"
        );
        assert!(receipt.bytes_changed > 0, "bytes must have changed");
        assert!(
            !receipt.transaction_id.is_empty(),
            "receipt must carry the transaction id"
        );
    }

    /// Fas 5.2a: the RULES GUARDIAN BLOCK message must name the rule and
    /// line so an agent can locate the violation without re-linting.
    #[test]
    fn rules_block_names_rule_and_line() {
        let code = "fn small() {\n    let x = 1;\n}\n";
        let (_dir, path) = temp_rust_file(code);
        let mut gtw = GnawTreeWriter::new(&path).unwrap();

        let result = gtw.edit(
            EditOperation::Edit {
                node_path: "@fn:small".to_string(),
                content: "fn small() {\n    let a = 0;\n    a = a;\n}\n".to_string(),
            },
            false,
        );

        let msg = format!("{}", result.expect_err("self-assignment must be blocked"));
        assert!(msg.contains("RULES GUARDIAN BLOCK"), "got: {}", msg);
        assert!(msg.contains("rust_self_assignment"), "got: {}", msg);
        assert!(msg.contains("lint --fix"), "got: {}", msg);
    }

    /// Fas 1: an edit that removes a guard AND changes the comparison is
    /// blocked via context-aware severity upgrade, even though the file
    /// parses and the heuristics alone would not reach Critical.
    #[test]
    fn guardian_blocks_guard_removal_with_operator_change() {
        let code =
            "fn f(a: usize, b: usize) -> usize {\n    if a < b && a > 0 { a } else { b }\n}\n";
        let (_dir, path) = temp_rust_file(code);
        let mut gtw = GnawTreeWriter::new(&path).unwrap();

        let result = gtw.edit(
            EditOperation::Edit {
                node_path: "@fn:f".to_string(),
                content: "fn f(a: usize, b: usize) -> usize {\n    if a != b { a } else { b }\n}\n"
                    .to_string(),
            },
            false,
        );

        let msg = format!(
            "{}",
            result.expect_err("guard removal + operator change must block")
        );
        assert!(msg.contains("GUARDIAN BLOCK"), "got: {}", msg);
        assert!(msg.contains("condition"), "delta message missing: {}", msg);
    }

    /// Fas 1: a lone operator change (possible legit bugfix) must NOT be
    /// blocked — it surfaces as a warning/notice only (Gemini feedback:
    /// avoid --force fatigue for valid changes).
    /// Fas 2: a full regeneration that drops the bounds guard is blocked
    /// by the invariant contract even though the tree shape changed.
    #[test]
    fn guardian_contract_blocks_regeneration_losing_guard() {
        let code = "fn get(items: &[u8], i: usize) -> u8 {\n    if i < items.len() {\n        items[i]\n    } else {\n        0\n    }\n}\n";
        let (_dir, path) = temp_rust_file(code);
        let mut gtw = GnawTreeWriter::new(&path).unwrap();

        let result = gtw.edit(
            EditOperation::Edit {
                node_path: "@fn:get".to_string(),
                content: "fn get(items: &[u8], i: usize) -> u8 {\n    items[i]\n}\n".to_string(),
            },
            false,
        );

        let msg = format!(
            "{}",
            result.expect_err("regeneration losing the guard must block")
        );
        assert!(msg.contains("GUARDIAN BLOCK"), "got: {}", msg);
        assert!(
            msg.contains("Invariant contract"),
            "contract message missing: {}",
            msg
        );
    }

    #[test]
    fn lone_operator_change_is_allowed() {
        let code =
            "fn f(a: usize, b: usize) -> usize {\n    if a < b && a > 0 { a } else { b }\n}\n";
        let (_dir, path) = temp_rust_file(code);
        let mut gtw = GnawTreeWriter::new(&path).unwrap();

        let result = gtw.edit(
            EditOperation::Edit {
                node_path: "@fn:f".to_string(),
                content: "fn f(a: usize, b: usize) -> usize {\n    if a != b && a > 0 { a } else { b }\n}\n"
                    .to_string(),
            },
            false,
        );

        assert!(
            result.is_ok(),
            "lone operator change must not block: {:?}",
            result.err()
        );
    }

    /// Motor2-fynd 2026-11-12 (1): deleting a comment that ends in a newline
    /// must not take the NEXT line with it. `end_line` is the line containing
    /// the node's last byte, and for text ending in `\n` that byte sits at the
    /// start of the next line — using it directly as an exclusive slice bound
    /// deleted `use std::fmt;` while the file still parsed, so the syntax guard
    /// never saw it.
    #[test]
    fn delete_of_a_newline_terminated_comment_keeps_the_next_line() {
        let code = "//! hdr\n\n/// doc\nuse std::fmt;\nfn a() {}\n";
        let (dir, path) = temp_rust_file(code);
        let mut gtw = GnawTreeWriter::new(&path).unwrap();
        // Node 1 is the `/// doc` comment (0 is the inner doc line).
        gtw.edit(
            EditOperation::Delete {
                node_path: "1".to_string(),
            },
            false,
        )
        .expect("deleting a comment must be allowed");

        let after = std::fs::read_to_string(dir.path().join("sample.rs")).unwrap();
        assert!(
            !after.contains("/// doc"),
            "the comment must be gone: {after:?}"
        );
        assert!(
            after.contains("use std::fmt;"),
            "the FOLLOWING line must survive — it is code, not part of the comment: {after:?}"
        );
        assert!(after.contains("fn a() {}"));
    }

    /// Motor2-fynd 2026-11-12 (2): a position beyond the parent's child count
    /// used to place the content OUTSIDE the parent (after its closing brace,
    /// or at the top of the file for a leaf) while reporting success.
    #[test]
    fn insert_beyond_the_child_count_clamps_inside_the_parent() {
        let code = "mod m {\n    fn a() {}\n}\n";
        let (dir, path) = temp_rust_file(code);
        let mut gtw = GnawTreeWriter::new(&path).unwrap();
        // 0 = mod_item, 0.2 = its declaration_list.
        gtw.edit(
            EditOperation::Insert {
                parent_path: "0.2".to_string(),
                position: 999,
                content: "fn z() {}".to_string(),
            },
            false,
        )
        .expect("out-of-range position must clamp, not fail");

        let after = std::fs::read_to_string(dir.path().join("sample.rs")).unwrap();
        let lines: Vec<&str> = after.lines().collect();
        let z = lines
            .iter()
            .position(|l| l.contains("fn z()"))
            .expect("inserted function present");
        let close = lines
            .iter()
            .position(|l| l.trim() == "}")
            .expect("module closes");
        assert!(
            z < close,
            "content must land INSIDE the module, not after its brace: {after:?}"
        );
    }

    /// varje backup och lästes aldrig. v2 lagrar bara källan — och måste
    /// fortsätta vara läsbar för undo, som bara läser `source_code`.
    #[test]
    fn new_backups_store_source_only_and_stay_readable() {
        let before = "fn f() -> i32 {\n    1\n}\n";
        let (dir, path) = temp_rust_file(before);
        // Hermetic: a stray `.gnawtreewriter_session.json` in a shared parent
        // (`/tmp` had one, 2026-11-12) makes find_project_root capture the
        // tempdir's backups there. The `.git` marker pins the root — AGENTS #6.
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        let mut gtw = GnawTreeWriter::new(&path).unwrap();
        gtw.edit(
            EditOperation::Edit {
                node_path: "@fn:f".to_string(),
                content: "fn f() -> i32 {\n    2\n}\n".to_string(),
            },
            false,
        )
        .unwrap();

        let backup_dir = dir.path().join(".gnawtreewriter_backups");
        let mut entries: Vec<_> = std::fs::read_dir(&backup_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .collect();
        entries.sort();
        // TWO blobs per write since A+B (2026-11-12): the pre-state (undo
        // needs it) AND the state the edit CREATES — the newest state must have
        // a verifiable content source, which the pre-state cannot provide.
        assert_eq!(entries.len(), 2, "before + after: {entries:?}");

        for path in &entries {
            let raw = std::fs::read_to_string(path).unwrap();
            assert!(
                !raw.contains("\"tree\""),
                "v2 får inte serialisera AST:n: {}",
                path.display()
            );
            assert!(raw.contains("\"format\": \"gtw-backup-v3\""));
        }

        let before_blob = entries
            .iter()
            .find(|p| !p.to_string_lossy().contains("_after_"))
            .expect("a pre-state blob");
        let after_blob = entries
            .iter()
            .find(|p| p.to_string_lossy().contains("_after_"))
            .expect("an after-state blob");

        // The reader path undo uses: the pre-state blob hashes to the content
        // BEFORE the edit…
        let parsed = crate::core::backup::parse_backup_file(before_blob).unwrap();
        let expected_before = crate::core::calculate_content_hash(before);
        assert_eq!(
            parsed.content_hash.as_deref(),
            Some(expected_before.as_str()),
            "before-blobben ska bära innehållet före redigeringen"
        );

        // …and the after blob hashes to the content AFTER it (owner's rule #3).
        let after = crate::core::backup::parse_backup_file(after_blob).unwrap();
        let expected_after = crate::core::calculate_content_hash("fn f() -> i32 {\n    2\n}\n");
        assert_eq!(
            after.content_hash.as_deref(),
            Some(expected_after.as_str()),
            "after-blobben ska bära det NYA tillståndet"
        );
    }

    /// Fas 4: a signature change reports impacted call sites from the
    /// knowledge graph. Hermetic: tempdir project with .git marker.
    #[test]
    fn signature_change_reports_impact_via_knowledge_graph() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();

        let def_path = dir.path().join("lib.rs");
        let call_path = dir.path().join("caller.rs");
        std::fs::write(&def_path, "fn target(alpha: u32) -> u32 {\n    alpha\n}\n").unwrap();
        std::fs::write(&call_path, "fn caller() -> u32 {\n    target(1)\n}\n").unwrap();

        // Build the knowledge graph (saved under .gnawtreewriter_ai/graph/).
        let mut indexer = crate::llm::RelationalIndexer::new(dir.path());
        indexer.index_directory(dir.path()).unwrap();

        let mut gtw = GnawTreeWriter::new(def_path.to_str().unwrap()).unwrap();
        let result = gtw.edit(
            EditOperation::Edit {
                node_path: "@fn:target".to_string(),
                content: "fn target(alpha: u32, beta: u32) -> u32 {\n    alpha + beta\n}\n"
                    .to_string(),
            },
            false,
        );
        assert!(
            result.is_ok(),
            "signature widening must pass: {:?}",
            result.err()
        );

        let impact = gtw
            .last_edit_impact()
            .expect("signature change with indexed caller must carry impact");
        assert_eq!(impact["callers"], 1);
        let site = impact["sites"][0].as_str().unwrap();
        assert!(
            site.contains("caller.rs"),
            "site must name the caller file: {}",
            site
        );
    }

    /// Fas 4: edits that do not change a signature must not carry impact.
    #[test]
    fn no_signature_change_no_impact_field() {
        let code = "fn f(a: usize) -> usize {\n    a\n}\n";
        let (_dir, path) = temp_rust_file(code);
        let mut gtw = GnawTreeWriter::new(&path).unwrap();
        gtw.edit(
            EditOperation::Edit {
                node_path: "@fn:f".to_string(),
                content: "fn f(a: usize) -> usize {\n    a + 0\n}\n".to_string(),
            },
            false,
        )
        .unwrap();
        assert!(gtw.last_edit_impact().is_none());
    }

    /// Regression (Motor2-batt 2026-10-14, panic core/mod.rs:998): delete
    /// med en nod vars radnummer ligger utanför filens NUVARANDE längd
    /// (stale tree: källan krympt utan re-parse) panikade med slice out of
    /// range — ska vara ett ärligt fel som tvingar re-analyze, aldrig en
    /// panic som dödar turen.
    #[test]
    fn delete_with_stale_node_range_is_an_error_not_a_panic() {
        let (_dir, path_str) = temp_rust_file(concat!(
            "fn first() {}\n",
            "fn second() {}\n",
            "fn third() {}\n",
            "fn fourth() {}\n",
            "fn fifth() {}\n",
            "fn sixth() {}\n",
            "fn seventh() {}\n",
        ));
        let mut gtw = GnawTreeWriter::new(&path_str).unwrap();
        // STALE-simulering: källan krymper till 1 rad UTAN re-parse —
        // trädet har fortfarande noder med start_line 2..7 (bortom filen).
        gtw.source_code = "fn only() {}\n".to_string();
        // Någon nod med range utanför den nya källan (t.ex. "1.0" i trädet
        // pekar på rad 2+ som inte längre finns).
        let result = gtw.delete_node_at_path("1.0");
        assert!(
            result.is_err(),
            "range utanför filen ska vara ett FEL, inte panic"
        );
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("stale"),
            "felet ska namge stale-tree + re-analyze-vägen: {}",
            msg
        );
    }
}
/// Error from `expect_node_with_hash`: identity (`expect_name`/`expect_kind`)
/// and content-hash (`expect_hash`) failures carry different stable codes.
#[derive(Debug, Clone)]
pub enum ExpectNodeError {
    PathStale(String),
    HashStale {
        node_path: String,
        expected: String,
        actual: String,
    },
}

impl ExpectNodeError {
    /// Stable machine code: `E_PATH_STALE` for identity disagreement,
    /// `E_NODE_HASH_STALE` for a content-hash disagreement.
    pub fn code(&self) -> &'static str {
        match self {
            Self::PathStale(_) => "E_PATH_STALE",
            Self::HashStale { .. } => "E_NODE_HASH_STALE",
        }
    }
}

impl std::fmt::Display for ExpectNodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PathStale(msg) => write!(f, "{msg}"),
            Self::HashStale {
                node_path,
                expected,
                actual,
            } => write!(
                f,
                "E_NODE_HASH_STALE: node at path {node_path} has content hash {actual}, expected {expected} — the node changed since its hash was read (or the path shifted); nothing was written. Re-read it (read_node/locate) and retry with the fresh hash."
            ),
        }
    }
}

impl std::error::Error for ExpectNodeError {}

/// Nearest surviving sibling of a deleted node: `previous` keeps its path
/// after the delete; `next` slides into the deleted slot (`path` is the path
/// it WILL have after the delete).
#[derive(Debug, Clone, serde::Serialize)]
pub struct SiblingAnchor {
    pub path: String,
    pub node_type: String,
    pub name: Option<String>,
    pub relation: &'static str,
}

/// Stable delete receipt context computed BEFORE the write.
#[derive(Debug, Clone, serde::Serialize)]
pub struct NodeDeleteContext {
    pub resolved_path: String,
    pub name: Option<String>,
    pub node_type: String,
    pub node_hash: String,
    pub parent_path: String,
    pub sibling_anchor: Option<SiblingAnchor>,
}
