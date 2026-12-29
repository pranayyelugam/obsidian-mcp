//! Mutating MCP tool implementations (`create_note`, `edit_note`, `batch_edit_notes`,
//! `update_frontmatter`, `move_note`, `delete_note`, `edit_excalidraw`, `edit_canvas`,
//! `manage_trash`, `manage_workspace`, `manage_tasks`, `manage_reminders`).

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use jiff::ZonedDateTime;
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use regex::RegexBuilder;
use rmcp::{
    ErrorData as McpError, RoleServer, handler::server::wrapper::Parameters, model::CallToolResult,
    service::RequestContext, tool, tool_router,
};
use rustc_hash::FxHashSet;

use crate::config::{NewFileLocation, NewLinkFormat, resolve_daily_note_path};
use crate::error::{ErrorCode, VaultError, VaultResult};
use crate::index::VaultEngine;
use crate::index::graph::{DocKind, LinkSource};
use crate::mcp::server::ObsidianServer;
use crate::mcp::types::{
    BatchEditNoteItem, BatchEditNoteResultDto, BatchEditNotesOutput, BatchEditNotesParams,
    CreateNoteOutput, CreateNoteParams, DeleteNoteOutput, DeleteNoteParams, EditCanvasOutput,
    EditCanvasParams, EditExcalidrawOutput, EditExcalidrawParams, EditNoteMode, EditNoteOutput,
    EditNoteParams, ExcalidrawEditAction, ManageRemindersAction, ManageRemindersOutput,
    ManageRemindersParams, ManageTasksAction, ManageTasksOutput, ManageTasksParams,
    ManageTrashAction, ManageTrashOutput, ManageTrashParams, ManageWorkspaceAction,
    ManageWorkspaceOutput, ManageWorkspaceParams, MoveNoteOutput, MoveNoteParams,
    ProjectionSyncDto, ReminderRecurrenceDto, ReminderTriggerTypeDto, RestoredFileDto,
    ScratchpadSummaryDto, SectionOpDto, SectionTargetType, TaskDto, TrashEntryDto,
    UpdateFrontmatterOutput, UpdateFrontmatterParams, UpdatedLinkFileDto, parse_timestamp_ms,
    parse_timestamp_or_relative_ms,
};
use crate::parsers::canvas::{CanvasOp, apply_canvas_ops, parse_canvas};
use crate::parsers::diff::{DiffSummary, compute_unified_diff};
use crate::parsers::excalidraw::{
    ExcalidrawEdgeSpec, ExcalidrawNodeSpec, ExcalidrawPatchOp, create_excalidraw_md,
    parse_excalidraw, patch_excalidraw_md, serialize_parsed_excalidraw,
};
use crate::parsers::markdown::{
    FrontmatterPatch, SectionOp, mutate_frontmatter, parse_markdown_note, patch_markdown_section,
    split_frontmatter,
};
use crate::security::PathOp;
use crate::store::{
    ReminderTrigger, ScratchpadKind, TaskPriority, TaskStatus, normalize_task_tags, now_epoch_ms,
};

const MAX_BATCH_EDITS: usize = 25;

