//! Vault discovery and Obsidian workspace configuration parsing.

pub mod discovery;
pub mod obsidian;

pub use discovery::{
    VaultDescriptor, default_obsidian_json_path, discover_vaults, parse_obsidian_json,
};
pub use obsidian::{
    DailyNotesConfig, NewFileLocation, NewLinkFormat, ObsidianAppConfig, ObsidianConfig,
    TrashOption, compile_obsidian_ignore_filters, format_moment_date, parse_mcpignore,
    resolve_daily_note_path,
};
