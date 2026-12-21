declare module "obsidian" {
  export interface DomElementInfo {
    cls?: string | string[];
    text?: string;
    attr?: Record<string, string | number | boolean | null>;
    title?: string;
    type?: string;
    value?: string;
    placeholder?: string;
    href?: string;
    parent?: Node;
    prepend?: boolean;
  }

  export const Platform: {
    isDesktop: boolean;
    isDesktopApp: boolean;
    isMobile: boolean;
    isMobileApp: boolean;
    isMacOS: boolean;
    isWin: boolean;
    isLinux: boolean;
  };

  export interface RequestUrlParam {
    url: string;
    method?: string;
    contentType?: string;
    body?: string | ArrayBuffer;
    headers?: Record<string, string>;
    throw?: boolean;
  }

  export interface RequestUrlResponse {
    status: number;
    headers: Record<string, string>;
    arrayBuffer: ArrayBuffer;
    json: unknown;
    text: string;
  }

  export function requestUrl(request: RequestUrlParam): Promise<RequestUrlResponse>;

  export function setIcon(parent: HTMLElement, iconId: string, size?: number): void;

  export class TAbstractFile {
    path: string;
    name: string;
    vault: Vault;
    parent: TFolder | null;
  }

  export class TFolder extends TAbstractFile {
    children: TAbstractFile[];
    isRoot(): boolean;
  }

  export class TFile extends TAbstractFile {
    basename: string;
    extension: string;
    stat: { ctime: number; mtime: number; size: number };
  }

  export interface VaultAdapter {
    getName(): string;
  }

  export class FileSystemAdapter implements VaultAdapter {
    getName(): string;
    getBasePath(): string;
    getFullPath(normalizedPath: string): string;
  }

  export class Vault {
    adapter: VaultAdapter;
    getName(): string;
    getAbstractFileByPath(path: string): TAbstractFile | null;
    getMarkdownFiles(): TFile[];
  }

  export class WorkspaceLeaf {
    view: View;
    setViewState(viewState: { type: string; active?: boolean; state?: Record<string, unknown> }): Promise<void>;
    getViewState(): { type: string; state?: Record<string, unknown> };
    detach(): void;
  }

  export class Workspace {
    getActiveFile(): TFile | null;
    getLeavesOfType(viewType: string): WorkspaceLeaf[];
    getLeaf(newLeaf?: boolean | "tab" | "split" | "window"): WorkspaceLeaf;
    getRightLeaf(split: boolean): WorkspaceLeaf | null;
    revealLeaf(leaf: WorkspaceLeaf): void;
    openLinkText(linktext: string, sourcePath: string, newLeaf?: boolean): Promise<void>;
    on(name: string, callback: (...args: unknown[]) => unknown): EventRef;
  }

  export interface EventRef {}

  export class App {
    vault: Vault;
    workspace: Workspace;
  }

  export interface Command {
    id: string;
    name: string;
    icon?: string;
    callback?: () => unknown;
    checkCallback?: (checking: boolean) => boolean | void;
  }

  export interface PluginManifest {
    id: string;
    name: string;
    version: string;
    minAppVersion: string;
    description: string;
    author: string;
    isDesktopOnly?: boolean;
  }

  export class Component {
    load(): void;
    onload(): void;
    unload(): void;
    onunload(): void;
    register(cb: () => unknown): void;
    registerEvent(eventRef: EventRef): void;
    registerDomEvent<K extends keyof HTMLElementEventMap>(
      el: HTMLElement,
      type: K,
      callback: (ev: HTMLElementEventMap[K]) => unknown,
      options?: boolean | AddEventListenerOptions,
    ): void;
    registerInterval(id: number): number;
  }

  export abstract class View extends Component {
    app: App;
    leaf: WorkspaceLeaf;
    containerEl: HTMLElement;
    abstract getViewType(): string;
    abstract getDisplayText(): string;
    getIcon(): string;
    onOpen(): Promise<void>;
    onClose(): Promise<void>;
  }

  export abstract class ItemView extends View {
    contentEl: HTMLElement;
    constructor(leaf: WorkspaceLeaf);
    addAction(icon: string, title: string, callback: (evt: MouseEvent) => unknown): HTMLElement;
  }

  export class Notice {
    constructor(message: string | DocumentFragment, duration?: number);
    setMessage(message: string | DocumentFragment): this;
    hide(): void;
  }

  export class Modal {
    app: App;
    containerEl: HTMLElement;
    modalEl: HTMLElement;
    titleEl: HTMLElement;
    contentEl: HTMLElement;
    constructor(app: App);
    open(): void;
    close(): void;
    onOpen(): void;
    onClose(): void;
    setTitle(title: string): this;
  }

  export class PluginSettingTab {
    app: App;
    plugin: Plugin;
    containerEl: HTMLElement;
    constructor(app: App, plugin: Plugin);
    abstract display(): void;
    hide(): void;
  }

  export class TextComponent {
    inputEl: HTMLInputElement;
    setPlaceholder(placeholder: string): this;
    setValue(value: string): this;
    getValue(): string;
    onChange(callback: (value: string) => unknown): this;
  }

  export class TextAreaComponent {
    inputEl: HTMLTextAreaElement;
    setPlaceholder(placeholder: string): this;
    setValue(value: string): this;
    getValue(): string;
    onChange(callback: (value: string) => unknown): this;
  }

  export class DropdownComponent {
    selectEl: HTMLSelectElement;
    addOption(value: string, display: string): this;
    addOptions(options: Record<string, string>): this;
    setValue(value: string): this;
    getValue(): string;
    onChange(callback: (value: string) => unknown): this;
  }

  export class ToggleComponent {
    toggleEl: HTMLElement;
    setValue(on: boolean): this;
    getValue(): boolean;
    onChange(callback: (value: boolean) => unknown): this;
  }

  export class ButtonComponent {
    buttonEl: HTMLButtonElement;
    setButtonText(name: string): this;
    setCta(): this;
    setWarning(): this;
    setDisabled(disabled: boolean): this;
    onClick(cb: (evt: MouseEvent) => unknown): this;
  }

  export class Setting {
    settingEl: HTMLElement;
    nameEl: HTMLElement;
    descEl: HTMLElement;
    controlEl: HTMLElement;
    constructor(containerEl: HTMLElement);
    setName(name: string): this;
    setDesc(desc: string): this;
    setHeading(): this;
    setDisabled(disabled: boolean): this;
    addText(cb: (component: TextComponent) => unknown): this;
    addTextArea(cb: (component: TextAreaComponent) => unknown): this;
    addDropdown(cb: (component: DropdownComponent) => unknown): this;
    addToggle(cb: (component: ToggleComponent) => unknown): this;
    addButton(cb: (component: ButtonComponent) => unknown): this;
  }

  export class Menu {
    addItem(cb: (item: {
      setTitle(title: string): unknown;
      setIcon(icon: string): unknown;
      onClick(cb: () => unknown): unknown;
    }) => unknown): this;
    showAtMouseEvent(evt: MouseEvent): this;
  }

  export type ViewCreator = (leaf: WorkspaceLeaf) => View;
  export type ObsidianProtocolHandler = (params: Record<string, string>) => unknown;

  export abstract class Plugin extends Component {
    app: App;
    manifest: PluginManifest;
    loadData(): Promise<unknown>;
    saveData(data: unknown): Promise<void>;
    registerView(type: string, viewCreator: ViewCreator): void;
    addRibbonIcon(icon: string, title: string, callback: (evt: MouseEvent) => unknown): HTMLElement;
    addStatusBarItem(): HTMLElement;
    addCommand(command: Command): Command;
    addSettingTab(settingTab: PluginSettingTab): void;
    registerObsidianProtocolHandler(action: string, handler: ObsidianProtocolHandler): void;
  }
}

interface HTMLElement {
  empty(): void;
  createEl<K extends keyof HTMLElementTagNameMap>(
    tag: K,
    o?: string | DomElementInfo,
    callback?: (el: HTMLElementTagNameMap[K]) => void,
  ): HTMLElementTagNameMap[K];
  createDiv(o?: string | DomElementInfo, callback?: (el: HTMLDivElement) => void): HTMLDivElement;
  createSpan(o?: string | DomElementInfo, callback?: (el: HTMLSpanElement) => void): HTMLSpanElement;
  addClass(...classes: string[]): void;
  removeClass(...classes: string[]): void;
  toggleClass(cls: string, value: boolean): void;
  setText(val: string): void;
  setAttr(qualifiedName: string, value: string | number | boolean | null): void;
}
