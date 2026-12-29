import { Modal, Notice, Setting, type App } from "obsidian";
import {
  buildProjectHierarchyLabels,
  normalizeTaskTags,
  type ProjectDto,
  type SpaceDto,
  type TaskDto,
  type TaskPriority,
  type TaskStatus,
} from "./helpers";
import type {
  BaseMcpClient,
  ReminderRecurrence,
  ReminderTriggerType,
  ScratchpadKind,
} from "./protocol";

export interface TaskModalOptions {
  client: BaseMcpClient;
  spaces: SpaceDto[];
  projects: ProjectDto[];
  existing?: TaskDto;
  defaultSpaceId?: string;
  defaultProjectId?: string;
  defaultNotePath?: string;
  defaultTags?: string[];
  availableTags?: string[];
  onSaved: () => Promise<void> | void;
}

interface TagEditorHandle {
  getTags: () => string[];
  focusInput: () => void;
}

function createInteractiveTagEditor(opts: {
  container: HTMLElement;
  initialTags: string[];
  availableTags?: string[];
  suggestionMode: "unused" | "toggle";
  placeholder: string;
  onSubmitShortcut?: () => void;
}): TagEditorHandle {
  let tags = normalizeTaskTags(opts.initialTags);
  const allBoardTags = normalizeTaskTags(opts.availableTags ?? []);

  const editorEl = opts.container.createDiv({ cls: "omcp-tag-editor" });
  const chipListEl = editorEl.createDiv({ cls: "omcp-tag-chip-list" });
  const inputEl = editorEl.createEl("input", {
    cls: "omcp-input omcp-tag-input",
    attr: { type: "text", placeholder: opts.placeholder },
  });
  const suggestionsEl = editorEl.createDiv({ cls: "omcp-tag-suggestions" });

  const commitRawText = (raw: string): void => {
    const incoming = normalizeTaskTags(raw.split(","));
    if (incoming.length > 0) {
      tags = normalizeTaskTags([...tags, ...incoming]);
    }
  };

  const renderChipsAndSuggestions = (): void => {
    chipListEl.empty();
    chipListEl.toggleClass("is-empty", tags.length === 0);
    for (const tag of tags) {
      const chip = chipListEl.createSpan({ cls: "omcp-tag-chip" });
      chip.createSpan({ text: `#${tag}` });
      const removeBtn = chip.createEl("button", {
        cls: "omcp-tag-chip-remove",
        text: "×",
        attr: {
          type: "button",
          title: `Remove #${tag}`,
          "aria-label": `Remove #${tag}`,
        },
      });
      removeBtn.addEventListener("click", () => {
        tags = tags.filter((t) => t !== tag);
        renderChipsAndSuggestions();
      });
    }

    suggestionsEl.empty();
    if (opts.suggestionMode === "unused") {
      const unused = allBoardTags.filter((t) => !tags.includes(t));
      suggestionsEl.toggleClass("is-empty", unused.length === 0);
      for (const tag of unused) {
        const pill = suggestionsEl.createEl("button", {
          cls: "omcp-tag-suggestion",
          text: `+ #${tag}`,
          attr: { type: "button", title: `Add #${tag}` },
        });
        pill.addEventListener("click", () => {
          tags = normalizeTaskTags([...tags, tag]);
          renderChipsAndSuggestions();
        });
      }
    } else {
      const pool = normalizeTaskTags([...allBoardTags, ...tags]);
      suggestionsEl.toggleClass("is-empty", pool.length === 0);
      for (const tag of pool) {
        const isActive = tags.includes(tag);
        const pill = suggestionsEl.createEl("button", {
          cls: isActive
            ? "omcp-tag-suggestion omcp-tag-toggle is-active"
            : "omcp-tag-suggestion omcp-tag-toggle",
          text: `#${tag}`,
          attr: {
            type: "button",
            title: isActive ? `Remove #${tag}` : `Add #${tag}`,
            "aria-pressed": String(isActive),
          },
        });
        pill.addEventListener("click", () => {
          if (tags.includes(tag)) {
            tags = tags.filter((t) => t !== tag);
          } else {
            tags = normalizeTaskTags([...tags, tag]);
          }
          renderChipsAndSuggestions();
        });
      }
    }
  };

  inputEl.addEventListener("keydown", (ev) => {
    if ((ev.metaKey || ev.ctrlKey) && ev.key === "Enter") {
      ev.preventDefault();
      opts.onSubmitShortcut?.();
      return;
    }
    if (ev.key === "Enter" || ev.key === ",") {
      if (inputEl.value.trim().length > 0) {
        ev.preventDefault();
        commitRawText(inputEl.value);
        inputEl.value = "";
        renderChipsAndSuggestions();
      } else {
        ev.preventDefault();
      }
      return;
    }
    if (ev.key === "Backspace" && inputEl.value.length === 0 && tags.length > 0) {
      tags = tags.slice(0, -1);
      renderChipsAndSuggestions();
    }
  });

  inputEl.addEventListener("input", () => {
    if (!inputEl.value.includes(",")) {
      return;
    }
    const parts = inputEl.value.split(",");
    const remainder = parts.pop() ?? "";
    commitRawText(parts.join(","));
    inputEl.value = remainder.trimStart();
    renderChipsAndSuggestions();
  });

  renderChipsAndSuggestions();

  return {
    getTags: () => normalizeTaskTags([...tags, ...inputEl.value.split(",")]),
    focusInput: () => inputEl.focus(),
  };
}

