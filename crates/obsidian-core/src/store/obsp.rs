use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};

use serde::{Deserialize, Serialize};

use crate::error::{VaultError, VaultResult};
use crate::index::bloom::BlockedTrigramBloom;
use crate::store::models::{
    OBSP_FORMAT_VERSION, OBSP_FORMAT_VERSION_V1, OBSP_FORMAT_VERSION_V2, ObspFooter, ProjectRecord,
    ProjectStatus, ReminderRecord, ScratchpadBlob, ScratchpadKind, ScratchpadMeta, SpaceRecord,
    TaskEvent, TaskRecord,
};

pub const OBSP_HEADER_MAGIC: &[u8; 8] = b"OBSPv1\0\0";
pub const OBSP_HEADER_LEN: usize = 16;
pub const OBSP_TRAILER_MAGIC: &[u8; 4] = b"OBSP";
pub const OBSP_TRAILER_LEN: usize = 48;

pub const OBSP_RECORD_KIND_SCRATCHPAD_BLOB: u8 = 1;
pub const OBSP_RECORD_FRAME_HEADER_LEN: usize = 40;
pub const OBSP_STREAM_CHUNK_BYTES: usize = 64 * 1024;

/// Write the 16-byte `OBSPv1` header into `buf`.
pub fn write_obsp_header(buf: &mut Vec<u8>) {
    buf.extend_from_slice(OBSP_HEADER_MAGIC);
    buf.extend_from_slice(&0_u32.to_le_bytes()); // flags
    buf.extend_from_slice(&0_u32.to_le_bytes()); // reserved
}

/// Write the 16-byte `OBSPv1` header to any `Write` stream, returning bytes written (`16`).
pub fn write_obsp_header_to<W: Write>(writer: &mut W) -> VaultResult<u64> {
    let mut header = [0_u8; OBSP_HEADER_LEN];
    header[..8].copy_from_slice(OBSP_HEADER_MAGIC);
    writer
        .write_all(&header)
        .map_err(|e| VaultError::internal(format!("failed to write OBSP header: {e}")))?;
    Ok(OBSP_HEADER_LEN as u64)
}

/// Stream-copy `prefix_len` bytes from `reader` (starting at offset 0) into `writer` in 64 KiB
/// chunks while validating the leading 16-byte OBSP header.
pub fn copy_obsp_prefix_streaming<R: Read + Seek, W: Write>(
    reader: &mut R,
    writer: &mut W,
    prefix_len: u64,
) -> VaultResult<()> {
    if prefix_len < OBSP_HEADER_LEN as u64 {
        return Err(VaultError::internal(
            "corrupt OBSP store: prefix smaller than header",
        ));
    }

    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| VaultError::internal(format!("failed to seek OBSP header: {e}")))?;

    let mut header = [0_u8; OBSP_HEADER_LEN];
    reader
        .read_exact(&mut header)
        .map_err(|e| VaultError::internal(format!("failed to read OBSP header: {e}")))?;
    validate_obsp_header_bytes(&header)?;
    writer
        .write_all(&header)
        .map_err(|e| VaultError::internal(format!("failed to write OBSP header: {e}")))?;

    let mut remaining = prefix_len - OBSP_HEADER_LEN as u64;
    let mut chunk = vec![0_u8; OBSP_STREAM_CHUNK_BYTES];
    while remaining > 0 {
        let to_read = usize::try_from(remaining.min(chunk.len() as u64)).unwrap_or(chunk.len());
        reader
            .read_exact(&mut chunk[..to_read])
            .map_err(|e| VaultError::internal(format!("failed to read OBSP data prefix: {e}")))?;
        writer
            .write_all(&chunk[..to_read])
            .map_err(|e| VaultError::internal(format!("failed to write OBSP data prefix: {e}")))?;
        remaining -= to_read as u64;
    }

    Ok(())
}

/// Validate the 16-byte `OBSPv1` header at the start of an in-memory buffer or reader.
pub fn validate_obsp_header_bytes(header: &[u8]) -> VaultResult<()> {
    if header.len() < OBSP_HEADER_LEN {
        return Err(VaultError::internal("corrupt OBSP store: truncated header"));
    }
    if &header[..8] != OBSP_HEADER_MAGIC {
        return Err(VaultError::internal("corrupt OBSP store: bad header magic"));
    }
    Ok(())
}

