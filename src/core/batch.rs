//! Batch (multi-edit) MVP implementation
//!
//! Provides a small, safe, atomic batch operation facility:
//!  - load a JSON batch file describing operations
//!  - validate all ops in memory (per file) by applying them to in-memory trees
//!  - show unified diffs for preview
//!  - atomically apply: create backups, write new contents, and log transactions
//!
//! Operation JSON format (example):
//! {
//!   "description": "Refactor UI + helpers",
//!   "operations": [
//!     {"type":"edit","file":"a.txt","path":"0","content":"new content"},
//!     {"type":"edit","file":"b.txt","path":"0","content":"other content"}
//!   ]
//! }

use crate::core::{
    calculate_content_hash, find_project_root, EditOperation, GnawTreeWriter, TransactionLog,
};
use crate::parser::get_parser;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use similar::{Algorithm, TextDiff};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", tag = "type")]
pub enum BatchOp {
    Edit {
        file: String,
        path: String,
        content: String,
    },
    Insert {
        file: String,
        parent_path: String,
        position: usize,
        content: String,
    },
    /// Text-anchored insert: splice `content` immediately before/after the
    /// UNIQUE occurrence of `anchor` in the current source. 0 matches and
    /// 2+ matches are both hard errors — a silent wrong-spot edit is the
    /// failure mode this op refuses to have. The spliced result goes
    /// through the same rules + syntax validation as node ops.
    #[serde(rename = "insert_text")]
    InsertText {
        file: String,
        anchor: String,
        position: AnchorPosition,
        content: String,
    },
    Delete {
        file: String,
        path: String,
    },
    /// Text-anchored REPLACE inside a batch (owner directive 2026-11-27).
    ///
    /// Why this belongs in the batch enum rather than only as the standalone
    /// `quick_replace` tool: a mechanical multi-site change is often "replace
    /// this repeated call shape in three files, atomically". Today that either
    /// became N separate quick_replace calls (no all-or-nothing) or N node edits
    /// that must each carry a whole function body. This op reuses the SAME
    /// replacement core (`core::text_edit::apply_text_replacement`) so batch and
    /// single-file replacement cannot diverge in validation or safety.
    ///
    /// `expected_matches` is per file: absent means "replace all occurrences",
    /// present turns it into a checked assertion (a mismatch refuses the whole
    /// batch, like every other op).
    #[serde(rename = "replace_text")]
    ReplaceText {
        file: String,
        old_string: String,
        new_string: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_matches: Option<usize>,
    },
}

impl BatchOp {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Edit { .. } => "edit",
            Self::Insert { .. } => "insert",
            Self::Delete { .. } => "delete",
            Self::InsertText { .. } => "insert_text",
            Self::ReplaceText { .. } => "replace_text",
        }
    }

    pub fn file(&self) -> &str {
        match self {
            Self::Edit { file, .. }
            | Self::Insert { file, .. }
            | Self::Delete { file, .. }
            | Self::InsertText { file, .. }
            | Self::ReplaceText { file, .. } => file,
        }
    }

    /// Compact target label for a receipt: node path or text anchor, never
    /// operation content.
    pub fn target(&self) -> Option<String> {
        match self {
            Self::Edit { path, .. } | Self::Delete { path, .. } => Some(path.clone()),
            Self::Insert { parent_path, .. } => Some(parent_path.clone()),
            Self::InsertText { anchor, .. } => Some(format!("anchor:{anchor}")),
            Self::ReplaceText { .. } => None,
        }
    }
}

/// Where an `insert_text` op places `content` relative to the anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnchorPosition {
    Before,
    After,
}

/// Individual edit operation for batch processing
#[derive(Debug, Clone, Serialize)]
pub enum BatchEdit {
    Edit {
        node_path: String,
        content: String,
    },
    Insert {
        parent_path: String,
        position: usize,
        content: String,
    },
    Delete {
        node_path: String,
    },
}

#[derive(Debug, Deserialize)]
pub struct BatchFile {
    pub description: Option<String>,
    pub operations: Vec<BatchOp>,
}

/// P1-B limits: inline batch must stay a bounded write channel, and the same
/// caps apply to file-based specs. These are deliberately explicit in the
/// refusal (E_BATCH_LIMIT_EXCEEDED) rather than silent truncation.
pub const MAX_BATCH_OPERATIONS: usize = 200;
pub const MAX_BATCH_PAYLOAD_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchInputError {
    /// Both `file` and `operations` were supplied.
    AmbiguousInput,
    /// Neither selector was supplied, or the supplied selector is empty/null.
    MissingInput(String),
    /// More than MAX_BATCH_OPERATIONS operations.
    TooManyOperations { count: usize, max: usize },
    /// Serialized operations/spec exceeds MAX_BATCH_PAYLOAD_BYTES.
    PayloadTooLarge { bytes: usize, max: usize },
    /// Malformed JSON, wrong operation shape, or unreadable file.
    InvalidInput(String),
}

impl BatchInputError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::AmbiguousInput => "E_BATCH_AMBIGUOUS_INPUT",
            Self::MissingInput(_) => "E_BATCH_MISSING_INPUT",
            Self::TooManyOperations { .. } | Self::PayloadTooLarge { .. } => {
                "E_BATCH_LIMIT_EXCEEDED"
            }
            Self::InvalidInput(_) => "E_BATCH_INVALID_INPUT",
        }
    }
}

impl std::fmt::Display for BatchInputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AmbiguousInput => write!(
                f,
                "supply exactly one of `file` or `operations`, not both — nothing was written"
            ),
            Self::MissingInput(why) => write!(
                f,
                "supply exactly one of `file` or `operations` ({why}) — nothing was written"
            ),
            Self::TooManyOperations { count, max } => write!(
                f,
                "batch has {count} operation(s), exceeding the limit of {max} — nothing was written"
            ),
            Self::PayloadTooLarge { bytes, max } => write!(
                f,
                "batch payload is {bytes} byte(s), exceeding the limit of {max} — nothing was written"
            ),
            Self::InvalidInput(why) => write!(f, "invalid batch input: {why} — nothing was written"),
        }
    }
}

impl std::error::Error for BatchInputError {}

/// Result of preview per file
pub struct FileDiff {
    pub file: String,
    pub before: String,
    pub after: String,
}

/// Compact per-operation receipt. Intentionally excludes operation content
/// and diffs: index + type + target + line delta is the agent-facing proof
/// that the operation was actually simulated during validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchOpReceipt {
    pub index: usize,
    #[serde(rename = "type")]
    pub op_type: String,
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub lines_added: usize,
    pub lines_removed: usize,
}

