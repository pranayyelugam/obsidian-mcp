#![forbid(unsafe_code)]

pub mod bloom;
pub mod bm25;
pub mod cache;
pub mod graph;
pub mod hybrid;
pub mod merkle;
pub mod vector;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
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
    ChunkMerkleInput, FileMerkleMeta, MAX_MERKLE_HISTORY, MerkleDiffReport, MerkleHistory,
    build_file_meta, build_merkle_snapshot, diff_snapshots,
};
use crate::index::vector::{Embedder, VectorSlab};
use crate::parsers::base::{BaseNoteRecord, parse_base};
use crate::parsers::canvas::{CanvasNodeType, parse_canvas, to_semantic};
use crate::parsers::excalidraw::parse_excalidraw;
use crate::parsers::markdown::{
    BlockRefInfo, HeadingInfo, NoteChunk, TaskItem, parse_markdown_note,
};
use crate::security::{PathGate, VaultFileEntry, VaultJail};
use crate::store::{
    ReminderRecord, ReminderStatus, ReminderTrigger, VaultStore, now_epoch_ms,
    render_dashboard_markdown, render_project_board_markdown,
};

const PERSISTED_INDEX_META_VERSION: u32 = 2;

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
struct PersistedCacheMeta {
    schema_version: u32,
    docs: Vec<PersistedCacheDoc>,
    merkle_history: MerkleHistory,
    snapshot_hashes: VecDeque<String>,
}

impl From<&CachedParsedDoc> for PersistedCacheDoc {
    fn from(doc: &CachedParsedDoc) -> Self {
        let frontmatter_json = doc
            .frontmatter
            .as_ref()
            .and_then(|fm| serde_json::to_string(fm).ok());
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
            chunks: doc.chunks.clone(),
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
    snapshot_hashes: VecDeque<String>,
    store_merkle_hex: String,
    last_refresh_stats: RefreshStats,
    cache_hydrated: bool,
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
            snapshot_hashes: VecDeque::with_capacity(MAX_MERKLE_HISTORY),
            store_merkle_hex: String::new(),
            last_refresh_stats: RefreshStats::default(),
            cache_hydrated: false,
        }
    }

    fn vault_hash(&self) -> String {
        let file_root = self
            .merkle_history
            .latest()
            .map(|s| s.root_hex.clone())
            .unwrap_or_default();
        if self.store_merkle_hex.is_empty() {
            file_root
        } else {
            let combined = format!("{file_root}:{}", self.store_merkle_hex);
            blake3::hash(combined.as_bytes()).to_hex().to_string()
        }
    }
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
    state: RwLock<VaultIndexState>,
    store: RwLock<VaultStore>,
    store_notify: Arc<tokio::sync::Notify>,
}

impl VaultEngine {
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
        let store = VaultStore::open(&jail)?;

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
        let mut initial_state = VaultIndexState::empty(&model_id, dim);
        initial_state.store_merkle_hex = if store.is_empty() {
            String::new()
        } else {
            store.merkle_hex()
        };

        if enable_cache
            && let Some(ref dir) = cache_dir
            && let Ok(Some((meta, slab))) =
                cache::load_vault_cache::<PersistedCacheMeta>(dir, &model_id)
            && meta.schema_version == PERSISTED_INDEX_META_VERSION
            && slab.dim == dim
        {
            for pdoc in meta.docs {
                let cdoc = CachedParsedDoc::from(pdoc);
                initial_state
                    .cached_docs
                    .insert(cdoc.rel_path.clone(), cdoc);
            }
            initial_state.merkle_history = meta.merkle_history;
            initial_state.snapshot_hashes = meta.snapshot_hashes;
            initial_state.vector_slab = slab;
            initial_state.cache_hydrated = true;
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
            state: RwLock::new(initial_state),
            store: RwLock::new(store),
            store_notify: Arc::new(tokio::sync::Notify::new()),
        };

