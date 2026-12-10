use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

use jiff::ZonedDateTime;
use rmcp::{
    ErrorData as McpError, RoleServer, ServerHandler,
    handler::server::common::reject_cursor,
    handler::server::tool::ToolRouter,
    model::{
        CallToolResult, ContentBlock, GetPromptRequestParams, GetPromptResponse, GetPromptResult,
        Implementation, ListPromptsResult, ListResourceTemplatesResult, ListResourcesResult,
        PaginatedRequestParams, Prompt, PromptArgument, PromptMessage, ReadResourceRequestParams,
        ReadResourceResponse, ReadResourceResult, Resource, ResourceContents, ResourceTemplate,
        ResourceUpdatedNotificationParam, Role, ServerCapabilities, ServerConfig,
        SubscribeRequestParams, UnsubscribeRequestParams,
    },
    service::RequestContext,
    tool_handler,
};

use crate::config::resolve_daily_note_path;
use crate::error::{ErrorCode, VaultError, VaultResult};
use crate::index::VaultEngine;
use crate::mcp::types::{ReminderDto, ReminderTriggerDto, VaultInfoDto};

const SERVER_INSTRUCTIONS: &str = "Local-first Obsidian knowledgebase MCP server. Use progressive disclosure: start with vault_overview or search_vault, inspect note structure with read_note (outline or section mode), query .base views or graph neighborhoods as needed, use inspect_visual for Excalidraw, Canvas, or image files, organize work via Spaces/Projects/Scratchpads (workspace_query, manage_workspace) and native Tasks/Reminders (tasks_and_reminders, manage_tasks, manage_reminders), and inspect due reminders via obsidian://reminders/due.";

/// MCP server handler exposing indexed Obsidian vaults via tools, resources, and prompts.
#[derive(Clone)]
pub struct ObsidianServer {
    pub(crate) vaults: Arc<BTreeMap<String, Arc<VaultEngine>>>,
    pub(crate) default_vault: String,
    pub(crate) read_only: bool,
    pub(crate) tool_router: ToolRouter<Self>,
    pub(crate) subscribed_uris: Arc<RwLock<BTreeSet<String>>>,
}

impl ObsidianServer {
    /// Creates a new [`ObsidianServer`] and validates that `default_vault` exists in `vaults`.
    pub fn new(
        vaults: BTreeMap<String, Arc<VaultEngine>>,
        default_vault: String,
        read_only: bool,
    ) -> VaultResult<Self> {
        if !vaults.contains_key(&default_vault) {
            let available = if vaults.is_empty() {
                "<none>".to_string()
            } else {
                vaults.keys().cloned().collect::<Vec<_>>().join(", ")
            };
            return Err(VaultError::not_found(format!(
                "default vault '{default_vault}' not found; available vaults: {available}"
            )));
        }

        let mut tool_router = Self::read_tool_router();
        if !read_only {
            tool_router.merge(Self::write_tool_router());
        }

        Ok(Self {
            vaults: Arc::new(vaults),
            default_vault,
            read_only,
            tool_router,
            subscribed_uris: Arc::new(RwLock::new(BTreeSet::new())),
        })
    }

    /// Returns `(name, engine)` pairs for all configured vaults.
    pub fn vault_engines(&self) -> Vec<(String, Arc<VaultEngine>)> {
        self.vaults
            .iter()
            .map(|(name, engine)| (name.clone(), Arc::clone(engine)))
            .collect()
    }

    /// Resolves a vault by optional name or id, defaulting to `self.default_vault`.
    pub(crate) fn resolve_vault(&self, vault: Option<&str>) -> VaultResult<&Arc<VaultEngine>> {
        let key = vault
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.default_vault);

        if let Some(engine) = self.vaults.get(key) {
            return Ok(engine);
        }

        if let Some(engine) = self
            .vaults
            .values()
            .find(|engine| engine.descriptor().name == key || engine.descriptor().id == key)
        {
            return Ok(engine);
        }

