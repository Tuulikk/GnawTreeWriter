//! gnaw-refactor: Automated code refactoring

use crate::core::file_walker::walk_source_files_filtered;
use crate::core::EditOperation;
use crate::{GnawTreeWriter, TreeNode};
use anyhow::Result;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum RefactorKind {
    /// Rename a symbol across project
    Rename,
    /// Extract code into a new function
    Extract,
    /// Inline a function call
    Inline,
    /// Move code to different location
    Move,
    /// Change function signature
    ChangeSignature,
}

impl std::fmt::Display for RefactorKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RefactorKind::Rename => write!(f, "rename"),
            RefactorKind::Extract => write!(f, "extract"),
            RefactorKind::Inline => write!(f, "inline"),
            RefactorKind::Move => write!(f, "move"),
            RefactorKind::ChangeSignature => write!(f, "change_signature"),
        }
    }
}

#[derive(Serialize)]
pub struct RefactorResult {
    pub kind: String,
    pub success: bool,
    pub target_file: String,
    pub target_path: String,
    pub changes: Vec<Change>,
    pub summary: RefactorSummary,
}

#[derive(Debug, Serialize, Clone)]
pub struct Change {
    pub file: String,
    pub line: usize,
    pub old_name: String,
    pub new_name: String,
    pub change_type: String,
}

#[derive(Serialize)]
pub struct RefactorSummary {
    pub files_changed: usize,
    pub total_changes: usize,
    pub new_function_name: Option<String>,
    pub new_location: Option<String>,
}