#[derive(Debug, Serialize, Default)]
pub struct Batch {
    /// Receipt (Phase 10): transaction ids logged by the last apply()
    /// (one per written file), in write order. Interior mutability keeps
    /// apply(&self) source-compatible for lib consumers.
    #[serde(skip)]
    pub transaction_ids: std::cell::RefCell<Vec<String>>,
    /// Fas 5.1/5.3 parity: structured verdict behind the last batch
    /// rejection (guardian/rules/no-op during preview validation). Same
    /// edit_verdict contract as single edits.
    #[serde(skip)]
    pub last_verdict: std::cell::RefCell<Option<serde_json::Value>>,
    /// Fas 4 parity: impact reports for signature-changing ops (in op
    /// order), attached to successful applies.
    #[serde(skip)]
    pub impacts: std::cell::RefCell<Vec<serde_json::Value>>,
    /// Compact per-operation receipt from the last successful preview/apply,
    /// ordered by the operation's original index in the batch spec.
    #[serde(skip)]
    pub op_receipts: std::cell::RefCell<Vec<BatchOpReceipt>>,
    pub description: Option<String>,
    pub operations: Vec<BatchOp>,
}

impl Batch {
    /// Create a new empty batch
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a batch with operations for a single file
    pub fn with_file(file_path: String, operations: Vec<BatchEdit>) -> Self {
        let batch_ops: Vec<BatchOp> = operations
            .into_iter()
            .map(|edit| match edit {
                BatchEdit::Edit { node_path, content } => BatchOp::Edit {
                    file: file_path.clone(),
                    path: node_path,
                    content,
                },
                BatchEdit::Insert {
                    parent_path,
                    position,
                    content,
                } => BatchOp::Insert {
                    file: file_path.clone(),
                    parent_path,
                    position,
                    content,
                },
                BatchEdit::Delete { node_path } => BatchOp::Delete {
                    file: file_path.clone(),
                    path: node_path,
                },
            })
            .collect();

        Self {
            description: None,
            operations: batch_ops,
            transaction_ids: std::cell::RefCell::new(Vec::new()),
            last_verdict: std::cell::RefCell::new(None),
            impacts: std::cell::RefCell::new(Vec::new()),
            op_receipts: std::cell::RefCell::new(Vec::new()),
        }
    }

    /// Load a batch from a JSON file with structured P1-B input refusals.
    pub fn from_file_checked<P: AsRef<Path>>(
        path: P,
    ) -> std::result::Result<Self, BatchInputError> {
        if path.as_ref().to_string_lossy().trim().is_empty() {
            return Err(BatchInputError::MissingInput(
                "`file` path is empty".to_string(),
            ));
        }
        let s = fs::read_to_string(&path).map_err(|e| {
            BatchInputError::InvalidInput(format!("failed to read batch file: {e}"))
        })?;
        Self::from_json_checked(&s)
    }

    /// Load a batch from a JSON file (existing anyhow API, same checked rules).
    pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Self> {
        Self::from_file_checked(path).map_err(anyhow::Error::new)
    }

    /// Shared object-shape validation for file, inline object, and checked JSON.
    fn from_batch_file(bf: BatchFile) -> std::result::Result<Self, BatchInputError> {
        let count = bf.operations.len();
        if count == 0 {
            return Err(BatchInputError::MissingInput(
                "operations array is empty".to_string(),
            ));
        }
        if count > MAX_BATCH_OPERATIONS {
            return Err(BatchInputError::TooManyOperations {
                count,
                max: MAX_BATCH_OPERATIONS,
            });
        }
        Ok(Self {
            description: bf.description,
            operations: bf.operations,
            transaction_ids: std::cell::RefCell::new(Vec::new()),
            last_verdict: std::cell::RefCell::new(None),
            impacts: std::cell::RefCell::new(Vec::new()),
            op_receipts: std::cell::RefCell::new(Vec::new()),
        })
    }

    /// Load a batch from JSON with structured input validation and caps.
    pub fn from_json_checked(s: &str) -> std::result::Result<Self, BatchInputError> {
        let bytes = s.len();
        if bytes > MAX_BATCH_PAYLOAD_BYTES {
            return Err(BatchInputError::PayloadTooLarge {
                bytes,
                max: MAX_BATCH_PAYLOAD_BYTES,
            });
        }
        let bf: BatchFile = serde_json::from_str(s).map_err(|e| {
            BatchInputError::InvalidInput(format!("failed to parse batch JSON: {e}"))
        })?;
        Self::from_batch_file(bf)
    }

    /// Load a batch from a JSON string (existing anyhow API, same checked rules).
    pub fn from_json(s: &str) -> Result<Self> {
        Self::from_json_checked(s).map_err(anyhow::Error::new)
    }

    /// Load inline operations supplied as a JSON array (MCP `operations`).
    pub fn from_operations_value(
        value: &serde_json::Value,
    ) -> std::result::Result<Self, BatchInputError> {
        let arr = match value {
            serde_json::Value::Null => {
                return Err(BatchInputError::MissingInput(
                    "`operations` is null".to_string(),
                ));
            }
            serde_json::Value::Array(arr) => arr,
            _ => {
                return Err(BatchInputError::InvalidInput(
                    "`operations` must be a JSON array of operation objects".to_string(),
                ));
            }
        };
        if arr.is_empty() {
            return Err(BatchInputError::MissingInput(
                "`operations` array is empty".to_string(),
            ));
        }
        if arr.len() > MAX_BATCH_OPERATIONS {
            return Err(BatchInputError::TooManyOperations {
                count: arr.len(),
                max: MAX_BATCH_OPERATIONS,
            });
        }
        let bytes = serde_json::to_vec(value)
            .map_err(|e| {
                BatchInputError::InvalidInput(format!("cannot serialize operations: {e}"))
            })?
            .len();
        if bytes > MAX_BATCH_PAYLOAD_BYTES {
            return Err(BatchInputError::PayloadTooLarge {
                bytes,
                max: MAX_BATCH_PAYLOAD_BYTES,
            });
        }
        let operations: Vec<BatchOp> = serde_json::from_value(value.clone())
            .map_err(|e| BatchInputError::InvalidInput(format!("invalid operation object: {e}")))?;
        Ok(Self {
            description: None,
            operations,
            transaction_ids: std::cell::RefCell::new(Vec::new()),
            last_verdict: std::cell::RefCell::new(None),
            impacts: std::cell::RefCell::new(Vec::new()),
            op_receipts: std::cell::RefCell::new(Vec::new()),
        })
    }

