use crate::core::transaction_log::{OperationType, Transaction, TransactionLog};
use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::HashMap;

use std::fs;
use std::path::{Path, PathBuf};

/// Undo/Redo manager for transaction history
pub struct UndoRedoManager {
    transaction_log: TransactionLog,
    undo_stack: Vec<String>, // Transaction IDs
    redo_stack: Vec<String>, // Transaction IDs
    backup_dir: PathBuf,
    project_root: PathBuf,
}

impl UndoRedoManager {
    /// Create a new undo/redo manager
    pub fn new<P: AsRef<Path>>(project_root: P) -> Result<Self> {
        let project_root = project_root.as_ref().to_path_buf();
        let backup_dir = project_root.join(".gnawtreewriter_backups");

        // Ensure backup directory exists
        if !backup_dir.exists() {
            fs::create_dir_all(&backup_dir).context("Failed to create backup directory")?;
        }

        let transaction_log = TransactionLog::load(project_root.clone())?;

        // Populate the undo stack from the journal FOLD, not from a flat list.
        //
        // This is the fix for the process-boundary bug found 2026-11-12: two
        // separate `undo` invocations used to revert the SAME transaction,
        // because every start rebuilt the stack from all content operations and
        // nothing recorded that one had already been reverted. The fold honours
        // `Undo`/`Redo` events (append-only, nothing rewritten), so a fresh
        // process sees the same applied set as the one that made the change.
        let history = transaction_log.get_full_history()?;
        let (mut undo_stack, unreadable) = TransactionLog::applied_transactions(&history);
        if !unreadable.is_empty() {
            // Declared, never silently repaired: an unreadable reaction means
            // the stack may be wrong, and saying so is cheaper than guessing.
            eprintln!(
                "⚠️  {} undo/redo event(s) could not be interpreted (missing reverted_txn/restored_txn): {}",
                unreadable.len(),
                unreadable.join(", ")
            );
        }
        // The stack is walked backwards, so the newest applied transaction must
        // be last.
        undo_stack.retain(|id| {
            history
                .iter()
                .any(|t| &t.id == id && t.operation.is_content_operation())
        });

        Ok(Self {
            transaction_log,
            undo_stack,
            redo_stack: TransactionLog::redo_candidates(&history),
            backup_dir,
            project_root,
        })
    }

    /// Record a new operation (clears redo stack)
    pub fn record_operation(&mut self, transaction_id: String) {
        self.undo_stack.push(transaction_id);
        self.redo_stack.clear(); // Clear redo stack when new operation is performed
    }

    /// Undo the last N operations
    /// Transaction ids `undo(steps)` WOULD revert, newest first —
    /// Undo the last N operations, treating one `change_id` group as ONE step.
    ///
    /// Redo the last N operations, treating one `change_id` group as ONE step.
    ///
    /// The mirror of `undo_grouped`: after a batch undo pushed its per-file
    /// transactions onto the redo stack, a plain `redo --steps 1` would restore
    /// only one file. A batch is one logical change, so redo must be symmetric
    /// with undo or the pair is not usable.
    pub fn redo_grouped(&mut self, steps: usize) -> Result<Vec<UndoRedoResult>> {
        let mut results = Vec::new();
        let mut groups_done = 0usize;

        while groups_done < steps {
            let Some(top) = self.redo_stack.last().cloned() else {
                break;
            };
            let group = match self.transaction_log.find_transaction(&top)? {
                Some(tx) => tx
                    .metadata
                    .get("change_id")
                    .filter(|id| id.starts_with("auto:batch-"))
                    .cloned(),
                None => None,
            };
            let Some(group) = group else {
                match self.redo(1)? {
                    mut r if !r.is_empty() => {
                        results.append(&mut r);
                        groups_done += 1;
                    }
                    _ => break,
                }
                continue;
            };

            let mut group_results = Vec::new();
            for _ in 0..10_000 {
                let Some(next) = self.redo_stack.last().cloned() else {
                    break;
                };
                let belongs = self
                    .transaction_log
                    .find_transaction(&next)?
                    .map(|tx| {
                        tx.metadata.get("change_id").map(|s| s.as_str()) == Some(group.as_str())
                    })
                    .unwrap_or(false);
                if !belongs {
                    break;
                }
                self.redo_stack.pop();
                let result = self.redo_single_transaction(&next)?;
                if result.success {
                    self.record_reaction(OperationType::Redo, "restored_txn", &next, &result)?;
                }
                self.undo_stack.push(next);
                group_results.push(result);
            }
            if group_results.is_empty() {
                break;
            }
            results.append(&mut group_results);
            groups_done += 1;
        }
        Ok(results)
    }
    /// WHY (owner directive 2026-11-27: batch must support "undo/redo och
    /// återställning vid delvis misslyckad operation"): a batch logs ONE
    /// transaction PER FILE, each carrying the same `auto:` change_id. A plain
    /// `undo --steps 1` therefore reverted only the LAST file of a 3-file batch
    /// — measured live: `a.rs` and `b.rs` kept their edits while `c.rs` was
    /// restored. A batch is one logical change, so its undo must be one step.
    ///
    /// The grouping key is the `change_id` already recorded for provenance; this
    /// adds no new bookkeeping, it makes `undo` respect what the batch already
    /// declared about itself.
    pub fn undo_grouped(&mut self, steps: usize) -> Result<Vec<UndoRedoResult>> {
        let mut results = Vec::new();
        let mut groups_done = 0usize;

        while groups_done < steps {
            let Some(top) = self.undo_stack.last().cloned() else {
                break;
            };
            // Which change_id does the top transaction belong to? Only a
            // GENERATED batch id groups; a caller's own change_id across many
            // separate commands must not be collapsed into one undo.
            let group = match self.transaction_log.find_transaction(&top)? {
                Some(tx) => tx
                    .metadata
                    .get("change_id")
                    .filter(|id| id.starts_with("auto:batch-"))
                    .cloned(),
                None => None,
            };
            let Some(group) = group else {
                // Not a batch: undo exactly one transaction, as before.
                match self.undo(1)? {
                    mut r if !r.is_empty() => {
                        results.append(&mut r);
                        groups_done += 1;
                    }
                    _ => break,
                }
                continue;
            };

            // Collect every transaction in this batch group, newest first, and
            // revert them together. Bounded so a runaway group cannot loop.
            let mut group_results = Vec::new();
            for _ in 0..10_000 {
                let Some(next) = self.undo_stack.last().cloned() else {
                    break;
                };
                let belongs = self
                    .transaction_log
                    .find_transaction(&next)?
                    .map(|tx| {
                        tx.metadata.get("change_id").map(|s| s.as_str()) == Some(group.as_str())
                    })
                    .unwrap_or(false);
                if !belongs {
                    break;
                }
                self.undo_stack.pop();
                let result = self.undo_single_transaction(&next)?;
                if result.success {
                    self.record_reaction(OperationType::Undo, "reverted_txn", &next, &result)?;
                }
                self.redo_stack.push(next);
                group_results.push(result);
            }
            if group_results.is_empty() {
                break;
            }
            results.append(&mut group_results);
            groups_done += 1;
        }
        Ok(results)
    }
    /// read-only (Motor2/Phase 10: preview before mutating).
    pub fn peek_undo(&self, steps: usize) -> Vec<String> {
        self.undo_stack.iter().rev().take(steps).cloned().collect()
    }

