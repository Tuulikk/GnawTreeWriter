//! Daemon identity for GTW's own MCP daemons.
//!
//! WHY THIS FILE EXISTS (owner directive 2026-11-27 point 3)
//! ---------------------------------------------------------
//! `scripts/daemon-hygiene.sh` decided from CPU time, age and binary state. The
//! owner's correction was precise: *"CPU time is an observation, not proof that a
//! process is abandoned. No automatic destructive action based on age, CPU time or
//! absence of observed connection alone."*
//!
//! This module does not replace that script — it gives it a FACT to act on instead
//! of a heuristic. It follows the contract Motor2 and gnawdriver already arrived at
//! (see their `ProcessGeneration` / `RoleRecord`, and gnawdriver's handover of
//! 2026-11-27), because a second, competing identity scheme would be the exact
//! duplication the owner asked me to avoid:
//!
//!   * identity is `(pid, start_ticks, boot_id)` — a PID alone is a number Linux
//!     REUSES, so a reclaimed pid must never inherit the earlier process's identity;
//!   * every field is OBSERVED from /proc, never derived from the tool's own
//!     bookkeeping (their lesson: the registry can be incomplete, misattributed, or
//!     written by another code vintage — a /proc crossing is stronger for the
//!     question "does this process exist");
//!   * liveness is a MEASUREMENT, not a verdict: this module reports what it sees
//!     and provides `may_intervene`, which is deliberately conservative.
//!
//! WHAT IS DELIBERATELY NOT HERE: no kill, no signal, no automatic action. Deciding
//! to terminate is a judgement about a SESSION, and a GTW daemon may be another
//! session's only MCP channel. `scripts/daemon-hygiene.sh` performs any termination,
//! and only after this module has said the process is provably inert.

/// One observed daemon process, identified the way Linux actually identifies it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonIdentity {
    pub pid: u32,
    /// `/proc/<pid>/stat` field 22 — clock ticks since boot.
    pub start_ticks: u64,
    /// `/proc/sys/kernel/random/boot_id` — ticks alone collide across boots.
    pub boot_id: String,
}

/// Everything observed about one daemon, each field with its own provenance.
///
/// The owner's distinction, restated by gnawdriver: *source, currency, relevance,
/// reliability and what it can actually prove* are five different questions. So the
/// fields are separate and named rather than collapsed into a "status".
#[derive(Debug, Clone)]
pub struct DaemonObservation {
    pub identity: DaemonIdentity,
    /// Minutes since the process started.
    pub age_minutes: u64,
    /// CPU seconds consumed (utime+stime). An OBSERVATION, not a verdict.
    pub cpu_seconds: u64,
    /// Resident bytes.
    pub rss_bytes: u64,
    /// The binary path the process is running; `None` when it was deleted from disk.
    pub exe_on_disk: Option<String>,
    /// Parent pid, when it can be read.
    pub parent_pid: Option<u32>,
    /// Is the parent still alive? — the strongest signal for "is a client attached".
    pub parent_alive: bool,
    /// What fd 0 points at: a socket/pipe means a live channel, a file or a
    /// terminal means the client is gone.
    pub stdin_is_channel: bool,
    /// The working directory the daemon was started in — its project root.
    pub cwd: String,
}

impl DaemonObservation {
    /// A live client channel: parent alive AND stdin still a socket/pipe.
    ///
    /// This is the strongest single signal, and it is the one the previous
    /// heuristic lacked. Measured 2026-11-27: every `(deleted)` daemon on this
    /// machine had both, including one with 0s CPU after 47 minutes — it was idle
    /// because its CLIENT was idle, not because it was abandoned, and a CPU-based
    /// rule would have killed that client's only MCP connection.
    pub fn has_live_channel(&self) -> bool {
        self.parent_alive && self.stdin_is_channel
    }

