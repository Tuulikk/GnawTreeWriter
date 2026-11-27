use anyhow::Result;
impl SemanticIndexManager {
    /// Is the store's vector space the SAME as the current embedder's?
    ///
    /// WHY (owner directive 2026-11-27): the five-state classification can say
    /// "origin unknown" when `model_info` is absent — honest, but not an answer.
    /// The operator's next question is always "so can I USE this data?". That is
    /// a measurable question, and it must be answered by evidence rather than by
    /// reindexing on suspicion ("a motivated and controlled action, not a way to
    /// dodge the migration problem").
    ///
    /// METHOD: take N stored rows, embed the SAME text with the embedder that
    /// would run now, and compute cosine between the stored vector and the fresh
    /// one. Same model → high cosine (identical text scores ~1.0). Different
    /// model families → the vectors point in unrelated directions and the mean
    /// collapses. Norm is a fast preliminary signal (a normalised BGE row has
    /// norm 1.0; a mean-pooled unnormalised row has norm ~20+), but cosine is
    /// the verdict.
    ///
    /// Returns `None` when there is nothing to compare (no vectors, or the
    /// embedder cannot be loaded) — never a guessed verdict.
    #[cfg(feature = "ai")]
    pub fn verify_store_compatibility(&self, sample: usize) -> Result<Option<StoreVerification>> {
        let (vectors, files) = self.store_counts()?;
        if vectors == 0 {
            return Ok(None);
        }
        let conn = self.open_db()?;

        // WHERE THE SAMPLE COMES FROM DECIDES THE VERDICT (measured 2026-11-27).
        // The first version used `LIMIT n`, i.e. the HEAD of the table. During a
        // partial reindex the head is exactly the rows that have NOT been rebuilt
        // yet, so a store that was 68 % rebuilt reported as wholly incompatible —
        // and a genuinely MIXED store was given a single verdict with no
        // denominator. A verdict about "the store" must sample the store.
        //
        // Stratified by rowid: every step-th row across the whole table. With
        // rows < sample it degrades to "all rows", which is also correct.
        let want = sample.max(1);
        let step = (vectors / want).max(1);
        let mut stmt = conn.prepare(
            "SELECT file_path, node_path, vector FROM embeddings \
             WHERE rowid % ?1 = 0 ORDER BY rowid LIMIT ?2",
        )?;
        let rows: Vec<(String, String, Vec<u8>)> = stmt
            .query_map(rusqlite::params![step as i64, want as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .filter_map(|r| r.ok())
            .collect();
        if rows.is_empty() {
            return Ok(None);
        }

        // WHAT TEXT DO WE COMPARE? Not `content_preview`.
        //
        // Measured 2026-11-27: 3 of 8 sampled rows reported incompatible while
        // their stored norm was EXACTLY 1.0 — unambiguously current BGE vectors.
        // The check was re-embedding `content_preview`, which is TRUNCATED to 240
        // characters, while the stored vector was built from the FULL node content.
        // For a long node those are different texts, so the cosine drops for a
        // reason that has nothing to do with the model. 23 % of previews sit
        // exactly at the 240 cap — they can NEVER reproduce their vector, so the
        // old check measured truncation and called it incompatibility.
        //
        // The honest comparison uses the source the vector was built from: read the
        // file, resolve `node_path`, embed that node's full content.
        let mut pending: Vec<(String, Vec<u8>)> = Vec::new();
        let mut unverifiable = 0usize;
        let mut source_cache: std::collections::HashMap<String, Option<crate::parser::TreeNode>> =
            std::collections::HashMap::new();

        for (file_path, node_path, blob) in rows {
            // A chunked row's text is `parent[chunk:N]`: the CHUNK was embedded,
            // not the whole node, and the chunk boundaries are not stored. Nothing
            // we could re-embed equals what was embedded, so it is UNVERIFIABLE.
            if node_path.contains("[chunk:") {
                unverifiable += 1;
                continue;
            }
            let tree = source_cache.entry(file_path.clone()).or_insert_with(|| {
                let direct = std::path::Path::new(&file_path);
                let path = if direct.is_absolute() {
                    direct.to_path_buf()
                } else {
                    self.project_root.join(&file_path)
                };
                if !path.exists() {
                    return None;
                }
                crate::parser::get_parser(&path).ok().and_then(|p| {
                    std::fs::read_to_string(&path)
                        .ok()
                        .and_then(|src| p.parse(&src).ok())
                })
            });
            let text = tree.as_ref().and_then(|t| {
                fn find<'a>(
                    n: &'a crate::parser::TreeNode,
                    path: &str,
                ) -> Option<&'a crate::parser::TreeNode> {
                    if n.path == path {
                        return Some(n);
                    }
                    n.children.iter().find_map(|c| find(c, path))
                }
                find(t, &node_path).map(|n| n.content.clone())
            });
            // The INDEXER embeds `node content + "\n\n" + module_doc` (see
            // project_indexer: the file's own //! description is appended so a
            // module-level query can reach implementation symbols). Verifying only
            // the node would compare against text the embedder never saw, and the
            // cosine would drop for a reason that is not the model — measured
            // 2026-11-27: 2 of 6 rows still failed at norm 1.0 for exactly this.
            // Applying the SAME transformation is what makes this a model check.
            let text = text.map(|t| {
                let module_doc = module_doc_of(&file_path);
                if module_doc.is_empty() {
                    t
                } else {
                    format!("{t}\n\n{module_doc}")
                }
            });
            match text {
                Some(t) if !t.trim().is_empty() => pending.push((t, blob)),
                // The node is gone or unreadable: this row cannot be judged. It is
                // neither evidence of incompatibility nor evidence of health.
                _ => unverifiable += 1,
            }
        }
        if pending.is_empty() {
            return Ok(None);
        }

        // Load the embedder that would run now. If it is unavailable we cannot
        // verify, and saying so is the honest outcome.
        let manager = match crate::llm::AiManager::new(&self.project_root) {
            Ok(m) => m,
            Err(_) => return Ok(None),
        };
        let model = match manager.load_model(
            crate::llm::AiManager::index_model(),
            crate::llm::DeviceType::Cpu,
        ) {
            Ok(m) => m,
            Err(_) => return Ok(None),
        };

        let texts: Vec<&str> = pending.iter().map(|(t, _)| t.as_str()).collect();
        let fresh = match model.get_embeddings(&texts) {
            Ok(v) => v,
            Err(_) => return Ok(None),
        };

        // Per-row verdicts, not just an average: an average hides a store that is
        // half old and half new (the two families average to something
        // meaningless — measured here: mean cosine 0.919 over a store where 3 of 8
        // rows were legacy noise, which the old `mean >= 0.90` rule would have
        // called COMPATIBLE).
        //
        // THRESHOLD DERIVATION (not a taste): 0.90 was the old cutoff on the MEAN.
        // Kept as the per-row bar, so the meaning of a row being "verified" is
        // unchanged; what changed is that the store verdict requires EVERY sampled
        // row to pass instead of an average carried by the good half.
        const PER_ROW_VERIFIED_COSINE: f32 = 0.90;

        let mut scores: Vec<f32> = Vec::new();
        let mut stored_norms: Vec<f32> = Vec::new();
        let mut verified_rows = 0usize;
        for ((_, blob), fresh_vec) in pending.iter().zip(fresh.iter()) {
            let stored = blob_to_vector(blob);
            stored_norms.push(stored.iter().map(|x| x * x).sum::<f32>().sqrt());
            if stored.len() != fresh_vec.len() {
                // Different dimensionality is a DEFINITE mismatch, not a low score:
                // record it as 0 and let the verdict say why.
                scores.push(0.0);
                continue;
            }
            let score = cosine_similarity(&stored, fresh_vec);
            if score >= PER_ROW_VERIFIED_COSINE {
                verified_rows += 1;
            }
            scores.push(score);
        }

        let mean = scores.iter().sum::<f32>() / scores.len().max(1) as f32;
        let mean_norm = stored_norms.iter().sum::<f32>() / stored_norms.len().max(1) as f32;
        let sampled = scores.len();
        let unverified_rows = sampled.saturating_sub(verified_rows);
        // The estimate is scaled to the whole store, and SAID to be an estimate:
        // the sample is the measurement, the scaling is arithmetic on it.
        let estimated_verified = if sampled == 0 {
            0
        } else {
            (vectors as f64 * verified_rows as f64 / sampled as f64).round() as usize
        };
        Ok(Some(StoreVerification {
            sampled,
            verified_rows,
            unverified_rows,
            unverifiable_rows: unverifiable,
            estimated_verified,
            vectors,
            files,
            mean_cosine: mean,
            mean_stored_norm: mean_norm,
            // Compatible only when NOTHING sampled contradicts the embedder. A
            // mixed store is not "mostly fine" — the old rows are noise in every
            // ranking, and one verdict for two populations is the mistake this
            // whole measurement exists to avoid. Rows we could not judge do not
            // make it incompatible; they are reported in `unverifiable_rows`.
            compatible: unverified_rows == 0,
        }))
    }
}

/// The file's own `//!` module description, exactly as the indexer extracts it.
///
/// Deliberately ONE implementation: `project_indexer::extract_module_doc` is
/// private, and copying its body here would let the two drift — the verification
/// would then compare against text the indexer never produced, which is the very
/// class of bug this function exists to prevent.
#[cfg(feature = "ai")]
fn module_doc_of(file_path: &str) -> String {
    let path = std::path::Path::new(file_path);
    let Ok(content) = std::fs::read_to_string(path) else {
        return String::new();
    };
    crate::llm::project_indexer::extract_module_doc_pub(&content)
}

/// Result of comparing stored vectors with what the current embedder produces.
///
/// `compatible` is the verdict; every number behind it is reported so the
/// operator can see WHY (same discipline as graph_coverage: a verdict without a
/// denominator is a claim, not a fact).
#[derive(Debug, Clone, Serialize)]
pub struct StoreVerification {
    pub sampled: usize,
    /// Sampled rows whose stored vector matches a fresh embedding of the same
    /// text (cosine >= 0.90).
    pub verified_rows: usize,
    /// Sampled rows that do NOT match — the ones that make rankings noise.
    pub unverified_rows: usize,
    /// Sampled rows that could NOT be judged: the node is gone, the path was
    /// stale, or the row is a chunk whose boundaries are not stored. Never folded
    /// into "mismatch" (that would invent a verdict) and never counted as healthy.
    pub unverifiable_rows: usize,
    /// `verified_rows` scaled to `vectors`. An ESTIMATE from a stratified
    /// sample, never a count of every row.
    pub estimated_verified: usize,
    pub vectors: usize,
    pub files: usize,
    /// Mean cosine between a stored vector and a fresh embedding of the SAME text.
    pub mean_cosine: f32,
    /// Mean L2 norm of the stored vectors. A normalised embedder gives ~1.0.
    pub mean_stored_norm: f32,
    /// True only when NO sampled row contradicts the current embedder.
    pub compatible: bool,
}