    pub fn undo(&mut self, steps: usize) -> Result<Vec<UndoRedoResult>> {
        let mut results = Vec::new();
        let steps_to_undo = std::cmp::min(steps, self.undo_stack.len());

        for _ in 0..steps_to_undo {
            if let Some(transaction_id) = self.undo_stack.pop() {
                // A FILE CREATION is filesystem scope, not content scope. A
                // plain `undo` must never delete a file as a side effect of
                // reverting content (owner's distinction, 2026-11-11).
                if let Some(tx) = self.transaction_log.find_transaction(&transaction_id)? {
                    if tx.operation == OperationType::CreateFile {
                        self.undo_stack.push(transaction_id.clone());
                        results.push(UndoRedoResult {
                            transaction_id,
                            operation: OperationType::CreateFile,
                            file_path: tx.file_path,
                            success: false,
                            message: "this transaction CREATED a file — use `undo --files` to remove it; the content scope does not delete files".to_string(),
                        });
                        break;
                    }
                }
                let result = self.undo_single_transaction(&transaction_id)?;
                if result.success {
                    self.record_reaction(
                        OperationType::Undo,
                        "reverted_txn",
                        &transaction_id,
                        &result,
                    )?;
                }
                self.redo_stack.push(transaction_id);
                results.push(result);
            }
        }

        Ok(results)
    }

    /// Redo the last N operations
    pub fn redo(&mut self, steps: usize) -> Result<Vec<UndoRedoResult>> {
        let mut results = Vec::new();
        let steps_to_redo = std::cmp::min(steps, self.redo_stack.len());

        for _ in 0..steps_to_redo {
            if let Some(transaction_id) = self.redo_stack.pop() {
                let result = self.redo_single_transaction(&transaction_id)?;
                if result.success {
                    self.record_reaction(
                        OperationType::Redo,
                        "restored_txn",
                        &transaction_id,
                        &result,
                    )?;
                }
                self.undo_stack.push(transaction_id);
                results.push(result);
            }
        }

        Ok(results)
    }

    /// Append a REACTION to the journal — `Undo` names what it reverted,
    /// `Redo` what it re-applied.
    ///
    /// Nothing is rewritten: the applied set is derived by folding
    /// (`TransactionLog::applied_transactions`), so this single append is what
    /// makes the state survive a process boundary. The stored hashes point in
    /// the direction the file actually moved, so a reader can verify a head
    /// claim instead of re-deriving it.
    fn record_reaction(
        &mut self,
        kind: OperationType,
        key: &str,
        target: &str,
        result: &UndoRedoResult,
    ) -> Result<()> {
        let tx = self.transaction_log.find_transaction(target)?;
        let (file_path, before_hash, after_hash) = match tx {
            Some(t) if kind == OperationType::Undo => (t.file_path, t.after_hash, t.before_hash),
            Some(t) => (t.file_path, t.before_hash, t.after_hash),
            None => (result.file_path.clone(), None, None),
        };
        let mut metadata = HashMap::new();
        metadata.insert(key.to_string(), target.to_string());
        let verb = if kind == OperationType::Undo {
            "Undo"
        } else {
            "Redo"
        };
        self.transaction_log.log_transaction(
            kind,
            file_path,
            None,
            before_hash,
            after_hash,
            format!("{verb}: {target} — {}", result.message),
            metadata,
        )?;
        Ok(())
    }