export class CreateOrEditTaskModal extends Modal {
  private readonly opts: TaskModalOptions;
  private titleVal: string;
  private descVal: string;
  private spaceVal: string;
  private projectVal: string;
  private priorityVal: TaskPriority;
  private statusVal: TaskStatus;
  private dueVal: string;
  private noteRefVal: string;
  private initialTags: string[];

  constructor(app: App, opts: TaskModalOptions) {
    super(app);
    this.opts = opts;
    const t = opts.existing;
    this.titleVal = t?.title ?? "";
    this.descVal = t?.description ?? "";
    this.spaceVal = t?.space_id ?? opts.defaultSpaceId ?? "";
    this.projectVal = t?.project_id ?? opts.defaultProjectId ?? "";
    this.priorityVal = t?.priority ?? "medium";
    this.statusVal = t?.status ?? "todo";
    this.dueVal = t?.due_at_ms ? new Date(t.due_at_ms).toISOString() : "";
    this.noteRefVal = t?.note_ref ?? opts.defaultNotePath ?? "";
    this.initialTags = normalizeTaskTags(t?.tags ?? opts.defaultTags ?? []);
  }

  onOpen(): void {
    const { contentEl } = this;
    contentEl.empty();
    this.setTitle(this.opts.existing ? "Edit Task" : "New Task");

    const projectLabels = buildProjectHierarchyLabels(this.opts.spaces, this.opts.projects);
    let projectDropdownEl: HTMLSelectElement | null = null;

    const rebuildProjectOptions = (selectEl: HTMLSelectElement) => {
      while (selectEl.firstChild) {
        selectEl.removeChild(selectEl.firstChild);
      }
      const noneOpt = document.createElement("option");
      noneOpt.value = "";
      noneOpt.textContent = "(No project)";
      selectEl.appendChild(noneOpt);

      const filtered = this.opts.projects.filter(
        (p) => !p.archived && (!this.spaceVal || p.space_id === this.spaceVal),
      );
      for (const proj of filtered) {
        const opt = document.createElement("option");
        opt.value = proj.id;
        opt.textContent = projectLabels.get(proj.id) ?? proj.name;
        selectEl.appendChild(opt);
      }
      if (!filtered.some((p) => p.id === this.projectVal)) {
        this.projectVal = "";
      }
      selectEl.value = this.projectVal;
    };

    new Setting(contentEl).setName("Title").addText((text) => {
      text.setPlaceholder("What needs doing?").setValue(this.titleVal).onChange((v) => {
        this.titleVal = v;
      });
    });

    new Setting(contentEl).setName("Description").addTextArea((area) => {
      area.setPlaceholder("Optional notes or acceptance criteria").setValue(this.descVal).onChange((v) => {
        this.descVal = v;
      });
    });

    new Setting(contentEl).setName("Space").addDropdown((dd) => {
      dd.addOption("", "(Inbox / None)");
      for (const s of this.opts.spaces) {
        if (!s.archived) {
          dd.addOption(s.id, s.name);
        }
      }
      dd.setValue(this.spaceVal);
      dd.onChange((v) => {
        this.spaceVal = v;
        if (projectDropdownEl) {
          rebuildProjectOptions(projectDropdownEl);
        }
      });
    });

    new Setting(contentEl).setName("Project").addDropdown((dd) => {
      projectDropdownEl = dd.selectEl;
      rebuildProjectOptions(dd.selectEl);
      dd.onChange((v) => {
        this.projectVal = v;
        const proj = this.opts.projects.find((p) => p.id === v);
        if (proj && !this.spaceVal) {
          this.spaceVal = proj.space_id;
        }
      });
    });

    new Setting(contentEl).setName("Priority").addDropdown((dd) => {
      dd.addOptions({
        low: "Low",
        medium: "Medium",
        high: "High",
        urgent: "Urgent",
      })
        .setValue(this.priorityVal)
        .onChange((v) => {
          this.priorityVal = v as TaskPriority;
        });
    });

    if (!this.opts.existing) {
      new Setting(contentEl).setName("Initial Status").addDropdown((dd) => {
        dd.addOptions({
          todo: "Todo",
          in_progress: "In Progress",
          blocked: "Blocked",
          done: "Done",
        })
          .setValue(this.statusVal)
          .onChange((v) => {
            this.statusVal = v as TaskStatus;
          });
      });
    }

    new Setting(contentEl)
      .setName("Due date")
      .setDesc("RFC 3339 timestamp or relative offset (e.g. +2h, +1d, 2026-12-20T17:00:00Z)")
      .addText((text) =>
        text.setPlaceholder("+2d or 2026-12-20T17:00:00Z").setValue(this.dueVal).onChange((v) => {
          this.dueVal = v;
        }),
      );

    new Setting(contentEl).setName("Linked note path").addText((text) =>
      text
        .setPlaceholder("Notes/Design.md")
        .setValue(this.noteRefVal)
        .onChange((v) => {
          this.noteRefVal = v;
        }),
    );

    const tagSetting = new Setting(contentEl)
      .setName("Tags")
      .setDesc("Press Enter or comma to add tags");
    tagSetting.settingEl.addClass("omcp-tag-setting");
    const tagEditor = createInteractiveTagEditor({
      container: tagSetting.controlEl,
      initialTags: this.initialTags,
      availableTags: this.opts.availableTags,
      suggestionMode: "unused",
      placeholder: "Add tag (e.g. backend, auth)...",
    });

    new Setting(contentEl).addButton((btn) =>
      btn
        .setButtonText(this.opts.existing ? "Save Changes" : "Create Task")
        .setCta()
        .onClick(async () => {
          const title = this.titleVal.trim();
          if (!title) {
            new Notice("Task title cannot be empty.");
            return;
          }
          const tags = tagEditor.getTags();
          btn.setDisabled(true);
          try {
            if (this.opts.existing) {
              await this.opts.client.updateTask({
                task_id: this.opts.existing.id,
                title,
                description: this.descVal.trim() || undefined,
                priority: this.priorityVal,
                space: this.spaceVal || undefined,
                project: this.projectVal || undefined,
                note_ref: this.noteRefVal.trim() || undefined,
                due_at: this.dueVal.trim() || undefined,
                tags,
              });
            } else {
              await this.opts.client.createTask({
                title,
                description: this.descVal.trim() || undefined,
                status: this.statusVal,
                priority: this.priorityVal,
                space: this.spaceVal || undefined,
                project: this.projectVal || undefined,
                note_ref: this.noteRefVal.trim() || undefined,
                due_at: this.dueVal.trim() || undefined,
                tags,
              });
            }
            this.close();
            await this.opts.onSaved();
          } catch (err) {
            new Notice(`Task save failed: ${err instanceof Error ? err.message : String(err)}`);
            btn.setDisabled(false);
          }
        }),
    );
  }

