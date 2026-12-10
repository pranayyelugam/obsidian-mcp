//! MCP tool parameter and structured output DTOs for `obsidian-mcp`.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::index::graph::{
    DocKind, GraphBacklink, GraphNeighborhood, GraphOutlink, HubEntry, LinkSource, NeighborEdge,
    NeighborNode, UnresolvedLink,
};
use crate::index::hybrid::{SearchHit, SearchMode, SearchResponse, TaskFilter};
use crate::index::merkle::{FileChunkDiff, MerkleDiffReport};
use crate::index::{PropertySchemaEntry, RecentFileInfo, TagCount, VaultStats};
use crate::parsers::base::BaseQueryRow;
use crate::parsers::canvas::{
    CanvasLayout, CanvasNodeType, CanvasOp, CanvasSide, SemanticCanvas, SemanticCanvasEdge,
    SemanticCanvasNode,
};
use crate::parsers::excalidraw::{
    EdgeDirection, ExcalidrawEdgeSpec, ExcalidrawNodeSpec, ExcalidrawPatchOp, SemanticEdge,
    SemanticFrame, SemanticNode, SemanticText,
};
use crate::parsers::markdown::{BlockRefInfo, HeadingInfo, SectionOp};
use crate::security::DirEntryInfo;

// ---------------------------------------------------------------------------
// Shared DTOs
// ---------------------------------------------------------------------------

/// Summary information about a configured Obsidian vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VaultInfoDto {
    /// Human-readable vault name.
    pub name: String,
    /// Stable vault identifier.
    pub id: String,
    /// Whether this vault is the default target when `vault` is omitted.
    pub is_default: bool,
    /// Total indexed Markdown notes in the vault.
    pub note_count: usize,
    /// Current BLAKE3 Merkle root hash of the vault index.
    pub vault_hash: String,
}

/// Indexed document kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DocKindDto {
    Markdown,
    Excalidraw,
    Canvas,
    Base,
}

impl From<DocKind> for DocKindDto {
    fn from(value: DocKind) -> Self {
        match value {
            DocKind::Markdown => Self::Markdown,
            DocKind::Excalidraw => Self::Excalidraw,
            DocKind::Canvas => Self::Canvas,
            DocKind::Base => Self::Base,
        }
    }
}

impl From<DocKindDto> for DocKind {
    fn from(value: DocKindDto) -> Self {
        match value {
            DocKindDto::Markdown => Self::Markdown,
            DocKindDto::Excalidraw => Self::Excalidraw,
            DocKindDto::Canvas => Self::Canvas,
            DocKindDto::Base => Self::Base,
        }
    }
}

/// Origin of a link within a document (`body`, `frontmatter`, `excalidraw`, or `canvas`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkSourceDto {
    /// Origin category (`body`, `frontmatter`, `excalidraw`, or `canvas`).
    pub kind: String,
    /// Frontmatter property name when `kind == "frontmatter"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

impl LinkSourceDto {
    /// Returns a stable grouping key such as `"body"` or `"frontmatter:related"`.
    #[must_use]
    pub fn group_key(&self) -> String {
        match &self.field {
            Some(field) if !field.is_empty() => format!("{}:{field}", self.kind),
            _ => self.kind.clone(),
        }
    }
}

impl From<&LinkSource> for LinkSourceDto {
    fn from(value: &LinkSource) -> Self {
        match value {
            LinkSource::Body => Self {
                kind: "body".to_string(),
                field: None,
            },
            LinkSource::Frontmatter(field) => Self {
                kind: "frontmatter".to_string(),
                field: Some(field.clone()),
            },
            LinkSource::Excalidraw => Self {
                kind: "excalidraw".to_string(),
                field: None,
            },
            LinkSource::Canvas => Self {
                kind: "canvas".to_string(),
                field: None,
            },
        }
    }
}

impl From<LinkSource> for LinkSourceDto {
    fn from(value: LinkSource) -> Self {
        Self::from(&value)
    }
}

// ---------------------------------------------------------------------------
// 1. vault_overview
// ---------------------------------------------------------------------------

/// Overview query mode for `vault_overview`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VaultOverviewMode {
    /// Hierarchical directory listing bounded by `depth` and paginated via `limit`/`cursor`.
    Tree,
    /// Recently modified indexed documents.
    Recent,
    /// High-level vault counts and index telemetry (default).
    #[default]
    Stats,
    /// Tag frequencies across the vault, optionally filtered by `tag_prefix`.
    Tags,
    /// Frontmatter property schema summary across indexed documents.
    Properties,
    /// List all configured vaults.
    Vaults,
    /// Structural Merkle diff since `since_hash` (or previous snapshot).
    Changes,
}

/// Input parameters for `vault_overview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VaultOverviewParams {
    /// Target vault name or ID (defaults to active vault).
    pub vault: Option<String>,
    /// Overview mode: `tree`, `recent`, `stats` (default), `tags`, `properties`, `vaults`, or `changes`.
    pub mode: Option<VaultOverviewMode>,
    /// Vault-relative folder filter for `tree` and `recent` modes (defaults to vault root).
    pub folder: Option<String>,
    /// Maximum directory depth for `tree` mode (default 2, clamped 1..=6).
    pub depth: Option<usize>,
    /// Baseline Merkle root hash prefix for `changes` mode (defaults to previous snapshot).
    pub since_hash: Option<String>,
    /// Case-insensitive tag prefix filter for `tags` mode (e.g. `"project/"`).
    pub tag_prefix: Option<String>,
    /// Maximum number of entries to return (default 50 for `tree`/`tags`/`properties`, 20 for `recent`, max 500).
    pub limit: Option<usize>,
    /// Pagination cursor for `tree` mode (non-negative integer offset string).
    pub cursor: Option<String>,
}

/// Single entry in a `vault_overview(mode="tree")` hierarchy listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TreeEntryDto {
    /// Entry filename or directory name.
    pub name: String,
    /// Vault-relative path.
    pub rel_path: String,
    /// True when the entry is a directory.
    pub is_dir: bool,
    /// Depth relative to the requested root folder (1-based).
    pub depth: usize,
    /// File size in bytes (0 for directories).
    pub size: u64,
    /// Modification timestamp in nanoseconds since Unix epoch.
    pub mtime_ns: i128,
}

impl TreeEntryDto {
    /// Converts a `DirEntryInfo` at the given traversal depth.
    #[must_use]
    pub fn from_dir_entry(entry: DirEntryInfo, depth: usize) -> Self {
        Self {
            name: entry.name,
            rel_path: entry.rel_path,
            is_dir: entry.is_dir,
            depth,
            size: entry.size,
            mtime_ns: entry.mtime_ns,
        }
    }
}

/// Recent file summary entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RecentFileDto {
    /// Vault-relative file path.
    pub rel_path: String,
    /// Indexed document kind.
    pub doc_kind: DocKindDto,
    /// Document title.
    pub title: String,
    /// File size in bytes.
    pub size: u64,
    /// Modification timestamp in nanoseconds since Unix epoch.
    pub mtime_ns: i128,
    /// Normalized tags extracted from the document.
    pub tags: Vec<String>,
}