    /// Get the current undo/redo state
    pub fn get_state(&self) -> UndoRedoState {
        UndoRedoState {
            undo_available: self.undo_stack.len(),
            redo_available: self.redo_stack.len(),
            last_undo: self.undo_stack.last().cloned(),
            last_redo: self.redo_stack.last().cloned(),
        }
    }

    /// Get history of operations that can be undone
    pub fn get_undo_history(&self, limit: Option<usize>) -> Result<Vec<Transaction>> {
        let limit = limit.unwrap_or(self.undo_stack.len());
        let mut history = Vec::new();

        for transaction_id in self.undo_stack.iter().rev().take(limit) {
            if let Some(transaction) = self.transaction_log.find_transaction(transaction_id)? {
                history.push(transaction);
            }
        }

        Ok(history)
    }

    /// Get history of operations that can be redone
    pub fn get_redo_history(&self, limit: Option<usize>) -> Result<Vec<Transaction>> {
        let limit = limit.unwrap_or(self.redo_stack.len());
        let mut history = Vec::new();

        for transaction_id in self.redo_stack.iter().rev().take(limit) {
            if let Some(transaction) = self.transaction_log.find_transaction(transaction_id)? {
                history.push(transaction);
            }
        }

        Ok(history)
    }

    /// Undo a single transaction
    fn undo_single_transaction(&self, transaction_id: &str) -> Result<UndoRedoResult> {
        let transaction = self
            .transaction_log
            .find_transaction(transaction_id)?
            .ok_or_else(|| anyhow!("Transaction not found: {}", transaction_id))?;

        match transaction.operation {
            OperationType::Edit => self.undo_edit(&transaction),
            OperationType::Insert => self.undo_insert(&transaction),
            OperationType::Delete => self.undo_delete(&transaction),
            OperationType::AddProperty => self.undo_add_property(&transaction),
            OperationType::AddComponent => self.undo_add_component(&transaction),
            OperationType::Move => self.undo_move(&transaction),
            OperationType::Restore => self.undo_restore(&transaction),
            OperationType::CreateFile => self.undo_create_file(&transaction),
            // Reactions never enter the stack (the fold filters them out), so
            // these arms are defensive: a hand-edited log must not panic, and
            // "no action" is the honest answer — the reaction already happened.
            OperationType::SessionStart
            | OperationType::SessionEnd
            | OperationType::Undo
            | OperationType::Redo => Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: "Session marker - no action needed".to_string(),
            }),
        }
    }

    /// Redo a single transaction
    fn redo_single_transaction(&self, transaction_id: &str) -> Result<UndoRedoResult> {
        let transaction = self
            .transaction_log
            .find_transaction(transaction_id)?
            .ok_or_else(|| anyhow!("Transaction not found: {}", transaction_id))?;

        match transaction.operation {
            OperationType::Edit => self.redo_edit(&transaction),
            OperationType::Insert => self.redo_insert(&transaction),
            OperationType::Delete => self.redo_delete(&transaction),
            OperationType::AddProperty => self.redo_add_property(&transaction),
            OperationType::AddComponent => self.redo_add_component(&transaction),
            OperationType::Move => self.redo_move(&transaction),
            OperationType::CreateFile => Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: false,
                message: "redo of a file creation is not supported: the log stores a content hash, not the content — re-create it with `scaffold`".to_string(),
            }),
            OperationType::Restore => self.redo_restore(&transaction),
            OperationType::SessionStart
            | OperationType::SessionEnd
            | OperationType::Undo
            | OperationType::Redo => Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: "Session marker - no action needed".to_string(),
            }),
        }
    }

    /// Undo an edit operation
    fn undo_edit(&self, transaction: &Transaction) -> Result<UndoRedoResult> {
        let backup_path =
            self.find_backup_by_hash(&transaction.before_hash, Some(&transaction.file_path))?;

        if let Some(backup_path) = backup_path {
            self.restore_from_backup(&transaction.file_path, &backup_path)?;

            Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!("Reverted edit: {}", transaction.description),
            })
        } else {
            Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: false,
                message: "Backup not found for undo operation".to_string(),
            })
        }
    }

    /// Redo an edit operation
    fn redo_edit(&self, transaction: &Transaction) -> Result<UndoRedoResult> {
        let backup_path =
            self.find_backup_by_hash(&transaction.after_hash, Some(&transaction.file_path))?;

        if let Some(backup_path) = backup_path {
            self.restore_from_backup(&transaction.file_path, &backup_path)?;

            Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!("Re-applied edit: {}", transaction.description),
            })
        } else {
            Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: false,
                message: "Backup not found for redo operation".to_string(),
            })
        }
    }

    /// Placeholder implementations for other operation types
    /// These would need to be implemented based on the specific backup format
    /// and restoration logic for each operation type
    /// Undo the CREATION of a file: FILESYSTEM scope, not content scope.
    ///
    /// Deliberately separate from `undo_insert` (owner's distinction,
    /// 2026-11-11): reverting content inside a file and deleting a file are
    /// different operations with different risk, and a plain `undo` must not be
    /// able to delete files as a side effect of reverting content.
    ///
    /// Removes the file ONLY when it still contains exactly what was written;
    /// otherwise it refuses and says why. Never guesses.
    fn undo_create_file(&self, transaction: &Transaction) -> Result<UndoRedoResult> {
        let refuse = |msg: &str| UndoRedoResult {
            transaction_id: transaction.id.clone(),
            operation: transaction.operation.clone(),
            file_path: transaction.file_path.clone(),
            success: false,
            message: msg.to_string(),
        };

        if !transaction.file_path.exists() {
            return Ok(refuse(
                "CreateFile undo: the file is already gone — nothing to remove",
            ));
        }
        let Some(after) = transaction.after_hash.as_ref() else {
            return Ok(refuse(
                "CreateFile undo refused: the transaction carries no content hash, so GTW cannot prove the file is still the one it created",
            ));
        };
        let Ok(current) = transaction
            .content_hash_matching(&fs::read_to_string(&transaction.file_path).unwrap_or_default())
        else {
            return Ok(refuse(
                "CreateFile undo refused: the transaction names an unknown hash_scheme marker",
            ));
        };
        if &current != after {
            return Ok(refuse(
                "CreateFile undo refused: the file has changed since it was created — GTW does not delete work it did not write",
            ));
        }
        match fs::remove_file(&transaction.file_path) {
            Ok(()) => Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!(
                    "CreateFile undo: removed {} (created by this transaction, unmodified)",
                    transaction.file_path.display()
                ),
            }),
            Err(e) => Ok(refuse(&format!("CreateFile undo failed: {e}"))),
        }
    }

    /// Undo the newest FILE-CREATION — the explicit file scope (`undo --files`).
    ///
    /// Returns `None` when no creation is on the stack, so the caller can say
    /// "nothing to undo here" instead of silently doing nothing.
    pub fn undo_file_creation(&mut self) -> Result<Option<UndoRedoResult>> {
        let mut chosen: Option<(usize, String)> = None;
        for (idx, id) in self.undo_stack.iter().enumerate().rev() {
            if let Some(tx) = self.transaction_log.find_transaction(id)? {
                // Skip creations whose file is already gone: the undo intent is
                // already satisfied, and the stack is rebuilt from the log on
                // every process start — without this skip a removed file would
                // block every older creation forever (found 2026-11-11).
                if tx.operation == OperationType::CreateFile && tx.file_path.exists() {
                    chosen = Some((idx, id.clone()));
                    break;
                }
            }
        }
        let Some((idx, id)) = chosen else {
            return Ok(None);
        };
        self.undo_stack.remove(idx);
        let result = self.undo_single_transaction(&id)?;
        if result.success {
            self.redo_stack.push(id);
        } else {
            // A refusal must not consume the entry: nothing was undone, so the
            // transaction stays on the undo stack and `redo` must not be offered
            // for it. (Found by test case 6, 2026-11-11.)
            let back = idx.min(self.undo_stack.len());
            self.undo_stack.insert(back, id);
        }
        Ok(Some(result))
    }

    fn undo_insert(&self, transaction: &Transaction) -> Result<UndoRedoResult> {
        // Try to restore using before_hash first
        if let Some(backup_path) =
            self.find_backup_by_hash(&transaction.before_hash, Some(&transaction.file_path))?
        {
            self.restore_from_backup(&transaction.file_path, &backup_path)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!("Reverted insert: {}", transaction.description),
            });
        }

        // Fallback: find the last transaction before this one and restore to that state
        if let Some(prev_tx) = self
            .transaction_log
            .get_last_transaction_before(&transaction.file_path, transaction.timestamp)?
        {
            let engine = crate::core::RestorationEngine::new(&self.project_root)?;
            if let Ok(_path) = engine.restore_file_to_transaction(&prev_tx.id) {
                return Ok(UndoRedoResult {
                    transaction_id: transaction.id.clone(),
                    operation: transaction.operation.clone(),
                    file_path: transaction.file_path.clone(),
                    success: true,
                    message: format!(
                        "Undo Insert: restored to previous transaction {}",
                        prev_tx.id
                    ),
                });
            }
        }

        Ok(UndoRedoResult {
            transaction_id: transaction.id.clone(),
            operation: transaction.operation.clone(),
            file_path: transaction.file_path.clone(),
            success: false,
            message: "Insert undo failed: no suitable backup or previous state found".to_string(),
        })
    }

    fn redo_insert(&self, transaction: &Transaction) -> Result<UndoRedoResult> {
        // Try to restore using after_hash
        if let Some(backup_path) =
            self.find_backup_by_hash(&transaction.after_hash, Some(&transaction.file_path))?
        {
            self.restore_from_backup(&transaction.file_path, &backup_path)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!("Re-applied insert: {}", transaction.description),
            });
        }

        // Fallback: find the next transaction that represents the after state
        if let Some(next_tx) =
            self.find_next_transaction_for_file(&transaction.file_path, &transaction.timestamp)?
        {
            let engine = crate::core::RestorationEngine::new(&self.project_root)?;
            engine.restore_file_to_transaction(&next_tx.id)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!(
                    "Re-applied insert by restoring to transaction {}",
                    next_tx.id
                ),
            });
        }

        Ok(UndoRedoResult {
            transaction_id: transaction.id.clone(),
            operation: transaction.operation.clone(),
            file_path: transaction.file_path.clone(),
            success: false,
            message: "Backup not found for redo operation".to_string(),
        })
    }

    fn undo_delete(&self, transaction: &Transaction) -> Result<UndoRedoResult> {
        // Try to restore using before_hash
        if let Some(backup_path) =
            self.find_backup_by_hash(&transaction.before_hash, Some(&transaction.file_path))?
        {
            self.restore_from_backup(&transaction.file_path, &backup_path)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!("Reverted delete: {}", transaction.description),
            });
        }

        // Fallback: restore to last transaction before this one
        if let Some(prev_tx) = self
            .transaction_log
            .get_last_transaction_before(&transaction.file_path, transaction.timestamp)?
        {
            let engine = crate::core::RestorationEngine::new(&self.project_root)?;
            engine.restore_file_to_transaction(&prev_tx.id)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!("Reverted delete by restoring to transaction {}", prev_tx.id),
            });
        }

        Ok(UndoRedoResult {
            transaction_id: transaction.id.clone(),
            operation: transaction.operation.clone(),
            file_path: transaction.file_path.clone(),
            success: false,
            message: "Backup not found for undo operation".to_string(),
        })
    }

    fn redo_delete(&self, transaction: &Transaction) -> Result<UndoRedoResult> {
        // Try to restore using after_hash
        if let Some(backup_path) =
            self.find_backup_by_hash(&transaction.after_hash, Some(&transaction.file_path))?
        {
            self.restore_from_backup(&transaction.file_path, &backup_path)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!("Re-applied delete: {}", transaction.description),
            });
        }

        // Fallback: find next transaction representing after state
        if let Some(next_tx) =
            self.find_next_transaction_for_file(&transaction.file_path, &transaction.timestamp)?
        {
            let engine = crate::core::RestorationEngine::new(&self.project_root)?;
            engine.restore_file_to_transaction(&next_tx.id)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!(
                    "Re-applied delete by restoring to transaction {}",
                    next_tx.id
                ),
            });
        }

        Ok(UndoRedoResult {
            transaction_id: transaction.id.clone(),
            operation: transaction.operation.clone(),
            file_path: transaction.file_path.clone(),
            success: false,
            message: "Backup not found for redo operation".to_string(),
        })
    }

    fn undo_add_property(&self, transaction: &Transaction) -> Result<UndoRedoResult> {
        // Try to restore using before_hash
        if let Some(backup_path) =
            self.find_backup_by_hash(&transaction.before_hash, Some(&transaction.file_path))?
        {
            self.restore_from_backup(&transaction.file_path, &backup_path)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!("Reverted add property: {}", transaction.description),
            });
        }

        // Fallback: restore to last transaction before this one
        if let Some(prev_tx) = self
            .transaction_log
            .get_last_transaction_before(&transaction.file_path, transaction.timestamp)?
        {
            let engine = crate::core::RestorationEngine::new(&self.project_root)?;
            engine.restore_file_to_transaction(&prev_tx.id)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!(
                    "Reverted add property by restoring to transaction {}",
                    prev_tx.id
                ),
            });
        }

        Ok(UndoRedoResult {
            transaction_id: transaction.id.clone(),
            operation: transaction.operation.clone(),
            file_path: transaction.file_path.clone(),
            success: false,
            message: "Backup not found for undo operation".to_string(),
        })
    }

    fn redo_add_property(&self, transaction: &Transaction) -> Result<UndoRedoResult> {
        // Try to restore using after_hash
        if let Some(backup_path) =
            self.find_backup_by_hash(&transaction.after_hash, Some(&transaction.file_path))?
        {
            self.restore_from_backup(&transaction.file_path, &backup_path)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!("Re-applied add property: {}", transaction.description),
            });
        }

        // Fallback: find next transaction representing after state
        if let Some(next_tx) =
            self.find_next_transaction_for_file(&transaction.file_path, &transaction.timestamp)?
        {
            let engine = crate::core::RestorationEngine::new(&self.project_root)?;
            engine.restore_file_to_transaction(&next_tx.id)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!(
                    "Re-applied add property by restoring to transaction {}",
                    next_tx.id
                ),
            });
        }

        Ok(UndoRedoResult {
            transaction_id: transaction.id.clone(),
            operation: transaction.operation.clone(),
            file_path: transaction.file_path.clone(),
            success: false,
            message: "Backup not found for redo operation".to_string(),
        })
    }

    fn undo_add_component(&self, transaction: &Transaction) -> Result<UndoRedoResult> {
        // Try to restore using before_hash
        if let Some(backup_path) =
            self.find_backup_by_hash(&transaction.before_hash, Some(&transaction.file_path))?
        {
            self.restore_from_backup(&transaction.file_path, &backup_path)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!("Reverted add component: {}", transaction.description),
            });
        }

        // Fallback: restore to last transaction before this one
        if let Some(prev_tx) = self
            .transaction_log
            .get_last_transaction_before(&transaction.file_path, transaction.timestamp)?
        {
            let engine = crate::core::RestorationEngine::new(&self.project_root)?;
            engine.restore_file_to_transaction(&prev_tx.id)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!(
                    "Reverted add component by restoring to transaction {}",
                    prev_tx.id
                ),
            });
        }

        Ok(UndoRedoResult {
            transaction_id: transaction.id.clone(),
            operation: transaction.operation.clone(),
            file_path: transaction.file_path.clone(),
            success: false,
            message: "Backup not found for undo operation".to_string(),
        })
    }

    fn redo_add_component(&self, transaction: &Transaction) -> Result<UndoRedoResult> {
        // Try to restore using after_hash
        if let Some(backup_path) =
            self.find_backup_by_hash(&transaction.after_hash, Some(&transaction.file_path))?
        {
            self.restore_from_backup(&transaction.file_path, &backup_path)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!("Re-applied add component: {}", transaction.description),
            });
        }

        // Fallback: find next transaction representing after state
        if let Some(next_tx) =
            self.find_next_transaction_for_file(&transaction.file_path, &transaction.timestamp)?
        {
            let engine = crate::core::RestorationEngine::new(&self.project_root)?;
            engine.restore_file_to_transaction(&next_tx.id)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!(
                    "Re-applied add component by restoring to transaction {}",
                    next_tx.id
                ),
            });
        }

        Ok(UndoRedoResult {
            transaction_id: transaction.id.clone(),
            operation: transaction.operation.clone(),
            file_path: transaction.file_path.clone(),
            success: false,
            message: "Backup not found for redo operation".to_string(),
        })
    }

    fn undo_move(&self, transaction: &Transaction) -> Result<UndoRedoResult> {
        // Try to restore using before_hash
        if let Some(backup_path) =
            self.find_backup_by_hash(&transaction.before_hash, Some(&transaction.file_path))?
        {
            self.restore_from_backup(&transaction.file_path, &backup_path)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!("Reverted move: {}", transaction.description),
            });
        }

        // Fallback: restore to last transaction before this one
        if let Some(prev_tx) = self
            .transaction_log
            .get_last_transaction_before(&transaction.file_path, transaction.timestamp)?
        {
            let engine = crate::core::RestorationEngine::new(&self.project_root)?;
            engine.restore_file_to_transaction(&prev_tx.id)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!("Reverted move by restoring to transaction {}", prev_tx.id),
            });
        }

        Ok(UndoRedoResult {
            transaction_id: transaction.id.clone(),
            operation: transaction.operation.clone(),
            file_path: transaction.file_path.clone(),
            success: false,
            message: "Backup not found for undo operation".to_string(),
        })
    }

    fn redo_move(&self, transaction: &Transaction) -> Result<UndoRedoResult> {
        // Try to restore using after_hash
        if let Some(backup_path) =
            self.find_backup_by_hash(&transaction.after_hash, Some(&transaction.file_path))?
        {
            self.restore_from_backup(&transaction.file_path, &backup_path)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!("Re-applied move: {}", transaction.description),
            });
        }

        // Fallback: find next transaction representing after state
        if let Some(next_tx) =
            self.find_next_transaction_for_file(&transaction.file_path, &transaction.timestamp)?
        {
            let engine = crate::core::RestorationEngine::new(&self.project_root)?;
            engine.restore_file_to_transaction(&next_tx.id)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!("Re-applied move by restoring to transaction {}", next_tx.id),
            });
        }

        Ok(UndoRedoResult {
            transaction_id: transaction.id.clone(),
            operation: transaction.operation.clone(),
            file_path: transaction.file_path.clone(),
            success: false,
            message: "Backup not found for redo operation".to_string(),
        })
    }

    fn undo_restore(&self, transaction: &Transaction) -> Result<UndoRedoResult> {
        // Try to restore using before_hash
        if let Some(backup_path) =
            self.find_backup_by_hash(&transaction.before_hash, Some(&transaction.file_path))?
        {
            self.restore_from_backup(&transaction.file_path, &backup_path)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!("Reverted restore: {}", transaction.description),
            });
        }

        // Fallback: restore to last transaction before this one
        if let Some(prev_tx) = self
            .transaction_log
            .get_last_transaction_before(&transaction.file_path, transaction.timestamp)?
        {
            let engine = crate::core::RestorationEngine::new(&self.project_root)?;
            engine.restore_file_to_transaction(&prev_tx.id)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!(
                    "Reverted restore by restoring to transaction {}",
                    prev_tx.id
                ),
            });
        }

        Ok(UndoRedoResult {
            transaction_id: transaction.id.clone(),
            operation: transaction.operation.clone(),
            file_path: transaction.file_path.clone(),
            success: false,
            message: "Backup not found for undo operation".to_string(),
        })
    }

    fn redo_restore(&self, transaction: &Transaction) -> Result<UndoRedoResult> {
        // Try to restore using after_hash
        if let Some(backup_path) =
            self.find_backup_by_hash(&transaction.after_hash, Some(&transaction.file_path))?
        {
            self.restore_from_backup(&transaction.file_path, &backup_path)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!("Re-applied restore: {}", transaction.description),
            });
        }

        // Fallback: find next transaction representing after state
        if let Some(next_tx) =
            self.find_next_transaction_for_file(&transaction.file_path, &transaction.timestamp)?
        {
            let engine = crate::core::RestorationEngine::new(&self.project_root)?;
            engine.restore_file_to_transaction(&next_tx.id)?;

            return Ok(UndoRedoResult {
                transaction_id: transaction.id.clone(),
                operation: transaction.operation.clone(),
                file_path: transaction.file_path.clone(),
                success: true,
                message: format!(
                    "Re-applied restore by restoring to transaction {}",
                    next_tx.id
                ),
            });
        }

        Ok(UndoRedoResult {
            transaction_id: transaction.id.clone(),
            operation: transaction.operation.clone(),
            file_path: transaction.file_path.clone(),
            success: false,
            message: "Backup not found for redo operation".to_string(),
        })
    }

    /// Find next transaction for a file after a given timestamp
    fn find_next_transaction_for_file(
        &self,
        file_path: &PathBuf,
        after_time: &DateTime<Utc>,
    ) -> Result<Option<Transaction>> {
        let file_history = self.transaction_log.get_file_history(file_path)?;

        Ok(file_history
            .into_iter()
            .filter(|t| t.timestamp > *after_time)
            .filter(|t| {
                matches!(
                    t.operation,
                    OperationType::Edit | OperationType::Insert | OperationType::Delete
                )
            })
            .min_by_key(|t| t.timestamp))
    }

    /// Find backup file by content hash
    /// If `file` is provided, prefer backups that were created for that file.
    fn find_backup_by_hash(
        &self,
        hash: &Option<String>,
        file: Option<&Path>,
    ) -> Result<Option<PathBuf>> {
        let target_hash = match hash {
            Some(h) => h,
            None => return Ok(None),
        };

        if !self.backup_dir.exists() {
            return Ok(None);
        }

        // Prefer a backup that matches both the content hash and the file (if provided).
        if let Some(f) = file {
            if let Some(b) = crate::core::backup::find_backup_by_content_hash_for_file(
                &self.backup_dir,
                target_hash,
                f,
            )? {
                return Ok(Some(b.path));
            }
        }

        // Fallback: find any backup matching the content hash
        if let Some(b) =
            crate::core::backup::find_backup_by_content_hash(&self.backup_dir, target_hash)?
        {
            return Ok(Some(b.path));
        }

        Ok(None)
    }

    /// Restore file from backup
    fn restore_from_backup(&self, target_path: &Path, backup_path: &Path) -> Result<()> {
        let backup_content = fs::read_to_string(backup_path).context(format!(
            "Failed to read backup file: {}",
            backup_path.display()
        ))?;

        let json: Value =
            serde_json::from_str(&backup_content).context("Failed to parse backup JSON")?;

        let source_code = json["source_code"]
            .as_str()
            .ok_or_else(|| anyhow!("Backup file missing source_code"))?;

        fs::write(target_path, source_code).context(format!(
            "Failed to write restored file: {}",
            target_path.display()
        ))?;

        Ok(())
    }
}

