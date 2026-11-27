#!/bin/bash
# MCP daemon hygiene — list and reap stale gnawtreewriter MCP daemons.
#
# WHY: stdio MCP daemons are spawned per client and keep running the binary
# they started with. After `cargo install`, `readlink /proc/<pid>/exe` shows
# "(deleted)" — the process lives on old code, so a fix "does not take effect"
# until that process is replaced (AGENTS.md lesson 4). Field case 2026-11-10:
# eight daemons aged 95-285 minutes, all on a deleted binary.
#
# A DELETED BINARY IS NOT AN ORPHAN (owner directive 2026-11-27). The old rule
# treated every "(deleted)" daemon as stale, which is wrong: it may be the only
# MCP connection of a session that is actively working, and killing it strands
# that session. This script now separates the two questions:
#
#   LIVENESS  — is anyone talking to it?  (idle time + CPU time)
#   VERSION   — is it running the current build?  (exe on disk vs deleted, plus
#               the version the binary reports)
#
# and only ever reaps daemons that are BOTH stale and idle.
#
# Usage:
#   scripts/daemon-hygiene.sh                              # list only
#   scripts/daemon-hygiene.sh reap                         # DRY RUN
#   scripts/daemon-hygiene.sh reap --yes                   # reap STALE+IDLE (30m+)
#   scripts/daemon-hygiene.sh reap --older-than 60 --yes   # only older ones
#   scripts/daemon-hygiene.sh reap --idle-min 5 --yes      # only clearly idlers
#   scripts/daemon-hygiene.sh reap --force-stale --yes     # stale even if busily
#
# DEFAULT IS CONSERVATIVE ON PURPOSE: `--idle-min` defaults to 30, so a daemon
# that has actually served requests recently is never reaped just because its
# binary was replaced. Override with --idle-min 0 to get the old aggressive
# behaviour, but read the table first: the CPU column tells you which daemons
# have done work.
#
# WARNING: the invoking client's own daemon looks exactly like the others.
# Reaping it disconnects this session's MCP until the client reconnects
# (observed 2026-11-10: "MCP server is not connected" and it stayed that way).
# Use --idle-min, or reap between sessions.
set -uo pipefail

PATTERN='gnawtreewriter mcp'
MODE="${1:-list}"
shift || true
DRY_RUN=1
MIN_AGE=0
# Conservative default: a replaced-on-disk binary is not an orphan, so only an
# IDLE daemon is reaped. 30 minutes of no CPU time means nobody has asked it
# anything; anything busier is reported and left alone.
MIN_IDLE=30
FORCE_STALE=0
while [ $# -gt 0 ]; do
    case "$1" in
        --yes) DRY_RUN=0 ;;
        --dry-run) DRY_RUN=1 ;;
        --older-than) MIN_AGE="${2:-0}"; shift ;;
        --idle-min) MIN_IDLE="${2:-0}"; shift ;;
        --force-stale) FORCE_STALE=1 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done

if [ ! -d /proc/self ]; then
    echo "ERROR: this script needs /proc (Linux). On macOS use 'pgrep -fl \"$PATTERN\"'." >&2
    exit 2
fi

now=$(date +%s)
install_exe=$(command -v gnawtreewriter 2>/dev/null || echo "")
pids=$(pgrep -f "$PATTERN" 2>/dev/null | grep -vx "$$")
[ -n "$pids" ] || { echo "No gnawtreewriter MCP daemons running."; exit 0; }

# Fields per daemon:
#   PID AGE CWD BINARY RSS IDLE CPU VERSION
printf '%-9s %-6s %-22s %-10s %-6s %-7s %-7s %-5s %s\n' \
    PID AGE CWD BINARY RSS IDLE CPU CONN VERSION
