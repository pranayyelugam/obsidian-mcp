//! Read-only MCP tool implementations (`vault_overview`, `read_note`, `search_vault`,
//! `query_graph`, `inspect_visual`, `read_canvas`, `query_base`, `workspace_query`,
//! `tasks_and_reminders`).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rmcp::{
    ErrorData as McpError, RoleServer,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock},
    service::RequestContext,
    tool, tool_router,
};

use crate::config::resolve_daily_note_path;
use crate::error::{VaultError, VaultResult};
use crate::index::VaultEngine;
use crate::index::hybrid::{
    SearchFilters, SearchMode, SearchRequest, decode_opaque_cursor, encode_opaque_cursor,
};
use crate::mcp::server::ObsidianServer;
use crate::mcp::types::{
    DailyBriefingDto, GraphBacklinkDto, GraphOutlinkDto, GraphQueryType, HubEntryDto,
    InspectVisualOutput, InspectVisualParams, NoteLinksDto, ProjectBriefDto, ProjectDto,
    PropertySchemaEntryDto, QueryBaseOutput, QueryBaseParams, QueryGraphOutput, QueryGraphParams,
    ReadCanvasOutput, ReadCanvasParams, ReadNoteItemDto, ReadNoteOutput, ReadNoteParams,
    ReadNoteView, RecentFileDto, ReminderDto, ScratchpadFullDto, ScratchpadSummaryDto,
    SearchVaultOutput, SearchVaultParams, SectionTargetType, SpaceDto, StoreStatsDto, TagCountDto,
    TaskDto, TaskTagSummaryDto, TasksAndRemindersOutput, TasksAndRemindersParams,
    TasksRemindersAction, TreeEntryDto, UnresolvedLinkDto, VaultOverviewMode, VaultOverviewOutput,
    VaultOverviewParams, VisualKindDto, WorkspaceQueryAction, WorkspaceQueryOutput,
    WorkspaceQueryParams, parse_timestamp_ms,
};
use crate::parsers::base::{evaluate_base_view, parse_base};
use crate::parsers::canvas::{parse_canvas, to_semantic};
use crate::parsers::excalidraw::parse_excalidraw;
use crate::parsers::markdown::{extract_section_text, parse_markdown_note};
use crate::parsers::visual::{
    MAX_VISUAL_LONG_EDGE, inspect_vault_image_dimensions, read_vault_image_as_png,
    render_excalidraw_with_companions,
};
use crate::security::VaultJail;
use crate::store::{
    ReminderTrigger, ScratchpadKind, TagMatchMode, TaskPriority, TaskStatus, normalize_task_tags,
    now_epoch_ms,
};

const MAX_FULL_NOTE_CHARS: usize = 200_000;
const MAX_BATCH_NOTE_PATHS: usize = 20;
const DEFAULT_OVERVIEW_LIMIT: usize = 50;
const DEFAULT_RECENT_LIMIT: usize = 20;
const MAX_OVERVIEW_LIMIT: usize = 500;
const MAX_TREE_SCAN_ENTRIES: usize = 10_000;
const DEFAULT_GRAPH_LIMIT: usize = 50;
const MAX_GRAPH_LIMIT: usize = 500;
const DEFAULT_BASE_LIMIT: usize = 50;
const MAX_BASE_LIMIT: usize = 500;
const MIN_VISUAL_PX: u32 = 200;
const MAX_VISUAL_PX: u32 = 2048;

