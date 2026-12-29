#![forbid(unsafe_code)]

pub mod bloom;
pub mod bm25;
pub mod cache;
pub mod graph;
pub mod hybrid;
pub mod merkle;
pub mod vector;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use jiff::Timestamp;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use crate::config::{ObsidianConfig, VaultDescriptor};
use crate::error::{ErrorCode, VaultError, VaultResult};
use crate::index::bloom::BlockedTrigramBloom;
use crate::index::bm25::{Bm25Index, IndexedChunkInput};
use crate::index::graph::{
    DocKind, GraphBacklink, GraphDocInput, GraphNeighborhood, GraphOutlink, GraphRawLink, HubEntry,
    LinkSource, UnresolvedLink, VaultGraph,
};
use crate::index::hybrid::{
    IndexedChunkRecord, IndexedDocRecord, SearchRequest, SearchResponse, execute_search,
};
use crate::index::merkle::{
    ChunkMerkleInput, FileMerkleMeta, MerkleDiffReport, MerkleHistory, build_file_meta,
    build_merkle_snapshot,
};
use crate::index::vector::{Embedder, VectorSlab, l2_normalize, quantize_i8_symmetric};
use crate::parsers::base::{BaseNoteRecord, parse_base};
use crate::parsers::canvas::{CanvasNodeType, parse_canvas, to_semantic};
use crate::parsers::excalidraw::parse_excalidraw;
use crate::parsers::markdown::{
    BlockRefInfo, HeadingInfo, NoteChunk, TaskItem, build_contextual_text, parse_markdown_note,
};
use crate::security::{PathGate, VaultFileEntry, VaultJail};
use crate::store::{
    ReminderRecord, ReminderStatus, ReminderTrigger, TaskStatus, VaultStore, now_epoch_ms,
    parse_projected_task_checkboxes, render_dashboard_markdown, render_project_board_markdown,
};

const PERSISTED_INDEX_META_VERSION: u32 = 3;

/// High-level summary statistics of the indexed vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultStats {
    pub vault_name: String,
    pub vault_hash: String,
    pub note_count: usize,
    pub excalidraw_count: usize,
    pub canvas_count: usize,
    pub base_count: usize,
    pub image_count: usize,
    pub chunk_count: usize,
    pub term_count: usize,
    pub tag_count: usize,
    pub semantic_enabled: bool,
    pub model_id: String,
    pub vector_count: usize,
}

/// Tag frequency entry returned by [`VaultEngine::list_tags`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagCount {
    pub tag: String,
    pub count: usize,
}

/// Frontmatter property schema summary returned by [`VaultEngine::list_properties`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropertySchemaEntry {
    pub name: String,
    pub count: usize,
    pub value_types: Vec<String>,
}

/// Telemetry from the most recent [`VaultEngine::refresh`] pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshStats {
    pub reused_files: usize,
    pub reparsed_files: usize,
    pub reused_chunks: usize,
    pub reembedded_chunks: usize,
}

/// Summary of reconciling Obsidian projections with `.obsp` and writing updated views.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectionSyncReport {
    pub reconciled_tasks: usize,
    pub files_written: usize,
    pub files: Vec<String>,
}

/// Recent file metadata entry returned by [`VaultEngine::recent_files`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentFileInfo {
    pub rel_path: String,
    pub doc_kind: DocKind,
    pub title: String,
    pub size: u64,
    pub mtime_ns: i128,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone)]
struct CachedParsedDoc {
    rel_path: String,
    kind: DocKind,
    title: String,
    aliases: Vec<String>,
    tags: Vec<String>,
    frontmatter: Option<serde_json::Map<String, serde_json::Value>>,
    tasks: Vec<TaskItem>,
    headings: Vec<HeadingInfo>,
    blocks: Vec<BlockRefInfo>,
    links: Vec<GraphRawLink>,
    chunks: Vec<NoteChunk>,
    bloom: BlockedTrigramBloom,
    size: u64,
    mtime_ns: i128,
    content_hash: String,
    file_merkle: FileMerkleMeta,
    is_generated: bool,
}

