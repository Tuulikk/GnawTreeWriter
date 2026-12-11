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

/// Write one computed text change through the standard path: backup, journal,
/// blob, then the file itself.
///
/// WHY EXTRACTED (owner directive 2026-11-27): `apply_text_replacement` had this
/// inline, and `apply_line_insert` needs exactly the same guarantees. Copying it
/// would be the "separate implementation of the same function" the mandate
/// forbids — and the copy is where `undo` coverage silently stops working.
fn commit_text_change(file_path: &str, rep: &TextReplacement, description: &str) -> Result<String> {
    let path = Path::new(file_path);
    let project_root = crate::core::find_project_root(path);
    let mut writer = crate::core::GnawTreeWriter::new(file_path)?;

    // THE SAME DUPLICATE GATE AS `edit_node` (measured 2026-11-27).
    //
    // `quick-replace` reached disk without `check_duplicate_definitions`, so an
    // edit that introduced a second definition of the same name at the same level
    // was ACCEPTED here and REFUSED by `edit_node` — the two edit paths disagreed
    // about what a valid edit is. That is worse than a strict tool: an agent learns
    // that the guard depends on which knob it turned.
    //
    // The check runs on the PARSED before/after pair, so it sees structure. A file
    // GTW cannot parse has no structure to compare and is left to the existing
    // syntax gate rather than being refused for the wrong reason.
    if let Ok(parser) = crate::core::get_parser(path) {
        if let (Ok(before_tree), Ok(after_tree)) =
            (parser.parse(&rep.before), parser.parse(&rep.after))
        {
            crate::core::check_duplicate_definitions(&before_tree, &after_tree)?;
        }
    }

    // COMPOSITE CHECK (owner directive 2026-11-27 point 2).
    //
    // The gates above validate the proposed source as a DOCUMENT with tree-sitter.
    // That is error-tolerant by design, so a fragment the language rejects can still
    // produce a tree — measured: four JS fragments (`},,`, a stray comma, a missing
    // brace, a method body alone) all passed GTW's gate and failed `node --check`.
    // This asks the language's OWN checker about the whole file before the write.
    // A missing checker is reported, never treated as approval.
    match crate::core::composite::verify_composite(path, &rep.after) {
        crate::core::composite::CompositeVerdict::Invalid(why) => {
            anyhow::bail!(
                "composite check refused the edit: {why}. Nothing written — the file as a \
                 WHOLE does not pass the language's own checker, even though the changed \
                 region may parse on its own (the `}},`-class: an isolated-valid node with \
                 invalid surrounding syntax)."
            );
        }
        other => {
            if let Some(note) = other.summary() {
                eprintln!("gnawtreewriter: {note}");
            }
        }
    }

    writer.create_backup()?;

    let before_hash = crate::core::calculate_content_hash(&rep.before);
    let after_hash = crate::core::calculate_content_hash(&rep.after);

    let mut tlog = TransactionLog::load(&project_root)?;
    let mut txn_meta = std::collections::HashMap::new();
    crate::core::attribution::for_path("cli").apply_to(&mut txn_meta);
    if let Ok(blob) = writer.store_content_blob(&rep.after) {
        txn_meta.insert("after_blob".to_string(), blob);
    }
    let txid = tlog.log_transaction(
        OperationType::Edit,
        std::path::PathBuf::from(file_path),
        None,
        Some(before_hash),
        Some(after_hash),
        format!("{description} ({} occurrence(s))", rep.occurrences),
        txn_meta,
    )?;

    std::fs::write(path, &rep.after)?;
    Ok(txid)
}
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

    /// Net change in byte count (positive = the file grew).
    ///
    /// WHY A CALLER NEEDS THIS (measured 2026-11-27): `quick_replace` used to
    /// answer "1 occurrence(s) changed" and nothing else. An agent deleting a
    /// large block had no number telling it HOW MUCH had gone, so a run that
    /// removed a section's separator AND its trailing paragraph looked exactly
    /// like one that removed only the intended block. The loss was caught only
    /// by an external word-frequency diff after the fact.
    pub fn bytes_changed_delta(&self) -> i64 {
        self.after.len() as i64 - self.before.len() as i64
    }

    /// Net change in line count (negative = lines were removed).
    ///
    /// Counted the way `str::lines()` counts, which is the unit the caller
    /// reasons in ("that block was 40 lines"). A deletion therefore reports a
    /// negative number, so "removed 40 lines" is visible in the answer instead
    /// of inferred afterwards.
    pub fn lines_delta(&self) -> i64 {
        self.after.lines().count() as i64 - self.before.lines().count() as i64
    }

    /// Lines present in `before` but absent from `after` (>= 0).
    ///
    /// Reported separately from [\`Self::lines_delta\`] because a replacement can
    /// both remove and add lines; "how much disappeared" must not be cancelled
    /// out by how much arrived.
    ///
    /// Counted from the SAME line diff the preview renders
    /// (similar::TextDiff), so the numbers in the answer and the `-`/`+`
    /// lines in the preview cannot disagree. The former whole-file net-clamped
    /// heuristic (`before.lines().count().saturating_sub(after...)`) reported
    /// "19 removed, 0 added" for a real markdown swap that removed 19 AND
    /// added 12 — net-clamping zeroes one side of every two-sided swap, which
    /// is exactly the loss this answer exists to surface (issue-log entry
    /// 2026-12-12, candidate-bug class; span_contract test still owns the
    /// pure-deletion clause).
    pub fn lines_removed(&self) -> usize {
        use similar::{ChangeTag, TextDiff};
        TextDiff::from_lines(&self.before, &self.after)
            .iter_all_changes()
            .filter(|c| c.tag() == ChangeTag::Delete)
            .count()
    }

    /// Lines present in `after` but absent from `before` (>= 0) — same
    /// diff source as [`Self::lines_removed`], see its rationale.
    pub fn lines_added(&self) -> usize {
        use similar::{ChangeTag, TextDiff};
        TextDiff::from_lines(&self.before, &self.after)
            .iter_all_changes()
            .filter(|c| c.tag() == ChangeTag::Insert)
            .count()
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
    // The mechanics live in `commit_text_change` so `apply_line_insert` shares
    // them instead of growing a second copy (the copy is where undo coverage
    // silently stops working).
    let txid = commit_text_change(
        file_path,
        &out,
        &format!("Quick replace '{search}' -> '{replacement}'"),
    )
    .map_err(TextEditError::from)?;

    out.transaction_id = Some(txid);
    Ok(out)
}

