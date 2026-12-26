// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::core::{
    blast, find_project_root, gnaw_diff, gnaw_find, gnaw_graph, gnaw_refactor, inspect,
    visualizer::TreeVisualizer, EditOperation, GnawTreeWriter, RestorationEngine, TagManager,
    TransactionLog, UndoRedoManager,
};
#[cfg(any(feature = "ai", test))]
use crate::llm::harmony::{Harmony, HarmonyVerdict};
#[cfg(feature = "ai")]
use crate::llm::{GnawSenseBroker, SemanticIndexManager, SenseResponse};
use crate::parser::TreeNode;
use anyhow::{Context, Result};
use colored::Colorize;
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};

#[derive(Subcommand)]
/// Manage the MCP server (Model Context Protocol).
///
/// Use the `serve` subcommand to run a minimal JSON-RPC HTTP endpoint locally.
/// Examples:
///   gnawtreewriter mcp serve --addr 127.0.0.1:8080 --token secret
///   MCP_TOKEN=secret gnawtreewriter mcp serve --addr 0.0.0.0:8080
enum McpSubcommands {
    /// Start MCP server (JSON-RPC over HTTP).
    ///
    /// Options:
    ///   --addr <ADDR>    Address to bind (default: 127.0.0.1:8080)
    ///   --token <TOKEN>  Optional Bearer token for basic auth (can also be set via MCP_TOKEN)
    Serve {
        /// Address to bind (default: 127.0.0.1:8080)
        #[arg(long, default_value = "127.0.0.1:8080")]
        addr: String,
        #[arg(long)]
        /// Optional bearer token for basic auth. If omitted, `MCP_TOKEN` environment variable will be used.
        token: Option<String>,
    },
    /// Start MCP server over Stdio (Standard Input/Output).
    /// Recommended for local integration with Claude Desktop, Zed, or Gemini CLI.
    Stdio,
    /// Check MCP server status and list available tools.
    ///
    /// Options:
    ///   --url <URL>     Server URL (default: http://127.0.0.1:8080/)
    ///   --token <TOKEN>  Optional bearer token (can also be set via MCP_TOKEN)
    Status {
        /// Server URL (default: http://127.0.0.1:8080/)
        #[arg(long, default_value = "http://127.0.0.1:8080/")]
        url: String,
        #[arg(long)]
        /// Optional bearer token for basic auth. If omitted, `MCP_TOKEN` environment variable will be used.
        token: Option<String>,
    },
}

use similar::{ChangeTag, TextDiff};

#[derive(Parser)]
#[command(name = "gnawtreewriter")]
#[command(version)]
#[command(about = "AI-native temporal code editor for tree-based editing")]
#[command(
    long_about = "GnawTreeWriter is a revolutionary tree-based code editor designed for AI-assisted development.
It provides temporal project management, multi-file restoration, and session-based rollback capabilities.

Quick start: gnawtreewriter analyze <file> to see the structure, then edit specific nodes safely.
For help with specific commands, use: gnawtreewriter <command> --help"
)]
pub struct Cli {
    #[command(subcommand)]
    command: Commands,
    #[arg(long, global = true)]
    /// Show what would happen without making any changes
    dry_run: bool,
    #[arg(long, global = true)]
    /// Output machine-readable JSON for errors and results
    json: bool,
    // ── Attribution (see core::attribution) ────────────────────────────────
    // Voluntary and declared. NOT all roles need to be given, and absent means
    // unknown — nothing here is inferred. The tool (mechanism) is recorded by
    // the code path itself and cannot be set from here.
    #[arg(long, global = true)]
    /// A contributor who wrote/asked for the change (repeatable)
    author: Vec<String>,
    #[arg(long = "co-designer", global = true)]
    /// A contributor who took part in the design (repeatable)
    co_designer: Vec<String>,
    #[arg(long, global = true)]
    /// A contributor who reviewed it (repeatable)
    reviewer: Vec<String>,
    #[arg(long, global = true)]
    /// A contributor who initiated it (repeatable)
    initiator: Vec<String>,
    #[arg(long, global = true)]
    /// Optional model note; never implies authorship
    model: Option<String>,
    #[arg(long = "change-id", global = true)]
    /// Group the transactions of ONE logical change (may span files)
    change_id: Option<String>,
    #[arg(long = "task-id", global = true)]
    /// Group the changes of one task (a task may hold several changes)
    task_id: Option<String>,
}

/// The flags of ONE `code-index` invocation, so the handler takes a struct
/// instead of eight arguments (clippy too_many_arguments — the flag count grew
/// with `--json` on 2026-11-30).
struct CodeIndexArgs<'a> {
    path: &'a str,
    output: Option<&'a str>,
    opts: crate::core::code_index::CodeIndexOptions,
    db: bool,
    check: bool,
    fix: bool,
    to_stdout: bool,
    json: bool,
}

impl Cli {
    /// Turn the global flags into declared attribution. Empty flags produce an
    /// EMPTY attribution (no keys written), which is the honest default.
    ///
    /// Contributors are folded through `merged_with`, so ONE identity that holds
    /// several roles appears ONCE (`--author tuulikk --initiator tuulikk` is one
    /// contributor with two roles, not two entries).
    fn declared_attribution(&self) -> crate::core::attribution::Attribution {
        use crate::core::attribution::{Attribution, Contributor, ContributorKind, Role};
        let mut acc = Attribution::default();
        let mut add = |list: &[String], role: Role| {
            for id in list {
                // Kind is Unknown: the CLI cannot know whether "cline" is an
                // agent or a human, and guessing would be worse than not saying.
                let one = Attribution {
                    contributors: vec![Contributor::new(id, ContributorKind::Unknown, &[role])],
                    ..Default::default()
                };
                acc = acc.merged_with(&one);
            }
        };
        add(&self.author, Role::Author);
        add(&self.co_designer, Role::CoDesigner);
        add(&self.reviewer, Role::Reviewed);
        add(&self.initiator, Role::Initiator);

        acc.model = self.model.clone();
        acc.change_id = self.change_id.clone();
        acc.task_id = self.task_id.clone();
        acc
    }
}

