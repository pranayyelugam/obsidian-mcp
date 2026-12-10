pub mod path_gate;
pub mod vault_jail;

pub use path_gate::{PathGate, PathOp, ValidatedDirPath, ValidatedRelPath};
pub use vault_jail::{
    DeleteResult, DirEntryInfo, FileStat, MAX_BINARY_BYTES, MAX_OBSP_BYTES, MAX_TEXT_BYTES,
    MAX_WALK_DEPTH, MAX_WALK_FILES, MoveDirResult, OBSIDIAN_MCP_DIR, OBSP_STORE_FILENAME,
    ReadBinaryFile, ReadTextFile, TrashEntryInfo, VaultFileEntry, VaultJail, WriteResult,
};
