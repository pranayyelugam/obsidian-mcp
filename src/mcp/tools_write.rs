//! Mutating MCP tool implementations (`create_note`, `edit_note`, `update_frontmatter`,
//! `move_note`, `delete_note`, `edit_excalidraw`, `edit_canvas`).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Range;

use jiff::ZonedDateTime;
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use regex::RegexBuilder;
use rmcp::{
    ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult, tool,
    tool_router,
};

use crate::config::{NewFileLocation, NewLinkFormat, resolve_daily_note_path};
use crate::error::{ErrorCode, VaultError, VaultResult};
use crate::index::VaultEngine;
use crate::index::graph::DocKind;
use crate::mcp::server::ObsidianServer;
use crate::mcp::types::{
    CreateNoteOutput, CreateNoteParams, DeleteNoteOutput, DeleteNoteParams, EditCanvasOutput,
    EditCanvasParams, EditExcalidrawOutput, EditExcalidrawParams, EditNoteMode, EditNoteOutput,
    EditNoteParams, ExcalidrawEditAction, MoveNoteOutput, MoveNoteParams, SectionTargetType,
    UpdateFrontmatterOutput, UpdateFrontmatterParams, UpdatedLinkFileDto,
};
use crate::parsers::canvas::{CanvasOp, apply_canvas_ops, parse_canvas};
use crate::parsers::excalidraw::{
    ExcalidrawEdgeSpec, ExcalidrawNodeSpec, ExcalidrawPatchOp, ParsedExcalidraw,
    create_excalidraw_md, parse_excalidraw, patch_excalidraw_md,
};
use crate::parsers::lz_string;
use crate::parsers::markdown::{
    FrontmatterPatch, mutate_frontmatter, parse_markdown_note, patch_markdown_section,
    split_frontmatter,
};
use crate::security::PathOp;

