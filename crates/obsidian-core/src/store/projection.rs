use std::collections::BTreeMap;
use std::fmt::Write as _;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::store::VaultStore;
use crate::store::models::{
    ProjectRecord, ReminderStatus, ReminderTrigger, SpaceRecord, TaskPriority, TaskRecord,
    TaskStatus, is_valid_sortable_id,
};

const DUE_SOON_WINDOW_MS: i64 = 48 * 3_600 * 1000;
const MAX_RECENT_DONE_DASHBOARD: usize = 15;

const TASK_SECTION_HEADINGS: &[&str] = &[
    "In Progress",
    "Blocked",
    "Todo",
    "Done",
    "In Progress / Urgent / Due Soon",
    "Inbox (Unassigned Open Tasks)",
    "Open Project Tasks",
    "Recently Completed",
];

/// Parsed checkbox states from an `obsidian-mcp-generated: true` Markdown projection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedProjectionCheckboxes {
    pub merkle_root: String,
    pub tasks: Vec<(String, bool)>,
}

fn format_timestamp_utc(ms: i64) -> String {
    match jiff::Timestamp::from_millisecond(ms) {
        Ok(ts) => ts.to_string(),
        Err(_) => ms.to_string(),
    }
}

fn store_latest_updated_at_ms(store: &VaultStore) -> Option<i64> {
    let footer = store.footer();
    footer
        .spaces
        .values()
        .map(|s| s.updated_at_ms)
        .chain(footer.projects.values().map(|p| p.updated_at_ms))
        .chain(footer.scratchpads.values().map(|m| m.updated_at_ms))
        .chain(footer.tasks.values().map(|t| t.updated_at_ms))
        .chain(footer.reminders.values().map(|r| r.updated_at_ms))
        .max()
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

fn escape_markdown_inline(s: &str) -> String {
    let normalized = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(normalized.len());
    for ch in normalized.chars() {
        if matches!(ch, '\\' | '*' | '_' | '~' | '`' | '[' | ']' | '<' | '>') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn project_label_map(store: &VaultStore) -> BTreeMap<&str, String> {
    let footer = store.footer();
    let mut map = BTreeMap::new();
    for (pid, project) in &footer.projects {
        let label = if let Some(chain) = store.project_ancestor_chain(pid) {
            let slugs: Vec<&str> = chain.into_iter().map(|p| p.slug.as_str()).collect();
            match footer.spaces.get(&project.space_id) {
                Some(space) => format!("{}/{}", space.slug, slugs.join("/")),
                None => slugs.join("/"),
            }
        } else {
            match footer.spaces.get(&project.space_id) {
                Some(space) => format!("{}/{}", space.slug, project.slug),
                None => project.slug.clone(),
            }
        };
        map.insert(pid.as_str(), label);
    }
    map
}

fn format_task_line(task: &TaskRecord, project_label: Option<&str>, ref_ms: i64) -> String {
    let checkbox = if task.status == TaskStatus::Done {
        "x"
    } else {
        " "
    };
    let active_ms = task.effective_active_ms(ref_ms);
    let mut parts = Vec::new();
    parts.push(format!("priority: {}", task.priority));
    if task.status != TaskStatus::Todo && task.status != TaskStatus::Done {
        parts.push(format!("status: {}", task.status));
    }
    if let Some(proj) = project_label {
        parts.push(format!("project: {proj}"));
    }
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
    let clean_title = escape_markdown_inline(&task.title);
    format!(
        "- [{checkbox}] **{clean_title}** (`{}`) — {}",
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

fn sort_open_tasks(tasks: &mut [&TaskRecord]) {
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
}

/// Render `Spaces/_dashboard.md` from the current store manifest.
#[must_use]
pub fn render_dashboard_markdown(store: &VaultStore, now_ms: i64) -> String {
    let mut out = String::new();
    let stats = store.stats();
    let updated_at_ms = store_latest_updated_at_ms(store);
    let render_ref_ms = updated_at_ms.unwrap_or(now_ms);
    let spaces = store.list_spaces(false);
    let projects = store
        .list_projects(None, None, None, false)
        .unwrap_or_default();
    let all_tasks: Vec<&TaskRecord> = store
        .list_tasks(None, None, None, None, None, None, false)
        .unwrap_or_default()
        .into_iter()
        .filter(|t| !store.is_task_effectively_archived(t))
        .collect();
    let reminders = store
        .list_reminders(None, None, None, false)
        .unwrap_or_default();
    let proj_labels = project_label_map(store);

    let mut direct_open_tasks: FxHashMap<&str, usize> = FxHashMap::default();
    for task in store.footer().tasks.values() {
        if !task.deleted
            && !task.status.is_terminal()
            && let Some(pid) = task.project_id.as_deref()
        {
            *direct_open_tasks.entry(pid).or_insert(0) += 1;
        }
    }

    let mut children_by_parent: FxHashMap<&str, Vec<&str>> = FxHashMap::default();
    for project in &projects {
        if let Some(parent_id) = project.parent_project_id.as_deref() {
            children_by_parent
                .entry(parent_id)
                .or_default()
                .push(project.id.as_str());
        }
    }

    let mut open_tasks_by_project: FxHashMap<&str, usize> =
        FxHashMap::with_capacity_and_hasher(projects.len(), Default::default());
    for project in &projects {
        let count = if !project.include_subproject_tasks {
            direct_open_tasks
                .get(project.id.as_str())
                .copied()
                .unwrap_or(0)
        } else {
            let mut total = direct_open_tasks
                .get(project.id.as_str())
                .copied()
                .unwrap_or(0);
            if let Some(direct_children) = children_by_parent.get(project.id.as_str()) {
                let mut stack: Vec<&str> = direct_children.clone();
                let mut visited: FxHashSet<&str> = FxHashSet::default();
                visited.insert(project.id.as_str());
                while let Some(cur) = stack.pop() {
                    if visited.insert(cur) {
                        total += direct_open_tasks.get(cur).copied().unwrap_or(0);
                        if let Some(grandchildren) = children_by_parent.get(cur) {
                            stack.extend_from_slice(grandchildren);
                        }
                    }
                }
            }
            total
        };
        open_tasks_by_project.insert(project.id.as_str(), count);
    }

    let mut active_scratchpads_by_project: FxHashMap<(&str, &str), usize> = FxHashMap::default();
    for meta in store.footer().scratchpads.values() {
        if !meta.archived && meta.superseded_by.is_none() {
            *active_scratchpads_by_project
                .entry((meta.space_id.as_str(), meta.project_id.as_str()))
                .or_insert(0) += 1;
        }
    }

    let _ = writeln!(out, "---");
    let _ = writeln!(out, "obsidian-mcp-generated: true");
    if let Some(ts) = updated_at_ms {
        let _ = writeln!(out, "updated_at: \"{}\"", format_timestamp_utc(ts));
    }
    let _ = writeln!(out, "merkle_root: \"{}\"", stats.merkle_hex);
    let _ = writeln!(out, "spaces_count: {}", spaces.len());
    let _ = writeln!(out, "projects_count: {}", projects.len());
    let _ = writeln!(out, "open_tasks_count: {}", stats.open_tasks_count);
    let _ = writeln!(out, "---\n");

    let _ = writeln!(out, "# Workspace Dashboard\n");
    let _ = writeln!(
        out,
        "> Auto-generated projection from `.obsidian-mcp/store.obsp` (`{}` active scratchpads, `{}` open tasks, `{}` pending reminders) · [Interactive Kanban Board](obsidian://obsidian-mcp?view=board).\n",
        stats.active_scratchpads_count, stats.open_tasks_count, stats.pending_reminders_count
    );

    let _ = writeln!(out, "## Active Spaces & Projects\n");
    if projects.is_empty() && spaces.is_empty() {
        let _ = writeln!(out, "_No active spaces or projects yet._\n");
    } else {
        let _ = writeln!(
            out,
            "| Space | Project | Status | Open Tasks | Scratchpads | Board | Interactive |"
        );
        let _ = writeln!(out, "| --- | --- | --- | ---: | ---: | --- | --- |");

        for space in &spaces {
            let space_projects: Vec<_> = projects
                .iter()
                .copied()
                .filter(|p| p.space_id == space.id)
                .collect();

            if space_projects.is_empty() {
                let _ = writeln!(
                    out,
                    "| {} (`{}`) | — | — | 0 | 0 | — | — |",
                    escape_table_cell(&space.name),
                    space.slug
                );
            } else {
                for project in space_projects {
                    let open_tasks = open_tasks_by_project
                        .get(project.id.as_str())
                        .copied()
                        .unwrap_or(0);
                    let scratchpads = active_scratchpads_by_project
                        .get(&(space.id.as_str(), project.id.as_str()))
                        .copied()
                        .unwrap_or(0);
                    let board_path =
                        store.project_board_md_path(&project.id).unwrap_or_else(|| {
                            format!("Spaces/{}/{}/_board.md", space.slug, project.slug)
                        });
                    let interactive_url = format!(
                        "obsidian://obsidian-mcp?view=board&space={}&project={}",
                        space.slug, project.slug
                    );
                    let display_project = store
                        .project_display_hierarchy(&project.id)
                        .unwrap_or_else(|| project.name.clone());
                    let _ = writeln!(
                        out,
                        "| {} | {} | {} | {} | {} | [[{}]] | [Kanban]({}) |",
                        escape_table_cell(&space.name),
                        escape_table_cell(&display_project),
                        project.status,
                        open_tasks,
                        scratchpads,
                        board_path,
                        interactive_url
                    );
                }
            }
        }
        let _ = writeln!(out);
    }

    // Partition tasks into mutually exclusive buckets so no task ID appears twice.
    let mut focus_tasks: Vec<&TaskRecord> = Vec::new();
    let mut inbox_tasks: Vec<&TaskRecord> = Vec::new();
    let mut project_open_tasks: Vec<&TaskRecord> = Vec::new();
    let mut done_tasks: Vec<&TaskRecord> = Vec::new();

    for task in all_tasks {
        match task.status {
            TaskStatus::Done => done_tasks.push(task),
            TaskStatus::Cancelled => {}
            TaskStatus::Todo | TaskStatus::InProgress | TaskStatus::Blocked => {
                let is_in_progress = task.status == TaskStatus::InProgress;
                let is_urgent = task.priority == TaskPriority::Urgent;
                let is_due_soon = task
                    .due_at_ms
                    .is_some_and(|due| due <= now_ms.saturating_add(DUE_SOON_WINDOW_MS));
                if is_in_progress || is_urgent || is_due_soon {
                    focus_tasks.push(task);
                } else if task.project_id.is_none() {
                    inbox_tasks.push(task);
                } else {
                    project_open_tasks.push(task);
                }
            }
        }
    }

    sort_open_tasks(&mut focus_tasks);
    sort_open_tasks(&mut inbox_tasks);
    sort_open_tasks(&mut project_open_tasks);
    done_tasks.sort_by(|a, b| {
        b.completed_at_ms
            .unwrap_or(b.updated_at_ms)
            .cmp(&a.completed_at_ms.unwrap_or(a.updated_at_ms))
            .then_with(|| a.created_at_ms.cmp(&b.created_at_ms))
    });
    done_tasks.truncate(MAX_RECENT_DONE_DASHBOARD);

    let _ = writeln!(out, "## In Progress / Urgent / Due Soon\n");
    if focus_tasks.is_empty() {
        let _ = writeln!(out, "_No in-progress, urgent, or due-soon tasks._\n");
    } else {
        for task in focus_tasks {
            let label = task
                .project_id
                .as_deref()
                .and_then(|pid| proj_labels.get(pid).map(String::as_str));
            let _ = writeln!(out, "{}", format_task_line(task, label, render_ref_ms));
        }
        let _ = writeln!(out);
    }

    let _ = writeln!(out, "## Inbox (Unassigned Open Tasks)\n");
    if inbox_tasks.is_empty() {
        let _ = writeln!(out, "_No unassigned open tasks._\n");
    } else {
        for task in inbox_tasks {
            let _ = writeln!(out, "{}", format_task_line(task, None, render_ref_ms));
        }
        let _ = writeln!(out);
    }

    let _ = writeln!(out, "## Open Project Tasks\n");
    if project_open_tasks.is_empty() {
        let _ = writeln!(out, "_No remaining open project tasks._\n");
    } else {
        for task in project_open_tasks {
            let label = task
                .project_id
                .as_deref()
                .and_then(|pid| proj_labels.get(pid).map(String::as_str));
            let _ = writeln!(out, "{}", format_task_line(task, label, render_ref_ms));
        }
        let _ = writeln!(out);
    }

    let _ = writeln!(out, "## Recently Completed\n");
    if done_tasks.is_empty() {
        let _ = writeln!(out, "_No recently completed tasks._\n");
    } else {
        for task in done_tasks {
            let label = task
                .project_id
                .as_deref()
                .and_then(|pid| proj_labels.get(pid).map(String::as_str));
            let _ = writeln!(out, "{}", format_task_line(task, label, render_ref_ms));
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
            let clean_msg = escape_markdown_inline(&rem.message);
            let _ = writeln!(
                out,
                "- **{clean_msg}** (`{}`) — {} ({}, {})",
                rem.id,
                rem.status.as_str(),
                when,
                format_trigger_summary(&rem.trigger)
            );
        }
    }

    out
}

fn collect_project_board_tasks<'a>(
    store: &'a VaultStore,
    project: &ProjectRecord,
) -> Vec<&'a TaskRecord> {
    store.project_tasks(&project.id, project.include_subproject_tasks)
}

/// Render a project's `_board.md` from the current store manifest.
#[must_use]
pub fn render_project_board_markdown(
    store: &VaultStore,
    space: &SpaceRecord,
    project: &ProjectRecord,
    now_ms: i64,
) -> String {
    let mut out = String::new();
    let updated_at_ms = store_latest_updated_at_ms(store);
    let render_ref_ms = updated_at_ms.unwrap_or(now_ms);
    let merkle_hex = store.merkle_hex();
    let tasks = collect_project_board_tasks(store, project);
    let reminders = store
        .list_reminders(None, None, Some(&project.id), false)
        .unwrap_or_default();
    let scratchpads = store
        .list_scratchpads(Some(&space.id), Some(&project.id), None, None, false, false)
        .unwrap_or_default();
    let children = store.direct_child_projects(&project.id, false);

    let _ = writeln!(out, "---");
    let _ = writeln!(out, "obsidian-mcp-generated: true");
    let _ = writeln!(out, "merkle_root: \"{merkle_hex}\"");
    let _ = writeln!(out, "space_id: \"{}\"", space.id);
    let _ = writeln!(out, "space_slug: \"{}\"", space.slug);
    let _ = writeln!(out, "project_id: \"{}\"", project.id);
    let _ = writeln!(out, "project_slug: \"{}\"", project.slug);
    if let Some(parent_id) = &project.parent_project_id {
        let _ = writeln!(out, "parent_project_id: \"{parent_id}\"");
    }
    if project.include_subproject_tasks {
        let _ = writeln!(out, "include_subproject_tasks: true");
    }
    let _ = writeln!(out, "status: \"{}\"", project.status);
    if let Some(ts) = updated_at_ms {
        let _ = writeln!(out, "updated_at: \"{}\"", format_timestamp_utc(ts));
    }
    let _ = writeln!(out, "---\n");

    let display_title = store
        .project_display_hierarchy(&project.id)
        .unwrap_or_else(|| project.name.clone());
    let _ = writeln!(out, "# {} / {}\n", space.name, display_title);
    let interactive_url = format!(
        "obsidian://obsidian-mcp?view=board&space={}&project={}",
        space.slug, project.slug
    );
    let parent_crumb = project
        .parent_project_id
        .as_deref()
        .and_then(|pid| {
            let parent_rec = store.footer().projects.get(pid)?;
            let parent_board = store.project_board_md_path(pid)?;
            Some(format!(" · [[{parent_board}|Parent: {}]]", parent_rec.name))
        })
        .unwrap_or_default();
    let _ = writeln!(
        out,
        "> [Interactive Kanban Board]({interactive_url}) · [[Spaces/_dashboard.md|Workspace Dashboard]]{parent_crumb}\n",
    );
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

    if !children.is_empty() {
        let _ = writeln!(out, "## Sub-projects\n");
        let _ = writeln!(
            out,
            "| Sub-project | Status | Open Tasks | Board | Interactive |"
        );
        let _ = writeln!(out, "| --- | --- | ---: | --- | --- |");
        for child in children {
            let open_count =
                store.project_open_task_count(&child.id, child.include_subproject_tasks);
            let child_md = store
                .project_board_md_path(&child.id)
                .unwrap_or_else(|| format!("Spaces/{}/{}/_board.md", space.slug, child.slug));
            let child_url = format!(
                "obsidian://obsidian-mcp?view=board&space={}&project={}",
                space.slug, child.slug
            );
            let _ = writeln!(
                out,
                "| {} | {} | {} | [[{}]] | [Kanban]({}) |",
                escape_table_cell(&child.name),
                child.status,
                open_count,
                child_md,
                child_url
            );
        }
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
                let child_label = task
                    .project_id
                    .as_deref()
                    .filter(|&pid| pid != project.id)
                    .and_then(|pid| store.footer().projects.get(pid).map(|p| p.slug.as_str()));
                let _ = writeln!(
                    out,
                    "{}",
                    format_task_line(task, child_label, render_ref_ms)
                );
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
            let clean_msg = escape_markdown_inline(&rem.message);
            let _ = writeln!(
                out,
                "- **{clean_msg}** (`{}`) — {} ({})",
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

fn unquote_yaml_scalar(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

fn extract_task_id_from_line(rest: &str) -> Option<&str> {
    if !rest.starts_with("**") {
        return None;
    }

    const BOLD_ID_PREFIX: &str = "** (`";
    let search_region = rest
        .rsplit_once(" — priority: ")
        .map_or(rest, |(head, _)| head);

    if let Some(idx) = search_region.rfind(BOLD_ID_PREFIX) {
        let after = &search_region[idx + BOLD_ID_PREFIX.len()..];
        if let Some(end_idx) = after.find("`)") {
            let id = &after[..end_idx];
            let trailing = &after[end_idx + 2..];
            if is_valid_sortable_id(id) && (trailing.is_empty() || trailing.starts_with(" — ")) {
                return Some(id);
            }
        }
    }
    None
}

/// Extract `merkle_root` and task checkbox states from an `obsidian-mcp-generated: true` Markdown projection.
#[must_use]
pub fn parse_projected_task_checkboxes(content: &str) -> Option<ParsedProjectionCheckboxes> {
    let mut lines = content.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }

    let mut is_generated = false;
    let mut merkle_root: Option<String> = None;
    let mut closed_frontmatter = false;

    for line in &mut lines {
        if line.trim() == "---" {
            closed_frontmatter = true;
            break;
        }
        if let Some((key, val)) = line.split_once(':') {
            let key = key.trim();
            let val = unquote_yaml_scalar(val);
            if key == "obsidian-mcp-generated" && val == "true" {
                is_generated = true;
            } else if key == "merkle_root" && !val.is_empty() {
                merkle_root = Some(val.to_string());
            }
        }
    }

    if !closed_frontmatter || !is_generated {
        return None;
    }
    let merkle_root = merkle_root?;

    let mut tasks = Vec::new();
    let mut in_fence: Option<(char, usize)> = None;
    let mut in_task_section = false;

    for line in lines {
        let trimmed = line.trim_start();
        if let Some((fence_ch, fence_len)) = in_fence {
            let count = trimmed.chars().take_while(|&c| c == fence_ch).count();
            if count >= fence_len && trimmed[count..].trim().is_empty() {
                in_fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let fence_ch = trimmed.chars().next().unwrap_or('`');
            let count = trimmed.chars().take_while(|&c| c == fence_ch).count();
            if count >= 3 && (fence_ch == '~' || !trimmed[count..].contains('`')) {
                in_fence = Some((fence_ch, count));
                continue;
            }
        }

        if let Some(heading) = line.strip_prefix("## ") {
            let h = heading.trim();
            in_task_section = TASK_SECTION_HEADINGS.contains(&h);
            continue;
        }
        if line.starts_with("# ") || line.starts_with("### ") {
            in_task_section = false;
            continue;
        }

        if !in_task_section {
            continue;
        }

        let (checked, rest) = if let Some(r) = line.strip_prefix("- [ ] ") {
            (false, r)
        } else if let Some(r) = line
            .strip_prefix("- [x] ")
            .or_else(|| line.strip_prefix("- [X] "))
        {
            (true, r)
        } else {
            continue;
        };

        if let Some(task_id) = extract_task_id_from_line(rest) {
            tasks.push((task_id.to_string(), checked));
        }
    }

    Some(ParsedProjectionCheckboxes { merkle_root, tasks })
}