        engine.refresh()?;
        Ok(engine)
    }

    /// Incrementally scans the vault through `VaultJail`, reusing unchanged files by
    /// `(size, mtime_ns)` and reusing unchanged chunk embeddings by `embed_hash`.
    pub fn refresh(&self) -> VaultResult<()> {
        let _refresh_guard = self
            .refresh_lock
            .lock()
            .map_err(|_| VaultError::internal("refresh lock poisoned"))?;

        let walked = self.jail.walk_vault_files()?;
        let model_id = self.embedder.model_id();
        let embedder_enabled = self.embedder.is_enabled();
        let embed_dim = self.embedder.dim();

        // Snapshot reusable state without holding the write lock across disk reads & embedding.
        let (
            prev_cached_docs,
            mut reusable_vecs,
            mut merkle_history,
            mut snapshot_hashes,
            prev_images,
            cache_hydrated,
        ) = {
            let guard = self
                .state
                .read()
                .map_err(|_| VaultError::internal("index state read lock poisoned"))?;

            let mut vec_map: FxHashMap<[u8; 32], (Vec<i8>, f32)> = FxHashMap::default();
            if embedder_enabled
                && guard.vector_slab.dim == embed_dim
                && guard.vector_slab.model_id == model_id
            {
                vec_map.reserve(guard.vector_slab.len());
                for (idx, &eh) in guard.vector_slab.embed_hashes.iter().enumerate() {
                    if let Some(row) = guard.vector_slab.row_i8(idx) {
                        vec_map.insert(eh, (row.to_vec(), guard.vector_slab.scales[idx]));
                    }
                }
            }

            (
                guard.cached_docs.clone(),
                vec_map,
                guard.merkle_history.clone(),
                guard.snapshot_hashes.clone(),
                guard.image_files.clone(),
                guard.cache_hydrated,
            )
        };

        let mut reused_files = 0_usize;
        let mut reparsed_files = 0_usize;
        let mut new_cached_docs: FxHashMap<String, CachedParsedDoc> = FxHashMap::default();
        let mut ordered_docs: Vec<CachedParsedDoc> = Vec::new();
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

            if let Some(cached) = prev_cached_docs.get(&entry.rel_path)
                && cached.kind == kind
                && cached.size == entry.size
                && cached.mtime_ns == entry.mtime_ns
            {
                reused_files += 1;
                new_cached_docs.insert(entry.rel_path.clone(), cached.clone());
                if !cached.is_generated {
                    ordered_docs.push(cached.clone());
                }
                continue;
            }

            let read_res = match self.jail.read_text(&entry.rel_path) {
                Ok(r) => r,
                Err(err) => {
                    eprintln!("Skipping unreadable vault file '{}': {err}", entry.rel_path);
                    continue;
                }
            };

            let parsed_doc = match parse_vault_document(
                &entry,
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
            new_cached_docs.insert(entry.rel_path.clone(), parsed_doc.clone());
            if !parsed_doc.is_generated {
                ordered_docs.push(parsed_doc);
            }
        }

        let files_removed = prev_cached_docs
            .keys()
            .any(|p| !new_cached_docs.contains_key(p));

        // Build contiguous docs, chunks, graph inputs, and Merkle file map.
        let mut docs: Vec<IndexedDocRecord> = Vec::with_capacity(ordered_docs.len());
        let mut path_to_doc_idx: FxHashMap<String, usize> =
            FxHashMap::with_capacity_and_hasher(ordered_docs.len(), Default::default());
        let mut chunks: Vec<IndexedChunkRecord> = Vec::new();
        let mut graph_inputs: Vec<GraphDocInput> = Vec::with_capacity(ordered_docs.len());
        let mut merkle_files: BTreeMap<String, FileMerkleMeta> = BTreeMap::new();
        let mut chunk_embed_hashes: Vec<[u8; 32]> = Vec::new();

        for (doc_idx, cdoc) in ordered_docs.iter().enumerate() {
            let doc_id = doc_idx as u32;
            let chunk_start = chunks.len();

            for (local_idx, ch) in cdoc.chunks.iter().enumerate() {
                let chunk_id = chunks.len() as u32;
                let eh = cdoc.file_merkle.embed_hashes[local_idx];
                chunk_embed_hashes.push(eh);
                chunks.push(IndexedChunkRecord {
                    chunk_id,
                    doc_id,
                    heading_path: ch.heading_path.clone(),
                    start_line: ch.start_line,
                    end_line: ch.end_line,
                    raw_text: ch.raw_text.clone(),
                    contextual_text: ch.contextual_text.clone(),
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

        // Rebuild BM25F inverted index.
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

        // Rebuild CSR Knowledge Graph.
        let graph = VaultGraph::build(&graph_inputs);

        // Incremental chunk-level vector embedding reuse.
        let mut reused_chunks = 0_usize;
        let mut reembedded_chunks = 0_usize;
        let mut new_slab = VectorSlab::new(model_id, if embedder_enabled { embed_dim } else { 0 });

        if embedder_enabled && embed_dim > 0 {
            let mut missing_texts: Vec<String> = Vec::new();
            let mut missing_hashes: Vec<[u8; 32]> = Vec::new();
            let mut seen_missing: FxHashSet<[u8; 32]> = FxHashSet::default();

            for (chunk_idx, &eh) in chunk_embed_hashes.iter().enumerate() {
                if reusable_vecs.contains_key(&eh) {
                    reused_chunks += 1;
                } else if seen_missing.insert(eh) {
                    missing_hashes.push(eh);
                    missing_texts.push(chunks[chunk_idx].contextual_text.clone());
                }
            }

            if !missing_texts.is_empty() {
                let embedded = self.embedder.embed_batch(&missing_texts)?;
                if embedded.len() != missing_texts.len() {
                    return Err(VaultError::internal(
                        "embedder returned mismatched batch vector count",
                    ));
                }
                reembedded_chunks = missing_texts.len();
                for (eh, vec_f32) in missing_hashes.into_iter().zip(embedded) {
                    let mut tmp = VectorSlab::new(model_id, embed_dim);
                    tmp.push_f32(&vec_f32, eh)?;
                    if let Some(row) = tmp.row_i8(0) {
                        reusable_vecs.insert(eh, (row.to_vec(), tmp.scales[0]));
                    }
                }
            }

            new_slab.data.reserve(chunk_embed_hashes.len() * embed_dim);
            new_slab.scales.reserve(chunk_embed_hashes.len());
            new_slab.embed_hashes.reserve(chunk_embed_hashes.len());

            for &eh in &chunk_embed_hashes {
                let (row_i8, scale) = reusable_vecs.get(&eh).ok_or_else(|| {
                    VaultError::internal("missing quantized vector after incremental embed")
                })?;
                new_slab.data.extend_from_slice(row_i8);
                new_slab.scales.push(*scale);
                new_slab.embed_hashes.push(eh);
            }
        }

        // Build Merkle snapshot and push to history if vault root changed or history empty.
        let now_ns = Timestamp::now().as_nanosecond();
        let snapshot = build_merkle_snapshot(merkle_files, now_ns);
        let root_changed = merkle_history
            .latest()
            .is_none_or(|prev| prev.root_hash != snapshot.root_hash);

        if root_changed {
            if snapshot_hashes.len() >= MAX_MERKLE_HISTORY {
                snapshot_hashes.pop_front();
            }
            snapshot_hashes.push_back(snapshot.root_hex.clone());
            merkle_history.push(snapshot);
        }

        let images_changed = prev_images != image_files;
        let anything_changed = !cache_hydrated
            || root_changed
            || reparsed_files > 0
            || files_removed
            || reembedded_chunks > 0
            || images_changed;

        let refresh_stats = RefreshStats {
            reused_files,
            reparsed_files,
            reused_chunks,
            reembedded_chunks,
        };

        let persisted_meta = if self.enable_cache && self.cache_dir.is_some() && anything_changed {
            let persisted_docs: Vec<PersistedCacheDoc> = new_cached_docs
                .values()
                .map(PersistedCacheDoc::from)
                .collect();
            Some((
                PersistedCacheMeta {
                    schema_version: PERSISTED_INDEX_META_VERSION,
                    docs: persisted_docs,
                    merkle_history: merkle_history.clone(),
                    snapshot_hashes: snapshot_hashes.clone(),
                },
                new_slab.clone(),
            ))
        } else {
            None
        };

        {
            let mut guard = self
                .state
                .write()
                .map_err(|_| VaultError::internal("index state write lock poisoned"))?;
            guard.cached_docs = new_cached_docs;
            guard.docs = docs;
            guard.path_to_doc_idx = path_to_doc_idx;
            guard.chunks = chunks;
            guard.bm25 = bm25;
            guard.graph = graph;
            guard.vector_slab = new_slab;
            guard.image_files = image_files;
            guard.merkle_history = merkle_history;
            guard.snapshot_hashes = snapshot_hashes;
            guard.last_refresh_stats = refresh_stats;
            guard.cache_hydrated = true;
        }

        if let (Some(dir), Some((meta, slab))) = (&self.cache_dir, persisted_meta) {
            cache::save_vault_cache(dir, model_id, &meta, &slab)?;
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
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        guard.vault_hash()
    }

    pub fn last_refresh_stats(&self) -> RefreshStats {
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        guard.last_refresh_stats
    }

    pub fn search(&self, req: &SearchRequest) -> VaultResult<SearchResponse> {
        let guard = self
            .state
            .read()
            .map_err(|_| VaultError::internal("index state read lock poisoned"))?;
        let vault_hash = guard.vault_hash();
        execute_search(
            req,
            &guard.docs,
            &guard.chunks,
            &guard.bm25,
            &guard.graph,
            &guard.vector_slab,
            self.embedder.as_ref(),
            &vault_hash,
        )
    }

    pub fn stats(&self) -> VaultStats {
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut note_count = 0_usize;
        let mut excalidraw_count = 0_usize;
        let mut canvas_count = 0_usize;
        let mut base_count = 0_usize;
        let mut unique_tags: FxHashSet<String> = FxHashSet::default();

        for doc in &guard.docs {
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

        VaultStats {
            vault_name: self.descriptor.name.clone(),
            vault_hash: guard.vault_hash(),
            note_count,
            excalidraw_count,
            canvas_count,
            base_count,
            image_count: guard.image_files.len(),
            chunk_count: guard.chunks.len(),
            term_count: guard.bm25.term_count(),
            tag_count: unique_tags.len(),
            semantic_enabled: self.embedder.is_enabled(),
            model_id: self.embedder.model_id().to_string(),
            vector_count: guard.vector_slab.len(),
        }
    }

    pub fn list_tags(&self, prefix: Option<&str>, limit: usize) -> Vec<TagCount> {
        if limit == 0 {
            return Vec::new();
        }
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        let norm_prefix = prefix
            .map(|p| p.trim().trim_start_matches('#').to_lowercase())
            .filter(|p| !p.is_empty());

        let mut counts: FxHashMap<String, usize> = FxHashMap::default();
        for doc in &guard.docs {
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

        let mut out: Vec<TagCount> = counts
            .into_iter()
            .map(|(tag, count)| TagCount { tag, count })
            .collect();
        out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.tag.cmp(&b.tag)));
        out.truncate(limit);
        out
    }

    pub fn list_properties(&self, limit: usize) -> Vec<PropertySchemaEntry> {
        if limit == 0 {
            return Vec::new();
        }
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut props: FxHashMap<String, (usize, BTreeSet<String>)> = FxHashMap::default();

        for doc in &guard.docs {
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
        out
    }

    pub fn recent_files(&self, folder: Option<&str>, limit: usize) -> Vec<RecentFileInfo> {
        if limit == 0 {
            return Vec::new();
        }
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        let norm_folder = folder
            .map(|f| f.trim().replace('\\', "/").trim_matches('/').to_string())
            .filter(|f| !f.is_empty());

        let mut items: Vec<RecentFileInfo> = guard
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

        items.sort_by(|a, b| {
            b.mtime_ns
                .cmp(&a.mtime_ns)
                .then_with(|| a.rel_path.cmp(&b.rel_path))
        });
        items.truncate(limit);
        items
    }

    /// Computes a structural Merkle diff against `since_hash` (or the previous snapshot when `None`).
    pub fn diff_since(&self, since_hash: Option<&str>) -> VaultResult<MerkleDiffReport> {
        let guard = self
            .state
            .read()
            .map_err(|_| VaultError::internal("index state read lock poisoned"))?;
        let latest = guard
            .merkle_history
            .latest()
            .ok_or_else(|| VaultError::internal("no merkle snapshot available"))?;

        let old = match since_hash.map(str::trim).filter(|s| !s.is_empty()) {
            Some(prefix) => guard.merkle_history.get_by_prefix(prefix).ok_or_else(|| {
                VaultError::not_found(format!(
                    "no merkle snapshot found matching prefix '{prefix}'"
                ))
            })?,
            None => {
                let prev_opt = if guard.snapshot_hashes.len() >= 2 {
                    let prev_hex = &guard.snapshot_hashes[guard.snapshot_hashes.len() - 2];
                    guard.merkle_history.get_by_prefix(prev_hex)
                } else {
                    None
                };
                prev_opt.unwrap_or(latest)
            }
        };

        Ok(diff_snapshots(old, latest))
    }

    pub fn get_doc(&self, rel_path: &str) -> Option<IndexedDocRecord> {
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        guard
            .path_to_doc_idx
            .get(rel_path)
            .and_then(|&idx| guard.docs.get(idx).cloned())
    }

    pub fn backlinks(&self, rel_path: &str) -> VaultResult<Vec<GraphBacklink>> {
        let guard = self
            .state
            .read()
            .map_err(|_| VaultError::internal("index state read lock poisoned"))?;
        guard.graph.backlinks(rel_path)
    }

    pub fn outlinks(&self, rel_path: &str) -> VaultResult<Vec<GraphOutlink>> {
        let guard = self
            .state
            .read()
            .map_err(|_| VaultError::internal("index state read lock poisoned"))?;
        guard.graph.outlinks(rel_path)
    }

    pub fn neighborhood(
        &self,
        rel_path: &str,
        hops: usize,
        limit: usize,
    ) -> VaultResult<GraphNeighborhood> {
        let guard = self
            .state
            .read()
            .map_err(|_| VaultError::internal("index state read lock poisoned"))?;
        guard.graph.neighborhood(rel_path, hops, limit)
    }

    pub fn orphans(&self) -> Vec<String> {
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        guard.graph.orphans()
    }

    pub fn hubs(&self, limit: usize) -> Vec<HubEntry> {
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        guard.graph.hubs(limit)
    }

    pub fn unresolved(&self) -> Vec<UnresolvedLink> {
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        guard.graph.unresolved()
    }

    pub fn shortest_path(&self, from: &str, to: &str) -> VaultResult<Option<Vec<String>>> {
        let guard = self
            .state
            .read()
            .map_err(|_| VaultError::internal("index state read lock poisoned"))?;
        guard.graph.shortest_path(from, to)
    }

    pub fn base_records(&self) -> Vec<BaseNoteRecord> {
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        guard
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

                let links = guard
                    .graph
                    .outlinks(&doc.rel_path)
                    .map(|ols| {
                        ols.into_iter()
                            .map(|ol| ol.resolved_path.unwrap_or(ol.raw_target))
                            .collect()
                    })
                    .unwrap_or_default();
                let backlinks = guard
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
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        guard.image_files.clone()
    }

    pub fn store_notify(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.store_notify)
    }

    pub fn enable_projections(&self) -> bool {
        self.enable_projections
    }

    pub fn with_store<T>(&self, f: impl FnOnce(&VaultStore) -> VaultResult<T>) -> VaultResult<T> {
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
        if self.jail.is_read_only() {
            return Err(VaultError::read_only("vault is open in read-only mode"));
        }

        let (result, committed, next_hex) = {
            let mut store = self
                .store
                .write()
                .map_err(|_| VaultError::internal("store write lock poisoned"))?;
            let result = f(&mut store, &self.jail)?;
            let committed = if store.is_dirty() {
                store.commit(&self.jail)?
            } else {
                false
            };
            if committed && self.enable_projections {
                sync_store_projections(&self.jail, &store)?;
            }
            let next_hex = if store.is_empty() {
                String::new()
            } else {
                store.merkle_hex()
            };
            (result, committed, next_hex)
        };

        if committed {
            let mut state = self
                .state
                .write()
                .map_err(|_| VaultError::internal("index state write lock poisoned"))?;
            state.store_merkle_hex = next_hex;
            drop(state);
            self.store_notify.notify_waiters();
        }

        Ok(result)
    }

    pub fn compact_store(&self) -> VaultResult<()> {
        if self.jail.is_read_only() {
            return Err(VaultError::read_only("vault is open in read-only mode"));
        }

        let next_hex = {
            let mut store = self
                .store
                .write()
                .map_err(|_| VaultError::internal("store write lock poisoned"))?;
            store.compact(&self.jail)?;
            if self.enable_projections {
                sync_store_projections(&self.jail, &store)?;
            }
            if store.is_empty() {
                String::new()
            } else {
                store.merkle_hex()
            }
        };

        let mut state = self
            .state
            .write()
            .map_err(|_| VaultError::internal("index state write lock poisoned"))?;
        state.store_merkle_hex = next_hex;
        drop(state);
        self.store_notify.notify_waiters();
        Ok(())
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
            if store.is_empty() {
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
            if store.is_empty() {
                return Ok(0);
            }
        }
        self.mutate_store(|s, _| Ok(s.rewrite_note_prefix(from_prefix, to_prefix)))
    }
}

fn reminder_is_triggerable_now(rem: &ReminderRecord, now_ms: i64) -> bool {
    match rem.status {
        ReminderStatus::Pending => true,
        ReminderStatus::Snoozed => rem.snooze_until_ms.is_some_and(|until| until <= now_ms),
        ReminderStatus::Fired | ReminderStatus::Dismissed => false,
    }
}

fn write_projection_if_changed(jail: &VaultJail, rel_path: &str, content: &str) -> VaultResult<()> {
    match jail.read_text(rel_path) {
        Ok(existing) if existing.content == content => return Ok(()),
        Ok(_) => {}
        Err(e) if e.code == ErrorCode::NotFound => {}
        Err(e) => return Err(e),
    }
    jail.write_atomic(rel_path, content, false, None)?;
    Ok(())
}

fn sync_store_projections(jail: &VaultJail, store: &VaultStore) -> VaultResult<()> {
    let now_ms = now_epoch_ms();
    let dashboard = render_dashboard_markdown(store, now_ms);
    write_projection_if_changed(jail, "Spaces/_dashboard.md", &dashboard)?;

    for project in store.footer().projects.values() {
        if project.archived {
            continue;
        }
        let Some(space) = store.footer().spaces.get(&project.space_id) else {
            continue;
        };
        if space.archived {
            continue;
        }
        let board_path = format!("Spaces/{}/{}/_board.md", space.slug, project.slug);
        let board = render_project_board_markdown(store, space, project, now_ms);
        write_projection_if_changed(jail, &board_path, &board)?;
    }

    Ok(())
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
                is_generated: false,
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
        assert!(engine.jail().exists("Spaces/work/alpha/_board.md").unwrap());
        let board_text = engine
            .jail()
            .read_text("Spaces/work/alpha/_board.md")
            .unwrap()
            .content;
        assert!(board_text.contains("UniqueProjectionTaskToken"));

        engine.refresh().unwrap();
        assert_eq!(engine.stats().note_count, initial_note_count);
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
}