/// Append a single framed [`ScratchpadBlob`] record to `buf`.
///
/// Returns `(payload_offset, payload_len, payload_blake3)` where `payload_offset` points
/// directly to the `postcard`-encoded payload bytes (immediately after the 40-byte frame header).
pub fn append_obsp_frame(
    buf: &mut Vec<u8>,
    blob: &ScratchpadBlob,
) -> VaultResult<(u64, u32, [u8; 32])> {
    let mut offset = buf.len() as u64;
    write_obsp_frame_to(buf, &mut offset, blob)
}

/// Write a single framed [`ScratchpadBlob`] record to `writer`, advancing `offset`.
pub fn write_obsp_frame_to<W: Write>(
    writer: &mut W,
    offset: &mut u64,
    blob: &ScratchpadBlob,
) -> VaultResult<(u64, u32, [u8; 32])> {
    let payload = postcard::to_allocvec(blob)
        .map_err(|e| VaultError::internal(format!("failed to encode scratchpad blob: {e}")))?;
    let payload_len = u32::try_from(payload.len())
        .map_err(|_| VaultError::limit_exceeded("scratchpad blob exceeds 4 GiB OBSP limit"))?;
    let payload_blake3 = *blake3::hash(&payload).as_bytes();

    let mut frame_header = [0_u8; OBSP_RECORD_FRAME_HEADER_LEN];
    frame_header[..4].copy_from_slice(&payload_len.to_le_bytes());
    frame_header[4] = OBSP_RECORD_KIND_SCRATCHPAD_BLOB;
    frame_header[8..40].copy_from_slice(&payload_blake3);

    writer
        .write_all(&frame_header)
        .map_err(|e| VaultError::internal(format!("failed to write OBSP frame header: {e}")))?;
    let payload_offset = offset
        .checked_add(OBSP_RECORD_FRAME_HEADER_LEN as u64)
        .ok_or_else(|| VaultError::limit_exceeded("OBSP stream offset overflow"))?;
    writer
        .write_all(&payload)
        .map_err(|e| VaultError::internal(format!("failed to write OBSP frame payload: {e}")))?;
    *offset = payload_offset
        .checked_add(u64::from(payload_len))
        .ok_or_else(|| VaultError::limit_exceeded("OBSP stream offset overflow"))?;

    Ok((payload_offset, payload_len, payload_blake3))
}

/// Encode and append `footer` plus the 48-byte `OBSP` trailer to `buf`.
///
/// Returns `(footer_offset, updated_footer_with_merkle)`.
pub fn append_obsp_footer_and_trailer(
    buf: &mut Vec<u8>,
    footer: &ObspFooter,
) -> VaultResult<(u64, ObspFooter)> {
    let offset = buf.len() as u64;
    write_obsp_footer_and_trailer_to(buf, offset, footer)
}

/// Encode and write `footer` plus the 48-byte `OBSP` trailer to `writer` at `offset`.
pub fn write_obsp_footer_and_trailer_to<W: Write>(
    writer: &mut W,
    offset: u64,
    footer: &ObspFooter,
) -> VaultResult<(u64, ObspFooter)> {
    let mut finalized = footer.clone();
    finalized.format_version = OBSP_FORMAT_VERSION;
    finalized.merkle_root = finalized.compute_merkle_root();

    let footer_bytes = postcard::to_allocvec(&finalized)
        .map_err(|e| VaultError::internal(format!("failed to encode OBSP footer: {e}")))?;
    let footer_len = u32::try_from(footer_bytes.len())
        .map_err(|_| VaultError::limit_exceeded("OBSP footer exceeds 4 GiB limit"))?;
    let footer_offset = offset;
    let footer_blake3 = *blake3::hash(&footer_bytes).as_bytes();

    writer
        .write_all(&footer_bytes)
        .map_err(|e| VaultError::internal(format!("failed to write OBSP footer: {e}")))?;

    let mut trailer = [0_u8; OBSP_TRAILER_LEN];
    trailer[0..8].copy_from_slice(&footer_offset.to_le_bytes());
    trailer[8..12].copy_from_slice(&footer_len.to_le_bytes());
    trailer[12..44].copy_from_slice(&footer_blake3);
    trailer[44..48].copy_from_slice(OBSP_TRAILER_MAGIC);
    writer
        .write_all(&trailer)
        .map_err(|e| VaultError::internal(format!("failed to write OBSP trailer: {e}")))?;

    Ok((footer_offset, finalized))
}