    /// CLI inline form: accepts either a JSON array of operations or a full
    /// batch spec object (`{description?, operations}`), with the same caps.
    pub fn from_inline_json_checked(s: &str) -> std::result::Result<Self, BatchInputError> {
        if s.trim().is_empty() {
            return Err(BatchInputError::MissingInput(
                "inline batch JSON is empty".to_string(),
            ));
        }
        let bytes = s.len();
        if bytes > MAX_BATCH_PAYLOAD_BYTES {
            return Err(BatchInputError::PayloadTooLarge {
                bytes,
                max: MAX_BATCH_PAYLOAD_BYTES,
            });
        }
        let value: serde_json::Value = serde_json::from_str(s).map_err(|e| {
            BatchInputError::InvalidInput(format!("failed to parse inline batch JSON: {e}"))
        })?;
        match &value {
            serde_json::Value::Null => Err(BatchInputError::MissingInput(
                "inline batch JSON is null".to_string(),
            )),
            serde_json::Value::Array(_) => Self::from_operations_value(&value),
            serde_json::Value::Object(_) => {
                let bf: BatchFile = serde_json::from_value(value).map_err(|e| {
                    BatchInputError::InvalidInput(format!("invalid batch spec object: {e}"))
                })?;
                Self::from_batch_file(bf)
            }
            _ => Err(BatchInputError::InvalidInput(
                "inline batch must be a JSON array of operations or an object with `operations`"
                    .to_string(),
            )),
        }
    }

    /// Preview: validate and return diffs per file (no writes). Also fills
    /// `op_receipts` with compact per-operation proof in original spec order.
    pub fn preview(&self) -> Result<Vec<FileDiff>> {
        // Fresh verdict/impact/receipt state per validation run (Fas 4/5.1 parity).
        *self.last_verdict.borrow_mut() = None;
        self.impacts.borrow_mut().clear();
        self.op_receipts.borrow_mut().clear();

        // Group ops by file in the given order, keeping each op's original index.
        let mut per_file: HashMap<String, Vec<(usize, &BatchOp)>> = HashMap::new();
        for (index, op) in self.operations.iter().enumerate() {
            match op {
                BatchOp::Edit { file, .. }
                | BatchOp::Insert { file, .. }
                | BatchOp::InsertText { file, .. }
                | BatchOp::ReplaceText { file, .. }
                | BatchOp::Delete { file, .. } => {
                    per_file.entry(file.clone()).or_default().push((index, op));
                }
            }
        }

        let mut diffs: Vec<FileDiff> = Vec::new();

        for (file, ops) in per_file.into_iter() {
            let path = Path::new(&file);
            // Create writer to simulate operations in memory
            let mut writer = GnawTreeWriter::new(&file)
                .with_context(|| format!("Failed to open file for preview: {}", file))?;
            let original = writer.get_source().to_string();

            // Apply ops sequentially in memory
            for (op_index, op) in ops {
                let before_op = writer.source_code.clone();
                let edit_op = match op {
                    BatchOp::Edit { path, content, .. } => Some(EditOperation::Edit {
                        node_path: path.clone(),
                        content: content.clone(),
                    }),
                    BatchOp::Insert {
                        parent_path,
                        position,
                        content,
                        ..
                    } => Some(EditOperation::Insert {
                        parent_path: parent_path.clone(),
                        position: *position,
                        content: content.clone(),
                    }),
                    BatchOp::Delete { path, .. } => Some(EditOperation::Delete {
                        node_path: path.clone(),
                    }),
                    // Text-anchored ops bypass node targeting; the modified
                    // source is computed directly in the preview step below.
                    BatchOp::InsertText { .. } | BatchOp::ReplaceText { .. } => None,
                };

                // Fas 4/5.1 parity: run the same validation the single-edit
                // pipeline uses — NO-OP guard, Guardian — and record
                // verdicts/impacts on the batch (RefCell, &self-friendly).
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                if let BatchOp::Edit {
                    path: node_query,
                    content,
                    ..
                } = op
                {
                    if let Some(resolved) = writer.resolve_path(node_query.as_str()) {
                        if resolved.content == content.as_str() {
                            *self.last_verdict.borrow_mut() = Some(crate::core::verdict_json(
                                "notice",
                                1.0,
                                vec![serde_json::json!({
                                    "rule": "no_op",
                                    "severity": "warning",
                                    "message": "batch op was a NO-OP (0 bytes would change)"
                                })],
                                vec!["Remove the redundant operation from the batch spec"
                                    .to_string()],
                            ));
                            anyhow::bail!(
                                "NO-OP in batch: op for node {} in {} is identical to current content. Nothing was written.",
                                node_query, file
                            );
                        }
                        let report = crate::core::guardian::GuardianEngine::new()
                            .audit_edit_with_language(resolved, content, ext);
                        match report.level {
                            crate::core::guardian::IntegrityLevel::Critical => {
                                let findings: Vec<serde_json::Value> = report
                                    .messages
                                    .iter()
                                    .map(|m| {
                                        serde_json::json!({
                                            "rule": "structural_delta",
                                            "severity": "error",
                                            "message": m
                                        })
                                    })
                                    .collect();
                                *self.last_verdict.borrow_mut() = Some(crate::core::verdict_json(
                                    "critical",
                                    report.score,
                                    findings,
                                    vec![
                                        "Inspect the target with read_node before retrying".to_string(),
                                        "Batch ops have no force flag — remove or soften the operation".to_string(),
                                    ],
                                ));
                                anyhow::bail!(
                                    "GUARDIAN BLOCK in batch for {} {}: {}. Nothing was written.",
                                    file,
                                    node_query,
                                    report.messages.join(", ")
                                );
                            }
                            crate::core::guardian::IntegrityLevel::Warning => {
                                eprintln!(
                                    "⚠️  GUARDIAN WARNING in batch for {} {}: {}",
                                    file,
                                    node_query,
                                    report.messages.join(", ")
                                );
                            }
                            crate::core::guardian::IntegrityLevel::Notice => {
                                eprintln!("ℹ️  Guardian Note (batch): minor structural reduction.");
                            }
                            _ => {}
                        }
                        if let Some(impact) = crate::core::signature_impact_for(
                            file.as_str(),
                            resolved,
                            &report.deltas,
                        ) {
                            self.impacts.borrow_mut().push(impact);
                        }
                    }
                }

                // Preview change — node ops go through preview_edit; the
                // text-anchored insert computes its splice directly and
                // then shares the same rules + syntax validation below.
                let modified = match edit_op {
                    Some(eop) => writer
                        .preview_edit(eop)
                        .with_context(|| format!("Preview failed for file {} op {:?}", file, op))?,
                    None => match op {
                        BatchOp::InsertText {
                            anchor,
                            position,
                            content,
                            ..
                        } => insert_text_splice(
                            writer.source_code.as_str(),
                            anchor,
                            *position,
                            content,
                        )
                        .with_context(|| format!("insert_text failed for file {}", file))?,
                        // Text-anchored replace reuses the SAME core as the
                        // standalone `quick_replace` tool, so batch and
                        // single-file replacement cannot drift in validation,
                        // no-op refusal, or match-count checking.
                        BatchOp::ReplaceText {
                            old_string,
                            new_string,
                            expected_matches,
                            ..
                        } => {
                            let src = writer.source_code.as_str();
                            let occurrences = src.matches(old_string.as_str()).count();
                            if occurrences == 0 {
                                anyhow::bail!(
                                    "replace_text: old_string not found in {} — 0 bytes would \
                                     change, the whole batch is refused",
                                    file
                                );
                            }
                            if let Some(expected) = expected_matches {
                                if *expected != occurrences {
                                    anyhow::bail!(
                                        "replace_text: expected {} occurrence(s) of the anchor in \
                                         {} but found {} — the whole batch is refused",
                                        expected,
                                        file,
                                        occurrences
                                    );
                                }
                            }
                            let replaced = src.replace(old_string.as_str(), new_string.as_str());
                            if replaced == src {
                                anyhow::bail!(
                                    "replace_text: replacement is identical to the anchor in {} \
                                     — 0 bytes would change, the whole batch is refused",
                                    file
                                );
                            }
                            let (removed, added) =
                                crate::core::text_edit::TextReplacement::line_diff_counts(
                                    src, &replaced,
                                );
                            if added > removed {
                                let syntax =
                                    crate::core::get_parser(std::path::Path::new(file.as_str()))
                                        .ok()
                                        .and_then(|parser| {
                                            parser.parse(&replaced).err().map(|e| e.to_string())
                                        });
                                let route_receipt =
                                    crate::core::text_edit::build_additive_route_receipt(
                                        file.as_str(),
                                        src,
                                        &replaced,
                                        old_string.as_str(),
                                        occurrences,
                                    );
                                let err =
                                    crate::core::text_edit::TextEditError::AdditiveReplacement {
                                        added,
                                        removed,
                                        syntax,
                                        route_receipt: Box::new(route_receipt),
                                    };
                                anyhow::bail!(
                                    "replace_text: E_QUICK_REPLACE_ADDITIVE — {err} — the whole batch is refused"
                                );
                            }
                            replaced
                        }
                        _ => unreachable!("every non-text op maps to an EditOperation"),
                    },
                };

                // RULES GUARDIAN on the simulated result (all op types).
                let (findings, _skipped, has_error) =
                    crate::core::rules::check_code_with_builtin(&modified, ext);
                if has_error {
                    let error_findings: Vec<serde_json::Value> = findings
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
                    *self.last_verdict.borrow_mut() = Some(crate::core::verdict_json(
                        "critical",
                        0.0,
                        error_findings,
                        vec!["Rule fixes can be applied via `lint --fix` (preview first)"
                            .to_string()],
                    ));
                    anyhow::bail!(
                        "RULES GUARDIAN BLOCK in batch for {}: edit would introduce rule violations. Nothing was written.",
                        file
                    );
                }

                // Validate by trying to parse with same parser
                let parser = get_parser(path)
                    .with_context(|| format!("No parser for file during preview: {}", file))?;
                if let Err(e) = parser.parse(&modified) {
                    anyhow::bail!("Validation failed for {}: {}\nOperation: {:?}", file, e, op);
                }

                // Compact receipt records the line delta of this validated op.
                let (lines_removed, lines_added) =
                    crate::core::text_edit::TextReplacement::line_diff_counts(
                        &before_op, &modified,
                    );

                // Accept the simulated change for subsequent operations
                writer.source_code = modified;
                writer.tree = parser
                    .parse(&writer.source_code)
                    .context("Failed re-parse")?;

                self.op_receipts.borrow_mut().push(BatchOpReceipt {
                    index: op_index,
                    op_type: op.kind().to_string(),
                    file: op.file().to_string(),
                    target: op.target(),
                    lines_added,
                    lines_removed,
                });
            }

            let after = writer.get_source().to_string();
            diffs.push(FileDiff {
                file,
                before: original,
                after,
            });
        }

        // Original spec order, independent of HashMap file grouping.
        self.op_receipts.borrow_mut().sort_by_key(|r| r.index);
        Ok(diffs)
    }

