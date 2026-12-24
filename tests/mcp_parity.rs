// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! CLI ↔ MCP parity gate (owner directive 2026-11-27).
//!
//! WHY THIS TEST EXISTS: `tests/mcp_integration.rs` already checks that every
//! MCP tool is *well-formed* (unique name, description ≥ 100 chars, honest
//! schema). It never checked that a CLI capability has an MCP counterpart, so
//! 32 CLI commands could — and did — lack an MCP tool while every gate stayed
//! green. The 2026-10-05 "MCP parity complete" claim covered six priority tools,
//! not the surface, and nothing caught the difference.
//!
//! The whole file is gated on `feature = "mcp"`: it compares a surface
//! (`gnawtreewriter::mcp`) that does not exist without that feature, and the
//! no-default-features CI leg exists to prove the crate builds WITHOUT it.
//!
//! WHAT IT PINS:
//!   1. Every CLI command is classified: covered by an MCP tool, deliberately
//!      exempt (with a written reason), or MISSING (a failure).
//!   2. The classification table below names a real MCP tool for every
//!      "covered" entry — the test resolves it against `tools/list`, so a
//!      rename on either side breaks the build instead of drifting.
//!   3. `tool_definitions()` and the dispatch `match name` agree in BOTH
//!      directions: a schema without an arm is undiscoverable-but-advertised,
//!      an arm without a schema is callable-but-invisible.
//!
//! The table is the contract. Adding a CLI command without deciding its MCP
//! story fails the test on purpose — that decision is the whole point.

#![cfg(feature = "mcp")]

use std::collections::{BTreeMap, BTreeSet};

