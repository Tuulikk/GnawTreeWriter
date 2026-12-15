//! code-index SQLite store — Phase 1 of `docs/CODE_INDEX_SQLITE_DESIGN.md`
//! (review 2026-11-02 decisions baked in).
//!
//! WHY: the committed markdown is a projection, not a query surface. The DB
//! (`.gnawtreewriter_ai/code_index.db`, gitignored) is the per-clone machine
//! layer: incremental upserts (parse only changed files) and a render path
//! byte-identical to the direct one (tested invariant, decision #5).
//!
//! Ownership rules that keep it honest:
//! - only `refresh` (via `--db`) creates the DB; other components may only
//!   open an existing one (decision #8);
//! - recovery deletes `db` + `-wal` + `-shm` and is surfaced as a notice,
//!   never silent (decision #3);
//! - reuse requires GENERATION identity, not just content (decision #1):
//!   extractor version and population (extensions) are part of the key,
//!   presentation options are not.

use crate::core::code_index::{
    canonical_rel_path, extract_items, git_facts, render_doc, CodeIndexOptions, FileIndex,
    IndexItem,
};
use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Bump on ANY change to item extraction output — part of the generation
/// key, so stale rows never survive an extractor change silently.
/// Bumped to 3 (2026-11-10): the RESOLUTION RULE changed — cross-file METHOD
/// targets are no longer resolved by name uniqueness (they were fabricated:
/// `clone`/`len`/`is_empty`/`get` are "unique" only because std is not
/// indexed). The version is part of `generation_key`, so existing stores
/// rebuild instead of keeping the old, confidently-wrong edges.
/// Bumped to 4 (2026-11-12): ENTITY EXTRACTION now recurses into inline
/// `mod x { ... }` bodies. Without the bump a fix like that looks ineffective:
/// this repo's src/mcp/mod.rs (4 387 lines inside `pub mod mcp_server`) kept
/// its single entity because the file itself had not changed, so the
/// incremental refresh never re-parsed it. Measured after a real rebuild:
/// that file 1 → 102 entities, entities overall 2 882 → 3 412, matched sources
/// 16 686 → 22 526, `function_scope_unmatched` 6 773 → 1 331 (−80 %).
/// Honest side effect: `calls` resolution_rate 0.102 → 0.124 is NOT the whole
/// story — more entity names also create more ambiguity, so resolution can
/// move either way; the local-candidate denominator in `--coverage` is the
/// number to read.
/// Bumped 4 → 5 (2026-11-28): import targets are now EXPANDED into names
/// (`use a::{B, C}` -> `a::B`, `a::C`) instead of storing the raw line. Without this bump
/// the incremental refresh would reuse every unchanged file and the fix would be
/// indistinguishable from no fix — measured that day: a refresh after the code change
/// re-parsed only 3 of 217 files.
/// Bumped 5 → 6 (2026-11-28): relations now store `call_form` (identifier / qualified /
/// method / macro). Without the bump the incremental refresh reuses every unchanged file
/// and the new column stays empty, so a bare method name (`x.unwrap()`) would keep being
/// counted as `unresolved_plain_name` — which is exactly the misclassification this bump
/// makes visible.
pub const EXTRACTOR_VERSION: &str = "7";

const SCHEMA_VERSION: i32 = 4;
const BUSY_TIMEOUT_MS: u64 = 5000;

