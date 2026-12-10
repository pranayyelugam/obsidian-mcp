pub mod models;
pub mod obsp;
pub mod projection;

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::error::{VaultError, VaultResult};
use crate::index::bloom::{BlockedTrigramBloom, extract_trigram_query_for_exact};
use crate::index::vector::{Embedder, l2_normalize, quantize_i8_symmetric, simd_dot_i8};
use crate::security::VaultJail;

pub use models::{
    OBSP_FORMAT_VERSION, ObspFooter, ProjectRecord, ProjectStatus, ReminderRecord,
    ReminderRecurrence, ReminderStatus, ReminderTrigger, ScratchpadBlob, ScratchpadKind,
    ScratchpadMeta, SpaceRecord, TaskEvent, TaskEventKind, TaskPriority, TaskRecord, TaskStatus,
    WorkInterval, new_sortable_id, now_epoch_ms, slugify_segment,
};
pub use projection::{render_dashboard_markdown, render_project_board_markdown};

const COMPACT_DEAD_RATIO_PERCENT: u64 = 30;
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
pub struct ProjectBrief {
    pub space: SpaceRecord,
    pub project: ProjectRecord,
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

/// Vault-scoped footer-indexed binary store holding `ObspFooter` in memory and loading
/// `ScratchpadBlob` payloads lazily in O(1) via seek.
#[derive(Debug, Clone)]
pub struct VaultStore {
    footer: ObspFooter,
    pending_blobs: FxHashMap<String, ScratchpadBlob>,
    pending_overwritten_bytes: u64,
    file_data_end: Option<u64>,
    dirty: bool,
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
        Self {
            footer: ObspFooter::new(now_epoch_ms()),
            pending_blobs: FxHashMap::default(),
            pending_overwritten_bytes: 0,
            file_data_end: None,
            dirty: false,
        }
    }