/// How a CLI command maps to the MCP surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Parity {
    /// An MCP tool with this name exists and is dispatched.
    Mcp(&'static str),
    /// Deliberately not exposed over MCP, for the stated reason.
    Exempt(&'static str),
}

fn parity_table() -> BTreeMap<&'static str, Parity> {
    use Parity::{Exempt, Mcp};
    let mut m = BTreeMap::new();

    // --- Covered: the MCP name is the tool an agent actually calls -----------
    m.insert("analyze", Mcp("analyze"));
    m.insert("list", Mcp("list_nodes"));
    m.insert("show", Mcp("read_node"));
    m.insert("skeleton", Mcp("get_skeleton"));
    m.insert("search", Mcp("search_nodes"));
    m.insert("edit", Mcp("edit_node"));
    m.insert("edit-node-patch", Mcp("edit_node_patch"));
    m.insert("rename-symbol", Mcp("rename_symbol"));
    m.insert("insert", Mcp("insert_node"));
    m.insert("move", Mcp("move_node"));
    m.insert("batch", Mcp("batch"));
    m.insert("undo", Mcp("undo"));
    m.insert("quick-replace", Mcp("quick_replace"));
    m.insert("quick-insert", Mcp("quick_insert"));
    m.insert("delete", Mcp("delete_node"));
    m.insert("redo", Mcp("redo"));
    m.insert("doctor", Mcp("doctor"));
    // `daemons` inspects THIS MACHINE's running MCP processes (/proc), not a
    // project. Exposing it over MCP would ask a model to decide about process
    // termination from inside the process being inspected — and intervention is
    // deliberately a human decision (owner directive 2026-11-27). The script
    // `daemon-hygiene.sh` consumes the CLI's verdict; that is the intended seam.
    m.insert(
        "daemons",
        Exempt("machine-scoped process observation; intervention is a human decision"),
    );
    // `status` and `doctor` answer the same question ("is GTW alive and sane?")
    // from two angles; MCP exposes the one that diagnoses rather than reports.
    m.insert(
        "status",
        Exempt("liveness summary; `doctor` is the MCP diagnostic with real checks"),
    );
    m.insert("history", Mcp("history"));
    m.insert("stats", Mcp("stats"));
    m.insert("lint", Mcp("lint"));
    m.insert("validate", Mcp("validate"));
    m.insert("sense", Mcp("sense"));
    m.insert("semantic-edit", Mcp("semantic_edit"));
    m.insert("sense-insert", Mcp("semantic_insert"));
    m.insert("explain", Mcp("explain"));
    m.insert("summarize", Mcp("summarize"));
    m.insert("investigate", Mcp("investigate"));
    m.insert("explore", Mcp("explore"));
    m.insert("pack", Mcp("pack"));
    m.insert("curate", Mcp("curate"));
    m.insert("compress", Mcp("compress"));
    m.insert("scaffold", Mcp("scaffold"));
    m.insert("heal", Mcp("heal"));
    m.insert("code-index", Mcp("code_index"));
    m.insert("brief", Mcp("brief"));
    m.insert("claim-scan", Mcp("claim_scan"));
    m.insert("island-scan", Mcp("island_scan"));
    m.insert("describe", Mcp("describe"));
    m.insert("describe-queue", Mcp("describe_queue"));
    m.insert("claims", Mcp("claims"));
    m.insert("semantic-report", Mcp("get_semantic_report"));
    m.insert("gnaw-diff", Mcp("diff"));

    // --- Exempt: no MCP tool, and here is why --------------------------------
    m.insert(
        "mcp",
        Exempt("manages the MCP server itself — exposing it over MCP is circular"),
    );
    m.insert(
        "version",
        Exempt("build identity; every MCP answer already carries build staleness"),
    );
    m.insert(
        "commands",
        Exempt("introspection of the CLI surface — the parity test IS its MCP-side check"),
    );
    m.insert(
        "capabilities",
        Exempt("model-capability table; read-only metadata, no action to take"),
    );
    m.insert(
        "examples",
        Exempt("discovery text; `guide` covers this over MCP"),
    );
    m.insert(
        "wizard",
        Exempt("interactive terminal prompt — no agent use case"),
    );
    // `help` is clap's built-in subcommand, not ours; it is filtered out of the
    // clap-derived list. The mapping is kept here so the intent stays visible:
    // `guide` IS the MCP-side equivalent (situation → tool).
    m.insert(
        "help",
        Exempt("`guide` is the MCP-side equivalent (situation → tool)"),
    );
    m.insert(
        "ai",
        Exempt("model setup/index administration; `index_project` covers the agent need"),
    );
    m.insert(
        "alf",
        Exempt("agentic logging of CLI sessions; nothing to invoke remotely"),
    );
    m.insert(
        "rules",
        Exempt("reads lint rule config; `add_rule` writes, `lint` runs"),
    );
    m.insert(
        "debug-hash",
        Exempt("developer diagnostic for the hash scheme"),
    );
    m.insert(
        "blueprint",
        Exempt("project blueprint render; `pack`/`curate` cover context"),
    );
    m.insert(
        "session-start",
        Exempt("transaction-log session bookkeeping, implicit in writes"),
    );
    m.insert(
        "gnaw-graph",
        Exempt("graph rendering to a file — an output format, not a query"),
    );
    m.insert(
        "gnaw-inspect",
        Exempt("covered by code_index impact/touches + gnaw-blast next"),
    );
    m.insert(
        "gnaw-blast",
        Exempt("impact without the store; code_index impact is the MCP path"),
    );
    m.insert(
        "gnaw-find",
        Exempt("AST search across files; code_index items is the MCP path"),
    );
    m.insert(
        "head",
        Exempt("journal projection; not yet exposed — tracked in the inventory"),
    );
    m.insert("tag", Exempt("named node references; no MCP consumer yet"));
    m.insert(
        "clone",
        Exempt("structure clone; no MCP tool yet — tracked in the inventory"),
    );
    m.insert(
        "rename",
        Exempt("stub pointing at gnaw-refactor; must not be exposed as-is"),
    );
    m.insert(
        "restore",
        Exempt("targeted restore; `undo` covers the common case — tracked"),
    );
    m.insert(
        "restore-project",
        Exempt("project-wide restore; needs the stale-build guard — tracked"),
    );
    m.insert(
        "restore-session",
        Exempt("session restore; same guard question — tracked"),
    );
    m.insert(
        "restore-files",
        Exempt("timestamp restore; same guard question — tracked"),
    );
    m.insert(
        "diff-to-batch",
        Exempt("diff → batch conversion; batch itself is exposed"),
    );
    m.insert(
        "gnaw-refactor",
        Exempt("rename/extract/move; core exists, MCP arm pending — tracked"),
    );
    m.insert(
        "add-component",
        Exempt("QML-specific; narrow domain, no agent demand"),
    );
    m.insert(
        "add-property",
        Exempt("QML-specific; narrow domain, no agent demand"),
    );

    m
}

