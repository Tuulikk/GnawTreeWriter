//! claim_scan (T4 §3.1, SCAN_TOOLS proposal): prose claims against store
//! facts. Extracts backticked identifiers and parenthesized enumerations
//! (>= 2 commas) from doc comments, then joins them against the store's
//! truth sets: entity names, item names, relation types, symbol names and
//! file paths. Findings are LIE-CANDIDATES, never verdicts (SCAN_TOOLS
//! §8.4): a backtick can name a parameter, a command or a config key -
//! verify with grep before judging. Deterministic: same store bytes and
//! same sources give the same report.

use anyhow::Result;
use rusqlite::Connection;
use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const FINDINGS_CAP: usize = 25;

/// One unverified claim, anchored to file:line (a finding without an anchor
/// is a guess, SCAN_TOOLS §2 principle 6).
#[derive(Debug, Clone, Serialize)]
pub struct ClaimFinding {
    pub identifier: String,
    pub file: String,
    pub line: usize,
    /// HIGH: qualified path (contains ::); MEDIUM: everything else. Rank,
    /// don't bury: the consumer reviews, the scan suspects.
    pub severity: &'static str,
    pub claim_kind: &'static str,
    pub why: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClaimScanReport {
    pub sources_scanned: usize,
    pub claims_total: usize,
    pub verified: usize,
    pub findings: Vec<ClaimFinding>,
    pub findings_total: usize,
    pub note: String,
}

fn is_identifier_shaped(s: &str) -> bool {
    if s.len() < 3 {
        return false;
    }
    let first = s.chars().next().unwrap();
    (first.is_ascii_alphabetic() || first == '_')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
}

/// Backticked spans + parenthesized enumerations (only when the paren
/// contains at least 2 commas - an explicit enumeration, not prose noise
/// like "(review 2026-11-02)").
fn extract_claims(line: &str) -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(start) = rest.find(BT) {
        let after = &rest[start + 1..];
        match after.find(BT) {
            Some(end) => {
                let candidate = &after[..end];
                if is_identifier_shaped(candidate) {
                    let severity = if candidate.contains("::") {
                        "HIGH"
                    } else {
                        "MEDIUM"
                    };
                    out.push((candidate.to_string(), severity));
                }
                rest = &after[end + 1..];
            }
            None => break,
        }
    }
    // Parenthesized enumerations: (a, b, c) with >= 2 commas.
    let mut search = line;
    while let Some(open) = search.find('(') {
        match search[open..].find(')') {
            Some(close_rel) => {
                let close = open + close_rel;
                let inner = &search[open + 1..close];
                if inner.matches(',').count() >= 2 {
                    for token in inner.split([',', '/']) {
                        let token = token.trim();
                        if is_identifier_shaped(token) {
                            out.push((token.to_string(), "MEDIUM"));
                        }
                    }
                }
                search = &search[close + 1..];
            }
            None => break,
        }
    }
    out
}

/// The ASCII backtick, named so the extraction code stays readable.
const BT: char = '`';

fn load_truth_sets(conn: &Connection, root: &std::path::Path) -> Result<HashSet<String>> {
    let mut truth: HashSet<String> = HashSet::new();
    let queries = [
        "SELECT DISTINCT name FROM entities",
        "SELECT DISTINCT name FROM items",
        "SELECT DISTINCT relation_type FROM relations",
        "SELECT DISTINCT name FROM symbols",
    ];
    for sql in queries {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for row in rows {
            truth.insert(row?);
        }
    }
    // File paths verify by full path AND by stem (docs.rs / docs).
    let mut stmt = conn.prepare("SELECT DISTINCT path FROM files")?;
    let paths: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    for path in paths {
        truth.insert(path.clone());
        if let Some(stem) = path.rsplit_once('.').map(|(base, _)| base.to_string()) {
            truth.insert(stem);
        }
    }

    // ── DERIVED NAMES: the store's own naming conventions ─────────────────────
    //
    // MEASURED 2026-11-28, and it was a real precision problem: 20 of 21 sampled
    // findings were false positives, because the store records `handle_summarize`
    // and the doc legitimately says `summarize`; records `Value`, doc says the
    // parameter `value_to_show`. The claimed identifier is right there in the code,
    // just under the name the store chose for it.
    //
    // So a name also verifies when a stored name ENDS WITH it after stripping the
    // convention prefixes. `handle_` and `get_` are the two this codebase uses; a
    // third convention added later must be added here deliberately, so an
    // unlisted one shows up as findings rather than silently widening the filter.
    let prefix_roots: Vec<String> = truth
        .iter()
        .filter_map(|n| {
            for p in ["handle_", "get_"] {
                if let Some(rest) = n.strip_prefix(p) {
                    return Some(rest.to_string());
                }
            }
            None
        })
        .collect();
    for rest in prefix_roots {
        truth.insert(rest);
    }

    // ── AST NODE TYPES: doc comments name tree-sitter node kinds ───────────────
    //
    // `function_item`, `integer_literal`, `atx_h2_marker` are not entities — they are
    // the node kinds GTW's own vocabulary is built from, and documentation explains
    // itself with them. Deriving them from the parser keeps the list from drifting:
    // these are the SAME constants the edits use.
    for kind in ast_node_kinds() {
        truth.insert((*kind).to_string());
    }

    // ── ENV VARS: documented configuration, not claims about code ──────────────
    //
    // `MCP_TOKEN` is read via `std::env::var` and has no entity. Collecting the
    // literals actually used means the filter cannot be gamed by naming an unset
    // variable: it verifies only what the code READS.
    for var in env_vars_read(root) {
        truth.insert(var);
    }

    Ok(truth)
}