const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS files (
    path TEXT PRIMARY KEY,
    hash TEXT NOT NULL,
    lines INTEGER NOT NULL,
    warning TEXT,
    parsed_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS items (
    id INTEGER PRIMARY KEY,
    file TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE,
    parent_id INTEGER REFERENCES items(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    signature TEXT NOT NULL,
    line INTEGER NOT NULL,
    node_path TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_items_file ON items(file);
CREATE TABLE IF NOT EXISTS staleness_queue (
    file TEXT PRIMARY KEY,
    reason TEXT NOT NULL,
    from_rev TEXT,
    queued_by TEXT,
    queued_at INTEGER NOT NULL
);
"#;

/// Schema v2 (T6 + Phase 3 foundation): knowledge-graph tables born in the
/// SAME db (consolidation rule — never a fifth index family). Relations
/// carry the honest target split: to_name always, to_id only on unique
/// resolution (FK-enforced); unresolved targets aggregate into symbols.
/// entities mirror the canonical gtw ids (qualified methods, #N suffix).
const SCHEMA_V2: &str = r#"
CREATE TABLE IF NOT EXISTS entities (
    id TEXT PRIMARY KEY,
    file TEXT NOT NULL,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    line INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_entities_file ON entities(file);
CREATE TABLE IF NOT EXISTS relations (
    id INTEGER PRIMARY KEY,
    from_id TEXT NOT NULL,
    to_name TEXT NOT NULL,
    to_id TEXT,
    relation_type TEXT NOT NULL,
    line INTEGER NOT NULL,
    file TEXT NOT NULL,
    -- HOW the callee was written: identifier | qualified | method | macro | '' (non-call).
    -- Added 2026-11-28 because a bare METHOD name (`x.unwrap()`) is not a project
    -- function, and classifying it as `unresolved_plain_name` inflated that class with
    -- targets that can never resolve. The extractor already knew the form; it was thrown
    -- away before reaching the table.
    call_form TEXT NOT NULL DEFAULT '',
    FOREIGN KEY(to_id) REFERENCES entities(id)
);
CREATE INDEX IF NOT EXISTS idx_relations_file ON relations(file);
CREATE TABLE IF NOT EXISTS symbols (
    name TEXT NOT NULL,
    file TEXT NOT NULL,
    external INTEGER NOT NULL DEFAULT 0,
    occurrences INTEGER NOT NULL,
    PRIMARY KEY (name, file)
);
"#;

/// Schema v3 (Phase 3 completion): entities carry the GTW dot-path so the
/// DB graph can serve definitions/from_path — the read_node chain
/// (code-index → read_node → edit_node) survives the JSON deprecation.
const SCHEMA_V3: &str = r#"
ALTER TABLE entities ADD COLUMN node_path TEXT NOT NULL DEFAULT '';
"#;

/// Identity scheme version (D2/D6, phase 2 lock 2026-11-10): the revision
/// delta KEY algorithm. Any change here is a HISTORY BREAK — the next
/// refresh starts a new baseline (old deltas keep their meaning only
/// under the scheme that wrote them). Third component of the generation
/// key, next to schema and extractor versions.
pub(crate) const IDENTITY_SCHEME_VERSION: &str = "1";

/// Schema v4 (phase 2, proposal D1/D5/D7-D9): revision history —
/// append-only revision chain + per-file versions + AGGREGATED deltas
/// (relation_key = from_entity|type|target_key with count_before/after
/// per D8; callsite anchors live in the before/after JSON). Additive:
/// existing tables untouched; PRAGMA user_version 3 -> 4.
const SCHEMA_V4: &str = r#"
CREATE TABLE IF NOT EXISTS index_revisions (
    id INTEGER PRIMARY KEY,
    parent_id INTEGER REFERENCES index_revisions(id),
    git_rev TEXT NOT NULL,
    dirty INTEGER NOT NULL,
    source TEXT NOT NULL,
    identity_scheme_version TEXT NOT NULL,
    generation_key TEXT NOT NULL,
    started_at INTEGER NOT NULL,
    completed_at INTEGER,
    status TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_revisions_parent ON index_revisions(parent_id);
CREATE TABLE IF NOT EXISTS revisions_tx_links (
    revision_id INTEGER NOT NULL REFERENCES index_revisions(id),
    transaction_id TEXT NOT NULL,
    PRIMARY KEY (revision_id, transaction_id)
);
CREATE TABLE IF NOT EXISTS file_versions (
    revision_id INTEGER NOT NULL REFERENCES index_revisions(id),
    path TEXT NOT NULL,
    before_hash TEXT,
    after_hash TEXT,
    parse_status TEXT NOT NULL,
    PRIMARY KEY (revision_id, path)
);
CREATE TABLE IF NOT EXISTS entity_changes (
    revision_id INTEGER NOT NULL REFERENCES index_revisions(id),
    entity_key TEXT NOT NULL,
    change_kind TEXT NOT NULL,
    before_json TEXT,
    after_json TEXT,
    PRIMARY KEY (revision_id, entity_key)
);
CREATE TABLE IF NOT EXISTS relation_changes (
    revision_id INTEGER NOT NULL REFERENCES index_revisions(id),
    relation_key TEXT NOT NULL,
    change_kind TEXT NOT NULL,
    count_before INTEGER NOT NULL DEFAULT 0,
    count_after INTEGER NOT NULL DEFAULT 0,
    before_json TEXT,
    after_json TEXT,
    resolution_status TEXT NOT NULL,
    PRIMARY KEY (revision_id, relation_key)
);
CREATE INDEX IF NOT EXISTS idx_relation_changes_key ON relation_changes(relation_key);
CREATE TABLE IF NOT EXISTS prose_annotations (
    id INTEGER PRIMARY KEY,
    anchor_kind TEXT NOT NULL,
    anchor_key TEXT NOT NULL,
    anchor_hash TEXT NOT NULL,
    body TEXT NOT NULL,
    producer TEXT NOT NULL,
    model TEXT,
    language TEXT NOT NULL,
    revision_id INTEGER REFERENCES index_revisions(id),
    generated_at INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'fresh',
    invalid_reason TEXT,
    suggested_key TEXT,
    UNIQUE (anchor_kind, anchor_key, producer, language)
);
CREATE INDEX IF NOT EXISTS idx_prose_status ON prose_annotations(status);
"#;

pub struct RefreshStats {
    pub files_total: usize,
    /// Files the walk SAW but the extension filter dropped, per extension
    /// (config/doc formats outside the structural registry). Persisted to
    /// meta so every query answer can state what "complete" is complete
    /// OVER - a 0-hit answer with 14 excluded files reads differently than
    /// one with none (M14: absence must be visible, never silent).
    pub excluded_by_extension: BTreeMap<String, usize>,
    pub files_parsed: usize,
    pub files_reused: usize,
    pub files_removed: usize,
    /// Full rebuild happened (generation change or corruption recovery).
    pub full_rebuild: bool,
    /// Aggregated relation deltas this refresh produced, ready to be written
    /// into `relation_changes` under the revision that `record_revision` creates.
    ///
    /// Carried here rather than written inline because the revision id does not
    /// exist yet at refresh time (the revision row is created afterwards). The
    /// proposal called this the "single-tx wrap"; this is the cheap half of it:
    /// the PRE-refresh state is captured while it is still in scope, and the
    /// AFTER state is read once the cross-file resolution pass has run.
    pub relation_deltas: Vec<RelationDelta>,
}

/// One aggregated relation delta: `(from_id, relation_type, to_name)` with the
/// occurrence count on each side.
///
/// Granularity follows `docs/CODE_INDEX_RELATION_HISTORY_PROPOSAL.md` (D1):
/// the unit is the AGGREGATE, not the callsite — otherwise "two calls to the
/// same target became one" would look like nothing happened. `count_changed`
/// is therefore a real change kind even though the edge still exists (D8).
#[derive(Debug, Clone, Serialize)]
pub struct RelationDelta {
    /// File the relation rows belong to (the source file).
    pub file: String,
    /// `from_id|relation_type|to_name` — `to_id` is excluded on purpose:
    /// resolution is derived and may flip without the edge changing.
    pub relation_key: String,
    /// `added` | `removed` | `count_changed`
    pub change_kind: String,
    pub count_before: i64,
    pub count_after: i64,
    pub before_json: Option<String>,
    pub after_json: Option<String>,
    /// `resolved` | `unresolved` | `mixed` for the side that exists.
    pub resolution_status: String,
}

pub struct DbRun {
    pub doc: String,
    pub stats: RefreshStats,
    /// stderr lines (root normalization, recovery mirror) — operational
    /// context. The artifact body carries only content-relevant notices
    /// (recovery), keeping the committed projection gate-stable
    /// (decisions #3, #10).
    pub notices: Vec<String>,
}

pub fn db_path(root: &Path) -> PathBuf {
    root.join(".gnawtreewriter_ai").join("code_index.db")
}

/// Resolve the index root: git toplevel when `root` is inside a work tree —
/// one clone, one DB, same population as the committed markdown
/// (decision #10). No git: the walked root as-is.
pub fn resolve_index_root(root: &Path) -> PathBuf {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success());
    match out {
        Some(o) => {
            let top = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if top.is_empty() {
                root.to_path_buf()
            } else {
                PathBuf::from(top)
            }
        }
        None => root.to_path_buf(),
    }
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

fn open_and_migrate(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    migrate_connection(&conn)?;
    Ok(conn)
}

/// Schema setup shared by the file-backed open path and in-memory test
/// connections — one DDL truth for both (the coverage tests reuse the
/// exact production schema, not a copy).
pub(crate) fn migrate_connection(conn: &Connection) -> Result<()> {
    let v: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if v > SCHEMA_VERSION {
        anyhow::bail!(
            "code-index DB schema v{} is newer than this binary supports (v{}) — upgrade gnawtreewriter",
            v,
            SCHEMA_VERSION
        );
    }
    if v < 1 {
        conn.execute_batch(SCHEMA_V1)?;
    }
    if v < 2 {
        conn.execute_batch(SCHEMA_V2)?;
    }
    if v < 3 {
        // ALTER is NOT idempotent — stays version-gated (duplicate column
        // would abort otherwise).
        conn.execute_batch(SCHEMA_V3)?;
    }
    if v < 4 {
        conn.execute_batch(SCHEMA_V4)?;
    }
    // Phase 2 lock 7 correction (2026-11-10): CREATE-only batches are
    // idempotent (CREATE ... IF NOT EXISTS), so they run on EVERY open —
    // a store already at v4 that predates a later additive table (e.g.
    // prose_annotations, committed mid-increment by a commit-hook refresh
    // with an older binary) heals here instead of erroring downstream.
    conn.execute_batch(SCHEMA_V4)?;
    repair_prose_columns(conn)?;
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    Ok(())
}

/// Additive-column repair for pre-release v4 stores that carried the
/// prose table before later columns existed (0 rows, unreleased schema —
/// ALTER with DEFAULT is safe). Idempotent by PRAGMA table_info check.
fn repair_prose_columns(conn: &Connection) -> Result<()> {
    let exists: bool = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'prose_annotations'",
            [],
            |r| r.get::<_, i64>(0).map(|c| c > 0),
        )
        .unwrap_or(false);
    if !exists {
        return Ok(());
    }
    let cols: Vec<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(prose_annotations)")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
        rows.flatten().collect()
    };
    if !cols.iter().any(|c| c == "anchor_name") {
        conn.execute(
            "ALTER TABLE prose_annotations ADD COLUMN anchor_name TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    if !cols.iter().any(|c| c == "suggested_key") {
        conn.execute(
            "ALTER TABLE prose_annotations ADD COLUMN suggested_key TEXT",
            [],
        )?;
    }
    if !cols.iter().any(|c| c == "invalid_reason") {
        conn.execute(
            "ALTER TABLE prose_annotations ADD COLUMN invalid_reason TEXT",
            [],
        )?;
    }

    // relations.call_form (2026-11-28): additive column for the call form. `CREATE TABLE
    // IF NOT EXISTS` does not touch an existing table, so an existing store needs this or
    // the insert fails with "no column named call_form" — measured on this repo's store.
    let rel_cols: Vec<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(relations)")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
        rows.flatten().collect()
    };
    if !rel_cols.is_empty() && !rel_cols.iter().any(|c| c == "call_form") {
        conn.execute(
            "ALTER TABLE relations ADD COLUMN call_form TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    Ok(())
}

/// Open the DB, or on corruption rebuild from scratch. Recovery removes
/// `db` + `-wal` + `-shm` (decision #3); the flag lets callers surface it.
pub fn open_or_recreate(root: &Path) -> Result<(Connection, bool)> {
    let path = db_path(root);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).context("creating .gnawtreewriter_ai")?;
    }
    match open_and_migrate(&path) {
        Ok(conn) => Ok((conn, false)),
        Err(first) => {
            for p in [path.clone(), sidecar(&path, "-wal"), sidecar(&path, "-shm")] {
                let _ = std::fs::remove_file(&p);
            }
            let conn = open_and_migrate(&path).with_context(|| {
                format!("re-initializing code-index DB after corruption (first error: {first:#})")
            })?;
            Ok((conn, true))
        }
    }
}

/// Open an EXISTING store — never creates it (decision #8: only refresh
/// may create). For query/doctor paths.
/// Open an EXISTING store — never creates it (decision #8: only refresh
/// may create). For query/doctor paths.
///
/// HEALS, TOO. A store written by an older binary can predate an additive column
/// the current queries require (`relations.call_form`, added 2026-11-28). The
/// write path healed such a store via [`migrate_connection`]; the read path did
/// not, so a plain `--coverage` answered with the raw SQL error
/// "no such column: call_form" instead of data — reported 2026-11-30 by
/// GnawRelay after direct CLI use on their own repo.
///
/// Healing an EXISTING store's schema is not "creating" — decision #8 governs
/// creating the FILE, which `path.exists()` above still guards. And the project
/// already heals on every open (SCHEMA_V4 is idempotent and runs unconditionally
/// in [`migrate_connection`]); this only makes the read path agree with the
/// write path, so no tool answers with an SQL fragment.
pub fn open_existing(root: &Path) -> Result<Connection> {
    let path = db_path(root);
    if !path.exists() {
        // NAME THE CALLER'S OWN TOOL, NOT ONLY THE CLI.
        //
        // Measured 2026-11-29 through the MCP surface: this said "run
        // `code-index --db` (refresh) first". A consumer that reached it over MCP
        // does have a way to fix it without leaving the session —
        // `code_index {"mode":"refresh"}` — but the error named only the CLI, so
        // both GnawRelay and Motor2 concluded that structure search was
        // UNAVAILABLE to them until someone rebuilt the binary. It was available;
        // the recovery hint was pointed at the wrong surface.
        //
        // An error is read by whoever hit it, so it must offer the recovery path
        // on the surface they are actually using, and say which of the two
        // surfaces the store belongs to (it is per-clone, not global).
        anyhow::bail!(
            "no code-index store at {} — create it first:\n  \
             MCP:  code_index {{\"mode\":\"refresh\"}}\n  \
             CLI:  gnawtreewriter code-index --db\n\
             The store is PER CLONE (under .gnawtreewriter_ai/), so an index built \
             in another checkout does not answer here. Read-only tools that need no \
             store and work right now: get_skeleton, list_nodes, locate, read_node, \
             search_nodes.",
            path.display()
        );
    }
    let conn = Connection::open(&path)?;
    conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
    let v: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if v > SCHEMA_VERSION {
        anyhow::bail!(
            "code-index DB schema v{} is newer than this binary (v{}) — upgrade gnawtreewriter",
            v,
            SCHEMA_VERSION
        );
    }
    // Same migration the write path runs. Idempotent (version-gated batches plus
    // additive-column repair), so a current store is untouched and an older one
    // catches up instead of failing mid-query.
    migrate_connection(&conn)?;
    Ok(conn)
}

/// Doctor-facing store summary (read-only). None when no store exists.
#[derive(Debug)]
pub struct StoreStatus {
    pub last_refresh_rev: Option<String>,
    pub queued: usize,
    pub files: usize,
}

/// Read the store status; None when there is no store. Never creates one.
pub fn store_status(root: &Path) -> Option<StoreStatus> {
    let conn = open_existing(root).ok()?;
    let last_refresh_rev = meta_get(&conn, "last_refresh_rev").ok().flatten();
    let queued = conn
        .query_row("SELECT COUNT(*) FROM staleness_queue", [], |r| {
            r.get::<_, i64>(0)
        })
        .ok()? as usize;
    let files = conn
        .query_row("SELECT COUNT(*) FROM files", [], |r| r.get::<_, i64>(0))
        .ok()? as usize;
    Some(StoreStatus {
        last_refresh_rev,
        queued,
        files,
    })
}

/// Action-key (decision #1): identity of everything that affects extraction.
/// Presentation options (max_sig, json, output) are deliberately absent —
/// signatures are stored untruncated and truncated at render.
/// True when the store was written by a HIGHER extractor version than this
/// binary. Non-numeric versions never compare — no false refusals.
fn store_is_newer(store: &str, mine: &str) -> bool {
    match (store.trim().parse::<u32>(), mine.trim().parse::<u32>()) {
        (Ok(s), Ok(m)) => s > m,
        _ => false,
    }
}

fn generation_key(opts: &CodeIndexOptions) -> String {
    let mut exts = opts.extensions.clone();
    exts.sort();
    exts.dedup();
    // Exclusions change STORE POPULATION (which files exist here), so they
    // belong in the key — a new exclusion forces one honest full rebuild
    // instead of leaving artifact rows behind (2026-12-15).
    let mut excludes = opts
        .exclude_paths
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect::<Vec<_>>();
    excludes.sort();
    excludes.dedup();
    let raw = format!(
        "{SCHEMA_VERSION}|{EXTRACTOR_VERSION}|{IDENTITY_SCHEME_VERSION}|{}|{}",
        exts.join(","),
        excludes.join(";")
    );
    format!("{:x}", md5::compute(raw.as_bytes()))
}

fn meta_get(conn: &Connection, key: &str) -> Result<Option<String>> {
    let mut stmt = conn.prepare("SELECT value FROM meta WHERE key = ?1")?;
    let mut rows = stmt.query(params![key])?;
    Ok(match rows.next()? {
        Some(row) => Some(row.get(0)?),
        None => None,
    })
}

/// The last refresh's excluded-file counts per extension (meta key written
/// by [`refresh`]). None when no refresh has run yet. Query answers surface
/// this so "complete" never hides a filter.
pub fn excluded_by_extension(conn: &Connection) -> Result<Option<String>> {
    meta_get(conn, "excluded_by_extension")
}

fn meta_set(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = ?2",
        params![key, value],
    )?;
    Ok(())
}

/// Replace one file's rows atomically (files row + item rows, cascades
/// clean the old ones).
fn upsert_file(
    conn: &mut Connection,
    rel: &str,
    hash: &str,
    lines: usize,
    warning: Option<&str>,
    items: &[IndexItem],
    now: i64,
) -> Result<()> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM files WHERE path = ?1", params![rel])?;
    tx.execute(
        "INSERT INTO files (path, hash, lines, warning, parsed_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![rel, hash, lines, warning, now],
    )?;
    {
        let mut top = tx.prepare(
            "INSERT INTO items (file, parent_id, kind, name, signature, line, node_path)
             VALUES (?1, NULL, ?2, ?3, ?4, ?5, ?6)",
        )?;
        let mut child = tx.prepare(
            "INSERT INTO items (file, parent_id, kind, name, signature, line, node_path)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for item in items {
            top.execute(params![
                rel,
                item.category,
                item.name,
                item.sig,
                item.line as i64,
                item.node_path
            ])?;
            let parent_id = tx.last_insert_rowid();
            for m in &item.methods {
                child.execute(params![
                    rel,
                    parent_id,
                    m.category,
                    m.name,
                    m.sig,
                    m.line as i64,
                    m.node_path
                ])?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

/// Aggregated edges of ONE file: `relation_key -> (count, resolved_count)`.
/// Same key the delta rows use, so before/after can be compared as sets.
fn agg_relations(conn: &Connection, file: &str) -> Result<BTreeMap<String, (i64, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT from_id || '|' || relation_type || '|' || to_name,
                COUNT(*), COALESCE(SUM(to_id IS NOT NULL), 0)
         FROM relations WHERE file = ?1
         GROUP BY from_id, relation_type, to_name",
    )?;
    let rows = stmt.query_map(params![file], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
        ))
    })?;
    let mut out = BTreeMap::new();
    for row in rows {
        let (k, count, resolved) = row?;
        out.insert(k, (count, resolved));
    }
    Ok(out)
}

fn resolution_of(resolved: i64, count: i64) -> &'static str {
    if resolved == 0 {
        "unresolved"
    } else if resolved == count {
        "resolved"
    } else {
        "mixed"
    }
}

