//! Capability registry - the ONE source mapping file types to what GTW
//! features may assume about them.
//!
//! Every feature-level extension list in the codebase derives from the
//! functions here; hardcoded duplicates were the root cause of Markdown
//! being invisible to code_index/sense/curate/state/explore while the
//! parser existed all along (docs/RAPPORT-MARKDOWN-UPPTAGNING-2026-12-01).
//!
//! Inclusion is PER CAPABILITY, never blanket: a format joins a feature only
//! when its parsed trees carry what that feature indexes. Measured basis
//! (2026-12-02, `gnawtreewriter list` on repo files):
//!   - Markdown: sections are named by heading text (README.md 33 named
//!     nodes, docs/ARCHITECTURE.md 47) -> structural items + semantic
//!     units + project file.
//!   - TOML/YAML/JSON: real trees, token soup - Cargo.toml 1090 nodes /
//!     0 named, gnawtreewriter.yaml 0 named, package.json 0 named ->
//!     project files only (text-level read/hash/rank); never item
//!     extraction, never embedding. Re-measure before promoting.
//!
//! The tests at the bottom weld this registry to the parser factory:
//! every extension listed here must resolve to a REAL parser, and
//! `registered_extensions` (mod.rs) is derived from the parsers
//! themselves, so factory drift goes red instead of silent.

/// Extensions whose parsed trees yield NAMED structural items worth listing
/// in the code_index store (functions/structs/classes; Markdown: sections
/// named by their heading text). An extension without a real parser, or one
/// whose trees name nothing (measured: TOML/YAML/JSON), MUST stay out -
/// content-free rows look indexed and are worse than an honest absence.
pub fn structural_index_extensions() -> Vec<&'static str> {
    let mut v = source_code_extensions();
    v.extend_from_slice(&["md", "markdown"]);
    v
}

/// Extensions with meaningful semantic units for the vector index (sense
/// satellite + zoom). Same measured basis as structural: Markdown sections
/// embed as prose units; config formats stay out until their trees yield
/// embeddable units (measured 0 named nodes, 2026-12-02).
pub fn semantic_index_extensions() -> Vec<&'static str> {
    let mut v = source_code_extensions();
    v.extend_from_slice(&["md", "markdown"]);
    v
}

/// Files worth tracking as PROJECT files for curate/explore/state/stats:
/// code + docs + config. Broad on purpose - these features read text, hash
/// and rank; they claim no structure, so a format with no named items is
/// still a legitimate member (README is usually the first file to read).
pub fn project_file_extensions() -> Vec<&'static str> {
    let mut v = source_code_extensions();
    v.extend_from_slice(&["md", "markdown", "toml", "yaml", "yml", "json"]);
    v
}

/// Code extensions every index treats as first-class - the shared tail of
/// the capability sets above (five hand-maintained lists used to answer five
/// different questions about the same project; this is that tail, once).
pub fn source_code_extensions() -> Vec<&'static str> {
    vec![
        "rs", "py", "pyi", "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "go", "java",
        "kt", "kts", "c", "cc", "cpp", "cxx", "h", "hpp", "hxx", "cs", "php", "rb", "zig", "swift",
        "dart", "css", "sql", "qml", "slint", "svelte", "sh", "bash",
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_extension_has_a_real_parser() {
        let registered = crate::parser::registered_extensions();
        let lists = [
            structural_index_extensions(),
            semantic_index_extensions(),
            project_file_extensions(),
        ];
        for list in &lists {
            for ext in list {
                assert!(
                    registered.iter().any(|r| r.eq_ignore_ascii_case(ext)),
                    "'{ext}' is listed in the capability registry but no parser registers it"
                );
            }
        }
    }

    #[test]
    fn structural_implies_semantic_implies_project() {
        for ext in structural_index_extensions() {
            assert!(
                semantic_index_extensions().contains(&ext),
                "'{ext}' is structural but not semantic"
            );
            assert!(
                project_file_extensions().contains(&ext),
                "'{ext}' is semantic but not a project file"
            );
        }
    }
}