  onClose(): void {
    this.contentEl.empty();
  }
}

export class QuickTagTaskModal extends Modal {
  private readonly client: BaseMcpClient;
  private readonly task: TaskDto;
  private readonly availableTags: string[];
  private readonly onSaved: () => Promise<void> | void;

  constructor(
    app: App,
    opts: {
      client: BaseMcpClient;
      task: TaskDto;
      availableTags: string[];
      onSaved: () => Promise<void> | void;
    },
  ) {
    super(app);
    this.client = opts.client;
    this.task = opts.task;
    this.availableTags = opts.availableTags;
    this.onSaved = opts.onSaved;
  }

  onOpen(): void {
    const { contentEl } = this;
    contentEl.empty();
    this.setTitle("Manage Tags");

    contentEl.createDiv({
      cls: "omcp-quick-tag-subtitle",
      text: this.task.title,
    });

    let saving = false;
    let saveBtnEl: HTMLButtonElement | null = null;
    let tagEditor: TagEditorHandle | null = null;

    const handleSave = async (): Promise<void> => {
      if (saving || !tagEditor) return;
      saving = true;
      if (saveBtnEl) {
        saveBtnEl.disabled = true;
      }
      try {
        const tags = tagEditor.getTags();
        await this.client.updateTask({
          task_id: this.task.id,
          tags,
        });
        this.close();
        await this.onSaved();
      } catch (err) {
        new Notice(`Tag update failed: ${err instanceof Error ? err.message : String(err)}`);
        saving = false;
        if (saveBtnEl) {
          saveBtnEl.disabled = false;
        }
      }
    };

    tagEditor = createInteractiveTagEditor({
      container: contentEl,
      initialTags: this.task.tags,
      availableTags: this.availableTags,
      suggestionMode: "toggle",
      placeholder: "Add tag and press Enter...",
      onSubmitShortcut: () => {
        void handleSave();
      },
    });

    contentEl.addEventListener("keydown", (ev) => {
      if ((ev.metaKey || ev.ctrlKey) && ev.key === "Enter") {
        ev.preventDefault();
        void handleSave();
      }
    });

    new Setting(contentEl).addButton((btn) => {
      saveBtnEl = btn.buttonEl;
      btn
        .setButtonText("Save")
        .setCta()
        .onClick(() => {
          void handleSave();
        });
    });

    window.setTimeout(() => {
      tagEditor?.focusInput();
    }, 0);
  }

