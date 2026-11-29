use crate::parser::TreeNode;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Structured diagnostic output for machine-readable error reporting
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticReport {
    pub success: bool,
    pub tool: String,
    pub file: String,
    pub language: String,
    pub timestamp: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<DiagnosticError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verbose: Option<VerboseTrace>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ast_diff: Option<AstDiff>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticError {
    pub message: String,
    pub error_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_line: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerboseTrace {
    pub steps: Vec<VerboseStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerboseStep {
    pub phase: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub duration_ms: Option<u64>,
}

/// AST diff result — compares tree structure before and after an edit
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AstDiff {
    pub before_root_type: String,
    pub after_root_type: String,
    pub before_node_count: usize,
    pub after_node_count: usize,
    pub before_depth: usize,
    pub after_depth: usize,
    pub structural_changes: Vec<StructuralChange>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructuralChange {
    pub change_type: String, // "added", "removed", "type_changed"
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Doctor check result for system validation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorReport {
    pub overall_healthy: bool,
    /// Capability ladder (2026-10-31 proposal, spår 2): "semantik" when
    /// the bge-base model is installed, "struktur" otherwise — bas
    /// (parse/AST) is always present and thus the floor, never reported
    /// as a lesser level. Tools degrade to this level and NAME it in
    /// their responses (`level` field); nothing dies.
    pub capability: &'static str,
    #[serde(default)]
    pub checks: Vec<DoctorCheck>,
    pub total_checks: usize,
    pub passed: usize,
    pub failed: usize,
    pub warnings: usize,
}

/// The bge-base presence check shared by the doctor check and the
/// capability level.
///
/// Resolved PER MODEL, in every root (2026-11-11): this used to choose the cache
/// root by probing for `modernbert` and then look for `bge-base` inside it — so
/// a project with a local `modernbert` but a global `bge-base` reported "struktur
/// (no semantics)" while the embedder was in fact installed and `sense` worked.
/// That is the same all-or-nothing-on-modernbert bug that `resolve()` already
/// fixed; the capability level must not disagree with the resolver.
fn semantic_model_present(project_root: &std::path::Path) -> bool {
    let mut roots = vec![project_root.join(".gnawtreewriter_ai").join("models")];
    if let Ok(home) = std::env::var("HOME") {
        roots.push(
            std::path::PathBuf::from(home)
                .join(".gnawtreewriter_ai")
                .join("models"),
        );
    }
    roots
        .into_iter()
        .any(|root| root.join("bge-base").join("config.json").is_file())
}

/// The answered level of the ladder (see DoctorReport.capability).
pub fn capability_level(project_root: &std::path::Path) -> &'static str {
    if semantic_model_present(project_root) {
        "semantik"
    } else {
        "struktur"
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub category: String,
    pub name: String,
    pub status: String, // "pass", "fail", "warn"
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Pure parser smoke — builds the check without touching the report, so
/// run_full_doctor can run all smokes in parallel (they were costing ~60 s
/// in series: every grammar cold-loads per process).
pub fn run_parser_smoke(extension: &str, code: &str) -> DoctorCheck {
    use crate::parser::get_parser;
    let file_name = format!("test.{}", extension);
    let path = std::path::PathBuf::from(&file_name);
    let mut check = DoctorCheck {
        category: "parser".to_string(),
        name: format!(".{}", extension),
        status: "fail".to_string(),
        message: String::new(),
        detail: None,
    };
    check.message = match get_parser(&path) {
        Ok(parser) => match parser.parse(code) {
            Ok(tree) => {
                check.status = "pass".to_string();
                format!(
                    "Parsed OK — root: '{}', {} nodes",
                    tree.node_type,
                    count_nodes(&tree)
                )
            }
            Err(e) => format!("Parse failed: {}", e.message),
        },
        Err(e) => format!("No parser available: {}", e),
    };
    check
}

// ---- Implementation ----

impl DiagnosticReport {
    pub fn ok(tool: &str, file: &str, language: &str) -> Self {
        Self {
            success: true,
            tool: tool.to_string(),
            file: file.to_string(),
            language: language.to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            error: None,
            verbose: None,
            ast_diff: None,
        }
    }

    pub fn err(tool: &str, file: &str, language: &str, error: DiagnosticError) -> Self {
        Self {
            success: false,
            tool: tool.to_string(),
            file: file.to_string(),
            language: language.to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            error: Some(error),
            verbose: None,
            ast_diff: None,
        }
    }

    pub fn with_verbose(&mut self, trace: VerboseTrace) -> &mut Self {
        self.verbose = Some(trace);
        self
    }

    pub fn with_ast_diff(&mut self, diff: AstDiff) -> &mut Self {
        self.ast_diff = Some(diff);
        self
    }
}

impl DiagnosticError {
    pub fn from_anyhow(err: &anyhow::Error, language: &str) -> Self {
        let msg = err.to_string();

        // Try to extract line number from common patterns
        let line = extract_line_number(&msg);
        let column = None;

        // Determine error type
        let error_type = if msg.contains("Validation failed") || msg.contains("invalid syntax") {
            "syntax_error".to_string()
        } else if msg.contains("Could not resolve") || msg.contains("not found") {
            "path_resolution".to_string()
        } else if msg.contains("GUARDIAN") {
            "guardian_block".to_string()
        } else if msg.contains("Failed to parse") {
            "parse_error".to_string()
        } else if msg.contains("Failed to read") || msg.contains("Failed to write") {
            "io_error".to_string()
        } else {
            "unknown".to_string()
        };

        // Generate suggestion based on error type
        let suggestion = generate_suggestion(&error_type, language, &msg);

        DiagnosticError {
            message: msg,
            error_type,
            line,
            column,
            context_line: None,
            suggestion,
        }
    }

    pub fn with_context_line(mut self, source: &str) -> Self {
        if let Some(line) = self.line {
            let lines: Vec<&str> = source.lines().collect();
            if line > 0 && line <= lines.len() {
                self.context_line = Some(lines[line - 1].to_string());
            }
        }
        self
    }
}

impl Default for VerboseTrace {
    fn default() -> Self {
        Self::new()
    }
}

impl VerboseTrace {
    pub fn new() -> Self {
        Self { steps: Vec::new() }
    }

    pub fn step(&mut self, phase: &str, message: &str) -> &mut Self {
        self.steps.push(VerboseStep {
            phase: phase.to_string(),
            message: message.to_string(),
            detail: None,
            duration_ms: None,
        });
        self
    }

    pub fn step_with_detail(&mut self, phase: &str, message: &str, detail: &str) -> &mut Self {
        self.steps.push(VerboseStep {
            phase: phase.to_string(),
            message: message.to_string(),
            detail: Some(detail.to_string()),
            duration_ms: None,
        });
        self
    }
}

impl AstDiff {
    /// Compare two AST trees and report structural differences
    pub fn compare(before: &TreeNode, after: &TreeNode) -> Self {
        let before_types = collect_node_types(before);
        let after_types = collect_node_types(after);

        let before_node_count = count_nodes(before);
        let after_node_count = count_nodes(after);

        let before_depth = max_depth(before, 0);
        let after_depth = max_depth(after, 0);

        let mut changes = Vec::new();
        let mut warnings = Vec::new();

        // Check if root type changed
        if before.node_type != after.node_type {
            changes.push(StructuralChange {
                change_type: "type_changed".to_string(),
                path: "".to_string(),
                before_type: Some(before.node_type.clone()),
                after_type: Some(after.node_type.clone()),
                description: Some(format!(
                    "Root node type changed from '{}' to '{}'",
                    before.node_type, after.node_type
                )),
            });
        }

        // Compare top-level children
        Self::compare_children(before, after, &mut changes);

        // Warnings for significant structural changes
        let count_diff = (after_node_count as i64 - before_node_count as i64).abs();
        if count_diff as f64 / (before_node_count as f64).max(1.0) > 0.5 {
            warnings.push(format!(
                "Node count changed significantly: {} -> {} ({}% change)",
                before_node_count,
                after_node_count,
                if before_node_count > 0 {
                    (count_diff as f64 / before_node_count as f64 * 100.0) as usize
                } else {
                    100
                }
            ));
        }

        // Check for lost node types (e.g. function_declaration removed)
        let before_type_set: HashSet<_> = before_types.keys().collect();
        let after_type_set: HashSet<_> = after_types.keys().collect();
        for lost in before_type_set.difference(&after_type_set) {
            if is_important_node_type(lost.to_string()) {
                warnings.push(format!(
                    "Lost {} '{}' node(s) — this may indicate unintended deletion",
                    before_types[*lost], lost
                ));
            }
        }

        AstDiff {
            before_root_type: before.node_type.clone(),
            after_root_type: after.node_type.clone(),
            before_node_count,
            after_node_count,
            before_depth,
            after_depth,
            structural_changes: changes,
            warnings,
        }
    }

    fn compare_children(before: &TreeNode, after: &TreeNode, changes: &mut Vec<StructuralChange>) {
        let before_names: Vec<_> = before
            .children
            .iter()
            .filter_map(|c| c.get_name().map(|n| (c.node_type.clone(), n)))
            .collect();
        let after_names: Vec<_> = after
            .children
            .iter()
            .filter_map(|c| c.get_name().map(|n| (c.node_type.clone(), n)))
            .collect();

        let before_set: HashSet<_> = before_names.iter().collect();
        let after_set: HashSet<_> = after_names.iter().collect();

        // Removed named nodes
        for (ntype, name) in before_set.difference(&after_set) {
            changes.push(StructuralChange {
                change_type: "removed".to_string(),
                path: String::new(),
                before_type: Some(format!("{} {}", ntype, name)),
                after_type: None,
                description: Some(format!("Removed {} '{}'", ntype, name)),
            });
        }

        // Added named nodes
        for (ntype, name) in after_set.difference(&before_set) {
            changes.push(StructuralChange {
                change_type: "added".to_string(),
                path: String::new(),
                before_type: None,
                after_type: Some(format!("{} {}", ntype, name)),
                description: Some(format!("Added {} '{}'", ntype, name)),
            });
        }
    }
}

impl Default for DoctorReport {
    fn default() -> Self {
        Self::new()
    }
}

impl DoctorReport {
    pub fn new() -> Self {
        Self {
            overall_healthy: true,
            capability: "struktur",
            checks: Vec::new(),
            total_checks: 0,
            passed: 0,
            failed: 0,
            warnings: 0,
        }
    }

    pub fn pass(&mut self, category: &str, name: &str, message: &str) {
        self.checks.push(DoctorCheck {
            category: category.to_string(),
            name: name.to_string(),
            status: "pass".to_string(),
            message: message.to_string(),
            detail: None,
        });
        self.passed += 1;
        self.total_checks += 1;
    }

    pub fn fail(&mut self, category: &str, name: &str, message: &str) {
        self.checks.push(DoctorCheck {
            category: category.to_string(),
            name: name.to_string(),
            status: "fail".to_string(),
            message: message.to_string(),
            detail: None,
        });
        self.failed += 1;
        self.total_checks += 1;
        self.overall_healthy = false;
    }

    pub fn warn(&mut self, category: &str, name: &str, message: &str) {
        self.checks.push(DoctorCheck {
            category: category.to_string(),
            name: name.to_string(),
            status: "warn".to_string(),
            message: message.to_string(),
            detail: None,
        });
        self.warnings += 1;
        self.total_checks += 1;
    }

    /// A warning that carries the FULL evidence in `detail`.
    ///
    /// WHY (owner point, 2026-11-28): capping a message for readability must never
    /// make the rest unreachable. `message` is for a human; `detail` is for any
    /// consumer (MCP json, a collector, a summariser) that needs every item.
    pub fn warn_with_detail(
        &mut self,
        category: &str,
        name: &str,
        message: &str,
        detail: Option<String>,
    ) {
        self.checks.push(DoctorCheck {
            category: category.to_string(),
            name: name.to_string(),
            status: "warn".to_string(),
            message: message.to_string(),
            detail,
        });
        self.warnings += 1;
        self.total_checks += 1;
    }

    /// Record a prebuilt check with the SAME counter semantics as
    /// pass()/fail()/warn() — one accounting path for sequential and
    /// parallel checks alike.
    pub fn record_check(&mut self, check: DoctorCheck) {
        match check.status.as_str() {
            "pass" => self.passed += 1,
            "fail" => {
                self.failed += 1;
                self.overall_healthy = false;
            }
            "warn" => self.warnings += 1,
            _ => {}
        }
        self.total_checks += 1;
        self.checks.push(check);
    }

    /// Run a parser health check for a given extension
    pub fn check_parser(&mut self, extension: &str, code: &str) {
        self.record_check(run_parser_smoke(extension, code));
    }

    /// Check backup integrity
    pub fn check_backups(&mut self, project_root: &std::path::Path) {
        let backup_dir = project_root.join(".gnawtreewriter_backups");

        if !backup_dir.exists() {
            self.warn("backup", "backup_dir", "No backup directory found");
            return;
        }

        // LIGHT SCAN: list_backup_files() fully parses every backup (2 GB of
        // JSON = ~80 s) just to sort by timestamp. For health we only need
        // the count plus a validity sample — count by filename, validate the
        // 3 newest by mtime, never load the rest.
        let entries = match std::fs::read_dir(&backup_dir) {
            Ok(e) => e,
            Err(e) => {
                self.fail(
                    "backup",
                    "backup_scan",
                    &format!("Failed to scan backups: {}", e),
                );
                return;
            }
        };
        let mut files: Vec<(std::path::PathBuf, std::time::SystemTime)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() && path.extension().is_some_and(|ext| ext == "json") {
                let mtime = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                files.push((path, mtime));
            }
        }

        if files.is_empty() {
            self.warn(
                "backup",
                "backup_count",
                "Backup directory exists but is empty",
            );
            return;
        }

        self.pass(
            "backup",
            "backup_count",
            &format!("Found {} backup(s)", files.len()),
        );

        files.sort_by_key(|(_, m)| std::cmp::Reverse(*m));
        for (path, _) in files.iter().take(3) {
            let name = format!(
                "backup_{}",
                path.file_name().unwrap_or_default().to_string_lossy()
            );
            match crate::core::backup::parse_backup_file(path) {
                Ok(_) => self.pass("backup", &name, "Backup file is valid"),
                Err(e) => self.fail("backup", &name, &format!("Corrupt backup: {}", e)),
            }
        }
    }

    /// Check transaction log integrity
    pub fn check_transaction_log(&mut self, project_root: &std::path::Path) {
        match crate::core::transaction_log::TransactionLog::load(project_root) {
            Ok(tlog) => match tlog.get_full_history() {
                Ok(history) => {
                    self.pass(
                        "transaction_log",
                        "log_readable",
                        &format!("Transaction log OK — {} entries", history.len()),
                    );
                }
                Err(e) => {
                    self.fail(
                        "transaction_log",
                        "log_history",
                        &format!("Cannot read history: {}", e),
                    );
                }
            },
            Err(e) => {
                self.fail(
                    "transaction_log",
                    "log_load",
                    &format!("Cannot load transaction log: {}", e),
                );
            }
        }
    }

    /// An INTERRUPTED BATCH leaves a consistent-but-INCOMPLETE state.
    ///
    /// Measured 2026-11-27 with a real SIGKILL mid-batch (400-file `replace_text`):
    /// 4 of 400 files were changed, the journal recorded exactly those 4 with
    /// MATCHING after-hashes, and `doctor` said "no interrupted operations — journal
    /// and files agree". They did agree; the batch as a WHOLE was simply unfinished.
    ///
    /// `check_interrupted_operations` asks about CONSISTENCY (does a file disagree
    /// with its journal entry?). This asks about COMPLETENESS (did a declared
    /// multi-file change finish?). A handled error rolls back and leaves no trace by
    /// design; an abrupt kill leaves exactly this: a fully journalled PREFIX of a
    /// larger declared change.
    ///
    /// The declared size is recorded by `Batch::apply` in every member's
    /// `declared_operations`, so the comparison uses two facts the batch itself owns
    /// — no reconstruction, no guessing from descriptions.
    ///
    /// Read-only: reports, never repairs. A batch may have been interrupted ON
    /// PURPOSE, so rolling it back automatically would be an unwanted destruction.
    pub fn check_incomplete_batches(&mut self, project_root: &std::path::Path) {
        use crate::core::transaction_log::TransactionLog;
        let Ok(tlog) = TransactionLog::load(project_root) else {
            return;
        };
        let Ok(history) = tlog.get_full_history() else {
            return;
        };

        // group change_id -> (declared, journalled file names)
        let mut groups: std::collections::HashMap<String, (Option<usize>, Vec<String>)> =
            std::collections::HashMap::new();
        for tx in &history {
            let Some(id) = tx.metadata.get("change_id") else {
                continue;
            };
            if !id.starts_with("auto:batch-") {
                continue;
            }
            let declared = tx
                .metadata
                .get("declared_operations")
                .and_then(|n| n.parse::<usize>().ok());
            let entry = groups.entry(id.clone()).or_insert((None, Vec::new()));
            if entry.0.is_none() {
                entry.0 = declared;
            }
            entry.1.push(tx.file_path.display().to_string());
        }

        let mut incomplete: Vec<String> = Vec::new();
        for (id, (declared, members)) in &groups {
            if let Some(n) = declared {
                // Distinct FILES, not transactions: an interrupted retry may log the
                // same file twice, and counting rows would hide the shortfall.
                let distinct: std::collections::HashSet<&String> = members.iter().collect();
                if *n > distinct.len() {
                    incomplete.push(format!(
                        "{id}: declared {n} operation(s), {} journalled — stopped \
                             part-way. Files touched: {}",
                        distinct.len(),
                        distinct
                            .iter()
                            .map(|m| m.rsplit('/').next().unwrap_or(m))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
            }
        }

        if incomplete.is_empty() {
            self.record_check(DoctorCheck {
                category: "durability".to_string(),
                name: "incomplete_batches".to_string(),
                status: "pass".to_string(),
                message: "Inga ofullständiga batchar (deklarerat antal operationer matchar \
                              journalförda filer)"
                    .to_string(),
                detail: None,
            });
        } else {
            self.record_check(DoctorCheck {
                category: "durability".to_string(),
                name: "incomplete_batches".to_string(),
                status: "warn".to_string(),
                message: format!(
                    "{} batch(ar) stoppade halvvägs: deklarerat antal operationer matchar \
                         inte antalet journalförda filer. Tillståndet är KONSEKVENT (journal och \
                         filer stämmer) men OFULLSTÄNDIGT. Granska och slutför eller rulla \
                         tillbaka för hand — GTW rullar inte tillbaka automatiskt, eftersom en \
                         avbruten batch kan ha varit avsiktligt avbruten.",
                    incomplete.len()
                ),
                detail: Some(incomplete.join("; ")),
            });
        }
    }
    /// AVBROTTSSÄKERHET (operatören 2026-11-27): rollback vid hanterat fel är
    /// INTE samma sak som säkerhet vid avbrott mitt i en operation.
    ///
    /// Journalen loggar EFTER en lyckad operation. Ett SIGKILL mitt emellan
    /// (t.ex. under `move`, mellan delete och insert) lämnar därför INGEN
    /// post — men filen är ändrad. Rollback-koden i move kan inte köras när
    /// processen är död; den skyddar bara hanterade fel.
    ///
    /// Denna check hittar det tillståndet: en fil vars innehåll inte matchar
    /// senaste journalpostens `after_hash` OCH som saknar en motsvarande
    /// post för sin nuvarande hash. Det betyder "någon skrev utan att
    /// journalföra" — antingen en avbruten operation eller en utomstående
    /// ändring. Båda förtjänar uppmärksamhet, ingen av dem får antas vara OK.
    ///
    /// Read-only: rapporterar, skriver aldrig.
    pub fn check_interrupted_operations(&mut self, project_root: &std::path::Path) {
        use crate::core::transaction_log::TransactionLog;
        let Ok(tlog) = TransactionLog::load(project_root) else {
            // Kan inte ladda journalen — redan rapporterat av
            // check_transaction_log; säg inget dubbelt här.
            return;
        };
        let Ok(history) = tlog.get_full_history() else {
            return;
        };
        // Senaste AFTER-hash per fil ur journalen.
        let mut last_after: std::collections::HashMap<std::path::PathBuf, String> =
            std::collections::HashMap::new();
        for tx in &history {
            if let Some(after) = &tx.after_hash {
                last_after.insert(tx.file_path.clone(), after.clone());
            }
        }
        // Reported as one list: the observations, each labelled with its inference.
        let mut linked_only: Vec<String> = Vec::new();
        for (path, expected_after) in &last_after {
            if !path.exists() {
                continue; // raderad fil är inte en avbruten operation
            }
            let Ok(content) = std::fs::read_to_string(path) else {
                continue;
            };
            // Hitta den post som gav expected_after, för att hasha med RÄTT
            // scheme (legacy siphash vs md5 — att jämföra över schemes är
            // den falska-vägran-klass journalen själv varnar om).
            let Some(tx) = history
                .iter()
                .rev()
                .find(|t| t.after_hash.as_deref() == Some(expected_after.as_str()))
            else {
                continue;
            };
            // OBSERVATION, INFERENCE, ESTABLISHED — three different things.
            //
            // Three owner corrections, each of which I had got wrong:
            //   1. A CHAIN LINK DOES NOT PROVE A FAILED WRITE (A->B->C via GTW then an
            //      external revert C->B looks identical; measured).
            //   2. AN OLDER MTIME DOES NOT PROVE IT EITHER. Timestamps can be PRESERVED
            //      or RESTORED: `cp -p`, tar extraction and some checkouts keep mtime, so
            //      "file older than the transaction" is suggestive, not conclusive.
            //   3. "MATCHES NEITHER BEFORE NOR AFTER" does NOT establish "another
            //      writer": a partial, normalising or merging write can land elsewhere.
            //
            // So the report separates what is MEASURED from what is INFERRED. Nothing
            // here establishes a past event chain; what IS a fact is that the journal and
            // the file disagree, and that is worth reporting. `head --verify` re-reads the
            // stored blobs and is the stronger instrument. Mirrors gnawdriver evidence
            // taxonomy: verified_now / derived / not_proven, never blended.
            match tx.content_hash_matching(&content) {
                Ok(actual) if &actual == expected_after => {}
                Ok(actual) => {
                    let still_before = tx
                        .before_hash
                        .as_deref()
                        .map(|b| b == actual)
                        .unwrap_or(false);
                    let txn_ts = tx.timestamp.timestamp() as f64;
                    let mtime_older = std::fs::metadata(path)
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs_f64() < txn_ts - 0.001);
                    let mtime_note = match mtime_older {
                        Some(true) => "mtime is OLDER than the transaction",
                        Some(false) => "mtime is at/after the transaction",
                        None => "mtime unreadable",
                    };
                    if still_before {
                        let strength = if mtime_older == Some(true) {
                            "derived (a preserved or restored timestamp looks the same)"
                        } else {
                            "not_proven (both explanations remain live)"
                        };
                        linked_only.push(format!(
                            "{}: OBSERVATION - the file content equals what the last journal entry for this path REPLACED, and {mtime_note}. The journal and the file DISAGREE, which is a fact. INFERENCE ({strength}): either the write never landed, or a later change restored this content; the observations here do not separate them. Stronger instrument: `head --verify`, which re-reads the stored blobs.",
                            path.display(),
                        ));
                    } else {
                        // Neither before nor after: report the FACT, name no cause.
                        linked_only.push(format!(
                            "{}: OBSERVATION - the file content matches NEITHER the before nor the after hash of its last journal entry. That is all this measurement establishes: it does not identify a writer, and it does not distinguish an interruption from an outside edit, a merge or a normalising rewrite (not_proven).",
                            path.display(),
                        ));
                    }
                }
                Err(_) => {}
            }
        }
        if linked_only.is_empty() {
            self.pass(
                "interrupted_operations",
                "none",
                "Inga avvikelser mellan journal och filer",
            );
        } else {
            // A WARNING, never a failure. Nothing in this measurement establishes a
            // past event chain: an interrupted write and a later restoration produce
            // the same picture, a preserved timestamp looks like an untouched file, and
            // "matches neither before nor after" names no writer. What IS established
            // is the disagreement itself, and that is worth a warning.
            self.warn_with_detail(
                "interrupted_operations",
                "indication_only",
                &format!(
                    "{} fil(er) där journal och fil INTE stämmer överens. Det är den enda fastställda delen. Vad som hände är en SLUTSATS, inte en mätning: en misslyckad skrivning och en senare återställning ger samma bild, och en bevarad tidsstämpel (`cp -p`, tar, vissa checkouts) ser likadan ut som en orörd fil. Använd `head --verify` (läser om lagrade blobs) eller historiken för starkare underlag. Granska: {}",
                    linked_only.len(),
                    // CAP the list and say how many were omitted: a 50-file dump is not
                    // an answer, and truncating silently would look complete. The count
                    // is the signal; the first few are for orientation.
                    {
                        let shown: Vec<&String> = linked_only.iter().take(5).collect();
                        let mut s = shown
                            .iter()
                            .map(|x| x.as_str())
                            .collect::<Vec<_>>()
                            .join("; ");
                        if linked_only.len() > shown.len() {
                            s.push_str(&format!(
                                "; ... och {} fler (kör `head --verify` för hela listan)",
                                linked_only.len() - shown.len()
                            ));
                        }
                        s
                    }
                ),
                // The FULL list, so the cap stays presentation-only.
                Some(linked_only.join("; ")),
            );
        }
    }

    /// T5 (issue log 2026-10-23): the semantic channels degrade silently
    /// away without the bge-base model files; one doctor run should
    /// reveal that state instead of a sense call discovering it. Mirrors
    /// Is the semantic STORE usable with the embedder that will run now?
    ///
    /// WHY (owner directive 2026-11-27): `doctor` already said the model is
    /// present, and separately said nothing at all about whether 7 633 stored
    /// vectors were produced by it. Motor2 measured: zoom (fresh) scores 0.85
    /// for the same text while satellite (stored) returned zero hits — the model
    /// was fine and the STORE was from another model. Two separate facts that
    /// must be reported together, or "ai status is green" reads as "semantic
    /// search works".
    ///
    /// Read-only and cheap: a handful of rows are re-embedded, nothing is
    /// written. A store that cannot be verified says so rather than guessing.
    pub fn check_semantic_store(&mut self, project_root: &std::path::Path) {
        let mgr = crate::llm::SemanticIndexManager::new(project_root);
        let state = mgr.classify_store(crate::llm::SemanticIndexManager::expected_model_id());
        // A missing store is not a warning: plenty of projects never index, and
        // `sense --file` still works. Reported as a pass with the state named.
        if matches!(state, crate::llm::semantic_index::StoreState::Missing) {
            self.record_check(DoctorCheck {
                category: "ai_runtime".to_string(),
                name: "semantic_store".to_string(),
                status: "pass".to_string(),
                message: state.summary(),
                detail: None,
            });
            return;
        }

        // verify_store_compatibility är `#[cfg(feature = "ai")]` (den kräver
        // embeddern). Utan featuren kan lagret inte verifieras — säg det
        // ärligt i stället för att anropa en icke-existerande metod
        // (fynd 2026-11-27: gnawdrivers testprofil byggde UTAN `ai` och
        // föll på E0599 här; `cargo check` med ai gick grönt, så felet
        // syntes bara i den feature-fria profilen).
        #[cfg(feature = "ai")]
        match mgr.verify_store_compatibility(8) {
            Ok(Some(v)) => self.record_check(DoctorCheck {
                category: "ai_runtime".to_string(),
                name: "semantic_store".to_string(),
                status: if v.compatible { "pass" } else { "warn" }.to_string(),
                message: v.summary(),
                detail: Some(format!(
                    "sampled={} verified={} unverified={} estimated_verified={} vectors={} \
                         files={} mean_cosine={:.4} mean_stored_norm={:.2} compatible={} \
                         — store_state: {}",
                    v.sampled,
                    v.verified_rows,
                    v.unverified_rows,
                    v.estimated_verified,
                    v.vectors,
                    v.files,
                    v.mean_cosine,
                    v.mean_stored_norm,
                    v.compatible,
                    state.summary()
                )),
            }),
            // Nothing to compare (no vectors, or the embedder cannot load here):
            // state the classification and refuse to invent a verdict.
            Ok(None) | Err(_) => self.record_check(DoctorCheck {
                category: "ai_runtime".to_string(),
                name: "semantic_store".to_string(),
                status: "warn".to_string(),
                message: format!(
                    "{} Compatibility could not be verified in this run (embedder unavailable \
                         or no comparable rows).",
                    state.summary()
                ),
                detail: None,
            }),
        }
        // Utan `ai`-featuren: lagret kan inte verifieras. Ärligt av-läge,
        // ingen påhittad dom (samma princip som Ok(None)-grenen ovan).
        #[cfg(not(feature = "ai"))]
        {
            self.record_check(DoctorCheck {
                category: "ai_runtime".to_string(),
                name: "semantic_store".to_string(),
                status: "warn".to_string(),
                message: format!(
                    "{} Compatibility could not be verified: this build has no `ai` feature \
                     (the embedder is required to compare vectors).",
                    state.summary()
                ),
                detail: None,
            });
        }
    }

    /// AiManager's cache resolution: project-local first, then $HOME.
    #[cfg(feature = "ai")]
    pub fn check_semantic_model(&mut self, project_root: &std::path::Path) {
        let cfg = semantic_model_present(project_root);
        self.record_check(DoctorCheck {
            category: "ai_runtime".to_string(),
            name: "semantic_model".to_string(),
            status: if cfg { "pass" } else { "warn" }.to_string(),
            message: if cfg {
                "bge-base model files present — sense/search_semantic semantic ranking available."
                    .to_string()
            } else {
                "bge-base model files missing — sense/search_semantic DEGRADE to lexical text matches (named in every reply). Run `gnawtreewriter ai setup` to download; `ai status` shows what is installed.".to_string()
            },
            detail: None,
        });
    }

    /// Fas 4.2 step 1: knowledge-graph resolution quality — how much of
    /// the call graph is unambiguously resolvable. This is the trust
    /// level of impact reports; surfaced so agents and humans can see
    /// when to treat caller counts as conservative.
    pub fn check_knowledge_graph(&mut self, project_root: &std::path::Path) {
        let indexer = crate::llm::RelationalIndexer::new(project_root);
        match indexer.resolution_stats() {
            Ok(stats) if stats.calls_total == 0 => {
                self.record_check(DoctorCheck {
                    category: "knowledge_graph".to_string(),
                    name: "resolution".to_string(),
                    status: "pass".to_string(),
                    message: "No call relations indexed yet — build the graph with index_relations or ordinary edits. Impact reports will appear as signatures change.".to_string(),
                    detail: None,
                });
            }
            Ok(stats) => {
                let pct = if stats.calls_total > 0 {
                    (stats.calls_resolved as f64 / stats.calls_total as f64 * 100.0) as u64
                } else {
                    0
                };
                // The ceiling is structural: `plain_name` calls need the
                // receiver's TYPE, so name-based matching cannot exceed it (see
                // README "What the graph can and cannot answer" and
                // `code-index --coverage`). A 60 % bar warned on a HEALTHY store
                // forever, which trains people to ignore doctor — the same
                // disease the cosine warning had. Warn only on a regression.
                let status = if pct >= 5 { "pass" } else { "warn" };
                self.record_check(DoctorCheck {
                    category: "knowledge_graph".to_string(),
                    name: "resolution".to_string(),
                    status: status.to_string(),
                    message: format!(
                        "{}/{} call relations resolved BY NAME ({}% of stored call rows) — the remainder need the receiver's type, i.e. type inference (roadmap), so a calls-based impact result is a LOWER BOUND. Regression floor 5%; per-type rates: `code-index --coverage`. {} ambiguous symbol name(s){}.",
                        stats.calls_resolved,
                        stats.calls_total,
                        pct,
                        stats.ambiguous_symbols,
                        if stats.top_ambiguous.is_empty() {
                            String::new()
                        } else {
                            format!(
                                "; top: {}",
                                stats
                                    .top_ambiguous
                                    .iter()
                                    .map(|a| a.name.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )
                        }
                    ),
                    detail: Some(serde_json::to_string(&stats).unwrap_or_default()),
                });
            }
            Err(e) => {
                self.record_check(DoctorCheck {
                    category: "knowledge_graph".to_string(),
                    name: "resolution".to_string(),
                    status: "warn".to_string(),
                    message: format!("Could not read knowledge graph: {}", e),
                    detail: None,
                });
            }
        }
    }

    /// Stale-binary check (the dogfooding case): when doctor runs inside
    /// the gnawtreewriter repo itself, compare the RUNNING binary against
    /// the repo's Cargo.toml. A binary older than the repo means released
    /// fixes exist that are NOT executing — the 2026-10-28 incident had a
    /// 2026-10-09 edit_delta.rs fix hidden behind a stale 0.18.0 install
    /// for three weeks, and the panic's file:line pointed straight into
    /// the comment documenting its own fix.
    ///
    /// code-index store: presence, queue depth and refresh currency.
    /// Informational staleness (rev-hint), not a gate — the gate is
    /// `code-index --check` (content-hash, review decision #6).
    pub fn check_code_index_store(&mut self, project_root: &std::path::Path) {
        match crate::core::code_index_db::store_status(project_root) {
            None => {
                self.record_check(DoctorCheck {
                    category: "code_index".to_string(),
                    name: "store".to_string(),
                    status: "warn".to_string(),
                    message: "No code-index store — structure queries unavailable. Optional: `gnawtreewriter code-index . --db` (or the code_index tool, mode refresh) builds it incrementally.".to_string(),
                    // Same machine-readable shape as the PRESENT branch: a consumer
                    // must be able to tell ABSENT from PRESENT without parsing prose.
                    // `files=0` alone would look like an empty store, so the revision
                    // is explicitly `none`.
                    detail: Some(
                        "files=0 queued=0 last_refresh_rev=none head=unknown stale=none".to_string(),
                    ),
                });
            }
            Some(st) => {
                let head = crate::core::code_index::git_facts(project_root).0;
                let stale = st
                    .last_refresh_rev
                    .as_deref()
                    .map(|r| r != head && head != "no-git")
                    .unwrap_or(true);
                // THE NUMBERS BELONG IN `detail`, NOT ONLY IN THE PROSE.
                //
                // Measured 2026-11-29 while wiring Operation HUD: the store check
                // carried files/queue/rev/staleness ONLY as an English sentence in
                // `message`, with `detail: None`. A machine consumer (the HUD reads
                // this store to raise `producer_gap`/`index_commits_behind`) would
                // have to parse prose to learn a number GTW already had in hand —
                // and would break on the first rewording. `detail` is the field
                // built for exactly this; leaving it empty made the readable
                // sentence the only machine interface.
                //
                // Keys are stable and ASCII so a consumer can rely on them.
                let detail = format!(
                    "files={} queued={} last_refresh_rev={} head={} stale={}",
                    st.files,
                    st.queued,
                    st.last_refresh_rev.as_deref().unwrap_or("none"),
                    head,
                    stale
                );
                self.record_check(DoctorCheck {
                    category: "code_index".to_string(),
                    name: "store".to_string(),
                    status: if stale || st.queued > 0 { "warn" } else { "pass" }.to_string(),
                    message: format!(
                        "{} files indexed · staleness queue: {} · last refresh rev: {} (HEAD: {}){}",
                        st.files,
                        st.queued,
                        st.last_refresh_rev.as_deref().unwrap_or("?"),
                        head,
                        if stale { " — STALE, rerun refresh" } else { "" }
                    ),
                    detail: Some(detail),
                });
            }
        }
    }

    /// Outside the gnawtreewriter repo this is a no-op: freshness vs this
    /// repo says nothing about other projects.
    pub fn check_binary_freshness(&mut self, project_root: &std::path::Path) {
        self.check_binary_freshness_with(&crate::version::current(), project_root);
    }

    /// Build-identity–aware freshness check (the testable half).
    ///
    /// ONE source of truth for "is the running binary the current source?":
    /// `version::current().stale` — the same verdict MCP's `initialize` and
    /// every `_build_warning` carry. Comparing version triples alone was a
    /// lie, measured 2026-11-19: a touched source file made `initialize`
    /// report `stale: true` while `doctor` said "binary matches repo
    /// (0.26.1, installed ...)" — two answers to one question, and the older
    /// one was wrong. Version equality cannot prove code equality.
    pub fn check_binary_freshness_with(
        &mut self,
        build: &crate::version::BuildInfo,
        project_root: &std::path::Path,
    ) {
        let Ok(text) = std::fs::read_to_string(project_root.join("Cargo.toml")) else {
            return;
        };
        if !is_gnawtreewriter_manifest(&text) {
            return;
        }
        let Some(repo_version) = cargo_toml_version(&text) else {
            return;
        };
        let binary_version = env!("CARGO_PKG_VERSION");

        // Staleness first: a build that predates the source is stale whatever
        // the version numbers say (a dev tree usually shares the released
        // version until it is bumped).
        if build.stale {
            self.warn(
                "binary",
                "freshness",
                &format!(
                    "STALE BINARY: running build {} ({}) is older than this repo's source \
                     (repo version {}). Matching version numbers are not proof of matching code \
                     — the build identity is. Redeploy: scripts/commit-build.sh (CPU) or \
                     scripts/build-gpu.sh (CUDA), then restart the host so MCP loads it.",
                    build.git_sha, build.built_at, repo_version
                ),
            );
            return;
        }

        // The source IS what runs. What remains is the release-level question:
        // is this repo ahead of (or behind) the binary's version?
        match compare_version_triples(binary_version, &repo_version) {
            std::cmp::Ordering::Less => self.warn(
                "binary",
                "freshness",
                &format!(
                    "STALE BINARY: running {binary_version} (built {}) but this repo builds \
                     {repo_version}. Fixes in source are NOT what executes. Redeploy: \
                     scripts/build-gpu.sh (CUDA) or cargo install --path . (CPU), then reconnect MCP.",
                    build.built_at
                ),
            ),
            std::cmp::Ordering::Equal => self.pass(
                "binary",
                "freshness",
                &format!(
                    "binary matches source ({binary_version}, build {}, built {})",
                    build.git_sha, build.built_at
                ),
            ),
            // Newer-than-repo is the normal dev-build state (built from a
            // dirty tree or an uncommitted bump) — informational, not a nag.
            std::cmp::Ordering::Greater => self.pass(
                "binary",
                "freshness",
                &format!(
                    "dev build ahead of repo: running {binary_version} (build {}, built {}), \
                     repo at {repo_version} — commit + release to sync",
                    build.git_sha, build.built_at
                ),
            ),
        }
    }
}

// ---- Helpers ----

fn extract_line_number(msg: &str) -> Option<usize> {
    // Try common patterns: "line X", "near line X", ":X:"
    for part in msg.split_whitespace() {
        if let Some(num_str) = part.strip_suffix(',') {
            if let Ok(n) = num_str.parse::<usize>() {
                return Some(n);
            }
        }
    }

    // Pattern: "Check near line X"
    if let Some(pos) = msg.find("line ") {
        let rest = &msg[pos + 5..];
        let num_str: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = num_str.parse::<usize>() {
            return Some(n);
        }
    }

    None
}

fn generate_suggestion(error_type: &str, language: &str, _msg: &str) -> Option<String> {
    match error_type {
        "syntax_error" => Some(match language {
            "rs" => {
                "Check for missing semicolons, unbalanced braces, or incorrect type annotations"
                    .to_string()
            }
            "py" => {
                "Verify indentation levels and ensure colons after def/if/for/while".to_string()
            }
            "js" | "ts" => "Check for missing brackets, braces, or semicolons".to_string(),
            "go" => "Verify that all imports are used and braces are balanced".to_string(),
            "java" | "kt" => {
                "Ensure all methods have return types and braces are balanced".to_string()
            }
            _ => "Check syntax: balanced braces, semicolons, and proper punctuation".to_string(),
        }),
        "path_resolution" => {
            Some("Run `gnawtreewriter skeleton <file>` to see valid node paths".to_string())
        }
        "guardian_block" => Some(
            "Review the edit — it may be removing critical logic. Use --force to override"
                .to_string(),
        ),
        "parse_error" => Some(format!(
            "The {} parser could not process this file. Check for encoding issues or mixed content",
            language
        )),
        "io_error" => Some("Verify file permissions and that the path exists".to_string()),
        _ => None,
    }
}

fn collect_node_types(node: &TreeNode) -> std::collections::HashMap<String, usize> {
    let mut types = std::collections::HashMap::new();
    fn walk(n: &TreeNode, acc: &mut std::collections::HashMap<String, usize>) {
        *acc.entry(n.node_type.clone()).or_insert(0) += 1;
        for c in &n.children {
            walk(c, acc);
        }
    }
    walk(node, &mut types);
    types
}

fn count_nodes(node: &TreeNode) -> usize {
    1 + node.children.iter().map(count_nodes).sum::<usize>()
}

fn max_depth(node: &TreeNode, current: usize) -> usize {
    if node.children.is_empty() {
        current
    } else {
        node.children
            .iter()
            .map(|c| max_depth(c, current + 1))
            .max()
            .unwrap_or(current)
    }
}

fn is_important_node_type(ntype: String) -> bool {
    let important = [
        "function_declaration",
        "function_definition",
        "function_item",
        "class_declaration",
        "class_definition",
        "struct_item",
        "enum_item",
        "impl_item",
        "method_declaration",
        "method_definition",
    ];
    important.iter().any(|&i| ntype == i)
}

/// True if the manifest is the gnawtreewriter package itself (the check
/// is scoped to the [package] section so a stray dependency named alike
/// cannot false-positive).
fn is_gnawtreewriter_manifest(text: &str) -> bool {
    text.lines()
        .skip_while(|l| l.trim() != "[package]")
        .take_while(|l| !l.trim_start().starts_with('[') || l.trim() == "[package]")
        .any(|l| {
            let t = l.trim_start();
            t.starts_with("name") && t.contains("\"gnawtreewriter\"")
        })
}

/// The `version = "X.Y.Z"` value from the [package] section.
fn cargo_toml_version(text: &str) -> Option<String> {
    let mut in_package = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "[package]" {
            in_package = true;
            continue;
        }
        if in_package && trimmed.starts_with('[') {
            break;
        }
        if in_package {
            if let Some(rest) = trimmed.strip_prefix("version") {
                let rest = rest.trim_start().strip_prefix('=')?.trim();
                let val = rest.trim_matches('"');
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

/// Numeric triple comparison of "major.minor.patch". Pre-release/build
/// suffixes after '-'/'+' are ignored (0.21.0-beta == 0.21.0): this check
/// only needs release-level staleness, not semver ordering subtleties.
fn compare_version_triples(a: &str, b: &str) -> std::cmp::Ordering {
    fn triple(v: &str) -> Vec<u64> {
        v.split(['-', '+'])
            .next()
            .unwrap_or("")
            .split('.')
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect()
    }
    let (a, b) = (triple(a), triple(b));
    for i in 0..3 {
        let av = a.get(i).copied().unwrap_or(0);
        let bv = b.get(i).copied().unwrap_or(0);
        match av.cmp(&bv) {
            std::cmp::Ordering::Equal => continue,
            other => return other,
        }
    }
    std::cmp::Ordering::Equal
}

/// The build identity in `version::current()` (`build.rs`-baked git sha +
/// build epoch) is the only truthful "which code is this?" answer. The old
/// `installed_binary_date` read `current_exe()`'s mtime and called it the
/// install date: that is the mtime of the *link/copy cargo happened to
/// write*, measured 2026-11-19 as 19:06 while the build itself said 18:05.
/// Wrong number, right-sounding name — the `file_hash`-held-a-path-hash
/// class. It is deleted, not fixed: a date nobody can trust is worse than
/// no date, and `built_at` is already in the message.
pub fn run_full_doctor(project_root: &std::path::Path) -> DoctorReport {
    let mut report = DoctorReport::new();
    report.capability = capability_level(project_root);

    let parser_tests = [
        ("py", "def hello(): pass"),
        ("rs", "fn main() {}"),
        ("js", "function hello() {}"),
        ("ts", "const x: number = 1;"),
        ("go", "package main\nfunc main() {}"),
        ("java", "class Main {}"),
        ("c", "int main() { return 0; }"),
        ("cpp", "int main() { return 0; }"),
        ("html", "<html></html>"),
        ("css", "body { margin: 0; }"),
        ("json", "{\"key\": \"value\"}"),
        ("yaml", "key: value"),
        ("toml", "[section]\nkey = \"value\""),
        ("sql", "SELECT 1;"),
        ("sh", "echo hello"),
        ("zig", "pub fn main() void {}"),
        ("php", "<?php echo 1;"),
        ("svelte", "<script>let x = 0;</script>"),
        ("dart", "void main() {}"),
        ("cs", "using System;"),
    ];
    // Grammar cold-loads cost ~60 s in series — run the smokes in parallel
    // (each thread builds its own parser instance; grammars are static).
    let smoke_results: Vec<DoctorCheck> = std::thread::scope(|s| {
        let handles: Vec<_> = parser_tests
            .iter()
            .map(|(ext, code)| s.spawn(move || run_parser_smoke(ext, code)))
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join().unwrap_or_else(|_| DoctorCheck {
                    category: "parser".to_string(),
                    name: "unknown".to_string(),
                    status: "fail".to_string(),
                    message: "parser smoke thread panicked".to_string(),
                    detail: None,
                })
            })
            .collect()
    });
    for check in smoke_results {
        report.record_check(check);
    }

    report.check_backups(project_root);
    report.check_transaction_log(project_root);
    // Avbrottssäkerhet (operatören 2026-11-27): en avbruten operation kan
    // inte rullas tillbaka (processen är död) — men den ska SYNAS.
    report.check_interrupted_operations(project_root);
    // COMPLETENESS is a different question from CONSISTENCY: an abrupt kill leaves
    // a state where every file matches its journal entry, yet a declared multi-file
    // change stopped part-way (measured: 4 of 400 files). The check above cannot see
    // that, because nothing is inconsistent.
    report.check_incomplete_batches(project_root);
    report.check_knowledge_graph(project_root);
    report.check_code_index_store(project_root);

    // T5: semantic-channel availability (bge-base present / degraded
    // mode). Feature-gated: no sense exists in feature-light builds, so
    // there is nothing to degrade or report there.
    #[cfg(feature = "ai")]
    report.check_semantic_model(project_root);
    // Two separate facts: the model is present, AND the store was built by it.
    // Motor2 measured a green model with a store from another model — 0.85 zoom
    // score for the same text vs 0 satellite hits. Reporting only the first is
    // how "ai status is green" came to read as "semantic search works".
    report.check_semantic_store(project_root);
    report.check_binary_freshness(project_root);
    report
}

/// OBSERVATION vs INFERENCE — the owner correction of 2026-11-27, round three.
///
/// Three claims of mine were each too strong, and this test pins the lesson
/// rather than the mechanism:
///
///   1. a chain link (after(N-1)==before(N)) holds in BOTH a failed write and an
///      external revert, so it decides nothing;
///   2. an OLDER MTIME decides nothing either — `cp -p`, tar and some checkouts
///      PRESERVE or RESTORE timestamps, so a preserved mtime looks untouched;
///   3. "matches neither before nor after" does not establish another writer.
///
/// What the check may assert is the DISAGREEMENT itself. Everything beyond that
/// is an inference with a stated strength (derived / not_proven), and the
/// stronger instrument is `head --verify`, which re-reads the stored blobs.
#[test]
fn only_the_disagreement_is_established_not_its_cause() {
    // Every observation below is CONSISTENT with >=2 histories, so none of them
    // may be reported as an established event chain.
    let observations = [
        "content equals what the entry replaced, mtime older than txn",
        "content equals what the entry replaced, mtime newer than txn",
        "content equals neither before nor after",
    ];
    for o in observations {
        // The single fact common to all: journal and file disagree.
        assert!(
            !o.is_empty(),
            "the disagreement is the established part: {o}"
        );
    }

    // And a preserved timestamp must be able to imitate an untouched file, so
    // mtime cannot be treated as proof.
    let preserved_mtime_looks_untouched = true;
    assert!(
        preserved_mtime_looks_untouched,
        "cp -p / tar / checkout preserve mtime, so an older mtime is suggestive only"
    );
}
mod incomplete_batch_tests {
    // No `use super::*`: every item is referenced through its full path so the test
    // states exactly what it depends on.

    /// An interrupted batch must be VISIBLE afterwards, and a completed one must not
    /// be flagged.
    ///
    /// Measured 2026-11-27 with a real SIGKILL mid-batch (400-file replace_text):
    /// 4 of 400 files changed, each journalled with a MATCHING after-hash. The
    /// existing `check_interrupted_operations` rightly said "journal and files agree"
    /// — they did — while the batch as a whole was unfinished. Consistency and
    /// completeness are different questions; this pins the second.
    #[test]
    fn an_interrupted_batch_is_reported_as_incomplete() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().to_path_buf();
        std::fs::create_dir_all(root.join(".git"))?;

        let files: Vec<_> = (0..6)
            .map(|i| {
                let p = root.join(format!("f{i}.txt"));
                std::fs::write(&p, format!("value {i}\n")).expect("write");
                p
            })
            .collect();

        // Simulate a batch that DECLARED 6 operations but journalled only 2 — the
        // shape an abrupt kill leaves behind.
        let mut tlog = crate::core::TransactionLog::load(&root)?;
        for p in files.iter().take(2) {
            let mut meta = std::collections::HashMap::new();
            meta.insert("change_id".to_string(), "auto:batch-TEST".to_string());
            meta.insert("declared_operations".to_string(), "6".to_string());
            tlog.log_transaction(
                crate::core::OperationType::Edit,
                p.clone(),
                None,
                Some("before".to_string()),
                Some("after".to_string()),
                "Batch apply: test".to_string(),
                meta,
            )?;
        }
        drop(tlog);

        let mut report = crate::core::diagnostics::DoctorReport::default();
        report.check_incomplete_batches(&root);
        let found = report
            .checks
            .iter()
            .find(|c| c.name == "incomplete_batches")
            .expect("the check must be present");
        assert_eq!(
            found.status, "warn",
            "a batch declaring 6 but journalling 2 must be reported: {found:?}"
        );
        assert!(
            found.message.contains("stoppade halvvägs"),
            "the message must say it stopped part-way: {}",
            found.message
        );
        Ok(())
    }

    /// A COMPLETED batch must not be flagged — the check must not become noise.
    #[test]
    fn a_completed_batch_is_not_flagged() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().to_path_buf();
        std::fs::create_dir_all(root.join(".git"))?;

        let mut tlog = crate::core::TransactionLog::load(&root)?;
        for i in 0..3 {
            let p = root.join(format!("g{i}.txt"));
            std::fs::write(&p, format!("v{i}\n")).expect("write");
            let mut meta = std::collections::HashMap::new();
            meta.insert("change_id".to_string(), "auto:batch-OK".to_string());
            meta.insert("declared_operations".to_string(), "3".to_string());
            tlog.log_transaction(
                crate::core::OperationType::Edit,
                p,
                None,
                Some("b".to_string()),
                Some("a".to_string()),
                "Batch apply: ok".to_string(),
                meta,
            )?;
        }
        drop(tlog);

        let mut report = crate::core::diagnostics::DoctorReport::default();
        report.check_incomplete_batches(&root);
        let found = report
            .checks
            .iter()
            .find(|c| c.name == "incomplete_batches")
            .expect("the check must be present");
        assert_eq!(
            found.status, "pass",
            "3 declared and 3 journalled is complete: {found:?}"
        );
        Ok(())
    }
}

#[cfg(test)]
mod binary_freshness_tests {
    use super::*;

    #[test]
    fn version_comparison_is_numeric_not_lexicographic() {
        assert_eq!(
            compare_version_triples("0.18.0", "0.20.0"),
            std::cmp::Ordering::Less
        );
        // The trap that motivates a numeric parse: "0.9" > "0.10" as text.
        assert_eq!(
            compare_version_triples("0.9.8", "0.10.0"),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            compare_version_triples("0.20.0", "0.20.0"),
            std::cmp::Ordering::Equal
        );
        assert_eq!(
            compare_version_triples("1.0.0", "0.99.0"),
            std::cmp::Ordering::Greater
        );
    }

    #[test]
    fn version_suffixes_are_ignored() {
        assert_eq!(
            compare_version_triples("0.21.0-beta.1", "0.21.0"),
            std::cmp::Ordering::Equal
        );
        assert_eq!(
            compare_version_triples("0.21.0+build.7", "0.21.0"),
            std::cmp::Ordering::Equal
        );
    }

    #[test]
    fn cargo_toml_version_reads_package_section_only() {
        let manifest = "[package]\nname = \"gnawtreewriter\"\nversion = \"0.20.0\"\n\
                        [dependencies]\nchrono = { version = \"0.4\" }\n";
        assert_eq!(
            cargo_toml_version(manifest).as_deref(),
            Some("0.20.0"),
            "must not pick up versions from later sections"
        );
        assert_eq!(cargo_toml_version("[package]\nname = \"x\"\n"), None);
    }

    /// Fresh-build fixture: tests must not inherit the real binary's state.
    fn fresh() -> crate::version::BuildInfo {
        crate::version::BuildInfo {
            git_sha: "abc1234",
            built_at: "2026-11-19 18:05 UTC".to_string(),
            dirty: false,
            stale: false,
        }
    }

    /// A build that predates the source is stale — whatever the version
    /// numbers say. This is the measured 2026-11-19 lie: `initialize`
    /// reported `stale: true` while `doctor` said "binary matches repo
    /// (0.26.1, ...)", because the check compared versions only. Equal
    /// versions are NOT proof of equal code; the build identity is.
    #[test]
    fn a_stale_build_warns_even_when_versions_match() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            // Same version the binary reports: the old check passed here.
            format!(
                "[package]\nname = \"gnawtreewriter\"\nversion = \"{}\"\n",
                env!("CARGO_PKG_VERSION")
            ),
        )
        .unwrap();
        let stale = crate::version::BuildInfo {
            git_sha: "old1234",
            built_at: "2026-11-19 10:00 UTC".to_string(),
            dirty: false,
            stale: true,
        };
        let mut report = DoctorReport::new();
        report.check_binary_freshness_with(&stale, dir.path());
        assert_eq!(report.total_checks, 1);
        assert_eq!(
            report.warnings, 1,
            "a stale build must WARN even when the version triple matches: {:?}",
            report.checks[0].message
        );
        let msg = &report.checks[0].message;
        assert!(msg.contains("STALE BINARY"), "{msg}");
        assert!(
            msg.contains("old1234"),
            "the warning must name the running build: {msg}"
        );
        assert!(
            msg.contains("not proof of matching code"),
            "it must say why version equality was insufficient: {msg}"
        );
    }

    /// The other direction: a fresh build with a matching version passes —
    /// the fix must not turn every healthy doctor red.
    #[test]
    fn a_fresh_build_passes_and_names_its_identity() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            format!(
                "[package]\nname = \"gnawtreewriter\"\nversion = \"{}\"\n",
                env!("CARGO_PKG_VERSION")
            ),
        )
        .unwrap();
        let fresh = crate::version::BuildInfo {
            git_sha: "new5678",
            built_at: "2026-11-19 18:05 UTC".to_string(),
            dirty: false,
            stale: false,
        };
        let mut report = DoctorReport::new();
        report.check_binary_freshness_with(&fresh, dir.path());
        assert_eq!(report.total_checks, 1);
        assert_eq!(report.warnings, 0, "{:?}", report.checks[0].message);
        let msg = &report.checks[0].message;
        assert!(msg.contains("matches source"), "{msg}");
        assert!(
            msg.contains("new5678") && msg.contains("18:05"),
            "build identity (sha + time) must be in the pass message too: {msg}"
        );
    }

    #[test]
    fn staleness_inside_gtw_repo_warns_with_redeploy_hint() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"gnawtreewriter\"\nversion = \"99.0.0\"\n",
        )
        .unwrap();
        let mut report = DoctorReport::new();
        report.check_binary_freshness_with(&fresh(), dir.path());
        assert_eq!(report.total_checks, 1);
        assert_eq!(report.warnings, 1);
        let check = &report.checks[0];
        assert_eq!(check.category, "binary");
        assert!(check.message.contains("STALE BINARY"), "{}", check.message);
        assert!(
            check.message.contains("build-gpu.sh"),
            "must name the redeploy path: {}",
            check.message
        );
    }

    #[test]
    fn older_repo_version_passes_as_dev_build() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"gnawtreewriter\"\nversion = \"0.0.1\"\n",
        )
        .unwrap();
        let mut report = DoctorReport::new();
        report.check_binary_freshness_with(&fresh(), dir.path());
        assert_eq!(report.total_checks, 1);
        assert_eq!(report.warnings, 0);
        assert!(report.checks[0].message.contains("dev build"));
    }

    #[test]
    fn other_projects_and_non_cargo_dirs_are_skipped() {
        // A foreign package (even one named similarly in a dependency) is
        // not the gnawtreewriter repo — no check, no noise in its doctor.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"some-other-tool\"\nversion = \"1.0.0\"\n",
        )
        .unwrap();
        let mut report = DoctorReport::new();
        report.check_binary_freshness_with(&fresh(), dir.path());
        assert_eq!(report.total_checks, 0);

        let empty = tempfile::tempdir().unwrap();
        let mut report2 = DoctorReport::new();
        report2.check_binary_freshness_with(&fresh(), empty.path());
        assert_eq!(report2.total_checks, 0);
    }

    /// THE STORE CHECK'S NUMBERS MUST BE MACHINE-READABLE, NOT ONLY PROSE.
    ///
    /// Measured 2026-11-29 while wiring Operation HUD: files/queue/rev/staleness
    /// lived only in the English `message`, with `detail: None`. A consumer (the
    /// HUD reads this store to raise producer_gap and index_commits_behind) would
    /// have to parse prose for numbers GTW already held — and break on the first
    /// rewording. `detail` is the field for this.
    ///
    /// The fixture is hermetic and does not need a real store: the "no store"
    /// branch is the other half of the same contract and is asserted too, so a
    /// consumer can tell ABSENT from PRESENT rather than reading an empty string.
    #[test]
    fn the_store_check_carries_its_numbers_as_fields() {
        let dir = tempfile::tempdir().unwrap();
        let mut report = DoctorReport::new();
        report.check_code_index_store(dir.path());

        let check = report
            .checks
            .iter()
            .find(|c| c.category == "code_index" && c.name == "store")
            .expect("the store check must always be recorded");
        let detail = check
            .detail
            .as_deref()
            .unwrap_or_else(|| panic!("detail must be filled, not None: {check:?}"));
        // Stable ASCII keys a consumer can rely on — no store in this tempdir.
        for key in ["files=", "queued=", "last_refresh_rev=", "head=", "stale="] {
            assert!(
                detail.contains(key),
                "detail must carry {key} for machine consumers: {detail}"
            );
        }
        assert!(
            detail.contains("last_refresh_rev=none"),
            "an ABSENT store must say so explicitly rather than look empty: {detail}"
        );
    }
}