impl From<RecentFileInfo> for RecentFileDto {
    fn from(value: RecentFileInfo) -> Self {
        Self {
            rel_path: value.rel_path,
            doc_kind: value.doc_kind.into(),
            title: value.title,
            size: value.size,
            mtime_ns: value.mtime_ns,
            tags: value.tags,
        }
    }
}

/// High-level vault statistics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VaultStatsDto {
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

impl From<VaultStats> for VaultStatsDto {
    fn from(value: VaultStats) -> Self {
        Self {
            vault_name: value.vault_name,
            vault_hash: value.vault_hash,
            note_count: value.note_count,
            excalidraw_count: value.excalidraw_count,
            canvas_count: value.canvas_count,
            base_count: value.base_count,
            image_count: value.image_count,
            chunk_count: value.chunk_count,
            term_count: value.term_count,
            tag_count: value.tag_count,
            semantic_enabled: value.semantic_enabled,
            model_id: value.model_id,
            vector_count: value.vector_count,
        }
    }
}

/// Tag frequency entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TagCountDto {
    /// Normalized lowercase tag (without leading `#`).
    pub tag: String,
    /// Number of documents containing this tag.
    pub count: usize,
}

impl From<TagCount> for TagCountDto {
    fn from(value: TagCount) -> Self {
        Self {
            tag: value.tag,
            count: value.count,
        }
    }
}

/// Frontmatter property schema summary entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PropertySchemaEntryDto {
    /// Frontmatter property key name.
    pub name: String,
    /// Number of documents defining this property.
    pub count: usize,
    /// Observed JSON value types for this property.
    pub value_types: Vec<String>,
}

impl From<PropertySchemaEntry> for PropertySchemaEntryDto {
    fn from(value: PropertySchemaEntry) -> Self {
        Self {
            name: value.name,
            count: value.count,
            value_types: value.value_types,
        }
    }
}

/// Chunk-level change summary for a modified file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileChunkDiffDto {
    pub rel_path: String,
    pub changed_chunks: usize,
    pub total_chunks: usize,
}

impl From<FileChunkDiff> for FileChunkDiffDto {
    fn from(value: FileChunkDiff) -> Self {
        Self {
            rel_path: value.rel_path,
            changed_chunks: value.changed_chunks,
            total_chunks: value.total_chunks,
        }
    }
}

/// Structural Merkle diff between two vault snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MerkleDiffReportDto {
    pub since_hash: String,
    pub current_hash: String,
    pub added_files: Vec<String>,
    pub modified_files: Vec<FileChunkDiffDto>,
    pub deleted_files: Vec<String>,
    pub unchanged_files: usize,
}

impl From<MerkleDiffReport> for MerkleDiffReportDto {
    fn from(value: MerkleDiffReport) -> Self {
        Self {
            since_hash: value.since_hash,
            current_hash: value.current_hash,
            added_files: value.added_files,
            modified_files: value.modified_files.into_iter().map(Into::into).collect(),
            deleted_files: value.deleted_files,
            unchanged_files: value.unchanged_files,
        }
    }
}

/// Structured response returned by `vault_overview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VaultOverviewOutput {
    /// Executed overview mode.
    pub mode: VaultOverviewMode,
    /// Target vault name (present for single-vault modes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_name: Option<String>,
    /// Current vault Merkle root hash (present for single-vault modes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_hash: Option<String>,
    /// Directory tree entries (populated when `mode == "tree"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree: Option<Vec<TreeEntryDto>>,
    /// Total entries available before pagination (`mode == "tree"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_entries: Option<usize>,
    /// Next pagination cursor (`mode == "tree"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// Recently modified files (populated when `mode == "recent"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent: Option<Vec<RecentFileDto>>,
    /// Vault statistics (populated when `mode == "stats"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<VaultStatsDto>,
    /// Tag counts (populated when `mode == "tags"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<TagCountDto>>,
    /// Frontmatter property schema (populated when `mode == "properties"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub properties: Option<Vec<PropertySchemaEntryDto>>,
    /// Configured vaults (populated when `mode == "vaults"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vaults: Option<Vec<VaultInfoDto>>,
    /// Structural Merkle diff (populated when `mode == "changes"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<MerkleDiffReportDto>,
}

// ---------------------------------------------------------------------------
// 2. read_note
// ---------------------------------------------------------------------------

/// Projection view for `read_note`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReadNoteView {
    /// Full note content (capped at 200,000 characters).
    #[default]
    Full,
    /// Structural outline: title, frontmatter keys, headings, block IDs, task counts, tags, aliases.
    Outline,
    /// Parsed YAML frontmatter JSON and raw frontmatter text.
    Frontmatter,
    /// Specific heading section or `^block-id` extracted via `target_type` and `target`.
    Section,
    /// Inclusive 1-based line slice `[start_line..=end_line]`.
    Lines,
}

/// Target selector type when `read_note(view="section")`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SectionTargetType {
    /// Match a Markdown heading by title or `Parent::Child` qualified path.
    Heading,
    /// Match an Obsidian block anchor (`^block-id` or `block-id`).
    Block,
}

/// Input parameters for `read_note`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadNoteParams {
    /// Target vault name or ID (defaults to active vault).
    pub vault: Option<String>,
    /// Vault-relative path to a single note to read.
    pub path: Option<String>,
    /// Batch of up to 20 vault-relative note paths to read in one call.
    pub paths: Option<Vec<String>>,
    /// When true, resolve and read the configured daily note instead of `path`/`paths`.
    pub daily: Option<bool>,
    /// Date specifier for daily notes (`"today"`, `"yesterday"`, `"tomorrow"`, `"+Nd"`, `"-Nd"`, or `"YYYY-MM-DD"`).
    pub date: Option<String>,
    /// Projection view: `full` (default), `outline`, `frontmatter`, `section`, or `lines`.
    pub view: Option<ReadNoteView>,
    /// Section selector kind when `view == "section"` (`"heading"` or `"block"`).
    pub target_type: Option<SectionTargetType>,
    /// Heading title / qualified path or block ID when `view == "section"`.
    pub target: Option<String>,
    /// 1-based inclusive start line when `view == "lines"` (defaults to 1).
    pub start_line: Option<usize>,
    /// 1-based inclusive end line when `view == "lines"` (defaults to end of file).
    pub end_line: Option<usize>,
    /// When true, attach outgoing links and incoming backlinks from the vault graph.
    pub include_links: Option<bool>,
}

/// Heading outline entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HeadingDto {
    pub level: u8,
    pub title: String,
    pub qualified_path: String,
    pub start_line: usize,
    pub end_line: usize,
}

impl From<HeadingInfo> for HeadingDto {
    fn from(value: HeadingInfo) -> Self {
        Self {
            level: value.level,
            title: value.title,
            qualified_path: value.qualified_path,
            start_line: value.start_line,
            end_line: value.end_line,
        }
    }
}

/// Obsidian `^block-id` anchor entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BlockRefDto {
    pub id: String,
    pub line: usize,
    pub text: String,
}

impl From<BlockRefInfo> for BlockRefDto {
    fn from(value: BlockRefInfo) -> Self {
        Self {
            id: value.id,
            line: value.line,
            text: value.text,
        }
    }
}

/// Graph links attached to a note when `include_links == true`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NoteLinksDto {
    pub outlink_count: usize,
    pub backlink_count: usize,
    pub outlinks: Vec<GraphOutlinkDto>,
    pub backlinks: Vec<GraphBacklinkDto>,
}