/// Diff two aggregated states into delta rows.
fn diff_relations(
    file: &str,
    before: &BTreeMap<String, (i64, i64)>,
    after: &BTreeMap<String, (i64, i64)>,
) -> Vec<RelationDelta> {
    let empty: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    let b = if before.is_empty() { &empty } else { before };
    let a = if after.is_empty() { &empty } else { after };
    let mut keys: BTreeSet<&String> = BTreeSet::new();
    keys.extend(b.keys());
    keys.extend(a.keys());

    let mut out = Vec::new();
    for key in keys {
        let (cb, rb) = b.get(key).copied().unwrap_or((0, 0));
        let (ca, ra) = a.get(key).copied().unwrap_or((0, 0));
        if cb == 0 && ca == 0 {
            continue;
        }
        let kind = if cb == 0 {
            "added"
        } else if ca == 0 {
            "removed"
        } else if cb != ca {
            "count_changed"
        } else {
            // Existence AND count identical: not a delta. A resolution flip is
            // recorded on the row that does exist rather than as its own change
            // — otherwise every new entity would flood the log with
            // "nothing changed but now it resolves".
            continue;
        };
        let (rc, cc) = if ca > 0 { (ra, ca) } else { (rb, cb) };
        out.push(RelationDelta {
            file: file.to_string(),
            relation_key: key.clone(),
            change_kind: kind.to_string(),
            count_before: cb,
            count_after: ca,
            before_json: if cb > 0 {
                Some(format!("{{\"count\":{cb},\"resolved\":{rb}}}"))
            } else {
                None
            },
            after_json: if ca > 0 {
                Some(format!("{{\"count\":{ca},\"resolved\":{ra}}}"))
            } else {
                None
            },
            resolution_status: resolution_of(rc, cc).to_string(),
        });
    }
    out
}