const EXCALIDRAW_BANNER: &str = "==⚠  Switch to EXCALIDRAW VIEW in the MORE OPTIONS menu of this document. ⚠== You can decompress Drawing data with the command palette: 'Decompress current Excalidraw file'. For more info check in plugin settings under 'Saving'";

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
            Ok(engine) => engine,
            Err(err) => return Self::err_result(err),
        };

        let target_raw = if params.daily == Some(true) {
            if params.path.is_some() {
                return Self::err_result(VaultError::validation(
                    "cannot specify 'path' when 'daily' is true",
                ));
            }
            let today = ZonedDateTime::now().date();
            match resolve_daily_note_path(
                &engine.config().daily_notes,
                params.date.as_deref(),
                today,
            ) {
                Ok(p) => p,
                Err(err) => return Self::err_result(err),
            }
        } else {
            let Some(raw_path) = params
                .path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Self::err_result(VaultError::validation(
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

        let validated = match engine
            .jail()
            .path_gate()
            .validate(&target_raw, PathOp::WriteText)
        {
            Ok(v) => v,
            Err(err) => return Self::err_result(err),
        };

        let stem = note_file_stem(validated.as_str());
        let user_content = params.content.as_deref().unwrap_or("");
        let mut final_content = if let Some(tmpl_path) = params
            .template
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let tmpl = match engine.jail().read_text(tmpl_path) {
                Ok(t) => t,
                Err(err) => return Self::err_result(err),
            };
            let now = ZonedDateTime::now();
            let date_str = format!("{:04}-{:02}-{:02}", now.year(), now.month(), now.day());
            let time_str = format!("{:02}:{:02}", now.hour(), now.minute());
            let rendered = tmpl
                .content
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
                match mutate_frontmatter(&final_content, &[FrontmatterPatch::Set(fm_map)]) {
                    Ok(updated) => updated,
                    Err(err) => return Self::err_result(err),
                };
        }

        let overwrite = params.overwrite.unwrap_or(false);
        let existed = match engine.jail().exists(validated.as_str()) {
            Ok(e) => e,
            Err(err) => return Self::err_result(err),
        };

        let expected_opt = params
            .expected_hash
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let (create_only, expected_hash, created) = if !overwrite {
            (true, None, true)
        } else if existed {
            let Some(expected) = expected_opt else {
                return Self::err_result(VaultError::validation(
                    "overwrite=true on an existing file requires expected_hash from read_note",
                ));
            };
            (false, Some(expected), false)
        } else if let Some(expected) = expected_opt {
            (false, Some(expected), false)
        } else {
            (true, None, true)
        };

        let wr = match engine.jail().write_atomic(
            validated.as_str(),
            &final_content,
            create_only,
            expected_hash,
        ) {
            Ok(r) => r,
            Err(err) => return Self::err_result(err),
        };

        if let Err(err) = engine.refresh() {
            return Self::err_result(err);
        }

        let output = CreateNoteOutput {
            rel_path: wr.rel_path.clone(),
            content_hash: wr.content_hash,
            vault_hash: engine.vault_hash(),
            size: wr.size,
            created,
        };

        let verb = if created { "Created" } else { "Overwrote" };
        Self::ok_structured(
            &output,
            format!("{verb} note '{}' ({} bytes).", wr.rel_path, wr.size),
        )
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
            Ok(engine) => engine,
            Err(err) => return Self::err_result(err),
        };

        let target_path = if params.daily == Some(true) {
            if params.path.is_some() {
                return Self::err_result(VaultError::validation(
                    "cannot specify 'path' when 'daily' is true",
                ));
            }
            let today = ZonedDateTime::now().date();
            match resolve_daily_note_path(
                &engine.config().daily_notes,
                params.date.as_deref(),
                today,
            ) {
                Ok(p) => p,
                Err(err) => return Self::err_result(err),
            }
        } else {
            let Some(path) = params
                .path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Self::err_result(VaultError::validation(
                    "must specify 'path' or 'daily: true'",
                ));
            };
            path.to_string()
        };

        let rd = match engine.jail().read_text(&target_path) {
            Ok(r) => r,
            Err(err) => return Self::err_result(err),
        };

        if let Some(expected) = params.expected_hash.as_deref()
            && expected != rd.content_hash
        {
            return Self::err_result(VaultError::conflict(
                "expected_hash mismatch; file was modified concurrently",
            ));
        }

        let (updated, replacements) = match params.mode {
            EditNoteMode::Replace => {
                let Some(old_str) = params.old_string.as_deref().filter(|s| !s.is_empty()) else {
                    return Self::err_result(VaultError::validation(
                        "'old_string' must be non-empty for mode='replace'",
                    ));
                };
                let Some(new_str) = params.new_string.as_deref() else {
                    return Self::err_result(VaultError::validation(
                        "'new_string' is required for mode='replace'",
                    ));
                };
                let replace_all = params.replace_all.unwrap_or(false);
                let is_regex = params.is_regex.unwrap_or(false);
                let include_frontmatter = params.include_frontmatter.unwrap_or(false);

                let res = if include_frontmatter {
                    apply_note_replace(&rd.content, old_str, new_str, replace_all, is_regex)
                } else {
                    match split_frontmatter(&rd.content) {
                        Ok((_, body_slice, _)) => {
                            let prefix_len = rd.content.len() - body_slice.len();
                            let prefix = &rd.content[..prefix_len];
                            apply_note_replace(body_slice, old_str, new_str, replace_all, is_regex)
                                .map(|(edited_body, count)| {
                                    (format!("{prefix}{edited_body}"), count)
                                })
                        }
                        Err(err) => Err(err),
                    }
                };

                match res {
                    Ok((text, count)) => (text, Some(count)),
                    Err(err) => return Self::err_result(err),
                }
            }
            EditNoteMode::PatchSection => {
                let target_type = match params.target_type {
                    Some(SectionTargetType::Heading) => "heading",
                    Some(SectionTargetType::Block) => "block",
                    None => {
                        return Self::err_result(VaultError::validation(
                            "'target_type' ('heading' or 'block') is required for mode='patch_section'",
                        ));
                    }
                };
                let Some(target) = params
                    .target
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return Self::err_result(VaultError::validation(
                        "'target' is required for mode='patch_section'",
                    ));
                };
                let Some(op) = params.operation else {
                    return Self::err_result(VaultError::validation(
                        "'operation' ('append', 'prepend', or 'replace') is required for mode='patch_section'",
                    ));
                };
                let Some(content) = params.content.as_deref() else {
                    return Self::err_result(VaultError::validation(
                        "'content' is required for mode='patch_section'",
                    ));
                };

                match patch_markdown_section(&rd.content, target_type, target, op.into(), content) {
                    Ok(text) => (text, None),
                    Err(err) => return Self::err_result(err),
                }
            }
            EditNoteMode::Append => {
                let Some(content) = params.content.as_deref() else {
                    return Self::err_result(VaultError::validation(
                        "'content' is required for mode='append'",
                    ));
                };
                (append_with_newline(&rd.content, content), None)
            }
            EditNoteMode::Prepend => {
                let Some(content) = params.content.as_deref() else {
                    return Self::err_result(VaultError::validation(
                        "'content' is required for mode='prepend'",
                    ));
                };
                let body_slice = match split_frontmatter(&rd.content) {
                    Ok((_, body, _)) => body,
                    Err(err) => return Self::err_result(err),
                };
                let prefix_len = rd.content.len() - body_slice.len();
                let prefix = &rd.content[..prefix_len];
                (prepend_after_prefix(prefix, body_slice, content), None)
            }
        };

        let expected = params.expected_hash.as_deref().unwrap_or(&rd.content_hash);
        let wr = match engine
            .jail()
            .write_atomic(&rd.rel_path, &updated, false, Some(expected))
        {
            Ok(r) => r,
            Err(err) => return Self::err_result(err),
        };

        if let Err(err) = engine.refresh() {
            return Self::err_result(err);
        }

        let output = EditNoteOutput {
            rel_path: wr.rel_path.clone(),
            mode: params.mode,
            content_hash: wr.content_hash,
            vault_hash: engine.vault_hash(),
            size: wr.size,
            replacements,
        };

        let summary = match replacements {
            Some(n) => format!(
                "Edited '{}' ({n} replacement(s), {} bytes).",
                wr.rel_path, wr.size
            ),
            None => format!("Edited '{}' ({} bytes).", wr.rel_path, wr.size),
        };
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
            Ok(engine) => engine,
            Err(err) => return Self::err_result(err),
        };

        let rd = match engine.jail().read_text(&params.path) {
            Ok(r) => r,
            Err(err) => return Self::err_result(err),
        };

        if let Some(expected) = params.expected_hash.as_deref()
            && expected != rd.content_hash
        {
            return Self::err_result(VaultError::conflict(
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
            return Self::err_result(VaultError::validation(
                "at least one frontmatter operation (set, delete, add_tags, remove_tags, add_aliases, remove_aliases) must be specified",
            ));
        }

        let updated = match mutate_frontmatter(&rd.content, &patches) {
            Ok(s) => s,
            Err(err) => return Self::err_result(err),
        };

        let parsed = match parse_markdown_note(&rd.rel_path, &updated) {
            Ok(p) => p,
            Err(err) => return Self::err_result(err),
        };

        let expected = params.expected_hash.as_deref().unwrap_or(&rd.content_hash);
        let wr = match engine
            .jail()
            .write_atomic(&rd.rel_path, &updated, false, Some(expected))
        {
            Ok(r) => r,
            Err(err) => return Self::err_result(err),
        };

        if let Err(err) = engine.refresh() {
            return Self::err_result(err);
        }

        let frontmatter: BTreeMap<String, serde_json::Value> = parsed
            .frontmatter
            .map(|m| m.into_iter().collect())
            .unwrap_or_default();
        let tags = parsed.frontmatter_tags;
        let aliases = parsed.aliases;

        let output = UpdateFrontmatterOutput {
            rel_path: wr.rel_path.clone(),
            content_hash: wr.content_hash,
            vault_hash: engine.vault_hash(),
            frontmatter,
            tags: tags.clone(),
            aliases: aliases.clone(),
        };

        Self::ok_structured(
            &output,
            format!(
                "Updated frontmatter on '{}' ({} tag(s), {} alias(es)).",
                wr.rel_path,
                tags.len(),
                aliases.len()
            ),
        )
    }

    /// Move or rename a note/asset and automatically rewrite incoming links across
    /// Markdown, Excalidraw, and Canvas files (with optional `dry_run` preview).
    #[tool(
        name = "move_note",
        description = "Move or rename a note and rewrite incoming links across Markdown, Excalidraw, and Canvas files honoring Obsidian link settings, with optional dry_run preview.",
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
            Ok(engine) => engine,
            Err(err) => return Self::err_result(err),
        };

        let gate = engine.jail().path_gate();
        let from_val = match gate.validate(&params.from_path, PathOp::MoveSource) {
            Ok(v) => v,
            Err(err) => return Self::err_result(err),
        };
        let to_val = match gate.validate(&params.to_path, PathOp::MoveDest) {
            Ok(v) => v,
            Err(err) => return Self::err_result(err),
        };

        let from_rel = from_val.as_str();
        let to_rel = to_val.as_str();
        if from_rel == to_rel {
            return Self::err_result(VaultError::validation(
                "source and destination paths must differ",
            ));
        }

        let src_stat = match engine.jail().stat(from_rel, true) {
            Ok(s) => s,
            Err(err) => return Self::err_result(err),
        };
        let src_hash = src_stat.content_hash.unwrap_or_default();

        if let Some(expected) = params.expected_hash.as_deref()
            && expected != src_hash
        {
            return Self::err_result(VaultError::conflict(
                "expected_hash mismatch; source file was modified concurrently",
            ));
        }

        let overwrite = params.overwrite.unwrap_or(false);
        if !overwrite {
            match engine.jail().exists(to_rel) {
                Ok(true) => {
                    return Self::err_result(VaultError::conflict(
                        "destination file already exists",
                    ));
                }
                Ok(false) => {}
                Err(err) => return Self::err_result(err),
            }
        }

        let update_links = params.update_links.unwrap_or(true);
        let dry_run = params.dry_run.unwrap_or(false);

        let rewrites = if update_links {
            match plan_move_link_rewrites(engine, from_rel, to_rel) {
                Ok(r) => r,
                Err(err) => return Self::err_result(err),
            }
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
            };
            return Self::ok_structured(
                &output,
                format!(
                    "Dry run: moving '{from_rel}' -> '{to_rel}' would update {total_links_updated} link(s) across {} file(s).",
                    output.updated_files.len()
                ),
            );
        }

        let mv = match engine.jail().move_file(
            from_rel,
            to_rel,
            overwrite,
            params.expected_hash.as_deref(),
        ) {
            Ok(r) => r,
            Err(err) => return Self::err_result(err),
        };

        for rw in &rewrites {
            if let Err(err) = engine.jail().write_atomic(
                &rw.rel_path,
                &rw.new_content,
                false,
                Some(&rw.orig_hash),
            ) {
                return Self::err_result(err);
            }
        }

        if let Err(err) = engine.refresh() {
            return Self::err_result(err);
        }

        let file_count = updated_files.len();
        let output = MoveNoteOutput {
            from_path: from_rel.to_string(),
            to_path: mv.rel_path.clone(),
            dry_run: false,
            updated_files,
            total_links_updated,
            content_hash: mv.content_hash,
            vault_hash: engine.vault_hash(),
        };

        Self::ok_structured(
            &output,
            format!(
                "Moved '{from_rel}' -> '{}' (updated {total_links_updated} link(s) across {file_count} file(s)).",
                mv.rel_path
            ),
        )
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
            Ok(engine) => engine,
            Err(err) => return Self::err_result(err),
        };

        let trimmed_path = params.path.trim();
        let target_is_dir =
            trimmed_path.ends_with('/') || engine.jail().is_dir(trimmed_path).unwrap_or(false);
        let cleanup_parents = params.cleanup_empty_parents.unwrap_or(false);

        if target_is_dir {
            if params
                .expected_hash
                .as_deref()
                .is_some_and(|h| !h.trim().is_empty())
            {
                return Self::err_result(VaultError::validation(
                    "expected_hash is only supported when deleting files, not directories",
                ));
            }
            let removed_dir = match engine.jail().remove_empty_dir(trimmed_path) {
                Ok(dir_rel) => dir_rel,
                Err(err) => return Self::err_result(err),
            };
            let removed_empty_dirs = if cleanup_parents {
                match engine.jail().remove_empty_parents(&removed_dir) {
                    Ok(dirs) => dirs,
                    Err(err) => return Self::err_result(err),
                }
            } else {
                Vec::new()
            };
            if let Err(err) = engine.refresh() {
                return Self::err_result(err);
            }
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
            return Self::ok_structured(&output, summary);
        }

        let del = if params.permanent.unwrap_or(false) {
            let Some(confirm) = params
                .confirm_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Self::err_result(VaultError::validation(
                    "'confirm_path' is required when permanent=true",
                ));
            };
            match engine.jail().permanent_delete(
                &params.path,
                confirm,
                params.expected_hash.as_deref(),
            ) {
                Ok(d) => d,
                Err(err) => return Self::err_result(err),
            }
        } else {
            match engine
                .jail()
                .soft_delete(&params.path, params.expected_hash.as_deref())
            {
                Ok(d) => d,
                Err(err) => return Self::err_result(err),
            }
        };

        let removed_empty_dirs = if cleanup_parents {
            match engine.jail().remove_empty_parents(&del.rel_path) {
                Ok(dirs) => dirs,
                Err(err) => return Self::err_result(err),
            }
        } else {
            Vec::new()
        };

        if let Err(err) = engine.refresh() {
            return Self::err_result(err);
        }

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
        Self::ok_structured(&output, summary)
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
            Ok(engine) => engine,
            Err(err) => return Self::err_result(err),
        };

        let validated = match engine
            .jail()
            .path_gate()
            .validate(&params.path, PathOp::WriteText)
        {
            Ok(v) => v,
            Err(err) => return Self::err_result(err),
        };

        if !validated
            .as_str()
            .to_ascii_lowercase()
            .ends_with(".excalidraw.md")
        {
            return Self::err_result(VaultError::validation(
                "'path' must end with '.excalidraw.md'",
            ));
        }

        let (wr, rendered_content) = match params.action {
            ExcalidrawEditAction::Create => {
                let title = params
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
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

                let content = match create_excalidraw_md(
                    title,
                    &nodes,
                    &edges,
                    &frames,
                    params.back_of_note.as_deref(),
                    compress,
                ) {
                    Ok(c) => c,
                    Err(err) => return Self::err_result(err),
                };

                let (create_only, expected) = match params.expected_hash.as_deref() {
                    Some(h) => (false, Some(h)),
                    None => (true, None),
                };
                let wr = match engine.jail().write_atomic(
                    validated.as_str(),
                    &content,
                    create_only,
                    expected,
                ) {
                    Ok(r) => r,
                    Err(err) => return Self::err_result(err),
                };
                (wr, content)
            }
            ExcalidrawEditAction::Patch => {
                let rd = match engine.jail().read_text(validated.as_str()) {
                    Ok(r) => r,
                    Err(err) => return Self::err_result(err),
                };
                if let Some(expected) = params.expected_hash.as_deref()
                    && expected != rd.content_hash
                {
                    return Self::err_result(VaultError::conflict(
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
                    return Self::err_result(VaultError::validation(
                        "patch action requires at least one operation in 'ops' or 'back_of_note'",
                    ));
                }

                let content =
                    match patch_excalidraw_md(&rd.content, &ops, params.back_of_note.as_deref()) {
                        Ok(c) => c,
                        Err(err) => return Self::err_result(err),
                    };

                let expected = params.expected_hash.as_deref().unwrap_or(&rd.content_hash);
                let wr =
                    match engine
                        .jail()
                        .write_atomic(&rd.rel_path, &content, false, Some(expected))
                    {
                        Ok(r) => r,
                        Err(err) => return Self::err_result(err),
                    };
                (wr, content)
            }
        };

        let parsed = match parse_excalidraw(&wr.rel_path, &rendered_content) {
            Ok(p) => p,
            Err(err) => return Self::err_result(err),
        };

        if let Err(err) = engine.refresh() {
            return Self::err_result(err);
        }

        let node_count = parsed.graph.nodes.len();
        let edge_count = parsed.graph.edges.len();
        let frame_count = parsed.graph.frames.len();

        let output = EditExcalidrawOutput {
            rel_path: wr.rel_path.clone(),
            content_hash: wr.content_hash,
            vault_hash: engine.vault_hash(),
            node_count,
            edge_count,
            frame_count,
        };

        Self::ok_structured(
            &output,
            format!(
                "Updated Excalidraw '{}': {frame_count} frame(s), {node_count} node(s), {edge_count} edge(s).",
                wr.rel_path
            ),
        )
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
            Ok(engine) => engine,
            Err(err) => return Self::err_result(err),
        };

        let validated = match engine
            .jail()
            .path_gate()
            .validate(&params.path, PathOp::WriteText)
        {
            Ok(v) => v,
            Err(err) => return Self::err_result(err),
        };

        if !validated.as_str().to_ascii_lowercase().ends_with(".canvas") {
            return Self::err_result(VaultError::validation("'path' must end with '.canvas'"));
        }

        if params.ops.is_empty() {
            return Self::err_result(VaultError::validation(
                "'ops' must contain at least one canvas operation",
            ));
        }

        let existed = match engine.jail().exists(validated.as_str()) {
            Ok(e) => e,
            Err(err) => return Self::err_result(err),
        };

        let (existing_content, create_only, expected_hash) = if existed {
            let rd = match engine.jail().read_text(validated.as_str()) {
                Ok(r) => r,
                Err(err) => return Self::err_result(err),
            };
            if let Some(expected) = params.expected_hash.as_deref()
                && expected != rd.content_hash
            {
                return Self::err_result(VaultError::conflict(
                    "expected_hash mismatch; canvas was modified concurrently",
                ));
            }
            let expected = params
                .expected_hash
                .unwrap_or_else(|| rd.content_hash.clone());
            (Some(rd.content), false, Some(expected))
        } else {
            if params.expected_hash.is_some() {
                return Self::err_result(VaultError::conflict(
                    "expected_hash provided but target canvas does not exist",
                ));
            }
            (None, true, None)
        };

        let ops: Vec<CanvasOp> = params.ops.into_iter().map(Into::into).collect();
        let updated = match apply_canvas_ops(existing_content.as_deref(), &ops) {
            Ok(s) => s,
            Err(err) => return Self::err_result(err),
        };

        let doc = match parse_canvas(&updated) {
            Ok(d) => d,
            Err(err) => return Self::err_result(err),
        };

        let wr = match engine.jail().write_atomic(
            validated.as_str(),
            &updated,
            create_only,
            expected_hash.as_deref(),
        ) {
            Ok(r) => r,
            Err(err) => return Self::err_result(err),
        };

        if let Err(err) = engine.refresh() {
            return Self::err_result(err);
        }

        let node_count = doc.nodes.len();
        let edge_count = doc.edges.len();
        let output = EditCanvasOutput {
            rel_path: wr.rel_path.clone(),
            content_hash: wr.content_hash,
            vault_hash: engine.vault_hash(),
            node_count,
            edge_count,
        };

        Self::ok_structured(
            &output,
            format!(
                "Updated canvas '{}': {node_count} node(s), {edge_count} edge(s).",
                wr.rel_path
            ),
        )
    }
}

