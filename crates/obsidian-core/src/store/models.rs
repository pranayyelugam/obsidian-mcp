use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::index::bloom::BlockedTrigramBloom;

pub const OBSP_FORMAT_VERSION_V1: u32 = 1;
pub const OBSP_FORMAT_VERSION_V2: u32 = 2;
pub const OBSP_FORMAT_VERSION: u32 = 3;
pub const MAX_PROJECT_NESTING_DEPTH: usize = 3;

const CROCKFORD_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Return `true` if `id` is a 26-character Crockford Base32 sortable ULID.
#[must_use]
pub(crate) fn is_valid_sortable_id(id: &str) -> bool {
    id.len() == 26 && id.bytes().all(|b| CROCKFORD_ALPHABET.contains(&b))
}
static ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Return current wall-clock time as milliseconds since Unix epoch.
#[must_use]
pub fn now_epoch_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// Generate a 26-character Crockford Base32 ULID-compatible lexicographically sortable ID.
///
/// Layout: 48-bit millisecond timestamp (10 chars) + 48-bit monotonic sequence + 32-bit
/// `blake3`-mixed entropy (16 chars). Zero external ULID crate required.
#[must_use]
pub fn new_sortable_id() -> String {
    let ts_ms = now_epoch_ms().max(0) as u64 & ((1_u64 << 48) - 1);
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed) & ((1_u64 << 48) - 1);

    let mut hasher = blake3::Hasher::new();
    hasher.update(b"obsp-id-v1");
    hasher.update(&ts_ms.to_le_bytes());
    hasher.update(&seq.to_le_bytes());
    hasher.update(&std::process::id().to_le_bytes());
    let local_marker: u64 = 0;
    let stack_addr = (&raw const local_marker) as usize as u64;
    hasher.update(&stack_addr.to_le_bytes());
    let digest = hasher.finalize();
    let entropy32 = u32::from_le_bytes([
        digest.as_bytes()[0],
        digest.as_bytes()[1],
        digest.as_bytes()[2],
        digest.as_bytes()[3],
    ]);

    let mut out = [0_u8; 26];
    for (i, slot) in out[..10].iter_mut().enumerate() {
        let shift = 45 - i * 5;
        let idx = ((ts_ms >> shift) & 0x1f) as usize;
        *slot = CROCKFORD_ALPHABET[idx];
    }

    let tail: u128 = (u128::from(seq) << 32) | u128::from(entropy32);
    for (i, slot) in out[10..].iter_mut().enumerate() {
        let shift = 75 - i * 5;
        let idx = ((tail >> shift) & 0x1f) as usize;
        *slot = CROCKFORD_ALPHABET[idx];
    }

    String::from_utf8_lossy(&out).into_owned()
}

/// Normalize an arbitrary label into a safe lowercase ASCII folder slug `[a-z0-9-_]`.
///
/// Never returns an empty string (falls back to `"default"`), `"."`, `".."`, or a dot-prefixed
/// hidden segment.
#[must_use]
pub fn slugify_segment(s: &str) -> String {
    let mut slug = String::with_capacity(s.len().min(80));
    let mut prev_dash = false;

    for ch in s.chars() {
        if slug.len() >= 80 {
            break;
        }
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || lower == '_' {
            slug.push(lower);
            prev_dash = false;
        } else if (lower == '-' || !ch.is_alphanumeric() || ch.is_whitespace())
            && !slug.is_empty()
            && !prev_dash
        {
            slug.push('-');
            prev_dash = true;
        }
    }

    while slug.ends_with('-') {
        slug.pop();
    }
    while slug.starts_with('-') {
        slug.remove(0);
    }

    if slug.is_empty() || slug == "." || slug == ".." || slug.starts_with('.') {
        "default".to_string()
    } else {
        slug
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceRecord {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
    pub archived: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProjectStatus {
    #[default]
    Active,
    Paused,
    Archived,
}

impl ProjectStatus {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Archived => "archived",
        }
    }
}

impl fmt::Display for ProjectStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRecord {
    pub id: String,
    pub space_id: String,
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
    pub status: ProjectStatus,
    pub primary_notes: Vec<String>,
    pub tags: Vec<String>,
    pub archived: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    #[serde(default)]
    pub parent_project_id: Option<String>,
    #[serde(default)]
    pub include_subproject_tasks: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ScratchpadKind {
    #[default]
    DesignNote,
    Investigation,
    BugTrace,
    Benchmark,
    Decision,
    Snippet,
}

impl ScratchpadKind {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::DesignNote => "design_note",
            Self::Investigation => "investigation",
            Self::BugTrace => "bug_trace",
            Self::Benchmark => "benchmark",
            Self::Decision => "decision",
            Self::Snippet => "snippet",
        }
    }
}

impl fmt::Display for ScratchpadKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Manifest entry stored inside the OBSP footer; never holds the full scratchpad body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScratchpadMeta {
    pub id: String,
    pub space_id: String,
    pub project_id: String,
    pub title: String,
    pub kind: ScratchpadKind,
    pub tags: Vec<String>,
    pub note_refs: Vec<String>,
    pub pin: bool,
    pub superseded_by: Option<String>,
    pub promoted_to_note: Option<String>,
    pub archived: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub byte_len: u32,
    pub token_estimate: usize,
    pub bloom: BlockedTrigramBloom,
    pub embedding_i8: Option<(Vec<i8>, f32)>,
    pub blob_offset: u64,
    pub blob_len: u32,
    pub blob_blake3: [u8; 32],
    #[serde(default)]
    pub valid_from_ms: Option<i64>,
    #[serde(default)]
    pub valid_until_ms: Option<i64>,
}