/// Result of an undo/redo operation
#[derive(Debug, Clone)]
pub struct UndoRedoResult {
    pub transaction_id: String,
    pub operation: OperationType,
    pub file_path: PathBuf,
    pub success: bool,
    pub message: String,
}

/// Current state of undo/redo system
#[derive(Debug, Clone)]
pub struct UndoRedoState {
    pub undo_available: usize,
    pub redo_available: usize,
    pub last_undo: Option<String>,
    pub last_redo: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use std::collections::HashMap;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn test_create_undo_redo_manager() {
        let temp_dir = tempdir().unwrap();
        let manager = UndoRedoManager::new(temp_dir.path()).unwrap();

        let state = manager.get_state();
        assert_eq!(state.undo_available, 0);
        assert_eq!(state.redo_available, 0);
    }

    #[test]
    fn test_record_operation() {
        let temp_dir = tempdir().unwrap();
        let mut manager = UndoRedoManager::new(temp_dir.path()).unwrap();

        manager.record_operation("txn_123".to_string());

        let state = manager.get_state();
        assert_eq!(state.undo_available, 1);
        assert_eq!(state.redo_available, 0);
    }

    #[test]
    fn test_find_backup_by_hash_and_restore_file() -> Result<()> {
        let tmp = tempdir()?;
        let file_path = tmp.path().join("example.txt");
        fs::write(&file_path, "after")?;

        let backup_dir = tmp.path().join(".gnawtreewriter_backups");
        fs::create_dir_all(&backup_dir)?;

        let backup_path = backup_dir.join("test_backup.json");
        let backup_json = serde_json::json!({
            "file_path": file_path.to_string_lossy(),
            "timestamp": Utc::now().to_rfc3339(),
            "tree": {},
            "source_code": "original content"
        });

        fs::write(&backup_path, serde_json::to_string_pretty(&backup_json)?)?;

        let manager = UndoRedoManager::new(tmp.path())?;
        let hash = crate::core::calculate_content_hash("original content");

        let found = manager.find_backup_by_hash(&Some(hash.clone()), Some(&file_path))?;
        assert!(found.is_some());

        manager.restore_from_backup(&file_path, &found.unwrap())?;
        let content = fs::read_to_string(&file_path)?;
        assert_eq!(content, "original content");

        Ok(())
    }