  onClose(): void {
    this.contentEl.empty();
  }
}

export class CreateSpaceModal extends Modal {
  private readonly client: BaseMcpClient;
  private readonly onSaved: () => Promise<void> | void;
  private nameVal = "";
  private descVal = "";

  constructor(app: App, client: BaseMcpClient, onSaved: () => Promise<void> | void) {
    super(app);
    this.client = client;
    this.onSaved = onSaved;
  }

  onOpen(): void {
    const { contentEl } = this;
    contentEl.empty();
    this.setTitle("New Workspace Space");

    new Setting(contentEl).setName("Name").addText((t) =>
      t.setPlaceholder("Engineering").onChange((v) => {
        this.nameVal = v;
      }),
    );

    new Setting(contentEl).setName("Description").addTextArea((a) =>
      a.setPlaceholder("Optional description").onChange((v) => {
        this.descVal = v;
      }),
    );

    new Setting(contentEl).addButton((btn) =>
      btn
        .setButtonText("Create Space")
        .setCta()
        .onClick(async () => {
          const name = this.nameVal.trim();
          if (!name) {
            new Notice("Space name is required.");
            return;
          }
          btn.setDisabled(true);
          try {
            await this.client.createSpace({ name, description: this.descVal.trim() || undefined });
            this.close();
            await this.onSaved();
          } catch (err) {
            new Notice(`Failed to create space: ${err instanceof Error ? err.message : String(err)}`);
            btn.setDisabled(false);
          }
        }),
    );
  }

  onClose(): void {
    this.contentEl.empty();
  }
}

export class CreateProjectModal extends Modal {
  private readonly client: BaseMcpClient;
  private readonly spaces: SpaceDto[];
  private readonly projects: ProjectDto[];
  private readonly onSaved: () => Promise<void> | void;
  private spaceVal: string;
  private parentVal = "";
  private nameVal = "";
  private descVal = "";
  private includeSubprojectTasks = false;

  constructor(
    app: App,
    client: BaseMcpClient,
    spaces: SpaceDto[],
    projects: ProjectDto[],
    defaultSpaceId: string | undefined,
    onSaved: () => Promise<void> | void,
  ) {
    super(app);
    this.client = client;
    this.spaces = spaces;
    this.projects = projects;
    this.spaceVal = defaultSpaceId || spaces.find((s) => !s.archived)?.id || "";
    this.onSaved = onSaved;
  }