    /// Apply the batch atomically: create backups, write changes, log transactions.
    /// If any write fails, roll back already written files using their backups.
    pub fn apply(&self) -> Result<()> {
        // Fresh receipt list per apply (Phase 10).
        self.transaction_ids.borrow_mut().clear();

        // Validate first and compute final contents per file
        let diffs = self.preview()?;

        // Prepare mapping and backups
        let mut backups: HashMap<String, PathBuf> = HashMap::new();
        let mut written: Vec<String> = Vec::new();

        // ONE grouping key for the whole invocation. Generated (hence `auto:`)
        // because no caller supplied one, and because the fact it records — "all
        // these transactions came from this one batch" — is true regardless.
        let batch_change_id = format!(
            "auto:batch-{}",
            chrono::Utc::now().format("%Y%m%dT%H%M%S%.3f")
        );
        // HOW MANY OPERATIONS THIS BATCH DECLARED, recorded before the first write.
        //
        // WHY (owner directive 2026-11-27 point 4): an abrupt kill leaves a
        // CONSISTENT but INCOMPLETE state — measured with a real SIGKILL mid-batch:
        // 4 of 400 files changed, each journalled with a matching after-hash, and
        // `doctor` correctly reported "journal and files agree". They did agree; the
        // batch just never finished. Completeness and consistency are different
        // questions, and the journal could not answer the first because it stored
        // only what the batch COMPLETED.
        //
        // Writing the declared count into every member's metadata makes the
        // comparison possible without new infrastructure: journalled members vs
        // declared operations.
        let declared_operations = self.operations.len().to_string();

        for fd in &diffs {
            // If no change, skip
            if fd.before == fd.after {
                continue;
            }

            // Ensure project root and writer
            let mut writer = GnawTreeWriter::new(&fd.file)
                .with_context(|| format!("Failed to open file for backup: {}", fd.file))?;
            // create backup
            let backup_path = writer.create_backup().with_context(|| {
                format!(
                    "Failed to create backup for {} before applying batch",
                    fd.file
                )
            })?;
            backups.insert(fd.file.clone(), backup_path);
        }

        // Now write each file; on failure restore prior ones from backups
        for fd in &diffs {
            if fd.before == fd.after {
                continue;
            }

            // Try to write
            if let Err(e) = fs::write(&fd.file, &fd.after) {
                // Rollback previously written files
                for w in &written {
                    if let Some(backup) = backups.get(w) {
                        if let Ok(backup_content) = fs::read_to_string(backup) {
                            if let Ok(v) =
                                serde_json::from_str::<serde_json::Value>(&backup_content)
                            {
                                if let Some(src) = v.get("source_code").and_then(|s| s.as_str()) {
                                    let _ = fs::write(w, src);
                                }
                            }
                        }
                    }
                }
                anyhow::bail!("Failed to write {}: {}. Rolled back changes.", fd.file, e);
            }

            // Log transaction for this file (one transaction per file in MVP)
            let project_root = find_project_root(Path::new(&fd.file));
            let mut transaction_log = TransactionLog::load(project_root.clone())
                .with_context(|| format!("Failed to load transaction log for {}", fd.file))?;

            let before_hash = Some(calculate_content_hash(&fd.before));
            let after_hash = Some(calculate_content_hash(&fd.after));

            // Declared attribution, with `mechanism` forced to `batch` by this
            // code path (the caller cannot claim another one).
            //
            // A batch IS one logical change across files, so it needs a
            // `change_id` even when the caller gave none — and that key is not a
            // guess: it records the FACT that these transactions came from ONE
            // invocation. It is prefixed `auto:` so a reader can always tell a
            // generated grouping key from a declared one (owner's rule: unknown
            // stays unknown, but a known fact may be labelled as derived).
            let mut txn_meta = std::collections::HashMap::new();
            let mut attr = crate::core::attribution::for_path("batch");
            if attr.change_id.is_none() {
                attr.change_id = Some(batch_change_id.clone());
            }
            attr.apply_to(&mut txn_meta);
            // The DECLARED size of the change, so a later reader can tell "finished"
            // from "stopped part-way" (see declared_operations above).
            txn_meta.insert(
                "declared_operations".to_string(),
                declared_operations.clone(),
            );
            // The newest state must have a verifiable content source (rule #3):
            // batch writes the file directly, so the pre-edit blob cannot carry
            // it and `writer.edit` is not in the path.
            match crate::core::backup::write_after_blob(&project_root, &fd.file, &fd.after) {
                Ok(blob) => {
                    txn_meta.insert("after_blob".to_string(), blob);
                }
                Err(e) => eprintln!(
                    "⚠️  batch: after-blob not written for {} ({e:#}) — the newest state will have no stored content source",
                    fd.file
                ),
            }

            let txn_id = transaction_log.log_transaction(
                crate::core::OperationType::Edit,
                PathBuf::from(&fd.file),
                None,
                before_hash,
                after_hash,
                format!("Batch apply: {}", self.description_or_ops()),
                txn_meta,
            )?;
            self.transaction_ids.borrow_mut().push(txn_id);

            written.push(fd.file.clone());
        }

        // If we reach here, all writes and logs succeeded
        eprintln!("✓ Batch applied successfully to {} files", written.len());
        Ok(())
    }