#[tool_router(router = read_tool_router, vis = "pub(crate)")]
impl ObsidianServer {
    /// Inspect vault structure, statistics, recent files, tags, frontmatter properties,
    /// configured vaults, or Merkle changes since a prior snapshot.
    #[tool(
        name = "vault_overview",
        description = "Inspect vault overview: stats (default), directory tree, recent files, tags, frontmatter properties, configured vaults, or Merkle changes since a hash.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<VaultOverviewOutput>(),
        annotations(
            title = "Vault Overview",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        ),
        meta = crate::mcp::ui_apps::ui_tool_meta("ui://obsidian-mcp/dashboard", "Obsidian Dashboard")
    )]
    async fn vault_overview(
        &self,
        Parameters(params): Parameters<VaultOverviewParams>,
    ) -> Result<CallToolResult, McpError> {
        let mode = params.mode.unwrap_or(VaultOverviewMode::Stats);

        if mode == VaultOverviewMode::Vaults {
            let server = self.clone();
            let vaults = Self::run_blocking(move || server.list_vault_infos()).await?;
            let count = vaults.len();
            let output = VaultOverviewOutput {
                mode,
                vault_name: None,
                vault_hash: None,
                tree: None,
                total_entries: Some(count),
                next_cursor: None,
                recent: None,
                stats: None,
                tags: None,
                properties: None,
                vaults: Some(vaults),
                changes: None,
            };
            return Self::ok_structured(&output, format!("Listed {count} configured vault(s)."));
        }

        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };
        let res = Self::run_blocking(move || -> VaultResult<(VaultOverviewOutput, String)> {
            let vault_name = engine.descriptor().name.clone();
            let vault_hash = engine.vault_hash();

            match mode {
                VaultOverviewMode::Tree => {
                    let max_depth = params.depth.unwrap_or(2).clamp(1, 6);
                    let limit = params
                        .limit
                        .unwrap_or(DEFAULT_OVERVIEW_LIMIT)
                        .clamp(1, MAX_OVERVIEW_LIMIT);
                    let start_dir = params.folder.as_deref().unwrap_or("");
                    let file_hash = engine.file_vault_hash();
                    let scope_fp = tree_scope_fp(start_dir, max_depth);
                    let offset = match params
                        .cursor
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        Some(raw) => decode_opaque_cursor(raw, &scope_fp, &file_hash)?,
                        None => 0,
                    };

                    let mut entries = Vec::new();
                    collect_tree_entries(
                        engine.jail(),
                        start_dir,
                        1,
                        max_depth,
                        MAX_TREE_SCAN_ENTRIES,
                        &mut entries,
                    )?;

                    let total_entries = entries.len();
                    let page: Vec<TreeEntryDto> =
                        entries.into_iter().skip(offset).take(limit).collect();
                    let next_idx = offset + page.len();
                    let next_cursor = (next_idx < total_entries)
                        .then(|| encode_opaque_cursor(next_idx, &scope_fp, &file_hash));
                    let returned = page.len();

                    let output = VaultOverviewOutput {
                        mode,
                        vault_name: Some(vault_name.clone()),
                        vault_hash: Some(vault_hash),
                        tree: Some(page),
                        total_entries: Some(total_entries),
                        next_cursor,
                        recent: None,
                        stats: None,
                        tags: None,
                        properties: None,
                        vaults: None,
                        changes: None,
                    };
                    let msg = format!(
                        "Vault '{vault_name}' tree: returned {returned} of {total_entries} entries (depth <= {max_depth})."
                    );
                    Ok((output, msg))
                }
                VaultOverviewMode::Recent => {
                    let limit = params
                        .limit
                        .unwrap_or(DEFAULT_RECENT_LIMIT)
                        .clamp(1, MAX_OVERVIEW_LIMIT);
                    let (raw_recent, total_recent) =
                        engine.recent_files_with_total(params.folder.as_deref(), limit);
                    let recent: Vec<RecentFileDto> =
                        raw_recent.into_iter().map(Into::into).collect();
                    let count = recent.len();
                    let output = VaultOverviewOutput {
                        mode,
                        vault_name: Some(vault_name.clone()),
                        vault_hash: Some(vault_hash),
                        tree: None,
                        total_entries: Some(total_recent),
                        next_cursor: None,
                        recent: Some(recent),
                        stats: None,
                        tags: None,
                        properties: None,
                        vaults: None,
                        changes: None,
                    };
                    let msg = format!(
                        "Vault '{vault_name}': {count} of {total_recent} recent file(s)."
                    );
                    Ok((output, msg))
                }
                VaultOverviewMode::Stats => {
                    let stats = engine.stats();
                    let summary = format!(
                        "Vault '{vault_name}': {} notes, {} excalidraw, {} canvas, {} base, {} images, {} chunks.",
                        stats.note_count,
                        stats.excalidraw_count,
                        stats.canvas_count,
                        stats.base_count,
                        stats.image_count,
                        stats.chunk_count
                    );
                    let output = VaultOverviewOutput {
                        mode,
                        vault_name: Some(vault_name),
                        vault_hash: Some(vault_hash),
                        tree: None,
                        total_entries: None,
                        next_cursor: None,
                        recent: None,
                        stats: Some(stats.into()),
                        tags: None,
                        properties: None,
                        vaults: None,
                        changes: None,
                    };
                    Ok((output, summary))
                }
                VaultOverviewMode::Tags => {
                    let limit = params
                        .limit
                        .unwrap_or(DEFAULT_OVERVIEW_LIMIT)
                        .clamp(1, MAX_OVERVIEW_LIMIT);
                    let (raw_tags, total_tags) =
                        engine.list_tags_with_total(params.tag_prefix.as_deref(), limit);
                    let tags: Vec<TagCountDto> = raw_tags.into_iter().map(Into::into).collect();
                    let count = tags.len();
                    let output = VaultOverviewOutput {
                        mode,
                        vault_name: Some(vault_name.clone()),
                        vault_hash: Some(vault_hash),
                        tree: None,
                        total_entries: Some(total_tags),
                        next_cursor: None,
                        recent: None,
                        stats: None,
                        tags: Some(tags),
                        properties: None,
                        vaults: None,
                        changes: None,
                    };
                    let msg = format!(
                        "Vault '{vault_name}': {count} of {total_tags} matching tag(s)."
                    );
                    Ok((output, msg))
                }
                VaultOverviewMode::Properties => {
                    let limit = params
                        .limit
                        .unwrap_or(DEFAULT_OVERVIEW_LIMIT)
                        .clamp(1, MAX_OVERVIEW_LIMIT);
                    let (raw_props, total_props) = engine.list_properties_with_total(limit);
                    let properties: Vec<PropertySchemaEntryDto> =
                        raw_props.into_iter().map(Into::into).collect();
                    let count = properties.len();
                    let output = VaultOverviewOutput {
                        mode,
                        vault_name: Some(vault_name.clone()),
                        vault_hash: Some(vault_hash),
                        tree: None,
                        total_entries: Some(total_props),
                        next_cursor: None,
                        recent: None,
                        stats: None,
                        tags: None,
                        properties: Some(properties),
                        vaults: None,
                        changes: None,
                    };
                    let msg = format!(
                        "Vault '{vault_name}': {count} of {total_props} frontmatter property schema(s)."
                    );
                    Ok((output, msg))
                }
                VaultOverviewMode::Changes => {
                    let diff = engine.diff_since(params.since_hash.as_deref())?;
                    let summary = format!(
                        "Vault '{vault_name}' diff ({} -> {}): +{} added, ~{} modified, -{} deleted, {} unchanged.",
                        short_hash_prefix(&diff.since_hash),
                        short_hash_prefix(&diff.current_hash),
                        diff.added_files.len(),
                        diff.modified_files.len(),
                        diff.deleted_files.len(),
                        diff.unchanged_files
                    );
                    let output = VaultOverviewOutput {
                        mode,
                        vault_name: Some(vault_name),
                        vault_hash: Some(vault_hash),
                        tree: None,
                        total_entries: None,
                        next_cursor: None,
                        recent: None,
                        stats: None,
                        tags: None,
                        properties: None,
                        vaults: None,
                        changes: Some(diff.into()),
                    };
                    Ok((output, summary))
                }
                VaultOverviewMode::Vaults => unreachable!("handled before vault resolution"),
            }
        })
        .await?;

        match res {
            Ok((output, msg)) => Self::ok_structured(&output, msg),
            Err(err) => Self::err_result(err),
        }
    }

    /// Read one note, a daily note, or up to 20 notes in batch with view projection.
    #[tool(
        name = "read_note",
        description = "Read a note, daily note, or batch of up to 20 notes with views (full, outline, frontmatter, section, lines) and optional graph links.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<ReadNoteOutput>(),
        annotations(
            title = "Read Note",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn read_note(
        &self,
        Parameters(params): Parameters<ReadNoteParams>,
    ) -> Result<CallToolResult, McpError> {
        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        if let Err(err) = validate_read_note_params(&params) {
            return Self::err_result(err);
        }

        let server = self.clone();
        let res = Self::run_blocking(move || -> VaultResult<(ReadNoteOutput, String)> {
            let view = params.view.unwrap_or_default();
            let vault_name = engine.descriptor().name.clone();
            let vault_hash = engine.vault_hash();

            if params.daily == Some(true) {
                if params.path.is_some() || params.paths.is_some() {
                    return Err(VaultError::validation(
                        "cannot specify 'path' or 'paths' when 'daily' is true",
                    ));
                }
                let today = jiff::ZonedDateTime::now().date();
                let daily_path = resolve_daily_note_path(
                    &engine.config().daily_notes,
                    params.date.as_deref(),
                    today,
                )?;
                let item = read_single_note_item(&engine, &daily_path, &params)?;
                let rel_path = item.rel_path.clone();
                let matched = engine.matching_note_read_reminders(std::slice::from_ref(&rel_path));
                let triggered_reminders = server
                    .filter_unsurfaced_reminders(&vault_name, matched)
                    .into_iter()
                    .map(Into::into)
                    .collect();
                let output = ReadNoteOutput {
                    view,
                    vault_hash,
                    notes: vec![item],
                    error_count: 0,
                    triggered_reminders,
                };
                return Ok((output, format!("Read daily note '{rel_path}'.")));
            }

            if let Some(paths) = &params.paths {
                if params.path.is_some() {
                    return Err(VaultError::validation(
                        "cannot specify both 'path' and 'paths'",
                    ));
                }
                if paths.is_empty() {
                    return Err(VaultError::validation(
                        "'paths' must contain at least one note path",
                    ));
                }
                if paths.len() > MAX_BATCH_NOTE_PATHS {
                    return Err(VaultError::limit_exceeded(format!(
                        "batch 'paths' exceeds maximum of {MAX_BATCH_NOTE_PATHS} notes"
                    )));
                }

                let mut notes = Vec::with_capacity(paths.len());
                let mut error_count = 0_usize;
                for raw_path in paths {
                    match read_single_note_item(&engine, raw_path, &params) {
                        Ok(item) => notes.push(item),
                        Err(err) => {
                            error_count += 1;
                            notes.push(ReadNoteItemDto {
                                rel_path: raw_path.clone(),
                                content_hash: None,
                                size: None,
                                mtime_ms: None,
                                content: None,
                                truncated: None,
                                start_line: None,
                                end_line: None,
                                total_lines: None,
                                title: None,
                                frontmatter: None,
                                raw_frontmatter: None,
                                frontmatter_keys: None,
                                headings: None,
                                blocks: None,
                                task_count: None,
                                open_task_count: None,
                                completed_task_count: None,
                                tags: None,
                                aliases: None,
                                links: None,
                                error: Some(err.to_string()),
                                error_code: Some(err.code.to_string()),
                            });
                        }
                    }
                }

                let ok_count = notes.len() - error_count;
                let read_paths: Vec<String> = notes
                    .iter()
                    .filter(|n| n.error.is_none())
                    .map(|n| n.rel_path.clone())
                    .collect();
                let matched = engine.matching_note_read_reminders(&read_paths);
                let triggered_reminders = server
                    .filter_unsurfaced_reminders(&vault_name, matched)
                    .into_iter()
                    .map(Into::into)
                    .collect();
                let output = ReadNoteOutput {
                    view,
                    vault_hash,
                    notes,
                    error_count,
                    triggered_reminders,
                };
                return Ok((
                    output,
                    format!("Batch read: {ok_count} succeeded, {error_count} failed."),
                ));
            }

            let Some(path) = params.path.as_deref() else {
                return Err(VaultError::validation(
                    "must specify 'path', 'paths', or 'daily: true'",
                ));
            };

            let item = read_single_note_item(&engine, path, &params)?;
            let rel_path = item.rel_path.clone();
            let matched = engine.matching_note_read_reminders(std::slice::from_ref(&rel_path));
            let triggered_reminders = server
                .filter_unsurfaced_reminders(&vault_name, matched)
                .into_iter()
                .map(Into::into)
                .collect();
            let output = ReadNoteOutput {
                view,
                vault_hash,
                notes: vec![item],
                error_count: 0,
                triggered_reminders,
            };
            Ok((output, format!("Read note '{rel_path}'.")))
        })
        .await?;

        match res {
            Ok((output, msg)) => Self::ok_structured(&output, msg),
            Err(err) => Self::err_result(err),
        }
    }

    /// Search the vault using hybrid RRF, BM25F, semantic vector similarity, exact substring,
    /// or linear-time regex with metadata filters.
    #[tool(
        name = "search_vault",
        description = "Search notes, diagrams, canvases, and bases via hybrid (BM25F + vector + graph), bm25, semantic, exact, or regex modes with folder/tag/frontmatter/task filters.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<SearchVaultOutput>(),
        annotations(
            title = "Search Vault",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn search_vault(
        &self,
        Parameters(params): Parameters<SearchVaultParams>,
    ) -> Result<CallToolResult, McpError> {
        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        let res = Self::run_blocking(move || {
            let mode: SearchMode = params.mode.unwrap_or_default().into();
            let req = SearchRequest {
                query: params.query,
                mode,
                filters: SearchFilters {
                    folder: params.folder,
                    tags: params.tags.unwrap_or_default(),
                    frontmatter: params.frontmatter.unwrap_or_default(),
                    doc_type: params.doc_type.map(Into::into),
                    tasks: params.tasks.map(Into::into),
                    modified_after: params.modified_after,
                    modified_before: params.modified_before,
                },
                limit: params.limit.unwrap_or(20),
                cursor: params.cursor,
                max_matches_per_file: params.max_matches_per_file.unwrap_or(5),
                include_snippets: params.include_snippets.unwrap_or(true),
            };
            engine.search(&req)
        })
        .await?;

        let resp = match res {
            Ok(resp) => resp,
            Err(err) => return Self::err_result(err),
        };

        let hit_count = resp.hits.len();
        let total = resp.total_candidates;
        let output: SearchVaultOutput = resp.into();
        Self::ok_structured(
            &output,
            format!("Found {total} candidate(s); returning {hit_count} hit(s)."),
        )
    }

    /// Query the vault link knowledge graph for backlinks, outlinks, k-hop neighborhoods,
    /// orphans, hubs, unresolved links, or shortest paths.
    #[tool(
        name = "query_graph",
        description = "Query the vault knowledge graph: backlinks, outlinks (flat & grouped by source), neighborhood, orphans, hubs, unresolved links, or shortest_path.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<QueryGraphOutput>(),
        annotations(
            title = "Query Knowledge Graph",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        ),
        meta = crate::mcp::ui_apps::ui_tool_meta("ui://obsidian-mcp/graph", "Obsidian Graph")
    )]
    async fn query_graph(
        &self,
        Parameters(params): Parameters<QueryGraphParams>,
    ) -> Result<CallToolResult, McpError> {
        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        let res = Self::run_blocking(move || -> VaultResult<(QueryGraphOutput, String)> {
            let vault_hash = engine.vault_hash();
            let file_hash = engine.file_vault_hash();
            let query = params.query.unwrap_or(GraphQueryType::Hubs);
            let limit = params
                .limit
                .unwrap_or(DEFAULT_GRAPH_LIMIT)
                .clamp(1, MAX_GRAPH_LIMIT);
            let cursor = params
                .cursor
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());

            match query {
                GraphQueryType::Backlinks => {
                    let Some(path) = params.path.as_deref() else {
                        return Err(VaultError::validation(
                            "'path' is required for query='backlinks'",
                        ));
                    };
                    let mut all = engine.backlinks(path)?;
                    let mut seen = HashSet::new();
                    all.retain(|b| {
                        seen.insert((
                            b.source_path.clone(),
                            b.line,
                            b.context.clone(),
                            b.is_embed,
                        ))
                    });
                    let scope = graph_scope_fp(query, Some(path));
                    let (page, total_count, next_cursor) =
                        paginate_items(all, cursor, limit, &scope, &file_hash)?;
                    let backlinks: Vec<GraphBacklinkDto> =
                        page.into_iter().map(Into::into).collect();
                    let returned = backlinks.len();
                    let output = QueryGraphOutput {
                        query,
                        vault_hash,
                        total_count: Some(total_count),
                        backlinks: Some(backlinks),
                        outlinks: None,
                        outlinks_by_source: None,
                        neighborhood: None,
                        orphans: None,
                        hubs: None,
                        unresolved: None,
                        shortest_path: None,
                        path_found: None,
                        next_cursor,
                    };
                    Ok((
                        output,
                        format!("'{path}': {returned} of {total_count} backlink(s)."),
                    ))
                }
                GraphQueryType::Outlinks => {
                    let Some(path) = params.path.as_deref() else {
                        return Err(VaultError::validation(
                            "'path' is required for query='outlinks'",
                        ));
                    };
                    let mut all = engine.outlinks(path)?;
                    let mut seen = HashSet::new();
                    all.retain(|o| {
                        seen.insert((
                            o.raw_target.clone(),
                            o.resolved_path.clone(),
                            o.line,
                            o.is_embed,
                        ))
                    });
                    let scope = graph_scope_fp(query, Some(path));
                    let (page, total_count, next_cursor) =
                        paginate_items(all, cursor, limit, &scope, &file_hash)?;
                    let outlinks: Vec<GraphOutlinkDto> =
                        page.into_iter().map(Into::into).collect();
                    let mut by_source: BTreeMap<String, Vec<GraphOutlinkDto>> = BTreeMap::new();
                    for link in &outlinks {
                        by_source
                            .entry(link.source.group_key())
                            .or_default()
                            .push(link.clone());
                    }
                    let returned = outlinks.len();
                    let output = QueryGraphOutput {
                        query,
                        vault_hash,
                        total_count: Some(total_count),
                        backlinks: None,
                        outlinks: Some(outlinks),
                        outlinks_by_source: Some(by_source),
                        neighborhood: None,
                        orphans: None,
                        hubs: None,
                        unresolved: None,
                        shortest_path: None,
                        path_found: None,
                        next_cursor,
                    };
                    Ok((
                        output,
                        format!("'{path}': {returned} of {total_count} outlink(s)."),
                    ))
                }
                GraphQueryType::Neighborhood => {
                    let Some(path) = params.path.as_deref() else {
                        return Err(VaultError::validation(
                            "'path' is required for query='neighborhood'",
                        ));
                    };
                    let hops = params.hops.unwrap_or(1).clamp(1, 3);
                    let hood = engine.neighborhood(path, hops, limit)?;
                    let node_count = hood.nodes.len();
                    let edge_count = hood.edges.len();
                    let output = QueryGraphOutput {
                        query,
                        vault_hash,
                        total_count: Some(node_count),
                        backlinks: None,
                        outlinks: None,
                        outlinks_by_source: None,
                        neighborhood: Some(hood.into()),
                        orphans: None,
                        hubs: None,
                        unresolved: None,
                        shortest_path: None,
                        path_found: None,
                        next_cursor: None,
                    };
                    Ok((
                        output,
                        format!(
                            "Neighborhood of '{path}' ({hops} hop(s)): {node_count} node(s), {edge_count} edge(s)."
                        ),
                    ))
                }
                GraphQueryType::Orphans => {
                    let all = engine.orphans();
                    let scope = graph_scope_fp(query, None);
                    let (orphans, total_count, next_cursor) =
                        paginate_items(all, cursor, limit, &scope, &file_hash)?;
                    let returned = orphans.len();
                    let output = QueryGraphOutput {
                        query,
                        vault_hash,
                        total_count: Some(total_count),
                        backlinks: None,
                        outlinks: None,
                        outlinks_by_source: None,
                        neighborhood: None,
                        orphans: Some(orphans),
                        hubs: None,
                        unresolved: None,
                        shortest_path: None,
                        path_found: None,
                        next_cursor,
                    };
                    Ok((
                        output,
                        format!(
                            "Orphans: returning {returned} of {total_count} isolated document(s)."
                        ),
                    ))
                }
                GraphQueryType::Hubs => {
                    let scope = graph_scope_fp(query, None);
                    let offset = match cursor {
                        Some(raw) => decode_opaque_cursor(raw, &scope, &file_hash)?,
                        None => 0,
                    };
                    let (all_top, total_hubs) =
                        engine.hubs_with_total(offset.saturating_add(limit));
                    let hubs: Vec<HubEntryDto> = all_top
                        .into_iter()
                        .skip(offset)
                        .take(limit)
                        .map(Into::into)
                        .collect();
                    let next_idx = offset + hubs.len();
                    let next_cursor = (next_idx < total_hubs)
                        .then(|| encode_opaque_cursor(next_idx, &scope, &file_hash));
                    let count = hubs.len();
                    let output = QueryGraphOutput {
                        query,
                        vault_hash,
                        total_count: Some(total_hubs),
                        backlinks: None,
                        outlinks: None,
                        outlinks_by_source: None,
                        neighborhood: None,
                        orphans: None,
                        hubs: Some(hubs),
                        unresolved: None,
                        shortest_path: None,
                        path_found: None,
                        next_cursor,
                    };
                    Ok((
                        output,
                        format!("Hubs: returning {count} of {total_hubs} connected document(s)."),
                    ))
                }
                GraphQueryType::Unresolved => {
                    let mut all = engine.unresolved();
                    let mut seen = HashSet::new();
                    all.retain(|u| seen.insert((u.source_path.clone(), u.line, u.target.clone())));
                    let scope = graph_scope_fp(query, None);
                    let (page, total_count, next_cursor) =
                        paginate_items(all, cursor, limit, &scope, &file_hash)?;
                    let unresolved: Vec<UnresolvedLinkDto> =
                        page.into_iter().map(Into::into).collect();
                    let returned = unresolved.len();
                    let output = QueryGraphOutput {
                        query,
                        vault_hash,
                        total_count: Some(total_count),
                        backlinks: None,
                        outlinks: None,
                        outlinks_by_source: None,
                        neighborhood: None,
                        orphans: None,
                        hubs: None,
                        unresolved: Some(unresolved),
                        shortest_path: None,
                        path_found: None,
                        next_cursor,
                    };
                    Ok((
                        output,
                        format!("Unresolved links: returning {returned} of {total_count} link(s)."),
                    ))
                }
                GraphQueryType::ShortestPath => {
                    let Some(from) = params.path.as_deref() else {
                        return Err(VaultError::validation(
                            "'path' is required as the source for query='shortest_path'",
                        ));
                    };
                    let Some(to) = params.to.as_deref() else {
                        return Err(VaultError::validation(
                            "'to' is required as the target for query='shortest_path'",
                        ));
                    };
                    let path_opt = engine.shortest_path(from, to)?;
                    let path_found = path_opt.is_some();
                    let summary = match &path_opt {
                        Some(nodes) => format!(
                            "Shortest path from '{from}' to '{to}' ({} step(s)): {}",
                            nodes.len().saturating_sub(1),
                            nodes.join(" -> ")
                        ),
                        None => format!("No path found between '{from}' and '{to}'."),
                    };
                    let output = QueryGraphOutput {
                        query,
                        vault_hash,
                        total_count: path_opt.as_ref().map(Vec::len),
                        backlinks: None,
                        outlinks: None,
                        outlinks_by_source: None,
                        neighborhood: None,
                        orphans: None,
                        hubs: None,
                        unresolved: None,
                        shortest_path: path_opt,
                        path_found: Some(path_found),
                        next_cursor: None,
                    };
                    Ok((output, summary))
                }
            }
        })
        .await?;

        match res {
            Ok((output, msg)) => Self::ok_structured(&output, msg),
            Err(err) => Self::err_result(err),
        }
    }

    /// Inspect an Excalidraw diagram semantically (with optional PNG preview) or read/rasterize
    /// a vault image (PNG, JPEG, WebP, GIF, or SVG rasterized to PNG) with embedding backlinks.
    #[tool(
        name = "inspect_visual",
        description = "Inspect an Excalidraw drawing (.excalidraw.md/.excalidraw) as a semantic graph with optional PNG rendering, or inspect a vault image (.png/.jpg/.webp/.gif/.svg rasterized to PNG) with embedding notes.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<InspectVisualOutput>(),
        annotations(
            title = "Inspect Visual Asset",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn inspect_visual(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(params): Parameters<InspectVisualParams>,
    ) -> Result<CallToolResult, McpError> {
        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        Self::notify_progress_if_requested(&context, 0.0, Some(1.0), "Inspecting visual asset")
            .await;

        let res = Self::run_blocking(
            move || -> VaultResult<(InspectVisualOutput, String, Option<String>)> {
                let vault_hash = engine.vault_hash();
                let max_px = params
                    .max_px
                    .unwrap_or(MAX_VISUAL_LONG_EDGE)
                    .clamp(MIN_VISUAL_PX, MAX_VISUAL_PX);
                let lower_path = params.path.trim().to_ascii_lowercase();

                if lower_path.ends_with(".excalidraw.md") || lower_path.ends_with(".excalidraw") {
                    let read = engine.jail().read_text(&params.path)?;
                    let parsed = parse_excalidraw(&read.rel_path, &read.content)?;

                    let include_image = params.include_image.unwrap_or(false);
                    let rendered_opt = if include_image {
                        Some(render_excalidraw_with_companions(
                            engine.jail(),
                            &read.rel_path,
                            read.mtime_ns,
                            &parsed,
                            params.frame.as_deref(),
                            max_px,
                        )?)
                    } else {
                        None
                    };

                    let embedded_by = collect_visual_embedders(&engine, &read.rel_path);
                    let node_count = parsed.graph.nodes.len();
                    let edge_count = parsed.graph.edges.len();
                    let frame_count = parsed.graph.frames.len();
                    let rel_path = read.rel_path.clone();

                    let output = InspectVisualOutput {
                        rel_path: read.rel_path,
                        kind: VisualKindDto::Excalidraw,
                        content_hash: read.content_hash,
                        vault_hash,
                        image_included: rendered_opt.is_some(),
                        image_width: rendered_opt.as_ref().map(|r| r.width),
                        image_height: rendered_opt.as_ref().map(|r| r.height),
                        image_source: rendered_opt.as_ref().map(|r| r.source.to_string()),
                        frames: Some(parsed.graph.frames.into_iter().map(Into::into).collect()),
                        nodes: Some(parsed.graph.nodes.into_iter().map(Into::into).collect()),
                        edges: Some(parsed.graph.edges.into_iter().map(Into::into).collect()),
                        standalone_text: Some(
                            parsed
                                .graph
                                .standalone_text
                                .into_iter()
                                .map(Into::into)
                                .collect(),
                        ),
                        vault_links: Some(parsed.graph.vault_links),
                        mermaid: Some(parsed.graph.mermaid),
                        back_of_note: (!parsed.back_of_note.is_empty())
                            .then_some(parsed.back_of_note),
                        embedded_by: Some(embedded_by),
                        size: Some(read.size),
                    };

                    let summary = format!(
                        "Excalidraw '{rel_path}': {frame_count} frame(s), {node_count} node(s), {edge_count} edge(s)."
                    );
                    let b64 = rendered_opt.map(|r| STANDARD.encode(&r.png_bytes));
                    return Ok((output, summary, b64));
                }

                if is_supported_image_ext(&lower_path) {
                    let stat = engine.jail().stat(&params.path, true)?;
                    let include_image = params.include_image.unwrap_or(true);
                    let embedded_by = collect_visual_embedders(&engine, &stat.rel_path);
                    let rel_path = stat.rel_path.clone();

                    let (width, height, source_str, b64) = if include_image {
                        let rendered =
                            read_vault_image_as_png(engine.jail(), &stat.rel_path, max_px)?;
                        (
                            rendered.width,
                            rendered.height,
                            rendered.source.to_string(),
                            Some(STANDARD.encode(&rendered.png_bytes)),
                        )
                    } else {
                        let (w, h, src) =
                            inspect_vault_image_dimensions(engine.jail(), &stat.rel_path, max_px)?;
                        (w, h, src.to_string(), None)
                    };

                    let output = InspectVisualOutput {
                        rel_path: stat.rel_path,
                        kind: VisualKindDto::Image,
                        content_hash: stat.content_hash.unwrap_or_default(),
                        vault_hash,
                        image_included: include_image,
                        image_width: Some(width),
                        image_height: Some(height),
                        image_source: Some(source_str),
                        frames: None,
                        nodes: None,
                        edges: None,
                        standalone_text: None,
                        vault_links: None,
                        mermaid: None,
                        back_of_note: None,
                        embedded_by: Some(embedded_by.clone()),
                        size: Some(stat.size),
                    };

                    let summary = format!(
                        "Image '{rel_path}' ({width}x{height} PNG, embedded by {} note(s)).",
                        embedded_by.len()
                    );
                    return Ok((output, summary, b64));
                }

                Err(VaultError::validation(
                    "unsupported visual file type; expected .excalidraw.md, .excalidraw, .png, .jpg, .jpeg, .webp, .gif, or .svg",
                ))
            },
        )
        .await?;

        Self::notify_progress_if_requested(&context, 1.0, Some(1.0), "Completed visual inspection")
            .await;

        match res {
            Ok((output, summary, Some(b64))) => Self::ok_with_blocks(
                &output,
                vec![
                    ContentBlock::text(summary),
                    ContentBlock::image(b64, "image/png"),
                ],
            ),
            Ok((output, summary, None)) => Self::ok_structured(&output, summary),
            Err(err) => Self::err_result(err),
        }
    }

    /// Read a JSON Canvas (`.canvas`) file as a compact semantic graph of nodes and edges.
    #[tool(
        name = "read_canvas",
        description = "Read an Obsidian JSON Canvas (.canvas) file as a semantic graph of nodes, edges, and referenced vault files, optionally including layout coordinates.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<ReadCanvasOutput>(),
        annotations(
            title = "Read JSON Canvas",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn read_canvas(
        &self,
        Parameters(params): Parameters<ReadCanvasParams>,
    ) -> Result<CallToolResult, McpError> {
        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        let res = Self::run_blocking(move || -> VaultResult<(ReadCanvasOutput, String)> {
            let read = engine.jail().read_text(&params.path)?;
            if !read.rel_path.to_ascii_lowercase().ends_with(".canvas") {
                return Err(VaultError::validation(format!(
                    "'{}' is not a .canvas file",
                    read.rel_path
                )));
            }
            let doc = parse_canvas(&read.content)?;
            let semantic = to_semantic(&doc, params.include_layout.unwrap_or(false));
            let output = ReadCanvasOutput::from_semantic(
                read.rel_path.clone(),
                read.content_hash,
                engine.vault_hash(),
                semantic,
            );
            let summary = format!(
                "Canvas '{}': {} node(s), {} edge(s), {} referenced file(s).",
                output.rel_path,
                output.node_count,
                output.edge_count,
                output.referenced_files.len()
            );
            Ok((output, summary))
        })
        .await?;

        match res {
            Ok((output, summary)) => Self::ok_structured(&output, summary),
            Err(err) => Self::err_result(err),
        }
    }

    /// Evaluate an Obsidian Bases (`.base`) view query over indexed vault notes.
    #[tool(
        name = "query_base",
        description = "Parse and evaluate an Obsidian Bases (.base) YAML view query over indexed vault notes with filtering, sorting, column projection, and pagination.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<QueryBaseOutput>(),
        annotations(
            title = "Query Obsidian Base",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn query_base(
        &self,
        Parameters(params): Parameters<QueryBaseParams>,
    ) -> Result<CallToolResult, McpError> {
        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        let res = Self::run_blocking(move || -> VaultResult<(QueryBaseOutput, String)> {
            let read = engine.jail().read_text(&params.path)?;
            if !read.rel_path.to_ascii_lowercase().ends_with(".base") {
                return Err(VaultError::validation(format!(
                    "'{}' is not a .base file",
                    read.rel_path
                )));
            }
            let base = parse_base(&read.content)?;
            let available_views: Vec<String> =
                base.views.iter().filter_map(|v| v.name.clone()).collect();
            let limit = params
                .limit
                .unwrap_or(DEFAULT_BASE_LIMIT)
                .clamp(1, MAX_BASE_LIMIT);
            let offset = params.offset.unwrap_or(0);
            let records = engine.base_records();
            let result = evaluate_base_view(&base, params.view.as_deref(), &records, limit, offset)?;
            let row_count = result.rows.len();
            let total_matches = result.total_matches;
            let view_label = result
                .view_name
                .clone()
                .unwrap_or_else(|| "(default)".to_string());

            let output = QueryBaseOutput {
                rel_path: read.rel_path.clone(),
                content_hash: read.content_hash,
                vault_hash: engine.vault_hash(),
                view_name: result.view_name,
                available_views,
                total_matches,
                columns: result.columns,
                rows: result.rows.into_iter().map(Into::into).collect(),
            };
            let summary = format!(
                "Base '{}' view '{view_label}': returned {row_count} of {total_matches} matching note(s).",
                output.rel_path
            );
            Ok((output, summary))
        })
        .await?;

        match res {
            Ok((output, summary)) => Self::ok_structured(&output, summary),
            Err(err) => Self::err_result(err),
        }
    }

    /// Query spaces, projects, project briefs, scratchpads (manifest-only or O(1) blob read),
    /// and store telemetry in the vault's binary OBSP workspace store.
    #[tool(
        name = "workspace_query",
        description = "Query workspace spaces, projects, project briefs (with triggered reminders), scratchpad manifests/search/full-reads, and OBSP store statistics.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<WorkspaceQueryOutput>(),
        annotations(
            title = "Workspace Query",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn workspace_query(
        &self,
        Parameters(params): Parameters<WorkspaceQueryParams>,
    ) -> Result<CallToolResult, McpError> {
        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };
        let server = self.clone();

        let res = Self::run_blocking(move || -> VaultResult<(WorkspaceQueryOutput, String)> {
            let action = params.action;
            let space = non_empty_trimmed(params.space.as_deref());
            let project = non_empty_trimmed(params.project.as_deref());
            let include_archived = params.include_archived.unwrap_or(false);
            let include_superseded = params.include_superseded.unwrap_or(false);
            let as_of_ms = params
                .as_of
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(parse_timestamp_ms)
                .transpose()?;
            let vault_name = engine.descriptor().name.clone();

            let mut output = WorkspaceQueryOutput {
                action,
                vault_hash: String::new(),
                spaces: None,
                projects: None,
                brief: None,
                scratchpads: None,
                scratchpad: None,
                stats: None,
            };

            let summary = match action {
                WorkspaceQueryAction::ListSpaces => {
                    let spaces = engine.with_store(|s| {
                        Ok(s.list_spaces(include_archived)
                            .into_iter()
                            .cloned()
                            .map(Into::into)
                            .collect::<Vec<SpaceDto>>())
                    })?;
                    let count = spaces.len();
                    output.spaces = Some(spaces);
                    format!("Listed {count} workspace space(s).")
                }
                WorkspaceQueryAction::ListProjects => {
                    let parent = non_empty_trimmed(params.parent.as_deref());
                    let projects = engine.with_store(|s| {
                        Ok(s.list_projects(space, None, parent, include_archived)?
                            .into_iter()
                            .cloned()
                            .map(Into::into)
                            .collect::<Vec<ProjectDto>>())
                    })?;
                    let count = projects.len();
                    output.projects = Some(projects);
                    format!("Listed {count} workspace project(s).")
                }
                WorkspaceQueryAction::ProjectBrief => {
                    let Some(project_key) = project else {
                        return Err(VaultError::validation(
                            "'project' is required for action 'project_brief'",
                        ));
                    };
                    let brief = engine.with_store(|s| s.project_brief(project_key, space))?;
                    let mut brief_dto = ProjectBriefDto::from(brief);
                    let matched = engine.matching_project_open_reminders(&brief_dto.project.id);
                    let triggered: Vec<ReminderDto> = server
                        .filter_unsurfaced_reminders(&vault_name, matched)
                        .into_iter()
                        .map(Into::into)
                        .collect();
                    for rem in triggered {
                        if let Some(existing) = brief_dto
                            .triggered_reminders
                            .iter_mut()
                            .find(|r| r.id == rem.id)
                        {
                            *existing = rem;
                        } else {
                            brief_dto.triggered_reminders.push(rem);
                        }
                    }
                    let msg = format!(
                        "Project brief '{}': {} sub-project(s), {} active task(s), {} pinned / {} recent scratchpad(s), {} reminder(s).",
                        brief_dto.project.name,
                        brief_dto.sub_projects.len(),
                        brief_dto.active_tasks.len(),
                        brief_dto.pinned_scratchpads.len(),
                        brief_dto.recent_scratchpads.len(),
                        brief_dto.triggered_reminders.len(),
                    );
                    output.brief = Some(brief_dto);
                    msg
                }
                WorkspaceQueryAction::ListScratchpads => {
                    let kind: Option<ScratchpadKind> = params.kind.map(Into::into);
                    let filter_tags = normalize_tags(params.tags);
                    let limit = params.limit.unwrap_or(50).clamp(1, MAX_OVERVIEW_LIMIT);
                    let scratchpads = engine.with_store(|s| {
                        let mut list = s.list_scratchpads_as_of(
                            space,
                            project,
                            kind,
                            None,
                            include_archived,
                            include_superseded,
                            as_of_ms,
                        )?;
                        if !filter_tags.is_empty() {
                            list.retain(|m| {
                                filter_tags
                                    .iter()
                                    .all(|req| m.tags.iter().any(|mt| mt.eq_ignore_ascii_case(req)))
                            });
                        }
                        list.truncate(limit);
                        Ok(list
                            .into_iter()
                            .cloned()
                            .map(Into::into)
                            .collect::<Vec<ScratchpadSummaryDto>>())
                    })?;
                    let count = scratchpads.len();
                    output.scratchpads = Some(scratchpads);
                    format!("Listed {count} scratchpad manifest(s).")
                }
                WorkspaceQueryAction::ReadScratchpad => {
                    let Some(id) = non_empty_trimmed(params.scratchpad_id.as_deref()) else {
                        return Err(VaultError::validation(
                            "'scratchpad_id' is required for action 'read_scratchpad'",
                        ));
                    };
                    let full: ScratchpadFullDto = engine
                        .with_store(|s| s.read_scratchpad(engine.jail(), id).map(Into::into))?;
                    let msg = format!(
                        "Read scratchpad '{}' ({} bytes).",
                        full.meta.title, full.meta.byte_len
                    );
                    output.scratchpad = Some(full);
                    msg
                }
                WorkspaceQueryAction::SearchScratchpads => {
                    let Some(query) = non_empty_trimmed(params.query.as_deref()) else {
                        return Err(VaultError::validation(
                            "'query' is required and must be non-empty for action 'search_scratchpads'",
                        ));
                    };
                    let kind: Option<ScratchpadKind> = params.kind.map(Into::into);
                    let filter_tags = normalize_tags(params.tags);
                    let limit = params.limit.unwrap_or(20).clamp(1, MAX_OVERVIEW_LIMIT);
                    let hits = engine.with_store(|s| {
                        let list = s.search_scratchpads_as_of(
                            query,
                            space,
                            project,
                            kind,
                            &filter_tags,
                            limit,
                            as_of_ms,
                            engine.embedder(),
                        )?;
                        Ok(list
                            .into_iter()
                            .map(Into::into)
                            .collect::<Vec<ScratchpadSummaryDto>>())
                    })?;
                    let count = hits.len();
                    output.scratchpads = Some(hits);
                    format!("Found {count} matching scratchpad(s).")
                }
                WorkspaceQueryAction::StoreStats => {
                    let stats: StoreStatsDto = engine.with_store(|s| Ok(s.stats().into()))?;
                    let msg = format!(
                        "OBSP store: {} spaces, {} projects, {} active scratchpads, {} open tasks, {} pending reminders.",
                        stats.spaces_count,
                        stats.projects_count,
                        stats.active_scratchpads_count,
                        stats.open_tasks_count,
                        stats.pending_reminders_count,
                    );
                    output.stats = Some(stats);
                    msg
                }
            };

            output.vault_hash = engine.vault_hash();
            Ok((output, summary))
        })
        .await?;

        match res {
            Ok((output, summary)) => Self::ok_structured(&output, summary),
            Err(err) => Self::err_result(err),
        }
    }

    /// Query tasks, task tag inventories, active timers, reminders, due reminders, or generate a daily operational briefing.
    #[tool(
        name = "tasks_and_reminders",
        description = "Query workspace tasks (with single/multi-tag any/all or untagged filters), list task tag counts (list_tags), check the active timer task, inspect scheduled/due reminders, or generate a daily briefing.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<TasksAndRemindersOutput>(),
        annotations(
            title = "Tasks and Reminders",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        ),
        meta = crate::mcp::ui_apps::ui_tool_meta("ui://obsidian-mcp/board", "Obsidian Kanban")
    )]
    async fn tasks_and_reminders(
        &self,
        Parameters(params): Parameters<TasksAndRemindersParams>,
    ) -> Result<CallToolResult, McpError> {
        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        let res = Self::run_blocking(move || -> VaultResult<(TasksAndRemindersOutput, String)> {
            if !engine.jail().is_read_only() && engine.enable_projections() {
                let _ = engine.reconcile_projection_checkboxes();
            }

            let action = params.action.unwrap_or(TasksRemindersAction::ListTasks);
            let space = non_empty_trimmed(params.space.as_deref());
            let project = non_empty_trimmed(params.project.as_deref());
            let note_ref = non_empty_trimmed(params.note_ref.as_deref());
            let include_deleted = params.include_deleted.unwrap_or(false);
            let now_ms = now_epoch_ms();

            let mut output = TasksAndRemindersOutput {
                action,
                vault_hash: engine.vault_hash(),
                tasks: None,
                task: None,
                active_task: None,
                tags: None,
                untagged_count: None,
                reminders: None,
                daily_briefing: None,
            };

            let summary = match action {
                TasksRemindersAction::ListTasks => {
                    let status: Option<TaskStatus> = params.status.map(Into::into);
                    let priority: Option<TaskPriority> = params.priority.map(Into::into);
                    let untagged = params.untagged.unwrap_or(false);
                    let mut raw_tags = Vec::new();
                    if let Some(single) = non_empty_trimmed(params.tag.as_deref()) {
                        raw_tags.push(single.to_string());
                    }
                    if let Some(many) = params.tags {
                        raw_tags.extend(many);
                    }
                    let filter_tags = normalize_task_tags(&raw_tags);
                    if untagged && (!filter_tags.is_empty() || !raw_tags.is_empty()) {
                        return Err(VaultError::validation(
                            "cannot combine 'untagged: true' with 'tag'/'tags' filter",
                        ));
                    }
                    let tag_match: TagMatchMode = params
                        .tag_match
                        .map(Into::into)
                        .unwrap_or(TagMatchMode::Any);
                    let limit = params.limit.unwrap_or(100).clamp(1, MAX_OVERVIEW_LIMIT);

                    let tasks = engine.with_store(|s| {
                        let mut list = s.list_tasks_filtered(
                            space,
                            project,
                            note_ref,
                            status,
                            priority,
                            &filter_tags,
                            tag_match,
                            untagged,
                            include_deleted,
                        )?;
                        list.truncate(limit);
                        Ok(list
                            .into_iter()
                            .cloned()
                            .map(|t| TaskDto::from_record_at(t, now_ms))
                            .collect::<Vec<TaskDto>>())
                    })?;
                    let count = tasks.len();
                    output.tasks = Some(tasks);
                    format!("Listed {count} task(s).")
                }
                TasksRemindersAction::ListTags => {
                    let status: Option<TaskStatus> = params.status.map(Into::into);
                    let priority: Option<TaskPriority> = params.priority.map(Into::into);
                    let limit = params.limit.unwrap_or(100).clamp(1, MAX_OVERVIEW_LIMIT);

                    let (tags, untagged_count) = engine.with_store(|s| {
                        let mut inv = s.list_task_tags(
                            space,
                            project,
                            note_ref,
                            status,
                            priority,
                            include_deleted,
                        )?;
                        inv.tags.truncate(limit);
                        Ok((
                            inv.tags
                                .into_iter()
                                .map(Into::into)
                                .collect::<Vec<TaskTagSummaryDto>>(),
                            inv.untagged_count,
                        ))
                    })?;
                    let count = tags.len();
                    output.tags = Some(tags);
                    output.untagged_count = Some(untagged_count);
                    format!("Listed {count} task tag(s) ({untagged_count} untagged task(s)).")
                }
                TasksRemindersAction::GetTask => {
                    let Some(task_id) = non_empty_trimmed(params.task_id.as_deref()) else {
                        return Err(VaultError::validation(
                            "'task_id' is required for action 'get_task'",
                        ));
                    };
                    let task = engine.with_store(|s| {
                        s.get_task(task_id)
                            .cloned()
                            .map(|t| TaskDto::from_record_at(t, now_ms))
                    })?;
                    let msg = format!("Task '{}' [{}].", task.title, task.id);
                    output.task = Some(task);
                    msg
                }
                TasksRemindersAction::ActiveTimer => {
                    let active = engine.with_store(|s| {
                        Ok(s.active_timer_task()
                            .cloned()
                            .map(|t| TaskDto::from_record_at(t, now_ms)))
                    })?;
                    let msg = match &active {
                        Some(t) => format!("Active timer: '{}' ({}s elapsed).", t.title, t.active_secs),
                        None => "No active task timer running.".to_string(),
                    };
                    output.active_task = active;
                    msg
                }
                TasksRemindersAction::ListReminders => {
                    let limit = params.limit.unwrap_or(100).clamp(1, MAX_OVERVIEW_LIMIT);
                    let reminders = engine.with_store(|s| {
                        let mut list = s.list_reminders(None, space, project, include_deleted)?;
                        if let Some(nr) = note_ref {
                            list.retain(|r| {
                                r.note_ref.as_deref() == Some(nr)
                                    || matches!(&r.trigger, ReminderTrigger::OnNoteRead { note_path } if note_path == nr)
                            });
                        }
                        list.sort_by(|a, b| {
                            a.next_fire_at_ms
                                .unwrap_or(i64::MAX)
                                .cmp(&b.next_fire_at_ms.unwrap_or(i64::MAX))
                                .then_with(|| a.created_at_ms.cmp(&b.created_at_ms))
                        });
                        list.truncate(limit);
                        Ok(list
                            .into_iter()
                            .cloned()
                            .map(Into::into)
                            .collect::<Vec<ReminderDto>>())
                    })?;
                    let count = reminders.len();
                    output.reminders = Some(reminders);
                    format!("Listed {count} reminder(s).")
                }
                TasksRemindersAction::DueReminders => {
                    let mut due = engine.due_reminders_snapshot(now_ms);
                    if let Some(limit) = params.limit {
                        due.truncate(limit.clamp(1, MAX_OVERVIEW_LIMIT));
                    }
                    let reminders: Vec<ReminderDto> = due.into_iter().map(Into::into).collect();
                    let count = reminders.len();
                    output.reminders = Some(reminders);
                    format!("{count} due reminder(s).")
                }
                TasksRemindersAction::DailyBriefing => {
                    let due_horizon_ms = now_ms.saturating_add(24 * 3_600 * 1_000);
                    let briefing = engine.with_store(|s| {
                        let space_filter = match space {
                            Some(sp) => Some(s.get_space(sp)?.id.clone()),
                            None => None,
                        };
                        let project_filter = match project {
                            Some(pr) => Some(s.get_project(pr, space_filter.as_deref())?.id.clone()),
                            None => None,
                        };

                        let tasks = s.list_tasks(space, project, None, None, None, None, false)?;
                        let in_progress_tasks: Vec<TaskDto> = tasks
                            .iter()
                            .copied()
                            .filter(|t| t.status == TaskStatus::InProgress)
                            .cloned()
                            .map(|t| TaskDto::from_record_at(t, now_ms))
                            .collect();
                        let urgent_or_due_tasks: Vec<TaskDto> = tasks
                            .iter()
                            .copied()
                            .filter(|t| !t.deleted && !t.status.is_terminal())
                            .filter(|t| {
                                matches!(t.priority, TaskPriority::Urgent | TaskPriority::High)
                                    || t.due_at_ms.is_some_and(|due| due <= due_horizon_ms)
                            })
                            .cloned()
                            .map(|t| TaskDto::from_record_at(t, now_ms))
                            .collect();

                        let due_reminders: Vec<ReminderDto> = s
                            .due_reminders(now_ms)
                            .into_iter()
                            .filter(|r| {
                                space_filter
                                    .as_deref()
                                    .is_none_or(|sid| r.space_id.as_deref() == Some(sid))
                            })
                            .filter(|r| {
                                project_filter
                                    .as_deref()
                                    .is_none_or(|pid| r.project_id.as_deref() == Some(pid))
                            })
                            .cloned()
                            .map(Into::into)
                            .collect();

                        let mut scratchpads =
                            s.list_scratchpads(space, project, None, None, false, false)?;
                        scratchpads.sort_by_key(|a| std::cmp::Reverse(a.updated_at_ms));
                        scratchpads.truncate(10);
                        let recent_scratchpads: Vec<ScratchpadSummaryDto> =
                            scratchpads.into_iter().cloned().map(Into::into).collect();

                        Ok(DailyBriefingDto {
                            in_progress_tasks,
                            urgent_or_due_tasks,
                            due_reminders,
                            recent_scratchpads,
                        })
                    })?;

                    let msg = format!(
                        "Daily briefing: {} in-progress, {} urgent/due task(s), {} due reminder(s), {} recent scratchpad(s).",
                        briefing.in_progress_tasks.len(),
                        briefing.urgent_or_due_tasks.len(),
                        briefing.due_reminders.len(),
                        briefing.recent_scratchpads.len(),
                    );
                    output.daily_briefing = Some(briefing);
                    msg
                }
            };

            Ok((output, summary))
        })
        .await?;

        match res {
            Ok((output, summary)) => Self::ok_structured(&output, summary),
            Err(err) => Self::err_result(err),
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn non_empty_trimmed(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

fn normalize_tags(tags: Option<Vec<String>>) -> Vec<String> {
    tags.unwrap_or_default()
        .into_iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

fn tree_scope_fp(folder: &str, max_depth: usize) -> String {
    let normalized = folder
        .trim()
        .replace('\\', "/")
        .trim_matches('/')
        .to_string();
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"obsidian-mcp:tree-cursor:v1:");
    hasher.update(normalized.as_bytes());
    hasher.update(&[0]);
    hasher.update(&(max_depth as u64).to_le_bytes());
    let hex = hasher.finalize().to_hex();
    hex.as_str()[..16].to_string()
}

fn graph_scope_fp(query: GraphQueryType, path: Option<&str>) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"obsidian-mcp:graph-cursor:v1:");
    hasher.update(format!("{query:?}").as_bytes());
    hasher.update(&[0]);
    if let Some(p) = path {
        hasher.update(p.trim().replace('\\', "/").as_bytes());
    }
    let hex = hasher.finalize().to_hex();
    hex.as_str()[..16].to_string()
}

fn paginate_items<T>(
    items: Vec<T>,
    cursor: Option<&str>,
    limit: usize,
    scope_fp: &str,
    file_vault_hash: &str,
) -> VaultResult<(Vec<T>, usize, Option<String>)> {
    let total = items.len();
    let offset = match cursor {
        Some(raw) => decode_opaque_cursor(raw, scope_fp, file_vault_hash)?,
        None => 0,
    };
    let page: Vec<T> = items.into_iter().skip(offset).take(limit).collect();
    let next_idx = offset + page.len();
    let next_cursor =
        (next_idx < total).then(|| encode_opaque_cursor(next_idx, scope_fp, file_vault_hash));
    Ok((page, total, next_cursor))
}

fn mtime_ns_to_ms(ns: i128) -> i64 {
    (ns / 1_000_000).clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

fn short_hash_prefix(hash: &str) -> &str {
    hash.get(..8).unwrap_or(hash)
}

fn collect_tree_entries(
    jail: &VaultJail,
    rel_dir: &str,
    depth: usize,
    max_depth: usize,
    max_entries: usize,
    out: &mut Vec<TreeEntryDto>,
) -> VaultResult<()> {
    if out.len() >= max_entries {
        return Ok(());
    }
    let entries = jail.list_dir_entries(rel_dir)?;
    for entry in entries {
        if out.len() >= max_entries {
            break;
        }
        let is_dir = entry.is_dir;
        let child_dir = entry.rel_path.clone();
        out.push(TreeEntryDto::from_dir_entry(entry, depth));
        if is_dir && depth < max_depth && out.len() < max_entries {
            collect_tree_entries(jail, &child_dir, depth + 1, max_depth, max_entries, out)?;
        }
    }
    Ok(())
}

fn validate_read_note_params(params: &ReadNoteParams) -> VaultResult<()> {
    let view = params.view.unwrap_or_default();
    match view {
        ReadNoteView::Section => {
            if params.target_type.is_none() {
                return Err(VaultError::validation(
                    "'target_type' ('heading' or 'block') is required when view='section'",
                ));
            }
            if params.target.as_deref().is_none_or(|t| t.trim().is_empty()) {
                return Err(VaultError::validation(
                    "'target' is required when view='section'",
                ));
            }
        }
        ReadNoteView::Lines => {
            if params.start_line == Some(0) || params.end_line == Some(0) {
                return Err(VaultError::validation(
                    "line numbers are 1-based and must be >= 1",
                ));
            }
            if let (Some(start), Some(end)) = (params.start_line, params.end_line)
                && start > end
            {
                return Err(VaultError::validation(
                    "'start_line' must not exceed 'end_line'",
                ));
            }
        }
        ReadNoteView::Full | ReadNoteView::Outline | ReadNoteView::Frontmatter => {}
    }
    Ok(())
}

fn read_single_note_item(
    engine: &VaultEngine,
    raw_path: &str,
    params: &ReadNoteParams,
) -> VaultResult<ReadNoteItemDto> {
    let read = engine.jail().read_text(raw_path)?;
    let view = params.view.unwrap_or_default();
    let lines = split_lines_preserving_trailing(&read.content);
    let total_lines = lines.len();

    let links = if params.include_links == Some(true) {
        let outlinks: Vec<GraphOutlinkDto> = engine
            .outlinks(&read.rel_path)
            .unwrap_or_default()
            .into_iter()
            .map(Into::into)
            .collect();
        let backlinks: Vec<GraphBacklinkDto> = engine
            .backlinks(&read.rel_path)
            .unwrap_or_default()
            .into_iter()
            .map(Into::into)
            .collect();
        Some(NoteLinksDto {
            outlink_count: outlinks.len(),
            backlink_count: backlinks.len(),
            outlinks,
            backlinks,
        })
    } else {
        None
    };

    let mut item = ReadNoteItemDto {
        rel_path: read.rel_path.clone(),
        content_hash: Some(read.content_hash),
        size: Some(read.size),
        mtime_ms: Some(mtime_ns_to_ms(read.mtime_ns)),
        content: None,
        truncated: None,
        start_line: None,
        end_line: None,
        total_lines: Some(total_lines),
        title: None,
        frontmatter: None,
        raw_frontmatter: None,
        frontmatter_keys: None,
        headings: None,
        blocks: None,
        task_count: None,
        open_task_count: None,
        completed_task_count: None,
        tags: None,
        aliases: None,
        links,
        error: None,
        error_code: None,
    };

    match view {
        ReadNoteView::Full => {
            let (content, truncated) = truncate_chars(&read.content, MAX_FULL_NOTE_CHARS);
            item.content = Some(content);
            item.truncated = Some(truncated);
        }
        ReadNoteView::Outline => {
            let parsed = parse_markdown_note(&read.rel_path, &read.content)?;
            let mut fm_keys: Vec<String> = parsed
                .frontmatter
                .as_ref()
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            fm_keys.sort();

            let task_count = parsed.tasks.len();
            let completed_task_count = parsed.tasks.iter().filter(|t| t.completed).count();
            let open_task_count = task_count - completed_task_count;

            item.title = Some(parsed.title);
            item.frontmatter_keys = Some(fm_keys);
            item.headings = Some(parsed.headings.into_iter().map(Into::into).collect());
            item.blocks = Some(parsed.blocks.into_iter().map(Into::into).collect());
            item.task_count = Some(task_count);
            item.open_task_count = Some(open_task_count);
            item.completed_task_count = Some(completed_task_count);
            item.tags = Some(parsed.tags);
            item.aliases = Some(parsed.aliases);
        }
        ReadNoteView::Frontmatter => {
            let parsed = parse_markdown_note(&read.rel_path, &read.content)?;
            let fm_map = parsed
                .frontmatter
                .map(|m| m.into_iter().collect::<BTreeMap<_, _>>());
            item.frontmatter = fm_map;
            item.raw_frontmatter = parsed.raw_frontmatter;
        }
        ReadNoteView::Section => {
            let target_type = match params.target_type {
                Some(SectionTargetType::Heading) => "heading",
                Some(SectionTargetType::Block) => "block",
                None => {
                    return Err(VaultError::validation(
                        "'target_type' ('heading' or 'block') is required when view='section'",
                    ));
                }
            };
            let target = params
                .target
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .ok_or_else(|| {
                    VaultError::validation("'target' is required when view='section'")
                })?;

            let parsed = parse_markdown_note(&read.rel_path, &read.content)?;
            let (start_line, end_line, section_text) =
                extract_section_text(&parsed, &read.content, target_type, target)?;
            let (bounded, truncated) = truncate_chars(&section_text, MAX_FULL_NOTE_CHARS);
            item.content = Some(bounded);
            item.truncated = Some(truncated);
            item.start_line = Some(start_line);
            item.end_line = Some(end_line);
        }
        ReadNoteView::Lines => {
            let start = params.start_line.unwrap_or(1);
            if total_lines == 0 {
                if start > 1 {
                    return Err(VaultError::validation(format!(
                        "start_line {start} exceeds file line count (0)"
                    )));
                }
                item.content = Some(String::new());
                item.truncated = Some(false);
                item.start_line = Some(1);
                item.end_line = Some(0);
            } else {
                if start > total_lines {
                    return Err(VaultError::validation(format!(
                        "start_line {start} exceeds file line count ({total_lines})"
                    )));
                }
                let end = params.end_line.unwrap_or(total_lines).min(total_lines);
                let joined = lines[start - 1..end].join("\n");
                let (bounded, truncated) = truncate_chars(&joined, MAX_FULL_NOTE_CHARS);
                item.content = Some(bounded);
                item.truncated = Some(truncated);
                item.start_line = Some(start);
                item.end_line = Some(end);
            }
        }
    }

    Ok(item)
}

fn split_lines_preserving_trailing(raw: &str) -> Vec<String> {
    let s = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
    if s.is_empty() {
        return Vec::new();
    }
    let body = s.strip_suffix('\n').unwrap_or(s);
    let body = body.strip_suffix('\r').unwrap_or(body);
    if s == "\n" || s == "\r\n" {
        return vec![String::new()];
    }
    body.split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect()
}

fn truncate_chars(text: &str, max_chars: usize) -> (String, bool) {
    match text.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => (text[..byte_idx].to_string(), true),
        None => (text.to_string(), false),
    }
}

fn is_supported_image_ext(lower_path: &str) -> bool {
    lower_path.ends_with(".png")
        || lower_path.ends_with(".jpg")
        || lower_path.ends_with(".jpeg")
        || lower_path.ends_with(".webp")
        || lower_path.ends_with(".gif")
        || lower_path.ends_with(".svg")
}

fn collect_visual_embedders(engine: &VaultEngine, rel_path: &str) -> Vec<String> {
    let mut sources = BTreeSet::new();
    if let Ok(backlinks) = engine.backlinks(rel_path) {
        for bl in backlinks {
            sources.insert(bl.source_path);
        }
    }
    for src in engine.attachment_embedders(rel_path) {
        sources.insert(src);
    }

    let rel_lower = rel_path.to_lowercase();
    let basename_lower = rel_lower.rsplit('/').next().unwrap_or(&rel_lower);
    for link in engine.unresolved() {
        let target_clean = link
            .target
            .split_once('#')
            .map_or(link.target.as_str(), |(left, _)| left)
            .trim()
            .replace('\\', "/")
            .trim_start_matches("./")
            .trim_start_matches('/')
            .to_lowercase();
        if target_clean == rel_lower || target_clean == basename_lower {
            sources.insert(link.source_path);
        }
    }

    sources.into_iter().collect()
}
