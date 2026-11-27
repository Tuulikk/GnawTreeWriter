# MCP <-> CLI parity inventory.
#
# Reads the three sources of truth that already exist in the repo:
#   1. clap's own command list   (`gnawtreewriter --help` Commands section)
#   2. the `commands` registry   (`gnawtreewriter commands --json`), which also
#      carries the gtw_* tool id and the write/read classification
#   3. the live MCP tool list    (JSON-RPC tools/list against the built binary)
#
# and reports, for every CLI command, whether an MCP tool exists and — when the
# names differ — which one. Names are matched through an explicit alias table
# (the tool ids are historical, e.g. edit->edit_node), so a divergence is never
# hidden behind a fuzzy guess.
import json
import re
import subprocess
import sys

BIN = sys.argv[1] if len(sys.argv) > 1 else "/home/tuulikk/.cargo/builds/debug/gnawtreewriter"

# CLI command name -> MCP tool name. Every entry is a deliberate decision,
# not a heuristic: `None` means "no MCP equivalent exists".
ALIASES = {
    "analyze": "analyze",
    "list": "list_nodes",
    "show": "read_node",
    "skeleton": "get_skeleton",
    "search": "search_nodes",
    "nodes": "list_nodes",
    "edit": "edit_node",
    "insert": "insert_node",
    "move": "move_node",
    "batch": "batch",
    "undo": "undo",
    "doctor": "doctor",
    "history": "history",
    "stats": "stats",
    "lint": "lint",
    "validate": "validate",
    "sense": "sense",
    "semantic-edit": "semantic_edit",
    "sense-insert": "semantic_insert",
    "explain": "explain",
    "summarize": "summarize",
    "investigate": "investigate",
    "explore": "explore",
    "pack": "pack",
    "curate": "curate",
    "compress": "compress",
    "scaffold": "scaffold",
    "code-index": "code_index",
    "claim-scan": "claim_scan",
    "island-scan": "island_scan",
    "describe": "describe",
    "describe-queue": "describe_queue",
    "claims": "claims",
    "semantic-report": "get_semantic_report",
    "diff-to-batch": None,
    "quick-replace": None,
    "quick-insert": None,
    "rename": None,
    "delete": None,
    "clone": None,
    "redo": None,
    "restore": None,
    "restore-project": None,
    "restore-session": None,
    "restore-files": None,
    "head": None,
    "heal": "heal",
    "session-start": None,
    "tag": None,
    "rules": None,
    "ai": None,
    "alf": None,
    "mcp": None,
    "version": None,
    "commands": None,
    "examples": None,
    "wizard": None,
    "capabilities": None,
    "blueprint": None,
    "debug-hash": None,
    "add-component": None,
    "add-property": None,
    "gnaw-find": None,
    "gnaw-inspect": None,
    "gnaw-blast": None,
    "gnaw-diff": "diff",
    "gnaw-graph": None,
    "gnaw-refactor": None,
    "guide": "guide",
    "save-state": "save_state",
    "diff-since": "diff_since",
    "index-entities": "index_entities",
    "index-relations": "index_relations",
    "index-project": "index_project",
    "preview-edit": "preview_edit",
    "edit-ask": "edit_ask",
    "add-rule": "add_rule",
}


def clap_commands():
    p = subprocess.run([BIN, "--help"], capture_output=True, text=True, timeout=60)
    out, grab = [], False
    for line in p.stdout.splitlines():
        if line.startswith("Commands:"):
            grab = True
            continue
        if grab and (line.startswith("Options:") or (line and not line.startswith(" "))):
            break
        if grab:
            m = re.match(r"^  ([a-z][a-z0-9-]*)", line)
            if m:
                out.append(m.group(1))
    return out


def registry():
    p = subprocess.run([BIN, "commands", "--json"], capture_output=True,
                       text=True, timeout=60)
    try:
        rows = json.loads(p.stdout)
    except json.JSONDecodeError:
        return {}
    return {r["name"]: r for r in rows if isinstance(r, dict) and "name" in r}


def mcp_tools():
    msgs = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize",
         "params": {"protocolVersion": "2024-11-05", "capabilities": {},
                    "clientInfo": {"name": "parity", "version": "1"}}},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
    ]
    p = subprocess.run([BIN, "mcp", "stdio"],
                       input="\n".join(json.dumps(m) for m in msgs) + "\n",
                       capture_output=True, text=True, timeout=180)
    for line in p.stdout.splitlines():
        if not line.strip():
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        res = obj.get("result") or {}
        if isinstance(res, dict) and "tools" in res:
            return {t["name"] for t in res["tools"]}
    return set()


def main():
    cli = clap_commands()
    reg = registry()
    mcp = mcp_tools()

    print(f"# CLI commands (clap):      {len(cli)}")
    print(f"# commands registry rows:   {len(reg)}")
    print(f"# MCP tools (tools/list):   {len(mcp)}")
    print()

    covered, missing, unknown = [], [], []
    for name in sorted(cli):
        target = ALIASES.get(name, "__unmapped__")
        if target == "__unmapped__":
            unknown.append(name)
        elif target is None:
            missing.append(name)
        elif target in mcp:
            covered.append((name, target))
        else:
            missing.append(f"{name} (alias {target} NOT in tools/list)")

    print(f"## Covered by MCP ({len(covered)}):")
    for a, b in covered:
        print(f"  {a:22s} -> {b}")

    print(f"\n## CLI commands with NO MCP tool ({len([m for m in missing])}):")
    for m in missing:
        row = reg.get(m.split(" (")[0], {})
        w = "write" if row.get("write") else "read "
        print(f"  {w}  {m}")

    if unknown:
        print(f"\n## Unmapped names — fix the ALIASES table ({len(unknown)}):")
        for u in unknown:
            print(f"  {u}")

    print(f"\n## MCP tools with no CLI command ({len(mcp)} listed):")
    cli_set = set(cli)
    for t in sorted(mcp):
        if t not in ALIASES.values():
            print(f"  {t}")

    # Registry completeness: the `commands` registry is hand-maintained, so it
    # must be checked against clap itself (silent drift is the bug we are here
    # to kill).
    reg_only = sorted(set(reg) - cli_set)
    cli_only = sorted(cli_set - set(reg))
    print(f"\n## Registry drift")
    print(f"  in registry, not in clap: {reg_only or 'none'}")
    print(f"  in clap, not in registry: {cli_only or 'none'}")


if __name__ == "__main__":
    main()