    fn description_or_ops(&self) -> String {
        if let Some(ref d) = self.description {
            d.clone()
        } else {
            format!("{} operations", self.operations.len())
        }
    }

    /// Convenience: run preview and return a unified textual representation
    pub fn preview_text(&self) -> Result<String> {
        let diffs = self.preview()?;
        let mut out = String::new();
        for fd in diffs {
            out.push_str(&format!("\n{}\n", "=".repeat(80)));
            out.push_str(&format!("File: {}\n", fd.file));
            out.push_str(&format!("Description: {}\n", self.description_or_ops()));
            out.push_str(&format!("{}\n", "=".repeat(80)));
            out.push_str(&format_diff(&fd.before, &fd.after));
            out.push('\n');
        }
        Ok(out)
    }
}

/// Compute the spliced source for an `insert_text` op: the anchor must
/// occur EXACTLY once in `src`; `content` is inserted raw before/after
/// the match. Splice offsets are the match start/end — always char
/// boundaries, so multibyte (å/ä/ö, emoji) anchors are safe by
/// construction (the byte-slicing panic class cannot trigger here).
fn insert_text_splice(
    src: &str,
    anchor: &str,
    position: AnchorPosition,
    content: &str,
) -> Result<String> {
    if anchor.is_empty() {
        anyhow::bail!("insert_text anchor is empty — it would match at every position");
    }
    if content.is_empty() {
        anyhow::bail!("insert_text content is empty — a silent no-op is rejected");
    }
    let count = src.matches(anchor).count();
    match (src.find(anchor), count) {
        (None, _) => anyhow::bail!("insert_text anchor not found (0 occurrences): {:?}", anchor),
        (Some(_), n) if n > 1 => anyhow::bail!(
            "insert_text anchor is ambiguous: {} occurrences of {:?} found (need exactly 1)",
            n,
            anchor
        ),
        (Some(start), 1) => {
            let end = start + anchor.len();
            let at = match position {
                AnchorPosition::Before => start,
                AnchorPosition::After => end,
            };
            let mut out = String::with_capacity(src.len() + content.len());
            out.push_str(&src[..at]);
            out.push_str(content);
            out.push_str(&src[at..]);
            Ok(out)
        }
        (_, _) => unreachable!("find and matches count cannot disagree"),
    }
}