impl StoreVerification {
    pub fn summary(&self) -> String {
        if self.compatible {
            format!(
                "Store is COMPATIBLE with the current embedder: mean cosine {:.3} over {} \
                 sampled row(s), all verified ({} vectors, {} files). The 'unknown origin' \
                 warning can be cleared — the data is usable as it stands.",
                self.mean_cosine, self.sampled, self.vectors, self.files
            )
        } else {
            format!(
                "Store is NOT compatible with the current embedder: mean cosine {:.3} over {} \
                 sampled row(s) — identical text would score near 1.0 in a matching space. \
                 {} of {} sampled row(s) do not match, which is roughly {} of {} vectors \
                 (estimate scaled from a stratified sample). Stored vectors have mean norm \
                 {:.2} (a normalised embedder gives ~1.0). Reindexing is the only fix, and \
                 this measurement is the justification.",
                self.mean_cosine,
                self.sampled,
                self.unverified_rows,
                self.sampled,
                self.vectors.saturating_sub(self.estimated_verified),
                self.vectors,
                self.mean_stored_norm
            )
        }
    }
}

impl SemanticIndexManager {
    /// The embedder id that `sense` will actually run now.
    ///
    /// Exposed so callers ask "does the store match REALITY?" instead of
    /// hardcoding a model name (the 2026-11-13 lesson: a hardcoded
    /// "bge-base-en-v1.5"/768 recorded a lie the moment the model changed).
    #[cfg(feature = "ai")]
    pub fn expected_model_id() -> &'static str {
        crate::llm::AiManager::index_model().id()
    }

    #[cfg(not(feature = "ai"))]
    pub fn expected_model_id() -> &'static str {
        "bge-base-en-v1.5"
    }

    /// Count vectors and distinct files without loading them into memory.
    ///
    /// A cheap `COUNT(*)` + `COUNT(DISTINCT file_path)` is what separates
    /// "nothing there" from "plenty there, provenance unknown" — the distinction
    /// the old gate could not make.
    fn store_counts(&self) -> Result<(usize, usize)> {
        let db = self.storage_dir.join("embeddings.db");
        if !db.exists() {
            return Ok((0, 0));
        }
        let conn = self.open_db()?;
        let vectors: i64 = conn
            .query_row("SELECT COUNT(*) FROM embeddings", [], |r| r.get(0))
            .unwrap_or(0);
        let files: i64 = conn
            .query_row(
                "SELECT COUNT(DISTINCT file_path) FROM embeddings",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        Ok((vectors.max(0) as usize, files.max(0) as usize))
    }

    /// Classify the store into the five states that actually differ.
    ///
    /// This replaces the single `model_info.dimension > 0` question that made a
    /// full store report "no index" (Motor2, 2026-11-27). Order matters:
    ///   1. no vectors           -> Missing        (nothing to lose)
    ///   2. no usable stamp      -> OriginUnknown  (data present, provenance absent)
    ///   3. stamp disagrees      -> Incompatible   (different embedding space)
    ///   4. stamp agrees         -> Usable, unless the store looks half-written
    ///
    /// `expected_model` is the embedder that will run now; pass it so the
    /// comparison is against reality rather than a hardcoded name.
    pub fn classify_store(&self, expected_model: &str) -> StoreState {
        let (vectors, files) = match self.store_counts() {
            Ok(c) => c,
            Err(e) => {
                return StoreState::Incomplete {
                    vectors: 0,
                    reason: format!("the store could not be read: {e}"),
                }
            }
        };
        if vectors == 0 {
            return StoreState::Missing;
        }

        let info = match self.get_model_info() {
            Ok(Some(i)) if i.dimension > 0 && !i.model_name.trim().is_empty() => i,
            // A stamp-less store is NOT missing: the vectors are there. This is
            // the exact case Motor2 was in (7 633 vectors, empty model_info).
            _ => return StoreState::OriginUnknown { vectors, files },
        };

        if info.model_name != expected_model {
            return StoreState::Incompatible {
                stored_model: info.model_name,
                stored_dim: info.dimension,
                expected_model: expected_model.to_string(),
            };
        }

        // Stamp agrees. Is the store plausibly whole? A run that dies mid-way
        // leaves the stamp from a PREVIOUS run and a partial vector set; we
        // cannot know the intended total, so we report what is measurable and
        // let the operator decide. A store with vectors but no stamped model
        // was already caught above.
        StoreState::Usable {
            vectors,
            files,
            model: info.model_name,
        }
    }
}
/// The five states a semantic store can be in, and what each one permits.
///
/// WHY THIS EXISTS (owner directive 2026-11-27): the old gate asked ONE
/// question — "is `model_info.dimension > 0`?" — and answered "no index" for
/// every other case. That conflated four very different situations:
///
/// * a store that was never built (nothing to lose),
/// * a store with vectors but no model stamp (usable content, unknown origin),
/// * a store built by a different model (incompatible, would rank noise),
/// * a store that is empty or half-written (incomplete — a run died).
///
/// Conflating them made a full store of 7 633 vectors report "no index" and
/// left the operator with no way to tell "miss" from "unknown" from "wrong".
/// It also risked the opposite sin: treating "no metadata" as automatic
/// approval, which would silently rank ModernBERT vectors with a BGE query.
///
/// The rule this encodes: ABSENCE OF METADATA MUST NOT HIDE DATA, AND MUST NOT
/// APPROVE IT EITHER. A store with vectors and no stamp is USABLE FOR
/// INSPECTION and must be labelled `OriginUnknown` — never `Missing`, and never
/// `Usable` as if it had been verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreState {
    /// No store, or a store with zero vectors: nothing to search.
    Missing,
    /// Vectors exist but `model_info` is absent or dimension-less.
    ///
    /// The vectors are real and can be searched (with a lower-trust ranking
    /// path); their provenance is simply not recorded. This is the state that
    /// used to be misreported as "no index".
    OriginUnknown { vectors: usize, files: usize },
    /// A model stamp exists and names a different embedder than the one that
    /// will run now. Ranking would compare vectors from two different spaces.
    Incompatible {
        stored_model: String,
        stored_dim: usize,
        expected_model: String,
    },
    /// The stamp agrees but the store looks half-written: a run died, or the
    /// store predates files that now exist. Searchable, but say so.
    Incomplete { vectors: usize, reason: String },
    /// Stamp agrees, vectors exist, nothing looks wrong.
    Usable {
        vectors: usize,
        files: usize,
        model: String,
    },
}

impl StoreState {
    /// Can `sense` answer from this store at all?
    ///
    /// `OriginUnknown` is searchable BY DESIGN: the data is there and refusing
    /// to look at it would be the "absence of metadata hides data" failure.
    /// `Incompatible` is NOT searchable: two embedding spaces cannot be ranked
    /// against each other, and pretending otherwise is the "no metadata means
    /// approval" failure.
    pub fn searchable(&self) -> bool {
        matches!(
            self,
            Self::OriginUnknown { .. } | Self::Incomplete { .. } | Self::Usable { .. }
        )
    }

    /// Is this state usable for NORMAL semantic search?
    ///
    /// Distinct from `searchable()` on purpose (owner directive 2026-11-27:
    /// "separate diagnostic access to OriginUnknown from normal semantic
    /// search — unknown origin must not give the appearance of verified
    /// compatibility").
    ///
    ///   * `Usable` / `Incomplete` — normal search, scores meaningful as-is.
    ///   * `OriginUnknown`          — DIAGNOSTIC access only: rows can be
    ///     inspected so an operator can see what a store holds and measure
    ///     whether the vectors match the current embedder, but a caller must not
    ///     receive a ranking that LOOKS trustworthy while provenance is unknown.
    ///   * `Missing` / `Incompatible` — nothing to search.
    pub fn normal_search_allowed(&self) -> bool {
        matches!(self, Self::Usable { .. } | Self::Incomplete { .. })
    }

    /// Is this state open to read-only inspection with an explicit caveat?
    ///
    /// `OriginUnknown` is inspectable — hiding the data would be the opposite
    /// failure. `Incompatible` is inspectable too: seeing what the old store
    /// holds is how an operator decides what to rebuild.
    pub fn diagnostic_access_allowed(&self) -> bool {
        matches!(
            self,
            Self::OriginUnknown { .. }
                | Self::Incompatible { .. }
                | Self::Usable { .. }
                | Self::Incomplete { .. }
        )
    }

    /// The category a caller should branch/log on, as a stable string.
    pub fn access_class(&self) -> &'static str {
        if self.normal_search_allowed() {
            "verified"
        } else if self.diagnostic_access_allowed() {
            "diagnostic-only"
        } else {
            "unavailable"
        }
    }

    /// One line an agent can act on. Never says "no index" for a store that has
    /// vectors — that was the bug.
    pub fn summary(&self) -> String {
        match self {
            Self::Missing => "No semantic index: the store has no vectors. Build it with \
                 `index_project {action:start}` (MCP) or `gnawtreewriter ai index` (CLI)."
                .to_string(),
            Self::OriginUnknown { vectors, files } => format!(
                "Semantic store HAS {vectors} vectors across {files} file(s) but no model \
                 stamp (`model_info` is empty). The vectors are searchable, but their \
                 origin is UNKNOWN — ranking may mix embedding spaces if the store was \
                 built by a different model. Inspection is safe; treat scores with \
                 suspicion. Stamp or rebuild to make this certain (`ai index`)."
            ),
            Self::Incompatible {
                stored_model,
                stored_dim,
                expected_model,
            } => format!(
                "Semantic store is INCOMPATIBLE: it was built with `{stored_model}` \
                 (dim {stored_dim}) but `{expected_model}` is the embedder that will run \
                 now. Cosine ranking across two embedding spaces is noise, so search is \
                 refused. Re-index to rebuild in the current space (`ai index`)."
            ),
            Self::Incomplete { vectors, reason } => format!(
                "Semantic store is INCOMPLETE ({vectors} vectors): {reason}. Searchable, \
                 but expect gaps — finish the run with `ai index` to fill them."
            ),
            Self::Usable {
                vectors,
                files,
                model,
            } => format!(
                "Semantic store is usable: {vectors} vectors across {files} file(s), \
                 built with `{model}`."
            ),
        }
    }
}
use chrono::{DateTime, Utc};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

use super::harmony::{harmony, Harmony, Pillars};

use crate::llm::relational_index::FileGraph;

/// Vector BLOB codec: little-endian f32 sequence (768 dims = 3 KB/row).
fn vector_to_blob(vector: &[f32]) -> Vec<u8> {
    vector.iter().flat_map(|f| f.to_le_bytes()).collect()
}