    #[test]
    fn test_undo_redo_insert_flow() -> Result<()> {
        let tmp = tempdir()?;
        let file_path = tmp.path().join("a.txt");

        // File initially at 'after content'
        fs::write(&file_path, "after content")?;

        let backup_dir = tmp.path().join(".gnawtreewriter_backups");
        fs::create_dir_all(&backup_dir)?;

        let before_backup = backup_dir.join("before.json");
        let before_json = serde_json::json!({
            "file_path": file_path.to_string_lossy(),
            "timestamp": Utc::now().to_rfc3339(),
            "tree": {},
            "source_code": "original"
        });
        fs::write(&before_backup, serde_json::to_string_pretty(&before_json)?)?;

        let after_backup = backup_dir.join("after.json");
        let after_json = serde_json::json!({
            "file_path": file_path.to_string_lossy(),
            "timestamp": Utc::now().to_rfc3339(),
            "tree": {},
            "source_code": "after content"
        });
        fs::write(&after_backup, serde_json::to_string_pretty(&after_json)?)?;

        let txn = Transaction {
            id: "txn_1".to_string(),
            timestamp: Utc::now(),
            operation: OperationType::Insert,
            file_path: file_path.clone(),
            node_path: None,
            before_hash: Some(crate::core::calculate_content_hash("original")),
            after_hash: Some(crate::core::calculate_content_hash("after content")),
            description: "Insert test".to_string(),
            session_id: "session_1".to_string(),
            metadata: HashMap::new(),
        };

        let manager = UndoRedoManager::new(tmp.path())?;

        // Ensure current file is 'after content'
        assert_eq!(fs::read_to_string(&file_path)?, "after content");

        // Undo should restore to 'original'
        let undo_res = manager.undo_insert(&txn)?;
        assert!(undo_res.success, "Undo failed: {}", undo_res.message);
        assert_eq!(fs::read_to_string(&file_path)?, "original");

        // Redo should restore back to 'after content'
        let redo_res = manager.redo_insert(&txn)?;
        assert!(redo_res.success, "Redo failed: {}", redo_res.message);
        assert_eq!(fs::read_to_string(&file_path)?, "after content");

        Ok(())
    }

