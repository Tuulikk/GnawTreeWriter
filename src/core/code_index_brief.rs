//! `brief` — one-call repository overview (shake-style MVP) from the LOCAL
//! code-index store (`<root>/.gnawtreewriter_ai/code_index.db`).
//!
//! Read-only by construction: opens an EXISTING store via
//! `code_index_db::open_existing` (which never creates one) and only reads the
//! existing tables. No new tables, no migrations, no central database.
//!
//! Contract (approved 2026-12-24):
//! - fixed caps: 8 modules, 12 key symbols, 8 entry points, 8 candidate
//!   endpoints, 8 next-step hints;
//! - every section is derived deterministically from the local store;
//! - `next` carries executable tool calls (`code_index` real MCP kinds,
//!   `read_node`, `edit_node` templates) and a `cli` string ONLY where a real
//!   CLI equivalent exists today;
//! - no line-based slice/patch: editing goes through AST-safe tools.

use crate::core::code_index_db;
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

pub const MAX_LANGUAGES: usize = 8;
pub const MAX_MODULES: usize = 8;
pub const MAX_KEY_SYMBOLS: usize = 12;
pub const MAX_ENTRY_POINTS: usize = 8;
pub const MAX_ENDPOINTS: usize = 8;
pub const MAX_NEXT_HINTS: usize = 8;

const ENTRY_STEMS: &[&str] = &["main", "app", "__main__"];
const ENDPOINT_DIRS: &[&str] = &["routes", "api", "handlers", "controllers"];
const ENDPOINT_TOKENS: &[&str] = &["route", "router", "handler", "endpoint", "controller"];

#[derive(Debug, Clone)]
struct EntityRow {
    id: String,
    file: String,
    kind: String,
    name: String,
    line: i64,
    node_path: String,
    refs: i64,
    signature: Option<String>,
}

#[derive(Debug, Default)]
struct ModuleAgg {
    files: i64,
    lines: i64,
    items: i64,
    top_symbols: Vec<Value>,
}

fn meta_value(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
        r.get::<_, String>(0)
    })
    .optional()
    .ok()
    .flatten()
}

fn language_for_path(path: &str) -> &'static str {
    let ext = path
        .rsplit_once('.')
        .map(|(_, e)| e)
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "rs" => "Rust",
        "py" | "pyi" => "Python",
        "ts" | "tsx" | "mts" | "cts" => "TypeScript",
        "js" | "jsx" | "mjs" | "cjs" => "JavaScript",
        "go" => "Go",
        "java" => "Java",
        "kt" | "kts" => "Kotlin",
        "c" | "h" => "C",
        "cc" | "cpp" | "cxx" | "hpp" | "hxx" => "C++",
        "cs" => "C#",
        "php" => "PHP",
        "rb" => "Ruby",
        "zig" => "Zig",
        "swift" => "Swift",
        "dart" => "Dart",
        "css" => "CSS",
        "sql" => "SQL",
        "qml" => "QML",
        "slint" => "Slint",
        "svelte" => "Svelte",
        "sh" | "bash" => "Bash",
        "md" | "markdown" => "Markdown",
        _ => "Other",
    }
}

/// Deterministic path-derived module grouping (approved spec):
/// crates/<crate>/... -> <crate>; src/<dir>/... -> src/<dir>; first directory
/// otherwise; root files -> ".".
fn module_for_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() <= 1 {
        return ".".to_string();
    }
    if parts[0] == "crates" && parts.len() >= 3 {
        return parts[1].to_string();
    }
    if parts[0] == "src" {
        if parts.len() >= 3 {
            return format!("src/{}", parts[1]);
        }
        return "src".to_string();
    }
    parts[0].to_string()
}

fn is_entry_file(path: &str) -> bool {
    let norm = path.replace('\\', "/");
    let file_name = norm.rsplit('/').next().unwrap_or("");
    let stem = file_name.split('.').next().unwrap_or("");
    ENTRY_STEMS.contains(&stem) || norm.starts_with("src/bin/") || norm.contains("/src/bin/")
}