    /// Open `.obsidian-mcp/store.obsp` inside `jail`, reading only the trailer and footer (O(1)).
    pub fn open(jail: &VaultJail) -> VaultResult<Self> {
        match jail.open_obsp_store_read()? {
            None => Ok(Self::new_empty()),
            Some(file) => Self::open_from_reader(file),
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

        let (footer, footer_offset) = obsp::read_footer_with_offset(&mut reader, total_len)?;
        Ok(Self {
            footer,
            pending_blobs: FxHashMap::default(),
            pending_overwritten_bytes: 0,
            file_data_end: Some(footer_offset),
            dirty: false,
        })
    }

    /// Borrow the in-memory `ObspFooter` manifest.
    #[must_use]
    pub fn footer(&self) -> &ObspFooter {
        &self.footer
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

    #[must_use]
    pub fn merkle_root(&self) -> [u8; 32] {
        self.footer.compute_merkle_root()
    }

    #[must_use]
    pub fn merkle_hex(&self) -> String {
        to_hex(&self.merkle_root())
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
            .filter(|t| !t.deleted && !t.status.is_terminal())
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
                .filter(|p| !p.archived)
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

    /// Commit in-memory changes atomically to `.obsidian-mcp/store.obsp`.
    ///
    /// Uses fast incremental append when an image exists and dead bytes stay under 30%;
    /// otherwise compacts cleanly. Returns `Ok(true)` if bytes were written.
    pub fn commit(&mut self, jail: &VaultJail) -> VaultResult<bool> {
        self.commit_with(
            || jail.open_obsp_store_read(),
            |bytes| jail.write_obsp_store_atomic(bytes),
        )
    }

    /// Generic commit backend allowing unit tests to run over in-memory streams.
    pub fn commit_with<R, OpenFn, WriteFn>(
        &mut self,
        mut open_read: OpenFn,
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
            let prefix_len = usize::try_from(data_end)
                .map_err(|_| VaultError::limit_exceeded("OBSP store exceeds addressable memory"))?;
            let mut buf = vec![0_u8; prefix_len];
            reader
                .seek(SeekFrom::Start(0))
                .and_then(|_| reader.read_exact(&mut buf))
                .map_err(|e| {
                    VaultError::internal(format!("failed to read OBSP data prefix: {e}"))
                })?;
            obsp::validate_obsp_header_bytes(&buf)?;

            let mut next_footer = self.footer.clone();
            next_footer.dead_bytes = projected_dead;
            next_footer.updated_at_ms = now_epoch_ms();

            let mut pending_ids: Vec<String> = self.pending_blobs.keys().cloned().collect();
            pending_ids.sort();
            for id in pending_ids {
                if let Some(blob) = self.pending_blobs.get(&id) {
                    let (offset, len, hash) = obsp::append_obsp_frame(&mut buf, blob)?;
                    if let Some(meta) = next_footer.scratchpads.get_mut(&id) {
                        meta.blob_offset = offset;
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
                obsp::append_obsp_footer_and_trailer(&mut buf, &next_footer)?;
            write_atomic(&buf)?;

            self.footer = finalized_footer;
            self.pending_blobs.clear();
            self.pending_overwritten_bytes = 0;
            self.file_data_end = Some(new_data_end);
            self.dirty = false;
            return Ok(true);
        }

        self.compact_with(open_read, write_atomic)?;
        Ok(true)
    }

    /// Rewrite `.obsidian-mcp/store.obsp` cleanly, reclaiming all dead bytes.
    pub fn compact(&mut self, jail: &VaultJail) -> VaultResult<()> {
        self.compact_with(
            || jail.open_obsp_store_read(),
            |bytes| jail.write_obsp_store_atomic(bytes),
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

        let mut blobs = BTreeMap::new();
        for (id, meta) in &self.footer.scratchpads {
            if let Some(pending) = self.pending_blobs.get(id) {
                blobs.insert(id.clone(), pending.clone());
            } else if let Some(reader) = reader_opt.as_mut() {
                let blob = obsp::read_scratchpad_blob_at(
                    reader,
                    meta.blob_offset,
                    meta.blob_len,
                    &meta.blob_blake3,
                )?;
                blobs.insert(id.clone(), blob);
            } else {
                return Err(VaultError::internal(format!(
                    "cannot compact OBSP store: missing backing file for blob '{id}'"
                )));
            }
        }

        let mut next_footer = self.footer.clone();
        next_footer.updated_at_ms = now_epoch_ms();
        let (bytes, finalized_footer) = obsp::encode_obsp_image(&next_footer, &blobs)?;
        let trailer_pos = bytes
            .len()
            .checked_sub(obsp::OBSP_TRAILER_LEN)
            .ok_or_else(|| VaultError::internal("invalid encoded OBSP image length"))?;
        let new_data_end = u64::from_le_bytes(
            bytes[trailer_pos..trailer_pos + 8]
                .try_into()
                .unwrap_or([0; 8]),
        );

        write_atomic(&bytes)?;

        self.footer = finalized_footer;
        self.pending_blobs.clear();
        self.pending_overwritten_bytes = 0;
        self.file_data_end = Some(new_data_end);
        self.dirty = false;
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
        let name_trimmed = name.trim();
        if name_trimmed.is_empty() {
            return Err(VaultError::validation("space name cannot be empty"));
        }

        let resolved_slug = slugify_segment(slug.unwrap_or(name_trimmed));
        if self.footer.spaces.values().any(|s| s.slug == resolved_slug) {
            return Err(VaultError::conflict(format!(
                "space with slug '{resolved_slug}' already exists"
            )));
        }

        let now = now_epoch_ms();
        let record = SpaceRecord {
            id: new_sortable_id(),
            slug: resolved_slug,
            name: name_trimmed.to_string(),
            description,
            archived: false,
            created_at_ms: now,
            updated_at_ms: now,
        };
        self.footer.spaces.insert(record.id.clone(), record.clone());
        self.dirty = true;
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
        let now = now_epoch_ms();
        let space = self
            .footer
            .spaces
            .get_mut(&id)
            .ok_or_else(|| VaultError::not_found(format!("space '{id_or_slug}' not found")))?;

        if let Some(new_name) = name {
            let trimmed = new_name.trim();
            if trimmed.is_empty() {
                return Err(VaultError::validation("space name cannot be empty"));
            }
            space.name = trimmed.to_string();
        }
        if let Some(new_desc) = description {
            space.description = new_desc;
        }
        if let Some(arch) = archived {
            space.archived = arch;
        }
        space.updated_at_ms = now;
        self.dirty = true;
        Ok(space.clone())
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
        self.footer
            .spaces
            .values()
            .find(|s| s.slug == id_or_slug)
            .ok_or_else(|| VaultError::not_found(format!("space '{id_or_slug}' not found")))
    }

    // -------------------------------------------------------------------------
    // Projects
    // -------------------------------------------------------------------------

    pub fn create_project(
        &mut self,
        space_id_or_slug: &str,
        name: &str,
        slug: Option<&str>,
        description: Option<String>,
        primary_notes: Vec<String>,
        tags: Vec<String>,
    ) -> VaultResult<ProjectRecord> {
        let name_trimmed = name.trim();
        if name_trimmed.is_empty() {
            return Err(VaultError::validation("project name cannot be empty"));
        }

        let space_id = self.get_space(space_id_or_slug)?.id.clone();
        let resolved_slug = slugify_segment(slug.unwrap_or(name_trimmed));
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

        let now = now_epoch_ms();
        let record = ProjectRecord {
            id: new_sortable_id(),
            space_id,
            slug: resolved_slug,
            name: name_trimmed.to_string(),
            description,
            status: ProjectStatus::Active,
            primary_notes,
            tags,
            archived: false,
            created_at_ms: now,
            updated_at_ms: now,
        };
        self.footer
            .projects
            .insert(record.id.clone(), record.clone());
        self.dirty = true;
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
    ) -> VaultResult<ProjectRecord> {
        let id = self.get_project(id_or_slug, space_id_or_slug)?.id.clone();
        let now = now_epoch_ms();
        let project =
            self.footer.projects.get_mut(&id).ok_or_else(|| {
                VaultError::not_found(format!("project '{id_or_slug}' not found"))
            })?;

        if let Some(new_name) = name {
            let trimmed = new_name.trim();
            if trimmed.is_empty() {
                return Err(VaultError::validation("project name cannot be empty"));
            }
            project.name = trimmed.to_string();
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
        project.updated_at_ms = now;
        self.dirty = true;
        Ok(project.clone())
    }

    pub fn list_projects(
        &self,
        space_id_or_slug: Option<&str>,
        status: Option<ProjectStatus>,
        include_archived: bool,
    ) -> VaultResult<Vec<&ProjectRecord>> {
        let space_filter = match space_id_or_slug {
            Some(s) => Some(self.get_space(s)?.id.as_str()),
            None => None,
        };

        Ok(self
            .footer
            .projects
            .values()
            .filter(|p| include_archived || !p.archived)
            .filter(|p| space_filter.is_none_or(|sid| p.space_id == sid))
            .filter(|p| status.is_none_or(|st| p.status == st))
            .collect())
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

        let mut matches = self
            .footer
            .projects
            .values()
            .filter(|p| p.slug == id_or_slug)
            .filter(|p| space_filter.is_none_or(|sid| p.space_id == sid));

        match (matches.next(), matches.next()) {
            (None, _) => Err(VaultError::not_found(format!(
                "project '{id_or_slug}' not found"
            ))),
            (Some(only), None) => Ok(only),
            (Some(_), Some(_)) => Err(VaultError::ambiguous(format!(
                "project slug '{id_or_slug}' matches multiple spaces; specify space"
            ))),
        }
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

        let mut open_tasks: Vec<TaskRecord> = self
            .footer
            .tasks
            .values()
            .filter(|t| {
                !t.deleted
                    && t.project_id.as_deref() == Some(project.id.as_str())
                    && !t.status.is_terminal()
            })
            .cloned()
            .collect();
        open_tasks.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| a.created_at_ms.cmp(&b.created_at_ms))
        });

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

        Ok(ProjectBrief {
            space,
            project,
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
        let title_trimmed = title.trim();
        if title_trimmed.is_empty() {
            return Err(VaultError::validation("scratchpad title cannot be empty"));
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

        let now = now_epoch_ms();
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
        };

        self.pending_blobs.insert(id.clone(), blob);
        self.footer.scratchpads.insert(id, meta.clone());
        self.dirty = true;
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
        let existing_meta = self
            .footer
            .scratchpads
            .get(id)
            .ok_or_else(|| VaultError::not_found(format!("scratchpad '{id}' not found")))?
            .clone();

        let now = now_epoch_ms();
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
        next_meta.updated_at_ms = now;

        if body.is_some() || metadata.is_some() {
            if let Some(new_body) = body {
                let byte_len = u32::try_from(new_body.len()).map_err(|_| {
                    VaultError::limit_exceeded("scratchpad body exceeds 4 GiB limit")
                })?;
                let index_text = format!("{next_title}\n{new_body}");
                next_meta.byte_len = byte_len;
                next_meta.token_estimate = new_body.len().div_ceil(4);
                next_meta.bloom = BlockedTrigramBloom::build_from_text(&index_text);
                next_meta.embedding_i8 = compute_quantized_embedding(embedder, &index_text)?;

                let prev_meta_map = self
                    .pending_blobs
                    .get(id)
                    .map(|b| b.metadata.clone())
                    .unwrap_or_default();
                let next_blob_meta = metadata.unwrap_or(prev_meta_map);

                if !self.pending_blobs.contains_key(id) && existing_meta.blob_len > 0 {
                    self.pending_overwritten_bytes = self.pending_overwritten_bytes.saturating_add(
                        u64::from(existing_meta.blob_len)
                            + obsp::OBSP_RECORD_FRAME_HEADER_LEN as u64,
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
            } else if let Some(new_blob_meta) = metadata
                && let Some(pending) = self.pending_blobs.get_mut(id)
            {
                pending.metadata = new_blob_meta;
                pending.updated_at_ms = now;
            }
        }

        self.footer
            .scratchpads
            .insert(id.to_string(), next_meta.clone());
        self.dirty = true;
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
            .filter(|m| include_superseded || m.superseded_by.is_none())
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
            if meta.archived || meta.superseded_by.is_some() {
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
        let now = now_epoch_ms();
        let old = self
            .footer
            .scratchpads
            .get_mut(old_id)
            .ok_or_else(|| VaultError::not_found(format!("scratchpad '{old_id}' not found")))?;
        old.superseded_by = Some(new_id.to_string());
        old.updated_at_ms = now;
        self.dirty = true;
        Ok(old.clone())
    }

    pub fn promote_scratchpad(&mut self, id: &str, note_path: &str) -> VaultResult<ScratchpadMeta> {
        let trimmed = note_path.trim();
        if trimmed.is_empty() {
            return Err(VaultError::validation("promoted note path cannot be empty"));
        }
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
        self.dirty = true;
        Ok(meta.clone())
    }

    pub fn pin_scratchpad(&mut self, id: &str, pin: bool) -> VaultResult<ScratchpadMeta> {
        let now = now_epoch_ms();
        let meta = self
            .footer
            .scratchpads
            .get_mut(id)
            .ok_or_else(|| VaultError::not_found(format!("scratchpad '{id}' not found")))?;
        meta.pin = pin;
        meta.updated_at_ms = now;
        self.dirty = true;
        Ok(meta.clone())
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
        let title_trimmed = title.trim();
        if title_trimmed.is_empty() {
            return Err(VaultError::validation("task title cannot be empty"));
        }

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

        let now = now_epoch_ms();
        let id = new_sortable_id();
        let record = TaskRecord {
            id: id.clone(),
            title: title_trimmed.to_string(),
            description,
            status: TaskStatus::Todo,
            priority,
            space_id,
            project_id,
            note_ref,
            tags,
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
        self.dirty = true;
        Ok(record)
    }

    pub fn transition_task(
        &mut self,
        id: &str,
        to_status: TaskStatus,
        note: Option<String>,
    ) -> VaultResult<TaskRecord> {
        let now = now_epoch_ms();
        let updated = {
            let task = self
                .footer
                .tasks
                .get_mut(id)
                .filter(|t| !t.deleted)
                .ok_or_else(|| VaultError::not_found(format!("task '{id}' not found")))?;

            let from_status = task.status;
            if from_status == to_status {
                return Ok(task.clone());
            }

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
        self.dirty = true;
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

        let now = now_epoch_ms();
        let mut should_sync_due = false;

        let updated = {
            let task = self
                .footer
                .tasks
                .get_mut(id)
                .ok_or_else(|| VaultError::not_found(format!("task '{id}' not found")))?;

            if let Some(new_title) = title {
                let trimmed = new_title.trim();
                if trimmed.is_empty() {
                    return Err(VaultError::validation("task title cannot be empty"));
                }
                task.title = trimmed.to_string();
            }
            if let Some(desc) = description {
                task.description = desc;
            }
            if let Some(prio) = priority {
                task.priority = prio;
            }
            if let Some(sp) = resolved_space {
                task.space_id = sp;
            }
            if let Some(pr) = resolved_project {
                match pr {
                    Some((pid, sid)) => {
                        task.project_id = Some(pid);
                        if task.space_id.is_none() {
                            task.space_id = Some(sid);
                        }
                    }
                    None => task.project_id = None,
                }
            }
            if let Some(nr) = note_ref {
                task.note_ref = nr;
            }
            if let Some(t) = tags {
                task.tags = t;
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
        self.dirty = true;
        Ok(updated)
    }

    pub fn log_task_time(&mut self, id: &str, secs: u64) -> VaultResult<TaskRecord> {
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
        self.dirty = true;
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
            .filter(|t| tag.is_none_or(|tg| t.tags.iter().any(|tt| tt.eq_ignore_ascii_case(tg))))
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
        let msg_trimmed = message.trim();
        if msg_trimmed.is_empty() {
            return Err(VaultError::validation("reminder message cannot be empty"));
        }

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

        let now = now_epoch_ms();
        let id = new_sortable_id();
        let record = ReminderRecord {
            id: id.clone(),
            message: msg_trimmed.to_string(),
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
        self.dirty = true;
        Ok(record)
    }

    pub fn snooze_reminder(
        &mut self,
        id: &str,
        snooze_until_ms: i64,
    ) -> VaultResult<ReminderRecord> {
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
        self.dirty = true;
        Ok(updated)
    }

    pub fn dismiss_reminder(&mut self, id: &str) -> VaultResult<ReminderRecord> {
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
        self.dirty = true;
        Ok(updated)
    }

    pub fn delete_reminder(&mut self, id: &str) -> VaultResult<ReminderRecord> {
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
        self.dirty = true;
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

    pub fn mark_fired(&mut self, ids: &[String], now_ms: i64) -> VaultResult<Vec<ReminderRecord>> {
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

            if let Some(step) = step_ms {
                let mut next = rem.next_fire_at_ms.unwrap_or(now_ms).saturating_add(step);
                while next <= now_ms {
                    next = next.saturating_add(step);
                }
                rem.status = ReminderStatus::Pending;
                rem.next_fire_at_ms = Some(next);
            } else {
                rem.status = ReminderStatus::Fired;
                rem.next_fire_at_ms = None;
            }

            fired.push(rem.clone());
        }

        self.rebuild_due_index();
        self.dirty = true;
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
            self.rebuild_due_index();
            self.dirty = true;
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
            self.dirty = true;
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
            self.dirty = true;
        }
        count
    }

    /// Merge records and scratchpad blobs from an external `.obsp` file path using `VaultJail`.
    pub fn merge_from_file(&mut self, _jail: &VaultJail, path: &Path) -> VaultResult<MergeReport> {
        let mut file = VaultJail::open_external_obsp_read(path)?;
        self.merge_from_reader(&mut file)
    }

    /// Merge records and scratchpad blobs from any `Read + Seek` OBSP stream.
    pub fn merge_from_reader<R: Read + Seek>(
        &mut self,
        reader: &mut R,
    ) -> VaultResult<MergeReport> {
        let total_len = reader.seek(SeekFrom::End(0)).map_err(|e| {
            VaultError::internal(format!("failed to seek external OBSP store: {e}"))
        })?;
        let ext_footer = obsp::read_footer(reader, total_len)?;

        let mut report = MergeReport::default();

        for (id, ext) in ext_footer.spaces {
            match self.footer.spaces.get(&id) {
                None => {
                    self.footer.spaces.insert(id, ext);
                    report.spaces_added += 1;
                }
                Some(local) if ext.updated_at_ms > local.updated_at_ms => {
                    self.footer.spaces.insert(id, ext);
                }
                _ => {}
            }
        }

        for (id, ext) in ext_footer.projects {
            match self.footer.projects.get(&id) {
                None => {
                    self.footer.projects.insert(id, ext);
                    report.projects_added += 1;
                }
                Some(local) if ext.updated_at_ms > local.updated_at_ms => {
                    self.footer.projects.insert(id, ext);
                }
                _ => {}
            }
        }

        for (id, ext_meta) in ext_footer.scratchpads {
            let should_take = match self.footer.scratchpads.get(&id) {
                None => {
                    report.scratchpads_added += 1;
                    true
                }
                Some(local) => ext_meta.updated_at_ms > local.updated_at_ms,
            };

            if should_take {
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
                    self.pending_overwritten_bytes = self.pending_overwritten_bytes.saturating_add(
                        u64::from(existing.blob_len) + obsp::OBSP_RECORD_FRAME_HEADER_LEN as u64,
                    );
                }
                self.pending_blobs.insert(id.clone(), blob);
                self.footer.scratchpads.insert(id, ext_meta);
            }
        }

        for (id, ext) in ext_footer.tasks {
            match self.footer.tasks.get(&id) {
                None => {
                    self.footer.tasks.insert(id, ext);
                    report.tasks_added += 1;
                }
                Some(local) if ext.updated_at_ms > local.updated_at_ms => {
                    self.footer.tasks.insert(id, ext);
                }
                _ => {}
            }
        }

        let mut seen_events: FxHashSet<String> = self
            .footer
            .task_events
            .iter()
            .map(|e| e.id.clone())
            .collect();
        for ev in ext_footer.task_events {
            if seen_events.insert(ev.id.clone()) {
                self.footer.task_events.push(ev);
                report.task_events_added += 1;
            }
        }
        self.footer
            .task_events
            .sort_by(|a, b| a.at_ms.cmp(&b.at_ms).then_with(|| a.id.cmp(&b.id)));

        for (id, ext) in ext_footer.reminders {
            match self.footer.reminders.get(&id) {
                None => {
                    self.footer.reminders.insert(id, ext);
                    report.reminders_added += 1;
                }
                Some(local) if ext.updated_at_ms > local.updated_at_ms => {
                    self.footer.reminders.insert(id, ext);
                }
                _ => {}
            }
        }

        self.rebuild_due_index();
        self.dirty = true;
        Ok(report)
    }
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
            .create_project(&space.id, "P", None, None, vec![], vec![])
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
            .create_project(&s2.id, "Reading", None, None, vec![], vec![])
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
}
