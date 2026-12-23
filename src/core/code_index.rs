//! code-index — project structure index generator.
//!
//! WHY: behavior docs (UPPSLAG-class) explain HOW a system works; nothing
//! explains WHERE code sits. Hand-maintained indexes rot silently — a
//! generated one carries its own freshness proof as a **body hash** in the
//! header, verified by `code-index --check`, so staleness is visible instead
//! of being discovered when the index lies (§50-class lesson from consuming
//! projects). The header deliberately carries no timestamp and no git rev:
//! those made this tracked file dirty on every regeneration *and* every
//! commit (2026-11-11).
//!
//! WHAT: tree of source files + per-file item skeletons (fns, structs,
//! impls+methods, classes, traits, enums...) extracted from the tree-sitter
//! tree — language-agnostic kind matching with a keyword fallback, so new
//! grammars degrade gracefully instead of yielding empty sections.
//!
//! HYBRID DESIGN: the generated part is mechanical; hand-written prose enters
//! via `--intro <file>` blocks keyed by directory:
//!   `<!-- intro: crates/motor2-server --> ... <!-- /intro -->`
//! The tool splices intros under matching section headings — ONE command
//! produces the final file (scaffolding principle: the tool does the lifting).

use crate::parser::{get_parser, TreeNode};
use anyhow::Context;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// ── Item extraction ──────────────────────────────────────────────────────────

/// Index categories, matched against raw tree-sitter kinds. Keyword fallback
/// covers grammar variants (rust `function_item`, ts `function_declaration`,
/// py `function_definition`, ...) without per-language tables.
fn item_category(kind: &str) -> Option<&'static str> {
    let k = kind.to_lowercase();
    // Exact-first table for the common kinds (cheap, readable):
    match k.as_str() {
        "function_item"
        | "function_declaration"
        | "function_definition"
        | "method_definition"
        | "method_declaration" => Some("fn"),
        "struct_item" | "struct_specifier" | "struct_declaration" => Some("struct"),
        "enum_item" | "enum_specifier" | "enum_declaration" => Some("enum"),
        "impl_item" => Some("impl"),
        "trait_item" | "trait_declaration" => Some("trait"),
        "class_declaration" | "class_definition" | "class_specifier" => Some("class"),
        "interface_declaration" => Some("interface"),
        "type_item" | "type_alias_declaration" | "type_declaration" => Some("type"),
        "const_item" | "const_declaration" => Some("const"),
        "static_item" => Some("static"),
        // Prose (Markdown): a section is the unit readers name ("the
        // Installation section"), named by its heading text via get_name.
        // Unnamed sections are skipped at extraction below - a token-soup
        // row would look indexed while saying nothing (caps.rs measured
        // TOML/YAML/JSON at 0 named nodes; they stay out of the index
        // entirely for exactly that reason).
        "section" => Some("section"),
        _ => {
            // Keyword fallback for grammar variants ("function_declaration",
            // "class_definition", ...). Requires an underscore: bare kinds are
            // tree-sitter KEYWORD TOKENS ("impl", "fn", "struct") — matching
            // those floods the index with noise.
            if !k.contains('_') {
                return None;
            }
            if k.contains("interface") {
                Some("interface")
            } else if k.contains("struct") {
                Some("struct")
            } else if k.contains("enum") {
                Some("enum")
            } else if k.contains("trait") {
                Some("trait")
            } else if k.contains("impl") {
                Some("impl")
            } else if k.contains("class") {
                Some("class")
            } else if k.contains("method") || k.contains("function") {
                Some("fn")
            } else if k.contains("macro") && k.contains("defin") {
                Some("macro")
            } else {
                None
            }
        }
    }
}

