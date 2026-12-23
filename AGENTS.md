# Contributing to GnawTreeWriter as an AI Agent

**Guide for AI agents contributing to the GnawTreeWriter project through dogfooding**

Version: 2.7 | Last Updated: 2026-11-21

---

## 🚨 THE MUSTS (binding — not advice)

Written for models that are **better at building than at checking**, and that
become less observant the longer the session goes. Every rule has a
**command** that proves it. **A claim without the command's output is not
a result.**

| # | Must | Proof |
|---|---|---|
| **M1** | Verify every write before the next step | `git diff --stat` + `cargo check` (or `validate <file>`) |
| **M2** | Never `sed -i`, `python`, `dd`, `tee` on project files | — (forbidden; use GTW, otherwise `editor`) |
| **M3** | Never `git checkout`/`git restore` of GTW edits | `undo`, `undo --files`, `restore-project --preview` |
| **M4** | "Done" requires a green whole | `scripts/commit-build.sh` → **`RESULT ok`** as the last line (quote it) |
| **M5** | A gate you did not run is not a gate | `clippy --all-targets -- -D warnings`, `code-index . --check`, `pack-skill.sh --check` |
| **M6** | A bug report requires **two** observations | rerun the command, read the **whole** answer, compare with `--help` |
| **M7** | New numbers need an owner + denominator | two percentages about the same thing = bug, not nuance |
| **M8** | A generated file must not cite its own creation rev | stamp content (body-hash), not `git rev` |
| **M9** | `heal` fixes **balance**, not **structure** | prove structure with `cargo check`, not with `heal` |
| **M10** | A saved patch is not a valid patch | `git apply --check` **and** the file parses afterwards |
| **M11** | Long session = fading observation; memory is not a source | reread `git status`, `git diff`, the latest test log, `uppslag.md` |
| **M12** | Measure the surface before you touch it | `--help`, `doctor`, the repo's test suite (hermetic fixtures). Probes are written as real tests — never as files or workspaces in temp areas (common rule core rule 2–3; Motor2 §57.1) |
| **M13** | The entire state of the repo is ours to own — including uncommitted work from earlier sessions | encountered changes are investigated (diff, mtimes, `history`), proven coherent (build + test) and committed with honest provenance — or documented with justification in `uppslag.md`; "someone else's WIP" is not a disposition |
| **M14** | A tool nobody uses, or that does not **read problems**, is not done | prove both: a **trigger** (CI gate, agent pointer, session default) AND that it **catches the class it intends to catch** (run it on known bad input); plus that **the default surface cannot be empty** — 0 hits that look healthy is a bug, not a result |

**Concrete failures these rules exist for** (do not imitate the pattern):
- *"`insert` ignores the position"* — wrong: `0` is the **first child**, not the root.
  The error was a single grep on the first `+` line in the diff. (M6)
- *"GTW cannot create files"* — wrong: `scaffold` existed all along. (M6, M12)
- *"13 % vs 10,2 % — the graph's resolver is broken"* — wrong: different denominators, same
  graph. (M7)
- *"the patch applies, so it is valid"* — wrong: hunk 3 landed inside a raw
  string; 161 lines of Rust ended up in a string literal. (M10)
- *"`heal` says the file is healthy"* — wrong: five functions were nested inside
  `git()` with balanced braces. (M9)
- *"Someone else's WIP — not mine to touch"* — wrong: 855 lines of uncommitted work
  in two waves were classified as foreign and left undone; it blocked
  the release build's dirty gate and was untraceable if it was hedged away.
  Disposition (investigate → prove → commit) is the active agent's responsibility,
  always. (M13)
- *"claim_scan is done — it was built, tested, installed"* — wrong: its
  default surface (`src/lib.rs`, `src/main.rs`) existed but had zero doc lines →
  **0 sources, 0 hits, looked healthy**; and `--files` did not take multiple values.
  The clarity requirement is not "it exists" but "it is used AND reads problems":
  gate in CI + proven catch on known bad input + non-empty default.
  (M14, 2026-11-19)

### Definition of done — state it point by point before you say done

1. `cargo fmt` run; `clippy --all-targets -- -D warnings` clean
2. tests green — **state the count**
3. behavior proven on **both** surfaces (CLI **and** MCP), or say why not
4. `code-index . --check` green
5. `git status` clean and pushed
6. `uppslag.md`/`CHANGELOG` says what is undone or provisional

> M1–M13 apply **even** when you are tired and the context is long — especially then.
> Under ~300k tokens models lose observation first and self-confidence
> last: that is where M11 saves the session.

---

## ⚡ Quick Rule for AI Agents: Use GnawTreeWriter to edit this repo

**Default to GnawTreeWriter for code edits. Text-replace tools (`sed`, `replace`, `write_file`) are fallback only.**

This is the GnawTreeWriter repository. The tool is available to you — use it to
edit the codebase, the way it is meant to be used.

### Decision rule
| Situation | Use |
|---|---|
| Editing a function, struct, class, or named code block | **GnawTreeWriter** (AST edit) |
| Inserting a new node at a structural position | **GnawTreeWriter** (insert) |
| Renaming / refactoring within a file | **GnawTreeWriter** |
| Reading a specific block without dumping the file | **GnawTreeWriter** (read_node / skeleton) |
| Multi-file coordinated change | **GnawTreeWriter** (batch) |
| Editing a parsed doc (README, CHANGELOG, other .md — sections are addressable by their heading text) | **GnawTreeWriter** — same tools: `locate` by heading → `edit_node`, `move_node` to reorder |
| Comments-only tweak inside a code file, or throwaway prose | text tools are fine |
| File type not in the supported list | text tools are fine |
| AST edit failed twice with corrected input | fall back to text tools |

### How to reach the tool
- **Before the first code edit:** choose the edit path below now. Building
  `code-index.md` is indexing, not a substitute for editing code with GTW.
- **In OpenCode 2.x (Code Mode — the primary path)**: MCP tools are reachable
  ONLY via the `execute` tool. Discover with
  `search({ namespace: "gnawtreewriter" })`, call with
  `await tools.gnawtreewriter.<tool>({ ...args })` — group discovery,
  reading and preview in one `execute` call, then inspect the preview
  before a separate write call. Content passes as
  native JS strings: no shell-escaping traps on this path. Direct
  `gnawtreewriter_*` tool calls do not exist any more (since 2026-10-15).
  Full recipe + fallbacks: the `gnawtreewriter` skill and
  `~/.config/opencode/instructions/gnawtreewriter.md`.
- **In Crush**: `AGENTS.md` is the entry point that always works (Crush reads it
  as project context). The `gnawtreewriter-crush.skill` package is **generated**
  from `SKILL.md` by `scripts/pack-skill.sh` — never edit it by hand; run
  `scripts/pack-skill.sh --check` to prove it is not stale.
- **In Cline**: MCP tools surface as **native tools** named
  `gnawtreewriter__<tool>` (double underscore — `gnawtreewriter__analyze`,
  `gnawtreewriter__edit_node`, …), and Cline loads this repo's `SKILL.md`
  through its `skills` tool. The calling convention is a **direct tool call**,
  not `execute` + `tools.gnawtreewriter.*`. See the host matrix in `SKILL.md`.
- **In Codex**: use GTW MCP if its tools are present in the current tool
  catalog. If they are absent, use the `gnawtreewriter` CLI for the same
  analyze → preview → edit sequence. Do not spend the task building the code
  index merely because the MCP namespace is absent.
- **In VSCode / Copilot Chat**: MCP tools prefixed `mcp_gnawtreewrite_*`
  (`edit_node`, `semantic_edit`, `insert_node`, `batch`, `preview_edit`, `compress`, `pack`, `curate`, ...).
- **In a terminal / CLI agent**: the `gnawtreewriter` binary
  (`gnawtreewriter edit <file> <path> -`, `gnawtreewriter batch <spec.json>`, ...).

For the first OpenCode code edit, call `execute` with a native JS string and
preview before writing:

```js
const nodes = await tools.gnawtreewriter.search_nodes({ file_path: "src/cli.rs", pattern: "target_name" });
// Choose the exact path from nodes and supply the complete replacement code.
const node_path = "<path from nodes>";
const replacement = "<complete replacement node>";
const before = await tools.gnawtreewriter.read_node({ file_path: "src/cli.rs", node_path });
const preview = await tools.gnawtreewriter.preview_edit({ file_path: "src/cli.rs", node_path, content: replacement });
// Review preview, then call edit_node with the same file_path, node_path and content.
```

If the namespace is missing, use the CLI immediately and record the MCP
availability issue. After any write, re-read the node or inspect `git diff`.

### 🧠 Lessons from agent sessions (read this — it is expensive info)

These are non-obvious facts that have caused real problems during
sessions. They apply regardless of which tool you use.

0. **The span contract is binding: `docs/SPAN_CONTRACT.md`.** A node's text is
   its CONTENT; trailing blank lines are BOUNDARY to the next node. Therefore
   `read_node`/`show` exclude them (so `read_node → quick_replace` does not eat
   the separator) while `show_node_raw` keeps them (for reinsertion — a trimmed
   block glues headings together). The same question determines `insert_node`'s
   `position`: `len+1` means APPEND for Motor2, so the last two slots are
   unreachable by diligence. **Read the document before you change a boundary** —
   the contract exists so two operations do not disagree about where a node ends.