/// Result payload for a single note read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReadNoteItemDto {
    /// Vault-relative path (normalized if read succeeded).
    pub rel_path: String,
    /// Short SHA-256 content hash for optimistic concurrency checks on writes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    /// File size in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Modification timestamp in nanoseconds since Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtime_ns: Option<i128>,
    /// Note or slice text (`full`, `section`, `lines` views).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// True if `full` view content was truncated at the character limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    /// 1-based inclusive start line (`section` and `lines` views).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<usize>,
    /// 1-based inclusive end line (`section` and `lines` views).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<usize>,
    /// Total number of lines in the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_lines: Option<usize>,
    /// Note title (`outline` view).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Parsed YAML frontmatter mapping (`frontmatter` view).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frontmatter: Option<BTreeMap<String, serde_json::Value>>,
    /// Raw YAML frontmatter string without `---` delimiters (`frontmatter` view).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_frontmatter: Option<String>,
    /// Sorted list of top-level frontmatter keys (`outline` view).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frontmatter_keys: Option<Vec<String>>,
    /// Headings with line spans (`outline` view).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headings: Option<Vec<HeadingDto>>,
    /// Block anchors (`outline` view).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocks: Option<Vec<BlockRefDto>>,
    /// Total Markdown checklist tasks (`outline` view).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_count: Option<usize>,
    /// Unchecked Markdown checklist tasks (`outline` view).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_task_count: Option<usize>,
    /// Completed Markdown checklist tasks (`outline` view).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_task_count: Option<usize>,
    /// Normalized tags (`outline` view).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    /// Note aliases (`outline` view).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aliases: Option<Vec<String>>,
    /// Outlinks and backlinks when `include_links == true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<NoteLinksDto>,
    /// Per-item error message in batch reads when reading this note failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Structured error code in batch reads when reading this note failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

/// Structured response returned by `read_note`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReadNoteOutput {
    /// Applied projection view.
    pub view: ReadNoteView,
    /// Current vault Merkle root hash.
    pub vault_hash: String,
    /// Note read results (1 item for single `path`/`daily`, up to 20 for `paths`).
    pub notes: Vec<ReadNoteItemDto>,
    /// Number of items in `notes` that reported a per-item error.
    pub error_count: usize,
}

// ---------------------------------------------------------------------------
// 3. search_vault
// ---------------------------------------------------------------------------

/// Search execution mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SearchModeDto {
    /// Reciprocal Rank Fusion over BM25F, vector similarity (when enabled), and Personalized PageRank (default).
    #[default]
    Hybrid,
    /// Field-weighted BM25F lexical search.
    Bm25,
    /// Local static embedding vector similarity search.
    Semantic,
    /// Case-insensitive exact substring search accelerated by blocked trigram Bloom filters.
    Exact,
    /// Linear-time regular expression search accelerated by trigram Bloom filters.
    Regex,
}

impl From<SearchModeDto> for SearchMode {
    fn from(value: SearchModeDto) -> Self {
        match value {
            SearchModeDto::Hybrid => Self::Hybrid,
            SearchModeDto::Bm25 => Self::Bm25,
            SearchModeDto::Semantic => Self::Semantic,
            SearchModeDto::Exact => Self::Exact,
            SearchModeDto::Regex => Self::Regex,
        }
    }
}

/// Task completion filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskFilterDto {
    /// Match documents containing at least one open task `- [ ]`.
    Open,
    /// Match documents containing at least one completed task `- [x]`.
    Completed,
}

impl From<TaskFilterDto> for TaskFilter {
    fn from(value: TaskFilterDto) -> Self {
        match value {
            TaskFilterDto::Open => Self::Open,
            TaskFilterDto::Completed => Self::Completed,
        }
    }
}

/// Input parameters for `search_vault`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchVaultParams {
    /// Target vault name or ID (defaults to active vault).
    pub vault: Option<String>,
    /// Search query string (may be empty in `hybrid`/`bm25` modes when filters are specified).
    pub query: String,
    /// Search mode: `hybrid` (default), `bm25`, `semantic`, `exact`, or `regex`.
    pub mode: Option<SearchModeDto>,
    /// Restrict results to notes inside this vault-relative folder.
    pub folder: Option<String>,
    /// Require all listed tags (leading `#` optional).
    pub tags: Option<Vec<String>>,
    /// Require matching frontmatter property key-value pairs (supports dotted paths).
    pub frontmatter: Option<BTreeMap<String, serde_json::Value>>,
    /// Filter by document type (`markdown`, `excalidraw`, `canvas`, or `base`).
    pub doc_type: Option<DocKindDto>,
    /// Filter by Markdown task state (`open` or `completed`).
    pub tasks: Option<TaskFilterDto>,
    /// Restrict to files modified at or after this nanosecond Unix timestamp.
    pub modified_after: Option<i128>,
    /// Restrict to files modified at or before this nanosecond Unix timestamp.
    pub modified_before: Option<i128>,
    /// Maximum hits per page (default 20, clamped 1..=100).
    pub limit: Option<usize>,
    /// Pagination cursor returned by a previous `search_vault` response.
    pub cursor: Option<String>,
    /// Maximum matched line numbers per file in `exact`/`regex` modes (default 5).
    pub max_matches_per_file: Option<usize>,
    /// Whether to include text snippets in results (default `true`).
    pub include_snippets: Option<bool>,
}

/// Single ranked search hit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SearchHitDto {
    pub rel_path: String,
    pub doc_kind: DocKindDto,
    pub title: String,
    pub score: f32,
    pub heading_path: String,
    pub snippet: String,
    pub tags: Vec<String>,
    pub matched_lines: Vec<usize>,
}

impl From<SearchHit> for SearchHitDto {
    fn from(value: SearchHit) -> Self {
        Self {
            rel_path: value.rel_path,
            doc_kind: value.doc_kind.into(),
            title: value.title,
            score: value.score,
            heading_path: value.heading_path,
            snippet: value.snippet,
            tags: value.tags,
            matched_lines: value.matched_lines,
        }
    }
}

/// Structured response returned by `search_vault`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SearchVaultOutput {
    pub hits: Vec<SearchHitDto>,
    pub total_candidates: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub pruned_by_bloom: usize,
    pub used_semantic: bool,
    pub vault_hash: String,
}

impl From<SearchResponse> for SearchVaultOutput {
    fn from(value: SearchResponse) -> Self {
        Self {
            hits: value.hits.into_iter().map(Into::into).collect(),
            total_candidates: value.total_candidates,
            next_cursor: value.next_cursor,
            pruned_by_bloom: value.pruned_by_bloom,
            used_semantic: value.used_semantic,
            vault_hash: value.vault_hash,
        }
    }
}

// ---------------------------------------------------------------------------
// 4. query_graph
// ---------------------------------------------------------------------------

/// Knowledge graph query type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GraphQueryType {
    /// Incoming links pointing to `path`.
    Backlinks,
    /// Outgoing links from `path` (grouped by source as well as flat).
    Outlinks,
    /// K-hop undirected neighborhood subgraph around `path`.
    Neighborhood,
    /// Documents with zero incoming and zero outgoing resolved links.
    Orphans,
    /// Highest-degree hub documents in the vault.
    Hubs,
    /// Broken/unresolved wikilinks across the vault.
    Unresolved,
    /// Shortest undirected path between `path` and `to`.
    ShortestPath,
}