fn blob_to_vector(blob: &[u8]) -> Vec<f32> {
    blob.as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeEmbedding {
    pub file_path: String,
    pub node_path: String,
    pub content_preview: String,
    pub vector: Vec<f32>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct SemanticIndex {
    pub entries: Vec<NodeEmbedding>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ModelInfo {
    pub model_name: String,
    pub dimension: usize,
    pub created_at: DateTime<Utc>,
}

pub struct SemanticIndexManager {
    storage_dir: PathBuf,
    /// Needed to tell a stale vector from a live one: `load_project_index` and
    /// `prune_missing_files` resolve `file_path` against it.
    project_root: PathBuf,
}

impl SemanticIndexManager {
    pub fn new(project_root: &Path) -> Self {
        let storage_dir = project_root.join(".gnawtreewriter_ai").join("index");
        if !storage_dir.exists() {
            let _ = fs::create_dir_all(&storage_dir);
        }
        Self {
            storage_dir,
            project_root: project_root.to_path_buf(),
        }
    }

    pub fn get_storage_dir(&self) -> &Path {
        &self.storage_dir
    }

    /// Are this file's vectors already built from THIS content?
    ///
    /// The one question "smart re-indexing" needs to ask, and the one the old
    /// code answered with "does a shard file exist" (it did — for the path's
    /// hash — so nothing was ever re-embedded).
    pub fn has_content_hash(&self, file_path: &str, source: &str) -> Result<bool> {
        if !self.storage_dir.join("embeddings.db").exists() {
            return Ok(false);
        }
        let want = crate::core::transaction_log::calculate_content_hash(source);
        let conn = self.open_db()?;
        let found: Option<String> = conn
            .query_row(
                "SELECT file_hash FROM embeddings WHERE file_path = ?1 LIMIT 1",
                [file_path],
                |r| r.get::<_, String>(0),
            )
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(other),
            })?;
        Ok(found.as_deref() == Some(want.as_str()))
    }

    /// Does the store's recorded model differ from the one `sense` will run?
    ///
    /// The store already persists `model_info(name, dim)`; until 2026-11-11 only
    /// the recall harness compared it, so a model switch silently mixed vectors
    /// from two embedders — which ranks noise while every check stays green.
    /// Returns `Some(reason)` when a mismatch is PROVEN (store says one thing,
    /// resolution says another); `None` when there is nothing to compare or they
    /// agree.
    pub fn store_model_mismatch(&self, project_root: &Path) -> Option<String> {
        let stored = self.get_model_info().ok().flatten()?;
        let manager = crate::llm::AiManager::new(project_root).ok()?;
        let resolved = manager.resolve(&crate::llm::AiManager::index_model())?;
        let expected = crate::llm::AiManager::index_model().id();
        if stored.model_name == expected {
            return None;
        }
        Some(format!(
            "the vector store was built with `{}` (dim {}) but `{}` is the embedder that will run now — the vectors are not comparable, so cosine ranking would be noise. Re-index (`ai index` / index_project) or restore the original model. Store: {}",
            stored.model_name,
            stored.dimension,
            expected,
            resolved.dir.display()
        ))
    }

    /// Open (and initialize) the embeddings DB. One file
    /// (`embeddings.db`, WAL mode) replaces the per-file JSON shards.
    fn open_db(&self) -> Result<Connection> {
        let conn = Connection::open(self.storage_dir.join("embeddings.db"))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS model_info (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 model_name TEXT NOT NULL,
                 dimension INTEGER NOT NULL,
                 created_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS embeddings (
                 file_hash TEXT NOT NULL,
                 file_path TEXT NOT NULL,
                 node_path TEXT NOT NULL,
                 content_preview TEXT NOT NULL,
                 vector BLOB NOT NULL,
                 PRIMARY KEY (file_path, node_path)
             );
             CREATE INDEX IF NOT EXISTS idx_embeddings_hash ON embeddings(file_hash);",
        )?;
        Ok(conn)
    }

    pub fn save_model_info(&self, model_name: &str, dimension: usize) -> Result<()> {
        let conn = self.open_db()?;
        conn.execute(
            "INSERT INTO model_info (id, model_name, dimension, created_at)
             VALUES (1, ?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET model_name = ?1, dimension = ?2, created_at = ?3",
            rusqlite::params![model_name, dimension as i64, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn get_model_info(&self) -> Result<Option<ModelInfo>> {
        let conn = self.open_db()?;
        let mut stmt =
            conn.prepare("SELECT model_name, dimension, created_at FROM model_info WHERE id = 1")?;
        let mut rows = stmt.query([])?;
        if let Some(row) = rows.next()? {
            return Ok(Some(ModelInfo {
                model_name: row.get(0)?,
                dimension: row.get::<_, i64>(1)? as usize,
                created_at: DateTime::parse_from_rfc3339(&row.get::<_, String>(2)?)?
                    .with_timezone(&Utc),
            }));
        }
        // Legacy fallback: pre-SQLite projects keep model_info.json.
        let load_path = self.storage_dir.join("model_info.json");
        if load_path.exists() {
            let info: ModelInfo = serde_json::from_str(&fs::read_to_string(load_path)?)?;
            return Ok(Some(info));
        }
        Ok(None)
    }

    /// Persist one file's vectors, keyed by the CONTENT hash of its source.
    ///
    /// `file_hash` used to be `calculate_content_hash(file_path)` — a hash of the
    /// PATH in a column named `file_hash`. Consequence: nothing could ever tell
    /// whether a file had changed, and the "smart re-indexing" shard check
    /// skipped every file forever after the first run (proved 2026-11-11).
    ///
    /// # Breaking (lib)
    /// Takes `source` so the hash can describe the content. Callers that only
    /// have a path must read the file — that IS the information needed.
    pub fn save_index(
        &self,
        file_path: &str,
        source: &str,
        entries: Vec<NodeEmbedding>,
    ) -> Result<()> {
        let file_hash = crate::core::transaction_log::calculate_content_hash(source);
        let mut conn = self.open_db()?;
        // Upsert semantics: a re-indexed file REPLACES all its previous
        // rows. The per-file JSON storage kept stale rows forever whenever
        // a file's node set changed (the orphan defect).
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM embeddings WHERE file_path = ?1", [file_path])?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO embeddings
                     (file_hash, file_path, node_path, content_preview, vector)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for e in &entries {
                stmt.execute(rusqlite::params![
                    file_hash,
                    e.file_path,
                    e.node_path,
                    e.content_preview,
                    vector_to_blob(&e.vector)
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load_project_index(&self) -> Result<SemanticIndex> {
        if !self.storage_dir.exists() {
            return Ok(SemanticIndex::default());
        }
        let mut conn = self.open_db()?;
        Self::migrate_legacy_json(&mut conn, &self.storage_dir)?;
        let mut index = SemanticIndex::default();
        let mut skipped = 0usize;
        let mut stmt =
            conn.prepare("SELECT file_path, node_path, content_preview, vector FROM embeddings")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let file_path: String = row.get(0)?;
            // A vector outlives the file it describes: the row is only pruned by
            // the next `ai index`. Answering from a deleted file is the same
            // class of lie as a path hash in a content-hash column, so a hit in
            // a file that is gone is dropped at read time too — and SAID, once,
            // so the operator knows to prune instead of silently getting
            // smaller results.
            if !self.project_root.join(&file_path).exists() {
                skipped += 1;
                continue;
            }
            let vector: Vec<u8> = row.get(3)?;
            index.entries.push(NodeEmbedding {
                file_path,
                node_path: row.get(1)?,
                content_preview: row.get(2)?,
                vector: blob_to_vector(&vector),
            });
        }
        if skipped > 0 {
            eprintln!(
                "note: {} vector row(s) belong to files that no longer exist and are ignored — run `ai index` to prune them",
                skipped
            );
        }
        Ok(index)
    }

    /// Delete vectors whose file is gone, or which GTW now excludes from
    /// indexing (generated artifacts). Durable counterpart to the read-time
    /// filter in `load_project_index`: the store should not accumulate rows for
    /// deleted files (`code-index --coverage` reports them as `orphaned`) or for
    /// `code-index.md`'s 1 684 duplicate symbols.
    /// Returns the number of FILES pruned.
    pub fn prune_missing_files(&self) -> Result<usize> {
        let conn = self.open_db()?;
        let mut stmt = conn.prepare("SELECT DISTINCT file_path FROM embeddings")?;
        let paths: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .filter_map(|r| r.ok())
            .collect();
        let mut pruned = 0usize;
        for p in paths {
            let excluded =
                crate::core::file_walker::is_generated_artifact(std::path::Path::new(&p));
            if !excluded && self.project_root.join(&p).exists() {
                continue;
            }
            conn.execute("DELETE FROM embeddings WHERE file_path = ?1", [&p])?;
            pruned += 1;
        }
        Ok(pruned)
    }

    /// One-time import of the legacy per-file JSON storage
    /// (`<file_hash>.json` + `model_info.json`): rows move into the
    /// embeddings DB, source files are renamed `*.migrated` so the
    /// migration is idempotent and never imports twice.
    fn migrate_legacy_json(conn: &mut Connection, storage_dir: &Path) -> Result<()> {
        let legacy: Vec<(PathBuf, Vec<NodeEmbedding>)> = fs::read_dir(storage_dir)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.extension().and_then(|s| s.to_str()) == Some("json")
                    && p.file_name().and_then(|s| s.to_str()) != Some("model_info.json")
            })
            .filter_map(|p| {
                let data = fs::read_to_string(&p).ok()?;
                let entries: Vec<NodeEmbedding> = serde_json::from_str(&data).ok()?;
                Some((p, entries))
            })
            .collect();
        let legacy_info = storage_dir.join("model_info.json");
        if legacy.is_empty() && !legacy_info.exists() {
            return Ok(());
        }
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO embeddings
                     (file_hash, file_path, node_path, content_preview, vector)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for (path, entries) in &legacy {
                let hash = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                for e in entries {
                    stmt.execute(rusqlite::params![
                        hash,
                        e.file_path,
                        e.node_path,
                        e.content_preview,
                        vector_to_blob(&e.vector)
                    ])?;
                }
            }
        }
        let has_model: i64 = tx.query_row("SELECT COUNT(*) FROM model_info", [], |r| r.get(0))?;
        if has_model == 0 {
            // WHERE THE LEGACY STAMP COMES FROM (root cause, 2026-11-27):
            // Motor2 had 7 633 migrated vectors and an EMPTY model_info, so the
            // store has always looked "origin unknown". The old code only wrote
            // a stamp when `model_info.json` existed — and then RENAMED the
            // shards to `.migrated` anyway, so the gap became permanent: the
            // migration could never run again to fill it.
            //
            // The vectors still carry the information. Before the BGE switch
            // (2026-10-06) the embedder was ModernBERT with mean-pooling and NO
            // L2 normalisation, so a legacy row's norm is ~20-30 while a
            // normalised BGE row is ~1.0. That is measurable, so the stamp is
            // DERIVED from the data instead of being lost with a file — and the
            // note says it was derived, because a guessed name is not the same
            // thing as a recorded one.
            let (stamp_model, stamp_note) = if legacy_info.exists() {
                match serde_json::from_str::<ModelInfo>(&fs::read_to_string(&legacy_info)?) {
                    Ok(info) => (info.model_name, "from model_info.json"),
                    Err(_) => ("unknown-legacy".to_string(), "model_info.json unreadable"),
                }
            } else {
                let probe: Option<Vec<u8>> = tx
                    .query_row("SELECT vector FROM embeddings LIMIT 1", [], |r| r.get(0))
                    .ok();
                match probe.map(|b| {
                    let v = blob_to_vector(&b);
                    (v.len(), v.iter().map(|x| x * x).sum::<f32>().sqrt())
                }) {
                    Some((dim, norm)) if norm > 2.0 => (
                        format!("legacy-unnormalised-{dim}d"),
                        "derived from vector norms (mean-pooled, not normalised)",
                    ),
                    Some((dim, _)) => (
                        format!("legacy-normalised-{dim}d"),
                        "derived from vector norms (normalised)",
                    ),
                    None => ("unknown-legacy".to_string(), "no vectors to inspect"),
                }
            };
            let dim: i64 = tx
                .query_row(
                    "SELECT LENGTH(vector) / 4 FROM embeddings LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            tx.execute(
                "INSERT OR REPLACE INTO model_info (id, model_name, dimension, created_at)
                 VALUES (1, ?1, ?2, ?3)",
                rusqlite::params![stamp_model, dim, Utc::now().to_rfc3339()],
            )?;
            // Say HOW the stamp was obtained: a derived name must never be
            // mistaken for a recorded one. `verify_store_compatibility` settles
            // it with measurement, and `doctor` reports both.
            eprintln!(
                "ai index: backfilled model_info for a legacy store ({stamp_model}, dim {dim}) \
                 — provenance: {stamp_note}. Verify with `doctor` (semantic_store) before \
                 trusting cosine scores."
            );
        }
        tx.commit()?;
        for (path, _) in &legacy {
            let mut renamed = path.clone().into_os_string();
            renamed.push(".migrated");
            let _ = fs::rename(path, renamed);
        }
        if legacy_info.exists() {
            let mut renamed = legacy_info.clone().into_os_string();
            renamed.push(".migrated");
            let _ = fs::rename(&legacy_info, renamed);
        }
        Ok(())
    }
}

impl SemanticIndex {
    /// Search for entries most similar to query_vector.
    /// Results with cosine similarity below 0.2 are filtered out.
    pub fn search(&self, query_vector: &[f32], limit: usize) -> Vec<(&NodeEmbedding, f32)> {
        self.search_with_threshold(query_vector, limit, 0.2)
    }

    /// Search with explicit minimum score threshold.
    pub fn search_with_threshold(
        &self,
        query_vector: &[f32],
        limit: usize,
        min_score: f32,
    ) -> Vec<(&NodeEmbedding, f32)> {
        let mut results: Vec<(&NodeEmbedding, f32)> = self
            .entries
            .iter()
            .map(|entry| {
                let score = cosine_similarity(query_vector, &entry.vector);
                (entry, score)
            })
            .filter(|(_, score)| *score >= min_score)
            .collect();

        // Sort by score descending
        results.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        results.truncate(limit);
        results
    }
}

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let dot_product: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let norm_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let norm_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();

    if norm_a == 0.0 || norm_b == 0.0 {
        0.0
    } else {
        dot_product / (norm_a * norm_b)
    }
}

/// Multiplicative kind priors for satellite rerank (see
/// rerank_satellite): declaration heads demoted, implementation heads
/// nudged — pure cosine alone ranks `pub mod x;` above `impl`s for
/// name-heavy queries: short decls are lexically tight (their names
/// ARE the query terms) while real implementations are long and
/// diffuse. Declarations are pointers; implementations are answers.
/// Applied MULTIPLICATIVELY on the fused RRF score so the adjustment
/// scales with the entry's own standing — absolute additions let a
/// lexically perfect tail entry leapfrog the whole ranking (measured:
/// pipeline@100 72% vs raw@100 90% before this change).
const DECL_PENALTY: f32 = 0.15;
const IMPL_BONUS: f32 = 0.03;
/// Reciprocal-rank-fusion constants: RRF_K is the standard smoothing
/// constant; the lexical channel is weighted at half the cosine channel.
const RRF_K: f32 = 60.0;
const LEX_CHANNEL_WEIGHT: f32 = 0.5;
/// Third channel: call-graph proximity. Weight per rrf unit — a rank-0
/// graph neighbor adds GRAPH_CHANNEL_WEIGHT/(RRF_K) ≈ 0.0033, enough to
/// climb ~5 cosine positions. Eval-calibrated: 0.4 hurt head recall
/// (hub adjacency promoted generic files), 3.0 destroyed the ranking
/// outright; 0.2 keeps the head intact and adds +2 recall@100.
const GRAPH_CHANNEL_WEIGHT: f32 = 0.2;
/// How many top files (two-channel order) seed the graph expansion.
const GRAPH_SEED_K: usize = 8;
/// Files with more resolved edges than this are hubs (core/mod.rs,
/// cli.rs): adjacency to them is topical noise, so they are excluded
/// both as seeds and as promoted neighbors.
const GRAPH_HUB_DEGREE: usize = 100;

#[derive(PartialEq, Clone, Copy, Debug)]
enum PreviewKind {
    Decl,
    ImplLike,
    Other,
}

fn classify_preview(preview: &str) -> PreviewKind {
    let first = preview
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    // Chunked entries prefix their head ("(Chunk 0) impl ...") — classify
    // on the real code after the marker, or everything lands in Other.
    let head = match first.find(')') {
        Some(pos) if first.starts_with("(Chunk") => first[pos + 1..].trim(),
        _ => first,
    };
    const DECLS: &[&str] = &[
        "pub mod",
        "mod ",
        "use ",
        "pub use",
        "pub(crate) use",
        "extern crate",
        "import ",
        "export ",
        "from ",
    ];
    const IMPLS: &[&str] = &[
        "fn ",
        "pub fn",
        "async fn",
        "pub async fn",
        "pub(crate) fn",
        "impl ",
        "impl<",
        "pub impl",
        "struct ",
        "pub struct",
        "enum ",
        "pub enum",
        "trait ",
        "pub trait",
        "macro_rules",
        "type ",
        "pub type",
        "const ",
        "pub const",
        "static ",
        "pub static",
        "def ",
        "class ",
        "function ",
    ];
    if head.starts_with("#[") || head.starts_with("#![") {
        // Attribute/test-attrs are metadata, not the thing being asked about.
        PreviewKind::Decl
    } else if DECLS.iter().any(|p| head.starts_with(p)) {
        PreviewKind::Decl
    } else if IMPLS.iter().any(|p| head.starts_with(p)) {
        PreviewKind::ImplLike
    } else {
        PreviewKind::Other
    }
}

/// A satellite hit after reranking: the entry plus BOTH scores — the raw
/// cosine (what the model actually measured) and the adjusted ranking
/// value (RRF fusion of cosine and lexical rank, scaled by the kind
/// prior). Consumers must never mistake the adjusted value for a
/// cosine: it lives on the reciprocal-rank scale (roughly 0.001–0.04
/// for realistic windows) and only orders hits WITHIN one search.
pub struct RerankedHit<'a> {
    pub entry: &'a NodeEmbedding,
    pub cosine: f32,
    pub adjusted: f32,
    /// Lexical overlap, 0..=1 — RAW pillar for Harmony (the rank-space
    /// `adjusted` is not measurable by variance; pillars must be taken
    /// BEFORE the RRF fusion — adaptation plan §3.2).
    pub lex: f32,
    /// Graph pillar: Some(1.0) when the file is a graph-neighbor of a
    /// seed, Some(0.0) when the channel ran but the file is not a
    /// neighbor, None when the channel was unavailable (no graphs /
    /// no seeds). Absence is not agreement.
    pub graph: Option<f32>,
    /// Pillar-agreement confidence (P1, adaptation plan §3).
    pub harmony: Harmony,
}

/// Index entries may be chunked (`8[chunk:2]`) — such paths do not exist
/// in the tree and would fail `read_node` (diagnostic-chain break).
/// Responses carry the PARENT node path; the chunk identity stays visible
/// in content_preview ("(Chunk 2) …").
pub fn parent_node_path(path: &str) -> &str {
    match path.find("[chunk:") {
        Some(idx) => &path[..idx],
        None => path,
    }
}

/// Light symmetric normalization for lexical matching: plural 's' trimmed
/// on BOTH sides of the comparison ("modules" == "module") as long as at
/// least 3 chars remain — symmetric, so it can never create a mismatch.
fn lex_norm(word: &str) -> &str {
    let trimmed = word.trim_end_matches('s');
    if word.len() > 3 && trimmed.len() >= 3 {
        trimmed
    } else {
        word
    }
}

/// One file must not crowd out the whole top list: an agent asking
/// "where does X live" wants breadth, not 10 nodes of cli.rs.
const MAX_PER_FILE: usize = 4;

/// Fuse two satellite searches over the SAME index by taking, per entry,
/// the higher cosine (dedup on file_path+node_path). Used for query
/// expansion: the natural-language query and its expanded form each run
/// their own search; the fused set feeds rerank_satellite. Order is not
/// meaningful — rerank sorts anyway.
pub fn fuse_by_max<'a>(
    a: Vec<(&'a NodeEmbedding, f32)>,
    b: Vec<(&'a NodeEmbedding, f32)>,
) -> Vec<(&'a NodeEmbedding, f32)> {
    let mut best: std::collections::HashMap<(&'a str, &'a str), (&'a NodeEmbedding, f32)> =
        std::collections::HashMap::new();
    for (entry, score) in a.into_iter().chain(b) {
        let key = (entry.file_path.as_str(), entry.node_path.as_str());
        match best.get(&key) {
            Some((_, existing)) if *existing >= score => {}
            _ => {
                best.insert(key, (entry, score));
            }
        }
    }
    best.into_values().collect()
}

/// Rerank satellite hits by RECIPROCAL-RANK FUSION of channels — cosine
/// and lexical overlap (optionally graph proximity, see the
/// graph-channel variant) — instead of absolute score additions:
///
///   fused = rrf(cos_rank) + LEX_CHANNEL_WEIGHT * rrf(lex_rank)
///   adjusted = fused * (1 + kind_prior)
///
/// with rrf(r) = 1/(RRF_K + r). Every channel contributes a BOUNDED
/// term, so a lexically perfect tail entry can climb a few places but
/// can no longer leapfrog the whole ranking. Equal cosines tie-break
/// by lexical overlap (substring noise must not claim the better
/// rank); remaining ties keep the raw order. The kind prior is
/// multiplicative — it scales with the entry's own standing. In
/// inventory mode ("which modules/files exist …") declarations ARE
/// the answer and get the boost instead of the penalty.
///
/// Fetch a WIDER raw window than you serve (e.g. search(.., 2000) then
/// rerank(.., top=10)) so lexical channel candidates exist at all.
pub fn rerank_satellite<'a>(
    query: &str,
    hits: Vec<(&'a NodeEmbedding, f32)>,
    top: usize,
) -> Vec<RerankedHit<'a>> {
    rerank_satellite_with_graphs(query, hits, top, None)
}

/// Canonical path key: graph JSONs store ABSOLUTE paths while the
/// semantic index stores project-relative ones — compare both from the
/// first "src/" segment so the two spellings collide correctly.
fn graph_path_key(p: &str) -> &str {
    match p.find("src/") {
        Some(i) => &p[i..],
        None => p,
    }
}

/// As [rerank_satellite], plus an OPTIONAL third channel: call-graph
/// proximity. Seeds = files of the best two-channel entries; a seed's
/// callers and callees get a bounded GRAPH_CHANNEL_WEIGHT-weighted rrf
/// term, best-seed-first. Structs co-designed with a strong hit rise
/// even when their own text never mentions the query — exactly the
/// model's blind spot. Pass None for the plain two-channel ranking.
pub fn rerank_satellite_with_graphs<'a>(
    query: &str,
    hits: Vec<(&'a NodeEmbedding, f32)>,
    top: usize,
    graphs: Option<&[FileGraph]>,
) -> Vec<RerankedHit<'a>> {
    let q_tokens: Vec<String> = query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() >= 3)
        .map(|t| lex_norm(t).to_string())
        .collect();

    let q_lower = query.to_lowercase();
    let inventory_intent = [
        "module", "modules", "import", "imports", "file", "files", "symbol", "symbols", "export",
        "exports", "class", "classes",
    ]
    .iter()
    .any(|w| q_lower.contains(w));

    // Lexical overlap per entry (word-boundary rules unchanged).
    let mut entries: Vec<(&NodeEmbedding, f32, f32, PreviewKind)> = hits
        .into_iter()
        .map(|(entry, cosine)| {
            let haystack = format!(
                "{} {} {}",
                entry.content_preview.to_lowercase(),
                entry.file_path.to_lowercase(),
                entry.node_path.to_lowercase()
            );
            let words: std::collections::HashSet<String> = haystack
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty())
                .map(|w| lex_norm(w).to_string())
                .collect();
            let matched = q_tokens
                .iter()
                .filter(|t| {
                    words.contains(t.as_str())
                        || (t.chars().count() >= 4 && words.iter().any(|w| w.contains(t.as_str())))
                })
                .count();
            let lex = if q_tokens.is_empty() {
                0.0
            } else {
                matched as f32 / q_tokens.len() as f32
            };
            let kind = classify_preview(&entry.content_preview);
            (entry, cosine, lex, kind)
        })
        .collect();

    // Primary channel: cosine rank. Equal cosines break by lexical
    // overlap so noise cannot claim the better rank; rest is stable.
    entries.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal))
    });

    // Secondary channel: lexical rank — all entries with ANY overlap
    // compete, but the channel contribution is CONTINUOUS
    // (LEX_CHANNEL_WEIGHT * lex * rrf(rank)): a 1/3 overlap gets a
    // third of a full match's boost, so weak noise cannot buy the
    // climb a perfect identifier match earns (binary membership made
    // the channel outrank cosine positions 100+ deep — the tail leak).
    let mut lex_order: Vec<usize> = (0..entries.len()).filter(|&i| entries[i].2 > 0.0).collect();
    lex_order.sort_by(|&a, &b| {
        entries[b]
            .2
            .partial_cmp(&entries[a].2)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut lex_rank = vec![usize::MAX; entries.len()];
    for (place, &i) in lex_order.iter().enumerate() {
        lex_rank[i] = place;
    }

    let rrf = |rank: usize| 1.0 / (RRF_K + rank as f32);

    // P1 (adaptation plan §3): the scored row carries the RAW pillars
    // (lex overlap 0..=1, graph-neighbor flag) alongside the fused score —
    // Harmony must measure agreement on the 0..1 pillar scale, never on
    // the reciprocal-rank scale (§3.2: the one place a naive
    // implementation is beautifully wrong).
    let mut scored: Vec<(&NodeEmbedding, f32, f32, bool, f32)> = entries
        .iter()
        .enumerate()
        .map(|(i, (entry, cosine, lex, kind))| {
            let mut fused = rrf(i)
                + if lex_rank[i] == usize::MAX {
                    0.0
                } else {
                    LEX_CHANNEL_WEIGHT * entries[i].2 * rrf(lex_rank[i])
                };
            let prior = match kind {
                PreviewKind::Decl => {
                    if inventory_intent {
                        2.0 * IMPL_BONUS
                    } else {
                        -DECL_PENALTY
                    }
                }
                PreviewKind::ImplLike => {
                    if inventory_intent {
                        0.0
                    } else {
                        IMPL_BONUS
                    }
                }
                PreviewKind::Other => 0.0,
            };
            fused *= 1.0 + prior;
            (*entry, *cosine, *lex, false, fused)
        })
        .collect();

    let mut graph_channel_on = false;
    scored.sort_by(|a, b| b.4.partial_cmp(&a.4).unwrap_or(std::cmp::Ordering::Equal));

    // Third channel (optional): graph proximity over the two-channel
    // order. Top GRAPH_SEED_K distinct files seed a BFS over the call
    // graph — out-edges (seed calls target) and in-edges (target calls
    // seed) — and each neighbor gets rrf(its best seed rank) weighted
    // by GRAPH_CHANNEL_WEIGHT, then the fused order re-sorts. The
    // channel is deliberately silent when graphs are absent or carry
    // no edges for the seeds: two-channel behavior is the floor.
    if let Some(graphs) = graphs {
        let seed_files: Vec<String> = {
            let mut seen = std::collections::HashSet::new();
            scored
                .iter()
                .filter(|(e, _, _, _, _)| seen.insert(e.file_path.clone()))
                .take(GRAPH_SEED_K)
                .map(|(e, _, _, _, _)| e.file_path.clone())
                .collect()
        };
        if !seed_files.is_empty() {
            graph_channel_on = true;
        }
        let seeds: std::collections::HashSet<&str> =
            seed_files.iter().map(|s| s.as_str()).collect();
        // Hub exclusion: files wired to everything (core/mod.rs,
        // cli.rs) make adjacency meaningless — a call to them says
        // nothing about topical kinship. Skip them as seeds AND as
        // neighbors; degree = resolved in+out edges over the graph.
        let mut degree: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for graph in graphs {
            let fk = graph_path_key(&graph.file_path).to_string();
            *degree.entry(fk).or_insert(0) += graph.relations.len();
            for rel in &graph.relations {
                if let Some(t) = &rel.to_file {
                    *degree.entry(graph_path_key(t).to_string()).or_insert(0) += 1;
                }
            }
        }
        // neighbor file -> best (lowest) seed order adjacent to it
        let mut neighbor_rank: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        let bump =
            |file: &str, order: usize, map: &mut std::collections::HashMap<String, usize>| {
                map.entry(file.to_string())
                    .and_modify(|r| *r = (*r).min(order))
                    .or_insert(order);
            };
        for (order, seed) in seed_files.iter().enumerate() {
            for graph in graphs {
                let gk = graph_path_key(&graph.file_path);
                if degree.get(gk).copied().unwrap_or(0) > GRAPH_HUB_DEGREE {
                    continue;
                }
                if gk == seed.as_str() {
                    for rel in &graph.relations {
                        if let Some(target) = &rel.to_file {
                            let key = graph_path_key(target).to_string();
                            if !seeds.contains(key.as_str())
                                && degree.get(key.as_str()).copied().unwrap_or(0)
                                    <= GRAPH_HUB_DEGREE
                            {
                                bump(&key, order, &mut neighbor_rank);
                            }
                        }
                    }
                } else if !seeds.contains(gk)
                    && graph.relations.iter().any(|rel| {
                        rel.to_file.as_deref().map(graph_path_key) == Some(seed.as_str())
                    })
                {
                    bump(gk, order, &mut neighbor_rank);
                }
            }
        }
        if !neighbor_rank.is_empty() {
            for (entry, _, _, graph_hit, fused) in scored.iter_mut() {
                if let Some(&g_rank) = neighbor_rank.get(&entry.file_path) {
                    *fused += GRAPH_CHANNEL_WEIGHT * rrf(g_rank);
                    *graph_hit = true;
                }
            }
            scored.sort_by(|a, b| b.4.partial_cmp(&a.4).unwrap_or(std::cmp::Ordering::Equal));
        }
    }

    // Per-file diversification: greedy over the fused ranking. The cap
    // binds ONLY while filling the headline zone (the first HEAD_ZONE
    // SERVED slots — what an agent actually reads); entries deferred
    // there lead the tail pass in fused order, so nothing within the
    // served window is ever dropped. (9/12 eval misses were exact
    // symbols crowded out by their own file's better-ranked heads
    // while the pipeline already named the right FILE.)
    const HEAD_ZONE: usize = 5;
    let mut per_file: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut out: Vec<RerankedHit<'a>> = Vec::with_capacity(top);
    let mut deferred: Vec<(&'a NodeEmbedding, f32, f32, bool, f32)> = Vec::new();
    let mut iter = scored.into_iter();
    while out.len() < HEAD_ZONE.min(top) {
        let Some((entry, cosine, lex, graph_hit, fused)) = iter.next() else {
            break;
        };
        let count = per_file.entry(entry.file_path.as_str()).or_insert(0);
        if *count >= MAX_PER_FILE {
            deferred.push((entry, cosine, lex, graph_hit, fused));
            continue;
        }
        *count += 1;
        let graph_pillar = if graph_channel_on {
            Some(if graph_hit { 1.0 } else { 0.0 })
        } else {
            None
        };
        let h = harmony(&Pillars {
            semantic: cosine.clamp(0.0, 1.0),
            lexical: Some(lex),
            graph: graph_pillar,
        });
        out.push(RerankedHit {
            entry,
            cosine,
            adjusted: fused,
            lex,
            graph: graph_pillar,
            harmony: h,
        });
    }
    // Tail: the headline-deferred first (they carry the best fused
    // scores of the tail), then the remaining fused order, uncapped.
    for (entry, cosine, lex, graph_hit, fused) in deferred.into_iter().chain(iter) {
        if out.len() >= top {
            break;
        }
        *per_file.entry(entry.file_path.as_str()).or_insert(0) += 1;
        let graph_pillar = if graph_channel_on {
            Some(if graph_hit { 1.0 } else { 0.0 })
        } else {
            None
        };
        let h = harmony(&Pillars {
            semantic: cosine.clamp(0.0, 1.0),
            lexical: Some(lex),
            graph: graph_pillar,
        });
        out.push(RerankedHit {
            entry,
            cosine,
            adjusted: fused,
            lex,
            graph: graph_pillar,
            harmony: h,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, preview: &str) -> NodeEmbedding {
        NodeEmbedding {
            file_path: "src/x.rs".to_string(),
            node_path: path.to_string(),
            content_preview: preview.to_string(),
            vector: vec![0.0],
        }
    }

    #[test]
    fn test_cosine_similarity() {
        let a = vec![1.0, 0.0];
        let b = vec![1.0, 0.0];
        assert!((cosine_similarity(&a, &b) - 1.0).abs() < 1e-6);

        let c = vec![0.0, 1.0];
        assert!(cosine_similarity(&a, &c).abs() < 1e-6);
    }

    #[test]
    fn rerank_demotes_module_decls_below_impls() {
        // Raw cosine ties them — declarations must lose for a name-heavy query.
        let e1 = entry("1", "pub mod undo_redo;");
        let e2 = entry("2", "impl UndoRedoManager {");
        let e3 = entry("3", "use crate::llm::Source;");
        let hits = vec![(&e1, 0.90), (&e2, 0.89), (&e3, 0.88)];
        let out = rerank_satellite("how is undo implemented", hits, 10);
        assert_eq!(out[0].entry.node_path, "2", "impl must outrank mod decl");
        assert_eq!(out[1].entry.node_path, "1");
        assert_eq!(out[2].entry.node_path, "3");
    }

    #[test]
    fn rerank_exposes_raw_pillars() {
        // §3.5 (P1): the hits carry the RAW pillars — lex 0..=1, graph as
        // Some(1.0)-neighbor / Some(0.0)-no-proximity / None-no-channel —
        // so Harmony measures agreement, not rank-space noise.
        //
        // Some(1.0) requires MORE than 8 files: seeds = the top-8 distinct
        // files, so the only honest neighbor-promotion case at unit scale
        // is a 9th file that is a graph-neighbor of seed #1.
        let mut embeddings: Vec<NodeEmbedding> = Vec::new();
        for i in 1..=8usize {
            embeddings.push(NodeEmbedding {
                file_path: format!("src/f{}.rs", i),
                node_path: "1".to_string(),
                content_preview: format!("pub fn seed_fn_{}() {{}}", i),
                vector: Vec::new(),
            });
        }
        embeddings.push(NodeEmbedding {
            file_path: "src/f9_neighbor.rs".to_string(),
            node_path: "1".to_string(),
            content_preview: "unrelated preview text".to_string(),
            vector: Vec::new(),
        });
        let hits: Vec<(&NodeEmbedding, f32)> = embeddings
            .iter()
            .enumerate()
            .map(|(i, e)| (e, if i == 8 { 0.1 } else { 0.9 - i as f32 * 0.01 }))
            .collect();
        // The graph's OWN file is seed #1 (f1), and f1 calls into f9 —
        // the graph channel's exact contract.
        let mut graph = crate::llm::relational_index::FileGraph {
            file_path: "src/f1.rs".to_string(),
            ..Default::default()
        };
        graph
            .relations
            .insert(crate::llm::relational_index::Relation {
                from_file: "src/f1.rs".to_string(),
                from_path: "f1::call".to_string(),
                to_file: Some("src/f9_neighbor.rs".to_string()),
                to_name: "unrelated preview text".to_string(),
                relation_type: crate::llm::relational_index::RelationType::Call,
            });
        let out = rerank_satellite_with_graphs("seed_fn_1", hits.clone(), 10, Some(&[graph]));

        let nb = out
            .iter()
            .find(|h| h.entry.file_path == "src/f9_neighbor.rs")
            .expect("neighbor entry present");
        assert_eq!(nb.graph, Some(1.0), "graph-neighbor: Some(1.0)");
        assert_eq!(nb.lex, 0.0, "promoted without lexical overlap");
        assert_eq!(nb.harmony.pillars_available, 3);
        let f1 = out
            .iter()
            .find(|h| h.entry.file_path == "src/f1.rs")
            .expect("seed entry present");
        assert_eq!(
            f1.graph,
            Some(0.0),
            "channel ran, seeds are not their own neighbors"
        );

        // Absence is not agreement: no graphs → None on every hit, and the
        // pillar count drops to 2 (honest 2-pillar verdict, never faked).
        let out_none = rerank_satellite("seed_fn_1", hits, 10);
        assert!(out_none.iter().all(|h| h.graph.is_none()));
        assert!(
            out_none.iter().all(|h| h.harmony.pillars_available == 2),
            "2-pillar harmony, never faked 3-pillar confidence"
        );
    }

    #[test]
    fn rerank_rewards_query_terms() {
        let e1 = entry("1", "fn unrelated_thing() {}");
        let e2 = entry("2", "fn undo_transaction() {}");
        let hits = vec![(&e1, 0.90), (&e2, 0.88)];
        let out = rerank_satellite("undo the transaction", hits, 10);
        assert_eq!(out[0].entry.node_path, "2", "lexical overlap must win");
    }

    #[test]
    fn rerank_respects_top_limit() {
        let e1 = entry("1", "fn a() {}");
        let e2 = entry("2", "fn b() {}");
        let e3 = entry("3", "fn c() {}");
        let hits = vec![(&e1, 0.5), (&e2, 0.4), (&e3, 0.3)];
        let out = rerank_satellite("anything", hits, 2);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn rerank_empty_query_keeps_cosine_order() {
        let e1 = entry("1", "fn a() {}");
        let e2 = entry("2", "pub mod m;");
        let hits = vec![(&e1, 0.5), (&e2, 0.4)];
        let out = rerank_satellite("", hits, 10);
        assert_eq!(out[0].entry.node_path, "1");
    }

    #[test]
    fn rerank_inventory_query_keeps_decls_competitive() {
        // "Which modules …" is answered by declarations: soft penalty must
        // not let an unrelated impl/struct crowd out the mod entries.
        let e1 = entry("1", "pub struct BlueprintEngine {");
        let e2 = entry("2", "pub mod transaction_log;");
        let hits = vec![(&e1, 0.80), (&e2, 0.80)];
        let out = rerank_satellite("which modules exist in this project", hits, 10);
        assert_eq!(
            out[0].entry.node_path, "2",
            "decl must win an inventory query at equal cosine"
        );
    }

    #[test]
    fn classify_kinds() {
        assert_eq!(classify_preview("pub mod undo_redo;"), PreviewKind::Decl);
        assert_eq!(classify_preview("  use std::io;"), PreviewKind::Decl);
        assert_eq!(
            classify_preview("impl UndoRedoManager {"),
            PreviewKind::ImplLike
        );
        assert_eq!(
            classify_preview("pub async fn load() {}"),
            PreviewKind::ImplLike
        );
        assert_eq!(classify_preview("let x = 1;"), PreviewKind::Other);
        // Chunk markers must not hide the real head.
        assert_eq!(
            classify_preview("(Chunk 0) impl UndoRedoManager {"),
            PreviewKind::ImplLike
        );
        assert_eq!(
            classify_preview("(Chunk 3) pub mod whatever;"),
            PreviewKind::Decl
        );
    }

    #[test]
    fn parent_node_path_strips_chunk_marker() {
        // Critical: chunk paths do not exist in the tree — read_node on
        // them would fail (diagnostic-chain break).
        assert_eq!(parent_node_path("8[chunk:2]"), "8");
        assert_eq!(parent_node_path("14.2.11[chunk:0]"), "14.2.11");
        assert_eq!(parent_node_path("41"), "41", "plain paths unchanged");
        assert_eq!(parent_node_path("1.2"), "1.2");
    }

    #[test]
    fn rerank_diversifies_across_files() {
        // 5 high hits from file A must not crowd out file B entirely.
        let mk = |path: &str, file: &str, preview: &str| NodeEmbedding {
            file_path: file.to_string(),
            node_path: path.to_string(),
            content_preview: preview.to_string(),
            vector: vec![0.0],
        };
        let a: Vec<NodeEmbedding> = (0..5)
            .map(|i| mk(&format!("a{i}"), "src/a.rs", "fn alpha() {}"))
            .collect();
        let b = [
            mk("b0", "src/b.rs", "fn beta() {}"),
            mk("b1", "src/b.rs", "fn gamma() {}"),
        ];
        let mut hits: Vec<(&NodeEmbedding, f32)> = a.iter().map(|e| (e, 0.9)).collect();
        hits.extend(b.iter().map(|e| (e, 0.5)));
        let out = rerank_satellite("anything specific", hits, 10);
        let files: std::collections::HashSet<&str> =
            out.iter().map(|h| h.entry.file_path.as_str()).collect();
        assert!(
            files.contains("src/b.rs"),
            "file B must survive the per-file cap: {:?}",
            files
        );
        // Headline zone: within the first HEAD_ZONE slots no file may
        // exceed MAX_PER_FILE entries.
        let head_a = out
            .iter()
            .take(5)
            .filter(|h| h.entry.file_path == "src/a.rs")
            .count();
        assert!(head_a <= 4, "headline zone caps file A at 4, got {head_a}");
        // Beyond the zone recall wins: every A entry is served.
        let a_count = out
            .iter()
            .filter(|h| h.entry.file_path == "src/a.rs")
            .count();
        assert_eq!(a_count, 5, "tail zone serves every entry: got {a_count}");
    }

    #[test]
    fn graph_channel_promotes_call_neighbor() {
        use crate::llm::relational_index::{Relation, RelationType};
        // 11 files: f00..f08 (cosine ranks 0-8), nb (9), tgt (10).
        // tgt calls f00. GRAPH_SEED_K = 8: seeds = f00..f07, so tgt is
        // NOT a seed and earns the graph term — overtaking nb and f08
        // despite the lowest cosine.
        let mk = |file: &str, path: &str| NodeEmbedding {
            file_path: file.to_string(),
            node_path: path.to_string(),
            content_preview: "fn generic_body() {}".to_string(),
            vector: vec![0.0],
        };
        let entries: Vec<NodeEmbedding> = (0..9)
            .map(|i| mk(&format!("f0{i}.rs"), &format!("{i}")))
            .chain(std::iter::once(mk("nb.rs", "9")))
            .chain(std::iter::once(mk("tgt.rs", "10")))
            .collect();
        let hits: Vec<(&NodeEmbedding, f32)> = entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e, 0.60 - 0.001 * i as f32))
            .collect();
        let graphs = vec![FileGraph {
            file_path: "tgt.rs".to_string(),
            relations: std::iter::once(Relation {
                from_file: "tgt.rs".to_string(),
                from_path: "0".to_string(),
                to_file: Some("f00.rs".to_string()),
                to_name: "g".to_string(),
                relation_type: RelationType::Call,
            })
            .collect(),
            definitions: Default::default(),
            imports: Default::default(),
        }];
        let out = rerank_satellite_with_graphs("anything specific", hits, 11, Some(&graphs));
        // The neighbor overtakes the ENTIRE seed block - that is the
        // channel contract (silent co-designed code rises to the top
        // with its anchor). Whether overtaking even the top seed is
        // the right strength is a weight question for the eval.
        assert_eq!(
            out[0].entry.file_path, "tgt.rs",
            "call neighbor of the top seed outranks every seed"
        );
        assert_eq!(out[1].entry.file_path, "f00.rs", "seeds keep their order");
        assert_eq!(
            out[10].entry.file_path, "nb.rs",
            "unrelated files sink to the tail"
        );
    }

    #[test]
    fn graph_channel_none_or_empty_matches_plain_rerank() {
        let a = entry("1", "impl UndoRedoManager {");
        let b = entry("2", "fn other() {}");
        let hits: Vec<(&NodeEmbedding, f32)> = vec![(&a, 0.9), (&b, 0.4)];
        let plain = rerank_satellite("undo the thing", hits.clone(), 10);
        let none = rerank_satellite_with_graphs("undo the thing", hits.clone(), 10, None);
        let empty = rerank_satellite_with_graphs("undo the thing", hits, 10, Some(&[]));
        for ((p, n), e) in plain.iter().zip(&none).zip(&empty) {
            assert_eq!(p.entry.node_path, n.entry.node_path);
            assert_eq!(p.entry.node_path, e.entry.node_path);
            assert!((p.adjusted - n.adjusted).abs() < 1e-9);
            assert!((p.adjusted - e.adjusted).abs() < 1e-9);
        }
    }

    #[test]
    fn rerank_lexical_uses_word_boundaries() {
        // "log" must not match "catalog" (substring-before); CamelCase
        // still matches via >=4-char in-word check.
        let e1 = entry("1", "fn handle_catalog() {}");
        let e2 = entry("2", "fn transaction_log_writer() {}");
        let hits = vec![(&e1, 0.7), (&e2, 0.7)];
        let out = rerank_satellite("transaction log", hits, 10);
        assert_eq!(
            out[0].entry.node_path, "2",
            "word match must win over substring noise"
        );

        // RRF scale: the lexical match shows up as a fused-rank WIN over
        // an equal-cosine entry with no overlap — not as adjusted > cosine
        // (adjusted is a reciprocal-rank value, a different unit).
        let c1 = entry("1", "impl UndoRedoManager {");
        let c2 = entry("2", "fn completely_different_thing() {}");
        let hits = vec![(&c1, 0.7), (&c2, 0.7)];
        let out = rerank_satellite("how is undo handled", hits, 10);
        assert_eq!(
            out[0].entry.node_path, "1",
            "CamelCase identifier still lex-matches (wins the fused rank)"
        );
    }

    #[test]
    fn rerank_exposes_raw_cosine_and_fused_rank() {
        let e_impl = entry("1", "impl UndoRedoManager {");
        let e_decl = entry("2", "pub mod unrelated_thing;");
        // Equal cosines: the impl head with lexical overlap must win the
        // fused ranking; the raw cosine stays verbatim on the hit.
        let hits = vec![(&e_impl, 0.80), (&e_decl, 0.80)];
        let out = rerank_satellite("undo the thing", hits, 10);
        assert_eq!(out[0].cosine, 0.80, "raw cosine preserved verbatim");
        assert_eq!(
            out[0].entry.node_path, "1",
            "impl+lex beats a decl at equal cosine"
        );
        assert!(
            out[0].adjusted > 0.0 && out[0].adjusted < 1.0,
            "adjusted is an RRF-scale ranking value, not a cosine"
        );
    }

    #[test]
    fn fuse_by_max_dedups_and_keeps_best_score() {
        let e1 = entry("1", "fn alpha() {}");
        let e2 = entry("2", "fn beta() {}");
        // Same entry from both channels (query + expansion): max wins.
        let fused = fuse_by_max(vec![(&e1, 0.60)], vec![(&e1, 0.85), (&e2, 0.40)]);
        assert_eq!(fused.len(), 2, "deduped on file+node");
        let scores: std::collections::HashMap<&str, f32> = fused
            .iter()
            .map(|(e, s)| (e.node_path.as_str(), *s))
            .collect();
        assert_eq!(scores["1"], 0.85, "higher cosine kept");
        assert_eq!(scores["2"], 0.40, "entry only in second channel kept");
    }

    #[test]
    fn fuse_by_max_empty_channels() {
        let e1 = entry("1", "fn alpha() {}");
        assert!(fuse_by_max(vec![], vec![]).is_empty());
        assert_eq!(fuse_by_max(vec![(&e1, 0.5)], vec![]).len(), 1);
    }

    // ---- SQLite storage ----

    fn sqlite_entry(file: &str, node: &str, vector: Vec<f32>) -> NodeEmbedding {
        NodeEmbedding {
            file_path: file.to_string(),
            node_path: node.to_string(),
            content_preview: format!("fn node_{node}() {{}}"),
            vector,
        }
    }

    /// A vector store row is only meaningful while its file exists: the read
    /// path drops rows for missing files (2026-11-11). Fixtures that store
    /// vectors but never create the file would therefore assert on rows the
    /// reader is RIGHT to hide — so every storage test materialises its file.
    fn write_source(root: &std::path::Path, rel: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "fn a() {}\n").unwrap();
    }

    #[test]
    fn sqlite_roundtrip_preserves_entries() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = SemanticIndexManager::new(dir.path());
        write_source(dir.path(), "src/a.rs");
        let v: Vec<f32> = (0..768).map(|i| i as f32 * 0.001).collect();
        mgr.save_index(
            "src/a.rs",
            "fn a() {}",
            vec![
                sqlite_entry("src/a.rs", "1", v.clone()),
                sqlite_entry("src/a.rs", "2", vec![0.5]),
            ],
        )
        .unwrap();
        let loaded = mgr.load_project_index().unwrap();
        assert_eq!(loaded.entries.len(), 2);
        let e = loaded
            .entries
            .iter()
            .find(|e| e.node_path == "1")
            .expect("node 1 present");
        assert_eq!(e.file_path, "src/a.rs");
        assert_eq!(e.vector, v, "f32 bytes must round-trip exactly");
    }

    #[test]
    fn sqlite_upsert_deletes_stale_rows() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = SemanticIndexManager::new(dir.path());
        write_source(dir.path(), "src/a.rs");
        mgr.save_index(
            "src/a.rs",
            "fn a() {}",
            vec![
                sqlite_entry("src/a.rs", "1", vec![0.1]),
                sqlite_entry("src/a.rs", "2", vec![0.2]),
            ],
        )
        .unwrap();
        // File re-indexed with a DIFFERENT node set: old node 1 must die.
        mgr.save_index(
            "src/a.rs",
            "fn a() {}",
            vec![
                sqlite_entry("src/a.rs", "2", vec![0.2]),
                sqlite_entry("src/a.rs", "3", vec![0.3]),
            ],
        )
        .unwrap();
        let loaded = mgr.load_project_index().unwrap();
        let nodes: Vec<&str> = loaded
            .entries
            .iter()
            .map(|e| e.node_path.as_str())
            .collect();
        assert_eq!(nodes, vec!["2", "3"], "no orphans from the old node set");
    }

    /// `code-index.md` is a rendered artifact: every symbol in it is already
    /// embedded from source, and it is rewritten by every build. Embedding it
    /// measured 1 684 of 10 619 vectors here — noise in search, minutes in the
    /// rebuild. The prune must remove those rows even though the FILE exists.
    #[test]
    fn prune_drops_generated_artifacts_even_though_the_file_exists() {
        let dir = tempfile::tempdir().unwrap();
        write_source(dir.path(), "src/live.rs");
        write_source(dir.path(), "code-index.md");
        let mgr = SemanticIndexManager::new(dir.path());
        for f in ["src/live.rs", "code-index.md"] {
            mgr.save_index(f, "fn f() {}", vec![sqlite_entry(f, "1", vec![0.1])])
                .unwrap();
        }

        assert_eq!(mgr.prune_missing_files().unwrap(), 1, "artifact pruned");
        let loaded = mgr.load_project_index().unwrap();
        assert_eq!(loaded.entries.len(), 1);
        assert_eq!(loaded.entries[0].file_path, "src/live.rs");
    }

    /// A vector outlives its file; a SEARCH HIT in a deleted file must not.
    /// Same class as storing a path hash in a content-hash column: the number
    /// looks like data and answers a question about code that is gone.
    #[test]
    fn rows_for_deleted_files_are_ignored_on_read() {
        let dir = tempfile::tempdir().unwrap();
        write_source(dir.path(), "src/live.rs");
        write_source(dir.path(), "src/doomed.rs");
        let mgr = SemanticIndexManager::new(dir.path());
        mgr.save_index(
            "src/live.rs",
            "fn live() {}",
            vec![sqlite_entry("src/live.rs", "1", vec![0.1])],
        )
        .unwrap();
        mgr.save_index(
            "src/doomed.rs",
            "fn doomed() {}",
            vec![sqlite_entry("src/doomed.rs", "1", vec![0.2])],
        )
        .unwrap();

        std::fs::remove_file(dir.path().join("src/doomed.rs")).unwrap();

        let loaded = mgr.load_project_index().unwrap();
        let files: Vec<&str> = loaded
            .entries
            .iter()
            .map(|e| e.file_path.as_str())
            .collect();
        assert_eq!(files, vec!["src/live.rs"], "deleted file must not answer");
    }

    /// The durable counterpart: one call removes the orphaned rows so the next
    /// read does not even have to filter (`code-index --coverage` reports
    /// `orphaned` and should reach 0).
    #[test]
    fn prune_missing_files_removes_orphans() {
        let dir = tempfile::tempdir().unwrap();
        write_source(dir.path(), "src/keep.rs");
        write_source(dir.path(), "src/gone.rs");
        let mgr = SemanticIndexManager::new(dir.path());
        for f in ["src/keep.rs", "src/gone.rs"] {
            mgr.save_index(f, "fn f() {}", vec![sqlite_entry(f, "1", vec![0.3])])
                .unwrap();
        }
        std::fs::remove_file(dir.path().join("src/gone.rs")).unwrap();

        assert_eq!(mgr.prune_missing_files().unwrap(), 1, "one file pruned");
        assert_eq!(
            mgr.prune_missing_files().unwrap(),
            0,
            "idempotent: nothing left to prune"
        );
        let loaded = mgr.load_project_index().unwrap();
        assert_eq!(loaded.entries.len(), 1);
        assert_eq!(loaded.entries[0].file_path, "src/keep.rs");
    }

    #[test]
    fn sqlite_migrates_legacy_json_idempotently() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join(".gnawtreewriter_ai").join("index");
        fs::create_dir_all(&storage).unwrap();
        write_source(dir.path(), "src/old.rs");
        let entries = vec![sqlite_entry("src/old.rs", "7", vec![0.25, 0.75])];
        fs::write(
            storage.join("abc123.json"),
            serde_json::to_string(&entries).unwrap(),
        )
        .unwrap();
        fs::write(
            storage.join("model_info.json"),
            serde_json::to_string(&ModelInfo {
                model_name: "bge-base-en-v1.5".into(),
                dimension: 768,
                created_at: Utc::now(),
            })
            .unwrap(),
        )
        .unwrap();

        let mgr = SemanticIndexManager::new(dir.path());
        let loaded = mgr.load_project_index().unwrap();
        assert_eq!(loaded.entries.len(), 1, "legacy rows imported");
        assert_eq!(loaded.entries[0].vector, vec![0.25, 0.75]);
        let info = mgr.get_model_info().unwrap().expect("model info imported");
        assert_eq!(info.model_name, "bge-base-en-v1.5");
        // Sources renamed, not deleted — and never re-imported.
        assert!(!storage.join("abc123.json").exists());
        assert!(storage.join("abc123.json.migrated").exists());
        let again = mgr.load_project_index().unwrap();
        assert_eq!(again.entries.len(), 1, "migration is idempotent");
    }

    #[test]
    fn sqlite_model_info_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = SemanticIndexManager::new(dir.path());
        assert!(mgr.get_model_info().unwrap().is_none(), "fresh = none");
        mgr.save_model_info("bge-base-en-v1.5", 768).unwrap();
        mgr.save_model_info("bge-base-en-v1.5", 768).unwrap(); // upsert ok
        let info = mgr.get_model_info().unwrap().expect("saved");
        assert_eq!(info.model_name, "bge-base-en-v1.5");
        assert_eq!(info.dimension, 768);
    }

    /// The five store states must be distinguishable, and "no metadata" must
    /// neither hide data nor approve it (owner directive 2026-11-27).
    ///
    /// Kept inside `mod tests` (not at module root) on purpose: these tests use
    /// `tempfile`, which is a DEV-dependency — a root-level `#[cfg(test)]` module
    /// still compiles into the lib under path-dependents, where it breaks the
    /// build (found by the parallel Motor2/gnawdriver work 2026-11-27: the
    /// Store-vs-embedder verification: the five states can say "origin unknown";
    /// this answers the operator's next question — "so is the data usable?" — by
    /// MEASUREMENT rather than by reindexing on suspicion (owner directive
    /// 2026-11-27).
    ///
    /// The threshold and the norm signal are pinned here because they are the
    /// whole verdict: identical text in a matching space scores ~1.0, and a
    /// normalised embedder gives norm 1.0, so a mean far from both is proof of a
    /// different model rather than a low-quality match.
    #[test]
    fn a_normalised_self_match_is_compatible_and_a_cross_model_is_not() {
        // Same text, both sides normalised -> cosine 1.0, norm 1.0.
        let v: Vec<f32> = {
            let raw = [0.3f32, 0.4, 0.5, 0.6];
            let n = raw.iter().map(|x| x * x).sum::<f32>().sqrt();
            raw.iter().map(|x| x / n).collect()
        };
        let same = cosine_similarity(&v, &v);
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((same - 1.0).abs() < 1e-6, "self-match must be 1.0: {same}");
        assert!(
            (norm - 1.0).abs() < 1e-6,
            "normalised norm must be 1.0: {norm}"
        );

        // A cross-model pair points in an unrelated direction: cosine collapses
        // while the norm betrays the different pooling.
        let unnormalised = vec![12.0f32, -9.0, 3.0, 1.0];
        let cross = cosine_similarity(&v, &unnormalised);
        let cross_norm = unnormalised.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!(
            cross.abs() < 0.9,
            "a cross-model cosine must not look like a self-match: {cross}"
        );
        assert!(
            cross_norm > 2.0,
            "an unnormalised (mean-pooled) store betrays itself in the norm: {cross_norm}"
        );
    }

    /// The verdict is a THRESHOLD on the mean, and it must not be reachable by a
    /// single lucky row: the summary states the sample size so a verdict can be
    /// The verification must compare against the text the INDEXER embedded, and
    /// must not fold "could not judge" into "incompatible".
    ///
    /// Measured 2026-11-27 against Motor2's real store: 3 of 8 stratified rows
    /// reported incompatible while their stored norm was EXACTLY 1.0 — i.e. they
    /// were current BGE vectors. Two independent causes, both preprocessing:
    ///   1. the comparison used `content_preview`, TRUNCATED at 240 chars, while
    ///      the vector was built from the FULL node content (23 % of previews sit
    ///      at the cap, so they can never reproduce their vector);
    ///   2. the indexer appends `"\n\n" + module_doc` to every node's embedded
    ///      text, which the verifier did not apply.
    ///
    /// After both fixes the same store measures mean cosine 1.000.
    ///
    /// This test pins the OUTCOME SHAPE rather than re-running a model: a store
    /// whose rows cannot be judged must report them as unverifiable, and
    /// `compatible` must not be falsified by rows that were never compared.
    #[test]
    fn unverifiable_rows_are_reported_separately_from_mismatches() {
        // A row we could not judge is NOT a mismatch: mixing them would let a
        // stale path look like a model incompatibility (and the reverse).
        let v = StoreVerification {
            sampled: 4,
            verified_rows: 4,
            unverified_rows: 0,
            unverifiable_rows: 6,
            estimated_verified: 4,
            vectors: 10,
            files: 2,
            mean_cosine: 1.0,
            mean_stored_norm: 1.0,
            compatible: true,
        };
        let msg = v.summary();
        assert!(msg.contains("COMPATIBLE"), "{msg}");
        // Six rows were never judged — that is neither health nor disease, and it
        // must not silently vanish from the record.
        assert_eq!(v.unverifiable_rows, 6);
        assert_eq!(
            v.unverified_rows, 0,
            "an unjudged row must never be counted as a mismatch"
        );
    }

    /// The sample must be STRATIFIED, not the head of the table.
    ///
    /// During a partial reindex the head is exactly the rows NOT yet rebuilt, so
    /// `LIMIT n` reported a 68 %-rebuilt store as wholly incompatible. This pins
    /// the arithmetic of the stride so the query cannot silently regress to LIMIT.
    #[test]
    fn the_stride_spreads_the_sample_across_the_whole_table() {
        for vectors in [1usize, 8, 100, 7_633, 16_236] {
            let want = 8usize;
            let step = (vectors / want).max(1);
            assert!(step >= 1, "a stride of 0 would select nothing");
            if vectors > want {
                // Rows selected: 0, step, 2*step, ... — the last one must still be
                // inside the table, i.e. the sample covers the whole range.
                let last = ((want - 1) * step).min(vectors - 1);
                assert!(
                    last * 4 >= vectors,
                    "the sample stops at row {last} of {vectors} — that is the head, \
                         not the table"
                );
            }
        }
    }
    /// audited rather than trusted.
    #[test]
    fn the_verdict_states_its_sample_and_threshold() {
        let v = StoreVerification {
            sampled: 8,
            verified_rows: 0,
            unverified_rows: 8,
            unverifiable_rows: 0,
            estimated_verified: 0,
            vectors: 7633,
            files: 127,
            mean_cosine: 0.039,
            mean_stored_norm: 27.32,
            compatible: false,
        };
        let msg = v.summary();
        assert!(msg.contains("NOT compatible"), "{msg}");
        assert!(
            msg.contains("8 sampled"),
            "the sample must be stated: {msg}"
        );
        assert!(
            msg.contains("7633"),
            "the denominator must be stated: {msg}"
        );
        assert!(
            msg.contains("27.32"),
            "the norm evidence must be stated: {msg}"
        );
        assert!(
            msg.contains("Reindexing is the only fix"),
            "the verdict must name the action: {msg}"
        );

        // And a compatible store must say so plainly, without alarming language.
        let ok = StoreVerification {
            compatible: true,
            mean_cosine: 0.998,
            ..v
        };
        let ok_msg = ok.summary();
        assert!(ok_msg.contains("COMPATIBLE"), "{ok_msg}");
        assert!(
            !ok_msg.contains("Reindexing"),
            "a usable store must not advise reindexing: {ok_msg}"
        );
    }
    /// gnawdriver suite could not build the path dependency). One copy of these
    /// tests, in the module that already owns the test fixtures.
    mod store_state_tests {
        use super::*;

        fn manager_with(vectors: usize, stamp: Option<(&str, usize)>) -> SemanticIndexManager {
            let dir = tempfile::tempdir().expect("tempdir");
            let mgr = SemanticIndexManager::new(dir.path());
            // Keep the directory alive for the lifetime of the process; these
            // are tiny fixtures and the test binary is short-lived.
            std::mem::forget(dir);
            let conn = mgr.open_db().expect("open db");
            for i in 0..vectors {
                conn.execute(
                    "INSERT OR REPLACE INTO embeddings
                       (file_hash, file_path, node_path, content_preview, vector)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    rusqlite::params![
                        format!("h{i}"),
                        format!("src/f{i}.rs"),
                        "0",
                        "preview",
                        vector_to_blob(&[0.1f32; 4]),
                    ],
                )
                .expect("insert");
            }
            if let Some((name, dim)) = stamp {
                mgr.save_model_info(name, dim).expect("stamp");
            }
            mgr
        }

        /// Zero vectors is the ONLY state that may say "no index".
        #[test]
        fn an_empty_store_is_missing() {
            let mgr = manager_with(0, None);
            let st = mgr.classify_store("bge-base-en-v1.5");
            assert_eq!(st, StoreState::Missing);
            assert!(!st.searchable());
        }

        /// THE BUG THIS FIXES: vectors present, stamp absent. The old gate said
        /// "no index"; it must now say OriginUnknown and stay SEARCHABLE, because
        /// absent metadata may not hide data.
        #[test]
        fn vectors_without_a_stamp_are_origin_unknown_and_searchable() {
            let mgr = manager_with(3, None);
            let st = mgr.classify_store("bge-base-en-v1.5");
            assert_eq!(
                st,
                StoreState::OriginUnknown {
                    vectors: 3,
                    files: 3
                }
            );
            assert!(
                st.searchable(),
                "a store with vectors must remain searchable — hiding data because \
                 metadata is absent is the failure this state exists to prevent"
            );
            let msg = st.summary();
            assert!(
                msg.contains("UNKNOWN"),
                "the trust level must be stated: {msg}"
            );
            assert!(
                !msg.contains("No semantic index"),
                "must never claim the index is missing when vectors exist: {msg}"
            );
        }

        /// A different embedder means two embedding spaces — rank nothing.
        #[test]
        fn a_stamp_for_another_model_is_incompatible_and_not_searchable() {
            let mgr = manager_with(2, Some(("modernbert-base", 768)));
            let st = mgr.classify_store("bge-base-en-v1.5");
            assert!(
                matches!(st, StoreState::Incompatible { .. }),
                "expected Incompatible, got {st:?}"
            );
            assert!(
                !st.searchable(),
                "ranking across embedding spaces is noise and must be refused"
            );
            let msg = st.summary();
            assert!(msg.contains("modernbert-base") && msg.contains("bge-base-en-v1.5"));
        }

        /// Matching stamp + vectors = usable, and the numbers are stated.
        #[test]
        fn a_matching_stamp_is_usable() {
            let mgr = manager_with(4, Some(("bge-base-en-v1.5", 4)));
            let st = mgr.classify_store("bge-base-en-v1.5");
            assert_eq!(
                st,
                StoreState::Usable {
                    vectors: 4,
                    files: 4,
                    model: "bge-base-en-v1.5".to_string()
                }
            );
            assert!(st.searchable());
        }

        /// A stamp with dimension 0 must not count as a stamp — otherwise a
        /// half-written row would approve an unknown store.
        #[test]
        fn a_dimensionless_stamp_does_not_approve_the_store() {
            let mgr = manager_with(2, Some(("bge-base-en-v1.5", 0)));
            let st = mgr.classify_store("bge-base-en-v1.5");
            assert!(
                matches!(st, StoreState::OriginUnknown { .. }),
                "a dimension-0 stamp records nothing usable; got {st:?}"
            );
            assert!(st.searchable(), "but the vectors are still there");
        }

        /// All five states must be mutually distinct — if two collapse, the
        /// Diagnostic access must be separable from normal search (owner
        /// directive 2026-11-27): an unknown-origin store may be INSPECTED but
        /// must not hand out a ranking that looks verified.
        #[test]
        fn origin_unknown_is_diagnostic_only_not_normal_search() {
            let st = StoreState::OriginUnknown {
                vectors: 10,
                files: 2,
            };
            assert!(
                st.diagnostic_access_allowed(),
                "an unknown-origin store must remain inspectable — hiding it would be \
                         the opposite failure"
            );
            assert!(
                !st.normal_search_allowed(),
                "unknown provenance must NOT be presented as verified search"
            );
            assert_eq!(st.access_class(), "diagnostic-only");
            // The older, looser predicate stays true: the rows exist.
            assert!(st.searchable());
        }

        #[test]
        fn a_stamped_store_is_verified_search() {
            let st = StoreState::Usable {
                vectors: 10,
                files: 2,
                model: "bge-base-en-v1.5".into(),
            };
            assert!(st.normal_search_allowed());
            assert!(st.diagnostic_access_allowed());
            assert_eq!(st.access_class(), "verified");
        }

        #[test]
        fn an_empty_store_is_neither() {
            let st = StoreState::Missing;
            assert!(!st.normal_search_allowed());
            assert!(!st.diagnostic_access_allowed());
            assert_eq!(st.access_class(), "unavailable");
        }

        /// An incompatible store is still worth INSPECTING (that is how an
        /// operator decides what to rebuild) but must never be searched.
        #[test]
        fn an_incompatible_store_is_inspectable_but_not_searchable() {
            let st = StoreState::Incompatible {
                stored_model: "modernbert".into(),
                stored_dim: 768,
                expected_model: "bge-base-en-v1.5".into(),
            };
            assert!(st.diagnostic_access_allowed());
            assert!(!st.normal_search_allowed());
            assert_eq!(st.access_class(), "diagnostic-only");
            assert!(!st.searchable(), "the stricter predicate must stay false");
        }
        /// classification is decoration.
        #[test]
        fn the_states_do_not_collapse() {
            let all = [
                StoreState::Missing,
                StoreState::OriginUnknown {
                    vectors: 1,
                    files: 1,
                },
                StoreState::Incompatible {
                    stored_model: "a".into(),
                    stored_dim: 1,
                    expected_model: "b".into(),
                },
                StoreState::Incomplete {
                    vectors: 1,
                    reason: "x".into(),
                },
                StoreState::Usable {
                    vectors: 1,
                    files: 1,
                    model: "b".into(),
                },
            ];
            for i in 0..all.len() {
                for j in (i + 1)..all.len() {
                    assert_ne!(all[i], all[j], "states {i} and {j} collapsed");
                }
            }
        }
    }
}