1. **ALWAYS verify GTW writes afterwards** (grep/reread the node).
   `quick-replace` once reported "✓ applied" without changing a single byte
   (finding #14 — the guard is now in the binary, but the habit is policy: an
   unverified "success" led to a whole session of incorrectly diagnosed bugs).
2. **`quick-replace` replaces ALL occurrences per call** — NEVER loop a
   replacement set where the new text contains the old
   (becomes an exponential duplicate explosion: 336 lines in minutes). And
   arguments beginning with `-` require a `--` separator
   (`quick-replace FILE -- '-search' 'replace'`).
3. **Source code ≠ installed binary.** After code changes, the PATH's
   `gnawtreewriter` is often old (new flag → "unrecognized subcommand",
   fixes missing). Rebuild: `scripts/build-gpu.sh` (GPU, podman) or
   `cargo install --path . --features ai,mcp`. Check with
   `gnawtreewriter --version` against `Cargo.toml`. Debug bin:
   `$CARGO_TARGET_DIR/debug/gnawtreewriter`.
   **One command is enough: `scripts/commit-build.sh "<msg>"`** — commit → test →
   build → install → asks about reap, and ends with `RESULT ok` /
   `RESULT fail:<step>` (machine-readable). **Agent contract:** commit yourself
   and then run `scripts/commit-build.sh --skip-commit` (generated `code-index.md`
   does not count as dirty), and **never run `GTW_REAP=yes` in the middle of a
   session** — it kills your own MCP connection and the client does not reconnect
   by itself (measured 2026-11-10).
4. **MCP daemons live on** with the binary they started with — they are owned by
   the background service/client tool, not by the session (see the OpenCode
   2.x section below). Symptom: "old behavior despite a new version".
   Check: `readlink /proc/<pid>/exe` → `(deleted)` = stale.
   **Tool: `scripts/daemon-hygiene.sh`** lists pid/age/cwd/`(deleted)`/RSS;
   `scripts/daemon-hygiene.sh reap --older-than 60 --yes` kills the stale ones.
   **Dry-run is the default** on purpose: your own client's daemon looks the same,
   and killing it disconnects the session's MCP — measured 2026-11-10, it did not
   come back by itself ("MCP server is not connected"). Reap preferably between
   sessions. (Eight daemons in 95–285 minutes were running the same dead binary
   that day.)
5. **The feature matrix:** `default` AND `mamba` both have `ai` on (the flag was
   called `modernbert` before 2026-11-11 — it gates the whole AI stack, not one
   model). cfg holes outside `ai` are visible ONLY in
   `cargo check --no-default-features --all-targets` (CI runs it;
   run it locally if you touched `#[cfg]`/commands). LLM paths require
   `--features mamba`. Which features require a model at all:
   `gnawtreewriter capabilities`.
6. **Integration tests MUST be hermetic.** Never operate on
   repo-root state (transaction log/git roots): CI checkouts have
   gitignored logs, and locally it corrupted the test's own repo (what
   looked like a "resurrection bug" was just a test replaying
   transactions). Recipe: `tempfile::tempdir()` + `.git` marker, or
   `serve_with_shutdown_root(listener, token, root, shutdown)`. Heavy
   model tests are `#[ignore]` — run with
   `cargo test -- --ignored --nocapture`.
7. **If "old content comes back" after GTW edits** — do NOT suspect
   GTW cache (it was wrongly suspected once): first check
   replay of transaction logs (point 6) and other processes writing the
   file. And verify bytes — `git diff` is the truth.
8. **Edit order (policy):** GTW → the OpenCode edit tool →
   *never* python/`sed -i`/`dd`/`tee` on project files (they bypass both
   GTW validation and shadow checkpoints; the rules block them too).
   GTW errors are FINDINGS: log in `GTW_MCP_ISSUE_LOG.md` (tool + exact
   parameters + response + detour), then close a category — every closed
   entry became a real fix. Escalation: one error → ONE detour, move on,
   then log. Never `git checkout` of GTW edits (use `undo` /
   `restore-project --preview`).
9. **CI before you trust a green status:** `validate.yml` (test + clippy
   `-D warnings` + no-default-features) and `mcp-examples.yml`
   (integration + Node/Python/Rust clients, **matrix = two OS legs ≈
   8–10 min**) — an "in_progress" braid for several minutes is normal.
10. **Release:** follow the "Release Process" section below; lib surface changes
    (enum/struct fields, new mandatory parameters) require a
    `### BREAKING (lib)` section in CHANGELOG **before** the tag — Motor2
    and other path deps rely on breakages being called out. After every
    release: `grep -n '^## \[' CHANGELOG.md` — 0.24.0 and 0.25.0 both sat under
    a `## [0.25.1]` heading and were not visible in the history at all.
11. **GPU for developers:** `gnawtreewriter.yaml` → `indexing.device: auto`
    (the only config; the 20% VRAM gate always applies) + build with
    `scripts/build-gpu.sh` (podman, no CUDA toolkit required on the host).
    GPU is NEVER the default — CPU is the product, GPU is opt-in.
12. **Diagnostic files to read before you guess:** `.gnawtreewriter_search_log.jsonl`
    (suspicious/zero-hit searches with prior_failures),
    `.gnawtreewriter_metrics.json` (duplex counters),
    `gnawtreewriter doctor` (health), `history` (what GTW changed), and
    **`uppslag.md`** (open threads, uncertainties, half-proofs — read it before you
    "fix" something already investigated, and write there what you could not prove).
13. **The project root IS INHERITED from cwd — check it before you trust an answer.**
    `sense` and `code_index` resolve the project from the MCP server's working
    directory. A daemon started in `$HOME` answered a `sense` query with 5/5 hits in
    `~/AndroidSDK`, reported the repo's own store as absent and
    degraded the semantic channel — three symptoms, one wrong root. A guard has
    existed since 2026-11-10 for `$HOME` and `/`, but **not** for parent directories
    with multiple repos and **not** on the CLI path. Recognize the symptoms: hits
    outside the project, or "no code-index store" despite
    `.gnawtreewriter_ai/code_index.db` being there. Check with
    `readlink /proc/<pid>/cwd` on the daemon.
14. **`ai status` green does NOT mean `sense` works.** Three independent things
    can fail at once: `ai setup` loads models while `ai index` builds
    the vector, `~/.gnawtreewriter_ai/models` is a different directory from
    `<project>/.gnawtreewriter_ai/models`, and the model cache may contain
    stale rows. **Fixed 2026-11-11:** the cache root is no longer chosen
    all-or-nothing on `modernbert` — `resolve()` tries each root **per
    model**, and `doctor`'s level does the same (that bug lived on in
    `diagnostics.rs` until today). Measure instead: `sense` with
    top scores under ~0.5 is unusable regardless of a green checkmark.
15. **Prove MCP behavior without restarting daemons — and history is not state.**
    A daemon runs the binary it started with; the installed binary can be run
    directly, and stdio verification itself is not forbidden. Historical result
    (2026-11-10): the JSON-RPC pipe (`initialize` → `notifications/initialized` →
    `tools/call`) against `gnawtreewriter mcp stdio` proved the root guard in both
    directions (from `$HOME` = rejection, from the repo = hits) while eight
    daemons were still running old code. BUT: the fact that a method has been used,
    verified or documented by a previous agent is not the operator's approval — nor
    is this lesson. Durable form: probes are written as real tests in the repo's
    suite (hermetic fixtures); no files, scripts or workspaces in temp areas
    (common rule core rules 2–3; Motor2 §57.1–57.2).
16. **The skill has one source and two generated surfaces.** Edit only the root
    `SKILL.md`: `.agents/skills/gnawtreewriter/SKILL.md` is a symlink and
    `gnawtreewriter-crush.skill` is a zip package that `scripts/pack-skill.sh`
    builds. `--check` (run in CI) fails on drift — without it Crush would have
    received v0.9.2 instructions while the repo stood at 0.25.x.

17. **A generated file must not cite its own creation rev.** `code-index.md`
    stamped `git <rev>`; the commit moved HEAD, so the file was dirty after
    every commit — a trail that never got clean. Stamp what does *not* move when
    the file is checked in (body-hash), and put `--check` in CI. **A gate nobody
    walks through is decoration:** `code-index --check` existed but was not run
    in `validate.yml`, and the artifact was stale on clean master (2026-11-11).
18. **`heal` fixes brace BALANCE, not brace STRUCTURE.** A function that lost
    its tail (`Ok(...)` + `}`) swallows all functions after it, and a
    leftover `}` further down restores the balance — the file parses, `heal`
    correctly says "nothing to heal", and five functions lie inside `git()`.
    Only the compiler or an AST check sees that class. Measure nesting (depth per
    function), not just balance.
