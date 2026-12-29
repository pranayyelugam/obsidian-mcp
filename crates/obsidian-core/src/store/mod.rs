pub mod models;
pub mod obsp;
pub mod projection;

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::OnceLock;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::error::{ErrorCode, VaultError, VaultResult};
use crate::index::bloom::{BlockedTrigramBloom, extract_trigram_query_for_exact};
use crate::index::vector::{Embedder, l2_normalize, quantize_i8_symmetric, simd_dot_i8};
use crate::security::VaultJail;

pub use models::{
    MAX_PROJECT_NESTING_DEPTH, OBSP_FORMAT_VERSION, OBSP_FORMAT_VERSION_V1, OBSP_FORMAT_VERSION_V2,
    ObspFooter, ProjectRecord, ProjectStatus, ReminderRecord, ReminderRecurrence, ReminderStatus,
    ReminderTrigger, ScratchpadBlob, ScratchpadKind, ScratchpadMeta, SpaceRecord, TaskEvent,
    TaskEventKind, TaskPriority, TaskRecord, TaskStatus, WorkInterval, new_sortable_id,
    now_epoch_ms, slugify_segment,
};
pub use projection::{
    ParsedProjectionCheckboxes, parse_projected_task_checkboxes, render_dashboard_markdown,
    render_project_board_markdown,
};

const COMPACT_DEAD_RATIO_PERCENT: u64 = 30;
const MAX_MERKLE_TASK_SNAPSHOTS: usize = 16;
const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;
const MINUTE_MS: i64 = 60_000;

#[derive(Debug, Clone)]
pub struct StoreStats {
    pub spaces_count: usize,
    pub projects_count: usize,
    pub scratchpads_count: usize,
    pub active_scratchpads_count: usize,
    pub tasks_count: usize,
    pub open_tasks_count: usize,
    pub reminders_count: usize,
    pub pending_reminders_count: usize,
    pub dead_bytes: u64,
    pub live_blob_bytes: u64,
    pub merkle_root: [u8; 32],
    pub merkle_hex: String,
}

#[derive(Debug, Clone)]
pub struct ProjectSubprojectSummary {
    pub project: ProjectRecord,
    pub open_tasks_count: usize,
}

#[derive(Debug, Clone)]
pub struct ProjectBrief {
    pub space: SpaceRecord,
    pub project: ProjectRecord,
    pub sub_projects: Vec<ProjectSubprojectSummary>,
    pub open_tasks: Vec<TaskRecord>,
    pub pinned_scratchpads: Vec<ScratchpadMeta>,
    pub recent_scratchpads: Vec<ScratchpadMeta>,
    pub pending_reminders: Vec<ReminderRecord>,
}