        let available = self.vaults.keys().cloned().collect::<Vec<_>>().join(", ");
        Err(VaultError::not_found(format!(
            "unknown vault '{key}'; available vaults: {available}"
        )))
    }

    /// Returns summary metadata for all configured vaults.
    pub(crate) fn list_vault_infos(&self) -> Vec<VaultInfoDto> {
        self.vaults
            .iter()
            .map(|(name, engine)| {
                let desc = engine.descriptor();
                let stats = engine.stats();
                VaultInfoDto {
                    name: name.clone(),
                    id: desc.id.clone(),
                    is_default: name == &self.default_vault,
                    note_count: stats.note_count,
                    vault_hash: stats.vault_hash,
                }
            })
            .collect()
    }

    /// Serializes `structured` into `CallToolResult::structured_content` with a text summary.
    pub(crate) fn ok_structured<T: serde::Serialize>(
        structured: &T,
        summary: String,
    ) -> Result<CallToolResult, McpError> {
        Self::ok_with_blocks(structured, vec![ContentBlock::text(summary)])
    }

    /// Serializes `structured` into `CallToolResult::structured_content` with custom content blocks.
    pub(crate) fn ok_with_blocks<T: serde::Serialize>(
        structured: &T,
        blocks: Vec<ContentBlock>,
    ) -> Result<CallToolResult, McpError> {
        let value = serde_json::to_value(structured).map_err(|err| {
            McpError::internal_error(
                format!("failed to serialize structured tool output: {err}"),
                None,
            )
        })?;
        let mut result = CallToolResult::structured(value);
        result.content = blocks;
        Ok(result)
    }

    /// Converts a [`VaultError`] into a tool-level error result (`is_error = Some(true)`).
    pub(crate) fn err_result(err: VaultError) -> Result<CallToolResult, McpError> {
        Ok(CallToolResult::error(vec![ContentBlock::text(
            err.to_string(),
        )]))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for ObsidianServer {
    fn get_info(&self) -> ServerConfig {
        #[allow(deprecated)]
        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .enable_resources_subscribe()
            .enable_logging()
            .enable_prompts()
            .build();

        let mode_note = if self.read_only {
            "Mode: read-only (mutating tools disabled)."
        } else {
            "Mode: read-write (soft-delete to .trash/ enabled)."
        };

        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new(
                "obsidian-mcp",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(format!("{SERVER_INSTRUCTIONS} {mode_note}"))
    }

    async fn list_resources(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        reject_cursor(request.as_ref())?;

        let resources = vec![
            Resource::new("obsidian://daily/today", "daily-today")
                .with_title("Today's Daily Note")
                .with_description(
                    "Today's daily note in the default vault (resolved via .obsidian/daily-notes.json).",
                )
                .with_mime_type("text/markdown"),
            Resource::new("obsidian://tags", "vault-tags")
                .with_title("Vault Tags")
                .with_description("Tag frequency index of the default vault.")
                .with_mime_type("application/json"),
            Resource::new("obsidian://stats", "vault-stats")
                .with_title("Vault Statistics")
                .with_description("Summary counts, semantic status, and Merkle root hash of the default vault.")
                .with_mime_type("application/json"),
            Resource::new("obsidian://vaults", "vaults")
                .with_title("Configured Vaults")
                .with_description("Metadata for all Obsidian vaults configured on this server.")
                .with_mime_type("application/json"),
            Resource::new("obsidian://reminders/due", "reminders-due")
                .with_title("Due Reminders")
                .with_description("Pending or snoozed reminders due now in the default vault.")
                .with_mime_type("application/json"),
        ];

        Ok(ListResourcesResult::with_all_items(resources))
    }

    async fn list_resource_templates(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        reject_cursor(request.as_ref())?;

        let templates = vec![
            ResourceTemplate::new("obsidian://note/{+path}", "vault-note")
                .with_title("Vault Note")
                .with_description(
                    "Read a Markdown, Excalidraw, Canvas, or Base file from the default vault by relative path.",
                )
                .with_mime_type("text/markdown"),
        ];

        Ok(ListResourceTemplatesResult::with_all_items(templates))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        let uri = request.uri;
        match uri.as_str() {
            "obsidian://stats" => {
                let engine = self
                    .resolve_vault(None)
                    .map_err(|err| vault_err_to_mcp(err, None))?;
                let json = serde_json::to_string_pretty(&engine.stats()).map_err(|err| {
                    McpError::internal_error(format!("failed to serialize stats: {err}"), None)
                })?;
                Ok(ReadResourceResult::new(vec![
                    ResourceContents::text(json, uri).with_mime_type("application/json"),
                ])
                .into())
            }
            "obsidian://tags" => {
                let engine = self
                    .resolve_vault(None)
                    .map_err(|err| vault_err_to_mcp(err, None))?;
                let tags = engine.list_tags(None, usize::MAX);
                let json = serde_json::to_string_pretty(&tags).map_err(|err| {
                    McpError::internal_error(format!("failed to serialize tags: {err}"), None)
                })?;
                Ok(ReadResourceResult::new(vec![
                    ResourceContents::text(json, uri).with_mime_type("application/json"),
                ])
                .into())
            }
            "obsidian://vaults" => {
                let infos = self.list_vault_infos();
                let json = serde_json::to_string_pretty(&infos).map_err(|err| {
                    McpError::internal_error(format!("failed to serialize vaults: {err}"), None)
                })?;
                Ok(ReadResourceResult::new(vec![
                    ResourceContents::text(json, uri).with_mime_type("application/json"),
                ])
                .into())
            }
            "obsidian://reminders/due" => {
                let engine = self
                    .resolve_vault(None)
                    .map_err(|err| vault_err_to_mcp(err, None))?;
                let now_ms = crate::store::models::now_epoch_ms();
                let due: Vec<ReminderDto> = engine
                    .due_reminders_snapshot(now_ms)
                    .into_iter()
                    .map(Into::into)
                    .collect();
                let json = serde_json::to_string_pretty(&due).map_err(|err| {
                    McpError::internal_error(
                        format!("failed to serialize due reminders: {err}"),
                        None,
                    )
                })?;
                Ok(ReadResourceResult::new(vec![
                    ResourceContents::text(json, uri).with_mime_type("application/json"),
                ])
                .into())
            }
            "obsidian://daily/today" => {
                let engine = self
                    .resolve_vault(None)
                    .map_err(|err| vault_err_to_mcp(err, None))?;
                let today = ZonedDateTime::now().date();
                let rel_path =
                    resolve_daily_note_path(&engine.config().daily_notes, Some("today"), today)
                        .map_err(|err| vault_err_to_mcp(err, None))?;
                let file = engine
                    .jail()
                    .read_text(&rel_path)
                    .map_err(|err| vault_err_to_mcp(err, Some(&uri)))?;
                Ok(ReadResourceResult::new(vec![
                    ResourceContents::text(file.content, uri).with_mime_type("text/markdown"),
                ])
                .into())
            }
            _ => {
                let Some(raw_rel) = uri.strip_prefix("obsidian://note/") else {
                    return Err(McpError::resource_not_found(
                        format!("unknown resource URI: {uri}"),
                        None,
                    ));
                };

                let decoded = percent_decode_str(raw_rel);
                if decoded.trim().is_empty() {
                    return Err(McpError::invalid_params(
                        "resource URI is missing a vault-relative note path",
                        None,
                    ));
                }

                let engine = self
                    .resolve_vault(None)
                    .map_err(|err| vault_err_to_mcp(err, None))?;
                let file = engine
                    .jail()
                    .read_text(&decoded)
                    .map_err(|err| vault_err_to_mcp(err, Some(&uri)))?;
                let mime = note_mime_type(&file.rel_path);
                Ok(ReadResourceResult::new(vec![
                    ResourceContents::text(file.content, uri).with_mime_type(mime),
                ])
                .into())
            }
        }
    }

    #[allow(deprecated)]
    async fn subscribe(
        &self,
        request: SubscribeRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<(), McpError> {
        let mut guard = self
            .subscribed_uris
            .write()
            .unwrap_or_else(|e| e.into_inner());
        guard.insert(request.uri);
        Ok(())
    }

    #[allow(deprecated)]
    async fn unsubscribe(
        &self,
        request: UnsubscribeRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<(), McpError> {
        let mut guard = self
            .subscribed_uris
            .write()
            .unwrap_or_else(|e| e.into_inner());
        guard.remove(&request.uri);
        Ok(())
    }

    async fn list_prompts(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        reject_cursor(request.as_ref())?;

        let prompts = vec![
            Prompt::new(
                "vault_workflow",
                Some("Recommended progressive-disclosure workflow for navigating and reading an Obsidian vault."),
                Some(vec![
                    PromptArgument::new("goal")
                        .with_description("Optional research or editing goal in the vault.")
                        .with_required(false),
                ]),
            )
            .with_title("Obsidian Vault Workflow"),
            Prompt::new(
                "daily_briefing",
                Some("Synthesize today's daily note, open tasks, and recent vault changes into a briefing."),
                Some(vec![
                    PromptArgument::new("vault")
                        .with_description("Optional vault name or id (defaults to the default vault).")
                        .with_required(false),
                    PromptArgument::new("days")
                        .with_description("Optional lookback window in days (default: 7).")
                        .with_required(false),
                ]),
            )
            .with_title("Daily Briefing"),
            Prompt::new(
                "vault_hygiene",
                Some("Audit an Obsidian vault for orphan notes, unresolved links, and tag/property drift."),
                Some(vec![
                    PromptArgument::new("vault")
                        .with_description("Optional vault name or id (defaults to the default vault).")
                        .with_required(false),
                ]),
            )
            .with_title("Vault Hygiene Audit"),
        ];

        Ok(ListPromptsResult::with_all_items(prompts))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, McpError> {
        let args = request.arguments.as_ref();
        match request.name.as_str() {
            "vault_workflow" => {
                let goal = prompt_arg_str(args, "goal");
                let goal_clause = match goal {
                    Some(g) => format!("Current goal: {g}\n\n"),
                    None => String::new(),
                };
                let text = format!(
                    "{goal_clause}Follow progressive disclosure when working with the Obsidian vault:\n\
                     1. Call `vault_overview` or `search_vault` first to orient and locate candidate notes.\n\
                     2. Read structure before full text: call `read_note` with `mode: \"outline\"` or `mode: \"section\"`.\n\
                     3. Explore relationships with graph tools (`graph_neighbors`, `backlinks`) or structured views via `query_base`.\n\
                     4. For `.excalidraw`, `.canvas`, or image assets, inspect semantic metadata first and call `inspect_visual` only when visual layout details are needed."
                );
                Ok(
                    GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                        .with_description("Progressive-disclosure workflow for Obsidian vaults")
                        .into(),
                )
            }
            "daily_briefing" => {
                let vault = prompt_arg_str(args, "vault");
                let days = prompt_arg_str(args, "days").unwrap_or("7");
                let vault_clause = match vault {
                    Some(v) => format!(" for vault `{v}`"),
                    None => String::new(),
                };
                let text = format!(
                    "Prepare a concise daily briefing{vault_clause} covering the past {days} days:\n\
                     1. Read `obsidian://daily/today` (or inspect today's daily note if present).\n\
                     2. Check recent edits and open tasks across recent notes.\n\
                     3. Highlight top priorities, blockers, and recently modified knowledge areas with wikilinked note paths."
                );
                Ok(
                    GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                        .with_description("Daily briefing synthesis prompt")
                        .into(),
                )
            }
            "vault_hygiene" => {
                let vault = prompt_arg_str(args, "vault");
                let vault_clause = match vault {
                    Some(v) => format!(" on vault `{v}`"),
                    None => String::new(),
                };
                let text = format!(
                    "Run a vault hygiene audit{vault_clause}:\n\
                     1. Call `vault_overview` and inspect `obsidian://stats` and `obsidian://tags`.\n\
                     2. Identify orphan notes, unresolved wikilinks, and inconsistent frontmatter properties or nested tag variants.\n\
                     3. Group findings by impact and propose minimal, safe remediations."
                );
                Ok(
                    GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)])
                        .with_description("Vault hygiene and link-graph audit prompt")
                        .into(),
                )
            }
            other => Err(McpError::invalid_params(
                format!("unknown prompt '{other}'"),
                None,
            )),
        }
    }
}

fn prompt_arg_str<'a>(args: Option<&'a rmcp::model::JsonObject>, key: &str) -> Option<&'a str> {
    args.and_then(|map| map.get(key))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn vault_err_to_mcp(err: VaultError, not_found_uri: Option<&str>) -> McpError {
    match err.code {
        ErrorCode::NotFound => {
            let msg = match not_found_uri {
                Some(uri) => format!("resource not found: {uri}"),
                None => err.to_string(),
            };
            McpError::resource_not_found(msg, None)
        }
        ErrorCode::PolicyDenied | ErrorCode::ValidationError | ErrorCode::LimitExceeded => {
            McpError::invalid_params(err.to_string(), None)
        }
        ErrorCode::Conflict
        | ErrorCode::AmbiguousTarget
        | ErrorCode::ReadOnly
        | ErrorCode::InternalError => McpError::internal_error(err.to_string(), None),
    }
}

fn note_mime_type(rel_path: &str) -> &'static str {
    let lower = rel_path.to_lowercase();
    if lower.ends_with(".canvas") || lower.ends_with(".excalidraw") {
        "application/json"
    } else if lower.ends_with(".base") {
        "text/yaml"
    } else {
        "text/markdown"
    }
}