/// The MCP tool names the server actually advertises, from the live registry.
fn mcp_tool_names() -> BTreeSet<String> {
    let defs = gnawtreewriter::mcp::tool_definitions_for_test();
    defs.iter()
        .filter_map(|t| t.get("name").and_then(|n| n.as_str()))
        .map(str::to_string)
        .collect()
}

/// The names the dispatcher answers, read from the source so a missing arm is a
/// test failure rather than a runtime "Unknown tool".
fn dispatched_names() -> BTreeSet<String> {
    gnawtreewriter::mcp::dispatched_tool_names_for_test()
}

#[test]
fn every_cli_command_has_a_decided_mcp_story() {
    // `Cli::command()` builds the whole clap tree (69 subcommands with args) —
    // deep enough to overflow the default test-thread stack. Run it on a thread
    // with room, so the gate measures the surface instead of the stack.
    let cli_commands = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(gnawtreewriter::cli::command_names_for_test)
        .expect("spawn clap-introspection thread")
        .join()
        .expect("clap introspection must not panic");

    let table = parity_table();

    let undecided: Vec<&String> = cli_commands
        .iter()
        .filter(|c| !table.contains_key(c.as_str()))
        .collect();
    assert!(
        undecided.is_empty(),
        "CLI commands with no MCP decision — add them to the parity table \
         (Mcp(\"tool\") or Exempt(\"reason\")): {undecided:?}"
    );

    let stale: Vec<&&str> = table
        .keys()
        // `help` is clap's own subcommand: it is intentionally filtered out of
        // the clap-derived list, so it must not be reported as stale.
        .filter(|k| **k != "help")
        .filter(|k| !cli_commands.iter().any(|c| c == *k))
        .collect();
    assert!(
        stale.is_empty(),
        "the parity table names CLI commands that no longer exist: {stale:?}"
    );
}

#[test]
fn every_covered_command_resolves_to_a_real_mcp_tool() {
    let tools = mcp_tool_names();
    let dispatched = dispatched_names();

    let mut broken = Vec::new();
    for (cli, parity) in parity_table() {
        if let Parity::Mcp(tool) = parity {
            if !tools.contains(tool) {
                broken.push(format!("{cli} -> {tool} (not in tools/list)"));
            } else if !dispatched.contains(tool) {
                broken.push(format!("{cli} -> {tool} (advertised but not dispatched)"));
            }
        }
    }
    assert!(
        broken.is_empty(),
        "commands mapped to an MCP tool that is not both advertised and callable: {broken:?}"
    );
}

#[test]
fn schema_and_dispatch_agree_in_both_directions() {
    let tools = mcp_tool_names();
    let dispatched = dispatched_names();

    let advertised_unreachable: Vec<&String> = tools.difference(&dispatched).collect();
    assert!(
        advertised_unreachable.is_empty(),
        "tools advertised in tools/list with no dispatch arm (an agent would get \
         'Unknown tool'): {advertised_unreachable:?}"
    );

    let callable_invisible: Vec<&String> = dispatched.difference(&tools).collect();
    assert!(
        callable_invisible.is_empty(),
        "tools with a dispatch arm but no schema (callable but undiscoverable): \
         {callable_invisible:?}"
    );
}

#[test]
fn the_parity_table_never_maps_two_commands_onto_a_tool_the_wrong_way() {
    // A tool may serve several CLI commands (list/nodes both -> list_nodes),
    // but every Mcp(...) target must be spelled exactly like a real tool — no
    // silent near-miss such as "quick-replace" vs "quick_replace".
    let tools = mcp_tool_names();
    for (cli, parity) in parity_table() {
        if let Parity::Mcp(tool) = parity {
            assert!(
                tools.contains(tool),
                "parity entry {cli} -> {tool} is not an exact tool name"
            );
            assert!(
                !tool.contains('-'),
                "MCP tool names use underscores; {cli} -> {tool} looks like a CLI name"
            );
        }
    }
}
