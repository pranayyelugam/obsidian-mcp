use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use serde::Serialize;

use crate::config::discover_vaults;
use crate::error::{VaultError, VaultResult};
use crate::index::VaultEngine;
use crate::mcp::types::{
    ProjectDto, ReminderDto, SpaceDto, StoreStatsDto, TaskDto, parse_timestamp_or_relative_ms,
};
use crate::security::VaultJail;
use crate::store::projection::format_duration_ms;
use crate::store::{
    MergeReport, ProjectRecord, ReminderRecord, ReminderRecurrence, ReminderTrigger, SpaceRecord,
    StoreStats, TaskPriority, TaskRecord, TaskStatus, now_epoch_ms,
};

/// CLI arguments for `obsidian-mcp spaces`.
#[derive(Debug, Clone, Args)]
pub struct SpacesArgs {
    #[command(subcommand)]
    pub command: SpacesCommand,
}

/// Subcommands under `obsidian-mcp spaces`.
#[derive(Debug, Clone, Subcommand)]
pub enum SpacesCommand {
    /// List spaces stored in the vault.
    List {
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        #[arg(long)]
        include_archived: bool,
        #[arg(long)]
        json: bool,
    },
    /// Create a new workspace space in the vault store.
    Create {
        name: String,
        #[arg(long)]
        slug: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        #[arg(long)]
        no_projections: bool,
        #[arg(long)]
        json: bool,
    },
}

/// CLI arguments for `obsidian-mcp projects`.
#[derive(Debug, Clone, Args)]
pub struct ProjectsArgs {
    #[command(subcommand)]
    pub command: ProjectsCommand,
}

/// Subcommands under `obsidian-mcp projects`.
#[derive(Debug, Clone, Subcommand)]
pub enum ProjectsCommand {
    /// List projects stored in the vault.
    List {
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        #[arg(long)]
        space: Option<String>,
        #[arg(long)]
        parent: Option<String>,
        #[arg(long)]
        include_archived: bool,
        #[arg(long)]
        json: bool,
    },
    /// Create a new project inside a workspace space.
    Create {
        name: String,
        #[arg(long)]
        space: String,
        #[arg(long)]
        parent: Option<String>,
        #[arg(long)]
        include_subproject_tasks: bool,
        #[arg(long)]
        slug: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        #[arg(long)]
        no_projections: bool,
        #[arg(long)]
        json: bool,
    },
}

/// CLI arguments for `obsidian-mcp tasks`.
#[derive(Debug, Clone, Args)]
pub struct TasksArgs {
    #[command(subcommand)]
    pub command: TasksCommand,
}

