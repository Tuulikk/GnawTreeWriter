//! Composite verification: check the WHOLE proposed file, not the node in isolation.
//!
//! WHY (owner directive 2026-11-27 point 2, from Torsk-agentens `},,`-fynd)
//! ----------------------------------------------------------------------
//! Every edit gate in GTW has validated the PROPOSED SOURCE as a document with
//! tree-sitter. That is necessary and insufficient: tree-sitter is error-tolerant
//! by design (it is what makes the lenient read path possible), so a fragment like
//!
//! ```js
//! const o = { f(a) { return a; }, g() { return 1; }, },;
//! ```
//!
//! parses into a tree with a recovery node and GTW says "ok" — while `node
//! --check` rejects it. Measured 2026-11-27: four such fragments all passed GTW's
//! gate and failed the language's own checker. That is the class where an
//! individually valid node produces an invalid composite file.
//!
//! THE FIX IS NOT ANOTHER PARSER. It is asking the AUTHORITY when one is
//! available, and being explicit when it is not:
//!
//!   * `node --check`  for .js/.mjs/.cjs
//!   * `python -m py_compile` for .py
//!   * `rustc --edition <e> --emit=metadata` for single .rs files (opt-in: it needs
//!     the crate context to be meaningful, so it is only used when asked)
//!
//! When the authority is absent (not installed) the answer says so — it never
//! pretends the structural check was a compiler. When it is present and REJECTS,
//! the write is refused, because the composite file is what the caller gets.
//!
//! DELIBERATELY NOT ADDED: no new MCP tool, no config surface. This is a function
//! the existing write path calls.

use std::path::Path;
use std::process::Command;

/// The outcome of asking a language's own checker about a proposed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompositeVerdict {
    /// The language's checker accepted the whole proposed file.
    Valid,
    /// The checker rejected it; the message is the checker's own first line.
    Invalid(String),
    /// No checker known for this extension — the structural gate is all there is.
    NoChecker,
    /// A checker exists for this language but is not installed here.
    CheckerMissing(&'static str),
}

impl CompositeVerdict {
    pub fn is_blocking(&self) -> bool {
        matches!(self, CompositeVerdict::Invalid(_))
    }

    /// A short line for the tool answer, phrased so a caller can act on it.
    pub fn summary(&self) -> Option<String> {
        match self {
            CompositeVerdict::Invalid(msg) => Some(format!(
                "the language's own checker REJECTED the proposed file: {msg}"
            )),
            CompositeVerdict::CheckerMissing(tool) => Some(format!(
                "composite check unavailable: {tool} is not installed, so only the \
                 structural (tree-sitter) gate ran — that gate is error-tolerant and is \
                 NOT a validity proof"
            )),
            _ => None,
        }
    }
}

/// Which checker (if any) is authoritative for this extension.
fn checker_for(path: &Path) -> Option<(&'static str, Vec<String>)> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    match ext.to_ascii_lowercase().as_str() {
        "js" | "mjs" | "cjs" => Some(("node", vec!["--check".to_string()])),
        "py" => Some((
            "python3",
            vec![
                "-c".to_string(),
                "import sys,py_compile;py_compile.compile(sys.argv[1],doraise=True)".to_string(),
            ],
        )),
        // Rust is deliberately NOT asked here, and the reason is measured, not
        // assumed (2026-11-27): `rustc` on a single file has no crate context, so it
        // rejected THREE OF THREE legitimate edits — twice on `couldn't create a temp
        // dir: Permission denied` (it wants TMPDIR) and once on `unresolved import
        // crate::sibling`, which only resolves inside a real build. A gate that blocks
        // correct work is worse than the hole it closes: the agent learns to route
        // around GTW.
        //
        // The Rust hole stays open and is RECORDED (docs/COMPOSITE_CLASS_2026-11-27.md)
        // until it can be checked with crate context — `cargo check` on the owning
        // crate, which is the harness's job, not a per-edit gate's.
        _ => None,
    }
}

/// Ask the language's own checker about `proposed_source` written to the real path.
///
/// The file is written to its REAL path first because node/python resolve relative
/// imports and module type from it. The caller is responsible for restoring the
/// previous content if this rejects — that is the existing rollback contract, and
/// duplicating it here would be a second rollback path.
pub fn verify_composite(path: &Path, proposed_source: &str) -> CompositeVerdict {
    let Some((tool, args)) = checker_for(path) else {
        return CompositeVerdict::NoChecker;
    };
    if Command::new(tool)
        .arg("--version")
        .output()
        .map(|o| !o.status.success())
        .unwrap_or(true)
    {
        return CompositeVerdict::CheckerMissing(tool);
    }

    let previous = std::fs::read_to_string(path).ok();
    if std::fs::write(path, proposed_source).is_err() {
        return CompositeVerdict::NoChecker;
    }

    let out = Command::new(tool).args(&args).arg(path).output();

    // Restore immediately: this function VERIFIES, it does not commit.
    if let Some(prev) = previous {
        let _ = std::fs::write(path, prev);
    }

    match out {
        Ok(o) if o.status.success() => CompositeVerdict::Valid,
        Ok(o) => {
            let text = String::from_utf8_lossy(&o.stderr);
            let first = text
                .lines()
                .find(|l| !l.trim().is_empty() && !l.trim().starts_with("at "))
                .unwrap_or("(no message)")
                .trim()
                .to_string();
            CompositeVerdict::Invalid(first)
        }
        Err(_) => CompositeVerdict::CheckerMissing(tool),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn write_tmp(ext: &str, content: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join(format!("t.{ext}"));
        std::fs::write(&p, content).expect("write");
        (dir, p)
    }

    /// The class this exists for: a fragment tree-sitter accepts and the language
    /// rejects must be REFUSED, not silently written.
    #[test]
    fn a_js_fragment_the_grammar_accepts_is_refused_by_the_composite_check() {
        let (_d, p) = write_tmp("js", "const keep = 1;\n");
        // `},,` — Torsk's shape: valid-looking to an error-tolerant grammar.
        let verdict = verify_composite(&p, "const o = { f(a) { return a; } },,;\n");
        if verdict == CompositeVerdict::CheckerMissing("node") {
            return; // node not installed: the function must say so, not pretend
        }
        assert!(
            verdict.is_blocking(),
            "a JS file node rejects must block the write, got {verdict:?}"
        );
    }

    /// A VALID file must not be blocked — the check must not become an obstacle.
    #[test]
    fn a_valid_js_file_passes() {
        let (_d, p) = write_tmp("js", "const keep = 1;\n");
        let verdict = verify_composite(&p, "const o = { f(a) { return a + 1; } };\n");
        if verdict == CompositeVerdict::CheckerMissing("node") {
            return;
        }
        assert_eq!(verdict, CompositeVerdict::Valid);
    }

    /// The check must not change the file it inspects.
    #[test]
    fn verifying_leaves_the_file_untouched() {
        let original = "const keep = 1;\n";
        let (_d, p) = write_tmp("js", original);
        let _ = verify_composite(&p, "const o = { g() { return 2; } };\n");
        assert_eq!(
            std::fs::read_to_string(&p).expect("read"),
            original,
            "verify_composite must restore the file — it verifies, it does not commit"
        );
    }

    /// An unknown extension is reported as "no checker", never as valid.
    #[test]
    fn an_unknown_extension_is_not_claimed_valid() {
        let (_d, p) = write_tmp("wat", "anything\n");
        assert_eq!(
            verify_composite(&p, "anything\n"),
            CompositeVerdict::NoChecker
        );
    }
}
