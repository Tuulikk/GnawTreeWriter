// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Text-anchored editing — the shared core behind `quick-replace` (CLI) and
//! `quick_replace` (MCP).
//!
//! WHY A SHARED CORE: these two operations were CLI-only until 2026-11-27,
//! which meant the single most common agent edit (replace a substring in a
//! known region) had no MCP path at all — so agents sent a whole 127-line
//! function body through `edit_node` or left GTW for a plain text editor. The
//! fix is NOT to write the operation twice: the CLI handler and the MCP tool
//! call `apply_text_replacement` below, so the two surfaces cannot drift.
//!
//! WHAT MAKES THIS SAFE (and why it is not just `str::replace`):
//!   * the replacement must change bytes — a no-match or identity replace is a
//!     hard error, never a silent "applied" (issue-log finding #14);
//!   * `expected_matches` turns the implicit "replace all" into a checked
//!     assertion, so "I thought this string was unique" fails loudly;
//!   * the result is parsed BEFORE writing, so a replacement that breaks the
//!     AST is rejected instead of corrupting the file;
//!   * the write goes through the same backup + transaction-log path as
//!     `edit_node`, so `undo`/`history` cover it.

use anyhow::Result;
use std::path::Path;

use crate::core::transaction_log::TransactionLog;
use crate::core::OperationType;
use crate::parser::get_parser;

/// Outcome of a text replacement, whether it was written or only previewed.
#[derive(Debug, Clone)]
pub struct TextReplacement {
    /// The source before the replacement.
    pub before: String,
    /// The source after the replacement (identical to `before` on preview-of-noop,
    /// which cannot happen: a no-op is an error, see below).
    pub after: String,
    /// How many occurrences of `search` existed in the source.
    pub occurrences: usize,
    /// The transaction id, when the change was written.
    pub transaction_id: Option<String>,
}

impl TextReplacement {
    /// Whether bytes actually differ. A preview of an unchanged file is still
    /// reported as "nothing to do" by the caller, never written.
    pub fn changed(&self) -> bool {
        self.before != self.after
    }
}

/// Errors that a caller must be able to distinguish, so the CLI can print a
/// sentence and the MCP layer can attach an error code.
#[derive(Debug)]
pub enum TextEditError {
    /// The search text does not occur in the file.
    NotFound { occurrences: usize },
    /// The search occurs, but the replacement would change nothing.
    Identical,
    /// `expected_matches` was given and disagrees with reality.
    MatchCountMismatch { expected: usize, actual: usize },
    /// The replacement would make the file unparseable.
    WouldBreakSyntax { detail: String },
    /// Anything else (IO, transaction log, parser selection).
    Other(String),
}