fn endpoint_basis(entity: &EntityRow) -> Option<String> {
    let norm = entity.file.replace('\\', "/").to_ascii_lowercase();
    if norm.split('/').any(|seg| ENDPOINT_DIRS.contains(&seg)) {
        return Some("route_file".to_string());
    }
    let name_l = entity.name.to_ascii_lowercase();
    for token in ENDPOINT_TOKENS {
        if name_l.contains(token) {
            return Some(format!("name:{token}"));
        }
    }
    if let Some(sig) = &entity.signature {
        let sig_l = sig.to_ascii_lowercase();
        for token in ENDPOINT_TOKENS {
            if sig_l.contains(token) {
                return Some(format!("signature:{token}"));
            }
        }
    }
    None
}

fn load_entities_ranked(conn: &Connection) -> Result<Vec<EntityRow>> {
    let mut stmt = conn.prepare(
        "SELECT e.id, e.file, e.kind, e.name, e.line, e.node_path,
                (SELECT COUNT(*) FROM relations r WHERE r.to_id = e.id) AS refs,
                (SELECT signature FROM items i
                  WHERE i.file = e.file AND i.name = e.name
                  ORDER BY i.line LIMIT 1) AS signature
         FROM entities e
         ORDER BY refs DESC, e.name ASC, e.file ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(EntityRow {
            id: r.get(0)?,
            file: r.get(1)?,
            kind: r.get(2)?,
            name: r.get(3)?,
            line: r.get(4)?,
            node_path: r.get(5)?,
            refs: r.get(6)?,
            signature: r.get(7)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn with_root(mut fields: Value, root: &str) -> Value {
    if root != "." {
        if let Some(obj) = fields.as_object_mut() {
            obj.insert("root".to_string(), json!(root));
        }
    }
    fields
}

fn root_or_dot(root: &str) -> &str {
    if root.is_empty() {
        "."
    } else {
        root
    }
}

/// Build the `brief` payload from the project-local code-index store.
pub fn brief(root: &Path) -> Result<Value> {
    let index_root = code_index_db::resolve_index_root(root);
    let conn = code_index_db::open_existing(&index_root)?;

    // --- files / items -----------------------------------------------------
    let mut files: Vec<(String, i64)> = Vec::new();
    {
        let mut stmt = conn.prepare("SELECT path, lines FROM files ORDER BY path")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        for row in rows {
            files.push(row?);
        }
    }
    let mut items_by_file: HashMap<String, i64> = HashMap::new();
    {
        let mut stmt = conn.prepare("SELECT file, COUNT(*) FROM items GROUP BY file")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        for row in rows {
            let (file, count) = row?;
            items_by_file.insert(file, count);
        }
    }
    let total_items: i64 = items_by_file.values().sum();
    let total_lines: i64 = files.iter().map(|(_, l)| *l).sum();

    // --- entities / relations ---------------------------------------------
    let entities = load_entities_ranked(&conn)?;
    let entities_total = entities.len() as i64;
    let (relations_total, resolved_relations): (i64, i64) = conn.query_row(
        "SELECT COUNT(*),
                COALESCE(SUM(CASE WHEN to_id IS NOT NULL THEN 1 ELSE 0 END), 0)
         FROM relations",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let unresolved_relations = relations_total.saturating_sub(resolved_relations);

    // --- store meta / stale -----------------------------------------------
    let last_refresh_rev = meta_value(&conn, "last_refresh_rev");
    let last_refresh_at = meta_value(&conn, "last_refresh_at");
    let schema_version = meta_value(&conn, "schema_version").and_then(|s| s.parse::<i64>().ok());
    let extractor_version = meta_value(&conn, "extractor_version");
    let excluded_files_by_extension: Value = meta_value(&conn, "excluded_by_extension")
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let (worktree_rev, _) = crate::core::code_index::git_facts(&index_root);
    let index_stale = last_refresh_rev.as_deref() != Some(worktree_rev.as_str());

    let db_rel = code_index_db::db_path(&index_root)
        .strip_prefix(&index_root)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| ".gnawtreewriter_ai/code_index.db".to_string());

    // --- languages ----------------------------------------------------------
    let mut lang_groups: BTreeMap<&'static str, (i64, i64, i64)> = BTreeMap::new();
    for (path, lines) in &files {
        let lang = language_for_path(path);
        let item_count = items_by_file.get(path).copied().unwrap_or(0);
        let entry = lang_groups.entry(lang).or_insert((0, 0, 0));
        entry.0 += 1;
        entry.1 += *lines;
        entry.2 += item_count;
    }
    let mut lang_entries: Vec<(&'static str, (i64, i64, i64))> = lang_groups.into_iter().collect();
    lang_entries.sort_by(|a, b| b.1 .1.cmp(&a.1 .1).then_with(|| a.0.cmp(b.0)));
    let languages_total = lang_entries.len();
    let languages_truncated = languages_total > MAX_LANGUAGES;
    let mut languages: Vec<Value> = Vec::new();
    let mut other_lang = (0i64, 0i64, 0i64);
    for (i, (lang, (count, lines, items))) in lang_entries.into_iter().enumerate() {
        if i < MAX_LANGUAGES {
            languages.push(json!({
                "language": lang,
                "files": count,
                "lines": lines,
                "items": items
            }));
        } else {
            other_lang.0 += count;
            other_lang.1 += lines;
            other_lang.2 += items;
        }
    }
    if other_lang.0 > 0 {
        languages.push(json!({
            "language": "Other",
            "files": other_lang.0,
            "lines": other_lang.1,
            "items": other_lang.2
        }));
    }

    // --- modules ------------------------------------------------------------
    let mut module_map: BTreeMap<String, ModuleAgg> = BTreeMap::new();
    for (path, lines) in &files {
        let module = module_for_path(path);
        let agg = module_map.entry(module).or_default();
        agg.files += 1;
        agg.lines += *lines;
        agg.items += items_by_file.get(path).copied().unwrap_or(0);
    }
    for e in &entities {
        let module = module_for_path(&e.file);
        if let Some(agg) = module_map.get_mut(&module) {
            if agg.top_symbols.len() < 3 {
                agg.top_symbols.push(json!({
                    "name": e.name,
                    "kind": e.kind,
                    "entity_id": e.id,
                    "refs": e.refs
                }));
            }
        }
    }
    let modules_total = module_map.len();
    let modules_truncated = modules_total > MAX_MODULES;
    let mut modules_all: Vec<(String, ModuleAgg)> = module_map.into_iter().collect();
    modules_all.sort_by(|a, b| b.1.items.cmp(&a.1.items).then_with(|| a.0.cmp(&b.0)));
    let modules: Vec<Value> = modules_all
        .iter()
        .take(MAX_MODULES)
        .map(|(path, agg)| {
            json!({
                "path": path,
                "files": agg.files,
                "lines": agg.lines,
                "items": agg.items,
                "top_symbols": agg.top_symbols
            })
        })
        .collect();

    // --- key symbols --------------------------------------------------------
    let key_symbols_total = entities.len();
    let key_symbols_truncated = key_symbols_total > MAX_KEY_SYMBOLS;
    let key_symbols: Vec<Value> = entities
        .iter()
        .take(MAX_KEY_SYMBOLS)
        .map(|e| {
            json!({
                "id": e.id,
                "name": e.name,
                "kind": e.kind,
                "file": e.file,
                "line": e.line,
                "node_path": e.node_path,
                "refs": e.refs,
                "signature": e.signature
            })
        })
        .collect();

    // --- entry points -------------------------------------------------------
    let mut entry_candidates: Vec<(u8, Value)> = Vec::new();
    let mut entry_seen: HashSet<String> = HashSet::new();
    for e in &entities {
        if e.name == "main" && entry_seen.insert(e.id.clone()) {
            entry_candidates.push((
                0,
                json!({
                    "name": e.name,
                    "kind": e.kind,
                    "file": e.file,
                    "line": e.line,
                    "node_path": e.node_path,
                    "entity_id": e.id,
                    "basis": "name:main"
                }),
            ));
        }
    }
    let mut entry_files_seen: HashSet<String> = HashSet::new();
    for e in &entities {
        if entry_seen.contains(&e.id) {
            continue;
        }
        if is_entry_file(&e.file) && entry_files_seen.insert(e.file.clone()) {
            entry_seen.insert(e.id.clone());
            entry_candidates.push((
                1,
                json!({
                    "name": e.name,
                    "kind": e.kind,
                    "file": e.file,
                    "line": e.line,
                    "node_path": e.node_path,
                    "entity_id": e.id,
                    "basis": "entry_file"
                }),
            ));
        }
    }
    entry_candidates.sort_by(|a, b| {
        a.0.cmp(&b.0).then_with(|| {
            let af = a.1.get("file").and_then(Value::as_str).unwrap_or("");
            let bf = b.1.get("file").and_then(Value::as_str).unwrap_or("");
            af.cmp(bf)
                .then_with(|| {
                    a.1.get("line")
                        .and_then(Value::as_i64)
                        .unwrap_or(0)
                        .cmp(&b.1.get("line").and_then(Value::as_i64).unwrap_or(0))
                })
                .then_with(|| {
                    a.1.get("entity_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .cmp(b.1.get("entity_id").and_then(Value::as_str).unwrap_or(""))
                })
        })
    });
    let entry_points_total = entry_candidates.len();
    let entry_points_truncated = entry_points_total > MAX_ENTRY_POINTS;
    let entry_points: Vec<Value> = entry_candidates
        .into_iter()
        .take(MAX_ENTRY_POINTS)
        .map(|(_, v)| v)
        .collect();

    // --- endpoints (honest candidates) -------------------------------------
    let mut endpoint_candidates: Vec<Value> = Vec::new();
    for e in &entities {
        if let Some(basis) = endpoint_basis(e) {
            endpoint_candidates.push(json!({
                "name": e.name,
                "kind": e.kind,
                "file": e.file,
                "line": e.line,
                "node_path": e.node_path,
                "entity_id": e.id,
                "basis": basis,
                "confidence": "candidate"
            }));
        }
    }
    let endpoints_total = endpoint_candidates.len();
    let endpoints_truncated = endpoints_total > MAX_ENDPOINTS;
    let endpoints: Vec<Value> = endpoint_candidates
        .into_iter()
        .take(MAX_ENDPOINTS)
        .collect();

    // --- next-step hints ----------------------------------------------------
    let root_str = root.to_string_lossy();
    let root_text = root_or_dot(&root_str);
    let mut all_next: Vec<Value> = Vec::new();
    if index_stale {
        all_next.push(json!({
            "tool": "code_index",
            "args": { "mode": "refresh", "root": root_text },
            "cli": format!("gnawtreewriter code-index {root_text} --db"),
            "why": "index is stale; refresh the local store first"
        }));
    }
    let top_modules: Vec<String> = modules_all
        .iter()
        .map(|(p, _)| p.clone())
        .filter(|p| p != ".")
        .take(2)
        .collect();
    for module_path in &top_modules {
        all_next.push(json!({
            "tool": "code_index",
            "args": with_root(
                json!({ "mode": "query", "kind": "items", "path_prefix": module_path }),
                root_text
            ),
            "why": format!("list all indexed items in module {module_path}")
        }));
    }
    if let Some(e) = entities.first() {
        all_next.push(json!({
            "tool": "code_index",
            "args": with_root(
                json!({ "mode": "query", "kind": "impact", "symbol": e.name, "depth": 3 }),
                root_text
            ),
            "cli": format!("gnawtreewriter code-index {root_text} --impact {}", e.name),
            "why": format!("what breaks if {} changes", e.name)
        }));
        all_next.push(json!({
            "tool": "code_index",
            "args": with_root(
                json!({ "mode": "query", "kind": "relations", "symbol": e.name }),
                root_text
            ),
            "why": format!("incoming/outgoing relation edges for {} (MCP kind relations)", e.name)
        }));
        all_next.push(json!({
            "tool": "read_node",
            "args": { "file_path": e.file, "node_path": e.node_path },
            "cli": format!("gnawtreewriter show {} {}", e.file, e.node_path),
            "why": "read the exact node text before editing"
        }));
        all_next.push(json!({
            "tool": "edit_node",
            "args": {
                "file_path": e.file,
                "node_path": e.node_path,
                "content": "<new node>"
            },
            "cli": format!("gnawtreewriter edit {} {} - --preview", e.file, e.node_path),
            "why": "AST-safe edit: preview first; pass expect_name/expect_kind/expect_hash"
        }));
    }
    if let Some(e) = entities.get(1) {
        all_next.push(json!({
            "tool": "code_index",
            "args": with_root(
                json!({ "mode": "query", "kind": "impact", "symbol": e.name, "depth": 3 }),
                root_text
            ),
            "cli": format!("gnawtreewriter code-index {root_text} --impact {}", e.name),
            "why": format!("what breaks if {} changes", e.name)
        }));
    }
    if all_next.len() < MAX_NEXT_HINTS {
        if let Some(module_path) = top_modules.first() {
            all_next.push(json!({
                "tool": "code_index",
                "args": with_root(
                    json!({
                        "mode": "query",
                        "kind": "map",
                        "path_prefix": module_path,
                        "budget": 512
                    }),
                    root_text
                ),
                "why": format!("graph-ranked top symbols for module {module_path}")
            }));
        }
    }
    if all_next.is_empty() {
        all_next.push(json!({
            "tool": "code_index",
            "args": with_root(
                json!({ "mode": "query", "kind": "items" }),
                root_text
            ),
            "why": "list indexed files and items"
        }));
    }
    let next_total = all_next.len();
    let next_truncated = next_total > MAX_NEXT_HINTS;
    let next: Vec<Value> = all_next.into_iter().take(MAX_NEXT_HINTS).collect();

    let bounded = languages_truncated
        || modules_truncated
        || key_symbols_truncated
        || entry_points_truncated
        || endpoints_truncated
        || next_truncated;
    let completeness = if bounded { "bounded" } else { "complete" };
    let denominator = format!(
        "files={}; items={}; entities={}; relations={}",
        files.len(),
        total_items,
        entities_total,
        relations_total
    );
    let next_checks = if index_stale {
        vec![format!("code_index mode=refresh root={root_text}")]
    } else {
        Vec::new()
    };

    Ok(json!({
        "schema": "gtw.brief.v1",
        "root": root_text,
        "index_stale": index_stale,
        "query_status": {
            "completeness": completeness,
            "denominator": denominator,
            "index_stale": index_stale,
            "next_checks": next_checks,
            "resolved_edges_only": true,
            "scope": Value::Null,
            "excluded_files_by_extension": excluded_files_by_extension
        },
        "stats": {
            "files": files.len(),
            "lines": total_lines,
            "items": total_items,
            "entities": entities_total,
            "relations": relations_total,
            "resolved_relations": resolved_relations,
            "unresolved_relations": unresolved_relations,
            "store": {
                "path": db_rel,
                "last_refresh_rev": last_refresh_rev,
                "last_refresh_at": last_refresh_at,
                "schema_version": schema_version,
                "extractor_version": extractor_version
            }
        },
        "languages": languages,
        "modules": modules,
        "key_symbols": key_symbols,
        "entry_points": entry_points,
        "endpoints": endpoints,
        "languages_total": languages_total,
        "modules_total": modules_total,
        "key_symbols_total": key_symbols_total,
        "entry_points_total": entry_points_total,
        "endpoints_total": endpoints_total,
        "next_total": next_total,
        "next": next
    }))
}

/// Compact human-readable rendering of a `brief` payload (CLI default).
pub fn format_text(payload: &Value) -> String {
    let s = |v: &Value, k: &str| {
        v.get(k)
            .map(|x| match x {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default()
    };
    let arr = |v: &Value, k: &str| {
        v.get(k)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let qs = payload.get("query_status").cloned().unwrap_or(Value::Null);
    let stats = payload.get("stats").cloned().unwrap_or(Value::Null);
    let mut out = String::new();
    out.push_str(&format!(
        "Brief: root={} index_stale={} completeness={} ({})\n",
        s(payload, "root"),
        payload
            .get("index_stale")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        s(&qs, "completeness"),
        s(&qs, "denominator")
    ));
    out.push_str(&format!(
        "Stats: files={} lines={} items={} entities={} relations={} resolved={} unresolved={}\n",
        s(&stats, "files"),
        s(&stats, "lines"),
        s(&stats, "items"),
        s(&stats, "entities"),
        s(&stats, "relations"),
        s(&stats, "resolved_relations"),
        s(&stats, "unresolved_relations")
    ));

    out.push_str("\nLanguages:\n");
    for l in arr(payload, "languages") {
        out.push_str(&format!(
            "- {}: {} files, {} lines, {} items\n",
            s(&l, "language"),
            s(&l, "files"),
            s(&l, "lines"),
            s(&l, "items")
        ));
    }
    out.push_str("\nModules:\n");
    for m in arr(payload, "modules") {
        let tops: Vec<String> = arr(&m, "top_symbols")
            .iter()
            .map(|x| format!("{} ({})", s(x, "name"), s(x, "refs")))
            .collect();
        out.push_str(&format!(
            "- {}: {} files, {} lines, {} items; top: {}\n",
            s(&m, "path"),
            s(&m, "files"),
            s(&m, "lines"),
            s(&m, "items"),
            if tops.is_empty() {
                "-".to_string()
            } else {
                tops.join(", ")
            }
        ));
    }
    out.push_str("\nKey symbols:\n");
    for e in arr(payload, "key_symbols") {
        out.push_str(&format!(
            "- {} ({}): {}:{} refs={} node_path={} id={} sig={}\n",
            s(&e, "name"),
            s(&e, "kind"),
            s(&e, "file"),
            s(&e, "line"),
            s(&e, "refs"),
            s(&e, "node_path"),
            s(&e, "id"),
            s(&e, "signature")
        ));
    }
    out.push_str("\nEntry points:\n");
    for e in arr(payload, "entry_points") {
        out.push_str(&format!(
            "- {} ({}): {}:{} basis={} node_path={}\n",
            s(&e, "name"),
            s(&e, "kind"),
            s(&e, "file"),
            s(&e, "line"),
            s(&e, "basis"),
            s(&e, "node_path")
        ));
    }
    out.push_str("\nEndpoints (candidates):\n");
    let endpoints = arr(payload, "endpoints");
    if endpoints.is_empty() {
        out.push_str("- none (no route metadata/name heuristic hits in the store)\n");
    } else {
        for e in endpoints {
            out.push_str(&format!(
                "- {} ({}): {}:{} basis={} confidence={}\n",
                s(&e, "name"),
                s(&e, "kind"),
                s(&e, "file"),
                s(&e, "line"),
                s(&e, "basis"),
                s(&e, "confidence")
            ));
        }
    }
    out.push_str("\nNext:\n");
    for n in arr(payload, "next") {
        let tool = s(&n, "tool");
        let args = n.get("args").cloned().unwrap_or(Value::Null);
        let cli = n.get("cli").and_then(Value::as_str);
        let why = s(&n, "why");
        out.push_str(&format!("- {tool} {args}"));
        if let Some(cli) = cli {
            out.push_str(&format!(" | cli: {cli}"));
        }
        out.push_str(&format!(" | {why}\n"));
    }
    out
}