// ---------------------------------------------------------------------------
// Edit helpers
// ---------------------------------------------------------------------------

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

struct PlannedFileRewrite {
    rel_path: String,
    new_content: String,
    orig_hash: String,
    links_updated: usize,
}

struct LinkRewriteSpec {
    matching_targets: HashSet<String>,
    wiki_dest: String,
    md_dest: String,
    display_stem: String,
    use_markdown_links: bool,
}

fn plan_move_link_rewrites(
    engine: &VaultEngine,
    from_rel: &str,
    to_rel: &str,
) -> VaultResult<Vec<PlannedFileRewrite>> {
    let backlinks = match engine.backlinks(from_rel) {
        Ok(bls) => bls,
        Err(err) if err.code == ErrorCode::NotFound => Vec::new(),
        Err(err) => return Err(err),
    };

    if backlinks.is_empty() {
        return Ok(Vec::new());
    }

    let source_paths: BTreeSet<String> = backlinks.into_iter().map(|b| b.source_path).collect();
    let app = &engine.config().app;
    let to_stem_unique = is_dest_stem_unique(engine, from_rel, to_rel);
    let display_stem = strip_md_ext(to_rel.rsplit('/').next().unwrap_or(to_rel)).to_string();

    let mut rewrites = Vec::new();
    for src_path in source_paths {
        if src_path == from_rel {
            continue;
        }
        let Ok(outlinks) = engine.outlinks(&src_path) else {
            continue;
        };

        let mut matching_targets = HashSet::new();
        for ol in outlinks {
            if ol.resolved_path.as_deref() == Some(from_rel) {
                matching_targets.insert(normalize_link_key(&ol.raw_target));
            }
        }
        if matching_targets.is_empty() {
            continue;
        }

        let (wiki_dest, md_dest) =
            format_moved_destinations(&src_path, to_rel, app.new_link_format, to_stem_unique);

        let spec = LinkRewriteSpec {
            matching_targets,
            wiki_dest,
            md_dest,
            display_stem: display_stem.clone(),
            use_markdown_links: app.use_markdown_links,
        };

        let rd = engine.jail().read_text(&src_path)?;
        let doc_kind = engine.get_doc(&src_path).map(|d| d.kind);
        let lower = src_path.to_ascii_lowercase();

        let (new_content, links_updated) = if matches!(doc_kind, Some(DocKind::Excalidraw))
            || lower.ends_with(".excalidraw.md")
            || lower.ends_with(".excalidraw")
        {
            rewrite_excalidraw_links(&rd.rel_path, &rd.content, &spec)?
        } else if matches!(doc_kind, Some(DocKind::Canvas)) || lower.ends_with(".canvas") {
            rewrite_canvas_links(&rd.content, &spec.matching_targets, to_rel)?
        } else if matches!(doc_kind, Some(DocKind::Markdown)) || lower.ends_with(".md") {
            rewrite_markdown_document(&rd.content, &spec)?
        } else {
            continue;
        };

        if links_updated > 0 && new_content != rd.content {
            rewrites.push(PlannedFileRewrite {
                rel_path: rd.rel_path,
                new_content,
                orig_hash: rd.content_hash,
                links_updated,
            });
        }
    }

    Ok(rewrites)
}