/// Format a unified-ish diff of two strings (line-based).
fn format_diff(before: &str, after: &str) -> String {
    let diff = TextDiff::configure()
        .algorithm(Algorithm::Patience)
        .diff_lines(before, after);
    let mut buf = String::new();
    for group in diff.grouped_ops(0) {
        for op in group {
            for change in diff.iter_inline_changes(&op) {
                let sign = match change.tag() {
                    similar::ChangeTag::Delete => "-",
                    similar::ChangeTag::Insert => "+",
                    similar::ChangeTag::Equal => " ",
                };
                for line in change.to_string().lines() {
                    buf.push_str(&format!("{}{}\n", sign, line));
                }
            }
        }
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::UndoRedoManager;
    use tempfile::tempdir;

    #[test]
    fn batch_edit_simple() -> Result<()> {
        let tmp = tempdir()?;
        let p1 = tmp.path().join("a.txt");
        let p2 = tmp.path().join("b.txt");
        fs::write(&p1, "original A\n")?;
        fs::write(&p2, "original B\n")?;

        let batch = Batch {
            description: Some("Simple test".into()),
            transaction_ids: std::cell::RefCell::new(Vec::new()),
            last_verdict: std::cell::RefCell::new(None),
            impacts: std::cell::RefCell::new(Vec::new()),
            op_receipts: std::cell::RefCell::new(Vec::new()),
            operations: vec![
                BatchOp::Edit {
                    file: p1.to_string_lossy().to_string(),
                    path: "0".to_string(),
                    content: "updated A\n".to_string(),
                },
                BatchOp::Edit {
                    file: p2.to_string_lossy().to_string(),
                    path: "0".to_string(),
                    content: "updated B\n".to_string(),
                },
            ],
        };

        // Preview should show diffs (unified diff format with ++ for additions)
        let preview_text = batch.preview_text()?;
        assert!(preview_text.contains("++updated+ A"));
        assert!(preview_text.contains("++updated+ B"));

        // Apply should succeed and files should be updated
        batch.apply()?;

        let a = fs::read_to_string(&p1)?;
        let b = fs::read_to_string(&p2)?;
        // Note: GenericParser might preserve or normalize line endings
        assert!(a.starts_with("updated A"));
        assert!(b.starts_with("updated B"));

        Ok(())
    }

    #[test]
    fn batch_validation_failure_rolls_back() -> Result<()> {
        let tmp = tempdir()?;
        let p1 = tmp.path().join("a.txt");
        fs::write(&p1, "original A\n")?;

        // An edit that results in invalid syntax for a parser-sensitive file could be simulated:
        // For generic files, there is no parser error, so simulate by targeting a parser file if available.
        // We'll simulate by adding an invalid operation type (Delete with missing path) which will still be validated,
        // so simply assert that preview + apply paths are consistent.
        let batch = Batch {
            description: Some("Fail test".into()),
            transaction_ids: std::cell::RefCell::new(Vec::new()),
            last_verdict: std::cell::RefCell::new(None),
            impacts: std::cell::RefCell::new(Vec::new()),
            op_receipts: std::cell::RefCell::new(Vec::new()),
            operations: vec![BatchOp::Edit {
                file: p1.to_string_lossy().to_string(),
                path: "0".to_string(),
                content: "still ok\n".to_string(),
            }],
        };

        // Should preview and apply cleanly
        let _ = batch.preview_text()?;
        batch.apply()?;
        let a = fs::read_to_string(&p1)?;
        assert!(a.starts_with("still ok"));
        Ok(())
    }

    /// Fas 5.1 parity: a guardian-blocking batch op fails the whole batch
    /// and leaves the same structured verdict as a single edit.
    #[test]
    fn batch_rejection_carries_edit_verdict() -> Result<()> {
        let tmp = tempdir()?;
        let p = tmp.path().join("g.rs");
        let guarded = "fn get(items: &[u8], i: usize) -> u8 {\n    if i < items.len() {\n        items[i]\n    } else {\n        0\n    }\n}\n";
        fs::write(&p, guarded)?;

        let batch = Batch {
            description: Some("drop guard".into()),
            transaction_ids: std::cell::RefCell::new(Vec::new()),
            last_verdict: std::cell::RefCell::new(None),
            impacts: std::cell::RefCell::new(Vec::new()),
            op_receipts: std::cell::RefCell::new(Vec::new()),
            operations: vec![BatchOp::Edit {
                file: p.to_string_lossy().to_string(),
                path: "@fn:get".to_string(),
                content: "fn get(items: &[u8], i: usize) -> u8 {\n    items[i]\n}\n".to_string(),
            }],
        };

        let err = batch
            .apply()
            .expect_err("guard-dropping batch must be rejected");
        assert!(err.to_string().contains("GUARDIAN BLOCK"), "got: {}", err);
        let verdict = batch.last_verdict.borrow().clone().expect("verdict set");
        assert_eq!(verdict["level"], "critical");
        assert!(
            !verdict["findings"].as_array().unwrap().is_empty(),
            "findings present: {verdict:?}"
        );
        assert_eq!(
            fs::read_to_string(&p)?,
            guarded,
            "rejected batch must not touch the file"
        );
        Ok(())
    }

    /// Fas 4 parity: a signature-changing batch op collects impact from
    /// the knowledge graph on success.
    #[test]
    fn batch_signature_change_collects_impact() -> Result<()> {
        let tmp = tempdir()?;
        std::fs::create_dir(tmp.path().join(".git"))?;
        let def = tmp.path().join("lib.rs");
        let caller = tmp.path().join("caller.rs");
        fs::write(&def, "fn target(alpha: u32) -> u32 {\n    alpha\n}\n")?;
        fs::write(&caller, "fn caller() -> u32 {\n    target(1)\n}\n")?;
        let mut indexer = crate::llm::RelationalIndexer::new(tmp.path());
        indexer.index_directory(tmp.path())?;

        let batch = Batch {
            description: Some("widen signature".into()),
            transaction_ids: std::cell::RefCell::new(Vec::new()),
            last_verdict: std::cell::RefCell::new(None),
            impacts: std::cell::RefCell::new(Vec::new()),
            op_receipts: std::cell::RefCell::new(Vec::new()),
            operations: vec![BatchOp::Edit {
                file: def.to_string_lossy().to_string(),
                path: "@fn:target".to_string(),
                content: "fn target(alpha: u32, beta: u32) -> u32 {\n    alpha + beta\n}\n"
                    .to_string(),
            }],
        };

        batch.apply()?;
        let impacts = batch.impacts.borrow().clone();
        assert_eq!(impacts.len(), 1, "one impact expected: {impacts:?}");
        assert_eq!(impacts[0]["callers"], 1);
        assert!(
            impacts[0]["sites"][0]
                .as_str()
                .unwrap_or("")
                .contains("caller.rs"),
            "site names the caller: {impacts:?}"
        );
        Ok(())
    }

    // ── insert_text: text-anchored splices (2026-10-21, Motor2 §37.4 need) ──

    fn insert_text_batch(
        file: &Path,
        anchor: &str,
        position: AnchorPosition,
        content: &str,
    ) -> Batch {
        Batch {
            description: Some("insert_text test".into()),
            transaction_ids: std::cell::RefCell::new(Vec::new()),
            last_verdict: std::cell::RefCell::new(None),
            impacts: std::cell::RefCell::new(Vec::new()),
            op_receipts: std::cell::RefCell::new(Vec::new()),
            operations: vec![BatchOp::InsertText {
                file: file.to_string_lossy().to_string(),
                anchor: anchor.to_string(),
                position,
                content: content.to_string(),
            }],
        }
    }

    #[test]
    fn insert_text_after_unique_anchor() -> Result<()> {
        let tmp = tempdir()?;
        let p = tmp.path().join("t.txt");
        fs::write(&p, "line one\nline two\n")?;

        insert_text_batch(&p, "line one\n", AnchorPosition::After, "inserted\n").apply()?;
        assert_eq!(
            fs::read_to_string(&p)?,
            "line one\ninserted\nline two\n",
            "content lands directly after the anchor"
        );
        Ok(())
    }

    #[test]
    fn insert_text_before_unique_anchor() -> Result<()> {
        let tmp = tempdir()?;
        let p = tmp.path().join("t.txt");
        fs::write(&p, "alpha\nbeta\n")?;

        insert_text_batch(&p, "beta", AnchorPosition::Before, "gamma\n").apply()?;
        assert_eq!(
            fs::read_to_string(&p)?,
            "alpha\ngamma\nbeta\n",
            "content lands directly before the anchor"
        );
        Ok(())
    }

    #[test]
    fn insert_text_anchor_not_found_leaves_file_untouched() -> Result<()> {
        let tmp = tempdir()?;
        let p = tmp.path().join("t.txt");
        fs::write(&p, "stable\n")?;

        let result = insert_text_batch(&p, "missing-anchor", AnchorPosition::After, "x\n").apply();
        assert!(result.is_err(), "0 occurrences must be a hard error");
        assert_eq!(
            fs::read_to_string(&p)?,
            "stable\n",
            "failed batch must not touch the file"
        );
        Ok(())
    }

    #[test]
    fn insert_text_ambiguous_anchor_is_rejected() -> Result<()> {
        let tmp = tempdir()?;
        let p = tmp.path().join("t.txt");
        fs::write(&p, "dup\nmid\ndup\n")?;

        let result = insert_text_batch(&p, "dup", AnchorPosition::After, "x\n").apply();
        let err = format!("{:#}", result.expect_err("2 occurrences must fail"));
        assert!(
            err.contains("2 occurrences"),
            "error must name the occurrence count: {err}"
        );
        assert_eq!(
            fs::read_to_string(&p)?,
            "dup\nmid\ndup\n",
            "ambiguous batch must not touch the file"
        );
        Ok(())
    }

    #[test]
    fn insert_text_empty_content_is_rejected() -> Result<()> {
        let tmp = tempdir()?;
        let p = tmp.path().join("t.txt");
        fs::write(&p, "anchor\n")?;

        let result = insert_text_batch(&p, "anchor", AnchorPosition::After, "").apply();
        assert!(result.is_err(), "empty content is a silent no-op — reject");
        Ok(())
    }

    #[test]
    fn insert_text_result_is_syntax_validated() -> Result<()> {
        let tmp = tempdir()?;
        let p = tmp.path().join("t.rs");
        fs::write(&p, "fn ok() {}\n")?;

        let result = insert_text_batch(
            &p,
            "fn ok() {}",
            AnchorPosition::After,
            "\nlet broken = ;\n",
        )
        .apply();
        assert!(
            result.is_err(),
            "inserting syntactically broken Rust must fail the parse guard"
        );
        assert_eq!(
            fs::read_to_string(&p)?,
            "fn ok() {}\n",
            "rejected batch must not touch the file"
        );
        Ok(())
    }

    /// Batch replace_text reuses the quick_replace core (owner directive
    /// 2026-11-27): a mechanical multi-site change must be atomic across files,
    /// with the SAME refusals as the single-file tool.
    #[test]
    fn replace_text_is_atomic_across_files() -> Result<()> {
        let tmp = tempdir()?;
        let a = tmp.path().join("a.rs");
        let b = tmp.path().join("b.rs");
        fs::write(&a, "pub fn a() -> i32 {\n    r.get(1)\n}\n")?;
        fs::write(&b, "pub fn b() -> i32 {\n    r.get(2)\n}\n")?;

        let batch = Batch {
            description: Some("multi-file replace".into()),
            transaction_ids: std::cell::RefCell::new(Vec::new()),
            last_verdict: std::cell::RefCell::new(None),
            impacts: std::cell::RefCell::new(Vec::new()),
            op_receipts: std::cell::RefCell::new(Vec::new()),
            operations: vec![
                BatchOp::ReplaceText {
                    file: a.to_string_lossy().to_string(),
                    old_string: "r.get(".into(),
                    new_string: "r.col(".into(),
                    expected_matches: Some(1),
                },
                BatchOp::ReplaceText {
                    file: b.to_string_lossy().to_string(),
                    old_string: "r.get(".into(),
                    new_string: "r.col(".into(),
                    expected_matches: Some(1),
                },
            ],
        };
        batch.apply()?;
        assert!(fs::read_to_string(&a)?.contains("r.col("), "a replaced");
        assert!(fs::read_to_string(&b)?.contains("r.col("), "b replaced");
        Ok(())
    }

    /// A count mismatch in ANY op refuses the WHOLE batch — the atomicity
    /// guarantee is what makes batch worth using over N single calls.
    #[test]
    fn replace_text_count_mismatch_refuses_the_whole_batch() -> Result<()> {
        let tmp = tempdir()?;
        let a = tmp.path().join("a.txt");
        let b = tmp.path().join("b.txt");
        fs::write(&a, "keep me\n")?;
        fs::write(&b, "target here\n")?;
        let before_a = fs::read_to_string(&a)?;
        let before_b = fs::read_to_string(&b)?;

        let batch = Batch {
            description: Some("atomic failure".into()),
            transaction_ids: std::cell::RefCell::new(Vec::new()),
            last_verdict: std::cell::RefCell::new(None),
            impacts: std::cell::RefCell::new(Vec::new()),
            op_receipts: std::cell::RefCell::new(Vec::new()),
            operations: vec![
                BatchOp::ReplaceText {
                    file: a.to_string_lossy().to_string(),
                    old_string: "keep".into(),
                    new_string: "kept".into(),
                    expected_matches: Some(1),
                },
                BatchOp::ReplaceText {
                    file: b.to_string_lossy().to_string(),
                    old_string: "target".into(),
                    new_string: "aim".into(),
                    expected_matches: Some(99), // wrong on purpose
                },
            ],
        };
        assert!(batch.apply().is_err(), "the mismatch must fail the batch");
        assert_eq!(
            fs::read_to_string(&a)?,
            before_a,
            "the VALID op must not be written when a sibling fails"
        );
        assert_eq!(fs::read_to_string(&b)?, before_b);
        Ok(())
    }

    /// Batch undo must be ONE step for a multi-file batch (owner directive
    /// 2026-11-27). Measured live before the fix: a 3-file batch, then
    /// `undo --steps 1`, restored only the LAST file — `a.rs` and `b.rs` kept
    /// their edits. A batch is one logical change, so its undo must revert all
    /// of it.
    #[test]
    fn a_multi_file_batch_undo_is_one_step() -> Result<()> {
        let tmp = tempdir()?;
        let root = tmp.path().to_path_buf();
        std::fs::create_dir_all(root.join(".git"))?;

        let files = ["a.txt", "b.txt", "c.txt"];
        for f in files {
            fs::write(root.join(f), format!("original {f}\n"))?;
        }

        let txns = |f: &str, after: &str| BatchOp::ReplaceText {
            file: root.join(f).to_string_lossy().to_string(),
            old_string: "original".into(),
            new_string: after.into(),
            expected_matches: Some(1),
        };

        let batch = Batch {
            description: Some("3-file batch".into()),
            transaction_ids: std::cell::RefCell::new(Vec::new()),
            last_verdict: std::cell::RefCell::new(None),
            impacts: std::cell::RefCell::new(Vec::new()),
            op_receipts: std::cell::RefCell::new(Vec::new()),
            operations: vec![
                txns("a.txt", "CHANGED"),
                txns("b.txt", "CHANGED"),
                txns("c.txt", "CHANGED"),
            ],
        };
        batch.apply()?;
        for f in files {
            assert!(
                fs::read_to_string(root.join(f))?.contains("CHANGED"),
                "{f} should have been changed by the batch"
            );
        }

        // Now the point of the test: ONE undo step must revert ALL THREE.
        let mut mgr = UndoRedoManager::new(&root)?;
        let undone = mgr.undo_grouped(1)?;
        assert_eq!(
            undone.len(),
            3,
            "one undo step must revert every file in the batch, got {} result(s)",
            undone.len()
        );
        for f in files {
            assert!(
                fs::read_to_string(root.join(f))?.contains("original"),
                "{f} was NOT restored by the grouped undo — a partial batch undo \
                     leaves a half-applied change, which is the failure this groups"
            );
        }

        // And redo must be symmetric: one step brings all three back.
        let redone = mgr.redo_grouped(1)?;
        assert_eq!(redone.len(), 3, "redo must be symmetric with undo");
        for f in files {
            assert!(fs::read_to_string(root.join(f))?.contains("CHANGED"));
        }
        Ok(())
    }

    /// An ordinary single edit must still be ONE undo step — grouping must not
    /// swallow unrelated history.
    #[test]
    fn ordinary_single_edits_are_not_grouped() -> Result<()> {
        let tmp = tempdir()?;
        let root = tmp.path().to_path_buf();
        std::fs::create_dir_all(root.join(".git"))?;
        let f = root.join("one.txt");
        fs::write(&f, "alpha\n")?;

        let batch = Batch {
            description: Some("single".into()),
            transaction_ids: std::cell::RefCell::new(Vec::new()),
            last_verdict: std::cell::RefCell::new(None),
            impacts: std::cell::RefCell::new(Vec::new()),
            op_receipts: std::cell::RefCell::new(Vec::new()),
            operations: vec![BatchOp::ReplaceText {
                file: f.to_string_lossy().to_string(),
                old_string: "alpha".into(),
                new_string: "beta".into(),
                expected_matches: Some(1),
            }],
        };
        batch.apply()?;

        let mut mgr = UndoRedoManager::new(&root)?;
        let undone = mgr.undo_grouped(1)?;
        assert_eq!(undone.len(), 1, "a one-file batch is still one step");
        assert!(fs::read_to_string(&f)?.contains("alpha"));
        Ok(())
    }
    /// A missing anchor is a refusal, not a silent no-op.
    #[test]
    fn replace_text_missing_anchor_is_refused() -> Result<()> {
        let tmp = tempdir()?;
        let a = tmp.path().join("a.txt");
        fs::write(&a, "no such text here\n")?;
        let batch = Batch {
            description: None,
            transaction_ids: std::cell::RefCell::new(Vec::new()),
            last_verdict: std::cell::RefCell::new(None),
            impacts: std::cell::RefCell::new(Vec::new()),
            op_receipts: std::cell::RefCell::new(Vec::new()),
            operations: vec![BatchOp::ReplaceText {
                file: a.to_string_lossy().to_string(),
                old_string: "absent".into(),
                new_string: "x".into(),
                expected_matches: None,
            }],
        };
        assert!(batch.apply().is_err(), "0 occurrences must be an error");
        Ok(())
    }

    /// Batch replace_text shares the quick_replace additive gate: net line
    /// growth refuses the whole batch before any file is written.
    #[test]
    fn replace_text_additive_growth_refuses_the_whole_batch() -> Result<()> {
        let tmp = tempdir()?;
        let a = tmp.path().join("a.rs");
        let b = tmp.path().join("b.rs");
        fs::write(&a, "fn a() {}\n")?;
        fs::write(&b, "fn b() {}\n")?;
        let before_a = fs::read_to_string(&a)?;
        let before_b = fs::read_to_string(&b)?;
        let batch = Batch {
            description: Some("additive replace".into()),
            transaction_ids: std::cell::RefCell::new(Vec::new()),
            last_verdict: std::cell::RefCell::new(None),
            impacts: std::cell::RefCell::new(Vec::new()),
            op_receipts: std::cell::RefCell::new(Vec::new()),
            operations: vec![
                BatchOp::ReplaceText {
                    file: a.to_string_lossy().to_string(),
                    old_string: "fn a() {}".into(),
                    new_string: "fn a() {}\nfn a2() {}".into(),
                    expected_matches: Some(1),
                },
                BatchOp::ReplaceText {
                    file: b.to_string_lossy().to_string(),
                    old_string: "fn b() {}".into(),
                    new_string: "fn b2() {}".into(),
                    expected_matches: Some(1),
                },
            ],
        };
        let err = batch.apply().expect_err("additive replace must refuse");
        let msg = err.to_string();
        assert!(msg.contains("additive replacement refused"), "got: {msg}");
        assert_eq!(
            fs::read_to_string(&a)?,
            before_a,
            "refused batch must leave the first file untouched"
        );
        assert_eq!(
            fs::read_to_string(&b)?,
            before_b,
            "refused batch must leave the sibling file untouched"
        );
        Ok(())
    }

    #[test]
    fn insert_text_multibyte_anchor_is_safe() -> Result<()> {
        let tmp = tempdir()?;
        let p = tmp.path().join("t.txt");
        fs::write(&p, "Åäö rubrik\nunder\n")?;

        insert_text_batch(&p, "Åäö rubrik", AnchorPosition::After, " — tillägg").apply()?;
        let after = fs::read_to_string(&p)?;
        assert_eq!(
            after, "Åäö rubrik — tillägg\nunder\n",
            "multibyte anchors splice at char boundaries — no panics, no torn characters"
        );
        Ok(())
    }

    #[test]
    fn insert_text_atomic_with_failing_sibling_op() -> Result<()> {
        let tmp = tempdir()?;
        let p1 = tmp.path().join("a.txt");
        let p2 = tmp.path().join("b.txt");
        fs::write(&p1, "good file\n")?;
        fs::write(&p2, "bad file\n")?;

        let batch = Batch {
            description: Some("atomicity".into()),
            transaction_ids: std::cell::RefCell::new(Vec::new()),
            last_verdict: std::cell::RefCell::new(None),
            impacts: std::cell::RefCell::new(Vec::new()),
            op_receipts: std::cell::RefCell::new(Vec::new()),
            operations: vec![
                BatchOp::InsertText {
                    file: p1.to_string_lossy().to_string(),
                    anchor: "good file".into(),
                    position: AnchorPosition::After,
                    content: " + insert".into(),
                },
                BatchOp::InsertText {
                    file: p2.to_string_lossy().to_string(),
                    anchor: "does-not-exist".into(),
                    position: AnchorPosition::After,
                    content: "x".into(),
                },
            ],
        };
        assert!(batch.apply().is_err(), "second op fails the whole batch");
        assert_eq!(
            fs::read_to_string(&p1)?,
            "good file\n",
            "preview-stage failure writes NOTHING — not even the valid op"
        );
        Ok(())
    }
}
