use std::fmt::Write as _;

use crate::store::VaultStore;
use crate::store::models::{
    ProjectRecord, ReminderStatus, ReminderTrigger, SpaceRecord, TaskPriority, TaskRecord,
    TaskStatus,
};

const DUE_SOON_WINDOW_MS: i64 = 48 * 3_600 * 1000;

fn format_timestamp_utc(ms: i64) -> String {
    match jiff::Timestamp::from_millisecond(ms) {
        Ok(ts) => ts.to_string(),
        Err(_) => ms.to_string(),
    }
}

/// Format active duration in human-readable form (e.g. `1h 24m`, `12m`, `45s`, `0m`).
#[must_use]
pub fn format_duration_ms(ms: u64) -> String {
    let total_secs = ms / 1000;
    if total_secs == 0 {
        return "0m".to_string();
    }
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;

    if hours > 0 {
        format!("{hours}h {mins}m")
    } else if mins > 0 {
        format!("{mins}m")
    } else {
        format!("{secs}s")
    }
}

fn escape_table_cell(s: &str) -> String {
    s.replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn format_task_line(task: &TaskRecord, now_ms: i64) -> String {
    let checkbox = if task.status == TaskStatus::Done {
        "x"
    } else {
        " "
    };
    let active_ms = task.effective_active_ms(now_ms);
    let mut parts = Vec::new();
    parts.push(format!("priority: {}", task.priority));
    if active_ms > 0 || task.status == TaskStatus::InProgress {
        parts.push(format!("active: {}", format_duration_ms(active_ms)));
    }
    if let Some(due_ms) = task.due_at_ms {
        parts.push(format!("due: {}", format_timestamp_utc(due_ms)));
    }
    if let Some(note_ref) = &task.note_ref {
        parts.push(format!("note: [[{note_ref}]]"));
    }
    if !task.tags.is_empty() {
        parts.push(format!("tags: {}", task.tags.join(", ")));
    }
    format!(
        "- [{checkbox}] **{}** (`{}`) — {}",
        task.title,
        task.id,
        parts.join(" | ")
    )
}

fn format_trigger_summary(trigger: &ReminderTrigger) -> String {
    match trigger {
        ReminderTrigger::At { fire_at_ms } => format!("at {}", format_timestamp_utc(*fire_at_ms)),
        ReminderTrigger::OnNoteRead { note_path } => format!("on note read: [[{note_path}]]"),
        ReminderTrigger::OnProjectOpen { project_id } => {
            format!("on project open: `{project_id}`")
        }
        ReminderTrigger::OnTaskDue { task_id, lead_mins } => {
            format!("on task `{task_id}` due ({lead_mins}m lead)")
        }
    }
}

/// Render `Spaces/_dashboard.md` from the current store manifest.
#[must_use]
pub fn render_dashboard_markdown(store: &VaultStore, now_ms: i64) -> String {
    let mut out = String::new();
    let stats = store.stats();
    let spaces = store.list_spaces(false);
    let projects = store.list_projects(None, None, false).unwrap_or_default();
    let all_tasks = store
        .list_tasks(None, None, None, None, None, None, false)
        .unwrap_or_default();
    let reminders = store
        .list_reminders(None, None, None, false)
        .unwrap_or_default();

    let _ = writeln!(out, "---");
    let _ = writeln!(out, "obsidian-mcp-generated: true");
    let _ = writeln!(out, "updated_at: \"{}\"", format_timestamp_utc(now_ms));
    let _ = writeln!(out, "merkle_root: \"{}\"", stats.merkle_hex);
    let _ = writeln!(out, "spaces_count: {}", spaces.len());
    let _ = writeln!(out, "projects_count: {}", projects.len());
    let _ = writeln!(out, "open_tasks_count: {}", stats.open_tasks_count);
    let _ = writeln!(out, "---\n");

    let _ = writeln!(out, "# Workspace Dashboard\n");
    let _ = writeln!(
        out,
        "> Auto-generated projection from `.obsidian-mcp/store.obsp` (`{}` active scratchpads, `{}` open tasks, `{}` pending reminders).\n",
        stats.active_scratchpads_count, stats.open_tasks_count, stats.pending_reminders_count
    );

    let _ = writeln!(out, "## Active Spaces & Projects\n");
    if projects.is_empty() && spaces.is_empty() {
        let _ = writeln!(out, "_No active spaces or projects yet._\n");
    } else {
        let _ = writeln!(
            out,
            "| Space | Project | Status | Open Tasks | Scratchpads | Board |"
        );
        let _ = writeln!(out, "| --- | --- | --- | ---: | ---: | --- |");

        for space in &spaces {
            let space_projects: Vec<_> = projects
                .iter()
                .copied()
                .filter(|p| p.space_id == space.id)
                .collect();

            if space_projects.is_empty() {
                let _ = writeln!(
                    out,
                    "| {} (`{}`) | — | — | 0 | 0 | — |",
                    escape_table_cell(&space.name),
                    space.slug
                );
            } else {
                for project in space_projects {
                    let open_tasks = all_tasks
                        .iter()
                        .filter(|t| {
                            t.project_id.as_deref() == Some(project.id.as_str())
                                && !t.status.is_terminal()
                        })
                        .count();
                    let scratchpads = store
                        .list_scratchpads(
                            Some(&space.id),
                            Some(&project.id),
                            None,
                            None,
                            false,
                            false,
                        )
                        .map_or(0, |v| v.len());
                    let board_path = format!("Spaces/{}/{}/_board.md", space.slug, project.slug);
                    let _ = writeln!(
                        out,
                        "| {} | {} | {} | {} | {} | [[{}]] |",
                        escape_table_cell(&space.name),
                        escape_table_cell(&project.name),
                        project.status,
                        open_tasks,
                        scratchpads,
                        board_path
                    );
                }
            }
        }
        let _ = writeln!(out);
    }

    let _ = writeln!(out, "## In Progress / Urgent / Due Soon\n");
    let mut focus_tasks: Vec<&TaskRecord> = all_tasks
        .iter()
        .copied()
        .filter(|t| {
            if t.status.is_terminal() {
                return false;
            }
            let is_in_progress = t.status == TaskStatus::InProgress;
            let is_urgent = t.priority == TaskPriority::Urgent;
            let is_due_soon = t
                .due_at_ms
                .is_some_and(|due| due <= now_ms.saturating_add(DUE_SOON_WINDOW_MS));
            is_in_progress || is_urgent || is_due_soon
        })
        .collect();
    focus_tasks.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| {
                a.due_at_ms
                    .unwrap_or(i64::MAX)
                    .cmp(&b.due_at_ms.unwrap_or(i64::MAX))
            })
            .then_with(|| a.created_at_ms.cmp(&b.created_at_ms))
    });

    if focus_tasks.is_empty() {
        let _ = writeln!(out, "_No in-progress, urgent, or due-soon tasks._\n");
    } else {
        for task in focus_tasks {
            let _ = writeln!(out, "{}", format_task_line(task, now_ms));
        }
        let _ = writeln!(out);
    }

    let _ = writeln!(out, "## Upcoming Reminders\n");
    let mut upcoming: Vec<_> = reminders
        .into_iter()
        .filter(|r| matches!(r.status, ReminderStatus::Pending | ReminderStatus::Snoozed))
        .collect();
    upcoming.sort_by_key(|r| r.next_fire_at_ms.unwrap_or(i64::MAX));

    if upcoming.is_empty() {
        let _ = writeln!(out, "_No upcoming reminders._\n");
    } else {
        for rem in upcoming {
            let when = rem
                .next_fire_at_ms
                .map(format_timestamp_utc)
                .unwrap_or_else(|| "event-triggered".to_string());
            let _ = writeln!(
                out,
                "- **{}** (`{}`) — {} ({}, {})",
                rem.message,
                rem.id,
                rem.status.as_str(),
                when,
                format_trigger_summary(&rem.trigger)
            );
        }
    }

    out
}