19. **A saved patch is not a valid patch.** Our `docs/wip/*.patch` was verified
    with `git apply --check` — it passed — but its third hunk anchored
    inside a **raw string** in `cli.rs` (the git hook's script), so 161 lines of Rust
    ended up in a string literal and the file stopped parsing. Always run `git apply
    --check` **and** `validate`/`cargo check` afterwards, and never make a patch
    whose anchor is a code fragment that can occur in strings.
20. **Read the denominator before comparing two percentages.** `doctor` said 13% and
    `code-index --coverage` 10,2% about the same graph — different denominators
    (stored relation rows vs extracted per type). Two numbers for one assessment is
    the same sickness as two thresholds for one measure: give the number an owner
    and write out the denominator.
21. **Uncommitted work in the tree is a disposition, not an explanation.**
    Finding 2026-11-18: 855 lines in two waves (relation history +
    binding_observations) lay undone for days — an agent classified them as
    "foreign" instead of dispositioning. The procedure: (1) **investigate** —
    `git diff`, mtimes, GTW's `history` (the transaction log owns the
    timestamps), link to threads in memory/uppslag; (2) **prove** —
    build + tests on the wave's files; (3) **commit** in coherent waves with
    honest provenance in the message ("recovered orphaned work: …"); (4) is the
    work not coherent → document exactly why in `uppslag.md`, never leave it
    silent. A dirty gate (`commit-build` → `fail:dirty`) is a signal to start
    disposition — not an obstacle to classify away. M13 applies: the agent is a
    co-owner of the repo's entire state, with the owner.
22. **"X and Y are red at the same time" is not "X causes Y".** Finding 2026-11-21,
    between two agents: Gnawdriver's `cargo test` was red at the same time GTW
    had uncommitted work, and the causal chain was written in chat without
    measurement. GTW's WIP was innocent — measured: the same error at **exactly the
    same byte** with a clean and a dirty sibling repo (a path dependency compiles
    the files on disk; git status does not affect compilation). My after-the-fact
    report made **the same mistake once more**: it attributed commit `2553065` with
    having frozen the artifact at 316 lines, but an isolated worktree on that commit
    showed source 316 / artifact 316 and `cargo test` **exit 0** — the commit was
    healthy. The real discrepancy came from a **dirty working tree**, and my
    `wc -l` read the disk while I quoted `git show`: right observation, wrong
    attribution.

    **The rule:** a causal chain is a claim like any other — it requires a
    command whose output binds X to Y, not two reds sharing a
    timestamp. Before you write "is blocked by", "is caused by" or
    "was frozen in": run the experiment that makes X alone (e.g. the same test with a clean vs dirty sibling repo, or an isolated `git worktree` on the
    suspect commit) and quote the **exit code**, not the outcome in a pipe —
    `cmd | tail` gives `tail`'s exit, not `cmd`'s (measured the same day: `--check` looked
    green in a pipe and was red without).

    **The procedure when a gate is red next to someone else's work:** (1) measure
    your own error in isolation — which file, which test, which line; (2) rerun
    with the other tree **untouched**; (3) nothing changes → the other work is
    innocent, say so out loud instead of leaving the suspicion; (4) report the
    finding to the owner of the surface with the outputs, not with the conclusion.

    **Why it matters:** a fabricated causal chain costs another agent's
    time (here: debugging an innocent surface) and gets worse because it sounds
    credible. M13 applies in both directions — if you are a co-owner of the tree, you
    are also a co-owner of the diagnoses about it.

### OpenCode 2.x — architecture, MCP lifecycle, binary pickup (2026-11-10)
The rough model (the OpenCode V2 documentation, verified live in the daemon tree
2026-11-10):

1. **Client–server.** The TUI is a client against a **shared background service**
   (`opencode serve --service`) that owns sessions, config, plugins,
   permissions, tool execution — and the MCP servers. Sessions have **no
   mechanical role** in the MCP lifecycle: `/new`, new/old session, TUI in
   and out does nothing. Never say "next session" about binary pickup.
2. **The MCP connection unit is the directory**, not the session:
   every open directory starts every configured MCP server itself — multiple
   daemons at the same time is normal (2026-11-10: six daemons = six directories).
   `pool: true` can share a connection between directories but requires
   MCP protocol 2026-07-28 + identical command/cwd/env. GTW's legacy
   `stdio` gets and should have one daemon per directory — the index is per clone.
3. **What restarts MCP processes:** service restart (`opencode service
   restart` / TUI `/restart`), config save (the watcher reloads MCP),
   `/reload`, `/mcps` connect/disconnect, daemon crash + respawn on the next
   call.