impl std::fmt::Display for TextEditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound { occurrences } => write!(
                f,
                "search text not found — {occurrences} occurrence(s), so 0 bytes would change. \
                 The file may have changed since you read it (after cargo fmt or another \
                 agent's edit) — re-read it and retry with fresh text."
            ),
            Self::Identical => write!(
                f,
                "the replacement is identical to the search text — 0 bytes would change. \
                 Give a replacement that actually differs."
            ),
            Self::MatchCountMismatch { expected, actual } => write!(
                f,
                "expected {expected} occurrence(s) of the search text but found {actual} — \
                 nothing was written. Re-read the file; the anchor is not what you think it is."
            ),
            Self::WouldBreakSyntax { detail } => write!(
                f,
                "the proposed edit would result in invalid syntax, so nothing was written: {detail}"
            ),
            Self::Other(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for TextEditError {}

impl From<anyhow::Error> for TextEditError {
    fn from(e: anyhow::Error) -> Self {
        Self::Other(e.to_string())
    }
}

/// Replace `search` with `replacement` in `file_path`, optionally checking the
/// occurrence count and optionally writing the result.
///
/// `preview = true` computes everything (including the syntax check) but writes
/// nothing and logs nothing — the dry-run must be as strict as the real run, or
/// the preview lies about what would happen.
pub fn apply_text_replacement(
    file_path: &str,
    search: &str,
    replacement: &str,
    expected_matches: Option<usize>,
    preview: bool,
) -> Result<TextReplacement, TextEditError> {
    if search.is_empty() {
        return Err(TextEditError::Other(
            "search text must not be empty — an empty pattern matches everywhere".to_string(),
        ));
    }

    let path = Path::new(file_path);
    let before = std::fs::read_to_string(path)
        .map_err(|e| TextEditError::Other(format!("failed to read {file_path}: {e}")))?;

    let occurrences = before.matches(search).count();
    if occurrences == 0 {
        return Err(TextEditError::NotFound { occurrences });
    }
    if let Some(expected) = expected_matches {
        if expected != occurrences {
            return Err(TextEditError::MatchCountMismatch {
                expected,
                actual: occurrences,
            });
        }
    }

    let after = before.replace(search, replacement);
    if after == before {
        return Err(TextEditError::Identical);
    }

    // Syntax gate: identical rule to edit_node. A text replacement that breaks
    // the parse is rejected here, before any byte reaches the disk.
    if let Ok(parser) = get_parser(path) {
        if let Err(e) = parser.parse(&after) {
            return Err(TextEditError::WouldBreakSyntax {
                detail: e.to_string(),
            });
        }
    }

    let mut out = TextReplacement {
        before,
        after,
        occurrences,
        transaction_id: None,
    };

    if preview {
        return Ok(out);
    }

    // Write path: same backup + journal as edit_node, so undo/history see it.
    let project_root = crate::core::find_project_root(path);
    let mut writer = crate::core::GnawTreeWriter::new(file_path).map_err(TextEditError::from)?;
    writer.create_backup().map_err(TextEditError::from)?;

    let before_hash = crate::core::calculate_content_hash(&out.before);
    let after_hash = crate::core::calculate_content_hash(&out.after);

    let mut tlog = TransactionLog::load(&project_root).map_err(TextEditError::from)?;
    let mut txn_meta = std::collections::HashMap::new();
    crate::core::attribution::for_path("cli").apply_to(&mut txn_meta);
    if let Ok(blob) = writer.store_content_blob(&out.after) {
        txn_meta.insert("after_blob".to_string(), blob);
    }
    let txid = tlog
        .log_transaction(
            OperationType::Edit,
            std::path::PathBuf::from(file_path),
            None,
            Some(before_hash),
            Some(after_hash),
            format!("Quick replace '{search}' -> '{replacement}' ({occurrences} occurrence(s))"),
            txn_meta,
        )
        .map_err(TextEditError::from)?;

    std::fs::write(path, &out.after)
        .map_err(|e| TextEditError::Other(format!("failed to write {file_path}: {e}")))?;

    out.transaction_id = Some(txid);
    Ok(out)
}

/// Render a compact before/after diff for the text part of an answer.
///
/// The CLI prints this straight; the MCP tool embeds it in `content[0].text`.
/// One implementation, so a preview means the same thing on both surfaces.
pub fn render_replacement_diff(rep: &TextReplacement) -> String {
    use similar::{ChangeTag, TextDiff};
    let diff = TextDiff::from_lines(&rep.before, &rep.after);
    let mut out = String::new();
    for (idx, group) in diff.grouped_ops(3).iter().enumerate() {
        if idx > 0 {
            out.push_str("---\n");
        }
        for op in group {
            for change in diff.iter_changes(op) {
                let sign = match change.tag() {
                    ChangeTag::Delete => "-",
                    ChangeTag::Insert => "+",
                    ChangeTag::Equal => " ",
                };
                out.push_str(sign);
                out.push_str(change.value());
                if !change.value().ends_with('\n') {
                    out.push('\n');
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn fixture(body: &str) -> tempfile::NamedTempFile {
        let mut f = tempfile::Builder::new()
            .prefix("gtw_textedit_")
            .suffix(".rs")
            .tempfile()
            .expect("temp file");
        f.write_all(body.as_bytes()).expect("write fixture");
        f.flush().expect("flush");
        f
    }

    /// The incident class this module exists to prevent: "applied" without a
    /// byte changed. A missing search string must be an error, not silence.
    #[test]
    fn a_missing_search_string_is_an_error() {
        let f = fixture("fn a() {}\n");
        let err = apply_text_replacement(f.path().to_str().unwrap(), "not_there", "x", None, true)
            .expect_err("a no-match replace must fail");
        assert!(
            matches!(err, TextEditError::NotFound { occurrences: 0 }),
            "expected NotFound, got {err:?}"
        );
    }

    /// `expected_matches` turns "replace all" into a checked assertion — the
    /// guard for "I assumed this anchor was unique".
    #[test]
    fn a_match_count_mismatch_is_an_error() {
        let f = fixture("fn a() {}\nfn a() {}\n");
        let err = apply_text_replacement(
            f.path().to_str().unwrap(),
            "fn a()",
            "fn b()",
            Some(1),
            true,
        )
        .expect_err("the count assertion must fail");
        match err {
            TextEditError::MatchCountMismatch { expected, actual } => {
                assert_eq!((expected, actual), (1, 2));
            }
            other => panic!("expected MatchCountMismatch, got {other:?}"),
        }
    }

    /// Identity replacement changes nothing and must say so rather than write.
    #[test]
    fn an_identical_replacement_is_an_error() {
        let f = fixture("fn a() {}\n");
        let err =
            apply_text_replacement(f.path().to_str().unwrap(), "fn a()", "fn a()", None, true)
                .expect_err("identity replace must fail");
        assert!(matches!(err, TextEditError::Identical), "got {err:?}");
    }

    /// The syntax gate: a replacement that unbalances the file is refused with
    /// a reason, and nothing is written.
    #[test]
    fn a_replacement_that_breaks_syntax_is_refused() {
        let mut f = fixture("fn a() {\n    1\n}\n");
        let before = std::fs::read_to_string(f.path()).unwrap();
        let err = apply_text_replacement(
            f.path().to_str().unwrap(),
            "fn a() {",
            "fn a() {{",
            None,
            false,
        )
        .expect_err("broken syntax must be refused");
        assert!(
            matches!(err, TextEditError::WouldBreakSyntax { .. }),
            "expected WouldBreakSyntax, got {err:?}"
        );
        let after = std::fs::read_to_string(f.path()).unwrap();
        assert_eq!(before, after, "nothing may be written when the parse fails");
        // Silence the unused-mut warning without changing intent.
        let _ = f.as_file_mut();
    }

    /// Preview must be as strict as the write: it computes and validates, but
    /// leaves the file byte-identical.
    #[test]
    fn a_preview_writes_nothing() {
        let f = fixture("fn a() {\n    1\n}\n");
        let before = std::fs::read_to_string(f.path()).unwrap();
        let rep = apply_text_replacement(f.path().to_str().unwrap(), "    1", "    2", None, true)
            .expect("a valid preview must succeed");
        assert_eq!(rep.occurrences, 1);
        assert!(rep.changed());
        assert!(rep.transaction_id.is_none(), "a preview must not journal");
        let after = std::fs::read_to_string(f.path()).unwrap();
        assert_eq!(before, after, "a preview must never touch the file");
    }

    /// Multiple occurrences are all replaced (the documented CLI behaviour), and
    /// the count is reported so the caller can see what it did.
    #[test]
    fn all_occurrences_are_replaced_and_counted() {
        let f = fixture("let a = 1;\nlet b = 1;\n");
        let rep = apply_text_replacement(f.path().to_str().unwrap(), "= 1;", "= 2;", Some(2), true)
            .expect("two occurrences is the stated expectation");
        assert_eq!(rep.occurrences, 2);
        assert_eq!(rep.after.matches("= 2;").count(), 2);
    }
}