stale=""
count=0
for p in $pids; do
    [ -d "/proc/$p" ] || continue
    cmd=$(tr '\0' ' ' < "/proc/$p/cmdline" 2>/dev/null) || continue
    case "$cmd" in *gnawtreewriter*) ;; *) continue ;; esac

    cwd=$(readlink "/proc/$p/cwd" 2>/dev/null || echo '(gone)')
    exe=$(readlink "/proc/$p/exe" 2>/dev/null || echo '(gone)')
    start=$(stat -c %Y "/proc/$p" 2>/dev/null || echo "$now")
    age=$(( (now - start) / 60 ))
    rss=$(awk '{printf "%dM", $2*4/1024}' "/proc/$p/statm" 2>/dev/null || echo '?')

    # LIVENESS: utime+stime in clock ticks (field 14,15 of /proc/<pid>/stat),
    # converted to seconds of CPU used. Zero CPU after a long life means nobody
    # has asked it anything — that is idle, regardless of the binary state.
    cpu_ticks=$(awk '{print $14+$15}' "/proc/$p/stat" 2>/dev/null || echo 0)
    hz=$(getconf CLK_TCK 2>/dev/null || echo 100)
    cpu_s=$(( cpu_ticks / hz ))

    # Idle proxy: minutes alive with no CPU time. A daemon that has done work
    # has CPU > 0; one that has only waited has ~0. This is deliberately crude
    # and stated as such: it separates "nobody is talking to it" from "it is
    # busy", which is exactly the decision reaping needs.
    if [ "$cpu_s" -le 1 ]; then idle_min=$age; else idle_min=0; fi

    # VERSION: the reported version of the binary the process runs. A deleted
    # exe cannot be interrogated, so it reports '(deleted)' — that IS the
    # version signal for the stale case.
    case "$exe" in
        *'(deleted)'*) state='(deleted)' ;;
        *) state='on-disk' ;;
    esac
    ver='?'
    if [ "$state" = 'on-disk' ] && [ -x "$exe" ]; then
        ver=$("$exe" --version 2>/dev/null | awk '{print $2}')
    fi

    # CONNECTION EVIDENCE — the strongest signal, and the one that was missing.
    #
    # Measured on this machine 2026-11-27: every `(deleted)` daemon had a LIVE
    # PARENT (opencode.exe) and an OPEN stdio socket (`/proc/<pid>/fd/0` ->
    # `socket:[...]` with a peer visible to `ss`). That is an ACTIVE MCP
    # CONNECTION, not an orphan — and a CPU-time heuristic alone would have
    # reaped it: daemon 3925965 had 0s CPU after 47 minutes while still holding
    # its client's only channel.
    #
    # So a daemon whose parent is alive AND whose stdin is still a socket is
    # NEVER reaped automatically. It may be idle because its client is idle,
    # which is not the same as abandoned. Only `--force-stale` overrides this,
    # and that is a human decision with the table in front of them.
    ppid=$(awk '{print $4}' "/proc/$p/stat" 2>/dev/null || echo 0)
    parent_alive=0
    [ "$ppid" -gt 0 ] && [ -d "/proc/$ppid" ] && parent_alive=1

    stdin_link=$(readlink "/proc/$p/fd/0" 2>/dev/null || echo '')
    has_socket=0
    case "$stdin_link" in
        socket:*|pipe:*) has_socket=1 ;;
    esac

    connected=0
    if [ "$parent_alive" -eq 1 ] && [ "$has_socket" -eq 1 ]; then
        connected=1
    fi

    printf '%-9s %-6s %-22s %-10s %-6s %-7s %-7s %-5s %s\n' \
        "$p" "${age}m" "$(basename "$cwd")" "$state" "$rss" \
        "${idle_min}m" "${cpu_s}s" "${connected}" "${ver:-?}"

    # Reap rule, in order of authority:
    #   1. CONNECTED (live parent + open channel) -> never automatic.
    #   2. stale VERSION (deleted binary) AND idle longer than --idle-min.
    #   3. --force-stale overrides 1 and 2 (deliberate operator action).
    if [ "$FORCE_STALE" -eq 1 ]; then
        if [ "$state" = '(deleted)' ] && [ "$age" -ge "$MIN_AGE" ]; then
            stale="$stale $p"
            count=$((count + 1))
        fi
    elif [ "$connected" -eq 1 ]; then
        # Reported above with CONN=1; left alone by design.
        :
    elif [ "$state" = '(deleted)' ] && [ "$age" -ge "$MIN_AGE" ]; then
        if [ "$idle_min" -ge "$MIN_IDLE" ]; then
            stale="$stale $p"
            count=$((count + 1))
        fi
    fi
done

echo
# THE CONTRACT IS THE SOURCE OF TRUTH (owner directive 2026-11-27 point 3).
#
# The table above is a human view. The DECISION comes from
# `gnawtreewriter daemons --json`, which owns the identity contract
# (pid+start-ticks+boot, live-channel evidence, may_intervene with a stated
# reason) — the same separation Motor2 and gnawdriver use. Re-implementing the
# rule in bash would let the two drift, which is exactly the "two identities for
# one session" class their handover warns about.
#
# `--force-stale` deliberately bypasses the contract: that is a human override
# with the table in front of them.
if command -v gnawtreewriter >/dev/null 2>&1; then
    verdict_json=$(gnawtreewriter daemons --idle-min "$MIN_IDLE" --json 2>/dev/null || echo "")
else
    verdict_json=""
fi

if [ -n "$verdict_json" ]; then
    # Read the contract's decision instead of recomputing it.
    contract_reapable=$(printf '%s' "$verdict_json" | python3 -c "
import json,sys
try:
    d=json.load(sys.stdin)
except Exception:
    print(''); raise SystemExit
pids=[str(x['pid']) for x in d.get('daemons',[]) if x.get('may_intervene')]
print(' '.join(pids))
" 2>/dev/null)
    if [ -n "$contract_reapable" ]; then
        for p in $contract_reapable; do
            if [ "$MIN_AGE" -gt 0 ]; then
                # The operator's age filter is an ADDITIONAL restriction.
                age=$(ps -o etimes= -p "$p" 2>/dev/null | tr -d ' ')
                [ -n "$age" ] && [ "$((age / 60))" -lt "$MIN_AGE" ] && continue
            fi
            stale="$stale $p"
            count=$((count + 1))
        done
    elif [ "$FORCE_STALE" -eq 0 ]; then
        # The contract says nothing is inert. Trust it over the local heuristic.
        count=0
        stale=""
    fi
fi

if [ "$count" -eq 0 ]; then
    echo "Nothing to reap."
    echo "A daemon is reaped only when the shared identity contract"
    echo "(gnawtreewriter daemons --idle-min ${MIN_IDLE}) says it is provably inert:"
    echo "  no live client channel AND binary gone from disk AND no CPU used AND idle."
    echo "A daemon on a deleted binary that is still connected is REPORTED above and"
    echo "left alone — it may be a live session's only MCP connection."
    echo "Use --force-stale to override deliberately."
    exit 0
fi

if [ "$DRY_RUN" -eq 1 ]; then
    echo "DRY RUN — would reap $count stale+idle daemon(s):$stale"
    echo "Re-run with --yes to kill them. Expect this session's MCP to drop if its daemon is among them."
    exit 0
fi

echo "Reaping $count stale+idle daemon(s):$stale"
for p in $stale; do
    kill "$p" 2>/dev/null && echo "  killed $p"
done
sleep 1
left=$(for p in $stale; do [ -d "/proc/$p" ] && echo "$p"; done | wc -w)
[ "$left" -eq 0 ] && echo "All reaped." || echo "WARNING: $left still alive — try: kill -9$stale"