/// The AST node kinds this binary knows, taken from the parsers' own vocabulary.
///
/// Hard-coded from the node names the code already matches on, so this is a copy of an
/// existing contract rather than a new one. A kind that is not in the parsers would be a
/// doc lie, which is exactly what the scan should find.
fn ast_node_kinds() -> &'static [&'static str] {
    &[
        "function_item",
        "function_definition",
        "integer_literal",
        "float_literal",
        "string_literal",
        "boolean_literal",
        "atx_h2_marker",
        "atx_heading",
        "section",
        "heading",
        "block",
        "container",
        "paragraph",
        "identifier",
        "call_expression",
        "argument_list",
        "arguments",
        "attribute_item",
        "const_item",
        "struct_item",
        "enum_item",
        "impl_item",
        "mod_item",
        "use_declaration",
        "let_declaration",
        "expression_statement",
        "source_file",
    ]
}

/// Environment variables the sources actually READ, so a documented env var verifies.
///
/// Returns an empty set when the tree cannot be read — that is the honest answer: the
/// scan then reports the variable as a candidate, which a reader can check with grep.
fn env_vars_read(root: &std::path::Path) -> HashSet<String> {
    let mut set = HashSet::new();
    fn walk(dir: &std::path::Path, out: &mut HashSet<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    collect_env_vars(&text, out);
                }
            }
        }
    }
    walk(root, &mut set);
    set
}

/// `env::var("X")`, `env::var_os("X")`, `option_env!("X")` — the three forms in use.
fn collect_env_vars(text: &str, out: &mut HashSet<String>) {
    for needle in ["env::var(\"", "env::var_os(\"", "option_env!(\""] {
        let mut rest = text;
        while let Some(i) = rest.find(needle) {
            rest = &rest[i + needle.len()..];
            if let Some(end) = rest.find('"') {
                let name = &rest[..end];
                if !name.is_empty() && name.len() < 64 {
                    out.insert(name.to_string());
                }
                rest = &rest[end..];
            } else {
                break;
            }
        }
    }
}

fn verified(identifier: &str, truth: &HashSet<String>) -> bool {
    if truth.contains(identifier) {
        return true;
    }
    // Qualified paths verify by their LAST segment (Foo::new verifies
    // against an entity named `new`).
    identifier
        .rsplit("::")
        .next()
        .map(|tail| truth.contains(tail))
        .unwrap_or(false)
}

fn severity_rank(severity: &str) -> u8 {
    match severity {
        "HIGH" => 0,
        _ => 1,
    }
}