/// Kinds that GROUP items: indexed themselves (their header line) and recursed
/// ONE level for methods/functions inside (impl blocks, classes).
fn is_container(kind: &str) -> bool {
    matches!(
        item_category(kind),
        Some("impl") | Some("class") | Some("interface")
    )
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct IndexItem {
    pub category: String,
    /// Identifier when extractable — the consumer's revalidation key
    /// (node_path is only valid at the indexed content hash).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub sig: String,
    pub line: usize,
    /// GTW dot-path captured at extraction — valid for the indexed content
    /// only; re-validate via read_node (name match) before editing.
    pub node_path: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<IndexItem>,
}

/// Sanity cap for STORED signatures: presentation truncation (opts.max_sig)
/// happens at render, so both render paths share one truncation — parity by
/// construction (review decision #1).
pub(crate) const STORED_SIG_CAP: usize = 512;

/// Presentation-time truncation, shared by every render path (markdown and
/// JSON): char-safe clipping with an explicit truncation marker.
fn truncate_sig(sig: &str, max_len: usize) -> String {
    if sig.chars().count() > max_len {
        sig.chars().take(max_len).collect::<String>() + "…"
    } else {
        sig.to_string()
    }
}

/// First meaningful line of an item's content = its signature. Attributes and
/// doc comments are sibling nodes, so content starts at the item itself.
fn signature(node: &TreeNode) -> String {
    let first = node
        .content
        .lines()
        .map(|l| l.trim())
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let mut sig = first.trim_end_matches(['{', ':', ';']).trim().to_string();
    // Collapse internal whitespace (multi-token signatures stay one line).
    sig = sig.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_sig(&sig, STORED_SIG_CAP)
}

/// Extract indexable items from a parsed file tree. `mod` items are listed but
/// NOT recursed — that keeps `mod tests` floods out of the index naturally.
pub fn extract_items(root: &TreeNode) -> Vec<IndexItem> {
    let mut items = Vec::new();
    for child in &root.children {
        // Skip pure noise nodes (comments, attributes, use-trees).
        if child.node_type.contains("comment")
            || child.node_type == "attribute_item"
            || child.node_type == "use_declaration"
        {
            continue;
        }
        if let Some(cat) = item_category(&child.node_type) {
            // A section without a heading-derived name is structural noise,
            // not an addressable unit - skip it instead of indexing a row
            // that cannot be named, validated or read by heading.
            if cat == "section" && child.get_name().is_none() {
                continue;
            }
            let mut item = IndexItem {
                category: cat.to_string(),
                name: child.get_name().unwrap_or_default(),
                sig: signature(child),
                line: child.start_line,
                node_path: child.path.clone(),
                methods: Vec::new(),
            };
            if is_container(&child.node_type) {
                // Methods sit behind a wrapper ("declaration_list", class
                // body, ...) — scan up to TWO levels inside the container,
                // fn-category items only.
                fn collect(nodes: &[TreeNode], depth: usize, out: &mut Vec<IndexItem>) {
                    for inner in nodes {
                        if let Some(inner_cat) = item_category(&inner.node_type) {
                            if matches!(inner_cat, "fn") {
                                out.push(IndexItem {
                                    category: inner_cat.to_string(),
                                    name: inner.get_name().unwrap_or_default(),
                                    sig: signature(inner),
                                    line: inner.start_line,
                                    node_path: inner.path.clone(),
                                    methods: Vec::new(),
                                });
                                continue;
                            }
                        }
                        if depth > 0 {
                            collect(&inner.children, depth - 1, out);
                        }
                    }
                }
                collect(&child.children, 1, &mut item.methods);
            }
            items.push(item);
            if cat == "section" {
                // Markdown sections nest arbitrarily (a section holds its
                // subsections), so the whole chain is listed FLAT: every
                // row carries its own heading-derived name + line +
                // node_path, which is what makes "what is in this doc?"
                // answerable from the index without walking the tree.
                collect_sections(&child.children, &mut items);
            }
        }
    }
    items
}

/// Nested Markdown sections, flattened into item rows (see the recursion
/// site in [`extract_items`]). Recurses through unnamed wrappers so a named
/// subsection under an unnamed parent is never lost.
fn collect_sections(children: &[TreeNode], out: &mut Vec<IndexItem>) {
    for node in children {
        if node.node_type == "section" {
            if let Some(name) = node.get_name() {
                out.push(IndexItem {
                    category: "section".to_string(),
                    name,
                    sig: signature(node),
                    line: node.start_line,
                    node_path: node.path.clone(),
                    methods: Vec::new(),
                });
            }
            collect_sections(&node.children, out);
        }
    }
}

// ── Intro splicing ───────────────────────────────────────────────────────────

/// Parse `<!-- intro: KEY --> body <!-- /intro -->` blocks from an intro file.
/// Unknown keys are reported as a warning list so stale intros SURFACE
/// (a silently dropped intro is the §10 pattern: work done, no effect).
pub fn parse_intros(text: &str) -> (BTreeMap<String, String>, Vec<String>) {
    let mut map = BTreeMap::new();
    let mut unknown = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("<!-- intro:") {
        let after = &rest[start + "<!-- intro:".len()..];
        let Some(key_end) = after.find("-->") else {
            break;
        };
        let key = after[..key_end].trim().to_string();
        let body_start = after[key_end + 3..]
            .strip_prefix('\n')
            .unwrap_or(&after[key_end + 3..]);
        let Some(close) = body_start.find("<!-- /intro -->") else {
            break;
        };
        map.insert(key, body_start[..close].trim().to_string());
        rest = &body_start[close + "<!-- /intro -->".len()..];
    }
    // Report keys present in text but never closed/paired — a typo should
    // shout, not vanish.
    for line in text.lines().filter(|l| l.contains("<!-- intro:")) {
        let key = line
            .split("<!-- intro:")
            .nth(1)
            .and_then(|s| s.split("-->").next())
            .unwrap_or("")
            .trim();
        if !map.contains_key(key) {
            unknown.push(key.to_string());
        }
    }
    (map, unknown)
}

// ── Generation ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct CodeIndexOptions {
    pub extensions: Vec<String>,
    pub max_sig: usize,
    pub intro_file: Option<PathBuf>,
    pub json: bool,
    /// Paths the index must never describe (the `-o` artifact target, MCP
    /// custom artifacts). SELF-EXCLUSION (2026-12-15): the artifact indexing
    /// its own line count made every render land one step behind a fixed
    /// point (issue log 2026-12-15). The canonical
    /// `<root>/code-index.md` is ALWAYS excluded on top of these.
    pub exclude_paths: Vec<PathBuf>,
}