/// Input parameters for `query_graph`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueryGraphParams {
    /// Target vault name or ID (defaults to active vault).
    pub vault: Option<String>,
    /// Graph query type: `backlinks`, `outlinks`, `neighborhood`, `orphans`, `hubs`, `unresolved`, or `shortest_path`.
    pub query: GraphQueryType,
    /// Source/center document path (required for `backlinks`, `outlinks`, `neighborhood`, and `shortest_path`).
    pub path: Option<String>,
    /// Destination document path (required for `shortest_path`).
    pub to: Option<String>,
    /// Traversal radius for `neighborhood` (1..=3, default 1).
    pub hops: Option<usize>,
    /// Maximum results to return (default 50, clamped 1..=500).
    pub limit: Option<usize>,
}

/// Incoming link pointing to a document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GraphBacklinkDto {
    pub source_path: String,
    pub source_kind: DocKindDto,
    pub line: usize,
    pub context: String,
    pub is_embed: bool,
    pub source: LinkSourceDto,
}

impl From<GraphBacklink> for GraphBacklinkDto {
    fn from(value: GraphBacklink) -> Self {
        Self {
            source_path: value.source_path,
            source_kind: value.source_kind.into(),
            line: value.line,
            context: value.context,
            is_embed: value.is_embed,
            source: value.source.into(),
        }
    }
}

/// Outgoing link originating from a document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GraphOutlinkDto {
    pub raw_target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
    pub is_embed: bool,
    pub line: usize,
    pub context: String,
    pub source: LinkSourceDto,
}

impl From<GraphOutlink> for GraphOutlinkDto {
    fn from(value: GraphOutlink) -> Self {
        Self {
            raw_target: value.raw_target,
            resolved_path: value.resolved_path,
            subpath: value.subpath,
            is_embed: value.is_embed,
            line: value.line,
            context: value.context,
            source: value.source.into(),
        }
    }
}

/// Node in a k-hop neighborhood subgraph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NeighborNodeDto {
    pub rel_path: String,
    pub hop: usize,
    pub in_degree: usize,
    pub out_degree: usize,
}

impl From<NeighborNode> for NeighborNodeDto {
    fn from(value: NeighborNode) -> Self {
        Self {
            rel_path: value.rel_path,
            hop: value.hop,
            in_degree: value.in_degree,
            out_degree: value.out_degree,
        }
    }
}

/// Directed edge in a k-hop neighborhood subgraph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NeighborEdgeDto {
    pub from: String,
    pub to: String,
    pub source: LinkSourceDto,
}

impl From<NeighborEdge> for NeighborEdgeDto {
    fn from(value: NeighborEdge) -> Self {
        Self {
            from: value.from,
            to: value.to,
            source: value.source.into(),
        }
    }
}

/// K-hop neighborhood subgraph around a center document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GraphNeighborhoodDto {
    pub center: String,
    pub nodes: Vec<NeighborNodeDto>,
    pub edges: Vec<NeighborEdgeDto>,
}

impl From<GraphNeighborhood> for GraphNeighborhoodDto {
    fn from(value: GraphNeighborhood) -> Self {
        Self {
            center: value.center,
            nodes: value.nodes.into_iter().map(Into::into).collect(),
            edges: value.edges.into_iter().map(Into::into).collect(),
        }
    }
}

/// Hub degree summary entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HubEntryDto {
    pub rel_path: String,
    pub in_degree: usize,
    pub out_degree: usize,
    pub total_degree: usize,
}

impl From<HubEntry> for HubEntryDto {
    fn from(value: HubEntry) -> Self {
        Self {
            rel_path: value.rel_path,
            in_degree: value.in_degree,
            out_degree: value.out_degree,
            total_degree: value.total_degree,
        }
    }
}

/// Unresolved outgoing link entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UnresolvedLinkDto {
    pub source_path: String,
    pub target: String,
    pub line: usize,
    pub source: LinkSourceDto,
}

impl From<UnresolvedLink> for UnresolvedLinkDto {
    fn from(value: UnresolvedLink) -> Self {
        Self {
            source_path: value.source_path,
            target: value.target,
            line: value.line,
            source: value.source.into(),
        }
    }
}

/// Structured response returned by `query_graph`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct QueryGraphOutput {
    /// Executed graph query type.
    pub query: GraphQueryType,
    /// Current vault Merkle root hash.
    pub vault_hash: String,
    /// Total matching items before `limit` truncation (when applicable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_count: Option<usize>,
    /// Incoming backlinks (`query == "backlinks"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backlinks: Option<Vec<GraphBacklinkDto>>,
    /// Outgoing links (`query == "outlinks"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outlinks: Option<Vec<GraphOutlinkDto>>,
    /// Outgoing links grouped by source origin (`body`, `frontmatter:<field>`, `excalidraw`, `canvas`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outlinks_by_source: Option<BTreeMap<String, Vec<GraphOutlinkDto>>>,
    /// K-hop neighborhood subgraph (`query == "neighborhood"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub neighborhood: Option<GraphNeighborhoodDto>,
    /// Orphan document paths (`query == "orphans"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orphans: Option<Vec<String>>,
    /// Hub documents ordered by total degree (`query == "hubs"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hubs: Option<Vec<HubEntryDto>>,
    /// Unresolved links across the vault (`query == "unresolved"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unresolved: Option<Vec<UnresolvedLinkDto>>,
    /// Shortest path sequence from `path` to `to` (`query == "shortest_path"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortest_path: Option<Vec<String>>,
    /// Whether a path exists between `path` and `to` (`query == "shortest_path"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_found: Option<bool>,
}

// ---------------------------------------------------------------------------
// 5. inspect_visual
// ---------------------------------------------------------------------------

/// Input parameters for `inspect_visual`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InspectVisualParams {
    /// Target vault name or ID (defaults to active vault).
    pub vault: Option<String>,
    /// Vault-relative path to an `.excalidraw.md`, `.excalidraw`, or image (`.png`, `.jpg`, `.jpeg`, `.webp`, `.gif`, `.svg`) file.
    pub path: String,
    /// Whether to include a PNG image content block (`false` default for Excalidraw; `true` default for standalone images).
    pub include_image: Option<bool>,
    /// Optional Excalidraw frame name or ID to zoom into when rendering an image.
    pub frame: Option<String>,
    /// Maximum longest image edge in pixels (default 1568, clamped 200..=2048).
    pub max_px: Option<u32>,
}

/// Kind of visual asset inspected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VisualKindDto {
    Excalidraw,
    Image,
}

/// Excalidraw semantic frame grouping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SemanticFrameDto {
    pub id: String,
    pub name: String,
    pub member_ids: Vec<String>,
}

impl From<SemanticFrame> for SemanticFrameDto {
    fn from(value: SemanticFrame) -> Self {
        Self {
            id: value.id,
            name: value.name,
            member_ids: value.member_ids,
        }
    }
}

/// Excalidraw semantic node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SemanticNodeDto {
    pub id: String,
    pub kind: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_id: Option<String>,
    pub group_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedded_file: Option<String>,
    pub label_inferred: bool,
}