/// Subcommands under `obsidian-mcp tasks`.
#[derive(Debug, Clone, Subcommand)]
pub enum TasksCommand {
    /// List tasks stored in the vault.
    List {
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        #[arg(long)]
        space: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Create a new task in the vault store.
    Create {
        title: String,
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        #[arg(long)]
        space: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        priority: Option<String>,
        #[arg(long)]
        due: Option<String>,
        #[arg(long)]
        no_projections: bool,
        #[arg(long)]
        json: bool,
    },
    /// Start working on a task (transitions to in_progress and starts active timer).
    Start {
        task_id: String,
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        #[arg(long)]
        no_projections: bool,
        #[arg(long)]
        json: bool,
    },
    /// Pause an active task (closes open timer interval and transitions to todo).
    Pause {
        task_id: String,
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        no_projections: bool,
        #[arg(long)]
        json: bool,
    },
    /// Mark a task done (closes open timer interval and transitions to done).
    Done {
        task_id: String,
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        no_projections: bool,
        #[arg(long)]
        json: bool,
    },
}

/// CLI arguments for `obsidian-mcp reminders`.
#[derive(Debug, Clone, Args)]
pub struct RemindersArgs {
    #[command(subcommand)]
    pub command: RemindersCommand,
}

/// Subcommands under `obsidian-mcp reminders`.
#[derive(Debug, Clone, Subcommand)]
pub enum RemindersCommand {
    /// List reminders stored in the vault.
    List {
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Show currently due pending or snoozed reminders.
    Due {
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Add a reminder with an explicit trigger (--at, --on-note, --on-project, or --task).
    Add {
        message: String,
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        #[arg(long)]
        at: Option<String>,
        #[arg(long)]
        on_note: Option<String>,
        #[arg(long)]
        on_project: Option<String>,
        #[arg(long)]
        space: Option<String>,
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        lead_mins: Option<i32>,
        #[arg(long)]
        no_projections: bool,
        #[arg(long)]
        json: bool,
    },
    /// Dismiss an existing reminder by ID.
    Dismiss {
        reminder_id: String,
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        #[arg(long)]
        no_projections: bool,
        #[arg(long)]
        json: bool,
    },
}

/// CLI arguments for `obsidian-mcp store`.
#[derive(Debug, Clone, Args)]
pub struct StoreArgs {
    #[command(subcommand)]
    pub command: StoreCommand,
}

/// Subcommands under `obsidian-mcp store`.
#[derive(Debug, Clone, Subcommand)]
pub enum StoreCommand {
    /// Display store statistics and Merkle root health.
    Status {
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Compact the binary .obsp store to reclaim dead bytes.
    Compact {
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        #[arg(long)]
        no_projections: bool,
        #[arg(long)]
        json: bool,
    },
    /// Merge records and scratchpads from an external .obsp file.
    Merge {
        #[arg(long, value_name = "FILE")]
        from: PathBuf,
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        #[arg(long)]
        no_projections: bool,
        #[arg(long)]
        json: bool,
    },
    /// Reconcile Obsidian checkbox edits and generate Markdown projections in Spaces/.
    Sync {
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

/// JSON summary emitted by `obsidian-mcp store sync --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoreSyncOutput {
    pub reconciled_tasks: usize,
    pub files_written: usize,
    pub files: Vec<String>,
    pub merkle_hex: String,
}

/// JSON summary emitted by `obsidian-mcp store merge --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoreMergeOutput {
    pub spaces_added: usize,
    pub projects_added: usize,
    pub scratchpads_added: usize,
    pub tasks_added: usize,
    pub task_events_added: usize,
    pub reminders_added: usize,
    pub merkle_hex: String,
}

impl StoreMergeOutput {
    fn from_report(report: MergeReport, merkle_hex: String) -> Self {
        Self {
            spaces_added: report.spaces_added,
            projects_added: report.projects_added,
            scratchpads_added: report.scratchpads_added,
            tasks_added: report.tasks_added,
            task_events_added: report.task_events_added,
            reminders_added: report.reminders_added,
            merkle_hex,
        }
    }
}

/// Open a single resolved vault engine cleanly in store-only mode for CLI store operations
/// (skips full Markdown walk/parse/BM25/graph indexing).
pub fn open_cli_vault(
    vault: Option<&Path>,
    read_only: bool,
    no_projections: bool,
) -> VaultResult<VaultEngine> {
    let vault_slice: Vec<PathBuf> = vault.map(PathBuf::from).into_iter().collect();
    let env_vault = std::env::var("OBSIDIAN_VAULT_PATH").ok();
    let descriptors = discover_vaults(&vault_slice, env_vault.as_deref(), false, None)?;
    let desc = descriptors
        .into_iter()
        .next()
        .ok_or_else(|| VaultError::not_found("No Obsidian vault resolved"))?;

    VaultEngine::open_store_only(&desc, read_only, !no_projections)
}

/// Parse a CLI task status string (`todo`, `in_progress`, `blocked`, `done`, `cancelled`).
pub fn parse_task_status(raw: &str) -> VaultResult<TaskStatus> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "todo" => Ok(TaskStatus::Todo),
        "in_progress" | "in-progress" => Ok(TaskStatus::InProgress),
        "blocked" => Ok(TaskStatus::Blocked),
        "done" => Ok(TaskStatus::Done),
        "cancelled" | "canceled" => Ok(TaskStatus::Cancelled),
        other => Err(VaultError::validation(format!(
            "invalid task status '{other}': expected todo, in_progress, blocked, done, or cancelled"
        ))),
    }
}

/// Parse a CLI task priority string (`low`, `medium`, `high`, `urgent`).
pub fn parse_task_priority(raw: &str) -> VaultResult<TaskPriority> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "low" => Ok(TaskPriority::Low),
        "medium" | "med" => Ok(TaskPriority::Medium),
        "high" => Ok(TaskPriority::High),
        "urgent" => Ok(TaskPriority::Urgent),
        other => Err(VaultError::validation(format!(
            "invalid task priority '{other}': expected low, medium, high, or urgent"
        ))),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ReminderTriggerSpec {
    At { fire_at_ms: i64 },
    OnNoteRead { note_path: String },
    OnProjectOpen { project: String },
    OnTaskDue { task_id: String, lead_mins: i32 },
}

fn parse_reminder_trigger_spec(
    at: Option<&str>,
    on_note: Option<&str>,
    on_project: Option<&str>,
    task: Option<&str>,
    lead_mins: Option<i32>,
    now_ms: i64,
) -> VaultResult<ReminderTriggerSpec> {
    let selected_count = [
        at.is_some(),
        on_note.is_some(),
        on_project.is_some(),
        task.is_some(),
    ]
    .into_iter()
    .filter(|present| *present)
    .count();

    if selected_count == 0 {
        return Err(VaultError::validation(
            "a reminder trigger is required: specify --at, --on-note, --on-project, or --task",
        ));
    }
    if selected_count > 1 {
        return Err(VaultError::validation(
            "specify only one trigger among --at, --on-note, --on-project, and --task",
        ));
    }
    if lead_mins.is_some() && task.is_none() {
        return Err(VaultError::validation(
            "--lead-mins can only be used together with --task",
        ));
    }

    if let Some(raw_at) = at {
        let fire_at_ms = parse_timestamp_or_relative_ms(raw_at, now_ms)?;
        return Ok(ReminderTriggerSpec::At { fire_at_ms });
    }
    if let Some(raw_note) = on_note {
        let note_path = raw_note.trim();
        if note_path.is_empty() {
            return Err(VaultError::validation("--on-note path cannot be empty"));
        }
        return Ok(ReminderTriggerSpec::OnNoteRead {
            note_path: note_path.to_string(),
        });
    }
    if let Some(raw_project) = on_project {
        let project = raw_project.trim();
        if project.is_empty() {
            return Err(VaultError::validation("--on-project cannot be empty"));
        }
        return Ok(ReminderTriggerSpec::OnProjectOpen {
            project: project.to_string(),
        });
    }
    if let Some(raw_task) = task {
        let task_id = raw_task.trim();
        if task_id.is_empty() {
            return Err(VaultError::validation("--task ID cannot be empty"));
        }
        return Ok(ReminderTriggerSpec::OnTaskDue {
            task_id: task_id.to_string(),
            lead_mins: lead_mins.unwrap_or(0),
        });
    }

    Err(VaultError::validation("missing reminder trigger"))
}

/// Execute `obsidian-mcp tasks <list|create|start|pause|done>`.
pub fn run_tasks(args: TasksArgs) -> VaultResult<()> {
    match args.command {
        TasksCommand::List {
            vault,
            space,
            project,
            status,
            json,
        } => {
            let status_filter = status.as_deref().map(parse_task_status).transpose()?;
            let engine = open_cli_vault(vault.as_deref(), true, false)?;
            let tasks: Vec<TaskRecord> = engine.with_store(|store| {
                Ok(store
                    .list_tasks(
                        space.as_deref(),
                        project.as_deref(),
                        None,
                        status_filter,
                        None,
                        None,
                        false,
                    )?
                    .into_iter()
                    .cloned()
                    .collect())
            })?;
            let now_ms = now_epoch_ms();
            if json {
                let dtos: Vec<TaskDto> = tasks
                    .into_iter()
                    .map(|task| TaskDto::from_record_at(task, now_ms))
                    .collect();
                print_json(&dtos)?;
            } else {
                print_tasks_table(&tasks, now_ms);
            }
            Ok(())
        }
        TasksCommand::Create {
            title,
            vault,
            space,
            project,
            note,
            priority,
            due,
            no_projections,
            json,
        } => {
            let parsed_priority = priority
                .as_deref()
                .map(parse_task_priority)
                .transpose()?
                .unwrap_or(TaskPriority::Medium);
            let due_at_ms = due
                .as_deref()
                .map(|raw| parse_timestamp_or_relative_ms(raw, now_epoch_ms()))
                .transpose()?;
            let engine = open_cli_vault(vault.as_deref(), false, no_projections)?;
            let task = engine.mutate_store(|store, _jail| {
                store.create_task(
                    &title,
                    None,
                    parsed_priority,
                    space.as_deref(),
                    project.as_deref(),
                    note,
                    Vec::new(),
                    due_at_ms,
                    None,
                    Vec::new(),
                )
            })?;
            emit_task_mutation(&task, "Created", json)
        }
        TasksCommand::Start {
            task_id,
            vault,
            no_projections,
            json,
        } => {
            let engine = open_cli_vault(vault.as_deref(), false, no_projections)?;
            let task = engine.mutate_store(|store, _jail| {
                store.transition_task(&task_id, TaskStatus::InProgress, None)
            })?;
            emit_task_mutation(&task, "Started", json)
        }
        TasksCommand::Pause {
            task_id,
            vault,
            note,
            no_projections,
            json,
        } => {
            let engine = open_cli_vault(vault.as_deref(), false, no_projections)?;
            let task = engine.mutate_store(|store, _jail| {
                store.transition_task(&task_id, TaskStatus::Todo, note)
            })?;
            emit_task_mutation(&task, "Paused", json)
        }
        TasksCommand::Done {
            task_id,
            vault,
            note,
            no_projections,
            json,
        } => {
            let engine = open_cli_vault(vault.as_deref(), false, no_projections)?;
            let task = engine.mutate_store(|store, _jail| {
                store.transition_task(&task_id, TaskStatus::Done, note)
            })?;
            emit_task_mutation(&task, "Completed", json)
        }
    }
}

/// Execute `obsidian-mcp reminders <list|due|add|dismiss>`.
pub fn run_reminders(args: RemindersArgs) -> VaultResult<()> {
    match args.command {
        RemindersCommand::List { vault, json } => {
            let engine = open_cli_vault(vault.as_deref(), true, false)?;
            let reminders: Vec<ReminderRecord> = engine.with_store(|store| {
                Ok(store
                    .list_reminders(None, None, None, false)?
                    .into_iter()
                    .cloned()
                    .collect())
            })?;
            if json {
                let dtos: Vec<ReminderDto> = reminders.into_iter().map(ReminderDto::from).collect();
                print_json(&dtos)?;
            } else {
                print_reminders_table(&reminders, "No reminders found.");
            }
            Ok(())
        }
        RemindersCommand::Due { vault, json } => {
            let engine = open_cli_vault(vault.as_deref(), true, false)?;
            let now_ms = now_epoch_ms();
            let reminders: Vec<ReminderRecord> = engine.with_store(|store| {
                Ok(store.due_reminders(now_ms).into_iter().cloned().collect())
            })?;
            if json {
                let dtos: Vec<ReminderDto> = reminders.into_iter().map(ReminderDto::from).collect();
                print_json(&dtos)?;
            } else {
                print_reminders_table(&reminders, "No due reminders.");
            }
            Ok(())
        }
        RemindersCommand::Add {
            message,
            vault,
            at,
            on_note,
            on_project,
            space,
            task,
            lead_mins,
            no_projections,
            json,
        } => {
            if space.is_some() && on_project.is_none() {
                return Err(VaultError::validation(
                    "--space can only be used together with --on-project",
                ));
            }
            let spec = parse_reminder_trigger_spec(
                at.as_deref(),
                on_note.as_deref(),
                on_project.as_deref(),
                task.as_deref(),
                lead_mins,
                now_epoch_ms(),
            )?;
            let engine = open_cli_vault(vault.as_deref(), false, no_projections)?;
            let reminder = engine.mutate_store(|store, _jail| {
                let (trigger, project_ctx, note_ctx, task_ctx) = match &spec {
                    ReminderTriggerSpec::At { fire_at_ms } => (
                        ReminderTrigger::At {
                            fire_at_ms: *fire_at_ms,
                        },
                        None,
                        None,
                        None,
                    ),
                    ReminderTriggerSpec::OnNoteRead { note_path } => (
                        ReminderTrigger::OnNoteRead {
                            note_path: note_path.clone(),
                        },
                        None,
                        Some(note_path.clone()),
                        None,
                    ),
                    ReminderTriggerSpec::OnProjectOpen { project } => {
                        let resolved = store.get_project(project, space.as_deref())?;
                        let project_id = resolved.id.clone();
                        (
                            ReminderTrigger::OnProjectOpen {
                                project_id: project_id.clone(),
                            },
                            Some(project_id),
                            None,
                            None,
                        )
                    }
                    ReminderTriggerSpec::OnTaskDue { task_id, lead_mins } => (
                        ReminderTrigger::OnTaskDue {
                            task_id: task_id.clone(),
                            lead_mins: *lead_mins,
                        },
                        None,
                        None,
                        Some(task_id.clone()),
                    ),
                };

                store.create_reminder(
                    &message,
                    trigger,
                    ReminderRecurrence::None,
                    None,
                    project_ctx.as_deref(),
                    note_ctx,
                    task_ctx,
                )
            })?;
            emit_reminder_mutation(&reminder, "Created", json)
        }
        RemindersCommand::Dismiss {
            reminder_id,
            vault,
            no_projections,
            json,
        } => {
            let engine = open_cli_vault(vault.as_deref(), false, no_projections)?;
            let reminder =
                engine.mutate_store(|store, _jail| store.dismiss_reminder(&reminder_id))?;
            emit_reminder_mutation(&reminder, "Dismissed", json)
        }
    }
}

/// Execute `obsidian-mcp store <status|compact|merge|sync>`.
pub fn run_store(args: StoreArgs) -> VaultResult<()> {
    match args.command {
        StoreCommand::Status { vault, json } => {
            let engine = open_cli_vault(vault.as_deref(), true, false)?;
            let vault_name = engine.descriptor().name.clone();
            let stats = engine.with_store(|store| Ok(store.stats()))?;
            if json {
                print_json(&StoreStatsDto::from(stats))?;
            } else {
                print_store_stats(&vault_name, &stats);
            }
            Ok(())
        }
        StoreCommand::Compact {
            vault,
            no_projections,
            json,
        } => {
            let engine = open_cli_vault(vault.as_deref(), false, no_projections)?;
            let vault_name = engine.descriptor().name.clone();
            engine.compact_store()?;
            let stats = engine.with_store(|store| Ok(store.stats()))?;
            if json {
                print_json(&StoreStatsDto::from(stats))?;
            } else {
                println!("Compacted store for vault '{vault_name}'.");
                print_store_stats(&vault_name, &stats);
            }
            Ok(())
        }
        StoreCommand::Merge {
            from,
            vault,
            no_projections,
            json,
        } => {
            let engine = open_cli_vault(vault.as_deref(), false, no_projections)?;
            let vault_name = engine.descriptor().name.clone();
            let report = engine.mutate_store(|store, _jail| {
                let mut ext_file = VaultJail::open_external_obsp_read(&from)?;
                store.merge_from_reader(&mut ext_file)
            })?;
            let merkle_hex = engine.with_store(|store| Ok(store.merkle_hex()))?;
            if json {
                print_json(&StoreMergeOutput::from_report(report, merkle_hex))?;
            } else {
                println!("Merged '{}' into vault '{vault_name}':", from.display());
                println!("  Spaces added:      {}", report.spaces_added);
                println!("  Projects added:    {}", report.projects_added);
                println!("  Scratchpads added: {}", report.scratchpads_added);
                println!("  Tasks added:       {}", report.tasks_added);
                println!("  Task events added: {}", report.task_events_added);
                println!("  Reminders added:   {}", report.reminders_added);
                println!("  Merkle root:       {merkle_hex}");
            }
            Ok(())
        }
        StoreCommand::Sync { vault, json } => {
            // Defer projection sync until sync_projections() so reconciled & written counts reflect all work.
            let engine = open_cli_vault(vault.as_deref(), false, true)?;
            let vault_name = engine.descriptor().name.clone();
            let report = engine.sync_projections()?;
            let merkle_hex = engine.with_store(|store| Ok(store.merkle_hex()))?;
            if json {
                print_json(&StoreSyncOutput {
                    reconciled_tasks: report.reconciled_tasks,
                    files_written: report.files_written,
                    files: report.files,
                    merkle_hex,
                })?;
            } else {
                println!("Synced projections for vault '{vault_name}':");
                println!("  Reconciled tasks: {}", report.reconciled_tasks);
                println!("  Files written:    {}", report.files_written);
                for file in &report.files {
                    println!("    - {file}");
                }
                println!("  Merkle root:      {merkle_hex}");
            }
            Ok(())
        }
    }
}

/// Execute `obsidian-mcp spaces <list|create>`.
pub fn run_spaces(args: SpacesArgs) -> VaultResult<()> {
    match args.command {
        SpacesCommand::List {
            vault,
            include_archived,
            json,
        } => {
            let engine = open_cli_vault(vault.as_deref(), true, true)?;
            let spaces = engine.with_store(|store| {
                Ok(store
                    .list_spaces(include_archived)
                    .into_iter()
                    .cloned()
                    .collect::<Vec<_>>())
            })?;
            if json {
                let dtos: Vec<SpaceDto> = spaces.into_iter().map(Into::into).collect();
                print_json(&dtos)?;
            } else {
                print_spaces_table(&spaces);
            }
            Ok(())
        }
        SpacesCommand::Create {
            name,
            slug,
            description,
            vault,
            no_projections,
            json,
        } => {
            let engine = open_cli_vault(vault.as_deref(), false, no_projections)?;
            let desc = description
                .map(|d| d.trim().to_string())
                .filter(|d| !d.is_empty());
            let space = engine
                .mutate_store(|store, _jail| store.create_space(&name, slug.as_deref(), desc))?;
            if json {
                print_json(&SpaceDto::from(space))?;
            } else {
                println!("Created space {} [{}] {}", space.id, space.slug, space.name);
            }
            Ok(())
        }
    }
}

/// Execute `obsidian-mcp projects <list|create>`.
pub fn run_projects(args: ProjectsArgs) -> VaultResult<()> {
    match args.command {
        ProjectsCommand::List {
            vault,
            space,
            parent,
            include_archived,
            json,
        } => {
            let engine = open_cli_vault(vault.as_deref(), true, true)?;
            let (projects, parent_slugs) = engine.with_store(|store| {
                let list = store
                    .list_projects(space.as_deref(), None, parent.as_deref(), include_archived)?
                    .into_iter()
                    .cloned()
                    .collect::<Vec<_>>();
                let slugs: std::collections::BTreeMap<String, String> = store
                    .footer()
                    .projects
                    .iter()
                    .map(|(id, p)| (id.clone(), p.slug.clone()))
                    .collect();
                Ok((list, slugs))
            })?;
            if json {
                let dtos: Vec<ProjectDto> = projects.into_iter().map(Into::into).collect();
                print_json(&dtos)?;
            } else {
                print_projects_table(&projects, &parent_slugs);
            }
            Ok(())
        }
        ProjectsCommand::Create {
            name,
            space,
            parent,
            include_subproject_tasks,
            slug,
            description,
            vault,
            no_projections,
            json,
        } => {
            let engine = open_cli_vault(vault.as_deref(), false, no_projections)?;
            let desc = description
                .map(|d| d.trim().to_string())
                .filter(|d| !d.is_empty());
            let project = engine.mutate_store(|store, _jail| {
                store.create_project(
                    &space,
                    &name,
                    slug.as_deref(),
                    desc,
                    vec![],
                    vec![],
                    parent.as_deref(),
                    include_subproject_tasks,
                )
            })?;
            if json {
                print_json(&ProjectDto::from(project))?;
            } else {
                println!(
                    "Created project {} [{} | status={}] {}",
                    project.id, project.slug, project.status, project.name
                );
            }
            Ok(())
        }
    }
}

fn print_spaces_table(spaces: &[SpaceRecord]) {
    if spaces.is_empty() {
        println!("No spaces found.");
        return;
    }

    println!("{:<26}  {:<20}  {:<8}  NAME", "ID", "SLUG", "ARCHIVED");
    for sp in spaces {
        println!(
            "{:<26}  {:<20}  {:<8}  {}",
            sp.id,
            sp.slug,
            if sp.archived { "yes" } else { "no" },
            sp.name
        );
    }
}

fn print_projects_table(
    projects: &[ProjectRecord],
    parent_slugs: &std::collections::BTreeMap<String, String>,
) {
    if projects.is_empty() {
        println!("No projects found.");
        return;
    }

    println!(
        "{:<26}  {:<20}  {:<9}  {:<18}  {:<26}  NAME",
        "ID", "SLUG", "STATUS", "PARENT", "SPACE_ID"
    );
    for pr in projects {
        let parent_col = pr
            .parent_project_id
            .as_deref()
            .and_then(|pid| parent_slugs.get(pid).map(String::as_str))
            .unwrap_or("-");
        println!(
            "{:<26}  {:<20}  {:<9}  {:<18}  {:<26}  {}",
            pr.id,
            pr.slug,
            pr.status.as_str(),
            parent_col,
            pr.space_id,
            pr.name
        );
    }
}

fn emit_task_mutation(task: &TaskRecord, verb: &str, json: bool) -> VaultResult<()> {
    if json {
        return print_json(&TaskDto::from(task.clone()));
    }
    let now_ms = now_epoch_ms();
    let active = format_duration_ms(task.effective_active_ms(now_ms));
    let due = task
        .due_at_ms
        .map(format_timestamp_short)
        .unwrap_or_else(|| "-".to_string());
    println!(
        "{verb} task {} [{} | {} | active={} | due={}] {}",
        task.id, task.status, task.priority, active, due, task.title
    );
    Ok(())
}

fn emit_reminder_mutation(reminder: &ReminderRecord, verb: &str, json: bool) -> VaultResult<()> {
    if json {
        return print_json(&ReminderDto::from(reminder.clone()));
    }
    let next_fire = reminder
        .next_fire_at_ms
        .map(format_timestamp_short)
        .unwrap_or_else(|| "-".to_string());
    println!(
        "{verb} reminder {} [{} | next={} | {}] {}",
        reminder.id,
        reminder.status.as_str(),
        next_fire,
        format_trigger(&reminder.trigger),
        reminder.message
    );
    Ok(())
}

fn print_tasks_table(tasks: &[TaskRecord], now_ms: i64) {
    if tasks.is_empty() {
        println!("No tasks found.");
        return;
    }

    println!(
        "{:<26}  {:<11}  {:<8}  {:<8}  {:<20}  TITLE",
        "ID", "STATUS", "PRIORITY", "ACTIVE", "DUE"
    );
    for task in tasks {
        let active = format_duration_ms(task.effective_active_ms(now_ms));
        let due = task
            .due_at_ms
            .map(format_timestamp_short)
            .unwrap_or_else(|| "-".to_string());
        println!(
            "{:<26}  {:<11}  {:<8}  {:<8}  {:<20}  {}",
            task.id,
            task.status.as_str(),
            task.priority.as_str(),
            active,
            due,
            task.title
        );
    }
}

fn print_reminders_table(reminders: &[ReminderRecord], empty_message: &str) {
    if reminders.is_empty() {
        println!("{empty_message}");
        return;
    }

    println!(
        "{:<26}  {:<9}  {:<20}  {:<28}  MESSAGE",
        "ID", "STATUS", "NEXT FIRE", "TRIGGER"
    );
    for rem in reminders {
        let next_fire = rem
            .next_fire_at_ms
            .map(format_timestamp_short)
            .unwrap_or_else(|| "-".to_string());
        let trigger = format_trigger(&rem.trigger);
        println!(
            "{:<26}  {:<9}  {:<20}  {:<28}  {}",
            rem.id,
            rem.status.as_str(),
            next_fire,
            trigger,
            rem.message
        );
    }
}

fn print_store_stats(vault_name: &str, stats: &StoreStats) {
    println!("Vault:       {vault_name}");
    println!("Spaces:      {}", stats.spaces_count);
    println!("Projects:    {}", stats.projects_count);
    println!(
        "Scratchpads: {} active / {} total",
        stats.active_scratchpads_count, stats.scratchpads_count
    );
    println!(
        "Tasks:       {} open / {} total",
        stats.open_tasks_count, stats.tasks_count
    );
    println!(
        "Reminders:   {} pending / {} total",
        stats.pending_reminders_count, stats.reminders_count
    );
    println!("Live blobs:  {} bytes", stats.live_blob_bytes);
    println!("Dead bytes:  {} bytes", stats.dead_bytes);
    println!("Merkle root: {}", stats.merkle_hex);
}

fn format_timestamp_short(ms: i64) -> String {
    match jiff::Timestamp::from_millisecond(ms) {
        Ok(ts) => ts.to_string(),
        Err(_) => ms.to_string(),
    }
}

fn format_trigger(trigger: &ReminderTrigger) -> String {
    match trigger {
        ReminderTrigger::At { fire_at_ms } => format!("at:{}", format_timestamp_short(*fire_at_ms)),
        ReminderTrigger::OnNoteRead { note_path } => format!("note:{note_path}"),
        ReminderTrigger::OnProjectOpen { project_id } => format!("project:{project_id}"),
        ReminderTrigger::OnTaskDue { task_id, lead_mins } => {
            format!("task:{task_id} (-{lead_mins}m)")
        }
    }
}

fn print_json<T: Serialize>(value: &T) -> VaultResult<()> {
    let encoded = serde_json::to_string_pretty(value)
        .map_err(|err| VaultError::internal(format!("failed to serialize JSON output: {err}")))?;
    println!("{encoded}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use tempfile::TempDir;

    #[derive(Debug, Parser)]
    struct TestCli {
        #[command(subcommand)]
        cmd: TestSubcommand,
    }

    #[derive(Debug, Subcommand)]
    enum TestSubcommand {
        Spaces(SpacesArgs),
        Projects(ProjectsArgs),
        Tasks(TasksArgs),
        Reminders(RemindersArgs),
        Store(StoreArgs),
    }

    #[test]
    fn parses_tasks_subcommands() {
        let list = TestCli::try_parse_from([
            "test",
            "tasks",
            "list",
            "--vault",
            "/tmp/v",
            "--space",
            "eng",
            "--project",
            "mcp",
            "--status",
            "in_progress",
            "--json",
        ])
        .expect("tasks list");
        match list.cmd {
            TestSubcommand::Tasks(TasksArgs {
                command:
                    TasksCommand::List {
                        vault,
                        space,
                        project,
                        status,
                        json,
                    },
            }) => {
                assert_eq!(vault, Some(PathBuf::from("/tmp/v")));
                assert_eq!(space.as_deref(), Some("eng"));
                assert_eq!(project.as_deref(), Some("mcp"));
                assert_eq!(status.as_deref(), Some("in_progress"));
                assert!(json);
            }
            other => panic!("unexpected: {other:?}"),
        }

        let create = TestCli::try_parse_from([
            "test",
            "tasks",
            "create",
            "Ship OBSP CLI",
            "--priority",
            "high",
            "--due",
            "+2h",
            "--no-projections",
        ])
        .expect("tasks create");
        match create.cmd {
            TestSubcommand::Tasks(TasksArgs {
                command:
                    TasksCommand::Create {
                        title,
                        priority,
                        due,
                        no_projections,
                        ..
                    },
            }) => {
                assert_eq!(title, "Ship OBSP CLI");
                assert_eq!(priority.as_deref(), Some("high"));
                assert_eq!(due.as_deref(), Some("+2h"));
                assert!(no_projections);
            }
            other => panic!("unexpected: {other:?}"),
        }

        let pause = TestCli::try_parse_from([
            "test",
            "tasks",
            "pause",
            "01TASK",
            "--note",
            "waiting on review",
        ])
        .expect("tasks pause");
        match pause.cmd {
            TestSubcommand::Tasks(TasksArgs {
                command: TasksCommand::Pause { task_id, note, .. },
            }) => {
                assert_eq!(task_id, "01TASK");
                assert_eq!(note.as_deref(), Some("waiting on review"));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn parses_reminders_and_store_subcommands() {
        let add = TestCli::try_parse_from([
            "test",
            "reminders",
            "add",
            "Check build",
            "--task",
            "01TASK",
            "--lead-mins",
            "15",
            "--json",
        ])
        .expect("reminders add");
        match add.cmd {
            TestSubcommand::Reminders(RemindersArgs {
                command:
                    RemindersCommand::Add {
                        message,
                        task,
                        lead_mins,
                        json,
                        ..
                    },
            }) => {
                assert_eq!(message, "Check build");
                assert_eq!(task.as_deref(), Some("01TASK"));
                assert_eq!(lead_mins, Some(15));
                assert!(json);
            }
            other => panic!("unexpected: {other:?}"),
        }

        let merge = TestCli::try_parse_from([
            "test",
            "store",
            "merge",
            "--from",
            "/tmp/other.obsp",
            "--no-projections",
        ])
        .expect("store merge");
        match merge.cmd {
            TestSubcommand::Store(StoreArgs {
                command:
                    StoreCommand::Merge {
                        from,
                        no_projections,
                        ..
                    },
            }) => {
                assert_eq!(from, PathBuf::from("/tmp/other.obsp"));
                assert!(no_projections);
            }
            other => panic!("unexpected: {other:?}"),
        }

        let sync_cmd =
            TestCli::try_parse_from(["test", "store", "sync", "--vault", "/tmp/v", "--json"])
                .expect("store sync");
        match sync_cmd.cmd {
            TestSubcommand::Store(StoreArgs {
                command: StoreCommand::Sync { vault, json },
            }) => {
                assert_eq!(vault, Some(PathBuf::from("/tmp/v")));
                assert!(json);
            }
            other => panic!("unexpected: {other:?}"),
        }

        let sp_create = TestCli::try_parse_from([
            "test",
            "spaces",
            "create",
            "Learning",
            "--slug",
            "learning",
            "--description",
            "Study notes",
            "--json",
        ])
        .expect("spaces create");
        match sp_create.cmd {
            TestSubcommand::Spaces(SpacesArgs {
                command:
                    SpacesCommand::Create {
                        name,
                        slug,
                        description,
                        json,
                        ..
                    },
            }) => {
                assert_eq!(name, "Learning");
                assert_eq!(slug.as_deref(), Some("learning"));
                assert_eq!(description.as_deref(), Some("Study notes"));
                assert!(json);
            }
            other => panic!("unexpected: {other:?}"),
        }

        let pr_create = TestCli::try_parse_from([
            "test",
            "projects",
            "create",
            "Mom",
            "--space",
            "personal",
            "--parent",
            "health",
            "--include-subproject-tasks",
            "--no-projections",
        ])
        .expect("projects create");
        match pr_create.cmd {
            TestSubcommand::Projects(ProjectsArgs {
                command:
                    ProjectsCommand::Create {
                        name,
                        space,
                        parent,
                        include_subproject_tasks,
                        no_projections,
                        ..
                    },
            }) => {
                assert_eq!(name, "Mom");
                assert_eq!(space, "personal");
                assert_eq!(parent.as_deref(), Some("health"));
                assert!(include_subproject_tasks);
                assert!(no_projections);
            }
            other => panic!("unexpected: {other:?}"),
        }

        let pr_list = TestCli::try_parse_from([
            "test", "projects", "list", "--space", "personal", "--parent", "health", "--json",
        ])
        .expect("projects list");
        match pr_list.cmd {
            TestSubcommand::Projects(ProjectsArgs {
                command:
                    ProjectsCommand::List {
                        space,
                        parent,
                        json,
                        ..
                    },
            }) => {
                assert_eq!(space.as_deref(), Some("personal"));
                assert_eq!(parent.as_deref(), Some("health"));
                assert!(json);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn parse_task_status_and_priority_helpers() {
        assert_eq!(parse_task_status("todo").unwrap(), TaskStatus::Todo);
        assert_eq!(
            parse_task_status("IN-PROGRESS").unwrap(),
            TaskStatus::InProgress
        );
        assert_eq!(parse_task_status("blocked").unwrap(), TaskStatus::Blocked);
        assert_eq!(parse_task_status("done").unwrap(), TaskStatus::Done);
        assert_eq!(
            parse_task_status("canceled").unwrap(),
            TaskStatus::Cancelled
        );
        assert!(parse_task_status("unknown").is_err());

        assert_eq!(parse_task_priority("low").unwrap(), TaskPriority::Low);
        assert_eq!(parse_task_priority("MED").unwrap(), TaskPriority::Medium);
        assert_eq!(parse_task_priority("high").unwrap(), TaskPriority::High);
        assert_eq!(parse_task_priority("urgent").unwrap(), TaskPriority::Urgent);
        assert!(parse_task_priority("p0").is_err());
    }

    #[test]
    fn parse_reminder_trigger_spec_validates_inputs() {
        assert!(parse_reminder_trigger_spec(None, None, None, None, None, 1_000).is_err());
        assert!(
            parse_reminder_trigger_spec(Some("+10m"), Some("a.md"), None, None, None, 1_000)
                .is_err()
        );
        assert!(
            parse_reminder_trigger_spec(Some("+10m"), None, None, None, Some(5), 1_000).is_err()
        );

        assert_eq!(
            parse_reminder_trigger_spec(Some("+10m"), None, None, None, None, 1_000).unwrap(),
            ReminderTriggerSpec::At {
                fire_at_ms: 601_000
            }
        );
        assert_eq!(
            parse_reminder_trigger_spec(None, Some("Notes/Plan.md"), None, None, None, 1_000)
                .unwrap(),
            ReminderTriggerSpec::OnNoteRead {
                note_path: "Notes/Plan.md".to_string()
            }
        );
        assert_eq!(
            parse_reminder_trigger_spec(None, None, Some("alpha"), None, None, 1_000).unwrap(),
            ReminderTriggerSpec::OnProjectOpen {
                project: "alpha".to_string()
            }
        );
        assert_eq!(
            parse_reminder_trigger_spec(None, None, None, Some("01TASK"), Some(15), 1_000).unwrap(),
            ReminderTriggerSpec::OnTaskDue {
                task_id: "01TASK".to_string(),
                lead_mins: 15
            }
        );
    }

    #[test]
    fn cli_store_workflow_roundtrip_respects_projections_and_merge() {
        let dir_a = TempDir::new().unwrap();
        let dir_b = TempDir::new().unwrap();

        let engine_a = open_cli_vault(Some(dir_a.path()), false, true).unwrap();
        assert!(!engine_a.enable_projections());

        let task = engine_a
            .mutate_store(|store, _| {
                store.create_task(
                    "CLI task",
                    None,
                    TaskPriority::High,
                    None,
                    None,
                    None,
                    vec![],
                    Some(now_epoch_ms() + 60_000),
                    None,
                    vec![],
                )
            })
            .unwrap();
        let started = engine_a
            .mutate_store(|store, _| store.transition_task(&task.id, TaskStatus::InProgress, None))
            .unwrap();
        assert_eq!(started.status, TaskStatus::InProgress);

        let engine_b = open_cli_vault(Some(dir_b.path()), false, true).unwrap();
        engine_b
            .mutate_store(|store, _| {
                store.create_task(
                    "External task",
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
            })
            .unwrap();

        let ext_obsp = dir_b
            .path()
            .join(crate::security::OBSIDIAN_MCP_DIR)
            .join(crate::security::OBSP_STORE_FILENAME);
        let report = engine_a
            .mutate_store(|store, _| {
                let mut reader = VaultJail::open_external_obsp_read(&ext_obsp)?;
                store.merge_from_reader(&mut reader)
            })
            .unwrap();
        assert_eq!(report.tasks_added, 1);

        let read_only = open_cli_vault(Some(dir_a.path()), true, false).unwrap();
        let tasks = read_only
            .with_store(|store| {
                Ok(store
                    .list_tasks(None, None, None, None, None, None, false)?
                    .len())
            })
            .unwrap();
        assert_eq!(tasks, 2);
    }
}