    #[test]
    fn test_undo_fallback_uses_previous_transaction() -> Result<()> {
        let tmp = tempdir()?;
        let file_path = tmp.path().join("fallback.txt");

        // Current file content (we'll simulate "after" state)
        fs::write(&file_path, "after_state")?;

        // Create backup for the previous state "prev_state"
        let backup_dir = tmp.path().join(".gnawtreewriter_backups");
        fs::create_dir_all(&backup_dir)?;

        let prev_backup = backup_dir.join("prev.json");
        let prev_json = serde_json::json!({
            "file_path": file_path.to_string_lossy(),
            "timestamp": Utc::now().to_rfc3339(),
            "tree": {},
            "source_code": "prev_state"
        });
        fs::write(&prev_backup, serde_json::to_string_pretty(&prev_json)?)?;

        // Log a previous transaction whose after_hash matches "prev_state"
        let mut tlog = TransactionLog::load(tmp.path())?;
        let _prev_id = tlog.log_transaction(
            OperationType::Edit,
            file_path.clone(),
            None,
            Some(crate::core::calculate_content_hash("older")),
            Some(crate::core::calculate_content_hash("prev_state")),
            "prev tx".to_string(),
            std::collections::HashMap::new(),
        )?;

        // Create a transaction to undo that has no before_hash (so we must fallback)
        let txn = Transaction {
            id: "fake_undo".to_string(),
            timestamp: Utc::now() + chrono::Duration::seconds(1),
            operation: OperationType::Insert,
            file_path: file_path.clone(),
            node_path: None,
            before_hash: None,
            after_hash: Some(crate::core::calculate_content_hash("after_state")),
            description: "Fake insert".to_string(),
            session_id: "s1".to_string(),
            metadata: std::collections::HashMap::new(),
        };

        let manager = UndoRedoManager::new(tmp.path())?;

        // Undo should find the previous transaction and restore 'prev_state'
        let res = manager.undo_insert(&txn)?;
        assert!(res.success, "{}", res.message);
        assert_eq!(fs::read_to_string(&file_path)?, "prev_state");

        Ok(())
    }