impl From<SemanticNode> for SemanticNodeDto {
    fn from(value: SemanticNode) -> Self {
        Self {
            id: value.id,
            kind: value.kind,
            label: value.label,
            frame_id: value.frame_id,
            group_ids: value.group_ids,
            link: value.link,
            embedded_file: value.embedded_file,
            label_inferred: value.label_inferred,
        }
    }
}

/// Direction of an Excalidraw connector edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EdgeDirectionDto {
    Forward,
    Backward,
    Bidirectional,
    Undirected,
}

impl From<EdgeDirection> for EdgeDirectionDto {
    fn from(value: EdgeDirection) -> Self {
        match value {
            EdgeDirection::Forward => Self::Forward,
            EdgeDirection::Backward => Self::Backward,
            EdgeDirection::Bidirectional => Self::Bidirectional,
            EdgeDirection::Undirected => Self::Undirected,
        }
    }
}

/// Excalidraw semantic edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SemanticEdgeDto {
    pub id: String,
    pub from: String,
    pub to: String,
    pub direction: EdgeDirectionDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub inferred: bool,
}

impl From<SemanticEdge> for SemanticEdgeDto {
    fn from(value: SemanticEdge) -> Self {
        Self {
            id: value.id,
            from: value.from,
            to: value.to,
            direction: value.direction.into(),
            label: value.label,
            inferred: value.inferred,
        }
    }
}

/// Standalone text element in an Excalidraw diagram.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SemanticTextDto {
    pub id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

impl From<SemanticText> for SemanticTextDto {
    fn from(value: SemanticText) -> Self {
        Self {
            id: value.id,
            text: value.text,
            frame_id: value.frame_id,
            link: value.link,
        }
    }
}

/// Structured response returned by `inspect_visual`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InspectVisualOutput {
    pub rel_path: String,
    pub kind: VisualKindDto,
    pub content_hash: String,
    pub vault_hash: String,
    /// True when a PNG image content block is attached to this response.
    pub image_included: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<Vec<SemanticFrameDto>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nodes: Option<Vec<SemanticNodeDto>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edges: Option<Vec<SemanticEdgeDto>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standalone_text: Option<Vec<SemanticTextDto>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_links: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mermaid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back_of_note: Option<String>,
    /// Vault paths of notes that embed or link to this visual asset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedded_by: Option<Vec<String>>,
    /// File size in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

// ---------------------------------------------------------------------------
// 6. read_canvas
// ---------------------------------------------------------------------------

/// Input parameters for `read_canvas`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadCanvasParams {
    /// Target vault name or ID (defaults to active vault).
    pub vault: Option<String>,
    /// Vault-relative path to a `.canvas` file.
    pub path: String,
    /// Include `(x, y, width, height)` bounding-box layout coordinates (default `false`).
    pub include_layout: Option<bool>,
}

/// Edge attachment side on a Canvas node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum CanvasSideDto {
    Top,
    Right,
    Bottom,
    Left,
}

impl From<CanvasSide> for CanvasSideDto {
    fn from(value: CanvasSide) -> Self {
        match value {
            CanvasSide::Top => Self::Top,
            CanvasSide::Right => Self::Right,
            CanvasSide::Bottom => Self::Bottom,
            CanvasSide::Left => Self::Left,
        }
    }
}

/// Bounding-box coordinates for a Canvas node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CanvasLayoutDto {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl From<CanvasLayout> for CanvasLayoutDto {
    fn from(value: CanvasLayout) -> Self {
        Self {
            x: value.x,
            y: value.y,
            width: value.width,
            height: value.height,
        }
    }
}

/// Compact semantic node in a JSON Canvas document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SemanticCanvasNodeDto {
    pub id: String,
    #[serde(rename = "type")]
    pub node_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<CanvasLayoutDto>,
}

impl From<SemanticCanvasNode> for SemanticCanvasNodeDto {
    fn from(value: SemanticCanvasNode) -> Self {
        Self {
            id: value.id,
            node_type: value.node_type.as_str().to_string(),
            text: value.text,
            file: value.file,
            subpath: value.subpath,
            url: value.url,
            label: value.label,
            color: value.color,
            group_id: value.group_id,
            layout: value.layout.map(Into::into),
        }
    }
}

/// Compact semantic edge in a JSON Canvas document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SemanticCanvasEdgeDto {
    pub id: String,
    pub from: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_side: Option<CanvasSideDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_side: Option<CanvasSideDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

impl From<SemanticCanvasEdge> for SemanticCanvasEdgeDto {
    fn from(value: SemanticCanvasEdge) -> Self {
        Self {
            id: value.id,
            from: value.from,
            to: value.to,
            from_side: value.from_side.map(Into::into),
            to_side: value.to_side.map(Into::into),
            label: value.label,
            color: value.color,
        }
    }
}

/// Structured response returned by `read_canvas`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReadCanvasOutput {
    pub rel_path: String,
    pub content_hash: String,
    pub vault_hash: String,
    pub node_count: usize,
    pub edge_count: usize,
    pub nodes: Vec<SemanticCanvasNodeDto>,
    pub edges: Vec<SemanticCanvasEdgeDto>,
    pub referenced_files: Vec<String>,
}

impl ReadCanvasOutput {
    /// Constructs a `ReadCanvasOutput` from parsed semantic canvas data.
    #[must_use]
    pub fn from_semantic(
        rel_path: String,
        content_hash: String,
        vault_hash: String,
        semantic: SemanticCanvas,
    ) -> Self {
        let node_count = semantic.nodes.len();
        let edge_count = semantic.edges.len();
        Self {
            rel_path,
            content_hash,
            vault_hash,
            node_count,
            edge_count,
            nodes: semantic.nodes.into_iter().map(Into::into).collect(),
            edges: semantic.edges.into_iter().map(Into::into).collect(),
            referenced_files: semantic.referenced_files,
        }
    }
}

// ---------------------------------------------------------------------------
// 7. query_base
// ---------------------------------------------------------------------------

/// Input parameters for `query_base`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueryBaseParams {
    /// Target vault name or ID (defaults to active vault).
    pub vault: Option<String>,
    /// Vault-relative path to an Obsidian `.base` file.
    pub path: String,
    /// Optional view name inside the `.base` file (defaults to the first defined view).
    pub view: Option<String>,
    /// Maximum rows to return (default 50, clamped 1..=500).
    pub limit: Option<usize>,
    /// Row offset for pagination (default 0).
    pub offset: Option<usize>,
}

/// Projected row returned by `query_base`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BaseQueryRowDto {
    pub rel_path: String,
    pub values: BTreeMap<String, serde_json::Value>,
}

impl From<BaseQueryRow> for BaseQueryRowDto {
    fn from(value: BaseQueryRow) -> Self {
        Self {
            rel_path: value.rel_path,
            values: value.values,
        }
    }
}

/// Structured response returned by `query_base`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct QueryBaseOutput {
    pub rel_path: String,
    pub content_hash: String,
    pub vault_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_name: Option<String>,
    pub available_views: Vec<String>,
    pub total_matches: usize,
    pub columns: Vec<String>,
    pub rows: Vec<BaseQueryRowDto>,
}