  onOpen(): void {
    const { contentEl } = this;
    contentEl.empty();
    this.setTitle("New Project");

    if (this.spaces.filter((s) => !s.archived).length === 0) {
      contentEl.createDiv({
        cls: "omcp-empty",
        text: "Create a Space first before creating a project.",
      });
      return;
    }

    const labels = buildProjectHierarchyLabels(this.spaces, this.projects);
    let parentSelectEl: HTMLSelectElement | null = null;

    const rebuildParents = (selectEl: HTMLSelectElement) => {
      while (selectEl.firstChild) {
        selectEl.removeChild(selectEl.firstChild);
      }
      const rootOpt = document.createElement("option");
      rootOpt.value = "";
      rootOpt.textContent = "(Top-level project)";
      selectEl.appendChild(rootOpt);
      for (const proj of this.projects.filter((p) => !p.archived && p.space_id === this.spaceVal)) {
        const opt = document.createElement("option");
        opt.value = proj.id;
        opt.textContent = labels.get(proj.id) ?? proj.name;
        selectEl.appendChild(opt);
      }
      selectEl.value = "";
      this.parentVal = "";
    };

    new Setting(contentEl).setName("Space").addDropdown((dd) => {
      for (const s of this.spaces) {
        if (!s.archived) {
          dd.addOption(s.id, s.name);
        }
      }
      dd.setValue(this.spaceVal);
      dd.onChange((v) => {
        this.spaceVal = v;
        if (parentSelectEl) {
          rebuildParents(parentSelectEl);
        }
      });
    });

    new Setting(contentEl).setName("Parent project (optional)").addDropdown((dd) => {
      parentSelectEl = dd.selectEl;
      rebuildParents(dd.selectEl);
      dd.onChange((v) => {
        this.parentVal = v;
      });
    });

    new Setting(contentEl).setName("Project name").addText((t) =>
      t.setPlaceholder("API v2 Migration").onChange((v) => {
        this.nameVal = v;
      }),
    );

    new Setting(contentEl).setName("Description").addTextArea((a) =>
      a.setPlaceholder("Optional scope summary").onChange((v) => {
        this.descVal = v;
      }),
    );

    new Setting(contentEl)
      .setName("Include sub-project tasks on board")
      .addToggle((t) =>
        t.setValue(false).onChange((v) => {
          this.includeSubprojectTasks = v;
        }),
      );

    new Setting(contentEl).addButton((btn) =>
      btn
        .setButtonText("Create Project")
        .setCta()
        .onClick(async () => {
          const name = this.nameVal.trim();
          if (!this.spaceVal || !name) {
            new Notice("Space and project name are required.");
            return;
          }
          btn.setDisabled(true);
          try {
            await this.client.createProject({
              space: this.spaceVal,
              name,
              parent_project: this.parentVal || undefined,
              description: this.descVal.trim() || undefined,
              include_subproject_tasks: this.includeSubprojectTasks,
            });
            this.close();
            await this.onSaved();
          } catch (err) {
            new Notice(`Failed to create project: ${err instanceof Error ? err.message : String(err)}`);
            btn.setDisabled(false);
          }
        }),
    );
  }

  onClose(): void {
    this.contentEl.empty();
  }
}

export class CreateScratchpadModal extends Modal {
  private readonly client: BaseMcpClient;
  private readonly spaces: SpaceDto[];
  private readonly projects: ProjectDto[];
  private readonly onSaved: () => Promise<void> | void;
  private projectVal: string;
  private titleVal = "";
  private kindVal: ScratchpadKind = "design_note";
  private bodyVal = "";
  private tagsVal = "";
  private noteRefVal: string;
  private pinVal = false;

  constructor(
    app: App,
    client: BaseMcpClient,
    spaces: SpaceDto[],
    projects: ProjectDto[],
    defaultProjectId: string | undefined,
    defaultNotePath: string | undefined,
    onSaved: () => Promise<void> | void,
  ) {
    super(app);
    this.client = client;
    this.spaces = spaces;
    this.projects = projects;
    this.projectVal = defaultProjectId || projects.find((p) => !p.archived)?.id || "";
    this.noteRefVal = defaultNotePath ?? "";
    this.onSaved = onSaved;
  }