impl Default for CodeIndexOptions {
    fn default() -> Self {
        Self {
            // The capability registry is the ONE source for this list
            // (src/parser/caps.rs): only extensions whose parsed trees yield
            // NAMED items (measured per format) — an extension without a real
            // parser or without nameable structure would pollute the index
            // with content-free rows, worse than skipping the file because
            // the row looks indexed. Markdown joined 2026-12-02 (sections are
            // named by heading text); TOML/YAML/JSON measured 0 named nodes
            // and stay out.
            extensions: crate::parser::caps::structural_index_extensions()
                .iter()
                .map(|s| s.to_string())
                .collect(),
            max_sig: 110,
            intro_file: None,
            json: false,
            exclude_paths: Vec::new(),
        }
    }
}

pub(crate) fn git_facts(root: &Path) -> (String, bool) {
    let rev = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "no-git".to_string());
    let dirty = std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(root)
        .output()
        .ok()
        .map(|o| !o.stdout.is_empty())
        .unwrap_or(false);
    (rev, dirty)
}

/// Files changed in the working tree, as paths relative to the index root:
/// `git diff --name-only HEAD` (staged + unstaged) plus untracked files, so a
/// brand-new file is not silently missing from "what did I change?".
/// Sorted and deduped; an empty vec when git is unavailable — the caller
/// reports zero rather than pretending.
pub fn changed_files_from_git(root: &Path) -> Vec<String> {
    let run = |args: &[&str]| -> Vec<String> {
        std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .map(|l| l.trim().replace('\\', "/"))
                    .filter(|l| !l.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut files = run(&["diff", "--name-only", "HEAD"]);
    files.extend(run(&["ls-files", "--others", "--exclude-standard"]));
    files.sort();
    files.dedup();
    files
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct FileIndex {
    pub(crate) path: String,
    pub(crate) lines: usize,
    pub(crate) items: Vec<IndexItem>,
}

/// Canonical stored/displayed path: POSIX separators, relative to the index
/// root — the shared identity contract for the direct path, the DB rows and
/// both render paths (review decision #11).
pub(crate) fn canonical_rel_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Render the final document (JSON or markdown). Shared by the direct path
/// and the DB projection — byte parity modulo stamp lines is a tested
/// invariant (review decision #5). `notices` become trailing warning lines
/// (DB recovery, root normalization); the direct path passes none.
pub(crate) fn render_doc(
    indexed: &[FileIndex],
    warned_files: &[String],
    rev: &str,
    dirty: bool,
    opts: &CodeIndexOptions,
    root: &Path,
    notices: &[String],
) -> anyhow::Result<String> {
    if opts.json {
        let files: Vec<FileIndex> = indexed
            .iter()
            .map(|f| FileIndex {
                path: f.path.clone(),
                lines: f.lines,
                items: f
                    .items
                    .iter()
                    .map(|i| render_item(i, opts.max_sig))
                    .collect(),
            })
            .collect();
        let doc = serde_json::json!({
            "generator": format!("gnawtreewriter {}", env!("CARGO_PKG_VERSION")),
            "git_rev": rev,
            "git_dirty": dirty,
            "generated_at_utc": chrono::Utc::now().to_rfc3339(),
            "files": files,
        });
        return Ok(serde_json::to_string_pretty(&doc)?);
    }

    // ── Markdown assembly ──
    let (intros, unknown_intros) = match &opts.intro_file {
        Some(f) => {
            let text = std::fs::read_to_string(f)
                .with_context(|| format!("reading intro file {}", f.display()))?;
            parse_intros(&text)
        }
        None => (BTreeMap::new(), Vec::new()),
    };

    let mut head = String::new();
    // Canonicalize BEFORE taking the name: `code-index .` and
    // `code-index /abs/path` must render the same title, otherwise the
    // artifact's content depends on how the root was spelled (`. ` produced
    // "# CODE-INDEX — ."). Found 2026-11-11 while wiring `--check` into CI.
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let root_name = root
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| root.to_string_lossy().to_string());
    head.push_str(&format!("# CODE-INDEX — {root_name}\n\n"));
    // No timestamp and no git rev in the stamp, on purpose (2026-11-11): both
    // made this tracked file dirty on every regeneration and every commit — the
    // rev recorded the HEAD that produced it, and committing moved HEAD, so the
    // tree never came clean. Git history holds the "generated when" answer for
    // free; staleness is content-based (`code-index check` compares body hashes).
    head.push_str(&format!(
        "> Generated by gnawtreewriter {} · content-stamped, not rev-stamped\n",
        env!("CARGO_PKG_VERSION"),
    ));
    head.push_str(
        "> Rebuild: `gnawtreewriter code-index <root> -o code-index.md --intro <intro-file>`\n",
    );
    head.push_str("> Stale if `code-index --check` fails — re-run the command; NEVER edit the generated content by hand.\n> Merge conflict in code-index.md: take either side and re-run the tool — never hand-merge (P3).\n"
);

    // Body: everything from the first "## " section — the hash-gated part
    // (review decision #6). Built separately so the header can carry the
    // body's drift hash for the fast tier of the check gate.
    let mut body = String::new();

    // Tree section — directories that contain included files.
    body.push_str("## Tree\n\n```\n");
    let mut by_dir: BTreeMap<String, Vec<&FileIndex>> = BTreeMap::new();
    for f in indexed {
        let dir = match f.path.rfind('/') {
            Some(i) => f.path[..i].to_string(),
            None => ".".to_string(),
        };
        by_dir.entry(dir).or_default().push(f);
    }
    for (dir, fs) in &by_dir {
        body.push_str(&format!("{dir}/\n"));
        for f in fs {
            let name = f.path.rsplit('/').next().unwrap_or(&f.path);
            body.push_str(&format!(
                "  {name} ({} lines)
",
                f.lines
            ));
        }
    }
    body.push_str("```\n\n");

    // Sections per directory, intros spliced. The intro FILE is the only
    // intro source (review decision #2) — no DB copy exists to diverge.
    for (dir, fs) in &by_dir {
        body.push_str(&format!("## {dir}/\n\n"));
        if let Some(intro) = intros.get(dir) {
            body.push_str(intro);
            body.push_str("\n\n");
        }
        for f in fs {
            let name = f.path.rsplit('/').next().unwrap_or(&f.path);
            body.push_str(&format!(
                "### {name} ({} lines)
",
                f.lines
            ));
            if f.items.is_empty() {
                body.push_str("_(no top-level items)_\n");
            }
            for item in &f.items {
                body.push_str(&format!(
                    "- `{}` :{}\n",
                    truncate_sig(&item.sig, opts.max_sig),
                    item.line
                ));
                for m in &item.methods {
                    body.push_str(&format!(
                        "  - `{}` :{}\n",
                        truncate_sig(&m.sig, opts.max_sig),
                        m.line
                    ));
                }
            }
            body.push('\n');
        }
    }

    if !unknown_intros.is_empty() {
        body.push_str(&format!(
            "> ⚠ intros without a section (stale/typo — no effect): {}
",
            unknown_intros.join(", ")
        ));
    }
    if !warned_files.is_empty() {
        body.push_str(&format!(
            "> ⚠ {} file(s) with syntax warnings (partial AST; items may be missing):
",
            warned_files.len()
        ));
        for w in warned_files {
            body.push_str(&format!(">   - {w}\n"));
        }
    }
    for n in notices {
        body.push_str(&format!("> ⚠ {n}\n"));
    }

    // Content-hash stamp: the body's drift hash rides in the header so
    // `--check` can catch hand-edits without re-parsing (fast tier).
    let mut out = head;
    out.push_str(&format!("> Body-hash: {}\n\n", body_hash(&body)));
    out.push_str(&body);
    Ok(out)
}

/// One item as rendered in JSON: presentation truncation applied, matching
/// the markdown path (pre-Phase-1 --json behavior preserved).
fn render_item(i: &IndexItem, max_sig: usize) -> IndexItem {
    IndexItem {
        category: i.category.clone(),
        name: i.name.clone(),
        sig: truncate_sig(&i.sig, max_sig),
        line: i.line,
        node_path: i.node_path.clone(),
        methods: i.methods.iter().map(|m| render_item(m, max_sig)).collect(),
    }
}

/// Generate the code index for `root`. Fails ONLY if no source files were
/// found at all — an index that silently renders empty is worse than an error.
pub fn generate_index(root: &Path, opts: &CodeIndexOptions) -> anyhow::Result<String> {
    let exts: Vec<&str> = opts.extensions.iter().map(|s| s.as_str()).collect();
    let mut files = crate::core::file_walker::walk_source_files_filtered(root, &exts);
    if files.is_empty() {
        anyhow::bail!(
            "no source files found under {} (extensions: {}) — wrong root?",
            root.display(),
            exts.join(",")
        );
    }
    files.sort();

    let mut indexed: Vec<FileIndex> = Vec::new();

    // SELF-EXCLUSION (2026-12-15): never index the artifact itself — see
    // CodeIndexOptions::exclude_paths. Indexing its own line count made every
    // render land one step behind a fixed point (issue log 2026-12-15).
    let exclusions = artifact_exclusions(root, opts);
    files.retain(|p| !path_is_excluded(p, &exclusions));
    let mut warned_files: Vec<String> = Vec::new();
    for path in &files {
        let source =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let parser = get_parser(path)?;
        // Lenient parse: a localized syntax error must not kill the whole
        // file's index (READ path — partial tree + warning beats nothing).
        let (res, warning) = parser.parse_lenient(&source);
        let tree = res.with_context(|| format!("parsing {}", path.display()))?;
        if let Some(w) = warning {
            warned_files.push(format!(
                "{} ({} @ line {})",
                canonical_rel_path(root, path),
                w.message,
                w.line
            ));
        }
        let lines = source.lines().count();
        let items = extract_items(&tree);
        indexed.push(FileIndex {
            path: canonical_rel_path(root, path),
            lines,
            items,
        });
    }
    // Deterministic order across paths: both render paths (direct + DB)
    // must agree byte-for-byte; string sort is the shared contract.
    indexed.sort_by(|a, b| a.path.cmp(&b.path));

    let (rev, dirty) = git_facts(root);
    render_doc(&indexed, &warned_files, &rev, dirty, opts, root, &[])
}

/// Drift hash for the check gate (md5 — integrity signal, not adversarial;
/// same hasher as the rest of the codebase).
pub fn body_hash(body: &str) -> String {
    format!("{:x}", md5::compute(body.as_bytes()))
}

/// Paths whose content the index must never describe: the canonical artifact
/// (`<root>/code-index.md`) plus every explicit exclusion (`-o` target).
/// SELF-EXCLUSION (2026-12-15) — see CodeIndexOptions::exclude_paths.
pub(crate) fn artifact_exclusions(root: &Path, opts: &CodeIndexOptions) -> Vec<PathBuf> {
    let mut v = vec![root.join("code-index.md")];
    v.extend(opts.exclude_paths.iter().cloned());
    v
}

/// True when `file` IS one of `exclusions` — compared on canonical forms so
/// relative/absolute spellings and symlinks agree; a not-yet-existing artifact
/// (first render) resolves through its parent instead.
pub(crate) fn path_is_excluded(file: &Path, exclusions: &[PathBuf]) -> bool {
    let canon_file = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    for e in exclusions {
        if let Ok(c) = std::fs::canonicalize(e) {
            if c == canon_file {
                return true;
            }
            continue;
        }
        if let (Some(parent), Some(name)) = (e.parent(), e.file_name()) {
            if let Ok(pc) = std::fs::canonicalize(parent) {
                if pc.join(name) == canon_file {
                    return true;
                }
            }
        }
    }
    false
}

/// Split a rendered markdown doc into (header, body) at the first section
/// heading. The body is what the gate hashes and compares.
fn split_header_body(doc: &str) -> Option<(&str, &str)> {
    let idx = doc.find("\n## ")?;
    Some((&doc[..idx + 1], &doc[idx + 1..]))
}

/// Phase 2 check verdict — failures are human-readable lines.
pub struct CheckResult {
    pub ok: bool,
    pub fixed: bool,
    pub failures: Vec<String>,
}

/// The content-hash gate (review decision #6), DB-free by construction (P6).
/// Fast tier: the committed body vs its own Body-hash header — catches
/// hand-edits and partial writes without parsing. Full tier: a fresh direct
/// render vs the committed body — catches staleness. No rev-string logic.
/// `fix` rewrites the artifact from the fresh render.
pub fn check_index(
    root: &Path,
    committed: &Path,
    opts: &CodeIndexOptions,
    fix: bool,
) -> anyhow::Result<CheckResult> {
    let mut failures = Vec::new();
    let old = std::fs::read_to_string(committed)
        .with_context(|| format!("reading committed index {}", committed.display()))?;
    let Some((_, old_body)) = split_header_body(&old) else {
        anyhow::bail!(
            "{} has no section heading — not a code-index artifact?",
            committed.display()
        );
    };
    match old
        .lines()
        .find_map(|l| l.strip_prefix("> Body-hash: "))
        .map(str::trim)
    {
        Some(h) if h == body_hash(old_body) => {}
        Some(_) => failures.push(
            "body does not match its own Body-hash header — hand-edited or partially written"
                .to_string(),
        ),
        None => failures
            .push("no Body-hash header — artifact predates the gate, regenerate".to_string()),
    }
    // Full tier: fresh render, body vs body — stamps are never compared.
    let fresh = generate_index(root, opts)?;
    let (_, fresh_body) = split_header_body(&fresh).unwrap_or(("", fresh.as_str()));
    if fresh_body != old_body {
        failures.push("stale: committed body differs from a fresh render".to_string());
    }
    let mut fixed = false;
    if !failures.is_empty() && fix {
        std::fs::write(committed, &fresh)
            .with_context(|| format!("writing {}", committed.display()))?;
        fixed = true;
    }
    Ok(CheckResult {
        ok: failures.is_empty(),
        fixed,
        failures,
    })
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    const RUST_SAMPLE: &str = r#"//! Module doc.
use std::fmt;

/// A config thing.
#[derive(Clone)]
pub struct Motor { pub port: u16 }

pub enum Mode { Fast, Slow }

impl Motor {
    pub fn new(port: u16) -> Self { Self { port } }
    fn hidden(&self) -> u16 { self.port }
}

mod tests {
    fn this_should_not_appear() {}
}

pub async fn run_tick(a: u8) -> u8 { a }
"#;

    fn parse_sample(code: &str) -> TreeNode {
        let parser = crate::parser::get_parser(Path::new("x.rs")).unwrap();
        parser.parse_lenient(code).0.unwrap()
    }

    #[test]
    fn extracts_top_level_items_and_impl_methods() {
        let tree = parse_sample(RUST_SAMPLE);
        let items = extract_items(&tree);
        let cats: Vec<&str> = items.iter().map(|i| i.category.as_str()).collect();
        assert!(cats.contains(&"struct"), "struct saknas: {cats:?}");
        assert!(cats.contains(&"enum"), "enum saknas: {cats:?}");
        assert!(cats.contains(&"impl"), "impl saknas: {cats:?}");
        assert!(cats.contains(&"fn"), "topp-fn saknas: {cats:?}");
        // mod tests must NOT yield its inner fn — no item named after it recursed.
        assert!(
            !items.iter().any(|i| {
                i.sig.contains("this_should_not_appear") || i.name == "this_should_not_appear"
            }),
            "tests-mod läckte in i indexet"
        );
        // Names and dot-paths are captured (the consumer revalidation key).
        let st = items.iter().find(|i| i.category == "struct").unwrap();
        assert_eq!(st.name, "Motor");
        assert!(!st.node_path.is_empty(), "node_path saknas");
        // impl carries its two methods.
        let imp = items.iter().find(|i| i.category == "impl").unwrap();
        assert_eq!(imp.methods.len(), 2, "impl-metoder: {:?}", imp.methods);
        assert!(imp.methods.iter().any(|m| m.sig.contains("hidden")));
        assert!(imp.methods.iter().all(|m| !m.node_path.is_empty()));
    }

    #[test]
    fn signatures_truncate_at_limit() {
        let tree = parse_sample(RUST_SAMPLE);
        let items = extract_items(&tree);
        // run_tick lives at line 19 of the sample — stored signatures are
        // NOT presentation-truncated; verify truncation at the render step.
        let f = items
            .iter()
            .find(|i| i.category == "fn" && i.line == 19)
            .unwrap();
        assert!(f.sig.contains("run_tick"));
        assert!(
            !f.sig.ends_with('…'),
            "lagring ska inte trunkera: {}",
            f.sig
        );
        let t = truncate_sig(&f.sig, 20);
        assert!(t.chars().count() <= 21, "truncering: {t}");
        assert!(t.ends_with('…'), "trunkeringsmarkering: {t}");
        assert_eq!(truncate_sig("short", 20), "short");
    }

    #[test]
    fn intro_blocks_parse_and_flag_unknown() {
        let text = "<!-- intro: crates/a -->\nA-text\n<!-- /intro -->\nmellan\n<!-- intro: crates/b -->\nB\n<!-- /intro -->";
        let (map, unknown) = parse_intros(text);
        assert_eq!(map.get("crates/a").map(String::as_str), Some("A-text"));
        assert_eq!(map.get("crates/b").map(String::as_str), Some("B"));
        assert!(unknown.is_empty());
        let (map2, unknown2) = parse_intros("<!-- intro: stale -->\nX"); // saknar /intro
        assert!(map2.is_empty());
        assert_eq!(
            unknown2,
            vec!["stale".to_string()],
            "okopplat intro ska skrika"
        );
    }

    #[test]
    fn keyword_fallback_matches_grammar_variants() {
        assert_eq!(item_category("function_declaration"), Some("fn"));
        assert_eq!(item_category("class_definition"), Some("class"));
        assert_eq!(item_category("some_new_thing_function_node"), Some("fn"));
        // Bare kinds are tree-sitter KEYWORD TOKENS — must never match.
        assert_eq!(item_category("impl"), None);
        assert_eq!(item_category("fn"), None);
        assert_eq!(item_category("struct"), None);
        assert_eq!(item_category("identifier"), None);
    }

    /// Markdown sections are index items named by heading text - the code
    /// index must answer "what is in this doc?" (adoption report 2026-12-02:
    /// sections were invisible to the whole index chain). Hermetic: the
    /// fixture lives in a tempdir, never the repo root.
    #[test]
    fn markdown_sections_are_extracted_with_names_and_paths() {
        let md = "# Top\n\ntext under top.\n\n## Alpha\n\nalpha body.\n\n### Deep\n\ndeep body.\n\n## Beta\n\nbeta body.\n";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.md");
        std::fs::write(&path, md).unwrap();
        let parser = crate::parser::get_parser(&path).expect("markdown parser");
        let tree = parser.parse(md).expect("markdown parse");
        let items = extract_items(&tree);

        let names: Vec<&str> = items
            .iter()
            .filter(|i| i.category == "section")
            .map(|i| i.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["Top", "Alpha", "Deep", "Beta"],
            "nested sections must be listed flat, named by heading text"
        );
        let alpha = items.iter().find(|i| i.name == "Alpha").unwrap();
        assert_eq!(alpha.category, "section");
        assert!(!alpha.node_path.is_empty(), "sections carry a node path");
        assert!(alpha.line > 1, "Alpha section starts after the intro lines");
    }

    /// A config format measured at 0 named nodes (TOML, 2026-12-02) must not
    /// leak noise rows even if an extension list ever grew wrong: the
    /// section arm only fires for NAMED sections.
    #[test]
    fn item_category_section_is_the_only_prose_arm() {
        assert_eq!(item_category("section"), Some("section"));
        assert_eq!(item_category("pair"), None);
        assert_eq!(item_category("bare_key"), None);
        assert_eq!(item_category("table"), None);
    }
}