/// Render a compact before/after diff for the text part of an answer.
///
/// The CLI prints this straight; the MCP tool embeds it in `content[0].text`.
/// One implementation, so a preview means the same thing on both surfaces.
/// 1-based line of the FIRST difference between pre- and post-image
/// (None when identical). Char-safe per-line compare.
///
/// WHY: the quick tools answer with a diff, but "which NAMED unit did I just
/// change?" needs a position - the follow-up hint resolves the enclosing
/// node from this line so continued navigation is read_node/edit_node, not
/// grep (markdown adoption report 2026-12-02, P3).
pub fn first_changed_line(before: &str, after: &str) -> Option<usize> {
    if before == after {
        return None;
    }
    let mut b = before.lines();
    let mut a = after.lines();
    let mut line = 0usize;
    loop {
        line += 1;
        match (b.next(), a.next()) {
            (Some(x), Some(y)) if x == y => continue,
            _ => return Some(line),
        }
    }
}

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

/// The arguments of ONE line insert, so the shared core takes a struct instead
/// of eight positional parameters (clippy too_many_arguments — the same
/// pattern as `CodeIndexArgs` for the code-index handler on 2026-11-30).
pub struct LineInsertArgs<'a> {
    pub file_path: &'a str,
    pub anchor: &'a str,
    /// Treat `anchor` as LITERAL text: escaped once here, so plain text with
    /// regex metacharacters matches as typed (gnawdriver suggestion 2).
    pub literal: bool,
    pub content: &'a str,
    pub unique: bool,
    pub before: bool,
    pub preview: bool,
    pub filter: Option<&'a str>,
}