/// Read and integrity-verify the [`ObspFooter`] index in O(1) seeks.
pub fn read_footer<R: Read + Seek>(reader: &mut R, total_len: u64) -> VaultResult<ObspFooter> {
    let (footer, _) = read_footer_with_offset(reader, total_len)?;
    Ok(footer)
}

/// Read and integrity-verify the [`ObspFooter`] along with its `footer_offset` byte position.
pub fn read_footer_with_offset<R: Read + Seek>(
    reader: &mut R,
    total_len: u64,
) -> VaultResult<(ObspFooter, u64)> {
    let (footer, footer_offset, _) = read_footer_with_migration(reader, total_len)?;
    Ok((footer, footer_offset))
}

/// Read and integrity-verify the [`ObspFooter`], returning `(footer, footer_offset, migrated_from_merkle)`.
pub fn read_footer_with_migration<R: Read + Seek>(
    reader: &mut R,
    total_len: u64,
) -> VaultResult<(ObspFooter, u64, Option<[u8; 32]>)> {
    let min_len = (OBSP_HEADER_LEN + OBSP_TRAILER_LEN) as u64;
    if total_len < min_len {
        return Err(VaultError::internal(format!(
            "corrupt OBSP store: file length {total_len} smaller than minimum {min_len}"
        )));
    }

    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| VaultError::internal(format!("failed to seek OBSP header: {e}")))?;
    let mut header = [0_u8; OBSP_HEADER_LEN];
    reader
        .read_exact(&mut header)
        .map_err(|e| VaultError::internal(format!("failed to read OBSP header: {e}")))?;
    validate_obsp_header_bytes(&header)?;

    let trailer_pos = total_len - OBSP_TRAILER_LEN as u64;
    reader
        .seek(SeekFrom::Start(trailer_pos))
        .map_err(|e| VaultError::internal(format!("failed to seek OBSP trailer: {e}")))?;

    let mut trailer = [0_u8; OBSP_TRAILER_LEN];
    reader
        .read_exact(&mut trailer)
        .map_err(|e| VaultError::internal(format!("failed to read OBSP trailer: {e}")))?;

    if &trailer[44..48] != OBSP_TRAILER_MAGIC {
        return Err(VaultError::internal(
            "corrupt OBSP store: invalid trailer magic",
        ));
    }

    let footer_offset = u64::from_le_bytes(trailer[0..8].try_into().unwrap_or([0; 8]));
    let footer_len = u32::from_le_bytes(trailer[8..12].try_into().unwrap_or([0; 4]));
    let mut expected_blake3 = [0_u8; 32];
    expected_blake3.copy_from_slice(&trailer[12..44]);

    let footer_end = footer_offset
        .checked_add(u64::from(footer_len))
        .ok_or_else(|| VaultError::internal("corrupt OBSP store: footer offset overflow"))?;
    if footer_offset < OBSP_HEADER_LEN as u64 || footer_end != trailer_pos {
        return Err(VaultError::internal(
            "corrupt OBSP store: footer bounds out of range",
        ));
    }

    reader
        .seek(SeekFrom::Start(footer_offset))
        .map_err(|e| VaultError::internal(format!("failed to seek OBSP footer: {e}")))?;

    let mut footer_bytes = vec![0_u8; footer_len as usize];
    reader
        .read_exact(&mut footer_bytes)
        .map_err(|e| VaultError::internal(format!("failed to read OBSP footer: {e}")))?;

    let actual_blake3 = blake3::hash(&footer_bytes);
    if actual_blake3.as_bytes() != &expected_blake3 {
        return Err(VaultError::internal(
            "corrupt OBSP store: footer BLAKE3 mismatch",
        ));
    }

    let (format_version, _) = postcard::take_from_bytes::<u32>(&footer_bytes).map_err(|e| {
        VaultError::internal(format!(
            "corrupt OBSP store: decode footer version failed: {e}"
        ))
    })?;

    let (footer, migrated_from_merkle) = if format_version == OBSP_FORMAT_VERSION_V1 {
        let v1: ObspFooterV1 = postcard::from_bytes(&footer_bytes).map_err(|e| {
            VaultError::internal(format!("corrupt OBSP store: decode v1 footer failed: {e}"))
        })?;
        let old_merkle = v1.merkle_root;
        (v1.into_v3(), Some(old_merkle))
    } else if format_version == OBSP_FORMAT_VERSION_V2 {
        let v2: ObspFooterV2 = postcard::from_bytes(&footer_bytes).map_err(|e| {
            VaultError::internal(format!("corrupt OBSP store: decode v2 footer failed: {e}"))
        })?;
        if v2.merkle_root != v2.compute_merkle_root() {
            return Err(VaultError::internal(
                "corrupt OBSP store: v2 footer Merkle root mismatch",
            ));
        }
        let old_merkle = v2.merkle_root;
        (v2.into_v3(), Some(old_merkle))
    } else if format_version == OBSP_FORMAT_VERSION {
        let v3 = postcard::from_bytes::<ObspFooter>(&footer_bytes).map_err(|e| {
            VaultError::internal(format!("corrupt OBSP store: decode footer failed: {e}"))
        })?;
        if v3.merkle_root != v3.compute_merkle_root() {
            return Err(VaultError::internal(
                "corrupt OBSP store: footer Merkle root mismatch",
            ));
        }
        (v3, None)
    } else {
        return Err(VaultError::internal(format!(
            "unsupported OBSP format version: {format_version}"
        )));
    };

    Ok((footer, footer_offset, migrated_from_merkle))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProjectRecordV1 {
    id: String,
    space_id: String,
    slug: String,
    name: String,
    description: Option<String>,
    status: ProjectStatus,
    primary_notes: Vec<String>,
    tags: Vec<String>,
    archived: bool,
    created_at_ms: i64,
    updated_at_ms: i64,
}