// ---------------------------------------------------------------------------
// 8. create_note
// ---------------------------------------------------------------------------

/// Input parameters for `create_note`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateNoteParams {
    /// Target vault name or ID (defaults to active vault).
    pub vault: Option<String>,
    /// Vault-relative path for the new note (required unless `daily` is `true`).
    pub path: Option<String>,
    /// When true, resolve and create the configured daily note instead of using `path`.
    pub daily: Option<bool>,
    /// Date specifier for daily notes (`"today"`, `"yesterday"`, `"tomorrow"`, `"+Nd"`, `"-Nd"`, or `"YYYY-MM-DD"`).
    pub date: Option<String>,
    /// Initial Markdown body content (defaults to `""`).
    pub content: Option<String>,
    /// Optional YAML frontmatter key-value pairs to set on the created note.
    pub frontmatter: Option<BTreeMap<String, serde_json::Value>>,
    /// Optional vault-relative path to a template note (`{{date}}`, `{{time}}`, and `{{title}}` are substituted).
    pub template: Option<String>,
    /// Allow overwriting an existing file (default `false`; requires `expected_hash` when file exists).
    pub overwrite: Option<bool>,
    /// Expected short SHA-256 content hash from `read_note` when overwriting an existing file.
    pub expected_hash: Option<String>,
}

/// Structured response returned by `create_note`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CreateNoteOutput {
    /// Normalized vault-relative path of the created or overwritten note.
    pub rel_path: String,
    /// Short SHA-256 hash of the written file contents.
    pub content_hash: String,
    /// Updated vault Merkle root hash after index refresh.
    pub vault_hash: String,
    /// File size in bytes.
    pub size: u64,
    /// `true` if a new file was created; `false` if an existing file was overwritten.
    pub created: bool,
}

// ---------------------------------------------------------------------------
// 9. edit_note
// ---------------------------------------------------------------------------

/// Editing mode for `edit_note`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditNoteMode {
    /// Replace an exact string or bounded regex match.
    Replace,
    /// Patch a Markdown heading section or `^block-id` anchor.
    PatchSection,
    /// Append content to the end of the note.
    Append,
    /// Prepend content to the note body (after YAML frontmatter if present).
    Prepend,
}

/// Mutation operation applied to a Markdown section or block anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SectionOpDto {
    /// Append content to the end of the section or block.
    Append,
    /// Prepend content to the start of the section or block.
    Prepend,
    /// Replace the body of the section or the block text.
    Replace,
}

impl From<SectionOpDto> for SectionOp {
    fn from(value: SectionOpDto) -> Self {
        match value {
            SectionOpDto::Append => Self::Append,
            SectionOpDto::Prepend => Self::Prepend,
            SectionOpDto::Replace => Self::Replace,
        }
    }
}

/// Input parameters for `edit_note`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditNoteParams {
    /// Target vault name or ID (defaults to active vault).
    pub vault: Option<String>,
    /// Vault-relative path to the note (required unless `daily` is `true`).
    pub path: Option<String>,
    /// When true, resolve and edit the configured daily note instead of using `path`.
    pub daily: Option<bool>,
    /// Date specifier for daily notes (`"today"`, `"yesterday"`, `"tomorrow"`, `"+Nd"`, `"-Nd"`, or `"YYYY-MM-DD"`).
    pub date: Option<String>,
    /// Edit mode: `replace`, `patch_section`, `append`, or `prepend`.
    pub mode: EditNoteMode,
    /// Target text or regex pattern to match (`mode == "replace"`).
    pub old_string: Option<String>,
    /// Replacement text (`mode == "replace"`).
    pub new_string: Option<String>,
    /// Replace all matches instead of requiring a unique match (`mode == "replace"`, default `false`).
    pub replace_all: Option<bool>,
    /// Interpret `old_string` as a bounded linear-time Rust regex (`mode == "replace"`, default `false`).
    pub is_regex: Option<bool>,
    /// Allow `replace` mode to match inside YAML frontmatter (default `false`, edits body only).
    pub include_frontmatter: Option<bool>,
    /// Target selector kind for `mode == "patch_section"` (`"heading"` or `"block"`).
    pub target_type: Option<SectionTargetType>,
    /// Heading title / `Parent::Child` path or `^block-id` for `mode == "patch_section"`.
    pub target: Option<String>,
    /// Section patch operation (`append`, `prepend`, or `replace`) for `mode == "patch_section"`.
    pub operation: Option<SectionOpDto>,
    /// Content to insert or replace (`patch_section`, `append`, and `prepend` modes).
    pub content: Option<String>,
    /// Expected short SHA-256 content hash from `read_note` for optimistic concurrency control.
    pub expected_hash: Option<String>,
}

/// Structured response returned by `edit_note`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EditNoteOutput {
    /// Normalized vault-relative path of the edited note.
    pub rel_path: String,
    /// Executed edit mode.
    pub mode: EditNoteMode,
    /// Short SHA-256 hash of the updated file contents.
    pub content_hash: String,
    /// Updated vault Merkle root hash after index refresh.
    pub vault_hash: String,
    /// Updated file size in bytes.
    pub size: u64,
    /// Number of replacements applied (`mode == "replace"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacements: Option<usize>,
}

// ---------------------------------------------------------------------------
// 10. update_frontmatter
// ---------------------------------------------------------------------------

/// Input parameters for `update_frontmatter`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateFrontmatterParams {
    /// Target vault name or ID (defaults to active vault).
    pub vault: Option<String>,
    /// Vault-relative path to the Markdown note.
    pub path: String,
    /// Frontmatter properties to set or overwrite.
    pub set: Option<BTreeMap<String, serde_json::Value>>,
    /// Top-level frontmatter keys to remove.
    pub delete: Option<Vec<String>>,
    /// Tags to add to frontmatter `tags` (leading `#` optional; normalized).
    pub add_tags: Option<Vec<String>>,
    /// Tags to remove from frontmatter `tags`.
    pub remove_tags: Option<Vec<String>>,
    /// Aliases to add to frontmatter `aliases`.
    pub add_aliases: Option<Vec<String>>,
    /// Aliases to remove from frontmatter `aliases`.
    pub remove_aliases: Option<Vec<String>>,
    /// Expected short SHA-256 content hash from `read_note` for optimistic concurrency control.
    pub expected_hash: Option<String>,
}

/// Structured response returned by `update_frontmatter`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UpdateFrontmatterOutput {
    /// Normalized vault-relative path of the note.
    pub rel_path: String,
    /// Short SHA-256 hash of the updated file contents.
    pub content_hash: String,
    /// Updated vault Merkle root hash after index refresh.
    pub vault_hash: String,
    /// Resulting parsed YAML frontmatter mapping.
    pub frontmatter: BTreeMap<String, serde_json::Value>,
    /// Resulting normalized frontmatter tags.
    pub tags: Vec<String>,
    /// Resulting frontmatter aliases.
    pub aliases: Vec<String>,
}

// ---------------------------------------------------------------------------
// 11. move_note
// ---------------------------------------------------------------------------