  onOpen(): void {
    const { contentEl } = this;
    contentEl.empty();
    this.setTitle("New Scratchpad Entry");

    const activeProjects = this.projects.filter((p) => !p.archived);
    if (activeProjects.length === 0) {
      contentEl.createDiv({
        cls: "omcp-empty",
        text: "Create a project before adding scratchpad entries.",
      });
      return;
    }

    const labels = buildProjectHierarchyLabels(this.spaces, activeProjects);

    new Setting(contentEl).setName("Project").addDropdown((dd) => {
      for (const proj of activeProjects) {
        dd.addOption(proj.id, labels.get(proj.id) ?? proj.name);
      }
      dd.setValue(this.projectVal);
      dd.onChange((v) => {
        this.projectVal = v;
      });
    });

    new Setting(contentEl).setName("Title").addText((t) =>
      t.setPlaceholder("Retry budget tradeoff").onChange((v) => {
        this.titleVal = v;
      }),
    );

    new Setting(contentEl).setName("Kind").addDropdown((dd) =>
      dd
        .addOptions({
          design_note: "Design Note",
          investigation: "Investigation",
          bug_trace: "Bug Trace",
          benchmark: "Benchmark",
          decision: "Decision",
          snippet: "Snippet",
        })
        .setValue(this.kindVal)
        .onChange((v) => {
          this.kindVal = v as ScratchpadKind;
        }),
    );

    new Setting(contentEl).setName("Body (Markdown)").addTextArea((a) => {
      a.inputEl.rows = 6;
      a.setPlaceholder("Working thoughts, findings, or code snippets...").onChange((v) => {
        this.bodyVal = v;
      });
    });

    new Setting(contentEl).setName("Tags (comma-separated)").addText((t) =>
      t.setPlaceholder("architecture, cache").onChange((v) => {
        this.tagsVal = v;
      }),
    );

    new Setting(contentEl).setName("Linked note path").addText((t) =>
      t.setPlaceholder("Notes/Architecture.md").setValue(this.noteRefVal).onChange((v) => {
        this.noteRefVal = v;
      }),
    );

    new Setting(contentEl).setName("Pin to project brief").addToggle((t) =>
      t.setValue(this.pinVal).onChange((v) => {
        this.pinVal = v;
      }),
    );

    new Setting(contentEl).addButton((btn) =>
      btn
        .setButtonText("Save Scratchpad")
        .setCta()
        .onClick(async () => {
          const title = this.titleVal.trim();
          const body = this.bodyVal.trim();
          if (!title || !body || !this.projectVal) {
            new Notice("Project, title, and body are required.");
            return;
          }
          const proj = this.projects.find((p) => p.id === this.projectVal);
          const tags = this.tagsVal
            .split(",")
            .map((s) => s.trim())
            .filter(Boolean);
          const noteRefs = this.noteRefVal.trim() ? [this.noteRefVal.trim()] : undefined;

          btn.setDisabled(true);
          try {
            await this.client.appendScratchpad({
              space: proj?.space_id,
              project: this.projectVal,
              title,
              kind: this.kindVal,
              body,
              tags,
              note_refs: noteRefs,
              pin: this.pinVal,
            });
            this.close();
            await this.onSaved();
          } catch (err) {
            new Notice(`Scratchpad save failed: ${err instanceof Error ? err.message : String(err)}`);
            btn.setDisabled(false);
          }
        }),
    );
  }

  onClose(): void {
    this.contentEl.empty();
  }
}

export class CreateReminderModal extends Modal {
  private readonly client: BaseMcpClient;
  private readonly projects: ProjectDto[];
  private readonly spaces: SpaceDto[];
  private readonly onSaved: () => Promise<void> | void;
  private messageVal = "";
  private triggerType: ReminderTriggerType = "at";
  private fireAtVal = "+30m";
  private notePathVal: string;
  private projectVal = "";
  private taskIdVal = "";
  private leadMinsVal = "15";
  private recurrenceVal: ReminderRecurrence = "none";

  constructor(
    app: App,
    client: BaseMcpClient,
    spaces: SpaceDto[],
    projects: ProjectDto[],
    defaultNotePath: string | undefined,
    onSaved: () => Promise<void> | void,
  ) {
    super(app);
    this.client = client;
    this.spaces = spaces;
    this.projects = projects;
    this.notePathVal = defaultNotePath ?? "";
    this.onSaved = onSaved;
  }