/// Incremental refresh: parse only files whose content hash changed (or
/// everything, on generation change). Rows for removed files are deleted.
/// The staleness queue drains on success (decision #8). `meta` is written
/// LAST so an aborted refresh heals on the next run (decision #7).
pub fn refresh(
    conn: &mut Connection,
    root: &Path,
    opts: &CodeIndexOptions,
) -> Result<RefreshStats> {
    // ANTI-DOWNGRADE (2026-11-10): a binary OLDER than the store must not
    // rewrite it. Measured failure: the post-commit hook ran an installed
    // 0.24.0 (extractor v2) and silently rebuilt a v3 store, reinstating the
    // fabricated cross-file method edges that v3 exists to remove — a
    // confident regression written to disk by a stale binary. A stale index is
    // recoverable; a stale rewrite is not, so refuse and say how to fix it.
    if let Some(store_ver) = meta_get(conn, "extractor_version")? {
        if store_is_newer(&store_ver, EXTRACTOR_VERSION) {
            anyhow::bail!(
                "code-index store was built by a NEWER gnawtreewriter \
                 (extractor v{store_ver}, this binary is v{EXTRACTOR_VERSION}) — \
                 rebuild this source (`cargo install --path .`) instead of \
                 downgrading the store"
            );
        }
    }
    let want = generation_key(opts);
    let full_rebuild = meta_get(conn, "generation_key")?.as_deref() != Some(want.as_str());
    if full_rebuild {
        // Planned full re-upsert (generation changed). Rows are replaced per
        // file anyway; meta keeps the old generation until the pass
        // completes, so a mid-run abort is detected and healed next time.
        conn.execute("DELETE FROM staleness_queue", [])?;
        conn.execute("DELETE FROM relations", [])?;
        conn.execute("DELETE FROM entities", [])?;
        conn.execute("DELETE FROM symbols", [])?;
        conn.execute("DELETE FROM files", [])?;
    }

    let exts: Vec<&str> = opts.extensions.iter().map(|s| s.as_str()).collect();
    let mut files = crate::core::file_walker::walk_source_files_filtered(root, &exts);
    if files.is_empty() {
        // A directory can legitimately end up with no source files when the
        // last one is deleted — and then the rows for the deleted files must
        // still be pruned, or the store keeps describing files that no longer
        // exist (found 2026-11-19 via the prose layer: a claim first went
        // `stale` and could never reach `invalid`, because `files` still held
        // the vanished path). Refuse only when the store is empty too: that
        // really is a wrong root.
        let known_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
            .unwrap_or(0);
        if known_rows == 0 {
            anyhow::bail!(
                "no source files found under {} (extensions: {}) — wrong root?",
                root.display(),
                exts.join(",")
            );
        }
        // Falling through prunes every stale row below; `current` stays empty.
    }
    files.sort();

    // SELF-EXCLUSION (2026-12-15): same rule as the direct render, so both
    // surfaces agree byte-for-byte — the artifact never enters the store.
    let exclusions = crate::core::code_index::artifact_exclusions(root, opts);
    files.retain(|p| !crate::core::code_index::path_is_excluded(p, &exclusions));

    // HONEST COVERAGE (2026-12-02): one extra walk is cheap at refresh time
    // and buys the answer's denominator its full context - which files exist
    // under the root but are NOT in this store, named per extension.
    let mut excluded_by_extension: BTreeMap<String, usize> = BTreeMap::new();
    for seen in crate::core::file_walker::walk_source_files(root) {
        // The artifact is excluded BY DESIGN, not by extension — count it in
        // neither the store nor the honest-coverage denominator.
        if crate::core::code_index::path_is_excluded(&seen, &exclusions) {
            continue;
        }
        let ext = seen
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if ext.is_empty() || exts.iter().any(|e| e.eq_ignore_ascii_case(&ext)) {
            continue;
        }
        *excluded_by_extension.entry(ext).or_insert(0) += 1;
    }

    let known: BTreeMap<String, String> = {
        let mut stmt = conn.prepare("SELECT path, hash FROM files")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut m = BTreeMap::new();
        for row in rows {
            let (p, h) = row?;
            m.insert(p, h);
        }
        m
    };

    let now = chrono::Utc::now().timestamp();
    let (rev, _dirty) = git_facts(root);

    let mut stats = RefreshStats {
        files_total: files.len(),
        files_parsed: 0,
        files_reused: 0,
        files_removed: 0,
        excluded_by_extension,
        full_rebuild,
        relation_deltas: Vec::new(),
    };

    // Pre-refresh edge sets per touched file. Captured HERE because the
    // per-file upsert below deletes the old rows — after that the "before"
    // state is gone, and a delta without a before-image is not history.
    let mut before_sets: BTreeMap<String, BTreeMap<String, (i64, i64)>> = BTreeMap::new();

    let mut current: HashSet<String> = HashSet::new();
    for path in &files {
        let rel = canonical_rel_path(root, path);
        current.insert(rel.clone());
        let source =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let hash = format!("{:x}", md5::compute(source.as_bytes()));
        if !full_rebuild && known.get(&rel).map(String::as_str) == Some(hash.as_str()) {
            stats.files_reused += 1;
            continue;
        }
        let parser = crate::parser::get_parser(path)?;
        // Lenient parse — same READ-path discipline as the direct generator.
        let (res, warning) = parser.parse_lenient(&source);
        let tree = res.with_context(|| format!("parsing {}", path.display()))?;
        let warning_line = warning.map(|w| format!("{rel} ({} @ line {})", w.message, w.line));
        let lines = source.lines().count();
        let items = extract_items(&tree);
        upsert_file(
            conn,
            &rel,
            &hash,
            lines,
            warning_line.as_deref(),
            &items,
            now,
        )?;
        // T6/Phase 3: the knowledge graph rides the same parse — entities
        // + relations stored per file (same-file resolution inline; the
        // cross-file pass runs after the loop).
        let ent_index =
            crate::core::index_entities::extract_entities_from_tree(&tree, &source, &rel, true);
        let mut rel_index =
            crate::core::index_relations::extract_relations_from_tree(&tree, &source, &rel);
        crate::core::index_relations::resolve_relations(
            &mut rel_index.relations,
            &ent_index.entities,
        );
        before_sets.insert(rel.clone(), agg_relations(conn, &rel)?);
        store_entities_relations(conn, &rel, &ent_index.entities, &rel_index.relations)?;
        stats.files_parsed += 1;
    }

    for old in known.keys() {
        if !current.contains(old) {
            // Capture the removed file's edges before they are dropped: a
            // deleted file's relations are the clearest delta there is.
            before_sets.insert(old.clone(), agg_relations(conn, old)?);
            // Null out cross-file references BEFORE dropping the file's
            // entities (FK order), then clean all three tables — removed
            // files must not leak rows.
            conn.execute(
                "UPDATE relations SET to_id = NULL WHERE to_id IN (SELECT id FROM entities WHERE file = ?1)",
                params![old],
            )?;
            conn.execute("DELETE FROM relations WHERE file = ?1", params![old])?;
            conn.execute("DELETE FROM entities WHERE file = ?1", params![old])?;
            conn.execute("DELETE FROM files WHERE path = ?1", params![old])?;
            stats.files_removed += 1;
        }
    }

    // Recheck all relation targets against the full entity set, including
    // callers reused from unchanged files. Remaining NULL targets become symbols.
    resolve_unresolved_in_db(conn)?;

    // Deltas are computed AFTER the cross-file pass: before that, `to_id` is
    // still NULL for every cross-file edge, and "resolved" would be a lie.
    for (file, before) in &before_sets {
        let after = agg_relations(conn, file)?;
        stats
            .relation_deltas
            .extend(diff_relations(file, before, &after));
    }
    conn.execute("DELETE FROM symbols", [])?;
    conn.execute_batch(
        "INSERT INTO symbols (name, file, external, occurrences)
         SELECT to_name, file, (to_name GLOB '*::*'), COUNT(*)
         FROM relations WHERE to_id IS NULL
         GROUP BY to_name, file;",
    )?;
    // A completed refresh leaves nothing stale: every walked file is fresh.
    conn.execute("DELETE FROM staleness_queue", [])?;
    // Leave a checkpointed file behind so read-only consumers (mode=ro)
    // see a clean DB (decision #13). Best-effort.
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    meta_set(
        conn,
        "excluded_by_extension",
        &serde_json::to_string(&stats.excluded_by_extension)?,
    )?;
    meta_set(conn, "generation_key", &want)?;
    meta_set(conn, "extractor_version", EXTRACTOR_VERSION)?;
    meta_set(conn, "schema_version", &SCHEMA_VERSION.to_string())?;
    meta_set(conn, "gtw_version", env!("CARGO_PKG_VERSION"))?;
    meta_set(conn, "last_refresh_rev", &rev)?;
    meta_set(conn, "last_refresh_at", &chrono::Utc::now().to_rfc3339())?;
    Ok(stats)
}