    /// May this process be terminated as abandoned?
    ///
    /// Deliberately conservative, and deliberately a SEPARATE question from "is it
    /// stale". Every clause must hold:
    ///   * no live client channel (nobody can be using it), AND
    ///   * the binary it runs is gone from disk (a new build exists), AND
    ///   * it has consumed no CPU (it has not served a request), AND
    ///   * it is old enough that a human would agree it is idle.
    ///
    /// A process that fails ANY clause is reported and left alone. `--force-stale`
    /// in the script exists for the deliberate override — that is a human decision
    /// with the table in front of them, not something this function decides.
    pub fn may_intervene(&self, min_idle_minutes: u64) -> bool {
        !self.has_live_channel()
            && self.exe_on_disk.is_none()
            && self.cpu_seconds == 0
            && self.age_minutes >= min_idle_minutes
    }

    /// Why `may_intervene` said what it said — never a bare boolean.
    ///
    /// A refusal that does not name its reason teaches nothing, and the operator
    /// cannot tell "safe" from "unknown" (gnawdriver's finding: `not_proven` must
    /// never read as `verified`).
    pub fn verdict(&self, min_idle_minutes: u64) -> String {
        if self.has_live_channel() {
            return "KEEP: live client channel (parent alive + stdin still a socket/pipe) \
                    — this may be a session's only MCP connection"
                .to_string();
        }
        if self.exe_on_disk.is_some() {
            return "KEEP: running the binary currently on disk (no version drift)".to_string();
        }
        if self.cpu_seconds > 0 {
            return format!(
                "KEEP: has served work ({}s CPU) — idle time cannot be equated with \
                 abandonment",
                self.cpu_seconds
            );
        }
        if self.age_minutes < min_idle_minutes {
            return format!(
                "KEEP: younger than the {}m idle threshold ({}m)",
                min_idle_minutes, self.age_minutes
            );
        }
        "INERT: no channel, deleted binary, no CPU, idle past the threshold — safe to \
         reap if the operator chooses"
            .to_string()
    }
}