fn is_dest_stem_unique(engine: &VaultEngine, from_rel: &str, to_rel: &str) -> bool {
    let to_file = to_rel.rsplit('/').next().unwrap_or(to_rel);
    let to_key = strip_md_ext(to_file).to_lowercase();

    !engine.base_records().into_iter().any(|rec| {
        if rec.rel_path == from_rel || rec.rel_path == to_rel {
            return false;
        }
        let cand_file = rec.rel_path.rsplit('/').next().unwrap_or(&rec.rel_path);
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

    let mut fenced_code_ranges = Vec::new();
    let mut inline_code_ranges = Vec::new();
    let mut in_fenced_code = false;

    for (event, range) in Parser::new_ext(body, options).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))) => {
                in_fenced_code = true;
                fenced_code_ranges.push(range);
            }
            Event::End(TagEnd::CodeBlock) => {
                in_fenced_code = false;
            }
            Event::Code(_) if !in_fenced_code => {
                inline_code_ranges.push(range);
            }
            _ => {}
        }
    }

    let mut code_excluded = fenced_code_ranges;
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

fn serialize_parsed_excalidraw(parsed: &ParsedExcalidraw) -> VaultResult<String> {
    if !parsed.is_markdown_wrapper {
        return serde_json::to_string_pretty(&parsed.scene).map_err(|err| {
            VaultError::internal(format!("failed to serialize Excalidraw scene: {err}"))
        });
    }

    let mut out = String::new();
    if let Some(fm) = parsed.frontmatter.as_deref() {
        out.push_str("---\n");
        out.push_str(fm.trim_matches('\n'));
        out.push_str("\n---\n");
    } else {
        out.push_str("---\n\nexcalidraw-plugin: parsed\ntags: [excalidraw]\n\n---\n");
    }

    out.push_str(EXCALIDRAW_BANNER);
    out.push('\n');

    let trimmed_bon = parsed.back_of_note.trim();
    if !trimmed_bon.is_empty() {
        out.push('\n');
        out.push_str(trimmed_bon);
        out.push('\n');
    }

    out.push_str("\n# Excalidraw Data\n");
    out.push_str("## Text Elements\n");
    for el in &parsed.scene.elements {
        if !el.is_deleted
            && el.element_type == "text"
            && let Some(txt) = el.text.as_deref()
        {
            let cleaned = txt.trim_end_matches(['\r', '\n']);
            if !cleaned.is_empty() {
                out.push_str(&format!("{cleaned} ^{}\n\n", el.id));
            }
        }
    }

    let mut links = parsed.element_links.clone();
    for el in &parsed.scene.elements {
        if !el.is_deleted
            && let Some(link) = el.link.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            links.insert(el.id.clone(), link.to_string());
        }
    }
    if !links.is_empty() {
        out.push_str("## Element Links\n");
        for (id, target) in &links {
            out.push_str(&format!("{id}: {target}\n"));
        }
        out.push('\n');
    }

    if !parsed.embedded_files.is_empty() {
        out.push_str("## Embedded Files\n");
        for (fid, target) in &parsed.embedded_files {
            out.push_str(&format!("{fid}: {target}\n"));
        }
        out.push('\n');
    }

    out.push_str("%%\n## Drawing\n");
    if parsed.compressed {
        let json_str = serde_json::to_string(&parsed.scene).map_err(|err| {
            VaultError::internal(format!("failed to serialize Excalidraw scene: {err}"))
        })?;
        let compressed = lz_string::compress_to_base64(&json_str);
        let wrapped = lz_string::wrap_256(&compressed);
        out.push_str("```compressed-json\n");
        out.push_str(&wrapped);
        out.push_str("\n```\n%%\n");
    } else {
        let json_pretty = serde_json::to_string_pretty(&parsed.scene).map_err(|err| {
            VaultError::internal(format!("failed to serialize Excalidraw scene: {err}"))
        })?;
        out.push_str("```json\n");
        out.push_str(&json_pretty);
        out.push_str("\n```\n%%\n");
    }

    Ok(out)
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
    use super::append_with_newline;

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
}