/// Input parameters for `move_note`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MoveNoteParams {
    /// Target vault name or ID (defaults to active vault).
    pub vault: Option<String>,
    /// Current vault-relative path of the note or asset to move/rename.
    pub from_path: String,
    /// Destination vault-relative path.
    pub to_path: String,
    /// Overwrite `to_path` if it already exists (default `false`).
    pub overwrite: Option<bool>,
    /// Rewrite incoming links across Markdown, Excalidraw, and Canvas files (default `true`).
    pub update_links: Option<bool>,
    /// Preview the move and affected link rewrites without modifying disk (default `false`).
    pub dry_run: Option<bool>,
    /// Expected short SHA-256 content hash of `from_path` for optimistic concurrency control.
    pub expected_hash: Option<String>,
}

/// Summary of link rewrites applied (or previewed) in a referencing file during `move_note`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct UpdatedLinkFileDto {
    /// Vault-relative path of the referencing file.
    pub rel_path: String,
    /// Number of links updated inside this file.
    pub links_updated: usize,
}

/// Structured response returned by `move_note`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MoveNoteOutput {
    /// Normalized source vault-relative path.
    pub from_path: String,
    /// Normalized destination vault-relative path.
    pub to_path: String,
    /// True if executed as a non-mutating preview (`dry_run: true`).
    pub dry_run: bool,
    /// Referencing files whose incoming links were rewritten (or would be rewritten in `dry_run`).
    pub updated_files: Vec<UpdatedLinkFileDto>,
    /// Total number of individual links rewritten across all referencing files.
    pub total_links_updated: usize,
    /// Short SHA-256 content hash of the moved file.
    pub content_hash: String,
    /// Vault Merkle root hash after the operation.
    pub vault_hash: String,
}

// ---------------------------------------------------------------------------
// 12. delete_note
// ---------------------------------------------------------------------------

/// Input parameters for `delete_note`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteNoteParams {
    /// Target vault name or ID (defaults to active vault).
    pub vault: Option<String>,
    /// Vault-relative path of the file or empty directory to delete.
    pub path: String,
    /// Permanently remove the file instead of moving it to `.trash/` (default `false`; requires vault policy opt-in and `confirm_path`).
    pub permanent: Option<bool>,
    /// Exact confirmation matching `path` required when `permanent == true`.
    pub confirm_path: Option<String>,
    /// Expected short SHA-256 content hash from `read_note` for optimistic concurrency control (files only).
    pub expected_hash: Option<String>,
    /// When `true`, also remove any parent folders that become empty after deleting the target (default `false`).
    pub cleanup_empty_parents: Option<bool>,
}

/// Structured response returned by `delete_note`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeleteNoteOutput {
    /// Normalized vault-relative path of the deleted file or empty directory.
    pub rel_path: String,
    /// Destination path inside `.trash/` when soft-deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trashed_to: Option<String>,
    /// `true` if permanently removed (or empty directory removed); `false` if moved to `.trash/`.
    pub permanent: bool,
    /// Any empty parent directories automatically removed when `cleanup_empty_parents` is `true`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_empty_dirs: Vec<String>,
    /// Updated vault Merkle root hash after index refresh.
    pub vault_hash: String,
}

// ---------------------------------------------------------------------------
// 13. edit_excalidraw
// ---------------------------------------------------------------------------

/// Action mode for `edit_excalidraw`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExcalidrawEditAction {
    /// Create a new `.excalidraw.md` diagram from declarative frames, nodes, and edges.
    Create,
    /// Patch an existing `.excalidraw.md` diagram using incremental operations.
    Patch,
}

/// Declarative node specification for creating an Excalidraw diagram.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExcalidrawNodeSpecDto {
    /// Optional stable element ID (auto-generated when omitted).
    pub id: Option<String>,
    /// Excalidraw shape kind (`"rectangle"`, `"ellipse"`, or `"diamond"`; defaults to `"rectangle"`).
    pub kind: Option<String>,
    /// Visible label text inside the shape.
    pub label: String,
    /// Optional frame name or ID containing this node.
    pub frame: Option<String>,
    /// Optional Obsidian wikilink or URL attached to the node (e.g. `"[[Note]]"`).
    pub link: Option<String>,
    /// Optional stroke color hex string (e.g. `"#2563eb"`).
    pub color: Option<String>,
}

impl From<ExcalidrawNodeSpecDto> for ExcalidrawNodeSpec {
    fn from(value: ExcalidrawNodeSpecDto) -> Self {
        Self {
            id: value.id,
            kind: value.kind.unwrap_or_else(|| "rectangle".to_string()),
            label: value.label,
            frame: value.frame,
            link: value.link,
            color: value.color,
        }
    }
}

/// Declarative edge specification for creating an Excalidraw diagram.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExcalidrawEdgeSpecDto {
    /// Source node ID or unique label.
    pub from: String,
    /// Target node ID or unique label.
    pub to: String,
    /// Optional label displayed on the connector arrow.
    pub label: Option<String>,
    /// Draw arrowheads on both ends when `true` (default `false`).
    pub bidirectional: Option<bool>,
}

impl From<ExcalidrawEdgeSpecDto> for ExcalidrawEdgeSpec {
    fn from(value: ExcalidrawEdgeSpecDto) -> Self {
        Self {
            from: value.from,
            to: value.to,
            label: value.label,
            bidirectional: value.bidirectional,
        }
    }
}

/// Incremental patch operation applied to an existing `.excalidraw.md` diagram.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExcalidrawPatchOpDto {
    /// Add a new frame container to the scene.
    AddFrame {
        /// Display name of the frame.
        name: String,
    },
    /// Add a new labeled shape node to the scene.
    AddNode {
        /// Optional stable element ID (auto-generated when omitted).
        id: Option<String>,
        /// Shape kind (`"rectangle"`, `"ellipse"`, `"diamond"`; defaults to `"rectangle"`).
        kind: Option<String>,
        /// Visible label text inside the shape.
        label: String,
        /// Optional frame name or ID containing this node.
        frame: Option<String>,
        /// Optional Obsidian wikilink or URL attached to the node.
        link: Option<String>,
        /// Optional stroke color hex string.
        color: Option<String>,
    },
    /// Update the label of an existing frame, shape, arrow, or text element.
    UpdateLabel {
        /// Element ID or unique existing label/frame name.
        target: String,
        /// Replacement label text.
        new_label: String,
    },
    /// Add a connector arrow between two existing nodes.
    AddEdge {
        /// Source node ID or unique label.
        from: String,
        /// Target node ID or unique label.
        to: String,
        /// Optional arrow label.
        label: Option<String>,
        /// Draw arrowheads on both ends when `true`.
        bidirectional: Option<bool>,
    },
    /// Soft-delete an element (cascading to bound text and connected arrows).
    DeleteElement {
        /// Element ID or unique existing label/frame name.
        target: String,
    },
}

impl From<ExcalidrawPatchOpDto> for ExcalidrawPatchOp {
    fn from(value: ExcalidrawPatchOpDto) -> Self {
        match value {
            ExcalidrawPatchOpDto::AddFrame { name } => Self::AddFrame { name },
            ExcalidrawPatchOpDto::AddNode {
                id,
                kind,
                label,
                frame,
                link,
                color,
            } => Self::AddNode(ExcalidrawNodeSpec {
                id,
                kind: kind.unwrap_or_else(|| "rectangle".to_string()),
                label,
                frame,
                link,
                color,
            }),
            ExcalidrawPatchOpDto::UpdateLabel { target, new_label } => {
                Self::UpdateLabel { target, new_label }
            }
            ExcalidrawPatchOpDto::AddEdge {
                from,
                to,
                label,
                bidirectional,
            } => Self::AddEdge(ExcalidrawEdgeSpec {
                from,
                to,
                label,
                bidirectional,
            }),
            ExcalidrawPatchOpDto::DeleteElement { target } => Self::DeleteElement { target },
        }
    }
}