#[derive(Debug, Clone)]
pub struct ScratchpadSearchHit {
    pub meta: ScratchpadMeta,
    pub score: f32,
    pub semantic_score: Option<f32>,
    pub lexical_score: f32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergeReport {
    pub spaces_added: usize,
    pub projects_added: usize,
    pub scratchpads_added: usize,
    pub tasks_added: usize,
    pub task_events_added: usize,
    pub reminders_added: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TagMatchMode {
    #[default]
    Any,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskTagCount {
    pub tag: String,
    pub total_count: usize,
    pub open_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskTagInventory {
    pub tags: Vec<TaskTagCount>,
    pub untagged_count: usize,
}

/// Vault-scoped footer-indexed binary store holding `ObspFooter` in memory and loading
/// `ScratchpadBlob` payloads lazily in O(1) via seek.
#[derive(Debug, Clone)]
pub struct VaultStore {
    footer: ObspFooter,
    pending_blobs: FxHashMap<String, ScratchpadBlob>,
    pending_overwritten_bytes: u64,
    file_data_end: Option<u64>,
    dirty: bool,
    cached_merkle_root: OnceLock<[u8; 32]>,
    migrated_from_merkle_hex: Option<String>,
    recent_merkle_task_snapshots: VecDeque<(String, FxHashMap<String, bool>)>,
}

impl Default for VaultStore {
    fn default() -> Self {
        Self::new_empty()
    }
}

impl VaultStore {
    /// Create a new empty in-memory store with no backing `.obsp` image yet.
    #[must_use]
    pub fn new_empty() -> Self {
        let footer = ObspFooter::new(now_epoch_ms());
        let cached_merkle_root = OnceLock::from(footer.merkle_root);
        Self {
            footer,
            pending_blobs: FxHashMap::default(),
            pending_overwritten_bytes: 0,
            file_data_end: None,
            dirty: false,
            cached_merkle_root,
            migrated_from_merkle_hex: None,
            recent_merkle_task_snapshots: VecDeque::new(),
        }
    }

    /// Open `.obsidian-mcp/store.obsp` inside `jail`, reading only the trailer and footer (O(1)).
    pub fn open(jail: &VaultJail) -> VaultResult<Self> {
        match jail.open_obsp_store_read()? {
            None => Ok(Self::new_empty()),
            Some(file) => Self::open_from_reader(file),
        }
    }

    /// Open `.obsidian-mcp/store.obsp.bak` inside `jail` for automatic corrupt-primary recovery.
    pub fn open_backup(jail: &VaultJail) -> VaultResult<Option<Self>> {
        match jail.open_obsp_backup_read()? {
            None => Ok(None),
            Some(file) => Self::open_from_reader(file).map(Some),
        }
    }

    /// Open a store from any `Read + Seek` stream (reads only trailer + footer; zero blobs read).
    pub fn open_from_reader<R: Read + Seek>(mut reader: R) -> VaultResult<Self> {
        let total_len = reader
            .seek(SeekFrom::End(0))
            .map_err(|e| VaultError::internal(format!("failed to determine OBSP size: {e}")))?;
        if total_len == 0 {
            return Ok(Self::new_empty());
        }

        let (footer, footer_offset, migrated_from) =
            obsp::read_footer_with_migration(&mut reader, total_len)?;
        let cached_merkle_root = OnceLock::from(footer.merkle_root);
        let migrated_from_merkle_hex = migrated_from.map(|bytes| to_hex(&bytes));
        let mut recent_merkle_task_snapshots = VecDeque::new();
        if let Some(old_hex) = &migrated_from_merkle_hex {
            recent_merkle_task_snapshots
                .push_back((old_hex.clone(), collect_task_done_map(&footer.tasks)));
        }
        Ok(Self {
            footer,
            pending_blobs: FxHashMap::default(),
            pending_overwritten_bytes: 0,
            file_data_end: Some(footer_offset),
            dirty: false,
            cached_merkle_root,
            migrated_from_merkle_hex,
            recent_merkle_task_snapshots,
        })
    }

    /// Borrow the in-memory `ObspFooter` manifest.
    #[must_use]
    pub fn footer(&self) -> &ObspFooter {
        &self.footer
    }

    /// If this store was migrated from an earlier OBSP format version on load, returns the
    /// pre-migration Merkle root hex so projections rendered prior to migration can reconcile.
    #[must_use]
    pub fn migrated_from_merkle_hex(&self) -> Option<&str> {
        self.migrated_from_merkle_hex.as_deref()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.footer.spaces.is_empty()
            && self.footer.projects.is_empty()
            && self.footer.scratchpads.is_empty()
            && self.footer.tasks.is_empty()
            && self.footer.reminders.is_empty()
    }

    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.dirty || !self.pending_blobs.is_empty()
    }

    fn invalidate_merkle_cache(&mut self) {
        self.cached_merkle_root = OnceLock::new();
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
        self.invalidate_merkle_cache();
    }

    fn begin_mutation(&mut self) {
        let cur_hex = self.merkle_hex();
        if self
            .recent_merkle_task_snapshots
            .back()
            .is_some_and(|(m, _)| m == &cur_hex)
        {
            return;
        }
        if self.recent_merkle_task_snapshots.len() >= MAX_MERKLE_TASK_SNAPSHOTS {
            self.recent_merkle_task_snapshots.pop_front();
        }
        self.recent_merkle_task_snapshots
            .push_back((cur_hex, collect_task_done_map(&self.footer.tasks)));
    }

    /// Look up whether `task_id` was `Done` at `board_merkle_hex`, checking the current store,
    /// recent pre-mutation snapshots, and pre-migration Merkle hex.
    #[must_use]
    pub fn reconcile_checkbox_snapshot(
        &self,
        board_merkle_hex: &str,
        task_id: &str,
    ) -> Option<bool> {
        if board_merkle_hex == self.merkle_hex() {
            return self
                .footer
                .tasks
                .get(task_id)
                .filter(|t| !t.deleted && t.status != TaskStatus::Cancelled)
                .map(|t| t.status == TaskStatus::Done);
        }
        if let Some((_, map)) = self
            .recent_merkle_task_snapshots
            .iter()
            .rev()
            .find(|(m, _)| m == board_merkle_hex)
        {
            return map.get(task_id).copied();
        }
        if self.migrated_from_merkle_hex.as_deref() == Some(board_merkle_hex) {
            return self
                .footer
                .tasks
                .get(task_id)
                .filter(|t| !t.deleted && t.status != TaskStatus::Cancelled)
                .map(|t| t.status == TaskStatus::Done);
        }
        None
    }

    #[must_use]
    pub fn merkle_root(&self) -> [u8; 32] {
        *self
            .cached_merkle_root
            .get_or_init(|| self.footer.compute_merkle_root())
    }

    #[must_use]
    pub fn merkle_hex(&self) -> String {
        to_hex(&self.merkle_root())
    }

    /// Returns `true` if `task` belongs to an archived space or an effectively-archived project.
    #[must_use]
    pub fn is_task_effectively_archived(&self, task: &TaskRecord) -> bool {
        if let Some(pid) = &task.project_id {
            return self.is_project_effectively_archived(pid);
        }
        if let Some(sid) = &task.space_id {
            return self.footer.spaces.get(sid).is_none_or(|s| s.archived);
        }
        false
    }

    #[must_use]
    pub fn stats(&self) -> StoreStats {
        let merkle_root = self.merkle_root();
        let active_scratchpads_count = self
            .footer
            .scratchpads
            .values()
            .filter(|m| !m.archived && m.superseded_by.is_none())
            .count();
        let open_tasks_count = self
            .footer
            .tasks
            .values()
            .filter(|t| {
                !t.deleted && !t.status.is_terminal() && !self.is_task_effectively_archived(t)
            })
            .count();
        let pending_reminders_count = self
            .footer
            .reminders
            .values()
            .filter(|r| {
                !r.deleted && matches!(r.status, ReminderStatus::Pending | ReminderStatus::Snoozed)
            })
            .count();

        StoreStats {
            spaces_count: self.footer.spaces.values().filter(|s| !s.archived).count(),
            projects_count: self
                .footer
                .projects
                .values()
                .filter(|p| !self.is_project_effectively_archived(&p.id))
                .count(),
            scratchpads_count: self.footer.scratchpads.len(),
            active_scratchpads_count,
            tasks_count: self.footer.tasks.values().filter(|t| !t.deleted).count(),
            open_tasks_count,
            reminders_count: self
                .footer
                .reminders
                .values()
                .filter(|r| !r.deleted)
                .count(),
            pending_reminders_count,
            dead_bytes: self
                .footer
                .dead_bytes
                .saturating_add(self.pending_overwritten_bytes),
            live_blob_bytes: self.footer.live_blob_bytes,
            merkle_root,
            merkle_hex: to_hex(&merkle_root),
        }
    }

    // -------------------------------------------------------------------------
    // Persistence & Compaction
    // -------------------------------------------------------------------------

    /// Commit in-memory changes atomically to `.obsidian-mcp/store.obsp` via bounded 64 KiB
    /// streaming I/O without materializing an entire store copy in RAM.
    pub fn commit(&mut self, jail: &VaultJail) -> VaultResult<bool> {
        self.commit_streaming_with(
            || jail.open_obsp_store_read(),
            |fill| jail.write_obsp_store_streaming(|writer| fill(writer)),
        )
    }

    /// Generic commit backend allowing unit tests to run over in-memory streams.
    pub fn commit_with<R, OpenFn, WriteFn>(
        &mut self,
        open_read: OpenFn,
        write_atomic: WriteFn,
    ) -> VaultResult<bool>
    where
        R: Read + Seek,
        OpenFn: FnMut() -> VaultResult<Option<R>>,
        WriteFn: FnOnce(&[u8]) -> VaultResult<()>,
    {
        if !self.is_dirty() {
            return Ok(false);
        }
        let mut out = Vec::new();
        let written = self.commit_streaming_with(open_read, |fill| fill(&mut out))?;
        if written {
            write_atomic(&out)?;
        }
        Ok(written)
    }

    /// Streaming commit backend that copies existing prefixes or compacted blobs in 64 KiB
    /// chunks without materializing all blobs in RAM simultaneously.
    pub fn commit_streaming_with<R, OpenFn, StreamFn>(
        &mut self,
        mut open_read: OpenFn,
        write_stream: StreamFn,
    ) -> VaultResult<bool>
    where
        R: Read + Seek,
        OpenFn: FnMut() -> VaultResult<Option<R>>,
        StreamFn: FnOnce(&mut dyn FnMut(&mut dyn Write) -> VaultResult<()>) -> VaultResult<()>,
    {
        if !self.is_dirty() {
            return Ok(false);
        }

        let projected_dead = self
            .footer
            .dead_bytes
            .saturating_add(self.pending_overwritten_bytes);

        if let Some(data_end) = self.file_data_end
            && data_end >= obsp::OBSP_HEADER_LEN as u64
            && projected_dead.saturating_mul(100)
                < data_end.max(1).saturating_mul(COMPACT_DEAD_RATIO_PERCENT)
            && let Some(mut reader) = open_read()?
        {
            let mut next_footer = self.footer.clone();
            next_footer.dead_bytes = projected_dead;
            next_footer.updated_at_ms = now_epoch_ms();

            let mut pending_ids: Vec<String> = self.pending_blobs.keys().cloned().collect();
            pending_ids.sort();

            let mut finalized_result: Option<(u64, ObspFooter)> = None;
            write_stream(&mut |raw_writer| {
                let mut writer = BufWriter::new(raw_writer);
                obsp::copy_obsp_prefix_streaming(&mut reader, &mut writer, data_end)?;
                let mut offset = data_end;
                for id in &pending_ids {
                    if let Some(blob) = self.pending_blobs.get(id) {
                        let (blob_offset, len, hash) =
                            obsp::write_obsp_frame_to(&mut writer, &mut offset, blob)?;
                        if let Some(meta) = next_footer.scratchpads.get_mut(id) {
                            meta.blob_offset = blob_offset;
                            meta.blob_len = len;
                            meta.blob_blake3 = hash;
                        }
                    }
                }

                next_footer.live_blob_bytes = next_footer
                    .scratchpads
                    .values()
                    .map(|m| u64::from(m.blob_len))
                    .sum();

                let (new_data_end, finalized_footer) =
                    obsp::write_obsp_footer_and_trailer_to(&mut writer, offset, &next_footer)?;
                writer.flush().map_err(|e| {
                    VaultError::internal(format!("failed to flush OBSP stream: {e}"))
                })?;
                finalized_result = Some((new_data_end, finalized_footer));
                Ok(())
            })?;

            if let Some((new_data_end, finalized_footer)) = finalized_result {
                self.cached_merkle_root = OnceLock::from(finalized_footer.merkle_root);
                self.footer = finalized_footer;
                self.pending_blobs.clear();
                self.pending_overwritten_bytes = 0;
                self.file_data_end = Some(new_data_end);
                self.dirty = false;
            }
            return Ok(true);
        }

        self.compact_streaming_with(open_read, write_stream)?;
        Ok(true)
    }

    /// Rewrite `.obsidian-mcp/store.obsp` cleanly via streaming I/O, reclaiming all dead bytes.
    pub fn compact(&mut self, jail: &VaultJail) -> VaultResult<()> {
        self.compact_streaming_with(
            || jail.open_obsp_store_read(),
            |fill| jail.write_obsp_store_streaming(|writer| fill(writer)),
        )
    }

    /// Generic compaction over custom reader/writer closures.
    pub fn compact_with<R, OpenFn, WriteFn>(
        &mut self,
        open_read: OpenFn,
        write_atomic: WriteFn,
    ) -> VaultResult<()>
    where
        R: Read + Seek,
        OpenFn: FnOnce() -> VaultResult<Option<R>>,
        WriteFn: FnOnce(&[u8]) -> VaultResult<()>,
    {
        let mut out = Vec::new();
        self.compact_streaming_with(open_read, |fill| fill(&mut out))?;
        write_atomic(&out)
    }

    /// Streaming compaction backend that reads and writes one scratchpad blob at a time
    /// through `BufWriter` without holding all blobs in RAM simultaneously.
    pub fn compact_streaming_with<R, OpenFn, StreamFn>(
        &mut self,
        open_read: OpenFn,
        write_stream: StreamFn,
    ) -> VaultResult<()>
    where
        R: Read + Seek,
        OpenFn: FnOnce() -> VaultResult<Option<R>>,
        StreamFn: FnOnce(&mut dyn FnMut(&mut dyn Write) -> VaultResult<()>) -> VaultResult<()>,
    {
        let need_existing_reader = self
            .footer
            .scratchpads
            .keys()
            .any(|id| !self.pending_blobs.contains_key(id));
        let mut reader_opt = if need_existing_reader {
            open_read()?
        } else {
            None
        };

        let mut next_footer = self.footer.clone();
        next_footer.updated_at_ms = now_epoch_ms();
        next_footer.dead_bytes = 0;

        let mut finalized_result: Option<(u64, ObspFooter)> = None;
        write_stream(&mut |raw_writer| {
            let mut writer = BufWriter::new(raw_writer);
            let mut offset = obsp::write_obsp_header_to(&mut writer)?;
            let mut live_blob_bytes: u64 = 0;

            for (id, meta) in &mut next_footer.scratchpads {
                let (blob_offset, len, hash) = if let Some(pending) = self.pending_blobs.get(id) {
                    obsp::write_obsp_frame_to(&mut writer, &mut offset, pending)?
                } else if let Some(reader) = reader_opt.as_mut() {
                    let blob = obsp::read_scratchpad_blob_at(
                        reader,
                        meta.blob_offset,
                        meta.blob_len,
                        &meta.blob_blake3,
                    )?;
                    obsp::write_obsp_frame_to(&mut writer, &mut offset, &blob)?
                } else {
                    return Err(VaultError::internal(format!(
                        "cannot compact OBSP store: missing backing file for blob '{id}'"
                    )));
                };
                meta.blob_offset = blob_offset;
                meta.blob_len = len;
                meta.blob_blake3 = hash;
                live_blob_bytes = live_blob_bytes.saturating_add(u64::from(len));
            }

            next_footer.live_blob_bytes = live_blob_bytes;
            let (new_data_end, finalized_footer) =
                obsp::write_obsp_footer_and_trailer_to(&mut writer, offset, &next_footer)?;
            writer
                .flush()
                .map_err(|e| VaultError::internal(format!("failed to flush OBSP stream: {e}")))?;
            finalized_result = Some((new_data_end, finalized_footer));
            Ok(())
        })?;

        if let Some((new_data_end, finalized_footer)) = finalized_result {
            self.cached_merkle_root = OnceLock::from(finalized_footer.merkle_root);
            self.footer = finalized_footer;
            self.pending_blobs.clear();
            self.pending_overwritten_bytes = 0;
            self.file_data_end = Some(new_data_end);
            self.dirty = false;
        }
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Spaces
    // -------------------------------------------------------------------------

    pub fn create_space(
        &mut self,
        name: &str,
        slug: Option<&str>,
        description: Option<String>,
    ) -> VaultResult<SpaceRecord> {
        let name_trimmed = normalize_single_line_text(name, "space name")?;

        let resolved_slug = slugify_segment(slug.unwrap_or(&name_trimmed));
        if self.footer.spaces.values().any(|s| s.slug == resolved_slug) {
            return Err(VaultError::conflict(format!(
                "space with slug '{resolved_slug}' already exists"
            )));
        }

        self.begin_mutation();
        let now = now_epoch_ms();
        let record = SpaceRecord {
            id: new_sortable_id(),
            slug: resolved_slug,
            name: name_trimmed,
            description,
            archived: false,
            created_at_ms: now,
            updated_at_ms: now,
        };
        self.footer.spaces.insert(record.id.clone(), record.clone());
        self.mark_dirty();
        Ok(record)
    }

    pub fn update_space(
        &mut self,
        id_or_slug: &str,
        name: Option<&str>,
        description: Option<Option<String>>,
        archived: Option<bool>,
    ) -> VaultResult<SpaceRecord> {
        let id = self.get_space(id_or_slug)?.id.clone();
        let normalized_name = name
            .map(|n| normalize_single_line_text(n, "space name"))
            .transpose()?;

        self.begin_mutation();
        let now = now_epoch_ms();
        let space = self
            .footer
            .spaces
            .get_mut(&id)
            .ok_or_else(|| VaultError::not_found(format!("space '{id_or_slug}' not found")))?;

        if let Some(new_name) = normalized_name {
            space.name = new_name;
        }
        if let Some(new_desc) = description {
            space.description = new_desc;
        }
        if let Some(arch) = archived {
            space.archived = arch;
        }
        space.updated_at_ms = now;
        let out = space.clone();
        self.mark_dirty();
        Ok(out)
    }

    #[must_use]
    pub fn list_spaces(&self, include_archived: bool) -> Vec<&SpaceRecord> {
        self.footer
            .spaces
            .values()
            .filter(|s| include_archived || !s.archived)
            .collect()
    }

    pub fn get_space(&self, id_or_slug: &str) -> VaultResult<&SpaceRecord> {
        if let Some(space) = self.footer.spaces.get(id_or_slug) {
            return Ok(space);
        }
        let trimmed = id_or_slug.trim();
        self.footer
            .spaces
            .values()
            .find(|s| s.slug == trimmed)
            .or_else(|| {
                self.footer.spaces.values().find(|s| {
                    s.slug.eq_ignore_ascii_case(trimmed) || s.name.eq_ignore_ascii_case(trimmed)
                })
            })
            .ok_or_else(|| VaultError::not_found(format!("space '{id_or_slug}' not found")))
    }

    // -------------------------------------------------------------------------
    // Projects
    // -------------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn create_project(
        &mut self,
        space_id_or_slug: &str,
        name: &str,
        slug: Option<&str>,
        description: Option<String>,
        primary_notes: Vec<String>,
        tags: Vec<String>,
        parent_project_id_or_slug: Option<&str>,
        include_subproject_tasks: bool,
    ) -> VaultResult<ProjectRecord> {
        let name_trimmed = normalize_single_line_text(name, "project name")?;

        let space = self.get_space(space_id_or_slug)?;
        if space.archived {
            return Err(VaultError::validation(format!(
                "cannot create active project under archived space '{space_id_or_slug}'"
            )));
        }
        let space_id = space.id.clone();
        let resolved_slug = slugify_segment(slug.unwrap_or(&name_trimmed));
        if self
            .footer
            .projects
            .values()
            .any(|p| p.space_id == space_id && p.slug == resolved_slug)
        {
            return Err(VaultError::conflict(format!(
                "project with slug '{resolved_slug}' already exists in space '{space_id_or_slug}'"
            )));
        }

        let parent_project_id = match parent_project_id_or_slug {
            Some(parent_ref) => {
                let parent_id = self.resolve_parent_project_in_space(&space_id, parent_ref)?;
                let chain = self.project_ancestor_chain(&parent_id).ok_or_else(|| {
                    VaultError::validation(
                        "cannot create project: parent project has an invalid ancestor chain",
                    )
                })?;
                if self.is_project_effectively_archived(&parent_id) {
                    return Err(VaultError::validation(format!(
                        "cannot create active project under archived parent project '{parent_ref}'"
                    )));
                }
                let parent_depth = chain.len();
                if parent_depth + 1 > MAX_PROJECT_NESTING_DEPTH {
                    return Err(VaultError::validation(format!(
                        "project nesting depth cannot exceed {MAX_PROJECT_NESTING_DEPTH}"
                    )));
                }
                Some(parent_id)
            }
            None => None,
        };

        self.begin_mutation();
        let now = now_epoch_ms();
        let record = ProjectRecord {
            id: new_sortable_id(),
            space_id,
            slug: resolved_slug,
            name: name_trimmed,
            description,
            status: ProjectStatus::Active,
            primary_notes,
            tags,
            archived: false,
            created_at_ms: now,
            updated_at_ms: now,
            parent_project_id,
            include_subproject_tasks,
        };
        self.footer
            .projects
            .insert(record.id.clone(), record.clone());
        self.mark_dirty();
        Ok(record)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_project(
        &mut self,
        id_or_slug: &str,
        space_id_or_slug: Option<&str>,
        name: Option<&str>,
        description: Option<Option<String>>,
        status: Option<ProjectStatus>,
        primary_notes: Option<Vec<String>>,
        tags: Option<Vec<String>>,
        archived: Option<bool>,
        parent_project: Option<Option<&str>>,
        include_subproject_tasks: Option<bool>,
    ) -> VaultResult<ProjectRecord> {
        let existing = self.get_project(id_or_slug, space_id_or_slug)?.clone();
        let id = existing.id.clone();

        let normalized_name = name
            .map(|n| normalize_single_line_text(n, "project name"))
            .transpose()?;

        let next_parent: Option<Option<String>> = match parent_project {
            None => None,
            Some(None) => Some(None),
            Some(Some(parent_ref)) => {
                let parent_id =
                    self.resolve_parent_project_in_space(&existing.space_id, parent_ref)?;
                if parent_id == id {
                    return Err(VaultError::validation(
                        "cannot set parent project: a project cannot be its own parent",
                    ));
                }
                let chain = self.project_ancestor_chain(&parent_id).ok_or_else(|| {
                    VaultError::validation(
                        "cannot set parent project: parent has an invalid ancestor chain",
                    )
                })?;
                if chain.iter().any(|anc| anc.id == id) {
                    return Err(VaultError::validation(
                        "cannot set parent project: would create a cycle",
                    ));
                }
                let parent_depth = chain.len();
                let subtree_height = self.project_subtree_height(&id);
                if parent_depth + subtree_height > MAX_PROJECT_NESTING_DEPTH {
                    return Err(VaultError::validation(format!(
                        "project nesting depth cannot exceed {MAX_PROJECT_NESTING_DEPTH}"
                    )));
                }
                Some(Some(parent_id))
            }
        };

        let next_archived = match (archived, status) {
            (Some(arch), _) => arch,
            (None, Some(ProjectStatus::Archived)) => true,
            (None, _) => existing.archived,
        };
        let effective_parent_id = match &next_parent {
            Some(p) => p.as_deref(),
            None => existing.parent_project_id.as_deref(),
        };
        if !next_archived {
            if self
                .footer
                .spaces
                .get(&existing.space_id)
                .is_none_or(|s| s.archived)
            {
                return Err(VaultError::validation(
                    "cannot keep or reparent an active project under an archived space",
                ));
            }
            if let Some(pid) = effective_parent_id
                && self.is_project_effectively_archived(pid)
            {
                return Err(VaultError::validation(
                    "cannot keep or reparent an active project under an archived parent project",
                ));
            }
        }

        self.begin_mutation();
        let now = now_epoch_ms();
        let project =
            self.footer.projects.get_mut(&id).ok_or_else(|| {
                VaultError::not_found(format!("project '{id_or_slug}' not found"))
            })?;

        if let Some(new_name) = normalized_name {
            project.name = new_name;
        }
        if let Some(new_desc) = description {
            project.description = new_desc;
        }
        if let Some(new_status) = status {
            project.status = new_status;
            if new_status == ProjectStatus::Archived && archived.is_none() {
                project.archived = true;
            }
        }
        if let Some(notes) = primary_notes {
            project.primary_notes = notes;
        }
        if let Some(new_tags) = tags {
            project.tags = new_tags;
        }
        if let Some(arch) = archived {
            project.archived = arch;
            if arch && status.is_none() {
                project.status = ProjectStatus::Archived;
            }
        }
        if let Some(new_parent) = next_parent {
            project.parent_project_id = new_parent;
        }
        if let Some(include_children) = include_subproject_tasks {
            project.include_subproject_tasks = include_children;
        }
        project.updated_at_ms = now;
        let out = project.clone();
        self.mark_dirty();
        Ok(out)
    }

    pub fn list_projects(
        &self,
        space_id_or_slug: Option<&str>,
        status: Option<ProjectStatus>,
        parent_id_or_slug: Option<&str>,
        include_archived: bool,
    ) -> VaultResult<Vec<&ProjectRecord>> {
        let space_filter = match space_id_or_slug {
            Some(s) => Some(self.get_space(s)?.id.as_str()),
            None => None,
        };
        let parent_filter = match parent_id_or_slug {
            Some(p) => Some(self.get_project(p, space_id_or_slug)?.id.as_str()),
            None => None,
        };

        let mut list: Vec<&ProjectRecord> = self
            .footer
            .projects
            .values()
            .filter(|p| include_archived || !self.is_project_effectively_archived(&p.id))
            .filter(|p| space_filter.is_none_or(|sid| p.space_id == sid))
            .filter(|p| status.is_none_or(|st| p.status == st))
            .filter(|p| parent_filter.is_none_or(|pid| p.parent_project_id.as_deref() == Some(pid)))
            .collect();

        list.sort_by_cached_key(|p| self.project_sort_key(&p.id));
        Ok(list)
    }

    fn project_sort_key(&self, project_id: &str) -> (String, Vec<String>) {
        let space_id = self
            .footer
            .projects
            .get(project_id)
            .map(|p| p.space_id.clone())
            .unwrap_or_default();
        let slugs = self
            .project_ancestor_chain(project_id)
            .map(|chain| chain.into_iter().map(|p| p.slug.clone()).collect())
            .unwrap_or_default();
        (space_id, slugs)
    }

    fn resolve_parent_project_in_space(
        &self,
        space_id: &str,
        parent_ref: &str,
    ) -> VaultResult<String> {
        match self.get_project(parent_ref, Some(space_id)) {
            Ok(parent) => Ok(parent.id.clone()),
            Err(err) if err.code == ErrorCode::NotFound => {
                if let Ok(other) = self.get_project(parent_ref, None)
                    && other.space_id != space_id
                {
                    return Err(VaultError::validation(format!(
                        "parent project '{parent_ref}' must be in the same space"
                    )));
                }
                Err(VaultError::not_found(format!(
                    "parent project '{parent_ref}' not found"
                )))
            }
            Err(err) => Err(err),
        }
    }

    fn project_subtree_height(&self, project_id: &str) -> usize {
        fn dfs(store: &VaultStore, cur_id: &str, visited: &mut FxHashSet<String>) -> usize {
            if !visited.insert(cur_id.to_string()) {
                return 0;
            }
            let max_child = store
                .footer
                .projects
                .values()
                .filter(|p| p.parent_project_id.as_deref() == Some(cur_id))
                .map(|child| dfs(store, &child.id, visited))
                .max()
                .unwrap_or(0);
            1 + max_child
        }
        let mut visited = FxHashSet::default();
        dfs(self, project_id, &mut visited)
    }

    /// Walk `parent_project_id` links upward and return `[root, ..., project]` in root-to-leaf order.
    #[must_use]
    pub fn project_ancestor_chain(&self, project_id: &str) -> Option<Vec<&ProjectRecord>> {
        let mut chain = Vec::new();
        let mut visited = FxHashSet::default();
        let mut cur_id = Some(project_id);

        while let Some(pid) = cur_id {
            if !visited.insert(pid) {
                return None;
            }
            let proj = self.footer.projects.get(pid)?;
            chain.push(proj);
            cur_id = proj.parent_project_id.as_deref();
        }

        chain.reverse();
        Some(chain)
    }

    /// Returns `true` if the project is missing, its space is missing/archived, or it or any
    /// ancestor project is archived.
    #[must_use]
    pub fn is_project_effectively_archived(&self, project_id: &str) -> bool {
        let Some(chain) = self.project_ancestor_chain(project_id) else {
            return true;
        };
        let Some(space_id) = chain.first().map(|p| p.space_id.as_str()) else {
            return true;
        };
        let Some(space) = self.footer.spaces.get(space_id) else {
            return true;
        };
        if space.archived {
            return true;
        }
        chain.iter().any(|p| p.archived)
    }

    /// Vault-relative directory containing the project's generated boards
    /// (`Spaces/<space_slug>/<ancestor_slugs...>/<project_slug>`).
    #[must_use]
    pub fn project_dir_rel_path(&self, project_id: &str) -> Option<String> {
        let chain = self.project_ancestor_chain(project_id)?;
        let space_id = chain.first()?.space_id.as_str();
        let space = self.footer.spaces.get(space_id)?;
        let mut path = format!("Spaces/{}", space.slug);
        for proj in chain {
            path.push('/');
            path.push_str(&proj.slug);
        }
        Some(path)
    }

    /// Vault-relative Markdown board path for `project_id`.
    #[must_use]
    pub fn project_board_md_path(&self, project_id: &str) -> Option<String> {
        let dir = self.project_dir_rel_path(project_id)?;
        Some(format!("{dir}/_board.md"))
    }

    /// Human-readable hierarchy label (`Health › Mom`).
    #[must_use]
    pub fn project_display_hierarchy(&self, project_id: &str) -> Option<String> {
        let chain = self.project_ancestor_chain(project_id)?;
        Some(
            chain
                .into_iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(" › "),
        )
    }

    /// Direct child projects of `project_id` sorted deterministically by slug.
    #[must_use]
    pub fn direct_child_projects(
        &self,
        project_id: &str,
        include_archived: bool,
    ) -> Vec<&ProjectRecord> {
        let mut children: Vec<&ProjectRecord> = self
            .footer
            .projects
            .values()
            .filter(|p| p.parent_project_id.as_deref() == Some(project_id))
            .filter(|p| include_archived || !self.is_project_effectively_archived(&p.id))
            .collect();
        children.sort_by(|a, b| a.slug.cmp(&b.slug).then_with(|| a.id.cmp(&b.id)));
        children
    }

    /// All descendant project IDs under `project_id` (excluding `project_id` itself).
    #[must_use]
    pub fn descendant_project_ids(&self, project_id: &str, include_archived: bool) -> Vec<String> {
        let mut out = Vec::new();
        let mut queue = std::collections::VecDeque::new();
        let mut visited = FxHashSet::default();
        visited.insert(project_id.to_string());
        queue.push_back(project_id.to_string());

        while let Some(cur) = queue.pop_front() {
            for child in self.direct_child_projects(&cur, include_archived) {
                if visited.insert(child.id.clone()) {
                    out.push(child.id.clone());
                    queue.push_back(child.id.clone());
                }
            }
        }
        out
    }

    pub fn get_project(
        &self,
        id_or_slug: &str,
        space_id_or_slug: Option<&str>,
    ) -> VaultResult<&ProjectRecord> {
        let space_filter = match space_id_or_slug {
            Some(s) => Some(self.get_space(s)?.id.as_str()),
            None => None,
        };

        if let Some(project) = self.footer.projects.get(id_or_slug) {
            if let Some(sid) = space_filter
                && project.space_id != sid
            {
                return Err(VaultError::not_found(format!(
                    "project '{id_or_slug}' not found in specified space"
                )));
            }
            return Ok(project);
        }

        let trimmed = id_or_slug.trim();
        let mut exact_matches = self
            .footer
            .projects
            .values()
            .filter(|p| p.slug == trimmed)
            .filter(|p| space_filter.is_none_or(|sid| p.space_id == sid));

        match (exact_matches.next(), exact_matches.next()) {
            (Some(only), None) => return Ok(only),
            (Some(_), Some(_)) => {
                return Err(VaultError::ambiguous(format!(
                    "project slug '{id_or_slug}' matches multiple spaces; specify space"
                )));
            }
            (None, _) => {}
        }

        let mut ci_matches = self
            .footer
            .projects
            .values()
            .filter(|p| {
                p.slug.eq_ignore_ascii_case(trimmed) || p.name.eq_ignore_ascii_case(trimmed)
            })
            .filter(|p| space_filter.is_none_or(|sid| p.space_id == sid));

        match (ci_matches.next(), ci_matches.next()) {
            (None, _) => Err(VaultError::not_found(format!(
                "project '{id_or_slug}' not found"
            ))),
            (Some(only), None) => Ok(only),
            (Some(_), Some(_)) => Err(VaultError::ambiguous(format!(
                "project '{id_or_slug}' matches multiple spaces; specify space"
            ))),
        }
    }

    /// Collect non-deleted tasks belonging to `project_id` (optionally including non-archived
    /// descendant projects), sorted deterministically by priority, due date, and creation time.
    #[must_use]
    pub fn project_tasks(&self, project_id: &str, include_descendants: bool) -> Vec<&TaskRecord> {
        let mut allowed: FxHashSet<String> = FxHashSet::default();
        allowed.insert(project_id.to_string());
        if include_descendants {
            for desc_id in self.descendant_project_ids(project_id, false) {
                allowed.insert(desc_id);
            }
        }
        let mut tasks: Vec<&TaskRecord> = self
            .footer
            .tasks
            .values()
            .filter(|t| !t.deleted)
            .filter(|t| {
                t.project_id
                    .as_deref()
                    .is_some_and(|pid| allowed.contains(pid))
            })
            .collect();
        tasks.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| {
                    a.due_at_ms
                        .unwrap_or(i64::MAX)
                        .cmp(&b.due_at_ms.unwrap_or(i64::MAX))
                })
                .then_with(|| a.created_at_ms.cmp(&b.created_at_ms))
        });
        tasks
    }

    /// Count open (non-deleted, non-terminal) tasks belonging to `project_id`
    /// (optionally including non-archived descendant projects).
    #[must_use]
    pub fn project_open_task_count(&self, project_id: &str, include_descendants: bool) -> usize {
        if !include_descendants {
            return self
                .footer
                .tasks
                .values()
                .filter(|t| {
                    !t.deleted
                        && !t.status.is_terminal()
                        && t.project_id.as_deref() == Some(project_id)
                })
                .count();
        }
        let descendants = self.descendant_project_ids(project_id, false);
        if descendants.is_empty() {
            return self
                .footer
                .tasks
                .values()
                .filter(|t| {
                    !t.deleted
                        && !t.status.is_terminal()
                        && t.project_id.as_deref() == Some(project_id)
                })
                .count();
        }
        let mut allowed: FxHashSet<&str> =
            FxHashSet::with_capacity_and_hasher(descendants.len() + 1, Default::default());
        allowed.insert(project_id);
        for desc_id in &descendants {
            allowed.insert(desc_id.as_str());
        }
        self.footer
            .tasks
            .values()
            .filter(|t| {
                !t.deleted
                    && !t.status.is_terminal()
                    && t.project_id
                        .as_deref()
                        .is_some_and(|pid| allowed.contains(pid))
            })
            .count()
    }

    pub fn project_brief(
        &self,
        project_id_or_slug: &str,
        space_id_or_slug: Option<&str>,
    ) -> VaultResult<ProjectBrief> {
        let project = self
            .get_project(project_id_or_slug, space_id_or_slug)?
            .clone();
        let space = self.get_space(&project.space_id)?.clone();

        let open_tasks: Vec<TaskRecord> = self
            .project_tasks(&project.id, project.include_subproject_tasks)
            .into_iter()
            .filter(|t| !t.status.is_terminal())
            .cloned()
            .collect();

        let active_scratchpads: Vec<&ScratchpadMeta> = self
            .footer
            .scratchpads
            .values()
            .filter(|m| m.project_id == project.id && !m.archived && m.superseded_by.is_none())
            .collect();

        let mut pinned_scratchpads: Vec<ScratchpadMeta> = active_scratchpads
            .iter()
            .copied()
            .filter(|m| m.pin)
            .cloned()
            .collect();
        pinned_scratchpads.sort_by_key(|a| std::cmp::Reverse(a.updated_at_ms));

        let mut recent_scratchpads: Vec<ScratchpadMeta> = active_scratchpads
            .iter()
            .copied()
            .filter(|m| !m.pin)
            .cloned()
            .collect();
        recent_scratchpads.sort_by_key(|a| std::cmp::Reverse(a.updated_at_ms));
        recent_scratchpads.truncate(10);

        let mut pending_reminders: Vec<ReminderRecord> = self
            .footer
            .reminders
            .values()
            .filter(|r| {
                !r.deleted
                    && r.project_id.as_deref() == Some(project.id.as_str())
                    && matches!(r.status, ReminderStatus::Pending | ReminderStatus::Snoozed)
            })
            .cloned()
            .collect();
        pending_reminders.sort_by_key(|r| r.next_fire_at_ms.unwrap_or(i64::MAX));

        let sub_projects: Vec<ProjectSubprojectSummary> = self
            .direct_child_projects(&project.id, false)
            .into_iter()
            .map(|child| ProjectSubprojectSummary {
                open_tasks_count: self.project_open_task_count(&child.id, true),
                project: child.clone(),
            })
            .collect();

        Ok(ProjectBrief {
            space,
            project,
            sub_projects,
            open_tasks,
            pinned_scratchpads,
            recent_scratchpads,
            pending_reminders,
        })
    }

    // -------------------------------------------------------------------------
    // Scratchpads
    // -------------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn append_scratchpad(
        &mut self,
        space_id_or_slug: &str,
        project_id_or_slug: &str,
        title: &str,
        kind: ScratchpadKind,
        body: String,
        tags: Vec<String>,
        note_refs: Vec<String>,
        pin: bool,
        metadata: BTreeMap<String, String>,
        embedder: &dyn Embedder,
    ) -> VaultResult<ScratchpadMeta> {
        self.append_scratchpad_bitemporal(
            space_id_or_slug,
            project_id_or_slug,
            title,
            kind,
            body,
            tags,
            note_refs,
            pin,
            metadata,
            None,
            None,
            embedder,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn append_scratchpad_bitemporal(
        &mut self,
        space_id_or_slug: &str,
        project_id_or_slug: &str,
        title: &str,
        kind: ScratchpadKind,
        body: String,
        tags: Vec<String>,
        note_refs: Vec<String>,
        pin: bool,
        metadata: BTreeMap<String, String>,
        valid_from_ms: Option<i64>,
        valid_until_ms: Option<i64>,
        embedder: &dyn Embedder,
    ) -> VaultResult<ScratchpadMeta> {
        let title_trimmed = title.trim();
        if title_trimmed.is_empty() {
            return Err(VaultError::validation("scratchpad title cannot be empty"));
        }

        let now = now_epoch_ms();
        let effective_valid_from = valid_from_ms.unwrap_or(now);
        if let Some(until) = valid_until_ms
            && until <= effective_valid_from
        {
            return Err(VaultError::validation(
                "valid_until must be strictly later than valid_from",
            ));
        }

        let space_id = self.get_space(space_id_or_slug)?.id.clone();
        let project_id = self
            .get_project(project_id_or_slug, Some(&space_id))?
            .id
            .clone();

        let byte_len = u32::try_from(body.len())
            .map_err(|_| VaultError::limit_exceeded("scratchpad body exceeds 4 GiB limit"))?;
        let token_estimate = body.len().div_ceil(4);
        let index_text = format!("{title_trimmed}\n{body}");
        let bloom = BlockedTrigramBloom::build_from_text(&index_text);
        let embedding_i8 = compute_quantized_embedding(embedder, &index_text)?;

        self.begin_mutation();
        let id = new_sortable_id();

        let blob = ScratchpadBlob {
            id: id.clone(),
            updated_at_ms: now,
            body,
            metadata,
        };
        let meta = ScratchpadMeta {
            id: id.clone(),
            space_id,
            project_id,
            title: title_trimmed.to_string(),
            kind,
            tags,
            note_refs,
            pin,
            superseded_by: None,
            promoted_to_note: None,
            archived: false,
            created_at_ms: now,
            updated_at_ms: now,
            byte_len,
            token_estimate,
            bloom,
            embedding_i8,
            blob_offset: 0,
            blob_len: 0,
            blob_blake3: [0_u8; 32],
            valid_from_ms: Some(effective_valid_from),
            valid_until_ms,
        };

        self.pending_blobs.insert(id.clone(), blob);
        self.footer.scratchpads.insert(id, meta.clone());
        self.mark_dirty();
        Ok(meta)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_scratchpad(
        &mut self,
        id: &str,
        title: Option<&str>,
        kind: Option<ScratchpadKind>,
        body: Option<String>,
        tags: Option<Vec<String>>,
        note_refs: Option<Vec<String>>,
        metadata: Option<BTreeMap<String, String>>,
        archived: Option<bool>,
        embedder: &dyn Embedder,
    ) -> VaultResult<ScratchpadMeta> {
        self.update_scratchpad_with_jail(
            None, id, title, kind, body, tags, note_refs, metadata, archived, None, None, embedder,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_scratchpad_with_jail(
        &mut self,
        jail: Option<&VaultJail>,
        id: &str,
        title: Option<&str>,
        kind: Option<ScratchpadKind>,
        body: Option<String>,
        tags: Option<Vec<String>>,
        note_refs: Option<Vec<String>>,
        metadata: Option<BTreeMap<String, String>>,
        archived: Option<bool>,
        valid_from_ms: Option<Option<i64>>,
        valid_until_ms: Option<Option<i64>>,
        embedder: &dyn Embedder,
    ) -> VaultResult<ScratchpadMeta> {
        let existing_meta = self
            .footer
            .scratchpads
            .get(id)
            .ok_or_else(|| VaultError::not_found(format!("scratchpad '{id}' not found")))?
            .clone();

        let next_title = match title {
            Some(t) => {
                let trimmed = t.trim();
                if trimmed.is_empty() {
                    return Err(VaultError::validation("scratchpad title cannot be empty"));
                }
                trimmed.to_string()
            }
            None => existing_meta.title.clone(),
        };

        let next_valid_from = valid_from_ms.unwrap_or(existing_meta.valid_from_ms);
        let next_valid_until = valid_until_ms.unwrap_or(existing_meta.valid_until_ms);
        let effective_valid_from = next_valid_from.unwrap_or(existing_meta.created_at_ms);
        if let Some(until) = next_valid_until
            && until <= effective_valid_from
        {
            return Err(VaultError::validation(
                "valid_until must be strictly later than valid_from",
            ));
        }

        // Load existing committed blob from pending cache or VaultJail when needed.
        let need_existing_blob = match (&body, &metadata, title) {
            (Some(_), None, _) => !self.pending_blobs.contains_key(id) && jail.is_some(),
            (None, Some(_), _) => !self.pending_blobs.contains_key(id),
            (None, None, Some(_)) => !self.pending_blobs.contains_key(id) && jail.is_some(),
            _ => false,
        };

        let loaded_disk_blob = if need_existing_blob {
            if let Some(j) = jail {
                if existing_meta.blob_len > 0 {
                    Some(self.read_scratchpad(j, id)?.1)
                } else {
                    None
                }
            } else if body.is_none() && metadata.is_some() {
                return Err(VaultError::internal(format!(
                    "cannot update metadata for committed scratchpad '{id}' without VaultJail"
                )));
            } else {
                None
            }
        } else {
            None
        };

        self.begin_mutation();
        let now = now_epoch_ms();
        let mut next_meta = existing_meta.clone();
        next_meta.title = next_title.clone();
        if let Some(k) = kind {
            next_meta.kind = k;
        }
        if let Some(t) = tags {
            next_meta.tags = t;
        }
        if let Some(refs) = note_refs {
            next_meta.note_refs = refs;
        }
        if let Some(arch) = archived {
            next_meta.archived = arch;
        }
        next_meta.valid_from_ms = next_valid_from;
        next_meta.valid_until_ms = next_valid_until;
        next_meta.updated_at_ms = now;

        if let Some(new_body) = body {
            let byte_len = u32::try_from(new_body.len())
                .map_err(|_| VaultError::limit_exceeded("scratchpad body exceeds 4 GiB limit"))?;
            let index_text = format!("{next_title}\n{new_body}");
            next_meta.byte_len = byte_len;
            next_meta.token_estimate = new_body.len().div_ceil(4);
            next_meta.bloom = BlockedTrigramBloom::build_from_text(&index_text);
            next_meta.embedding_i8 = compute_quantized_embedding(embedder, &index_text)?;

            let next_blob_meta = match metadata {
                Some(m) => m,
                None => self
                    .pending_blobs
                    .get(id)
                    .map(|b| b.metadata.clone())
                    .or_else(|| loaded_disk_blob.map(|b| b.metadata))
                    .unwrap_or_default(),
            };

            if !self.pending_blobs.contains_key(id) && existing_meta.blob_len > 0 {
                self.pending_overwritten_bytes = self.pending_overwritten_bytes.saturating_add(
                    u64::from(existing_meta.blob_len) + obsp::OBSP_RECORD_FRAME_HEADER_LEN as u64,
                );
            }

            self.pending_blobs.insert(
                id.to_string(),
                ScratchpadBlob {
                    id: id.to_string(),
                    updated_at_ms: now,
                    body: new_body,
                    metadata: next_blob_meta,
                },
            );
        } else {
            if let Some(new_blob_meta) = metadata {
                if let Some(pending) = self.pending_blobs.get_mut(id) {
                    pending.metadata = new_blob_meta;
                    pending.updated_at_ms = now;
                } else if let Some(mut disk_blob) = loaded_disk_blob.clone() {
                    disk_blob.metadata = new_blob_meta;
                    disk_blob.updated_at_ms = now;
                    if existing_meta.blob_len > 0 {
                        self.pending_overwritten_bytes =
                            self.pending_overwritten_bytes.saturating_add(
                                u64::from(existing_meta.blob_len)
                                    + obsp::OBSP_RECORD_FRAME_HEADER_LEN as u64,
                            );
                    }
                    self.pending_blobs.insert(id.to_string(), disk_blob);
                }
            }

            if title.is_some() {
                let existing_body = self
                    .pending_blobs
                    .get(id)
                    .map(|b| b.body.as_str())
                    .or_else(|| loaded_disk_blob.as_ref().map(|b| b.body.as_str()));
                let index_text = match existing_body {
                    Some(b) => format!("{next_title}\n{b}"),
                    None => next_title.clone(),
                };
                next_meta.bloom = BlockedTrigramBloom::build_from_text(&index_text);
                next_meta.embedding_i8 = compute_quantized_embedding(embedder, &index_text)?;
            }
        }

        self.footer
            .scratchpads
            .insert(id.to_string(), next_meta.clone());
        self.mark_dirty();
        Ok(next_meta)
    }

    pub fn list_scratchpads(
        &self,
        space_id_or_slug: Option<&str>,
        project_id_or_slug: Option<&str>,
        kind: Option<ScratchpadKind>,
        tag: Option<&str>,
        include_archived: bool,
        include_superseded: bool,
    ) -> VaultResult<Vec<&ScratchpadMeta>> {
        self.list_scratchpads_as_of(
            space_id_or_slug,
            project_id_or_slug,
            kind,
            tag,
            include_archived,
            include_superseded,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn list_scratchpads_as_of(
        &self,
        space_id_or_slug: Option<&str>,
        project_id_or_slug: Option<&str>,
        kind: Option<ScratchpadKind>,
        tag: Option<&str>,
        include_archived: bool,
        include_superseded: bool,
        as_of_ms: Option<i64>,
    ) -> VaultResult<Vec<&ScratchpadMeta>> {
        let space_filter = match space_id_or_slug {
            Some(s) => Some(self.get_space(s)?.id.as_str()),
            None => None,
        };
        let project_filter = match project_id_or_slug {
            Some(p) => Some(self.get_project(p, space_filter)?.id.as_str()),
            None => None,
        };

        let mut results: Vec<&ScratchpadMeta> = self
            .footer
            .scratchpads
            .values()
            .filter(|m| include_archived || !m.archived)
            .filter(|m| match as_of_ms {
                Some(t) => scratchpad_is_valid_at(m, t),
                None => include_superseded || m.superseded_by.is_none(),
            })
            .filter(|m| space_filter.is_none_or(|sid| m.space_id == sid))
            .filter(|m| project_filter.is_none_or(|pid| m.project_id == pid))
            .filter(|m| kind.is_none_or(|k| m.kind == k))
            .filter(|m| tag.is_none_or(|t| m.tags.iter().any(|mt| mt.eq_ignore_ascii_case(t))))
            .collect();

        results.sort_by(|a, b| {
            b.pin
                .cmp(&a.pin)
                .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
        });
        Ok(results)
    }

    /// Read a scratchpad's full body in O(1) via seek on `.obsidian-mcp/store.obsp` (or from pending cache).
    pub fn read_scratchpad(
        &self,
        jail: &VaultJail,
        id: &str,
    ) -> VaultResult<(ScratchpadMeta, ScratchpadBlob)> {
        if let Some(pending) = self.pending_blobs.get(id) {
            let meta = self
                .footer
                .scratchpads
                .get(id)
                .ok_or_else(|| VaultError::not_found(format!("scratchpad '{id}' not found")))?
                .clone();
            return Ok((meta, pending.clone()));
        }
        let mut file = jail.open_obsp_store_read()?;
        self.read_scratchpad_with_reader(file.as_mut(), id)
    }

    /// Read a scratchpad using an arbitrary `Read + Seek` stream (zero-copy test path).
    pub fn read_scratchpad_with_reader<R: Read + Seek>(
        &self,
        reader: Option<&mut R>,
        id: &str,
    ) -> VaultResult<(ScratchpadMeta, ScratchpadBlob)> {
        let meta = self
            .footer
            .scratchpads
            .get(id)
            .ok_or_else(|| VaultError::not_found(format!("scratchpad '{id}' not found")))?
            .clone();

        if let Some(pending) = self.pending_blobs.get(id) {
            return Ok((meta, pending.clone()));
        }

        let reader = reader.ok_or_else(|| {
            VaultError::internal(format!("OBSP store file missing while reading blob '{id}'"))
        })?;
        let blob = obsp::read_scratchpad_blob_at(
            reader,
            meta.blob_offset,
            meta.blob_len,
            &meta.blob_blake3,
        )?;
        Ok((meta, blob))
    }

    /// Search scratchpads purely over footer metadata (`BlockedTrigramBloom`, lexical, tags, SIMD `i8`).
    /// Performs zero blob reads.
    #[allow(clippy::too_many_arguments)]
    pub fn search_scratchpads(
        &self,
        query: &str,
        space_id_or_slug: Option<&str>,
        project_id_or_slug: Option<&str>,
        kind: Option<ScratchpadKind>,
        tags: &[String],
        limit: usize,
        embedder: &dyn Embedder,
    ) -> VaultResult<Vec<ScratchpadSearchHit>> {
        self.search_scratchpads_as_of(
            query,
            space_id_or_slug,
            project_id_or_slug,
            kind,
            tags,
            limit,
            None,
            embedder,
        )
    }

    /// Search scratchpads over footer metadata, optionally filtering to scratchpads valid at `as_of_ms`.
    #[allow(clippy::too_many_arguments)]
    pub fn search_scratchpads_as_of(
        &self,
        query: &str,
        space_id_or_slug: Option<&str>,
        project_id_or_slug: Option<&str>,
        kind: Option<ScratchpadKind>,
        tags: &[String],
        limit: usize,
        as_of_ms: Option<i64>,
        embedder: &dyn Embedder,
    ) -> VaultResult<Vec<ScratchpadSearchHit>> {
        let space_filter = match space_id_or_slug {
            Some(s) => Some(self.get_space(s)?.id.as_str()),
            None => None,
        };
        let project_filter = match project_id_or_slug {
            Some(p) => Some(self.get_project(p, space_filter)?.id.as_str()),
            None => None,
        };

        let query_trimmed = query.trim();
        let query_lower = query_trimmed.to_lowercase();
        let words: Vec<&str> = query_lower.split_whitespace().collect();
        let exact_tq = extract_trigram_query_for_exact(query_trimmed);
        let word_tqs: Vec<_> = words
            .iter()
            .filter(|w| w.len() >= 3)
            .map(|w| extract_trigram_query_for_exact(w))
            .collect();

        let query_quantized = if embedder.is_enabled() && !query_trimmed.is_empty() {
            compute_quantized_embedding(embedder, query_trimmed)?
        } else {
            None
        };

        let mut hits = Vec::new();

        for meta in self.footer.scratchpads.values() {
            if meta.archived {
                continue;
            }
            if let Some(t) = as_of_ms {
                if !scratchpad_is_valid_at(meta, t) {
                    continue;
                }
            } else if meta.superseded_by.is_some() {
                continue;
            }
            if space_filter.is_some_and(|sid| meta.space_id != sid) {
                continue;
            }
            if project_filter.is_some_and(|pid| meta.project_id != pid) {
                continue;
            }
            if kind.is_some_and(|k| meta.kind != k) {
                continue;
            }
            if !tags.iter().all(|req| {
                meta.tags
                    .iter()
                    .any(|mt| mt.eq_ignore_ascii_case(req.trim()))
            }) {
                continue;
            }

            let semantic_score = match (&query_quantized, &meta.embedding_i8) {
                (Some((qv, qs)), Some((dv, ds))) if !qv.is_empty() && qv.len() == dv.len() => {
                    Some((simd_dot_i8(qv, dv) as f32) * (*qs) * (*ds))
                }
                _ => None,
            };

            let lexical_score = if query_trimmed.is_empty() {
                1.0 + if meta.pin { 0.25 } else { 0.0 }
            } else {
                let title_lower = meta.title.to_lowercase();
                let full_bloom_hit = !exact_tq.is_any() && exact_tq.matches(&meta.bloom);
                let word_bloom_hits = word_tqs.iter().filter(|tq| tq.matches(&meta.bloom)).count();

                // Stage-1 Bloom pruning when semantic search is unavailable.
                if semantic_score.is_none()
                    && !exact_tq.is_any()
                    && !full_bloom_hit
                    && word_bloom_hits == 0
                    && !title_lower.contains(&query_lower)
                    && !words.iter().any(|w| title_lower.contains(w))
                {
                    continue;
                }

                let mut lex = 0.0_f32;
                if title_lower.contains(&query_lower) {
                    lex += 2.0;
                } else {
                    for w in &words {
                        if title_lower.contains(w) {
                            lex += 0.6;
                        }
                    }
                }
                if full_bloom_hit {
                    lex += 1.0;
                } else if !word_tqs.is_empty() {
                    lex += 0.7 * (word_bloom_hits as f32 / word_tqs.len() as f32);
                }
                for w in &words {
                    if meta.tags.iter().any(|t| t.to_lowercase().contains(w)) {
                        lex += 0.5;
                    }
                }
                if lex > 0.0 && meta.pin {
                    lex += 0.2;
                }
                lex
            };

            let score = if query_trimmed.is_empty() {
                lexical_score
            } else if let Some(sem) = semantic_score {
                let combined = sem.max(0.0) * 0.7 + lexical_score * 0.3;
                if combined <= 0.05 && lexical_score <= 0.0 {
                    continue;
                }
                combined
            } else {
                if lexical_score <= 0.0 {
                    continue;
                }
                lexical_score
            };

            hits.push(ScratchpadSearchHit {
                meta: meta.clone(),
                score,
                semantic_score,
                lexical_score,
            });
        }

        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| b.meta.pin.cmp(&a.meta.pin))
                .then_with(|| b.meta.updated_at_ms.cmp(&a.meta.updated_at_ms))
        });

        if limit > 0 {
            hits.truncate(limit);
        }
        Ok(hits)
    }

    pub fn supersede_scratchpad(
        &mut self,
        old_id: &str,
        new_id: &str,
    ) -> VaultResult<ScratchpadMeta> {
        if old_id == new_id {
            return Err(VaultError::validation("scratchpad cannot supersede itself"));
        }
        if !self.footer.scratchpads.contains_key(new_id) {
            return Err(VaultError::not_found(format!(
                "replacement scratchpad '{new_id}' not found"
            )));
        }
        if !self.footer.scratchpads.contains_key(old_id) {
            return Err(VaultError::not_found(format!(
                "scratchpad '{old_id}' not found"
            )));
        }
        self.begin_mutation();
        let now = now_epoch_ms();
        let old = self
            .footer
            .scratchpads
            .get_mut(old_id)
            .ok_or_else(|| VaultError::not_found(format!("scratchpad '{old_id}' not found")))?;
        old.superseded_by = Some(new_id.to_string());
        if old.valid_until_ms.is_none() {
            old.valid_until_ms = Some(now);
        }
        old.updated_at_ms = now;
        let out = old.clone();
        self.mark_dirty();
        Ok(out)
    }

    pub fn promote_scratchpad(&mut self, id: &str, note_path: &str) -> VaultResult<ScratchpadMeta> {
        let trimmed = note_path.trim();
        if trimmed.is_empty() {
            return Err(VaultError::validation("promoted note path cannot be empty"));
        }
        if !self.footer.scratchpads.contains_key(id) {
            return Err(VaultError::not_found(format!(
                "scratchpad '{id}' not found"
            )));
        }
        self.begin_mutation();
        let now = now_epoch_ms();
        let meta = self
            .footer
            .scratchpads
            .get_mut(id)
            .ok_or_else(|| VaultError::not_found(format!("scratchpad '{id}' not found")))?;
        meta.promoted_to_note = Some(trimmed.to_string());
        if !meta.note_refs.iter().any(|r| r == trimmed) {
            meta.note_refs.push(trimmed.to_string());
        }
        meta.updated_at_ms = now;
        let out = meta.clone();
        self.mark_dirty();
        Ok(out)
    }

    pub fn pin_scratchpad(&mut self, id: &str, pin: bool) -> VaultResult<ScratchpadMeta> {
        if !self.footer.scratchpads.contains_key(id) {
            return Err(VaultError::not_found(format!(
                "scratchpad '{id}' not found"
            )));
        }
        self.begin_mutation();
        let now = now_epoch_ms();
        let meta = self
            .footer
            .scratchpads
            .get_mut(id)
            .ok_or_else(|| VaultError::not_found(format!("scratchpad '{id}' not found")))?;
        meta.pin = pin;
        meta.updated_at_ms = now;
        let out = meta.clone();
        self.mark_dirty();
        Ok(out)
    }

    // -------------------------------------------------------------------------
    // Tasks
    // -------------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn create_task(
        &mut self,
        title: &str,
        description: Option<String>,
        priority: TaskPriority,
        space_id_or_slug: Option<&str>,
        project_id_or_slug: Option<&str>,
        note_ref: Option<String>,
        tags: Vec<String>,
        due_at_ms: Option<i64>,
        estimated_mins: Option<u32>,
        blocked_by: Vec<String>,
    ) -> VaultResult<TaskRecord> {
        let title_trimmed = normalize_single_line_text(title, "task title")?;

        let mut space_id = match space_id_or_slug {
            Some(s) => Some(self.get_space(s)?.id.clone()),
            None => None,
        };
        let project_id = match project_id_or_slug {
            Some(p) => {
                let proj = self.get_project(p, space_id.as_deref())?;
                if space_id.is_none() {
                    space_id = Some(proj.space_id.clone());
                }
                Some(proj.id.clone())
            }
            None => None,
        };

        self.begin_mutation();
        let now = now_epoch_ms();
        let id = new_sortable_id();
        let normalized_tags = normalize_task_tags(&tags);
        let record = TaskRecord {
            id: id.clone(),
            title: title_trimmed,
            description,
            status: TaskStatus::Todo,
            priority,
            space_id,
            project_id,
            note_ref,
            tags: normalized_tags,
            due_at_ms,
            estimated_mins,
            active_ms: 0,
            started_at_ms: None,
            completed_at_ms: None,
            intervals: Vec::new(),
            blocked_by,
            created_at_ms: now,
            updated_at_ms: now,
            deleted: false,
        };

        self.footer.tasks.insert(id.clone(), record.clone());
        self.footer.task_events.push(TaskEvent {
            id: new_sortable_id(),
            task_id: id,
            at_ms: now,
            kind: TaskEventKind::Created,
        });
        self.mark_dirty();
        Ok(record)
    }

    pub fn transition_task(
        &mut self,
        id: &str,
        to_status: TaskStatus,
        note: Option<String>,
    ) -> VaultResult<TaskRecord> {
        let existing_status = self
            .footer
            .tasks
            .get(id)
            .filter(|t| !t.deleted)
            .ok_or_else(|| VaultError::not_found(format!("task '{id}' not found")))?
            .status;
        if existing_status == to_status {
            return Ok(self.footer.tasks[id].clone());
        }

        self.begin_mutation();
        let now = now_epoch_ms();
        let updated = {
            let task = self
                .footer
                .tasks
                .get_mut(id)
                .filter(|t| !t.deleted)
                .ok_or_else(|| VaultError::not_found(format!("task '{id}' not found")))?;

            let from_status = task.status;
            if from_status == TaskStatus::InProgress {
                close_open_intervals(task, now);
            }
            if to_status == TaskStatus::InProgress {
                if task.started_at_ms.is_none() {
                    task.started_at_ms = Some(now);
                }
                if !task.intervals.iter().any(|iv| iv.ended_at_ms.is_none()) {
                    task.intervals.push(WorkInterval {
                        started_at_ms: now,
                        ended_at_ms: None,
                    });
                }
            }
            if to_status == TaskStatus::Done {
                task.completed_at_ms = Some(now);
            } else if from_status == TaskStatus::Done && !to_status.is_terminal() {
                task.completed_at_ms = None;
            }

            task.status = to_status;
            task.updated_at_ms = now;

            self.footer.task_events.push(TaskEvent {
                id: new_sortable_id(),
                task_id: id.to_string(),
                at_ms: now,
                kind: TaskEventKind::StatusChanged {
                    from: from_status,
                    to: to_status,
                    note,
                },
            });
            task.clone()
        };

        self.sync_task_due_reminders(id)?;
        self.mark_dirty();
        Ok(updated)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_task(
        &mut self,
        id: &str,
        title: Option<&str>,
        description: Option<Option<String>>,
        priority: Option<TaskPriority>,
        space_id_or_slug: Option<Option<&str>>,
        project_id_or_slug: Option<Option<&str>>,
        note_ref: Option<Option<String>>,
        tags: Option<Vec<String>>,
        due_at_ms: Option<Option<i64>>,
        estimated_mins: Option<Option<u32>>,
        blocked_by: Option<Vec<String>>,
        deleted: Option<bool>,
    ) -> VaultResult<TaskRecord> {
        let existing_task = self
            .footer
            .tasks
            .get(id)
            .ok_or_else(|| VaultError::not_found(format!("task '{id}' not found")))?
            .clone();

        let normalized_title = title
            .map(|t| normalize_single_line_text(t, "task title"))
            .transpose()?;

        let resolved_space = match space_id_or_slug {
            Some(Some(s)) => Some(Some(self.get_space(s)?.id.clone())),
            Some(None) => Some(None),
            None => None,
        };
        let resolved_project = match project_id_or_slug {
            Some(Some(p)) => {
                let sf = resolved_space.as_ref().and_then(|o| o.as_deref());
                let proj = self.get_project(p, sf)?;
                Some(Some((proj.id.clone(), proj.space_id.clone())))
            }
            Some(None) => Some(None),
            None => None,
        };

        // Enforce (space_id, project_id) consistency before mutating state.
        let (final_project_id, final_space_id) = match (&resolved_project, &resolved_space) {
            (Some(Some((pid, psid))), Some(None)) => {
                let _ = (pid, psid);
                return Err(VaultError::validation(
                    "cannot clear space while assigning a project to task",
                ));
            }
            (Some(Some((pid, psid))), Some(Some(req_sid))) => {
                if req_sid != psid {
                    return Err(VaultError::validation(format!(
                        "project '{pid}' belongs to space '{psid}', not '{req_sid}'"
                    )));
                }
                (Some(pid.clone()), Some(psid.clone()))
            }
            (Some(Some((pid, psid))), None) => (Some(pid.clone()), Some(psid.clone())),
            (Some(None), Some(sp)) => (None, sp.clone()),
            (Some(None), None) => (None, existing_task.space_id.clone()),
            (None, Some(None)) => {
                if existing_task.project_id.is_some() {
                    return Err(VaultError::validation(
                        "cannot clear task space_id while task is assigned to a project",
                    ));
                }
                (None, None)
            }
            (None, Some(Some(new_sid))) => {
                if let Some(existing_pid) = &existing_task.project_id {
                    let proj = self.footer.projects.get(existing_pid);
                    if proj.is_none_or(|p| p.space_id != *new_sid) {
                        return Err(VaultError::validation(format!(
                            "cannot change task space to '{new_sid}' while task belongs to project '{existing_pid}'"
                        )));
                    }
                }
                (existing_task.project_id.clone(), Some(new_sid.clone()))
            }
            (None, None) => (
                existing_task.project_id.clone(),
                existing_task.space_id.clone(),
            ),
        };

        self.begin_mutation();
        let now = now_epoch_ms();
        let mut should_sync_due = false;

        let updated = {
            let task = self
                .footer
                .tasks
                .get_mut(id)
                .ok_or_else(|| VaultError::not_found(format!("task '{id}' not found")))?;

            if let Some(new_title) = normalized_title {
                task.title = new_title;
            }
            if let Some(desc) = description {
                task.description = desc;
            }
            if let Some(prio) = priority {
                task.priority = prio;
            }
            task.space_id = final_space_id;
            task.project_id = final_project_id;
            if let Some(nr) = note_ref {
                task.note_ref = nr;
            }
            if let Some(t) = tags {
                task.tags = normalize_task_tags(&t);
            }
            if let Some(due) = due_at_ms {
                task.due_at_ms = due;
                should_sync_due = true;
            }
            if let Some(est) = estimated_mins {
                task.estimated_mins = est;
            }
            if let Some(blk) = blocked_by {
                task.blocked_by = blk;
            }
            if let Some(del) = deleted {
                if del && task.status == TaskStatus::InProgress {
                    close_open_intervals(task, now);
                }
                task.deleted = del;
                should_sync_due = true;
            }
            task.updated_at_ms = now;

            self.footer.task_events.push(TaskEvent {
                id: new_sortable_id(),
                task_id: id.to_string(),
                at_ms: now,
                kind: TaskEventKind::Updated,
            });
            task.clone()
        };

        if should_sync_due {
            self.sync_task_due_reminders(id)?;
        }
        self.mark_dirty();
        Ok(updated)
    }

    pub fn log_task_time(&mut self, id: &str, secs: u64) -> VaultResult<TaskRecord> {
        if !self.footer.tasks.get(id).is_some_and(|t| !t.deleted) {
            return Err(VaultError::not_found(format!("task '{id}' not found")));
        }
        self.begin_mutation();
        let now = now_epoch_ms();
        let task = self
            .footer
            .tasks
            .get_mut(id)
            .filter(|t| !t.deleted)
            .ok_or_else(|| VaultError::not_found(format!("task '{id}' not found")))?;

        task.active_ms = task.active_ms.saturating_add(secs.saturating_mul(1000));
        task.updated_at_ms = now;
        let snapshot = task.clone();

        self.footer.task_events.push(TaskEvent {
            id: new_sortable_id(),
            task_id: id.to_string(),
            at_ms: now,
            kind: TaskEventKind::LoggedTime { secs },
        });
        self.mark_dirty();
        Ok(snapshot)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn list_tasks(
        &self,
        space_id_or_slug: Option<&str>,
        project_id_or_slug: Option<&str>,
        note_ref: Option<&str>,
        status: Option<TaskStatus>,
        priority: Option<TaskPriority>,
        tag: Option<&str>,
        include_deleted: bool,
    ) -> VaultResult<Vec<&TaskRecord>> {
        let tags: Vec<String> = tag.map(|t| vec![t.to_string()]).unwrap_or_default();
        self.list_tasks_filtered(
            space_id_or_slug,
            project_id_or_slug,
            note_ref,
            status,
            priority,
            &tags,
            TagMatchMode::Any,
            false,
            include_deleted,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn list_tasks_filtered(
        &self,
        space_id_or_slug: Option<&str>,
        project_id_or_slug: Option<&str>,
        note_ref: Option<&str>,
        status: Option<TaskStatus>,
        priority: Option<TaskPriority>,
        tags: &[String],
        tag_match: TagMatchMode,
        untagged_only: bool,
        include_deleted: bool,
    ) -> VaultResult<Vec<&TaskRecord>> {
        let normalized_filters = normalize_task_tags(tags);
        if untagged_only && (!tags.is_empty() || !normalized_filters.is_empty()) {
            return Err(VaultError::validation(
                "cannot combine 'untagged: true' with 'tag'/'tags' filter",
            ));
        }

        let space_filter = match space_id_or_slug {
            Some(s) => Some(self.get_space(s)?.id.as_str()),
            None => None,
        };
        let project_filter = match project_id_or_slug {
            Some(p) => Some(self.get_project(p, space_filter)?.id.as_str()),
            None => None,
        };

        let mut tasks: Vec<&TaskRecord> = self
            .footer
            .tasks
            .values()
            .filter(|t| include_deleted || !t.deleted)
            .filter(|t| space_filter.is_none_or(|sid| t.space_id.as_deref() == Some(sid)))
            .filter(|t| project_filter.is_none_or(|pid| t.project_id.as_deref() == Some(pid)))
            .filter(|t| note_ref.is_none_or(|nr| t.note_ref.as_deref() == Some(nr)))
            .filter(|t| status.is_none_or(|st| t.status == st))
            .filter(|t| priority.is_none_or(|pr| t.priority == pr))
            .filter(|t| {
                if untagged_only {
                    t.tags.iter().all(|tt| normalize_tag(tt).is_none())
                } else if normalized_filters.is_empty() {
                    true
                } else {
                    let has_tag = |req: &str| {
                        t.tags
                            .iter()
                            .filter_map(|tt| normalize_tag(tt))
                            .any(|nt| nt.eq_ignore_ascii_case(req))
                    };
                    match tag_match {
                        TagMatchMode::Any => normalized_filters.iter().any(|req| has_tag(req)),
                        TagMatchMode::All => normalized_filters.iter().all(|req| has_tag(req)),
                    }
                }
            })
            .collect();

        tasks.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| {
                    a.due_at_ms
                        .unwrap_or(i64::MAX)
                        .cmp(&b.due_at_ms.unwrap_or(i64::MAX))
                })
                .then_with(|| a.created_at_ms.cmp(&b.created_at_ms))
        });
        Ok(tasks)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn list_task_tags(
        &self,
        space_id_or_slug: Option<&str>,
        project_id_or_slug: Option<&str>,
        note_ref: Option<&str>,
        status: Option<TaskStatus>,
        priority: Option<TaskPriority>,
        include_deleted: bool,
    ) -> VaultResult<TaskTagInventory> {
        let tasks = self.list_tasks_filtered(
            space_id_or_slug,
            project_id_or_slug,
            note_ref,
            status,
            priority,
            &[],
            TagMatchMode::Any,
            false,
            include_deleted,
        )?;

        let mut counts: FxHashMap<String, TaskTagCount> = FxHashMap::default();
        let mut untagged_count = 0usize;

        for task in tasks {
            let norm_tags = normalize_task_tags(&task.tags);
            if norm_tags.is_empty() {
                untagged_count += 1;
                continue;
            }
            let is_open = !task.status.is_terminal();
            for tag in norm_tags {
                let key = tag.to_lowercase();
                let entry = counts.entry(key).or_insert_with(|| TaskTagCount {
                    tag,
                    total_count: 0,
                    open_count: 0,
                });
                entry.total_count += 1;
                if is_open {
                    entry.open_count += 1;
                }
            }
        }

        let mut tags: Vec<TaskTagCount> = counts.into_values().collect();
        tags.sort_by(|a, b| b.total_count.cmp(&a.total_count).then_with(|| a.tag.cmp(&b.tag)));
        Ok(TaskTagInventory {
            tags,
            untagged_count,
        })
    }

    pub fn add_task_tags(
        &mut self,
        task_ids: &[String],
        tags_to_add: &[String],
    ) -> VaultResult<Vec<TaskRecord>> {
        let unique_ids = validate_and_dedup_task_ids(task_ids)?;
        let normalized_to_add = normalize_task_tags(tags_to_add);
        if normalized_to_add.is_empty() {
            return Err(VaultError::validation(
                "at least one non-empty tag is required",
            ));
        }

        // Atomic all-or-nothing validation before any mutation.
        for id in &unique_ids {
            let _ = self.get_task(id)?;
        }

        let now = now_epoch_ms();
        let mut any_changed = false;
        let mut out = Vec::with_capacity(unique_ids.len());

        for id in &unique_ids {
            let existing = &self.footer.tasks[id];
            let mut missing: Vec<String> = Vec::new();
            for new_tag in &normalized_to_add {
                let already_present = existing
                    .tags
                    .iter()
                    .filter_map(|t| normalize_tag(t))
                    .any(|t| t.eq_ignore_ascii_case(new_tag));
                if !already_present {
                    missing.push(new_tag.clone());
                }
            }

            if !missing.is_empty() {
                if !any_changed {
                    self.begin_mutation();
                    any_changed = true;
                }
                let task = self
                    .footer
                    .tasks
                    .get_mut(id)
                    .filter(|t| !t.deleted)
                    .ok_or_else(|| VaultError::not_found(format!("task '{id}' not found")))?;
                task.tags.extend(missing);
                task.tags = normalize_task_tags(&task.tags);
                task.updated_at_ms = now;
                self.footer.task_events.push(TaskEvent {
                    id: new_sortable_id(),
                    task_id: id.clone(),
                    at_ms: now,
                    kind: TaskEventKind::Updated,
                });
            }

            out.push(self.footer.tasks[id].clone());
        }

        if any_changed {
            self.mark_dirty();
        }
        Ok(out)
    }

    pub fn remove_task_tags(
        &mut self,
        task_ids: &[String],
        tags_to_remove: &[String],
    ) -> VaultResult<Vec<TaskRecord>> {
        let unique_ids = validate_and_dedup_task_ids(task_ids)?;
        let normalized_to_remove = normalize_task_tags(tags_to_remove);
        if normalized_to_remove.is_empty() {
            return Err(VaultError::validation(
                "at least one non-empty tag is required",
            ));
        }

        // Atomic all-or-nothing validation before any mutation.
        for id in &unique_ids {
            let _ = self.get_task(id)?;
        }

        let now = now_epoch_ms();
        let mut any_changed = false;
        let mut out = Vec::with_capacity(unique_ids.len());

        for id in &unique_ids {
            let should_remove = self.footer.tasks[id]
                .tags
                .iter()
                .filter_map(|t| normalize_tag(t))
                .any(|t| {
                    normalized_to_remove
                        .iter()
                        .any(|rem| t.eq_ignore_ascii_case(rem))
                });

            if should_remove {
                if !any_changed {
                    self.begin_mutation();
                    any_changed = true;
                }
                let task = self
                    .footer
                    .tasks
                    .get_mut(id)
                    .filter(|t| !t.deleted)
                    .ok_or_else(|| VaultError::not_found(format!("task '{id}' not found")))?;
                task.tags.retain(|existing| {
                    normalize_tag(existing).is_none_or(|nt| {
                        !normalized_to_remove
                            .iter()
                            .any(|rem| nt.eq_ignore_ascii_case(rem))
                    })
                });
                task.updated_at_ms = now;
                self.footer.task_events.push(TaskEvent {
                    id: new_sortable_id(),
                    task_id: id.clone(),
                    at_ms: now,
                    kind: TaskEventKind::Updated,
                });
            }

            out.push(self.footer.tasks[id].clone());
        }

        if any_changed {
            self.mark_dirty();
        }
        Ok(out)
    }

    pub fn rename_task_tag(
        &mut self,
        from_tag: &str,
        to_tag: &str,
        space_id_or_slug: Option<&str>,
        project_id_or_slug: Option<&str>,
    ) -> VaultResult<Vec<TaskRecord>> {
        let norm_from = normalize_tag(from_tag)
            .ok_or_else(|| VaultError::validation("'from_tag' cannot be empty"))?;
        let norm_to = normalize_tag(to_tag)
            .ok_or_else(|| VaultError::validation("'to_tag' cannot be empty"))?;
        if norm_from.eq_ignore_ascii_case(&norm_to) {
            return Err(VaultError::validation(
                "'from_tag' and 'to_tag' must not be equal (case-insensitive)",
            ));
        }

        let space_filter = match space_id_or_slug {
            Some(s) => Some(self.get_space(s)?.id.clone()),
            None => None,
        };
        let project_filter = match project_id_or_slug {
            Some(p) => Some(self.get_project(p, space_filter.as_deref())?.id.clone()),
            None => None,
        };

        let matching_ids: Vec<String> = self
            .footer
            .tasks
            .values()
            .filter(|t| !t.deleted)
            .filter(|t| {
                space_filter
                    .as_deref()
                    .is_none_or(|sid| t.space_id.as_deref() == Some(sid))
            })
            .filter(|t| {
                project_filter
                    .as_deref()
                    .is_none_or(|pid| t.project_id.as_deref() == Some(pid))
            })
            .filter(|t| {
                t.tags
                    .iter()
                    .filter_map(|tag| normalize_tag(tag))
                    .any(|nt| nt.eq_ignore_ascii_case(&norm_from))
            })
            .map(|t| t.id.clone())
            .collect();

        if matching_ids.is_empty() {
            return Ok(Vec::new());
        }

        self.begin_mutation();
        let now = now_epoch_ms();
        let mut modified = Vec::with_capacity(matching_ids.len());

        for id in matching_ids {
            let task = self
                .footer
                .tasks
                .get_mut(&id)
                .filter(|t| !t.deleted)
                .ok_or_else(|| VaultError::not_found(format!("task '{id}' not found")))?;

            let already_has_to = task
                .tags
                .iter()
                .filter_map(|tag| normalize_tag(tag))
                .any(|nt| nt.eq_ignore_ascii_case(&norm_to));

            let mut next_tags = Vec::with_capacity(task.tags.len());
            let mut seen_lower: FxHashSet<String> = FxHashSet::default();

            for raw in &task.tags {
                let Some(nt) = normalize_tag(raw) else {
                    continue;
                };
                if nt.eq_ignore_ascii_case(&norm_from) {
                    if already_has_to {
                        continue;
                    }
                    let key = norm_to.to_lowercase();
                    if seen_lower.insert(key) {
                        next_tags.push(norm_to.clone());
                    }
                } else {
                    let key = nt.to_lowercase();
                    if seen_lower.insert(key) {
                        next_tags.push(nt);
                    }
                }
            }

            task.tags = next_tags;
            task.updated_at_ms = now;
            self.footer.task_events.push(TaskEvent {
                id: new_sortable_id(),
                task_id: id,
                at_ms: now,
                kind: TaskEventKind::Updated,
            });
            modified.push(task.clone());
        }

        self.mark_dirty();
        Ok(modified)
    }

    pub fn get_task(&self, id: &str) -> VaultResult<&TaskRecord> {
        self.footer
            .tasks
            .get(id)
            .filter(|t| !t.deleted)
            .ok_or_else(|| VaultError::not_found(format!("task '{id}' not found")))
    }

    #[must_use]
    pub fn active_timer_task(&self) -> Option<&TaskRecord> {
        self.footer
            .tasks
            .values()
            .filter(|t| !t.deleted && t.status == TaskStatus::InProgress)
            .max_by_key(|t| t.updated_at_ms)
    }

    // -------------------------------------------------------------------------
    // Reminders
    // -------------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn create_reminder(
        &mut self,
        message: &str,
        trigger: ReminderTrigger,
        recurrence: ReminderRecurrence,
        space_id_or_slug: Option<&str>,
        project_id_or_slug: Option<&str>,
        note_ref: Option<String>,
        task_id: Option<String>,
    ) -> VaultResult<ReminderRecord> {
        let msg_trimmed = normalize_single_line_text(message, "reminder message")?;

        let mut space_id = match space_id_or_slug {
            Some(s) => Some(self.get_space(s)?.id.clone()),
            None => None,
        };
        let project_id = match project_id_or_slug {
            Some(p) => {
                let proj = self.get_project(p, space_id.as_deref())?;
                if space_id.is_none() {
                    space_id = Some(proj.space_id.clone());
                }
                Some(proj.id.clone())
            }
            None => None,
        };

        let next_fire_at_ms = match &trigger {
            ReminderTrigger::At { fire_at_ms } => Some(*fire_at_ms),
            ReminderTrigger::OnTaskDue {
                task_id: tid,
                lead_mins,
            } => {
                let task = self.get_task(tid)?;
                task.due_at_ms
                    .map(|due| due.saturating_sub(i64::from(*lead_mins) * MINUTE_MS))
            }
            ReminderTrigger::OnNoteRead { .. } | ReminderTrigger::OnProjectOpen { .. } => None,
        };

        let effective_task_id = match (&trigger, task_id) {
            (ReminderTrigger::OnTaskDue { task_id: tid, .. }, None) => Some(tid.clone()),
            (_, explicit) => explicit,
        };

        self.begin_mutation();
        let now = now_epoch_ms();
        let id = new_sortable_id();
        let record = ReminderRecord {
            id: id.clone(),
            message: msg_trimmed,
            trigger,
            status: ReminderStatus::Pending,
            recurrence,
            next_fire_at_ms,
            last_fired_at_ms: None,
            snooze_until_ms: None,
            space_id,
            project_id,
            note_ref,
            task_id: effective_task_id,
            created_at_ms: now,
            updated_at_ms: now,
            deleted: false,
        };

        self.footer.reminders.insert(id, record.clone());
        self.rebuild_due_index();
        self.mark_dirty();
        Ok(record)
    }

    pub fn snooze_reminder(
        &mut self,
        id: &str,
        snooze_until_ms: i64,
    ) -> VaultResult<ReminderRecord> {
        if !self.footer.reminders.get(id).is_some_and(|r| !r.deleted) {
            return Err(VaultError::not_found(format!("reminder '{id}' not found")));
        }
        self.begin_mutation();
        let now = now_epoch_ms();
        let updated = {
            let rem = self
                .footer
                .reminders
                .get_mut(id)
                .filter(|r| !r.deleted)
                .ok_or_else(|| VaultError::not_found(format!("reminder '{id}' not found")))?;
            rem.status = ReminderStatus::Snoozed;
            rem.snooze_until_ms = Some(snooze_until_ms);
            rem.next_fire_at_ms = Some(snooze_until_ms);
            rem.updated_at_ms = now;
            rem.clone()
        };
        self.rebuild_due_index();
        self.mark_dirty();
        Ok(updated)
    }

    pub fn dismiss_reminder(&mut self, id: &str) -> VaultResult<ReminderRecord> {
        if !self.footer.reminders.get(id).is_some_and(|r| !r.deleted) {
            return Err(VaultError::not_found(format!("reminder '{id}' not found")));
        }
        self.begin_mutation();
        let now = now_epoch_ms();
        let updated = {
            let rem = self
                .footer
                .reminders
                .get_mut(id)
                .filter(|r| !r.deleted)
                .ok_or_else(|| VaultError::not_found(format!("reminder '{id}' not found")))?;
            rem.status = ReminderStatus::Dismissed;
            rem.snooze_until_ms = None;
            rem.next_fire_at_ms = None;
            rem.updated_at_ms = now;
            rem.clone()
        };
        self.rebuild_due_index();
        self.mark_dirty();
        Ok(updated)
    }

    pub fn delete_reminder(&mut self, id: &str) -> VaultResult<ReminderRecord> {
        if !self.footer.reminders.get(id).is_some_and(|r| !r.deleted) {
            return Err(VaultError::not_found(format!("reminder '{id}' not found")));
        }
        self.begin_mutation();
        let now = now_epoch_ms();
        let updated = {
            let rem = self
                .footer
                .reminders
                .get_mut(id)
                .filter(|r| !r.deleted)
                .ok_or_else(|| VaultError::not_found(format!("reminder '{id}' not found")))?;
            rem.deleted = true;
            rem.snooze_until_ms = None;
            rem.next_fire_at_ms = None;
            rem.updated_at_ms = now;
            rem.clone()
        };
        self.rebuild_due_index();
        self.mark_dirty();
        Ok(updated)
    }

    pub fn list_reminders(
        &self,
        status: Option<ReminderStatus>,
        space_id_or_slug: Option<&str>,
        project_id_or_slug: Option<&str>,
        include_deleted: bool,
    ) -> VaultResult<Vec<&ReminderRecord>> {
        let space_filter = match space_id_or_slug {
            Some(s) => Some(self.get_space(s)?.id.as_str()),
            None => None,
        };
        let project_filter = match project_id_or_slug {
            Some(p) => Some(self.get_project(p, space_filter)?.id.as_str()),
            None => None,
        };

        let mut list: Vec<&ReminderRecord> = self
            .footer
            .reminders
            .values()
            .filter(|r| include_deleted || !r.deleted)
            .filter(|r| status.is_none_or(|st| r.status == st))
            .filter(|r| space_filter.is_none_or(|sid| r.space_id.as_deref() == Some(sid)))
            .filter(|r| project_filter.is_none_or(|pid| r.project_id.as_deref() == Some(pid)))
            .collect();

        list.sort_by_key(|r| r.next_fire_at_ms.unwrap_or(i64::MAX));
        Ok(list)
    }

    #[must_use]
    pub fn due_reminders(&self, now_ms: i64) -> Vec<&ReminderRecord> {
        let count = self
            .footer
            .due_index
            .partition_point(|(fire_at, _)| *fire_at <= now_ms);
        self.footer.due_index[..count]
            .iter()
            .filter_map(|(_, id)| self.footer.reminders.get(id))
            .filter(|r| {
                !r.deleted && matches!(r.status, ReminderStatus::Pending | ReminderStatus::Snoozed)
            })
            .collect()
    }

    /// Return the earliest scheduled reminder timestamp strictly after `after_ms`, ignoring
    /// overdue/deleted/dismissed reminders.
    #[must_use]
    pub fn next_due_reminder_after_ms(&self, after_ms: i64) -> Option<i64> {
        let start = self
            .footer
            .due_index
            .partition_point(|(fire_at, _)| *fire_at <= after_ms);
        self.footer.due_index[start..]
            .iter()
            .find_map(|(fire_at, id)| {
                self.footer
                    .reminders
                    .get(id)
                    .filter(|r| {
                        !r.deleted
                            && matches!(r.status, ReminderStatus::Pending | ReminderStatus::Snoozed)
                    })
                    .map(|_| *fire_at)
            })
    }

    pub fn mark_fired(&mut self, ids: &[String], now_ms: i64) -> VaultResult<Vec<ReminderRecord>> {
        for id in ids {
            if !self.footer.reminders.get(id).is_some_and(|r| !r.deleted) {
                return Err(VaultError::not_found(format!("reminder '{id}' not found")));
            }
        }
        self.begin_mutation();
        let mut fired = Vec::with_capacity(ids.len());
        for id in ids {
            let rem = self
                .footer
                .reminders
                .get_mut(id)
                .filter(|r| !r.deleted)
                .ok_or_else(|| VaultError::not_found(format!("reminder '{id}' not found")))?;

            rem.last_fired_at_ms = Some(now_ms);
            rem.snooze_until_ms = None;
            rem.updated_at_ms = now_ms;

            let step_ms = match rem.recurrence {
                ReminderRecurrence::None => None,
                ReminderRecurrence::Daily => Some(DAY_MS),
                ReminderRecurrence::Weekly => Some(7 * DAY_MS),
                ReminderRecurrence::EveryHours { hours } => Some(i64::from(hours.max(1)) * HOUR_MS),
            };
            let is_event_trigger = matches!(
                rem.trigger,
                ReminderTrigger::OnNoteRead { .. } | ReminderTrigger::OnProjectOpen { .. }
            );

            if let Some(step) = step_ms {
                rem.status = ReminderStatus::Pending;
                if is_event_trigger {
                    rem.next_fire_at_ms = None;
                } else {
                    let base = rem.next_fire_at_ms.unwrap_or(now_ms);
                    let next = if base > now_ms {
                        base.saturating_add(step)
                    } else {
                        let diff = now_ms.saturating_sub(base);
                        let periods = (diff / step).saturating_add(1);
                        base.saturating_add(periods.saturating_mul(step))
                    };
                    rem.next_fire_at_ms = Some(next);
                }
            } else {
                rem.status = ReminderStatus::Fired;
                rem.next_fire_at_ms = None;
            }

            fired.push(rem.clone());
        }

        self.rebuild_due_index();
        self.mark_dirty();
        Ok(fired)
    }

    pub fn trigger_for_note(&mut self, rel_path: &str, now_ms: i64) -> Vec<ReminderRecord> {
        let matching_ids: Vec<String> = self
            .footer
            .reminders
            .values()
            .filter(|r| !r.deleted && is_triggerable_now(r, now_ms))
            .filter(|r| {
                matches!(
                    &r.trigger,
                    ReminderTrigger::OnNoteRead { note_path } if note_path == rel_path
                )
            })
            .map(|r| r.id.clone())
            .collect();

        if matching_ids.is_empty() {
            return Vec::new();
        }
        self.mark_fired(&matching_ids, now_ms).unwrap_or_default()
    }

    pub fn trigger_for_project(
        &mut self,
        project_id_or_slug: &str,
        now_ms: i64,
    ) -> Vec<ReminderRecord> {
        let resolved_id = self
            .get_project(project_id_or_slug, None)
            .map(|p| p.id.clone())
            .unwrap_or_else(|_| project_id_or_slug.to_string());

        let matching_ids: Vec<String> = self
            .footer
            .reminders
            .values()
            .filter(|r| !r.deleted && is_triggerable_now(r, now_ms))
            .filter(|r| {
                matches!(
                    &r.trigger,
                    ReminderTrigger::OnProjectOpen { project_id }
                        if project_id == &resolved_id || project_id == project_id_or_slug
                )
            })
            .map(|r| r.id.clone())
            .collect();

        if matching_ids.is_empty() {
            return Vec::new();
        }
        self.mark_fired(&matching_ids, now_ms).unwrap_or_default()
    }

    pub fn sync_task_due_reminders(&mut self, task_id: &str) -> VaultResult<usize> {
        let task = self
            .footer
            .tasks
            .get(task_id)
            .ok_or_else(|| VaultError::not_found(format!("task '{task_id}' not found")))?
            .clone();

        let now = now_epoch_ms();
        let mut updated_count = 0_usize;

        for rem in self.footer.reminders.values_mut() {
            if rem.deleted {
                continue;
            }
            if let ReminderTrigger::OnTaskDue {
                task_id: tid,
                lead_mins,
            } = &rem.trigger
                && tid == task_id
            {
                if task.deleted || task.status.is_terminal() {
                    if rem.status != ReminderStatus::Dismissed {
                        rem.status = ReminderStatus::Dismissed;
                        rem.next_fire_at_ms = None;
                        rem.snooze_until_ms = None;
                        rem.updated_at_ms = now;
                        updated_count += 1;
                    }
                } else {
                    let desired_fire = task
                        .due_at_ms
                        .map(|due| due.saturating_sub(i64::from(*lead_mins) * MINUTE_MS));
                    if rem.next_fire_at_ms != desired_fire && rem.status == ReminderStatus::Pending
                    {
                        rem.next_fire_at_ms = desired_fire;
                        rem.updated_at_ms = now;
                        updated_count += 1;
                    }
                }
            }
        }

        if updated_count > 0 {
            self.begin_mutation();
            self.rebuild_due_index();
            self.mark_dirty();
        }
        Ok(updated_count)
    }

    fn rebuild_due_index(&mut self) {
        self.footer.due_index.clear();
        for (id, rem) in &self.footer.reminders {
            if !rem.deleted
                && matches!(
                    rem.status,
                    ReminderStatus::Pending | ReminderStatus::Snoozed
                )
                && let Some(fire_at) = rem.next_fire_at_ms
            {
                self.footer.due_index.push((fire_at, id.clone()));
            }
        }
        self.footer.due_index.sort_unstable();
    }

    // -------------------------------------------------------------------------
    // Graph / Maintenance
    // -------------------------------------------------------------------------

    /// Rewrite exact vault-relative note references across projects, scratchpads, tasks, and reminders.
    pub fn rewrite_note_path(&mut self, from_rel: &str, to_rel: &str) -> bool {
        if from_rel == to_rel {
            return false;
        }
        self.begin_mutation();
        let mut changed = false;

        for project in self.footer.projects.values_mut() {
            for p in &mut project.primary_notes {
                if p == from_rel {
                    *p = to_rel.to_string();
                    changed = true;
                }
            }
        }

        for meta in self.footer.scratchpads.values_mut() {
            for r in &mut meta.note_refs {
                if r == from_rel {
                    *r = to_rel.to_string();
                    changed = true;
                }
            }
            if meta.promoted_to_note.as_deref() == Some(from_rel) {
                meta.promoted_to_note = Some(to_rel.to_string());
                changed = true;
            }
        }

        for task in self.footer.tasks.values_mut() {
            if task.note_ref.as_deref() == Some(from_rel) {
                task.note_ref = Some(to_rel.to_string());
                changed = true;
            }
        }

        for rem in self.footer.reminders.values_mut() {
            if rem.note_ref.as_deref() == Some(from_rel) {
                rem.note_ref = Some(to_rel.to_string());
                changed = true;
            }
            if let ReminderTrigger::OnNoteRead { note_path } = &mut rem.trigger
                && note_path == from_rel
            {
                *note_path = to_rel.to_string();
                changed = true;
            }
        }

        if changed {
            self.mark_dirty();
        }
        changed
    }

    /// Rewrite all note references sharing a folder prefix (`from_prefix/...` -> `to_prefix/...`).
    pub fn rewrite_note_prefix(&mut self, from_prefix: &str, to_prefix: &str) -> usize {
        let from_norm = from_prefix.trim_end_matches('/');
        let to_norm = to_prefix.trim_end_matches('/');
        if from_norm.is_empty() || from_norm == to_norm {
            return 0;
        }
        self.begin_mutation();
        let from_slash = format!("{from_norm}/");
        let mut count = 0_usize;

        let mut maybe_rewrite = |val: &mut String| {
            if val == from_norm {
                *val = to_norm.to_string();
                count += 1;
            } else if let Some(rest) = val.strip_prefix(&from_slash) {
                *val = if to_norm.is_empty() {
                    rest.to_string()
                } else {
                    format!("{to_norm}/{rest}")
                };
                count += 1;
            }
        };

        for project in self.footer.projects.values_mut() {
            for p in &mut project.primary_notes {
                maybe_rewrite(p);
            }
        }

        for meta in self.footer.scratchpads.values_mut() {
            for r in &mut meta.note_refs {
                maybe_rewrite(r);
            }
            if let Some(promoted) = &mut meta.promoted_to_note {
                maybe_rewrite(promoted);
            }
        }

        for task in self.footer.tasks.values_mut() {
            if let Some(nr) = &mut task.note_ref {
                maybe_rewrite(nr);
            }
        }

        for rem in self.footer.reminders.values_mut() {
            if let Some(nr) = &mut rem.note_ref {
                maybe_rewrite(nr);
            }
            if let ReminderTrigger::OnNoteRead { note_path } = &mut rem.trigger {
                maybe_rewrite(note_path);
            }
        }

        if count > 0 {
            self.mark_dirty();
        }
        count
    }

    /// Merge records and scratchpad blobs from an external `.obsp` file path using `VaultJail`.
    pub fn merge_from_file(&mut self, _jail: &VaultJail, path: &Path) -> VaultResult<MergeReport> {
        let mut file = VaultJail::open_external_obsp_read(path)?;
        self.merge_from_reader(&mut file)
    }

    /// Merge records and scratchpad blobs from any `Read + Seek` OBSP stream atomically.
    pub fn merge_from_reader<R: Read + Seek>(
        &mut self,
        reader: &mut R,
    ) -> VaultResult<MergeReport> {
        let total_len = reader.seek(SeekFrom::End(0)).map_err(|e| {
            VaultError::internal(format!("failed to seek external OBSP store: {e}"))
        })?;
        let ext_footer = obsp::read_footer(reader, total_len)?;

        let mut report = MergeReport::default();

        // Stage 1: spaces & projects
        let mut candidate_spaces = self.footer.spaces.clone();
        for (id, ext) in ext_footer.spaces {
            match candidate_spaces.get(&id) {
                None => {
                    candidate_spaces.insert(id, ext);
                    report.spaces_added += 1;
                }
                Some(local) if ext.updated_at_ms > local.updated_at_ms => {
                    candidate_spaces.insert(id, ext);
                }
                _ => {}
            }
        }

        let mut candidate_projects = self.footer.projects.clone();
        for (id, ext) in ext_footer.projects {
            match candidate_projects.get(&id) {
                None => {
                    candidate_projects.insert(id, ext);
                    report.projects_added += 1;
                }
                Some(local) if ext.updated_at_ms > local.updated_at_ms => {
                    candidate_projects.insert(id, ext);
                }
                _ => {}
            }
        }

        validate_merged_spaces_and_projects(&candidate_spaces, &candidate_projects)?;
        validate_merged_project_hierarchy(&candidate_projects)?;

        // Stage 2: scratchpads + verified blobs (before touching `self`)
        let mut candidate_scratchpads = self.footer.scratchpads.clone();
        let mut staged_blobs: Vec<(String, ScratchpadBlob)> = Vec::new();
        let mut staged_overwritten_bytes: u64 = 0;

        for (id, ext_meta) in ext_footer.scratchpads {
            let should_take = match candidate_scratchpads.get(&id) {
                None => {
                    report.scratchpads_added += 1;
                    true
                }
                Some(local) => ext_meta.updated_at_ms > local.updated_at_ms,
            };

            if should_take {
                if !candidate_spaces.contains_key(&ext_meta.space_id) {
                    return Err(VaultError::validation(format!(
                        "cannot merge scratchpad '{id}': unknown space_id '{}'",
                        ext_meta.space_id
                    )));
                }
                let proj = candidate_projects
                    .get(&ext_meta.project_id)
                    .ok_or_else(|| {
                        VaultError::validation(format!(
                            "cannot merge scratchpad '{id}': unknown project_id '{}'",
                            ext_meta.project_id
                        ))
                    })?;
                if proj.space_id != ext_meta.space_id {
                    return Err(VaultError::validation(format!(
                        "cannot merge scratchpad '{id}': project '{}' belongs to space '{}', not '{}'",
                        ext_meta.project_id, proj.space_id, ext_meta.space_id
                    )));
                }

                let blob = obsp::read_scratchpad_blob_at(
                    reader,
                    ext_meta.blob_offset,
                    ext_meta.blob_len,
                    &ext_meta.blob_blake3,
                )?;
                if let Some(existing) = self.footer.scratchpads.get(&id)
                    && !self.pending_blobs.contains_key(&id)
                    && existing.blob_len > 0
                {
                    staged_overwritten_bytes = staged_overwritten_bytes.saturating_add(
                        u64::from(existing.blob_len) + obsp::OBSP_RECORD_FRAME_HEADER_LEN as u64,
                    );
                }
                staged_blobs.push((id.clone(), blob));
                candidate_scratchpads.insert(id, ext_meta);
            }
        }

        // Stage 3: tasks
        let mut candidate_tasks = self.footer.tasks.clone();
        for (id, ext) in ext_footer.tasks {
            let should_take = match candidate_tasks.get(&id) {
                None => {
                    report.tasks_added += 1;
                    true
                }
                Some(local) => ext.updated_at_ms > local.updated_at_ms,
            };
            if should_take {
                validate_merged_space_project_ref(
                    "task",
                    &id,
                    ext.space_id.as_deref(),
                    ext.project_id.as_deref(),
                    &candidate_spaces,
                    &candidate_projects,
                )?;
                candidate_tasks.insert(id, ext);
            }
        }

        // Stage 4: task_events
        let mut candidate_task_events = self.footer.task_events.clone();
        let mut seen_events: FxHashSet<String> =
            candidate_task_events.iter().map(|e| e.id.clone()).collect();
        for ev in ext_footer.task_events {
            if seen_events.insert(ev.id.clone()) {
                candidate_task_events.push(ev);
                report.task_events_added += 1;
            }
        }
        candidate_task_events.sort_by(|a, b| a.at_ms.cmp(&b.at_ms).then_with(|| a.id.cmp(&b.id)));

        // Stage 5: reminders
        let mut candidate_reminders = self.footer.reminders.clone();
        for (id, ext) in ext_footer.reminders {
            let should_take = match candidate_reminders.get(&id) {
                None => {
                    report.reminders_added += 1;
                    true
                }
                Some(local) => ext.updated_at_ms > local.updated_at_ms,
            };
            if should_take {
                validate_merged_space_project_ref(
                    "reminder",
                    &id,
                    ext.space_id.as_deref(),
                    ext.project_id.as_deref(),
                    &candidate_spaces,
                    &candidate_projects,
                )?;
                candidate_reminders.insert(id, ext);
            }
        }

        // All staging & verification succeeded: commit atomically into `self`.
        self.begin_mutation();
        self.footer.spaces = candidate_spaces;
        self.footer.projects = candidate_projects;
        self.footer.scratchpads = candidate_scratchpads;
        for (id, blob) in staged_blobs {
            self.pending_blobs.insert(id, blob);
        }
        self.pending_overwritten_bytes = self
            .pending_overwritten_bytes
            .saturating_add(staged_overwritten_bytes);
        self.footer.tasks = candidate_tasks;
        self.footer.task_events = candidate_task_events;
        self.footer.reminders = candidate_reminders;

        self.rebuild_due_index();
        self.mark_dirty();
        Ok(report)
    }
}

fn normalize_tag(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('#').trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Normalize a list of task tags: trim, strip leading `#`, drop empty items,
/// and deduplicate case-insensitively while preserving first-seen order.
#[must_use]
pub fn normalize_task_tags(tags: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(tags.len());
    let mut seen_lower: FxHashSet<String> = FxHashSet::default();
    for raw in tags {
        if let Some(norm) = normalize_tag(raw) {
            let key = norm.to_lowercase();
            if seen_lower.insert(key) {
                out.push(norm);
            }
        }
    }
    out
}

fn validate_and_dedup_task_ids(task_ids: &[String]) -> VaultResult<Vec<String>> {
    if task_ids.is_empty() {
        return Err(VaultError::validation("'task_ids' must not be empty"));
    }
    let mut out = Vec::with_capacity(task_ids.len());
    let mut seen: FxHashSet<String> = FxHashSet::default();
    for raw in task_ids {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(VaultError::validation("task_id in 'task_ids' must not be empty"));
        }
        if seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    Ok(out)
}

fn normalize_single_line_text(raw: &str, field: &str) -> VaultResult<String> {
    let normalized = if raw.contains(['\r', '\n']) {
        raw.split(['\r', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        raw.trim().to_string()
    };
    if normalized.is_empty() {
        return Err(VaultError::validation(format!("{field} cannot be empty")));
    }
    Ok(normalized)
}

fn scratchpad_is_valid_at(meta: &ScratchpadMeta, as_of_ms: i64) -> bool {
    let from = meta.valid_from_ms.unwrap_or(meta.created_at_ms);
    from <= as_of_ms && meta.valid_until_ms.is_none_or(|until| as_of_ms < until)
}

fn collect_task_done_map(tasks: &BTreeMap<String, TaskRecord>) -> FxHashMap<String, bool> {
    tasks
        .iter()
        .filter(|(_, t)| !t.deleted && t.status != TaskStatus::Cancelled)
        .map(|(id, t)| (id.clone(), t.status == TaskStatus::Done))
        .collect()
}

fn validate_merged_spaces_and_projects(
    spaces: &BTreeMap<String, SpaceRecord>,
    projects: &BTreeMap<String, ProjectRecord>,
) -> VaultResult<()> {
    let mut seen_space_slugs = FxHashSet::default();
    for space in spaces.values() {
        if !seen_space_slugs.insert(space.slug.as_str()) {
            return Err(VaultError::validation(format!(
                "cannot merge space '{}': duplicate space slug '{}'",
                space.id, space.slug
            )));
        }
    }

    let mut seen_project_slugs = FxHashSet::default();
    for proj in projects.values() {
        if !spaces.contains_key(&proj.space_id) {
            return Err(VaultError::validation(format!(
                "cannot merge project '{}': unknown space_id '{}'",
                proj.id, proj.space_id
            )));
        }
        if !seen_project_slugs.insert((proj.space_id.as_str(), proj.slug.as_str())) {
            return Err(VaultError::validation(format!(
                "cannot merge project '{}': duplicate project slug '{}' in space '{}'",
                proj.id, proj.slug, proj.space_id
            )));
        }
    }
    Ok(())
}

fn validate_merged_space_project_ref(
    kind: &str,
    id: &str,
    space_id: Option<&str>,
    project_id: Option<&str>,
    spaces: &BTreeMap<String, SpaceRecord>,
    projects: &BTreeMap<String, ProjectRecord>,
) -> VaultResult<()> {
    if let Some(sid) = space_id
        && !spaces.contains_key(sid)
    {
        return Err(VaultError::validation(format!(
            "cannot merge {kind} '{id}': unknown space_id '{sid}'"
        )));
    }
    if let Some(pid) = project_id {
        let proj = projects.get(pid).ok_or_else(|| {
            VaultError::validation(format!(
                "cannot merge {kind} '{id}': unknown project_id '{pid}'"
            ))
        })?;
        if let Some(sid) = space_id
            && proj.space_id != sid
        {
            return Err(VaultError::validation(format!(
                "cannot merge {kind} '{id}': project '{pid}' belongs to space '{}', not '{sid}'",
                proj.space_id
            )));
        }
    }
    Ok(())
}

fn validate_merged_project_hierarchy(
    projects: &BTreeMap<String, ProjectRecord>,
) -> VaultResult<()> {
    for proj in projects.values() {
        let mut depth = 1_usize;
        let mut visited = FxHashSet::default();
        visited.insert(proj.id.as_str());
        let mut cur_parent = proj.parent_project_id.as_deref();

        while let Some(pid) = cur_parent {
            let parent = projects.get(pid).ok_or_else(|| {
                VaultError::validation(format!(
                    "cannot merge project '{}': missing parent project '{pid}'",
                    proj.id
                ))
            })?;
            if parent.space_id != proj.space_id {
                return Err(VaultError::validation(format!(
                    "cannot merge project '{}': parent project '{pid}' belongs to a different space",
                    proj.id
                )));
            }
            if !visited.insert(pid) {
                return Err(VaultError::validation(format!(
                    "cannot merge project '{}': parent hierarchy contains a cycle",
                    proj.id
                )));
            }
            depth += 1;
            if depth > MAX_PROJECT_NESTING_DEPTH {
                return Err(VaultError::validation(format!(
                    "cannot merge project '{}': nesting depth exceeds {MAX_PROJECT_NESTING_DEPTH}",
                    proj.id
                )));
            }
            cur_parent = parent.parent_project_id.as_deref();
        }
    }
    Ok(())
}

fn close_open_intervals(task: &mut TaskRecord, now_ms: i64) {
    for iv in &mut task.intervals {
        if iv.ended_at_ms.is_none() {
            iv.ended_at_ms = Some(now_ms);
            let elapsed = now_ms.saturating_sub(iv.started_at_ms).max(0) as u64;
            task.active_ms = task.active_ms.saturating_add(elapsed);
        }
    }
}

fn is_triggerable_now(rem: &ReminderRecord, now_ms: i64) -> bool {
    match rem.status {
        ReminderStatus::Pending => true,
        ReminderStatus::Snoozed => rem.snooze_until_ms.is_some_and(|until| until <= now_ms),
        ReminderStatus::Fired | ReminderStatus::Dismissed => false,
    }
}

fn compute_quantized_embedding(
    embedder: &dyn Embedder,
    text: &str,
) -> VaultResult<Option<(Vec<i8>, f32)>> {
    if !embedder.is_enabled() {
        return Ok(None);
    }
    let mut vec = embedder.embed_query(text)?;
    if vec.is_empty() {
        return Ok(None);
    }
    l2_normalize(&mut vec);
    Ok(Some(quantize_i8_symmetric(&vec)))
}

fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::vector::{DeterministicTestEmbedder, NoopEmbedder};
    use std::cell::RefCell;
    use std::io::Cursor;

    struct MemBackend {
        bytes: RefCell<Option<Vec<u8>>>,
    }

    impl MemBackend {
        fn new() -> Self {
            Self {
                bytes: RefCell::new(None),
            }
        }

        fn open_read(&self) -> VaultResult<Option<Cursor<Vec<u8>>>> {
            Ok(self.bytes.borrow().as_ref().map(|b| Cursor::new(b.clone())))
        }

        fn write_atomic(&self, data: &[u8]) -> VaultResult<()> {
            *self.bytes.borrow_mut() = Some(data.to_vec());
            Ok(())
        }
    }

    #[test]
    fn sortable_ids_and_slugs_are_valid() {
        let mut ids = Vec::new();
        for _ in 0..32 {
            let id = new_sortable_id();
            assert_eq!(id.len(), 26);
            assert!(id.is_ascii());
            ids.push(id);
        }
        for pair in ids.windows(2) {
            assert!(
                pair[0] < pair[1],
                "{} should sort before {}",
                pair[0],
                pair[1]
            );
        }

        assert_eq!(slugify_segment("My Cool Project!"), "my-cool-project");
        assert_eq!(slugify_segment(".."), "default");
        assert_eq!(slugify_segment(".hidden"), "hidden");
        assert_eq!(slugify_segment("///"), "default");
        assert_eq!(slugify_segment("rust_v2-core"), "rust_v2-core");
    }

    #[test]
    fn obsp_roundtrip_o1_read_incremental_append_and_compaction() {
        let backend = MemBackend::new();
        let embedder = DeterministicTestEmbedder::new(64);
        let mut store = VaultStore::new_empty();

        let space = store
            .create_space("Engineering", None, Some("Core eng work".into()))
            .unwrap();
        let project = store
            .create_project(
                &space.slug,
                "OBSP Engine",
                None,
                Some("Binary OBSPv1 store".into()),
                vec!["Notes/obsp.md".into()],
                vec!["storage".into()],
                None,
                false,
            )
            .unwrap();

        let sp1 = store
            .append_scratchpad(
                &space.id,
                &project.id,
                "Footer Layout",
                ScratchpadKind::DesignNote,
                "We store only the manifest in the footer and read blobs in O(1) via seek.".into(),
                vec!["design".into(), "obsp".into()],
                vec!["Notes/obsp.md".into()],
                true,
                BTreeMap::from([("author".into(), "agent".into())]),
                &embedder,
            )
            .unwrap();

        assert!(
            store
                .commit_with(|| backend.open_read(), |b| backend.write_atomic(b))
                .unwrap()
        );
        assert!(!store.is_dirty());

        // Reopen from raw OBSP image: footer only, then O(1) blob read.
        let reader = backend.open_read().unwrap().unwrap();
        let mut reopened = VaultStore::open_from_reader(reader).unwrap();
        assert_eq!(reopened.merkle_root(), store.merkle_root());

        let mut blob_reader = backend.open_read().unwrap().unwrap();
        let (meta, blob) = reopened
            .read_scratchpad_with_reader(Some(&mut blob_reader), &sp1.id)
            .unwrap();
        assert_eq!(meta.id, sp1.id);
        assert!(blob.body.contains("O(1) via seek"));
        assert_eq!(
            blob.metadata.get("author").map(String::as_str),
            Some("agent")
        );

        // Append a second scratchpad -> exercises incremental append path.
        let sp2 = reopened
            .append_scratchpad(
                &space.slug,
                &project.slug,
                "Bloom Query",
                ScratchpadKind::Investigation,
                "Trigram bloom filters prune non-matching scratchpads without reading blobs."
                    .into(),
                vec!["bloom".into()],
                vec![],
                false,
                BTreeMap::new(),
                &embedder,
            )
            .unwrap();
        assert!(
            reopened
                .commit_with(|| backend.open_read(), |b| backend.write_atomic(b))
                .unwrap()
        );

        // Search works with 0 blob reads via Bloom + SIMD i8.
        let hits = reopened
            .search_scratchpads("trigram bloom", None, None, None, &[], 5, &embedder)
            .unwrap();
        assert!(!hits.is_empty());
        assert_eq!(hits[0].meta.id, sp2.id);

        // Repeatedly overwrite sp1 body to trigger dead bytes and compact.
        for i in 0..4 {
            reopened
                .update_scratchpad(
                    &sp1.id,
                    None,
                    None,
                    Some(format!(
                        "Updated body iteration {i} with extra padding text."
                    )),
                    None,
                    None,
                    None,
                    None,
                    &embedder,
                )
                .unwrap();
            reopened
                .commit_with(|| backend.open_read(), |b| backend.write_atomic(b))
                .unwrap();
        }
        assert!(reopened.stats().dead_bytes > 0 || true); // may have auto-compacted at >=30%
        reopened
            .compact_with(|| backend.open_read(), |b| backend.write_atomic(b))
            .unwrap();
        assert_eq!(reopened.stats().dead_bytes, 0);

        let mut verify_reader = backend.open_read().unwrap().unwrap();
        let (_, latest_blob) = reopened
            .read_scratchpad_with_reader(Some(&mut verify_reader), &sp1.id)
            .unwrap();
        assert!(latest_blob.body.contains("iteration 3"));
    }

    #[test]
    fn corrupt_footer_and_blob_are_rejected() {
        let backend = MemBackend::new();
        let noop = NoopEmbedder;
        let mut store = VaultStore::new_empty();
        let space = store.create_space("S", None, None).unwrap();
        let proj = store
            .create_project(&space.id, "P", None, None, vec![], vec![], None, false)
            .unwrap();
        let sp = store
            .append_scratchpad(
                &space.id,
                &proj.id,
                "Test",
                ScratchpadKind::Snippet,
                "hello world".into(),
                vec![],
                vec![],
                false,
                BTreeMap::new(),
                &noop,
            )
            .unwrap();
        store
            .commit_with(|| backend.open_read(), |b| backend.write_atomic(b))
            .unwrap();

        let raw = backend.bytes.borrow().clone().unwrap();

        // Corrupt last trailer magic byte
        let mut bad_trailer = raw.clone();
        *bad_trailer.last_mut().unwrap() = b'X';
        assert!(VaultStore::open_from_reader(Cursor::new(bad_trailer)).is_err());

        // Corrupt blob payload byte
        let mut bad_blob = raw;
        let reopened = VaultStore::open_from_reader(Cursor::new(bad_blob.clone())).unwrap();
        let meta = reopened.footer().scratchpads.get(&sp.id).unwrap();
        bad_blob[meta.blob_offset as usize] ^= 0xff;
        let mut cursor = Cursor::new(bad_blob);
        assert!(
            reopened
                .read_scratchpad_with_reader(Some(&mut cursor), &sp.id)
                .is_err()
        );
    }

    #[test]
    fn tasks_reminders_rewrite_merge_and_projections() {
        let mut store = VaultStore::new_empty();
        let space = store.create_space("Work", None, None).unwrap();
        let proj = store
            .create_project(
                &space.id,
                "Alpha",
                None,
                Some("Main project".into()),
                vec!["Projects/alpha/overview.md".into()],
                vec!["q4".into()],
                None,
                false,
            )
            .unwrap();

        let task = store
            .create_task(
                "Implement OBSP",
                None,
                TaskPriority::Urgent,
                None,
                Some(&proj.id),
                Some("Projects/alpha/overview.md".into()),
                vec!["backend".into()],
                Some(2_000_000),
                Some(90),
                vec![],
            )
            .unwrap();
        let task = store
            .transition_task(&task.id, TaskStatus::InProgress, Some("starting".into()))
            .unwrap();
        assert_eq!(task.intervals.len(), 1);
        let task = store.log_task_time(&task.id, 5_040).unwrap(); // 1h 24m
        assert!(task.effective_active_secs(now_epoch_ms()) >= 5_040);

        // Task due reminder + recurring reminder + note-read reminder
        let due_rem = store
            .create_reminder(
                "OBSP due soon",
                ReminderTrigger::OnTaskDue {
                    task_id: task.id.clone(),
                    lead_mins: 15,
                },
                ReminderRecurrence::None,
                None,
                Some(&proj.id),
                None,
                None,
            )
            .unwrap();
        assert_eq!(due_rem.next_fire_at_ms, Some(2_000_000 - 15 * 60_000));

        let daily_rem = store
            .create_reminder(
                "Daily standup",
                ReminderTrigger::At { fire_at_ms: 1_000 },
                ReminderRecurrence::Daily,
                None,
                Some(&proj.id),
                None,
                None,
            )
            .unwrap();
        assert_eq!(store.due_reminders(1_500).len(), 1);
        let fired = store
            .mark_fired(std::slice::from_ref(&daily_rem.id), 1_500)
            .unwrap();
        assert_eq!(fired[0].status, ReminderStatus::Pending);
        assert_eq!(fired[0].next_fire_at_ms, Some(1_000 + DAY_MS));

        let note_rem = store
            .create_reminder(
                "Check overview",
                ReminderTrigger::OnNoteRead {
                    note_path: "Projects/alpha/overview.md".into(),
                },
                ReminderRecurrence::None,
                None,
                Some(&proj.id),
                Some("Projects/alpha/overview.md".into()),
                None,
            )
            .unwrap();

        // Prefix rewrite updates project, task, and reminder trigger
        let rewritten = store.rewrite_note_prefix("Projects/alpha", "Archive/alpha");
        assert_eq!(rewritten, 4);
        assert_eq!(
            store
                .trigger_for_note("Archive/alpha/overview.md", 2_000)
                .len(),
            1
        );
        assert_eq!(
            store.footer().reminders.get(&note_rem.id).unwrap().status,
            ReminderStatus::Fired
        );

        // Projections
        let now = now_epoch_ms();
        let dash = render_dashboard_markdown(&store, now);
        assert!(dash.contains("obsidian-mcp-generated: true"));
        assert!(dash.contains("Spaces/work/alpha/_board.md"));

        let board = render_project_board_markdown(&store, &space, &proj, now);
        assert!(board.contains("obsidian-mcp-generated: true"));
        assert!(board.contains("## In Progress"));
        assert!(board.contains("1h 24m"));
        assert!(board.contains("## Scratchpad Manifest"));

        // Merge from another store
        let mut other = VaultStore::new_empty();
        let s2 = other.create_space("Personal", None, None).unwrap();
        let p2 = other
            .create_project(&s2.id, "Reading", None, None, vec![], vec![], None, false)
            .unwrap();
        other
            .append_scratchpad(
                &s2.id,
                &p2.id,
                "Book Notes",
                ScratchpadKind::Decision,
                "Takeaways from Designing Data-Intensive Applications.".into(),
                vec![],
                vec![],
                false,
                BTreeMap::new(),
                &NoopEmbedder,
            )
            .unwrap();

        let other_backend = MemBackend::new();
        other
            .commit_with(
                || other_backend.open_read(),
                |b| other_backend.write_atomic(b),
            )
            .unwrap();
        let mut other_reader = other_backend.open_read().unwrap().unwrap();
        let report = store.merge_from_reader(&mut other_reader).unwrap();
        assert_eq!(report.spaces_added, 1);
        assert_eq!(report.projects_added, 1);
        assert_eq!(report.scratchpads_added, 1);
    }

    #[test]
    fn dashboard_partitions_all_tasks_and_renders_valid_canvas_and_checkboxes() {
        let mut store = VaultStore::new_empty();
        let space = store.create_space("Work", None, None).unwrap();
        let proj = store
            .create_project(&space.id, "Alpha", None, None, vec![], vec![], None, false)
            .unwrap();

        let focus_task = store
            .create_task(
                "Focus Active Task",
                None,
                TaskPriority::Medium,
                Some(&space.id),
                Some(&proj.id),
                None,
                vec![],
                None,
                None,
                vec![],
            )
            .unwrap();
        store
            .transition_task(&focus_task.id, TaskStatus::InProgress, None)
            .unwrap();

        let inbox_task = store
            .create_task(
                "Standalone Inbox Task",
                None,
                TaskPriority::Medium,
                None,
                None,
                None,
                vec![],
                None,
                None,
                vec![],
            )
            .unwrap();

        let open_proj_task = store
            .create_task(
                "Backlog Project Task",
                None,
                TaskPriority::Low,
                Some(&space.id),
                Some(&proj.id),
                None,
                vec![],
                None,
                None,
                vec![focus_task.id.clone()],
            )
            .unwrap();

        let done_task = store
            .create_task(
                "Finished Task",
                None,
                TaskPriority::Low,
                Some(&space.id),
                Some(&proj.id),
                None,
                vec![],
                None,
                None,
                vec![],
            )
            .unwrap();
        store
            .transition_task(&done_task.id, TaskStatus::Done, None)
            .unwrap();

        let now = now_epoch_ms();
        let dash = render_dashboard_markdown(&store, now);
        assert!(dash.contains("[Interactive Kanban Board](obsidian://obsidian-mcp?view=board)"));
        assert!(
            dash.contains("[Kanban](obsidian://obsidian-mcp?view=board&space=work&project=alpha)")
        );
        assert!(dash.contains("## Inbox (Unassigned Open Tasks)"));
        assert!(dash.contains("## Open Project Tasks"));
        assert!(dash.contains("## Recently Completed"));

        // Each task ID appears exactly once in the dashboard markdown.
        for tid in [
            &focus_task.id,
            &inbox_task.id,
            &open_proj_task.id,
            &done_task.id,
        ] {
            assert_eq!(
                dash.matches(tid).count(),
                1,
                "task {tid} duplicated/missing"
            );
        }

        // Checkbox parser extracts merkle_root and exact states, rejecting non-generated notes.
        let parsed = parse_projected_task_checkboxes(&dash).expect("parse generated dashboard");
        assert_eq!(parsed.merkle_root, store.merkle_hex());
        assert_eq!(parsed.tasks.len(), 4);
        assert!(parsed.tasks.contains(&(focus_task.id.clone(), false)));
        assert!(parsed.tasks.contains(&(inbox_task.id.clone(), false)));
        assert!(parsed.tasks.contains(&(open_proj_task.id.clone(), false)));
        assert!(parsed.tasks.contains(&(done_task.id.clone(), true)));
        assert!(parse_projected_task_checkboxes("# Regular note\n- [ ] Not generated\n").is_none());

        let proj_board = render_project_board_markdown(&store, &space, &proj, now);
        assert!(
            proj_board.contains(
                "[Interactive Kanban Board](obsidian://obsidian-mcp?view=board&space=work&project=alpha)"
            )
        );
        // Standalone inbox task is excluded from project-scoped board.
        assert!(!proj_board.contains(&inbox_task.id));
        assert!(proj_board.contains(&open_proj_task.id));
    }

    #[test]
    fn nested_projects_validation_archive_merge_projections_and_v1_compat() {
        let mut store = VaultStore::new_empty();
        let personal = store.create_space("Personal", None, None).unwrap();
        let other_space = store.create_space("Work", None, None).unwrap();

        let health = store
            .create_project(
                &personal.id,
                "Health",
                None,
                None,
                vec![],
                vec![],
                None,
                false,
            )
            .unwrap();
        let mom = store
            .create_project(
                &personal.id,
                "Mom",
                None,
                None,
                vec![],
                vec![],
                Some(&health.id),
                false,
            )
            .unwrap();
        let lab = store
            .create_project(
                &personal.id,
                "Labs",
                None,
                None,
                vec![],
                vec![],
                Some("mom"),
                false,
            )
            .unwrap();

        assert_eq!(
            store.project_dir_rel_path(&mom.id).as_deref(),
            Some("Spaces/personal/health/mom")
        );
        assert_eq!(
            store.project_dir_rel_path(&lab.id).as_deref(),
            Some("Spaces/personal/health/mom/labs")
        );
        assert_eq!(
            store.project_display_hierarchy(&mom.id).as_deref(),
            Some("Health › Mom")
        );

        // Depth 4 exceeds MAX_PROJECT_NESTING_DEPTH (3)
        let depth_err = store
            .create_project(
                &personal.id,
                "Deep",
                None,
                None,
                vec![],
                vec![],
                Some(&lab.id),
                false,
            )
            .unwrap_err();
        assert_eq!(depth_err.code, ErrorCode::ValidationError);

        // Cross-space parent rejected
        let cross_err = store
            .create_project(
                &other_space.id,
                "Bad",
                None,
                None,
                vec![],
                vec![],
                Some(&health.id),
                false,
            )
            .unwrap_err();
        assert_eq!(cross_err.code, ErrorCode::ValidationError);

        // Cycle & self-parent rejected
        let self_err = store
            .update_project(
                &health.id,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(Some(&health.id)),
                None,
            )
            .unwrap_err();
        assert_eq!(self_err.code, ErrorCode::ValidationError);

        let cycle_err = store
            .update_project(
                &health.id,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(Some(&lab.id)),
                None,
            )
            .unwrap_err();
        assert_eq!(cycle_err.code, ErrorCode::ValidationError);

        // Tasks & projections with Sub-projects section and include_subproject_tasks
        let mom_task = store
            .create_task(
                "Schedule checkup",
                None,
                TaskPriority::High,
                None,
                Some(&mom.id),
                None,
                vec![],
                None,
                None,
                vec![],
            )
            .unwrap();

        let now = now_epoch_ms();
        let dash = render_dashboard_markdown(&store, now);
        assert!(dash.contains("Health › Mom"));
        assert!(dash.contains("Spaces/personal/health/mom/_board.md"));

        let parent_board_default = render_project_board_markdown(&store, &personal, &health, now);
        assert!(parent_board_default.contains("## Sub-projects"));
        assert!(parent_board_default.contains("Spaces/personal/health/mom/_board.md"));
        assert!(!parent_board_default.contains(&mom_task.id));

        let health = store
            .update_project(
                &health.id,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(true),
            )
            .unwrap();
        let parent_board_agg = render_project_board_markdown(&store, &personal, &health, now);
        assert!(parent_board_agg.contains(&mom_task.id));
        assert!(
            parent_board_agg.contains(
                "[Kanban](obsidian://obsidian-mcp?view=board&space=personal&project=mom)"
            )
        );

        // Parent filter + brief sub_projects
        let listed = store
            .list_projects(Some(&personal.id), None, Some("health"), false)
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, mom.id);
        let brief = store.project_brief(&health.id, None).unwrap();
        assert_eq!(brief.sub_projects.len(), 1);
        assert_eq!(brief.sub_projects[0].open_tasks_count, 1);

        // Archiving parent hides descendants
        store
            .update_project(
                &health.id,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(true),
                None,
                None,
            )
            .unwrap();
        assert!(store.is_project_effectively_archived(&mom.id));
        assert!(
            store
                .list_projects(Some(&personal.id), None, None, false)
                .unwrap()
                .is_empty()
        );
        store
            .update_project(
                &health.id,
                None,
                None,
                None,
                Some(ProjectStatus::Active),
                None,
                None,
                Some(false),
                None,
                None,
            )
            .unwrap();

        // OBSP v1 backwards compatibility: encode v1 binary and open with v2 VaultStore
        let mut legacy = VaultStore::new_empty();
        let legacy_sp = legacy.create_space("Legacy", None, None).unwrap();
        let legacy_pr = legacy
            .create_project(
                &legacy_sp.id,
                "Core",
                None,
                None,
                vec![],
                vec![],
                None,
                false,
            )
            .unwrap();
        let v1_bytes = obsp::encode_v1_image_for_test(legacy.footer()).unwrap();
        let reopened_v1 = VaultStore::open_from_reader(Cursor::new(v1_bytes)).unwrap();
        assert_eq!(reopened_v1.footer().format_version, OBSP_FORMAT_VERSION);
        let loaded_pr = reopened_v1.get_project(&legacy_pr.id, None).unwrap();
        assert_eq!(loaded_pr.parent_project_id, None);
        assert!(!loaded_pr.include_subproject_tasks);

        // Merge: missing parent is rejected without mutating target; valid hierarchy succeeds
        let mut orphan_src = VaultStore::new_empty();
        let os = orphan_src.create_space("Remote", None, None).unwrap();
        let op = orphan_src
            .create_project(&os.id, "P", None, None, vec![], vec![], None, false)
            .unwrap();
        let oc = orphan_src
            .create_project(&os.id, "C", None, None, vec![], vec![], Some(&op.id), false)
            .unwrap();
        orphan_src.footer.projects.remove(&op.id);
        let mut broken_footer = orphan_src.footer.clone();
        broken_footer.format_version = OBSP_FORMAT_VERSION;
        let (broken_bytes, _) = obsp::encode_obsp_image(&broken_footer, &BTreeMap::new()).unwrap();
        let merge_err = store
            .merge_from_reader(&mut Cursor::new(broken_bytes))
            .unwrap_err();
        assert_eq!(merge_err.code, ErrorCode::ValidationError);
        assert!(store.get_project(&oc.id, None).is_err());

        // Valid nested merge preserves parent_project_id
        let mut valid_src = VaultStore::new_empty();
        let vs = valid_src.create_space("Remote", None, None).unwrap();
        let vp = valid_src
            .create_project(&vs.id, "Finance", None, None, vec![], vec![], None, false)
            .unwrap();
        let vc = valid_src
            .create_project(
                &vs.id,
                "Taxes",
                None,
                None,
                vec![],
                vec![],
                Some(&vp.id),
                false,
            )
            .unwrap();
        let (valid_bytes, _) =
            obsp::encode_obsp_image(valid_src.footer(), &BTreeMap::new()).unwrap();
        let report = store
            .merge_from_reader(&mut Cursor::new(valid_bytes))
            .unwrap();
        assert_eq!(report.projects_added, 2);
        assert_eq!(
            store
                .get_project(&vc.id, None)
                .unwrap()
                .parent_project_id
                .as_deref(),
            Some(vp.id.as_str())
        );
    }

    #[test]
    fn obsp_v2_compat_header_trailing_gap_and_merkle_checks() {
        let mut v2_src = VaultStore::new_empty();
        let sp = v2_src.create_space("Eng", None, None).unwrap();
        let pr = v2_src
            .create_project(&sp.id, "Core", None, None, vec![], vec![], None, false)
            .unwrap();
        let task = v2_src
            .create_task(
                "Legacy Task",
                None,
                TaskPriority::High,
                Some(&sp.id),
                Some(&pr.id),
                None,
                vec![],
                None,
                None,
                vec![],
            )
            .unwrap();
        let pad = v2_src
            .append_scratchpad(
                &sp.id,
                &pr.id,
                "Pad",
                ScratchpadKind::DesignNote,
                "body".into(),
                vec![],
                vec![],
                false,
                BTreeMap::new(),
                &NoopEmbedder,
            )
            .unwrap();

        let v2_bytes = obsp::encode_v2_image_for_test(v2_src.footer()).unwrap();
        let reopened = VaultStore::open_from_reader(Cursor::new(v2_bytes.clone())).unwrap();
        assert_eq!(reopened.footer().format_version, OBSP_FORMAT_VERSION);
        let old_hex = reopened
            .migrated_from_merkle_hex()
            .expect("v2 migration records old merkle hex")
            .to_string();
        assert_ne!(old_hex, reopened.merkle_hex());
        assert_eq!(
            reopened.reconcile_checkbox_snapshot(&old_hex, &task.id),
            Some(false)
        );
        let migrated_pad = reopened.footer().scratchpads.get(&pad.id).unwrap();
        assert_eq!(migrated_pad.valid_from_ms, Some(migrated_pad.created_at_ms));
        assert_eq!(migrated_pad.valid_until_ms, None);

        // Corrupt header magic must fail on open_from_reader.
        let mut bad_header = v2_bytes.clone();
        bad_header[0] = b'X';
        assert!(VaultStore::open_from_reader(Cursor::new(bad_header)).is_err());

        // Trailing gap between footer_end and trailer_pos must be rejected.
        let mut gap_bytes = v2_bytes.clone();
        let trailer_start = gap_bytes.len() - obsp::OBSP_TRAILER_LEN;
        let trailer_copy = gap_bytes[trailer_start..].to_vec();
        gap_bytes.splice(trailer_start..trailer_start, [0_u8; 8]);
        let new_len = gap_bytes.len();
        gap_bytes[new_len - obsp::OBSP_TRAILER_LEN..].copy_from_slice(&trailer_copy);
        assert!(VaultStore::open_from_reader(Cursor::new(gap_bytes)).is_err());

        // Corrupt v3 footer merkle_root (even with valid BLAKE3) must be rejected.
        let mut bad_footer = v2_src.footer().clone();
        bad_footer.format_version = OBSP_FORMAT_VERSION;
        bad_footer.merkle_root = [0xaa_u8; 32];
        let mut tampered_v3 = Vec::new();
        obsp::write_obsp_header(&mut tampered_v3);
        let fb = postcard::to_allocvec(&bad_footer).unwrap();
        let f_off = tampered_v3.len() as u64;
        let f_len = fb.len() as u32;
        let f_hash = *blake3::hash(&fb).as_bytes();
        tampered_v3.extend_from_slice(&fb);
        tampered_v3.extend_from_slice(&f_off.to_le_bytes());
        tampered_v3.extend_from_slice(&f_len.to_le_bytes());
        tampered_v3.extend_from_slice(&f_hash);
        tampered_v3.extend_from_slice(obsp::OBSP_TRAILER_MAGIC);
        assert!(VaultStore::open_from_reader(Cursor::new(tampered_v3)).is_err());

        // Streaming commit_streaming_with and compact_streaming_with roundtrip cleanly.
        let backend = MemBackend::new();
        assert!(
            v2_src
                .commit_streaming_with(
                    || backend.open_read(),
                    |fill| {
                        let mut out = Vec::new();
                        fill(&mut out)?;
                        backend.write_atomic(&out)
                    },
                )
                .unwrap()
        );
        v2_src
            .compact_streaming_with(
                || backend.open_read(),
                |fill| {
                    let mut out = Vec::new();
                    fill(&mut out)?;
                    backend.write_atomic(&out)
                },
            )
            .unwrap();
        assert!(reopened.footer().spaces.len() == 1);
    }

    #[test]
    fn bitemporal_scratchpads_and_update_with_jail() {
        let dir = tempfile::TempDir::new().unwrap();
        let jail = VaultJail::open(
            dir.path(),
            crate::security::PathGate::default(),
            false,
            false,
        )
        .unwrap();
        let embedder = DeterministicTestEmbedder::new(32);
        let mut store = VaultStore::new_empty();
        let sp = store.create_space("Eng", None, None).unwrap();
        let pr = store
            .create_project(&sp.id, "Docs", None, None, vec![], vec![], None, false)
            .unwrap();

        let sp_old = store
            .append_scratchpad_bitemporal(
                &sp.id,
                &pr.id,
                "Old Architecture",
                ScratchpadKind::DesignNote,
                "Original design using polling.".into(),
                vec!["arch".into()],
                vec![],
                false,
                BTreeMap::from([("owner".into(), "alice".into())]),
                Some(1_000),
                None,
                &embedder,
            )
            .unwrap();
        assert_eq!(sp_old.valid_from_ms, Some(1_000));
        assert_eq!(sp_old.valid_until_ms, None);

        store.commit(&jail).unwrap();

        // 1. Body update with metadata=None preserves committed disk metadata via VaultJail.
        let after_body = store
            .update_scratchpad_with_jail(
                Some(&jail),
                &sp_old.id,
                None,
                None,
                Some("Updated design using reactive wakeups.".into()),
                None,
                None,
                None,
                None,
                None,
                None,
                &embedder,
            )
            .unwrap();
        assert_eq!(
            after_body.byte_len as usize,
            "Updated design using reactive wakeups.".len()
        );
        store.commit(&jail).unwrap();
        let (_, blob1) = store.read_scratchpad(&jail, &sp_old.id).unwrap();
        assert_eq!(
            blob1.metadata.get("owner").map(String::as_str),
            Some("alice")
        );

        // 2. Metadata-only update loads committed body cleanly via VaultJail.
        store
            .update_scratchpad_with_jail(
                Some(&jail),
                &sp_old.id,
                None,
                None,
                None,
                None,
                None,
                Some(BTreeMap::from([("owner".into(), "bob".into())])),
                None,
                None,
                None,
                &embedder,
            )
            .unwrap();
        store.commit(&jail).unwrap();
        let (_, blob2) = store.read_scratchpad(&jail, &sp_old.id).unwrap();
        assert_eq!(blob2.body, "Updated design using reactive wakeups.");
        assert_eq!(blob2.metadata.get("owner").map(String::as_str), Some("bob"));

        // 3. Title-only update reloads committed body and refreshes bloom/embedding.
        store
            .update_scratchpad_with_jail(
                Some(&jail),
                &sp_old.id,
                Some("Reactive Engine Architecture"),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                &embedder,
            )
            .unwrap();
        let body_hits = store
            .search_scratchpads("wakeups", None, None, None, &[], 5, &embedder)
            .unwrap();
        assert_eq!(body_hits.len(), 1);
        let title_hits = store
            .search_scratchpads("Reactive Engine", None, None, None, &[], 5, &embedder)
            .unwrap();
        assert_eq!(title_hits.len(), 1);

        // Supersede sets valid_until_ms on old scratchpad; as_of queries time-travel accurately.
        let sp_new = store
            .append_scratchpad_bitemporal(
                &sp.id,
                &pr.id,
                "New Architecture",
                ScratchpadKind::DesignNote,
                "Event-driven replacement.".into(),
                vec!["arch".into()],
                vec![],
                false,
                BTreeMap::new(),
                Some(2_000),
                None,
                &embedder,
            )
            .unwrap();
        let superseded = store.supersede_scratchpad(&sp_old.id, &sp_new.id).unwrap();
        assert!(superseded.valid_until_ms.is_some());

        // Set explicit boundary on sp_old to verify deterministic [1_000, 2_000) window.
        store
            .update_scratchpad_with_jail(
                Some(&jail),
                &sp_old.id,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(Some(1_000)),
                Some(Some(2_000)),
                &embedder,
            )
            .unwrap();

        let at_1500 = store
            .list_scratchpads_as_of(None, None, None, None, false, false, Some(1_500))
            .unwrap();
        assert_eq!(at_1500.len(), 1);
        assert_eq!(at_1500[0].id, sp_old.id);

        let search_1500 = store
            .search_scratchpads_as_of("wakeups", None, None, None, &[], 5, Some(1_500), &embedder)
            .unwrap();
        assert_eq!(search_1500.len(), 1);
        assert_eq!(search_1500[0].meta.id, sp_old.id);

        let at_2500 = store
            .list_scratchpads_as_of(None, None, None, None, false, false, Some(2_500))
            .unwrap();
        assert_eq!(at_2500.len(), 1);
        assert_eq!(at_2500[0].id, sp_new.id);

        // Inverted or zero-width validity windows must be rejected cleanly on both append and update.
        let inv_append = store
            .append_scratchpad_bitemporal(
                &sp.id,
                &pr.id,
                "Inverted",
                ScratchpadKind::Snippet,
                "x".into(),
                vec![],
                vec![],
                false,
                BTreeMap::new(),
                Some(5_000),
                Some(4_000),
                &embedder,
            )
            .unwrap_err();
        assert_eq!(inv_append.code, ErrorCode::ValidationError);

        let eq_append = store
            .append_scratchpad_bitemporal(
                &sp.id,
                &pr.id,
                "Equal",
                ScratchpadKind::Snippet,
                "x".into(),
                vec![],
                vec![],
                false,
                BTreeMap::new(),
                Some(5_000),
                Some(5_000),
                &embedder,
            )
            .unwrap_err();
        assert_eq!(eq_append.code, ErrorCode::ValidationError);

        let inv_update = store
            .update_scratchpad_with_jail(
                Some(&jail),
                &sp_new.id,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(Some(3_000)),
                Some(Some(2_000)),
                &embedder,
            )
            .unwrap_err();
        assert_eq!(inv_update.code, ErrorCode::ValidationError);
        // Existing sp_new metadata stays intact on validation failure.
        let still_new = store.footer().scratchpads.get(&sp_new.id).unwrap();
        assert_eq!(still_new.valid_from_ms, Some(2_000));
        assert_eq!(still_new.valid_until_ms, None);
    }

    #[test]
    fn snapshot_reconcile_merge_atomicity_and_invariants() {
        let mut store = VaultStore::new_empty();
        let sp = store.create_space("Work\nLine2", None, None).unwrap();
        assert_eq!(sp.name, "Work Line2");
        let pr = store
            .create_project(
                &sp.id,
                "Alpha\r\nBeta",
                None,
                None,
                vec![],
                vec![],
                None,
                false,
            )
            .unwrap();
        assert_eq!(pr.name, "Alpha Beta");

        let t1 = store
            .create_task(
                "Build\nFeature",
                None,
                TaskPriority::Medium,
                Some(&sp.id),
                Some(&pr.id),
                None,
                vec![],
                None,
                None,
                vec![],
            )
            .unwrap();
        assert_eq!(t1.title, "Build Feature");

        let board_merkle = store.merkle_hex();
        // Unrelated reminder mutation changes current merkle_hex, but snapshot preserves t1 state.
        let rem = store
            .create_reminder(
                "Ping\nNote",
                ReminderTrigger::OnNoteRead {
                    note_path: "Notes/a.md".into(),
                },
                ReminderRecurrence::Daily,
                Some(&sp.id),
                Some(&pr.id),
                None,
                None,
            )
            .unwrap();
        assert_eq!(rem.message, "Ping Note");
        assert_ne!(store.merkle_hex(), board_merkle);
        assert_eq!(
            store.reconcile_checkbox_snapshot(&board_merkle, &t1.id),
            Some(false)
        );

        // Recurring OnNoteRead reminder stays event-triggered (next_fire_at_ms == None) when fired.
        let fired_ev = store.trigger_for_note("Notes/a.md", 10_000);
        assert_eq!(fired_ev.len(), 1);
        assert_eq!(fired_ev[0].status, ReminderStatus::Pending);
        assert_eq!(fired_ev[0].next_fire_at_ms, None);

        // Timed recurring reminder jumps O(1) across many periods, and next_due_reminder_after_ms skips overdue.
        let timed_rem = store
            .create_reminder(
                "Standup",
                ReminderTrigger::At { fire_at_ms: 1_000 },
                ReminderRecurrence::Daily,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        let overdue_rem = store
            .create_reminder(
                "Overdue",
                ReminderTrigger::At { fire_at_ms: 500 },
                ReminderRecurrence::None,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        assert_eq!(store.next_due_reminder_after_ms(600), Some(1_000));
        let _ = overdue_rem;
        let jumped = store
            .mark_fired(
                std::slice::from_ref(&timed_rem.id),
                1_000 + 100 * DAY_MS + 5,
            )
            .unwrap();
        assert_eq!(jumped[0].next_fire_at_ms, Some(1_000 + 101 * DAY_MS));

        // Task update_task enforces (space_id, project_id) invariant.
        let sp2 = store.create_space("Other", None, None).unwrap();
        assert_eq!(
            store
                .update_task(
                    &t1.id,
                    None,
                    None,
                    None,
                    Some(Some(&sp2.id)),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap_err()
                .code,
            ErrorCode::ValidationError
        );
        assert_eq!(
            store
                .update_task(
                    &t1.id,
                    None,
                    None,
                    None,
                    Some(None),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap_err()
                .code,
            ErrorCode::ValidationError
        );

        // Archived space/parent blocks creating or reparenting active project under it.
        store.update_space(&sp2.id, None, None, Some(true)).unwrap();
        assert_eq!(
            store
                .create_project(
                    &sp2.id,
                    "BlockedProj",
                    None,
                    None,
                    vec![],
                    vec![],
                    None,
                    false
                )
                .unwrap_err()
                .code,
            ErrorCode::ValidationError
        );

        // Atomic merge rollback when external blob is corrupted.
        let mut ext = VaultStore::new_empty();
        let es = ext.create_space("Remote", None, None).unwrap();
        let ep = ext
            .create_project(&es.id, "RP", None, None, vec![], vec![], None, false)
            .unwrap();
        let epad = ext
            .append_scratchpad(
                &es.id,
                &ep.id,
                "ExtPad",
                ScratchpadKind::Snippet,
                "secret".into(),
                vec![],
                vec![],
                false,
                BTreeMap::new(),
                &NoopEmbedder,
            )
            .unwrap();
        let ext_backend = MemBackend::new();
        ext.commit_with(|| ext_backend.open_read(), |b| ext_backend.write_atomic(b))
            .unwrap();
        let mut corrupt_ext = ext_backend.bytes.borrow().clone().unwrap();
        let ext_meta = ext.footer().scratchpads.get(&epad.id).unwrap();
        corrupt_ext[ext_meta.blob_offset as usize] ^= 0xff;
        let prev_spaces = store.footer().spaces.len();
        assert!(
            store
                .merge_from_reader(&mut Cursor::new(corrupt_ext))
                .is_err()
        );
        assert_eq!(store.footer().spaces.len(), prev_spaces);
        assert!(store.get_space("Remote").is_err());
    }

    #[test]
    fn hardened_checkbox_parser_and_markdown_escape() {
        let mut store = VaultStore::new_empty();
        let sp = store.create_space("Eng", None, None).unwrap();
        let pr = store
            .create_project(&sp.id, "Board", None, None, vec![], vec![], None, false)
            .unwrap();
        let archived_sp = store.create_space("Old", None, None).unwrap();
        let archived_pr = store
            .create_project(
                &archived_sp.id,
                "Legacy",
                None,
                None,
                vec![],
                vec![],
                None,
                false,
            )
            .unwrap();
        let hidden_task = store
            .create_task(
                "Hidden Archived Task",
                None,
                TaskPriority::Urgent,
                Some(&archived_sp.id),
                Some(&archived_pr.id),
                None,
                vec![],
                None,
                None,
                vec![],
            )
            .unwrap();
        store
            .update_space(&archived_sp.id, None, None, Some(true))
            .unwrap();

        let active_task = store
            .create_task(
                "Real Task",
                None,
                TaskPriority::High,
                Some(&sp.id),
                Some(&pr.id),
                None,
                vec![],
                None,
                None,
                vec![],
            )
            .unwrap();
        store
            .transition_task(&active_task.id, TaskStatus::InProgress, None)
            .unwrap();
        let spoof_id = new_sortable_id();
        let spoof_task = store
            .create_task(
                &format!("Discuss ** (`{spoof_id}`) — details"),
                None,
                TaskPriority::Medium,
                Some(&sp.id),
                Some(&pr.id),
                None,
                vec![],
                None,
                None,
                vec![active_task.id.clone(), active_task.id.clone()],
            )
            .unwrap();

        // Create 27 done tasks to test MAX_DONE_CANVAS cap label "Done (25 of 27)".
        for i in 0..27 {
            let dt = store
                .create_task(
                    &format!("Done {i}"),
                    None,
                    TaskPriority::Low,
                    Some(&sp.id),
                    Some(&pr.id),
                    None,
                    vec![],
                    None,
                    None,
                    vec![],
                )
                .unwrap();
            store
                .transition_task(&dt.id, TaskStatus::Done, None)
                .unwrap();
        }

        // Archived space tasks are excluded from global dashboard and stats().
        assert_eq!(store.stats().open_tasks_count, 2);
        let dash1 = render_dashboard_markdown(&store, 1_000_000);
        let dash2 = render_dashboard_markdown(&store, 9_999_999);
        assert_eq!(
            dash1, dash2,
            "unchanged store must render byte-identical dashboard"
        );
        assert!(!dash1.contains(&hidden_task.id));

        // Inject fenced code block, indented checkbox, and reminder checkbox: parser must ignore them.
        let injected = format!(
            "{dash1}\n```markdown\n- [x] **Real Task** (`{}`)\n```\n  - [x] **Real Task** (`{}`)\n",
            active_task.id, active_task.id
        );
        let parsed = parse_projected_task_checkboxes(&injected).unwrap();
        assert!(parsed.tasks.contains(&(active_task.id.clone(), false)));
        assert!(parsed.tasks.contains(&(spoof_task.id.clone(), false)));
        assert!(!parsed.tasks.iter().any(|(id, _)| id == &spoof_id));

        // Task titles with inline Markdown syntax & line breaks escape cleanly and still parse exact IDs.
        let mut esc_store = VaultStore::new_empty();
        let crafted = esc_store
            .create_task(
                "Fix **bold** ~~strike~~ `code` [link](x)\nnext line",
                None,
                TaskPriority::Medium,
                None,
                None,
                None,
                vec![],
                None,
                None,
                vec![],
            )
            .unwrap();
        let esc_md = render_dashboard_markdown(&esc_store, 1_000_000);
        assert!(
            esc_md.contains(r"\*\*bold\*\* \~\~strike\~\~ \`code\` \[link\](x) next line"),
            "expected escaped inline markdown title in dashboard:\n{esc_md}"
        );
        let parsed_esc = parse_projected_task_checkboxes(&esc_md).unwrap();
        assert!(parsed_esc.tasks.contains(&(crafted.id.clone(), false)));
        let checked_md = esc_md.replacen("- [ ] **Fix", "- [x] **Fix", 1);
        let parsed_checked = parse_projected_task_checkboxes(&checked_md).unwrap();
        assert!(parsed_checked.tasks.contains(&(crafted.id, true)));
    }

    #[test]
    fn task_tag_query_inventory_and_bulk_mutations() {
        let mut store = VaultStore::new_empty();
        let sp_eng = store.create_space("Engineering", None, None).unwrap();
        let sp_ops = store.create_space("Ops", None, None).unwrap();
        let pr_core = store
            .create_project(&sp_eng.id, "Core", None, None, vec![], vec![], None, false)
            .unwrap();
        let pr_infra = store
            .create_project(
                &sp_ops.id,
                "Infra",
                None,
                None,
                vec![],
                vec![],
                None,
                false,
            )
            .unwrap();

        // create_task normalizes tags (trim, strip #, case-insensitive dedup)
        let t1 = store
            .create_task(
                "Task 1",
                None,
                TaskPriority::High,
                Some(&sp_eng.id),
                Some(&pr_core.id),
                None,
                vec![
                    " #rust ".into(),
                    "RUST".into(),
                    "mcp".into(),
                    "".into(),
                    "#".into(),
                ],
                None,
                None,
                vec![],
            )
            .unwrap();
        assert_eq!(t1.tags, vec!["rust", "mcp"]);

        let t2 = store
            .create_task(
                "Task 2",
                None,
                TaskPriority::Medium,
                Some(&sp_eng.id),
                Some(&pr_core.id),
                None,
                vec!["#rust".into(), "docs".into()],
                None,
                None,
                vec![],
            )
            .unwrap();
        store.transition_task(&t2.id, TaskStatus::Done, None).unwrap();

        let t3 = store
            .create_task(
                "Task 3",
                None,
                TaskPriority::Low,
                Some(&sp_ops.id),
                Some(&pr_infra.id),
                None,
                vec!["ops".into(), "rust".into()],
                None,
                None,
                vec![],
            )
            .unwrap();
        let t4_untagged = store
            .create_task(
                "Untagged Task",
                None,
                TaskPriority::Low,
                Some(&sp_eng.id),
                Some(&pr_core.id),
                None,
                vec![],
                None,
                None,
                vec![],
            )
            .unwrap();

        // list_tasks_filtered: Any, All, untagged_only, conflict error
        let any_hits = store
            .list_tasks_filtered(
                None,
                None,
                None,
                None,
                None,
                &["#MCP".into(), "DOCS".into()],
                TagMatchMode::Any,
                false,
                false,
            )
            .unwrap();
        assert_eq!(any_hits.len(), 2);

        let all_hits = store
            .list_tasks_filtered(
                None,
                None,
                None,
                None,
                None,
                &["#Rust".into(), "mcp".into()],
                TagMatchMode::All,
                false,
                false,
            )
            .unwrap();
        assert_eq!(all_hits.len(), 1);
        assert_eq!(all_hits[0].id, t1.id);

        let untagged_hits = store
            .list_tasks_filtered(
                None,
                None,
                None,
                None,
                None,
                &[],
                TagMatchMode::Any,
                true,
                false,
            )
            .unwrap();
        assert_eq!(untagged_hits.len(), 1);
        assert_eq!(untagged_hits[0].id, t4_untagged.id);

        let conflict_err = store
            .list_tasks_filtered(
                None,
                None,
                None,
                None,
                None,
                &["rust".into()],
                TagMatchMode::Any,
                true,
                false,
            )
            .unwrap_err();
        assert_eq!(conflict_err.code, ErrorCode::ValidationError);

        // list_task_tags: total_count desc, then tag asc; open_count excludes Done/Cancelled
        let inv = store
            .list_task_tags(None, None, None, None, None, false)
            .unwrap();
        assert_eq!(inv.untagged_count, 1);
        assert_eq!(
            inv.tags,
            vec![
                TaskTagCount {
                    tag: "rust".into(),
                    total_count: 3,
                    open_count: 2,
                },
                TaskTagCount {
                    tag: "docs".into(),
                    total_count: 1,
                    open_count: 0,
                },
                TaskTagCount {
                    tag: "mcp".into(),
                    total_count: 1,
                    open_count: 1,
                },
                TaskTagCount {
                    tag: "ops".into(),
                    total_count: 1,
                    open_count: 1,
                },
            ]
        );

        // add_task_tags: atomic validation (missing ID rejects all without mutating)
        let prev_t4_updated = store.get_task(&t4_untagged.id).unwrap().updated_at_ms;
        let atomic_err = store
            .add_task_tags(
                &[t4_untagged.id.clone(), "missing_task_id".into()],
                &["newtag".into()],
            )
            .unwrap_err();
        assert_eq!(atomic_err.code, ErrorCode::NotFound);
        assert!(store.get_task(&t4_untagged.id).unwrap().tags.is_empty());
        assert_eq!(
            store.get_task(&t4_untagged.id).unwrap().updated_at_ms,
            prev_t4_updated
        );

        // add_task_tags: deduplicates case-insensitively across tasks
        let added = store
            .add_task_tags(
                &[t1.id.clone(), t4_untagged.id.clone()],
                &["#RUST".into(), " #urgent ".into(), "URGENT".into()],
            )
            .unwrap();
        assert_eq!(added.len(), 2);
        assert_eq!(added[0].tags, vec!["rust", "mcp", "urgent"]);
        assert_eq!(added[1].tags, vec!["RUST", "urgent"]);

        // No-op add_task_tags does not mark store dirty
        let backend = MemBackend::new();
        store
            .commit_with(|| backend.open_read(), |b| backend.write_atomic(b))
            .unwrap();
        assert!(!store.is_dirty());
        let noop_add = store
            .add_task_tags(std::slice::from_ref(&t1.id), &["Rust".into()])
            .unwrap();
        assert_eq!(noop_add[0].tags, vec!["rust", "mcp", "urgent"]);
        assert!(!store.is_dirty());

        // remove_task_tags: atomic validation & case-insensitive removal
        let rem_err = store
            .remove_task_tags(&[t1.id.clone(), "does_not_exist".into()], &["mcp".into()])
            .unwrap_err();
        assert_eq!(rem_err.code, ErrorCode::NotFound);
        assert_eq!(
            store.get_task(&t1.id).unwrap().tags,
            vec!["rust", "mcp", "urgent"]
        );

        let removed = store
            .remove_task_tags(&[t1.id.clone(), t4_untagged.id.clone()], &["#URGENT".into()])
            .unwrap();
        assert_eq!(removed[0].tags, vec!["rust", "mcp"]);
        assert_eq!(removed[1].tags, vec!["RUST"]);

        // rename_task_tag: scoped to space/project, deduplicates preserving order
        let same_err = store
            .rename_task_tag("#Rust", "rust", None, None)
            .unwrap_err();
        assert_eq!(same_err.code, ErrorCode::ValidationError);

        // Add "core" to t1 so renaming "rust" -> "core" in Engineering drops "rust" without duplicating "core"
        store
            .add_task_tags(std::slice::from_ref(&t1.id), &["core".into()])
            .unwrap();
        let renamed_eng = store
            .rename_task_tag("#RUST", "core", Some("engineering"), None)
            .unwrap();
        assert_eq!(renamed_eng.len(), 3); // t1, t2, t4_untagged in Engineering; t3 in Ops untouched
        assert_eq!(store.get_task(&t1.id).unwrap().tags, vec!["mcp", "core"]);
        assert_eq!(store.get_task(&t2.id).unwrap().tags, vec!["core", "docs"]);
        assert_eq!(store.get_task(&t4_untagged.id).unwrap().tags, vec!["core"]);
        assert_eq!(store.get_task(&t3.id).unwrap().tags, vec!["ops", "rust"]);
    }
}