/// Read the boot id once — it distinguishes processes across reboots, where tick
/// counts repeat.
fn boot_id() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// `/proc/<pid>/stat` field 22 (starttime), 1-based field numbering.
fn start_ticks(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The comm field is parenthesised and may contain spaces, so split AFTER it.
    let rest = stat.rsplit_once(')')?.1;
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// CPU seconds consumed: utime (14) + stime (15).
fn cpu_seconds(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.rsplit_once(')')?.1;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // After the comm field, utime is index 11 and stime is 12 (fields 14/15 overall).
    let utime: u64 = fields.get(11)?.parse().ok()?;
    let stime: u64 = fields.get(12)?.parse().ok()?;
    // CLK_TCK is 100 on every mainstream Linux build.
    Some((utime + stime) / 100)
}

fn rss_bytes(pid: u32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/statm"))
        .ok()
        .and_then(|s| {
            s.split_whitespace()
                .nth(1)
                .and_then(|n| n.parse::<u64>().ok())
        })
        .map(|pages| pages * 4096)
        .unwrap_or(0)
}

/// Observe one pid. `None` when the process is gone or /proc is unreadable — an
/// UNKNOWN state, never a fabricated observation.
pub fn observe(pid: u32) -> Option<DaemonObservation> {
    let ticks = start_ticks(pid)?;
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.rsplit_once(')')?.1;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let ppid: u32 = fields.get(1)?.parse().ok()?;

    // Age from /proc/<pid> mtime, which is the process start time.
    let age_minutes = std::fs::metadata(format!("/proc/{pid}"))
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.elapsed().ok())
        .map(|d| d.as_secs() / 60)
        .unwrap_or(0);

    let exe = std::fs::read_link(format!("/proc/{pid}/exe")).ok();
    let exe_on_disk = exe.as_ref().and_then(|p| {
        let s = p.to_string_lossy().to_string();
        if s.contains("(deleted)") {
            None
        } else {
            Some(s)
        }
    });

    let stdin_is_channel = std::fs::read_link(format!("/proc/{pid}/fd/0"))
        .map(|p| {
            let s = p.to_string_lossy();
            s.starts_with("socket:") || s.starts_with("pipe:")
        })
        .unwrap_or(false);

    Some(DaemonObservation {
        identity: DaemonIdentity {
            pid,
            start_ticks: ticks,
            boot_id: boot_id(),
        },
        age_minutes,
        cpu_seconds: cpu_seconds(pid).unwrap_or(0),
        rss_bytes: rss_bytes(pid),
        exe_on_disk,
        parent_pid: if ppid > 0 { Some(ppid) } else { None },
        parent_alive: ppid > 0 && std::path::Path::new(&format!("/proc/{ppid}")).exists(),
        stdin_is_channel,
        cwd: std::fs::read_link(format!("/proc/{pid}/cwd"))
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(channel: bool, deleted_binary: bool, cpu: u64, age: u64) -> DaemonObservation {
        DaemonObservation {
            identity: DaemonIdentity {
                pid: 1234,
                start_ticks: 999,
                boot_id: "boot".into(),
            },
            age_minutes: age,
            cpu_seconds: cpu,
            rss_bytes: 1,
            exe_on_disk: if deleted_binary {
                None
            } else {
                Some("/bin/x".into())
            },
            parent_pid: Some(1),
            parent_alive: channel,
            stdin_is_channel: channel,
            cwd: "/tmp".into(),
        }
    }

    /// A live channel is NEVER reaped, whatever the CPU/age/binary state.
    #[test]
    fn a_live_channel_outranks_every_other_signal() {
        let obs = sample(true, true, 0, 10_000);
        assert!(
            !obs.may_intervene(30),
            "a connected daemon must never be reaped"
        );
        assert!(obs.verdict(30).starts_with("KEEP"));
        assert!(obs.verdict(30).contains("only MCP connection"));
    }

    /// A daemon that served work is not abandoned just because it is idle now.
    #[test]
    fn having_done_work_blocks_reaping_even_without_a_channel() {
        let obs = sample(false, true, 11, 10_000);
        assert!(!obs.may_intervene(30));
        assert!(obs.verdict(30).contains("has served work"));
    }

    /// The genuinely inert case the script may act on.
    #[test]
    fn a_provably_inert_daemon_may_be_reaped() {
        let obs = sample(false, true, 0, 500);
        assert!(obs.may_intervene(30));
        assert!(obs.verdict(30).starts_with("INERT"));
    }

    /// A daemon on the CURRENT binary is kept — no version drift, no reason.
    #[test]
    fn a_current_binary_is_kept() {
        let obs = sample(false, false, 0, 10_000);
        assert!(!obs.may_intervene(30));
        assert!(obs.verdict(30).contains("currently on disk"));
    }

    /// A young daemon is kept even when otherwise inert.
    #[test]
    fn a_young_daemon_is_kept() {
        let obs = sample(false, true, 0, 2);
        assert!(!obs.may_intervene(30));
        assert!(obs.verdict(30).contains("younger"));
    }

    /// Identity is pid+ticks+boot: a reclaimed pid must not look like the old one.
    #[test]
    fn a_reclaimed_pid_is_a_different_identity() {
        let a = DaemonIdentity {
            pid: 100,
            start_ticks: 1,
            boot_id: "b1".into(),
        };
        let b = DaemonIdentity {
            pid: 100,
            start_ticks: 2,
            boot_id: "b1".into(),
        };
        let c = DaemonIdentity {
            pid: 100,
            start_ticks: 1,
            boot_id: "b2".into(),
        };
        assert_ne!(a, b, "same pid, different start tick = different process");
        assert_ne!(a, c, "same ticks, different boot = different process");
        assert_eq!(
            a,
            DaemonIdentity {
                pid: 100,
                start_ticks: 1,
                boot_id: "b1".into()
            }
        );
    }

    /// Observing a pid that does not exist must be None, not a zero-filled record.
    #[test]
    fn an_absent_pid_is_unknown_not_fabricated() {
        // PID 0 is the kernel scheduler and never has /proc/0/stat a normal user can
        // read as a process; use a very high pid that cannot exist.
        assert!(observe(4_194_303).is_none(), "an absent pid must be None");
    }
}