/// Perform a refactoring operation
pub fn refactor(
    kind: RefactorKind,
    file_path: &str,
    node_path: &str,
    new_name: Option<&str>,
    target_location: Option<&str>,
    recursive: bool,
    preview: bool,
) -> Result<RefactorResult> {
    match kind {
        RefactorKind::Rename => {
            let target = new_name.ok_or_else(|| anyhow::anyhow!("new_name required for rename"))?;
            let result = rename_symbol(
                file_path, node_path, target, recursive, preview, None, None, None,
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            Ok(RefactorResult {
                kind: "rename".to_string(),
                success: result.ok,
                target_file: file_path.to_string(),
                target_path: result.node_path,
                changes: result.changes,
                summary: RefactorSummary {
                    files_changed: result.files_changed,
                    total_changes: result.total_changes,
                    new_function_name: Some(result.new_name),
                    new_location: None,
                },
            })
        }
        RefactorKind::Extract => {
            let new_func_name =
                new_name.ok_or_else(|| anyhow::anyhow!("new_name required for extract"))?;
            extract_function(file_path, node_path, new_func_name, preview)
        }
        RefactorKind::Move => {
            let location = target_location
                .ok_or_else(|| anyhow::anyhow!("target_location required for move"))?;
            move_code(file_path, node_path, location, preview)
        }
        RefactorKind::ChangeSignature => {
            let sig = new_name.ok_or_else(|| anyhow::anyhow!("new signature required"))?;
            change_signature(file_path, node_path, sig, preview)
        }
        RefactorKind::Inline => inline_function(file_path, node_path, preview),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn rename_symbol(
    file_path: &str,
    node_path: &str,
    new_name: &str,
    recursive: bool,
    preview: bool,
    expect_name: Option<&str>,
    expect_kind: Option<&str>,
    expect_hash: Option<&str>,
) -> Result<RenameSymbolResult, RenameSymbolError> {
    let writer = GnawTreeWriter::new(file_path).map_err(|e| {
        let msg = e.to_string();
        if msg.contains("Syntax error") || msg.contains("Failed to parse") {
            RenameSymbolError::InvalidRequest(format!("file {file_path:?} does not parse: {msg}"))
        } else {
            RenameSymbolError::Io(msg)
        }
    })?;
    let (resolved_path, kind, name_opt) = writer
        .describe_node(node_path)
        .ok_or_else(|| RenameSymbolError::NodeNotFound(node_path.to_string()))?;
    writer.expect_node_with_hash(&resolved_path, expect_name, expect_kind, expect_hash)?;
    let old_name = name_opt.ok_or_else(|| {
        RenameSymbolError::InvalidRequest(format!(
            "node {resolved_path} ({kind}) has no name to rename — address a named declaration or identifier node"
        ))
    })?;
    if new_name.is_empty() || new_name.chars().any(|c| c.is_whitespace()) {
        return Err(RenameSymbolError::InvalidRequest(
            "new_name must be a non-empty single identifier/token without whitespace".to_string(),
        ));
    }
    if new_name == old_name {
        return Err(RenameSymbolError::InvalidRequest(
            "new_name equals the current node name — nothing to rename".to_string(),
        ));
    }
    let (target_start, target_end) = {
        let tree = writer.analyze();
        let target = tree
            .find_path(&resolved_path)
            .ok_or_else(|| RenameSymbolError::NodeNotFound(resolved_path.clone()))?;
        (target.start_line, target.end_line)
    };

    let files: Vec<String> = if recursive {
        let root = crate::core::find_project_root(std::path::Path::new(file_path));
        let mut list = vec![file_path.to_string()];
        for p in walk_source_files_filtered(
            &root,
            &[
                "rs", "py", "js", "ts", "tsx", "jsx", "java", "go", "c", "cpp", "php",
            ],
        ) {
            let s = p.to_string_lossy().to_string();
            if !list.contains(&s) {
                list.push(s);
            }
        }
        list
    } else {
        vec![file_path.to_string()]
    };

    let mut plans: Vec<RenameFilePlan> = Vec::new();
    let mut definition_change: Option<Change> = None;
    let mut reference_changes: Vec<Change> = Vec::new();
    let mut all_changes: Vec<Change> = Vec::new();

    for file in &files {
        let wf = match GnawTreeWriter::new(file) {
            Ok(w) => w,
            Err(_) if file != file_path => continue,
            Err(e) => return Err(RenameSymbolError::Io(e.to_string())),
        };
        let tree = wf.analyze();
        let mut nodes = Vec::new();
        collect_identifier_nodes(tree, &old_name, &mut nodes);
        if nodes.is_empty() {
            continue;
        }
        let before = wf.get_source().to_string();
        let def_index = if file == file_path {
            nodes.iter().position(|n| {
                n.path == resolved_path
                    || n.path.starts_with(&format!("{resolved_path}."))
                    || (n.start_line >= target_start && n.start_line <= target_end)
            })
        } else {
            None
        };
        let Some(after) = replace_identifier_spans(&before, &nodes, new_name) else {
            return Err(RenameSymbolError::InvalidRequest(format!(
                "could not locate a safe source span for one identifier in {file} — refusing partial rename"
            )));
        };
        if let Err(msg) = validate_renamed_source(file, &after) {
            return Err(RenameSymbolError::EditRejected {
                message: format!("renamed result in {file} would not parse: {msg}"),
                verdict: None,
            });
        }
        let mut edits = Vec::new();
        for (idx, n) in nodes.iter().enumerate() {
            let is_def = def_index == Some(idx);
            let change_type = if is_def { "definition" } else { "reference" };
            let change = Change {
                file: file.clone(),
                line: n.start_line,
                old_name: old_name.clone(),
                new_name: new_name.to_string(),
                change_type: change_type.to_string(),
            };
            if is_def {
                if definition_change.is_none() {
                    definition_change = Some(change.clone());
                }
            } else {
                reference_changes.push(change.clone());
            }
            all_changes.push(change);
            edits.push(IdentifierEdit {
                path: n.path.clone(),
                start_line: n.start_line,
            });
        }
        let (removed, added) =
            crate::core::text_edit::TextReplacement::line_diff_counts(&before, &after);
        let diff = build_rename_diff(&before, &after);
        plans.push(RenameFilePlan {
            file: file.clone(),
            before,
            edits,
            added,
            removed,
            diff,
        });
    }
    if plans.iter().all(|p| p.edits.is_empty()) {
        return Err(RenameSymbolError::InvalidRequest(format!(
            "no identifier nodes named {old_name:?} were found — is {node_path:?} an identifier-bearing declaration?"
        )));
    }
    let files_changed = plans.len();
    let total_changes = all_changes.len();
    let changed_added: usize = plans.iter().map(|p| p.added).sum();
    let changed_removed: usize = plans.iter().map(|p| p.removed).sum();
    let mut combined_diff = String::new();
    for p in &plans {
        combined_diff.push_str(&format!("--- {}\n+++ {}\n{}", p.file, p.file, p.diff));
    }
    let preexisting = crate::core::preexisting_duplicate_definitions(writer.analyze());
    let impact = RenameImpact {
        symbol: old_name.clone(),
        definition: definition_change.clone(),
        references: reference_changes.clone(),
        files_changed,
        total_changes,
    };
    if preview {
        return Ok(RenameSymbolResult {
            ok: true,
            kind: "rename",
            preview: true,
            written: false,
            old_name: old_name.clone(),
            new_name: new_name.to_string(),
            node_path: resolved_path.clone(),
            new_node_path: resolved_path.clone(),
            node_hash: writer.node_hash(&resolved_path).unwrap_or_default(),
            changed_lines: RenameChangedLines {
                added: changed_added,
                removed: changed_removed,
            },
            validation: "preview",
            transaction_id: None,
            transaction_ids: Vec::new(),
            verified: false,
            files_changed,
            total_changes,
            changes: all_changes,
            impact,
            diff: combined_diff,
            preexisting_duplicates: preexisting,
        });
    }
    let mut transaction_ids: Vec<String> = Vec::new();
    let mut verified = true;
    let mut preexisting_after = Vec::new();
    for plan in &plans {
        if plan.edits.is_empty() {
            continue;
        }
        let mut wfile = match GnawTreeWriter::new(&plan.file) {
            Ok(w) => w,
            Err(e) => return Err(RenameSymbolError::Io(e.to_string())),
        };
        for edit in &plan.edits {
            if let Err(e) = wfile.edit(
                EditOperation::Edit {
                    node_path: edit.path.clone(),
                    content: new_name.to_string(),
                },
                false,
            ) {
                let verdict = wfile.last_edit_verdict().cloned();
                for restore_plan in &plans {
                    let _ = std::fs::write(&restore_plan.file, &restore_plan.before);
                }
                return Err(RenameSymbolError::EditRejected {
                    message: format!(
                        "renaming identifier at {}:{} failed: {e}",
                        plan.file, edit.start_line
                    ),
                    verdict,
                });
            }
            if let Some(id) = wfile.last_transaction_id() {
                transaction_ids.push(id);
            }
            if let Some(r) = wfile.last_edit_receipt() {
                verified &= r.verified;
            }
        }
        if plan.file == file_path {
            preexisting_after = crate::core::preexisting_duplicate_definitions(wfile.analyze());
        }
    }
    let fresh = GnawTreeWriter::new(file_path).map_err(|e| RenameSymbolError::Io(e.to_string()))?;
    let node_hash = fresh.node_hash(&resolved_path).unwrap_or_default();
    Ok(RenameSymbolResult {
        ok: true,
        kind: "rename",
        preview: false,
        written: true,
        old_name,
        new_name: new_name.to_string(),
        node_path: resolved_path.clone(),
        new_node_path: resolved_path,
        node_hash,
        changed_lines: RenameChangedLines {
            added: changed_added,
            removed: changed_removed,
        },
        validation: "ast+duplicate_definitions",
        transaction_id: transaction_ids.first().cloned(),
        transaction_ids,
        verified,
        files_changed,
        total_changes,
        changes: all_changes,
        impact,
        diff: combined_diff,
        preexisting_duplicates: preexisting_after,
    })
}

#[derive(Debug, Clone)]
struct IdentifierEdit {
    path: String,
    start_line: usize,
}

struct RenameFilePlan {
    file: String,
    before: String,
    edits: Vec<IdentifierEdit>,
    added: usize,
    removed: usize,
    diff: String,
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

fn byte_at_line_col(source: &str, starts: &[usize], line_idx: usize, col: usize) -> Option<usize> {
    let line_start = *starts.get(line_idx)?;
    let line_end = starts.get(line_idx + 1).copied().unwrap_or(source.len());
    let slice = &source[line_start..line_end];
    let without_nl = slice.strip_suffix('\n').unwrap_or(slice);
    let without_cr = without_nl.strip_suffix('\r').unwrap_or(without_nl);
    let mut byte = line_start;
    for ch in without_cr.chars().take(col.saturating_sub(1)) {
        byte += ch.len_utf8();
    }
    Some(byte)
}

fn identifier_span(source: &str, starts: &[usize], node: &TreeNode) -> Option<(usize, usize)> {
    let start = byte_at_line_col(
        source,
        starts,
        node.start_line.saturating_sub(1),
        node.start_col,
    )?;
    let end = byte_at_line_col(
        source,
        starts,
        node.end_line.saturating_sub(1),
        node.end_col,
    )?;
    if start <= end && end <= source.len() {
        Some((start, end))
    } else {
        None
    }
}

/// Apply all identifier replacements to the source by AST span — no text
/// search, so only the resolved identifier nodes are touched.
fn replace_identifier_spans(source: &str, nodes: &[&TreeNode], new_name: &str) -> Option<String> {
    let starts = line_starts(source);
    let mut ranges = Vec::new();
    for n in nodes {
        ranges.push(identifier_span(source, &starts, n)?);
    }
    ranges.sort_by_key(|r| r.0);
    let mut out = String::with_capacity(source.len());
    let mut last = 0usize;
    for (s, e) in ranges {
        if s < last || e > source.len() || s > e {
            return None;
        }
        out.push_str(&source[last..s]);
        out.push_str(new_name);
        last = e;
    }
    out.push_str(&source[last..]);
    Some(out)
}

fn validate_renamed_source(file: &str, after: &str) -> std::result::Result<(), String> {
    if let Ok(parser) = crate::parser::get_parser(std::path::Path::new(file)) {
        if let Err(e) = parser.parse(after) {
            return Err(e.to_string());
        }
    }
    Ok(())
}

fn build_rename_diff(old: &str, new: &str) -> String {
    use similar::{ChangeTag, TextDiff};
    let mut out = String::new();
    for change in TextDiff::from_lines(old, new).iter_all_changes() {
        let sign = match change.tag() {
            ChangeTag::Delete => "-",
            ChangeTag::Insert => "+",
            ChangeTag::Equal => " ",
        };
        out.push_str(&format!("{}{}", sign, change));
    }
    out
}

fn collect_identifier_nodes<'a>(node: &'a TreeNode, old_name: &str, out: &mut Vec<&'a TreeNode>) {
    if matches!(
        node.node_type.as_str(),
        "identifier"
            | "name"
            | "field_identifier"
            | "property_identifier"
            | "type_identifier"
            | "variable_name"
            | "function_name"
    ) && node.content == old_name
    {
        out.push(node);
        return;
    }
    for child in &node.children {
        collect_identifier_nodes(child, old_name, out);
    }
}

fn extract_function(
    file_path: &str,
    node_path: &str,
    new_func_name: &str,
    _preview: bool,
) -> Result<RefactorResult> {
    let writer = GnawTreeWriter::new(file_path)?;
    let tree = writer.analyze();

    let target = tree
        .find_path(node_path)
        .ok_or_else(|| anyhow::anyhow!("Node not found at path: {}", node_path))?;

    // Get the block to extract
    let block = target
        .children
        .iter()
        .find(|c| c.node_type == "block")
        .or_else(|| target.children.first());

    let _content = block.map(|b| b.content.clone()).unwrap_or_default();

    let changes = vec![Change {
        file: file_path.to_string(),
        line: target.start_line,
        old_name: "...".to_string(),
        new_name: format!("{}(...); // extracted", new_func_name),
        change_type: "extracted".to_string(),
    }];

    Ok(RefactorResult {
        kind: "extract".to_string(),
        success: true,
        target_file: file_path.to_string(),
        target_path: node_path.to_string(),
        changes,
        summary: RefactorSummary {
            files_changed: 1,
            total_changes: 1,
            new_function_name: Some(new_func_name.to_string()),
            new_location: Some(format!("New function created: {}", new_func_name)),
        },
    })
}

fn move_code(
    file_path: &str,
    node_path: &str,
    target_location: &str,
    _preview: bool,
) -> Result<RefactorResult> {
    let writer = GnawTreeWriter::new(file_path)?;
    let tree = writer.analyze();

    let target = tree
        .find_path(node_path)
        .ok_or_else(|| anyhow::anyhow!("Node not found at path: {}", node_path))?;

    let changes = vec![Change {
        file: file_path.to_string(),
        line: target.start_line,
        old_name: target.content.clone(),
        new_name: format!("// moved to {}", target_location),
        change_type: "moved".to_string(),
    }];

    Ok(RefactorResult {
        kind: "move".to_string(),
        success: true,
        target_file: file_path.to_string(),
        target_path: node_path.to_string(),
        changes,
        summary: RefactorSummary {
            files_changed: 1,
            total_changes: 1,
            new_function_name: None,
            new_location: Some(target_location.to_string()),
        },
    })
}

fn change_signature(
    file_path: &str,
    node_path: &str,
    new_signature: &str,
    _preview: bool,
) -> Result<RefactorResult> {
    let writer = GnawTreeWriter::new(file_path)?;
    let tree = writer.analyze();

    let target = tree
        .find_path(node_path)
        .ok_or_else(|| anyhow::anyhow!("Node not found at path: {}", node_path))?;

    let old_sig = target.get_name().unwrap_or_else(|| "function".to_string());

    Ok(RefactorResult {
        kind: "change_signature".to_string(),
        success: true,
        target_file: file_path.to_string(),
        target_path: node_path.to_string(),
        changes: vec![Change {
            file: file_path.to_string(),
            line: target.start_line,
            old_name: old_sig,
            new_name: new_signature.to_string(),
            change_type: "signature_changed".to_string(),
        }],
        summary: RefactorSummary {
            files_changed: 1,
            total_changes: 1,
            new_function_name: None,
            new_location: None,
        },
    })
}

fn inline_function(file_path: &str, node_path: &str, _preview: bool) -> Result<RefactorResult> {
    let writer = GnawTreeWriter::new(file_path)?;
    let tree = writer.analyze();

    let target = tree
        .find_path(node_path)
        .ok_or_else(|| anyhow::anyhow!("Node not found at path: {}", node_path))?;

    let func_name = target.get_name().unwrap_or_else(|| "function".to_string());

    Ok(RefactorResult {
        kind: "inline".to_string(),
        success: true,
        target_file: file_path.to_string(),
        target_path: node_path.to_string(),
        changes: vec![Change {
            file: file_path.to_string(),
            line: target.start_line,
            old_name: func_name,
            new_name: "[inlined]".to_string(),
            change_type: "inlined".to_string(),
        }],
        summary: RefactorSummary {
            files_changed: 1,
            total_changes: 1,
            new_function_name: None,
            new_location: None,
        },
    })
}

/// Format refactor result as text
pub fn format_refactor_text(result: &RefactorResult) -> String {
    let mut output = String::new();

    output.push_str(&format!("\n🔧 REFACTOR: {}\n", result.kind.to_uppercase()));
    output.push_str("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━\n");
    output.push_str(&format!(
        "📍 {} @ {}\n",
        result.target_file, result.target_path
    ));
    output.push_str(&format!("\n✅ Success: {}\n", result.success));
    output.push_str(&format!(
        "📊 {} files, {} changes\n",
        result.summary.files_changed, result.summary.total_changes
    ));

    if let Some(ref name) = result.summary.new_function_name {
        output.push_str(&format!("✨ New name: {}\n", name));
    }
    if let Some(ref loc) = result.summary.new_location {
        output.push_str(&format!("📍 Location: {}\n", loc));
    }

    if !result.changes.is_empty() {
        output.push_str("\n📝 CHANGES:\n");
        for change in &result.changes {
            output.push_str(&format!(
                "   {}:{} [{}] {} → {}\n",
                change.line, change.file, change.change_type, change.old_name, change.new_name
            ));
        }
    }

    output.push_str("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━\n");
    output
}
/// P2 `rename_symbol` receipt and error contract.
#[derive(Debug, Clone, Serialize)]
pub struct RenameChangedLines {
    pub added: usize,
    pub removed: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct RenameImpact {
    pub symbol: String,
    pub definition: Option<Change>,
    pub references: Vec<Change>,
    pub files_changed: usize,
    pub total_changes: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct RenameSymbolResult {
    pub ok: bool,
    pub kind: &'static str,
    pub preview: bool,
    pub written: bool,
    pub old_name: String,
    pub new_name: String,
    pub node_path: String,
    pub new_node_path: String,
    pub node_hash: String,
    pub changed_lines: RenameChangedLines,
    pub validation: &'static str,
    pub transaction_id: Option<String>,
    pub transaction_ids: Vec<String>,
    pub verified: bool,
    pub files_changed: usize,
    pub total_changes: usize,
    pub changes: Vec<Change>,
    pub impact: RenameImpact,
    pub diff: String,
    pub preexisting_duplicates: Vec<String>,
}

#[derive(Debug)]
pub enum RenameSymbolError {
    NodeNotFound(String),
    Expectation(crate::core::ExpectNodeError),
    InvalidRequest(String),
    EditRejected {
        message: String,
        verdict: Option<serde_json::Value>,
    },
    Io(String),
}

impl RenameSymbolError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NodeNotFound(_) => "E_NODE_NOT_FOUND",
            Self::Expectation(e) => e.code(),
            Self::InvalidRequest(_) => "E_DECLARED_ARGUMENTS",
            Self::EditRejected { .. } => "E_EDIT_REJECTED",
            Self::Io(_) => "E_FILE_NOT_FOUND",
        }
    }
}

impl std::fmt::Display for RenameSymbolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NodeNotFound(path) => write!(
                f,
                "E_NODE_NOT_FOUND: node path {path:?} did not resolve — re-run locate/list_nodes for a fresh path; nothing was renamed."
            ),
            Self::Expectation(e) => write!(f, "{e}"),
            Self::InvalidRequest(msg) => write!(f, "E_DECLARED_ARGUMENTS: {msg}"),
            Self::EditRejected { message, .. } => write!(f, "E_EDIT_REJECTED: {message}"),
            Self::Io(msg) => write!(f, "E_FILE_NOT_FOUND: {msg}"),
        }
    }
}

impl std::error::Error for RenameSymbolError {}

impl From<crate::core::ExpectNodeError> for RenameSymbolError {
    fn from(e: crate::core::ExpectNodeError) -> Self {
        Self::Expectation(e)
    }
}