/// Every .rs file under src/, POSIX-relative to the root (sorted, so the
/// report is deterministic). The default population when no crate-root doc
/// file exists.
fn walk_rust_sources(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, root, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                if let Ok(rel) = path.strip_prefix(root) {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(&root.join("src"), root, &mut out);
    out.sort();
    out
}

pub fn claim_scan(conn: &Connection, root: &Path, files: &[String]) -> Result<ClaimScanReport> {
    let truth = load_truth_sets(conn, root)?;
    let resolved: Vec<String> = if files.is_empty() {
        // Default scope: every .rs under src/. NOT "the crate-root doc file
        // when it exists" - GTW's lib.rs/main.rs exist but carry neither
        // /// nor //! lines, so that rule produced 2 sources, 0 claims and
        // a vacuous "0 findings" that reads like health (measured
        // 2026-11-19). The walk can only be empty in a tree without src/,
        // which the caller must then be told about loudly.
        walk_rust_sources(root)
    } else {
        files.to_vec()
    };
    let mut sources_scanned = 0usize;
    let mut claims_total = 0usize;
    let mut verified_count = 0usize;
    let mut findings: Vec<ClaimFinding> = Vec::new();
    let mut findings_total = 0usize;
    for rel in &resolved {
        let path = root.join(rel);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        sources_scanned += 1;
        for (idx, line) in text.lines().enumerate() {
            let trimmed = line.trim_start();
            let is_doc = trimmed.starts_with("///") || trimmed.starts_with("//!");
            if !is_doc {
                continue;
            }
            for (identifier, severity) in extract_claims(line) {
                claims_total += 1;
                if verified(&identifier, &truth) {
                    verified_count += 1;
                    continue;
                }
                // MEASURED 2026-11-28, and it changes what a finding can claim: the sample showed
                // three DIFFERENT classes inside "claim without fact", and a reader cannot tell them
                // apart from the identifier alone.
                //
                //   STORE GAP   — the identifier exists in code (`expected_matches` is a JSON argument
                //                 key, `initialize` a JSON-RPC method), but the store does not track
                //                 non-item names. Not a doc lie; the truth sets are too narrow.
                //   EXTERNAL    — the identifier names another project, not this codebase. Measured:
                //                 code_graph.rs:5 says "CT's `find_dependency_chain` has an infinite-
                //                 loop bug", referring to Comparative Thinker — a correct statement
                //                 about a foreign tree, reported as a lie-candidate here.
                //   PROSE       — an English word in a code font (`beta`, `body`, `src`, `function`).
                //                 Not a reference at all.
                //
                // The old text called all of them "a doc lie-candidate". It cannot know which it is,
                // and 20 of 21 sampled were NOT doc lies — so the kind now says which question a
                // reader must answer, instead of implying the doc is probably wrong.
                // FOUR DIMENSIONS, KEPT APART (owner point 2026-11-28):
                //   TOKEN FORM   — a fact about the string itself, reported as data, never
                //                  as a verdict. An external function reference can be
                //                  lowercase and `initialize` is a real JSON-RPC method —
                //                  so "lowercase means prose" was WRONG and is gone.
                //   TILLHÖRIGHET — where the reference belongs (this repo / another
                //                  project / unknown). NOT determinable here.
                //   ENTITY       — what the identifier names. NOT determinable here.
                //   VERIFYABILITY— what was actually checked: the store's truth sets.
                // The old single verdict ("lie-candidate", then shape-derived classes)
                // conflated these and was wrong on 20 of 21 sampled findings. So the
                // finding states the FACT (unresolved in the store's truth sets) plus the
                // form as data, and leaves belonging/entity/judgement to the reader and to
                // the tools that can answer them (grep; gnawdriver span with
                // certainty=definition vs candidate; Torsk on claims, on the horizon).
                let token_form = if identifier
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit())
                    && identifier.len() > 3
                {
                    "ALL_CAPS form (typical env var / constant)"
                } else if identifier.contains('_') {
                    "snake_case form (typical function / field / CLI argument)"
                } else if identifier
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_uppercase())
                {
                    "CamelCase form (typical type / struct / enum)"
                } else {
                    "single lowercase word (form alone cannot say: method name, CLI command \
                     or prose)"
                };
                let why = format!(
                    "identifier '{identifier}' is not in the store's truth sets (entities, \
                     items, relation types, symbols, file paths). VERIFIED: only that. What \
                     the identifier names, where the reference belongs and whether the \
                     doc's claim is true are NOT determined here — check with grep or with \
                     gnawdriver span (certainty=definition vs candidate)."
                );
                findings_total += 1;
                let finding = ClaimFinding {
                    identifier: identifier.clone(),
                    file: rel.clone(),
                    line: idx + 1,
                    severity,
                    claim_kind: token_form,
                    why,
                };
                if findings.len() < FINDINGS_CAP {
                    findings.push(finding);
                }
            }
        }
    }
    findings.sort_by(|a, b| {
        severity_rank(a.severity)
            .cmp(&severity_rank(b.severity))
            .then_with(|| a.identifier.cmp(&b.identifier))
    });
    let note = format!(
        "Lie-CANDIDATES, not verdicts: a backtick or enumeration token can name a parameter, command or config key the store does not track ({} of {} findings shown, cap {}). Verify with grep before judging. Truth sets: entities, items, relation types, symbols, file paths.",
        findings.len(),
        findings_total,
        FINDINGS_CAP
    );
    Ok(ClaimScanReport {
        sources_scanned,
        claims_total,
        verified: verified_count,
        findings,
        findings_total,
        note,
    })
}