/// Render `Spaces/<space_slug>/<project_slug>/_board.md` from the current store manifest.
#[must_use]
pub fn render_project_board_markdown(
    store: &VaultStore,
    space: &SpaceRecord,
    project: &ProjectRecord,
    now_ms: i64,
) -> String {
    let mut out = String::new();
    let tasks = store
        .list_tasks(None, Some(&project.id), None, None, None, None, false)
        .unwrap_or_default();
    let reminders = store
        .list_reminders(None, None, Some(&project.id), false)
        .unwrap_or_default();
    let scratchpads = store
        .list_scratchpads(Some(&space.id), Some(&project.id), None, None, false, false)
        .unwrap_or_default();

    let _ = writeln!(out, "---");
    let _ = writeln!(out, "obsidian-mcp-generated: true");
    let _ = writeln!(out, "space_id: \"{}\"", space.id);
    let _ = writeln!(out, "space_slug: \"{}\"", space.slug);
    let _ = writeln!(out, "project_id: \"{}\"", project.id);
    let _ = writeln!(out, "project_slug: \"{}\"", project.slug);
    let _ = writeln!(out, "status: \"{}\"", project.status);
    let _ = writeln!(out, "updated_at: \"{}\"", format_timestamp_utc(now_ms));
    let _ = writeln!(out, "---\n");

    let _ = writeln!(out, "# {} / {}\n", space.name, project.name);
    if let Some(desc) = &project.description
        && !desc.trim().is_empty()
    {
        let _ = writeln!(out, "{desc}\n");
    }

    if !project.primary_notes.is_empty() {
        let links: Vec<String> = project
            .primary_notes
            .iter()
            .map(|p| format!("[[{p}]]"))
            .collect();
        let _ = writeln!(out, "- **Primary notes**: {}", links.join(", "));
    }
    if !project.tags.is_empty() {
        let _ = writeln!(out, "- **Tags**: {}", project.tags.join(", "));
    }
    if !project.primary_notes.is_empty() || !project.tags.is_empty() {
        let _ = writeln!(out);
    }

    for (heading, status) in [
        ("In Progress", TaskStatus::InProgress),
        ("Blocked", TaskStatus::Blocked),
        ("Todo", TaskStatus::Todo),
        ("Done", TaskStatus::Done),
    ] {
        let _ = writeln!(out, "## {heading}\n");
        let mut bucket: Vec<&TaskRecord> = tasks
            .iter()
            .copied()
            .filter(|t| t.status == status)
            .collect();
        bucket.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| a.created_at_ms.cmp(&b.created_at_ms))
        });

        if bucket.is_empty() {
            let _ = writeln!(out, "_None_\n");
        } else {
            for task in bucket {
                let _ = writeln!(out, "{}", format_task_line(task, now_ms));
            }
            let _ = writeln!(out);
        }
    }

    let _ = writeln!(out, "## Reminders\n");
    let active_rems: Vec<_> = reminders
        .into_iter()
        .filter(|r| matches!(r.status, ReminderStatus::Pending | ReminderStatus::Snoozed))
        .collect();
    if active_rems.is_empty() {
        let _ = writeln!(out, "_No active reminders._\n");
    } else {
        for rem in active_rems {
            let _ = writeln!(
                out,
                "- **{}** (`{}`) — {} ({})",
                rem.message,
                rem.id,
                rem.status.as_str(),
                format_trigger_summary(&rem.trigger)
            );
        }
        let _ = writeln!(out);
    }

    let _ = writeln!(out, "## Scratchpad Manifest\n");
    if scratchpads.is_empty() {
        let _ = writeln!(out, "_No active scratchpads._\n");
    } else {
        let _ = writeln!(out, "| id | title | kind | token_estimate | pin | tags |");
        let _ = writeln!(out, "| --- | --- | --- | ---: | --- | --- |");
        for meta in scratchpads {
            let tags = if meta.tags.is_empty() {
                "—".to_string()
            } else {
                escape_table_cell(&meta.tags.join(", "))
            };
            let _ = writeln!(
                out,
                "| `{}` | {} | {} | {} | {} | {} |",
                meta.id,
                escape_table_cell(&meta.title),
                meta.kind,
                meta.token_estimate,
                if meta.pin { "yes" } else { "no" },
                tags
            );
        }
    }

    out
}