/// Input parameters for `edit_excalidraw`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditExcalidrawParams {
    /// Target vault name or ID (defaults to active vault).
    pub vault: Option<String>,
    /// Vault-relative path ending in `.excalidraw.md`.
    pub path: String,
    /// Action to perform: `create` or `patch`.
    pub action: ExcalidrawEditAction,
    /// Diagram title stored in Excalidraw `appState.name` (`action == "create"`).
    pub title: Option<String>,
    /// Frame names to create (`action == "create"`).
    pub frames: Option<Vec<String>>,
    /// Declarative nodes to create (`action == "create"`).
    pub nodes: Option<Vec<ExcalidrawNodeSpecDto>>,
    /// Declarative edges to create (`action == "create"`).
    pub edges: Option<Vec<ExcalidrawEdgeSpecDto>>,
    /// Incremental patch operations (`action == "patch"`).
    pub ops: Option<Vec<ExcalidrawPatchOpDto>>,
    /// Optional Markdown notes displayed on the back of the Excalidraw note.
    pub back_of_note: Option<String>,
    /// Store scene JSON as LZ-String `compressed-json` when creating (default `true`).
    pub compress: Option<bool>,
    /// Expected short SHA-256 content hash for optimistic concurrency control (or overwriting during `create`).
    pub expected_hash: Option<String>,
}

/// Structured response returned by `edit_excalidraw`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EditExcalidrawOutput {
    /// Normalized vault-relative path of the `.excalidraw.md` file.
    pub rel_path: String,
    /// Short SHA-256 hash of the written file contents.
    pub content_hash: String,
    /// Updated vault Merkle root hash after index refresh.
    pub vault_hash: String,
    /// Number of active shape nodes in the diagram.
    pub node_count: usize,
    /// Number of active semantic edges in the diagram.
    pub edge_count: usize,
    /// Number of active frames in the diagram.
    pub frame_count: usize,
}

// ---------------------------------------------------------------------------
// 14. edit_canvas
// ---------------------------------------------------------------------------

/// Node kind for JSON Canvas mutations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum CanvasNodeTypeDto {
    /// Freeform Markdown text card.
    Text,
    /// Reference to a file inside the vault.
    File,
    /// External URL link card.
    Link,
    /// Visual group container.
    Group,
}

impl From<CanvasNodeTypeDto> for CanvasNodeType {
    fn from(value: CanvasNodeTypeDto) -> Self {
        match value {
            CanvasNodeTypeDto::Text => Self::Text,
            CanvasNodeTypeDto::File => Self::File,
            CanvasNodeTypeDto::Link => Self::Link,
            CanvasNodeTypeDto::Group => Self::Group,
        }
    }
}

impl From<CanvasSideDto> for CanvasSide {
    fn from(value: CanvasSideDto) -> Self {
        match value {
            CanvasSideDto::Top => Self::Top,
            CanvasSideDto::Right => Self::Right,
            CanvasSideDto::Bottom => Self::Bottom,
            CanvasSideDto::Left => Self::Left,
        }
    }
}

/// Declarative mutation operation for a `.canvas` document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum CanvasOpDto {
    /// Initialize a new empty canvas (must be the first operation on a non-existent or empty canvas).
    Create,
    /// Add a node with automatic non-overlapping layout coordinates.
    AddNode {
        /// Optional explicit node ID (deterministic hash ID generated when omitted).
        id: Option<String>,
        /// Node kind (`text`, `file`, `link`, or `group`).
        kind: CanvasNodeTypeDto,
        /// Text content (for `text`), vault-relative file path (for `file`), URL (for `link`), or label (for `group`).
        text_or_file_or_url: String,
        /// Optional label (primarily for `group` nodes).
        label: Option<String>,
        /// Optional Canvas preset color (`"1"`..`"6"`) or hex color.
        color: Option<String>,
        /// Optional ID of an existing `group` node to place this node inside.
        group: Option<String>,
    },
    /// Add a directed edge between two existing nodes.
    AddEdge {
        /// Source node ID.
        from: String,
        /// Target node ID.
        to: String,
        /// Optional edge label.
        label: Option<String>,
        /// Optional source attachment side (`top`, `right`, `bottom`, `left`).
        from_side: Option<CanvasSideDto>,
        /// Optional target attachment side (`top`, `right`, `bottom`, `left`).
        to_side: Option<CanvasSideDto>,
    },
    /// Update an existing node's content/label or color.
    UpdateNode {
        /// Target node ID.
        id: String,
        /// Updated text, file path, URL, or group label depending on node kind.
        text_or_label: Option<String>,
        /// Updated color (empty string clears color).
        color: Option<String>,
    },
    /// Remove a node and any edges connected to it.
    RemoveNode {
        /// Target node ID.
        id: String,
    },
    /// Remove an edge by ID.
    RemoveEdge {
        /// Target edge ID.
        id: String,
    },
}

impl From<CanvasOpDto> for CanvasOp {
    fn from(value: CanvasOpDto) -> Self {
        match value {
            CanvasOpDto::Create => Self::Create,
            CanvasOpDto::AddNode {
                id,
                kind,
                text_or_file_or_url,
                label,
                color,
                group,
            } => Self::AddNode {
                id,
                kind: kind.into(),
                text_or_file_or_url,
                label,
                color,
                group,
            },
            CanvasOpDto::AddEdge {
                from,
                to,
                label,
                from_side,
                to_side,
            } => Self::AddEdge {
                from,
                to,
                label,
                from_side: from_side.map(Into::into),
                to_side: to_side.map(Into::into),
            },
            CanvasOpDto::UpdateNode {
                id,
                text_or_label,
                color,
            } => Self::UpdateNode {
                id,
                text_or_label,
                color,
            },
            CanvasOpDto::RemoveNode { id } => Self::RemoveNode { id },
            CanvasOpDto::RemoveEdge { id } => Self::RemoveEdge { id },
        }
    }
}

/// Input parameters for `edit_canvas`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditCanvasParams {
    /// Target vault name or ID (defaults to active vault).
    pub vault: Option<String>,
    /// Vault-relative path ending in `.canvas`.
    pub path: String,
    /// Ordered list of declarative Canvas mutation operations to apply.
    pub ops: Vec<CanvasOpDto>,
    /// Expected short SHA-256 content hash for optimistic concurrency control on existing files.
    pub expected_hash: Option<String>,
}

/// Structured response returned by `edit_canvas`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EditCanvasOutput {
    /// Normalized vault-relative path of the `.canvas` file.
    pub rel_path: String,
    /// Short SHA-256 hash of the written file contents.
    pub content_hash: String,
    /// Updated vault Merkle root hash after index refresh.
    pub vault_hash: String,
    /// Total nodes in the updated canvas.
    pub node_count: usize,
    /// Total edges in the updated canvas.
    pub edge_count: usize,
}