/// Phase 2 skeleton (D5 lock (a)): record one COMPLETED revision — the
/// chain (parent = previous completed revision), git facts, identity
/// scheme version and per-file snapshots (after-only at this scaffolding
/// stage; before/after deltas arrive with the single-tx wrap where the
/// pre-refresh state is naturally in scope). Failed refreshes record
/// nothing yet — the dedicated failure path lands with the wrap.
pub(crate) fn record_revision(
    conn: &mut Connection,
    root: &Path,
    source: &str,
    deltas: &[RelationDelta],
) -> Result<i64> {
    let (rev, dirty) = git_facts(root);
    let now = chrono::Utc::now().timestamp();
    let gk = meta_get(conn, "generation_key")?.unwrap_or_default();
    let parent: Option<i64> = conn
        .query_row(
            "SELECT id FROM index_revisions WHERE status = 'completed' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .ok();
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO index_revisions (parent_id, git_rev, dirty, source, identity_scheme_version, generation_key, started_at, completed_at, status)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, 'completed')",
        params![parent, rev, dirty as i64, source, IDENTITY_SCHEME_VERSION, gk, now],
    )?;
    let rid = tx.last_insert_rowid();
    {
        // Relation history (the half that was scaffolding until now): the
        // proposal's D1 granularity — aggregated key with counts on both sides,
        // `to_id` excluded because resolution is derived.
        let mut stmt = tx.prepare(
            "INSERT OR REPLACE INTO relation_changes
                (revision_id, relation_key, change_kind, count_before, count_after,
                 before_json, after_json, resolution_status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        for d in deltas {
            stmt.execute(params![
                rid,
                d.relation_key,
                d.change_kind,
                d.count_before,
                d.count_after,
                d.before_json,
                d.after_json,
                d.resolution_status,
            ])?;
        }
    }
    {
        let mut stmt = tx.prepare(
            "INSERT INTO file_versions (revision_id, path, before_hash, after_hash, parse_status)
             SELECT ?1, path, NULL, hash,
                    CASE WHEN warning IS NULL THEN 'ok' ELSE 'warning' END
             FROM files",
        )?;
        stmt.execute(params![rid])?;
    }
    tx.commit()?;
    Ok(rid)
}

/// Phase 2 prose layer (optional enrichment, ROADMAP 2026-11-10): the
/// producer path — local model, agents or background tools write CLAIMS
/// here. The index owns only the FACTS about those claims (anchor + hash +
/// status); prose never gates anything. Upsert on
/// (anchor_kind, anchor_key, producer, language): re-generating the same
/// claim resets it to fresh.
#[allow(clippy::too_many_arguments)]
pub fn upsert_prose(
    conn: &mut Connection,
    anchor_kind: &str,
    anchor_key: &str,
    anchor_hash: &str,
    anchor_name: &str,
    body: &str,
    producer: &str,
    model: Option<&str>,
    language: &str,
    revision_id: Option<i64>,
) -> Result<()> {
    let now = chrono::Utc::now().timestamp();
    conn.execute(
        "INSERT INTO prose_annotations (anchor_kind, anchor_key, anchor_hash, anchor_name, body, producer, model, language, revision_id, generated_at, status)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'fresh')
         ON CONFLICT(anchor_kind, anchor_key, producer, language) DO UPDATE SET
           body = excluded.body, anchor_hash = excluded.anchor_hash,
           anchor_name = excluded.anchor_name, model = excluded.model,
           revision_id = excluded.revision_id, generated_at = excluded.generated_at,
           status = 'fresh', invalid_reason = NULL, suggested_key = NULL",
        params![anchor_kind, anchor_key, anchor_hash, anchor_name, body, producer, model, language, revision_id, now],
    )?;
    Ok(())
}

/// Deterministic freshness sweep (index-side FACTS about prose claims —
/// the user-facing semantics: stale = "ej färsk" (content moved, identity
/// kept), invalid = "ej gällande" (anchor provably gone)). Runs after each
/// completed revision. Reports, never gates.
pub(crate) fn sweep_prose_freshness(conn: &mut Connection) -> Result<()> {
    let rows: Vec<(i64, String, String, String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT id, anchor_kind, anchor_key, anchor_hash, anchor_name
             FROM prose_annotations WHERE status != 'invalid'",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
        rows.collect::<std::result::Result<_, _>>()?
    };
    // Owned strings — the successors lookup lives in a narrower scope than
    // the deferred updates (E0597 lesson: borrow the decision, own the data).
    let mut updates: Vec<(i64, &'static str, Option<String>, Option<String>)> = Vec::new();
    for (id, kind, key, anchor_hash, _anchor_name) in &rows {
        match kind.as_str() {
            "file" => {
                let h = conn.query_row(
                    "SELECT hash FROM files WHERE path = ?1",
                    params![key],
                    |r| r.get::<_, String>(0),
                );
                match h {
                    Ok(h) if h == *anchor_hash => {}
                    Ok(_) => {
                        updates.push((*id, "stale", Some("content_changed".to_string()), None))
                    }
                    Err(_) => {
                        updates.push((*id, "invalid", Some("anchor_removed".to_string()), None))
                    }
                }
            }
            "entity" => {
                let file = conn.query_row(
                    "SELECT file FROM entities WHERE id = ?1",
                    params![key],
                    |r| r.get::<_, String>(0),
                );
                match file {
                    Ok(f) => {
                        let h = conn.query_row(
                            "SELECT hash FROM files WHERE path = ?1",
                            params![f],
                            |r| r.get::<_, String>(0),
                        );
                        match h {
                            Ok(h) if h == *anchor_hash => {}
                            Ok(_) => updates.push((
                                *id,
                                "stale",
                                Some("content_changed".to_string()),
                                None,
                            )),
                            Err(_) => updates.push((
                                *id,
                                "stale",
                                Some("anchor_file_missing".to_string()),
                                None,
                            )),
                        }
                    }
                    Err(_) => {
                        // Anchor gone: a same-NAMED successor (bare name =
                        // last ':' segment of the id) becomes the suggested
                        // re-anchor when it is unique — never a guess.
                        let bare = key.rsplit(':').next().unwrap_or("");
                        let successors: Vec<String> = {
                            let mut stmt =
                                conn.prepare("SELECT id FROM entities WHERE name = ?1")?;
                            let rows = stmt.query_map(params![bare], |r| r.get::<_, String>(0))?;
                            rows.flatten().collect()
                        };
                        if successors.len() == 1 {
                            updates.push((
                                *id,
                                "invalid",
                                Some("anchor_removed".to_string()),
                                Some(successors[0].clone()),
                            ));
                        } else {
                            updates.push((
                                *id,
                                "invalid",
                                Some("anchor_removed".to_string()),
                                None,
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    for (id, status, reason, suggested) in &updates {
        conn.execute(
            "UPDATE prose_annotations SET status = ?1, invalid_reason = ?2, suggested_key = ?3 WHERE id = ?4",
            params![status, reason, suggested, id],
        )?;
    }
    Ok(())
}

/// Load the stored index back into the shared render shape. Items come back
/// in line order; methods reattach to their parent row. Orphaned children
/// (impossible in practice — cascades prevent them) are promoted, never
/// dropped: an index that hides items lies.
/// Read the claims for one file (or all files when `path` is None).
///
/// The reader half of the prose layer. Claims are shown WITH their lifecycle
/// status and producer, never merged into facts — the display requirement in
/// `docs/L2_MODEL_ASSISTED_CLASSIFICATION.md` §5 (ROADMAP: "never a gate").
pub fn load_prose(conn: &Connection, path: Option<&str>) -> Result<Vec<serde_json::Value>> {
    let sql = "SELECT anchor_kind, anchor_key, anchor_name, body, producer, model,
                      language, generated_at, status, invalid_reason, suggested_key
               FROM prose_annotations
               WHERE (?1 IS NULL OR anchor_key = ?1)
               ORDER BY anchor_key, producer, language";
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params![path], |r| {
        Ok(serde_json::json!({
            "anchor_kind": r.get::<_, String>(0)?,
            "anchor_key": r.get::<_, String>(1)?,
            "anchor_name": r.get::<_, String>(2)?,
            "body": r.get::<_, String>(3)?,
            "producer": r.get::<_, String>(4)?,
            "model": r.get::<_, Option<String>>(5)?,
            "language": r.get::<_, String>(6)?,
            "generated_at": r.get::<_, i64>(7)?,
            "status": r.get::<_, String>(8)?,
            "invalid_reason": r.get::<_, Option<String>>(9)?,
            "suggested_key": r.get::<_, Option<String>>(10)?,
        }))
    })?;
    Ok(rows.flatten().collect())
}

/// Current content hash for one file, straight from the store.
///
/// The anchor a claim binds to. Reading it from here (not recomputing) is the
/// point: a claim must go stale exactly when the STORE's view of the file
/// changes, or `sweep_prose_freshness` and the claim's own hash disagree.
pub fn file_hash(conn: &Connection, path: &str) -> Option<String> {
    conn.query_row(
        "SELECT hash FROM files WHERE path = ?1",
        params![path],
        |r| r.get::<_, String>(0),
    )
    .ok()
}

/// Aggregate prose counts for `--coverage` / `code_index` answers.
///
/// `no_producer` is the honest state that "0 claims" hides (M14 class): a store
/// with zero annotations either has no producer wired up, or a producer that
/// has not run. Those are different, and the answer must say which.
pub fn prose_summary(conn: &Connection, producer_available: bool) -> serde_json::Value {
    let mut fresh = 0i64;
    let mut stale = 0i64;
    let mut invalid = 0i64;
    if let Ok(mut stmt) =
        conn.prepare("SELECT status, COUNT(*) FROM prose_annotations GROUP BY status")
    {
        if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        {
            for (status, n) in rows.flatten() {
                match status.as_str() {
                    "fresh" => fresh = n,
                    "stale" => stale = n,
                    "invalid" => invalid = n,
                    _ => {}
                }
            }
        }
    }
    let total = fresh + stale + invalid;
    let state = if !producer_available {
        "no_producer"
    } else if total == 0 {
        "producer_available_nothing_written"
    } else {
        "populated"
    };
    serde_json::json!({
        "fresh": fresh,
        "stale": stale,
        "invalid": invalid,
        "total": total,
        // Never `0` alone: zero claims is a STATE, not a quality score.
        "state": state,
        "note": if producer_available {
            "claims are optional enrichment (ROADMAP: never a gate); stale/invalid are reported, never blocking"
        } else {
            "no producer is wired into this build — the table being empty is expected, not healthy"
        },
    })
}

pub(crate) fn load_index(conn: &Connection) -> Result<Vec<FileIndex>> {
    let mut stmt = conn.prepare(
        "SELECT f.path, f.lines, i.id, i.parent_id, i.kind, i.name, i.signature, i.line, i.node_path
         FROM files f
         LEFT JOIN items i ON i.file = f.path
         ORDER BY f.path, i.line",
    )?;
    // NULL-tolerant mapper: a file with zero items still produces one row
    // with all-NULL item columns (LEFT JOIN).
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, Option<i64>>(2)?,
            r.get::<_, Option<i64>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, Option<i64>>(7)?,
            r.get::<_, Option<String>>(8)?,
        ))
    })?;

    let mut out: Vec<FileIndex> = Vec::new();
    let mut by_file: HashMap<String, usize> = HashMap::new();
    let mut ids: HashMap<i64, (usize, usize)> = HashMap::new();
    for row in rows {
        let (path, lines, id, parent_id, kind, name, sig, line, node_path) = row?;
        let idx = match by_file.get(&path) {
            Some(i) => *i,
            None => {
                out.push(FileIndex {
                    path: path.clone(),
                    lines: lines as usize,
                    items: Vec::new(),
                });
                let idx = out.len() - 1;
                by_file.insert(path.clone(), idx);
                idx
            }
        };
        let Some(id) = id else { continue }; // LEFT JOIN: file with no items
        let item = IndexItem {
            category: kind.unwrap_or_default(),
            name: name.unwrap_or_default(),
            sig: sig.unwrap_or_default(),
            line: line.unwrap_or_default() as usize,
            node_path: node_path.unwrap_or_default(),
            methods: Vec::new(),
        };
        let target = match parent_id {
            None => None,
            Some(p) => ids.get(&p).copied(),
        };
        match target {
            Some((fi, ii)) => out[fi].items[ii].methods.push(item),
            None => {
                out[idx].items.push(item);
                ids.insert(id, (idx, out[idx].items.len() - 1));
            }
        }
    }
    Ok(out)
}

fn load_warnings(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt =
        conn.prepare("SELECT warning FROM files WHERE warning IS NOT NULL ORDER BY path")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Render the projection from the DB — byte-identical to the direct path
/// modulo stamp lines (tested invariant, decision #5).
pub fn render(
    conn: &Connection,
    root: &Path,
    opts: &CodeIndexOptions,
    notices: &[String],
) -> Result<String> {
    let indexed = load_index(conn)?;
    let warned = load_warnings(conn)?;
    let (rev, dirty) = git_facts(root);
    render_doc(&indexed, &warned, &rev, dirty, opts, root, notices)
}

/// The `--db` code path: resolve root, open (recovering if needed),
/// refresh incrementally, render from the store.
pub fn generate_with_db(root: &Path, opts: &CodeIndexOptions) -> Result<DbRun> {
    let index_root = resolve_index_root(root);
    // stderr notices: operational context (never in the artifact — the
    // committed body must stay byte-stable for the --check gate).
    let mut notices = Vec::new();
    // artifact notices: content-relevant events (surface in the body).
    let mut artifact_notices = Vec::new();
    if index_root != root {
        notices.push(format!(
            "indexroten normaliserad till git-toplevel: {}",
            index_root.display()
        ));
    }
    let (mut conn, recovered) = open_or_recreate(&index_root)?;
    if recovered {
        let line = format!(
            "index-databasen var korrupt — ombyggd {} UTC",
            chrono::Utc::now().format("%Y-%m-%d %H:%M")
        );
        artifact_notices.push(line.clone());
        notices.push(line);
    }
    let stats = refresh(&mut conn, &index_root, opts)?;
    // Phase 2: one revision row per completed refresh — the chain
    // (parent = previous completed), git facts, identity version. Source
    // via GTW_CODE_INDEX_SOURCE (git_hook sets it in the installed hook).
    let source =
        std::env::var("GTW_CODE_INDEX_SOURCE").unwrap_or_else(|_| "refresh_manual".to_string());
    if let Err(e) = record_revision(&mut conn, &index_root, &source, &stats.relation_deltas) {
        notices.push(format!("revisionspost kunde inte skrivas: {e:#}"));
    }
    // Freshness sweep after the revision: prose claims are facts-checked
    // against the NEW store state (fresh / stale / invalid — D9-family
    // semantics, reports never gates).
    if let Err(e) = sweep_prose_freshness(&mut conn) {
        notices.push(format!("prosa-färskhet kunde inte uppdateras: {e:#}"));
    }
    let doc = render(&conn, &index_root, opts, &artifact_notices)?;
    Ok(DbRun {
        doc,
        stats,
        notices,
    })
}

/// Store one file's entities + relations (T6/Phase 3). from_id is plain
/// text (synthetic callsite ids are not entity rows); the FK lives on
/// to_id only. Entities insert before relations so same-file to_ids
/// satisfy the FK inside the transaction.
fn store_entities_relations(
    conn: &mut Connection,
    rel: &str,
    entities: &[crate::core::index_entities::Entity],
    relations: &[crate::core::index_relations::Relation],
) -> Result<()> {
    let tx = conn.transaction()?;
    // Stale cross-file references first: this file's entities are about
    // to be replaced — other files' relations pointing at them lose
    // their to_id (the after-loop pass re-resolves them). FK has no
    // cascade by design: a relation row belongs to its caller file.
    tx.execute(
        "UPDATE relations SET to_id = NULL WHERE to_id IN (SELECT id FROM entities WHERE file = ?1)",
        params![rel],
    )?;
    tx.execute("DELETE FROM entities WHERE file = ?1", params![rel])?;
    tx.execute("DELETE FROM relations WHERE file = ?1", params![rel])?;
    {
        let mut ent = tx.prepare(
            "INSERT INTO entities (id, file, kind, name, line, node_path)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        fn flatten<'a>(
            e: &'a crate::core::index_entities::Entity,
            out: &mut Vec<(&'a str, &'a str, &'a str, i64, &'a str)>,
        ) {
            out.push((
                e.id.as_str(),
                e.entity_type.as_str(),
                e.name.as_str(),
                e.line as i64,
                e.path.as_str(),
            ));
            for c in &e.children {
                flatten(c, out);
            }
        }
        for e in entities {
            let mut rows = Vec::new();
            flatten(e, &mut rows);
            for (id, kind, name, line, node_path) in rows {
                ent.execute(params![id, rel, kind, name, line, node_path])?;
            }
        }
        let mut rels = tx.prepare(
            "INSERT INTO relations (from_id, to_name, to_id, relation_type, line, file, call_form)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for x in relations {
            rels.execute(params![
                x.from,
                x.to_name,
                x.to_id,
                x.relation_type,
                x.line as i64,
                rel,
                x.call_form
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Re-evaluate every relation against the full entity set. Same-file candidates
/// win; a unique cross-file candidate wins; ambiguous/external stay NULL.
fn resolve_unresolved_in_db(conn: &Connection) -> Result<()> {
    // Recheck every stored target against the current entity population.
    // A new competing definition can invalidate an already resolved edge
    // whose caller file was reused. Only write rows whose target changes.
    // Implements resolves against kind=trait only, as in the per-file pass.
    let mut by_name: std::collections::HashMap<String, Vec<(String, String, String)>> =
        Default::default();
    {
        let mut stmt = conn.prepare("SELECT name, file, id, kind FROM entities")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (name, file, id, kind) = row?;
            by_name.entry(name).or_default().push((file, id, kind));
        }
    }
    let mut stmt = conn.prepare("SELECT id, to_name, file, relation_type, to_id FROM relations")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<String>>(4)?,
        ))
    })?;
    let mut updates: Vec<(i64, Option<String>)> = Vec::new();
    for row in rows {
        let (rid, to_name, file, relation_type, previous) = row?;
        let bare = to_name.rsplit("::").next().unwrap_or(&to_name).to_string();
        let mut cands = by_name.get(&bare).cloned().unwrap_or_default();
        if to_name.contains("::") {
            if let Some(extra) = by_name.get(&to_name) {
                cands.extend(extra.clone());
            }
        }
        if relation_type == "implements" {
            cands.retain(|(_, _, kind)| kind == "trait");
        }
        let same_file: Vec<&(String, String, String)> =
            cands.iter().filter(|(f, _, _)| f == &file).collect();
        let pick = match (same_file.len(), cands.len()) {
            (1, _) => Some(same_file[0].1.clone()),
            (0, 1) => {
                // A globally "unique" METHOD name may actually refer to an
                // unindexed std or trait method. Do not fabricate that edge.
                if crate::core::index_relations::is_method_entity_id(&cands[0].1) {
                    None
                } else {
                    Some(cands[0].1.clone())
                }
            }
            _ => None,
        };
        if pick != previous {
            updates.push((rid, pick));
        }
    }
    for (rid, id) in &updates {
        conn.execute(
            "UPDATE relations SET to_id = ?1 WHERE id = ?2",
            params![id, rid],
        )?;
    }
    Ok(())
}

/// Phase 4: record an edit in the staleness queue — open-existing ONLY
/// (decision #8: the edit path never creates the store), best-effort
/// (errors swallowed: an edit must never fail because of bookkeeping).
/// One row per file (upsert, latest event wins — decision #8's queue
/// semantics). Connection-per-call is fine at edit frequency (~µs local).
pub fn mark_stale(root: &Path, file_path: &str) {
    if !db_path(root).exists() {
        return;
    }
    let Ok(conn) = open_existing(root) else {
        return;
    };
    let rel = crate::core::code_index::canonical_rel_path(root, Path::new(file_path));
    let now = chrono::Utc::now().timestamp();
    let _ = conn.execute(
        "INSERT INTO staleness_queue (file, reason, from_rev, queued_by, queued_at)
         VALUES (?1, 'edit', NULL, 'gtw-edit', ?2)
         ON CONFLICT(file) DO UPDATE SET reason = 'edit', queued_at = ?2",
        params![rel, now],
    );
}

/// Content hash used by the store (md5 hex) — the ONE freshness truth,
/// shared with `files.hash`. Consumers (Motor2's map) must not invent their
/// own freshness signal: `mtime:size` both over-invalidated (a plain `touch`
/// forced a re-parse) and under-detected (same length within the same second
/// could slip through). Hashing the bytes answers the actual question.
pub fn content_hash(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(format!("{:x}", md5::compute(&bytes)))
}

/// Did the edit path mark this file stale? Open-existing only (decision #8):
/// no store → `false`, and the caller falls back to the content hash, which
/// is the durable truth either way. A `true` here may only make a consumer
/// recompute EARLIER, never later.
pub fn is_stale(root: &Path, file: &str) -> bool {
    if !db_path(root).exists() {
        return false;
    }
    let Ok(conn) = open_existing(root) else {
        return false;
    };
    let rel = crate::core::code_index::canonical_rel_path(root, Path::new(file));
    conn.query_row(
        "SELECT 1 FROM staleness_queue WHERE file = ?1",
        params![rel],
        |r| r.get::<_, i64>(0),
    )
    .map(|v| v == 1)
    .unwrap_or(false)
}

/// MCP/konsument-yta: alla filer som edit-vägen markerat stale (open-existing
/// only — ingen store → tom mängd, aldrig en skapad store).
pub fn stale_files(root: &Path) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    if !db_path(root).exists() {
        return out;
    }
    let Ok(conn) = open_existing(root) else {
        return out;
    };
    if let Ok(mut stmt) = conn.prepare("SELECT file FROM staleness_queue ORDER BY file") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
            for row in rows.flatten() {
                out.insert(row);
            }
        }
    }
    out
}

/// Konsument-yta: entiteterna ur storen (kind/name/line per id), optionally
/// prefix-filtered on file. Consumers (Motor2's map) read facts HERE instead
/// of re-parsing the same files — one authority, no double parse.
pub fn load_entities(conn: &Connection, prefix: Option<&str>) -> Result<Vec<serde_json::Value>> {
    let mut stmt = conn.prepare(
        "SELECT id, file, kind, name, line
         FROM entities WHERE (?1 IS NULL OR file LIKE ?1 || '%')
         ORDER BY file, line",
    )?;
    let rows = stmt.query_map(params![prefix], |r| {
        Ok(serde_json::json!({
            "id": r.get::<_, String>(0)?,
            "file": r.get::<_, String>(1)?,
            "kind": r.get::<_, String>(2)?,
            "name": r.get::<_, String>(3)?,
            "line": r.get::<_, i64>(4)?,
        }))
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Konsument-yta: AST-hierarkin (`items`) med föräldra-koppling, så en
/// konsument kan uttrycka "impl äger metoder" i stället för att platta ut allt
/// till fil-nivå. `parent_*` är None för rot-entiteter.
pub fn load_items(conn: &Connection, prefix: Option<&str>) -> Result<Vec<serde_json::Value>> {
    let mut stmt = conn.prepare(
        "SELECT i.file, i.kind, i.name, i.line, p.kind, p.name, p.line
         FROM items i LEFT JOIN items p ON p.id = i.parent_id
         WHERE (?1 IS NULL OR i.file LIKE ?1 || '%')
         ORDER BY i.file, i.line",
    )?;
    let rows = stmt.query_map(params![prefix], |r| {
        Ok(serde_json::json!({
            "file": r.get::<_, String>(0)?,
            "kind": r.get::<_, String>(1)?,
            "name": r.get::<_, String>(2)?,
            "line": r.get::<_, i64>(3)?,
            "parent_kind": r.get::<_, Option<String>>(4)?,
            "parent_name": r.get::<_, Option<String>>(5)?,
            "parent_line": r.get::<_, Option<i64>>(6)?,
        }))
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// MCP query surface: relations for a path prefix.
pub fn load_relations(conn: &Connection, prefix: Option<&str>) -> Result<Vec<serde_json::Value>> {
    load_relations_filtered(conn, prefix, None, None)
}

/// MCP query surface: relation rows with server-side filters - relation_type,
/// bare-name involvement (`symbol` matches to_name exactly or the from_id
/// tail) and a client-tunable limit (the 5000 hard cap stays at the MCP
/// edge). Each row carries `resolution` — the per-edge provenance field
/// (T5-rest) using the SAME taxonomy as coverage's target_classes:
/// `resolved` (GTW's rule picked the target — not compiler-verified),
/// `unresolved_macro`, `unresolved_qualified_path`, `unresolved_plain_name`.
/// Tests and legacy callers use `load_relations`, which delegates
/// with no filters.
pub fn load_relations_filtered(
    conn: &Connection,
    prefix: Option<&str>,
    relation_type: Option<&str>,
    symbol: Option<&str>,
) -> Result<Vec<serde_json::Value>> {
    let mut stmt = conn.prepare(
        "SELECT from_id, to_name, to_id, relation_type, line, file
         FROM relations
         WHERE (?1 IS NULL OR file LIKE ?1 || '%')
           AND (?2 IS NULL OR relation_type = ?2)
           AND (?3 IS NULL OR to_name = ?3 OR from_id LIKE '%:' || ?3)
         ORDER BY file, line",
    )?;
    let rows = stmt.query_map(params![prefix, relation_type, symbol], |r| {
        let to_name: String = r.get(1)?;
        let to_id: Option<String> = r.get(2)?;
        // Per-edge provenance (T5-rest): the SAME predicates as coverage's
        // target_classes — one taxonomy, two surfaces. "resolved" means
        // GTW's rule picked the target; it is NOT compiler-verified.
        let resolution = if to_id.is_some() {
            "resolved"
        } else if to_name.ends_with('!') {
            "unresolved_macro"
        } else if to_name.contains("::") {
            "unresolved_qualified_path"
        } else {
            "unresolved_plain_name"
        };
        Ok(serde_json::json!({
            "from": r.get::<_, String>(0)?,
            "to_name": to_name,
            "to_id": to_id,
            "resolution": resolution,
            "relation_type": r.get::<_, String>(3)?,
            "line": r.get::<_, i64>(4)?,
            "file": r.get::<_, String>(5)?
        }))
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// MCP query surface: unresolved/external symbols with occurrence counts,
/// filterable by name prefix and by external/local. `load_symbols`
/// delegates with no filters.
pub fn load_symbols_filtered(
    conn: &Connection,
    name_prefix: Option<&str>,
    external: Option<bool>,
) -> Result<Vec<serde_json::Value>> {
    let mut stmt = conn.prepare(
        "SELECT name, file, external, occurrences
         FROM symbols
         WHERE (?1 IS NULL OR name LIKE ?1 || '%')
           AND (?2 IS NULL OR external = ?2)
         ORDER BY occurrences DESC, name",
    )?;
    let rows = stmt.query_map(params![name_prefix, external], |r| {
        Ok(serde_json::json!({
            "name": r.get::<_, String>(0)?,
            "file": r.get::<_, String>(1)?,
            "external": r.get::<_, i64>(2)? != 0,
            "occurrences": r.get::<_, i64>(3)?
        }))
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// T1 (kind=map): the token-budgeted, graph-ranked orientation surface.
/// Deterministic: the same store bytes and budget give the same output.
/// Ranking is in-degree over resolved targets (how many relation rows point
/// AT the entity), tie-broken by name, then file. Signature comes from
/// `items` (best effort, same file + name). Store-required by decision
/// 2026-11-18: a lexical list without graph ranking is `curate`'s job, not
/// a degraded map. The greedy prefix fit (take ranked entries until the
/// budget is exhausted) keeps the map a top-prefix — never a scattered
/// subset.
pub fn load_map(
    conn: &Connection,
    prefix: Option<&str>,
    budget: usize,
) -> Result<serde_json::Value> {
    let mut stmt = conn.prepare(
        "SELECT e.id, e.file, e.kind, e.name, e.line, e.node_path,
                (SELECT COUNT(*) FROM relations r WHERE r.to_id = e.id
                    AND (?1 IS NULL OR r.file LIKE ?1 || '%')) AS refs
         FROM entities e
         WHERE (?1 IS NULL OR e.file LIKE ?1 || '%')
         ORDER BY refs DESC, e.name ASC, e.file ASC",
    )?;
    let mut candidates = 0usize;
    let mut used = 0usize;
    let mut exhausted = false;
    let mut entries = Vec::new();
    let rows = stmt.query_map(params![prefix], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, i64>(6)?,
        ))
    })?;
    for row in rows {
        let (id, file, kind, name, line, node_path, refs) = row?;
        candidates += 1;
        let signature: Option<String> = conn
            .query_row(
                "SELECT signature FROM items WHERE file = ?1 AND name = ?2 ORDER BY line LIMIT 1",
                params![file, name],
                |r| r.get(0),
            )
            .ok();
        let entry = serde_json::json!({
            "name": name,
            "kind": kind,
            "file": file,
            "line": line,
            "refs": refs,
            "signature": signature,
            "node_path": node_path,
            "id": id,
        });
        let text = serde_json::to_string(&entry).unwrap_or_default();
        let tokens = crate::core::token_count::estimate_code_tokens(&text);
        // The population count stays budget-independent (it is the ranked
        // population's size, a fact about the store); only the shown prefix
        // depends on the budget.
        if exhausted || used + tokens > budget {
            exhausted = true;
            continue;
        }
        used += tokens;
        entries.push(entry);
    }
    Ok(serde_json::json!({
        "map": entries,
        "candidates_total": candidates,
        "symbols_shown": entries.len(),
        "used_tokens": used,
        "budget": budget,
    }))
}

/// MCP query surface: unresolved/external symbols with occurrence counts.
pub fn load_symbols(conn: &Connection) -> Result<Vec<serde_json::Value>> {
    load_symbols_filtered(conn, None, None)
}

/// P5: classify lock-class failures so the caller can degrade to the direct
/// path instead of failing the operation.
pub fn is_busy_error(err: &anyhow::Error) -> bool {
    for cause in err.chain() {
        if let Some(rusqlite::Error::SqliteFailure(err, _)) =
            cause.downcast_ref::<rusqlite::Error>()
        {
            if matches!(
                err.code,
                rusqlite::ffi::ErrorCode::DatabaseBusy | rusqlite::ffi::ErrorCode::DatabaseLocked
            ) {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod map_ranking_tests {
    use super::*;

    /// T1: the map ranks by in-degree (how many resolved edges point AT an
    /// entity), not alphabetically — and the greedy budget fit keeps a
    /// top-prefix, shrinking `symbols_shown` while `candidates_total` stays.
    #[test]
    fn map_ranks_by_references_and_fits_the_budget() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // hub.rs defines the hot function; three files call it.
        std::fs::write(root.join("hub.rs"), "pub fn hot_target() {}\n").unwrap();
        std::fs::write(
            root.join("a.rs"),
            "fn a1() { hot_target(); }\nfn a2() { hot_target(); }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("b.rs"),
            "fn b1() { hot_target(); }\nfn b2() { cold_one(); }\n",
        )
        .unwrap();
        std::fs::write(root.join("c.rs"), "pub fn cold_one() {}\n").unwrap();

        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        migrate_connection(&conn).unwrap();
        let opts = CodeIndexOptions::default();
        refresh(&mut conn, root, &opts).unwrap();

        let map = load_map(&conn, None, 100_000).unwrap();
        let entries = map["map"].as_array().unwrap();
        assert!(
            entries.len() >= 2,
            "a 4-file project maps more than one symbol: {map}"
        );
        assert_eq!(
            entries[0]["name"].as_str().unwrap(),
            "hot_target",
            "the most-referenced entity ranks first: {map}"
        );
        let refs_top = entries[0]["refs"].as_u64().unwrap();
        assert!(
            refs_top >= 3,
            "hot_target has at least 3 incoming call edges: {refs_top}"
        );

        // The budget fit: a tiny budget keeps a top-PREFIX (fewer entries
        // shown) while the candidate count stays the full ranked population.
        let tight = load_map(&conn, None, 1).unwrap();
        assert_eq!(
            tight["symbols_shown"].as_u64().unwrap(),
            0,
            "a 1-token budget fits nothing"
        );
        assert_eq!(
            tight["candidates_total"].as_u64().unwrap(),
            map["candidates_total"].as_u64().unwrap(),
            "the ranked population is budget-independent"
        );
    }
}

#[cfg(test)]
mod relation_history_tests {
    use super::*;

    /// The history that was scaffolding for two days, tested end to end:
    /// a no-op refresh must log NOTHING, a changed occurrence count must log
    /// `count_changed`, and a deleted call must log `removed`.
    ///
    /// The no-op case is the one that matters most: the per-file upsert deletes
    /// and reinserts every relation row, so a naive "compare rows" would report
    /// every edge as removed+added on every touch. Only a SET comparison of the
    /// aggregated key is honest.
    #[test]
    fn refresh_records_relation_deltas_and_ignores_unchanged_edges() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("a.rs"), "fn a() { b(); }\n").unwrap();
        std::fs::write(root.join("b.rs"), "pub fn b() {}\n").unwrap();

        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        migrate_connection(&conn).unwrap();
        let opts = CodeIndexOptions::default();

        // ── 1. baseline: everything is new, so every edge is `added` ──────
        let s1 = refresh(&mut conn, root, &opts).unwrap();
        assert!(
            s1.relation_deltas.iter().all(|d| d.change_kind == "added"),
            "a first index can only add: {:?}",
            s1.relation_deltas
                .iter()
                .map(|d| &d.change_kind)
                .collect::<Vec<_>>()
        );
        assert!(
            s1.relation_deltas
                .iter()
                .any(|d| d.relation_key.contains("|calls|b")),
            "the call a -> b must be in the baseline: {:?}",
            s1.relation_deltas
                .iter()
                .map(|d| &d.relation_key)
                .collect::<Vec<_>>()
        );
        let rid1 = record_revision(&mut conn, root, "test", &s1.relation_deltas).unwrap();
        let n1: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM relation_changes WHERE revision_id = ?1",
                params![rid1],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n1 as usize, s1.relation_deltas.len());

        // ── 2. no-op refresh: zero deltas ────────────────────────────────
        let s2 = refresh(&mut conn, root, &opts).unwrap();
        assert!(
            s2.relation_deltas.is_empty(),
            "an unchanged tree must log nothing, got: {:?}",
            s2.relation_deltas
                .iter()
                .map(|d| (&d.relation_key, &d.change_kind))
                .collect::<Vec<_>>()
        );

        // ── 3. second call to the same target: count_changed 1 -> 2 ──────
        std::fs::write(root.join("a.rs"), "fn a() { b(); b(); }\n").unwrap();
        let s3 = refresh(&mut conn, root, &opts).unwrap();
        let delta = s3
            .relation_deltas
            .iter()
            .find(|d| d.relation_key.contains("|calls|b"))
            .expect("the a -> b edge must be reported");
        assert_eq!(delta.change_kind, "count_changed", "{delta:?}");
        assert_eq!((delta.count_before, delta.count_after), (1, 2));
        // D8: existence unchanged, count changed — still a delta.
        assert!(delta.before_json.is_some() && delta.after_json.is_some());

        // ── 4. call removed: `removed` with a before-image ───────────────
        std::fs::write(root.join("a.rs"), "fn a() { }\n").unwrap();
        let s4 = refresh(&mut conn, root, &opts).unwrap();
        let gone = s4
            .relation_deltas
            .iter()
            .find(|d| d.relation_key.contains("|calls|b"))
            .expect("the vanished edge must be reported");
        assert_eq!(gone.change_kind, "removed", "{gone:?}");
        assert_eq!(gone.count_after, 0);
        assert!(
            gone.before_json.is_some(),
            "a removal keeps its before-image"
        );

        // ── 5. the log is append-only across revisions ───────────────────
        record_revision(&mut conn, root, "test", &s3.relation_deltas).unwrap();
        record_revision(&mut conn, root, "test", &s4.relation_deltas).unwrap();
        let revisions: i64 = conn
            .query_row(
                "SELECT COUNT(DISTINCT revision_id) FROM relation_changes",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(revisions, 3, "one row set per revision that had changes");
    }
}

#[cfg(test)]
mod version_guard_tests {
    use super::*;

    #[test]
    fn a_newer_store_version_is_detected() {
        assert!(
            store_is_newer("3", "2"),
            "v3 store + v2 binary is a DOWNGRADE — must refuse"
        );
        assert!(
            !store_is_newer("2", "3"),
            "v2 store + v3 binary is the normal upgrade path"
        );
        assert!(!store_is_newer("3", "3"), "same version is not a downgrade");
    }

    #[test]
    fn unparseable_versions_never_refuse() {
        // No false refusals: a future non-numeric version must not lock users out.
        assert!(!store_is_newer("v3-beta", "3"));
        assert!(!store_is_newer("3", ""));
    }
}

/// The prose (claim) layer: an empty table must never read as healthy, and the
/// two "nothing here" states must be distinguishable — the M14 class that made
/// `upsert_prose` sit unwired for a week while `--coverage` showed `fresh: 0`.
#[cfg(test)]
mod prose_state_tests {
    use super::*;

    fn store_with_prose() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        migrate_connection(&conn).unwrap();
        conn.execute(
            "INSERT INTO files (path, hash, lines, warning, parsed_at) VALUES ('a.rs','h1',1,NULL,0)",
            [],
        )
        .unwrap();
        conn
    }

    #[test]
    fn no_producer_is_reported_as_its_own_state() {
        let conn = store_with_prose();
        let s = prose_summary(&conn, false);
        assert_eq!(s["total"], 0);
        assert_eq!(
            s["state"], "no_producer",
            "without a producer, an empty table is EXPECTED — not healthy"
        );
        assert!(
            s["note"].as_str().unwrap_or("").contains("not healthy"),
            "the note must say the emptiness is not a verdict: {s}"
        );
    }

    #[test]
    fn a_producer_that_has_not_run_is_distinguishable() {
        let conn = store_with_prose();
        let s = prose_summary(&conn, true);
        assert_eq!(s["state"], "producer_available_nothing_written");
        assert_ne!(
            s["state"], "no_producer",
            "the two zero states must not collapse into one answer"
        );
    }

    #[test]
    fn a_claim_is_readable_with_its_producer_and_status() {
        let mut conn = store_with_prose();
        upsert_prose(
            &mut conn,
            "file",
            "a.rs",
            "h1",
            "a.rs",
            "does a thing",
            "lfm25",
            Some("LFM2.5-1.2B"),
            "en",
            None,
        )
        .unwrap();
        let rows = load_prose(&conn, Some("a.rs")).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["producer"], "lfm25");
        assert_eq!(rows[0]["status"], "fresh");
        assert_eq!(rows[0]["model"], "LFM2.5-1.2B");
        let s = prose_summary(&conn, true);
        assert_eq!(s["fresh"], 1);
        assert_eq!(s["state"], "populated");
    }

    /// The lifecycle, without a model: content change -> stale, file gone ->
    /// invalid. Both directions, on the same anchor.
    #[test]
    fn the_sweep_turns_a_claim_stale_then_invalid() {
        let mut conn = store_with_prose();
        upsert_prose(
            &mut conn, "file", "a.rs", "h1", "a.rs", "claim", "lfm25", None, "en", None,
        )
        .unwrap();

        // Same hash: stays fresh (this is the `touch` case — mtime is not content).
        sweep_prose_freshness(&mut conn).unwrap();
        assert_eq!(prose_summary(&conn, true)["fresh"], 1);

        // Content changed: the store's hash moves -> stale.
        conn.execute("UPDATE files SET hash = 'h2' WHERE path = 'a.rs'", [])
            .unwrap();
        sweep_prose_freshness(&mut conn).unwrap();
        assert_eq!(
            prose_summary(&conn, true)["stale"],
            1,
            "a changed anchor must make the claim stale"
        );
        let reason: Option<String> = conn
            .query_row(
                "SELECT invalid_reason FROM prose_annotations WHERE anchor_key = 'a.rs'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(reason.as_deref(), Some("content_changed"));

        // File gone: invalid, with a reason — never silently dropped.
        conn.execute("DELETE FROM files WHERE path = 'a.rs'", [])
            .unwrap();
        sweep_prose_freshness(&mut conn).unwrap();
        let s = prose_summary(&conn, true);
        assert_eq!(
            s["invalid"], 1,
            "a vanished anchor must invalidate the claim"
        );
        let reason: Option<String> = conn
            .query_row(
                "SELECT invalid_reason FROM prose_annotations WHERE anchor_key = 'a.rs'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(reason.as_deref(), Some("anchor_removed"));
    }
}

/// AN ERROR MUST NAME THE CALLER'S OWN RECOVERY PATH.
///
/// Measured 2026-11-29 through the MCP surface: `open_existing` said
/// "run `code-index --db` (refresh) first" — a CLI instruction — while MCP has
/// `code_index {"mode":"refresh"}` right there. Two consumers (GnawRelay,
/// Motor2) concluded structure search was UNAVAILABLE to them; it was available.
/// They read the error on the surface they use and were pointed at another one.
#[cfg(test)]
mod no_store_message_tests {
    use super::*;

    #[test]
    fn the_no_store_error_names_the_mcp_recovery_path_too() {
        let dir = tempfile::tempdir().unwrap();
        // A fresh dir has no store; open_existing must refuse AND guide.
        let err = open_existing(dir.path()).unwrap_err().to_string();

        assert!(
            err.contains("no code-index store"),
            "the error must still name the missing store: {err}"
        );
        assert!(
            err.contains("mode"),
            "an MCP consumer must be told code_index {{mode:\"refresh\"}} exists — \
             otherwise the only recovery this error names is the CLI: {err}"
        );
        assert!(
            err.contains("gnawtreewriter code-index"),
            "the CLI path stays for terminal users: {err}"
        );
        // "No store" must never read as "structure search is impossible": the
        // tools that need no store must be named.
        for tool in ["get_skeleton", "list_nodes", "locate", "read_node"] {
            assert!(
                err.contains(tool),
                "the error must name {tool} as working without a store — this is \
                 what both consumers got wrong: {err}"
            );
        }
    }

    /// AN OLD-SHAPED STORE MUST HEAL ON THE READ PATH, NOT FAIL MID-QUERY.
    ///
    /// Reported 2026-11-30 by GnawRelay after direct CLI use on their own repo:
    /// `code-index --coverage` without `--db` answered
    ///   Error: no such column: call_form in SELECT CASE ...
    /// The write path heals an older store (additive-column repair), the read
    /// path did not — so the same file gave data under `--db` and an SQL fragment
    /// under `--coverage`. A consumer cannot tell "the store is old" from "the
    /// tool is broken" when the answer is an SQL fragment.
    #[test]
    fn an_older_store_heals_on_the_read_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".gnawtreewriter_ai");
        std::fs::create_dir_all(&path).unwrap();
        let conn = Connection::open(path.join("code_index.db")).unwrap();
        // The shape a store had BEFORE `relations.call_form` existed (v4), with
        // the one table this test exercises. A raw connection, so nothing heals
        // during construction.
        conn.execute_batch(
            "CREATE TABLE relations (
                from_id TEXT, to_name TEXT, to_id TEXT, relation_type TEXT,
                line INTEGER, file TEXT);
             CREATE TABLE entities (
                id TEXT, name TEXT, kind TEXT, file TEXT, line INTEGER);
             INSERT INTO relations
                VALUES ('a','alpha',NULL,'calls',2,'lib.rs');
             PRAGMA user_version = 4;",
        )
        .unwrap();
        drop(conn);

        // THE READ PATH MUST HEAL, NOT FAIL: open_existing now runs the same
        // migration the write path runs.
        let healed = open_existing(dir.path()).expect("read path must heal an older store");
        let has_col: bool = healed
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('relations') WHERE name='call_form'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n > 0)
            .unwrap_or(false);
        assert!(
            has_col,
            "call_form must exist after the read path heals the store"
        );
        // The version is stamped forward, so the next open does not re-migrate.
        let v: i32 = healed
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, SCHEMA_VERSION, "healed store must be stamped current");
    }
}