/// Payload stored in the immutable OBSP data region and fetched O(1) by byte offset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScratchpadBlob {
    pub id: String,
    pub updated_at_ms: i64,
    pub body: String,
    pub metadata: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TaskStatus {
    #[default]
    Todo,
    InProgress,
    Blocked,
    Done,
    Cancelled,
}

impl TaskStatus {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::InProgress => "in_progress",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
        }
    }

    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }
}

impl fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub enum TaskPriority {
    Low,
    #[default]
    Medium,
    High,
    Urgent,
}

impl TaskPriority {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Urgent => "urgent",
        }
    }
}

impl fmt::Display for TaskPriority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkInterval {
    pub started_at_ms: i64,
    pub ended_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRecord {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub status: TaskStatus,
    pub priority: TaskPriority,
    pub space_id: Option<String>,
    pub project_id: Option<String>,
    pub note_ref: Option<String>,
    pub tags: Vec<String>,
    pub due_at_ms: Option<i64>,
    pub estimated_mins: Option<u32>,
    pub active_ms: u64,
    pub started_at_ms: Option<i64>,
    pub completed_at_ms: Option<i64>,
    pub intervals: Vec<WorkInterval>,
    pub blocked_by: Vec<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted: bool,
}

impl TaskRecord {
    /// Total accumulated active milliseconds including any currently open work interval.
    #[must_use]
    pub fn effective_active_ms(&self, now_ms: i64) -> u64 {
        let open_ms: u64 = self
            .intervals
            .iter()
            .filter(|iv| iv.ended_at_ms.is_none())
            .map(|iv| now_ms.saturating_sub(iv.started_at_ms).max(0) as u64)
            .sum();
        self.active_ms.saturating_add(open_ms)
    }

    /// Total accumulated active seconds including any currently open work interval.
    #[must_use]
    pub fn effective_active_secs(&self, now_ms: i64) -> u64 {
        self.effective_active_ms(now_ms) / 1000
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskEventKind {
    Created,
    StatusChanged {
        from: TaskStatus,
        to: TaskStatus,
        note: Option<String>,
    },
    LoggedTime {
        secs: u64,
    },
    Updated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskEvent {
    pub id: String,
    pub task_id: String,
    pub at_ms: i64,
    pub kind: TaskEventKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReminderTrigger {
    At { fire_at_ms: i64 },
    OnNoteRead { note_path: String },
    OnProjectOpen { project_id: String },
    OnTaskDue { task_id: String, lead_mins: i32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ReminderStatus {
    #[default]
    Pending,
    Fired,
    Snoozed,
    Dismissed,
}

impl ReminderStatus {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Fired => "fired",
            Self::Snoozed => "snoozed",
            Self::Dismissed => "dismissed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ReminderRecurrence {
    #[default]
    None,
    Daily,
    Weekly,
    EveryHours {
        hours: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReminderRecord {
    pub id: String,
    pub message: String,
    pub trigger: ReminderTrigger,
    pub status: ReminderStatus,
    pub recurrence: ReminderRecurrence,
    pub next_fire_at_ms: Option<i64>,
    pub last_fired_at_ms: Option<i64>,
    pub snooze_until_ms: Option<i64>,
    pub space_id: Option<String>,
    pub project_id: Option<String>,
    pub note_ref: Option<String>,
    pub task_id: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub deleted: bool,
}

/// Self-describing manifest and index footer written at the tail of `.obsp` store files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObspFooter {
    pub format_version: u32,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub spaces: BTreeMap<String, SpaceRecord>,
    pub projects: BTreeMap<String, ProjectRecord>,
    pub scratchpads: BTreeMap<String, ScratchpadMeta>,
    pub tasks: BTreeMap<String, TaskRecord>,
    pub task_events: Vec<TaskEvent>,
    pub reminders: BTreeMap<String, ReminderRecord>,
    pub due_index: Vec<(i64, String)>,
    pub dead_bytes: u64,
    pub live_blob_bytes: u64,
    pub merkle_root: [u8; 32],
}

impl ObspFooter {
    #[must_use]
    pub fn new(now_ms: i64) -> Self {
        let mut footer = Self {
            format_version: OBSP_FORMAT_VERSION,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            spaces: BTreeMap::new(),
            projects: BTreeMap::new(),
            scratchpads: BTreeMap::new(),
            tasks: BTreeMap::new(),
            task_events: Vec::new(),
            reminders: BTreeMap::new(),
            due_index: Vec::new(),
            dead_bytes: 0,
            live_blob_bytes: 0,
            merkle_root: [0_u8; 32],
        };
        footer.merkle_root = footer.compute_merkle_root();
        footer
    }

    /// Deterministically compute the BLAKE3 Merkle root over all store collections.
    #[must_use]
    pub fn compute_merkle_root(&self) -> [u8; 32] {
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
}

fn hash_collection<T: Serialize>(hasher: &mut blake3::Hasher, label: &[u8], value: &T) {
    let encoded = postcard::to_allocvec(value).unwrap_or_default();
    let item_hash = blake3::hash(&encoded);
    hasher.update(label);
    hasher.update(&(encoded.len() as u64).to_le_bytes());
    hasher.update(item_hash.as_bytes());
}