#[allow(clippy::enum_variant_names, clippy::too_many_arguments)]
#[derive(Subcommand)]
enum Commands {
    /// Show the HEAD: a projection of the journal telling which content is
    /// applied per file and where it is VERIFIABLY stored. `--verify` re-reads
    /// the blobs and the working tree; nothing is ever repaired.
    Head {
        /// Re-read blobs + working files and report discrepancies
        #[arg(long)]
        verify: bool,
        /// Write the projection as a cache after computing it (default: no write)
        #[arg(long)]
        save: bool,
        /// Show declared attribution per file, WITH the denominator of what is
        /// unknown (absence is counted, never guessed)
        #[arg(long)]
        trace: bool,
    },
    /// Parse files and show their AST tree structure
    Analyze {
        paths: Vec<String>,
        #[arg(short, long, default_value = "json")]
        format: String,
        #[arg(long)]
        recursive: bool,
    },
    /// List all tree nodes for a file
    List {
        file_path: String,
        #[arg(short, long)]
        filter_type: Option<String>,
        #[arg(short, long, default_value = "100")]
        limit: usize,
        #[arg(short, long, default_value = "0")]
        offset: usize,
    },
    /// Show the content of a specific node
    Show {
        file_path: String,
        node_path: String,
    },
    /// Replace the content of a specific node
    Edit {
        file_path: String,
        #[arg(required_unless_present = "tag", required_unless_present = "ask")]
        node_path: Option<String>,
        #[arg(long)]
        tag: Option<String>,
        #[arg(
            required_unless_present = "source_file",
            required_unless_present = "ask"
        )]
        content: Option<String>,
        #[arg(long, conflicts_with = "content")]
        source_file: Option<String>,
        /// Let the local LFM2.5 model find the node and propose new content
        #[arg(long, conflicts_with_all = ["content", "source_file", "node_path", "tag"])]
        ask: Option<String>,
        /// With --ask: apply the change to every node matching the same
        /// pattern (rule-guided multi-edit), not just the first occurrence
        #[arg(long)]
        all: bool,
        /// Fail instead of editing when the resolved node's name differs from
        /// this. A numeric path is a POSITION and shifts on every
        /// insert/delete, so a cached path can silently hit another node
        /// (measured: one insert later, a cached path rewrote `fn a() {}`).
        #[arg(long)]
        expect_name: Option<String>,
        /// Stale-path guard: expected tree-sitter kind of the addressed node
        #[arg(long)]
        expect_kind: Option<String>,
        /// Stale-path guard: expected content hash (node_hash from locate/read_node)
        #[arg(long)]
        expect_hash: Option<String>,
        #[arg(short, long)]
        preview: bool,
        #[arg(long)]
        unescape_newlines: bool,
        #[arg(long)]
        force: bool,
        #[arg(long, short = 'n')]
        narrative: Option<String>,
    },
    /// Insert new content into a parent node
    Insert {
        file_path: String,
        #[arg(required_unless_present = "tag")]
        parent_path: Option<String>,
        #[arg(long)]
        tag: Option<String>,
        /// Optional so that no REQUIRED positional follows a conditionally
        /// required one — clap rejects that ordering (debug builds panicked on
        /// every `insert` invocation). Defaults to 1 at the call site.
        position: Option<usize>,
        #[arg(required_unless_present = "source_file")]
        content: Option<String>,
        #[arg(long, conflicts_with = "content")]
        source_file: Option<String>,
        /// Stale-path guard: expected identifier of the addressed parent/anchor node
        #[arg(long)]
        expect_name: Option<String>,
        /// Stale-path guard: expected tree-sitter kind of the addressed parent/anchor node
        #[arg(long)]
        expect_kind: Option<String>,
        /// Stale-path guard: expected content hash (node_hash) of the addressed parent/anchor node
        #[arg(long)]
        expect_hash: Option<String>,
        #[arg(short, long)]
        preview: bool,
        #[arg(long)]
        unescape_newlines: bool,
        #[arg(long, short = 'n')]
        narrative: Option<String>,
    },
    /// Undo recent edit operations
    Undo {
        #[arg(short, long, default_value = "1")]
        steps: usize,
        /// Show what would be undone — nothing is changed
        #[arg(long)]
        preview: bool,
        /// FILE scope: undo a file CREATION (removes it). Without this flag
        /// `undo` only reverts content inside files and never deletes them.
        #[arg(long)]
        files: bool,
    },
    /// Redo previously undone operations
    Redo {
        #[arg(short, long, default_value = "1")]
        steps: usize,
    },
    /// Show transaction history
    History {
        #[arg(short, long, default_value = "10")]
        limit: usize,
        #[arg(short, long, default_value = "table")]
        format: String,
    },
    /// Execute a batch of operations (spec JSON — ops: edit | insert | delete |
    /// insert_text | replace_text; fields and examples: BATCH_USAGE.md)
    Batch {
        /// Path to a batch JSON spec (mutually exclusive with --operations)
        file: Option<String>,
        /// Inline JSON array of operations or full batch object; '-' reads stdin (mutually exclusive with FILE)
        #[arg(long)]
        operations: Option<String>,
        #[arg(short, long)]
        preview: bool,
    },
    /// Search nodes by text or name
    Search {
        file_path: String,
        pattern: String,
        #[arg(short, long)]
        filter_type: Option<String>,
        #[arg(short, long)]
        limit: Option<usize>,
    },
    /// Get a high-level skeletal view
    Skeleton {
        file_path: String,
        #[arg(short, long, default_value = "2")]
        depth: usize,
        /// B3: include unnamed/comment/attribute nodes (default: outline
        /// mode — named structure only, noise collapsed with a count)
        #[arg(long)]
        raw: bool,
        /// Start the structured walk at this node path or declaration name
        #[arg(long)]
        focus: Option<String>,
        /// Cap on returned nodes in --json mode (default 500)
        #[arg(long, default_value_t = 500)]
        max_nodes: usize,
    },
    /// Generate a project code index (tree + per-file item skeletons)
    CodeIndex {
        /// Project root (default: current directory)
        #[arg(default_value = ".")]
        path: String,
        /// Write to file instead of stdout
        #[arg(short, long)]
        output: Option<String>,
        /// Splice hand-written intro blocks (<!-- intro: dir --> ... <!-- /intro -->)
        #[arg(long)]
        intro: Option<String>,
        /// Comma-separated file extensions to include
        /// (default: the built-in list from `CodeIndexOptions::default()`)
        #[arg(long, default_value = "")]
        extensions: String,
        /// Truncate signatures at this character count
        #[arg(long, default_value = "110")]
        max_sig: usize,
        /// Machine-readable JSON output (ignores --output)
        #[arg(long)]
        json: bool,
        /// Use the SQLite store (.gnawtreewriter_ai/code_index.db):
        /// incremental re-parse of changed files only, rendered from the
        /// DB (falls back to the direct path when the DB is busy)
        #[arg(long)]
        db: bool,
        /// Install a post-commit hook that refreshes the store + markdown
        /// after each commit (explicit, per-clone, never auto-stages — P4)
        #[arg(long)]
        install_hook: bool,
        /// Remove the gnawtreewriter block from the post-commit hook
        #[arg(long)]
        uninstall_hook: bool,
        /// Content-hash gate over the committed code-index.md (default
        /// <root>/code-index.md, override with --output): fast tier = body
        /// vs its own Body-hash header; full tier = fresh render vs body.
        /// DB-free by design (P6); non-zero exit on mismatch
        #[arg(long)]
        check: bool,
        /// With --check: rewrite the artifact when stale instead of failing
        #[arg(long)]
        fix: bool,
        /// Measure graph quality of the store (Phase 1 coverage harness,
        /// proposal 2026-11-09): resolution rate per relation type, D7
        /// source-identity classes and unresolved target classes.
        /// Read-only — never creates the store. JSON to stdout.
        #[arg(long)]
        coverage: bool,
        /// With --coverage: restrict every measure to this path prefix, so the
        /// rate and its denominator describe the same edges. "43 % of what?"
        #[arg(long)]
        scope: Option<String>,
        /// List dependency cycles in the store graph (rotation-deduped).
        /// Read-only; needs a store (run with --db first)
        #[arg(long)]
        cycles: bool,
        /// "What is affected if I change SYMBOL?" — forward reachability
        /// from every entity that DEFINES that bare name. Read-only
        #[arg(long)]
        impact: Option<String>,
        /// "Why does this edge exist?" — list the outgoing edges of SYMBOL with
        /// the resolution verdict per edge (unique_in_index / ambiguous_pick /
        /// unresolved) and how many entities share the target name
        #[arg(long)]
        why: Option<String>,
        /// Project the store onto FILE-level dependencies: which files depend
        /// on which, by how many edges. Read-only. Needs no new nodes — every
        /// relation row already carries its file, and the target's file comes
        /// from the resolved entity.
        #[arg(long)]
        file_graph: bool,
        /// With --file-graph: only edges where the from- or to-file contains
        /// this substring (both directions shown)
        #[arg(long)]
        focus: Option<String>,
        /// With --cycles: report cycles between FILES instead of between
        /// entities (strongly connected components, readable at project scale)
        #[arg(long)]
        by_file: bool,
        /// "What does this SYMBOL touch in other files?" — every outgoing edge
        /// that crosses a file boundary, with target file, symbol and line,
        /// plus who uses the symbol (incoming). Read-only
        #[arg(long)]
        touches: Option<String>,
        /// "What does my current change touch?" — the files in the working tree
        /// diff, each with its cross-file outgoing targets (where in the other
        /// file) and incoming users. Read-only
        #[arg(long)]
        changed: bool,
        /// Relation history from the store: what changed in the graph, per
        /// revision. Optional value filters the relation key (a symbol, a file
        /// prefix, any substring). Read-only
        #[arg(long, num_args = 0..=1, default_missing_value = "")]
        history: Option<String>,
        /// With --history: how many revisions back (default 5)
        #[arg(long)]
        last: Option<usize>,
        /// Onion skin: the count of each edge at the last N revisions, oldest
        /// first, ending at the current store — reconstructed by walking the
        /// recorded deltas backwards. Optional value filters the relation key
        #[arg(long, num_args = 0..=1, default_missing_value = "")]
        onion: Option<String>,
        /// With --onion: how many frames back (default 3)
        #[arg(long)]
        frames: Option<usize>,
        /// Hop bound for --cycles/--impact (default: 64 / 3)
        #[arg(long)]
        depth: Option<usize>,
        /// With --db: print the document instead of writing
        /// <root>/code-index.md (the default destination for a refresh)
        #[arg(long)]
        stdout: bool,
    },
    /// Scan doc comments for claims the code-index store cannot verify
    /// (T4 claim_scan: lie-CANDIDATES, anchored and ranked — not verdicts)
    ClaimScan {
        /// Project root (default: current directory)
        #[arg(default_value = ".")]
        path: String,
        /// Source files to scan, relative to root. Repeatable
        /// (--files a.rs --files b.rs) or comma-separated; default: every
        /// .rs file under src/
        #[arg(long, value_delimiter = ',')]
        files: Vec<String>,
    },
    /// Find pub surfaces nothing outside their own file refers to
    /// (T4 island_scan: island-CANDIDATES, ranked by method surface)
    IslandScan {
        /// Project root (default: current directory)
        #[arg(default_value = ".")]
        path: String,
        /// Only scan files under this path prefix (default: src/)
        #[arg(long)]
        prefix: Option<String>,
    },
    /// Compress source code by replacing function bodies with placeholders
    Compress {
        file_path: String,
        #[arg(short, long)]
        output: Option<String>,
        #[arg(short, long)]
        stats: bool,
    },
    /// Pack entire project into AI-optimized format
    Pack {
        #[arg(default_value = ".")]
        path: String,
        #[arg(short, long, default_value = "markdown")]
        format: String,
        #[arg(short, long)]
        compress: bool,
        #[arg(short, long)]
        output: Option<String>,
        #[arg(short, long)]
        include: Option<String>,
        /// Long-only: `-i` is taken by --include
        #[arg(long)]
        ignore: Option<String>,
        /// Long-only: `-i` belongs to --include
        #[arg(long)]
        instructions: Option<String>,
        #[arg(long)]
        no_redact: bool,
        #[arg(long, default_value = "0")]
        compress_threshold: usize,
    },
    /// Curate context for an AI agent based on task description
    Curate {
        /// Task description (what the agent is working on)
        task: String,
        #[arg(short, long, default_value = ".")]
        path: String,
        #[arg(short, long, default_value = "auto")]
        strategy: String,
        #[arg(short, long, default_value = "8000")]
        max_tokens: usize,
        /// Long-only: `-m` is taken by --max-tokens (clap rejects a duplicate
        /// short flag; in a release build it silently shadowed one of them)
        #[arg(long, default_value = "20")]
        max_files: usize,
        #[arg(short, long)]
        output: Option<String>,
    },
    /// Analyze project for AI context planning
    Stats {
        #[arg(default_value = ".")]
        path: String,
        #[arg(short, long, default_value = "json")]
        format: String,
    },
    /// Explore project with zoom levels (map-like navigation)
    Explore {
        /// Path to explore (file or directory)
        #[arg(default_value = "")]
        target: String,
        /// Zoom level: 0=overview, 1=directory, 2=file, 3=full
        #[arg(short, long, default_value = "0")]
        level: String,
        #[arg(short, long, default_value = "json")]
        format: String,
    },
    /// Comprehensive health check of the system
    Status,
    /// Generate a semantic code quality report
    SemanticReport { file_path: String },
    /// One-call repository overview (shake-style); repo-local code intelligence only — live app/API/runtime tracing belongs to Gnawdriver.
    Brief {
        /// Project root (default: current directory)
        #[arg(default_value = ".")]
        path: String,
    },
    /// Convert a unified diff to a batch
    DiffToBatch {
        diff_file: String,
        #[arg(short, long)]
        output: Option<String>,
        #[arg(short, long)]
        preview: bool,
    },
    /// Restore file to a specific transaction
    Restore {
        file_path: String,
        transaction_id: String,
        /// A bool cannot be positional: clap needs a value-taking action.
        /// Was `preview: bool` (positional), which panics the command table.
        #[arg(long)]
        preview: bool,
    },
    /// Simple search-and-replace
    QuickReplace {
        file: String,
        /// Values starting with '-' need no `--` separator (allow_hyphen_values):
        /// replacing "-1" is a normal edit, not a flag
        #[arg(allow_hyphen_values = true)]
        search: String,
        #[arg(allow_hyphen_values = true)]
        replace: String,
        /// Assert the occurrence count instead of the implicit "replace all"
        /// (silences the GTW_NARROW usage warning on deliberate multi-site sweeps)
        #[arg(long)]
        expected_matches: Option<usize>,
        #[arg(short, long)]
        preview: bool,
        #[arg(long)]
        unescape_newlines: bool,
    },
    /// Bulk insert content after lines matching a pattern across a file
    QuickInsert {
        file: String,
        #[arg(short, long)]
        after: String,
        #[arg(short, long)]
        filter: Option<String>,
        content: String,
        #[arg(short, long)]
        preview: bool,
        #[arg(long)]
        unique: bool,
        #[arg(long)]
        literal: bool,
    },
    /// AST-aware renaming
    Rename {
        symbol_name: String,
        new_name: String,
        path: String,
        #[arg(short, long)]
        recursive: bool,
        #[arg(short, long)]
        preview: bool,
    },
    /// Clone code structures
    Clone {
        source_file: String,
        source_path: String,
        #[arg(required_unless_present = "target_path")]
        target_file: Option<String>,
        #[arg(required_unless_present = "target_file")]
        target_path: Option<String>,
        #[arg(short, long)]
        preview: bool,
    },
    /// Debug hash calculation
    DebugHash { content: String },
    /// List all available commands with metadata (for tool integration)
    Commands {
        #[arg(long)]
        json: bool,
    },
    /// Start a new session
    SessionStart {
        #[arg(short, long)]
        name: Option<String>,
    },
    /// Manage the MCP server
    Mcp {
        #[command(subcommand)]
        command: McpSubcommands,
    },
    /// Restore entire project to a point in time
    RestoreProject {
        timestamp: String,
        #[arg(short, long)]
        preview: bool,
    },
    /// Restore specific files by timestamp
    RestoreFiles {
        #[arg(short, long)]
        since: String,
        #[arg(short, long)]
        files: Vec<String>,
        #[arg(short, long)]
        preview: bool,
    },
    /// Undo all changes from a session
    RestoreSession {
        session_id: String,
        #[arg(short, long)]
        preview: bool,
    },
    /// Move a node to a new location (atomically delete + reinsert)
    Move {
        source_file: String,
        source_path: String,
        #[arg(required_unless_present = "target_path")]
        target_file: Option<String>,
        #[arg(required_unless_present = "target_file")]
        target_path: Option<String>,
        /// Stale-path guard: expected identifier of the source node
        #[arg(long)]
        expect_name: Option<String>,
        /// Stale-path guard: expected tree-sitter kind of the source node
        #[arg(long)]
        expect_kind: Option<String>,
        /// Stale-path guard: expected content hash (node_hash) of the source node
        #[arg(long)]
        expect_hash: Option<String>,
        #[arg(short, long)]
        preview: bool,
    },
    /// Delete a node
    Delete {
        file_path: String,
        #[arg(required_unless_present = "tag")]
        node_path: Option<String>,
        #[arg(long)]
        tag: Option<String>,
        /// Stale-path guard: expected identifier of the node to delete
        #[arg(long)]
        expect_name: Option<String>,
        /// Stale-path guard: expected tree-sitter kind of the node to delete
        #[arg(long)]
        expect_kind: Option<String>,
        /// Stale-path guard: expected content hash (node_hash) of the node to delete
        #[arg(long)]
        expect_hash: Option<String>,
        #[arg(short, long)]
        preview: bool,
    },
    /// Add a property to a QML component
    AddProperty {
        file_path: String,
        target_path: String,
        name: String,
        r#type: String,
        value: String,
        #[arg(short, long)]
        preview: bool,
    },
    /// Add a child component to a QML component
    AddComponent {
        file_path: String,
        target_path: String,
        name: String,
        #[arg(short, long)]
        content: Option<String>,
        #[arg(short, long)]
        preview: bool,
    },
    /// Manage named references (tags)
    Tag {
        #[command(subcommand)]
        command: TagSubcommands,
    },
    /// Show examples and common workflows
    Examples {
        #[arg(short, long)]
        topic: Option<String>,
    },
    /// Interactive help wizard
    Wizard {
        #[arg(short, long)]
        task: Option<String>,
    },
    /// Lint files
    Lint {
        paths: Vec<String>,
        #[arg(short, long, default_value = "text")]
        format: String,
        #[arg(long)]
        recursive: bool,
        /// Path to a custom rules YAML file (default: builtin rules)
        #[arg(long)]
        rules: Option<String>,
        /// Only report rules at or above this severity (error|warning|info)
        #[arg(long)]
        severity: Option<String>,
        /// Only run a specific rule by id
        #[arg(long)]
        rule: Option<String>,
        /// Ad-hoc ast-grep-style pattern search ($X placeholders); reports matches without needing a stored rule
        #[arg(long)]
        pattern: Option<String>,
        /// Language for the ad-hoc pattern (required with --pattern)
        #[arg(long)]
        language: Option<String>,
        /// Apply fixes from rules that carry a fix template (default: report-only)
        #[arg(long)]
        fix: bool,
        /// With --fix: show the diff of planned fixes without writing
        #[arg(long)]
        preview: bool,
        /// Use the local LFM2.5 model to discover project-specific rules
        #[arg(long)]
        discover: bool,
    },
    /// Search for code semantically
    Sense {
        query: String,
        file: Option<PathBuf>,
        #[arg(long)]
        deep: bool,
        #[arg(long)]
        auto_index: bool,
    },
    /// Semantically insert code
    SenseInsert {
        file: PathBuf,
        anchor: String,
        content: String,
        #[arg(long, default_value = "after")]
        intent: String,
        #[arg(short, long)]
        preview: bool,
        #[arg(long, default_value_t = true)]
        include_diff: bool,
        #[arg(long)]
        expect_name: Option<String>,
        #[arg(long)]
        expect_kind: Option<String>,
        #[arg(long)]
        expect_hash: Option<String>,
        #[arg(long)]
        min_confidence: Option<f32>,
        #[arg(long)]
        ambiguity_margin: Option<f32>,
    },
    /// Explain a code node in plain language (LFM2.5)
    Explain {
        file: PathBuf,
        #[arg(long)]
        node: Option<String>,
        #[arg(long, default_value = "auto")]
        resolution: String,
    },
    /// Describe a file and persist the description as a CLAIM in the code index
    ///
    /// The description is anchored to the store's content hash, so it turns
    /// `stale` when the file changes and `invalid` when it disappears. Claims
    /// are optional enrichment (ROADMAP: never a gate) and always carry the
    /// producer that wrote them.
    Describe {
        file: PathBuf,
        /// Producer recorded with the claim (who said this)
        #[arg(long, default_value = "lfm25")]
        producer: String,
        /// Model note recorded with the claim
        #[arg(long, default_value = "LFM2.5-1.2B")]
        model: String,
        #[arg(long, default_value = "en")]
        language: String,
        /// What the model reads: skeleton (signatures, 3.3x faster) or source
        #[arg(long, default_value = "skeleton")]
        detail: String,
    },
    /// List persisted claims from the code index (read-only)
    Claims {
        /// Only this file (default: every claim)
        file: Option<String>,
    },
    /// Rank files by how much they are worth describing first (read-only)
    ///
    /// Deterministic: ranks come from signals already in the store (in-edges,
    /// out-edges, entities) plus claim lifecycle. No model participates, so a
    /// large and a small model see the same order.
    DescribeQueue {
        /// Only files under this prefix (default src/)
        #[arg(long, default_value = "src/")]
        prefix: String,
        /// Max rows (default 40)
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Summarize a directory hierarchically (LFM2.5)
    Summarize {
        path: PathBuf,
        #[arg(long, default_value_t = 50)]
        max_files: usize,
        #[arg(long, default_value = "auto")]
        resolution: String,
    },
    /// Investigate a question across the codebase (LFM2.5)
    Investigate {
        question: String,
        #[arg(long, default_value = "auto")]
        resolution: String,
    },
    /// Scaffold a new file
    Scaffold {
        file_path: PathBuf,
        /// Structural schema, e.g. `rust:mod(name:security, fn:validate)`.
        #[arg(long, conflicts_with_all = ["content", "from"])]
        schema: Option<String>,
        /// Raw content for the new file ("-" reads STDIN). Parse-validated
        /// before the write, and logged as CreateFile (revert with `undo --files`).
        #[arg(long)]
        content: Option<String>,
        /// Read the content from this file instead of a literal.
        #[arg(long)]
        from: Option<PathBuf>,
    },
    /// Repair a file whose syntax is broken (unbalanced braces today), with a
    /// preview by default and a verified write on `--apply`.
    Heal {
        file_path: PathBuf,
        /// Write the repair (default: show the proposal only).
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
    /// AI tools
    Ai {
        #[command(subcommand)]
        command: AiSubcommands,
    },
    /// Manage lint rules (add, list)
    Rules {
        #[command(subcommand)]
        command: RuleSubcommands,
    },
    /// Agentic Logging Framework
    Alf {
        message: Option<String>,
        #[arg(long, default_value = "writer")]
        actor: String,
        #[arg(long)]
        txn: Option<String>,
        #[arg(long, default_value = "intent")]
        kind: String,
        #[arg(long)]
        tag: Option<String>,
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        list: bool,
        #[arg(long, default_value = "10")]
        limit: usize,
    },
    /// Show version information
    Version,
    /// Run diagnostic health checks on parsers, backups, and logs
    Doctor {
        #[arg(short, long)]
        format: Option<String>,
    },
    /// Observe this machine's GTW MCP daemons with the shared identity contract
    ///
    /// Reports pid+start-ticks+boot (a PID alone is reused), whether a live client
    /// channel exists, and a per-process VERDICT with its reason. It terminates
    /// nothing: intervention stays a human decision, performed by
    /// `scripts/daemon-hygiene.sh`. Owner directive 2026-11-27: no automatic
    /// destructive action may rest on age, CPU time or a missing observation alone.
    Daemons {
        /// Idle minutes below which a daemon is never called inert
        #[arg(long, default_value_t = 30)]
        idle_min: u64,
        /// Machine-readable output
        #[arg(long)]
        json: bool,
    },
    /// Show which features need a model and which work without one
    ///
    /// A static, model-free table: where the model-free floor ends, which model
    /// each L3/L4 feature needs, and what happens without it. Also prints the
    /// installed models with their size on disk (the cost side of that choice).
    Capabilities {
        /// Machine-readable output
        #[arg(long)]
        json: bool,
    },
    /// Generate a project blueprint
    Blueprint {
        #[arg(short, long)]
        output: Option<String>,
    },
    /// Semantic edit
    SemanticEdit {
        file_path: String,
        query: String,
        #[arg(required_unless_present = "source_file")]
        content: Option<String>,
        #[arg(long, conflicts_with = "content")]
        source_file: Option<String>,
        #[arg(long, short = 'n')]
        narrative: Option<String>,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        preview: bool,
        #[arg(long)]
        expect_name: Option<String>,
        #[arg(long)]
        expect_kind: Option<String>,
        /// Stale-path guard: expected content hash (node_hash from locate/read_node)
        #[arg(long)]
        expect_hash: Option<String>,
        /// Optional confidence floor; omitted keeps the gate off
        #[arg(long)]
        min_confidence: Option<f32>,
        /// Optional top1-top2 ambiguity margin; omitted keeps the gate off
        #[arg(long)]
        ambiguity_margin: Option<f32>,
        #[arg(long, default_value_t = true)]
        include_diff: bool,
        /// full, compact, or auto; overrides include_diff
        #[arg(long)]
        diff_mode: Option<String>,
    },
    /// Find AST nodes across project files (gnaw-find)
    GnawFind {
        pattern: Option<String>,
        #[arg(long)]
        type_filter: Option<String>,
        #[arg(long, short = 'e')]
        extensions: Option<String>,
        #[arg(long)]
        text: Option<String>,
        #[arg(long, short = 'd')]
        directory: Option<String>,
        #[arg(long, default_value = "true")]
        recursive: bool,
        #[arg(long, short = 'm', default_value = "100")]
        max_results: usize,
        #[arg(long, short = 'o', default_value = "text")]
        format: String,
    },
    /// Advanced code inspection (gnaw-inspect)
    GnawInspect {
        file_path: Option<String>,
        #[arg(long, short = 'm')]
        mode: Option<String>,
        #[arg(long)]
        symbol: Option<String>,
        #[arg(long, default_value = "false")]
        recursive: bool,
        #[arg(long, short = 'd')]
        directory: Option<String>,
        #[arg(long, short = 'o')]
        format: Option<String>,
    },
    /// Change impact analysis (gnaw-blast)
    GnawBlast {
        file_path: String,
        node_path: String,
        #[arg(long, default_value = "false")]
        recursive: bool,
        #[arg(long, short = 'd')]
        directory: Option<String>,
        #[arg(long, short = 'o')]
        format: Option<String>,
    },
    /// Automated refactoring (gnaw-refactor)
    GnawRefactor {
        #[arg(long)]
        kind: String,
        file_path: String,
        node_path: String,
        #[arg(long)]
        new_name: Option<String>,
        #[arg(long)]
        target_location: Option<String>,
        #[arg(long)]
        recursive: bool,
    },
    /// Check file syntax without making changes (strict parse;
    /// nonzero exit on syntax error — what AGENTS.md workflows verify with)
    Validate {
        /// File to validate
        file: PathBuf,
    },
    /// AST-aware diff between files (gnaw-diff)
    GnawDiff {
        #[arg(long)]
        old_file: String,
        #[arg(long)]
        new_file: String,
        #[arg(long)]
        file_path: Option<String>,
        #[arg(long)]
        old_path: Option<String>,
        #[arg(long)]
        new_path: Option<String>,
        #[arg(long, short = 'o')]
        format: Option<String>,
    },
    /// Visualize code relations (gnaw-graph)
    GnawGraph {
        file_path: Option<String>,
        #[arg(long, default_value = "3")]
        max_depth: usize,
        #[arg(long)]
        include_external: bool,
        #[arg(long, short = 'f')]
        format: Option<String>,
    },
    /// Patch a literal substring INSIDE one AST node (find/replace scoped to the node)
    EditNodePatch {
        file_path: String,
        node_path: String,
        find: String,
        replace: String,
        /// Exact number of `find` occurrences inside the node (explicit; default 1)
        #[arg(long, default_value_t = 1)]
        expected_matches: usize,
        #[arg(short, long)]
        preview: bool,
        /// Stale-path guard: expected identifier of the node at node_path
        #[arg(long)]
        expect_name: Option<String>,
        /// Stale-path guard: expected tree-sitter kind of the node at node_path
        #[arg(long)]
        expect_kind: Option<String>,
        /// Stale-path guard: expected content hash (node_hash) of the node at node_path
        #[arg(long)]
        expect_hash: Option<String>,
        #[arg(long, default_value_t = true)]
        include_diff: bool,
    },
    /// Rename a symbol via the AST refactor core (preview + impact)
    RenameSymbol {
        file_path: String,
        node_path: String,
        new_name: String,
        #[arg(short, long)]
        recursive: bool,
        #[arg(short, long)]
        preview: bool,
        #[arg(long, default_value_t = true)]
        include_diff: bool,
        #[arg(long)]
        expect_name: Option<String>,
        #[arg(long)]
        expect_kind: Option<String>,
        #[arg(long)]
        expect_hash: Option<String>,
    },
}

#[derive(Subcommand)]
enum AiSubcommands {
    /// Setup AI models (downloads required files)
    Setup {
        #[arg(long)]
        /// Force re-download even if already present
        force: bool,
    },
    /// Show AI status and installed models
    Status,
    /// Measure this machine's inference speed and save a timing profile
    /// (used for time estimates in explain/summarize/investigate)
    Calibrate,
    /// Index the entire project for semantic search
    Index {
        /// Directory to index (defaults to project root)
        path: Option<PathBuf>,
        /// Use the GPU for this run (requires a build with --features cuda;
        /// still needs >=20% VRAM free). Overrides gnawtreewriter.yaml.
        /// Default: off — indexing runs on CPU.
        #[arg(long)]
        gpu: bool,
    },
    /// Generate an engineering report of recent structural changes
    Report {
        /// Number of recent entries to include
        #[arg(short, long, default_value = "10")]
        limit: usize,
        /// Path to save the report (defaults to stdout)
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Measure semantic-search quality: run an eval set of queries
    /// against the current index and report recall@1 / recall@k / MRR.
    /// Measurement only — the baseline for model and storage decisions.
    #[cfg(feature = "ai")]
    RecallEval {
        /// Path to the eval set (JSON array of {query, expect_file, expect_preview?})
        eval_path: PathBuf,
        /// How many hits count as a success (the k in recall@k)
        #[arg(long, default_value_t = 5)]
        k: usize,
        /// Emit the full report as JSON instead of a table
        #[arg(long)]
        json: bool,
        /// CALIBRATE instead of evaluating: a JSON array of query strings about
        /// concepts this repo does NOT contain. Together with the eval set this
        /// measures whether any single cosine can separate "answerable" from
        /// "absent concept" — and says so when it cannot.
        #[arg(long)]
        negatives: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum RuleSubcommands {
    /// Add a lint rule to gnawtreewriter.rules.yaml (validated before saving)
    Add {
        /// Rule id (unique, e.g. my_project_no_todo)
        id: String,
        /// Language the rule applies to (rust, python, javascript, ...)
        language: String,
        /// semgrep-like pattern with $X placeholders, e.g. "$X.unwrap()"
        pattern: String,
        /// Severity: error | warning | info (default: warning)
        #[arg(long, default_value = "warning")]
        severity: String,
        /// Human-readable message for findings
        #[arg(long)]
        /// Optional rewrite template ($X binds from the pattern match); validated on save
        #[arg(long)]
        fix: Option<String>,
        #[arg(long)]
        message: Option<String>,
    },
    /// List rules currently active (builtin + project)
    List,
}

#[derive(Subcommand)]
enum TagSubcommands {
    /// Add a named reference to a tree node path
    Add {
        /// File containing the node
        file_path: String,
        /// Dot-notation path to the node (use 'list' to find paths)
        node_path: String,
        /// Name to assign to this path
        name: String,
        /// Force overwrite if tag exists
        #[arg(short, long)]
        force: bool,
    },
    /// List all named references for a file
    List {
        /// File to list tags for
        file_path: String,
    },
    /// Remove a named reference
    Remove {
        /// File containing the tag
        file_path: String,
        /// Tag name to remove
        name: String,
    },
    /// Rename an existing tag
    Rename {
        /// File containing the tag
        file_path: String,
        /// Existing tag name
        old_name: String,
        /// New tag name
        new_name: String,
        /// Force overwrite if target exists
        #[arg(short, long)]
        force: bool,
    },
}
impl Cli {
    pub async fn run(self) -> Result<()> {
        let _json_mode = self.json;
        let global_json = _json_mode;
        let global_dry_run = self.dry_run;
        // Declared attribution is per-process context. It carries
        // `mechanism = cli` because THIS is the path that was invoked — write
        // paths may override it with their own (batch), but a path that merely
        // inherits the context (scaffold) must not end up with no mechanism at
        // all. Empty flags → no contributor keys written.
        let mut declared = self.declared_attribution();
        declared.mechanism = Some("cli".to_string());
        crate::core::attribution::set_process_attribution(declared);
        match self.command {
            Commands::Brief { path } => {
                let payload = crate::core::code_index_brief::brief(Path::new(&path))?;
                if global_json {
                    println!("{}", serde_json::to_string_pretty(&payload)?);
                } else {
                    println!("{}", crate::core::code_index_brief::format_text(&payload));
                }
            }
            Commands::RenameSymbol {
                file_path,
                node_path,
                new_name,
                recursive,
                preview,
                include_diff,
                expect_name,
                expect_kind,
                expect_hash,
            } => {
                let preview = preview || global_dry_run;
                Self::handle_rename_symbol(
                    &file_path,
                    &node_path,
                    &new_name,
                    recursive,
                    preview,
                    include_diff,
                    expect_name.as_deref(),
                    expect_kind.as_deref(),
                    expect_hash.as_deref(),
                )?;
            }
            Commands::EditNodePatch {
                file_path,
                node_path,
                find,
                replace,
                expected_matches,
                preview,
                expect_name,
                expect_kind,
                expect_hash,
                include_diff,
            } => {
                let preview = preview || global_dry_run;
                Self::handle_edit_node_patch(
                    &file_path,
                    &node_path,
                    &find,
                    &replace,
                    expected_matches,
                    preview,
                    expect_name.as_deref(),
                    expect_kind.as_deref(),
                    expect_hash.as_deref(),
                    include_diff,
                )?;
            }
            Commands::Analyze {
                paths,
                format: _fmt,
                recursive,
            } => {
                Self::handle_analyze(&paths, &_fmt, recursive)?;
            }
            Commands::List {
                file_path,
                filter_type,
                limit,
                offset,
            } => {
                let writer = GnawTreeWriter::new(&file_path)?;
                list_nodes(
                    &file_path,
                    writer.analyze(),
                    filter_type.as_deref(),
                    limit,
                    offset,
                );
            }
            Commands::Show {
                file_path,
                node_path,
            } => {
                let writer = GnawTreeWriter::new(&file_path)?;
                let body = writer.show_node(&node_path)?;
                let node_hash = writer.node_hash(&node_path).unwrap_or_default();
                println!("{body}");
                println!("node_hash: {node_hash}");
            }
            Commands::Edit {
                file_path,
                node_path,
                tag,
                content,
                source_file,
                ask,
                all,
                expect_name,
                expect_kind,
                expect_hash,
                preview,
                unescape_newlines,
                force,
                narrative,
            } => {
                if let Some(request) = ask {
                    if all {
                        Self::handle_edit_ask_all(&file_path, &request, preview, force)?;
                    } else {
                        Self::handle_edit_ask(&file_path, &request, preview, force)?;
                    }
                    return Ok(());
                }
                let preview = preview || global_dry_run;

                // Resolve target path from --tag flag, 'tag:<name>' positional, or explicit node_path
                let target_path = if let Some(tag_name) = tag {
                    let current_dir = std::env::current_dir()?;
                    let project_root = find_project_root(&current_dir);
                    let mgr = TagManager::load(&project_root)?;
                    mgr.get_path(&file_path, &tag_name).ok_or_else(|| {
                        anyhow::anyhow!("Tag '{}' not found for {}", tag_name, file_path)
                    })?
                } else if let Some(p) = node_path {
                    // Support inline 'tag:<name>' syntax in the positional node_path
                    if let Some(tag_name) = p.strip_prefix("tag:") {
                        let current_dir = std::env::current_dir()?;
                        let project_root = find_project_root(&current_dir);
                        let mgr = TagManager::load(&project_root)?;
                        mgr.get_path(&file_path, tag_name).ok_or_else(|| {
                            anyhow::anyhow!("Tag '{}' not found for {}", tag_name, file_path)
                        })?
                    } else {
                        p
                    }
                } else {
                    anyhow::bail!("Either node path or --tag must be specified for edit");
                };

                let content = resolve_content(content, source_file, unescape_newlines)?;
                let mut writer = GnawTreeWriter::new(&file_path)?;

                // B1 parity with MCP: a numeric path is a POSITION and shifts on
                // every insert/delete, so a cached path can resolve to a
                // DIFFERENT node. Without this guard the edit succeeds and
                // silently rewrites the wrong function (exit 0) — the worst
                // failure mode for an agent that caches paths between calls.
                Self::check_node_expectations(
                    &writer,
                    &target_path,
                    expect_name.as_deref(),
                    expect_kind.as_deref(),
                    expect_hash.as_deref(),
                )?;

                // Capture old node for visual diff
                let old_node = writer.analyze().clone().find_path(&target_path).cloned();
                let old_source = writer.get_source().to_string();

                let op = EditOperation::Edit {
                    node_path: target_path.clone(),
                    content,
                };
                if preview {
                    let modified = writer.preview_edit(op)?;
                    print_diff(&old_source, &modified);
                    let (removed, added) =
                        crate::core::text_edit::TextReplacement::line_diff_counts(
                            &old_source,
                            &modified,
                        );
                    println!(
                        "✓ edit preview (nothing written) — node {target_path}: changed_lines +{added} / -{removed}, validation: ast+duplicate_definitions"
                    );
                } else {
                    writer.edit(op, force)?;
                    let new_source = writer.get_source().to_string();
                    let (removed, added) =
                        crate::core::text_edit::TextReplacement::line_diff_counts(
                            &old_source,
                            &new_source,
                        );
                    if let Some(r) = writer.last_edit_receipt() {
                        println!(
                            "✓ applied & verified on disk (bytes changed: {})",
                            r.bytes_changed
                        );
                        println!("  node_path: {target_path}");
                        println!("  new_node_path: {}", r.new_node_path);
                        println!("  node_hash: {}", r.node_content_hash);
                        println!("  changed_lines: +{added} / -{removed}");
                        println!("  transaction_id: {}", r.transaction_id);
                        println!("  validation: ast+duplicate_definitions");
                        println!("  verified: {}", r.verified);
                    }
                    if let Some(impact) = writer.last_edit_impact() {
                        let sites = impact["sites"].as_array().map(|a| a.len()).unwrap_or(0);
                        let unresolved = impact["unresolved"].as_u64().unwrap_or(0);
                        println!(
                            "📊 Impact: {} caller(s) of changed signature {}{}",
                            impact["callers"].as_u64().unwrap_or(sites as u64),
                            impact["symbol"].as_str().unwrap_or(""),
                            if unresolved > 0 {
                                format!(" ({} unresolved)", unresolved)
                            } else {
                                String::new()
                            }
                        );
                        for site in impact["sites"].as_array().unwrap_or(&vec![]) {
                            println!("    ↳ {}", site.as_str().unwrap_or(""));
                        }
                    }
                    Self::show_visual_diff(
                        &writer,
                        &target_path,
                        old_node.as_ref(),
                        narrative.as_deref(),
                    );
                    show_hint();
                }
            }
            Commands::Insert {
                file_path,
                parent_path,
                tag,
                position,
                content,
                source_file,
                expect_name,
                expect_kind,
                expect_hash,
                preview,
                unescape_newlines,
                narrative,
            } => {
                let preview = preview || global_dry_run;
                let content = resolve_content(content, source_file, unescape_newlines)?;

                // Resolve parent path from --tag flag, 'tag:<name>' positional, or explicit parent_path
                let insert_parent = if let Some(tag_name) = tag {
                    let current_dir = std::env::current_dir()?;
                    let project_root = find_project_root(&current_dir);
                    let mgr = TagManager::load(&project_root)?;
                    mgr.get_path(&file_path, &tag_name).ok_or_else(|| {
                        anyhow::anyhow!("Tag '{}' not found for {}", tag_name, file_path)
                    })?
                } else if let Some(p) = parent_path {
                    if let Some(tag_name) = p.strip_prefix("tag:") {
                        let current_dir = std::env::current_dir()?;
                        let project_root = find_project_root(&current_dir);
                        let mgr = TagManager::load(&project_root)?;
                        mgr.get_path(&file_path, tag_name).ok_or_else(|| {
                            anyhow::anyhow!("Tag '{}' not found for {}", tag_name, file_path)
                        })?
                    } else {
                        p
                    }
                } else {
                    anyhow::bail!("Either parent path or --tag must be specified for insert");
                };

                let mut writer = GnawTreeWriter::new(&file_path)?;
                // Say WHICH node the path addressed. `0` is the first CHILD, not
                // the root — and getting that wrong is invisible otherwise.
                // Field finding 2026-11-11: three false bug reports in one day
                // came from misreading an insert that was behaving correctly.
                if let Some((path, node_type, name)) = writer.describe_node(&insert_parent) {
                    println!(
                        "parent: {node_type} '{}' (path {path})",
                        name.unwrap_or_else(|| "unnamed".to_string())
                    );
                } else {
                    println!("parent: (path {insert_parent} does not resolve — insert will fail)");
                }
                Self::check_node_expectations(
                    &writer,
                    &insert_parent,
                    expect_name.as_deref(),
                    expect_kind.as_deref(),
                    expect_hash.as_deref(),
                )?;
                let old_source = writer.get_source().to_string();
                let op = EditOperation::Insert {
                    parent_path: insert_parent.clone(),
                    position: position.unwrap_or(1),
                    content: content.clone(),
                };
                if preview {
                    let modified = writer.preview_edit(op)?;
                    print_diff(&old_source, &modified);
                    let (removed, added) =
                        crate::core::text_edit::TextReplacement::line_diff_counts(
                            &old_source,
                            &modified,
                        );
                    println!(
                        "✓ edit preview (nothing written) — parent {insert_parent}: changed_lines +{added} / -{removed}, validation: ast+duplicate_definitions"
                    );
                } else {
                    writer.edit(op, false)?;
                    let receipt = writer.last_edit_receipt().cloned();
                    let new_source = writer.get_source().to_string();
                    let (removed, added) =
                        crate::core::text_edit::TextReplacement::line_diff_counts(
                            &old_source,
                            &new_source,
                        );
                    let (new_node_path, node_hash) = writer
                        .inserted_node_after_edit(&old_source, &content)
                        .unwrap_or_default();
                    if let Some(r) = &receipt {
                        println!("✓ inserted (txn {})", r.transaction_id);
                        println!("  parent_path: {insert_parent}");
                        println!("  new_node_path: {new_node_path}");
                        println!("  node_hash: {node_hash}");
                        println!("  changed_lines: +{added} / -{removed}");
                        println!("  validation: ast+duplicate_definitions");
                        println!("  verified: {}", r.verified);
                    }
                    Self::show_visual_pulse(&writer, &insert_parent, narrative.as_deref());
                    show_hint();
                }
            }
            Commands::Delete {
                file_path,
                node_path,
                tag,
                expect_name,
                expect_kind,
                expect_hash,
                preview,
            } => {
                let preview = preview || global_dry_run;
                // Resolve target path from --tag flag, 'tag:<name>' positional, or explicit node_path
                let target_path = if let Some(tag_name) = tag {
                    let current_dir = std::env::current_dir()?;
                    let project_root = find_project_root(&current_dir);
                    let mgr = TagManager::load(&project_root)?;
                    mgr.get_path(&file_path, &tag_name).ok_or_else(|| {
                        anyhow::anyhow!("Tag '{}' not found for {}", tag_name, file_path)
                    })?
                } else if let Some(p) = node_path {
                    if let Some(tag_name) = p.strip_prefix("tag:") {
                        let current_dir = std::env::current_dir()?;
                        let project_root = find_project_root(&current_dir);
                        let mgr = TagManager::load(&project_root)?;
                        mgr.get_path(&file_path, tag_name).ok_or_else(|| {
                            anyhow::anyhow!("Tag '{}' not found for {}", tag_name, file_path)
                        })?
                    } else {
                        p
                    }
                } else {
                    anyhow::bail!("Either node path or --tag must be specified for delete");
                };

                let mut writer = GnawTreeWriter::new(&file_path)?;
                let ctx = writer.delete_context(&target_path);
                Self::check_node_expectations(
                    &writer,
                    &target_path,
                    expect_name.as_deref(),
                    expect_kind.as_deref(),
                    expect_hash.as_deref(),
                )?;
                let removed_name = ctx
                    .as_ref()
                    .and_then(|c| c.name.clone())
                    .unwrap_or_default();
                let removed_kind = ctx
                    .as_ref()
                    .map(|c| c.node_type.clone())
                    .unwrap_or_default();
                let removed_hash = ctx
                    .as_ref()
                    .map(|c| c.node_hash.clone())
                    .unwrap_or_default();
                let parent_path = ctx
                    .as_ref()
                    .map(|c| c.parent_path.clone())
                    .unwrap_or_default();
                let sibling_anchor = ctx
                    .as_ref()
                    .and_then(|c| c.sibling_anchor.as_ref())
                    .map(|s| format!("{} ({})", s.path, s.relation))
                    .unwrap_or_else(|| "(none)".to_string());
                let old_source = writer.get_source().to_string();
                let op = EditOperation::Delete {
                    node_path: target_path.clone(),
                };
                if preview {
                    let modified = writer.preview_edit(op)?;
                    print_diff(&old_source, &modified);
                    let (removed, added) =
                        crate::core::text_edit::TextReplacement::line_diff_counts(
                            &old_source,
                            &modified,
                        );
                    println!(
                        "✓ delete preview (nothing written) — node {target_path}: changed_lines +{added} / -{removed}\n  removed_name: {removed_name}\n  removed_kind: {removed_kind}\n  removed_hash: {removed_hash}\n  node_hash: {removed_hash}\n  parent_path: {parent_path}\n  sibling_anchor: {sibling_anchor}\n  validation: ast+duplicate_definitions"
                    );
                } else {
                    writer.edit(op, false)?;
                    let receipt = writer.last_edit_receipt().cloned();
                    let new_source = writer.get_source().to_string();
                    let (removed, added) =
                        crate::core::text_edit::TextReplacement::line_diff_counts(
                            &old_source,
                            &new_source,
                        );
                    let verified = receipt.as_ref().map(|r| r.verified).unwrap_or(false);
                    let txid = receipt
                        .as_ref()
                        .map(|r| r.transaction_id.clone())
                        .unwrap_or_default();
                    println!(
                        "✓ deleted node {target_path} from {file_path} (txn {txid})\n  node_path: {target_path}\n  removed_name: {removed_name}\n  removed_kind: {removed_kind}\n  removed_hash: {removed_hash}\n  node_hash: {removed_hash}\n  parent_path: {parent_path}\n  sibling_anchor: {sibling_anchor}\n  transaction_id: {txid}\n  changed_lines: +{added} / -{removed}\n  validation: ast+duplicate_definitions\n  verified: {verified}"
                    );
                    show_hint();
                }
            }
            Commands::AddProperty {
                file_path,
                target_path,
                name,
                r#type,
                value,
                preview,
            } => {
                let preview = preview || global_dry_run;
                let mut writer = GnawTreeWriter::new(&file_path)?;
                let property_code = format!("property {} {}: {}", r#type, name, value);
                let op = EditOperation::Insert {
                    parent_path: target_path.clone(),
                    position: 2,
                    content: property_code,
                };
                if preview {
                    let modified = writer.preview_edit(op)?;
                    print_diff(writer.get_source(), &modified);
                } else {
                    writer.edit(op, false)?;
                    println!("Successfully added property '{}' to {}", name, target_path);
                    show_hint();
                }
            }
            Commands::AddComponent {
                file_path,
                target_path,
                name,
                content,
                preview,
            } => {
                let preview = preview || global_dry_run;
                let mut writer = GnawTreeWriter::new(&file_path)?;
                let component_code = match content {
                    Some(c) => format!(
                        "{} {{
    {}
}}",
                        name, c
                    ),
                    None => format!(
                        "{} {{}}
",
                        name
                    ),
                };
                let op = EditOperation::Insert {
                    parent_path: target_path.clone(),
                    position: 1,
                    content: component_code,
                };
                if preview {
                    let modified = writer.preview_edit(op)?;
                    print_diff(writer.get_source(), &modified);
                } else {
                    writer.edit(op, false)?;
                    println!("Successfully added component '{}' to {}", name, target_path);
                    show_hint();
                }
            }
            Commands::Undo {
                steps,
                preview,
                files,
            } => {
                Self::handle_undo(steps, preview, files)?;
            }
            Commands::Redo { steps } => {
                Self::handle_redo(steps)?;
            }
            Commands::History { limit, format } => {
                Self::handle_history(limit, &format)?;
            }
            Commands::Restore {
                file_path,
                transaction_id,
                preview,
            } => {
                let preview = preview || global_dry_run;
                Self::handle_restore(&file_path, &transaction_id, preview)?;
            }
            Commands::QuickReplace {
                file,
                search,
                replace,
                expected_matches,
                preview,
                unescape_newlines,
            } => {
                let preview = preview || global_dry_run;
                Self::handle_quick_replace(
                    &file,
                    &search,
                    &replace,
                    unescape_newlines,
                    preview,
                    expected_matches,
                )?;
            }
            Commands::QuickInsert {
                file,
                after,
                filter,
                content,
                preview,
                unique,
                literal,
            } => {
                let preview = preview || global_dry_run;
                Self::handle_quick_insert(
                    &file,
                    &after,
                    filter.as_deref(),
                    &content,
                    preview,
                    unique,
                    literal,
                )?;
            }
            Commands::Rename {
                symbol_name,
                new_name,
                path,
                recursive,
                preview,
            } => {
                let preview = preview || global_dry_run;
                Self::handle_rename(&symbol_name, &new_name, &path, recursive, preview)?;
            }
            Commands::ClaimScan { path, files } => {
                // Same guard as the MCP tool (core::project_root, one rule).
                if let Err(reason) = crate::core::project_root::guard(Path::new(&path)) {
                    eprintln!("{reason}");
                    std::process::exit(2);
                }
                let index_root = crate::core::code_index_db::resolve_index_root(Path::new(&path));
                let conn = crate::core::code_index_db::open_existing(&index_root).map_err(|e| {
                    anyhow::anyhow!(
                        "claim-scan reads the code-index store — run `gnawtreewriter code-index {path} --db` first ({e:#})"
                    )
                })?;
                let source_list: Vec<String> = files.iter().map(|f| f.to_string()).collect();
                let report =
                    crate::core::claim_scan::claim_scan(&conn, Path::new(&path), &source_list)?;
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
            Commands::IslandScan { path, prefix } => {
                // Same guard as the MCP tool (core::project_root, one rule).
                if let Err(reason) = crate::core::project_root::guard(Path::new(&path)) {
                    eprintln!("{reason}");
                    std::process::exit(2);
                }
                let index_root = crate::core::code_index_db::resolve_index_root(Path::new(&path));
                let conn = crate::core::code_index_db::open_existing(&index_root).map_err(|e| {
                    anyhow::anyhow!(
                        "island-scan reads the code-index store — run `gnawtreewriter code-index {path} --db` first ({e:#})"
                    )
                })?;
                let report = crate::core::island_scan::island_scan(
                    &conn,
                    Path::new(&path),
                    prefix.as_deref(),
                )?;
                if report.population == 0 {
                    // M14: an empty population that reads as health is a bug.
                    anyhow::bail!(
                        "island-scan found 0 pub surfaces under prefix {:?} in {} — wrong root or prefix? (the store must be built first)",
                        prefix.as_deref().unwrap_or(crate::core::island_scan::DEFAULT_PREFIX),
                        path
                    );
                }
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
            Commands::Clone {
                source_file,
                source_path,
                target_file,
                target_path,
                preview,
            } => {
                let preview = preview || global_dry_run;
                Self::handle_clone(
                    &source_file,
                    &source_path,
                    target_file.as_deref(),
                    target_path.as_deref(),
                    preview,
                )?;
            }
            Commands::Move {
                source_file,
                source_path,
                target_file,
                target_path,
                expect_name,
                expect_kind,
                expect_hash,
                preview,
            } => {
                let preview = preview || global_dry_run;
                Self::handle_move(
                    &source_file,
                    &source_path,
                    target_file.as_deref(),
                    target_path.as_deref(),
                    expect_name.as_deref(),
                    expect_kind.as_deref(),
                    expect_hash.as_deref(),
                    preview,
                )?;
            }
            Commands::SessionStart { name } => {
                Self::handle_session_start(name)?;
            }
            Commands::Mcp { command } => match command {
                McpSubcommands::Serve { addr, token } => {
                    #[cfg(not(feature = "mcp"))]
                    {
                        let _ = addr;
                        let _ = token;
                        let _ = std::env::var("MCP_TOKEN");
                        anyhow::bail!("MCP feature is not enabled. Recompile with --features mcp");
                    }
                    #[cfg(feature = "mcp")]
                    {
                        let token = token.or_else(|| std::env::var("MCP_TOKEN").ok());
                        crate::mcp::mcp_server::serve(&addr, token).await?;
                    }
                }
                McpSubcommands::Stdio => {
                    #[cfg(not(feature = "mcp"))]
                    {
                        anyhow::bail!("MCP feature is not enabled. Recompile with --features mcp");
                    }
                    #[cfg(feature = "mcp")]
                    {
                        crate::mcp::mcp_server::serve_stdio().await?;
                    }
                }
                McpSubcommands::Status { url, token } => {
                    #[cfg(not(feature = "mcp"))]
                    {
                        let _ = url;
                        let _ = token;
                        let _ = std::env::var("MCP_TOKEN");
                        anyhow::bail!("MCP feature is not enabled. Recompile with --features mcp");
                    }
                    #[cfg(feature = "mcp")]
                    {
                        let token = token.or_else(|| std::env::var("MCP_TOKEN").ok());
                        crate::mcp::mcp_server::status(&url, token).await?;
                    }
                }
            },
            Commands::Examples { topic } => {
                Self::handle_examples(topic.as_deref())?;
            }
            Commands::Wizard { task } => {
                Self::handle_wizard(task.as_deref())?;
            }
            Commands::Lint {
                paths,
                format,
                recursive,
                rules,
                severity,
                rule,
                pattern,
                language,
                fix,
                preview,
                discover,
            } => {
                Self::handle_lint(
                    &paths,
                    &format,
                    recursive,
                    rules.as_deref(),
                    severity.as_deref(),
                    rule.as_deref(),
                    pattern.as_deref(),
                    language.as_deref(),
                    fix,
                    preview,
                    discover,
                )?;
            }
            Commands::DebugHash { content } => {
                Self::handle_debug_hash(&content)?;
            }
            Commands::Commands { json } => {
                Self::handle_commands(json)?;
            }
            Commands::RestoreProject { timestamp, preview } => {
                Self::handle_restore_project(&timestamp, preview)?;
            }
            Commands::RestoreFiles {
                since,
                files,
                preview,
            } => {
                let preview = preview || global_dry_run;
                Self::handle_restore_files(&since, &files, preview)?;
            }
            Commands::Tag { command } => match command {
                TagSubcommands::Add {
                    file_path,
                    node_path,
                    name,
                    force,
                } => {
                    Self::handle_tag_add(&file_path, &node_path, &name, force)?;
                }
                TagSubcommands::List { file_path } => {
                    Self::handle_tag_list(&file_path)?;
                }
                TagSubcommands::Remove { file_path, name } => {
                    Self::handle_tag_remove(&file_path, &name)?;
                }
                TagSubcommands::Rename {
                    file_path,
                    old_name,
                    new_name,
                    force,
                } => {
                    Self::handle_tag_rename(&file_path, &old_name, &new_name, force)?;
                }
            },
            Commands::RestoreSession {
                session_id,
                preview,
            } => {
                let preview = preview || global_dry_run;
                Self::handle_restore_session(&session_id, preview)?;
            }
            Commands::Batch {
                file,
                operations,
                preview,
            } => {
                Self::handle_batch(file.as_deref(), operations.as_deref(), preview)?;
            }
            Commands::DiffToBatch {
                diff_file,
                output,
                preview,
            } => {
                let preview = preview || global_dry_run;
                Self::handle_diff_to_batch(&diff_file, output.as_deref(), preview)?;
            }
            Commands::Search {
                file_path,
                pattern,
                filter_type,
                limit,
            } => {
                Self::handle_search(&file_path, &pattern, filter_type.as_deref(), limit)?;
            }
            Commands::Skeleton {
                file_path,
                depth,
                raw,
                focus,
                max_nodes,
            } => {
                Self::handle_skeleton(
                    &file_path,
                    depth,
                    raw,
                    global_json,
                    focus.as_deref(),
                    max_nodes,
                )?;
            }
            Commands::CodeIndex {
                path,
                output,
                intro,
                extensions,
                max_sig,
                json,
                db,
                check,
                fix,
                install_hook,
                uninstall_hook,
                coverage,
                scope,
                cycles,
                impact,
                why,
                depth,
                stdout,
                file_graph,
                focus,
                by_file,
                touches,
                changed,
                history,
                last,
                onion,
                frames,
            } => {
                // Same guard as the MCP tools (core::project_root, one rule):
                // indexing or walking $HOME / a workspace folder from the CLI
                // would answer questions about several codebases at once.
                if let Err(reason) = crate::core::project_root::guard(Path::new(&path)) {
                    eprintln!("{reason}");
                    std::process::exit(2);
                }
                // Ett tomt --extensions betyder "den inbyggda listan". Tidigare
                // fanns listan på TVÅ ställen (denna clap-default och
                // CodeIndexOptions::default) och de drev isär: nio
                // ändelsegrupper hade en riktig parser men indexerades aldrig.
                let ext_list: Vec<String> = extensions
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                let opts = crate::core::code_index::CodeIndexOptions {
                    extensions: if ext_list.is_empty() {
                        crate::core::code_index::CodeIndexOptions::default().extensions
                    } else {
                        ext_list
                    },
                    max_sig,
                    intro_file: intro.map(PathBuf::from),
                    json,
                    // The handler resolves the artifact and overrides this.
                    exclude_paths: Vec::new(),
                };
                if install_hook || uninstall_hook {
                    // P4: hooks are personal — installed only via this
                    // explicit command, never silently, never auto-staging.
                    Self::handle_code_index_hook(Path::new(&path), install_hook, uninstall_hook)?;
                } else if coverage {
                    // Phase 1 coverage harness (proposal 2026-11-09):
                    // measure the store graph — read-only, JSON out.
                    Self::handle_code_index_coverage(Path::new(&path), scope.as_deref())?;
                } else if file_graph {
                    // File-level projection of the entity graph — read-only,
                    // derived from existing columns (no file nodes).
                    Self::handle_code_file_graph(
                        Path::new(&path),
                        focus.as_deref(),
                        scope.as_deref(),
                    )?;
                } else if let Some(symbol) = touches.as_deref() {
                    Self::handle_code_touches(Path::new(&path), symbol, scope.as_deref())?;
                } else if changed {
                    Self::handle_code_changed(Path::new(&path), scope.as_deref())?;
                } else if let Some(filter) = onion.as_deref() {
                    Self::handle_code_onion(
                        Path::new(&path),
                        if filter.is_empty() {
                            None
                        } else {
                            Some(filter)
                        },
                        frames.unwrap_or(3),
                        scope.as_deref(),
                    )?;
                } else if let Some(filter) = history.as_deref() {
                    Self::handle_code_history(
                        Path::new(&path),
                        if filter.is_empty() {
                            None
                        } else {
                            Some(filter)
                        },
                        last.unwrap_or(5),
                        scope.as_deref(),
                    )?;
                } else if cycles || impact.is_some() || why.is_some() || by_file {
                    // P2: graph queries over the store — read-only.
                    Self::handle_code_graph(
                        Path::new(&path),
                        cycles || by_file,
                        by_file,
                        impact.as_deref(),
                        why.as_deref(),
                        depth,
                    )?;
                } else {
                    Self::handle_code_index(CodeIndexArgs {
                        path: &path,
                        output: output.as_deref(),
                        opts,
                        db,
                        check,
                        fix,
                        to_stdout: stdout,
                        json,
                    })?;
                }
            }
            Commands::Compress {
                file_path,
                output,
                stats,
            } => {
                Self::handle_compress(&file_path, output.as_deref(), stats)?;
            }
            Commands::Pack {
                path,
                format,
                compress,
                output,
                include,
                ignore,
                instructions,
                no_redact,
                compress_threshold,
            } => {
                Self::handle_pack(
                    &path,
                    &format,
                    compress,
                    output.as_deref(),
                    include.as_deref(),
                    ignore.as_deref(),
                    instructions.as_deref(),
                    !no_redact,
                    compress_threshold,
                )?;
            }
            Commands::Curate {
                task,
                path,
                strategy,
                max_tokens,
                max_files,
                output,
            } => {
                Self::handle_curate(
                    &task,
                    &path,
                    &strategy,
                    max_tokens,
                    max_files,
                    output.as_deref(),
                )?;
            }
            Commands::Stats { path, format } => {
                Self::handle_stats(&path, &format)?;
            }
            Commands::Explore {
                target,
                level,
                format,
            } => {
                Self::handle_explore(&target, &level, &format)?;
            }
            Commands::Status => {
                Self::handle_health_check().await?;
            }
            Commands::Head {
                verify,
                save,
                trace,
            } => {
                // JSON uses the GLOBAL --json: declaring a second `--json` on
                // this variant is a duplicate flag, which `tests/cli_contract`
                // exists to catch (it did).
                Self::handle_head(verify, _json_mode, save, trace)?;
            }
            Commands::SemanticReport { file_path } => {
                Self::handle_semantic_report(&file_path).await?;
            }
            Commands::Sense {
                query,
                file,
                deep,
                auto_index,
            } => {
                Self::handle_sense(
                    &query,
                    file.as_ref().and_then(|p| p.to_str()),
                    deep,
                    auto_index,
                )
                .await?;
            }
            Commands::SenseInsert {
                file,
                anchor,
                content,
                intent,
                preview,
                include_diff,
                expect_name,
                expect_kind,
                expect_hash,
                min_confidence,
                ambiguity_margin,
            } => {
                Self::handle_sense_insert(
                    file,
                    anchor,
                    content,
                    intent,
                    preview,
                    include_diff,
                    expect_name.as_deref(),
                    expect_kind.as_deref(),
                    expect_hash.as_deref(),
                    min_confidence,
                    ambiguity_margin,
                )
                .await?;
            }
            Commands::Explain {
                file,
                node,
                resolution,
            } => {
                Self::handle_explain(&file, node.as_deref(), &resolution)?;
            }
            Commands::Describe {
                file,
                producer,
                model,
                language,
                detail,
            } => {
                Self::handle_describe(&file, &producer, &model, &language, &detail)?;
            }
            Commands::Claims { file } => {
                Self::handle_claims(file.as_deref())?;
            }
            Commands::DescribeQueue { prefix, limit } => {
                Self::handle_describe_queue(&prefix, limit)?;
            }
            Commands::Summarize {
                path,
                max_files,
                resolution,
            } => {
                Self::handle_summarize(&path, max_files, &resolution)?;
            }
            Commands::Investigate {
                question,
                resolution,
            } => {
                Self::handle_investigate(&question, &resolution)?;
            }
            Commands::Scaffold {
                file_path,
                schema,
                content,
                from,
            } => {
                Self::handle_scaffold(
                    &file_path,
                    schema.as_deref(),
                    content.as_deref(),
                    from.as_deref(),
                )?;
            }
            Commands::Heal {
                file_path,
                apply,
                json,
            } => {
                Self::handle_heal(&file_path, apply, json)?;
            }
            Commands::Rules { command } => match command {
                RuleSubcommands::Add {
                    id,
                    language,
                    pattern,
                    severity,
                    message,
                    fix,
                } => {
                    Self::handle_rules_add(
                        &id,
                        &language,
                        &pattern,
                        &severity,
                        message.as_deref(),
                        fix.as_deref(),
                    )?;
                }
                RuleSubcommands::List => {
                    Self::handle_rules_list()?;
                }
            },
            Commands::Ai { command } => match command {
                AiSubcommands::Setup { force } => {
                    Self::handle_ai_setup(force).await?;
                }
                AiSubcommands::Status => {
                    Self::handle_ai_status()?;
                }
                AiSubcommands::Calibrate => {
                    Self::handle_ai_calibrate()?;
                }
                AiSubcommands::Index { path, gpu } => {
                    Self::handle_ai_index(path, gpu).await?;
                }
                AiSubcommands::Report { limit, output } => {
                    Self::handle_ai_report(limit, output).await?;
                }
                #[cfg(feature = "ai")]
                AiSubcommands::RecallEval {
                    eval_path,
                    k,
                    json,
                    negatives,
                } => match negatives {
                    Some(neg) => crate::llm::recall_eval::run_calibration(&eval_path, &neg, json)?,
                    None => crate::llm::recall_eval::run_recall_eval(&eval_path, k, json)?,
                },
            },

            Commands::Alf {
                message,
                actor,
                txn,
                kind,
                tag,
                id,
                list,
                limit,
            } => {
                Self::handle_alf(message, actor, txn, kind, tag, id, list, limit)?;
            }

            Commands::Version => {
                Self::handle_version()?;
            }
            Commands::Doctor { format } => {
                Self::handle_doctor(format.as_deref())?;
            }
            Commands::Daemons { idle_min, json } => {
                Self::handle_daemons(idle_min, json)?;
            }
            Commands::Capabilities { json } => {
                Self::handle_capabilities(json)?;
            }
            Commands::Blueprint { output } => {
                Self::handle_blueprint(output.as_deref())?;
            }
            Commands::SemanticEdit {
                file_path,
                query,
                content,
                source_file,
                narrative,
                force,
                preview,
                expect_name,
                expect_kind,
                expect_hash,
                min_confidence,
                ambiguity_margin,
                include_diff,
                diff_mode,
            } => {
                let diff_mode = crate::llm::SemanticDiffMode::parse(diff_mode.as_deref()).map_err(
                    |reason| {
                        anyhow::anyhow!("{} — expected \"full\", \"compact\", or \"auto\"", reason)
                    },
                )?;
                Self::handle_semantic_edit(
                    &file_path,
                    &query,
                    content,
                    source_file,
                    narrative,
                    force,
                    preview,
                    expect_name.as_deref(),
                    expect_kind.as_deref(),
                    min_confidence,
                    ambiguity_margin,
                    include_diff,
                    diff_mode,
                    expect_hash.as_deref(),
                )
                .await?;
            }
            Commands::GnawFind {
                pattern,
                type_filter,
                extensions,
                text,
                directory,
                recursive,
                max_results,
                format,
            } => {
                Self::handle_gnaw_find(
                    pattern.as_deref(),
                    type_filter.as_deref(),
                    extensions.as_deref(),
                    text.as_deref(),
                    directory.as_deref(),
                    recursive,
                    max_results,
                    format.as_str(),
                )?;
            }
            Commands::GnawInspect {
                file_path,
                mode,
                symbol,
                recursive,
                directory,
                format,
            } => {
                Self::handle_gnaw_inspect(
                    file_path.as_deref(),
                    mode.as_deref(),
                    symbol.as_deref(),
                    recursive,
                    directory.as_deref(),
                    format.as_deref(),
                )?;
            }
            Commands::GnawBlast {
                file_path,
                node_path,
                recursive,
                directory,
                format,
            } => {
                Self::handle_gnaw_blast(
                    &file_path,
                    &node_path,
                    recursive,
                    directory.as_deref(),
                    format.as_deref(),
                )?;
            }
            Commands::GnawRefactor {
                kind,
                file_path,
                node_path,
                new_name,
                target_location,
                recursive,
            } => {
                Self::handle_gnaw_refactor(
                    &kind,
                    &file_path,
                    &node_path,
                    new_name.as_deref(),
                    target_location.as_deref(),
                    recursive,
                )?;
            }
            Commands::Validate { file } => {
                Self::handle_validate(&file)?;
            }
            Commands::GnawDiff {
                old_file,
                new_file,
                file_path,
                old_path,
                new_path,
                format,
            } => {
                Self::handle_gnaw_diff(
                    &old_file,
                    &new_file,
                    file_path.as_deref(),
                    old_path.as_deref(),
                    new_path.as_deref(),
                    format.as_deref(),
                )?;
            }
            Commands::GnawGraph {
                file_path,
                max_depth,
                include_external,
                format,
            } => {
                Self::handle_gnaw_graph(
                    file_path.as_deref(),
                    max_depth,
                    include_external,
                    format.as_deref(),
                )?;
            }
        }
        Ok(())
    }
    fn handle_gnaw_blast(
        file_path: &str,
        node_path: &str,
        recursive: bool,
        directory: Option<&str>,
        format: Option<&str>,
    ) -> Result<()> {
        let result = blast::blast(file_path, node_path, recursive, directory)?;

        match format {
            Some("json") => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&result).unwrap_or_default()
                );
            }
            _ => {
                print!("{}", blast::format_blast_text(&result));
            }
        }

        Ok(())
    }
    fn handle_tag_add(file_path: &str, node_path: &str, name: &str, force: bool) -> Result<()> {
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        let mut mgr = TagManager::load(&project_root)?;

        // Validate node exists in file
        let writer = GnawTreeWriter::new(file_path)?;
        fn node_exists(tree: &TreeNode, path: &str) -> bool {
            if tree.path == path {
                return true;
            }
            for child in &tree.children {
                if node_exists(child, path) {
                    return true;
                }
            }
            false
        }
        if !node_exists(writer.analyze(), node_path) {
            anyhow::bail!("Path '{}' not found in {}", node_path, file_path);
        }

        mgr.add_tag(file_path, name, node_path, force)?;
        println!("✓ Tag '{}' added to {} -> {}", name, file_path, node_path);
        Ok(())
    }

    fn handle_tag_list(file_path: &str) -> Result<()> {
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        let mgr = TagManager::load(&project_root)?;
        let tags = mgr.list_tags(file_path);
        if tags.is_empty() {
            println!("No tags found for {}", file_path);
            return Ok(());
        }
        println!("Tags for {}:", file_path);
        for (name, path) in tags {
            println!("  {} -> {}", name, path);
        }
        Ok(())
    }

    fn handle_tag_remove(file_path: &str, name: &str) -> Result<()> {
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        let mut mgr = TagManager::load(&project_root)?;
        if mgr.remove_tag(file_path, name)? {
            println!("✓ Removed tag '{}' from {}", name, file_path);
        } else {
            println!("No tag '{}' found for {}", name, file_path);
        }
        Ok(())
    }

    fn handle_tag_rename(
        file_path: &str,
        old_name: &str,
        new_name: &str,
        force: bool,
    ) -> Result<()> {
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        let mut mgr = TagManager::load(&project_root)?;

        mgr.rename_tag(file_path, old_name, new_name, force)?;

        println!(
            "✓ Renamed tag '{}' -> '{}' in {}",
            old_name, new_name, file_path
        );
        Ok(())
    }

    fn handle_undo(steps: usize, preview: bool, files: bool) -> Result<()> {
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        let mut undo_manager = UndoRedoManager::new(&project_root)?;

        // FILE scope is a different operation, not a different step count: it
        // undoes a file CREATION (removes the file, and only when unmodified).
        if files {
            if preview {
                println!("--files preview: the newest CreateFile transaction would be reverted.");
                println!("Run again without --preview to remove the file.");
                return Ok(());
            }
            match undo_manager.undo_file_creation()? {
                Some(result) if result.success => {
                    println!("✓ Undone: {} ({})", result.message, result.transaction_id);
                }
                Some(result) => println!("✗ {} ({})", result.message, result.transaction_id),
                None => println!(
                    "No file creation to undo — this scope only covers files GTW created (`scaffold`)."
                ),
            }
            return Ok(());
        }

        if preview {
            // Preview before mutating — same core as the MCP undo preview
            // (peek_undo): same stack order as undo, resolved to human
            // details, NOTHING is reverted. CLI and MCP must not diverge.
            let ids = undo_manager.peek_undo(steps);
            if ids.is_empty() {
                println!("Nothing to undo — `gnawtreewriter history` lists what is logged.");
                return Ok(());
            }
            let txns = TransactionLog::load(&project_root)?
                .get_full_history()
                .unwrap_or_default();
            println!(
                "Preview: undo would revert {} operation(s) — NOTHING was changed.",
                ids.len()
            );
            for id in &ids {
                if let Some(t) = txns.iter().find(|t| &t.id == id) {
                    let node = t.node_path.as_deref().unwrap_or("-");
                    println!(
                        "  - [{}] {:?} {} (node {}) — {} ({})",
                        t.timestamp.format("%Y-%m-%d %H:%M:%S"),
                        t.operation,
                        t.file_path.display(),
                        node,
                        t.description,
                        t.id
                    );
                }
            }
            println!("Call again without --preview to apply.");
            return Ok(());
        }

        // GROUPED undo (owner directive 2026-11-27): a batch logs one
        // transaction per file under a shared `auto:batch-` change_id, and a
        // plain per-transaction undo reverted only the LAST file of a 3-file
        // batch (measured live). A batch is one logical change, so `--steps 1`
        // must revert all of it; ordinary single edits are unaffected because
        // only generated batch groups collapse.
        let results = undo_manager.undo_grouped(steps)?;

        if results.is_empty() {
            println!("Nothing to undo");
            return Ok(());
        }

        for result in results {
            if result.success {
                println!("✓ Undone: {} ({})", result.message, result.transaction_id);
            } else {
                println!(
                    "✗ Failed to undo: {} ({})",
                    result.message, result.transaction_id
                );
            }
        }

        let state = undo_manager.get_state();
        println!(
            "
Undo/Redo state: {} undo, {} redo available",
            state.undo_available, state.redo_available
        );

        Ok(())
    }

    fn handle_redo(steps: usize) -> Result<()> {
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        let mut undo_manager = UndoRedoManager::new(&project_root)?;

        // Symmetric with undo_grouped: a batch restored per-file must come back
        // as one step, or undo/redo is not usable as a pair (owner directive
        // 2026-11-27).
        let results = undo_manager.redo_grouped(steps)?;

        if results.is_empty() {
            println!("Nothing to redo");
            return Ok(());
        }

        for result in results {
            if result.success {
                println!("✓ Redone: {} ({})", result.message, result.transaction_id);
            } else {
                println!(
                    "✗ Failed to redo: {} ({})",
                    result.message, result.transaction_id
                );
            }
        }

        let state = undo_manager.get_state();
        println!(
            "
Undo/Redo state: {} undo, {} redo available",
            state.undo_available, state.redo_available
        );

        Ok(())
    }

    fn handle_history(limit: usize, format: &str) -> Result<()> {
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        let transaction_log = TransactionLog::load(project_root)?;

        let history = transaction_log.get_last_n_transactions(limit)?;

        match format {
            "json" => {
                let json = serde_json::to_string_pretty(&history)?;
                println!("{}", json);
            }
            _ => {
                if history.is_empty() {
                    println!("No transaction history found");
                    return Ok(());
                }

                println!(
                    "{:<20} {:<10} {:<30} {:<15} Description",
                    "Timestamp", "Operation", "File", "Node Path"
                );
                println!("{}", "=".repeat(90));

                for transaction in history.iter().rev() {
                    let timestamp = transaction.timestamp.format("%m-%d %H:%M:%S").to_string();
                    let operation = format!("{:?}", transaction.operation);
                    let file_name = transaction
                        .file_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("unknown");
                    let node_path = transaction.node_path.as_deref().unwrap_or("N/A");

                    println!(
                        "{:<20} {:<10} {:<30} {:<15} {}",
                        timestamp, operation, file_name, node_path, transaction.description
                    );
                }
            }
        }

        Ok(())
    }

    fn handle_restore(file_path: &str, transaction_id: &str, preview: bool) -> Result<()> {
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        let transaction_log = TransactionLog::load(project_root.clone())?;

        let transaction = transaction_log
            .find_transaction(transaction_id)?
            .ok_or_else(|| anyhow::anyhow!("Transaction not found: {}", transaction_id))?;

        if preview {
            println!("Would restore {} to state from transaction:", file_path);
            println!("  ID: {}", transaction.id);
            println!(
                "  Timestamp: {}",
                transaction.timestamp.format("%Y-%m-%d %H:%M:%S")
            );
            println!("  Operation: {:?}", transaction.operation);
            println!("  Description: {}", transaction.description);
            println!(
                "
Use --no-preview to actually perform the restore"
            );
        } else {
            // Perform the restore using the RestorationEngine
            let engine = RestorationEngine::new(&project_root)?;

            match engine.restore_file_to_transaction(transaction_id) {
                Ok(restored_path) => {
                    println!("✓ Restored: {}", restored_path.display());
                }
                Err(e) => {
                    println!("❌ Restore failed: {}", e);
                }
            }
        }

        Ok(())
    }

    fn handle_batch(file: Option<&str>, operations: Option<&str>, preview: bool) -> Result<()> {
        use crate::core::batch::BatchInputError;
        if file.is_some() && operations.is_some() {
            anyhow::bail!(
                "{}: supply exactly one of a batch file or --operations, not both — nothing was written",
                BatchInputError::AmbiguousInput.code()
            );
        }
        if file.is_none() && operations.is_none() {
            anyhow::bail!(
                "{}: supply exactly one of a batch file or --operations — nothing was written",
                BatchInputError::MissingInput("neither supplied".to_string()).code()
            );
        }

        fn print_operation_receipts(batch: &crate::core::Batch) {
            let receipts = batch.op_receipts.borrow();
            if receipts.is_empty() {
                return;
            }
            println!("operations_receipt:");
            for r in receipts.iter() {
                match &r.target {
                    Some(target) => println!(
                        "  #{} {} {} target={} (+{}/-{})",
                        r.index, r.op_type, r.file, target, r.lines_added, r.lines_removed
                    ),
                    None => println!(
                        "  #{} {} {} (+{}/-{})",
                        r.index, r.op_type, r.file, r.lines_added, r.lines_removed
                    ),
                }
            }
        }

        let (batch, source) = if let Some(file) = file {
            let batch = crate::core::Batch::from_file_checked(file)
                .map_err(|e| anyhow::anyhow!("{}: {e}", e.code()))?;
            (batch, format!("file '{file}'"))
        } else {
            let raw_arg = operations.unwrap();
            let raw = if raw_arg == "-" {
                use std::io::Read;
                let mut buf = String::new();
                std::io::stdin().read_to_string(&mut buf)?;
                buf
            } else {
                raw_arg.to_string()
            };
            let batch = crate::core::Batch::from_inline_json_checked(&raw)
                .map_err(|e| anyhow::anyhow!("{}: {e}", e.code()))?;
            (batch, "inline --operations".to_string())
        };

        if preview {
            let text = batch.preview_text()?;
            println!("Batch preview ({source}) — nothing written:");
            println!("{text}");
            print_operation_receipts(&batch);
        } else {
            batch.apply()?;
            println!("✓ Batch applied");
            print_operation_receipts(&batch);
        }
        Ok(())
    }

    /// Phase 1 coverage harness (CODE_INDEX_RELATION_HISTORY_PROPOSAL,
    /// 2026-11-09): print graph-quality metrics for the store as JSON.
    /// Opens an EXISTING store only (decision #8) — a missing store is a
    /// loud error with the refresh hint, never a created one.
    fn handle_code_index_coverage(path: &Path, scope: Option<&str>) -> Result<()> {
        let index_root = crate::core::code_index_db::resolve_index_root(path);
        let conn = crate::core::code_index_db::open_existing(&index_root).map_err(|e| {
                anyhow::anyhow!(
                    "code-index coverage needs a store — run `gnawtreewriter code-index <root> --db` first ({e:#})"
                )
            })?;
        let report = crate::core::code_index_coverage::measure_scoped(&conn, scope)?;
        // Level status rides along: which tier is stale, how much, and which
        // model the vectors came from — computed WITHOUT the model, because
        // reviewing the index must never require one (2026-11-11).
        let levels = crate::core::index_levels::measure(path)?;
        eprintln!("index levels: {}", levels.status_line);
        // Graph reading in one line, so the JSON's rates cannot be quoted
        // without their denominator (M7). Walks traverse RESOLVED edges only.
        if let Some(calls) = report
            .local_resolution
            .iter()
            .find(|t| t.relation_type == "calls")
        {
            // The scope belongs in the human line: "39 %" means nothing without
            // "of what", and the reader should not have to scroll the JSON.
            let where_ = if report.scope.is_empty() {
                "whole project".to_string()
            } else {
                format!("scope {}", report.scope)
            };
            eprintln!(
                "graph: calls {}/{} local resolved ({:.0}%) · {} external/field targets · {} · walks see resolved edges only",
                calls.resolved,
                calls.with_local_candidate,
                calls.rate * 100.0,
                calls.external,
                where_
            );
        }
        let mut body = serde_json::to_value(&report)?;
        if let Some(obj) = body.as_object_mut() {
            obj.insert("levels".to_string(), serde_json::to_value(&levels)?);
        }
        println!("{}", serde_json::to_string_pretty(&body)?);
        Ok(())
    }

    /// Onion skin: the movement of each edge over the last N revisions.
    fn handle_code_onion(
        path: &Path,
        filter: Option<&str>,
        frames: usize,
        scope: Option<&str>,
    ) -> Result<()> {
        let index_root = crate::core::code_index_db::resolve_index_root(path);
        let conn = crate::core::code_index_db::open_existing(&index_root).map_err(|e| {
            anyhow::anyhow!(
                "code-index --onion needs a store — run `gnawtreewriter code-index <root> --db` first ({e:#})"
            )
        })?;
        let report = crate::core::code_graph::onion(&conn, filter, frames, scope)?;
        println!("{}", serde_json::to_string_pretty(&report)?);
        Ok(())
    }

    /// Relation history: what changed in the graph, per revision. Read-only, and
    /// the only place the past is a first-class answer instead of a re-index.
    fn handle_code_history(
        path: &Path,
        filter: Option<&str>,
        last: usize,
        scope: Option<&str>,
    ) -> Result<()> {
        let index_root = crate::core::code_index_db::resolve_index_root(path);
        let conn = crate::core::code_index_db::open_existing(&index_root).map_err(|e| {
            anyhow::anyhow!(
                "code-index --history needs a store — run `gnawtreewriter code-index <root> --db` first ({e:#})"
            )
        })?;
        let report = crate::core::code_graph::history(&conn, filter, last, scope)?;
        println!("{}", serde_json::to_string_pretty(&report)?);
        Ok(())
    }

    /// "What does this symbol touch in other files?" — outgoing edges with the
    /// target's file/symbol/line, plus incoming users. Read-only.
    fn handle_code_touches(path: &Path, symbol: &str, scope: Option<&str>) -> Result<()> {
        let index_root = crate::core::code_index_db::resolve_index_root(path);
        let conn = crate::core::code_index_db::open_existing(&index_root).map_err(|e| {
            anyhow::anyhow!(
                "code-index --touches needs a store — run `gnawtreewriter code-index <root> --db` first ({e:#})"
            )
        })?;
        let t = crate::core::code_graph::touches_symbol(&conn, symbol, scope)?;
        println!("{}", serde_json::to_string_pretty(&t)?);
        Ok(())
    }

    /// Files in the working-tree diff, each with what it touches elsewhere and
    /// who touches it. Read-only; the git read is a name-only diff, so nothing
    /// is parsed here beyond the store that already exists.
    fn handle_code_changed(path: &Path, scope: Option<&str>) -> Result<()> {
        let index_root = crate::core::code_index_db::resolve_index_root(path);
        let conn = crate::core::code_index_db::open_existing(&index_root).map_err(|e| {
            anyhow::anyhow!(
                "code-index --changed needs a store — run `gnawtreewriter code-index <root> --db` first ({e:#})"
            )
        })?;

        let all_files = crate::core::code_index::changed_files_from_git(&index_root);
        // Scope on `--changed` filters the changed files themselves: "what did I
        // touch in src/llm" is the question, not "what did I touch, grouped".
        let files: Vec<String> = match scope {
            Some(prefix) => all_files
                .into_iter()
                .filter(|f| f.starts_with(prefix))
                .collect(),
            None => all_files,
        };
        let mut entries = Vec::new();
        let mut indexed = 0usize;
        for file in &files {
            let t = crate::core::code_graph::touches_file(&conn, file, None)?;
            let known = !t.outgoing.is_empty() || !t.incoming.is_empty();
            if known {
                indexed += 1;
            }
            entries.push(serde_json::json!({
                "file": file,
                // A file with no edges is either isolated or not in the store;
                // saying which is the difference between "nothing to see" and
                // "the index cannot see it".
                "triple_in_store": known,
                "outgoing": t.outgoing,
                "incoming": t.incoming,
            }));
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "kind": "changed",
                "scope": scope,
                "changed_files": files.len(),
                "with_edges_in_store": indexed,
                "entries": entries,
                "note": "Files come from `git diff --name-only HEAD` plus untracked files. `triple_in_store: false` means the store has no edges for that path — either it is isolated or the index is older than the change; re-run with --db before drawing conclusions. With a scope, `changed_files` counts only the changed files inside it, so the denominator stays true.",
            }))?
        );
        Ok(())
    }

    /// File-level projection: "which files depend on which, and by how many
    /// edges". Read-only, derived from `relations.file` + `entities.file` — no
    /// file nodes exist and none are needed (see `core_graph::file_graph`).
    fn handle_code_file_graph(path: &Path, focus: Option<&str>, scope: Option<&str>) -> Result<()> {
        let index_root = crate::core::code_index_db::resolve_index_root(path);
        let conn = crate::core::code_index_db::open_existing(&index_root).map_err(|e| {
            anyhow::anyhow!(
                "code-index --file-graph needs a store — run `gnawtreewriter code-index <root> --db` first ({e:#})"
            )
        })?;
        // Scope is applied in SQL (pairs incident to the prefix), focus is a
        // substring on the remaining pairs. Both are reported, so a reader can
        // tell "the graph is small" from "I filtered it".
        let mut graph = crate::core::code_graph::file_graph(&conn, scope)?;
        let before_focus = graph.edges.len();

        if let Some(needle) = focus {
            // Both directions: "what does this file touch" AND "what touches
            // it" are the same question from two sides, and a reader who has to
            // ask twice will read the answer once.
            graph
                .edges
                .retain(|e| e.from.contains(needle) || e.to.contains(needle));
        }

        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "kind": "file_graph",
                "scope": scope,
                "focus": focus,
                "files": graph.files,
                "edge_pairs_before_focus": before_focus,
                "edge_pairs": graph.edges.len(),
                "edges": graph.edges,
                "attributed_edges": graph.attributed_edges,
                "unattributed_edges": graph.unattributed_edges,
                "coverage": graph.coverage,
                "note": graph.note,
            }))?
        );
        Ok(())
    }

    /// P2 (Comparative-Thinker-planen §4): graph queries over the store.
    /// Read-only — never creates it (same rule as `--coverage`).
    fn handle_code_graph(
        path: &Path,
        cycles: bool,
        by_file: bool,
        impact: Option<&str>,
        why: Option<&str>,
        depth: Option<usize>,
    ) -> Result<()> {
        let index_root = crate::core::code_index_db::resolve_index_root(path);
        let conn = crate::core::code_index_db::open_existing(&index_root).map_err(|e| {
                anyhow::anyhow!(
                    "code-index graph queries need a store — run `gnawtreewriter code-index <root> --db` first ({e:#})"
                )
            })?;

        // Envelope (D9/D10 in the relation-history proposal): a graph
        // answer is only as good as the store it came from, and an agent
        // cannot see that from the edges alone. Carry the provenance:
        // which revision was indexed, which one is on disk now, and that
        // the edges are STATIC (no dyn dispatch, no trait-object runtime
        // resolution). `index_stale: true` means "re-run --db before you
        // trust this for planning".
        let (worktree_rev, dirty) = crate::core::code_index::git_facts(&index_root);
        let status = crate::core::code_index_db::store_status(&index_root);
        let store_rev = status.as_ref().and_then(|s| s.last_refresh_rev.clone());
        let meta = serde_json::json!({
            "store_rev": store_rev,
            "worktree_rev": worktree_rev,
            "worktree_dirty": dirty,
            "index_stale": store_rev.as_deref() != Some(worktree_rev.as_str()),
            "static_only": true,
            "note": "static call/import edges: no dyn dispatch, no trait-object resolution. Cross-file METHOD targets are left unresolved on purpose (a name unique in this index is not unique in reality — std is not indexed).",
        });
        if cycles && by_file {
            // File-level cycles: "these N modules reference each other". Reads
            // better than entity cycles at project scale, and needs no new
            // nodes — it is the same edges, projected onto their files.
            let groups = crate::core::code_graph::file_cycles(&conn)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "kind": "file_cycles",
                    "count": groups.len(),
                    "groups": groups,
                    "meta": meta,
                }))?
            );
            return Ok(());
        }
        if cycles {
            let found = crate::core::code_graph::cycles(&conn, depth.unwrap_or(64))?;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "kind": "cycles",
                    "count": found.len(),
                    "cycles": found,
                    "meta": meta,
                }))?
            );
        }
        if let Some(symbol) = impact {
            let report = crate::core::code_graph::impact(&conn, symbol, depth.unwrap_or(3), None)?;
            if report.seeds.is_empty() {
                // Empty seeds is a RESULT (the name is not in the store),
                // not a failure — say so instead of printing a bare zero.
                eprintln!(
                        "note: no entity named '{symbol}' in the store — 0 seeds, 0 reachable (re-run code-index --db if the code is newer than the index)"
                    );
            }
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        if let Some(symbol) = why {
            // "Why does this edge exist?" — the falsification tool. For
            // every outgoing edge of the symbol, report HOW the target was
            // resolved and how many entities share that name. When
            // `target_defs` > 1 and `resolved` is true, the edge is a
            // guess; when it is 1, the resolution is at least unique in
            // THIS index (which still says nothing about std).
            let seeds = crate::core::code_graph::resolve_symbols(&conn, symbol)?;
            if seeds.is_empty() {
                eprintln!(
                        "note: no entity named '{symbol}' in the store — 0 seeds (re-run code-index --db if the code is newer than the index)"
                    );
            }
            let mut edges: Vec<serde_json::Value> = Vec::new();
            for seed in &seeds {
                let mut stmt = conn.prepare(
                        "SELECT to_name, to_id, relation_type, line, file FROM relations WHERE from_id = ?1 ORDER BY line, to_name",
                    )?;
                let mut rows = stmt.query(rusqlite::params![seed.id])?;
                while let Some(row) = rows.next()? {
                    let to_name: String = row.get(0)?;
                    let to_id: Option<String> = row.get(1)?;
                    let relation_type: String = row.get(2)?;
                    let line: i64 = row.get(3)?;
                    let file: String = row.get(4)?;
                    let target_defs: i64 = conn.query_row(
                        "SELECT COUNT(*) FROM entities WHERE name = ?1",
                        rusqlite::params![to_name],
                        |r| r.get(0),
                    )?;
                    edges.push(serde_json::json!({
                        "from": seed.id,
                        "file": file,
                        "line": line,
                        "relation_type": relation_type,
                        "to_name": to_name,
                        "resolved": to_id.is_some(),
                        "to_id": to_id,
                        "target_defs": target_defs,
                        "verdict": match (to_id.is_some(), target_defs) {
                            (false, _) => "unresolved",
                            (true, 1) => "unique_in_index",
                            (true, _) => "ambiguous_pick",
                        },
                    }));
                }
            }
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "kind": "why",
                    "symbol": symbol,
                    "seeds": seeds,
                    "edges": edges,
                    "meta": meta,
                }))?
            );
        }
        Ok(())
    }
    fn handle_diff_to_batch(diff_file: &str, output: Option<&str>, preview: bool) -> Result<()> {
        use crate::core::diff_parser::{diff_to_batch, parse_diff_file, preview_diff};

        // Parse the diff file
        let parsed = parse_diff_file(diff_file)
            .with_context(|| format!("Failed to parse diff file: {}", diff_file))?;

        // Show preview of what the diff contains
        println!("{}", preview_diff(&parsed));

        // Convert to batch operation
        let batch =
            diff_to_batch(&parsed).with_context(|| "Failed to convert diff to batch operation")?;

        if preview {
            // Show what the batch will do
            println!(
                "
=== Batch Preview ==="
            );
            println!("{}", batch.preview_text()?);
            println!(
                "
Use --no-preview to write batch file"
            );
            return Ok(());
        }

        // Determine output file path
        let output_file = output.unwrap_or("batch.json");

        // Write batch specification to JSON
        let batch_json = serde_json::to_string_pretty(&batch)?;
        std::fs::write(output_file, batch_json)
            .with_context(|| format!("Failed to write batch file: {}", output_file))?;

        println!("✓ Diff converted to batch specification: {}", output_file);
        println!(
            "  Apply with: gnawtreewriter batch {} --preview",
            output_file
        );

        Ok(())
    }

    fn handle_search(
        file_path: &str,
        pattern: &str,
        filter_type: Option<&str>,
        limit: Option<usize>,
    ) -> Result<()> {
        // B4 (GTW_RAPPORT 2026-11-01): `a|b` is OR-alternation — same
        // semantics as the MCP search_nodes tool: each alternative is a
        // substring match, results merge deduped by node path, and the
        // matching alternative is shown. An alternation with no non-empty
        // alternatives errors loudly (never a silent 0-hit answer).
        let alternatives: Vec<&str> = pattern
            .split('|')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if alternatives.is_empty() {
            anyhow::bail!(
            "Empty search pattern (alternation with no alternatives): \"{}\" — give at least one substring between pipes, e.g. \"alpha|beta\".",
            pattern
        );
        }
        let writer = GnawTreeWriter::new(file_path)?;
        let tree = writer.analyze();
        let mut matches: Vec<(String, String, String, String)> = Vec::new();
        let mut seen: std::collections::HashSet<String> = Default::default();

        fn find(
            n: &TreeNode,
            acc: &mut Vec<(String, String, String, String)>,
            seen: &mut std::collections::HashSet<String>,
            p: &str,
            alt: &str,
            f: Option<&str>,
        ) {
            if n.content.contains(p)
                && f.is_none_or(|filter| n.node_type == filter)
                && seen.insert(n.path.clone())
            {
                let name = n.get_name().unwrap_or_else(|| "unnamed".to_string());
                acc.push((n.path.clone(), n.node_type.clone(), name, alt.to_string()));
            }
            for child in &n.children {
                find(child, acc, seen, p, alt, f);
            }
        }

        for alt in &alternatives {
            find(tree, &mut matches, &mut seen, alt, alt, filter_type);
        }

        // Sort by relevance (node types containing "definition" or "item" first)
        matches.sort_by(|a, b| {
            let a_is_def = a.1.contains("definition") || a.1.contains("item");
            let b_is_def = b.1.contains("definition") || b.1.contains("item");
            b_is_def.cmp(&a_is_def)
        });

        let total_found = matches.len();
        if let Some(l) = limit {
            matches.truncate(l);
        }

        if matches.is_empty() {
            println!(
                "No matches found for '{}' in {} ({} alternative(s))",
                pattern,
                file_path,
                alternatives.len()
            );
        } else {
            println!(
                "Found {} matches in {} (showing {}, {} alternative(s)):",
                total_found,
                file_path,
                matches.len(),
                alternatives.len()
            );
            for (path, node_type, name, alt) in &matches {
                println!("  {} [{}] '{}' (matched: {})", path, node_type, name, alt);
            }

            if let Some((path, _, _, _)) = matches.first() {
                println!("\n💡 [GnawTip]: To edit the first match surgically, use:");
                println!("   gnawtreewriter edit {} {} -", file_path, path);
            }
        }
        Ok(())
    }

    fn handle_code_index(args: CodeIndexArgs) -> Result<()> {
        let CodeIndexArgs {
            path,
            output,
            opts,
            db,
            check,
            fix,
            to_stdout,
            json,
        } = args;
        // SELF-EXCLUSION (2026-12-15): the artifact is resolved ONCE and
        // excluded from every render (check's fresh render, db, -o, json) —
        // generate_index additionally always skips the canonical default.
        let mut opts = opts;
        let artifact = output
            .map(PathBuf::from)
            .unwrap_or_else(|| Path::new(path).join("code-index.md"));
        opts.exclude_paths = vec![artifact.clone()];
        // FIX-ALONE (2026-12-15): "--fix skriver om artefakten" is the check
        // hint's own promise. Without this, a bare --fix fell through to the
        // plain stdout render — exit 0, nothing written (measured twice,
        // issue log 2026-12-15).
        let check = check || fix;
        if check {
            let committed = artifact.clone();
            let res =
                crate::core::code_index::check_index(Path::new(path), &committed, &opts, fix)?;
            if res.ok {
                println!(
                    "✓ code-index up to date: {} (body-hash + fresh render match)",
                    committed.display()
                );
                return Ok(());
            }
            for f in &res.failures {
                eprintln!("✗ {f}");
            }
            if res.fixed {
                println!(
                    "→ rewritten: {} — run --check again to confirm",
                    committed.display()
                );
                return Ok(());
            }
            eprintln!("  hint: gnawtreewriter code-index --fix rewrites the artifact");
            return Err(anyhow::anyhow!(
                "code-index check failed: {}",
                res.failures.join("; ")
            ));
        }
        let (doc, run_stats, notices) = if db {
            match crate::core::code_index_db::generate_with_db(Path::new(path), &opts) {
                Ok(run) => {
                    let s = &run.stats;
                    eprintln!(
                        "code-index db: {} files · {} parsed · {} reused · {} removed{}",
                        s.files_total,
                        s.files_parsed,
                        s.files_reused,
                        s.files_removed,
                        if s.full_rebuild {
                            " · full rebuild (generation changed)"
                        } else {
                            ""
                        }
                    );
                    for n in &run.notices {
                        eprintln!("notice: {n}");
                    }
                    (run.doc, Some(run.stats), run.notices)
                }
                Err(e) if crate::core::code_index_db::is_busy_error(&e) => {
                    // P5: contend, degrade — the operation must still succeed.
                    eprintln!(
                        "warning: code-index database is busy — running the direct mode without DB"
                    );
                    (
                        crate::core::code_index::generate_index(Path::new(path), &opts)?,
                        None,
                        Vec::new(),
                    )
                }
                Err(e) => return Err(e),
            }
        } else {
            (
                crate::core::code_index::generate_index(Path::new(path), &opts)?,
                None,
                Vec::new(),
            )
        };
        // Destination resolution (2026-11-10):
        //   -o <path>            explicit file, wins
        //   --db (no -o)         <root>/code-index.md — the canonical artifact,
        //                        and the SAME default --check already uses
        //   --db --stdout        print (the pre-0.25.1 behaviour)
        //   no --db              print (unchanged: the plain renderer pipes)
        //
        // 2026-11-30, reported by GnawRelay: --json --db wrote the artifact and
        // printed three status lines. The help promises "Machine-readable JSON
        // output" — but json was never passed into this handler, so the flag was
        // a NO-OP for the whole code-index subcommand. A consumer cannot tell
        // "the flag is unimplemented" from "the flag worked" when the promise sits
        // in --help.
        //
        // --json now means: no artifact side effect (machine-readable output must
        // not also write a 480 kB file), and a JSON object on stdout carrying what
        // actually happened. --json "ignores --output" is honoured literally.
        if json {
            let mut payload = serde_json::json!({
                "path": path,
                "db": db,
                "artifact_would_be": artifact.to_string_lossy(),
                "doc_lines": doc.lines().count(),
                "doc_chars": doc.chars().count(),
            });
            if let Some(stats) = run_stats {
                let s = &stats;
                payload["refresh"] = serde_json::json!({
                    "files_total": s.files_total,
                    "files_parsed": s.files_parsed,
                    "files_reused": s.files_reused,
                    "files_removed": s.files_removed,
                    "full_rebuild": s.full_rebuild,
                    "notices": notices,
                });
            }
            payload["doc"] = serde_json::Value::String(doc.clone());
            println!("{}", serde_json::to_string_pretty(&payload)?);
            return Ok(());
        }
        let dest: Option<PathBuf> = match output {
            Some(file) => Some(PathBuf::from(file)),
            None if db && !to_stdout => Some(artifact.clone()),
            None => None,
        };
        match dest {
            Some(file) => {
                let file = file
                    .to_str()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "code-index.md".to_string());
                std::fs::write(&file, &doc).with_context(|| format!("writing {file}"))?;
                let lines = doc.lines().count();
                println!("code-index written: {} ({} lines)", file, lines);
            }
            None => println!("{}", doc),
        }
        Ok(())
    }

    const HOOK_BEGIN: &str = "# >>> gnawtreewriter code-index >>>";
    const HOOK_END: &str = "# <<< gnawtreewriter code-index <<<";

    #[allow(clippy::needless_raw_string_hashes)]
    fn hook_block() -> String {
        let body = r#"# Installed by `gnawtreewriter code-index --install-hook` (P4: explicit, per-clone).
# Refreshes the code-index store + regenerates code-index.md after each commit.
# NEVER stages: the regenerated file is committed explicitly (design: no auto-stage).
# Revisions are tagged source=git_hook (phase 2 provenience).
#
# BINARY SELECTION (2026-11-10). This hook used to call `gnawtreewriter` from
# PATH — usually the INSTALLED binary, which can be older than the source. Two
# measured failures: the refresh silently rewrote a newer store with older rules
# (extractor v2 overwrote a v3 store, reinstating fabricated cross-file method
# edges), and code-index.md shrank (32 -> 15 extensions). Now: prefer the
# workspace build, and SKIP loudly when the chosen binary is older than
# Cargo.toml/src. A stale index is recoverable; a stale rewrite is not.
top=$(git rev-parse --show-toplevel 2>/dev/null) || exit 0
bin=""
for cand in "$top/target/release/gnawtreewriter" "$top/target/debug/gnawtreewriter"; do
    if [ -x "$cand" ]; then bin=$cand; break; fi
done
if [ -z "$bin" ] && command -v gnawtreewriter >/dev/null 2>&1; then
    bin=$(command -v gnawtreewriter)
fi
[ -n "$bin" ] || exit 0
if [ -n "$(find "$top/Cargo.toml" "$top/src" -newer "$bin" -print -quit 2>/dev/null)" ]; then
    echo "gnawtreewriter: $bin is older than the source — code-index refresh SKIPPED (rebuild: cargo install --path .)" >&2
    exit 0
fi
GTW_CODE_INDEX_SOURCE=git_hook "$bin" code-index "$top" --db >/dev/null 2>&1 || true
# The DB alone is not enough: code-index.md is TRACKED and CI checks it
# (`code-index . --check`). Refreshing only the store left every commit that
# touched src/ with a stale artifact - green locally, red in CI (2026-11-11).
# Only refresh an artifact that already exists, so repos without one stay clean.
if [ -f "$top/code-index.md" ]; then
    GTW_CODE_INDEX_SOURCE=git_hook "$bin" code-index "$top" -o "$top/code-index.md" >/dev/null 2>&1 || true
fi
"#;
        format!("{}\n{}\n{}\n", Self::HOOK_BEGIN, body, Self::HOOK_END)
    }

    fn handle_code_index_hook(path: &Path, install: bool, uninstall: bool) -> Result<()> {
        let out = std::process::Command::new("git")
            .args(["rev-parse", "--absolute-git-dir"])
            .current_dir(path)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .context("not a git repository — hooks need one")?;
        let git_dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let hooks_dir = Path::new(&git_dir).join("hooks");
        std::fs::create_dir_all(&hooks_dir)?;
        let hook_file = hooks_dir.join("post-commit");

        let existing = std::fs::read_to_string(&hook_file).unwrap_or_default();

        if !install && !uninstall {
            return Ok(());
        }

        if uninstall {
            if !existing.contains(Self::HOOK_BEGIN) {
                println!(
                    "no gnawtreewriter block in {} — nothing to remove",
                    hook_file.display()
                );
                return Ok(());
            }
            let mut stripped = String::new();
            let mut in_block = false;
            for line in existing.lines() {
                if line.trim() == Self::HOOK_BEGIN {
                    in_block = true;
                    continue;
                }
                if line.trim() == Self::HOOK_END {
                    in_block = false;
                    continue;
                }
                if !in_block {
                    stripped.push_str(line);
                    stripped.push('\n');
                }
            }
            // A hook reduced to only its shebang is dead weight — remove it.
            let meaningful = stripped
                .lines()
                .any(|l| !l.trim().is_empty() && !l.trim().starts_with("#!"));
            if meaningful {
                std::fs::write(&hook_file, stripped)?;
                println!(
                    "block removed: {} (rest of the content preserved)",
                    hook_file.display()
                );
            } else {
                std::fs::remove_file(&hook_file)?;
                println!("block + empty hook removed: {}", hook_file.display());
            }
            return Ok(());
        }

        // Install (idempotent: replace an existing block in place).
        let mut script = if existing.contains(Self::HOOK_BEGIN) {
            let mut cleaned = String::new();
            let mut in_block = false;
            for line in existing.lines() {
                if line.trim() == Self::HOOK_BEGIN {
                    in_block = true;
                    continue;
                }
                if line.trim() == Self::HOOK_END {
                    in_block = false;
                    continue;
                }
                if !in_block {
                    cleaned.push_str(line);
                    cleaned.push('\n');
                }
            }
            cleaned
        } else {
            if existing.is_empty() {
                "#!/bin/sh\n".to_string()
            } else {
                existing.clone()
            }
        };
        script.push('\n');
        script.push_str(&Self::hook_block());
        std::fs::write(&hook_file, &script)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook_file, std::fs::Permissions::from_mode(0o755))?;
        }
        println!(
            "✓ post-commit-hook installerad: {} — refreshar store + markdown efter varje commit (staggar ALDRIG; p4: per-clone, explicit)",
            hook_file.display()
        );
        println!("  remove with: gnawtreewriter code-index --uninstall-hook");
        Ok(())
    }

    fn handle_skeleton(
        file_path: &str,
        max_depth: usize,
        raw: bool,
        json_mode: bool,
        focus: Option<&str>,
        max_nodes: usize,
    ) -> Result<()> {
        let writer = GnawTreeWriter::new(file_path)?;
        let tree = writer.analyze();
        let outline = !raw;
        if json_mode {
            let focus_path = crate::core::skeleton_json::resolve_focus_path(tree, focus)
                .map_err(|msg| anyhow::anyhow!("E_NOT_FOUND: {msg}"))?;
            let result = crate::core::skeleton_json::build_skeleton_json(
                tree,
                &focus_path,
                max_depth,
                outline,
                max_nodes,
            )
            .map_err(|msg| anyhow::anyhow!("E_NODE_NOT_FOUND: {msg}"))?;
            println!("{}", serde_json::to_string_pretty(&result)?);
            return Ok(());
        }
        let node_hash = crate::core::transaction_log::calculate_content_hash(&tree.content);

        println!(
            "Skeletal view of {} (max depth {}{})",
            file_path,
            max_depth,
            if outline { ", outline" } else { ", raw" }
        );
        println!("node_hash: {node_hash}");

        let (text, visible, collapsed) = crate::core::skeleton_outline(tree, max_depth, outline);
        print!("{}", text);
        if outline && collapsed > 0 {
            // Same recovery hint as the MCP header, measured 2026-11-29: two
            // consumers read "N node(s) collapsed" and concluded the nodes were
            // unavailable. They were reachable all along — say how.
            println!(
                "... {} unnamed/comment/attribute node(s) collapsed — NOT hidden: \
                 search_nodes {{pattern}}, locate {{name|line}}, or list_nodes lists \
                 every path (--raw includes them in this view)",
                collapsed
            );
        }
        if visible == 0 {
            println!("no nodes at this depth — raise max_depth or drop --raw");
        }
        Ok(())
    }

    fn handle_compress(file_path: &str, output: Option<&str>, show_stats: bool) -> Result<()> {
        let result = crate::core::compress::compress_file(file_path)?;

        if show_stats {
            eprintln!("Compressed: {}", file_path);
            eprintln!("  Original tokens:   {}", result.original_tokens);
            eprintln!("  Compressed tokens: {}", result.compressed_tokens);
            eprintln!("  Bodies compressed: {}", result.bodies_compressed);
            eprintln!("  Reduction:         {:.1}%", result.ratio * 100.0);
        }

        match output {
            Some(out_path) => {
                std::fs::write(out_path, &result.code)?;
                if show_stats {
                    eprintln!("  Written to:        {}", out_path);
                }
            }
            None => {
                println!("{}", result.code);
            }
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_pack(
        path: &str,
        format: &str,
        compress: bool,
        output: Option<&str>,
        include: Option<&str>,
        ignore: Option<&str>,
        instructions: Option<&str>,
        redact_secrets: bool,
        compress_threshold: usize,
    ) -> Result<()> {
        let root = std::path::Path::new(path);
        if !root.exists() {
            return Err(anyhow::anyhow!("Path does not exist: {}", path));
        }

        let include_exts: Vec<String> = include
            .map(|s| s.split(',').map(|s| s.trim().to_string()).collect())
            .unwrap_or_default();

        let ignore_patterns: Vec<String> = ignore
            .map(|s| s.split(',').map(|s| s.trim().to_string()).collect())
            .unwrap_or_default();

        let options = crate::core::pack::PackOptions {
            format: crate::core::pack::PackFormat::parse(format),
            compress,
            tokens: true,
            include_extensions: include_exts,
            ignore_patterns,
            instructions: instructions.map(|s| s.to_string()),
            output: output.map(|s| s.to_string()),
            redact_secrets,
            compress_threshold,
        };

        let result = crate::core::pack::pack_project(root, &options)?;

        eprintln!("Packed {} files", result.file_count);
        eprintln!("  Total tokens:     {}", result.total_tokens);
        if compress {
            eprintln!("  Compressed tokens: {}", result.compressed_tokens);
        }
        if result.secrets_redacted > 0 {
            eprintln!(
                "  ⚠ Secrets redacted: {} (use --no-redact to disable)",
                result.secrets_redacted
            );
        }

        match output {
            Some(out_path) => {
                std::fs::write(out_path, &result.content)?;
                eprintln!("  Written to:       {}", out_path);
            }
            None => {
                println!("{}", result.content);
            }
        }

        Ok(())
    }

    fn handle_curate(
        task: &str,
        path: &str,
        strategy: &str,
        max_tokens: usize,
        max_files: usize,
        output: Option<&str>,
    ) -> Result<()> {
        let root = std::path::Path::new(path);
        if !root.exists() {
            return Err(anyhow::anyhow!("Path does not exist: {}", path));
        }

        let strategy = crate::core::curator::CurationStrategy::parse(strategy);
        let result =
            crate::core::curator::curate_context(root, task, strategy, max_tokens, max_files)?;

        eprintln!("{}", result.summary);
        eprintln!();

        // Build output content
        let mut content = String::new();
        content.push_str("# Curated Context\n\n");
        content.push_str(&format!("**Task:** {}\n", task));
        content.push_str(&format!("**Strategy:** {}\n", result.strategy));
        content.push_str(&format!(
            "**Files:** {} ({} tokens)\n\n",
            result.files.len(),
            result.total_tokens
        ));

        for f in &result.files {
            content.push_str(&format!(
                "## {} (score: {:.2}, {} tokens)\n",
                f.path, f.score, f.tokens
            ));
            content.push_str(&format!("**Reason:** {}\n\n", f.reason));

            // Include file content
            let full_path = root.join(&f.path);
            if let Ok(file_content) = std::fs::read_to_string(&full_path) {
                let ext = std::path::Path::new(&f.path)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("text");
                content.push_str(&format!("```{}\n{}\n```\n\n", ext, file_content));
            }
        }

        match output {
            Some(out_path) => {
                std::fs::write(out_path, &content)?;
                eprintln!("Written to: {}", out_path);
            }
            None => {
                println!("{}", content);
            }
        }

        Ok(())
    }

    fn handle_stats(path: &str, format: &str) -> Result<()> {
        let root = std::path::Path::new(path);
        if !root.exists() {
            return Err(anyhow::anyhow!("Path does not exist: {}", path));
        }

        let stats = crate::core::stats::analyze_project(root)?;

        match format {
            "json" => {
                println!("{}", serde_json::to_string_pretty(&stats)?);
            }
            "summary" | "text" => {
                println!("=== Project Stats ===");
                println!("Files: {}", stats.total_files);
                println!("Total tokens: {}", stats.total_tokens);
                println!("Total lines: {}", stats.total_lines);
                println!();
                println!("Languages:");
                for lang in &stats.languages {
                    println!(
                        "  {}: {} files, {} tokens (avg {})",
                        lang.name, lang.file_count, lang.total_tokens, lang.avg_tokens_per_file
                    );
                }
                println!();
                println!("Largest files:");
                for f in stats.largest_files.iter().take(10) {
                    println!("  {} ({} tokens, {} lines)", f.path, f.tokens, f.lines);
                }
                println!();
                println!("Compression: {}", stats.compression_estimate.recommendation);
                println!();
                println!("Context windows:");
                for w in &stats.context_windows {
                    let status = if w.fits { "✓ fits" } else { "✗ too large" };
                    let bar_len = (w.utilization * 20.0).min(20.0) as usize;
                    let bar = "#".repeat(bar_len);
                    println!(
                        "  {:24} {:>10} tokens  [{:<20}] {:.0}%  {}",
                        w.name,
                        w.max_tokens,
                        bar,
                        w.utilization * 100.0,
                        status
                    );
                }
            }
            _ => {
                println!("{}", serde_json::to_string_pretty(&stats)?);
            }
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_explore(target: &str, level_str: &str, format: &str) -> Result<()> {
        let root = std::env::current_dir()?;
        let level = crate::core::explore::ZoomLevel::parse(level_str);
        let result = crate::core::explore::explore(&root, target, level)?;

        match format {
            "json" => {
                println!("{}", serde_json::to_string_pretty(&result)?);
            }
            "text" | "summary" => {
                Self::print_explore_tree(&result.node, 0);
                println!(
                    "\nTokens: {} | Lines: {} | Level: {:?}",
                    result.node.tokens, result.node.lines, result.level
                );
                let levels: Vec<String> = result
                    .available_levels
                    .iter()
                    .map(|l| format!("{:?}", l))
                    .collect();
                println!("Available zoom: {}", levels.join(", "));
            }
            _ => {
                println!("{}", serde_json::to_string_pretty(&result)?);
            }
        }

        Ok(())
    }

    fn print_explore_tree(node: &crate::core::explore::ExploreNode, depth: usize) {
        let indent = "  ".repeat(depth);
        let type_icon = match node.node_type.as_str() {
            "project" => "📦",
            "directory" => "📁",
            "file" => "📄",
            "function" | "method" => "⚡",
            "struct" => "🏗️",
            "enum" => "📋",
            "impl" => "🔧",
            "trait" | "class" => "📐",
            _ => "•",
        };

        if node.node_type == "file" || node.node_type == "project" {
            println!(
                "{}{} {} ({} tokens, {} lines)",
                indent, type_icon, node.name, node.tokens, node.lines
            );
        } else {
            println!(
                "{}{} {} ({} tokens)",
                indent, type_icon, node.name, node.tokens
            );
        }

        // Show children (limited for readability)
        let show = if depth >= 2 { 3 } else { 10 };
        for child in node.children.iter().take(show) {
            Self::print_explore_tree(child, depth + 1);
        }
        if node.children.len() > show {
            println!("{}  ... and {} more", indent, node.children.len() - show);
        }
    }

    async fn handle_semantic_report(file_path: &str) -> Result<()> {
        #[cfg(feature = "ai")]
        {
            let current_dir = std::env::current_dir()?;
            let project_root = find_project_root(&current_dir);
            let mgr = crate::llm::ai_manager::AiManager::new(&project_root)?;

            println!("Generating semantic report for {}...", file_path);
            match mgr.generate_semantic_report(file_path).await {
                Ok(report) => {
                    println!("\nSemantic Report: {}", file_path);
                    println!("=====================================");
                    println!("Summary: {}", report.summary);
                    println!("\nFindings:");
                    for finding in report.findings {
                        println!(
                            "- [{}] {}: {}",
                            finding.severity, finding.category, finding.message
                        );
                    }
                }
                Err(e) => {
                    println!("Error generating report: {}", e);
                }
            }
        }
        #[cfg(not(feature = "ai"))]
        {
            let _ = file_path;
            Self::err_modernbert_disabled()?;
        }
        Ok(())
    }

    /// Degraded lexical fallback for the CLI sense paths (T5): honest
    /// labels, answers in the output mode the caller chose (GNAW_JSON
    /// gets structured degraded JSON), nothing crashes on a missing
    /// embedding model. Same lexical core as the MCP degrade helper.
    #[cfg(feature = "ai")]
    fn sense_degraded_cli(
        project_root: &std::path::Path,
        file_path: Option<&str>,
        query: &str,
        reason: &str,
    ) -> Result<()> {
        let hits = crate::core::gnaw_find::lexical_degrade(project_root, file_path, query, 5)?;
        let json_mode = std::env::var("GNAW_JSON").is_ok();
        if json_mode {
            let payload = serde_json::json!({
                "degraded": true,
                "reason": reason,
                "mode": "lexical",
                "matches": hits
                    .iter()
                    .map(|h| {
                        serde_json::json!({
                            "file": h.file,
                            "node_path": h.path,
                            "kind": h.kind,
                            "line": h.line,
                            "preview": h.preview,
                        })
                    })
                    .collect::<Vec<_>>(),
            });
            println!("{}", serde_json::to_string(&payload)?);
            return Ok(());
        }
        println!();
        println!("⚠  Semantic channel unavailable ({}).", reason);
        println!("→  DEGRADED to lexical text match (node name/first line contains the query; NO semantic ranking).");
        if hits.is_empty() {
            println!("   Lexical fallback found nothing resembling the query.");
            println!("   Alternatives: `find` / `search_nodes`, or fix the channel with `gnawtreewriter ai setup`.");
            return Ok(());
        }
        for (i, h) in hits.iter().enumerate() {
            println!(
                "  {}. {}:{} [{}] ({})",
                i + 1,
                h.file,
                h.line,
                h.path,
                h.preview
            );
        }
        println!();
        println!("Fix: run `gnawtreewriter ai setup` (downloads missing models) — then retry for semantic ranking.");
        Ok(())
    }

    async fn handle_sense(
        query: &str,
        file_path: Option<&str>,
        deep: bool,
        auto_index: bool,
    ) -> Result<()> {
        #[cfg(feature = "ai")]
        {
            let json_mode = std::env::var("GNAW_JSON").is_ok();
            let current_dir = std::env::current_dir()?;
            let project_root = find_project_root(&current_dir);

            // Check if the project has been indexed (for satelite mode)
            if file_path.is_none() {
                let index_mgr = SemanticIndexManager::new(&project_root);
                // Five distinct states, not one boolean (owner directive
                // 2026-11-27). The old gate asked only "is model_info.dimension
                // > 0?" and reported "no index" for every other case — so a
                // store with 7 633 vectors and an empty model_info (Motor2)
                // looked identical to an empty directory. Absence of metadata
                // must neither hide the data nor approve it.
                let state = index_mgr.classify_store(SemanticIndexManager::expected_model_id());
                let json_mode_state = std::env::var("GNAW_JSON").is_ok();

                match &state {
                    // Only the genuinely empty store needs the build prompt.
                    crate::llm::semantic_index::StoreState::Missing => {
                        if json_mode_state {
                            println!(
                                "{}",
                                serde_json::json!({
                                    "sense_state": "missing",
                                    "searchable": false,
                                    "message": state.summary(),
                                    "project_root": project_root.display().to_string(),
                                })
                            );
                        } else if auto_index {
                            println!("🧠 {} Auto-indexing (--auto-index)...", state.summary());
                            Self::handle_ai_index(None, false).await?;
                            println!();
                            println!("Now searching for: \"{}\"...", query);
                        } else {
                            println!("🧠 {}", state.summary());
                            println!("📂 No semantic index found for: {}", project_root.display());
                            println!();

                            // Prompt user
                            print!(
                                "\x1b[1mWould you like to index this project now? [y/N]\x1b[0m "
                            );
                            use std::io::Write;
                            std::io::stdout().flush()?;

                            let mut answer = String::new();
                            std::io::stdin().read_line(&mut answer)?;
                            let answer = answer.trim().to_lowercase();

                            if answer == "y" || answer == "yes" {
                                println!();
                                Self::handle_ai_index(None, false).await?;
                                println!();
                                println!("Now searching for: \"{}\"...", query);
                            } else {
                                println!();
                                println!("💡 Tip: Run 'gnawtreewriter ai index' to build the semantic index, then use 'sense' again.");
                                println!("   You can also use 'sense --file <path>' for single-file search (no index required).");
                                return Ok(());
                            }
                        }
                    }
                    // Vectors exist but provenance is unrecorded. SEARCH them —
                    // refusing would be "metadata absence hides data" — but say
                    // the trust level out loud instead of implying verified.
                    crate::llm::semantic_index::StoreState::OriginUnknown { .. } => {
                        // DIAGNOSTIC-ONLY (owner directive 2026-11-27): rows are
                        // listed so an operator can inspect what the store holds
                        // and measure its compatibility, but the answer is
                        // labelled unverified so a ranking cannot pass for a
                        // verified one.
                        if json_mode_state {
                            println!(
                                "{}",
                                serde_json::json!({
                                    "sense_state": "origin_unknown",
                                    "access_class": state.access_class(),
                                    "normal_search_allowed": state.normal_search_allowed(),
                                    "diagnostic_access_allowed": state.diagnostic_access_allowed(),
                                    "scores_verified": false,
                                    "message": state.summary(),
                                    "project_root": project_root.display().to_string(),
                                })
                            );
                        } else {
                            println!("🔎 DIAGNOSTIC MODE — {}", state.summary());
                            println!(
                                "   Scores below are UNVERIFIED: shown so you can inspect the \
                                 store, not as a trustworthy ranking. Verify with \
                                 `gnawtreewriter doctor` (semantic_store), or rebuild with \
                                 `ai index`."
                            );
                            println!();
                        }
                    }
                    // Two embedding spaces cannot be ranked. Refuse with the
                    // reason and the way out — never silently rank noise.
                    crate::llm::semantic_index::StoreState::Incompatible { .. } => {
                        if json_mode_state {
                            println!(
                                "{}",
                                serde_json::json!({
                                    "sense_state": "incompatible",
                                    "searchable": false,
                                    "message": state.summary(),
                                    "project_root": project_root.display().to_string(),
                                })
                            );
                        } else {
                            println!("🚫 {}", state.summary());
                        }
                        return Ok(());
                    }
                    crate::llm::semantic_index::StoreState::Incomplete { .. } => {
                        if !json_mode_state {
                            println!("⚠️  {}", state.summary());
                            println!();
                        }
                    }
                    crate::llm::semantic_index::StoreState::Usable { .. } => {}
                }
            }

            let broker = match GnawSenseBroker::new(&project_root) {
                Ok(b) => b,
                Err(e) => {
                    return Self::sense_degraded_cli(
                        &project_root,
                        file_path,
                        query,
                        &format!("semantic model init failed: {}", e),
                    );
                }
            };

            println!("🧠 GnawSense is thinking about: {}...", query);
            let response = match broker.sense(query, file_path).await {
                Ok(r) => r,
                Err(e) => {
                    return Self::sense_degraded_cli(
                        &project_root,
                        file_path,
                        query,
                        &format!("semantic query failed: {}", e),
                    );
                }
            };

            // JSON output for agents
            if json_mode {
                println!("{}", serde_json::to_string(&response)?);
                return Ok(());
            }

            match response {
                SenseResponse::Satelite {
                    matches,
                    quality: _,
                } => {
                    if matches.is_empty() {
                        println!(
                            "\n🛰️ Satelite View: No relevant results found for \"{}\".",
                            query
                        );
                        println!("The index may be outdated. Try running 'gnawtreewriter ai index' again.");
                        return Ok(());
                    }

                    // Confidence = raw cosine + pillar agreement (see
                    // sense_confidence). Harmony supplies its own one-sentence
                    // reason when the channels disagree.
                    let (_cos, warn, reason) = sense_confidence(
                        matches[0].score,
                        matches[0].cosine,
                        matches[0].harmony.as_ref(),
                    );
                    if warn {
                        println!(
                            "\n⚠️  Low confidence: {}. Results may not be relevant.",
                            reason
                        );
                    }

                    println!("\n🛰️ Satelite View: I found these relevant areas in the project:");
                    for (i, m) in matches.iter().enumerate() {
                        let verdict = m.harmony.as_ref().map(|h| match h.verdict {
                            HarmonyVerdict::Harmonious => "harmonious",
                            HarmonyVerdict::MinorDissonance => "minor dissonance",
                            HarmonyVerdict::Disharmonious => "disharmonious",
                        });
                        match (m.cosine, verdict) {
                            (Some(c), Some(v)) => {
                                println!("  {}. {} (cosine: {:.2}, {})", i + 1, m.file_path, c, v)
                            }
                            (Some(c), None) => {
                                println!("  {}. {} (cosine: {:.2})", i + 1, m.file_path, c)
                            }
                            (None, _) => {
                                println!("  {}. {} (score: {:.2})", i + 1, m.file_path, m.score)
                            }
                        }
                    }
                    println!(
                        "\nTip: Use `gnawtreewriter sense \"{}\" --file {}` to zoom in.",
                        query, matches[0].file_path
                    );
                }
                SenseResponse::Zoom {
                    file_path,
                    nodes,
                    impact,
                } => {
                    if nodes.is_empty() {
                        println!(
                            "\n🔍 Zoom View: No relevant nodes found in {} for \"{}\".",
                            file_path, query
                        );
                        return Ok(());
                    }

                    // Low confidence warning
                    if nodes[0].score < 0.5 {
                        println!("\n⚠️  Low confidence: Best match has score {:.2} (< 0.5). Results may not be relevant.", nodes[0].score);
                    }

                    println!("\n🔍 Zoom View: Relevant nodes in {}:", file_path);
                    for (i, n) in nodes.iter().enumerate() {
                        println!("  {}. [{}] (score: {:.2})", i + 1, n.path, n.score);
                        if deep || i == 0 {
                            println!("     \"{}\"", n.preview.replace("\n", " "));
                        }
                    }

                    if let Some(matches) = impact {
                        println!("\n⚠️  Impact Alert: This logic appears to be used in:");
                        for m in matches {
                            println!("  🔗 {} (node path: {})", m.file_path, m.node_path);
                        }
                    }
                }
            }
        }
        #[cfg(not(feature = "ai"))]
        {
            let _ = (query, file_path, deep, auto_index);
            Self::err_modernbert_disabled()?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_sense_insert(
        file: PathBuf,
        anchor: String,
        content: String,
        intent: String,
        preview: bool,
        include_diff: bool,
        expect_name: Option<&str>,
        expect_kind: Option<&str>,
        expect_hash: Option<&str>,
        min_confidence: Option<f32>,
        ambiguity_margin: Option<f32>,
    ) -> Result<()> {
        #[cfg(feature = "ai")]
        {
            use crate::core::insert_anchor::{execute_insert_anchor, InsertAnchorKind};
            if InsertAnchorKind::parse(&intent).is_none() {
                anyhow::bail!(
                    "E_DECLARED_ARGUMENTS: unsupported semantic_insert intent {intent:?} — supported: inside_start, inside_end, before_statement, after_statement (legacy aliases: after, before, inside, replace); nothing was written"
                );
            }
            let current_dir = std::env::current_dir()?;
            let project_root = find_project_root(&current_dir);
            let broker = GnawSenseBroker::new(&project_root)?;
            let file_path = file
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("Invalid file path"))?;

            println!("🧠 GnawSense is searching for anchor: \"{}\"...", anchor);
            let proposal = broker.propose_edit(&anchor, file_path, &intent).await?;
            let scores: Vec<f32> = proposal
                .candidates
                .iter()
                .take(2)
                .map(|c| c.score)
                .collect();
            if let Err(gate) =
                crate::llm::semantic_match_gate(&scores, min_confidence, ambiguity_margin)
            {
                let (code, detail) = match gate {
                    crate::llm::SemanticMatchGateError::LowConfidence {
                        confidence,
                        threshold,
                    } => (
                        "E_SEMANTIC_LOW_CONFIDENCE",
                        format!(
                            "confidence {confidence:.2} is below the requested floor {threshold:.2}"
                        ),
                    ),
                    crate::llm::SemanticMatchGateError::AmbiguousMatch {
                        confidence,
                        runner_up,
                        margin,
                    } => (
                        "E_SEMANTIC_AMBIGUOUS_MATCH",
                        format!(
                            "top confidence {confidence:.2} is within {margin:.2} of runner-up {runner_up:.2}"
                        ),
                    ),
                };
                let candidates = proposal
                    .candidates
                    .iter()
                    .take(5)
                    .map(|c| format!("{} ({:.2})", c.path, c.score))
                    .collect::<Vec<_>>()
                    .join(", ");
                anyhow::bail!(
                    "semantic_insert refused before writing: {code}: {detail}. No file was written. \
                     Candidates: {candidates}. Make the anchor query more specific, use locate + \
                     insert_node for an exact path, or pin the anchor with --expect-name/--expect-kind/--expect-hash."
                );
            }

            println!(
                "📍 Found anchor at {} (confidence: {:.2})",
                proposal.anchor_path, proposal.confidence
            );
            let mut writer = GnawTreeWriter::new(file_path)?;
            let exec = execute_insert_anchor(
                &mut writer,
                &proposal.anchor_path,
                &intent,
                &content,
                preview,
                expect_name,
                expect_kind,
                expect_hash,
            )?;
            let diff = crate::core::text_edit::render_replacement_diff(
                &crate::core::text_edit::TextReplacement {
                    before: exec.before_source.clone(),
                    after: exec.after_source.clone(),
                    occurrences: 1,
                    transaction_id: exec.transaction_id.clone(),
                    warnings: Vec::new(),
                },
            );
            let diff_text = if include_diff {
                diff
            } else {
                format!(
                    "Diff omitted (--include-diff false) — {} line(s) changed.",
                    exec.changed_added + exec.changed_removed
                )
            };
            if exec.preview {
                println!(
                    "\n--- semantic_insert preview (nothing written): {} via {} anchor {} ---\n{}\n✓ changed_lines: +{} / -{}; validation: {}",
                    exec.anchor_kind,
                    exec.operation,
                    exec.anchor_path,
                    diff_text,
                    exec.changed_added,
                    exec.changed_removed,
                    exec.validation
                );
            } else {
                println!("{diff_text}");
                println!(
                    "✓ semantic_insert applied (txn {})\n  node_path: {}\n  anchor_path: {}\n  anchor_kind: {}\n  operation: {}\n  new_node_path: {}\n  node_hash: {}\n  changed_lines: +{} / -{}\n  validation: {}\n  verified: {}",
                    exec.transaction_id.clone().unwrap_or_default(),
                    exec.node_path,
                    exec.anchor_path,
                    exec.anchor_kind,
                    exec.operation,
                    exec.new_node_path,
                    exec.node_hash,
                    exec.changed_added,
                    exec.changed_removed,
                    exec.validation,
                    exec.verified
                );
            }
        }
        #[cfg(not(feature = "ai"))]
        {
            let _ = (
                file,
                anchor,
                content,
                intent,
                preview,
                include_diff,
                expect_name,
                expect_kind,
                expect_hash,
                min_confidence,
                ambiguity_margin,
            );
            Self::err_modernbert_disabled()?;
        }
        Ok(())
    }

    fn handle_version() -> Result<()> {
        println!("GnawTreeWriter v{}", env!("CARGO_PKG_VERSION"));
        Ok(())
    }

    /// Standardized error for when modernbert feature is not enabled.
    /// Outputs JSON if GNAW_JSON is set, human-readable otherwise.
    #[allow(dead_code)]
    fn err_modernbert_disabled() -> Result<()> {
        let json_mode = std::env::var("GNAW_JSON").is_ok();
        if json_mode {
            let err = serde_json::json!({
                "error": "modernbert_disabled",
                "message": "AI features not enabled. Recompile with: cargo build --release --features ai"
            });
            println!("{}", serde_json::to_string(&err)?);
        } else {
            println!("Error: GnawSense requires the 'modernbert' feature.");
            println!("Recompile with: cargo build --release --features ai");
        }
        Ok(())
    }

    /// Standardized error for when mamba feature is not enabled.
    #[allow(dead_code)]
    fn err_mamba_disabled() -> Result<()> {
        let json_mode = std::env::var("GNAW_JSON").is_ok();
        if json_mode {
            let err = serde_json::json!({
                "error": "mamba_disabled",
                "message": "LFM2.5 feature not enabled. Recompile with: cargo build --release --features mamba"
            });
            println!("{}", serde_json::to_string(&err)?);
        } else {
            println!("Error: LFM2.5 commands require the 'mamba' feature.");
            println!("Recompile with: cargo build --release --features mamba");
        }
        Ok(())
    }

    /// Print the token/time budget report for a command. Always shows expected
    /// vs actual so truncation or cost drift is never silent.
    #[cfg(feature = "mamba")]
    fn print_budget(budget: &crate::llm::TokenBudget) {
        println!("── budget ───────────────────────────────");
        println!(
            "  tokens: {} in / {} out (expected) | {} in / {} out (actual) | calls: {}",
            budget.expected_input,
            budget.expected_output,
            budget.actual_input,
            budget.actual_output,
            budget.calls
        );
        println!(
            "  time:   ~{:.0}s (expected) | {:.0}s (actual)",
            budget.expected_seconds, budget.actual_seconds
        );
        if budget.truncated {
            println!("  ⚠️  hit the output budget — answer may be cut off");
        }
        println!("─────────────────────────────────────────");
    }

    /// `edit --ask "request"` — let the local LLM propose an AST edit, validate
    /// it through the Duplex Loop (preview), and apply if it parses.
    #[cfg(feature = "mamba")]
    fn handle_edit_ask(file_path: &str, request: &str, preview: bool, force: bool) -> Result<()> {
        let json_mode = std::env::var("GNAW_JSON").is_ok();
        let project_root = find_project_root(&std::env::current_dir()?);
        let mgr = crate::llm::AiManager::new(&project_root)?;
        let res = crate::llm::Resolution::Auto;

        println!(
            "🤖 Asking local model to propose an edit for: \"{}\"",
            request
        );
        let proposal = crate::llm::pipeline::propose_edit(&mgr, file_path, request, res)?;
        println!("   target node: {}", proposal.node_path);
        println!("   proposed content ({} chars)\n", proposal.content.len());

        // Duplex Loop: validate the proposal against the AST before touching disk.
        let mut writer = crate::GnawTreeWriter::new(file_path)?;
        let op = crate::core::EditOperation::Edit {
            node_path: proposal.node_path.clone(),
            content: proposal.content.clone(),
        };
        let modified = match writer.preview_edit(op.clone()) {
            Ok(m) => m,
            Err(e) => {
                anyhow::bail!(
                    "❌ Proposed edit failed syntax validation — NOT applied.\n{}\n\
                     Tip: rephrase the request or edit the node manually.",
                    e
                );
            }
        };

        // Structural check: after the edit, the target node must still be the
        // same AST type. Catches proposals that replace e.g. a let_declaration
        // with something unrelated (a small model's most common failure).
        let orig_type = writer
            .analyze()
            .find_path(&proposal.node_path)
            .map(|n| n.node_type.clone());
        let new_tree = match crate::parser::get_parser(std::path::Path::new(file_path))
            .and_then(|p| p.parse(&modified).map_err(anyhow::Error::from))
        {
            Ok(t) => t,
            Err(_) => {
                anyhow::bail!(
                    "❌ Proposed edit does not reparse cleanly — NOT applied.\n\
                     Tip: rephrase the request or edit the node manually."
                );
            }
        };
        let new_type = new_tree
            .find_path(&proposal.node_path)
            .map(|n| n.node_type.clone());
        if let (Some(old_t), Some(new_t)) = (orig_type, new_type) {
            if old_t != new_t {
                anyhow::bail!(
                    "❌ Proposed edit would change node type {old_t} → {new_t} — NOT applied.\n\
                     Tip: rephrase the request to keep the change minimal."
                );
            }
        }

        if json_mode {
            println!(
                "{}",
                serde_json::json!({
                    "node_path": proposal.node_path,
                    "content": proposal.content,
                    "valid": true,
                    "tokens": proposal.budget,
                })
            );
            return Ok(());
        }

        // Show the diff (preview or actual).
        let old_node = writer
            .analyze()
            .clone()
            .find_path(&proposal.node_path)
            .cloned();
        if preview || !force {
            println!("--- Proposed diff (run with --force to apply) ---");
            print_diff(writer.get_source(), &modified);
            Self::print_budget(&proposal.budget);
            if !force {
                println!("\n💡 Pass --force to apply this edit.");
            }
        } else {
            writer.edit(op, false)?;
            Self::show_visual_diff(&writer, &proposal.node_path, old_node.as_ref(), None);
            Self::print_budget(&proposal.budget);
        }
        Ok(())
    }
    #[cfg(not(feature = "mamba"))]
    fn handle_edit_ask(
        _file_path: &str,
        _request: &str,
        _preview: bool,
        _force: bool,
    ) -> Result<()> {
        Self::err_mamba_disabled()
    }

    /// `edit --ask "request" --all` — the model proposes a change for one
    /// occurrence; GTW applies the same old→new replacement to every matching
    /// line in the file (rule-guided multi-edit).
    #[cfg(feature = "mamba")]
    fn handle_edit_ask_all(
        file_path: &str,
        request: &str,
        preview: bool,
        force: bool,
    ) -> Result<()> {
        let json_mode = std::env::var("GNAW_JSON").is_ok();
        let project_root = find_project_root(&std::env::current_dir()?);
        let mgr = crate::llm::AiManager::new(&project_root)?;
        let res = crate::llm::Resolution::Auto;

        println!(
            "🤖 Asking local model to propose a change across all occurrences: \"{}\"",
            request
        );
        let proposal = crate::llm::pipeline::propose_edit(&mgr, file_path, request, res)?;
        let old_line = proposal.old_line.clone();
        let new_line = proposal.new_line.clone();
        println!("   replacing every \"{}\" → \"{}\"\n", old_line, new_line);

        let mut source = std::fs::read_to_string(file_path)?;
        let count = source.matches(&old_line).count();
        if count == 0 {
            anyhow::bail!("no occurrences of \"{}\" found in {}", old_line, file_path);
        }
        println!("   found {} occurrence(s)", count);

        if preview || !force {
            // Preview: show the replacement without writing. --preview must
            // ALWAYS win — even combined with --force it never writes.
            let previewed = source.replace(&old_line, &new_line);
            print_diff(&source, &previewed);
            Self::print_budget(&proposal.budget);
            if !force {
                println!("\n💡 Pass --force to apply all {} replacement(s).", count);
            }
            return Ok(());
        }

        if json_mode {
            println!(
                "{}",
                serde_json::json!({
                    "replaced": count,
                    "old": old_line,
                    "new": new_line,
                    "tokens": proposal.budget,
                })
            );
            return Ok(());
        }

        // Apply: replace all occurrences, then validate the whole file parses.
        source = source.replace(&old_line, &new_line);
        let parser = crate::parser::get_parser(std::path::Path::new(file_path))?;
        parser
            .parse(&source)
            .map_err(|e| anyhow::anyhow!("replacement produced invalid syntax: {}", e))?;
        std::fs::write(file_path, &source)?;
        println!("✅ Applied {} replacement(s) in {}", count, file_path);
        Self::print_budget(&proposal.budget);
        Ok(())
    }
    #[cfg(not(feature = "mamba"))]
    fn handle_edit_ask_all(
        _file_path: &str,
        _request: &str,
        _preview: bool,
        _force: bool,
    ) -> Result<()> {
        Self::err_mamba_disabled()
    }

    /// `explain` — explain a code node with LFM2.5.
    #[cfg(feature = "mamba")]
    fn handle_explain(file: &PathBuf, node: Option<&str>, resolution: &str) -> Result<()> {
        let json_mode = std::env::var("GNAW_JSON").is_ok();
        let project_root = find_project_root(&std::env::current_dir()?);
        let mgr = crate::llm::AiManager::new(&project_root)?;
        let res = crate::llm::Resolution::parse(resolution);
        let (explanation, budget) =
            crate::llm::pipeline::explain_node(&mgr, file.to_str().unwrap_or(""), node, res)?;
        if json_mode {
            println!(
                "{}",
                serde_json::json!({ "explanation": explanation, "tokens": budget })
            );
        } else {
            println!("{}\n", explanation);
            Self::print_budget(&budget);
        }
        Ok(())
    }
    #[cfg(not(feature = "mamba"))]
    fn handle_explain(_file: &PathBuf, _node: Option<&str>, _resolution: &str) -> Result<()> {
        Self::err_mamba_disabled()
    }

    /// `describe` — generate a description and persist it as a CLAIM.
    #[cfg(feature = "mamba")]
    fn handle_describe(
        file: &PathBuf,
        producer: &str,
        model: &str,
        language: &str,
        detail: &str,
    ) -> Result<()> {
        let json_mode = std::env::var("GNAW_JSON").is_ok();
        let project_root = find_project_root(&std::env::current_dir()?);
        let mgr = crate::llm::AiManager::new(&project_root)?;
        let detail = crate::llm::pipeline::DescribeDetail::parse(detail);
        let (text, budget, prose) = crate::llm::pipeline::describe_file_persisted(
            &mgr,
            &project_root,
            file.to_str().unwrap_or(""),
            producer,
            model,
            language,
            detail,
        )?;
        if json_mode {
            println!(
                "{}",
                serde_json::json!({
                    "claim": text, "tokens": budget, "prose": prose,
                    "producer": producer, "model": model, "detail": detail.as_str()
                })
            );
        } else {
            println!("{text}\n");
            Self::print_budget(&budget);
            println!(
                "claim stored: producer={producer} model={model} language={language} \
                 detail={} — anchored to the store hash (goes stale when the file changes)",
                detail.as_str()
            );
        }
        Ok(())
    }
    #[cfg(not(feature = "mamba"))]
    fn handle_describe(_f: &PathBuf, _p: &str, _m: &str, _l: &str, _d: &str) -> Result<()> {
        Self::err_mamba_disabled()
    }

    /// `claims` — read persisted claims (never a gate: reporting only).
    fn handle_claims(file: Option<&str>) -> Result<()> {
        use crate::core::code_index_db as db;
        let project_root = find_project_root(&std::env::current_dir()?);
        let index_root = db::resolve_index_root(&project_root);
        let conn = db::open_existing(&index_root)?;
        let rows = db::load_prose(&conn, file)?;
        // "No producer wired up" and "producer has not run" are different
        // states; zero claims must not read as healthy (M14 class).
        let summary = db::prose_summary(&conn, cfg!(feature = "mamba"));
        if std::env::var("GNAW_JSON").is_ok() {
            println!(
                "{}",
                serde_json::json!({ "claims": rows, "summary": summary })
            );
            return Ok(());
        }
        println!(
            "claims: {} fresh · {} stale · {} invalid (state: {})",
            summary["fresh"], summary["stale"], summary["invalid"], summary["state"]
        );
        if let Some(note) = summary["note"].as_str() {
            println!("note: {note}");
        }
        for row in &rows {
            println!(
                "\n[{}] {} · producer={} model={}\n{}",
                row["status"].as_str().unwrap_or("?"),
                row["anchor_key"].as_str().unwrap_or("?"),
                row["producer"].as_str().unwrap_or("?"),
                row["model"].as_str().unwrap_or("-"),
                row["body"].as_str().unwrap_or("")
            );
        }
        Ok(())
    }

    /// `describe-queue` — rank files by how much they are worth describing.
    fn handle_describe_queue(prefix: &str, limit: Option<usize>) -> Result<()> {
        use crate::core::code_index_db as db;
        use crate::core::describe_queue;
        let project_root = find_project_root(&std::env::current_dir()?);
        let index_root = db::resolve_index_root(&project_root);
        let conn = db::open_existing(&index_root)?;
        let report = describe_queue::describe_queue(&conn, Some(prefix), limit)?;
        if std::env::var("GNAW_JSON").is_ok() {
            println!("{}", serde_json::to_string_pretty(&report)?);
            return Ok(());
        }
        println!(
            "describe-queue: {} candidate(s) of {} file(s), {} already covered by a fresh claim (scope: {})",
            report.matched, report.population, report.covered, report.scope
        );
        if report.truncated {
            println!(
                "(showing {} of {} — raise --limit for the rest)",
                report.returned, report.matched
            );
        }
        for (i, row) in report.queue.iter().enumerate() {
            println!(
                "{:>3}. {}  [{}]{}",
                i + 1,
                row.path,
                row.why,
                if row.claim_stale {
                    "  ← regenerate now"
                } else {
                    ""
                }
            );
        }
        Ok(())
    }

    /// `summarize` — hierarchical directory summary with LFM2.5.
    #[cfg(feature = "mamba")]
    fn handle_summarize(path: &PathBuf, max_files: usize, resolution: &str) -> Result<()> {
        let json_mode = std::env::var("GNAW_JSON").is_ok();
        let project_root = find_project_root(&std::env::current_dir()?);
        let mgr = crate::llm::AiManager::new(&project_root)?;
        let res = crate::llm::Resolution::parse(resolution);
        let (result, budget) = crate::llm::pipeline::summarize_dir(&mgr, path, max_files, res)?;
        if json_mode {
            println!(
                "{}",
                serde_json::json!({ "result": result, "tokens": budget })
            );
        } else {
            println!("\n📁 {}\n", result.directory);
            for (name, summary) in &result.file_summaries {
                println!("  {}: {}", name, summary);
            }
            println!("\n📂 Directory: {}", result.directory_summary);
            if !result.project_summary.is_empty() {
                println!("\n🏗️  Project: {}", result.project_summary);
            }
            println!();
            Self::print_budget(&budget);
        }
        Ok(())
    }
    #[cfg(not(feature = "mamba"))]
    fn handle_summarize(_path: &PathBuf, _max_files: usize, _resolution: &str) -> Result<()> {
        Self::err_mamba_disabled()
    }

    /// `investigate` — answer a question across the codebase with LFM2.5.
    #[cfg(feature = "mamba")]
    fn handle_investigate(question: &str, resolution: &str) -> Result<()> {
        let json_mode = std::env::var("GNAW_JSON").is_ok();
        let project_root = find_project_root(&std::env::current_dir()?);
        let mgr = crate::llm::AiManager::new(&project_root)?;
        let res = crate::llm::Resolution::parse(resolution);
        let (result, budget) = crate::llm::pipeline::investigate(&mgr, question, res)?;
        if json_mode {
            println!(
                "{}",
                serde_json::json!({ "result": result, "tokens": budget })
            );
        } else {
            println!("\n🔍 Terms: {}", result.terms.join(", "));
            println!("\n{}", result.answer);
            println!("\n📎 Candidates: {}", result.candidates.join(", "));
            println!();
            Self::print_budget(&budget);
        }
        Ok(())
    }
    #[cfg(not(feature = "mamba"))]
    fn handle_investigate(_question: &str, _resolution: &str) -> Result<()> {
        Self::err_mamba_disabled()
    }

    fn handle_blueprint(output_path: Option<&str>) -> Result<()> {
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        let engine = crate::core::blueprint::BlueprintEngine::new(&project_root);
        let blueprint = engine.generate()?;

        if let Some(path) = output_path {
            let content = if path.ends_with(".md") {
                engine.render_to_markdown(&blueprint)
            } else {
                // Fallback to simple text rendering if not .md
                // For now we'll just use markdown as it's the requested format
                engine.render_to_markdown(&blueprint)
            };
            std::fs::write(path, content)?;
            println!("✓ Blueprint saved to {}", path);
        } else {
            engine.render_to_terminal(&blueprint);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_semantic_edit(
        file_path: &str,
        query: &str,
        content: Option<String>,
        source_file: Option<String>,
        narrative: Option<String>,
        force: bool,
        preview: bool,
        expect_name: Option<&str>,
        expect_kind: Option<&str>,
        min_confidence: Option<f32>,
        ambiguity_margin: Option<f32>,
        include_diff: bool,
        diff_mode: Option<crate::llm::SemanticDiffMode>,
        expect_hash: Option<&str>,
    ) -> Result<()> {
        #[cfg(feature = "ai")]
        {
            let current_dir = std::env::current_dir()?;
            let project_root = find_project_root(&current_dir);
            let broker = GnawSenseBroker::new(&project_root)?;

            println!(
                "🧠 GnawSense is searching for: \"{}\" in {}...",
                query, file_path
            );
            let response = broker.sense(query, Some(file_path)).await?;

            if let SenseResponse::Zoom { nodes, .. } = response {
                if nodes.is_empty() {
                    anyhow::bail!(
                        "Could not find a semantic match for '{}' in {} (semantic_match: confidence 0, no candidates)",
                        query,
                        file_path
                    );
                }

                // Shared with MCP so both surfaces refuse the same ambiguous /
                // low-confidence shapes. Both gates are opt-in while defaults
                // are calibrated from live semantic_edit data.
                let scores: Vec<f32> = nodes.iter().take(2).map(|n| n.score).collect();
                if let Err(gate) =
                    crate::llm::semantic_match_gate(&scores, min_confidence, ambiguity_margin)
                {
                    let (code, detail) = match gate {
                        crate::llm::SemanticMatchGateError::LowConfidence {
                            confidence,
                            threshold,
                        } => (
                            "E_SEMANTIC_LOW_CONFIDENCE",
                            format!(
                                "confidence {confidence:.2} is below the requested floor {threshold:.2}"
                            ),
                        ),
                        crate::llm::SemanticMatchGateError::AmbiguousMatch {
                            confidence,
                            runner_up,
                            margin,
                        } => (
                            "E_SEMANTIC_AMBIGUOUS_MATCH",
                            format!(
                                "top confidence {confidence:.2} is within {margin:.2} of runner-up {runner_up:.2}"
                            ),
                        ),
                    };
                    let candidates = nodes
                        .iter()
                        .take(5)
                        .map(|n| format!("{} ({:.2})", n.path, n.score))
                        .collect::<Vec<_>>()
                        .join(", ");
                    anyhow::bail!(
                        "semantic_edit refused before writing: {code}: {detail}. No file was written. \
                         Candidates: {candidates}. Narrow the request with --scope (when available), use \
                         `locate` by exact declaration name, or use `edit_node` if the path is already known."
                    );
                }

                let best_node = &nodes[0];
                println!(
                    "📍 Found best match at node path: {} (score: {:.2})",
                    best_node.path, best_node.score
                );

                let content = resolve_content(content, source_file, false)?;
                let mut writer = GnawTreeWriter::new(file_path)?;
                if expect_name.is_some() || expect_kind.is_some() || expect_hash.is_some() {
                    Self::check_node_expectations(
                        &writer,
                        &best_node.path,
                        expect_name,
                        expect_kind,
                        expect_hash,
                    )?;
                }

                let identity = writer
                    .describe_node(&best_node.path)
                    .map(|(_, kind, name)| (name, kind))
                    .unwrap_or_else(|| (None, String::new()));
                let old_node = writer.analyze().find_path(&best_node.path).cloned();
                let old_content = writer.show_node(&best_node.path).unwrap_or_default();
                let effective_include_diff = crate::llm::resolve_semantic_include_diff(
                    include_diff,
                    diff_mode,
                    old_content.len(),
                    content.len(),
                );

                let op = EditOperation::Edit {
                    node_path: best_node.path.clone(),
                    content,
                };

                if preview {
                    let modified = writer.preview_edit(op)?;
                    let diff = crate::core::text_edit::render_replacement_diff(
                        &crate::core::text_edit::TextReplacement {
                            before: writer.get_source().to_string(),
                            after: modified.clone(),
                            occurrences: 1,
                            transaction_id: None,
                            warnings: Vec::new(),
                        },
                    );
                    if effective_include_diff {
                        println!("semantic_edit preview (nothing written):\n{diff}");
                    } else {
                        println!(
                            "semantic_edit preview (nothing written): {} line(s) in diff; full preview \
                             diff omitted. Use --diff-mode full or --include-diff true to see it.",
                            diff.lines().count()
                        );
                    }
                    println!(
                        "✓ semantic_match {} (confidence {:.2}); no file was written",
                        best_node.path, best_node.score
                    );
                    return Ok(());
                }

                writer.edit(op, force)?;
                let receipt = writer.last_edit_receipt().cloned();
                let fresh_path = receipt
                    .as_ref()
                    .map(|r| r.new_node_path.clone())
                    .unwrap_or_else(|| best_node.path.clone());
                let fresh_writer = GnawTreeWriter::new(file_path)?;
                let new_content = fresh_writer.show_node(&fresh_path).unwrap_or_default();
                let (removed, added) = crate::core::text_edit::TextReplacement::line_diff_counts(
                    &old_content,
                    &new_content,
                );

                Self::show_visual_diff(
                    &writer,
                    &fresh_path,
                    old_node.as_ref(),
                    narrative.as_deref(),
                );
                println!(
                    "✓ semantic_edit applied (txn {})\n  node_path: {}\n  name: {}\n  kind: {}\n  changed_lines: +{} / -{}\n  node_hash: {}\n  validation: semantic_gate+ast+composite",
                    receipt
                        .as_ref()
                        .map(|r| r.transaction_id.clone())
                        .unwrap_or_default(),
                    fresh_path,
                    identity.0.unwrap_or_default(),
                    identity.1,
                    added,
                    removed,
                    receipt
                        .as_ref()
                        .map(|r| r.node_content_hash.clone())
                        .unwrap_or_default(),
                );
                if !effective_include_diff {
                    println!(
                        "Diff omitted (--diff-mode compact/auto or --include-diff false) — use \
                         `gnawtreewriter diff` or read the file for the full diff."
                    );
                }
                return Ok(());
            }
            anyhow::bail!(
                "Could not find a semantic match for '{}' in {} (semantic_match: confidence 0, no candidates)",
                query,
                file_path
            );
        }
        #[cfg(not(feature = "ai"))]
        {
            let _ = (
                file_path,
                query,
                content,
                source_file,
                narrative,
                force,
                preview,
                expect_name,
                expect_kind,
                min_confidence,
                ambiguity_margin,
                include_diff,
                diff_mode,
                expect_hash,
            );
            return Self::err_modernbert_disabled();
        }
    }

    /// gnaw-find: Search AST nodes across project files
    #[allow(clippy::too_many_arguments)]
    fn handle_gnaw_find(
        pattern: Option<&str>,
        type_filter: Option<&str>,
        extensions: Option<&str>,
        text: Option<&str>,
        directory: Option<&str>,
        recursive: bool,
        max_results: usize,
        format: &str,
    ) -> Result<()> {
        let results = gnaw_find::find_nodes(
            pattern,
            type_filter,
            extensions,
            text,
            directory,
            recursive,
            max_results,
        )?;

        let total = results.len();

        match format {
            "json" => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&results).unwrap_or_default()
                );
            }
            "summary" => {
                print!("{}", gnaw_find::format_results_summary(&results, total));
            }
            _ => {
                print!(
                    "{}",
                    gnaw_find::format_results_text(&results, total, max_results)
                );
            }
        }

        Ok(())
    }

    fn handle_gnaw_inspect(
        file_path: Option<&str>,
        mode: Option<&str>,
        symbol: Option<&str>,
        recursive: bool,
        directory: Option<&str>,
        format: Option<&str>,
    ) -> Result<()> {
        let inspect_mode = match mode {
            Some("callers") => inspect::InspectMode::Callers,
            Some("metrics") => inspect::InspectMode::Metrics,
            Some("orphans") => inspect::InspectMode::Orphans,
            Some("relations") => inspect::InspectMode::Relations,
            Some("blast") => inspect::InspectMode::Blast,
            _ => inspect::InspectMode::Full,
        };

        let target_file = file_path.unwrap_or(".");
        let output_format = format.unwrap_or("text");

        let results = inspect::inspect(target_file, inspect_mode, symbol, recursive, directory)?;

        match output_format {
            "json" => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&results).unwrap_or_default()
                );
            }
            _ => {
                print!("{}", inspect::format_inspect_text(&results));
            }
        }

        Ok(())
    }

    fn handle_gnaw_refactor(
        kind: &str,
        file_path: &str,
        node_path: &str,
        new_name: Option<&str>,
        target_location: Option<&str>,
        recursive: bool,
    ) -> Result<()> {
        let refactor_kind = match kind {
            "rename" => gnaw_refactor::RefactorKind::Rename,
            "extract" => gnaw_refactor::RefactorKind::Extract,
            "inline" => gnaw_refactor::RefactorKind::Inline,
            "move" => gnaw_refactor::RefactorKind::Move,
            "change_signature" => gnaw_refactor::RefactorKind::ChangeSignature,
            _ => anyhow::bail!(
                "Unknown refactor kind: {}. Use: rename, extract, inline, move, change_signature",
                kind
            ),
        };

        let result = gnaw_refactor::refactor(
            refactor_kind,
            file_path,
            node_path,
            new_name,
            target_location,
            recursive,
            false,
        )?;

        print!("{}", gnaw_refactor::format_refactor_text(&result));
        Ok(())
    }

    /// `validate <file>` — strict parse check, nothing written. Ok prints
    /// a node count; Err prints the position + next steps and fails the
    /// process (nonzero exit — scripts and agents gate on it).
    fn handle_validate(file: &std::path::Path) -> Result<()> {
        match crate::parser::validate_file_detailed(file) {
            Ok(report) => {
                if report.is_clean() {
                    println!(
                        "✓ {} parses cleanly ({} nodes) — safe to edit. NOTE: this is a \
                         STRUCTURAL check (tree-sitter), not a type check — `cargo check` / \
                         the compiler remains the authority on whether it builds.",
                        file.display(),
                        report.nodes
                    );
                    Ok(())
                } else {
                    // A construct the grammar absorbed that a compiler may reject.
                    // Report it AND fail: a validator that exits 0 on a file the
                    // language rejects is a validator an agent will trust wrongly
                    // (measured 2026-11-27: four JS fragments passed this gate and
                    // failed `node --check`, and one of them reached disk).
                    eprintln!(
                        "⚠ {} parses structurally ({} nodes) but has {} construct(s) a \
                         compiler may reject:",
                        file.display(),
                        report.nodes,
                        report.recovered_nodes.len() + report.loose_top_level.len()
                    );
                    for r in &report.recovered_nodes {
                        eprintln!("    - grammar recovered: {r}");
                    }
                    for l in &report.loose_top_level {
                        eprintln!("    - statement at file scope: {l}");
                    }
                    eprintln!(
                        "  PARSEABLE, not VALID — run the language's own checker \
                         (node --check / python -m py_compile / cargo check) before trusting it."
                    );
                    Err(anyhow::anyhow!(
                        "{} is parseable but not provably valid",
                        file.display()
                    ))
                }
            }
            Err(e) => {
                eprintln!("✗ {} does NOT parse: {}", file.display(), e);
                eprintln!("  {}", crate::core::healer::heal_advice(file));
                eprintln!(
                    "  hint: read paths still work — `analyze`/`skeleton` return a partial tree with the error position (syntax_warning); fix the file before editing."
                );
                Err(anyhow::anyhow!("syntax error in {}: {}", file.display(), e))
            }
        }
    }

    fn handle_gnaw_diff(
        old_file: &str,
        new_file: &str,
        file_path: Option<&str>,
        old_path: Option<&str>,
        new_path: Option<&str>,
        format: Option<&str>,
    ) -> Result<()> {
        if let (Some(fp), Some(op), Some(np)) = (file_path, old_path, new_path) {
            // Node diff within same file
            let output = gnaw_diff::diff_nodes(fp, op, np)?;
            print!("{}", output);
        } else {
            // File-to-file diff
            let result = gnaw_diff::diff(old_file, new_file, format.unwrap_or("text"))?;
            match format.unwrap_or("text") {
                "json" => println!(
                    "{}",
                    serde_json::to_string_pretty(&result).unwrap_or_default()
                ),
                _ => print!("{}", gnaw_diff::format_diff_text(&result)),
            }
        }
        Ok(())
    }

    fn handle_gnaw_graph(
        file_path: Option<&str>,
        max_depth: usize,
        include_external: bool,
        format: Option<&str>,
    ) -> Result<()> {
        let path = file_path.unwrap_or(".");
        let result = gnaw_graph::graph(path, max_depth, include_external, false)?;

        match format.unwrap_or("text") {
            "mermaid" => print!("{}", gnaw_graph::format_graph_mermaid(&result)),
            "dot" => print!("{}", gnaw_graph::format_graph_dot(&result)),
            "tree" => print!("{}", gnaw_graph::format_graph_tree(&result)),
            "json" => println!(
                "{}",
                serde_json::to_string_pretty(&result).unwrap_or_default()
            ),
            _ => print!("{}", gnaw_graph::format_graph_text(&result)),
        }

        Ok(())
    }

    fn handle_scaffold(
        file_path: &Path,
        schema: Option<&str>,
        content: Option<&str>,
        from: Option<&Path>,
    ) -> Result<()> {
        use crate::core::create_file::{create, ContentSource};

        // stdin is a CLI concern; the core only ever sees text.
        let stdin_text = if content == Some("-") {
            use std::io::Read;
            let mut buf = String::new();
            std::io::stdin().read_to_string(&mut buf)?;
            Some(buf)
        } else {
            None
        };

        let source = if let Some(src) = from {
            ContentSource::File(src)
        } else if let Some(text) = stdin_text.as_deref() {
            ContentSource::Literal(text)
        } else if let Some(lit) = content {
            ContentSource::Literal(lit)
        } else if let Some(s) = schema {
            ContentSource::Schema(s)
        } else {
            anyhow::bail!("one of --schema, --content or --from is required");
        };

        let bytes = create(file_path, source)?;
        println!("✓ Created {} ({bytes} bytes, parses)", file_path.display());
        println!("  logged as CreateFile — undo it with `undo --files` (plain undo never deletes files).");
        Ok(())
    }

    /// `heal` — repair a file GTW cannot parse.
    ///
    /// Until now GTW could SEE a broken file and refuse to touch it, which left
    /// the agent with no way back (five brace errors were hand-repaired this
    /// way on 2026-11-11). The healer existed in core but was not reachable.
    ///
    /// Rules: never "fix" a healthy file, never delete code, and never write a
    /// repair that does not itself parse.
    fn handle_heal(file_path: &Path, apply: bool, json: bool) -> Result<()> {
        use crate::core::healer::{repair_file, HealOutcome};

        let outcome = repair_file(file_path, apply)?;
        if json {
            println!("{}", serde_json::to_string_pretty(&outcome)?);
            if matches!(outcome, HealOutcome::NoRecipe { .. }) {
                std::process::exit(1);
            }
            return Ok(());
        }
        match outcome {
            HealOutcome::AlreadyParses => println!(
                "✓ {} parses cleanly — nothing to heal.",
                file_path.display()
            ),
            HealOutcome::NoRecipe { error } => {
                println!("✗ no repair: {error}");
                std::process::exit(1);
            }
            HealOutcome::ProposalOnly { description, line } => {
                println!("⚑ {description} (line {line})");
                println!("  GTW does not delete code for you. Nothing was written.");
            }
            HealOutcome::Preview {
                description,
                append,
                line,
            } => {
                println!("Proposed: {description} (line {line})");
                println!("--- would append ---");
                println!("{append}");
                println!("--------------------");
                println!("Nothing written. Re-run with --apply to write it.");
            }
            HealOutcome::Applied { description, bytes } => {
                println!("✓ healed: {description}");
                println!("  verified: the repaired file parses ({bytes} bytes).");
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_alf(
        message: Option<String>,
        actor: String,
        txn: Option<String>,
        kind: String,
        tag: Option<String>,
        id: Option<String>,
        list: bool,
        limit: usize,
    ) -> Result<()> {
        use crate::core::alf::{AlfManager, AlfType};
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        let mut alf = AlfManager::load(&project_root)?;
        alf.set_actor(&actor);

        if list {
            let entries = alf.list(limit);
            println!("\n📓 Agentic Logging Framework (ALF) - Recent Entries:");
            for e in entries {
                let kind_str = match e.entry_type {
                    AlfType::Auto => "🤖 AUTO",
                    AlfType::Intent => "🎯 INTENT",
                    AlfType::Assumption => "🤔 ASSUMPTION",
                    AlfType::Risk => "⚠️ RISK",
                    AlfType::Outcome => "✅ OUTCOME",
                    AlfType::Meta => "ℹ️ META",
                };
                let txn_str = e
                    .transaction_id
                    .as_ref()
                    .map(|t| format!(" [txn:{}]", &t[..8]))
                    .unwrap_or_default();
                let actor_str = format!(" @{}", e.actor);
                println!(
                    "- [{}] {}{}{}: {}",
                    e.timestamp.format("%H:%M:%S"),
                    kind_str,
                    actor_str,
                    txn_str,
                    e.message
                );
                if !e.tags.is_empty() {
                    println!("  tags: {}", e.tags.join(", "));
                }
                println!("  ID: {}", e.id);
            }
            return Ok(());
        }

        if let Some(tag_name) = tag {
            let target_id = id.ok_or_else(|| anyhow::anyhow!("--id is required when tagging"))?;
            alf.add_tag(&target_id, &tag_name)?;
            println!("✓ Tag '{}' added to entry {}", tag_name, target_id);
            return Ok(());
        }

        if let Some(msg) = message {
            let alf_type = match kind.to_lowercase().as_str() {
                "intent" => AlfType::Intent,
                "assumption" => AlfType::Assumption,
                "risk" => AlfType::Risk,
                "outcome" => AlfType::Outcome,
                "meta" => AlfType::Meta,
                _ => AlfType::Intent,
            };

            let entry_id = alf.log(alf_type, &msg, txn)?;
            println!("✓ Logged to ALF: {}", entry_id);
        }

        Ok(())
    }

    async fn handle_ai_setup(force: bool) -> Result<()> {
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        let mgr = crate::llm::ai_manager::AiManager::new(&project_root)?;

        println!("🚀 Setting up AI models in {}...", project_root.display());
        if let Err(e) = mgr
            .setup(
                crate::llm::ai_manager::AiModel::Bge,
                crate::llm::ai_manager::DeviceType::Cpu,
                force,
            )
            .await
        {
            println!("\n⚠️  {}", "Automatic setup failed.".bold().red());
            println!("Error: {}", e);
            println!("\n💡 [The Helpful Guard]: You can download the model manually using these commands:");
            println!("   mkdir -p .gnawtreewriter_ai/models/modernbert");
            println!("   curl -L https://huggingface.co/answerdotai/ModernBERT-base/resolve/main/config.json -o .gnawtreewriter_ai/models/modernbert/config.json");
            println!("   curl -L https://huggingface.co/answerdotai/ModernBERT-base/resolve/main/tokenizer.json -o .gnawtreewriter_ai/models/modernbert/tokenizer.json");
            println!("   curl -L https://huggingface.co/answerdotai/ModernBERT-base/resolve/main/model.safetensors -o .gnawtreewriter_ai/models/modernbert/model.safetensors");
            return Err(e);
        }
        println!("✨ AI models setup successfully.");
        Ok(())
    }

    fn handle_ai_status() -> Result<()> {
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        let mgr = crate::llm::ai_manager::AiManager::new(&project_root)?;
        let status = mgr.get_status()?;

        println!("\n🧠 GnawTreeWriter AI Status");
        println!("===========================");
        // Per-model truth (2026-11-11): a model is installed HERE or it is not,
        // and the root it came from is printed with it. The old output asked
        // `modern_bert_installed` and could therefore say "not found" while the
        // embedder that `sense` needs sat in the other cache root.
        //
        // ModernBert is deliberately NOT in this list (2026-11-11): it was the
        // first embedder, proved unusable for retrieval (recall@5 = 0,
        // anisotropic space) and was replaced by bge-base. Nothing loads it, so
        // listing it as "❌ not found (run 'ai setup')" was advice to download
        // 575 MB that no code path reads. If it IS on disk it still shows up
        // through `status.models` (the per-model truth above), just never as a
        // recommendation.
        #[cfg(feature = "mamba")]
        let wanted = [
            crate::llm::ai_manager::AiModel::Bge,
            crate::llm::ai_manager::AiModel::Lfm25,
        ];
        #[cfg(not(feature = "mamba"))]
        let wanted = [crate::llm::ai_manager::AiModel::Bge];
        for model in wanted {
            match status.models.iter().find(|r| r.model.id() == model.id()) {
                Some(r) => println!(
                    "{:<20} ✅ {} ({})",
                    model.id(),
                    r.dir.display(),
                    r.source.as_str()
                ),
                None => println!("{:<20} ❌ not found (run 'ai setup')", model.id()),
            }
        }
        println!("Cache Dir:  {}", status.cache_dir.display());
        // The build's actual capabilities, not a fixed string: a GPU build
        // without `mamba` used to look identical to a full one (2026-11-19).
        let caps = crate::llm::ai_manager::capability_report(
            cfg!(feature = "ai"),
            cfg!(feature = "mamba"),
        );
        println!(
            "Device:     {} (index) · {} (L4 generation)",
            caps.index_device, caps.l4_device
        );
        if let Some(note) = &caps.note {
            println!("⚠️  {note}");
        }
        println!();
        Ok(())
    }

    /// Measure this machine's inference speed and save the timing profile.
    #[cfg(feature = "mamba")]
    fn handle_ai_calibrate() -> Result<()> {
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        let mgr = crate::llm::ai_manager::AiManager::new(&project_root)?;

        println!("⏱️  Calibrating timing on this machine (a few short inference passes)...");
        println!("   This requires the LFM2.5 model. Run 'ai setup' first if missing.");
        let profile = mgr.calibrate_timing()?;

        println!("\n✅ Timing profile calibrated and saved:");
        println!("   prefill: {:.3} s/token", profile.prefill_s_per_token);
        println!("   decode:  {:.3} s/token", profile.decode_s_per_token);
        println!("   overhead: {:.1} s/call", profile.call_overhead_s);
        println!("   Time estimates in explain/summarize/investigate now use these values.");
        Ok(())
    }
    #[cfg(not(feature = "mamba"))]
    fn handle_ai_calibrate() -> Result<()> {
        Self::err_mamba_disabled()
    }

    /// Resolve the indexing device mode: `--gpu` flag > `indexing.device`
    /// in gnawtreewriter.yaml > conservative default (no setting = CPU).
    /// Pure YAML parser separated for testing.
    #[cfg(feature = "ai")]
    fn device_mode_from_config_text(text: &str) -> Option<String> {
        #[derive(serde::Deserialize)]
        struct Cfg {
            indexing: Option<IndexingCfg>,
        }
        #[derive(serde::Deserialize)]
        struct IndexingCfg {
            device: Option<String>,
        }
        serde_yaml::from_str::<Cfg>(text).ok()?.indexing?.device
    }

    /// Read the optional project config (gnawtreewriter.yaml) for indexing.device.
    #[cfg(feature = "ai")]
    fn resolve_index_device_from_config() -> Option<String> {
        let root = find_project_root(&std::env::current_dir().ok()?);
        let text = std::fs::read_to_string(root.join("gnawtreewriter.yaml")).ok()?;
        Self::device_mode_from_config_text(&text)
    }

    async fn handle_ai_index(path: Option<PathBuf>, gpu: bool) -> Result<()> {
        // gpu läses bara med modernbert-featuren (device-val nedan) —
        // cfg-noop i stället för allow-maskering.
        #[cfg(not(feature = "ai"))]
        let _ = gpu;
        #[cfg(feature = "ai")]
        {
            // Device mode for this run: --gpu (transient) > gnawtreewriter.yaml
            // (persistent) > default (unset = CPU, conservative). The mode is
            // handed to ai_manager::indexing_device via GTW_INDEX_DEVICE.
            let mode = if gpu {
                Some("auto".to_string())
            } else {
                Self::resolve_index_device_from_config()
            };
            match mode {
                Some(ref m) => std::env::set_var("GTW_INDEX_DEVICE", m),
                None => std::env::remove_var("GTW_INDEX_DEVICE"),
            }

            use crate::llm::ProjectIndexer;
            let current_dir = std::env::current_dir()?;
            let target_path = path.unwrap_or_else(|| find_project_root(&current_dir));
            // The store belongs to the tree being indexed, NOT to the shell's
            // cwd. `ai index /other/project` used to write into the cwd's store
            // (and stored absolute paths when the target sat outside it) —
            // foreign rows in your own index, the same wrong-root class of bug
            // that `sense` was guarded against (2026-11-11).
            let target_root = find_project_root(&target_path);
            let indexer = ProjectIndexer::new(&target_root)?;

            println!("🚀 Starting project-wide semantic indexing...");
            println!("📂 Target: {}", target_path.display());
            println!("📦 Store:  {}", target_root.display());
            let report = indexer.index_all_report(&target_path).await?;

            println!(
                "✨ Indexed {} file(s): {} embedded, {} unchanged (content hash), {} pruned (file gone).{}",
                report.visited,
                report.embedded,
                report.unchanged,
                report.pruned,
                if report.read_nothing > 0 {
                    format!(
                        " ({} file(s) read but had no embeddable units — config formats etc.)",
                        report.read_nothing
                    )
                } else {
                    String::new()
                }
            );
            println!("You can now use `gnawtreewriter sense \"<query>\"` without a file context to search the entire project.");
        }
        #[cfg(not(feature = "ai"))]
        {
            let _ = path;
            Self::err_modernbert_disabled()?;
        }
        Ok(())
    }

    async fn handle_ai_report(limit: usize, output: Option<PathBuf>) -> Result<()> {
        use crate::core::report::ReportEngine;
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);

        let engine = ReportEngine::new();
        let markdown = engine.generate_markdown_report(&project_root, limit)?;

        if let Some(path) = output {
            std::fs::write(&path, &markdown)?;
            println!("✓ Engineering report saved to: {}", path.display());
        } else {
            println!("{}", markdown);
        }

        Ok(())
    }

    fn handle_session_start(name: Option<String>) -> Result<()> {
        let current_dir = std::env::current_dir()?;

        let project_root = find_project_root(&current_dir);

        let mut transaction_log = TransactionLog::load(project_root)?;

        transaction_log.start_new_session(name)?;

        println!(
            "✓ New session started: {}",
            transaction_log.get_current_session_id()
        );

        Ok(())
    }

    fn handle_restore_project(timestamp: &str, preview: bool) -> Result<()> {
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        let transaction_log = TransactionLog::load(project_root.clone())?;

        // Parse timestamp (supports Local and UTC/RFC3339)
        let restore_to = parse_user_timestamp(timestamp)?;

        let plan = transaction_log.get_project_restoration_plan(restore_to)?;

        if !plan.has_changes() {
            println!(
                "No changes found since {}",
                restore_to.format("%Y-%m-%d %H:%M:%S UTC")
            );
            return Ok(());
        }

        if preview {
            println!("Project Restoration Plan:");
            println!("=========================");
            println!("{}", plan.get_summary());
            println!(
                "
Files to be restored:"
            );
            for file_plan in &plan.affected_files {
                println!(
                    "  {} ({} modifications since {})",
                    file_plan.file_path.display(),
                    file_plan.current_modifications_count,
                    restore_to.format("%Y-%m-%d %H:%M:%S")
                );
            }
            println!(
                "
Use --no-preview to perform the restoration"
            );
        } else {
            let engine = RestorationEngine::new(&project_root)?;
            let result = engine.execute_project_restoration(&plan)?;
            result.print_summary();
        }

        Ok(())
    }

    fn handle_restore_files(since: &str, file_patterns: &[String], preview: bool) -> Result<()> {
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        let transaction_log = TransactionLog::load(project_root.clone())?;

        // Parse timestamp (supports Local and UTC/RFC3339)
        let since_time = parse_user_timestamp(since)?;

        let affected_files = transaction_log.get_affected_files_since(since_time)?;

        // Filter files by patterns (simplified - would need proper glob matching)
        let filtered_files: Vec<_> = if file_patterns.is_empty() {
            affected_files
        } else {
            affected_files
                .into_iter()
                .filter(|file| {
                    file_patterns.iter().any(|pattern| {
                        file.to_string_lossy().contains(pattern)
                            || file
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .contains(pattern)
                    })
                })
                .collect()
        };

        if filtered_files.is_empty() {
            println!(
                "No matching files found that were modified since {}",
                since_time.format("%Y-%m-%d %H:%M:%S UTC")
            );
            return Ok(());
        }

        if preview {
            println!("Files Restoration Plan:");
            println!("=======================");
            println!(
                "Restore {} files to state before {}",
                filtered_files.len(),
                since_time.format("%Y-%m-%d %H:%M:%S UTC")
            );
            println!(
                "
Files to be restored:"
            );
            for file in &filtered_files {
                println!("  {}", file.display());
            }
            println!(
                "
Use --no-preview to perform the restoration"
            );
        } else {
            let engine = RestorationEngine::new(&project_root)?;
            let result = engine.restore_files_before_timestamp(&filtered_files, since_time)?;
            result.print_summary();
        }

        Ok(())
    }

    fn handle_restore_session(session_id: &str, preview: bool) -> Result<()> {
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        let transaction_log = TransactionLog::load(&project_root)?;

        // ALIAS LOOKUP: Check if the session_id is actually a human-readable alias
        let alias_file = project_root.join(".gnawtreewriter_aliases.json");
        let actual_id = if alias_file.exists() {
            let data = std::fs::read_to_string(alias_file)?;
            let aliases: std::collections::HashMap<String, String> =
                serde_json::from_str(&data).unwrap_or_default();
            aliases
                .get(session_id)
                .cloned()
                .unwrap_or_else(|| session_id.to_string())
        } else {
            session_id.to_string()
        };

        if actual_id != session_id {
            println!("🔍 Alias found: '{}' -> {}", session_id, actual_id);
        }

        if preview {
            println!("Would restore session {}...", actual_id);
            let files = transaction_log.get_session_files(&actual_id)?;
            if files.is_empty() {
                println!("No files affected in this session.");
            } else {
                println!("Files to be restored:");
                for f in files {
                    println!(" - {}", f.display());
                }
            }
            println!("\nUse --no-preview to perform restoration.");
            return Ok(());
        }

        let restoration_engine = RestorationEngine::new(&project_root)?;
        let result = restoration_engine.restore_session(&actual_id)?;

        result.print_summary();
        Ok(())
    }

    fn handle_debug_hash(content: &str) -> Result<()> {
        use crate::core::{calculate_content_hash, legacy_content_hash};

        println!("Content: {:?}", content);
        println!(
            "Hash (md5, unified — matches files.hash): {}",
            calculate_content_hash(content)
        );
        println!(
            "Hash (siphash, legacy journals): {}",
            legacy_content_hash(content)
        );

        // Also test with file content if it exists
        if std::path::Path::new(content).exists() {
            let file_content = std::fs::read_to_string(content)?;
            println!("File content: {:?}", file_content);
            println!("File hash (md5): {}", calculate_content_hash(&file_content));
            println!(
                "File hash (siphash): {}",
                legacy_content_hash(&file_content)
            );
        }

        Ok(())
    }

    fn handle_commands(json: bool) -> Result<()> {
        // Manifest synced with the Commands enum. Every entry carries an
        // explicit effect model in addition to the legacy `write` flag:
        //
        // - `effect` is the default invocation's effect.
        // - `effects` is every effect the command can produce.
        // - `modes` names the flag/subcommand that changes the effect.
        // - `group` is the stable commands-rendering group.
        //
        // `write` is derived below from `effects`; the hand-written values in
        // the array are kept only as a transition aid and are overwritten.
        let mut commands = serde_json::json!([
            {"name": "analyze", "tool": "gtw_analyze", "write": false, "desc": "Parse file and show AST tree structure"},
            {"name": "list", "tool": "gtw_list", "write": false, "desc": "List all tree nodes, optionally filtered by type"},
            {"name": "show", "tool": "gtw_show", "write": false, "desc": "Show content of a specific node"},
            {"name": "skeleton", "tool": "gtw_skeleton", "write": false, "desc": "High-level skeletal view of file structure"},
            {"name": "search", "tool": "gtw_search", "write": false, "desc": "Search nodes by text or name pattern"},
            {"name": "head", "tool": "gtw_head", "write": false, "desc": "Show the HEAD projection of the journal (applied content per file)"},
            {"name": "tag", "tool": "gtw_tag", "write": false, "desc": "Manage named references to AST nodes"},
            {"name": "history", "tool": "gtw_history", "write": false, "desc": "Show transaction history"},
            {"name": "status", "tool": "gtw_status", "write": false, "desc": "Health check of the system"},
            {"name": "doctor", "tool": "gtw_doctor", "write": false, "desc": "Test all parsers and validate backups"},
            {"name": "lint", "tool": "gtw_lint", "write": false, "desc": "Find issues in files"},
            {"name": "edit", "tool": "gtw_edit", "write": true, "desc": "Replace content of a specific node"},
            {"name": "insert", "tool": "gtw_insert", "write": true, "desc": "Insert new content into a parent node"},
            {"name": "delete", "tool": "gtw_delete", "write": true, "desc": "Delete a node"},
            {"name": "rename", "tool": "gtw_rename", "write": true, "desc": "AST-aware symbol renaming"},
            {"name": "clone", "tool": "gtw_clone", "write": true, "desc": "Clone code structures"},
            {"name": "quick-replace", "tool": "gtw_quick_replace", "write": true, "desc": "Simple text-based search and replace"},
            {"name": "quick-insert", "tool": "gtw_quick_insert", "write": true, "desc": "Bulk insert after regex-matched lines"},
            {"name": "batch", "tool": "gtw_batch", "write": true, "desc": "Execute a batch of operations atomically"},
            {"name": "diff-to-batch", "tool": "gtw_diff_to_batch", "write": true, "desc": "Convert unified diff to batch operations"},
            {"name": "undo", "tool": "gtw_undo", "write": true, "desc": "Undo recent edit operations"},
            {"name": "redo", "tool": "gtw_redo", "write": true, "desc": "Redo previously undone operations"},
            {"name": "restore", "tool": "gtw_restore", "write": true, "desc": "Restore file to a specific transaction"},
            {"name": "restore-project", "tool": "gtw_restore_project", "write": true, "desc": "Restore entire project to a point"},
            {"name": "restore-session", "tool": "gtw_restore_session", "write": true, "desc": "Undo all changes from a session"},
            {"name": "restore-files", "tool": "gtw_restore_files", "write": true, "desc": "Restore files changed since a timestamp"},
            {"name": "session-start", "tool": "gtw_session_start", "write": false, "desc": "Start a new editing session"},
            {"name": "mcp", "tool": "gtw_mcp", "write": false, "desc": "Manage MCP server"},
            {"name": "semantic-report", "tool": "gtw_semantic_report", "write": false, "desc": "Generate semantic code quality report"},
            {"name": "code-index", "tool": "gtw_code_index", "write": true, "desc": "Project structure index: --db refresh, query, --check gate, --coverage quality report"},
            {"name": "brief", "tool": "gtw_brief", "write": false, "desc": "One-call repo overview from the local code-index store; live app/API/runtime tracing belongs to Gnawdriver"},
            {"name": "validate", "tool": "gtw_validate", "write": false, "desc": "Strict syntax check of a file (nonzero exit on error)"},
            {"name": "sense", "tool": "gtw_sense", "write": false, "desc": "Semantic code search via local AI"},
            {"name": "sense-insert", "tool": "gtw_sense_insert", "write": true, "desc": "Semantic insertion at an AI-chosen anchor"},
            {"name": "semantic-edit", "tool": "gtw_semantic_edit", "write": true, "desc": "Describe WHAT to change; local AI finds the node"},
            {"name": "explain", "tool": "gtw_explain", "write": false, "desc": "Plain-language explanation of a code node (local AI)"},
            {"name": "summarize", "tool": "gtw_summarize", "write": false, "desc": "Hierarchical directory summary (local AI)"},
            {"name": "investigate", "tool": "gtw_investigate", "write": false, "desc": "Answer a question across the codebase (local AI)"},
            {"name": "explore", "tool": "gtw_explore", "write": false, "desc": "Zoomable map-like codebase navigation"},
            {"name": "pack", "tool": "gtw_pack", "write": false, "desc": "Package project into an AI-optimized context blob"},
            {"name": "curate", "tool": "gtw_curate", "write": false, "desc": "Pick task-relevant files for context"},
            {"name": "compress", "tool": "gtw_compress", "write": false, "desc": "Shrink function bodies to placeholders (~70% token cut)"},
            {"name": "stats", "tool": "gtw_stats", "write": false, "desc": "Project token and file statistics"},
            {"name": "blueprint", "tool": "gtw_blueprint", "write": false, "desc": "Generate a project blueprint"},
            {"name": "scaffold", "tool": "gtw_scaffold", "write": true, "desc": "Scaffold a new file from a schema"},
            {"name": "ai", "tool": "gtw_ai", "write": false, "desc": "AI tools: index, calibrate, recall-eval, report"},
            {"name": "rules", "tool": "gtw_rules", "write": false, "desc": "List lint rules (add writes config: gtw rules add)"},
            {"name": "alf", "tool": "gtw_alf", "write": false, "desc": "Agentic Logging Framework"},
            {"name": "version", "tool": "gtw_version", "write": false, "desc": "Show version information"},
            {"name": "gnaw-find", "tool": "gtw_find", "write": false, "desc": "AST node search across project files"},
            {"name": "gnaw-inspect", "tool": "gtw_inspect", "write": false, "desc": "Advanced code inspection"},
            {"name": "gnaw-blast", "tool": "gtw_blast", "write": false, "desc": "Change impact analysis"},
            {"name": "gnaw-refactor", "tool": "gtw_refactor", "write": true, "desc": "Automated refactoring"},
            {"name": "gnaw-diff", "tool": "gtw_diff", "write": false, "desc": "AST-aware diff between files"},
            {"name": "gnaw-graph", "tool": "gtw_graph", "write": false, "desc": "Visualize code relations"},
            {"name": "claim-scan", "tool": "gtw_claim_scan", "write": false, "desc": "Scan doc comments for claims the code-index store cannot verify (lie-candidates)"},
            {"name": "island-scan", "tool": "gtw_island_scan", "write": false, "desc": "Find pub surfaces nothing outside their own file refers to (island-candidates)"},
            {"name": "move", "tool": "gtw_move", "write": true, "desc": "Move a node to a new location (atomic delete and reinsert)"},
            {"name": "add-property", "tool": "gtw_add_property", "write": true, "desc": "Add a property to a QML component"},
            {"name": "add-component", "tool": "gtw_add_component", "write": true, "desc": "Add a child component to a QML component"},
            {"name": "describe", "tool": "gtw_describe", "write": true, "desc": "Describe a file and persist the description as a claim in the code index"},
            {"name": "claims", "tool": "gtw_claims", "write": false, "desc": "List persisted claims from the code index (read-only)"},
            {"name": "describe-queue", "tool": "gtw_describe_queue", "write": false, "desc": "Rank files by how much they are worth describing first (read-only)"},
            {"name": "heal", "tool": "gtw_heal", "write": true, "desc": "Repair a file with unbalanced syntax (preview by default; --apply writes)"},
            {"name": "daemons", "tool": "gtw_daemons", "write": false, "desc": "Observe this machine's GTW MCP daemons with the shared identity contract"},
            {"name": "capabilities", "tool": "gtw_capabilities", "write": false, "desc": "Show which features need a model and which work without one"},
            {"name": "edit-node-patch", "tool": "gtw_edit_node_patch", "write": true, "desc": "Patch a literal substring inside one AST node (node-scoped find/replace)"},
            {"name": "rename-symbol", "tool": "gtw_rename_symbol", "write": true, "desc": "Rename a symbol via the AST refactor core (preview and impact)"},
            {"name": "debug-hash", "tool": "gtw_debug_hash", "write": false, "desc": "Debug content hash calculation"},
            {"name": "commands", "tool": "gtw_commands", "write": false, "desc": "List all available commands with metadata"},
            {"name": "examples", "tool": "gtw_examples", "write": false, "desc": "Show examples and common workflows"},
            {"name": "wizard", "tool": "gtw_wizard", "write": false, "desc": "Interactive help wizard"},
            {"name": "help", "tool": "gtw_help", "write": false, "desc": "Print CLI help"},
        ]);

        // Attach the effect profile to every command and derive the legacy
        // write flag from the declared effects.
        for command in commands.as_array_mut().expect("commands manifest array") {
            let name = command
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            let declared_write = command
                .get("write")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);

            let pure = |effect: &'static str| -> (
                serde_json::Value,
                serde_json::Value,
                serde_json::Value,
                serde_json::Value,
                Option<String>,
            ) {
                (
                    serde_json::json!(effect),
                    serde_json::json!([effect]),
                    serde_json::json!(effect),
                    serde_json::json!([]),
                    Some(effect.to_string()),
                )
            };
            let mixed = |effect: &'static str,
                         effects: &[&'static str],
                         modes: serde_json::Value|
             -> (
                serde_json::Value,
                serde_json::Value,
                serde_json::Value,
                serde_json::Value,
                Option<String>,
            ) {
                (
                    serde_json::json!(effect),
                    serde_json::json!(effects),
                    serde_json::json!("mixed"),
                    modes,
                    None,
                )
            };

            let (effect, effects, group, modes, default_effect) = match name.as_str() {
                "lint" => mixed(
                    "info",
                    &["info", "code-write"],
                    serde_json::json!([
                        {"when": "default", "effect": "info", "default": true},
                        {"when": "--fix", "effect": "code-write"},
                        {"when": "--fix --preview", "effect": "info"}
                    ]),
                ),
                "tag" => mixed(
                    "state-write",
                    &["info", "state-write"],
                    serde_json::json!([
                        {"when": "list", "effect": "info"},
                        {"when": "add", "effect": "state-write"},
                        {"when": "remove", "effect": "state-write"},
                        {"when": "rename", "effect": "state-write"},
                        {"when": "help", "effect": "meta"}
                    ]),
                ),
                "rules" => mixed(
                    "state-write",
                    &["info", "state-write"],
                    serde_json::json!([
                        {"when": "list", "effect": "info"},
                        {"when": "add", "effect": "state-write"},
                        {"when": "help", "effect": "meta"}
                    ]),
                ),
                "ai" => mixed(
                    "knowledge-write",
                    &["info", "generator", "knowledge-write", "admin"],
                    serde_json::json!([
                        {"when": "setup", "effect": "admin"},
                        {"when": "status", "effect": "info"},
                        {"when": "calibrate", "effect": "knowledge-write"},
                        {"when": "index", "effect": "knowledge-write"},
                        {"when": "report", "effect": "generator"},
                        {"when": "recall-eval", "effect": "info"},
                        {"when": "help", "effect": "meta"}
                    ]),
                ),
                "mcp" => mixed(
                    "admin",
                    &["info", "admin", "meta"],
                    serde_json::json!([
                        {"when": "serve", "effect": "admin"},
                        {"when": "stdio", "effect": "admin"},
                        {"when": "status", "effect": "info"},
                        {"when": "help", "effect": "meta"}
                    ]),
                ),
                "code-index" => mixed(
                    "generator",
                    &["generator", "info", "knowledge-write", "admin"],
                    serde_json::json!([
                        {"when": "default", "effect": "generator", "default": true},
                        {"when": "--stdout", "effect": "generator"},
                        {"when": "--db", "effect": "knowledge-write"},
                        {"when": "--check", "effect": "info"},
                        {"when": "--coverage", "effect": "info"},
                        {"when": "--cycles", "effect": "info"},
                        {"when": "--impact", "effect": "info"},
                        {"when": "--why", "effect": "info"},
                        {"when": "--file-graph", "effect": "info"},
                        {"when": "--touches", "effect": "info"},
                        {"when": "--changed", "effect": "info"},
                        {"when": "--history", "effect": "info"},
                        {"when": "--onion", "effect": "info"},
                        {"when": "--install-hook", "effect": "admin"},
                        {"when": "--uninstall-hook", "effect": "admin"}
                    ]),
                ),
                "heal" => mixed(
                    "info",
                    &["info", "code-write"],
                    serde_json::json!([
                        {"when": "default", "effect": "info", "default": true},
                        {"when": "--apply", "effect": "code-write"}
                    ]),
                ),
                "alf" => mixed(
                    "state-write",
                    &["info", "state-write"],
                    serde_json::json!([
                        {"when": "--list", "effect": "info"},
                        {"when": "default message", "effect": "state-write", "default": true}
                    ]),
                ),
                "describe" => pure("knowledge-write"),
                "session-start" => pure("state-write"),
                "pack" | "compress" | "curate" | "blueprint" | "semantic-report" | "graph" => {
                    pure("generator")
                }
                "debug-hash" | "commands" | "examples" | "wizard" | "help" | "version" => {
                    pure("meta")
                }
                _ if declared_write => pure("code-write"),
                _ => pure("info"),
            };

            let write = effects
                .as_array()
                .map(|effects| {
                    effects.iter().any(|effect| {
                        matches!(
                            effect.as_str(),
                            Some("knowledge-write")
                                | Some("code-write")
                                | Some("state-write")
                                | Some("admin")
                        )
                    })
                })
                .unwrap_or(false);

            command["effect"] = effect;
            command["effects"] = effects;
            command["modes"] = modes;
            command["group"] = group;
            command["default_effect"] = default_effect
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null);
            command["write"] = serde_json::Value::Bool(write);
        }

        if json {
            println!("{}", serde_json::to_string_pretty(&commands)?);
        } else {
            println!("GnawTreeWriter — Available Commands");
            println!("===================================\n");

            let groups = [
                ("info", "🔍 Info / read-only"),
                ("generator", "🧾 Generators"),
                ("knowledge-write", "🧠 Knowledge writes"),
                ("code-write", "✏️ Code writes"),
                ("state-write", "🗄 State writes"),
                ("admin", "⚙️ Admin"),
                ("meta", "🧭 Meta"),
            ];
            let commands_array = commands.as_array().expect("commands manifest array");
            for (group, heading) in groups {
                let group_cmds: Vec<_> = commands_array
                    .iter()
                    .filter(|c| c["group"].as_str() == Some(group))
                    .collect();
                if group_cmds.is_empty() {
                    continue;
                }
                println!("{heading}:");
                for c in &group_cmds {
                    println!(
                        "  {:20} {} — {}",
                        c["tool"].as_str().unwrap(),
                        c["name"].as_str().unwrap(),
                        c["desc"].as_str().unwrap()
                    );
                }
                println!();
            }

            let mixed_cmds: Vec<_> = commands_array
                .iter()
                .filter(|c| c["group"].as_str() == Some("mixed"))
                .collect();
            if !mixed_cmds.is_empty() {
                // A Mixed heading may only promise a safe default when every
                // mixed command actually has a safe default effect. Commands
                // with a required subcommand have no default and force the
                // neutral "check default/modes" wording.
                let safe_defaults = ["info", "generator", "meta"];
                let all_defaults_safe = mixed_cmds.iter().all(|c| {
                    c["default_effect"]
                        .as_str()
                        .is_some_and(|effect| safe_defaults.contains(&effect))
                });
                let heading = if all_defaults_safe {
                    "🔀 Mixed — safe default, explicit effect"
                } else {
                    "🔀 Mixed — multiple effects; check default/modes"
                };
                println!("{heading}:");
                for c in &mixed_cmds {
                    let default_effect = c["default_effect"].as_str().unwrap_or("<required>");
                    let effects = c["effects"]
                        .as_array()
                        .map(|effects| {
                            effects
                                .iter()
                                .filter_map(serde_json::Value::as_str)
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    let modes = c["modes"]
                        .as_array()
                        .map(|modes| {
                            modes
                                .iter()
                                .map(|mode| {
                                    format!(
                                        "{}={}",
                                        mode.get("when")
                                            .and_then(serde_json::Value::as_str)
                                            .unwrap_or("default"),
                                        mode.get("effect")
                                            .and_then(serde_json::Value::as_str)
                                            .unwrap_or("unknown")
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    println!(
                        "  {:20} {} — {} | default={default_effect}; effects={effects}; modes={modes}",
                        c["tool"].as_str().unwrap(),
                        c["name"].as_str().unwrap(),
                        c["desc"].as_str().unwrap(),
                    );
                }
                println!();
            }

            let count = |group: &str| {
                commands_array
                    .iter()
                    .filter(|c| c["group"].as_str() == Some(group))
                    .count()
            };
            println!(
                "Total: {} commands (info={}, generator={}, knowledge-write={}, code-write={}, state-write={}, admin={}, meta={}, mixed={})",
                commands_array.len(),
                count("info"),
                count("generator"),
                count("knowledge-write"),
                count("code-write"),
                count("state-write"),
                count("admin"),
                count("meta"),
                count("mixed"),
            );
        }
        Ok(())
    }

    fn handle_examples(topic: Option<&str>) -> Result<()> {
        match topic {
            Some("editing") => {
                println!("🔧 EDITING EXAMPLES");
                println!("==================");
                println!();
                println!("1. Basic workflow:");
                println!("   gnawtreewriter analyze app.py              # See structure");
                println!("   gnawtreewriter list app.py                 # Find node paths");
                println!("   gnawtreewriter edit app.py \"0.1\" 'new code' # Edit specific node");
                println!();
                println!("2. Surgical Inline Editing (v0.9.1+):");
                println!(
                    "   gnawtreewriter edit main.rs \"1.2.3\" 'new_var' # Change just one variable"
                );
                println!("   # The editor now preserves surrounding code on the same line!");
                println!();
                println!("3. Safe editing with preview:");
                println!("   gnawtreewriter edit main.rs \"0.2\" 'fn main() {{}}' --preview");
                println!("   # Review the diff, then run without --preview");
                println!();
                println!("4. Insert new functions:");
                println!("   gnawtreewriter insert app.py \"0\" 1 'def helper(): return 42'");
                println!(
                    "   gnawtreewriter insert main.rs \"0\" 0 'use std::collections::HashMap;'"
                );
            }
            Some("precision") => {
                println!("🎯 SURGICAL PRECISION (v0.9.1)");
                println!("==============================");
                println!();
                println!("GnawTreeWriter v0.9.1 introduces inline editing support.");
                println!("Earlier versions would replace entire lines, but now you can");
                println!("target specific nodes within a line (like a single parameter).");
                println!();
                println!("1. Edit a single parameter:");
                println!("   gnawtreewriter edit src/lib.rs \"1.2.3.5\" 'new_param_name'");
                println!();
                println!("2. Pedagogical Validation:");
                println!("   If you make a syntax error, the editor now provides");
                println!("   language-specific tips to help you fix it.");
            }
            Some("search") => {
                println!("🔍 SEARCH EXAMPLES");
                println!("==================");
                println!();
                println!("1. Find nodes by name:");
                println!("   gnawtreewriter search main.rs \"main\"");
                println!("   # Finds all nodes containing 'main'");
                println!();
                println!("2. Find nodes by pattern:");
                println!("   gnawtreewriter search app.py \"print\"");
                println!("   # Finds all print statements");
                println!();
                println!("3. Find specific patterns:");
                println!("   gnawtreewriter search src/lib.rs \"TreeNode\"");
                println!("   # Finds all references to TreeNode");
            }
            Some("skeleton") => {
                println!("🦴 SKELETON VIEW EXAMPLES");
                println!("==========================");
                println!();
                println!("1. High-level overview (default):");
                println!("   gnawtreewriter skeleton main.rs");
                println!("   # Shows top-level definitions");
                println!();
                println!("2. Custom depth:");
                println!("   gnawtreewriter skeleton src/lib.rs --depth 3");
                println!("   # Shows nested functions and methods");
                println!();
                println!("3. Compare structures:");
                println!("   gnawtreewriter skeleton file1.rs");
                println!("   gnawtreewriter skeleton file2.rs");
                println!("   # Easy visual comparison");
            }
            Some("qml") => {
                println!("⚛️  QML EXAMPLES");
                println!("===============");
                println!();
                println!("1. Add properties to components:");
                println!("   gnawtreewriter add-property app.qml \"0.1\" width int 300");
                println!("   gnawtreewriter add-property app.qml \"0.1\" color string '\"red\"'");
                println!();
                println!("2. Add child components:");
                println!("   gnawtreewriter add-component app.qml \"0\" Rectangle");
                println!("   gnawtreewriter add-component app.qml \"0.1\" Button --content 'text: \"Click\"'");
                println!();
                println!("3. Complex QML editing:");
                println!("   gnawtreewriter list app.qml --filter-type ui_property");
                println!("   gnawtreewriter edit app.qml \"0.2.1\" 'anchors.fill: parent'");
            }
            Some("restoration") => {
                println!("⏰ TIME RESTORATION EXAMPLES");
                println!("===========================");
                println!();
                println!("1. Project-wide time travel:");
                println!("   gnawtreewriter restore-project \"2025-12-27T15:30:00Z\" --preview");
                println!("   gnawtreewriter restore-project \"2025-12-27T15:30:00Z\"");
                println!();
                println!("2. Selective file restoration:");
                println!("   gnawtreewriter restore-files --since \"2025-12-27T16:00:00Z\" --files \"*.py\"");
                println!("   gnawtreewriter restore-files -s \"2025-12-27T16:00:00Z\" -f \"src/\"");
                println!();
                println!("3. Undo AI agent sessions:");
                println!("   gnawtreewriter history                      # Find session ID");
                println!("   gnawtreewriter restore-session \"session_123\" --preview");
                println!("   gnawtreewriter restore-session \"session_123\"");
            }
            Some("batch") => {
                println!("📦 BATCH OPERATIONS EXAMPLES");
                println!("==========================");
                println!();
                println!("1. Basic workflow:");
                println!("   gnawtreewriter batch update.json --preview");
                println!("   gnawtreewriter batch update.json");
                println!();
                println!("2. Batch JSON structure:");
                println!("   Format: See BATCH_USAGE.md for complete JSON format");
                println!("   Key components: description, operations array");
                println!();
                println!("3. Operation types:");
                println!("   - edit: Replace node content");
                println!("   - insert: Add new content (position: 0=top, 1=bottom, 2=after props)");
                println!("   - delete: Remove a node");
                println!();
                println!("4. Use with tags:");
                println!("   gnawtreewriter tag add app.qml \"1.1\" mainRect");
                println!("   # Use path '1.1' in batch operations");
                println!();
                println!("**Key Features:**");
                println!("  ✅ Atomic validation - All ops validated in-memory");
                println!("  ✅ Unified preview - See all changes before applying");
                println!("  ✅ Automatic rollback - Rollback on failure");
                println!("  ✅ Transaction logging - Each file logged separately");
                println!();
                println!("See BATCH_USAGE.md for complete documentation and examples.");
            }
            Some("quick") => {
                println!("⚡ QUICK-REPLACE EXAMPLES");
                println!("===========================");
                println!();
                println!("1. Text-based search and replace:");
                println!("   gnawtreewriter quick-replace app.py 'old_function' 'new_function' --preview");
                println!("   gnawtreewriter quick-replace app.py 'old_function' 'new_function'");
                println!();
                println!("2. Replace text patterns:");
                println!("   gnawtreewriter quick-replace main.rs \"println!(\\\"Hello\\\")\" \"println!(\\\"Hi\\\")\"");
                println!();
                println!("3. Safety features:");
                println!("   --preview: Show diff without applying changes");
                println!("   Automatic backup before apply");
                println!("   Parser validation for supported file types");
                println!("   Transaction logging for undo/redo");
                println!();
                println!("**Use Cases:**");
                println!("  ✅ Quick text replacements");
                println!("  ✅ Simple search-and-replace");
                println!("  ✅ Fast prototyping with preview");
                println!();
                println!("For AST-based editing, use 'edit' or 'insert' commands.");
            }
            Some("diff") => {
                println!("📝 DIFF-TO-BATCH EXAMPLES");
                println!("===========================");
                println!();
                println!("1. Convert unified diff to batch:");
                println!("   git diff > changes.patch");
                println!("   gnawtreewriter diff-to-batch changes.patch");
                println!();
                println!("2. Preview before conversion:");
                println!("   gnawtreewriter diff-to-batch changes.patch --preview");
                println!("   # Shows diff statistics and batch preview");
                println!();
                println!("3. Specify output file:");
                println!("   gnawtreewriter diff-to-batch changes.patch --output ops.json");
                println!();
                println!("4. Apply the batch:");
                println!("   gnawtreewriter batch ops.json --preview");
                println!("   gnawtreewriter batch ops.json");
                println!();
                println!("**Workflow:**");
                println!("  1. Generate diff (git diff, AI agent output, etc.)");
                println!("  2. Convert to batch with preview");
                println!("  3. Review batch preview");
                println!("  4. Apply with validation and rollback");
                println!();
                println!("**Features:**");
                println!("  ✅ Multi-file diff support");
                println!("  ✅ In-memory validation");
                println!("  ✅ Atomic rollback on failure");
                println!("  ✅ Transaction logging");
            }
            Some("ai") => {
                println!("🤖 AI-FRIENDLY CONTEXT TOOLS");
                println!("============================");
                println!();
                println!("1. Token-Aware Analysis:");
                println!("   gnawtreewriter analyze src/main.rs --format summary");
                println!("   # Shows token count per file with context window warnings.");
                println!();
                println!("2. Code Compression (~70% token reduction):");
                println!("   gnawtreewriter compress src/main.rs --stats");
                println!("   # Replaces function bodies with ⋮---- placeholders.");
                println!();
                println!("3. Project Packing for AI Context:");
                println!("   gnawtreewriter pack . --compress --format markdown");
                println!(
                    "   gnawtreewriter pack src/ --include rs,py --instructions \"Focus on auth\""
                );
                println!(
                    "   # Packages entire project with token counts and optional compression."
                );
                println!();
                println!("4. Intelligent Context Curation:");
                println!("   gnawtreewriter curate \"authentication login\" --max-tokens 5000");
                println!("   gnawtreewriter curate \"database\" --strategy recent");
                println!("   # Selects only relevant files instead of dumping everything.");
                println!();
                println!("5. Secret Detection (auto in pack):");
                println!("   gnawtreewriter pack . --format json  # Secrets auto-redacted");
                println!("   # Detects AWS keys, GitHub tokens, JWT, private keys, etc.");
                println!();
                println!("6. Semantic Search (GnawSense):");
                println!("   gnawtreewriter sense \"how is backup handled?\"");
                println!("   gnawtreewriter sense \"database connection\" src/db.rs");
                println!();
                println!("7. Agentic Journaling (ALF):");
                println!("   gnawtreewriter alf \"Refactoring for scalability\" --kind intent");
                println!();
                println!("**MCP Tools Available:**");
                println!("  • compress, pack, curate, analyze, sense, sense-insert");
            }
            Some("scaffolding") => {
                println!("🏗️  STRUCTURAL SCAFFOLDING EXAMPLES");
                println!("================================");
                println!();
                println!("1. Create a new Rust module:");
                println!("   gnawtreewriter scaffold src/auth.rs --schema \"rust:mod(name:security, fn:validate)\"");
                println!();
                println!("2. Create a Python class:");
                println!("   gnawtreewriter scaffold model.py --schema \"python:class(name:User, fn:save)\"");
                println!();
                println!("3. Combined workflow:");
                println!("   # Step 1: Scaffold the file structure");
                println!("   # Step 2: Use sense-insert to fill in the logic");
                println!();
                println!("**Why Scaffolding?**");
                println!("  ✅ Valid Syntax - Files are correct from the first byte");
                println!("  ✅ AST Landmarks - Creates anchors for GnawSense to find");
                println!("  ✅ Consistency - Enforces structural patterns");
            }
            Some("workflow") => {
                println!("🔄 COMMON WORKFLOWS");
                println!("==================");
                println!();
                println!("AI Agent Development Workflow:");
                println!("  1. gnawtreewriter session-start             # Start tracking");
                println!("  2. gnawtreewriter analyze src/*.py          # Understand structure");
                println!("  3. gnawtreewriter edit file.py \"0.1\" 'code'  # Make changes");
                println!("  4. gnawtreewriter history                    # Review what happened");
                println!("  5. gnawtreewriter restore-session \"id\"      # Undo if needed");
                println!();
                println!("Safe Refactoring Workflow:");
                println!("  1. gnawtreewriter status                     # Check current state");
                println!(
                    "  2. gnawtreewriter edit file.py \"0.1\" 'new' --preview  # Preview changes"
                );
                println!("  3. gnawtreewriter edit file.py \"0.1\" 'new'  # Apply if good");
                println!("  4. gnawtreewriter undo                       # Quick undo if needed");
            }
            Some("handbook") => {
                println!("📖 THE GNAWTREE ARCHITECT HANDBOOK");
                println!("================================");
                println!();
                println!("1. SETUP: Prepare your local AI");
                println!("   gnawtreewriter ai setup --model modernbert");
                println!("   gnawtreewriter ai index                     # Map the project");
                println!();
                println!("2. UNDERSTAND: Find your target");
                println!("   gnawtreewriter sense \"how does X work?\"     # Semantic search");
                println!("   gnawtreewriter skeleton <file>              # Structural overview");
                println!("   gnawtreewriter list <file>                  # Get exact node paths");
                println!();
                println!("3. MODIFY: Edit with surgical precision");
                println!("   gnawtreewriter edit <file> <path> 'code'    # Standard edit");
                println!("   gnawtreewriter edit <file> <path> @file.txt # Safe injection");
                println!("   gnawtreewriter sense-insert <file> \"anchor\" 'code'");
                println!();
                println!("4. SAFETY: The Guardian is watching");
                println!("   Always use --preview first to verify changes.");
                println!("   Use 'gnawtreewriter undo' if anything goes wrong.");
                println!("   Massive deletions will be BLOCKED by The Guardian.");
                println!("   v0.9.1+ includes inline precision and helpful syntax tips.");
                println!();
                println!("5. REPORT: Document your progress");
                println!("   gnawtreewriter alf \"My intent\" --kind intent");
                println!("   gnawtreewriter ai report --limit 5          # Generate evidence");
                println!();
                println!("Tip: Combine commands for speed, e.g., index then sense!");
            }
            _ => {
                println!("📚 GNAWTREEWRITER EXAMPLES");
                println!("=========================");
                println!();
                println!("Available example topics:");
                println!(
                    "  gnawtreewriter examples --topic editing      # Basic editing workflows"
                );
                println!(
                    "  gnawtreewriter examples --topic precision    # Surgical inline editing (v0.9.1)"
                );
                println!("  gnawtreewriter examples --topic qml          # QML component editing");
                println!("  gnawtreewriter examples --topic restoration  # Time travel features");
                println!(
                    "  gnawtreewriter examples --topic batch        # Multi-file batch operations"
                );
                println!("  gnawtreewriter examples --topic quick        # Quick text search-and-replace");
                println!(
                    "  gnawtreewriter examples --topic diff         # Convert diffs to batch ops"
                );
                println!(
                    "  gnawtreewriter examples --topic ai           # AI and analysis features"
                );
                println!("  gnawtreewriter examples --topic workflow     # Complete workflows");
                println!("  gnawtreewriter examples --topic handbook     # Consolidated handbook");
                println!();
                println!("Quick Start:");
                println!("  1. gnawtreewriter analyze <file>             # See file structure");
                println!("  2. gnawtreewriter edit <file> <path> 'code'  # Edit specific node");
                println!("  3. gnawtreewriter history                     # See what changed");
                println!();
                println!("For interactive guidance, try: gnawtreewriter wizard");
            }
        }
        Ok(())
    }

    fn handle_wizard(task: Option<&str>) -> Result<()> {
        match task {
            Some("first-time") => {
                println!("🧙 FIRST-TIME USER WIZARD");
                println!("=========================");
                println!();
                println!("Welcome to GnawTreeWriter! Let's get you started:");
                println!();
                println!("Step 1: Analyze a file to see its structure");
                println!("  Example: gnawtreewriter analyze app.py");
                println!("  This shows you the tree structure with node paths like '0.1', '0.2.1'");
                println!();
                println!("Step 2: Edit a specific node with Surgical Precision (v0.9.1+)");
                println!(
                    "  Example: gnawtreewriter edit app.py \\\"0.1\\\" 'def hello(): print(\\\"world\\\")'"
                );
                println!("  Paths can target large blocks OR small inline nodes like a single parameter.");
                println!("  GnawTreeWriter preserves the rest of the line automatically!");
                println!();
                println!("Step 3: Check what happened");
                println!("  Example: gnawtreewriter history");
                println!("  See all your changes with timestamps");
                println!();
                println!("💡 Pro tips:");
                println!("  • Always use --preview first to see changes safely");
                println!("  • Use 'gnawtreewriter list <file>' to see all available node paths");
                println!(
                    "  • Start a session with 'gnawtreewriter session-start' to group changes"
                );
            }
            Some("editing") => {
                println!("🔧 EDITING WIZARD");
                println!("================");
                println!();
                println!("What do you want to edit?");
                println!();
                println!("A) Edit existing code (Surgical Precision):");
                println!("   1. gnawtreewriter analyze <file>        # Find the node path");
                println!("   2. gnawtreewriter edit <file> <path> 'new code' --preview");
                println!("   # Note: You can target tiny nodes within a line (inline nodes).");
                println!();
                println!("B) Add new code:");
                println!("   1. gnawtreewriter list <file>           # Find parent node");
                println!("   2. gnawtreewriter insert <file> <parent> 1 'new code'");
                println!("   Position: 0=top, 1=bottom, 2=after properties");
                println!();
                println!("C) Delete code:");
                println!("   1. gnawtreewriter list <file>           # Find node to delete");
                println!("   2. gnawtreewriter delete <file> <path> --preview");
                println!();
                println!("Need help finding the right path? Try: gnawtreewriter list <file>");
            }
            Some("restoration") => {
                println!("⏰ TIME RESTORATION WIZARD");
                println!("==========================");
                println!();
                println!("What do you want to restore?");
                println!();
                println!("A) Undo recent changes:");
                println!("   gnawtreewriter undo                      # Last change");
                println!("   gnawtreewriter undo --steps 3            # Last 3 changes");
                println!();
                println!("B) Go back to specific time:");
                println!("   gnawtreewriter restore-project \"2025-12-27T15:30:00Z\" --preview");
                println!("   (Use ISO timestamp format)");
                println!();
                println!("C) Undo an AI agent session:");
                println!("   1. gnawtreewriter history                # Find session ID");
                println!("   2. gnawtreewriter restore-session <session-id> --preview");
                println!();
                println!("D) Restore specific files:");
                println!("   gnawtreewriter restore-files --since \"2025-12-27T16:00:00Z\" --files \"*.py\"");
                println!();
                println!("💡 Always use --preview first to see what will change!");
            }
            Some("batch") => {
                println!("📦 BATCH OPERATIONS WIZARD");
                println!("=========================");
                println!();
                println!("Batch operations allow you to apply multiple changes atomically:");
                println!();
                println!("A) Create batch JSON from diff:");
                println!("   git diff > changes.patch");
                println!("   gnawtreewriter diff-to-batch changes.patch");
                println!();
                println!("B) Apply batch operations:");
                println!("   gnawtreewriter batch ops.json --preview");
                println!("   gnawtreewriter batch ops.json");
                println!();
                println!("C) Batch with tags:");
                println!("   gnawtreewriter tag add file.py \"0.1\" helper");
                println!("   # Use '0.1' in batch operations");
                println!();
                println!("💡 Perfect for:");
                println!("  • Multi-file refactoring");
                println!("  • AI agent workflows");
                println!("  • Coordinated changes");
            }
            Some("quick") => {
                println!("⚡ QUICK COMMAND WIZARD");
                println!("=======================");
                println!();
                println!("Quick command for fast, safe edits:");
                println!();
                println!("A) Node-edit mode:");
                println!("   gnawtreewriter quick file.py --node \"0.1.0\" --content 'new code' --preview");
                println!("   # Uses AST-based editing");
                println!();
                println!("B) Find/replace mode:");
                println!("   gnawtreewriter quick file.py --find 'old' --replace 'new' --preview");
                println!("   # Global text replacement");
                println!();
                println!("C) Apply changes:");
                println!("   gnawtreewriter quick file.py --node \"0.1.0\" --content 'new code'");
                println!("   # Creates backup, logs transaction");
                println!();
                println!("💡 Perfect for:");
                println!("  • Single-line edits");
                println!("  • Simple replacements");
                println!("  • Quick prototyping");
            }
            Some("troubleshooting") => {
                println!("🔍 TROUBLESHOOTING WIZARD");
                println!("========================");
                println!();
                println!("Common issues and solutions:");
                println!();
                println!("❌ \"Node not found at path\":");
                println!("   • Run: gnawtreewriter list <file>");
                println!("   • Check that path exists in current file state");
                println!("   • File might have changed - analyze again");
                println!();
                println!("❌ \"Validation failed\":");
                println!("   • Your new code has syntax errors");
                println!("   • Read the Tip provided by the editor (v0.9.1+)");
                println!("   • Check for missing semicolons, brackets, or indentation");
                println!("   • Try smaller changes first");
                println!();
                println!("❌ \"Backup not found\":");
                println!("   • Some restoration operations need existing backups");
                println!("   • Check: ls .gnawtreewriter_backups/");
                println!("   • Use timestamp-based restoration as fallback");
                println!();
                println!("❌ Can't find the right node:");
                println!("   • Use 'gnawtreewriter search <file> \"text\"' to find by content");
                println!("   • Use 'gnawtreewriter skeleton <file>' for a high-level view");
                println!();
                println!("🔬 System diagnostics:");
                println!("   • Run 'gnawtreewriter doctor' to validate all parsers and backups");
                println!("   • Set GNAW_VERBOSE=1 to see detailed edit execution steps");
                println!("   • Set GNAW_JSON=1 for machine-readable error output");
            }
            Some("ai") => {
                println!("🤖 LOCAL AI & ANALYSIS WIZARD");
                println!("==============================");
                println!();
                println!("Step 1: Semantic Quality Report");
                println!("  gnawtreewriter semantic-report src/main.rs");
                println!("  # Uses ModernBERT to find structural anomalies");
                println!("  # Requires: --features ai at compile time");
                println!();
                println!("Step 2: Search nodes by pattern");
                println!("  gnawtreewriter search main.rs \"database connection\"");
                println!("  # Finds all nodes containing the pattern");
                println!();
                println!("Step 3: Get skeletal overview");
                println!("  gnawtreewriter skeleton src/lib.rs --depth 3");
                println!("  # High-level overview of classes and functions");
                println!();
                println!("Step 4: Combine with editing");
                println!("  gnawtreewriter analyze <file>");
                println!("  gnawtreewriter search <file> \"pattern\"");
                println!("  gnawtreewriter edit <file> <path> 'code'");
                println!();
                println!("💡 Note: All AI features run 100% locally for privacy and speed.");
                println!("   • Use: gnawtreewriter list <file> --filter-type <type>");
                println!("   • Try: gnawtreewriter analyze <file> for overview");
                println!("   • Look for node types like 'function_item', 'class_definition'");
                println!();
                println!(
                    "Still stuck? Check: https://github.com/gnawSoftware/GnawTreeWriter/issues"
                );
            }
            _ => {
                println!("🧙 GNAWTREEWRITER WIZARD");
                println!("=======================");
                println!();
                println!("What would you like help with?");
                println!();
                println!("Available wizards:");
                println!("  gnawtreewriter wizard --task first-time        # New user guide");
                println!("  gnawtreewriter wizard --task editing           # How to edit code");
                println!("  gnawtreewriter wizard --task restoration       # Time travel features");
                println!("  gnawtreewriter wizard --task batch            # Multi-file operations");
                println!(
                    "  gnawtreewriter wizard --task quick            # Fast edits (text replace)"
                );
                println!(
                    "  gnawtreewriter wizard --task ai               # AI and analysis features"
                );
                println!("  gnawtreewriter wizard --task troubleshooting   # Fix common problems");
                println!();
                println!("Quick help:");
                println!("  gnawtreewriter examples                        # See example commands");
                println!(
                    "  gnawtreewriter <command> --help                # Help for specific command"
                );
                println!(
                    "  gnawtreewriter --help                          # All available commands"
                );
                println!();
                println!("🎯 Most common first steps:");
                println!("  1. gnawtreewriter analyze <your-file>          # See structure");
                println!("  2. gnawtreewriter wizard --task first-time     # Detailed walkthrough");
            }
        }
        Ok(())
    }

    fn show_visual_pulse(writer: &GnawTreeWriter, focus_path: &str, narrative: Option<&str>) {
        let viz = TreeVisualizer::new(5, true);

        eprintln!("\n┌──────────────────────────────────────────┐");
        eprintln!(
            "│ 🛠️  {} {:<30} │",
            "Operation:".bold(),
            "Structural Update"
        );
        eprintln!("│ 📍 {} {:<30} │", "Target:".bold(), focus_path);
        eprintln!("│ ✨ {} {:<30} │", "Status:".bold(), "Syntax Validated ✅");
        eprintln!("└──────────────────────────────────────────┘");

        if let Some(n) = narrative {
            eprintln!("\n🎙️  {}", "Narrative:".bold().cyan());
            eprintln!("   \"{}\"", n.italic());
        }

        eprintln!("\n{}", "Structure Context:".bold());
        eprintln!("{}", viz.generate_sparkline(writer.analyze()));
        eprintln!(
            "{}",
            viz.render_with_diff(writer.analyze(), focus_path, None)
        );
    }

    fn show_visual_diff(
        writer: &GnawTreeWriter,
        focus_path: &str,
        old_node: Option<&TreeNode>,
        narrative: Option<&str>,
    ) {
        let viz = TreeVisualizer::new(5, true);

        let total_lines = writer.get_source().lines().count();
        let new_node = writer.analyze().find_path(focus_path);

        let old_lines_count = old_node.map(|n| n.content.lines().count()).unwrap_or(0);
        let new_lines_count = new_node.map(|n| n.content.lines().count()).unwrap_or(0);

        let removed_preview = if let Some(node) = old_node {
            let first_line = node.content.lines().next().unwrap_or("").trim();
            // Char-boundary safe: byte slicing panics on multibyte UTF-8.
            if first_line.chars().count() > 25 {
                let cut: String = first_line.chars().take(22).collect();
                format!("{}...", cut)
            } else {
                first_line.to_string()
            }
        } else {
            "None (New Insertion)".to_string()
        };

        let efficiency = if total_lines > 0 {
            let saved = total_lines.saturating_sub(new_lines_count);
            (saved * 100 / total_lines).min(100)
        } else {
            100
        };

        let target_desc = if let Some(n) = new_node {
            format!("{} [{}]", focus_path, n.node_type)
        } else {
            focus_path.to_string()
        };

        eprintln!("\n┌──────────────────────────────────────────┐");
        eprintln!("│ 🛠️  {} {:<30} │", "Operation:".bold(), "Surgical Edit");
        eprintln!("│ 📍 {} {:<30} │", "Target:".bold(), target_desc);
        eprintln!(
            "│ 🗑️  {} {:<30} │",
            "Removed:".bold(),
            format!("\"{}\"", removed_preview)
        );
        eprintln!(
            "│ 📝 {} -{} / +{} lines              │",
            "Changes:".bold(),
            old_lines_count,
            new_lines_count
        );
        if total_lines > 5 {
            eprintln!("│ 📊 {} {:<23} % │", "Efficiency:".bold(), efficiency);
        } else {
            eprintln!("│ ✨ {} {:<30} │", "Precision:".bold(), "Surgical");
        }
        eprintln!("└──────────────────────────────────────────┘");

        if let Some(n) = narrative {
            eprintln!("\n🎙️  {}", "Narrative:".bold().cyan());
            eprintln!("   \"{}\"", n.italic());
        }

        eprintln!("\n{}", "Structure Context:".bold());
        eprintln!("{}", viz.generate_sparkline(writer.analyze()));
        eprintln!(
            "{}",
            viz.render_with_diff(writer.analyze(), focus_path, old_node)
        );
    }

    fn handle_analyze(paths: &[String], format: &str, recursive: bool) -> Result<()> {
        let mut all_files = Vec::new();

        for path in paths {
            let path_buf = std::path::PathBuf::from(path);
            if path_buf.is_dir() {
                if recursive {
                    // Recursively find supported files
                    all_files.extend(Self::find_supported_files(&path_buf)?);
                } else {
                    return Err(anyhow::anyhow!(
                        "Directory '{}' requires --recursive flag for safety.

To analyze this directory: gnawtreewriter analyze {} --recursive
To analyze specific files: gnawtreewriter analyze {}/*.ext",
                        path,
                        path,
                        path
                    ));
                }
            } else {
                all_files.push(path.clone());
            }
        }

        if all_files.is_empty() {
            println!("No supported files found to analyze.");
            return Ok(());
        }

        let mut results = Vec::new();
        for file_path in &all_files {
            match GnawTreeWriter::new(file_path) {
                Ok(writer) => {
                    let tree = writer.analyze();
                    let source = writer.get_source();
                    let tokens = crate::core::token_count::estimate_code_tokens(source);
                    let mut tree_json = serde_json::to_value(tree)?;
                    if let Some(obj) = tree_json.as_object_mut() {
                        obj.insert("estimated_tokens".to_string(), serde_json::json!(tokens));
                    }
                    results.push(tree_json);
                }
                Err(e) => {
                    eprintln!("Warning: Failed to analyze {}: {}", file_path, e);
                }
            }
        }

        if results.is_empty() {
            // Nothing parsed. A per-file warning plus exit 0 told scripts the
            // run had succeeded; `skeleton` and `validate` already exit
            // non-zero, and `analyze` is the FIRST step of the diagnostic
            // chain, so reporting success while producing nothing is the worst
            // possible signal. Partial success keeps exit 0 (a directory scan
            // must not fail on one unparseable fixture).
            anyhow::bail!(
                "analyze: no file could be parsed ({} attempted) — see the warnings above",
                all_files.len()
            );
        }

        match format {
            "summary" => {
                let mut total_tokens = 0usize;
                println!("Analyzed {} files", results.len());
                for (i, result) in results.iter().enumerate() {
                    if let Some(file_path) = all_files.get(i) {
                        let tokens = result
                            .get("estimated_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0) as usize;
                        total_tokens += tokens;
                        println!("File: {} ({} tokens)", file_path, tokens);
                        if let Some(children) = result.get("children") {
                            if let Some(array) = children.as_array() {
                                println!("  Nodes: {}", array.len());
                            }
                        }
                    }
                }
                println!("\nTotal estimated tokens: {}", total_tokens);
                if total_tokens > 8000 {
                    println!("⚠️  Warning: Exceeds typical 8k context window");
                } else if total_tokens > 4000 {
                    println!(
                        "ℹ️  Note: Exceeds 4k — consider using compress or skeleton for overview"
                    );
                }
            }
            _ => {
                println!("{}", serde_json::to_string_pretty(&results)?);
            }
        }
        Ok(())
    }
    fn handle_quick_insert(
        file: &str,
        after: &str,
        filter: Option<&str>,
        content: &str,
        preview: bool,
        unique: bool,
        literal: bool,
    ) -> Result<()> {
        // ONE shared core with the MCP `quick_insert` tool (core::text_edit) so
        // the two surfaces cannot diverge in no-op refusal, syntax gating, or
        // undo coverage (this handler used to write the file directly).
        let insert_content = if content == "-" {
            use std::io::Read;
            let mut buf = String::new();
            std::io::stdin().read_to_string(&mut buf)?;
            buf
        } else {
            content.to_string()
        };

        let result =
            crate::core::text_edit::apply_line_insert(crate::core::text_edit::LineInsertArgs {
                file_path: file,
                anchor: after,
                literal,
                content: &insert_content,
                unique,
                before: false, // CLI's flag is --after; before-insert is the MCP-side option
                preview,
                filter,
            });

        match result {
            Ok(rep) => {
                if preview {
                    println!("--- QuickInsert preview for: {}", file);
                    println!("Pattern: /{}/", after);
                    if let Some(f) = filter {
                        println!("Filter: contains '{}'", f);
                    }
                    if unique {
                        println!("Unique: enabled (skip if already present)");
                    }
                    println!("Insertions: {} match(es)", rep.occurrences);
                    println!();
                    print!("{}", crate::core::text_edit::render_replacement_diff(&rep));
                    println!("\nUse without --preview to apply");
                } else {
                    println!(
                        "✓ QuickInsert applied (txn {}) — {} insertion(s)",
                        rep.transaction_id.as_deref().unwrap_or("?"),
                        rep.occurrences
                    );
                }
                Ok(())
            }
            // A refusal is an error on the CLI surface (exit 1) exactly as before
            // the core was extracted — scripts depend on it. The wording stays
            // INSERT-specific ("0 insertions", "NOTHING was written") because
            // that is what callers and the existing tests have always seen.
            Err(e) => {
                use crate::core::text_edit::TextEditError;
                let hint = " Tip: --after is a REGULAR EXPRESSION — escape metacharacters, e.g. --after '^## \\[Unreleased\\]$'.";
                match &e {
                    TextEditError::NotFound { .. } => anyhow::bail!(
                        "QuickInsert: --after /{after}/ produced 0 insertions in {file} — NOTHING was written (no line matched, or every match was skipped by --unique/--filter).{hint}"
                    ),
                    TextEditError::MatchCountMismatch { expected, actual } => anyhow::bail!(
                        "QuickInsert: --unique needs exactly {expected} matching line but {actual} matched in {file} — NOTHING was written.{hint}"
                    ),
                    other => anyhow::bail!("QuickInsert: {other} — NOTHING was written."),
                }
            }
        }
    }

    #[allow(dead_code)]
    fn find_supported_files(dir: &std::path::Path) -> Result<Vec<String>> {
        let mut files = Vec::new();
        let supported_extensions = vec![
            "py", "rs", "ts", "tsx", "js", "jsx", "php", "html", "htm", "qml", "go", "toml",
            "json", "yaml", "yml", "css", "md", "markdown", "txt", "xml", "svg", "xsl", "xsd",
            "rss", "atom",
        ];

        if dir.is_dir() {
            for entry in std::fs::read_dir(dir)? {
                let entry = entry?;
                let path = entry.path();

                if path.is_dir() {
                    files.extend(Self::find_supported_files(&path)?);
                } else if let Some(ext) = path.extension() {
                    if let Some(ext_str) = ext.to_str() {
                        if supported_extensions.contains(&ext_str) {
                            if let Some(path_str) = path.to_str() {
                                files.push(path_str.to_string());
                            }
                        }
                    }
                }
            }
        }
        Ok(files)
    }

    fn handle_quick_replace(
        file: &str,
        search: &str,
        replace: &str,
        unescape_newlines: bool,
        preview: bool,
        expected_matches: Option<usize>,
    ) -> Result<()> {
        // Auto-detect literal \n or \t in replacement text that likely should be
        // real newlines/tabs: passing '\n' as a CLI argument yields the two
        // characters '\' + 'n', which is almost never what was meant.
        let needs_unescape = !unescape_newlines
            && !replace.contains('\n') // already has real newlines — skip auto-detect
            && (replace.contains("\\n") || replace.contains("\\t"));

        let replacement_text = if unescape_newlines || needs_unescape {
            if needs_unescape {
                eprintln!(
                    "⚠ Auto-detected literal \\n or \\t in replacement text. \
                    Auto-unescaping to real newlines/tabs. \
                    Use --unescape-newlines explicitly to suppress this warning."
                );
            }
            replace.replace("\\n", "\n").replace("\\t", "\t")
        } else {
            replace.to_string()
        };

        // ONE shared core with the MCP tool (core::text_edit). The refusals below
        // stay ERRORS on the CLI surface: exit 1 is how a script learns that
        // nothing was written (issue-log finding #14), and moving the checks into
        // a shared core must not soften that contract.
        let rep = crate::core::text_edit::apply_text_replacement(
            file,
            search,
            &replacement_text,
            expected_matches,
            preview,
        )
        .map_err(|e| anyhow::anyhow!("{} — in {}", e, file))?;

        // USAGE WARNINGS (Spår 2, 2026-12-15): op:en är giltig — dessa säger
        // att ROUTEN var riskabel. Advisory stderr, som hinten nedan.
        for w in &rep.warnings {
            eprintln!("⚠ {}: {}", w.code, w.message);
        }

        // USAGE STEERING (2026-12-12, GnawRelay P2-session): an anchor-reinsert
        // answer names the insertion tools instead of letting the misuse
        // normalize. Advisory (stderr, like the unescape warning) — the write
        // itself is unaffected, and the heuristic lives in the shared core so
        // this surface and MCP cannot drift.
        if let Some(hint) = crate::core::text_edit::usage_steering_hint(search, &replacement_text) {
            eprintln!("⚠ QuickReplace usage: {hint}");
        }

        if preview {
            println!("--- QuickReplace preview for: {}", file);
            print!("{}", crate::core::text_edit::render_replacement_diff(&rep));
            println!(
                "\nUse --no-preview to actually apply the change. \
                 ({} occurrence(s) would change.)",
                rep.occurrences
            );
        } else {
            // Size of the change IN THE ANSWER (docs/SPAN_CONTRACT.md §4.3): a
            // text-anchored op cannot know whether the anchor accidentally
            // included a separator, so it says how much disappeared.
            println!(
                "✓ QuickReplace applied (txn {}) — {} occurrence(s), {} line(s) removed, \
                 {} added, {:+} byte(s)",
                rep.transaction_id.as_deref().unwrap_or("?"),
                rep.occurrences,
                rep.lines_removed(),
                rep.lines_added(),
                rep.bytes_changed_delta()
            );
        }
        Ok(())
    }

    fn handle_rename(
        symbol_name: &str,
        new_name: &str,
        _path: &str,
        _recursive: bool,
        _preview: bool,
    ) -> Result<()> {
        println!("🔄 Refactoring: rename {} -> {}", symbol_name, new_name);
        println!("  Use 'gnaw-refactor --kind rename' for full implementation");
        Ok(())
    }

    fn handle_clone(
        source_file: &str,
        source_path: &str,
        target_file: Option<&str>,
        target_path: Option<&str>,
        preview: bool,
    ) -> Result<()> {
        use crate::parser::get_parser;

        // Determine target file (default to source file if not specified)
        let target_file_path = target_file.unwrap_or(source_file);

        // Read source file and parse
        let parser = get_parser(std::path::Path::new(source_file))?;
        let source_code = std::fs::read_to_string(source_file)
            .with_context(|| format!("Failed to read source file: {}", source_file))?;
        let source_tree = parser
            .parse(&source_code)
            .with_context(|| format!("Failed to parse source file: {}", source_file))?;

        // Find the source node to clone
        let source_node = Self::find_node_by_path(&source_tree, source_path)
            .ok_or_else(|| anyhow::anyhow!("Source node not found at path: {}", source_path))?;

        println!("🔄 Cloning node from {} [{}]", source_file, source_path);
        println!("  Node type: {}", source_node.node_type);
        println!(
            "  Lines: {}-{}",
            source_node.start_line, source_node.end_line
        );
        println!("  Content length: {} characters", source_node.content.len());

        // If no target path specified, we're doing a simple clone within same file
        if target_path.is_none() {
            return Err(anyhow::anyhow!(
                "Target path must be specified. Use: gnawtreewriter clone {} {} <target_file> <target_path>",
                source_file,
                source_path
            ));
        }

        let target_node_path = target_path.unwrap();

        // Clone operation: Insert the cloned content at target location
        let mut writer = GnawTreeWriter::new(target_file_path)?;
        let op = EditOperation::Insert {
            parent_path: target_node_path.to_string(),
            position: 1, // Insert at bottom of parent
            content: source_node.content.clone(),
        };

        if preview {
            let modified = writer.preview_edit(op)?;
            print_diff(writer.get_source(), &modified);
            println!(
                "
✓ Preview complete"
            );
            println!(
                "  Would clone to: {} [{}]",
                target_file_path, target_node_path
            );
            println!(
                "
Use without --preview to apply the clone"
            );
        } else {
            writer.edit(op, false)?;
            println!(
                "✓ Successfully cloned node to {} [{}]",
                target_file_path, target_node_path
            );
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_move(
        source_file: &str,
        source_path: &str,
        target_file: Option<&str>,
        target_path: Option<&str>,
        expect_name: Option<&str>,
        expect_kind: Option<&str>,
        expect_hash: Option<&str>,
        preview: bool,
    ) -> Result<()> {
        use crate::core::EditOperation;
        use crate::core::GnawTreeWriter;
        use crate::parser::get_parser;
        use anyhow::Context as _;

        let target_file_path = target_file.unwrap_or(source_file);

        // Identity/hash guard BEFORE any read-modify-write.
        {
            let guard_writer = GnawTreeWriter::new(source_file)?;
            Self::check_node_expectations(
                &guard_writer,
                source_path,
                expect_name,
                expect_kind,
                expect_hash,
            )?;
        }

        // Read source file
        let parser = get_parser(std::path::Path::new(source_file))?;
        let source_code = std::fs::read_to_string(source_file)
            .with_context(|| format!("Failed to read source file: {}", source_file))?;
        let source_tree = parser
            .parse(&source_code)
            .with_context(|| format!("Failed to parse source file: {}", source_file))?;

        let source_node = Self::find_node_by_path(&source_tree, source_path)
            .ok_or_else(|| anyhow::anyhow!("Source node not found at path: {}", source_path))?;

        println!("📦 Moving node from {} [{}]", source_file, source_path);
        println!("  Node type: {}", source_node.node_type);
        println!(
            "  Lines: {}-{}",
            source_node.start_line, source_node.end_line
        );

        if target_path.is_none() {
            return Err(anyhow::anyhow!("Target path must be specified."));
        }
        let target_node_path = target_path.unwrap();

        if preview {
            let preview_writer = GnawTreeWriter::new(source_file)?;
            let modified = preview_writer.preview_edit(EditOperation::Delete {
                node_path: source_path.to_string(),
            })?;
            print_diff(&source_code, &modified);
            println!(
                "\n✓ Preview complete (would then insert at {} [{}])",
                target_file_path, target_node_path
            );
        } else {
            // ATOMARITET (2026-11-27, GTW_MCP_ISSUE_LOG fynd 2): delete sker
            // före insert-validering. Nekas insert (t.ex. syntaxfel på
            // målplatsen) var källnoden redan borta och filen lämnades trasig.
            // Behåll källans innehåll och ÅTERSTÄLL vid fel — en move ska vara
            // antingen flyttad eller orörd, aldrig halvgjord.
            let src_snapshot = std::fs::read_to_string(source_file)
                .with_context(|| format!("Failed to read source file: {source_file}"))?;

            // Steg 1: radera källnoden.
            let mut source_writer = GnawTreeWriter::new(source_file)?;
            let moved_ctx = source_writer.delete_context(source_path);
            source_writer.edit(
                EditOperation::Delete {
                    node_path: source_path.to_string(),
                },
                false,
            )?;
            let source_receipt = source_writer.last_edit_receipt().cloned();

            // Steg 2: läs om (samma fil) och infoga på målplatsen.
            let mut target_writer = GnawTreeWriter::new(target_file_path)?;
            let old_target = target_writer.get_source().to_string();
            let insert_result = target_writer.edit(
                EditOperation::Insert {
                    parent_path: target_node_path.to_string(),
                    position: 1,
                    content: source_node.content.clone(),
                },
                false,
            );
            if let Err(e) = insert_result {
                // ROLLBACK — källfilen ska vara exakt som före.
                let restored = std::fs::write(source_file, &src_snapshot).is_ok();
                return Err(anyhow::anyhow!(
                    "Target insert rejected: {e} — {}",
                    if restored {
                        "source file RESTORED (no half-move)"
                    } else {
                        "WARNING: source file could not be restored — check it"
                    }
                ));
            }
            let target_receipt = target_writer.last_edit_receipt().cloned();
            let new_target = target_writer.get_source().to_string();
            let (changed_removed, changed_added) =
                crate::core::text_edit::TextReplacement::line_diff_counts(&old_target, &new_target);
            let (new_node_path, node_hash) = target_writer
                .inserted_node_after_edit(&old_target, &source_node.content)
                .unwrap_or_default();
            let removed_name = moved_ctx
                .as_ref()
                .and_then(|c| c.name.clone())
                .unwrap_or_default();
            let removed_kind = moved_ctx
                .as_ref()
                .map(|c| c.node_type.clone())
                .unwrap_or_default();
            let removed_hash = moved_ctx
                .as_ref()
                .map(|c| c.node_hash.clone())
                .unwrap_or_default();
            let source_tx = source_receipt
                .as_ref()
                .map(|r| r.transaction_id.clone())
                .unwrap_or_default();
            let target_tx = target_receipt
                .as_ref()
                .map(|r| r.transaction_id.clone())
                .unwrap_or_default();
            let verified = source_receipt.as_ref().map(|r| r.verified).unwrap_or(false)
                && target_receipt.as_ref().map(|r| r.verified).unwrap_or(false);
            println!(
                "  Moved from {} [{}] to {} [{}]",
                source_file, source_path, target_file_path, target_node_path
            );
            println!(
                "✓ move applied\n  source_file: {source_file}\n  source_path: {source_path}\n  target_file: {target_file_path}\n  target_path: {target_node_path}\n  new_node_path: {new_node_path}\n  node_hash: {node_hash}\n  moved_name: {removed_name}\n  moved_kind: {removed_kind}\n  removed_hash: {removed_hash}\n  transaction_id: {target_tx}\n  transaction_ids: [{source_tx}, {target_tx}]\n  changed_lines: +{changed_added} / -{changed_removed}\n  validation: ast+duplicate_definitions\n  verified: {verified}"
            );
        }

        Ok(())
    }

    fn find_node_by_path<'a>(tree: &'a TreeNode, path: &str) -> Option<&'a TreeNode> {
        if tree.path == path {
            return Some(tree);
        }
        for child in &tree.children {
            if let Some(node) = Self::find_node_by_path(child, path) {
                return Some(node);
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_lint(
        paths: &[String],
        format: &str,
        recursive: bool,
        rules_file: Option<&str>,
        severity_filter: Option<&str>,
        rule_filter: Option<&str>,
        pattern: Option<&str>,
        language: Option<&str>,
        fix: bool,
        preview: bool,
        discover: bool,
    ) -> Result<()> {
        // `lint --discover`: use the local model to propose project-specific
        // rules from the linted files, validate each, and save them.
        if discover {
            return Self::handle_lint_discover(paths);
        }
        // Shared core with the MCP `lint` tool — CLI and MCP must not diverge.
        let opts = crate::core::rules::LintOptions {
            recursive,
            rules_file,
            severity_filter,
            rule_filter,
            ad_hoc_pattern: pattern,
            ad_hoc_language: language,
            ..Default::default()
        };
        let result = crate::core::rules::run_lint(paths, &opts)?;

        // `--fix` is never implicit: without the flag this whole block is
        // skipped and the run stays report-only.
        if fix {
            let (batch, no_fix) = crate::core::rules::fix_batch(&result.findings, &result.rules)?;
            if batch.operations.is_empty() {
                println!(
                    "ℹ️  {} finding(s), none carry a fix template — nothing to apply.",
                    result.findings.len()
                );
            } else if preview {
                let text = batch.preview_text()?;
                println!(
                    "── Fix preview ({} operation(s), nothing written) ──",
                    batch.operations.len()
                );
                println!("{}", text);
            } else {
                batch.apply()?;
                println!(
                    "✅ Applied {} fix(es) atomically (undo with `gnawtreewriter undo --steps {}`).",
                    batch.operations.len(),
                    batch.operations.len()
                );
            }
            if no_fix > 0 {
                eprintln!(
                    "ℹ️  {} finding(s) skipped: their rule has no fix template.",
                    no_fix
                );
            }
        }

        for w in &result.rule_warnings {
            eprintln!("⚠️  {}", w);
        }
        if result.skipped_rules > 0 {
            eprintln!(
                "⚠️  {} rule(s) skipped due to errors.",
                result.skipped_rules
            );
        }

        // CLI rendering: findings as `file:line:col severity message` lines.
        let issues: Vec<String> = result
            .findings
            .iter()
            .map(|f| {
                format!(
                    "{}:{}:{} {} {}",
                    f.file,
                    f.line,
                    f.column,
                    match f.severity {
                        crate::core::rules::Severity::Error => "error",
                        crate::core::rules::Severity::Warning => "warning",
                        crate::core::rules::Severity::Info => "info",
                    },
                    f.message
                )
            })
            .chain(result.file_errors.iter().map(|e| format!("error {}", e)))
            .collect();
        let total_files = result.files_checked;

        match format {
            "json" => {
                let result = serde_json::json!({
                    "files_checked": total_files,
                    "issues_found": issues.len(),
                    "truncated": result.truncated,
                    "issues": issues
                });
                println!("{}", serde_json::to_string_pretty(&result)?);
            }
            _ => {
                if issues.is_empty() {
                    println!("✅ No issues found in {} files", total_files);
                } else {
                    println!(
                        "⚠️  Found {} issues in {} files{}:",
                        issues.len(),
                        total_files,
                        if result.truncated { " (truncated)" } else { "" }
                    );
                    for issue in issues {
                        println!("{}", issue);
                    }
                }
            }
        }
        Ok(())
    }

    /// `rules add`: validate a rule (pattern must compile) and append it to
    /// gnawtreewriter.rules.yaml. The agent-facing way to write rules.
    fn handle_rules_add(
        id: &str,
        language: &str,
        pattern: &str,
        severity: &str,
        message: Option<&str>,
        fix: Option<&str>,
    ) -> Result<()> {
        let rule = crate::core::rules::Rule {
            id: id.to_string(),
            language: language.to_string(),
            severity: crate::core::rules::Severity::parse(severity),
            message: message
                .unwrap_or(&format!("Rule {} matched", id))
                .to_string(),
            pattern: pattern.to_string(),
            fix: fix.map(|f| f.to_string()),
        };

        // Validate: the pattern must compile for the target language...
        crate::core::rules::compile_rule(&rule)
            .map_err(|e| anyhow::anyhow!("rule rejected: {}", e))?;

        // ...and if the rule carries a fix, the fix template must parse as
        // valid code too — a broken rewrite never reaches the rules file.
        if let Some(fix_template) = fix {
            crate::core::rules::validate_fix(language, fix_template)
                .map_err(|e| anyhow::anyhow!("fix rejected: {}. Tip: $NAME binds from the pattern match; check that every $NAME in the fix exists in the pattern", e))?;
        }

        crate::core::rules::append_project_rule(&rule)?;
        println!(
            "✅ Rule {} added to {}",
            id,
            crate::core::rules::project_rules_path().display()
        );
        if fix.is_some() {
            println!("   Fix template active: apply with `lint --fix` (preview first with `lint --fix --preview`).");
        }
        println!("   It is now active for `lint` and the edit guardian.");
        Ok(())
    }

    /// `rules list`: show builtin + project rules.
    fn handle_rules_list() -> Result<()> {
        let builtin = crate::core::rules::load_rules_yaml(include_str!("../rules/builtin.yaml"))?;
        let project = crate::core::rules::load_project_rules()?;
        println!("── Builtin rules ({}) ──────────────", builtin.len());
        for r in &builtin {
            println!(
                "  {} [{}] ({:?}) — {}",
                r.id, r.language, r.severity, r.message
            );
        }
        println!("── Project rules ({}) ──────────────", project.len());
        if project.is_empty() {
            println!("  (none — add with `rules add`)");
        }
        for r in &project {
            println!(
                "  {} [{}] ({:?}) — {}",
                r.id, r.language, r.severity, r.message
            );
        }
        Ok(())
    }

    /// `lint --discover`: have the local LFM2.5 model propose project-specific
    /// rules from the linted files. Each proposal is validated (pattern must
    /// compile and match at least once); valid ones are saved.
    #[cfg(feature = "mamba")]
    fn handle_lint_discover(paths: &[String]) -> Result<()> {
        // Resolve the file list (same logic as handle_lint).
        let mut all_files = Vec::new();
        for path in paths {
            let path_buf = std::path::PathBuf::from(path);
            if path_buf.is_dir() {
                all_files.extend(Self::find_supported_files(&path_buf)?);
            } else {
                all_files.push(path.clone());
            }
        }
        if all_files.is_empty() {
            println!("No files to analyze for rule discovery.");
            return Ok(());
        }

        // Build a compact code sample: first ~300 chars of up to 5 files.
        let mut sample = String::new();
        for fp in all_files.iter().take(5) {
            if let Ok(content) = std::fs::read_to_string(fp) {
                let snippet: String = content.chars().take(300).collect();
                sample.push_str(&format!("--- {} ---\n{}\n", fp, snippet));
            }
        }

        let project_root = find_project_root(&std::env::current_dir()?);
        let mgr = crate::llm::AiManager::new(&project_root)?;
        let prompt = crate::llm::prompts::discover_rules_prompt(&sample);
        println!("🤖 Analyzing code to discover project-specific rules...");
        let gen = mgr.generate_lfm25(&prompt, 512, 0.2)?;

        // Parse the proposed rules (JSON array).
        let proposed: Vec<serde_json::Value> = Self::parse_rule_proposals(&gen.text)?;
        if proposed.is_empty() {
            println!("Model did not propose any rules.");
            return Ok(());
        }

        let mut saved = 0usize;
        let mut rejected = 0usize;
        for p in &proposed {
            let id = p
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let language = p
                .get("language")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let pattern = p
                .get("pattern")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let message = p
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let severity = p
                .get("severity")
                .and_then(|v| v.as_str())
                .unwrap_or("warning");
            let fix = p.get("fix").and_then(|v| v.as_str()).map(|s| s.to_string());

            if id.is_empty() || language.is_empty() || pattern.is_empty() {
                rejected += 1;
                continue;
            }
            let rule = crate::core::rules::Rule {
                id,
                language,
                severity: crate::core::rules::Severity::parse(severity),
                message,
                pattern,
                fix,
            };
            // Validate: compiles AND matches at least one linted file.
            match crate::core::rules::compile_rule(&rule) {
                Ok(compiled) => {
                    let mut matched = false;
                    for fp in &all_files {
                        let ext = std::path::Path::new(fp)
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("");
                        if !crate::core::rules::language_matches(&rule.language, ext) {
                            continue;
                        }
                        if let Ok(writer) = crate::GnawTreeWriter::new(fp) {
                            if !crate::core::rules::run_rule(&compiled, writer.analyze(), fp)
                                .is_empty()
                            {
                                matched = true;
                                break;
                            }
                        }
                    }
                    if !matched {
                        eprintln!(
                            "⚠️  rejecting '{}': rule did not match any linted file",
                            rule.id
                        );
                        rejected += 1;
                        continue;
                    }
                    match crate::core::rules::append_project_rule(&rule) {
                        Ok(()) => {
                            println!("✅ saved rule '{}'", rule.id);
                            saved += 1;
                        }
                        Err(e) => {
                            eprintln!("⚠️  {} (skipped)", e);
                            rejected += 1;
                        }
                    }
                }
                Err(e) => {
                    eprintln!("⚠️  rejecting '{}': {}", rule.id, e);
                    rejected += 1;
                }
            }
        }
        println!("\nDone: {} rule(s) saved, {} rejected.", saved, rejected);
        println!(
            "Active project rules: {}",
            crate::core::rules::project_rules_path().display()
        );
        Ok(())
    }
    #[cfg(not(feature = "mamba"))]
    fn handle_lint_discover(_paths: &[String]) -> Result<()> {
        Self::err_mamba_disabled()
    }

    /// Observe GTW's MCP daemons with the shared identity contract.
    ///
    /// WHY A SUBCOMMAND (owner directive 2026-11-27 point 3): the hygiene script
    /// decided from CPU/age/deleted, and the owner ruled that no automatic
    /// destructive action may rest on those alone. The contract (pid+ticks+boot,
    /// live-channel evidence, `may_intervene` with a stated reason) lives in
    /// `core::daemon_identity`; this exposes it so the SCRIPT acts on facts instead
    /// of re-implementing the heuristic in bash.
    ///
    /// It does not terminate anything. Termination stays in the script, after an
    /// operator sees a verdict — the same separation Motor2 and gnawdriver use.
    fn handle_daemons(min_idle: u64, json: bool) -> Result<()> {
        let mut observed = Vec::new();
        if let Ok(entries) = std::fs::read_dir("/proc") {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(pid) = name.to_str().and_then(|s| s.parse::<u32>().ok()) else {
                    continue;
                };
                let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
                    continue;
                };
                let cmd = String::from_utf8_lossy(&cmdline).replace('\0', " ");
                // Only OUR daemons: the MCP stdio server, not editors or one-shot runs.
                if !(cmd.contains("gnawtreewriter") && cmd.contains("mcp")) {
                    continue;
                }
                if let Some(obs) = crate::core::daemon_identity::observe(pid) {
                    observed.push(obs);
                }
            }
        }

        observed.sort_by_key(|o| std::cmp::Reverse(o.age_minutes));
        let reapable = observed
            .iter()
            .filter(|o| o.may_intervene(min_idle))
            .count();

        if json {
            let rows: Vec<serde_json::Value> = observed
                .iter()
                .map(|o| {
                    serde_json::json!({
                        "pid": o.identity.pid,
                        "start_ticks": o.identity.start_ticks,
                        "boot_id": o.identity.boot_id,
                        "cwd": o.cwd,
                        "age_minutes": o.age_minutes,
                        "cpu_seconds": o.cpu_seconds,
                        "rss_bytes": o.rss_bytes,
                        "binary_on_disk": o.exe_on_disk.is_some(),
                        "live_channel": o.has_live_channel(),
                        "may_intervene": o.may_intervene(min_idle),
                        "verdict": o.verdict(min_idle),
                    })
                })
                .collect();
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "min_idle_minutes": min_idle,
                    "daemons": rows,
                    "reapable": reapable,
                }))?
            );
            return Ok(());
        }

        if observed.is_empty() {
            println!("No gnawtreewriter MCP daemons running.");
            return Ok(());
        }
        println!(
            "{:<9} {:<6} {:<22} {:<7} {:<6} {:<8} VERDICT",
            "PID", "AGE", "CWD", "CPU", "RSS", "CHANNEL"
        );
        for o in &observed {
            println!(
                "{:<9} {:<6} {:<22} {:<7} {:<6} {:<8} {}",
                o.identity.pid,
                format!("{}m", o.age_minutes),
                std::path::Path::new(&o.cwd)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| o.cwd.clone()),
                format!("{}s", o.cpu_seconds),
                format!("{}M", o.rss_bytes / 1_048_576),
                if o.has_live_channel() { "live" } else { "none" },
                o.verdict(min_idle),
            );
        }
        println!();
        println!(
            "{reapable} of {} daemon(s) are provably inert. Nothing is terminated here — \
                 that is the operator's decision, and `scripts/daemon-hygiene.sh` performs it.",
            observed.len()
        );
        Ok(())
    }
    /// Parse the model's JSON array of proposed rules, leniently.
    /// Endast kompilerad med "mamba" — anropas bara från mamba-gated
    /// handle_lint_discover (cfg-paritet, annars dead code-varning).
    #[cfg(feature = "mamba")]
    fn parse_rule_proposals(s: &str) -> Result<Vec<serde_json::Value>> {
        let start = s
            .find('[')
            .ok_or_else(|| anyhow::anyhow!("no rule array in model output"))?;
        let end = s
            .rfind(']')
            .ok_or_else(|| anyhow::anyhow!("unterminated rule array"))?;
        let json: serde_json::Value = serde_json::from_str(&s[start..=end])
            .map_err(|e| anyhow::anyhow!("invalid rule JSON: {}", e))?;
        Ok(json.as_array().cloned().unwrap_or_default())
    }

    fn handle_capabilities(json: bool) -> Result<()> {
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        if json {
            let body = serde_json::json!({
                "capabilities": crate::core::capabilities::CAPABILITIES,
                "first_model_row": crate::core::capabilities::first_model_row(),
                "installed_models": crate::core::capabilities::installed_models(&project_root),
            });
            println!("{}", serde_json::to_string_pretty(&body)?);
        } else {
            print!("{}", crate::core::capabilities::render(&project_root));
        }
        Ok(())
    }

    fn handle_doctor(format: Option<&str>) -> Result<()> {
        use colored::*;

        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);

        // Shared implementation with the MCP `doctor` tool — one source of
        // truth (same pattern as rules::run_lint), never diverging copies.
        let report = crate::core::diagnostics::run_full_doctor(&project_root);
        println!(
            "\n{}",
            "🔬 Doctor checks: parsers, backup integrity, transaction log".bold()
        );
        println!(
            "Level: {} (baseline always; structure = store/graph; semantics = bge-base installed — tools degrade and name their level)",
            report.capability
        );
        // Which features the model actually gates — the single question users
        // could not answer from a green checkmark (2026-11-11). One table, two
        // surfaces: the numbers here come from the same constant as
        // `gnawtreewriter capabilities`.
        {
            let free = crate::core::capabilities::first_model_row();
            let total = crate::core::capabilities::CAPABILITIES.len();
            println!(
                "Model boundary: {} of {} functions run entirely without a model (L3 embedder = bge-base 768, not ModernBERT) — see `gnawtreewriter capabilities` for the table",
                free, total
            );
        }

        // --- Print results ---
        match format {
            Some("json") => {
                println!("{}", serde_json::to_string_pretty(&report)?);
            }
            _ => {
                for check in &report.checks {
                    let icon = match check.status.as_str() {
                        "pass" => "✅".green(),
                        "fail" => "❌".red(),
                        "warn" => "⚠️ ".yellow(),
                        _ => "  ".normal(),
                    };
                    println!(
                        "  {} [{}] {} — {}",
                        icon,
                        check.category.bright_black(),
                        check.name.bold(),
                        check.message
                    );
                }

                println!("\n{}", "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━".bright_black());
                if report.overall_healthy {
                    println!(
                        "  {} All {} checks passed ({} warnings)",
                        "✅".green(),
                        report.passed.to_string().green(),
                        report.warnings
                    );
                } else {
                    println!(
                        "  {} {}/{} checks passed, {} failed, {} warnings",
                        "⚠️ ".yellow(),
                        report.passed.to_string().green(),
                        report.total_checks,
                        report.failed.to_string().red(),
                        report.warnings.to_string().yellow()
                    );
                }
            }
        }
        Ok(())
    }

    /// The HEAD is a PROJECTION of the journal, never an authority — deleting
    /// `.gnawtreewriter_head.json` loses nothing. `--verify` answers the honest
    /// question behind a content hash: *are the bytes actually stored, and does
    /// the working file still match?* It reports, and never writes a repair.
    fn handle_head(verify: bool, json: bool, save: bool, trace: bool) -> Result<()> {
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        let (head, cache_stale) = crate::core::state_head::load(&project_root)?;

        // Attribution trace: declared per file, with the DENOMINATOR of what is
        // unknown. 983 rows predate the fields — saying so is the point.
        let attribution_trace = if trace {
            let log = TransactionLog::load(&project_root)?;
            let history = log.get_full_history()?;
            let mut total = 0usize;
            let mut with_contributors = 0usize;
            let mut with_change_id = 0usize;
            let mut with_mechanism = 0usize;
            // Breakdowns so a platform move becomes a NUMBER instead of an
            // impression: `client` comes from the MCP handshake, `mechanism`
            // from the code path. "unknown" is a real bucket — absence is
            // counted here, never filled in.
            let mut by_client: std::collections::BTreeMap<String, usize> =
                std::collections::BTreeMap::new();
            let mut by_mechanism: std::collections::BTreeMap<String, usize> =
                std::collections::BTreeMap::new();
            let mut last_per_file: std::collections::BTreeMap<String, String> =
                std::collections::BTreeMap::new();
            for t in history
                .iter()
                .filter(|t| t.operation.is_content_operation())
            {
                total += 1;
                let a = t.attribution();
                if !a.contributors.is_empty() {
                    with_contributors += 1;
                    last_per_file.insert(t.file_path.to_string_lossy().to_string(), a.terse());
                }
                if a.change_id.is_some() {
                    with_change_id += 1;
                }
                if a.mechanism.is_some() {
                    with_mechanism += 1;
                }
                *by_client
                    .entry(a.client.clone().unwrap_or_else(|| "unknown".to_string()))
                    .or_insert(0) += 1;
                *by_mechanism
                    .entry(a.mechanism.clone().unwrap_or_else(|| "unknown".to_string()))
                    .or_insert(0) += 1;
            }
            serde_json::json!({
                "transactions": total,
                "with_contributors": with_contributors,
                "without_contributors": total - with_contributors,
                "with_change_id": with_change_id,
                "with_mechanism": with_mechanism,
                "by_client": by_client,
                "by_mechanism": by_mechanism,
                "last_per_file": last_per_file,
                "note": "Declared, voluntary attribution. Absence means UNKNOWN and is counted here rather than filled in. mechanism is observed by the code path; contributors/client are declared and cannot be verified.",
            })
        } else {
            serde_json::Value::Null
        };

        let mut discrepancies = if verify {
            crate::core::state_head::verify(&head, &project_root)
        } else {
            Vec::new()
        };
        if cache_stale {
            // Not a repair signal — a fact: the cache predates the journal.
            discrepancies.push(crate::core::state_head::Discrepancy::CacheStale {
                cached_entries: 0,
                projected_entries: head.watermark_entries,
            });
        }

        if save {
            crate::core::state_head::save(&head, &project_root)?;
        }

        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "kind": "head",
                    "watermark_entries": head.watermark_entries,
                    "watermark_last_id": head.watermark_last_id,
                    "files": head.files.len(),
                    "unreadable_events": head.unreadable_events,
                    "cache_stale": cache_stale,
                    "verified": verify,
                    "discrepancies": discrepancies,
                    "attribution": attribution_trace,
                    "entries": head.files,
                    "note": "Head is derived from the journal (append-only). content_source names where the bytes can be read back; `journal:no-blob` means the hash is known but the content is NOT stored. A discrepancy is reported, never repaired.",
                }))?
            );
            return Ok(());
        }

        println!(
            "HEAD (projection of {} journal rows, newest {})\n",
            head.watermark_entries,
            head.watermark_last_id.as_deref().unwrap_or("-")
        );
        for (path, e) in &head.files {
            println!(
                "  {:<40} applied={:<3} {}  [{}]",
                path,
                e.applied.len(),
                e.content_hash.as_deref().unwrap_or("-"),
                e.content_source
            );
        }
        if !head.unreadable_events.is_empty() {
            println!(
                "\n⚠️  uninterpretable reactions: {}",
                head.unreadable_events.join(", ")
            );
        }
        if cache_stale {
            println!("\n⚠️  cached head is stale (journal moved); this run ignored it");
        }
        if trace {
            let total = attribution_trace["transactions"].as_u64().unwrap_or(0);
            let known = attribution_trace["with_contributors"].as_u64().unwrap_or(0);
            let unknown = attribution_trace["without_contributors"]
                .as_u64()
                .unwrap_or(0);
            println!(
                "\nATTRIBUTION: {known}/{total} transactions have a declared contributor \
                 ({unknown} unknown — absence is counted, not filled in)"
            );
            println!(
                "             change_id: {}   mechanism: {}",
                attribution_trace["with_change_id"], attribution_trace["with_mechanism"]
            );
            for (label, key) in [
                ("by client   ", "by_client"),
                ("by mechanism", "by_mechanism"),
            ] {
                if let Some(map) = attribution_trace[key].as_object() {
                    let parts: Vec<String> = map
                        .iter()
                        .map(|(k, v)| format!("{k}={}", v.as_u64().unwrap_or(0)))
                        .collect();
                    if !parts.is_empty() {
                        println!("             {label}: {}", parts.join("  "));
                    }
                }
            }
            if let Some(map) = attribution_trace["last_per_file"].as_object() {
                if !map.is_empty() {
                    println!("\n  last declared contributor per file:");
                    for (file, who) in map {
                        println!("    {:<40} {who}", file);
                    }
                }
            }
        }
        if verify {
            if discrepancies.is_empty() {
                println!("\n✅ verified: every applied state has readable bytes that hash back, and the working files match.");
            } else {
                println!("\n❌ {} discrepancy(ies):", discrepancies.len());
                for d in &discrepancies {
                    println!("  - {}", serde_json::to_string(d)?);
                }
                println!("\nNothing was repaired — inspect, then decide.");
            }
        }
        Ok(())
    }

    async fn handle_health_check() -> Result<()> {
        use colored::*;
        use std::process::Command;

        println!(
            "
    {}",
            "🛡️  GnawTreeWriter System Health Check"
                .bold()
                .bright_white()
        );
        println!("{}", "=====================================".bright_black());

        // 1. Environment & Paths
        let current_dir = std::env::current_dir()?;
        let project_root = find_project_root(&current_dir);
        let is_git = project_root.join(".git").exists();

        println!(
            "
    {}",
            "📍 Environment".bold()
        );
        println!(
            "  CWD:          {}",
            current_dir.display().to_string().cyan()
        );
        println!(
            "  Project Root: {}",
            project_root.display().to_string().cyan()
        );
        println!(
            "  Git Status:   {}",
            if is_git {
                "✅ Repository Found".green()
            } else {
                "⚠️  Not a Git Repo (Precision may suffer)".yellow()
            }
        );

        // 3. Transactions & Undo State
        println!("\n    {}", "🔄 Transactions & Undo State".bold());
        let undo_manager = crate::core::undo_redo::UndoRedoManager::new(&project_root)?;
        let state = undo_manager.get_state();
        let transaction_log =
            crate::core::transaction_log::TransactionLog::load(project_root.clone())?;
        let recent = transaction_log.get_last_n_transactions(5)?;

        println!(
            "  Undo Available: {}",
            if state.undo_available > 0 {
                format!("{} steps", state.undo_available).green()
            } else {
                "0".bright_black()
            }
        );
        println!(
            "  Redo Available: {}",
            if state.redo_available > 0 {
                format!("{} steps", state.redo_available).green()
            } else {
                "0".bright_black()
            }
        );

        if let Some(last_undo) = &state.last_undo {
            println!("  Last Action:   {}", last_undo.cyan());
        }

        if !recent.is_empty() {
            println!("  Recent History:");
            for transaction in recent.iter().rev().take(3) {
                let timestamp = transaction.timestamp.format("%H:%M:%S").to_string();
                println!(
                    "    • {} [{:?}] {}",
                    timestamp.bright_black(),
                    transaction.operation,
                    transaction.description
                );
            }
        } else {
            println!(
                "  Recent History: {}",
                "No transactions recorded yet".bright_black()
            );
        }

        // 2. AI Engine (GnawSense & HRM2)
        #[cfg(feature = "ai")]
        {
            println!(
                "\n    {}",
                "🧠 GnawSense AI Ecosystem".bold().bright_magenta()
            );
            let mgr = crate::llm::ai_manager::AiManager::new(&project_root)?;
            let status = mgr.get_status()?;

            println!(
                "  Engine:       {}",
                "✅ ModernBERT (Semantic Core)".green()
            );
            println!(
                "  Reasoning:    {}",
                "✅ HRM2 (Hierarchical Relational Model)".green().bold()
            );
            println!(
                "  Cache:        {}",
                status.cache_dir.display().to_string().cyan()
            );

            let model_dir = status.cache_dir.join("modernbert");
            let c = model_dir.join("config.json").exists();
            let t = model_dir.join("tokenizer.json").exists();
            let w = model_dir.join("model.safetensors").exists();

            print!("  Model Files:  ");
            if c && t && w {
                println!("{}", "✅ All components found".green());
            } else {
                let mut missing = Vec::new();
                if !c {
                    missing.push("config.json");
                }
                if !t {
                    missing.push("tokenizer.json");
                }
                if !w {
                    missing.push("model.safetensors");
                }
                println!("{} {}", "❌ Missing:".red(), missing.join(", ").red());
                println!(
                    "                {}",
                    "Run 'gnawtreewriter ai setup' to fix."
                        .italic()
                        .bright_black()
                );
            }

            // Test load attempt (fast check)
            match mgr.load_model(crate::llm::AiModel::Bge, crate::llm::DeviceType::Cpu) {
                Ok(_) => println!(
                    "  Runtime:      {}",
                    "✅ AI Services ready for GnawSense operations".green()
                ),
                Err(e) => println!(
                    "  Runtime:      {} {}",
                    "❌ Load failed:".red(),
                    e.to_string().red()
                ),
            }
        }
        #[cfg(not(feature = "ai"))]
        {
            println!("\n    {}", "🧠 GnawSense AI Ecosystem".bold());
            println!("  Status:       {}", "❌ Disabled".red());
            println!(
                "  Note:         {}",
                "Recompile with --features ai to enable semantic intelligence."
                    .italic()
                    .bright_black()
            );
        }

        // 3. MCP Link (Gemini CLI Integration)
        println!(
            "
    {}",
            "🔗 MCP Link".bold()
        );
        let home = std::env::var("HOME").unwrap_or_default();
        let mcp_config_path =
            std::path::PathBuf::from(&home).join(".gemini/antigravity/mcp_config.json");

        if mcp_config_path.exists() {
            match std::fs::read_to_string(&mcp_config_path) {
                Ok(content) => {
                    if content.contains("gnawtreewriter") {
                        println!("  Config:       {}", "✅ Registered in Gemini CLI".green());
                    } else {
                        println!(
                            "  Config:       {}",
                            "⚠️  Found config but gnawtreewriter is missing".yellow()
                        );
                    }
                }
                Err(_) => println!(
                    "  Config:       {}",
                    "❌ Config exists but is unreadable".red()
                ),
            }
        } else {
            println!(
                "  Config:       {}",
                "❌ Not found (~/.gemini/antigravity/mcp_config.json)".red()
            );
        }

        // 4. Backend Daemon (GnawGuard)
        println!(
            "
    {}",
            "🛡️  Backend Daemon".bold()
        );
        let guard_check = Command::new("pgrep").arg("-f").arg("gnaw-guard").output();
        match guard_check {
            Ok(output) if !output.stdout.is_empty() => {
                println!("  GnawGuard:    {}", "✅ Running in background".green());
            }
            _ => {
                println!(
                    "  GnawGuard:    {}",
                    "⚪ Not detected (Optional)".bright_black()
                );
            }
        }

        println!(
            "
    {}",
            "✨ Summary".bold()
        );
        println!("  System is ready for agentic surgical operations.");
        println!();

        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    fn handle_edit_node_patch(
        file_path: &str,
        node_path: &str,
        find: &str,
        replace: &str,
        expected_matches: usize,
        preview: bool,
        expect_name: Option<&str>,
        expect_kind: Option<&str>,
        expect_hash: Option<&str>,
        include_diff: bool,
    ) -> Result<()> {
        let mut writer = GnawTreeWriter::new(file_path)?;
        let exec = crate::core::patch::execute_node_patch(
            &mut writer,
            node_path,
            find,
            replace,
            expected_matches,
            preview,
            expect_name,
            expect_kind,
            expect_hash,
        )?;
        if preview {
            if include_diff {
                print_diff(&exec.before_source, &exec.after_source);
            } else {
                println!(
                    "Diff omitted (--include-diff false) — {} line(s) changed in preview.",
                    exec.changed_added + exec.changed_removed
                );
            }
            println!(
                "✓ edit_node_patch preview (nothing written) — {} occurrence(s) in node {}\n  changed_lines: +{} / -{}\n  validation: {}",
                exec.occurrences,
                exec.node_path,
                exec.changed_added,
                exec.changed_removed,
                exec.validation
            );
            return Ok(());
        }
        if include_diff {
            print_diff(&exec.before_source, &exec.after_source);
        }
        println!(
            "✓ edit_node_patch applied (txn {})\n  node_path: {}\n  new_node_path: {}\n  occurrences: {}\n  changed_lines: +{} / -{}\n  node_hash: {}\n  validation: {}\n  verified: {}",
            exec.transaction_id.clone().unwrap_or_default(),
            exec.node_path,
            exec.new_node_path,
            exec.occurrences,
            exec.changed_added,
            exec.changed_removed,
            exec.node_content_hash,
            exec.validation,
            exec.verified
        );
        if !exec.preexisting_duplicates.is_empty() {
            eprintln!(
                "⚠ PRE-EXISTING duplicate definition(s) in this file (not caused by this patch, not blocking it): {}",
                exec.preexisting_duplicates.join("; ")
            );
        }
        Ok(())
    }
    fn check_node_expectations(
        writer: &GnawTreeWriter,
        target_path: &str,
        expect_name: Option<&str>,
        expect_kind: Option<&str>,
        expect_hash: Option<&str>,
    ) -> Result<()> {
        if expect_name.is_none() && expect_kind.is_none() && expect_hash.is_none() {
            return Ok(());
        }
        writer
            .expect_node_with_hash(target_path, expect_name, expect_kind, expect_hash)
            .map_err(|e| anyhow::anyhow!("stale path: {e}"))
    }
    #[allow(clippy::too_many_arguments)]
    fn handle_rename_symbol(
        file_path: &str,
        node_path: &str,
        new_name: &str,
        recursive: bool,
        preview: bool,
        include_diff: bool,
        expect_name: Option<&str>,
        expect_kind: Option<&str>,
        expect_hash: Option<&str>,
    ) -> Result<()> {
        match crate::core::gnaw_refactor::rename_symbol(
            file_path,
            node_path,
            new_name,
            recursive,
            preview,
            expect_name,
            expect_kind,
            expect_hash,
        ) {
            Ok(res) => {
                let diff_text = if include_diff {
                    res.diff.clone()
                } else {
                    format!(
                        "Diff omitted (--include-diff false) — {} changed line(s).",
                        res.changed_lines.added + res.changed_lines.removed
                    )
                };
                if preview {
                    println!(
                            "rename_symbol preview (nothing written): {} → {} ({} change(s) in {} file(s))\n{}",
                            res.old_name, res.new_name, res.total_changes, res.files_changed, diff_text
                        );
                    return Ok(());
                }
                println!("{diff_text}");
                println!(
                        "✓ rename_symbol applied (txn {})\n  node_path: {}\n  new_node_path: {}\n  node_hash: {}\n  old_name: {}\n  new_name: {}\n  changed_lines: +{} / -{}\n  files_changed: {}\n  total_changes: {}\n  validation: {}\n  verified: {}",
                        res.transaction_id.clone().unwrap_or_default(),
                        res.node_path,
                        res.new_node_path,
                        res.node_hash,
                        res.old_name,
                        res.new_name,
                        res.changed_lines.added,
                        res.changed_lines.removed,
                        res.files_changed,
                        res.total_changes,
                        res.validation,
                        res.verified
                    );
                for change in &res.changes {
                    println!(
                        "  change {}:{} [{}] {} → {}",
                        change.line,
                        change.file,
                        change.change_type,
                        change.old_name,
                        change.new_name
                    );
                }
                Ok(())
            }
            Err(e) => anyhow::bail!("{e}"),
        }
    }
}

/// Cosine below which a satellite hit is called into question.
///
/// ONE owner: this aliases `gnaw_sense::SENSE_ANSWERABLE_COSINE` so the CLI
/// warning and the MCP `answerable` field cannot drift apart (they did — the
/// constant lived only in `cli.rs` and MCP had no warning at all, 2026-11-11).
/// Re-measure before trusting it for another repo or embedder.
#[cfg(any(feature = "ai", test))]
const SENSE_COSINE_WARN: f32 = crate::llm::gnaw_sense::SENSE_ANSWERABLE_COSINE;

/// Confidence for a satellite hit: RAW cosine plus pillar agreement (`Harmony`).
///
/// Returns `(value_to_show, should_warn, reason)`.
///
/// - `adjusted` is an RRF fusion on the 1/(60+rank) scale (≈0.017 at rank 0);
///   comparing it to a cosine threshold made the warning fire on every query
///   (field finding 2026-11-11).
/// - Cosine ALONE cannot separate answerable from unanswerable: in the same
///   day's calibration set a query about something absent from the repo scored
///   0.63, while a true hit on rank 5 scored 0.65.
/// - Pillar DISAGREEMENT is the discriminator: a concept that is not in the
///   repo can still look semantically close, but it has no lexical overlap and
///   no graph neighbour, so the pillars disagree.
/// - No harmony (zoom paths never rerank): fall back to cosine alone, and say
///   so rather than pretending the pillars agreed.
#[cfg(any(feature = "ai", test))]
fn sense_confidence(
    adjusted: f32,
    cosine: Option<f32>,
    harmony: Option<&Harmony>,
) -> (f32, bool, String) {
    let cos = cosine.unwrap_or(adjusted);
    let verdict = harmony.map(|h| h.verdict);
    let disharmonious = matches!(verdict, Some(HarmonyVerdict::Disharmonious));
    let harmonious = matches!(verdict, Some(HarmonyVerdict::Harmonious));

    // Two signals, because one cannot do both jobs. A middling cosine that the
    // pillars AGREE on is trustworthy; a middling cosine the pillars cannot
    // corroborate is exactly the "concept is not in this repo" case (0.62-0.63
    // in the calibration set, where true top hits scored 0.71-0.79).
    let low_cosine = cos < SENSE_COSINE_WARN;
    let warn = disharmonious || (low_cosine && !harmonious);

    let reason = if disharmonious {
        harmony
            .and_then(|h| h.suggestion.clone())
            .unwrap_or_else(|| format!("search channels disagree (best cosine {cos:.2})"))
    } else if warn {
        format!("best cosine {cos:.2} < {SENSE_COSINE_WARN:.2} and the channels do not agree")
    } else {
        String::new()
    };
    (cos, warn, reason)
}

fn print_diff(old: &str, new: &str) {
    let diff = TextDiff::from_lines(old, new);
    println!("\x1b[1m--- Preview of changes ---\x1b[0m");
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Delete => print!("\x1b[31m-{}\x1b[0m", change),
            ChangeTag::Insert => print!("\x1b[32m+{}\x1b[0m", change),
            ChangeTag::Equal => print!(" {}", change),
        };
    }
    println!("\x1b[1m--- End of preview ---\x1b[0m");
}

fn show_hint() {
    // Skip hints if GNAW_NO_HINTS is set
    if std::env::var("GNAW_NO_HINTS").is_ok() {
        return;
    }

    let hints = [
        "Use '-' as content to read from STDIN and avoid shell escaping issues.",
        "Mistake? Use 'gnawtreewriter undo' to revert your last change instantly.",
        "Use 'gnawtreewriter get_skeleton' for a fast overview of large files.",
        "You can target nodes by tag! Run 'gnawtreewriter tag --help' to learn more.",
        "Use 'gnawtreewriter analyze --format summary' for a high-level file overview.",
        "Searching for something? Try 'gnawtreewriter search_nodes' to find code patterns.",
        "Want to see code quality? Try 'gnawtreewriter get_semantic_report' (requires ModernBERT).",
        "Run 'gnawtreewriter doctor' to validate all parsers, backups, and transaction logs.",
        "Set GNAW_VERBOSE=1 to see parser choice, node resolution, and structural changes.",
        "Set GNAW_JSON=1 for machine-readable JSON errors (useful for AI agents).",
    ];

    // Simple pseudo-random selection based on time
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let index = (nanos % hints.len() as u128) as usize;

    eprintln!("\x1b[2m[GnawTip]: {}\x1b[0m", hints[index]);
}

fn list_nodes(
    file_path: &str,
    tree: &TreeNode,
    filter_type: Option<&str>,
    limit: usize,
    offset: usize,
) {
    let mut all_nodes_meta = Vec::new();

    fn collect(n: &TreeNode, filter: Option<&str>, acc: &mut Vec<(String, String, String)>) {
        if filter.is_none() || filter.unwrap() == n.node_type {
            acc.push((
                n.path.clone(),
                n.node_type.clone(),
                n.get_name().unwrap_or_else(|| "unnamed".to_string()),
            ));
        }
        for child in &n.children {
            collect(child, filter, acc);
        }
    }

    collect(tree, filter_type, &mut all_nodes_meta);
    let total_count = all_nodes_meta.len();

    let target_nodes: Vec<_> = all_nodes_meta
        .into_iter()
        .skip(offset)
        .take(limit)
        .collect();

    if target_nodes.is_empty() {
        println!(
            "No nodes found matching criteria (Total: {}, Offset: {})",
            total_count, offset
        );
        return;
    }

    // TRUNCATION MUST BE UNMISSABLE (measured 2026-11-27).
    //
    // GnawRelay reported that a document with 60+ sections listed as a handful.
    // Not a parser bug: `limit` defaults to 100 rows, and a Markdown document
    // expands to ~7 rows per section, so 65 sections became 455 rows and 100 were
    // shown. The header SAID so but printed above the list and scrolled away, which
    // reads as "that is all". A partial listing must never look whole.
    let truncated = total_count > offset + target_nodes.len();
    if offset > 0 || truncated {
        println!(
            "\u{26a0} PARTIAL LISTING: showing {} of {} nodes (offset {}). Raise --limit, or page with --offset {}",
            target_nodes.len(),
            total_count,
            offset,
            offset + target_nodes.len()
        );
    }

    for (path, node_type, name) in &target_nodes {
        println!("  {} [{}] {}", path, node_type, name);
    }

    if truncated {
        println!(
            "\n\u{26a0} {} more node(s) exist. This listing is PARTIAL (next offset {}).",
            total_count - offset - target_nodes.len(),
            offset + target_nodes.len()
        );
    }

    if let Some((path, _, name)) = target_nodes.first() {
        if !path.is_empty() {
            // Don't suggest editing the source_file root directly usually
            println!("\n💡 [GnawTip]: To edit a node (e.g. '{}'), use:", name);
            println!("   gnawtreewriter edit {} {} -", file_path, path);
        }
    }
}

fn resolve_content(
    content: Option<String>,
    source_file: Option<String>,
    unescape_newlines: bool,
) -> Result<String> {
    let mut final_content = if let Some(path) = source_file {
        std::fs::read_to_string(path)?
    } else if let Some(c) = content {
        if c == "-" {
            use std::io::Read;
            let mut buffer = String::new();
            std::io::stdin().read_to_string(&mut buffer)?;
            buffer
        } else if let Some(file_path) = c.strip_prefix('@') {
            // SAFE INJECTION: Read content from a file path starting with @
            std::fs::read_to_string(file_path)
                .with_context(|| format!("Failed to read content from file: {}", file_path))?
        } else {
            c
        }
    } else {
        return Err(anyhow::anyhow!(
            "Either content or --source-file must be provided"
        ));
    };

    if unescape_newlines {
        final_content = final_content.replace(
            "\
", "
",
        );
    }

    Ok(final_content)
}

fn parse_user_timestamp(timestamp: &str) -> Result<chrono::DateTime<chrono::Utc>> {
    use anyhow::Context;
    use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};

    // 1. Try RFC3339 (e.g., "2025-12-27T15:30:00Z" or "2025-12-27T16:30:00+01:00")
    if let Ok(dt) = DateTime::parse_from_rfc3339(timestamp) {
        return Ok(dt.with_timezone(&Utc));
    }

    // 2. Try Naive formats (assume Local time)
    // We try common formats: "YYYY-MM-DD HH:MM:SS" and "YYYY-MM-DDTHH:MM:SS"
    let naive = NaiveDateTime::parse_from_str(timestamp, "%Y-%m-%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(timestamp, "%Y-%m-%dT%H:%M:%S"))
        .context(
            "Invalid timestamp format.
Supported formats:
  - Local time: \"YYYY-MM-DD HH:MM:SS\"
  - RFC3339:    \"YYYY-MM-DDTHH:MM:SSZ\" (or with offset)",
        )?;

    // Convert Local Naive -> UTC
    // Local::from_local_datetime returns a LocalResult (None, Single, or Ambiguous)
    let local_dt = Local.from_local_datetime(&naive).single().ok_or_else(|| {
        anyhow::anyhow!("Ambiguous or invalid local time (e.g. during DST transition)")
    })?;

    Ok(local_dt.with_timezone(&Utc))
}

/// Test-only: every CLI subcommand name, derived from clap itself.
///
/// The parity gate (`tests/mcp_parity.rs`) needs the AUTHORITATIVE surface, not
/// the hand-kept `commands` manifest — that manifest had already drifted to 16
/// missing entries by 2026-11-27, and trusting it is how the gap stayed hidden.
/// `CommandFactory` asks clap, which is the same list a user sees in `--help`.
///
/// `#[doc(hidden)]` + the mcp feature gate: an integration test links the crate
/// as a dependency, where `cfg(test)` is NOT set — so the gate must be the
/// feature, or the parity test cannot see the surface it is supposed to check.
#[cfg(any(test, feature = "mcp"))]
#[doc(hidden)]
pub fn command_names_for_test() -> Vec<String> {
    use clap::CommandFactory;
    Cli::command()
        .get_subcommands()
        .map(|c| c.get_name().to_string())
        .filter(|n| n != "help")
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::transaction_log::OperationType;

    /// Field finding 2026-11-11, twice over. First the warning compared the
    /// RRF display score (~0.017) against a 0.5 COSINE threshold, so it fired on
    /// every query. Then, with the cosine in place, the calibration set showed
    /// cosine alone cannot separate answerable from unanswerable (a concept
    /// absent from the repo scored 0.63; a true hit on rank 5 scored 0.65).
    /// Pillar disagreement is the discriminator — that is what this pins.
    #[test]
    fn confidence_uses_cosine_and_pillar_agreement() {
        use crate::llm::harmony::{harmony, Pillars};

        // Strong cosine, no harmony available (zoom path): no warning.
        let (cos, warn, _) = sense_confidence(0.0167, Some(0.73), None);
        assert_eq!(cos, 0.73);
        assert!(!warn, "a 0.73 cosine must not warn");

        // Weak cosine: warn, and say the number.
        let (_, warn, reason) = sense_confidence(0.0167, Some(0.21), None);
        assert!(warn);
        assert!(
            reason.contains("0.21"),
            "reason should carry the value: {reason}"
        );

        // The negative-control shape: semantic-only agreement (0.63, no lexical,
        // no graph). Harmony reads this as MINOR dissonance, not disharmonious —
        // measured dissonance 0.397 sits between the 0.25 and 0.50 bounds, so
        // my first expectation was wrong. The cosine gate is what catches it:
        // 0.63 < 0.68 and the channels do not agree.
        let semantic_only = harmony(&Pillars {
            semantic: 0.63,
            lexical: Some(0.0),
            graph: Some(0.0),
        });
        assert_eq!(
            semantic_only.verdict,
            HarmonyVerdict::MinorDissonance,
            "precondition: 0.63/0.0/0.0 reads as MINOR, not full, dissonance"
        );
        let (_, warn, reason) = sense_confidence(0.0167, Some(0.63), Some(&semantic_only));
        assert!(
            warn,
            "0.63 with non-agreeing channels must warn — the 'concept is absent' case"
        );
        assert!(!reason.is_empty(), "a warning must carry a reason");

        // Outright disagreement wins at any cosine.
        let outright = harmony(&Pillars {
            semantic: 1.0,
            lexical: Some(0.0),
            graph: Some(0.0),
        });
        assert_eq!(outright.verdict, HarmonyVerdict::Disharmonious);
        let (_, warn, _) = sense_confidence(0.0167, Some(1.0), Some(&outright));
        assert!(warn, "disharmonious channels must warn even at cosine 1.0");

        // Pillars agree: silence even at a middling cosine — harmony rescues.
        let agreeing = harmony(&Pillars {
            semantic: 0.66,
            lexical: Some(0.62),
            graph: Some(0.70),
        });
        assert_eq!(agreeing.verdict, HarmonyVerdict::Harmonious);
        let (_, warn, _) = sense_confidence(0.0167, Some(0.66), Some(&agreeing));
        assert!(
            !warn,
            "agreeing channels at 0.66 must not warn — two signals, not one"
        );
    }

    /// gnawtreewriter.yaml indexing.device parsing — the flag-in-file
    /// mechanism AGENTS.md points agents/devs at (ROADMAP: conservative
    /// default, opt-in GPU).
    #[cfg(feature = "ai")]
    #[test]
    fn config_device_mode_parses() {
        assert_eq!(
            Cli::device_mode_from_config_text("indexing:\n  device: auto\n"),
            Some("auto".to_string())
        );
        assert_eq!(
            Cli::device_mode_from_config_text("indexing:\n  device: cpu\n"),
            Some("cpu".to_string())
        );
        assert_eq!(
            Cli::device_mode_from_config_text("indexing:\n  device: cuda\n"),
            Some("cuda".to_string())
        );
    }

    #[cfg(feature = "ai")]
    #[test]
    fn config_device_mode_absent_or_invalid_is_none() {
        // No file / no setting = conservative default (CPU path).
        assert_eq!(Cli::device_mode_from_config_text(""), None);
        assert_eq!(Cli::device_mode_from_config_text("other: 1\n"), None);
        assert_eq!(
            Cli::device_mode_from_config_text("indexing:\n  nothing: true\n"),
            None
        );
        // Broken YAML must never panic or enable anything.
        assert_eq!(
            Cli::device_mode_from_config_text("indexing: [unclosed\n  :"),
            None
        );
    }

    use anyhow::Result;
    use chrono::Utc;
    use std::collections::HashMap;
    use std::env;
    use std::fs;
    use std::sync::Mutex;
    use tempfile::tempdir;

    static TEST_MUTEX: Mutex<()> = Mutex::new(());

    #[test]
    fn test_handle_restore_cli() -> Result<()> {
        let _guard = TEST_MUTEX.lock().unwrap();
        // Setup a temporary project root and current working directory
        let tmp = tempdir()?;
        let project_root = tmp.path();

        // Create .git directory to mark project root
        fs::create_dir(project_root.join(".git"))?;

        let orig_dir = env::current_dir()?;
        env::set_current_dir(project_root)?;

        // Create a file that will be restored
        let file_path = project_root.join("example.py");
        fs::write(&file_path, "original")?;

        // Create a backup that contains the 'modified' content (simulating a later backup)
        let backup_dir = project_root.join(".gnawtreewriter_backups");
        fs::create_dir_all(&backup_dir)?;
        let backup_file = backup_dir.join("backup_modified.json");
        let backup_json = serde_json::json!({
            "file_path": file_path.to_string_lossy(),
            "timestamp": Utc::now().to_rfc3339(),
            "tree": {},
            "source_code": "modified"
        });
        fs::write(&backup_file, serde_json::to_string_pretty(&backup_json)?)?;

        // Log a transaction that has after_hash matching the 'modified' backup
        let mut tlog = TransactionLog::load(project_root)?;
        let after_hash = crate::core::calculate_content_hash("modified");
        let before_hash = crate::core::calculate_content_hash("original");
        let txn_id = tlog.log_transaction(
            OperationType::Edit,
            file_path.clone(),
            None,
            Some(before_hash),
            Some(after_hash),
            "Edit for test".to_string(),
            HashMap::new(),
        )?;

        // Sanity: file is still the original pre-restore
        assert_eq!(fs::read_to_string(&file_path)?, "original");

        // Preview should not alter the file
        Cli::handle_restore(file_path.to_str().unwrap(), &txn_id, true)?;
        assert_eq!(fs::read_to_string(&file_path)?, "original");

        // Actual restore should replace file content with 'modified'
        Cli::handle_restore(file_path.to_str().unwrap(), &txn_id, false)?;
        assert_eq!(fs::read_to_string(&file_path)?, "modified");

        // Restore original cwd
        env::set_current_dir(orig_dir)?;

        Ok(())
    }

    #[test]
    fn test_quick_replace_preview() -> Result<()> {
        let _guard = TEST_MUTEX.lock().unwrap();
        let tmp = tempdir()?;
        let project_root = tmp.path();

        // Create .git directory to mark project root
        fs::create_dir(project_root.join(".git"))?;

        let orig_dir = std::env::current_dir()?;
        std::env::set_current_dir(project_root)?;

        let file_path = project_root.join("quick_preview.txt");
        fs::write(&file_path, "hello foo world")?;

        // Preview should not apply changes
        Cli::handle_quick_replace(file_path.to_str().unwrap(), "foo", "bar", false, true, None)?;
        assert_eq!(fs::read_to_string(&file_path)?, "hello foo world");

        std::env::set_current_dir(orig_dir)?;
        Ok(())
    }

    #[test]
    fn test_quick_replace_apply() -> Result<()> {
        let _guard = TEST_MUTEX.lock().unwrap();
        let tmp = tempdir()?;
        let project_root = tmp.path();

        // Create .git directory to mark project root
        fs::create_dir(project_root.join(".git"))?;

        let orig_dir = std::env::current_dir()?;
        std::env::set_current_dir(project_root)?;

        let file_path = project_root.join("quick_apply.txt");
        fs::write(&file_path, "hello foo world")?;

        // Apply should change the file, create a backup and log a transaction
        Cli::handle_quick_replace(
            file_path.to_str().unwrap(),
            "foo",
            "bar",
            false,
            false,
            None,
        )?;

        // Verify file content changed
        assert_eq!(fs::read_to_string(&file_path)?, "hello bar world");

        // Verify backup was created and transaction was logged
        let backup_dir = project_root.join(".gnawtreewriter_backups");
        assert!(backup_dir.exists());

        let tlog = TransactionLog::load(project_root)?;
        let history = tlog.get_file_history(&file_path)?;
        assert!(!history.is_empty());

        // Verify a backup directory exists
        let backup_dir = project_root.join(".gnawtreewriter_backups");
        assert!(backup_dir.exists());

        // Verify there's at least one transaction for the file
        let tlog = TransactionLog::load(project_root)?;
        let history = tlog.get_file_history(&file_path)?;
        assert!(!history.is_empty());

        std::env::set_current_dir(orig_dir)?;
        Ok(())
    }

    /// Finding #14: a replace that matches nothing must FAIL LOUDLY —
    /// never report "applied" for zero changed bytes.
    #[test]
    fn test_quick_replace_no_match_fails() -> Result<()> {
        let _guard = TEST_MUTEX.lock().unwrap();
        let tmp = tempdir()?;
        let project_root = tmp.path();
        fs::create_dir(project_root.join(".git"))?;

        let orig_dir = std::env::current_dir()?;
        std::env::set_current_dir(project_root)?;

        let file_path = project_root.join("quick_nomatch.txt");
        fs::write(&file_path, "hello foo world")?;

        let err = Cli::handle_quick_replace(
            file_path.to_str().unwrap(),
            "does-not-exist",
            "whatever",
            false,
            false,
            None,
        )
        .expect_err("no-match replace must fail, not fake success");
        let msg = format!("{:#}", err);
        assert!(msg.contains("search text not found"), "got: {}", msg);
        assert!(
            msg.contains("re-read"),
            "must guide to next step, got: {}",
            msg
        );

        // Zero bytes were written.
        assert_eq!(fs::read_to_string(&file_path)?, "hello foo world");
        // And preview mode must fail the same way (no silent empty diff).
        Cli::handle_quick_replace(
            file_path.to_str().unwrap(),
            "does-not-exist",
            "whatever",
            false,
            true,
            None,
        )
        .expect_err("no-match preview must also fail");

        std::env::set_current_dir(orig_dir)?;
        Ok(())
    }

    /// Finding #14, second branch: replacement identical to search = 0 bytes.
    #[test]
    fn test_quick_replace_identical_fails() -> Result<()> {
        let _guard = TEST_MUTEX.lock().unwrap();
        let tmp = tempdir()?;
        let project_root = tmp.path();
        fs::create_dir(project_root.join(".git"))?;

        let orig_dir = std::env::current_dir()?;
        std::env::set_current_dir(project_root)?;

        let file_path = project_root.join("quick_identical.txt");
        fs::write(&file_path, "hello foo world")?;

        let err = Cli::handle_quick_replace(
            file_path.to_str().unwrap(),
            "foo",
            "foo",
            false,
            false,
            None,
        )
        .expect_err("identical replacement must fail");
        assert!(format!("{:#}", err).contains("identical"));
        assert_eq!(fs::read_to_string(&file_path)?, "hello foo world");

        std::env::set_current_dir(orig_dir)?;
        Ok(())
    }

    /// Triage 2026-10-31 (T1): --after is a REGEX; an anchor that matches no
    /// line (e.g. unescaped `## [Unreleased]` — brackets form a character
    /// class) must FAIL loudly. Never "✓ applied: 0 insertion(s)" with zero
    /// bytes written, and no no-op transaction.
    #[test]
    fn test_quick_insert_no_match_fails() -> Result<()> {
        let _guard = TEST_MUTEX.lock().unwrap();
        let tmp = tempdir()?;
        let project_root = tmp.path();
        fs::create_dir(project_root.join(".git"))?;

        let orig_dir = std::env::current_dir()?;
        std::env::set_current_dir(project_root)?;

        let file_path = project_root.join("CHANGELOG.md");
        let original = "# Changelog\n\n## [Unreleased]\n\n## [0.9.0]\n- old\n";
        fs::write(&file_path, original)?;

        let err = Cli::handle_quick_insert(
            file_path.to_str().unwrap(),
            "## [Unreleased]", // regex char class — matches no line in the file
            None,
            "### Fixed\n- new fix\n",
            false,
            false,
            false,
        )
        .expect_err("0 insertions must fail, not fake success");
        let msg = format!("{:#}", err);
        assert!(msg.contains("0 insertions"), "got: {}", msg);
        assert!(msg.contains("NOTHING was written"), "got: {}", msg);
        assert!(
            msg.contains("REGULAR EXPRESSION"),
            "must guide about the regex semantics, got: {}",
            msg
        );

        // Zero bytes were written.
        assert_eq!(fs::read_to_string(&file_path)?, original);

        // Happy-path control: escaped regex anchor inserts exactly once.
        Cli::handle_quick_insert(
            file_path.to_str().unwrap(),
            "^## \\[Unreleased\\]$",
            None,
            "### Fixed\n- new fix\n",
            false,
            false,
            false,
        )?;
        let after = fs::read_to_string(&file_path)?;
        assert!(
            after.contains("### Fixed"),
            "insert must land with escaped anchor, got: {}",
            after
        );
        assert_eq!(
            after.matches("### Fixed").count(),
            1,
            "exactly one insertion expected, got: {}",
            after
        );

        std::env::set_current_dir(orig_dir)?;
        Ok(())
    }

    /// T3 (2026-10-06 entry, fixed 2026-10-31): `undo --preview` must exist
    /// in the CLI and must NOT change anything — same peek_undo-based core
    /// as the MCP undo preview. CLI and MCP must not diverge.
    #[test]
    fn test_undo_preview_writes_nothing() -> Result<()> {
        let _guard = TEST_MUTEX.lock().unwrap();
        let tmp = tempdir()?;
        let project_root = tmp.path();
        fs::create_dir(project_root.join(".git"))?;

        let orig_dir = std::env::current_dir()?;
        std::env::set_current_dir(project_root)?;

        let file_path = project_root.join("undo_preview.txt");
        fs::write(&file_path, "hello foo world\n")?;

        // A real, undoable change (backup + transaction via quick-replace).
        Cli::handle_quick_replace(
            file_path.to_str().unwrap(),
            "foo",
            "bar",
            false,
            false,
            None,
        )?;
        let after_edit = fs::read_to_string(&file_path)?;
        assert_eq!(after_edit, "hello bar world\n");

        // Preview: must be Ok(()) and must leave the file untouched.
        Cli::handle_undo(1, true, false)?;
        assert_eq!(
            fs::read_to_string(&file_path)?,
            after_edit,
            "preview must not revert or modify the file"
        );

        // The real undo (no preview) then reverts — proving the preview
        // consumed nothing from the undo stack.
        Cli::handle_undo(1, false, false)?;
        assert_eq!(
            fs::read_to_string(&file_path)?,
            "hello foo world\n",
            "real undo must still work after a preview"
        );

        std::env::set_current_dir(orig_dir)?;
        Ok(())
    }
}