#[tool_router(router = write_tool_router, vis = "pub(crate)")]
impl ObsidianServer {
    /// Create a new Markdown note (or daily note) with optional template substitution,
    /// YAML frontmatter, and hash-checked overwrite protection.
    #[tool(
        name = "create_note",
        description = "Create a note or daily note with optional template substitution ({{date}}, {{time}}, {{title}}), frontmatter properties, and optimistic concurrency overwrite protection.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<CreateNoteOutput>(),
        annotations(
            title = "Create Note",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn create_note(
        &self,
        Parameters(params): Parameters<CreateNoteParams>,
    ) -> Result<CallToolResult, McpError> {
        if self.read_only {
            return Self::err_result(VaultError::read_only("server is running in read-only mode"));
        }

        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        let res = Self::run_blocking(move || -> VaultResult<(CreateNoteOutput, String)> {
            let is_daily = params.daily == Some(true);
            let target_raw = if is_daily {
                if params.path.is_some() {
                    return Err(VaultError::validation(
                        "cannot specify 'path' when 'daily' is true",
                    ));
                }
                let today = ZonedDateTime::now().date();
                resolve_daily_note_path(
                    &engine.config().daily_notes,
                    params.date.as_deref(),
                    today,
                )?
            } else {
                let Some(raw_path) = trimmed_non_empty(params.path.as_deref()) else {
                    return Err(VaultError::validation(
                        "must specify 'path' or 'daily: true'",
                    ));
                };
                let app = &engine.config().app;
                let folder = app.new_file_folder_path.trim().trim_matches('/');
                if !raw_path.contains('/')
                    && app.new_file_location == NewFileLocation::Folder
                    && !folder.is_empty()
                {
                    format!("{folder}/{raw_path}")
                } else {
                    raw_path.to_string()
                }
            };

            let validated = engine
                .jail()
                .path_gate()
                .validate(&target_raw, PathOp::WriteText)?;

            let stem = note_file_stem(validated.as_str());
            let user_content = params.content.as_deref().unwrap_or("");
            let explicit_template = trimmed_non_empty(params.template.as_deref());
            let template_content = if let Some(tmpl_path) = explicit_template {
                Some(engine.jail().read_text(tmpl_path)?.content)
            } else if is_daily {
                resolve_configured_daily_template(&engine)
            } else {
                None
            };

            let mut final_content = if let Some(raw_tmpl) = template_content {
                let now = ZonedDateTime::now();
                let date_str = format!("{:04}-{:02}-{:02}", now.year(), now.month(), now.day());
                let time_str = format!("{:02}:{:02}", now.hour(), now.minute());
                let rendered = raw_tmpl
                    .replace("{{date}}", &date_str)
                    .replace("{{time}}", &time_str)
                    .replace("{{title}}", stem);

                if user_content.is_empty() {
                    rendered
                } else if rendered.is_empty() || rendered.ends_with('\n') {
                    format!("{rendered}{user_content}")
                } else {
                    format!("{rendered}\n{user_content}")
                }
            } else {
                user_content.to_string()
            };

            if let Some(fm) = params.frontmatter
                && !fm.is_empty()
            {
                let fm_map: serde_json::Map<String, serde_json::Value> = fm.into_iter().collect();
                final_content =
                    mutate_frontmatter(&final_content, &[FrontmatterPatch::Set(fm_map)])?;
            }

            let overwrite = params.overwrite.unwrap_or(false);
            let existed = engine.jail().exists(validated.as_str())?;
            let expected_opt = trimmed_non_empty(params.expected_hash.as_deref());

            let (create_only, expected_hash, created, before_content) = if !overwrite {
                (true, None, true, None)
            } else if existed {
                let Some(expected) = expected_opt else {
                    return Err(VaultError::validation(
                        "overwrite=true on an existing file requires expected_hash from read_note",
                    ));
                };
                let prev = engine
                    .jail()
                    .read_text(validated.as_str())
                    .ok()
                    .map(|r| r.content);
                (false, Some(expected), false, prev)
            } else if let Some(expected) = expected_opt {
                (false, Some(expected), false, None)
            } else {
                (true, None, true, None)
            };

            let wr = engine.jail().write_atomic(
                validated.as_str(),
                &final_content,
                create_only,
                expected_hash,
            )?;
            upsert_or_refresh(&engine, &wr.rel_path)?;

            let diff_summary = before_content
                .as_deref()
                .map(|prev| write_diff_summary(prev, &final_content));

            let output = CreateNoteOutput {
                rel_path: wr.rel_path.clone(),
                content_hash: wr.content_hash,
                vault_hash: engine.vault_hash(),
                size: wr.size,
                created,
                diff: diff_summary.as_ref().map(|d| d.diff.clone()),
                lines_added: diff_summary.as_ref().map(|d| d.lines_added),
                lines_removed: diff_summary.as_ref().map(|d| d.lines_removed),
                diff_truncated: diff_summary.as_ref().map(|d| d.truncated),
            };

            let verb = if created { "Created" } else { "Overwrote" };
            let msg = format!("{verb} note '{}' ({} bytes).", wr.rel_path, wr.size);
            Ok((output, msg))
        })
        .await?;

        match res {
            Ok((output, msg)) => Self::ok_structured(&output, msg),
            Err(err) => Self::err_result(err),
        }
    }

    /// Edit an existing Markdown note via `replace`, `patch_section`, `append`, or `prepend`.
    #[tool(
        name = "edit_note",
        description = "Edit an existing note or daily note using exact/regex replacement, heading/block section patching, append, or frontmatter-safe prepend.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<EditNoteOutput>(),
        annotations(
            title = "Edit Note",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn edit_note(
        &self,
        Parameters(params): Parameters<EditNoteParams>,
    ) -> Result<CallToolResult, McpError> {
        if self.read_only {
            return Self::err_result(VaultError::read_only("server is running in read-only mode"));
        }

        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        let res = Self::run_blocking(move || -> VaultResult<(EditNoteOutput, String)> {
            let target_path = if params.daily == Some(true) {
                if params.path.is_some() {
                    return Err(VaultError::validation(
                        "cannot specify 'path' when 'daily' is true",
                    ));
                }
                let today = ZonedDateTime::now().date();
                resolve_daily_note_path(
                    &engine.config().daily_notes,
                    params.date.as_deref(),
                    today,
                )?
            } else {
                let Some(path) = trimmed_non_empty(params.path.as_deref()) else {
                    return Err(VaultError::validation(
                        "must specify 'path' or 'daily: true'",
                    ));
                };
                path.to_string()
            };

            let spec = NoteEditSpec {
                path: &target_path,
                mode: params.mode,
                old_string: params.old_string.as_deref(),
                new_string: params.new_string.as_deref(),
                replace_all: params.replace_all.unwrap_or(false),
                is_regex: params.is_regex.unwrap_or(false),
                include_frontmatter: params.include_frontmatter.unwrap_or(false),
                target_type: params.target_type,
                target: params.target.as_deref(),
                operation: params.operation,
                content: params.content.as_deref(),
                expected_hash: trimmed_non_empty(params.expected_hash.as_deref()),
            };
            let outcome = apply_single_note_edit(&engine, &spec)?;
            upsert_or_refresh(&engine, &outcome.rel_path)?;

            let output = EditNoteOutput {
                rel_path: outcome.rel_path.clone(),
                mode: params.mode,
                content_hash: outcome.content_hash,
                vault_hash: engine.vault_hash(),
                size: outcome.size,
                replacements: outcome.replacements,
                diff: Some(outcome.diff.diff),
                lines_added: Some(outcome.diff.lines_added),
                lines_removed: Some(outcome.diff.lines_removed),
                diff_truncated: Some(outcome.diff.truncated),
            };
            let summary = match outcome.replacements {
                Some(n) => format!(
                    "Edited '{}' ({n} replacement(s), {} bytes).",
                    outcome.rel_path, outcome.size
                ),
                None => format!("Edited '{}' ({} bytes).", outcome.rel_path, outcome.size),
            };
            Ok((output, summary))
        })
        .await?;

        match res {
            Ok((output, summary)) => Self::ok_structured(&output, summary),
            Err(err) => Self::err_result(err),
        }
    }

    /// Apply a batch of up to 25 Markdown note edits sequentially with incremental index updates.
    #[tool(
        name = "batch_edit_notes",
        description = "Apply up to 25 ordered edits (replace, patch_section, append, prepend) across one or more Markdown notes using incremental indexing and optional stop_on_error.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<BatchEditNotesOutput>(),
        annotations(
            title = "Batch Edit Notes",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn batch_edit_notes(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(params): Parameters<BatchEditNotesParams>,
    ) -> Result<CallToolResult, McpError> {
        if self.read_only {
            return Self::err_result(VaultError::read_only("server is running in read-only mode"));
        }

        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        if params.edits.is_empty() {
            return Self::err_result(VaultError::validation(
                "'edits' must contain at least 1 item",
            ));
        }
        if params.edits.len() > MAX_BATCH_EDITS {
            return Self::err_result(VaultError::limit_exceeded(format!(
                "'edits' length ({}) exceeds maximum of {MAX_BATCH_EDITS}",
                params.edits.len()
            )));
        }

        let stop_on_error = params.stop_on_error.unwrap_or(false);
        let total = params.edits.len();
        let mut results = Vec::with_capacity(total);
        let mut succeeded = 0_usize;
        let mut failed = 0_usize;
        let mut changed_paths: Vec<String> = Vec::new();

        for (idx, item) in params.edits.into_iter().enumerate() {
            Self::notify_progress_if_requested(
                &context,
                idx as f64,
                Some(total as f64),
                format!("Editing '{}' ({}/{total})", item.path, idx + 1),
            )
            .await;

            let eng = Arc::clone(&engine);
            let fallback_path = item.path.clone();
            let outcome = Self::run_blocking(move || run_batch_edit_item(&eng, idx, item)).await?;
            match outcome {
                Ok(dto) => {
                    succeeded += 1;
                    if !changed_paths.contains(&dto.rel_path) {
                        changed_paths.push(dto.rel_path.clone());
                    }
                    results.push(dto);
                }
                Err(err) => {
                    failed += 1;
                    results.push(BatchEditNoteResultDto {
                        index: idx,
                        rel_path: fallback_path,
                        ok: false,
                        content_hash: None,
                        size: None,
                        replacements: None,
                        diff: None,
                        lines_added: None,
                        lines_removed: None,
                        diff_truncated: None,
                        error: Some(err.to_string()),
                        error_code: Some(err.code.to_string()),
                    });
                    if stop_on_error {
                        break;
                    }
                }
            }
        }

        let eng_idx = Arc::clone(&engine);
        let vault_hash_res = Self::run_blocking(move || -> VaultResult<String> {
            if changed_paths.len() == 1 {
                upsert_or_refresh(&eng_idx, &changed_paths[0])?;
            } else if changed_paths.len() > 1 {
                let _ = eng_idx.refresh_if_changed()?;
            }
            Ok(eng_idx.vault_hash())
        })
        .await?;
        let vault_hash = match vault_hash_res {
            Ok(hash) => hash,
            Err(err) => return Self::err_result(err),
        };

        Self::notify_progress_if_requested(
            &context,
            results.len() as f64,
            Some(total as f64),
            "Completed batch note edits",
        )
        .await;

        let output = BatchEditNotesOutput {
            vault_hash,
            total_edits: total,
            succeeded,
            failed,
            results,
        };
        let summary = format!(
            "Batch edit completed: {succeeded} succeeded, {failed} failed (of {total} requested)."
        );
        Self::ok_structured(&output, summary)
    }

    /// Update YAML frontmatter properties, tags, and aliases atomically.
    #[tool(
        name = "update_frontmatter",
        description = "Set or delete YAML frontmatter properties and add or remove frontmatter tags and aliases atomically.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<UpdateFrontmatterOutput>(),
        annotations(
            title = "Update Frontmatter",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn update_frontmatter(
        &self,
        Parameters(params): Parameters<UpdateFrontmatterParams>,
    ) -> Result<CallToolResult, McpError> {
        if self.read_only {
            return Self::err_result(VaultError::read_only("server is running in read-only mode"));
        }

        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        let res = Self::run_blocking(move || -> VaultResult<(UpdateFrontmatterOutput, String)> {
            let rd = engine.jail().read_text(&params.path)?;
            let expected_opt = trimmed_non_empty(params.expected_hash.as_deref());
            if let Some(expected) = expected_opt
                && expected != rd.content_hash
            {
                return Err(VaultError::conflict(
                    "expected_hash mismatch; file was modified concurrently",
                ));
            }

            let mut patches = Vec::new();
            if let Some(set_map) = params.set
                && !set_map.is_empty()
            {
                let map: serde_json::Map<String, serde_json::Value> = set_map.into_iter().collect();
                patches.push(FrontmatterPatch::Set(map));
            }
            if let Some(del_keys) = params.delete
                && !del_keys.is_empty()
            {
                patches.push(FrontmatterPatch::Delete(del_keys));
            }
            if let Some(tags) = params.add_tags
                && !tags.is_empty()
            {
                patches.push(FrontmatterPatch::AddTags(tags));
            }
            if let Some(tags) = params.remove_tags
                && !tags.is_empty()
            {
                patches.push(FrontmatterPatch::RemoveTags(tags));
            }
            if let Some(aliases) = params.add_aliases
                && !aliases.is_empty()
            {
                patches.push(FrontmatterPatch::AddAliases(aliases));
            }
            if let Some(aliases) = params.remove_aliases
                && !aliases.is_empty()
            {
                patches.push(FrontmatterPatch::RemoveAliases(aliases));
            }

            if patches.is_empty() {
                return Err(VaultError::validation(
                    "at least one frontmatter operation (set, delete, add_tags, remove_tags, add_aliases, remove_aliases) must be specified",
                ));
            }

            let updated = mutate_frontmatter(&rd.content, &patches)?;
            let parsed = parse_markdown_note(&rd.rel_path, &updated)?;
            let expected = expected_opt.unwrap_or(&rd.content_hash);
            let wr = engine
                .jail()
                .write_atomic(&rd.rel_path, &updated, false, Some(expected))?;
            upsert_or_refresh(&engine, &wr.rel_path)?;

            let frontmatter: BTreeMap<String, serde_json::Value> = parsed
                .frontmatter
                .map(|m| m.into_iter().collect())
                .unwrap_or_default();
            let tags = parsed.frontmatter_tags;
            let aliases = parsed.aliases;
            let diff_summary = write_diff_summary(&rd.content, &updated);
            let summary = format!(
                "Updated frontmatter on '{}' ({} tag(s), {} alias(es)).",
                wr.rel_path,
                tags.len(),
                aliases.len()
            );
            let output = UpdateFrontmatterOutput {
                rel_path: wr.rel_path,
                content_hash: wr.content_hash,
                vault_hash: engine.vault_hash(),
                frontmatter,
                tags,
                aliases,
                diff: Some(diff_summary.diff),
                lines_added: Some(diff_summary.lines_added),
                lines_removed: Some(diff_summary.lines_removed),
                diff_truncated: Some(diff_summary.truncated),
            };
            Ok((output, summary))
        })
        .await?;

        match res {
            Ok((output, summary)) => Self::ok_structured(&output, summary),
            Err(err) => Self::err_result(err),
        }
    }

    /// Move or rename a note, asset, or folder and automatically rewrite incoming links across
    /// Markdown, Excalidraw, Canvas files, and `.obsp` workspace references (with optional `dry_run`).
    #[tool(
        name = "move_note",
        description = "Move or rename a note, asset, or folder and rewrite incoming links across Markdown, Excalidraw, Canvas files, and workspace references honoring Obsidian link settings, with optional dry_run preview.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<MoveNoteOutput>(),
        annotations(
            title = "Move Note",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn move_note(
        &self,
        Parameters(params): Parameters<MoveNoteParams>,
    ) -> Result<CallToolResult, McpError> {
        if self.read_only {
            return Self::err_result(VaultError::read_only("server is running in read-only mode"));
        }

        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        let res = Self::run_blocking(move || -> VaultResult<(MoveNoteOutput, String)> {
            if engine.jail().is_dir(&params.from_path)? {
                return execute_folder_move(&engine, params);
            }

            let gate = engine.jail().path_gate();
            let from_val = gate.validate(&params.from_path, PathOp::MoveSource)?;
            let to_val = gate.validate(&params.to_path, PathOp::MoveDest)?;

            let from_rel = from_val.as_str();
            let to_rel = to_val.as_str();
            if from_rel == to_rel {
                return Err(VaultError::validation(
                    "source and destination paths must differ",
                ));
            }

            let src_stat = engine.jail().stat(from_rel, true)?;
            let src_hash = src_stat.content_hash.unwrap_or_default();
            let expected_hash = trimmed_non_empty(params.expected_hash.as_deref());
            if let Some(expected) = expected_hash
                && expected != src_hash
            {
                return Err(VaultError::conflict(
                    "expected_hash mismatch; source file was modified concurrently",
                ));
            }

            let overwrite = params.overwrite.unwrap_or(false);
            let dest_expected = trimmed_non_empty(params.dest_expected_hash.as_deref());
            let dest_exists = engine.jail().exists(to_rel)?;
            if !overwrite {
                if dest_exists {
                    return Err(VaultError::conflict("destination file already exists"));
                }
            } else if let Some(dest_exp) = dest_expected
                && dest_exists
            {
                let dst_stat = engine.jail().stat(to_rel, true)?;
                if dst_stat.content_hash.as_deref() != Some(dest_exp) {
                    return Err(VaultError::conflict(
                        "dest_expected_hash mismatch; destination file was modified concurrently",
                    ));
                }
            }

            let update_links = params.update_links.unwrap_or(true);
            let dry_run = params.dry_run.unwrap_or(false);
            let rewrites = if update_links {
                plan_move_link_rewrites(&engine, from_rel, to_rel)?
            } else {
                Vec::new()
            };

            let updated_files: Vec<UpdatedLinkFileDto> = rewrites
                .iter()
                .map(|r| UpdatedLinkFileDto {
                    rel_path: r.rel_path.clone(),
                    links_updated: r.links_updated,
                })
                .collect();
            let total_links_updated: usize = updated_files.iter().map(|f| f.links_updated).sum();

            if dry_run {
                let output = MoveNoteOutput {
                    from_path: from_rel.to_string(),
                    to_path: to_rel.to_string(),
                    dry_run: true,
                    updated_files,
                    total_links_updated,
                    content_hash: src_hash,
                    vault_hash: engine.vault_hash(),
                    is_folder: None,
                    moved_files: None,
                };
                let msg = format!(
                    "Dry run: moving '{from_rel}' -> '{to_rel}' would update {total_links_updated} link(s) across {} file(s).",
                    output.updated_files.len()
                );
                return Ok((output, msg));
            }

            let mv = engine
                .jail()
                .move_file(from_rel, to_rel, overwrite, expected_hash)?;

            let store_res = engine.rewrite_store_note_path(from_rel, &mv.rel_path);
            let link_res = apply_planned_link_rewrites(&engine, &rewrites);
            let refresh_res = engine.refresh();
            store_res?;
            link_res?;
            refresh_res?;

            let file_count = updated_files.len();
            let final_stat = engine.jail().stat(&mv.rel_path, true).ok();
            let final_hash = final_stat
                .and_then(|s| s.content_hash)
                .unwrap_or(mv.content_hash);
            let output = MoveNoteOutput {
                from_path: from_rel.to_string(),
                to_path: mv.rel_path.clone(),
                dry_run: false,
                updated_files,
                total_links_updated,
                content_hash: final_hash,
                vault_hash: engine.vault_hash(),
                is_folder: None,
                moved_files: None,
            };

            let msg = format!(
                "Moved '{from_rel}' -> '{}' (updated {total_links_updated} link(s) across {file_count} file(s)).",
                mv.rel_path
            );
            Ok((output, msg))
        })
        .await?;

        match res {
            Ok((output, msg)) => Self::ok_structured(&output, msg),
            Err(err) => Self::err_result(err),
        }
    }

    /// Delete a vault file safely to `.trash/` (default), permanently when policy allows,
    /// or remove an empty folder (with optional `cleanup_empty_parents`).
    #[tool(
        name = "delete_note",
        description = "Soft-delete a file to .trash/ (default), permanently delete a file when vault policy permits and confirm_path matches, or remove an empty directory (optionally pruning empty parent directories via cleanup_empty_parents).",
        output_schema = rmcp::handler::server::tool::schema_for_output::<DeleteNoteOutput>(),
        annotations(
            title = "Delete Note",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn delete_note(
        &self,
        Parameters(params): Parameters<DeleteNoteParams>,
    ) -> Result<CallToolResult, McpError> {
        if self.read_only {
            return Self::err_result(VaultError::read_only("server is running in read-only mode"));
        }

        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        let res = Self::run_blocking(move || -> VaultResult<(DeleteNoteOutput, String)> {
            let trimmed_path = params.path.trim();
            let target_is_dir =
                trimmed_path.ends_with('/') || engine.jail().is_dir(trimmed_path).unwrap_or(false);
            let cleanup_parents = params.cleanup_empty_parents.unwrap_or(false);
            let expected_hash = trimmed_non_empty(params.expected_hash.as_deref());

            if target_is_dir {
                if expected_hash.is_some() {
                    return Err(VaultError::validation(
                        "expected_hash is only supported when deleting files, not directories",
                    ));
                }
                let removed_dir = engine.jail().remove_empty_dir(trimmed_path)?;
                let removed_empty_dirs = if cleanup_parents {
                    engine.jail().remove_empty_parents(&removed_dir)?
                } else {
                    Vec::new()
                };
                engine.refresh()?;
                let summary = if removed_empty_dirs.is_empty() {
                    format!("Removed empty directory '{removed_dir}'.")
                } else {
                    format!(
                        "Removed empty directory '{removed_dir}' (and {} empty parent directory(ies)).",
                        removed_empty_dirs.len()
                    )
                };
                let output = DeleteNoteOutput {
                    rel_path: removed_dir,
                    trashed_to: None,
                    permanent: true,
                    removed_empty_dirs,
                    vault_hash: engine.vault_hash(),
                };
                return Ok((output, summary));
            }

            let del = if params.permanent.unwrap_or(false) {
                let Some(confirm) = trimmed_non_empty(params.confirm_path.as_deref()) else {
                    return Err(VaultError::validation(
                        "'confirm_path' is required when permanent=true",
                    ));
                };
                engine
                    .jail()
                    .permanent_delete(&params.path, confirm, expected_hash)?
            } else {
                engine.jail().soft_delete(&params.path, expected_hash)?
            };

            let removed_empty_dirs = if cleanup_parents {
                engine.jail().remove_empty_parents(&del.rel_path)?
            } else {
                Vec::new()
            };

            engine.refresh()?;

            let mut summary = match &del.trashed_to {
                Some(trashed) => format!("Moved '{}' to '{trashed}'.", del.rel_path),
                None => format!("Permanently deleted '{}'.", del.rel_path),
            };
            if !removed_empty_dirs.is_empty() {
                summary.push_str(&format!(
                    " Removed {} empty parent directory(ies).",
                    removed_empty_dirs.len()
                ));
            }
            let output = DeleteNoteOutput {
                rel_path: del.rel_path,
                trashed_to: del.trashed_to,
                permanent: del.permanent,
                removed_empty_dirs,
                vault_hash: engine.vault_hash(),
            };
            Ok((output, summary))
        })
        .await?;

        match res {
            Ok((output, summary)) => Self::ok_structured(&output, summary),
            Err(err) => Self::err_result(err),
        }
    }

    /// Create or patch an `.excalidraw.md` diagram using high-level semantic operations.
    #[tool(
        name = "edit_excalidraw",
        description = "Create a new .excalidraw.md diagram from frames/nodes/edges or patch an existing .excalidraw.md diagram incrementally while preserving layout and compression.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<EditExcalidrawOutput>(),
        annotations(
            title = "Edit Excalidraw",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn edit_excalidraw(
        &self,
        Parameters(params): Parameters<EditExcalidrawParams>,
    ) -> Result<CallToolResult, McpError> {
        if self.read_only {
            return Self::err_result(VaultError::read_only("server is running in read-only mode"));
        }

        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        let res = Self::run_blocking(move || -> VaultResult<(EditExcalidrawOutput, String)> {
            let validated = engine
                .jail()
                .path_gate()
                .validate(&params.path, PathOp::WriteText)?;

            if !validated
                .as_str()
                .to_ascii_lowercase()
                .ends_with(".excalidraw.md")
            {
                return Err(VaultError::validation(
                    "'path' must end with '.excalidraw.md'",
                ));
            }

            let expected_hash = trimmed_non_empty(params.expected_hash.as_deref());
            let (wr, rendered_content) = match params.action {
                ExcalidrawEditAction::Create => {
                    let title = trimmed_non_empty(params.title.as_deref())
                        .unwrap_or_else(|| excalidraw_file_stem(validated.as_str()));
                    let frames = params.frames.unwrap_or_default();
                    let nodes: Vec<ExcalidrawNodeSpec> = params
                        .nodes
                        .unwrap_or_default()
                        .into_iter()
                        .map(Into::into)
                        .collect();
                    let edges: Vec<ExcalidrawEdgeSpec> = params
                        .edges
                        .unwrap_or_default()
                        .into_iter()
                        .map(Into::into)
                        .collect();
                    let compress = params.compress.unwrap_or(true);

                    let content = create_excalidraw_md(
                        title,
                        &nodes,
                        &edges,
                        &frames,
                        params.back_of_note.as_deref(),
                        compress,
                    )?;

                    let (create_only, expected) = match expected_hash {
                        Some(h) => (false, Some(h)),
                        None => (true, None),
                    };
                    let wr = engine.jail().write_atomic(
                        validated.as_str(),
                        &content,
                        create_only,
                        expected,
                    )?;
                    (wr, content)
                }
                ExcalidrawEditAction::Patch => {
                    let rd = engine.jail().read_text(validated.as_str())?;
                    if let Some(expected) = expected_hash
                        && expected != rd.content_hash
                    {
                        return Err(VaultError::conflict(
                            "expected_hash mismatch; file was modified concurrently",
                        ));
                    }

                    let ops: Vec<ExcalidrawPatchOp> = params
                        .ops
                        .unwrap_or_default()
                        .into_iter()
                        .map(Into::into)
                        .collect();
                    if ops.is_empty() && params.back_of_note.is_none() {
                        return Err(VaultError::validation(
                            "patch action requires at least one operation in 'ops' or 'back_of_note'",
                        ));
                    }

                    let content =
                        patch_excalidraw_md(&rd.content, &ops, params.back_of_note.as_deref())?;

                    let expected = expected_hash.unwrap_or(&rd.content_hash);
                    let wr = engine.jail().write_atomic(
                        &rd.rel_path,
                        &content,
                        false,
                        Some(expected),
                    )?;
                    (wr, content)
                }
            };

            let parsed = parse_excalidraw(&wr.rel_path, &rendered_content)?;
            upsert_or_refresh(&engine, &wr.rel_path)?;

            let node_count = parsed.graph.nodes.len();
            let edge_count = parsed.graph.edges.len();
            let frame_count = parsed.graph.frames.len();
            let rel_path = wr.rel_path;
            let output = EditExcalidrawOutput {
                rel_path: rel_path.clone(),
                content_hash: wr.content_hash,
                vault_hash: engine.vault_hash(),
                node_count,
                edge_count,
                frame_count,
            };
            let summary = format!(
                "Updated Excalidraw '{rel_path}': {frame_count} frame(s), {node_count} node(s), {edge_count} edge(s)."
            );
            Ok((output, summary))
        })
        .await?;

        match res {
            Ok((output, summary)) => Self::ok_structured(&output, summary),
            Err(err) => Self::err_result(err),
        }
    }

    /// Create or patch an Obsidian JSON Canvas (`.canvas`) file with deterministic auto-layout.
    #[tool(
        name = "edit_canvas",
        description = "Create or mutate an Obsidian JSON Canvas (.canvas) file with add_node, add_edge, update_node, remove_node, and remove_edge operations and non-overlapping auto-layout.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<EditCanvasOutput>(),
        annotations(
            title = "Edit Canvas",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn edit_canvas(
        &self,
        Parameters(params): Parameters<EditCanvasParams>,
    ) -> Result<CallToolResult, McpError> {
        if self.read_only {
            return Self::err_result(VaultError::read_only("server is running in read-only mode"));
        }

        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        let res = Self::run_blocking(move || -> VaultResult<(EditCanvasOutput, String)> {
            let validated = engine
                .jail()
                .path_gate()
                .validate(&params.path, PathOp::WriteText)?;

            if !validated.as_str().to_ascii_lowercase().ends_with(".canvas") {
                return Err(VaultError::validation("'path' must end with '.canvas'"));
            }

            if params.ops.is_empty() {
                return Err(VaultError::validation(
                    "'ops' must contain at least one canvas operation",
                ));
            }

            let expected_hash_trimmed = trimmed_non_empty(params.expected_hash.as_deref());
            let existed = engine.jail().exists(validated.as_str())?;

            let (existing_content, create_only, expected_hash) = if existed {
                let rd = engine.jail().read_text(validated.as_str())?;
                if let Some(expected) = expected_hash_trimmed
                    && expected != rd.content_hash
                {
                    return Err(VaultError::conflict(
                        "expected_hash mismatch; canvas was modified concurrently",
                    ));
                }
                let expected = expected_hash_trimmed
                    .map(str::to_string)
                    .unwrap_or_else(|| rd.content_hash.clone());
                (Some(rd.content), false, Some(expected))
            } else {
                if expected_hash_trimmed.is_some() {
                    return Err(VaultError::conflict(
                        "expected_hash provided but target canvas does not exist",
                    ));
                }
                (None, true, None)
            };

            let ops: Vec<CanvasOp> = params.ops.into_iter().map(Into::into).collect();
            let updated = apply_canvas_ops(existing_content.as_deref(), &ops)?;
            let doc = parse_canvas(&updated)?;
            let wr = engine.jail().write_atomic(
                validated.as_str(),
                &updated,
                create_only,
                expected_hash.as_deref(),
            )?;
            upsert_or_refresh(&engine, &wr.rel_path)?;

            let node_count = doc.nodes.len();
            let edge_count = doc.edges.len();
            let rel_path = wr.rel_path;
            let output = EditCanvasOutput {
                rel_path: rel_path.clone(),
                content_hash: wr.content_hash,
                vault_hash: engine.vault_hash(),
                node_count,
                edge_count,
            };
            let summary =
                format!("Updated canvas '{rel_path}': {node_count} node(s), {edge_count} edge(s).");
            Ok((output, summary))
        })
        .await?;

        match res {
            Ok((output, summary)) => Self::ok_structured(&output, summary),
            Err(err) => Self::err_result(err),
        }
    }

    /// List soft-deleted files in `.trash/` or restore a trashed file back into the vault.
    #[tool(
        name = "manage_trash",
        description = "List files in .trash/ (newest first) or restore a soft-deleted file back to its original path or a custom destination.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<ManageTrashOutput>(),
        annotations(
            title = "Manage Trash",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn manage_trash(
        &self,
        Parameters(params): Parameters<ManageTrashParams>,
    ) -> Result<CallToolResult, McpError> {
        if self.read_only {
            return Self::err_result(VaultError::read_only("server is running in read-only mode"));
        }

        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        let res = Self::run_blocking(move || -> VaultResult<(ManageTrashOutput, String)> {
            match params.action {
                ManageTrashAction::List => {
                    let limit = params.limit.unwrap_or(50).clamp(1, 500);
                    let all = engine.jail().list_trash()?;
                    let total_entries = all.len();
                    let entries: Vec<TrashEntryDto> =
                        all.into_iter().take(limit).map(Into::into).collect();
                    let returned = entries.len();
                    let output = ManageTrashOutput {
                        action: ManageTrashAction::List,
                        vault_hash: engine.vault_hash(),
                        total_entries: Some(total_entries),
                        entries: Some(entries),
                        restored: None,
                    };
                    Ok((
                        output,
                        format!("Listed {returned} of {total_entries} item(s) in .trash/."),
                    ))
                }
                ManageTrashAction::Restore => {
                    let Some(trash_path) = trimmed_non_empty(params.trash_path.as_deref()) else {
                        return Err(VaultError::validation(
                            "'trash_path' is required for action='restore'",
                        ));
                    };
                    let wr = engine.jail().restore_from_trash(
                        trash_path,
                        params.restore_to.as_deref(),
                        params.overwrite.unwrap_or(false),
                    )?;
                    upsert_or_refresh(&engine, &wr.rel_path)?;
                    let restored = RestoredFileDto {
                        rel_path: wr.rel_path.clone(),
                        content_hash: wr.content_hash,
                        size: wr.size,
                    };
                    let summary = format!(
                        "Restored '{}' from .trash/ ({} bytes).",
                        wr.rel_path, wr.size
                    );
                    let output = ManageTrashOutput {
                        action: ManageTrashAction::Restore,
                        vault_hash: engine.vault_hash(),
                        total_entries: None,
                        entries: None,
                        restored: Some(restored),
                    };
                    Ok((output, summary))
                }
            }
        })
        .await?;

        match res {
            Ok((output, summary)) => Self::ok_structured(&output, summary),
            Err(err) => Self::err_result(err),
        }
    }

    /// Create or update spaces and projects, manage scratchpads, compact, or sync projections.
    #[tool(
        name = "manage_workspace",
        description = "Mutate workspace spaces, projects, and scratchpads (create/update space or project, append/update/supersede/pin/promote scratchpad, compact the .obsp binary store, or sync_projections to Spaces/ Markdown & Canvas boards).",
        output_schema = rmcp::handler::server::tool::schema_for_output::<ManageWorkspaceOutput>(),
        annotations(
            title = "Manage Workspace",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn manage_workspace(
        &self,
        Parameters(params): Parameters<ManageWorkspaceParams>,
    ) -> Result<CallToolResult, McpError> {
        if self.read_only {
            return Self::err_result(VaultError::read_only("server is running in read-only mode"));
        }

        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        let res = Self::run_blocking(move || -> VaultResult<(ManageWorkspaceOutput, String)> {
            match params.action {
                ManageWorkspaceAction::CreateSpace => {
                    let name = required_str(params.name.as_deref(), "name", "create_space")?;
                    let slug = trimmed_non_empty(params.space.as_deref());
                    let description = params
                        .description
                        .map(|d| d.trim().to_string())
                        .filter(|d| !d.is_empty());

                    let space =
                        engine.mutate_store(|s, _| s.create_space(name, slug, description))?;
                    let summary = format!("Created space '{}' ({}).", space.name, space.slug);
                    let output = ManageWorkspaceOutput {
                        action: ManageWorkspaceAction::CreateSpace,
                        vault_hash: engine.vault_hash(),
                        space: Some(space.into()),
                        project: None,
                        scratchpad: None,
                        promoted_note_path: None,
                        stats: None,
                        projection_sync: None,
                        preserved_old_folders: None,
                    };
                    Ok((output, summary))
                }
                ManageWorkspaceAction::UpdateSpace => {
                    let space_ref = required_str(params.space.as_deref(), "space", "update_space")?;
                    let description = optional_clearable_string(params.description);
                    let space = engine.mutate_store(|s, _| {
                        s.update_space(
                            space_ref,
                            params.name.as_deref(),
                            description,
                            params.archived,
                        )
                    })?;
                    let summary = format!("Updated space '{}' ({}).", space.name, space.slug);
                    let output = ManageWorkspaceOutput {
                        action: ManageWorkspaceAction::UpdateSpace,
                        vault_hash: engine.vault_hash(),
                        space: Some(space.into()),
                        project: None,
                        scratchpad: None,
                        promoted_note_path: None,
                        stats: None,
                        projection_sync: None,
                        preserved_old_folders: None,
                    };
                    Ok((output, summary))
                }
                ManageWorkspaceAction::CreateProject => {
                    let space_ref =
                        required_str(params.space.as_deref(), "space", "create_project")?;
                    let name = required_str(params.name.as_deref(), "name", "create_project")?;
                    let slug = trimmed_non_empty(params.project.as_deref());
                    let description = params
                        .description
                        .map(|d| d.trim().to_string())
                        .filter(|d| !d.is_empty());
                    let primary_notes = params
                        .primary_notes
                        .map(|ps| normalize_note_refs(&engine, ps))
                        .transpose()?
                        .unwrap_or_default();
                    let tags = params.tags.unwrap_or_default();
                    let parent_ref = if params.detach_parent == Some(true) {
                        None
                    } else {
                        params
                            .parent_project
                            .as_ref()
                            .and_then(|opt| opt.as_deref())
                            .and_then(|s| trimmed_non_empty(Some(s)))
                    };
                    let include_subproject_tasks = params.include_subproject_tasks.unwrap_or(false);

                    let project = engine.mutate_store(|s, _| {
                        s.create_project(
                            space_ref,
                            name,
                            slug,
                            description,
                            primary_notes,
                            tags,
                            parent_ref,
                            include_subproject_tasks,
                        )
                    })?;
                    let summary = format!("Created project '{}' ({}).", project.name, project.slug);
                    let output = ManageWorkspaceOutput {
                        action: ManageWorkspaceAction::CreateProject,
                        vault_hash: engine.vault_hash(),
                        space: None,
                        project: Some(project.into()),
                        scratchpad: None,
                        promoted_note_path: None,
                        stats: None,
                        projection_sync: None,
                        preserved_old_folders: None,
                    };
                    Ok((output, summary))
                }
                ManageWorkspaceAction::UpdateProject => {
                    let project_ref =
                        required_str(params.project.as_deref(), "project", "update_project")?;
                    let space_ref = trimmed_non_empty(params.space.as_deref());
                    let description = optional_clearable_string(params.description);
                    let primary_notes = params
                        .primary_notes
                        .map(|ps| normalize_note_refs(&engine, ps))
                        .transpose()?;
                    let status = params.status.map(Into::into);
                    let parent_project_patch = if params.detach_parent == Some(true) {
                        Some(None)
                    } else {
                        params
                            .parent_project
                            .as_ref()
                            .map(|opt| opt.as_deref().and_then(|s| trimmed_non_empty(Some(s))))
                    };

                    let old_projection_entries =
                        if parent_project_patch.is_some() && engine.enable_projections() {
                            engine
                                .with_store(|s| {
                                    let target = s.get_project(project_ref, space_ref)?;
                                    let mut ids = vec![target.id.clone()];
                                    ids.extend(s.descendant_project_ids(&target.id, true));
                                    Ok(ids
                                        .into_iter()
                                        .filter_map(|pid| {
                                            let dir = s.project_dir_rel_path(&pid)?;
                                            let md = s.project_board_md_path(&pid)?;
                                            let canvas = format!("{dir}/_board.canvas");
                                            Some((pid, dir, md, canvas))
                                        })
                                        .collect::<Vec<_>>())
                                })
                                .unwrap_or_default()
                        } else {
                            Vec::new()
                        };

                    let project = engine.mutate_store(|s, _| {
                        s.update_project(
                            project_ref,
                            space_ref,
                            params.name.as_deref(),
                            description,
                            status,
                            primary_notes,
                            params.tags,
                            params.archived,
                            parent_project_patch,
                            params.include_subproject_tasks,
                        )
                    })?;

                    let preserved =
                        if !old_projection_entries.is_empty() && engine.enable_projections() {
                            engine
                                .cleanup_moved_project_projections(&old_projection_entries)
                                .unwrap_or_default()
                        } else {
                            Vec::new()
                        };

                    let mut summary =
                        format!("Updated project '{}' ({}).", project.name, project.slug);
                    if !preserved.is_empty() {
                        summary.push_str(&format!(
                            " User files in previous folder(s) ({}) were left untouched.",
                            preserved.join(", ")
                        ));
                    }
                    let output = ManageWorkspaceOutput {
                        action: ManageWorkspaceAction::UpdateProject,
                        vault_hash: engine.vault_hash(),
                        space: None,
                        project: Some(project.into()),
                        scratchpad: None,
                        promoted_note_path: None,
                        stats: None,
                        projection_sync: None,
                        preserved_old_folders: if preserved.is_empty() {
                            None
                        } else {
                            Some(preserved)
                        },
                    };
                    Ok((output, summary))
                }
                ManageWorkspaceAction::AppendScratchpad => {
                    let project_ref =
                        required_str(params.project.as_deref(), "project", "append_scratchpad")?;
                    let title =
                        required_str(params.title.as_deref(), "title", "append_scratchpad")?;
                    let Some(body) = params.body else {
                        return Err(VaultError::validation(
                            "'body' is required for action='append_scratchpad'",
                        ));
                    };
                    let space_opt = trimmed_non_empty(params.space.as_deref());
                    let kind = params
                        .kind
                        .map(Into::into)
                        .unwrap_or(ScratchpadKind::DesignNote);
                    let tags = params.tags.unwrap_or_default();
                    let note_refs = params
                        .note_refs
                        .map(|refs| normalize_note_refs(&engine, refs))
                        .transpose()?
                        .unwrap_or_default();
                    let metadata = params.metadata.unwrap_or_default();
                    let pin = params.pin.unwrap_or(false);
                    let valid_from_ms = trimmed_non_empty(params.valid_from.as_deref())
                        .map(parse_timestamp_ms)
                        .transpose()?;
                    let valid_until_ms = trimmed_non_empty(params.valid_until.as_deref())
                        .map(parse_timestamp_ms)
                        .transpose()?;

                    let meta = engine.mutate_store(|s, _| {
                        let proj = s.get_project(project_ref, space_opt)?;
                        let space_id = proj.space_id.clone();
                        let project_id = proj.id.clone();
                        s.append_scratchpad_bitemporal(
                            &space_id,
                            &project_id,
                            title,
                            kind,
                            body,
                            tags,
                            note_refs,
                            pin,
                            metadata,
                            valid_from_ms,
                            valid_until_ms,
                            engine.embedder(),
                        )
                    })?;
                    let summary = format!("Appended scratchpad '{}' ({}).", meta.title, meta.id);
                    let output = ManageWorkspaceOutput {
                        action: ManageWorkspaceAction::AppendScratchpad,
                        vault_hash: engine.vault_hash(),
                        space: None,
                        project: None,
                        scratchpad: Some(ScratchpadSummaryDto::from(meta)),
                        promoted_note_path: None,
                        stats: None,
                        projection_sync: None,
                        preserved_old_folders: None,
                    };
                    Ok((output, summary))
                }
                ManageWorkspaceAction::UpdateScratchpad => {
                    let id = required_str(
                        params.scratchpad_id.as_deref(),
                        "scratchpad_id",
                        "update_scratchpad",
                    )?;
                    let note_refs = params
                        .note_refs
                        .map(|refs| normalize_note_refs(&engine, refs))
                        .transpose()?;
                    let kind = params.kind.map(Into::into);
                    let valid_from_ms = parse_optional_clearable_ts(params.valid_from)?;
                    let valid_until_ms = parse_optional_clearable_ts(params.valid_until)?;

                    let meta = engine.mutate_store(|s, jail| {
                        let mut updated = s.update_scratchpad_with_jail(
                            Some(jail),
                            id,
                            params.title.as_deref(),
                            kind,
                            params.body,
                            params.tags,
                            note_refs,
                            params.metadata,
                            params.archived,
                            valid_from_ms,
                            valid_until_ms,
                            engine.embedder(),
                        )?;
                        if let Some(pin) = params.pin {
                            updated = s.pin_scratchpad(id, pin)?;
                        }
                        Ok(updated)
                    })?;
                    let summary = format!("Updated scratchpad '{}' ({}).", meta.title, meta.id);
                    let output = ManageWorkspaceOutput {
                        action: ManageWorkspaceAction::UpdateScratchpad,
                        vault_hash: engine.vault_hash(),
                        space: None,
                        project: None,
                        scratchpad: Some(ScratchpadSummaryDto::from(meta)),
                        promoted_note_path: None,
                        stats: None,
                        projection_sync: None,
                        preserved_old_folders: None,
                    };
                    Ok((output, summary))
                }
                ManageWorkspaceAction::SupersedeScratchpad => {
                    let old_id = required_str(
                        params.scratchpad_id.as_deref(),
                        "scratchpad_id",
                        "supersede_scratchpad",
                    )?;
                    let title =
                        required_str(params.title.as_deref(), "title", "supersede_scratchpad")?;
                    let Some(body) = params.body else {
                        return Err(VaultError::validation(
                            "'body' is required for action='supersede_scratchpad'",
                        ));
                    };
                    let space_opt = trimmed_non_empty(params.space.as_deref());
                    let project_opt = trimmed_non_empty(params.project.as_deref());
                    let note_refs_override = params
                        .note_refs
                        .map(|refs| normalize_note_refs(&engine, refs))
                        .transpose()?;
                    let kind_override = params.kind.map(Into::into);
                    let tags_override = params.tags;
                    let metadata = params.metadata.unwrap_or_default();
                    let pin_override = params.pin;

                    let new_meta = engine.mutate_store(|s, _| {
                        let old_meta = s
                            .footer()
                            .scratchpads
                            .get(old_id)
                            .ok_or_else(|| {
                                VaultError::not_found(format!("scratchpad '{old_id}' not found"))
                            })?
                            .clone();
                        let (space_id, project_id) = if let Some(proj_ref) = project_opt {
                            let proj = s.get_project(proj_ref, space_opt)?;
                            (proj.space_id.clone(), proj.id.clone())
                        } else {
                            (old_meta.space_id.clone(), old_meta.project_id.clone())
                        };
                        let kind = kind_override.unwrap_or(old_meta.kind);
                        let tags = tags_override.unwrap_or_else(|| old_meta.tags.clone());
                        let note_refs =
                            note_refs_override.unwrap_or_else(|| old_meta.note_refs.clone());
                        let pin = pin_override.unwrap_or(old_meta.pin);
                        let new_meta = s.append_scratchpad(
                            &space_id,
                            &project_id,
                            title,
                            kind,
                            body,
                            tags,
                            note_refs,
                            pin,
                            metadata,
                            engine.embedder(),
                        )?;
                        s.supersede_scratchpad(old_id, &new_meta.id)?;
                        Ok(new_meta)
                    })?;
                    let summary = format!(
                        "Superseded scratchpad '{old_id}' with '{}' ({}).",
                        new_meta.title, new_meta.id
                    );
                    let output = ManageWorkspaceOutput {
                        action: ManageWorkspaceAction::SupersedeScratchpad,
                        vault_hash: engine.vault_hash(),
                        space: None,
                        project: None,
                        scratchpad: Some(ScratchpadSummaryDto::from(new_meta)),
                        promoted_note_path: None,
                        stats: None,
                        projection_sync: None,
                        preserved_old_folders: None,
                    };
                    Ok((output, summary))
                }
                ManageWorkspaceAction::PinScratchpad => {
                    let id = required_str(
                        params.scratchpad_id.as_deref(),
                        "scratchpad_id",
                        "pin_scratchpad",
                    )?;
                    let pin = params.pin.unwrap_or(true);
                    let meta = engine.mutate_store(|s, _| s.pin_scratchpad(id, pin))?;
                    let verb = if pin { "Pinned" } else { "Unpinned" };
                    let summary = format!("{verb} scratchpad '{}' ({}).", meta.title, meta.id);
                    let output = ManageWorkspaceOutput {
                        action: ManageWorkspaceAction::PinScratchpad,
                        vault_hash: engine.vault_hash(),
                        space: None,
                        project: None,
                        scratchpad: Some(ScratchpadSummaryDto::from(meta)),
                        promoted_note_path: None,
                        stats: None,
                        projection_sync: None,
                        preserved_old_folders: None,
                    };
                    Ok((output, summary))
                }
                ManageWorkspaceAction::PromoteScratchpad => {
                    let id = required_str(
                        params.scratchpad_id.as_deref(),
                        "scratchpad_id",
                        "promote_scratchpad",
                    )?;
                    let dest_raw = required_str(
                        params.dest_note_path.as_deref(),
                        "dest_note_path",
                        "promote_scratchpad",
                    )?;
                    let validated = engine
                        .jail()
                        .path_gate()
                        .validate(dest_raw, PathOp::WriteText)?;
                    if !validated.as_str().to_ascii_lowercase().ends_with(".md") {
                        return Err(VaultError::validation(
                            "'dest_note_path' must end with '.md'",
                        ));
                    }

                    let (meta_before, blob) =
                        engine.with_store(|s| s.read_scratchpad(engine.jail(), id))?;

                    let section_body = format!(
                        "## {}\n\n{}\n",
                        meta_before.title,
                        blob.body.trim_end_matches(['\r', '\n'])
                    );
                    let section_target = trimmed_non_empty(params.section.as_deref());

                    let written = match engine.jail().read_text(validated.as_str()) {
                        Ok(existing) => {
                            let updated = if let Some(heading) = section_target {
                                patch_markdown_section(
                                    &existing.content,
                                    "heading",
                                    heading,
                                    SectionOp::Append,
                                    &section_body,
                                )?
                            } else {
                                append_with_newline(&existing.content, &section_body)
                            };
                            engine.jail().write_atomic(
                                &existing.rel_path,
                                &updated,
                                false,
                                Some(&existing.content_hash),
                            )?
                        }
                        Err(err) if err.code == ErrorCode::NotFound => {
                            let content = if let Some(heading) = section_target {
                                format!("# {heading}\n\n{section_body}")
                            } else {
                                section_body
                            };
                            engine
                                .jail()
                                .write_atomic(validated.as_str(), &content, true, None)?
                        }
                        Err(err) => return Err(err),
                    };

                    upsert_or_refresh(&engine, &written.rel_path)?;
                    let meta =
                        engine.mutate_store(|s, _| s.promote_scratchpad(id, &written.rel_path))?;

                    let summary = format!(
                        "Promoted scratchpad '{}' ({}) to '{}'.",
                        meta.title, meta.id, written.rel_path
                    );
                    let output = ManageWorkspaceOutput {
                        action: ManageWorkspaceAction::PromoteScratchpad,
                        vault_hash: engine.vault_hash(),
                        space: None,
                        project: None,
                        scratchpad: Some(ScratchpadSummaryDto::from(meta)),
                        promoted_note_path: Some(written.rel_path),
                        stats: None,
                        projection_sync: None,
                        preserved_old_folders: None,
                    };
                    Ok((output, summary))
                }
                ManageWorkspaceAction::CompactStore => {
                    engine.compact_store()?;
                    let stats = engine.with_store(|s| Ok(s.stats()))?;
                    let summary = format!(
                        "Compacted store ({} live blob bytes, {} dead bytes).",
                        stats.live_blob_bytes, stats.dead_bytes
                    );
                    let output = ManageWorkspaceOutput {
                        action: ManageWorkspaceAction::CompactStore,
                        vault_hash: engine.vault_hash(),
                        space: None,
                        project: None,
                        scratchpad: None,
                        promoted_note_path: None,
                        stats: Some(stats.into()),
                        projection_sync: None,
                        preserved_old_folders: None,
                    };
                    Ok((output, summary))
                }
                ManageWorkspaceAction::SyncProjections => {
                    let report = engine.sync_projections()?;
                    let stats = engine.with_store(|s| Ok(s.stats()))?;
                    let summary = format!(
                        "Synced projections ({} file(s) written, {} task checkbox(es) reconciled).",
                        report.files_written, report.reconciled_tasks
                    );
                    let output = ManageWorkspaceOutput {
                        action: ManageWorkspaceAction::SyncProjections,
                        vault_hash: engine.vault_hash(),
                        space: None,
                        project: None,
                        scratchpad: None,
                        promoted_note_path: None,
                        stats: Some(stats.into()),
                        projection_sync: Some(ProjectionSyncDto {
                            reconciled_tasks: report.reconciled_tasks,
                            files_written: report.files_written,
                            files: report.files,
                        }),
                        preserved_old_folders: None,
                    };
                    Ok((output, summary))
                }
            }
        })
        .await?;

        match res {
            Ok((output, summary)) => Self::ok_structured(&output, summary),
            Err(err) => Self::err_result(err),
        }
    }

    /// Create, update, transition, log time on, manage tags on, or delete workspace tasks.
    #[tool(
        name = "manage_tasks",
        description = "Create, update (including incremental add_tags/remove_tags), transition status (with automatic active work timer tracking), log time, bulk add/remove/rename task tags (add_tags, remove_tags, rename_tag), or soft-delete tasks in the .obsp store.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<ManageTasksOutput>(),
        annotations(
            title = "Manage Tasks",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn manage_tasks(
        &self,
        Parameters(params): Parameters<ManageTasksParams>,
    ) -> Result<CallToolResult, McpError> {
        if self.read_only {
            return Self::err_result(VaultError::read_only("server is running in read-only mode"));
        }

        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        let res = Self::run_blocking(move || -> VaultResult<(ManageTasksOutput, String)> {
            let now_ms = now_epoch_ms();

            match params.action {
                ManageTasksAction::CreateTask => {
                    let title = required_str(params.title.as_deref(), "title", "create_task")?;
                    let description = params
                        .description
                        .map(|d| d.trim().to_string())
                        .filter(|d| !d.is_empty());
                    let priority = params
                        .priority
                        .map(Into::into)
                        .unwrap_or(TaskPriority::Medium);
                    let space_ref = trimmed_non_empty(params.space.as_deref());
                    let project_ref = trimmed_non_empty(params.project.as_deref());
                    let note_ref = trimmed_non_empty(params.note_ref.as_deref())
                        .map(|nr| normalize_note_ref(&engine, nr))
                        .transpose()?;
                    let tags = params.tags.unwrap_or_default();
                    let due_at_ms = trimmed_non_empty(params.due_at.as_deref())
                        .map(|s| parse_timestamp_or_relative_ms(s, now_ms))
                        .transpose()?;
                    let blocked_by = params.blocked_by.unwrap_or_default();
                    let initial_status = params.status.map(TaskStatus::from);
                    let transition_note = params
                        .transition_note
                        .map(|n| n.trim().to_string())
                        .filter(|n| !n.is_empty());

                    let task = engine.mutate_store(|s, _| {
                        let mut rec = s.create_task(
                            title,
                            description,
                            priority,
                            space_ref,
                            project_ref,
                            note_ref,
                            tags,
                            due_at_ms,
                            params.estimated_mins.flatten(),
                            blocked_by,
                        )?;
                        if let Some(st) = initial_status
                            && st != TaskStatus::Todo
                        {
                            rec = s.transition_task(&rec.id, st, transition_note)?;
                        }
                        Ok(rec)
                    })?;

                    let summary = format!("Created task '{}' ({}).", task.title, task.id);
                    let output = ManageTasksOutput {
                        action: ManageTasksAction::CreateTask,
                        vault_hash: engine.vault_hash(),
                        task: Some(TaskDto::from_record_at(task, now_epoch_ms())),
                        tasks: None,
                        affected_count: None,
                        deleted_task_id: None,
                    };
                    Ok((output, summary))
                }
                ManageTasksAction::UpdateTask => {
                    if params.tags.is_some()
                        && (params.add_tags.is_some() || params.remove_tags.is_some())
                    {
                        return Err(VaultError::validation(
                            "cannot combine 'tags' with 'add_tags' or 'remove_tags'",
                        ));
                    }
                    let task_id =
                        required_str(params.task_id.as_deref(), "task_id", "update_task")?;
                    let description = optional_clearable_string(params.description);
                    let priority = params.priority.map(Into::into);
                    let space_opt = params.space.as_deref().map(|s| trimmed_non_empty(Some(s)));
                    let project_opt = params
                        .project
                        .as_deref()
                        .map(|p| trimmed_non_empty(Some(p)));
                    let note_ref = match params.note_ref {
                        None => None,
                        Some(raw) => {
                            if raw.trim().is_empty() {
                                Some(None)
                            } else {
                                Some(Some(normalize_note_ref(&engine, &raw)?))
                            }
                        }
                    };
                    let due_at_ms = match params.due_at {
                        None => None,
                        Some(raw) => {
                            if raw.trim().is_empty() {
                                Some(None)
                            } else {
                                Some(Some(parse_timestamp_or_relative_ms(&raw, now_ms)?))
                            }
                        }
                    };
                    let status_opt = params.status.map(TaskStatus::from);
                    let transition_note = params
                        .transition_note
                        .map(|n| n.trim().to_string())
                        .filter(|n| !n.is_empty());
                    let add_tags = params.add_tags.map(|t| normalize_task_tags(&t));
                    let remove_tags = params.remove_tags.map(|t| normalize_task_tags(&t));

                    let task = engine.mutate_store(|s, _| {
                        let _ = s.get_task(task_id)?;
                        let mut rec = s.update_task(
                            task_id,
                            params.title.as_deref(),
                            description,
                            priority,
                            space_opt,
                            project_opt,
                            note_ref,
                            params.tags,
                            due_at_ms,
                            params.estimated_mins,
                            params.blocked_by,
                            None,
                        )?;
                        let id_slice = [task_id.to_string()];
                        if let Some(ref to_add) = add_tags
                            && !to_add.is_empty()
                            && let Some(updated) = s.add_task_tags(&id_slice, to_add)?.pop()
                        {
                            rec = updated;
                        }
                        if let Some(ref to_rem) = remove_tags
                            && !to_rem.is_empty()
                            && let Some(updated) = s.remove_task_tags(&id_slice, to_rem)?.pop()
                        {
                            rec = updated;
                        }
                        if let Some(st) = status_opt
                            && st != rec.status
                        {
                            rec = s.transition_task(task_id, st, transition_note)?;
                        }
                        Ok(rec)
                    })?;

                    let summary = format!("Updated task '{}' ({}).", task.title, task.id);
                    let output = ManageTasksOutput {
                        action: ManageTasksAction::UpdateTask,
                        vault_hash: engine.vault_hash(),
                        task: Some(TaskDto::from_record_at(task, now_epoch_ms())),
                        tasks: None,
                        affected_count: None,
                        deleted_task_id: None,
                    };
                    Ok((output, summary))
                }
                ManageTasksAction::TransitionTask => {
                    let task_id =
                        required_str(params.task_id.as_deref(), "task_id", "transition_task")?;
                    let Some(status) = params.status else {
                        return Err(VaultError::validation(
                            "'status' is required for action='transition_task'",
                        ));
                    };
                    let transition_note = params
                        .transition_note
                        .map(|n| n.trim().to_string())
                        .filter(|n| !n.is_empty());

                    let task = engine.mutate_store(|s, _| {
                        s.transition_task(task_id, status.into(), transition_note)
                    })?;

                    let summary = format!(
                        "Transitioned task '{}' ({}) to '{}'.",
                        task.title,
                        task.id,
                        task.status.as_str()
                    );
                    let output = ManageTasksOutput {
                        action: ManageTasksAction::TransitionTask,
                        vault_hash: engine.vault_hash(),
                        task: Some(TaskDto::from_record_at(task, now_epoch_ms())),
                        tasks: None,
                        affected_count: None,
                        deleted_task_id: None,
                    };
                    Ok((output, summary))
                }
                ManageTasksAction::LogTime => {
                    let task_id = required_str(params.task_id.as_deref(), "task_id", "log_time")?;
                    let Some(secs) = params.secs else {
                        return Err(VaultError::validation(
                            "'secs' is required for action='log_time'",
                        ));
                    };

                    let task = engine.mutate_store(|s, _| s.log_task_time(task_id, secs))?;
                    let summary = format!(
                        "Logged {secs}s on task '{}' ({}; total {}s).",
                        task.title,
                        task.id,
                        task.effective_active_secs(now_epoch_ms())
                    );
                    let output = ManageTasksOutput {
                        action: ManageTasksAction::LogTime,
                        vault_hash: engine.vault_hash(),
                        task: Some(TaskDto::from_record_at(task, now_epoch_ms())),
                        tasks: None,
                        affected_count: None,
                        deleted_task_id: None,
                    };
                    Ok((output, summary))
                }
                ManageTasksAction::DeleteTask => {
                    let task_id =
                        required_str(params.task_id.as_deref(), "task_id", "delete_task")?;

                    engine.mutate_store(|s, _| {
                        let _ = s.get_task(task_id)?;
                        s.update_task(
                            task_id,
                            None,
                            None,
                            None,
                            None,
                            None,
                            None,
                            None,
                            None,
                            None,
                            None,
                            Some(true),
                        )?;
                        Ok(())
                    })?;

                    let output = ManageTasksOutput {
                        action: ManageTasksAction::DeleteTask,
                        vault_hash: engine.vault_hash(),
                        task: None,
                        tasks: None,
                        affected_count: None,
                        deleted_task_id: Some(task_id.to_string()),
                    };
                    Ok((output, format!("Deleted task '{task_id}'.")))
                }
                ManageTasksAction::AddTags => {
                    let target_ids = collect_target_task_ids(
                        params.task_id.as_deref(),
                        params.task_ids,
                        "add_tags",
                    )?;
                    let mut raw_tags = params.tags.unwrap_or_default();
                    if let Some(extra) = params.add_tags {
                        raw_tags.extend(extra);
                    }
                    let tags_to_add = normalize_task_tags(&raw_tags);
                    if tags_to_add.is_empty() {
                        return Err(VaultError::validation(
                            "'tags' or 'add_tags' with at least one non-empty tag is required for action='add_tags'",
                        ));
                    }

                    let updated =
                        engine.mutate_store(|s, _| s.add_task_tags(&target_ids, &tags_to_add))?;
                    let now_after = now_epoch_ms();
                    let dtos: Vec<TaskDto> = updated
                        .into_iter()
                        .map(|t| TaskDto::from_record_at(t, now_after))
                        .collect();
                    let affected_count = dtos.len();
                    let single_task = if affected_count == 1 {
                        dtos.first().cloned()
                    } else {
                        None
                    };
                    let output = ManageTasksOutput {
                        action: ManageTasksAction::AddTags,
                        vault_hash: engine.vault_hash(),
                        task: single_task,
                        tasks: Some(dtos),
                        affected_count: Some(affected_count),
                        deleted_task_id: None,
                    };
                    Ok((
                        output,
                        format!(
                            "Added {} tag(s) across {affected_count} task(s).",
                            tags_to_add.len()
                        ),
                    ))
                }
                ManageTasksAction::RemoveTags => {
                    let target_ids = collect_target_task_ids(
                        params.task_id.as_deref(),
                        params.task_ids,
                        "remove_tags",
                    )?;
                    let mut raw_tags = params.tags.unwrap_or_default();
                    if let Some(extra) = params.remove_tags {
                        raw_tags.extend(extra);
                    }
                    let tags_to_remove = normalize_task_tags(&raw_tags);
                    if tags_to_remove.is_empty() {
                        return Err(VaultError::validation(
                            "'tags' or 'remove_tags' with at least one non-empty tag is required for action='remove_tags'",
                        ));
                    }

                    let updated = engine
                        .mutate_store(|s, _| s.remove_task_tags(&target_ids, &tags_to_remove))?;
                    let now_after = now_epoch_ms();
                    let dtos: Vec<TaskDto> = updated
                        .into_iter()
                        .map(|t| TaskDto::from_record_at(t, now_after))
                        .collect();
                    let affected_count = dtos.len();
                    let single_task = if affected_count == 1 {
                        dtos.first().cloned()
                    } else {
                        None
                    };
                    let output = ManageTasksOutput {
                        action: ManageTasksAction::RemoveTags,
                        vault_hash: engine.vault_hash(),
                        task: single_task,
                        tasks: Some(dtos),
                        affected_count: Some(affected_count),
                        deleted_task_id: None,
                    };
                    Ok((
                        output,
                        format!(
                            "Removed {} tag(s) across {affected_count} task(s).",
                            tags_to_remove.len()
                        ),
                    ))
                }
                ManageTasksAction::RenameTag => {
                    let from_tag =
                        required_str(params.from_tag.as_deref(), "from_tag", "rename_tag")?;
                    let to_tag = required_str(params.to_tag.as_deref(), "to_tag", "rename_tag")?;
                    let space_ref = trimmed_non_empty(params.space.as_deref());
                    let project_ref = trimmed_non_empty(params.project.as_deref());

                    let updated = engine.mutate_store(|s, _| {
                        s.rename_task_tag(from_tag, to_tag, space_ref, project_ref)
                    })?;
                    let now_after = now_epoch_ms();
                    let dtos: Vec<TaskDto> = updated
                        .into_iter()
                        .map(|t| TaskDto::from_record_at(t, now_after))
                        .collect();
                    let affected_count = dtos.len();
                    let output = ManageTasksOutput {
                        action: ManageTasksAction::RenameTag,
                        vault_hash: engine.vault_hash(),
                        task: None,
                        tasks: Some(dtos),
                        affected_count: Some(affected_count),
                        deleted_task_id: None,
                    };
                    Ok((
                        output,
                        format!("Renamed task tag '{from_tag}' -> '{to_tag}' on {affected_count} task(s)."),
                    ))
                }
            }
        })
        .await?;

        match res {
            Ok((output, summary)) => Self::ok_structured(&output, summary),
            Err(err) => Self::err_result(err),
        }
    }

    /// Create, snooze, dismiss, or delete reminders in the `.obsp` store.
    #[tool(
        name = "manage_reminders",
        description = "Create time-based, note-read, project-open, or task-due reminders, or snooze, dismiss, and soft-delete existing reminders.",
        output_schema = rmcp::handler::server::tool::schema_for_output::<ManageRemindersOutput>(),
        annotations(
            title = "Manage Reminders",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn manage_reminders(
        &self,
        Parameters(params): Parameters<ManageRemindersParams>,
    ) -> Result<CallToolResult, McpError> {
        if self.read_only {
            return Self::err_result(VaultError::read_only("server is running in read-only mode"));
        }

        let engine = match self.resolve_vault(params.vault.as_deref()) {
            Ok(engine) => Arc::clone(engine),
            Err(err) => return Self::err_result(err),
        };

        let res = Self::run_blocking(move || -> VaultResult<(ManageRemindersOutput, String)> {
            let now_ms = now_epoch_ms();

            match params.action {
                ManageRemindersAction::CreateReminder => {
                    let message =
                        required_str(params.message.as_deref(), "message", "create_reminder")?;
                    let Some(trigger_type) = params.trigger_type else {
                        return Err(VaultError::validation(
                            "'trigger_type' is required for action='create_reminder'",
                        ));
                    };
                    let recurrence = params
                        .recurrence
                        .unwrap_or(ReminderRecurrenceDto::None)
                        .into_model(params.every_hours)?;

                    let space_opt = trimmed_non_empty(params.space.as_deref());
                    let project_opt = trimmed_non_empty(params.project.as_deref());
                    let note_ref_opt = trimmed_non_empty(params.note_path.as_deref())
                        .map(|p| normalize_note_ref(&engine, p))
                        .transpose()?;
                    let task_id_opt =
                        trimmed_non_empty(params.task_id.as_deref()).map(str::to_string);

                    enum PendingTrigger {
                        Ready(ReminderTrigger),
                        ResolveProject { project_ref: String },
                    }

                    let pending_trigger = match trigger_type {
                        ReminderTriggerTypeDto::At => {
                            let fire_at_raw = required_str(
                                params.fire_at.as_deref(),
                                "fire_at",
                                "create_reminder",
                            )?;
                            let fire_at_ms = parse_timestamp_or_relative_ms(fire_at_raw, now_ms)?;
                            PendingTrigger::Ready(ReminderTrigger::At { fire_at_ms })
                        }
                        ReminderTriggerTypeDto::OnNoteRead => {
                            let Some(note_path) = note_ref_opt.clone() else {
                                return Err(VaultError::validation(
                                    "'note_path' is required when trigger_type='on_note_read'",
                                ));
                            };
                            PendingTrigger::Ready(ReminderTrigger::OnNoteRead { note_path })
                        }
                        ReminderTriggerTypeDto::OnProjectOpen => {
                            let Some(project_ref) = project_opt else {
                                return Err(VaultError::validation(
                                    "'project' is required when trigger_type='on_project_open'",
                                ));
                            };
                            PendingTrigger::ResolveProject {
                                project_ref: project_ref.to_string(),
                            }
                        }
                        ReminderTriggerTypeDto::OnTaskDue => {
                            let Some(tid) = task_id_opt.clone() else {
                                return Err(VaultError::validation(
                                    "'task_id' is required when trigger_type='on_task_due'",
                                ));
                            };
                            PendingTrigger::Ready(ReminderTrigger::OnTaskDue {
                                task_id: tid,
                                lead_mins: params.lead_mins.unwrap_or(0),
                            })
                        }
                    };

                    let reminder = engine.mutate_store(|s, _| {
                        let trigger = match pending_trigger {
                            PendingTrigger::Ready(t) => t,
                            PendingTrigger::ResolveProject { project_ref } => {
                                let proj_id = s.get_project(&project_ref, space_opt)?.id.clone();
                                ReminderTrigger::OnProjectOpen {
                                    project_id: proj_id,
                                }
                            }
                        };
                        s.create_reminder(
                            message,
                            trigger,
                            recurrence,
                            space_opt,
                            project_opt,
                            note_ref_opt,
                            task_id_opt,
                        )
                    })?;

                    let summary =
                        format!("Created reminder '{}' ({}).", reminder.message, reminder.id);
                    let output = ManageRemindersOutput {
                        action: ManageRemindersAction::CreateReminder,
                        vault_hash: engine.vault_hash(),
                        reminder: Some(reminder.into()),
                        deleted_reminder_id: None,
                    };
                    Ok((output, summary))
                }
                ManageRemindersAction::SnoozeReminder => {
                    let id = required_str(
                        params.reminder_id.as_deref(),
                        "reminder_id",
                        "snooze_reminder",
                    )?;
                    let snooze_until_ms = match (
                        trimmed_non_empty(params.snooze_until.as_deref()),
                        params.snooze_mins,
                    ) {
                        (Some(_), Some(_)) => {
                            return Err(VaultError::validation(
                                "cannot specify both 'snooze_until' and 'snooze_mins'",
                            ));
                        }
                        (Some(raw), None) => parse_timestamp_or_relative_ms(raw, now_ms)?,
                        (None, Some(mins)) => {
                            if mins == 0 {
                                return Err(VaultError::validation(
                                    "'snooze_mins' must be at least 1",
                                ));
                            }
                            now_ms.saturating_add(i64::from(mins) * 60_000)
                        }
                        (None, None) => now_ms.saturating_add(15 * 60_000),
                    };

                    let reminder =
                        engine.mutate_store(|s, _| s.snooze_reminder(id, snooze_until_ms))?;
                    let summary =
                        format!("Snoozed reminder '{}' ({}).", reminder.message, reminder.id);
                    let output = ManageRemindersOutput {
                        action: ManageRemindersAction::SnoozeReminder,
                        vault_hash: engine.vault_hash(),
                        reminder: Some(reminder.into()),
                        deleted_reminder_id: None,
                    };
                    Ok((output, summary))
                }
                ManageRemindersAction::DismissReminder => {
                    let id = required_str(
                        params.reminder_id.as_deref(),
                        "reminder_id",
                        "dismiss_reminder",
                    )?;
                    let reminder = engine.mutate_store(|s, _| s.dismiss_reminder(id))?;
                    let summary = format!(
                        "Dismissed reminder '{}' ({}).",
                        reminder.message, reminder.id
                    );
                    let output = ManageRemindersOutput {
                        action: ManageRemindersAction::DismissReminder,
                        vault_hash: engine.vault_hash(),
                        reminder: Some(reminder.into()),
                        deleted_reminder_id: None,
                    };
                    Ok((output, summary))
                }
                ManageRemindersAction::DeleteReminder => {
                    let id = required_str(
                        params.reminder_id.as_deref(),
                        "reminder_id",
                        "delete_reminder",
                    )?;
                    engine.mutate_store(|s, _| s.delete_reminder(id).map(|_| ()))?;
                    let output = ManageRemindersOutput {
                        action: ManageRemindersAction::DeleteReminder,
                        vault_hash: engine.vault_hash(),
                        reminder: None,
                        deleted_reminder_id: Some(id.to_string()),
                    };
                    Ok((output, format!("Deleted reminder '{id}'.")))
                }
            }
        })
        .await?;

        match res {
            Ok((output, summary)) => Self::ok_structured(&output, summary),
            Err(err) => Self::err_result(err),
        }
    }
}

// ---------------------------------------------------------------------------
// Store & workspace helpers
// ---------------------------------------------------------------------------

fn upsert_or_refresh(engine: &VaultEngine, rel_path: &str) -> VaultResult<()> {
    if engine.upsert_doc(rel_path).is_err() {
        engine.refresh()?;
    }
    Ok(())
}

fn resolve_configured_daily_template(engine: &VaultEngine) -> Option<String> {
    let raw = engine.config().daily_notes.template.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(rd) = engine.jail().read_text(raw) {
        return Some(rd.content);
    }
    if !raw.to_ascii_lowercase().ends_with(".md")
        && let Ok(rd) = engine.jail().read_text(&format!("{raw}.md"))
    {
        return Some(rd.content);
    }
    None
}

fn parse_optional_clearable_ts(opt: Option<String>) -> VaultResult<Option<Option<i64>>> {
    match opt {
        None => Ok(None),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Ok(Some(None))
            } else {
                Ok(Some(Some(parse_timestamp_ms(trimmed)?)))
            }
        }
    }
}

struct NoteEditSpec<'a> {
    path: &'a str,
    mode: EditNoteMode,
    old_string: Option<&'a str>,
    new_string: Option<&'a str>,
    replace_all: bool,
    is_regex: bool,
    include_frontmatter: bool,
    target_type: Option<SectionTargetType>,
    target: Option<&'a str>,
    operation: Option<SectionOpDto>,
    content: Option<&'a str>,
    expected_hash: Option<&'a str>,
}

struct NoteEditOutcome {
    rel_path: String,
    content_hash: String,
    size: u64,
    replacements: Option<usize>,
    diff: DiffSummary,
}

fn apply_single_note_edit(
    engine: &VaultEngine,
    spec: &NoteEditSpec<'_>,
) -> VaultResult<NoteEditOutcome> {
    let rd = engine.jail().read_text(spec.path)?;
    if let Some(expected) = spec.expected_hash
        && expected != rd.content_hash
    {
        return Err(VaultError::conflict(
            "expected_hash mismatch; file was modified concurrently",
        ));
    }

    let (updated, replacements) = match spec.mode {
        EditNoteMode::Replace => {
            let Some(old_str) = spec.old_string.filter(|s| !s.is_empty()) else {
                return Err(VaultError::validation(
                    "'old_string' must be non-empty for mode='replace'",
                ));
            };
            let Some(new_str) = spec.new_string else {
                return Err(VaultError::validation(
                    "'new_string' is required for mode='replace'",
                ));
            };
            if spec.include_frontmatter {
                let (text, count) = apply_note_replace(
                    &rd.content,
                    old_str,
                    new_str,
                    spec.replace_all,
                    spec.is_regex,
                )?;
                (text, Some(count))
            } else {
                let (_, body_slice, _) = split_frontmatter(&rd.content)?;
                let prefix_len = rd.content.len() - body_slice.len();
                let prefix = &rd.content[..prefix_len];
                let (edited_body, count) = apply_note_replace(
                    body_slice,
                    old_str,
                    new_str,
                    spec.replace_all,
                    spec.is_regex,
                )?;
                (format!("{prefix}{edited_body}"), Some(count))
            }
        }
        EditNoteMode::PatchSection => {
            let target_type = match spec.target_type {
                Some(SectionTargetType::Heading) => "heading",
                Some(SectionTargetType::Block) => "block",
                None => {
                    return Err(VaultError::validation(
                        "'target_type' ('heading' or 'block') is required for mode='patch_section'",
                    ));
                }
            };
            let Some(target) = spec.target.map(str::trim).filter(|s| !s.is_empty()) else {
                return Err(VaultError::validation(
                    "'target' is required for mode='patch_section'",
                ));
            };
            let Some(op) = spec.operation else {
                return Err(VaultError::validation(
                    "'operation' ('append', 'prepend', or 'replace') is required for mode='patch_section'",
                ));
            };
            let Some(content) = spec.content else {
                return Err(VaultError::validation(
                    "'content' is required for mode='patch_section'",
                ));
            };
            let text =
                patch_markdown_section(&rd.content, target_type, target, op.into(), content)?;
            (text, None)
        }
        EditNoteMode::Append => {
            let Some(content) = spec.content else {
                return Err(VaultError::validation(
                    "'content' is required for mode='append'",
                ));
            };
            (append_with_newline(&rd.content, content), None)
        }
        EditNoteMode::Prepend => {
            let Some(content) = spec.content else {
                return Err(VaultError::validation(
                    "'content' is required for mode='prepend'",
                ));
            };
            let (_, body_slice, _) = split_frontmatter(&rd.content)?;
            let prefix_len = rd.content.len() - body_slice.len();
            let prefix = &rd.content[..prefix_len];
            (prepend_after_prefix(prefix, body_slice, content), None)
        }
    };

    let expected = spec.expected_hash.unwrap_or(&rd.content_hash);
    let wr = engine
        .jail()
        .write_atomic(&rd.rel_path, &updated, false, Some(expected))?;
    let diff = write_diff_summary(&rd.content, &updated);
    Ok(NoteEditOutcome {
        rel_path: wr.rel_path,
        content_hash: wr.content_hash,
        size: wr.size,
        replacements,
        diff,
    })
}

fn run_batch_edit_item(
    engine: &VaultEngine,
    index: usize,
    item: BatchEditNoteItem,
) -> VaultResult<BatchEditNoteResultDto> {
    let path = trimmed_non_empty(Some(&item.path))
        .ok_or_else(|| VaultError::validation("'path' must be non-empty on batch edit item"))?;
    let spec = NoteEditSpec {
        path,
        mode: item.mode,
        old_string: item.old_string.as_deref(),
        new_string: item.new_string.as_deref(),
        replace_all: item.replace_all.unwrap_or(false),
        is_regex: item.is_regex.unwrap_or(false),
        include_frontmatter: item.include_frontmatter.unwrap_or(false),
        target_type: item.target_type,
        target: item.target.as_deref(),
        operation: item.operation,
        content: item.content.as_deref(),
        expected_hash: trimmed_non_empty(item.expected_hash.as_deref()),
    };
    let outcome = apply_single_note_edit(engine, &spec)?;
    Ok(BatchEditNoteResultDto {
        index,
        rel_path: outcome.rel_path,
        ok: true,
        content_hash: Some(outcome.content_hash),
        size: Some(outcome.size),
        replacements: outcome.replacements,
        diff: Some(outcome.diff.diff),
        lines_added: Some(outcome.diff.lines_added),
        lines_removed: Some(outcome.diff.lines_removed),
        diff_truncated: Some(outcome.diff.truncated),
        error: None,
        error_code: None,
    })
}

fn trimmed_non_empty(opt: Option<&str>) -> Option<&str> {
    opt.map(str::trim).filter(|s| !s.is_empty())
}

fn required_str<'a>(opt: Option<&'a str>, field: &str, action: &str) -> VaultResult<&'a str> {
    trimmed_non_empty(opt).ok_or_else(|| {
        VaultError::validation(format!("'{field}' is required for action='{action}'"))
    })
}

fn collect_target_task_ids(
    task_id: Option<&str>,
    task_ids: Option<Vec<String>>,
    action: &str,
) -> VaultResult<Vec<String>> {
    let mut out = Vec::new();
    let mut seen = FxHashSet::default();
    if let Some(id) = trimmed_non_empty(task_id)
        && seen.insert(id.to_string())
    {
        out.push(id.to_string());
    }
    if let Some(ids) = task_ids {
        for raw in ids {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(VaultError::validation(format!(
                    "'task_ids' entries must not be empty for action='{action}'"
                )));
            }
            if seen.insert(trimmed.to_string()) {
                out.push(trimmed.to_string());
            }
        }
    }
    if out.is_empty() {
        return Err(VaultError::validation(format!(
            "'task_id' or 'task_ids' is required for action='{action}'"
        )));
    }
    Ok(out)
}

fn optional_clearable_string(opt: Option<String>) -> Option<Option<String>> {
    opt.map(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

fn normalize_note_ref(engine: &VaultEngine, raw: &str) -> VaultResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(VaultError::validation("note path must not be empty"));
    }
    let validated = engine
        .jail()
        .path_gate()
        .validate(trimmed, PathOp::ReadText)?;
    Ok(validated.as_str().to_string())
}

fn normalize_note_refs(engine: &VaultEngine, paths: Vec<String>) -> VaultResult<Vec<String>> {
    let mut out = Vec::with_capacity(paths.len());
    for p in paths {
        let norm = normalize_note_ref(engine, &p)?;
        if !out.contains(&norm) {
            out.push(norm);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Edit helpers
// ---------------------------------------------------------------------------

fn write_diff_summary(before: &str, after: &str) -> DiffSummary {
    compute_unified_diff(before, after, 2, 40, 2048)
}

fn note_file_stem(rel_path: &str) -> &str {
    let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    match file_name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => file_name,
    }
}

fn excalidraw_file_stem(rel_path: &str) -> &str {
    let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".excalidraw.md") && file_name.len() > ".excalidraw.md".len() {
        &file_name[..file_name.len() - ".excalidraw.md".len()]
    } else {
        note_file_stem(rel_path)
    }
}

fn apply_note_replace(
    haystack: &str,
    old_str: &str,
    new_str: &str,
    replace_all: bool,
    is_regex: bool,
) -> VaultResult<(String, usize)> {
    if is_regex {
        let re = RegexBuilder::new(old_str)
            .nest_limit(64)
            .size_limit(1 << 20)
            .build()
            .map_err(|err| VaultError::validation(format!("invalid regex pattern: {err}")))?;
        let count = re.find_iter(haystack).count();
        if count == 0 {
            return Err(VaultError::not_found(
                "regex pattern did not match any text in note",
            ));
        }
        if count > 1 && !replace_all {
            return Err(VaultError::ambiguous(format!(
                "regex pattern matched {count} occurrences"
            ))
            .with_hint("Provide more surrounding context in old_string or set replace_all=true"));
        }
        let updated = if replace_all {
            re.replace_all(haystack, new_str).into_owned()
        } else {
            re.replace(haystack, new_str).into_owned()
        };
        Ok((updated, count))
    } else {
        let count = haystack.matches(old_str).count();
        if count == 0 {
            return Err(VaultError::not_found(
                "old_string was not found in target note",
            ));
        }
        if count > 1 && !replace_all {
            return Err(
                VaultError::ambiguous(format!("old_string matched {count} occurrences")).with_hint(
                    "Provide more surrounding context in old_string or set replace_all=true",
                ),
            );
        }
        let updated = if replace_all {
            haystack.replace(old_str, new_str)
        } else {
            haystack.replacen(old_str, new_str, 1)
        };
        Ok((updated, count))
    }
}

fn is_markdown_list_line(line: &str) -> bool {
    let trimmed = line.trim_start_matches([' ', '\t']);
    if trimmed.starts_with("- ")
        || trimmed.starts_with("* ")
        || trimmed.starts_with("+ ")
        || trimmed == "-"
        || trimmed == "*"
        || trimmed == "+"
    {
        return true;
    }
    let digits_len = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len == 0 {
        return false;
    }
    let rest = &trimmed[digits_len..];
    rest.starts_with(". ") || rest.starts_with(") ")
}

fn is_markdown_blockquote_line(line: &str) -> bool {
    line.trim_start_matches([' ', '\t']).starts_with('>')
}

fn is_indented_continuation(line: &str) -> bool {
    line.starts_with('\t') || line.starts_with("  ")
}

fn append_with_newline(existing: &str, content: &str) -> String {
    if content.is_empty() {
        return existing.to_string();
    }
    let eol = if existing.contains("\r\n") || content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    if existing.is_empty() {
        let mut out = content.to_string();
        if !out.ends_with('\n') {
            out.push_str(eol);
        }
        return out;
    }

    let existing_ends_blank = existing.ends_with("\n\n")
        || existing.ends_with("\r\n\r\n")
        || (existing.contains('\n')
            && existing.lines().last().is_some_and(|l| l.trim().is_empty()));
    let content_starts_blank = content.starts_with('\n') || content.starts_with("\r\n");

    let last_non_empty = existing.lines().rev().find(|l| !l.trim().is_empty());
    let first_non_empty = content.lines().find(|l| !l.trim().is_empty());

    let need_blank_line = !existing_ends_blank
        && !content_starts_blank
        && match (last_non_empty, first_non_empty) {
            (Some(last), Some(first)) => {
                (is_markdown_list_line(last)
                    && !is_markdown_list_line(first)
                    && !is_indented_continuation(first))
                    || (is_markdown_blockquote_line(last) && !is_markdown_blockquote_line(first))
            }
            _ => false,
        };

    let mut out = String::with_capacity(existing.len() + content.len() + 6);
    out.push_str(existing);
    if !out.ends_with('\n') {
        out.push_str(eol);
    }
    if need_blank_line {
        out.push_str(eol);
    }
    out.push_str(content);
    if !out.ends_with('\n') {
        out.push_str(eol);
    }
    out
}

fn prepend_after_prefix(prefix: &str, body_slice: &str, content: &str) -> String {
    if content.is_empty() {
        return format!("{prefix}{body_slice}");
    }
    let eol = if prefix.contains("\r\n") || body_slice.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut out = String::with_capacity(prefix.len() + content.len() + body_slice.len() + 4);
    out.push_str(prefix);
    if !prefix.is_empty() && !prefix.ends_with('\n') {
        out.push_str(eol);
    }
    out.push_str(content);
    if !body_slice.is_empty() && !content.ends_with('\n') {
        out.push_str(eol);
    }
    out.push_str(body_slice);
    out
}

// ---------------------------------------------------------------------------
// move_note link rewriting engine
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum FileLinkRewriteStep {
    Standard {
        spec: LinkRewriteSpec,
        canvas_to_rel: String,
    },
    MarkdownRelativeOnly(LinkRewriteSpec),
}

struct PlannedFileRewrite {
    rel_path: String,
    new_content: String,
    orig_hash: String,
    links_updated: usize,
    doc_kind: Option<DocKind>,
    steps: Vec<FileLinkRewriteStep>,
}

#[derive(Clone)]
struct LinkRewriteSpec {
    matching_targets: HashSet<String>,
    wiki_dest: String,
    md_dest: String,
    display_stem: String,
    use_markdown_links: bool,
}

fn execute_folder_move(
    engine: &VaultEngine,
    params: MoveNoteParams,
) -> VaultResult<(MoveNoteOutput, String)> {
    let gate = engine.jail().path_gate();
    let from_dir = gate.validate_dir(&params.from_path)?;
    let to_dir = gate.validate_dir(&params.to_path)?;

    let from_rel = from_dir.as_str();
    let to_rel = to_dir.as_str();
    if from_rel.is_empty() || to_rel.is_empty() {
        return Err(VaultError::validation(
            "source and destination folder paths cannot be vault root",
        ));
    }
    if from_rel == to_rel {
        return Err(VaultError::validation(
            "source and destination paths must differ",
        ));
    }
    if to_rel.starts_with(&format!("{from_rel}/")) {
        return Err(VaultError::validation("cannot move a folder inside itself"));
    }
    if params.expected_hash.is_some() {
        return Err(VaultError::validation(
            "expected_hash is not supported when moving a folder",
        ));
    }
    if engine.jail().exists(to_rel)? || engine.jail().is_dir(to_rel)? {
        return Err(VaultError::conflict(
            "destination folder or file already exists",
        ));
    }

    let entries = engine.jail().list_dir_files_recursive(from_rel)?;
    let prefix = format!("{from_rel}/");
    let file_pairs: Vec<(String, String)> = entries
        .iter()
        .map(|entry| {
            let suffix = entry
                .rel_path
                .strip_prefix(&prefix)
                .unwrap_or(&entry.rel_path);
            (entry.rel_path.clone(), format!("{to_rel}/{suffix}"))
        })
        .collect();
    let moved_files: Vec<String> = file_pairs.iter().map(|(_, dst)| dst.clone()).collect();

    let update_links = params.update_links.unwrap_or(true);
    let dry_run = params.dry_run.unwrap_or(false);

    let rewrites = if update_links {
        plan_batch_move_link_rewrites(engine, &file_pairs)?
    } else {
        Vec::new()
    };

    let updated_files: Vec<UpdatedLinkFileDto> = rewrites
        .iter()
        .map(|r| UpdatedLinkFileDto {
            rel_path: r.rel_path.clone(),
            links_updated: r.links_updated,
        })
        .collect();
    let total_links_updated: usize = updated_files.iter().map(|f| f.links_updated).sum();

    if dry_run {
        let moved_count = moved_files.len();
        let output = MoveNoteOutput {
            from_path: from_rel.to_string(),
            to_path: to_rel.to_string(),
            dry_run: true,
            updated_files,
            total_links_updated,
            content_hash: String::new(),
            vault_hash: engine.vault_hash(),
            is_folder: Some(true),
            moved_files: Some(moved_files),
        };
        let msg = format!(
            "Dry run: moving folder '{from_rel}' -> '{to_rel}' ({moved_count} file(s)) would update {total_links_updated} link(s) across {} file(s).",
            output.updated_files.len()
        );
        return Ok((output, msg));
    }

    let mv_dir = engine.jail().move_dir(from_rel, to_rel)?;

    let store_res = engine.rewrite_store_note_prefix(&mv_dir.from_rel, &mv_dir.to_rel);
    let link_res = apply_planned_link_rewrites(engine, &rewrites);
    let refresh_res = engine.refresh();
    store_res?;
    link_res?;
    refresh_res?;

    let moved_dest: Vec<String> = mv_dir.moved_files.into_iter().map(|(_, dst)| dst).collect();
    let moved_count = moved_dest.len();
    let file_count = updated_files.len();
    let output = MoveNoteOutput {
        from_path: mv_dir.from_rel.clone(),
        to_path: mv_dir.to_rel.clone(),
        dry_run: false,
        updated_files,
        total_links_updated,
        content_hash: String::new(),
        vault_hash: engine.vault_hash(),
        is_folder: Some(true),
        moved_files: Some(moved_dest),
    };
    let msg = format!(
        "Moved folder '{}' -> '{}' ({moved_count} file(s), updated {total_links_updated} link(s) across {file_count} file(s)).",
        mv_dir.from_rel, mv_dir.to_rel
    );
    Ok((output, msg))
}

fn plan_move_link_rewrites(
    engine: &VaultEngine,
    from_rel: &str,
    to_rel: &str,
) -> VaultResult<Vec<PlannedFileRewrite>> {
    plan_batch_move_link_rewrites(engine, &[(from_rel.to_string(), to_rel.to_string())])
}

fn plan_batch_move_link_rewrites(
    engine: &VaultEngine,
    file_pairs: &[(String, String)],
) -> VaultResult<Vec<PlannedFileRewrite>> {
    if file_pairs.is_empty() {
        return Ok(Vec::new());
    }

    let moved_map: BTreeMap<String, String> = file_pairs.iter().cloned().collect();
    let mut targets_by_source: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();

    for (from_rel, to_rel) in file_pairs {
        let backlinks = match engine.backlinks(from_rel) {
            Ok(bls) => bls,
            Err(err) if err.code == ErrorCode::NotFound => Vec::new(),
            Err(err) => return Err(err),
        };
        for bl in backlinks {
            let entry = targets_by_source.entry(bl.source_path).or_default();
            if !entry.iter().any(|(old, _)| old == from_rel) {
                entry.push((from_rel.clone(), to_rel.clone()));
            }
        }
        // Check self-links inside moved files (LinkGraph::backlinks excludes self-loops)
        // and relative links inside moved files when their parent directory changed.
        let has_self_link = engine
            .outlinks(from_rel)
            .map(|ols| {
                ols.iter()
                    .any(|ol| ol.resolved_path.as_deref() == Some(from_rel.as_str()))
            })
            .unwrap_or(false);
        if has_self_link || rel_parent_dir(from_rel) != rel_parent_dir(to_rel) {
            let entry = targets_by_source.entry(from_rel.clone()).or_default();
            if has_self_link && !entry.iter().any(|(old, _)| old == from_rel) {
                entry.push((from_rel.clone(), to_rel.clone()));
            }
        }
    }

    if targets_by_source.is_empty() {
        return Ok(Vec::new());
    }

    let app = &engine.config().app;
    let mut rewrites = Vec::new();

    for (src_path, target_pairs) in targets_by_source {
        let outlinks = match engine.outlinks(&src_path) {
            Ok(ols) => ols,
            Err(_) => continue,
        };

        let rd = engine.jail().read_text(&src_path)?;
        let effective_src_path = moved_map
            .get(&src_path)
            .cloned()
            .unwrap_or_else(|| src_path.clone());
        let doc_kind = engine.get_doc(&src_path).map(|d| d.kind);
        let lower = src_path.to_ascii_lowercase();

        let mut steps = Vec::new();

        for (from_rel, to_rel) in &target_pairs {
            let mut matching_targets = HashSet::new();
            for ol in &outlinks {
                if ol.resolved_path.as_deref() == Some(from_rel.as_str()) {
                    matching_targets.insert(normalize_link_key(&ol.raw_target));
                }
            }
            if matching_targets.is_empty() {
                continue;
            }

            let to_stem_unique = is_dest_stem_unique_batch(engine, &moved_map, from_rel, to_rel);
            let display_stem =
                strip_md_ext(to_rel.rsplit('/').next().unwrap_or(to_rel)).to_string();
            let (wiki_dest, md_dest) = format_moved_destinations(
                &effective_src_path,
                to_rel,
                app.new_link_format,
                to_stem_unique,
            );

            let spec = LinkRewriteSpec {
                matching_targets,
                wiki_dest,
                md_dest,
                display_stem,
                use_markdown_links: app.use_markdown_links,
            };

            steps.push(FileLinkRewriteStep::Standard {
                spec,
                canvas_to_rel: to_rel.clone(),
            });
        }

        // Rewrite relative Markdown links inside a moved note that point to unmoved vault files.
        if let Some(new_src_path) = moved_map.get(&src_path)
            && rel_parent_dir(&src_path) != rel_parent_dir(new_src_path)
            && (matches!(doc_kind, Some(DocKind::Markdown)) || lower.ends_with(".md"))
        {
            let mut seen_unmoved = HashSet::new();
            for ol in &outlinks {
                let Some(ref target_rel) = ol.resolved_path else {
                    continue;
                };
                if moved_map.contains_key(target_rel)
                    || ol.source != LinkSource::Body
                    || !seen_unmoved.insert(target_rel.clone())
                {
                    continue;
                }
                if !is_parent_relative_target(&src_path, &ol.raw_target, target_rel) {
                    continue;
                }
                let mut matching_targets = HashSet::new();
                matching_targets.insert(normalize_link_key(&ol.raw_target));
                let rel_md =
                    percent_encode_md_path(&compute_relative_path(new_src_path, target_rel));
                let spec = LinkRewriteSpec {
                    matching_targets,
                    wiki_dest: strip_md_ext(target_rel).to_string(),
                    md_dest: rel_md,
                    display_stem: strip_md_ext(target_rel.rsplit('/').next().unwrap_or(target_rel))
                        .to_string(),
                    use_markdown_links: true,
                };
                steps.push(FileLinkRewriteStep::MarkdownRelativeOnly(spec));
            }
        }

        if steps.is_empty() {
            continue;
        }

        let (working_content, total_links_updated) =
            apply_file_link_rewrites(&rd.rel_path, &rd.content, doc_kind, &steps)?;

        if total_links_updated > 0 && working_content != rd.content {
            rewrites.push(PlannedFileRewrite {
                rel_path: effective_src_path,
                new_content: working_content,
                orig_hash: rd.content_hash,
                links_updated: total_links_updated,
                doc_kind,
                steps,
            });
        }
    }

    Ok(rewrites)
}

fn apply_file_link_rewrites(
    rel_path: &str,
    raw_content: &str,
    doc_kind: Option<DocKind>,
    steps: &[FileLinkRewriteStep],
) -> VaultResult<(String, usize)> {
    let lower = rel_path.to_ascii_lowercase();
    let mut working_content = raw_content.to_string();
    let mut total_links_updated = 0_usize;

    for step in steps {
        let (next_content, links_updated) = match step {
            FileLinkRewriteStep::Standard {
                spec,
                canvas_to_rel,
            } => {
                if matches!(doc_kind, Some(DocKind::Excalidraw))
                    || lower.ends_with(".excalidraw.md")
                    || lower.ends_with(".excalidraw")
                {
                    rewrite_excalidraw_links(rel_path, &working_content, spec)?
                } else if matches!(doc_kind, Some(DocKind::Canvas)) || lower.ends_with(".canvas") {
                    rewrite_canvas_links(&working_content, &spec.matching_targets, canvas_to_rel)?
                } else if matches!(doc_kind, Some(DocKind::Markdown)) || lower.ends_with(".md") {
                    rewrite_markdown_document(&working_content, spec)?
                } else {
                    continue;
                }
            }
            FileLinkRewriteStep::MarkdownRelativeOnly(spec) => {
                if matches!(doc_kind, Some(DocKind::Markdown)) || lower.ends_with(".md") {
                    rewrite_markdown_document_md_only(&working_content, spec)?
                } else {
                    continue;
                }
            }
        };

        if links_updated > 0 && next_content != working_content {
            working_content = next_content;
            total_links_updated += links_updated;
        }
    }

    Ok((working_content, total_links_updated))
}

fn apply_planned_link_rewrites(
    engine: &VaultEngine,
    rewrites: &[PlannedFileRewrite],
) -> VaultResult<()> {
    for rw in rewrites {
        match engine.jail().write_atomic(
            &rw.rel_path,
            &rw.new_content,
            false,
            Some(&rw.orig_hash),
        ) {
            Ok(_) => {}
            Err(err) if err.code == ErrorCode::Conflict => {
                let fresh = engine.jail().read_text(&rw.rel_path)?;
                let (rebased_content, _) = apply_file_link_rewrites(
                    &fresh.rel_path,
                    &fresh.content,
                    rw.doc_kind,
                    &rw.steps,
                )?;
                if rebased_content != fresh.content {
                    engine.jail().write_atomic(
                        &fresh.rel_path,
                        &rebased_content,
                        false,
                        Some(&fresh.content_hash),
                    )?;
                }
            }
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn rel_parent_dir(rel_path: &str) -> &str {
    rel_path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn is_parent_relative_target(src_path: &str, raw_target: &str, resolved_target: &str) -> bool {
    let trimmed = raw_target.trim().replace('\\', "/");
    if trimmed.starts_with("./") || trimmed.starts_with("../") {
        return true;
    }
    let src_dir = rel_parent_dir(src_path);
    if src_dir.is_empty() {
        return false;
    }
    let joined = format!("{src_dir}/{}", trimmed.trim_start_matches('/'));
    joined == resolved_target || format!("{joined}.md") == resolved_target
}

fn rewrite_markdown_document_md_only(
    raw: &str,
    spec: &LinkRewriteSpec,
) -> VaultResult<(String, usize)> {
    let (_, body_slice, _) = split_frontmatter(raw)?;
    let prefix_len = raw.len() - body_slice.len();
    let prefix = &raw[..prefix_len];
    let excluded = compute_body_excluded_ranges(body_slice);
    let mut all_edits: Vec<(Range<usize>, String)> = Vec::new();
    let mut line_start = 0_usize;

    for segment in body_slice.split_inclusive('\n') {
        let line_end_raw = line_start + segment.len();
        let line_str = segment
            .strip_suffix('\n')
            .map(|s| s.strip_suffix('\r').unwrap_or(s))
            .unwrap_or_else(|| segment.strip_suffix('\r').unwrap_or(segment));
        let (_, wikilink_ranges_abs) =
            collect_wikilink_edits(line_str, line_start, &excluded, spec);
        let md_edits = collect_markdown_link_edits(
            line_str,
            line_start,
            &excluded,
            &wikilink_ranges_abs,
            spec,
        );
        all_edits.extend(md_edits);
        line_start = line_end_raw;
    }

    if all_edits.is_empty() {
        return Ok((raw.to_string(), 0));
    }
    all_edits.sort_by_key(|(r, _)| r.start);
    let count = all_edits.len();
    let new_body = apply_range_edits(body_slice, all_edits);
    Ok((format!("{prefix}{new_body}"), count))
}

fn is_dest_stem_unique_batch(
    engine: &VaultEngine,
    moved_map: &BTreeMap<String, String>,
    from_rel: &str,
    to_rel: &str,
) -> bool {
    let to_file = to_rel.rsplit('/').next().unwrap_or(to_rel);
    let to_key = strip_md_ext(to_file).to_lowercase();

    let mut ignore = FxHashSet::default();
    ignore.insert(from_rel.to_string());
    ignore.insert(to_rel.to_string());
    for k in moved_map.keys() {
        ignore.insert(k.clone());
    }
    if !engine.has_unique_stem(&to_key, &ignore) {
        return false;
    }

    !moved_map.values().any(|dest_rel| {
        if dest_rel == to_rel {
            return false;
        }
        let cand_file = dest_rel.rsplit('/').next().unwrap_or(dest_rel);
        strip_md_ext(cand_file).to_lowercase() == to_key
    })
}

fn format_moved_destinations(
    source_path: &str,
    to_rel: &str,
    format: NewLinkFormat,
    to_stem_unique: bool,
) -> (String, String) {
    let raw_rel = match format {
        NewLinkFormat::Shortest => {
            if to_stem_unique {
                to_rel.rsplit('/').next().unwrap_or(to_rel).to_string()
            } else {
                to_rel.to_string()
            }
        }
        NewLinkFormat::Relative => compute_relative_path(source_path, to_rel),
        NewLinkFormat::Absolute => to_rel.to_string(),
    };

    let wiki_dest = strip_md_ext(&raw_rel).to_string();
    let md_dest = percent_encode_md_path(&raw_rel);
    (wiki_dest, md_dest)
}

fn compute_relative_path(from_file: &str, to_file: &str) -> String {
    let from_dirs: Vec<&str> = match from_file.rsplit_once('/') {
        Some((dir, _)) if !dir.is_empty() => dir.split('/').collect(),
        _ => Vec::new(),
    };
    let (to_dirs, to_name): (Vec<&str>, &str) = match to_file.rsplit_once('/') {
        Some((dir, name)) if !dir.is_empty() => (dir.split('/').collect(), name),
        _ => (Vec::new(), to_file),
    };

    let shared = from_dirs
        .iter()
        .zip(to_dirs.iter())
        .take_while(|(a, b)| a == b)
        .count();

    let mut parts = Vec::new();
    parts.extend(std::iter::repeat_n("..", from_dirs.len() - shared));
    for seg in &to_dirs[shared..] {
        parts.push(seg);
    }
    parts.push(to_name);
    parts.join("/")
}

fn strip_md_ext(path: &str) -> &str {
    if path.len() > 3 && path[path.len() - 3..].eq_ignore_ascii_case(".md") {
        &path[..path.len() - 3]
    } else {
        path
    }
}

fn percent_encode_md_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for ch in path.chars() {
        match ch {
            ' ' => out.push_str("%20"),
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            '#' => out.push_str("%23"),
            '?' => out.push_str("%3F"),
            _ => out.push(ch),
        }
    }
    out
}

fn normalize_link_key(raw: &str) -> String {
    raw.trim().replace('\\', "/").to_lowercase()
}

fn rewrite_markdown_document(raw: &str, spec: &LinkRewriteSpec) -> VaultResult<(String, usize)> {
    let (_, body_slice, _) = split_frontmatter(raw)?;
    let prefix_len = raw.len() - body_slice.len();
    let prefix = &raw[..prefix_len];

    let mut total = 0_usize;
    let new_prefix = if prefix.is_empty() {
        String::new()
    } else {
        let (rewritten_fm, fm_count) = rewrite_frontmatter_wikilinks(prefix, spec);
        total += fm_count;
        rewritten_fm
    };

    let (new_body, body_count) = rewrite_markdown_body(body_slice, spec);
    total += body_count;

    Ok((format!("{new_prefix}{new_body}"), total))
}

fn rewrite_frontmatter_wikilinks(prefix: &str, spec: &LinkRewriteSpec) -> (String, usize) {
    let mut out = String::with_capacity(prefix.len());
    let mut count = 0_usize;

    for segment in prefix.split_inclusive('\n') {
        let (line_body, line_ending) = if let Some(stripped) = segment.strip_suffix("\r\n") {
            (stripped, "\r\n")
        } else if let Some(stripped) = segment.strip_suffix('\n') {
            (stripped, "\n")
        } else {
            (segment, "")
        };

        let trimmed = line_body.trim();
        if trimmed == "---" {
            out.push_str(line_body);
            out.push_str(line_ending);
            continue;
        }

        let (edits, _) = collect_wikilink_edits(line_body, 0, &[], spec);
        if edits.is_empty() {
            out.push_str(line_body);
        } else {
            count += edits.len();
            out.push_str(&apply_range_edits(line_body, edits));
        }
        out.push_str(line_ending);
    }

    (out, count)
}

fn rewrite_markdown_body(body: &str, spec: &LinkRewriteSpec) -> (String, usize) {
    if body.is_empty() {
        return (String::new(), 0);
    }

    let excluded = compute_body_excluded_ranges(body);
    let mut all_edits: Vec<(Range<usize>, String)> = Vec::new();
    let mut line_start = 0_usize;

    for segment in body.split_inclusive('\n') {
        let line_end_raw = line_start + segment.len();
        let line_str = segment
            .strip_suffix('\n')
            .map(|s| s.strip_suffix('\r').unwrap_or(s))
            .unwrap_or_else(|| segment.strip_suffix('\r').unwrap_or(segment));

        let (wiki_edits, wikilink_ranges_abs) =
            collect_wikilink_edits(line_str, line_start, &excluded, spec);
        let md_edits = collect_markdown_link_edits(
            line_str,
            line_start,
            &excluded,
            &wikilink_ranges_abs,
            spec,
        );

        all_edits.extend(wiki_edits);
        all_edits.extend(md_edits);
        line_start = line_end_raw;
    }

    all_edits.sort_by_key(|(r, _)| r.start);
    let count = all_edits.len();
    if count == 0 {
        return (body.to_string(), 0);
    }
    (apply_range_edits(body, all_edits), count)
}

fn apply_range_edits(src: &str, edits: Vec<(Range<usize>, String)>) -> String {
    let mut out = String::with_capacity(src.len());
    let mut cursor = 0_usize;
    for (range, repl) in edits {
        out.push_str(&src[cursor..range.start]);
        out.push_str(&repl);
        cursor = range.end;
    }
    out.push_str(&src[cursor..]);
    out
}

fn compute_body_excluded_ranges(body: &str) -> Vec<Range<usize>> {
    let options = Options::ENABLE_WIKILINKS
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH;

    let mut code_block_ranges = Vec::new();
    let mut inline_code_ranges = Vec::new();
    let mut in_code_block = false;

    for (event, range) in Parser::new_ext(body, options).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_) | CodeBlockKind::Indented)) => {
                in_code_block = true;
                code_block_ranges.push(range);
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code_block = false;
            }
            Event::Code(_) if !in_code_block => {
                inline_code_ranges.push(range);
            }
            _ => {}
        }
    }

    let mut code_excluded = code_block_ranges;
    code_excluded.extend(inline_code_ranges);
    let mut excluded = merge_ranges(code_excluded);

    let comment_ranges = find_html_comment_ranges(body, &excluded);
    excluded.extend(comment_ranges);
    merge_ranges(excluded)
}

fn merge_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    if ranges.is_empty() {
        return ranges;
    }
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if r.start >= r.end {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && r.start <= last.end
        {
            last.end = last.end.max(r.end);
            continue;
        }
        merged.push(r);
    }
    merged
}

fn is_byte_excluded(excluded: &[Range<usize>], pos: usize) -> bool {
    let idx = excluded.partition_point(|r| r.start <= pos);
    idx > 0 && pos < excluded[idx - 1].end
}

fn is_range_excluded(excluded: &[Range<usize>], start: usize, end: usize) -> bool {
    let idx = excluded.partition_point(|r| r.end <= start);
    excluded
        .get(idx)
        .is_some_and(|r| r.start < end && r.end > start)
}

fn find_html_comment_ranges(body: &str, code_excluded: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut pos = 0_usize;
    while pos < body.len() {
        let Some(rel) = body[pos..].find("<!--") else {
            break;
        };
        let start = pos + rel;
        if is_byte_excluded(code_excluded, start) {
            pos = start + 4;
            continue;
        }
        if let Some(end_rel) = body[start + 4..].find("-->") {
            let end = start + 4 + end_rel + 3;
            out.push(start..end);
            pos = end;
        } else {
            out.push(start..body.len());
            break;
        }
    }
    out
}

fn is_escaped_at(s: &str, idx: usize) -> bool {
    let bytes = s.as_bytes();
    let mut backslashes = 0_usize;
    let mut cur = idx;
    while cur > 0 {
        cur -= 1;
        if bytes[cur] == b'\\' {
            backslashes += 1;
        } else {
            break;
        }
    }
    backslashes % 2 == 1
}

type SpanEdit = (Range<usize>, String);

fn collect_wikilink_edits(
    line_str: &str,
    base_offset: usize,
    excluded: &[Range<usize>],
    spec: &LinkRewriteSpec,
) -> (Vec<SpanEdit>, Vec<Range<usize>>) {
    let bytes = line_str.as_bytes();
    let mut edits = Vec::new();
    let mut wikilink_ranges_abs = Vec::new();
    let mut i = 0_usize;

    while i + 3 < bytes.len() {
        let is_embed = bytes[i] == b'!'
            && i + 2 < bytes.len()
            && bytes[i + 1] == b'['
            && bytes[i + 2] == b'['
            && !is_escaped_at(line_str, i);
        let open_bracket_idx = if is_embed { i + 1 } else { i };

        if bytes.get(open_bracket_idx) == Some(&b'[')
            && bytes.get(open_bracket_idx + 1) == Some(&b'[')
            && (is_embed || !is_escaped_at(line_str, open_bracket_idx))
        {
            let content_start = open_bracket_idx + 2;
            if let Some(close_rel) = line_str[content_start..].find("]]") {
                let inner = &line_str[content_start..content_start + close_rel];
                if !inner.contains('\n') && !inner.contains('[') && !inner.trim().is_empty() {
                    let match_start = if is_embed { i } else { open_bracket_idx };
                    let match_end = content_start + close_rel + 2;
                    let abs_range = (base_offset + match_start)..(base_offset + match_end);

                    if !is_range_excluded(excluded, abs_range.start, abs_range.end) {
                        wikilink_ranges_abs.push(abs_range.clone());
                        if let Some(repl) = rewrite_wikilink_inner(inner, is_embed, spec) {
                            edits.push((abs_range, repl));
                        }
                        i = match_end;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }

    (edits, wikilink_ranges_abs)
}

fn rewrite_wikilink_inner(inner: &str, is_embed: bool, spec: &LinkRewriteSpec) -> Option<String> {
    let (raw_dest, escaped_pipe, raw_alias) = match inner.find('|') {
        Some(pipe_idx) => {
            if pipe_idx > 0 && inner.as_bytes()[pipe_idx - 1] == b'\\' {
                (&inner[..pipe_idx - 1], true, Some(&inner[pipe_idx + 1..]))
            } else {
                (&inner[..pipe_idx], false, Some(&inner[pipe_idx + 1..]))
            }
        }
        None => (inner, false, None),
    };

    let raw_dest_trimmed = raw_dest.trim();
    let (target, subpath) = match raw_dest_trimmed.split_once('#') {
        Some((t, sub)) => {
            let sub_trimmed = sub.trim();
            (t.trim(), (!sub_trimmed.is_empty()).then_some(sub_trimmed))
        }
        None => (raw_dest_trimmed, None),
    };

    if target.is_empty() || !spec.matching_targets.contains(&normalize_link_key(target)) {
        return None;
    }

    let alias_trimmed = raw_alias.map(str::trim).filter(|a| !a.is_empty());

    if spec.use_markdown_links {
        let prefix = if is_embed { "![" } else { "[" };
        let display = alias_trimmed.unwrap_or(&spec.display_stem);
        let dest = match subpath {
            Some(sub) => format!("{}#{}", spec.md_dest, percent_encode_md_path(sub)),
            None => spec.md_dest.clone(),
        };
        Some(format!("{prefix}{display}]({dest})"))
    } else {
        let prefix = if is_embed { "![[" } else { "[[" };
        let mut out = String::from(prefix);
        out.push_str(&spec.wiki_dest);
        if let Some(sub) = subpath {
            out.push('#');
            out.push_str(sub);
        }
        if let Some(al) = alias_trimmed {
            out.push_str(if escaped_pipe { "\\|" } else { "|" });
            out.push_str(al);
        }
        out.push_str("]]");
        Some(out)
    }
}

fn collect_markdown_link_edits(
    line_str: &str,
    base_offset: usize,
    excluded: &[Range<usize>],
    wikilink_ranges_abs: &[Range<usize>],
    spec: &LinkRewriteSpec,
) -> Vec<(Range<usize>, String)> {
    let bytes = line_str.as_bytes();
    let mut edits = Vec::new();
    let mut i = 0_usize;

    while i < bytes.len() {
        let is_embed = bytes[i] == b'!'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'['
            && !is_escaped_at(line_str, i);
        let open_bracket = if is_embed { i + 1 } else { i };

        if bytes[open_bracket] != b'[' || (!is_embed && is_escaped_at(line_str, open_bracket)) {
            i += 1;
            continue;
        }
        if bytes.get(open_bracket + 1) == Some(&b'[')
            || (open_bracket > 0 && bytes[open_bracket - 1] == b'[')
        {
            i += 1;
            continue;
        }

        let match_start = if is_embed { i } else { open_bracket };
        let abs_start = base_offset + match_start;
        if is_byte_excluded(excluded, abs_start) || is_byte_excluded(wikilink_ranges_abs, abs_start)
        {
            i += 1;
            continue;
        }

        let Some(close_bracket) = find_unescaped_char(line_str, open_bracket + 1, b']') else {
            i += 1;
            continue;
        };
        if bytes.get(close_bracket + 1) != Some(&b'(') {
            i = open_bracket + 1;
            continue;
        }

        let dest_open = close_bracket + 1;
        let Some(dest_close) = find_matching_paren(line_str, dest_open) else {
            i = close_bracket + 1;
            continue;
        };

        let abs_end = base_offset + dest_close + 1;
        if is_range_excluded(excluded, abs_start, abs_end)
            || is_range_excluded(wikilink_ranges_abs, abs_start, abs_end)
        {
            i = dest_close + 1;
            continue;
        }

        let raw_label = &line_str[open_bracket + 1..close_bracket];
        let raw_dest = &line_str[dest_open + 1..dest_close];

        if let Some(repl) = rewrite_markdown_link_parts(raw_label, raw_dest, is_embed, spec) {
            edits.push((abs_start..abs_end, repl));
        }

        i = dest_close + 1;
    }

    edits
}

fn rewrite_markdown_link_parts(
    raw_label: &str,
    raw_dest: &str,
    is_embed: bool,
    spec: &LinkRewriteSpec,
) -> Option<String> {
    let trimmed = raw_dest.trim();
    if trimmed.is_empty() {
        return None;
    }

    let (cleaned_dest, title_suffix) = if let Some(after_open) = trimmed.strip_prefix('<') {
        let end_angle = after_open.find('>')?;
        let dest = after_open[..end_angle].trim();
        let rest = after_open[end_angle + 1..].trim();
        (dest, (!rest.is_empty()).then_some(rest))
    } else {
        split_markdown_link_title(trimmed)
    };

    if cleaned_dest.is_empty() || is_external_uri(cleaned_dest) {
        return None;
    }

    let (raw_path, raw_subpath) = match cleaned_dest.split_once('#') {
        Some((p, frag)) => (p.trim(), (!frag.trim().is_empty()).then_some(frag.trim())),
        None => (cleaned_dest, None),
    };

    let target = percent_decode(raw_path);
    if target.is_empty() || !spec.matching_targets.contains(&normalize_link_key(&target)) {
        return None;
    }

    let prefix = if is_embed { "![" } else { "[" };
    let mut new_dest = spec.md_dest.clone();
    if let Some(sub) = raw_subpath {
        new_dest.push('#');
        new_dest.push_str(sub);
    }
    if let Some(title) = title_suffix {
        Some(format!("{prefix}{raw_label}]({new_dest} {title})"))
    } else {
        Some(format!("{prefix}{raw_label}]({new_dest})"))
    }
}

fn find_unescaped_char(s: &str, start: usize, target: u8) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'\n' {
            return None;
        }
        if bytes[i] == target {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_matching_paren(s: &str, open_paren_idx: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0_usize;
    let mut i = open_paren_idx;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'\n' {
            return None;
        }
        if bytes[i] == b'(' {
            depth += 1;
        } else if bytes[i] == b')' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn split_markdown_link_title(dest: &str) -> (&str, Option<&str>) {
    let bytes = dest.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b.is_ascii_whitespace() {
            let rest = dest[idx..].trim_start();
            if rest.starts_with('"') || rest.starts_with('\'') {
                return (dest[..idx].trim_end(), Some(rest.trim_end()));
            }
        }
    }
    (dest.trim(), None)
}

fn is_external_uri(dest: &str) -> bool {
    let lower = dest.to_ascii_lowercase();
    lower.starts_with("http:")
        || lower.starts_with("https:")
        || lower.starts_with("mailto:")
        || lower.starts_with("obsidian:")
        || lower.starts_with("file:")
        || lower.starts_with("data:")
        || lower.starts_with("javascript:")
        || lower.starts_with("ftp:")
        || lower.starts_with("tel:")
        || lower.starts_with("//")
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0_usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn rewrite_excalidraw_links(
    rel_path: &str,
    raw: &str,
    spec: &LinkRewriteSpec,
) -> VaultResult<(String, usize)> {
    let mut parsed = parse_excalidraw(rel_path, raw)?;
    let mut total = 0_usize;

    if let Some(ref mut fm) = parsed.frontmatter {
        let (new_fm, fm_count) = rewrite_frontmatter_wikilinks(fm, spec);
        if fm_count > 0 {
            *fm = new_fm;
            total += fm_count;
        }
    }

    if !parsed.back_of_note.is_empty() {
        let (new_bon, bon_count) = rewrite_markdown_body(&parsed.back_of_note, spec);
        if bon_count > 0 {
            parsed.back_of_note = new_bon;
            total += bon_count;
        }
    }

    for el in &mut parsed.scene.elements {
        if el.is_deleted {
            continue;
        }
        if let Some(ref mut link) = el.link {
            let (new_link, cnt) = rewrite_excalidraw_link_value(link, spec);
            if cnt > 0 {
                *link = new_link;
                total += cnt;
            }
        }
        if let Some(ref mut txt) = el.text {
            let (new_txt, cnt) = rewrite_markdown_body(txt, spec);
            if cnt > 0 {
                *txt = new_txt.clone();
                if el.original_text.is_some() {
                    el.original_text = Some(new_txt);
                }
                total += cnt;
            }
        }
    }

    for val in parsed.embedded_files.values_mut() {
        let (new_val, cnt) = rewrite_excalidraw_link_value(val, spec);
        if cnt > 0 {
            *val = new_val;
            total += cnt;
        }
    }

    for val in parsed.element_links.values_mut() {
        let (new_val, cnt) = rewrite_excalidraw_link_value(val, spec);
        if cnt > 0 {
            *val = new_val;
            total += cnt;
        }
    }

    if total == 0 {
        return Ok((raw.to_string(), 0));
    }

    let serialized = serialize_parsed_excalidraw(&parsed)?;
    Ok((serialized, total))
}

fn rewrite_excalidraw_link_value(raw_val: &str, spec: &LinkRewriteSpec) -> (String, usize) {
    let trimmed = raw_val.trim();
    if trimmed.contains("[[") || trimmed.contains("](") {
        return rewrite_markdown_body(raw_val, spec);
    }

    let (target, subpath) = match trimmed.split_once('#') {
        Some((t, sub)) => (t.trim(), (!sub.trim().is_empty()).then_some(sub.trim())),
        None => (trimmed, None),
    };
    if !target.is_empty() && spec.matching_targets.contains(&normalize_link_key(target)) {
        let updated = match subpath {
            Some(sub) => format!("{}#{sub}", spec.wiki_dest),
            None => spec.wiki_dest.clone(),
        };
        return (updated, 1);
    }

    (raw_val.to_string(), 0)
}

fn rewrite_canvas_links(
    raw: &str,
    matching_targets: &HashSet<String>,
    to_rel: &str,
) -> VaultResult<(String, usize)> {
    let mut doc = parse_canvas(raw)?;
    let mut count = 0_usize;

    for node in &mut doc.nodes {
        if let Some(ref mut file) = node.file
            && matching_targets.contains(&normalize_link_key(file))
        {
            *file = to_rel.to_string();
            count += 1;
        }
        if let Some(ref mut bg) = node.background
            && matching_targets.contains(&normalize_link_key(bg))
        {
            *bg = to_rel.to_string();
            count += 1;
        }
    }

    if count == 0 {
        return Ok((raw.to_string(), 0));
    }

    let serialized = serde_json::to_string_pretty(&doc)
        .map_err(|err| VaultError::internal(format!("failed to serialize canvas: {err}")))?;
    Ok((serialized, count))
}

#[cfg(test)]
mod tests {
    use super::{
        FileLinkRewriteStep, LinkRewriteSpec, PlannedFileRewrite, append_with_newline,
        apply_planned_link_rewrites,
    };
    use obsidian_core::config::VaultDescriptor;
    use obsidian_core::index::VaultEngine;
    use obsidian_core::index::graph::DocKind;
    use std::collections::HashSet;
    use tempfile::TempDir;

    #[test]
    fn append_with_newline_separates_list_items_and_adds_trailing_newline() {
        assert_eq!(
            append_with_newline("- [x] done", "Footer line"),
            "- [x] done\n\nFooter line\n"
        );
        assert_eq!(
            append_with_newline("- [x] done\n", "Footer line"),
            "- [x] done\n\nFooter line\n"
        );
        assert_eq!(
            append_with_newline("- [x] done\n", "- [ ] next"),
            "- [x] done\n- [ ] next\n"
        );
        assert_eq!(
            append_with_newline("- [x] done\n\n", "Footer line\n"),
            "- [x] done\n\nFooter line\n"
        );
        assert_eq!(
            append_with_newline("1. first item\n", "Plain paragraph"),
            "1. first item\n\nPlain paragraph\n"
        );
        assert_eq!(
            append_with_newline("Paragraph\n", "More text"),
            "Paragraph\nMore text\n"
        );
    }

    #[test]
    fn apply_planned_link_rewrites_rebases_on_concurrent_conflict() {
        let tmp = TempDir::new().unwrap();
        let desc = VaultDescriptor {
            id: "v1".to_string(),
            name: "v1".to_string(),
            path: tmp.path().to_path_buf(),
            ts: 0,
            open: true,
        };
        let engine = VaultEngine::open_store_only(&desc, false, false).unwrap();
        let orig = engine
            .jail()
            .write_atomic("Notes/Backlink.md", "# Backlink\nSee [[Alpha]].\n", true, None)
            .unwrap();

        // Simulate concurrent edit by another session after planning.
        engine
            .jail()
            .write_atomic(
                "Notes/Backlink.md",
                "# Backlink\nConcurrent paragraph added.\nSee [[Alpha]].\n",
                false,
                Some(&orig.content_hash),
            )
            .unwrap();

        let mut matching = HashSet::new();
        matching.insert("alpha".to_string());
        let spec = LinkRewriteSpec {
            matching_targets: matching,
            wiki_dest: "Archive/Alpha".to_string(),
            md_dest: "Archive/Alpha.md".to_string(),
            display_stem: "Alpha".to_string(),
            use_markdown_links: false,
        };
        let planned = vec![PlannedFileRewrite {
            rel_path: "Notes/Backlink.md".to_string(),
            new_content: "# Backlink\nSee [[Archive/Alpha]].\n".to_string(),
            orig_hash: orig.content_hash,
            links_updated: 1,
            doc_kind: Some(DocKind::Markdown),
            steps: vec![FileLinkRewriteStep::Standard {
                spec,
                canvas_to_rel: "Archive/Alpha.md".to_string(),
            }],
        }];

        apply_planned_link_rewrites(&engine, &planned).unwrap();

        let final_content = engine.jail().read_text("Notes/Backlink.md").unwrap().content;
        assert!(final_content.contains("Concurrent paragraph added."));
        assert!(final_content.contains("[[Archive/Alpha]]"));
        assert!(!final_content.contains("[[Alpha]]"));
    }
}