fn percent_decode_str(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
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
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

struct AbortGuard(Vec<tokio::task::JoinHandle<()>>);

impl Drop for AbortGuard {
    fn drop(&mut self) {
        for handle in &self.0 {
            handle.abort();
        }
    }
}

/// Spawns a zero-polling background task that pushes MCP logging and resource-updated
/// notifications when reminders become due across any configured vault.
pub fn spawn_reminder_notifier(
    server: ObsidianServer,
    peer: rmcp::service::Peer<RoleServer>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let wake = Arc::new(tokio::sync::Notify::new());
        let engines = server.vault_engines();
        let mut forwarders = Vec::with_capacity(engines.len());
        for (_, engine) in &engines {
            let store_notify = engine.store_notify();
            let wake_tx = Arc::clone(&wake);
            forwarders.push(tokio::spawn(async move {
                loop {
                    store_notify.notified().await;
                    wake_tx.notify_one();
                }
            }));
        }
        let _guard = AbortGuard(forwarders);

        let mut readonly_fired: BTreeSet<(String, String, i64)> = BTreeSet::new();

        'outer: loop {
            let now_ms = crate::store::models::now_epoch_ms();
            let mut any_fired = false;

            for (vault_name, engine) in &engines {
                let is_ro = engine.jail().is_read_only();
                let due = engine.due_reminders_snapshot(now_ms);
                if due.is_empty() {
                    continue;
                }

                let mut fired_ids = Vec::new();
                for r in due {
                    if is_ro
                        && readonly_fired.contains(&(
                            vault_name.clone(),
                            r.id.clone(),
                            r.updated_at_ms,
                        ))
                    {
                        continue;
                    }

                    let trigger = ReminderTriggerDto::from(r.trigger.clone());
                    let payload = serde_json::json!({
                        "event": "reminder_due",
                        "vault": vault_name,
                        "id": r.id,
                        "message": r.message,
                        "trigger": trigger,
                        "space_id": r.space_id,
                        "project_id": r.project_id,
                        "note_ref": r.note_ref,
                        "task_id": r.task_id,
                        "fired_at_ms": now_ms,
                    });

                    #[allow(deprecated)]
                    let res = peer
                        .notify_logging_message(
                            rmcp::model::LoggingMessageNotificationParam::new(
                                rmcp::model::LoggingLevel::Info,
                                payload,
                            )
                            .with_logger("obsidian-mcp.reminders"),
                        )
                        .await;
                    if res.is_err() {
                        if !is_ro && !fired_ids.is_empty() {
                            let _ = engine.mark_reminders_fired(&fired_ids, now_ms);
                        }
                        break 'outer;
                    }

                    any_fired = true;
                    if is_ro {
                        readonly_fired.insert((vault_name.clone(), r.id, r.updated_at_ms));
                    } else {
                        fired_ids.push(r.id);
                    }
                }

                if !is_ro && !fired_ids.is_empty() {
                    let _ = engine.mark_reminders_fired(&fired_ids, now_ms);
                }
            }

            if any_fired {
                let _ = peer
                    .notify_resource_updated(ResourceUpdatedNotificationParam::new(
                        "obsidian://reminders/due",
                    ))
                    .await;
            }

            let min_due_ms: Option<i64> = engines
                .iter()
                .filter_map(|(_, engine)| {
                    let next = engine.next_due_reminder_at_ms()?;
                    if engine.jail().is_read_only() && next <= now_ms {
                        None
                    } else {
                        Some(next)
                    }
                })
                .min();

            if let Some(next_at) = min_due_ms {
                let wait_ms =
                    (next_at - crate::store::models::now_epoch_ms()).clamp(5, 3_600_000) as u64;
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_millis(wait_ms)) => {},
                    _ = wake.notified() => {},
                }
            } else {
                wake.notified().await;
            }
        }
    })
}