/// Postcard-safe persisted representation (avoids `serde_json::Value` in binary encoding).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedCacheDoc {
    rel_path: String,
    kind: DocKind,
    title: String,
    aliases: Vec<String>,
    tags: Vec<String>,
    frontmatter_json: Option<String>,
    tasks: Vec<TaskItem>,
    headings: Vec<HeadingInfo>,
    blocks: Vec<BlockRefInfo>,
    links: Vec<GraphRawLink>,
    chunks: Vec<NoteChunk>,
    bloom: BlockedTrigramBloom,
    size: u64,
    mtime_ns: i128,
    content_hash: String,
    file_merkle: FileMerkleMeta,
    #[serde(default)]
    is_generated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedDocsCache {
    schema_version: u32,
    docs: Vec<PersistedCacheDoc>,
    #[serde(default)]
    image_files: Vec<VaultFileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedMerkleCache {
    schema_version: u32,
    merkle_history: MerkleHistory,
}

impl From<&CachedParsedDoc> for PersistedCacheDoc {
    fn from(doc: &CachedParsedDoc) -> Self {
        let frontmatter_json = doc
            .frontmatter
            .as_ref()
            .and_then(|fm| serde_json::to_string(fm).ok());
        // Strip contextual_text when persisting to disk; raw_text + metadata can reconstruct it cleanly.
        let stripped_chunks: Vec<NoteChunk> = doc
            .chunks
            .iter()
            .map(|c| NoteChunk {
                heading_path: c.heading_path.clone(),
                start_line: c.start_line,
                end_line: c.end_line,
                raw_text: c.raw_text.clone(),
                contextual_text: String::new(),
            })
            .collect();
        Self {
            rel_path: doc.rel_path.clone(),
            kind: doc.kind,
            title: doc.title.clone(),
            aliases: doc.aliases.clone(),
            tags: doc.tags.clone(),
            frontmatter_json,
            tasks: doc.tasks.clone(),
            headings: doc.headings.clone(),
            blocks: doc.blocks.clone(),
            links: doc.links.clone(),
            chunks: stripped_chunks,
            bloom: doc.bloom.clone(),
            size: doc.size,
            mtime_ns: doc.mtime_ns,
            content_hash: doc.content_hash.clone(),
            file_merkle: doc.file_merkle.clone(),
            is_generated: doc.is_generated,
        }
    }
}

impl From<PersistedCacheDoc> for CachedParsedDoc {
    fn from(doc: PersistedCacheDoc) -> Self {
        let frontmatter = doc.frontmatter_json.as_deref().and_then(|s| {
            serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(s).ok()
        });
        Self {
            rel_path: doc.rel_path,
            kind: doc.kind,
            title: doc.title,
            aliases: doc.aliases,
            tags: doc.tags,
            frontmatter,
            tasks: doc.tasks,
            headings: doc.headings,
            blocks: doc.blocks,
            links: doc.links,
            chunks: doc.chunks,
            bloom: doc.bloom,
            size: doc.size,
            mtime_ns: doc.mtime_ns,
            content_hash: doc.content_hash,
            file_merkle: doc.file_merkle,
            is_generated: doc.is_generated,
        }
    }
}

#[derive(Clone)]
struct VaultIndexState {
    cached_docs: FxHashMap<String, CachedParsedDoc>,
    docs: Vec<IndexedDocRecord>,
    path_to_doc_idx: FxHashMap<String, usize>,
    chunks: Vec<IndexedChunkRecord>,
    bm25: Bm25Index,
    graph: VaultGraph,
    vector_slab: VectorSlab,
    image_files: Vec<VaultFileEntry>,
    merkle_history: MerkleHistory,
    index_built: bool,
    docs_hydrated: bool,
    merkle_hydrated: bool,
    vectors_hydrated: bool,
}

impl VaultIndexState {
    fn empty(model_id: &str, dim: usize) -> Self {
        Self {
            cached_docs: FxHashMap::default(),
            docs: Vec::new(),
            path_to_doc_idx: FxHashMap::default(),
            chunks: Vec::new(),
            bm25: Bm25Index::default(),
            graph: VaultGraph::default(),
            vector_slab: VectorSlab::new(model_id, dim),
            image_files: Vec::new(),
            merkle_history: MerkleHistory::new(),
            index_built: false,
            docs_hydrated: false,
            merkle_hydrated: false,
            vectors_hydrated: false,
        }
    }

    fn file_vault_hash(&self) -> String {
        self.merkle_history
            .latest()
            .map(|s| s.root_hex.clone())
            .unwrap_or_default()
    }
}

fn combine_vault_hash(file_root: &str, store_merkle_hex: &str) -> String {
    if store_merkle_hex.is_empty() {
        file_root.to_string()
    } else {
        let combined = format!("{file_root}:{store_merkle_hex}");
        blake3::hash(combined.as_bytes()).to_hex().to_string()
    }
}

fn chunk_contextual_text(doc: &CachedParsedDoc, chunk: &NoteChunk) -> String {
    if !chunk.contextual_text.is_empty() {
        return chunk.contextual_text.clone();
    }
    match doc.kind {
        DocKind::Markdown => {
            build_contextual_text(&doc.title, &doc.tags, &chunk.heading_path, &chunk.raw_text)
        }
        DocKind::Excalidraw => format!(
            "Excalidraw: {} | Path: {} | Section: {}\n{}",
            doc.title, doc.rel_path, chunk.heading_path, chunk.raw_text
        ),
        DocKind::Canvas => format!(
            "Canvas: {} | Path: {}\n{}",
            doc.title, doc.rel_path, chunk.raw_text
        ),
        DocKind::Base => format!(
            "Base: {} | Path: {}\n{}",
            doc.title, doc.rel_path, chunk.raw_text
        ),
    }
}

type ObspFingerprint = (u64, i128, u64, u64);

struct ObspOpenResult {
    store: VaultStore,
    fingerprint: Option<ObspFingerprint>,
    #[cfg(not(unix))]
    trailer_hash: Option<[u8; 32]>,
    degraded: Option<String>,
}

/// Thread-safe coordinator owning the vault jail, configuration, incremental Merkle/vector cache,
/// BM25F index, knowledge graph, and hybrid search execution.
pub struct VaultEngine {
    descriptor: VaultDescriptor,
    jail: VaultJail,
    config: ObsidianConfig,
    cache_dir: Option<PathBuf>,
    embedder: Arc<dyn Embedder>,
    enable_cache: bool,
    enable_projections: bool,
    refresh_lock: Mutex<()>,
    state: RwLock<Arc<VaultIndexState>>,
    store: RwLock<VaultStore>,
    store_merkle_hex: RwLock<String>,
    last_refresh_stats: RwLock<RefreshStats>,
    store_fingerprint: RwLock<Option<ObspFingerprint>>,
    #[cfg(not(unix))]
    store_trailer_hash: RwLock<Option<[u8; 32]>>,
    store_degraded: RwLock<Option<String>>,
    store_notify: Arc<tokio::sync::Notify>,
}

fn recover_from_backup_locked(jail: &VaultJail, primary_err: VaultError) -> ObspOpenResult {
    eprintln!(
        "[obsidian-mcp] warning: failed to open .obsidian-mcp/store.obsp ({primary_err}); attempting backup recovery"
    );
    match VaultStore::open_backup(jail) {
        Ok(Some(mut bak_store)) => {
            if !jail.is_read_only() {
                match bak_store.compact_streaming_with(
                    || jail.open_obsp_backup_read(),
                    |fill| jail.write_obsp_store_streaming_opts(false, |writer| fill(writer)),
                ) {
                    Ok(()) => {
                        eprintln!(
                            "[obsidian-mcp] recovered .obsidian-mcp/store.obsp cleanly from store.obsp.bak"
                        );
                        let fingerprint = jail.obsp_file_fingerprint().ok().flatten();
                        #[cfg(not(unix))]
                        let trailer_hash = jail.obsp_trailer_merkle().ok().flatten();
                        return ObspOpenResult {
                            store: bak_store,
                            fingerprint,
                            #[cfg(not(unix))]
                            trailer_hash,
                            degraded: None,
                        };
                    }
                    Err(compact_err) => {
                        eprintln!(
                            "[obsidian-mcp] warning: backup recovery rewrite failed ({compact_err}); continuing in degraded read-only store mode"
                        );
                        let fingerprint = jail.obsp_file_fingerprint().ok().flatten();
                        #[cfg(not(unix))]
                        let trailer_hash = jail.obsp_trailer_merkle().ok().flatten();
                        return ObspOpenResult {
                            store: bak_store,
                            fingerprint,
                            #[cfg(not(unix))]
                            trailer_hash,
                            degraded: Some(compact_err.to_string()),
                        };
                    }
                }
            }
            eprintln!(
                "[obsidian-mcp] recovered read-only store view from .obsidian-mcp/store.obsp.bak"
            );
            let fingerprint = jail.obsp_file_fingerprint().ok().flatten();
            #[cfg(not(unix))]
            let trailer_hash = jail.obsp_trailer_merkle().ok().flatten();
            ObspOpenResult {
                store: bak_store,
                fingerprint,
                #[cfg(not(unix))]
                trailer_hash,
                degraded: None,
            }
        }
        Ok(None) | Err(_) => {
            eprintln!(
                "[obsidian-mcp] warning: .obsidian-mcp/store.obsp and backup are unreadable ({primary_err}); opening vault in degraded store mode so Markdown notes remain accessible"
            );
            let fingerprint = jail.obsp_file_fingerprint().ok().flatten();
            #[cfg(not(unix))]
            let trailer_hash = jail.obsp_trailer_merkle().ok().flatten();
            ObspOpenResult {
                store: VaultStore::new_empty(),
                fingerprint,
                #[cfg(not(unix))]
                trailer_hash,
                degraded: Some(primary_err.to_string()),
            }
        }
    }
}

fn open_store_with_backup_fallback(jail: &VaultJail) -> ObspOpenResult {
    let shared_lock = jail.lock_store_shared().ok();
    match VaultStore::open(jail) {
        Ok(store) => {
            let fingerprint = jail.obsp_file_fingerprint().ok().flatten();
            #[cfg(not(unix))]
            let trailer_hash = jail.obsp_trailer_merkle().ok().flatten();
            ObspOpenResult {
                store,
                fingerprint,
                #[cfg(not(unix))]
                trailer_hash,
                degraded: None,
            }
        }
        Err(primary_err) => {
            drop(shared_lock);
            if !jail.is_read_only() {
                match jail.lock_store_exclusive() {
                    Ok(_excl_lock) => {
                        if let Ok(store) = VaultStore::open(jail) {
                            let fingerprint = jail.obsp_file_fingerprint().ok().flatten();
                            #[cfg(not(unix))]
                            let trailer_hash = jail.obsp_trailer_merkle().ok().flatten();
                            return ObspOpenResult {
                                store,
                                fingerprint,
                                #[cfg(not(unix))]
                                trailer_hash,
                                degraded: None,
                            };
                        }
                        return recover_from_backup_locked(jail, primary_err);
                    }
                    Err(lock_err) => {
                        eprintln!(
                            "[obsidian-mcp] warning: failed to acquire exclusive store lock during backup recovery ({lock_err})"
                        );
                    }
                }
            }
            recover_from_backup_locked(jail, primary_err)
        }
    }
}

impl VaultEngine {
    /// Opens only `.obsidian-mcp/store.obsp` and `VaultJail` without walking or indexing
    /// vault Markdown files (fast path for CLI workspace/task/reminder/store subcommands).
    pub fn open_store_only(
        desc: &VaultDescriptor,
        read_only: bool,
        enable_projections: bool,
    ) -> VaultResult<Self> {
        let mut jail = VaultJail::open(&desc.path, PathGate::default(), read_only, false)?;
        let config = ObsidianConfig::load_from_jail(&mut jail)?;
        let opened = open_store_with_backup_fallback(&jail);
        let initial_state = VaultIndexState::empty("none", 0);
        let initial_store_merkle_hex = if opened.store.is_empty() {
            String::new()
        } else {
            opened.store.merkle_hex()
        };

        Ok(Self {
            descriptor: desc.clone(),
            jail,
            config,
            cache_dir: None,
            embedder: Arc::new(crate::index::vector::NoopEmbedder),
            enable_cache: false,
            enable_projections,
            refresh_lock: Mutex::new(()),
            state: RwLock::new(Arc::new(initial_state)),
            store: RwLock::new(opened.store),
            store_merkle_hex: RwLock::new(initial_store_merkle_hex),
            last_refresh_stats: RwLock::new(RefreshStats::default()),
            store_fingerprint: RwLock::new(opened.fingerprint),
            #[cfg(not(unix))]
            store_trailer_hash: RwLock::new(opened.trailer_hash),
            store_degraded: RwLock::new(opened.degraded),
            store_notify: Arc::new(tokio::sync::Notify::new()),
        })
    }
    /// Opens a vault, loads `.obsidian` config and `.mcpignore`, optionally warms from the
    /// out-of-vault binary cache, and performs an initial incremental [`VaultEngine::refresh`].
    pub fn open(
        desc: &VaultDescriptor,
        read_only: bool,
        allow_permanent_delete: bool,
        cache_root_override: Option<&Path>,
        embedder: Arc<dyn Embedder>,
        enable_cache: bool,
    ) -> VaultResult<Self> {
        Self::open_with_options(
            desc,
            read_only,
            allow_permanent_delete,
            cache_root_override,
            embedder,
            enable_cache,
            true,
        )
    }

    /// Opens a vault with explicit projection control, warming from cache and `.obsp` store
    /// before performing an initial incremental [`VaultEngine::refresh`].
    pub fn open_with_options(
        desc: &VaultDescriptor,
        read_only: bool,
        allow_permanent_delete: bool,
        cache_root_override: Option<&Path>,
        embedder: Arc<dyn Embedder>,
        enable_cache: bool,
        enable_projections: bool,
    ) -> VaultResult<Self> {
        let mut jail = VaultJail::open(
            &desc.path,
            PathGate::default(),
            read_only,
            allow_permanent_delete,
        )?;
        let config = ObsidianConfig::load_from_jail(&mut jail)?;
        let opened = open_store_with_backup_fallback(&jail);
        let store_non_empty = !opened.store.is_empty();

        let cache_dir = if enable_cache {
            cache_root_override
                .map(PathBuf::from)
                .or_else(cache::default_cache_root)
                .map(|root| cache::vault_cache_dir(&root, jail.canonical_root()))
        } else {
            None
        };

        let model_id = embedder.model_id().to_string();
        let dim = embedder.dim();
        let embedder_enabled = embedder.is_enabled();
        let mut initial_state = VaultIndexState::empty(&model_id, dim);
        let initial_store_merkle_hex = if opened.store.is_empty() {
            String::new()
        } else {
            opened.store.merkle_hex()
        };

        if enable_cache && let Some(ref dir) = cache_dir {
            if let Ok(Some(docs_cache)) = cache::load_docs_cache::<PersistedDocsCache>(dir)
                && docs_cache.schema_version == PERSISTED_INDEX_META_VERSION
            {
                for pdoc in docs_cache.docs {
                    let cdoc = CachedParsedDoc::from(pdoc);
                    initial_state
                        .cached_docs
                        .insert(cdoc.rel_path.clone(), cdoc);
                }
                initial_state.image_files = docs_cache.image_files;
                initial_state.docs_hydrated = true;
            }
            if let Ok(Some(merkle_cache)) = cache::load_merkle_cache::<PersistedMerkleCache>(dir)
                && merkle_cache.schema_version == PERSISTED_INDEX_META_VERSION
            {
                initial_state.merkle_history = merkle_cache.merkle_history;
                initial_state.merkle_hydrated = true;
            }
            if embedder_enabled
                && dim > 0
                && let Ok(Some(slab)) = cache::load_vectors_cache(dir, &model_id)
                && slab.dim == dim
            {
                initial_state.vector_slab = slab;
                initial_state.vectors_hydrated = true;
            }
        }

        let engine = Self {
            descriptor: desc.clone(),
            jail,
            config,
            cache_dir,
            embedder,
            enable_cache,
            enable_projections,
            refresh_lock: Mutex::new(()),
            state: RwLock::new(Arc::new(initial_state)),
            store: RwLock::new(opened.store),
            store_merkle_hex: RwLock::new(initial_store_merkle_hex),
            last_refresh_stats: RwLock::new(RefreshStats::default()),
            store_fingerprint: RwLock::new(opened.fingerprint),
            #[cfg(not(unix))]
            store_trailer_hash: RwLock::new(opened.trailer_hash),
            store_degraded: RwLock::new(opened.degraded),
            store_notify: Arc::new(tokio::sync::Notify::new()),
        };

        if !read_only && enable_projections && store_non_empty && engine.store_degraded().is_none()
        {
            let _ = engine.sync_projections()?;
        }

        engine.refresh_internal(false)?;
        Ok(engine)
    }

    fn state_arc(&self) -> Arc<VaultIndexState> {
        self.state.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_store_merkle_hex(&self, next_hex: String) -> VaultResult<()> {
        {
            let mut guard = self
                .store_merkle_hex
                .write()
                .map_err(|_| VaultError::internal("store merkle hex write lock poisoned"))?;
            *guard = next_hex;
        }
        self.store_notify.notify_waiters();
        Ok(())
    }

    fn set_last_refresh_stats(&self, stats: RefreshStats) {
        let mut guard = self
            .last_refresh_stats
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = stats;
    }

    /// Incrementally scans the vault through `VaultJail`, reusing unchanged files by
    /// `(size, mtime_ns)` and reusing unchanged chunk embeddings by `embed_hash`.
    pub fn refresh(&self) -> VaultResult<()> {
        self.refresh_internal(true)
    }

    /// Incrementally refreshes the vault index and returns `true` when the combined
    /// vault or store Merkle root changed.
    pub fn refresh_if_changed(&self) -> VaultResult<bool> {
        let before = self.vault_hash();
        self.refresh()?;
        Ok(self.vault_hash() != before)
    }

    /// Incrementally updates the in-memory and persisted index for a single changed or newly
    /// created vault file without walking the entire vault.
    pub fn upsert_doc(&self, rel_path: &str) -> VaultResult<()> {
        let _refresh_guard = self
            .refresh_lock
            .lock()
            .map_err(|_| VaultError::internal("refresh lock poisoned"))?;

        let lower = rel_path.to_lowercase();
        if is_binary_media_ext(&lower) {
            return self.refresh_unlocked_from_walk();
        }
        let Some(kind) = classify_text_doc_kind(&lower) else {
            return self.remove_doc_unlocked(rel_path);
        };

        let read_res = match self.jail.read_text(rel_path) {
            Ok(r) => r,
            Err(err) if err.code == ErrorCode::NotFound => {
                return self.remove_doc_unlocked(rel_path);
            }
            Err(err) => return Err(err),
        };
        let actual_entry = VaultFileEntry {
            rel_path: rel_path.to_string(),
            size: read_res.size,
            mtime_ns: read_res.mtime_ns,
        };
        let model_id = self.embedder.model_id();
        let parsed_doc = parse_vault_document(
            &actual_entry,
            kind,
            &read_res.content,
            &read_res.content_hash,
            model_id,
        )?;

        let prev = self.state_arc();
        let embedder_enabled = self.embedder.is_enabled();
        let embed_dim = self.embedder.dim();

        let prev_was_active = prev
            .cached_docs
            .get(rel_path)
            .is_some_and(|d| !d.is_generated);

        // Fast path: non-generated doc whose existing chunk count is unchanged, or brand new non-generated doc.
        let prev_doc_idx = prev.path_to_doc_idx.get(rel_path).copied();
        let same_chunk_count = prev_doc_idx.is_some_and(|idx| {
            let d = &prev.docs[idx];
            !parsed_doc.is_generated && (d.chunk_end - d.chunk_start) == parsed_doc.chunks.len()
        });

        if (!parsed_doc.is_generated && (same_chunk_count || prev_doc_idx.is_none()))
            || (parsed_doc.is_generated && !prev_was_active)
        {
            return self.apply_single_doc_fast(
                prev,
                parsed_doc,
                prev_doc_idx,
                embedder_enabled,
                embed_dim,
            );
        }

        let mut new_cached_docs = prev.cached_docs.clone();
        new_cached_docs.insert(rel_path.to_string(), parsed_doc);

        let mut reusable_vecs = collect_reusable_vecs(&prev, model_id, embed_dim, embedder_enabled);
        let merkle_history = prev.merkle_history.clone();
        let image_files = prev.image_files.clone();
        self.rebuild_and_swap_state(RebuildInputs {
            new_cached_docs,
            image_files,
            reusable_vecs: &mut reusable_vecs,
            merkle_history,
            reused_files: prev.cached_docs.len().saturating_sub(1),
            reparsed_files: 1,
            files_removed: false,
            images_changed: false,
            prev_docs_hydrated: prev.docs_hydrated,
            prev_merkle_hydrated: prev.merkle_hydrated,
            prev_vectors_hydrated: prev.vectors_hydrated,
            prev_slab_len: prev.vector_slab.len(),
        })
    }

    /// Incrementally removes a deleted vault document from the in-memory and persisted index
    /// without walking the entire vault.
    pub fn remove_doc(&self, rel_path: &str) -> VaultResult<()> {
        let _refresh_guard = self
            .refresh_lock
            .lock()
            .map_err(|_| VaultError::internal("refresh lock poisoned"))?;
        self.remove_doc_unlocked(rel_path)
    }

    fn remove_doc_unlocked(&self, rel_path: &str) -> VaultResult<()> {
        let prev = self.state_arc();
        let mut new_cached_docs = prev.cached_docs.clone();
        let removed_doc = new_cached_docs.remove(rel_path).is_some();
        let mut image_files = prev.image_files.clone();
        let prev_img_len = image_files.len();
        image_files.retain(|img| img.rel_path != rel_path);
        let images_changed = image_files.len() != prev_img_len;

        if !removed_doc && !images_changed {
            return Ok(());
        }

        let model_id = self.embedder.model_id();
        let embedder_enabled = self.embedder.is_enabled();
        let embed_dim = self.embedder.dim();
        let mut reusable_vecs = collect_reusable_vecs(&prev, model_id, embed_dim, embedder_enabled);
        let reused_files = new_cached_docs.len();
        self.rebuild_and_swap_state(RebuildInputs {
            new_cached_docs,
            image_files,
            reusable_vecs: &mut reusable_vecs,
            merkle_history: prev.merkle_history.clone(),
            reused_files,
            reparsed_files: 0,
            files_removed: removed_doc,
            images_changed,
            prev_docs_hydrated: prev.docs_hydrated,
            prev_merkle_hydrated: prev.merkle_hydrated,
            prev_vectors_hydrated: prev.vectors_hydrated,
            prev_slab_len: prev.vector_slab.len(),
        })
    }

    fn apply_single_doc_fast(
        &self,
        prev: Arc<VaultIndexState>,
        cdoc: CachedParsedDoc,
        prev_doc_idx: Option<usize>,
        embedder_enabled: bool,
        embed_dim: usize,
    ) -> VaultResult<()> {
        let model_id = self.embedder.model_id();
        let mut next = (*prev).clone();
        let mut reused_chunks = 0_usize;
        let mut reembedded_chunks = 0_usize;
        let mut slab_changed = false;

        if !cdoc.is_generated {
            let mut row_vecs: Vec<(Vec<i8>, f32)> = Vec::new();
            if embedder_enabled && embed_dim > 0 {
                let mut doc_vecs = collect_reusable_vecs_for_hashes(
                    &prev,
                    &cdoc.file_merkle.embed_hashes,
                    prev_doc_idx,
                    model_id,
                    embed_dim,
                );
                let mut missing_texts = Vec::new();
                let mut missing_hashes = Vec::new();
                let mut seen_missing = FxHashSet::default();
                for (local_idx, ch) in cdoc.chunks.iter().enumerate() {
                    let eh = cdoc.file_merkle.embed_hashes[local_idx];
                    if doc_vecs.contains_key(&eh) {
                        reused_chunks += 1;
                    } else if seen_missing.insert(eh) {
                        missing_hashes.push(eh);
                        missing_texts.push(chunk_contextual_text(&cdoc, ch));
                    }
                }
                reembedded_chunks = embed_missing_into_map(
                    self.embedder.as_ref(),
                    &missing_hashes,
                    &missing_texts,
                    &mut doc_vecs,
                )?;
                row_vecs.reserve(cdoc.file_merkle.embed_hashes.len());
                for eh in &cdoc.file_merkle.embed_hashes {
                    let pair = doc_vecs.get(eh).cloned().ok_or_else(|| {
                        VaultError::internal("missing quantized vector after single-doc embed")
                    })?;
                    row_vecs.push(pair);
                }
            }

            if let Some(doc_idx) = prev_doc_idx {
                let doc_id = doc_idx as u32;
                let chunk_start = next.docs[doc_idx].chunk_start;
                for (local_idx, ch) in cdoc.chunks.iter().enumerate() {
                    let chunk_id = (chunk_start + local_idx) as u32;
                    next.chunks[chunk_start + local_idx] = IndexedChunkRecord {
                        chunk_id,
                        doc_id,
                        heading_path: ch.heading_path.clone(),
                        start_line: ch.start_line,
                        end_line: ch.end_line,
                        raw_text: ch.raw_text.clone(),
                        contextual_text: String::new(),
                    };
                    if embedder_enabled && embed_dim > 0 && next.vector_slab.dim == embed_dim {
                        let (ref row_i8, scale) = row_vecs[local_idx];
                        let eh = cdoc.file_merkle.embed_hashes[local_idx];
                        let row_off = (chunk_start + local_idx) * embed_dim;
                        if next.vector_slab.embed_hashes[chunk_start + local_idx] != eh {
                            next.vector_slab.data[row_off..row_off + embed_dim]
                                .copy_from_slice(row_i8);
                            next.vector_slab.scales[chunk_start + local_idx] = scale;
                            next.vector_slab.embed_hashes[chunk_start + local_idx] = eh;
                            slab_changed = true;
                        }
                    }
                }
                if slab_changed {
                    next.vector_slab.rebuild_binary_codes();
                }
                next.docs[doc_idx] = IndexedDocRecord {
                    doc_id,
                    rel_path: cdoc.rel_path.clone(),
                    kind: cdoc.kind,
                    title: cdoc.title.clone(),
                    aliases: cdoc.aliases.clone(),
                    tags: cdoc.tags.clone(),
                    frontmatter: cdoc.frontmatter.clone(),
                    tasks: cdoc.tasks.clone(),
                    headings: cdoc.headings.clone(),
                    blocks: cdoc.blocks.clone(),
                    size: cdoc.size,
                    mtime_ns: cdoc.mtime_ns,
                    content_hash: cdoc.content_hash.clone(),
                    bloom: cdoc.bloom.clone(),
                    chunk_start,
                    chunk_end: chunk_start + cdoc.chunks.len(),
                };
                let chunk_end = next.docs[doc_idx].chunk_end;
                let doc_ref = &next.docs[doc_idx];
                next.bm25.upsert_doc_chunks(
                    doc_id,
                    next.chunks[chunk_start..chunk_end]
                        .iter()
                        .map(|c| IndexedChunkInput {
                            chunk_id: c.chunk_id,
                            doc_id,
                            title: &doc_ref.title,
                            aliases: &doc_ref.aliases,
                            heading_path: &c.heading_path,
                            tags: &doc_ref.tags,
                            body: &c.raw_text,
                        }),
                );
            } else {
                let doc_idx = next.docs.len();
                let doc_id = doc_idx as u32;
                let chunk_start = next.chunks.len();
                for (local_idx, ch) in cdoc.chunks.iter().enumerate() {
                    let chunk_id = next.chunks.len() as u32;
                    next.chunks.push(IndexedChunkRecord {
                        chunk_id,
                        doc_id,
                        heading_path: ch.heading_path.clone(),
                        start_line: ch.start_line,
                        end_line: ch.end_line,
                        raw_text: ch.raw_text.clone(),
                        contextual_text: String::new(),
                    });
                    if embedder_enabled && embed_dim > 0 {
                        if next.vector_slab.dim != embed_dim {
                            next.vector_slab = VectorSlab::new(model_id, embed_dim);
                        }
                        let (ref row_i8, scale) = row_vecs[local_idx];
                        let eh = cdoc.file_merkle.embed_hashes[local_idx];
                        next.vector_slab.push_quantized(row_i8, scale, eh)?;
                        slab_changed = true;
                    }
                }
                let chunk_end = next.chunks.len();
                next.path_to_doc_idx.insert(cdoc.rel_path.clone(), doc_idx);
                next.docs.push(IndexedDocRecord {
                    doc_id,
                    rel_path: cdoc.rel_path.clone(),
                    kind: cdoc.kind,
                    title: cdoc.title.clone(),
                    aliases: cdoc.aliases.clone(),
                    tags: cdoc.tags.clone(),
                    frontmatter: cdoc.frontmatter.clone(),
                    tasks: cdoc.tasks.clone(),
                    headings: cdoc.headings.clone(),
                    blocks: cdoc.blocks.clone(),
                    size: cdoc.size,
                    mtime_ns: cdoc.mtime_ns,
                    content_hash: cdoc.content_hash.clone(),
                    bloom: cdoc.bloom.clone(),
                    chunk_start,
                    chunk_end,
                });
                let doc_ref = &next.docs[doc_idx];
                next.bm25.upsert_doc_chunks(
                    doc_id,
                    next.chunks[chunk_start..chunk_end]
                        .iter()
                        .map(|c| IndexedChunkInput {
                            chunk_id: c.chunk_id,
                            doc_id,
                            title: &doc_ref.title,
                            aliases: &doc_ref.aliases,
                            heading_path: &c.heading_path,
                            tags: &doc_ref.tags,
                            body: &c.raw_text,
                        }),
                );
            }

            let total_chunks = next.chunks.len();
            reused_chunks += total_chunks.saturating_sub(cdoc.chunks.len());
        }

        next.cached_docs.insert(cdoc.rel_path.clone(), cdoc);

        let graph_inputs: Vec<GraphDocInput> = next
            .docs
            .iter()
            .filter_map(|d| next.cached_docs.get(&d.rel_path))
            .map(|c| GraphDocInput {
                rel_path: c.rel_path.clone(),
                kind: c.kind,
                aliases: c.aliases.clone(),
                tags: c.tags.clone(),
                outlinks: c.links.clone(),
            })
            .collect();
        let attachment_paths: Vec<String> = next
            .image_files
            .iter()
            .map(|e| e.rel_path.clone())
            .collect();
        next.graph = VaultGraph::build_with_attachments(&graph_inputs, &attachment_paths);

        let mut merkle_files: BTreeMap<String, FileMerkleMeta> = BTreeMap::new();
        for cdoc_entry in next.cached_docs.values() {
            if !cdoc_entry.is_generated {
                merkle_files.insert(cdoc_entry.rel_path.clone(), cdoc_entry.file_merkle.clone());
            }
        }
        let now_ns = Timestamp::now().as_nanosecond();
        let snapshot = build_merkle_snapshot(merkle_files, now_ns);
        let root_changed = next
            .merkle_history
            .latest()
            .is_none_or(|prev_snap| prev_snap.root_hash != snapshot.root_hash);
        if root_changed {
            next.merkle_history.push(snapshot);
        }

        let refresh_stats = RefreshStats {
            reused_files: next.cached_docs.len().saturating_sub(1),
            reparsed_files: 1,
            reused_chunks,
            reembedded_chunks,
        };
        let merkle_hydrated_before = next.merkle_hydrated;
        let vectors_hydrated_before = next.vectors_hydrated;
        next.docs_hydrated = true;
        next.merkle_hydrated = true;
        if embedder_enabled && embed_dim > 0 {
            next.vectors_hydrated = true;
        }

        let arc_next = Arc::new(next);
        self.persist_changed_caches(
            &arc_next,
            true,
            !merkle_hydrated_before || root_changed,
            embedder_enabled
                && embed_dim > 0
                && (!vectors_hydrated_before || slab_changed || reembedded_chunks > 0),
        )?;

        {
            let mut guard = self
                .state
                .write()
                .map_err(|_| VaultError::internal("index state write lock poisoned"))?;
            *guard = arc_next;
        }
        self.set_last_refresh_stats(refresh_stats);
        Ok(())
    }

    fn refresh_internal(&self, reconcile_projections: bool) -> VaultResult<()> {
        let _refresh_guard = self
            .refresh_lock
            .lock()
            .map_err(|_| VaultError::internal("refresh lock poisoned"))?;

        if reconcile_projections && !self.jail.is_read_only() && self.enable_projections {
            self.reconcile_projection_checkboxes()?;
        }
        self.refresh_unlocked_from_walk()
    }

    fn refresh_unlocked_from_walk(&self) -> VaultResult<()> {
        let walked = self.jail.walk_vault_files()?;
        let model_id = self.embedder.model_id();
        let embedder_enabled = self.embedder.is_enabled();
        let embed_dim = self.embedder.dim();

        // Snapshot reusable state without holding the lock across disk reads & embedding.
        let prev = self.state_arc();

        let mut reused_files = 0_usize;
        let mut reparsed_files = 0_usize;
        let mut reused_paths: FxHashSet<String> = FxHashSet::default();
        let mut reparsed_docs: Vec<(String, CachedParsedDoc)> = Vec::new();
        let mut image_files: Vec<VaultFileEntry> = Vec::new();

        for entry in walked {
            let lower = entry.rel_path.to_lowercase();
            if is_binary_media_ext(&lower) {
                image_files.push(entry);
                continue;
            }

            let Some(kind) = classify_text_doc_kind(&lower) else {
                continue;
            };

            if let Some(cached) = prev.cached_docs.get(&entry.rel_path)
                && cached.kind == kind
                && cached.size == entry.size
                && cached.mtime_ns == entry.mtime_ns
            {
                reused_files += 1;
                reused_paths.insert(entry.rel_path);
                continue;
            }

            let read_res = match self.jail.read_text(&entry.rel_path) {
                Ok(r) => r,
                Err(err) => {
                    eprintln!("Skipping unreadable vault file '{}': {err}", entry.rel_path);
                    continue;
                }
            };
            let actual_entry = VaultFileEntry {
                rel_path: entry.rel_path.clone(),
                size: read_res.size,
                mtime_ns: read_res.mtime_ns,
            };

            let parsed_doc = match parse_vault_document(
                &actual_entry,
                kind,
                &read_res.content,
                &read_res.content_hash,
                model_id,
            ) {
                Ok(doc) => doc,
                Err(err) => {
                    eprintln!(
                        "Skipping unparseable vault file '{}': {err}",
                        entry.rel_path
                    );
                    continue;
                }
            };

            reparsed_files += 1;
            reparsed_docs.push((entry.rel_path, parsed_doc));
        }

        let images_changed = prev.image_files != image_files;
        let files_removed = if reparsed_files == 0 {
            reused_paths.len() != prev.cached_docs.len()
        } else {
            prev.cached_docs
                .keys()
                .any(|p| !reused_paths.contains(p) && !reparsed_docs.iter().any(|(rp, _)| rp == p))
        };

        let vectors_ready = !embedder_enabled
            || embed_dim == 0
            || (prev.vectors_hydrated
                && prev.vector_slab.dim == embed_dim
                && prev.vector_slab.model_id == model_id);

        if prev.index_built
            && reparsed_files == 0
            && !files_removed
            && !images_changed
            && prev.docs_hydrated
            && prev.merkle_hydrated
            && vectors_ready
        {
            let reused_chunks = if embedder_enabled && embed_dim > 0 {
                prev.chunks.len()
            } else {
                0
            };
            self.set_last_refresh_stats(RefreshStats {
                reused_files,
                reparsed_files: 0,
                reused_chunks,
                reembedded_chunks: 0,
            });
            return Ok(());
        }

        let mut new_cached_docs: FxHashMap<String, CachedParsedDoc> =
            FxHashMap::with_capacity_and_hasher(
                reused_paths.len() + reparsed_docs.len(),
                Default::default(),
            );
        for path in reused_paths {
            if let Some(cached) = prev.cached_docs.get(&path) {
                new_cached_docs.insert(path, cached.clone());
            }
        }
        for (path, doc) in reparsed_docs {
            new_cached_docs.insert(path, doc);
        }

        let mut reusable_vecs = collect_reusable_vecs(&prev, model_id, embed_dim, embedder_enabled);

        self.rebuild_and_swap_state(RebuildInputs {
            new_cached_docs,
            image_files,
            reusable_vecs: &mut reusable_vecs,
            merkle_history: prev.merkle_history.clone(),
            reused_files,
            reparsed_files,
            files_removed,
            images_changed,
            prev_docs_hydrated: prev.docs_hydrated,
            prev_merkle_hydrated: prev.merkle_hydrated,
            prev_vectors_hydrated: prev.vectors_hydrated,
            prev_slab_len: prev.vector_slab.len(),
        })
    }

    fn rebuild_and_swap_state(&self, inputs: RebuildInputs<'_>) -> VaultResult<()> {
        let model_id = self.embedder.model_id();
        let embedder_enabled = self.embedder.is_enabled();
        let embed_dim = self.embedder.dim();

        let mut ordered_docs: Vec<CachedParsedDoc> = inputs
            .new_cached_docs
            .values()
            .filter(|d| !d.is_generated)
            .cloned()
            .collect();
        ordered_docs.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));

        let mut docs: Vec<IndexedDocRecord> = Vec::with_capacity(ordered_docs.len());
        let mut path_to_doc_idx: FxHashMap<String, usize> =
            FxHashMap::with_capacity_and_hasher(ordered_docs.len(), Default::default());
        let mut chunks: Vec<IndexedChunkRecord> = Vec::new();
        let mut graph_inputs: Vec<GraphDocInput> = Vec::with_capacity(ordered_docs.len());
        let mut merkle_files: BTreeMap<String, FileMerkleMeta> = BTreeMap::new();
        let mut chunk_embed_hashes: Vec<[u8; 32]> = Vec::new();
        let mut missing_texts: Vec<String> = Vec::new();
        let mut missing_hashes: Vec<[u8; 32]> = Vec::new();
        let mut seen_missing: FxHashSet<[u8; 32]> = FxHashSet::default();
        let mut reused_chunks = 0_usize;

        for (doc_idx, cdoc) in ordered_docs.iter().enumerate() {
            let doc_id = doc_idx as u32;
            let chunk_start = chunks.len();

            for (local_idx, ch) in cdoc.chunks.iter().enumerate() {
                let chunk_id = chunks.len() as u32;
                let eh = cdoc.file_merkle.embed_hashes[local_idx];
                chunk_embed_hashes.push(eh);
                if embedder_enabled && embed_dim > 0 {
                    if inputs.reusable_vecs.contains_key(&eh) {
                        reused_chunks += 1;
                    } else if seen_missing.insert(eh) {
                        missing_hashes.push(eh);
                        missing_texts.push(chunk_contextual_text(cdoc, ch));
                    }
                }
                chunks.push(IndexedChunkRecord {
                    chunk_id,
                    doc_id,
                    heading_path: ch.heading_path.clone(),
                    start_line: ch.start_line,
                    end_line: ch.end_line,
                    raw_text: ch.raw_text.clone(),
                    contextual_text: String::new(),
                });
            }

            let chunk_end = chunks.len();
            path_to_doc_idx.insert(cdoc.rel_path.clone(), doc_idx);

            docs.push(IndexedDocRecord {
                doc_id,
                rel_path: cdoc.rel_path.clone(),
                kind: cdoc.kind,
                title: cdoc.title.clone(),
                aliases: cdoc.aliases.clone(),
                tags: cdoc.tags.clone(),
                frontmatter: cdoc.frontmatter.clone(),
                tasks: cdoc.tasks.clone(),
                headings: cdoc.headings.clone(),
                blocks: cdoc.blocks.clone(),
                size: cdoc.size,
                mtime_ns: cdoc.mtime_ns,
                content_hash: cdoc.content_hash.clone(),
                bloom: cdoc.bloom.clone(),
                chunk_start,
                chunk_end,
            });

            graph_inputs.push(GraphDocInput {
                rel_path: cdoc.rel_path.clone(),
                kind: cdoc.kind,
                aliases: cdoc.aliases.clone(),
                tags: cdoc.tags.clone(),
                outlinks: cdoc.links.clone(),
            });

            merkle_files.insert(cdoc.rel_path.clone(), cdoc.file_merkle.clone());
        }

        let mut bm25 = Bm25Index::default();
        bm25.rebuild(chunks.iter().map(|c| {
            let doc = &docs[c.doc_id as usize];
            IndexedChunkInput {
                chunk_id: c.chunk_id,
                doc_id: c.doc_id,
                title: &doc.title,
                aliases: &doc.aliases,
                heading_path: &c.heading_path,
                tags: &doc.tags,
                body: &c.raw_text,
            }
        }));

        let attachment_paths: Vec<String> = inputs
            .image_files
            .iter()
            .map(|e| e.rel_path.clone())
            .collect();
        let graph = VaultGraph::build_with_attachments(&graph_inputs, &attachment_paths);

        let mut reembedded_chunks = 0_usize;
        let mut new_slab = VectorSlab::new(model_id, if embedder_enabled { embed_dim } else { 0 });

        if embedder_enabled && embed_dim > 0 {
            reembedded_chunks = embed_missing_into_map(
                self.embedder.as_ref(),
                &missing_hashes,
                &missing_texts,
                inputs.reusable_vecs,
            )?;

            new_slab.data.reserve(chunk_embed_hashes.len() * embed_dim);
            new_slab.scales.reserve(chunk_embed_hashes.len());
            new_slab.embed_hashes.reserve(chunk_embed_hashes.len());

            for &eh in &chunk_embed_hashes {
                let (row_i8, scale) = inputs.reusable_vecs.get(&eh).ok_or_else(|| {
                    VaultError::internal("missing quantized vector after incremental embed")
                })?;
                new_slab.push_quantized(row_i8, *scale, eh)?;
            }
        }

        let now_ns = Timestamp::now().as_nanosecond();
        let snapshot = build_merkle_snapshot(merkle_files, now_ns);
        let mut merkle_history = inputs.merkle_history;
        let root_changed = merkle_history
            .latest()
            .is_none_or(|prev| prev.root_hash != snapshot.root_hash);
        if root_changed {
            merkle_history.push(snapshot);
        }

        let refresh_stats = RefreshStats {
            reused_files: inputs.reused_files,
            reparsed_files: inputs.reparsed_files,
            reused_chunks,
            reembedded_chunks,
        };

        let docs_changed = !inputs.prev_docs_hydrated
            || inputs.reparsed_files > 0
            || inputs.files_removed
            || inputs.images_changed;
        let merkle_changed = !inputs.prev_merkle_hydrated || root_changed;
        let vectors_changed = embedder_enabled
            && embed_dim > 0
            && (!inputs.prev_vectors_hydrated
                || inputs.reparsed_files > 0
                || inputs.files_removed
                || reembedded_chunks > 0
                || new_slab.len() != inputs.prev_slab_len);

        let new_state = Arc::new(VaultIndexState {
            cached_docs: inputs.new_cached_docs,
            docs,
            path_to_doc_idx,
            chunks,
            bm25,
            graph,
            vector_slab: new_slab,
            image_files: inputs.image_files,
            merkle_history,
            index_built: true,
            docs_hydrated: true,
            merkle_hydrated: true,
            vectors_hydrated: embedder_enabled && embed_dim > 0 || inputs.prev_vectors_hydrated,
        });

        self.persist_changed_caches(&new_state, docs_changed, merkle_changed, vectors_changed)?;

        {
            let mut guard = self
                .state
                .write()
                .map_err(|_| VaultError::internal("index state write lock poisoned"))?;
            *guard = new_state;
        }
        self.set_last_refresh_stats(refresh_stats);
        Ok(())
    }

    fn persist_changed_caches(
        &self,
        state: &VaultIndexState,
        docs_changed: bool,
        merkle_changed: bool,
        vectors_changed: bool,
    ) -> VaultResult<()> {
        if !self.enable_cache {
            return Ok(());
        }
        let Some(ref dir) = self.cache_dir else {
            return Ok(());
        };
        if docs_changed {
            let persisted_docs: Vec<PersistedCacheDoc> = state
                .cached_docs
                .values()
                .map(PersistedCacheDoc::from)
                .collect();
            let docs_payload = PersistedDocsCache {
                schema_version: PERSISTED_INDEX_META_VERSION,
                docs: persisted_docs,
                image_files: state.image_files.clone(),
            };
            cache::save_docs_cache(dir, &docs_payload)?;
        }
        if merkle_changed {
            let merkle_payload = PersistedMerkleCache {
                schema_version: PERSISTED_INDEX_META_VERSION,
                merkle_history: state.merkle_history.clone(),
            };
            cache::save_merkle_cache(dir, &merkle_payload)?;
        }
        if vectors_changed && self.embedder.is_enabled() && self.embedder.dim() > 0 {
            cache::save_vectors_cache(dir, self.embedder.model_id(), &state.vector_slab)?;
        }
        Ok(())
    }

    pub fn jail(&self) -> &VaultJail {
        &self.jail
    }

    pub fn config(&self) -> &ObsidianConfig {
        &self.config
    }

    pub fn descriptor(&self) -> &VaultDescriptor {
        &self.descriptor
    }

    pub fn embedder(&self) -> &dyn Embedder {
        self.embedder.as_ref()
    }

    pub fn vault_hash(&self) -> String {
        let file_root = self.state_arc().file_vault_hash();
        let store_hex = self
            .store_merkle_hex
            .read()
            .unwrap_or_else(|e| e.into_inner());
        combine_vault_hash(&file_root, &store_hex)
    }

    /// Returns the pure content-file Merkle root hash (independent of `.obsp` store state),
    /// suitable for binding search and directory tree pagination cursors across background store writes.
    pub fn file_vault_hash(&self) -> String {
        self.state_arc().file_vault_hash()
    }

    /// Returns `true` if `stem_lower` maps uniquely (at most 1 document) after excluding `ignore`.
    pub fn has_unique_stem(&self, stem_lower: &str, ignore: &FxHashSet<String>) -> bool {
        self.state_arc()
            .graph
            .is_bare_key_unique(stem_lower, ignore)
    }

    pub fn last_refresh_stats(&self) -> RefreshStats {
        *self
            .last_refresh_stats
            .read()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub fn search(&self, req: &SearchRequest) -> VaultResult<SearchResponse> {
        let state = self.state_arc();
        let cursor_hash = state.file_vault_hash();
        execute_search(
            req,
            &state.docs,
            &state.chunks,
            &state.bm25,
            &state.graph,
            &state.vector_slab,
            self.embedder.as_ref(),
            &cursor_hash,
        )
    }

    pub fn stats(&self) -> VaultStats {
        let state = self.state_arc();
        let mut note_count = 0_usize;
        let mut excalidraw_count = 0_usize;
        let mut canvas_count = 0_usize;
        let mut base_count = 0_usize;
        let mut unique_tags: FxHashSet<String> = FxHashSet::default();

        for doc in &state.docs {
            match doc.kind {
                DocKind::Markdown => note_count += 1,
                DocKind::Excalidraw => excalidraw_count += 1,
                DocKind::Canvas => canvas_count += 1,
                DocKind::Base => base_count += 1,
            }
            for tag in &doc.tags {
                let norm = tag.trim().trim_start_matches('#').to_lowercase();
                if !norm.is_empty() {
                    unique_tags.insert(norm);
                }
            }
        }

        let store_hex = self
            .store_merkle_hex
            .read()
            .unwrap_or_else(|e| e.into_inner());
        VaultStats {
            vault_name: self.descriptor.name.clone(),
            vault_hash: combine_vault_hash(&state.file_vault_hash(), &store_hex),
            note_count,
            excalidraw_count,
            canvas_count,
            base_count,
            image_count: state.image_files.len(),
            chunk_count: state.chunks.len(),
            term_count: state.bm25.term_count(),
            tag_count: unique_tags.len(),
            semantic_enabled: self.embedder.is_enabled(),
            model_id: self.embedder.model_id().to_string(),
            vector_count: state.vector_slab.len(),
        }
    }

    pub fn list_tags_with_total(
        &self,
        prefix: Option<&str>,
        limit: usize,
    ) -> (Vec<TagCount>, usize) {
        let state = self.state_arc();
        let norm_prefix = prefix
            .map(|p| p.trim().trim_start_matches('#').to_lowercase())
            .filter(|p| !p.is_empty());

        let mut counts: FxHashMap<String, usize> = FxHashMap::default();
        for doc in &state.docs {
            let mut seen_in_doc: FxHashSet<String> = FxHashSet::default();
            for raw_tag in &doc.tags {
                let norm = raw_tag.trim().trim_start_matches('#').to_lowercase();
                if norm.is_empty() || !seen_in_doc.insert(norm.clone()) {
                    continue;
                }
                if let Some(ref p) = norm_prefix
                    && !norm.starts_with(p)
                {
                    continue;
                }
                *counts.entry(norm).or_insert(0) += 1;
            }
        }

        let total = counts.len();
        if limit == 0 {
            return (Vec::new(), total);
        }

        let mut out: Vec<TagCount> = counts
            .into_iter()
            .map(|(tag, count)| TagCount { tag, count })
            .collect();
        out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.tag.cmp(&b.tag)));
        out.truncate(limit);
        (out, total)
    }

    pub fn list_tags(&self, prefix: Option<&str>, limit: usize) -> Vec<TagCount> {
        self.list_tags_with_total(prefix, limit).0
    }

    pub fn list_properties_with_total(&self, limit: usize) -> (Vec<PropertySchemaEntry>, usize) {
        let state = self.state_arc();
        let mut props: FxHashMap<String, (usize, BTreeSet<String>)> = FxHashMap::default();

        for doc in &state.docs {
            let Some(fm) = doc.frontmatter.as_ref() else {
                continue;
            };
            for (k, v) in fm {
                let entry = props
                    .entry(k.clone())
                    .or_insert_with(|| (0, BTreeSet::new()));
                entry.0 += 1;
                entry.1.insert(json_value_type_name(v).to_string());
            }
        }

        let total = props.len();
        if limit == 0 {
            return (Vec::new(), total);
        }

        let mut out: Vec<PropertySchemaEntry> = props
            .into_iter()
            .map(|(name, (count, types))| PropertySchemaEntry {
                name,
                count,
                value_types: types.into_iter().collect(),
            })
            .collect();
        out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
        out.truncate(limit);
        (out, total)
    }

    pub fn list_properties(&self, limit: usize) -> Vec<PropertySchemaEntry> {
        self.list_properties_with_total(limit).0
    }

    pub fn recent_files_with_total(
        &self,
        folder: Option<&str>,
        limit: usize,
    ) -> (Vec<RecentFileInfo>, usize) {
        let state = self.state_arc();
        let norm_folder = folder
            .map(|f| f.trim().replace('\\', "/").trim_matches('/').to_string())
            .filter(|f| !f.is_empty());

        let mut items: Vec<RecentFileInfo> = state
            .docs
            .iter()
            .filter(|doc| match norm_folder.as_deref() {
                Some(f) => doc.rel_path == f || doc.rel_path.starts_with(&format!("{f}/")),
                None => true,
            })
            .map(|doc| RecentFileInfo {
                rel_path: doc.rel_path.clone(),
                doc_kind: doc.kind,
                title: doc.title.clone(),
                size: doc.size,
                mtime_ns: doc.mtime_ns,
                tags: doc.tags.clone(),
            })
            .collect();

        let total = items.len();
        if limit == 0 {
            return (Vec::new(), total);
        }

        items.sort_by(|a, b| {
            b.mtime_ns
                .cmp(&a.mtime_ns)
                .then_with(|| a.rel_path.cmp(&b.rel_path))
        });
        items.truncate(limit);
        (items, total)
    }

    pub fn recent_files(&self, folder: Option<&str>, limit: usize) -> Vec<RecentFileInfo> {
        self.recent_files_with_total(folder, limit).0
    }

    pub fn all_doc_paths(&self) -> Vec<String> {
        let mut paths: Vec<String> = self
            .state_arc()
            .docs
            .iter()
            .map(|d| d.rel_path.clone())
            .collect();
        paths.sort();
        paths
    }

    /// Computes a structural Merkle diff against `since_hash` (or the previous snapshot when `None`).
    pub fn diff_since(&self, since_hash: Option<&str>) -> VaultResult<MerkleDiffReport> {
        let state = self.state_arc();
        let latest = state
            .merkle_history
            .latest()
            .ok_or_else(|| VaultError::internal("no merkle snapshot available"))?;

        match since_hash.map(str::trim).filter(|s| !s.is_empty()) {
            Some(prefix) => state
                .merkle_history
                .diff_since_prefix(prefix)
                .ok_or_else(|| {
                    VaultError::not_found(format!(
                        "no merkle snapshot found matching prefix '{prefix}'"
                    ))
                }),
            None => match state.merkle_history.previous_root_hex() {
                Some(prev_hex) => state
                    .merkle_history
                    .diff_since_prefix(prev_hex)
                    .ok_or_else(|| VaultError::internal("previous merkle snapshot missing")),
                None => Ok(MerkleDiffReport {
                    since_hash: latest.root_hex.clone(),
                    current_hash: latest.root_hex.clone(),
                    unchanged_files: latest.files.len(),
                    added_files: Vec::new(),
                    modified_files: Vec::new(),
                    deleted_files: Vec::new(),
                }),
            },
        }
    }

    pub fn get_doc(&self, rel_path: &str) -> Option<IndexedDocRecord> {
        let state = self.state_arc();
        state
            .path_to_doc_idx
            .get(rel_path)
            .and_then(|&idx| state.docs.get(idx).cloned())
    }

    pub fn backlinks(&self, rel_path: &str) -> VaultResult<Vec<GraphBacklink>> {
        self.state_arc().graph.backlinks(rel_path)
    }

    pub fn outlinks(&self, rel_path: &str) -> VaultResult<Vec<GraphOutlink>> {
        self.state_arc().graph.outlinks(rel_path)
    }

    pub fn neighborhood(
        &self,
        rel_path: &str,
        hops: usize,
        limit: usize,
    ) -> VaultResult<GraphNeighborhood> {
        self.state_arc().graph.neighborhood(rel_path, hops, limit)
    }

    pub fn orphans(&self) -> Vec<String> {
        self.state_arc().graph.orphans()
    }

    pub fn hubs(&self, limit: usize) -> Vec<HubEntry> {
        self.state_arc().graph.hubs(limit)
    }

    pub fn hubs_with_total(&self, limit: usize) -> (Vec<HubEntry>, usize) {
        self.state_arc().graph.hubs_with_total(limit)
    }

    pub fn unresolved(&self) -> Vec<UnresolvedLink> {
        self.state_arc().graph.unresolved()
    }

    pub fn attachment_embedders(&self, rel_path: &str) -> Vec<String> {
        self.state_arc().graph.attachment_embedders(rel_path)
    }

    pub fn shortest_path(&self, from: &str, to: &str) -> VaultResult<Option<Vec<String>>> {
        self.state_arc().graph.shortest_path(from, to)
    }

    pub fn base_records(&self) -> Vec<BaseNoteRecord> {
        let state = self.state_arc();
        state
            .docs
            .iter()
            .map(|doc| {
                let name = doc
                    .rel_path
                    .rsplit('/')
                    .next()
                    .unwrap_or(&doc.rel_path)
                    .to_string();
                let (basename, ext) = match name.rsplit_once('.') {
                    Some((stem, e)) if !stem.is_empty() => (stem.to_string(), e.to_string()),
                    _ => (name.clone(), String::new()),
                };
                let folder = doc
                    .rel_path
                    .rsplit_once('/')
                    .map(|(f, _)| f.to_string())
                    .unwrap_or_default();

                let links = state
                    .graph
                    .outlinks(&doc.rel_path)
                    .map(|ols| {
                        ols.into_iter()
                            .map(|ol| ol.resolved_path.unwrap_or(ol.raw_target))
                            .collect()
                    })
                    .unwrap_or_default();
                let backlinks = state
                    .graph
                    .backlinks(&doc.rel_path)
                    .map(|bls| bls.into_iter().map(|bl| bl.source_path).collect())
                    .unwrap_or_default();

                BaseNoteRecord {
                    rel_path: doc.rel_path.clone(),
                    name,
                    basename,
                    folder,
                    ext,
                    size: doc.size,
                    mtime_ns: doc.mtime_ns,
                    tags: doc.tags.clone(),
                    links,
                    backlinks,
                    frontmatter: doc.frontmatter.clone().unwrap_or_default(),
                }
            })
            .collect()
    }

    pub fn image_files(&self) -> Vec<VaultFileEntry> {
        self.state_arc().image_files.clone()
    }

    pub fn store_notify(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.store_notify)
    }

    pub fn store_degraded(&self) -> Option<String> {
        self.store_degraded
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn ensure_store_healthy(&self) -> VaultResult<()> {
        if let Some(diag) = self.store_degraded() {
            return Err(VaultError::conflict(format!(
                "OBSP store is in degraded read-only mode due to corrupt backing file ({diag}); restore or repair .obsidian-mcp/store.obsp"
            )));
        }
        Ok(())
    }

    fn has_external_store_change(
        &self,
        disk_fp: Option<ObspFingerprint>,
        cached_fp: Option<ObspFingerprint>,
    ) -> VaultResult<bool> {
        #[cfg(not(unix))]
        if disk_fp == cached_fp && disk_fp.is_some() {
            let disk_trailer = self.jail.obsp_trailer_merkle()?;
            let cached_trailer = *self
                .store_trailer_hash
                .read()
                .map_err(|_| VaultError::internal("store trailer hash lock poisoned"))?;
            return Ok(disk_trailer != cached_trailer);
        }
        Ok(disk_fp != cached_fp)
    }

    fn update_cached_store_metadata(&self, disk_fp: Option<ObspFingerprint>) {
        if let Ok(mut fp_guard) = self.store_fingerprint.write() {
            *fp_guard = disk_fp;
        }
        #[cfg(not(unix))]
        {
            let trailer = if disk_fp.is_some() {
                self.jail.obsp_trailer_merkle().ok().flatten()
            } else {
                None
            };
            if let Ok(mut tr_guard) = self.store_trailer_hash.write() {
                *tr_guard = trailer;
            }
        }
    }

    fn reload_store_if_external_change_locked(&self, staged: &mut VaultStore) -> VaultResult<bool> {
        let disk_fp = self.jail.obsp_file_fingerprint()?;
        let cached_fp = *self
            .store_fingerprint
            .read()
            .map_err(|_| VaultError::internal("store fingerprint lock poisoned"))?;
        if self.has_external_store_change(disk_fp, cached_fp)? {
            if disk_fp.is_none() && !staged.is_empty() && cached_fp.is_some() {
                eprintln!(
                    "[obsidian-mcp] warning: .obsidian-mcp/store.obsp is missing on disk while in-memory store is non-empty; preserving in-memory store"
                );
                return Ok(false);
            }
            let reloaded = VaultStore::open(&self.jail)?;
            *staged = reloaded;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn enable_projections(&self) -> bool {
        self.enable_projections
    }

    pub fn with_store<T>(&self, f: impl FnOnce(&VaultStore) -> VaultResult<T>) -> VaultResult<T> {
        self.ensure_store_healthy()?;
        let store = self
            .store
            .read()
            .map_err(|_| VaultError::internal("store read lock poisoned"))?;
        f(&store)
    }

    pub fn mutate_store<T>(
        &self,
        f: impl FnOnce(&mut VaultStore, &VaultJail) -> VaultResult<T>,
    ) -> VaultResult<T> {
        self.mutate_store_with_written(false, f).map(|(res, _)| res)
    }

    fn mutate_store_with_written<T>(
        &self,
        force_projections: bool,
        f: impl FnOnce(&mut VaultStore, &VaultJail) -> VaultResult<T>,
    ) -> VaultResult<(T, Vec<String>)> {
        if self.jail.is_read_only() {
            return Err(VaultError::read_only("vault is open in read-only mode"));
        }
        self.ensure_store_healthy()?;

        let _flock = self.jail.lock_store_exclusive()?;
        let (result, proj_res) = {
            let mut store = self
                .store
                .write()
                .map_err(|_| VaultError::internal("store write lock poisoned"))?;
            let mut staged = store.clone();
            let reloaded = self.reload_store_if_external_change_locked(&mut staged)?;

            if !staged.is_empty() && (self.enable_projections || force_projections) {
                let _ = reconcile_checkboxes_into_store(&self.jail, &mut staged)?;
            }

            let result = f(&mut staged, &self.jail)?;
            let committed = if staged.is_dirty() {
                staged.commit(&self.jail)?
            } else {
                false
            };

            let proj_res = if committed || reloaded {
                let disk_fp = self.jail.obsp_file_fingerprint().ok().flatten();
                self.update_cached_store_metadata(disk_fp);
                let next_hex = if staged.is_empty() {
                    String::new()
                } else {
                    staged.merkle_hex()
                };
                *store = staged;
                self.set_store_merkle_hex(next_hex)?;
                if committed && (self.enable_projections || force_projections) {
                    sync_store_projections(&self.jail, &store)
                } else {
                    Ok(Vec::new())
                }
            } else {
                Ok(Vec::new())
            };
            (result, proj_res)
        };

        let written_files = proj_res?;
        Ok((result, written_files))
    }

    pub fn compact_store(&self) -> VaultResult<()> {
        if self.jail.is_read_only() {
            return Err(VaultError::read_only("vault is open in read-only mode"));
        }
        self.ensure_store_healthy()?;

        let _flock = self.jail.lock_store_exclusive()?;
        {
            let mut store = self
                .store
                .write()
                .map_err(|_| VaultError::internal("store write lock poisoned"))?;
            let mut staged = store.clone();
            let _ = self.reload_store_if_external_change_locked(&mut staged)?;
            if !staged.is_empty() && self.enable_projections {
                let _ = reconcile_checkboxes_into_store(&self.jail, &mut staged)?;
            }
            staged.compact(&self.jail)?;
            let disk_fp = self.jail.obsp_file_fingerprint().ok().flatten();
            self.update_cached_store_metadata(disk_fp);
            let next_hex = if staged.is_empty() {
                String::new()
            } else {
                staged.merkle_hex()
            };
            *store = staged;
            self.set_store_merkle_hex(next_hex)?;
            if self.enable_projections {
                sync_store_projections(&self.jail, &store).map(|_| ())
            } else {
                Ok(())
            }
        }
    }

    /// Reconcile `[ ]` / `[x]` task checkboxes toggled in non-stale `obsidian-mcp-generated: true`
    /// Markdown projections (`Spaces/_dashboard.md`, `_board.md`) back into `.obsp`.
    pub fn reconcile_projection_checkboxes(&self) -> VaultResult<usize> {
        self.reconcile_projection_checkboxes_inner(false)
            .map(|(count, _)| count)
    }

    fn reconcile_projection_checkboxes_inner(
        &self,
        force: bool,
    ) -> VaultResult<(usize, Vec<String>)> {
        if self.jail.is_read_only() || (!force && !self.enable_projections) {
            return Ok((0, Vec::new()));
        }
        if self.store_degraded().is_some() {
            return Ok((0, Vec::new()));
        }

        let _flock = self.jail.lock_store_exclusive()?;
        let (reconciled, proj_res) = {
            let mut store = self
                .store
                .write()
                .map_err(|_| VaultError::internal("store write lock poisoned"))?;
            let disk_fp = self.jail.obsp_file_fingerprint()?;
            let cached_fp = *self
                .store_fingerprint
                .read()
                .map_err(|_| VaultError::internal("store fingerprint lock poisoned"))?;
            let reloaded = if self.has_external_store_change(disk_fp, cached_fp)? {
                if disk_fp.is_none() && !store.is_empty() && cached_fp.is_some() {
                    eprintln!(
                        "[obsidian-mcp] warning: .obsidian-mcp/store.obsp is missing on disk while in-memory store is non-empty; preserving in-memory store"
                    );
                    false
                } else {
                    *store = VaultStore::open(&self.jail)?;
                    self.update_cached_store_metadata(disk_fp);
                    true
                }
            } else {
                false
            };

            let changes = if store.is_empty() {
                BTreeMap::new()
            } else {
                collect_pending_checkbox_reconciliations(&self.jail, &store)
            };
            if changes.is_empty() {
                if reloaded {
                    let next_hex = if store.is_empty() {
                        String::new()
                    } else {
                        store.merkle_hex()
                    };
                    self.set_store_merkle_hex(next_hex)?;
                }
                (0, Ok(Vec::new()))
            } else {
                let mut staged = store.clone();
                let reconciled = apply_checkbox_reconciliations(&mut staged, changes)?;
                if reconciled == 0 {
                    if reloaded {
                        let next_hex = if store.is_empty() {
                            String::new()
                        } else {
                            store.merkle_hex()
                        };
                        self.set_store_merkle_hex(next_hex)?;
                    }
                    (0, Ok(Vec::new()))
                } else {
                    let committed = if staged.is_dirty() {
                        staged.commit(&self.jail)?
                    } else {
                        false
                    };
                    let proj_res = if committed || reloaded {
                        let disk_fp = self.jail.obsp_file_fingerprint().ok().flatten();
                        self.update_cached_store_metadata(disk_fp);
                        let next_hex = if staged.is_empty() {
                            String::new()
                        } else {
                            staged.merkle_hex()
                        };
                        *store = staged;
                        self.set_store_merkle_hex(next_hex)?;
                        if committed && (self.enable_projections || force) {
                            sync_store_projections(&self.jail, &store)
                        } else {
                            Ok(Vec::new())
                        }
                    } else {
                        Ok(Vec::new())
                    };
                    (reconciled, proj_res)
                }
            }
        };

        let written_files = proj_res?;
        Ok((reconciled, written_files))
    }

    /// Reconcile any Obsidian checkbox changes and write missing/changed
    /// Markdown & Canvas projection files to `Spaces/`.
    pub fn sync_projections(&self) -> VaultResult<ProjectionSyncReport> {
        if self.jail.is_read_only() {
            return Err(VaultError::read_only("vault is open in read-only mode"));
        }
        self.ensure_store_healthy()?;

        let _flock = self.jail.lock_store_exclusive()?;
        let (reconciled_tasks, proj_res) = {
            let mut store = self
                .store
                .write()
                .map_err(|_| VaultError::internal("store write lock poisoned"))?;
            let mut staged = store.clone();
            let reloaded = self.reload_store_if_external_change_locked(&mut staged)?;

            let reconciled_tasks = if staged.is_empty() {
                0
            } else {
                reconcile_checkboxes_into_store(&self.jail, &mut staged)?
            };
            let committed = if staged.is_dirty() {
                staged.commit(&self.jail)?
            } else {
                false
            };
            if committed || reloaded {
                let disk_fp = self.jail.obsp_file_fingerprint().ok().flatten();
                self.update_cached_store_metadata(disk_fp);
                let next_hex = if staged.is_empty() {
                    String::new()
                } else {
                    staged.merkle_hex()
                };
                *store = staged;
                self.set_store_merkle_hex(next_hex)?;
            }
            let proj_res = sync_store_projections(&self.jail, &store);
            (reconciled_tasks, proj_res)
        };

        let written_files = proj_res?;
        Ok(ProjectionSyncReport {
            reconciled_tasks,
            files_written: written_files.len(),
            files: written_files,
        })
    }

    /// Remove stale `_board.{md,canvas}` files and empty folders after a project moves, leaving
    /// any user-authored notes untouched and returning preserved old folder paths.
    pub fn cleanup_moved_project_projections(
        &self,
        old_entries: &[(String, String, String, String)],
    ) -> VaultResult<Vec<String>> {
        if self.jail.is_read_only() || old_entries.is_empty() {
            return Ok(Vec::new());
        }

        let _flock = self.jail.lock_store_exclusive()?;
        let store = self
            .store
            .read()
            .map_err(|_| VaultError::internal("store read lock poisoned"))?;
        let mut moved: Vec<&(String, String, String, String)> = old_entries
            .iter()
            .filter(|(pid, old_dir, _, _)| {
                store.project_dir_rel_path(pid).as_deref() != Some(old_dir.as_str())
            })
            .collect();
        // Deepest old directories first so child boards/folders prune before parent folders.
        moved.sort_by(|a, b| {
            let da = a.1.split('/').count();
            let db = b.1.split('/').count();
            db.cmp(&da).then_with(|| b.1.len().cmp(&a.1.len()))
        });

        let mut preserved = Vec::new();
        for (_pid, old_dir, old_md, old_canvas) in moved {
            let _ = self.jail.remove_generated_projection_file(old_md);
            let _ = self.jail.remove_generated_projection_file(old_canvas);
            let _ = self.jail.remove_empty_dirs_under(old_dir, "Spaces");
            if self.jail.is_dir(old_dir).unwrap_or(false) && !preserved.contains(old_dir) {
                preserved.push(old_dir.clone());
            }
        }
        Ok(preserved)
    }

    /// Strictly read-only scan of `on_note_read` reminders matching `rel_paths`.
    pub fn matching_note_read_reminders(&self, rel_paths: &[String]) -> Vec<ReminderRecord> {
        if rel_paths.is_empty() {
            return Vec::new();
        }
        let now_ms = now_epoch_ms();
        let store = self.store.read().unwrap_or_else(|e| e.into_inner());
        let mut matched = Vec::new();
        let mut seen = FxHashSet::default();
        for rem in store.footer().reminders.values() {
            if rem.deleted || !reminder_is_triggerable_now(rem, now_ms) {
                continue;
            }
            if let ReminderTrigger::OnNoteRead { note_path } = &rem.trigger
                && rel_paths.iter().any(|p| p == note_path)
                && seen.insert(rem.id.clone())
            {
                matched.push(rem.clone());
            }
        }
        matched
    }

    /// Strictly read-only scan of `on_project_open` reminders matching `project_id_or_slug`.
    pub fn matching_project_open_reminders(&self, project_id_or_slug: &str) -> Vec<ReminderRecord> {
        let now_ms = now_epoch_ms();
        let store = self.store.read().unwrap_or_else(|e| e.into_inner());
        let resolved_id = store
            .get_project(project_id_or_slug, None)
            .map(|p| p.id.clone())
            .unwrap_or_else(|_| project_id_or_slug.to_string());
        let mut matched = Vec::new();
        for rem in store.footer().reminders.values() {
            if rem.deleted || !reminder_is_triggerable_now(rem, now_ms) {
                continue;
            }
            if let ReminderTrigger::OnProjectOpen { project_id } = &rem.trigger
                && (project_id == &resolved_id || project_id == project_id_or_slug)
            {
                matched.push(rem.clone());
            }
        }
        matched
    }

    pub fn trigger_reminders_for_notes(&self, rel_paths: &[String]) -> Vec<ReminderRecord> {
        if rel_paths.is_empty() {
            return Vec::new();
        }
        let now_ms = now_epoch_ms();

        let preview = {
            let store = self.store.read().unwrap_or_else(|e| e.into_inner());
            let mut matched = Vec::new();
            let mut seen = FxHashSet::default();
            for rem in store.footer().reminders.values() {
                if rem.deleted || !reminder_is_triggerable_now(rem, now_ms) {
                    continue;
                }
                if let ReminderTrigger::OnNoteRead { note_path } = &rem.trigger
                    && rel_paths.iter().any(|p| p == note_path)
                    && seen.insert(rem.id.clone())
                {
                    matched.push(rem.clone());
                }
            }
            matched
        };

        if preview.is_empty() || self.jail.is_read_only() {
            return preview;
        }

        self.mutate_store(|store, _| {
            let mut fired = Vec::new();
            let mut seen = FxHashSet::default();
            for rel_path in rel_paths {
                for rem in store.trigger_for_note(rel_path, now_ms) {
                    if seen.insert(rem.id.clone()) {
                        fired.push(rem);
                    }
                }
            }
            Ok(fired)
        })
        .unwrap_or(preview)
    }

    pub fn trigger_reminders_for_project(&self, project_id_or_slug: &str) -> Vec<ReminderRecord> {
        let now_ms = now_epoch_ms();
        let preview = {
            let store = self.store.read().unwrap_or_else(|e| e.into_inner());
            let resolved_id = store
                .get_project(project_id_or_slug, None)
                .map(|p| p.id.clone())
                .unwrap_or_else(|_| project_id_or_slug.to_string());
            let mut matched = Vec::new();
            for rem in store.footer().reminders.values() {
                if rem.deleted || !reminder_is_triggerable_now(rem, now_ms) {
                    continue;
                }
                if let ReminderTrigger::OnProjectOpen { project_id } = &rem.trigger
                    && (project_id == &resolved_id || project_id == project_id_or_slug)
                {
                    matched.push(rem.clone());
                }
            }
            matched
        };

        if preview.is_empty() || self.jail.is_read_only() {
            return preview;
        }

        self.mutate_store(|store, _| Ok(store.trigger_for_project(project_id_or_slug, now_ms)))
            .unwrap_or(preview)
    }

    pub fn next_due_reminder_at_ms(&self) -> Option<i64> {
        let store = self.store.read().unwrap_or_else(|e| e.into_inner());
        let footer = store.footer();
        footer.due_index.iter().find_map(|(fire_at_ms, id)| {
            footer
                .reminders
                .get(id)
                .filter(|r| {
                    !r.deleted
                        && matches!(r.status, ReminderStatus::Pending | ReminderStatus::Snoozed)
                })
                .map(|_| *fire_at_ms)
        })
    }

    /// Returns the earliest due reminder timestamp for `vault_name` skipping any
    /// `(vault_name, id, updated_at_ms)` keys already seen in `seen`.
    pub fn next_unseen_due_reminder_at_ms(
        &self,
        vault_name: &str,
        seen: &BTreeSet<(String, String, i64)>,
    ) -> Option<i64> {
        let store = self.store.read().unwrap_or_else(|e| e.into_inner());
        let footer = store.footer();
        footer.due_index.iter().find_map(|(fire_at_ms, id)| {
            footer
                .reminders
                .get(id)
                .filter(|r| {
                    !r.deleted
                        && matches!(r.status, ReminderStatus::Pending | ReminderStatus::Snoozed)
                        && !seen.contains(&(vault_name.to_string(), r.id.clone(), r.updated_at_ms))
                })
                .map(|_| *fire_at_ms)
        })
    }

    /// Checks whether `.obsidian-mcp/store.obsp` changed externally on disk and reloads it
    /// into the in-memory store & Merkle state when needed.
    pub fn check_external_store_or_vault_staleness(&self) -> VaultResult<bool> {
        let fast_disk_fp = self.jail.obsp_file_fingerprint()?;
        let fast_cached_fp = *self
            .store_fingerprint
            .read()
            .map_err(|_| VaultError::internal("store fingerprint lock poisoned"))?;
        if !self.has_external_store_change(fast_disk_fp, fast_cached_fp)?
            && self.store_degraded().is_none()
        {
            return Ok(false);
        }

        let _flock = self.jail.lock_store_shared().ok();
        let mut store = self
            .store
            .write()
            .map_err(|_| VaultError::internal("store write lock poisoned"))?;

        let disk_fp = self.jail.obsp_file_fingerprint()?;
        let cached_fp = *self
            .store_fingerprint
            .read()
            .map_err(|_| VaultError::internal("store fingerprint lock poisoned"))?;
        if !self.has_external_store_change(disk_fp, cached_fp)? && self.store_degraded().is_none() {
            return Ok(false);
        }

        if disk_fp.is_none() && !store.is_empty() {
            eprintln!(
                "[obsidian-mcp] warning: .obsidian-mcp/store.obsp is missing on disk while in-memory store is non-empty; preserving in-memory store"
            );
            return Ok(false);
        }

        let reloaded = VaultStore::open(&self.jail)?;
        let next_hex = if reloaded.is_empty() {
            String::new()
        } else {
            reloaded.merkle_hex()
        };
        *store = reloaded;
        self.update_cached_store_metadata(disk_fp);
        if let Ok(mut degraded_guard) = self.store_degraded.write() {
            *degraded_guard = None;
        }
        self.set_store_merkle_hex(next_hex)?;
        Ok(true)
    }

    pub fn due_reminders_snapshot(&self, now_ms: i64) -> Vec<ReminderRecord> {
        let store = self.store.read().unwrap_or_else(|e| e.into_inner());
        store.due_reminders(now_ms).into_iter().cloned().collect()
    }

    pub fn mark_reminders_fired(&self, ids: &[String], now_ms: i64) -> VaultResult<()> {
        if ids.is_empty() || self.jail.is_read_only() {
            return Ok(());
        }
        self.mutate_store(|store, _| {
            let _ = store.mark_fired(ids, now_ms)?;
            Ok(())
        })
    }

    pub fn rewrite_store_note_path(&self, from_rel: &str, to_rel: &str) -> VaultResult<bool> {
        {
            let store = self
                .store
                .read()
                .map_err(|_| VaultError::internal("store read lock poisoned"))?;
            if store.is_empty() && self.jail.obsp_file_fingerprint()?.is_none() {
                return Ok(false);
            }
        }
        self.mutate_store(|s, _| Ok(s.rewrite_note_path(from_rel, to_rel)))
    }

    pub fn rewrite_store_note_prefix(
        &self,
        from_prefix: &str,
        to_prefix: &str,
    ) -> VaultResult<usize> {
        {
            let store = self
                .store
                .read()
                .map_err(|_| VaultError::internal("store read lock poisoned"))?;
            if store.is_empty() && self.jail.obsp_file_fingerprint()?.is_none() {
                return Ok(0);
            }
        }
        self.mutate_store(|s, _| Ok(s.rewrite_note_prefix(from_prefix, to_prefix)))
    }
}

struct RebuildInputs<'a> {
    new_cached_docs: FxHashMap<String, CachedParsedDoc>,
    image_files: Vec<VaultFileEntry>,
    reusable_vecs: &'a mut FxHashMap<[u8; 32], (Vec<i8>, f32)>,
    merkle_history: MerkleHistory,
    reused_files: usize,
    reparsed_files: usize,
    files_removed: bool,
    images_changed: bool,
    prev_docs_hydrated: bool,
    prev_merkle_hydrated: bool,
    prev_vectors_hydrated: bool,
    prev_slab_len: usize,
}

fn collect_reusable_vecs_for_hashes(
    state: &VaultIndexState,
    embed_hashes: &[[u8; 32]],
    prev_doc_idx: Option<usize>,
    model_id: &str,
    embed_dim: usize,
) -> FxHashMap<[u8; 32], (Vec<i8>, f32)> {
    let mut vec_map: FxHashMap<[u8; 32], (Vec<i8>, f32)> = FxHashMap::default();
    if embed_hashes.is_empty()
        || state.vector_slab.dim != embed_dim
        || state.vector_slab.model_id != model_id
    {
        return vec_map;
    }

    let needed: FxHashSet<[u8; 32]> = embed_hashes.iter().copied().collect();
    vec_map.reserve(needed.len());

    if let Some(doc_idx) = prev_doc_idx {
        let d = &state.docs[doc_idx];
        for idx in d.chunk_start..d.chunk_end {
            if let Some(&eh) = state.vector_slab.embed_hashes.get(idx)
                && needed.contains(&eh)
                && !vec_map.contains_key(&eh)
                && let Some(row) = state.vector_slab.row_i8(idx)
            {
                vec_map.insert(eh, (row.to_vec(), state.vector_slab.scales[idx]));
            }
        }
    }

    if vec_map.len() < needed.len() {
        for (idx, &eh) in state.vector_slab.embed_hashes.iter().enumerate() {
            if needed.contains(&eh)
                && !vec_map.contains_key(&eh)
                && let Some(row) = state.vector_slab.row_i8(idx)
            {
                vec_map.insert(eh, (row.to_vec(), state.vector_slab.scales[idx]));
                if vec_map.len() == needed.len() {
                    break;
                }
            }
        }
    }

    vec_map
}

fn collect_reusable_vecs(
    state: &VaultIndexState,
    model_id: &str,
    embed_dim: usize,
    embedder_enabled: bool,
) -> FxHashMap<[u8; 32], (Vec<i8>, f32)> {
    let mut vec_map: FxHashMap<[u8; 32], (Vec<i8>, f32)> = FxHashMap::default();
    if embedder_enabled
        && state.vector_slab.dim == embed_dim
        && state.vector_slab.model_id == model_id
    {
        vec_map.reserve(state.vector_slab.len());
        for (idx, &eh) in state.vector_slab.embed_hashes.iter().enumerate() {
            if let Some(row) = state.vector_slab.row_i8(idx) {
                vec_map.insert(eh, (row.to_vec(), state.vector_slab.scales[idx]));
            }
        }
    }
    vec_map
}

fn embed_missing_into_map(
    embedder: &dyn Embedder,
    missing_hashes: &[[u8; 32]],
    missing_texts: &[String],
    reusable_vecs: &mut FxHashMap<[u8; 32], (Vec<i8>, f32)>,
) -> VaultResult<usize> {
    if missing_texts.is_empty() {
        return Ok(0);
    }
    let embedded = embedder.embed_batch(missing_texts)?;
    if embedded.len() != missing_texts.len() {
        return Err(VaultError::internal(
            "embedder returned mismatched batch vector count",
        ));
    }
    for (eh, mut vec_f32) in missing_hashes.iter().copied().zip(embedded) {
        l2_normalize(&mut vec_f32);
        let (row_i8, scale) = quantize_i8_symmetric(&vec_f32);
        reusable_vecs.insert(eh, (row_i8, scale));
    }
    Ok(missing_texts.len())
}

fn reminder_is_triggerable_now(rem: &ReminderRecord, now_ms: i64) -> bool {
    match rem.status {
        ReminderStatus::Pending => true,
        ReminderStatus::Snoozed => rem.snooze_until_ms.is_some_and(|until| until <= now_ms),
        ReminderStatus::Fired | ReminderStatus::Dismissed => false,
    }
}

fn collect_pending_checkbox_reconciliations(
    jail: &VaultJail,
    store: &VaultStore,
) -> BTreeMap<String, TaskStatus> {
    let mut paths = vec!["Spaces/_dashboard.md".to_string()];
    for project in store.footer().projects.values() {
        if store.is_project_effectively_archived(&project.id) {
            continue;
        }
        if let Some(board_md) = store.project_board_md_path(&project.id) {
            paths.push(board_md);
        }
    }

    let mut changes: BTreeMap<String, TaskStatus> = BTreeMap::new();
    for rel_path in paths {
        let read_res = match jail.read_text(&rel_path) {
            Ok(r) => r,
            Err(err) if err.code == ErrorCode::NotFound => continue,
            Err(_) => continue,
        };
        let Some(parsed) = parse_projected_task_checkboxes(&read_res.content) else {
            continue;
        };
        for (task_id, checked) in parsed.tasks {
            let Some(was_done_at_snapshot) =
                store.reconcile_checkbox_snapshot(&parsed.merkle_root, &task_id)
            else {
                continue;
            };
            if checked == was_done_at_snapshot {
                continue;
            }
            let Some(current) = store.footer().tasks.get(&task_id) else {
                continue;
            };
            if current.deleted || current.status == TaskStatus::Cancelled {
                continue;
            }
            let current_is_done = current.status == TaskStatus::Done;
            if checked != current_is_done {
                let target = if checked {
                    TaskStatus::Done
                } else {
                    TaskStatus::Todo
                };
                changes.insert(task_id, target);
            }
        }
    }
    changes
}

fn apply_checkbox_reconciliations(
    store: &mut VaultStore,
    changes: BTreeMap<String, TaskStatus>,
) -> VaultResult<usize> {
    let mut count = 0usize;
    for (task_id, target_status) in changes {
        match store.transition_task(
            &task_id,
            target_status,
            Some("Toggled from Obsidian projection".to_string()),
        ) {
            Ok(_) => count += 1,
            Err(err) if err.code == ErrorCode::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    Ok(count)
}

fn reconcile_checkboxes_into_store(jail: &VaultJail, store: &mut VaultStore) -> VaultResult<usize> {
    if store.is_empty() {
        return Ok(0);
    }

    let changes = collect_pending_checkbox_reconciliations(jail, store);
    if changes.is_empty() {
        return Ok(0);
    }
    apply_checkbox_reconciliations(store, changes)
}

fn write_projection_if_changed(
    jail: &VaultJail,
    rel_path: &str,
    content: &str,
) -> VaultResult<bool> {
    match jail.read_text(rel_path) {
        Ok(existing) => {
            if !VaultJail::is_generated_projection_content(rel_path, &existing.content) {
                return Err(VaultError::policy_denied(format!(
                    "refusing to overwrite non-generated user file at projection path '{rel_path}'"
                )));
            }
            if existing.content == content {
                return Ok(false);
            }
        }
        Err(e) if e.code == ErrorCode::NotFound => {}
        Err(e) => return Err(e),
    }
    jail.write_atomic(rel_path, content, false, None)?;
    Ok(true)
}

fn sync_store_projections(jail: &VaultJail, store: &VaultStore) -> VaultResult<Vec<String>> {
    let now_ms = now_epoch_ms();
    let mut written_files = Vec::new();
    let mut expected_project_boards = FxHashSet::default();

    let dash_path = "Spaces/_dashboard.md".to_string();
    let dashboard = render_dashboard_markdown(store, now_ms);
    if write_projection_if_changed(jail, &dash_path, &dashboard)? {
        written_files.push(dash_path);
    }

    // Prune legacy generated top-level canvas board if present from an older version.
    let _ = jail.remove_generated_projection_file("Spaces/_board.canvas");

    for project in store.footer().projects.values() {
        if store.is_project_effectively_archived(&project.id) {
            continue;
        }
        let Some(space) = store.footer().spaces.get(&project.space_id) else {
            continue;
        };
        if let Some(board_path) = store.project_board_md_path(&project.id) {
            expected_project_boards.insert(board_path.clone());
            let board = render_project_board_markdown(store, space, project, now_ms);
            if write_projection_if_changed(jail, &board_path, &board)? {
                written_files.push(board_path);
            }
        }
    }

    // Prune any stale generated _board.md or legacy _board.canvas files left behind by archiving, merges, or upgrades.
    let mut existing_boards = jail.list_generated_project_boards_under_spaces()?;
    existing_boards.sort_by(|a, b| {
        let da = a.split('/').count();
        let db = b.split('/').count();
        db.cmp(&da).then_with(|| b.len().cmp(&a.len()))
    });
    for stale_path in existing_boards {
        if !expected_project_boards.contains(&stale_path) {
            let _ = jail.remove_generated_projection_file(&stale_path);
            if let Some((parent_dir, _)) = stale_path.rsplit_once('/') {
                let _ = jail.remove_empty_dirs_under(parent_dir, "Spaces");
            }
        }
    }

    Ok(written_files)
}

fn is_binary_media_ext(lower_path: &str) -> bool {
    lower_path.ends_with(".png")
        || lower_path.ends_with(".jpg")
        || lower_path.ends_with(".jpeg")
        || lower_path.ends_with(".webp")
        || lower_path.ends_with(".gif")
        || lower_path.ends_with(".svg")
        || lower_path.ends_with(".pdf")
}

fn classify_text_doc_kind(lower_path: &str) -> Option<DocKind> {
    if lower_path.ends_with(".excalidraw.md") || lower_path.ends_with(".excalidraw") {
        Some(DocKind::Excalidraw)
    } else if lower_path.ends_with(".md") {
        Some(DocKind::Markdown)
    } else if lower_path.ends_with(".canvas") {
        Some(DocKind::Canvas)
    } else if lower_path.ends_with(".base") {
        Some(DocKind::Base)
    } else {
        None
    }
}

fn parse_vault_document(
    entry: &VaultFileEntry,
    kind: DocKind,
    content: &str,
    content_hash: &str,
    model_id: &str,
) -> VaultResult<CachedParsedDoc> {
    match kind {
        DocKind::Markdown => {
            let parsed = parse_markdown_note(&entry.rel_path, content)?;
            let links: Vec<GraphRawLink> = parsed
                .links
                .into_iter()
                .map(|l| GraphRawLink {
                    target: l.target,
                    subpath: l.subpath,
                    is_embed: l.is_embed,
                    is_markdown_link: l.is_markdown_link,
                    line: l.line,
                    context: l.context,
                    source: match l.source_field {
                        Some(field) => LinkSource::Frontmatter(field),
                        None => LinkSource::Body,
                    },
                })
                .collect();

            let mut bloom_text = String::with_capacity(parsed.title.len() + content.len() + 1);
            bloom_text.push_str(&parsed.title);
            bloom_text.push('\n');
            bloom_text.push_str(content);
            let bloom = BlockedTrigramBloom::build_from_text(&bloom_text);

            let merkle_inputs: Vec<ChunkMerkleInput> = parsed
                .chunks
                .iter()
                .map(|c| ChunkMerkleInput {
                    heading_path: c.heading_path.clone(),
                    raw_text: c.raw_text.clone(),
                    contextual_text: c.contextual_text.clone(),
                })
                .collect();
            let file_merkle = build_file_meta(
                &entry.rel_path,
                entry.size,
                entry.mtime_ns,
                parsed.raw_frontmatter.as_deref(),
                &merkle_inputs,
                model_id,
            );

            let is_generated = parsed
                .frontmatter
                .as_ref()
                .and_then(|fm| fm.get("obsidian-mcp-generated"))
                .and_then(|v| v.as_bool())
                == Some(true);

            Ok(CachedParsedDoc {
                rel_path: entry.rel_path.clone(),
                kind,
                title: parsed.title,
                aliases: parsed.aliases,
                tags: parsed.tags,
                frontmatter: parsed.frontmatter,
                tasks: parsed.tasks,
                headings: parsed.headings,
                blocks: parsed.blocks,
                links,
                chunks: parsed.chunks,
                bloom,
                size: entry.size,
                mtime_ns: entry.mtime_ns,
                content_hash: content_hash.to_string(),
                file_merkle,
                is_generated,
            })
        }
        DocKind::Excalidraw => {
            let parsed = parse_excalidraw(&entry.rel_path, content)?;
            let default_title = excalidraw_stem(&entry.rel_path);

            let (frontmatter, tags, aliases, fm_title, mut links) = if let Some(ref fm_raw) =
                parsed.frontmatter
            {
                let synthetic = format!("---\n{fm_raw}\n---\n");
                match parse_markdown_note(&entry.rel_path, &synthetic) {
                    Ok(fm_note) => {
                        let explicit_title = fm_note
                            .frontmatter
                            .as_ref()
                            .and_then(|m| m.get("title"))
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let fm_links: Vec<GraphRawLink> = fm_note
                            .links
                            .into_iter()
                            .map(|l| GraphRawLink {
                                target: l.target,
                                subpath: l.subpath,
                                is_embed: l.is_embed,
                                is_markdown_link: l.is_markdown_link,
                                line: l.line,
                                context: l.context,
                                source: LinkSource::Frontmatter(l.source_field.unwrap_or_default()),
                            })
                            .collect();
                        (
                            fm_note.frontmatter,
                            fm_note.tags,
                            fm_note.aliases,
                            explicit_title,
                            fm_links,
                        )
                    }
                    Err(_) => (None, Vec::new(), Vec::new(), None, Vec::new()),
                }
            } else {
                (None, Vec::new(), Vec::new(), None, Vec::new())
            };

            let title = fm_title.unwrap_or(default_title);

            for target in &parsed.graph.vault_links {
                links.push(GraphRawLink {
                    target: target.clone(),
                    subpath: None,
                    is_embed: false,
                    is_markdown_link: false,
                    line: 1,
                    context: String::new(),
                    source: LinkSource::Excalidraw,
                });
            }

            let mut chunks: Vec<NoteChunk> = parsed
                .graph
                .chunks
                .iter()
                .map(|c| NoteChunk {
                    heading_path: c.title.clone(),
                    start_line: 1,
                    end_line: 1,
                    raw_text: c.text.clone(),
                    contextual_text: format!(
                        "Excalidraw: {title} | Path: {} | Section: {}\n{}",
                        entry.rel_path, c.title, c.text
                    ),
                })
                .collect();

            if chunks.is_empty() {
                let fallback_text = if parsed.back_of_note.trim().is_empty() {
                    parsed.graph.mermaid.clone()
                } else {
                    parsed.back_of_note.trim().to_string()
                };
                chunks.push(NoteChunk {
                    heading_path: "(diagram)".to_string(),
                    start_line: 1,
                    end_line: 1,
                    raw_text: fallback_text.clone(),
                    contextual_text: format!(
                        "Excalidraw: {title} | Path: {} | Section: (diagram)\n{fallback_text}",
                        entry.rel_path
                    ),
                });
            }

            let mut bloom_parts = vec![
                title.clone(),
                parsed.back_of_note.clone(),
                parsed.graph.mermaid.clone(),
            ];
            for node in &parsed.graph.nodes {
                bloom_parts.push(node.label.clone());
            }
            for ch in &chunks {
                bloom_parts.push(ch.raw_text.clone());
            }
            let bloom = BlockedTrigramBloom::build_from_text(&bloom_parts.join("\n"));

            let merkle_inputs: Vec<ChunkMerkleInput> = chunks
                .iter()
                .map(|c| ChunkMerkleInput {
                    heading_path: c.heading_path.clone(),
                    raw_text: c.raw_text.clone(),
                    contextual_text: c.contextual_text.clone(),
                })
                .collect();
            let file_merkle = build_file_meta(
                &entry.rel_path,
                entry.size,
                entry.mtime_ns,
                parsed.frontmatter.as_deref(),
                &merkle_inputs,
                model_id,
            );

            Ok(CachedParsedDoc {
                rel_path: entry.rel_path.clone(),
                kind,
                title,
                aliases,
                tags,
                frontmatter,
                tasks: Vec::new(),
                headings: Vec::new(),
                blocks: Vec::new(),
                links,
                chunks,
                bloom,
                size: entry.size,
                mtime_ns: entry.mtime_ns,
                content_hash: content_hash.to_string(),
                file_merkle,
                is_generated: false,
            })
        }
        DocKind::Canvas => {
            let doc = parse_canvas(content)?;
            let is_generated = doc
                .extra
                .get("obsidian-mcp-generated")
                .and_then(|v| v.as_bool())
                == Some(true);
            let semantic = to_semantic(&doc, false);
            let title = file_stem(&entry.rel_path);

            let mut summary_lines: Vec<String> = Vec::new();
            for node in &semantic.nodes {
                let kind_str = node.node_type.as_str();
                let desc = match &node.node_type {
                    CanvasNodeType::Text => node.text.as_deref().unwrap_or(""),
                    CanvasNodeType::File => node.file.as_deref().unwrap_or(""),
                    CanvasNodeType::Link => node.url.as_deref().unwrap_or(""),
                    CanvasNodeType::Group => node.label.as_deref().unwrap_or(""),
                    CanvasNodeType::Unknown(_) => node.text.as_deref().unwrap_or(""),
                };
                if !desc.trim().is_empty() {
                    summary_lines.push(format!("[{kind_str}:{}] {}", node.id, desc.trim()));
                }
            }
            for edge in &semantic.edges {
                let lbl = edge
                    .label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(l) = lbl {
                    summary_lines.push(format!("{} --({l})--> {}", edge.from, edge.to));
                } else {
                    summary_lines.push(format!("{} --> {}", edge.from, edge.to));
                }
            }

            let raw_text = if summary_lines.is_empty() {
                format!("Canvas: {title}")
            } else {
                summary_lines.join("\n")
            };
            let contextual_text = format!("Canvas: {title} | Path: {}\n{raw_text}", entry.rel_path);

            let chunks = vec![NoteChunk {
                heading_path: "(canvas)".to_string(),
                start_line: 1,
                end_line: 1,
                raw_text: raw_text.clone(),
                contextual_text: contextual_text.clone(),
            }];

            let links: Vec<GraphRawLink> = semantic
                .referenced_files
                .into_iter()
                .map(|target| GraphRawLink {
                    target,
                    subpath: None,
                    is_embed: false,
                    is_markdown_link: false,
                    line: 1,
                    context: String::new(),
                    source: LinkSource::Canvas,
                })
                .collect();

            let bloom = BlockedTrigramBloom::build_from_text(&format!("{title}\n{raw_text}"));
            let merkle_inputs = vec![ChunkMerkleInput {
                heading_path: "(canvas)".to_string(),
                raw_text,
                contextual_text,
            }];
            let file_merkle = build_file_meta(
                &entry.rel_path,
                entry.size,
                entry.mtime_ns,
                None,
                &merkle_inputs,
                model_id,
            );

            Ok(CachedParsedDoc {
                rel_path: entry.rel_path.clone(),
                kind,
                title,
                aliases: Vec::new(),
                tags: Vec::new(),
                frontmatter: None,
                tasks: Vec::new(),
                headings: Vec::new(),
                blocks: Vec::new(),
                links,
                chunks,
                bloom,
                size: entry.size,
                mtime_ns: entry.mtime_ns,
                content_hash: content_hash.to_string(),
                file_merkle,
                is_generated,
            })
        }
        DocKind::Base => {
            let base = parse_base(content)?;
            let title = file_stem(&entry.rel_path);

            let mut summary_parts: Vec<String> = Vec::new();
            for (prop_name, meta) in &base.properties {
                if let Some(dn) = meta.display_name.as_deref() {
                    summary_parts.push(format!("Property: {prop_name} ({dn})"));
                } else {
                    summary_parts.push(format!("Property: {prop_name}"));
                }
            }
            for (formula_name, formula_expr) in &base.formulas {
                summary_parts.push(format!("Formula: {formula_name} = {formula_expr}"));
            }
            for view in &base.views {
                let vname = view.name.as_deref().unwrap_or("default");
                let vtype = view.view_type.as_deref().unwrap_or("table");
                let cols = if view.order.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", view.order.join(", "))
                };
                summary_parts.push(format!("View ({vtype}): {vname}{cols}"));
            }

            let raw_text = if summary_parts.is_empty() {
                content.trim().to_string()
            } else {
                summary_parts.join("\n")
            };
            let contextual_text = format!("Base: {title} | Path: {}\n{raw_text}", entry.rel_path);

            let chunks = vec![NoteChunk {
                heading_path: "(base)".to_string(),
                start_line: 1,
                end_line: 1,
                raw_text: raw_text.clone(),
                contextual_text: contextual_text.clone(),
            }];

            let bloom = BlockedTrigramBloom::build_from_text(&format!("{title}\n{raw_text}"));
            let merkle_inputs = vec![ChunkMerkleInput {
                heading_path: "(base)".to_string(),
                raw_text,
                contextual_text,
            }];
            let file_merkle = build_file_meta(
                &entry.rel_path,
                entry.size,
                entry.mtime_ns,
                None,
                &merkle_inputs,
                model_id,
            );

            Ok(CachedParsedDoc {
                rel_path: entry.rel_path.clone(),
                kind,
                title,
                aliases: Vec::new(),
                tags: Vec::new(),
                frontmatter: None,
                tasks: Vec::new(),
                headings: Vec::new(),
                blocks: Vec::new(),
                links: Vec::new(),
                chunks,
                bloom,
                size: entry.size,
                mtime_ns: entry.mtime_ns,
                content_hash: content_hash.to_string(),
                file_merkle,
                is_generated: false,
            })
        }
    }
}

fn file_stem(rel_path: &str) -> String {
    let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    match file_name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ => file_name.to_string(),
    }
}

fn excalidraw_stem(rel_path: &str) -> String {
    let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    let lower = file_name.to_lowercase();
    if lower.ends_with(".excalidraw.md") && file_name.len() > ".excalidraw.md".len() {
        file_name[..file_name.len() - ".excalidraw.md".len()].to_string()
    } else if lower.ends_with(".excalidraw") && file_name.len() > ".excalidraw".len() {
        file_name[..file_name.len() - ".excalidraw".len()].to_string()
    } else {
        file_stem(rel_path)
    }
}

fn json_value_type_name(val: &serde_json::Value) -> &'static str {
    match val {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::hybrid::{SearchFilters, SearchMode};
    use crate::index::vector::DeterministicTestEmbedder;
    use crate::parsers::base::evaluate_base_view;
    use tempfile::TempDir;

    fn test_descriptor(path: &Path) -> VaultDescriptor {
        VaultDescriptor {
            id: "test-vault-id".to_string(),
            name: "test-vault".to_string(),
            path: path.to_path_buf(),
            ts: 0,
            open: true,
        }
    }

    fn write_vault_file(root: &Path, rel_path: &str, content: &str) {
        let jail = VaultJail::open(root, PathGate::default(), false, false).unwrap();
        jail.write_atomic(rel_path, content, false, None).unwrap();
    }

    #[test]
    fn opens_indexes_all_doc_types_and_supports_graph_and_base_queries() {
        let tmp = TempDir::new().unwrap();
        let cache_tmp = TempDir::new().unwrap();
        let vault_root = tmp.path();

        write_vault_file(
            vault_root,
            "Notes/Alpha.md",
            "---\ntitle: Alpha Note\ntags: [rust, systems/mcp]\nstatus: active\n---\n# Intro\nLinks to [[Beta]] and [[Arch]].\n- [ ] Build search\n",
        );
        write_vault_file(
            vault_root,
            "Notes/Beta.md",
            "# Beta\nBeta content about #rust.\n",
        );
        write_vault_file(vault_root, "Notes/Orphan.md", "# Orphan\nStanding alone.\n");
        write_vault_file(
            vault_root,
            "Drawings/Arch.excalidraw.md",
            "---\nexcalidraw-plugin: parsed\ntags: [diagrams]\n---\n==⚠  Switch to EXCALIDRAW VIEW in the MORE OPTIONS menu of this document. ⚠==\nBack of note mentions [[Beta]].\n\n# Excalidraw Data\n## Text Elements\n## Drawing\n```json\n{\"type\":\"excalidraw\",\"version\":2,\"elements\":[{\"id\":\"r1\",\"type\":\"rectangle\",\"x\":0,\"y\":0,\"width\":120,\"height\":60},{\"id\":\"t1\",\"type\":\"text\",\"x\":10,\"y\":10,\"width\":80,\"height\":20,\"text\":\"Router\",\"containerId\":\"r1\"}]}\n```\n",
        );
        write_vault_file(
            vault_root,
            "Boards/Roadmap.canvas",
            "{\"nodes\":[{\"id\":\"n1\",\"type\":\"file\",\"x\":0,\"y\":0,\"width\":200,\"height\":100,\"file\":\"Notes/Alpha.md\"},{\"id\":\"n2\",\"type\":\"text\",\"x\":300,\"y\":0,\"width\":200,\"height\":100,\"text\":\"Milestone 3\"}],\"edges\":[{\"id\":\"e1\",\"fromNode\":\"n1\",\"toNode\":\"n2\",\"label\":\"leads to\"}]}",
        );
        write_vault_file(
            vault_root,
            "Views/Active.base",
            "filters: note.status == \"active\"\nviews:\n  - type: table\n    name: Active Notes\n    order:\n      - file.name\n      - status\n",
        );

        let desc = test_descriptor(vault_root);
        let embedder: Arc<dyn Embedder> = Arc::new(DeterministicTestEmbedder::default());
        let engine =
            VaultEngine::open(&desc, false, false, Some(cache_tmp.path()), embedder, true).unwrap();

        let stats = engine.stats();
        assert_eq!(stats.vault_name, "test-vault");
        assert_eq!(stats.note_count, 3);
        assert_eq!(stats.excalidraw_count, 1);
        assert_eq!(stats.canvas_count, 1);
        assert_eq!(stats.base_count, 1);
        assert!(stats.semantic_enabled);
        assert_eq!(stats.vector_count, stats.chunk_count);

        assert_eq!(
            engine.orphans(),
            vec![
                "Notes/Orphan.md".to_string(),
                "Views/Active.base".to_string()
            ]
        );
        let beta_bl = engine.backlinks("Notes/Beta.md").unwrap();
        assert_eq!(beta_bl.len(), 2);

        let alpha_ol = engine.outlinks("Notes/Alpha.md").unwrap();
        assert_eq!(alpha_ol.len(), 2);
        assert!(engine.unresolved().is_empty());
        assert!(!engine.hubs(3).is_empty());
        assert_eq!(engine.recent_files(Some("Notes"), 10).len(), 3);

        let nh = engine.neighborhood("Notes/Beta.md", 1, 10).unwrap();
        assert!(nh.nodes.len() >= 3);

        let path = engine
            .shortest_path("Notes/Alpha.md", "Drawings/Arch.excalidraw.md")
            .unwrap()
            .unwrap();
        assert_eq!(
            path,
            vec![
                "Notes/Alpha.md".to_string(),
                "Drawings/Arch.excalidraw.md".to_string()
            ]
        );

        let tags = engine.list_tags(None, 10);
        assert_eq!(tags[0].tag, "rust");
        assert_eq!(tags[0].count, 2);

        let props = engine.list_properties(10);
        assert!(props.iter().any(|p| p.name == "status" && p.count == 1));

        let base_raw = engine
            .jail()
            .read_text("Views/Active.base")
            .unwrap()
            .content;
        let parsed_base = parse_base(&base_raw).unwrap();
        let records = engine.base_records();
        let base_res = evaluate_base_view(&parsed_base, None, &records, 20, 0).unwrap();
        assert_eq!(base_res.total_matches, 1);
        assert_eq!(base_res.rows[0].rel_path, "Notes/Alpha.md");

        let resp = engine
            .search(&SearchRequest {
                query: "Milestone".to_string(),
                mode: SearchMode::Hybrid,
                filters: SearchFilters::default(),
                limit: 10,
                cursor: None,
                max_matches_per_file: 5,
                include_snippets: true,
            })
            .unwrap();
        assert!(resp.used_semantic);
        assert_eq!(resp.hits[0].rel_path, "Boards/Roadmap.canvas");
    }

    #[test]
    fn incremental_refresh_reuses_unchanged_chunks_and_reembeds_only_one_chunk() {
        let tmp = TempDir::new().unwrap();
        let cache_tmp = TempDir::new().unwrap();
        let vault_root = tmp.path();

        let original = "---\ntags: [demo]\n---\n# Section One\nFirst paragraph remains unchanged.\n\n# Section Two\nSecond paragraph will be edited soon.\n\n# Section Three\nThird paragraph also remains unchanged.\n";
        write_vault_file(vault_root, "Multi.md", original);
        write_vault_file(vault_root, "Unchanged.md", "# Unchanged\nStatic content.\n");

        let desc = test_descriptor(vault_root);
        let embedder: Arc<dyn Embedder> = Arc::new(DeterministicTestEmbedder::default());
        let engine = VaultEngine::open(
            &desc,
            false,
            false,
            Some(cache_tmp.path()),
            embedder.clone(),
            true,
        )
        .unwrap();

        let initial_hash = engine.vault_hash();
        let init_stats = engine.last_refresh_stats();
        assert_eq!(init_stats.reparsed_files, 2);
        assert_eq!(init_stats.reembedded_chunks, 4);

        // Edit only Section Two in Multi.md (changes size & content).
        let edited = "---\ntags: [demo]\n---\n# Section One\nFirst paragraph remains unchanged.\n\n# Section Two\nSecond paragraph has been updated with fresh details!\n\n# Section Three\nThird paragraph also remains unchanged.\n";
        write_vault_file(vault_root, "Multi.md", edited);

        engine.refresh().unwrap();
        let refresh_stats = engine.last_refresh_stats();
        assert_eq!(refresh_stats.reused_files, 1);
        assert_eq!(refresh_stats.reparsed_files, 1);
        assert_eq!(refresh_stats.reused_chunks, 3);
        assert_eq!(refresh_stats.reembedded_chunks, 1);

        let diff = engine.diff_since(None).unwrap();
        assert_eq!(diff.since_hash, initial_hash);
        assert_eq!(diff.current_hash, engine.vault_hash());
        assert_eq!(diff.unchanged_files, 1);
        assert_eq!(diff.modified_files.len(), 1);
        assert_eq!(diff.modified_files[0].rel_path, "Multi.md");
        assert_eq!(diff.modified_files[0].changed_chunks, 1);
        assert_eq!(diff.modified_files[0].total_chunks, 3);

        let prefix_diff = engine.diff_since(Some(&initial_hash[..8])).unwrap();
        assert_eq!(prefix_diff, diff);

        // Reopen from warm cache on disk -> all files & chunks are reused with 0 re-embeds.
        let engine_warm =
            VaultEngine::open(&desc, false, false, Some(cache_tmp.path()), embedder, true).unwrap();
        let warm_stats = engine_warm.last_refresh_stats();
        assert_eq!(warm_stats.reused_files, 2);
        assert_eq!(warm_stats.reparsed_files, 0);
        assert_eq!(warm_stats.reused_chunks, 4);
        assert_eq!(warm_stats.reembedded_chunks, 0);
        assert_eq!(engine_warm.vault_hash(), engine.vault_hash());
        assert!(
            engine_warm
                .get_doc("Multi.md")
                .unwrap()
                .frontmatter
                .is_some()
        );
    }

    #[test]
    fn obsidian_mcp_generated_markdown_is_skipped_from_index() {
        let tmp = TempDir::new().unwrap();
        let cache_tmp = TempDir::new().unwrap();
        let vault_root = tmp.path();

        write_vault_file(
            vault_root,
            "Notes/Regular.md",
            "# Regular Note\nContains searchable knowledge.\n",
        );
        write_vault_file(
            vault_root,
            "Spaces/_dashboard.md",
            "---\nobsidian-mcp-generated: true\n---\n# Generated Dashboard\nUniqueMarkerToken should not be indexed.\n",
        );

        let desc = test_descriptor(vault_root);
        let embedder: Arc<dyn Embedder> = Arc::new(DeterministicTestEmbedder::default());
        let engine =
            VaultEngine::open(&desc, false, false, Some(cache_tmp.path()), embedder, true).unwrap();

        assert_eq!(engine.stats().note_count, 1);
        assert!(engine.get_doc("Notes/Regular.md").is_some());
        assert!(engine.get_doc("Spaces/_dashboard.md").is_none());

        for mode in [SearchMode::Bm25, SearchMode::Exact] {
            let resp = engine
                .search(&SearchRequest {
                    query: "UniqueMarkerToken".to_string(),
                    mode,
                    filters: SearchFilters::default(),
                    limit: 10,
                    cursor: None,
                    max_matches_per_file: 5,
                    include_snippets: true,
                })
                .unwrap();
            assert!(resp.hits.is_empty());
        }

        // Subsequent refresh reuses the generated file via (size, mtime_ns) without re-parsing.
        engine.refresh().unwrap();
        let stats = engine.last_refresh_stats();
        assert_eq!(stats.reused_files, 2);
        assert_eq!(stats.reparsed_files, 0);
        assert_eq!(engine.stats().note_count, 1);
    }

    #[test]
    fn store_mutations_update_vault_hash_and_projections() {
        use crate::store::TaskPriority;

        let tmp = TempDir::new().unwrap();
        let cache_tmp = TempDir::new().unwrap();
        let vault_root = tmp.path();

        write_vault_file(
            vault_root,
            "Notes/Seed.md",
            "# Seed\nBaseline vault note.\n",
        );

        let desc = test_descriptor(vault_root);
        let embedder: Arc<dyn Embedder> = Arc::new(DeterministicTestEmbedder::default());
        let engine =
            VaultEngine::open(&desc, false, false, Some(cache_tmp.path()), embedder, true).unwrap();

        let initial_hash = engine.vault_hash();
        let initial_note_count = engine.stats().note_count;
        assert_eq!(initial_note_count, 1);

        engine
            .mutate_store(|store, _| {
                let space = store.create_space("Work", None, Some("Work space".to_string()))?;
                let project = store.create_project(
                    &space.id,
                    "Alpha",
                    None,
                    Some("Alpha project".to_string()),
                    Vec::new(),
                    Vec::new(),
                    None,
                    false,
                )?;
                let _task = store.create_task(
                    "UniqueProjectionTaskToken",
                    None,
                    TaskPriority::High,
                    Some(&space.id),
                    Some(&project.id),
                    None,
                    Vec::new(),
                    None,
                    None,
                    Vec::new(),
                )?;
                Ok(())
            })
            .unwrap();

        let after_hash = engine.vault_hash();
        assert_ne!(after_hash, initial_hash);
        assert_eq!(after_hash.len(), 64);

        assert!(engine.jail().exists("Spaces/_dashboard.md").unwrap());
        assert!(!engine.jail().exists("Spaces/_board.canvas").unwrap());
        assert!(engine.jail().exists("Spaces/work/alpha/_board.md").unwrap());
        assert!(
            !engine
                .jail()
                .exists("Spaces/work/alpha/_board.canvas")
                .unwrap()
        );
        let board_text = engine
            .jail()
            .read_text("Spaces/work/alpha/_board.md")
            .unwrap()
            .content;
        assert!(board_text.contains("UniqueProjectionTaskToken"));

        // Legacy generated _board.canvas is pruned cleanly while user-authored .canvas stays untouched.
        engine
            .jail()
            .write_atomic(
                "Spaces/_board.canvas",
                r#"{"obsidian-mcp-generated":true,"nodes":[],"edges":[]}"#,
                false,
                None,
            )
            .unwrap();
        engine
            .jail()
            .write_atomic(
                "Spaces/CustomUser.canvas",
                r#"{"nodes":[],"edges":[]}"#,
                false,
                None,
            )
            .unwrap();

        let _ = engine.sync_projections().unwrap();
        assert!(!engine.jail().exists("Spaces/_board.canvas").unwrap());
        assert!(engine.jail().exists("Spaces/CustomUser.canvas").unwrap());
        engine
            .jail()
            .soft_delete("Spaces/CustomUser.canvas", None)
            .unwrap();

        engine.refresh().unwrap();
        assert_eq!(engine.stats().note_count, initial_note_count);
        assert_eq!(engine.stats().canvas_count, 0);
        assert!(engine.get_doc("Spaces/_board.canvas").is_none());
        assert!(engine.get_doc("Spaces/work/alpha/_board.canvas").is_none());
        assert_eq!(engine.vault_hash(), after_hash);

        let resp = engine
            .search(&SearchRequest {
                query: "UniqueProjectionTaskToken".to_string(),
                mode: SearchMode::Hybrid,
                filters: SearchFilters::default(),
                limit: 10,
                cursor: None,
                max_matches_per_file: 5,
                include_snippets: true,
            })
            .unwrap();
        assert!(resp.hits.is_empty());
    }

    #[test]
    fn concurrent_engines_mutate_rewrite_and_open_never_lose_tasks() {
        use crate::store::TaskPriority;
        use std::sync::Barrier;

        let tmp = TempDir::new().unwrap();
        let vault_root = tmp.path();
        write_vault_file(vault_root, "Notes/A.md", "# A\n");
        write_vault_file(vault_root, "Notes/B.md", "# B\n");

        let desc = test_descriptor(vault_root);
        let embedder: Arc<dyn Embedder> = Arc::new(DeterministicTestEmbedder::default());
        let engine_a = Arc::new(
            VaultEngine::open_with_options(
                &desc,
                false,
                false,
                None,
                embedder.clone(),
                false,
                true,
            )
            .unwrap(),
        );
        let engine_b = Arc::new(
            VaultEngine::open_with_options(&desc, false, false, None, embedder, false, true)
                .unwrap(),
        );

        let barrier = Arc::new(Barrier::new(3));

        let a_ref = Arc::clone(&engine_a);
        let b_a = Arc::clone(&barrier);
        let t_a = std::thread::spawn(move || {
            b_a.wait();
            for i in 0..10 {
                a_ref
                    .mutate_store(|store, _| {
                        store.create_task(
                            &format!("SessionA-Task-{i}"),
                            None,
                            TaskPriority::Medium,
                            None,
                            None,
                            Some("Notes/A.md".to_string()),
                            Vec::new(),
                            None,
                            None,
                            Vec::new(),
                        )?;
                        Ok(())
                    })
                    .unwrap();
                if i == 5 {
                    let _ = a_ref.rewrite_store_note_path("Notes/A.md", "Archive/A.md");
                }
            }
            a_ref
                .rewrite_store_note_path("Notes/A.md", "Archive/A.md")
                .unwrap();
        });

        let b_ref = Arc::clone(&engine_b);
        let b_b = Arc::clone(&barrier);
        let t_b = std::thread::spawn(move || {
            b_b.wait();
            for i in 0..10 {
                b_ref
                    .mutate_store(|store, _| {
                        store.create_task(
                            &format!("SessionB-Task-{i}"),
                            None,
                            TaskPriority::High,
                            None,
                            None,
                            Some("Notes/B.md".to_string()),
                            Vec::new(),
                            None,
                            None,
                            Vec::new(),
                        )?;
                        Ok(())
                    })
                    .unwrap();
                if i == 5 {
                    let _ = b_ref.rewrite_store_note_path("Notes/B.md", "Archive/B.md");
                }
            }
            b_ref
                .rewrite_store_note_path("Notes/B.md", "Archive/B.md")
                .unwrap();
        });

        let root_c = vault_root.to_path_buf();
        let b_c = Arc::clone(&barrier);
        let t_c = std::thread::spawn(move || {
            b_c.wait();
            for _ in 0..12 {
                let _ = VaultJail::open(&root_c, PathGate::default(), false, false).unwrap();
                std::thread::yield_now();
            }
        });

        t_a.join().unwrap();
        t_b.join().unwrap();
        t_c.join().unwrap();

        let fresh = VaultEngine::open_store_only(&desc, true, false).unwrap();
        let tasks = fresh
            .with_store(|s| {
                Ok(s.footer()
                    .tasks
                    .values()
                    .map(|t| (t.title.clone(), t.note_ref.clone()))
                    .collect::<Vec<_>>())
            })
            .unwrap();

        assert_eq!(tasks.len(), 20, "expected all 20 tasks retained: {tasks:?}");
        for i in 0..10 {
            assert!(
                tasks
                    .iter()
                    .any(|(title, nr)| title == &format!("SessionA-Task-{i}")
                        && nr.as_deref() == Some("Archive/A.md")),
                "missing or un-rewritten SessionA-Task-{i}: {tasks:?}"
            );
            assert!(
                tasks
                    .iter()
                    .any(|(title, nr)| title == &format!("SessionB-Task-{i}")
                        && nr.as_deref() == Some("Archive/B.md")),
                "missing or un-rewritten SessionB-Task-{i}: {tasks:?}"
            );
        }
    }

    #[test]
    fn concurrent_staleness_check_and_mutate_store_never_overwrite_backwards() {
        use crate::store::TaskPriority;
        use std::sync::Barrier;

        let tmp = TempDir::new().unwrap();
        let vault_root = tmp.path();
        write_vault_file(vault_root, "Notes/Seed.md", "# Seed\n");

        let desc = test_descriptor(vault_root);
        let embedder: Arc<dyn Embedder> = Arc::new(DeterministicTestEmbedder::default());
        let engine = Arc::new(
            VaultEngine::open_with_options(
                &desc,
                false,
                false,
                None,
                embedder.clone(),
                false,
                false,
            )
            .unwrap(),
        );
        let external =
            VaultEngine::open_with_options(&desc, false, false, None, embedder, false, false)
                .unwrap();

        // Seed an initial task via external engine so disk_fp != engine.cached_fp.
        external
            .mutate_store(|s, _| {
                s.create_task(
                    "ExternalSeedTask",
                    None,
                    TaskPriority::Low,
                    None,
                    None,
                    None,
                    Vec::new(),
                    None,
                    None,
                    Vec::new(),
                )?;
                Ok(())
            })
            .unwrap();

        let barrier = Arc::new(Barrier::new(2));
        let e1 = Arc::clone(&engine);
        let b1 = Arc::clone(&barrier);
        let watcher = std::thread::spawn(move || {
            b1.wait();
            for _ in 0..20 {
                let _ = e1.check_external_store_or_vault_staleness().unwrap();
                std::thread::yield_now();
            }
        });

        let e2 = Arc::clone(&engine);
        let b2 = Arc::clone(&barrier);
        let mutator = std::thread::spawn(move || {
            b2.wait();
            for i in 0..15 {
                e2.mutate_store(|s, _| {
                    s.create_task(
                        &format!("ConcurrentTask-{i}"),
                        None,
                        TaskPriority::Medium,
                        None,
                        None,
                        None,
                        Vec::new(),
                        None,
                        None,
                        Vec::new(),
                    )?;
                    Ok(())
                })
                .unwrap();
            }
        });

        watcher.join().unwrap();
        mutator.join().unwrap();

        // Force one final staleness check; task count must remain 16 (never regressed).
        let _ = engine.check_external_store_or_vault_staleness().unwrap();
        let mem_titles: Vec<String> = engine
            .with_store(|s| {
                Ok(s.footer()
                    .tasks
                    .values()
                    .map(|t| t.title.clone())
                    .collect())
            })
            .unwrap();
        assert_eq!(mem_titles.len(), 16, "in-memory tasks: {mem_titles:?}");
        assert!(mem_titles.contains(&"ExternalSeedTask".to_string()));
        for i in 0..15 {
            assert!(mem_titles.contains(&format!("ConcurrentTask-{i}")));
        }
    }

    #[test]
    fn corrupt_primary_recovery_preserves_backup_and_degraded_with_store_errors() {
        use crate::security::vault_jail::OBSP_BACKUP_FILENAME;
        use crate::security::{OBSIDIAN_MCP_DIR, OBSP_STORE_FILENAME};
        use crate::store::TaskPriority;
        use std::io::Read as _;

        let tmp = TempDir::new().unwrap();
        let vault_root = tmp.path();
        write_vault_file(vault_root, "Notes/Readable.md", "# Readable\nVault prose.\n");

        let desc = test_descriptor(vault_root);
        let engine = VaultEngine::open_store_only(&desc, false, false).unwrap();

        // Gen 1
        engine
            .mutate_store(|s, _| {
                s.create_task(
                    "BackupTask-1",
                    None,
                    TaskPriority::High,
                    None,
                    None,
                    None,
                    Vec::new(),
                    None,
                    None,
                    Vec::new(),
                )?;
                Ok(())
            })
            .unwrap();
        // Gen 2 -> Gen 1 is rotated into store.obsp.bak
        engine
            .mutate_store(|s, _| {
                s.create_task(
                    "PrimaryTask-2",
                    None,
                    TaskPriority::Medium,
                    None,
                    None,
                    None,
                    Vec::new(),
                    None,
                    None,
                    Vec::new(),
                )?;
                Ok(())
            })
            .unwrap();
        drop(engine);

        let root_dir = cap_std::fs::Dir::open_ambient_dir(
            vault_root,
            cap_std::ambient_authority(),
        )
        .unwrap();
        let obs_dir = root_dir.open_dir(OBSIDIAN_MCP_DIR).unwrap();
        let mut valid_primary = Vec::new();
        obs_dir
            .open(OBSP_STORE_FILENAME)
            .unwrap()
            .read_to_end(&mut valid_primary)
            .unwrap();
        let mut original_bak = Vec::new();
        obs_dir
            .open(OBSP_BACKUP_FILENAME)
            .unwrap()
            .read_to_end(&mut original_bak)
            .unwrap();

        // Corrupt primary store.obsp
        obs_dir.write(OBSP_STORE_FILENAME, b"CORRUPT_PRIMARY_BYTES").unwrap();

        let recovered = VaultEngine::open_store_only(&desc, false, false).unwrap();
        assert!(recovered.store_degraded().is_none());
        let recovered_titles: Vec<String> = recovered
            .with_store(|s| {
                Ok(s.footer()
                    .tasks
                    .values()
                    .map(|t| t.title.clone())
                    .collect())
            })
            .unwrap();
        assert_eq!(recovered_titles, vec!["BackupTask-1".to_string()]);

        // Crucial: store.obsp.bak must NOT have been overwritten with CORRUPT_PRIMARY_BYTES!
        let mut bak_after = Vec::new();
        obs_dir
            .open(OBSP_BACKUP_FILENAME)
            .unwrap()
            .read_to_end(&mut bak_after)
            .unwrap();
        assert_eq!(bak_after, original_bak);
        drop(recovered);

        // Corrupt BOTH primary and backup -> degraded mode must surface explicit error on with_store
        // while Markdown notes remain readable and searchable.
        obs_dir.write(OBSP_STORE_FILENAME, b"CORRUPT_BOTH_1").unwrap();
        obs_dir.write(OBSP_BACKUP_FILENAME, b"CORRUPT_BOTH_2").unwrap();

        let embedder: Arc<dyn Embedder> = Arc::new(DeterministicTestEmbedder::default());
        let degraded =
            VaultEngine::open_with_options(&desc, false, false, None, embedder, false, false)
                .unwrap();
        assert!(degraded.store_degraded().is_some());
        let err = degraded.with_store(|s| Ok(s.stats())).unwrap_err();
        assert_eq!(err.code, ErrorCode::Conflict);
        assert_eq!(
            degraded.jail().read_text("Notes/Readable.md").unwrap().content,
            "# Readable\nVault prose.\n"
        );
        let search_res = degraded
            .search(&SearchRequest {
                query: "Vault prose".to_string(),
                mode: SearchMode::Bm25,
                filters: SearchFilters::default(),
                limit: 10,
                cursor: None,
                max_matches_per_file: 5,
                include_snippets: true,
            })
            .unwrap();
        assert_eq!(search_res.hits.len(), 1);

        // Repair store.obsp on disk and check staleness -> clears store_degraded and restores tasks!
        obs_dir.write(OBSP_STORE_FILENAME, &valid_primary).unwrap();
        assert!(degraded.check_external_store_or_vault_staleness().unwrap());
        assert!(degraded.store_degraded().is_none());
        let restored_count = degraded
            .with_store(|s| Ok(s.footer().tasks.len()))
            .unwrap();
        assert_eq!(restored_count, 2);
    }

    #[test]
    fn rewrite_store_note_path_on_empty_in_memory_engine_reloads_and_updates() {
        use crate::store::TaskPriority;

        let tmp = TempDir::new().unwrap();
        let vault_root = tmp.path();
        write_vault_file(vault_root, "Notes/Old.md", "# Old\n");

        let desc = test_descriptor(vault_root);
        let engine_a = VaultEngine::open_store_only(&desc, false, false).unwrap();
        let engine_b = VaultEngine::open_store_only(&desc, false, false).unwrap();

        // Both engines started with empty in-memory stores. Engine A now creates a task on disk.
        let task = engine_a
            .mutate_store(|s, _| {
                s.create_task(
                    "Linked Task",
                    None,
                    TaskPriority::Medium,
                    None,
                    None,
                    Some("Notes/Old.md".to_string()),
                    Vec::new(),
                    None,
                    None,
                    Vec::new(),
                )
            })
            .unwrap();

        // Engine B still has empty in-memory store, but must detect store.obsp on disk and rewrite!
        let changed = engine_b
            .rewrite_store_note_path("Notes/Old.md", "Archive/New.md")
            .unwrap();
        assert!(changed);

        let updated_ref = engine_b
            .with_store(|s| Ok(s.get_task(&task.id).unwrap().note_ref.clone()))
            .unwrap();
        assert_eq!(updated_ref.as_deref(), Some("Archive/New.md"));

        let fresh = VaultEngine::open_store_only(&desc, true, false).unwrap();
        let disk_ref = fresh
            .with_store(|s| Ok(s.get_task(&task.id).unwrap().note_ref.clone()))
            .unwrap();
        assert_eq!(disk_ref.as_deref(), Some("Archive/New.md"));
    }
}