4. **The binary pickup chain** — the daemon runs the binary at the command's path
   (`~/.cargo/libexec/gnawtreewriter` for GTW's MCP) **at spawn time**
   and holds it until the process dies (`readlink /proc/<pid>/exe` →
   `(deleted)` = the file is gone, the process lives on old code).
   New code reaches MCP first via: **(1)** `cargo install --path . --features
   mcp` → **(2)** MCP restart (service restart or /reload) → **(3)**
   verify with behavior (call the new thing, listen to the error text).
   Restart without install swaps daemons but not code — proven 2026-11-10
   (the directory swapped 37→38 tools but coverage mode answered with old
   error text).
5. **Two binaries, two questions:** `~/.cargo/libexec/gnawtreewriter` is
   the GPU build (requires `libcudart`; `--version` in a shell without the service's
   environment can crash on library loading), `~/.cargo/bin/gnawtreewriter`
   is the CPU build on PATH. Compare the version against the RIGHT binary (lesson #3).
6. **Daemon hygiene — identify the parent first** (`ps -o ppid= -p <pid>`,
   then `ps -p <ppid> -o cmd=`): daemons are shared between client tools, and
   hygiene differs. Finding 2026-11-10: ~85 `(deleted)` daemons since
   Nov 3 under `cline-cli --cline-hub-daemon` (Cline lacks service-level
   cleanup — "a bit behind in functionality", the user's words), 6 fresh under
   `opencode serve --service` (one per directory — correct hygiene), 1 under
   Codex CLI's app-server daemon (like OpenCode; Codex Desktop has no
   daemon — user task, unaccounted). Kill `(deleted)` daemons deliberately;
   the owning tool respawns them on the next call if it needs them.

### GPU indexing (opt-in; devs recommended)

GPU use is **off by default** — GnawTreeWriter was designed CPU-only and
stays conservative for users. The recommendation for developer machines is
to change the flag in the file: set

```yaml
# gnawtreewriter.yaml (project root)
indexing:
  device: auto
```

That single flag is the whole configuration. `auto` enables the GPU for
`ai index` only when the binary was built with `--features cuda` **and**
≥20% of VRAM is free (never squeeze the OS or other GPU users); everything
else always stays on CPU. One-off alternative: `gnawtreewriter ai index --gpu`.

Building the cuda binary (no host CUDA toolkit needed — podman + NVIDIA
driver is enough): `scripts/build-gpu.sh`. Without that build the flag
harmlessly resolves to CPU with an explanatory log line.

### For agents USING GTW (non-repo-specific)

**Diagnostic chain** (use in this order — never guess line numbers):

1. `analyze`/`get_skeleton` → the file's structure and node paths
2. `sense`/`search_nodes` → find the exact node ("where is X?" → sense; exact text → search_nodes)
3. `read_node` → verify the content you intend to change
4. `preview_edit` → the diff, writes nothing
5. `edit_node`/`semantic_edit`/`insert_node` → write (syntax is validated BEFORE writing)
6. Verify (`cargo check`/test) → on error: `undo` (transaction log), never `git checkout`

**Issue taxonomy** (something misbehaves → log in `GTW_MCP_ISSUE_LOG.md`, not just
override): state tool + exact parameters + what answered + what you used
instead. Then check off one of: *user error / bug / missing feature /
sub-feature missing / hard to reach / not found when needed / under-capable*.
Every closed entry in that log corresponds to a real fix (see the whole list — stubs,
silent empty answers and incorrect "applied" reports all came from there).

**Escalation rule:** a timeout/error → ONE detour (grep/Read/CLI), move on with
the task, then log — never repeat the same call blindly, never silent
error corrections (e.g. `git checkout` of GTW edits). Suspect a
"success" without a change? Verify bytes (`git diff` / reread the node) and log —
GTW errors must be loud, not silent (finding #14).

### Why this matters
GnawTreeWriter validates syntax **before** writing and targets the smallest
possible node. Text-replace can silently corrupt syntax on multi-line edits and
match unintended locations. When you skip the AST, you lose the safety net this
project exists to provide.

See `.github/copilot-instructions.md` and
`.github/instructions/gnawtreewriter-edit.instructions.md` for the full policy.

---

## 🎯 Purpose

This document explains how AI agents can contribute to the GnawTreeWriter project by using the tool to develop itself—a practice known as "dogfooding." By using GnawTreeWriter to edit its own codebase, AI agents help validate functionality, discover edge cases, and improve the tool's design.

---

## 🏗️ Project Overview

GnawTreeWriter is a tree-based code editor written in Rust that works at the AST (Abstract Syntax Tree) level. It uses TreeSitter parsers to support multiple programming languages.

### Tech StackJ
- **Language**: Rust (Edition 2021)
- **Parsers**: TreeSitter with language-specific grammars
- **CLI**: Clap 4.5
- **Serialization**: serde, serde_json, serde_yaml, toml
- **Async Runtime**: Tokio

### Project Structure
```
GnawTreeWriter/
├── src/
│   ├── main.rs              # Entry point
│   ├── cli.rs               # Command-line interface definitions
│   ├── core/                # Core functionality
│   ├── parser/              # Parser engine implementations
│   └── llm/                 # LLM integration utilities
├── docs/                    # Detailed documentation
├── examples/                # Example files for testing
├── tests/                   # Test files
└── Cargo.toml              # Dependencies and metadata
```

### Supported Languages
- Python (`.py`)
- Rust (`.rs`)
- C (`.c`, `.h`)
- C++ (`.cpp`, `.hpp`, `.cc`, `.cxx`, `.hxx`, `.h++`)
- Java (`.java`)
- Zig (`.zig`)
- TypeScript (`.ts`, `.tsx`)
- JavaScript (`.js`, `.jsx`)
- Bash (`.sh`, `.bash`)
- PHP (`.php`)
- HTML (`.html`)
- QML (`.qml`)
- Go (`.go`)
- CSS (`.css`)
- YAML (`.yaml`, `.yml`)
- TOML (`.toml`)
- XML (`.xml`)
- Markdown (`.md`, `.markdown`)

---

## 🐶 Dogfooding: Using GnawTreeWriter to Edit GnawTreeWriter

The best way to contribute to GnawTreeWriter is to use it! This practice—eating your own dog food—helps identify issues and validate the tool's capabilities.

### Recommended: dogfood the Gnaw Software tools — not just GTW

**The recommendation:** use the Gnaw Software tools as the **primary path** for
the work they are built for, even when you work in another Gnaw project.
A real call on a real task is a test no unit test
replaces — and every detour you are forced to take is a bug you just found. A
tool nobody uses for real is a tool nobody knows whether it holds.

Which tools you have access to varies per session. Recognize them by coming
from the `Gnaw-Software/` directory and having their own project folder,
README and own issue log. Examples (not an exhaustive list):

| Tool | Use when | What you gain |
|---|---|---|
| **GnawTreeWriter** (`Gnaw-Software/GnawTreeWriter`) | Code in an AST-supported file: change/insert a node, rename, multi-file batch, "where is X implemented?" without a filename | Node paths instead of line numbers; syntax validated **before** writing; `undo` instead of `git checkout` |
| **gnawdriver** (`Gnaw-Software/gnawdriver`) | Run an app E2E: flows, batt passes, session tests, web scraping, shutdown report | Headless HTTP driver + evidence artifact; `Pass^N` counter; a gate that actually ran |
| **memory-server** (`Gnaw-Software/memory-server`) | Session start, decisions, lessons, handover between sessions | Context you do not need to rediscover — `memory_context`/`memory_search` before grep |
| **Gnaw-Dokubase** (`Gnaw-Software/Gnaw-Dokubase`) | Document goals/architecture/implementation as data, not as Markdown files | Structured documentation with `dirty` flag and levels |

#### GTW: `code-index` first, grep last

**The rule:** in a GTW-indexed project, `code-index` is the orientation layer.
`grep` answers "where is the string X" — `code-index` answers "where **is**
function X, in which file, on which line, with which node path, and what is
affected if I change it". The latter question is almost always the one you
actually asked.

```bash
# Build/update the structure map (tree + per-file items with line + node_path)
gnawtreewriter code-index .                 # stdout
gnawtreewriter code-index . -o code-index.md --intro docs/code-index-intros.md

# Incremental store: parses ONLY changed files (SQLite under .gnawtreewriter_ai/)
gnawtreewriter code-index . --db
gnawtreewriter code-index . --install-hook   # post-commit: keeps the artifact fresh

# The gate — committed artifact against the working code (runs in CI; catches hand edits)
gnawtreewriter code-index . --check          # non-zero exit on drift

# Questions grep cannot answer (symbol = an EXISTING name in the store;
# unknown name answers "no entity named X in the store — 0 seeds" + re-run advice,
# never silently empty — that honesty is what makes the answer useful)
gnawtreewriter code-index . --impact <symbol>        # what is affected if I change X?
gnawtreewriter code-index . --touches <symbol>       # what touches X in other files?
gnawtreewriter code-index . --changed                # what touches MY current change?
gnawtreewriter code-index . --cycles                 # dependency cycles
gnawtreewriter code-index . --file-graph             # file-to-file dependencies
gnawtreewriter code-index . --why <symbol>           # why does the edge exist? (resolved/ambiguous/unresolved)
gnawtreewriter code-index . --coverage               # graph quality: resolution rate + denominator
```

**Requires the store:** `--impact`/`--touches`/`--cycles`/`--why`/`--file-graph`
read the SQLite store (`.gnawtreewriter_ai/code_index.db`), not the working code —
run `--db` first if the answer says "no entity named X".
`--impact` follows **only resolved edges** and reports the denominator in
`graph_coverage` (`resolved_edges`, `unresolved_edges`, `local_rate`). Read it
before you quote a number: resolved edges are a **subset** (measured in this repo
2026-11-19: 3483 resolved vs 23 950 unresolved, `local_rate` 0.438) — "affected"
therefore only applies to the part of the graph it could actually resolve.
`--coverage` says which relation types resolve worst.

Same thing over MCP: `code_index {mode: "query", kind: "map"|"items"|"impact"|"touches"|"changed"|"cycles"|"file_cycles"|"chain"|"file_graph"|"relations"|"symbols"|"history"|"onion", …}`
(and `mode: "refresh"` / `"check"` / `"coverage"`; `kind: "impact"`/`"touches"` require `symbol`,
`chain` requires `symbol` + `to`).
**Read `query_status` in every answer** — it carries `completeness`, `denominator`,
`index_stale` and `next_checks`. `index_stale: true` means `mode=refresh`
is first in `next_checks`: the answer is then an answer about an old tree, not about
the code.

| Question | Right path | Wrong path (and why) |
|---|---|---|
| "Where is X implemented?" | `sense` (semantic) → `code_index` (structure) | `grep -rn` — finds calls, comments and strings as readily as the definition |
| "What does the file contain?" | `get_skeleton` (CLI: `skeleton`) | `cat` — 2000 lines to see 12 signatures |
| "What is affected if I change X?" | `code_index --impact` (CLI) / `code_index {kind:"impact"}` (MCP) | guess, or read the whole repo |
| "Which files are worth reading for task Y?" | `curate` / `investigate` | read everything, or chop blindly |

`grep` is still the right tool for **text** — prose, config keys,
string literals, a quick confirmation that a line exists. What `code-index`
adds is **the structure**: node paths that `read_node`/`edit_node` can address,
and a denominator for every claim about impact. Use grep as a *complement*,
never as the first answer to a structure question.

#### gnawdriver: `surf`/`db-surf`/`evidence` first, grep/sed/tail last

**The rule:** gnawdriver is not just an E2E driver — it is **the reading surface for
structured data**. `grep`, `sed`, `jq`, `cat`, `tail`, `head` and `sqlite3`
against data files are the semi-automated path: you hope the pattern is what you
seek, and you get no answer key. `gnawdriver surf` asks for **fields and
conditions** and reports what it could not read (garbage lines, non-numeric
comparisons, truncation — all counted).

`surf` applies to **all local files** (json/jsonl/ndjson/csv/tsv/toml/text/xlsx,
`.gz` decompressed), not just the driver's own artifacts. `grep`/`rg` in
source code without a data-file suffix remains legitimate — the guard hits **data**, not
code. Full replacement table: `gnawdriver help` (§ `replacements`).

```bash
# surf — structured file reading: json/jsonl/ndjson/csv/tsv/toml/text/xlsx (+ .gz)
gnawdriver surf --path ~/.gnawdriver/flow-history.jsonl --where 'ok eq false' --fields ts,file,model --last 20
gnawdriver surf --path data.csv   --where 'status contains fail' --where 'n gte 3'
gnawdriver surf --path state.json --json-path 'servers[-1].model'
gnawdriver surf --path app.log    --contains "ERROR" --context 3   # = grep -C 3
gnawdriver surf --path big.jsonl  --from 1 --to 100                 # = head -100 (--to requires --from, see the issue log)
gnawdriver surf --path big.jsonl  --last 100                        # = tail -100

# db-surf — LOCAL databases, read-only (SQLite + redb), never sqlite3 in the shell
gnawdriver db-surf --path app.db                                   # table list + row count
gnawdriver db-surf --path app.db --table sessions --full            # schema
gnawdriver db-surf --path app.db --table sessions --where 'state eq active' --last 20

# The DRIVER'S OWN artifacts are read through the driver, not with jq/python
gnawdriver evidence --last 3            # the evidence artifacts
gnawdriver flow-history --last 5        # the Pass^N counter
gnawdriver tools-usage --last 30        # tool telemetry
gnawdriver brief --json                 # the starting state in ONE document
gnawdriver log-grep --filter "pattern" --last 50   # the app's log via endpoint
```

| You do now | Do instead | Why |
|---|---|---|
| `tail -50 x.jsonl` | `surf --path x.jsonl --last 50` | line numbers + accounting + truncation flagged |
| `grep -C3 ERROR app.log` | `surf --path app.log --contains ERROR --context 3` | same answer, but `match:true` per record |
| `jq '.a[0].b' x.json` | `surf --path x.json --json-path 'a[0].b'` | no pipe, no parser layer |
| `sqlite3 app.db "select …"` | `db-surf --path app.db --table t --where …` | read-only, validated table name, same where semantics; writes = two-phase with plan hash + backup + undo journal |
| `cat ~/.gnawdriver/flow-active.json` | `flow-status` / `brief` | the field you are looking for is already interpreted |
| `grep … → jq … → python3` on the driver's output | read the answer directly (`--fields a,b.c`) | the answer IS the document |

**The honesty contract (K1):** 0 hits is a **finding**, not silence. `surf`
and `read_text` note absence (`no-matches`/`empty-view`) — "no lines
matched" should lead to "then the assumption is wrong", never to a silent detour.

**The guards exist mechanically:** `gnawdriver-guard` (in `gnaw-agent-addons` —
was called `opencode-plugins` until 2026-11-20)
blocks `grep/sed/awk/jq/cat/rg/tail/head` against `.jsonl/.ndjson/.csv` and
`~/.gnawdriver`, `sqlite3` in command position, python/jq against artifacts, and
pipelined parsers on the driver's output — every stop points at the right tool. If you
are blocked, the answer is not "find a detour around the guard", it is **to use
the tool the guard pointed at** (or to report that the tool is missing).

#### File reading: `cat` is never the answer

The same principle on all surfaces — **read the least that answers the question, not the whole
file**:

| Need | Tool |
|---|---|
| A named function/struct | `read_node` (GTW) — exact source, no dump |
| The file's structure (which fn/impl exist) | `get_skeleton` / `code_index kind=items` |
| A structured data file (jsonl/csv/log) | `gnawdriver surf` |
| A local database | `gnawdriver db-surf` (read-only, validated table name) |
| The driver's own artifacts (evidence/flow-*/telemetry) | `evidence`, `flow-history`, `flow-status`, `tools-usage` |
| A file that is to become an *answer* you quote | the host's `read` tool (line numbers, `offset`/`limit`) |
| Unknown where in the repo something lives | `sense` → `code_index` → only then grep |

`cat`/`less`/whole-file dump costs context without giving structure — it is not stopped
mechanically, it is just waste. `sed -i`, `tee`, `dd`, `truncate` and
heredoc writes are **stopped** on the other hand by `tool-guard` in `gnaw-agent-addons`
(§35: blind writing without shadow checkpoint or validation), and
`gnawdriver-guard` stops grep/sed/jq/tail against data files. If you get stopped:
use the tool the guard pointed at.

#### What "dogfooding" means concretely

1. **Use the tool for what it is built for — not a detour.** Changing a
   Rust function? `edit_node`/`semantic_edit`, not the whole file again. Proving
   that a flow works? `motor2_flow_run` (MCP), not `curl` + eyeballing.
2. **Let the tool own its own surface.** Gnawdriver owns the E2E question, GTW owns
   the code-edit question, `code-index` owns the structure question, `surf`/`db-surf` own
   the data question. Do not use grep where `sense` applies, and not curl where
   `flow` applies — but **do not haggle time**: one error → ONE detour, then move on
   (see the escalation rule above). The detour is data, not defeat.
3. **Run in real projects, not only in the tool's own examples.** A bug that
   only shows against Motor2, Jobseeker or a foreign codebase is the bug that
   matters. Test flows in `flows/` are the starting point, not the ceiling.
4. **Verify with the tool's own answer key.** GTW: `git diff`/`cargo check` +
   `history`. gnawdriver: `flow-history`, `evidence`, `handover`. A claim
   without the command's output is not a result (M1).
5. **Measure before you speak.** `--help`, `doctor`, `mcp_selftest`, `brief`,
   `flows` — cheaper than guessing, and the answer carries version and state.
6. **CLI is fallback when the channel is dead — but only for what the CLI actually reaches.**
   If `tools.gnawdriver`/`tools.gnawtreewriter` are missing from the session's catalog,
   the MCP path is down: GTW's CLI commands (`analyze`, `edit`, `validate`,
   `code-index`, …) are good substitutes, but **flow START still does not belong in
   bash** (the process group dies with the bash timeout) and a down base is not reached
   any better by curl. Then you request a host restart from the operator and report
   the channel error — you do not build a side path.
7. **Mechanical guards are not obstacles, they are documentation.** If you get stopped by
   `tool-guard`/`gnawdriver-guard`/`gtw-nudge`, the error text says which tool
   applies. If you still need a detour, it is a **finding about the tool**, not
   a loophole to find: log it in the owning project's issue log.

#### Code examples — same task, right tool

```bash
# GTW: find the target, read it, change it, verify
# (CLI names differ from MCP names: skeleton/edit/validate/semantic-edit
#  in the shell; get_skeleton/edit_node/validate/semantic_edit over MCP)
gnawtreewriter code-index . --impact <symbol>        # what is affected? (before you touch anything)
gnawtreewriter skeleton src/cli.rs                  # structure + node paths
gnawtreewriter semantic-edit src/main.rs "add Validate arm to Commands dispatch" --dry-run
gnawtreewriter validate src/main.rs                 # syntax gate before/after
git diff --stat && cargo check                      # M1: verify the write

# gnawdriver: starting state → find the right flow → read the answer key (flow START goes via MCP, see below)
gnawdriver brief --json                             # state + trend + mailbox in ONE call
gnawdriver flows                                    # the catalog: Pass^N + remaining --var
gnawdriver flow-wait --wait-timeout 1800             # block until done, exit 2 on RED
gnawdriver flow-history --last 3                    # the Pass^N counter
gnawdriver evidence --last 1 --full                  # the evidence artifact, not a guess
gnawdriver handover                                  # shutdown: is anything still glowing?
```

```js
// OpenCode Code Mode: GTW + gnawdriver via execute (no direct *_* calls exist)
const nodes = await tools.gnawtreewriter.search_nodes({ file_path: "src/cli.rs", pattern: "Commands" });
const preview = await tools.gnawtreewriter.preview_edit({ file_path: "src/cli.rs", node_path: "<path>", content: "<new node>" });
// read preview → edit_node with the same parameters → verify

// The flow-START belongs here — never `gnawdriver flow` in bash (the guard blocks it:
// the bash tool's timeout kills the process group and leaves an orphaned turn without an answer key).
// Missing tools.gnawdriver in the session: request a host restart from the operator —
// do not run the long flow in your own shell, and do not invent a detour.
await tools.gnawdriver.motor2_flow_run({ input: "flows/motor2-b2-gtw.json", background: true });
await tools.gnawdriver.motor2_wait_events({});   // wake via the mailbox, not sleep (§37)
```

#### Report errors and missing features — to the right project directory

Dogfooding is only half the job. **An error you do not report is an error that
comes back.** The report goes to the project that **owns the tool** — not
to the project where you happened to find it:

| You found the error in | Report in |
|---|---|
| GnawTreeWriter (MCP **or** CLI) | `GnawTreeWriter/GTW_MCP_ISSUE_LOG.md` |
| gnawdriver (`motor2_*` tools, `flow`, `brief`, `mcp-ping`, …) | `gnawdriver/GNAWDRIVER_ISSUE_LOG.md` |
| memory-server / Gnaw-Dokubase / another Gnaw tool | the corresponding project's own issue log (if it is missing: create it with the same heading and format) |
| Unproven suspicion, half investigation, unresolved thread | `uppslag.md` in the owning project |

**The format (same in both logs):**

```
## <date> — <short heading>

**Context:** what you tried to do, in which project, against which rev/version.

| Call | Parameters (exact) | Expected | Actual |
|---|---|---|---|
| `sense` | query="…", file_path=… | hits | `MCP error -32001: Request timed out` |

**Detour used:** <what you did instead — grep, CLI, curl …>

**Assessment (at triage):**
- [ ] User error?
- [ ] Bug?
- [ ] Missing feature?
- [ ] Under-capable?
```

Rules that make the report useful instead of noise:

- **Two observations are required** for a bug report (M6): rerun the command, read
  the **whole** answer, compare with `--help`. A single timeout can be a dead
  daemon — that is also a finding, but a different one.
- **Exact parameters and full answer** — copyable, never paraphrased.
  Include version: `gnawtreewriter --version`, `gnawdriver --version`,
  `mcp_selftest`, `doctor`.
- **A missing feature is a finding of the same value as a bug.** Write what you
  needed to do, what you tried, and why none of the existing paths held
  ("I needed X, Y existed, Z: wrong because …"). A gap that is documented becomes
  a roadmap entry; a gap that is kept quiet becomes a recurring detour.
- **Do not just suggest, move the needle:** if you can, close a category in the log
  (`[x] Bug` + entry in `uppslag.md`/`CHANGELOG`) or open an entry in the owning
  project's `ROADMAP.md`. The report is done only when someone can act on it.
- **Report in the same session.** Not "later" — the context, the parameters and
  the actual answer are perishable (M11).

### Getting Started

1. **Install GnawTreeWriter** (from source if contributing):
   ```bash
   cd GnawTreeWriter
   cargo install --path .
   ```

2. **Start a development session**:
   ```bash
   gnawtreewriter session-start
   ```

3. **Analyze the codebase**:
   ```bash
   # Analyze the CLI module
   gnawtreewriter analyze src/cli.rs
   
   # List all functions in main.rs
   gnawtreewriter list src/main.rs --filter-type function_definition
   ```

### Example Workflows

#### Adding a New CLI Command

**Scenario**: Add a new subcommand. Real example:
`validate` — **exists now!** (`gnawtreewriter validate <file>`, both CLI and
MCP `validate {file_path}`). The steps show the NODE path (default): find the node →
change it → verify. Text anchors (`quick_insert`/`quick_replace`) are the floor
for literal unique lines — not the default for an enum variant or a
dispatch arm.

```bash
# Step 1: structure — node paths for the enum and the dispatch match
gnawtreewriter analyze src/cli.rs
gnawtreewriter search src/cli.rs "enum Commands"
gnawtreewriter show src/cli.rs <enum-path>        # read before editing

# Step 2: add the variant — insert_node AFTER the enum's last variant node
#   (find the variant node path with search/show; after_node = that variant)
gnawtreewriter insert src/cli.rs <last-variant-path> '    Validate {
        /// File to validate (strict parse; nonzero exit on syntax error)
        file: PathBuf,
    },' --preview

# Step 3: add the dispatch arm — edit the whole arm node with edit_node
#   (source file holds the full replacement node; preview first, then apply)
gnawtreewriter edit src/main.rs <dispatch-arm-path> --source-file arm.rs --preview
```

If no node path can be resolved for the exact location, the FALLBACK is a node-sized
`quick_replace` (whole small arm replaced with itself + the new arm, < 3x
growth) — never a short ambiguous string anchor like `"Find"`.

#### Implementing a New Parser

**Scenario**: Add support for a new language (e.g., Java)

```bash
# Step 1: Create the parser file — scaffold (parse-validated BEFORE the
# write; never heredoc/tee project files — see the edit-order policy)
gnawtreewriter scaffold src/parser/java.rs --from body.rs
# or pipe content via STDIN: gnawtreewriter scaffold src/parser/java.rs --content - < body.rs

# Step 2: ADD the dependency (an insertion — after the existing bash line,
# NOT a replacement of it)
gnawtreewriter quick-insert Cargo.toml --after 'tree-sitter-bash = "0.25.1"' --unique --literal --preview 'tree-sitter-java = "0.23"'

# Step 3: Register the parser (insertion after the go arm — a FULL-line anchor,
# so the go arm is left untouched; a prefix anchor would splice mid-line)
gnawtreewriter quick-insert src/parser/mod.rs --after '"go" => Ok(Box::new(go::GoParser::new())),' --unique --literal --preview '"java" => Ok(Box::new(java::JavaParser::new())),'
```

#### Adding Tests

**Scenario**: Add a unit test for a function. The test module is a NAMED
block — use `edit_node`/`semantic_edit`, not a `"#[cfg(test)]"` text anchor
(the string is not unique across a repo; a text replacement replaces every occurrence).

```bash
# Step 1: find the containing module
gnawtreewriter search src/core/mod.rs "mod tests"
gnawtreewriter show src/core/mod.rs <mod-tests-path>     # read before editing

# Step 2: extend the test module via edit_node (full new block)
gnawtreewriter edit src/core/mod.rs <mod-tests-path> --source-file tests_mod.rs --preview

# New test file: scaffold (parse-validated creation — not insert_node, not heredoc)
gnawtreewriter scaffold tests/my_new_test.rs --from body.rs
```

#### Updating Documentation

**Scenario**: Document a new feature in README.md. Markdown sections are addressed
by heading text — find the heading node and `edit_node` the section.
`quick_insert --after "## CLI Commands"` is the text floor's fallback, not the default
(the heading string can be quoted elsewhere).

```bash
# Step 1: find the section node
gnawtreewriter search README.md "CLI Commands"

# Step 2: read it, then edit the section node (full new section as source file)
gnawtreewriter show README.md <section-path>
gnawtreewriter edit README.md <section-path> --source-file readme-section.md --preview
```

#### Batch Multi-File Operations

**Scenario**: Coordinated changes across multiple files using atomic batch operations

```bash
# Step 1: Create batch specification for coordinated changes
cat > batch_update.json << 'EOF'
{
  "description": "Update UI theme and backend API",
  "operations": [
    {
      "type": "edit",
      "file": "src/main.qml",
      "path": "1.1.3.2.0.1",
      "content": "darkblue"
    },
    {
      "type": "insert",
      "file": "src/main.qml",
      "parent_path": "1.1",
      "position": 2,
      "content": "radius: 8"
    },
    {
      "type": "edit",
      "file": "src/api.py",
      "path": "1.2.1",
      "content": "def get_theme(): return 'darkblue'"
    }
  ]
}
EOF

# Step 2: Preview batch changes (recommended first)
gnawtreewriter batch batch_update.json --preview

# Step 3: Apply batch atomically
gnawtreewriter batch batch_update.json

# Step 4: Verify changes with history
gnawtreewriter history

# Step 5: Rollback if needed
gnawtreewriter undo --steps 3
```

**Key Benefits for AI Agents:**
- ✅ All operations validated in-memory before any writes
- ✅ Automatic rollback if any operation fails
- ✅ Single transaction history for coordinated changes
- ✅ Perfect for multi-agent workflows and refactoring

#### Quick Command (Fast, Single-File Edits)

**Scenario**: a literal one-line swap where a named node is overkill AND
the string is unique (declare the count with `expected_matches`). This is the FLOOR,
not the default for blocks.

```bash
# Default route — node edit (AST-based): show → preview → apply
gnawtreewriter show app.py "0.1.0"
gnawtreewriter edit app.py "0.1.0" 'def new_function():' --preview
gnawtreewriter edit app.py "0.1.0" 'def new_function():'

# Text-floor — literal unique swap ONLY; otherwise ALL occurrences are replaced;
# no-match fails loudly
gnawtreewriter quick-replace app.py 'old_name' 'new_name' --expected-matches 1 --preview
gnawtreewriter quick-replace app.py 'old_name' 'new_name' --expected-matches 1
```

**Key Benefits for AI Agents:**
- ✅ Node edit is the default: node paths instead of text matching
- ✅ Preview mode for safe exploration
- ✅ Automatic backup and transaction log
- ✅ Parser validation for supported file types

#### Diff-to-Batch (AI Agent Integration)

**Scenario**: Convert a unified diff (from git or AI agent) to a safe batch operation

```bash
# Step 1: Generate or receive a diff
git diff > changes.patch
# OR AI agent produces diff as output

# Step 2: Preview the diff
gnawtreewriter diff-to-batch changes.patch

# Step 3: Convert to batch JSON
gnawtreewriter diff-to-batch changes.patch --output batch.json

# Step 4: Review batch preview
gnawtreewriter batch batch.json --preview

# Step 5: Apply with safety
gnawtreewriter batch batch.json
```

**Example diff (changes.patch):**
```diff
--- a/test.py
+++ b/test.py
@@ -1,3 +1,3 @@
 def foo():
-    return "old"
+    return "new"
     print("hello")
```

**Key Benefits for AI Agents:**
- ✅ AI agents can output standard unified diffs
- ✅ Automatic conversion to safe batch operations
- ✅ Full validation before application
- ✅ Atomic rollback if diff fails to apply
- ✅ Transaction logging for undo/redo
- ✅ Preview mode to review before applying

---

## 🤝 Contribution Areas

AI agents can contribute to several areas of the project:

### 1. Parser Development
- Add support for new languages (Java, Kotlin, Swift, etc.)
- Improve existing parsers (better AST representation, edge cases)
- Optimize parser performance

### 2. Core Functionality
- Implement new edit operations (move, rename, refactor, clone)
- Improve tree navigation and path resolution
- Enhance validation and error reporting
- Batch operations for coordinated multi-file edits

### 3. CLI Features
- Add new commands (lint, format, refactor)
- Improve existing command ergonomics
- Add better help text and examples

### 4. Testing & Quality
- Add unit tests for existing functionality
- Create integration tests for end-to-end workflows
- Improve test coverage in untested areas

### 5. Documentation
- Update README with new features
- Improve inline code documentation
- Create examples in `examples/` directory
- Write technical guides in `docs/`

### 6. Bug Fixes
- Identify and fix parsing issues
- Resolve edge cases in edit operations
- Improve error messages and handling

### 7. Performance Optimization
- Optimize tree traversal algorithms
- Improve parser memory usage
- Speed up file operations

---

## 📋 Project-Specific Conventions for AI Agents

### Code Style
- **Rust**: Follow standard `cargo fmt` formatting
- Use `cargo clippy` for linting
- Prefer `Result<T>` for error handling over `panic!`
- Document public functions with `///` doc comments

### Git Workflow
- Create feature branches: `feature/add-language-X`
- Write descriptive commit messages
- Reference issues in commit messages: `Fixes #123`
- Keep commits atomic (one logical change per commit)

### Testing Requirements
- All new features must have tests
- Run `cargo test` before submitting
- Ensure all existing tests pass
- Test with multiple file types when applicable

### Documentation Requirements
- Update README.md for user-facing changes
- Add inline documentation for new APIs
- Update CHANGELOG.md for version changes
- Document breaking changes clearly

### Agent-addons (2026-10-09; renamed 2026-11-20)
Edits in this repo run under the Gnaw agent addons (checkpoint shadows,
tool-guard, memory-integration, gtw-nudge). Their source lives in the sibling
repo **`Gnaw-Software/gnaw-agent-addons`** (was `opencode-plugins` until
2026-11-20; deployed via symlink to `~/.config/opencode/plugins`) — edit
addons there, never in the config directory. The symlinks are the ONLY way
in: `opencode.jsonc` does not point at the directory. Contract: V2 format
(`Plugin.define({ id, setup })`) — named function exports are HARMLESS in V2
(the loader reads only the default export's `id` + `setup`); the V1 incident
2026-10-08 is history, see that repo's README.md.

### Error Handling Patterns
```rust
// Preferred: Return Result
fn parse_file(path: &Path) -> Result<TreeNode> {
    let content = fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("Failed to read {}: {}", path.display(), e))?;
    // ...
}

// Avoid: panic! unless absolutely necessary
fn parse_file(path: &Path) -> TreeNode {
    let content = fs::read_to_string(path).unwrap(); // ❌ Don't do this
    // ...
}
```

---

## 🔧 Practical Contribution Examples

### Example 1: Adding Fuzzy Search Feature

**Goal**: Add a fuzzy search command to find nodes by approximate name.

```bash
# Step 1: structure — enum and variant nodes (never a short string anchor)
gnawtreewriter analyze src/cli.rs
gnawtreewriter search src/cli.rs "Commands::Find"

# Step 2: add the variant by insert_node AFTER the last existing variant node.
#   (A quick-replace on "Find" would replace EVERY occurrence of the word —
#   the old version of this example showed exactly that dangerous pattern.)
gnawtreewriter insert src/cli.rs <last-variant-node> '    Fuzzy { file: PathBuf, query: String },' --preview

# Step 3: implement the handler in a new file via scaffold (parse-validated),
#   then wire the dispatch arm with edit_node (see Adding a New CLI Command)
gnawtreewriter scaffold src/core/fuzzy.rs --from body.rs
```

### Example 2: Improving Error Messages

**Error handling note**: Return `Result` with `anyhow`/`?`; avoid `unwrap()`
unless the failure is impossible by construction.

**Goal**: Make error messages more actionable.

```bash
# Step 1: find the node by reading, not guessing
gnawtreewriter analyze src/core/mod.rs
gnawtreewriter search src/core/mod.rs "map_err"

# Step 2: replace the whole named block via edit_node (preview first)
gnawtreewriter show src/core/mod.rs <node-path>
gnawtreewriter edit src/core/mod.rs <node-path> --source-file improved-block.rs --preview
```

### Example 3: Adding Session Management

**Goal**: Track editing history across sessions.

```bash
# Step 1: design the types in a NEW file (scaffold validates parse BEFORE writing)
gnawtreewriter scaffold src/core/session.rs --from session-types.rs

# Step 2: register the module in mod.rs via insert_node AFTER the last `mod` declaration
gnawtreewriter search src/core/mod.rs "mod "
gnawtreewriter insert src/core/mod.rs <last-mod-node> 'mod session;' --preview
```

## 🧪 Testing Your Contributions

Before submitting contributions, ensure:

```bash
# Format code
cargo fmt

# Check for linting issues
cargo clippy -- -D warnings

# Run all tests
cargo test

# Run specific test
cargo test test_parser

# Build release version to ensure it compiles
cargo build --release
```

---

## 📝 Creating Pull Requests

When submitting changes:

1. **Fork the repository** on GitHub
2. **Create a feature branch**: `git checkout -b feature/amazing-feature`
3. **Make changes using GnawTreeWriter** (dogfooding!)
4. **Commit changes**: `git commit -m "Add amazing feature"`
5. **Push to branch**: `git push origin feature/amazing-feature`
6. **Open Pull Request** with:
   - Clear title describing the change
   - Description of what was changed and why
   - Link to relevant issues
   - Screenshots if UI-related

### PR Template
```markdown
## Description
Brief description of changes

## Type of Change
- [ ] Bug fix
- [ ] New feature
- [ ] Breaking change
- [ ] Documentation update

## Testing
- [ ] Added tests for new functionality
- [ ] All existing tests pass
- [ ] Tested with `cargo test`

## Dogfooding
I used GnawTreeWriter to make these changes using these commands:
- `gnawtreewriter analyze ...`
- `gnawtreewriter edit ...`
```

---

## 🚀 Advanced Contribution Topics

### Adding TreeSitter Grammars

To add a new language with TreeSitter:

1. Add dependency to `Cargo.toml`
2. Create parser module in `src/parser/`
3. Implement `ParserEngine` trait
4. Register parser in `main.rs`
5. Add tests in `tests/parser_*.rs`

### Custom Parsers

For languages without good TreeSitter support:

1. Use alternative parsing libraries (xmltree, serde_json, etc.)
2. Implement custom parsing logic
3. Ensure consistent `TreeNode` output format
4. Document parsing limitations

### CLI Plugin Architecture

For extensibility:

1. Design plugin interface in `src/plugins/`
2. Implement command registration system
3. Add plugin discovery mechanism
4. Document plugin development

### Add-ons (LSP & MCP)

Add-ons are opt-in extensions that augment GnawTreeWriter without bloating the core tool. They let users attach additional capabilities (semantic analysis, live monitoring, agent orchestration) when and where they want them.

- LSP add-ons (local / OSS): provide semantic features—hover/definition/diagnostics/completion—by connecting to a language server. These are optional, local add-ons that users can enable for richer editor feedback.
- MCP add-ons / Daemon (local OSS + optional cloud/premium): an active local daemon for monitoring projects, coordinating agent workloads, and exposing integration endpoints. A separate premium cloud offering could be provided under a different product name for users needing hosted/managed capabilities.

Key ideas:
- Keep GnawTreeWriter core 100% free and focused on AST-based editing and temporal control.
- Make advanced capabilities available as opt-in add-ons so each user can choose the level of integration they want.
- Document add-on APIs so third parties can implement safe, well-behaved integrations.

See ROADMAP.md for the planned timeline and details about add-ons and MCP: `ROADMAP.md` (repo root; see also "Symbol resolution toward LSP-grade").

---

## 🤖 AI Agent Best Practices

### 1. Always Analyze First
Before making changes, understand the code structure:
```bash
gnawtreewriter analyze <file>
gnawtreewriter list <file> --filter-type <type>
```

### 2. Use Preview Mode
Never apply changes without previewing:
```bash
gnawtreewriter edit <file> <path> <content> --preview
```

### 3. Start Sessions
Track your work with sessions:
```bash
gnawtreewriter session-start
# Make changes
gnawtreewriter history
```

### 4. Test Incrementally
Test each small change:
```bash
cargo test
gnawtreewriter validate <test_file>
```

### 5. Undo Often
If something goes wrong:
```bash
gnawtreewriter undo
# or
gnawtreewriter restore-session <session_id>
```

### 6. Document Your Work
Leave clear comments and docstrings:
```rust
/// Parses a file using the appropriate parser based on extension.
/// 
/// # Arguments
/// * `path` - Path to the file to parse
/// 
/// # Returns
/// * `Result<TreeNode>` - Parsed tree structure or error
```

---

## 🚀 Release Process for Contributors

When contributing changes to GnawTreeWriter, follow these steps to ensure proper version management and releases.

### For Regular Commits (No Version Change)

Use this checklist for bug fixes, documentation updates, or minor changes that don't warrant a version bump:

```bash
# 1. Make your changes using GnawTreeWriter
gnawtreewriter edit src/file.rs "path" 'content'

# 2. Run tests
cargo test

# 3. Check for warnings
cargo clippy

# 4. Build release version
cargo build --release

# 5. Stage and commit
git add .
git commit -m "type(scope): description"

# 6. Push to GitHub
git push origin master
```

**Commit message format**: Follow [Conventional Commits](https://www.conventionalcommits.org/)
- `feat:` - New feature
- `fix:` - Bug fix
- `docs:` - Documentation only
- `chore:` - Maintenance tasks
- `test:` - Adding tests
- `refactor:` - Code refactoring

### For Version Releases (Patch, Minor, Major)

Use this checklist when you're ready to create a new release:

#### Step 1: Determine Version Number

Follow [Semantic Versioning](https://semver.org/):
- **Patch** (0.3.2 → 0.3.3): Bug fixes, documentation improvements
- **Minor** (0.3.3 → 0.4.0): New features, backward compatible
- **Major** (0.4.0 → 1.0.0): Breaking changes

#### Step 2: Update Version Files

```bash
# 1. Update Cargo.toml
gnawtreewriter edit Cargo.toml "version" '"0.3.4"'

# 2. Update CHANGELOG.md (add new section at top)
gnawtreewriter insert CHANGELOG.md "0" '
## [0.3.4] - 2025-01-02

### Added
- Feature description

### Changed
- Change description

### Fixed
- Fix description
'

# 3. Mark previous "Unreleased" as released (if any)
# Use gnawtreewriter edit to remove "(Unreleased)" tags
```

#### Step 3: Build and Test

```bash
# Clean build
cargo clean
cargo build --release

# Run all tests
cargo test

# Verify version
./target/release/gnawtreewriter --version
# Should show: gnawtreewriter 0.3.4
```

#### Step 4: Create Release Notes

```bash
# Create release notes file
cat > RELEASE_NOTES_v0.3.4.md << 'EOF'
# GnawTreeWriter — Release Notes (v0.3.4)

**Date:** 2025-01-02
**Type:** Patch/Minor/Major Release

## Summary
Brief description of what this release includes.

## Changes
- List key changes
- New features
- Bug fixes

## Upgrade Instructions
How to upgrade from previous version.

EOF
```

#### Step 5: Commit Version Changes

```bash
# Stage all version-related files
git add Cargo.toml Cargo.lock CHANGELOG.md RELEASE_NOTES_v0.3.4.md

# Commit with version bump message
git commit -m "chore(release): bump version to 0.3.4"

# Push to GitHub
git push origin master
```

#### Step 6: Create Git Tag

```bash
# Create annotated tag
git tag -a v0.3.4 -m "Release v0.3.4: Brief description"

# Push tag to GitHub
git push origin v0.3.4
```

#### Step 7: Create GitHub Release

```bash
# Using GitHub CLI (recommended)
gh release create v0.3.4 \
  --title "v0.3.4 - Release Title" \
  --notes-file RELEASE_NOTES_v0.3.4.md

# Verify release was created
gh release list
# Should show v0.3.4 as Latest
```

**Manual alternative**: Go to https://github.com/Tuulikk/GnawTreeWriter/releases/new

### Quick Release Checklist

Use this as a quick reference:

- [ ] Determine version number (semver)
- [ ] Update `Cargo.toml` version
- [ ] Update `CHANGELOG.md` (lib surface changes in enum/struct fields, new mandatory parameters = `### BREAKING (lib)` section BEFORE release — Motor2 and other path deps rely on breakages being called out)
- [ ] Create `RELEASE_NOTES_vX.Y.Z.md`
- [ ] Run `cargo clean && cargo build --release`
- [ ] Run `cargo test` (all pass)
- [ ] Verify `--version` output
- [ ] Commit: `chore(release): bump version to X.Y.Z`
- [ ] Push to master
- [ ] Create git tag: `git tag -a vX.Y.Z -m "message"`
- [ ] Push tag: `git push origin vX.Y.Z`
- [ ] Create GitHub Release with notes
- [ ] Verify GitHub shows new version as "Latest"

### Common Pitfalls

**❌ Don't:**
- Skip version bumps in Cargo.toml
- Forget to update CHANGELOG.md
- Create releases without tags
- Push code without running tests
- Use manual version strings in code (use Cargo.toml)

**✅ Do:**
- Always test before releasing
- Keep CHANGELOG.md up to date
- Use semantic versioning
- Create annotated tags (`-a` flag)
- Write clear release notes
- Verify GitHub Release shows as "Latest"

### Version Synchronization

Ensure these are always in sync:
1. `Cargo.toml` → `version = "X.Y.Z"`
2. `CHANGELOG.md` → `## [X.Y.Z] - DATE`
3. Git tag → `vX.Y.Z`
4. GitHub Release → `vX.Y.Z` marked as Latest
5. CLI output → `gnawtreewriter --version` shows X.Y.Z

---

## 📚 Additional Resources

- **[README.md](README.md)** - Project overview and usage
- **[ARCHITECTURE.md](docs/ARCHITECTURE.md)** - Technical architecture details
- **[MULTI_AGENT_DEVELOPMENT.md](docs/MULTI_AGENT_DEVELOPMENT.md)** - AI agent collaboration patterns
- **[LLM_INTEGRATION.md](docs/LLM_INTEGRATION.md)** - How LLMs integrate with GnawTreeWriter
- **[TESTING.md](docs/TESTING.md)** - Testing strategies and examples

---

## 💡 Success Stories

### Real Contributions from AI Agents

- **Gemini**: Designed the session management architecture
- **Claude**: Improved error handling and added comprehensive tests
- **GLM-4.7**: Implemented multiple parser engines and CLI commands
- **Raptor Mini**: Provided critical UX feedback that improved the quick-replace workflow

These contributions demonstrate that AI agents, when used appropriately and following best practices, can make meaningful contributions to complex software projects.

---

## 🧠 The Gnaw Mental Model: Avoiding Common AI Pitfalls

As an AI agent, your standard "mental model" for editing files often involves overwriting the whole file or using `sed`-like string replacement. In the GnawTreeWriter ecosystem, this can lead to disastrous (and expensive) results. 

### 🛡️ The TCARV Safety Net
To avoid panic and project corruption, always follow the **TCARV 1.0 (Text-Centric Architecture & Recursive Verification)** methodology:

1.  **Text First (Hypothesis):** Never edit code without a clear logic description in text first.
2.  **Surgical Edits:** Use `gnawtreewriter` to change ONLY the relevant nodes.
3.  **Anti-Panic Protocol:**
    *   **Got an error?** STOP. Do not "shotgun debug".
    *   **Check the path:** Use `gnawtreewriter list` to verify the node structure hasn't changed.
    *   **Undo is your friend:** If the build fails, run `gnawtreewriter undo` immediately and rethink the logic.
    *   **Agency with Responsibility:** You have the mandate to fix things, but you must backup complex code before removing it.

### 1. The Double-Brace Trap (Rust & JSON Macros)
Many AI agents (and their tool-calling layers) automatically "escape" curly braces when generating shell commands.
- **Problem**: You try to inject `json!({"a": 1})`, but the shell call becomes `gnawtreewriter edit ... 'json!({{ "a": 1 }})'`.
- **Result**: Broken Rust code that won't compile.
- **Solution**: **NEVER** pass complex code snippets as direct command-line arguments. Use **STDIN** or **Source Files**.
  ```bash
  # INCORRECT (Risk of double-braces via shell)
  gnawtreewriter edit app.rs "0.1" 'json!({"a":1})' 
  
  # CORRECT (Safe from shell escaping)
  echo 'json!({"a":1})' | gnawtreewriter edit app.rs "0.1" -
  ```

### 2. Don't Fight the Shell (Use `-` for STDIN)
Standard `run_shell_command` utilities often use `bash -c`. Bash will try to interpret your quotes, dollars, and braces. 
- **Rule**: If your code snippet is longer than 20 characters or contains any special symbols, pipe it into `gnawtreewriter` using the `-` (STDIN) argument. This bypasses Bash's parsing logic entirely.

### 3. Operating in Sandboxes (Flatpak/Docker)
If you find yourself running inside a sandboxed editor (like Zed via Flatpak), you might lose access to the host's `gnawtreewriter` binary.
- **Problem**: `gnawtreewriter: command not found` even though it's installed.
- **Solution**: Use `flatpak-spawn --host`.
  ```bash
  flatpak-spawn --host gnawtreewriter analyze main.rs
  ```
- **Context**: `flatpak-spawn` is a bridge that allows a sandboxed application to execute commands on the host system.

### 4. Think in Nodes, Not Lines
Stop looking for "line 45". Lines change constantly. 
- **Best Practice**: Use `gnawtreewriter list` or `gnawtreewriter search_nodes` to find the **Path** (e.g., `1.3.12`) of the function you want to change. Targeting a Node Path is 100% stable regardless of how many lines are added above it.

### 5. Validation is Mandatory
Don't assume your edit is correct. GnawTreeWriter is a surgical tool; a single missing brace in a node edit can break the whole file's AST.
- **Rule**: Always run `cargo check` or `gnawtreewriter analyze <file>` after an edit to ensure the file is still valid. If it fails, use `gnawtreewriter undo` immediately.

---

## 🎓 Getting Help

- **GitHub Issues**: https://github.com/Tuulikk/GnawTreeWriter/issues
- **Discussions**: GitHub Discussions tab
- **Documentation**: See docs/ directory
- **Examples**: See examples/ directory

---

**Remember**: The best contributions come from real usage. Use GnawTreeWriter to build GnawTreeWriter—this dogfooding practice makes the tool better for everyone! 🐶✨

---

## AI-Friendly Features

For complete documentation on AI-optimized features, see [docs/AI_FRIENDLY.md](docs/AI_FRIENDLY.md).

### Quick Commands
```bash
# Token-aware analysis
gnawtreewriter analyze src/main.rs --format summary

# Code compression (~70% reduction)
gnawtreewriter compress src/main.rs --stats

# Project packing for AI context
gnawtreewriter pack . --compress --format markdown

# Intelligent file curation
gnawtreewriter curate "authentication" --max-tokens 5000
```

### MCP Tools
All features available as MCP tools: `compress`, `pack`, `curate`

---

## Language rule — English for every durable artifact (BINDING)

The operator clarified (2026-12-23): the preference to speak Swedish applies
**only to live conversation**. Everything written to disk in this repository
— code, identifiers, comments, warnings, error messages, CLI/MCP descriptions,
docs, skills, instructions, issue logs, changelogs, test messages — must be in
English. The earlier wording "code + JSON in English, only conversation in
Swedish" was misread as "all human prose follows the session language"; that
is the opposite of the intent, and it makes the work harder to share and
recognize outside the Swedish-speaking context.

1. **All new content in English.** New code, identifiers, comments, warnings,
   errors, JSON keys, config/API fields, log lines, docs, skills and tests are
   written in English.
2. **Existing Swedish touched by a change is rewritten in English in the same
   change.** Do not add a separate language sweep just for its own sake; the
   next substantive pass over a surface translates what it touches.
3. **Key structures are atomic.** In a structure of keys (JSON output,
   wire-format, event fields, DB columns) individual keys cannot switch
   language on their own. Either rewrite the WHOLE structure to English
   (breaking change — update every consumer in the same change), or keep it on
   Swedish (its keys are frozen; NEW fields in the SAME structure follow the
   same language). Never mix languages in one structure.
4. **ASCII in code and JSON.** å/ä/ö (and other multi-byte characters) in
   identifiers, JSON keys and machine-read string data should be replaced with
   ASCII when encountered — they are the fuel of the char-boundary panic class
   (Motor2 §28.2, six recurrences). ASCII text tolerates byte slicing; åäö
   text does not. New slice on text → char-safe clipping
   (`chars().take()` pattern).
5. **Conversation only.** Live conversation may follow the operator's language
   (Swedish or English); durable artifacts do not. Warnings and error messages
   are product surface and are always English.

---

*Version 2.0 - Rewritten to focus on contributing and dogfooding rather than end-user usage*