/// Insert `content` after (or before) every LINE matching `anchor_regex`.
///
/// WHY THIS LIVES HERE (owner directive 2026-11-27): the CLI's `quick-insert`
/// used to be a private CLI function that wrote the file directly — no journal,
/// no backup, so `undo` could not cover it. Putting the operation in the shared
/// text-edit core means the CLI and the MCP `quick_insert` tool run the SAME
/// code, and both go through the same backup + transaction path as every other
/// write. Two surfaces, one behaviour.
///
/// Gates (same philosophy as `apply_text_replacement`):
///   * zero matching lines is an error — never a silent no-op;
///   * `unique` requires exactly ONE match and refuses otherwise, so a bulk
///     insert cannot silently land in the wrong place;
///   * the result must parse before anything is written.
pub fn apply_line_insert(args: LineInsertArgs<'_>) -> Result<TextReplacement, TextEditError> {
    let LineInsertArgs {
        file_path,
        anchor: anchor_regex,
        literal,
        content,
        unique,
        before,
        preview,
        filter,
    } = args;
    use regex::Regex;

    if anchor_regex.is_empty() {
        return Err(TextEditError::Other(
            "the anchor pattern must not be empty — it would match every line".to_string(),
        ));
    }
    let insert_text = content.trim_end();
    if insert_text.is_empty() {
        return Err(TextEditError::Other(
            "the content to insert must not be empty — a silent no-op is rejected".to_string(),
        ));
    }

    // LITERAL ANCHORS (gnawdriver dogfooding 2026-11-30, suggestion 2): the
    // regex-per-line anchor is the power path, but agents writing plain text
    // with metacharacters (`mod tests {`, raw pipes) hit refusals or wrong
    // matches before they find the escaping rule. `literal: true` escapes the
    // whole anchor ONCE, here, so CLI and MCP share the semantics and the
    // universal-match guard below still applies to the escaped form.
    let anchor_owned;
    let anchor_regex: &str = if literal {
        anchor_owned = regex::escape(anchor_regex);
        anchor_owned.as_str()
    } else {
        anchor_regex
    };
    let re = Regex::new(anchor_regex)
        .map_err(|e| TextEditError::Other(format!("invalid anchor pattern: {e}")))?;

    // Universal-match guard (2026-11-29, live incident): a pattern with an
    // EMPTY ALTERNATION BRANCH (e.g. a literal "foo | bar |" whose trailing
    // `|` regex-parses as an empty third branch) matches EVERY line. On a
    // 15 774-line file that produced 15 774 inserts (1.0 MB → 39.5 MB) in a
    // single call. The empty-pattern check above only catches explicit
    // emptiness; this catches the implicit equivalent. Escape metacharacters
    // or add `unique:true` with a precise anchor.
    if re.is_match("") {
        return Err(TextEditError::Other(format!(
            "anchor pattern '{anchor_regex}' matches the empty string — it would match every line and insert everywhere. Escape regex metacharacters (backtick pipes etc.) or use a precise anchor with unique:true"
        )));
    }

    let path = Path::new(file_path);
    let before_src = std::fs::read_to_string(path)
        .map_err(|e| TextEditError::Other(format!("failed to read {file_path}: {e}")))?;

    let lines: Vec<&str> = before_src.lines().collect();
    let matching: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(i, line)| {
            if !re.is_match(line) {
                return false;
            }
            // `filter` is CLI parity: only insert where the following context
            // contains this text. It narrows a repeated anchor (e.g. two
            // `## [Unreleased]` sections) without needing a fancier regex.
            if let Some(want) = filter {
                let end = (i + 10).min(lines.len());
                let context: String = lines[*i..end].join("\n");
                if !context.contains(want) {
                    return false;
                }
            }
            true
        })
        .map(|(i, _)| i)
        .collect();

    if matching.is_empty() {
        return Err(TextEditError::NotFound { occurrences: 0 });
    }
    if unique && matching.len() > 1 {
        return Err(TextEditError::MatchCountMismatch {
            expected: 1,
            actual: matching.len(),
        });
    }

    let mut new_lines: Vec<String> = Vec::with_capacity(lines.len() + matching.len());
    for (i, line) in lines.iter().enumerate() {
        let hit = matching.contains(&i);
        if hit && before {
            new_lines.push(insert_text.to_string());
            new_lines.push(line.to_string());
        } else {
            new_lines.push(line.to_string());
            if hit {
                new_lines.push(insert_text.to_string());
            }
        }
    }

    let mut after_src = new_lines.join("\n");
    if before_src.ends_with('\n') && !after_src.ends_with('\n') {
        after_src.push('\n');
    }

    if after_src == before_src {
        return Err(TextEditError::Identical);
    }

    // Syntax gate BEFORE any write — identical rule to every other edit path.
    if let Ok(parser) = get_parser(path) {
        if let Err(e) = parser.parse(&after_src) {
            return Err(TextEditError::WouldBreakSyntax {
                detail: e.to_string(),
            });
        }
    }

    let mut out = TextReplacement {
        before: before_src,
        after: after_src,
        occurrences: matching.len(),
        transaction_id: None,
    };
    if preview {
        return Ok(out);
    }

    let txid = commit_text_change(
        file_path,
        &out,
        &format!("Quick insert at '{anchor_regex}'"),
    )
    .map_err(TextEditError::from)?;
    out.transaction_id = Some(txid);
    Ok(out)
}
/// USAGE STEERING (owner directive 2026-12-12, GnawRelay P2-session): that
/// session inserted new functions/match-arms by quick_replace anchor-reinsert
/// for an entire session before the misuse was caught. quick_replace's
/// contract is literal REPLACEMENT; appends belong to quick_insert
/// (literal + unique) or insert_node/semantic_edit (docs/GTW_REFERENCE.md).
///
/// ADVISORY ONLY: this never refuses — the gates above decide what is safe to
/// write. It names the right tool in the ANSWER, because a wrong-tool pattern
/// that survives silently is how it normalizes (the exact incident class).
///
/// Fires on the anchor-reinsert shape only: a SMALL search (<= 200 bytes) that
/// the replacement CONTAINS and grew > 3x — anchor + appended code. The two
/// sanctioned shapes stay silent: plain swaps (rename, value change) and
/// whole-node rewrites with a small delta (the documented "node much larger
/// than the change" quick_replace use, search > 200 bytes).
pub fn usage_steering_hint(search: &str, replacement: &str) -> Option<&'static str> {
    if search.is_empty() || replacement.is_empty() {
        return None;
    }
    if search.len() <= 200 && replacement.len() > search.len() * 3 && replacement.contains(search) {
        return Some(
            "the replacement CONTAINS the search text (anchor + appended code) — that is \
             an INSERTION. quick_replace is a literal REPLACEMENT tool; for appends use \
             quick_insert (literal: true, unique: true) or insert_node/semantic_edit — \
             see docs/GTW_REFERENCE.md",
        );
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// M14: the hint must fire on the EXACT incident class (GnawRelay
    /// GTW_MCP_ISSUE_LOG 2026-12-12 — anchor + appended variant).
    #[test]
    fn usage_hint_fires_on_anchor_reinsert_pattern() {
        let anchor = "    Status {";
        let appended = "    Validate {\n        file: PathBuf,\n    },\n    Status {";
        let hint = usage_steering_hint(anchor, appended)
            .expect("anchor-reinsert is the documented misuse class - must steer");
        assert!(
            hint.contains("INSERTION"),
            "hint must name the contract: {hint}"
        );
    }

    #[test]
    fn usage_hint_silent_on_plain_replacement() {
        assert!(usage_steering_hint("old_function", "new_function").is_none());
        assert!(usage_steering_hint("darkblue", "navy").is_none());
    }

    /// The sanctioned whole-node-rewrite shape (node much larger than the
    /// change, search > 200 bytes) must NOT steer - this is quick_replace's
    /// documented strength, and the cap exists to keep this quiet.
    #[test]
    fn usage_hint_silent_on_big_node_rewrite() {
        let node = format!(
            "fn big() {{\n{}    return x;\n}}\n",
            "// padding line\n".repeat(30)
        );
        assert!(node.len() > 200, "fixture must exceed the small-anchor cap");
        let edited = format!("{node}    // appended note\n");
        assert!(edited.contains(&node), "fixture must be a reinsert");
        assert!(usage_steering_hint(&node, &edited).is_none());
    }

    /// An expansion swap (anchor replaced by a bigger body NOT containing it)
    /// is a legitimate replacement - must not steer.
    #[test]
    fn usage_hint_silent_on_expansion_swap() {
        let hint = usage_steering_hint("x = 1;", "x = compute();\ncheck(x);\nlog(x);");
        assert!(hint.is_none(), "non-containing growth is a swap: {hint:?}");
    }

    /// The 2026-12-12 counter bug: on a swap that removes AND adds lines, the
    /// per-side numbers must match the rendered diff — never zero out one side
    /// (the old net-clamped heuristic reported "19 removed, 0 added" for a
    /// 19-removed/12-added markdown swap; issue-log entry of the same date).
    #[test]
    fn per_side_line_counts_match_the_rendered_diff_on_two_sided_swaps() {
        // Comment lines only: the fixture is a .rs file, so both the before
        // and the after must pass the same syntax gate the real write passes.
        let old_block = (1..=19)
            .map(|i| format!("// old line {i}\n"))
            .collect::<String>();
        let new_block = (1..=12)
            .map(|i| format!("// new line {i}\n"))
            .collect::<String>();
        let f = fixture(&format!("// header\n{old_block}// footer\n"));
        let rep = apply_text_replacement(
            f.path().to_str().unwrap(),
            &old_block,
            &new_block,
            Some(1),
            false,
        )
        .unwrap();
        assert_eq!(
            rep.lines_removed(),
            19,
            "every removed line must be counted"
        );
        assert_eq!(rep.lines_added(), 12, "every added line must be counted");
        // Answer and preview must agree: removed == '-' lines, added == '+' lines.
        let diff = render_replacement_diff(&rep);
        let dash = diff
            .lines()
            .filter(|l| l.starts_with('-') && !l.starts_with("---"))
            .count();
        let plus = diff.lines().filter(|l| l.starts_with('+')).count();
        assert_eq!(rep.lines_removed(), dash, "answer must match the preview");
        assert_eq!(rep.lines_added(), plus, "answer must match the preview");
    }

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

    /// The navigation hint resolves the enclosing node from the FIRST
    /// changed line - the helper must find it 1-based and return None on
    /// identical images (adoption report 2026-12-02).
    #[test]
    fn first_changed_line_reports_the_first_divergence() {
        assert_eq!(first_changed_line("a\nb\nc", "a\nb\nc"), None);
        assert_eq!(first_changed_line("a\nb\nc", "a\nX\nc"), Some(2));
        assert_eq!(first_changed_line("a\nb", "a"), Some(2), "trailing removal");
        assert_eq!(first_changed_line("", "x"), Some(1), "empty -> content");
    }
}