    #[test]
    fn test_redo_fallback_uses_next_transaction() -> Result<()> {
        let tmp = tempdir()?;
        let file_path = tmp.path().join("fallback2.txt");

        // Start file in original state
        fs::write(&file_path, "original")?;

        // Create backup for the next transaction (holds 'next_state')
        let backup_dir = tmp.path().join(".gnawtreewriter_backups");
        fs::create_dir_all(&backup_dir)?;

        let next_backup = backup_dir.join("next.json");
        let next_json = serde_json::json!({
            "file_path": file_path.to_string_lossy(),
            "timestamp": Utc::now().to_rfc3339(),
            "tree": {},
            "source_code": "next_state"
        });
        fs::write(&next_backup, serde_json::to_string_pretty(&next_json)?)?;

        // Log a next transaction whose before_hash matches 'next_state'
        let mut tlog = TransactionLog::load(tmp.path())?;
        let _next_id = tlog.log_transaction(
            OperationType::Edit,
            file_path.clone(),
            None,
            Some(crate::core::calculate_content_hash("next_state")),
            Some(crate::core::calculate_content_hash("later_state")),
            "next tx".to_string(),
            std::collections::HashMap::new(),
        )?;

        // Create a transaction to redo (it has no after_hash, so redo should find next tx)
        let txn = Transaction {
            id: "fake_redo".to_string(),
            timestamp: Utc::now() - chrono::Duration::seconds(10),
            operation: OperationType::Insert,
            file_path: file_path.clone(),
            node_path: None,
            before_hash: Some(crate::core::calculate_content_hash("original")),
            after_hash: None,
            description: "Fake redo".to_string(),
            session_id: "s1".to_string(),
            metadata: std::collections::HashMap::new(),
        };

        let manager = UndoRedoManager::new(tmp.path())?;

        let res = manager.redo_insert(&txn)?;
        assert!(res.success, "{}", res.message);

        // After redo, file should be restored to 'next_state'
        assert_eq!(fs::read_to_string(&file_path)?, "next_state");

        Ok(())
    }
}