/// Default sources: the crate-root doc files where the header claims live
/// (the motivating case was a lib.rs doc-header lie).
pub fn default_source_files(root: &Path) -> Vec<PathBuf> {
    ["src/lib.rs", "src/main.rs", "lib.rs", "main.rs"]
        .iter()
        .map(|s| root.join(s))
        .filter(|p| p.is_file())
        .collect()
}

#[cfg(test)]
mod claim_scan_tests {
    use super::*;
    use crate::core::code_index::CodeIndexOptions;
    use crate::core::code_index_db::{migrate_connection, refresh};

    /// Hermetic end to end: a doc-header lie (backtick + enumeration) is
    /// found with its anchor, a verified claim is not, and the enumeration
    /// line with fewer than 2 commas is skipped as prose noise.
    #[test]
    fn finds_doc_lies_and_verifies_real_names() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("hub.rs"), "pub fn hot_target() {}\n").unwrap();
        std::fs::write(root.join("user.rs"), "fn caller() { hot_target(); }\n").unwrap();
        std::fs::write(
            root.join("docs.rs"),
            "//! Real names: `hot_target` and (calls, uses) work.\n\
             //! Lies: `missing_fn` and (calls, defines, contains) do not.\n\
             //! Prose noise: (review 2026-11-02) skipped.\n",
        )
        .unwrap();

        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        migrate_connection(&conn).unwrap();
        let opts = CodeIndexOptions::default();
        refresh(&mut conn, root, &opts).unwrap();

        let report = claim_scan(&conn, root, &["docs.rs".to_string()]).unwrap();
        assert_eq!(report.sources_scanned, 1);
        let ids: Vec<&str> = report
            .findings
            .iter()
            .map(|f| f.identifier.as_str())
            .collect();
        assert!(
            ids.contains(&"missing_fn"),
            "the backticked lie must be found: {ids:?}"
        );
        assert!(
            ids.contains(&"defines") && ids.contains(&"contains"),
            "enumeration lies must be found (N8-class): {ids:?}"
        );
        assert!(
            !ids.contains(&"hot_target"),
            "a verified name must NOT be a finding: {ids:?}"
        );
        assert!(
            !ids.contains(&"calls") && !ids.contains(&"uses"),
            "real relation types verify: {ids:?}"
        );
        assert!(
            !ids.contains(&"review"),
            "a paren with < 2 commas is prose noise, skipped: {ids:?}"
        );
        // Rank order: severity_rank non-decreasing (HIGH before MEDIUM).
        let ranks: Vec<u8> = report
            .findings
            .iter()
            .map(|f| severity_rank(f.severity))
            .collect();
        assert!(
            ranks.windows(2).all(|w| w[0] <= w[1]),
            "findings must be rank-sorted: {ranks:?}"
        );
        assert!(report.findings[0].file.contains("docs.rs"));
    }

    /// M14 (2026-11-19): the DEFAULT surface must read problems. A default
    /// that scans files without doc lines reports "0 findings" and looks
    /// healthy — the measured bug was exactly that (src/lib.rs existed,
    /// carried neither /// nor //!, and the scan said nothing).
    #[test]
    fn default_surface_scans_src_and_is_never_vacuously_empty() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src/core")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn nothing_documented() {}\n").unwrap();
        std::fs::write(
            root.join("src/core/documented.rs"),
            "//! This header claims `ghost_symbol` exists.\npub fn real() {}\n",
        )
        .unwrap();

        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        migrate_connection(&conn).unwrap();
        let opts = CodeIndexOptions::default();
        refresh(&mut conn, root, &opts).unwrap();

        // No `files`: the default walk must find BOTH files under src/,
        // not just the crate root (which has no doc lines here).
        let report = claim_scan(&conn, root, &[]).unwrap();
        assert_eq!(
            report.sources_scanned, 2,
            "default must walk every .rs under src/: {report:?}"
        );
        assert!(
            report.claims_total > 0,
            "a documented file in scope means claims > 0: {report:?}"
        );
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.identifier == "ghost_symbol"),
            "the lie in a nested file must be found by the default walk: {:?}",
            report.findings
        );
    }
}