impl From<ProjectRecordV1> for ProjectRecord {
    fn from(v1: ProjectRecordV1) -> Self {
        Self {
            id: v1.id,
            space_id: v1.space_id,
            slug: v1.slug,
            name: v1.name,
            description: v1.description,
            status: v1.status,
            primary_notes: v1.primary_notes,
            tags: v1.tags,
            archived: v1.archived,
            created_at_ms: v1.created_at_ms,
            updated_at_ms: v1.updated_at_ms,
            parent_project_id: None,
            include_subproject_tasks: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ScratchpadMetaV2 {
    id: String,
    space_id: String,
    project_id: String,
    title: String,
    kind: ScratchpadKind,
    tags: Vec<String>,
    note_refs: Vec<String>,
    pin: bool,
    superseded_by: Option<String>,
    promoted_to_note: Option<String>,
    archived: bool,
    created_at_ms: i64,
    updated_at_ms: i64,
    byte_len: u32,
    token_estimate: usize,
    bloom: BlockedTrigramBloom,
    embedding_i8: Option<(Vec<i8>, f32)>,
    blob_offset: u64,
    blob_len: u32,
    blob_blake3: [u8; 32],
}

impl From<ScratchpadMetaV2> for ScratchpadMeta {
    fn from(v2: ScratchpadMetaV2) -> Self {
        let valid_until_ms = if v2.superseded_by.is_some() {
            Some(v2.updated_at_ms)
        } else {
            None
        };
        Self {
            id: v2.id,
            space_id: v2.space_id,
            project_id: v2.project_id,
            title: v2.title,
            kind: v2.kind,
            tags: v2.tags,
            note_refs: v2.note_refs,
            pin: v2.pin,
            superseded_by: v2.superseded_by,
            promoted_to_note: v2.promoted_to_note,
            archived: v2.archived,
            created_at_ms: v2.created_at_ms,
            updated_at_ms: v2.updated_at_ms,
            byte_len: v2.byte_len,
            token_estimate: v2.token_estimate,
            bloom: v2.bloom,
            embedding_i8: v2.embedding_i8,
            blob_offset: v2.blob_offset,
            blob_len: v2.blob_len,
            blob_blake3: v2.blob_blake3,
            valid_from_ms: Some(v2.created_at_ms),
            valid_until_ms,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ObspFooterV1 {
    format_version: u32,
    created_at_ms: i64,
    updated_at_ms: i64,
    spaces: BTreeMap<String, SpaceRecord>,
    projects: BTreeMap<String, ProjectRecordV1>,
    scratchpads: BTreeMap<String, ScratchpadMetaV2>,
    tasks: BTreeMap<String, TaskRecord>,
    task_events: Vec<TaskEvent>,
    reminders: BTreeMap<String, ReminderRecord>,
    due_index: Vec<(i64, String)>,
    dead_bytes: u64,
    live_blob_bytes: u64,
    merkle_root: [u8; 32],
}

impl ObspFooterV1 {
    fn into_v3(self) -> ObspFooter {
        let projects = self
            .projects
            .into_iter()
            .map(|(k, v)| (k, ProjectRecord::from(v)))
            .collect();
        let scratchpads = self
            .scratchpads
            .into_iter()
            .map(|(k, v)| (k, ScratchpadMeta::from(v)))
            .collect();
        let mut footer = ObspFooter {
            format_version: OBSP_FORMAT_VERSION,
            created_at_ms: self.created_at_ms,
            updated_at_ms: self.updated_at_ms,
            spaces: self.spaces,
            projects,
            scratchpads,
            tasks: self.tasks,
            task_events: self.task_events,
            reminders: self.reminders,
            due_index: self.due_index,
            dead_bytes: self.dead_bytes,
            live_blob_bytes: self.live_blob_bytes,
            merkle_root: [0_u8; 32],
        };
        footer.merkle_root = footer.compute_merkle_root();
        footer
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ObspFooterV2 {
    format_version: u32,
    created_at_ms: i64,
    updated_at_ms: i64,
    spaces: BTreeMap<String, SpaceRecord>,
    projects: BTreeMap<String, ProjectRecord>,
    scratchpads: BTreeMap<String, ScratchpadMetaV2>,
    tasks: BTreeMap<String, TaskRecord>,
    task_events: Vec<TaskEvent>,
    reminders: BTreeMap<String, ReminderRecord>,
    due_index: Vec<(i64, String)>,
    dead_bytes: u64,
    live_blob_bytes: u64,
    merkle_root: [u8; 32],
}

impl ObspFooterV2 {
    fn compute_merkle_root(&self) -> [u8; 32] {
        let mut h = blake3::Hasher::new();
        h.update(b"OBSPv1-merkle");
        h.update(&self.format_version.to_le_bytes());

        hash_collection(&mut h, b"spaces", &self.spaces);
        hash_collection(&mut h, b"projects", &self.projects);
        hash_collection(&mut h, b"scratchpads", &self.scratchpads);
        hash_collection(&mut h, b"tasks", &self.tasks);
        hash_collection(&mut h, b"task_events", &self.task_events);
        hash_collection(&mut h, b"reminders", &self.reminders);
        hash_collection(&mut h, b"due_index", &self.due_index);

        *h.finalize().as_bytes()
    }

    fn into_v3(self) -> ObspFooter {
        let scratchpads = self
            .scratchpads
            .into_iter()
            .map(|(k, v)| (k, ScratchpadMeta::from(v)))
            .collect();
        let mut footer = ObspFooter {
            format_version: OBSP_FORMAT_VERSION,
            created_at_ms: self.created_at_ms,
            updated_at_ms: self.updated_at_ms,
            spaces: self.spaces,
            projects: self.projects,
            scratchpads,
            tasks: self.tasks,
            task_events: self.task_events,
            reminders: self.reminders,
            due_index: self.due_index,
            dead_bytes: self.dead_bytes,
            live_blob_bytes: self.live_blob_bytes,
            merkle_root: [0_u8; 32],
        };
        footer.merkle_root = footer.compute_merkle_root();
        footer
    }
}

fn hash_collection<T: Serialize>(hasher: &mut blake3::Hasher, label: &[u8], value: &T) {
    let encoded = postcard::to_allocvec(value).unwrap_or_default();
    let item_hash = blake3::hash(&encoded);
    hasher.update(label);
    hasher.update(&(encoded.len() as u64).to_le_bytes());
    hasher.update(item_hash.as_bytes());
}

#[cfg(test)]
fn to_v2_scratchpads(
    scratchpads: &BTreeMap<String, ScratchpadMeta>,
) -> BTreeMap<String, ScratchpadMetaV2> {
    scratchpads
        .iter()
        .map(|(k, m)| {
            (
                k.clone(),
                ScratchpadMetaV2 {
                    id: m.id.clone(),
                    space_id: m.space_id.clone(),
                    project_id: m.project_id.clone(),
                    title: m.title.clone(),
                    kind: m.kind,
                    tags: m.tags.clone(),
                    note_refs: m.note_refs.clone(),
                    pin: m.pin,
                    superseded_by: m.superseded_by.clone(),
                    promoted_to_note: m.promoted_to_note.clone(),
                    archived: m.archived,
                    created_at_ms: m.created_at_ms,
                    updated_at_ms: m.updated_at_ms,
                    byte_len: m.byte_len,
                    token_estimate: m.token_estimate,
                    bloom: m.bloom.clone(),
                    embedding_i8: m.embedding_i8.clone(),
                    blob_offset: m.blob_offset,
                    blob_len: m.blob_len,
                    blob_blake3: m.blob_blake3,
                },
            )
        })
        .collect()
}

#[cfg(test)]
pub(crate) fn encode_v1_image_for_test(footer: &ObspFooter) -> VaultResult<Vec<u8>> {
    let projects = footer
        .projects
        .iter()
        .map(|(k, p)| {
            (
                k.clone(),
                ProjectRecordV1 {
                    id: p.id.clone(),
                    space_id: p.space_id.clone(),
                    slug: p.slug.clone(),
                    name: p.name.clone(),
                    description: p.description.clone(),
                    status: p.status,
                    primary_notes: p.primary_notes.clone(),
                    tags: p.tags.clone(),
                    archived: p.archived,
                    created_at_ms: p.created_at_ms,
                    updated_at_ms: p.updated_at_ms,
                },
            )
        })
        .collect();
    let v1_footer = ObspFooterV1 {
        format_version: OBSP_FORMAT_VERSION_V1,
        created_at_ms: footer.created_at_ms,
        updated_at_ms: footer.updated_at_ms,
        spaces: footer.spaces.clone(),
        projects,
        scratchpads: to_v2_scratchpads(&footer.scratchpads),
        tasks: footer.tasks.clone(),
        task_events: footer.task_events.clone(),
        reminders: footer.reminders.clone(),
        due_index: footer.due_index.clone(),
        dead_bytes: footer.dead_bytes,
        live_blob_bytes: footer.live_blob_bytes,
        merkle_root: footer.merkle_root,
    };

    let mut buf = Vec::with_capacity(OBSP_HEADER_LEN + OBSP_TRAILER_LEN + 256);
    write_obsp_header(&mut buf);
    let footer_bytes = postcard::to_allocvec(&v1_footer)
        .map_err(|e| VaultError::internal(format!("failed to encode v1 footer: {e}")))?;
    let footer_len = u32::try_from(footer_bytes.len())
        .map_err(|_| VaultError::limit_exceeded("v1 footer exceeds 4 GiB"))?;
    let footer_offset = buf.len() as u64;
    let footer_blake3 = *blake3::hash(&footer_bytes).as_bytes();

    buf.extend_from_slice(&footer_bytes);
    buf.extend_from_slice(&footer_offset.to_le_bytes());
    buf.extend_from_slice(&footer_len.to_le_bytes());
    buf.extend_from_slice(&footer_blake3);
    buf.extend_from_slice(OBSP_TRAILER_MAGIC);
    Ok(buf)
}

#[cfg(test)]
pub(crate) fn encode_v2_image_for_test(footer: &ObspFooter) -> VaultResult<Vec<u8>> {
    let mut v2_footer = ObspFooterV2 {
        format_version: OBSP_FORMAT_VERSION_V2,
        created_at_ms: footer.created_at_ms,
        updated_at_ms: footer.updated_at_ms,
        spaces: footer.spaces.clone(),
        projects: footer.projects.clone(),
        scratchpads: to_v2_scratchpads(&footer.scratchpads),
        tasks: footer.tasks.clone(),
        task_events: footer.task_events.clone(),
        reminders: footer.reminders.clone(),
        due_index: footer.due_index.clone(),
        dead_bytes: footer.dead_bytes,
        live_blob_bytes: footer.live_blob_bytes,
        merkle_root: [0_u8; 32],
    };
    v2_footer.merkle_root = v2_footer.compute_merkle_root();

    let mut buf = Vec::with_capacity(OBSP_HEADER_LEN + OBSP_TRAILER_LEN + 256);
    write_obsp_header(&mut buf);
    let footer_bytes = postcard::to_allocvec(&v2_footer)
        .map_err(|e| VaultError::internal(format!("failed to encode v2 footer: {e}")))?;
    let footer_len = u32::try_from(footer_bytes.len())
        .map_err(|_| VaultError::limit_exceeded("v2 footer exceeds 4 GiB"))?;
    let footer_offset = buf.len() as u64;
    let footer_blake3 = *blake3::hash(&footer_bytes).as_bytes();

    buf.extend_from_slice(&footer_bytes);
    buf.extend_from_slice(&footer_offset.to_le_bytes());
    buf.extend_from_slice(&footer_len.to_le_bytes());
    buf.extend_from_slice(&footer_blake3);
    buf.extend_from_slice(OBSP_TRAILER_MAGIC);
    Ok(buf)
}

/// Fetch and integrity-verify a single [`ScratchpadBlob`] in O(1) via seek + `read_exact`.
pub fn read_scratchpad_blob_at<R: Read + Seek>(
    reader: &mut R,
    offset: u64,
    len: u32,
    expected_blake3: &[u8; 32],
) -> VaultResult<ScratchpadBlob> {
    if offset < (OBSP_HEADER_LEN + OBSP_RECORD_FRAME_HEADER_LEN) as u64 || len == 0 {
        return Err(VaultError::internal(
            "corrupt OBSP blob pointer: invalid offset or zero length",
        ));
    }

    reader
        .seek(SeekFrom::Start(offset))
        .map_err(|e| VaultError::internal(format!("failed to seek OBSP blob: {e}")))?;

    let mut buf = vec![0_u8; len as usize];
    reader
        .read_exact(&mut buf)
        .map_err(|e| VaultError::internal(format!("failed to read OBSP blob: {e}")))?;

    let actual = blake3::hash(&buf);
    if actual.as_bytes() != expected_blake3 {
        return Err(VaultError::internal(
            "corrupt OBSP blob: BLAKE3 verification failed",
        ));
    }

    postcard::from_bytes::<ScratchpadBlob>(&buf)
        .map_err(|e| VaultError::internal(format!("corrupt OBSP blob: decode failed: {e}")))
}

/// Encode a clean, compacted OBSPv1 binary image with zero dead bytes.
///
/// Updates every [`ScratchpadMeta`](crate::store::models::ScratchpadMeta) in the returned
/// [`ObspFooter`] with exact `blob_offset`, `blob_len`, `blob_blake3`, resets `dead_bytes = 0`,
/// sets `live_blob_bytes`, and recomputes `merkle_root`.
pub fn encode_obsp_image(
    footer: &ObspFooter,
    blobs: &BTreeMap<String, ScratchpadBlob>,
) -> VaultResult<(Vec<u8>, ObspFooter)> {
    let mut buf = Vec::with_capacity(OBSP_HEADER_LEN + OBSP_TRAILER_LEN + 256);
    write_obsp_header(&mut buf);

    let mut next_footer = footer.clone();
    let mut live_blob_bytes: u64 = 0;

    for (id, meta) in &mut next_footer.scratchpads {
        let blob = blobs.get(id).ok_or_else(|| {
            VaultError::internal(format!(
                "missing scratchpad blob '{id}' during OBSP image compaction"
            ))
        })?;
        let (offset, len, hash) = append_obsp_frame(&mut buf, blob)?;
        meta.blob_offset = offset;
        meta.blob_len = len;
        meta.blob_blake3 = hash;
        live_blob_bytes = live_blob_bytes.saturating_add(u64::from(len));
    }

    next_footer.dead_bytes = 0;
    next_footer.live_blob_bytes = live_blob_bytes;

    let (_, finalized_footer) = append_obsp_footer_and_trailer(&mut buf, &next_footer)?;
    Ok((buf, finalized_footer))
}