  onOpen(): void {
    const { contentEl } = this;
    contentEl.empty();
    this.setTitle("New Reminder");

    new Setting(contentEl).setName("Message").addText((t) =>
      t.setPlaceholder("Review deploy checklist").onChange((v) => {
        this.messageVal = v;
      }),
    );

    const triggerContainer = contentEl.createDiv();
    const renderTriggerFields = () => {
      triggerContainer.empty();
      if (this.triggerType === "at") {
        new Setting(triggerContainer)
          .setName("When")
          .setDesc("Relative offset (+15m, +2h) or RFC 3339 timestamp")
          .addText((t) =>
            t.setValue(this.fireAtVal).onChange((v) => {
              this.fireAtVal = v;
            }),
          );
      } else if (this.triggerType === "on_note_read") {
        new Setting(triggerContainer).setName("Note path").addText((t) =>
          t
            .setPlaceholder("Notes/Deploy.md")
            .setValue(this.notePathVal)
            .onChange((v) => {
              this.notePathVal = v;
            }),
        );
      } else if (this.triggerType === "on_project_open") {
        const labels = buildProjectHierarchyLabels(this.spaces, this.projects);
        new Setting(triggerContainer).setName("Project").addDropdown((dd) => {
          dd.addOption("", "(Select project)");
          for (const p of this.projects.filter((x) => !x.archived)) {
            dd.addOption(p.id, labels.get(p.id) ?? p.name);
          }
          dd.setValue(this.projectVal);
          dd.onChange((v) => {
            this.projectVal = v;
          });
        });
      } else if (this.triggerType === "on_task_due") {
        new Setting(triggerContainer).setName("Task ID").addText((t) =>
          t.setPlaceholder("task_...").setValue(this.taskIdVal).onChange((v) => {
            this.taskIdVal = v;
          }),
        );
        new Setting(triggerContainer).setName("Lead minutes before due").addText((t) =>
          t.setValue(this.leadMinsVal).onChange((v) => {
            this.leadMinsVal = v;
          }),
        );
      }
    };

    new Setting(contentEl).setName("Trigger").addDropdown((dd) =>
      dd
        .addOptions({
          at: "At time",
          on_note_read: "When note is read",
          on_project_open: "When project brief is opened",
          on_task_due: "Before task is due",
        })
        .setValue(this.triggerType)
        .onChange((v) => {
          this.triggerType = v as ReminderTriggerType;
          renderTriggerFields();
        }),
    );

    renderTriggerFields();

    new Setting(contentEl).setName("Recurrence").addDropdown((dd) =>
      dd
        .addOptions({
          none: "One-time",
          daily: "Daily",
          weekly: "Weekly",
        })
        .setValue(this.recurrenceVal)
        .onChange((v) => {
          this.recurrenceVal = v as ReminderRecurrence;
        }),
    );

    new Setting(contentEl).addButton((btn) =>
      btn
        .setButtonText("Create Reminder")
        .setCta()
        .onClick(async () => {
          const message = this.messageVal.trim();
          if (!message) {
            new Notice("Reminder message is required.");
            return;
          }
          btn.setDisabled(true);
          try {
            const leadParsed = Number.parseInt(this.leadMinsVal, 10);
            await this.client.createReminder({
              message,
              trigger_type: this.triggerType,
              fire_at: this.triggerType === "at" ? this.fireAtVal.trim() : undefined,
              note_path: this.triggerType === "on_note_read" ? this.notePathVal.trim() : undefined,
              project: this.triggerType === "on_project_open" ? this.projectVal : undefined,
              task_id: this.triggerType === "on_task_due" ? this.taskIdVal.trim() : undefined,
              lead_mins:
                this.triggerType === "on_task_due" && Number.isFinite(leadParsed)
                  ? leadParsed
                  : undefined,
              recurrence: this.recurrenceVal,
            });
            this.close();
            await this.onSaved();
          } catch (err) {
            new Notice(`Failed to create reminder: ${err instanceof Error ? err.message : String(err)}`);
            btn.setDisabled(false);
          }
        }),
    );
  }

  onClose(): void {
    this.contentEl.empty();
  }
}
