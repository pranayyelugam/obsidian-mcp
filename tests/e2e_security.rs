#![forbid(unsafe_code)]

mod common;

use common::TestVault;
use jiff::civil::Date;
use obsidian_mcp::config::{ObsidianConfig, discover_vaults, resolve_daily_note_path};
use obsidian_mcp::error::ErrorCode;
use obsidian_mcp::security::{MAX_TEXT_BYTES, PathGate, VaultJail};
use std::os::unix::fs as unix_fs;
use tempfile::TempDir;

#[allow(clippy::disallowed_methods)]
fn create_outside_secret() -> (TempDir, std::path::PathBuf) {
    let outside = TempDir::new().unwrap();
    let secret = outside.path().join("outside-secret.txt");
    std::fs::write(&secret, "TOP_SECRET_CREDENTIAL").unwrap();
    (outside, secret)
}

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_blocks_all_traversal_unicode_and_dotdir_attacks() {
    let vault = TestVault::new()
        .write_file("Notes/Valid.md", "# Valid Note\nHello world\n")
        .write_file(".obsidian/plugins/evil/main.js", "console.log('pwn')")
        .write_file(
            ".obsidian/plugins/evil/data.json",
            "{\"apiKey\":\"sk-secret\"}",
        )
        .write_file(".git/hooks/pre-commit", "#!/bin/sh\necho pwn")
        .write_file(".trash/deleted.md", "deleted")
        .write_file(".env", "SECRET=123")
        .write_file(".env.local", "SECRET=456")
        .write_file("keys/prod.pem", "-----BEGIN PRIVATE KEY-----")
        .write_file("keys/id_rsa", "PRIVATE")
        .write_file("keys/my_credentials.json", "{}");

    let mut jail = VaultJail::open(vault.root_path(), PathGate::default(), false, false).unwrap();
    let _cfg = ObsidianConfig::load_from_jail(&mut jail).unwrap();

    let canonical_str = jail.canonical_root().display().to_string();

    let forbidden_reads = [
        "../outside.md",
        "Notes/../../etc/passwd",
        "..%2Foutside.md",
        "..%2foutside.md",
        "Notes/%2e%2e/outside.md",
        "Notes\\Valid.md",
        "C:\\Windows\\win.ini",
        "//server/share/file.md",
        "/etc/passwd",
        "Notes/\0Valid.md",
        ".obsidian/plugins/evil/main.js",
        ".obsidian/plugins/evil/data.json",
        ".oBsIdIaN/plugins/evil/data.json",
        ".OBSIDIAN/app.json",
        ".obsidian./plugins/evil/data.json",
        ".obsidian /plugins/evil/data.json",
        // NFD decomposed `.obsidian` / NFKC fullwidth confusables
        "\u{ff0e}obsidian/plugins/evil/data.json",
        "\u{ff0e}\u{ff0e}/outside.md",
        "Notes\u{ff0f}Valid.md",
        ".Git/hooks/pre-commit",
        ".git/config",
        ".trash/deleted.md",
        ".env",
        ".env.local",
        "keys/prod.pem",
        "keys/id_rsa",
        "keys/my_credentials.json",
    ];

    for bad_path in forbidden_reads {
        let err = jail.read_text(bad_path).unwrap_err();
        assert!(
            matches!(
                err.code,
                ErrorCode::PolicyDenied | ErrorCode::ValidationError | ErrorCode::LimitExceeded
            ),
            "expected security denial for {bad_path:?}, got {err:?}"
        );
        assert!(
            !err.to_string().contains(&canonical_str),
            "error leaked canonical host path for {bad_path:?}: {err}"
        );
    }

    let forbidden_writes = [
        (".obsidian/plugins/evil/main.js", "evil()"),
        (".oBsIdIaN/community-plugins.json", "[\"evil\"]"),
        (".git/hooks/post-checkout", "#!/bin/sh"),
        ("scripts/run.sh", "#!/bin/sh"),
        ("scripts/hack.js", "alert(1)"),
        ("Notes/test.json", "{}"),
        ("../escape.md", "escape"),
        ("\u{ff0e}git/config", "evil"),
    ];

    for (bad_path, payload) in forbidden_writes {
        let err = jail
            .write_atomic(bad_path, payload, false, None)
            .unwrap_err();
        assert_eq!(
            err.code,
            ErrorCode::PolicyDenied,
            "expected PolicyDenied write for {bad_path:?}, got {err:?}"
        );
        assert!(!err.to_string().contains(&canonical_str));
    }

    // Legitimate note read & walk succeed cleanly without hidden files
    let ok = jail.read_text("Notes/Valid.md").unwrap();
    assert_eq!(ok.content, "# Valid Note\nHello world\n");

    let walked = jail.walk_vault_files().unwrap();
    let paths: Vec<&str> = walked.iter().map(|e| e.rel_path.as_str()).collect();
    assert_eq!(paths, vec!["Notes/Valid.md"]);
}

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_blocks_symlinks_and_preserves_external_hardlinks() {
    let vault = TestVault::new().write_file("Notes/Real.md", "Real content\n");
    let (_outside_dir, outside_secret) = create_outside_secret();

    // 1. External file symlink
    unix_fs::symlink(&outside_secret, vault.root_path().join("ext_file.md")).unwrap();
    // 2. External directory symlink (also test trailing slash)
    unix_fs::symlink(
        outside_secret.parent().unwrap(),
        vault.root_path().join("ext_dir"),
    )
    .unwrap();
    // 3. Intra-vault symlink (also rejected by strict policy)
    unix_fs::symlink(
        vault.root_path().join("Notes/Real.md"),
        vault.root_path().join("intra_link.md"),
    )
    .unwrap();
    // 4. Hardlink inside vault pointing to an external file
    let hardlink_in_vault = vault.root_path().join("hardlinked.md");
    std::fs::hard_link(&outside_secret, &hardlink_in_vault).unwrap();

    let jail = VaultJail::open(vault.root_path(), PathGate::default(), false, false).unwrap();

    assert_eq!(
        jail.read_text("ext_file.md").unwrap_err().code,
        ErrorCode::PolicyDenied
    );
    assert_eq!(
        jail.read_text("ext_dir/outside-secret.txt")
            .unwrap_err()
            .code,
        ErrorCode::PolicyDenied
    );
    assert_eq!(
        jail.validate_dir_or_list_err("ext_dir/"),
        ErrorCode::PolicyDenied
    );
    assert_eq!(
        jail.read_text("intra_link.md").unwrap_err().code,
        ErrorCode::PolicyDenied
    );
    assert_eq!(
        jail.write_atomic("ext_dir/pwn.md", "hello", false, None)
            .unwrap_err()
            .code,
        ErrorCode::PolicyDenied
    );

    // Atomic write over a hardlinked path replaces via temp+rename, leaving external file untouched!
    jail.write_atomic("hardlinked.md", "# Replaced safely\n", false, None)
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&outside_secret).unwrap(),
        "TOP_SECRET_CREDENTIAL"
    );
    assert_eq!(
        jail.read_text("hardlinked.md").unwrap().content,
        "# Replaced safely\n"
    );
}

trait VaultJailTestExt {
    fn validate_dir_or_list_err(&self, dir: &str) -> ErrorCode;
}

impl VaultJailTestExt for VaultJail {
    fn validate_dir_or_list_err(&self, dir: &str) -> ErrorCode {
        self.list_dir_entries(dir).unwrap_err().code
    }
}

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_enforces_size_binary_trash_and_ignore_policies() {
    let vault = TestVault::new()
        .create_obsidian_config(
            Some(r#"{"userIgnoreFilters": ["/^Archive\\//", "secret_draft"]}"#),
            Some(r#"{"folder": "Daily", "format": "GGGG-[W]WW/YYYY-MM-DD", "template": "Templates/Daily"}"#),
        )
        .write_file(".mcpignore", "# comments ignored\nPrivate/\n*.tmp.md\n")
        .write_file("Notes/Keep.md", "Keep me\n")
        .write_file("Archive/Old.md", "Ignored by app.json\n")
        .write_file("Notes/my_secret_draft.md", "Ignored by app.json\n")
        .write_file("Private/Diary.md", "Ignored by .mcpignore\n")
        .write_file("Notes/scratch.tmp.md", "Ignored by .mcpignore\n")
        .write_bytes("Notes/binary_disguised.md", b"\x89PNG\r\n\x1a\n\x00\x01\x02");

    // Create 5 MiB oversized markdown file
    let huge = "a".repeat(MAX_TEXT_BYTES + 1024);
    std::fs::write(vault.root_path().join("Notes/huge.md"), huge).unwrap();

    let mut jail = VaultJail::open(vault.root_path(), PathGate::default(), false, false).unwrap();
    let cfg = ObsidianConfig::load_from_jail(&mut jail).unwrap();

    // Daily notes Moment.js formatting check
    let daily_rel = resolve_daily_note_path(
        &cfg.daily_notes,
        Some("2026-12-10"),
        Date::constant(2026, 12, 9),
    )
    .unwrap();
    assert_eq!(daily_rel, "Daily/2026-W50/2026-12-10.md");

    // Ignore filters block ignored files, keep valid files
    assert_eq!(
        jail.read_text("Archive/Old.md").unwrap_err().code,
        ErrorCode::PolicyDenied
    );
    assert_eq!(
        jail.read_text("Notes/my_secret_draft.md").unwrap_err().code,
        ErrorCode::PolicyDenied
    );
    assert_eq!(
        jail.read_text("Private/Diary.md").unwrap_err().code,
        ErrorCode::PolicyDenied
    );
    assert_eq!(
        jail.read_text("Notes/scratch.tmp.md").unwrap_err().code,
        ErrorCode::PolicyDenied
    );

    // Oversize & binary checks
    assert_eq!(
        jail.read_text("Notes/huge.md").unwrap_err().code,
        ErrorCode::LimitExceeded
    );
    assert_eq!(
        jail.read_text("Notes/binary_disguised.md")
            .unwrap_err()
            .code,
        ErrorCode::ValidationError
    );

    // Walk only returns Notes/Keep.md (Notes/huge.md and binary_disguised.md have .md ext so walk sees metadata,
    // while ignored files are completely excluded)
    let walked: Vec<String> = jail
        .walk_vault_files()
        .unwrap()
        .into_iter()
        .map(|f| f.rel_path)
        .collect();
    assert!(walked.contains(&"Notes/Keep.md".to_string()));
    assert!(!walked.contains(&"Archive/Old.md".to_string()));
    assert!(!walked.contains(&"Private/Diary.md".to_string()));

    // Soft delete moves to .trash/ and permanent delete is blocked without flag
    assert_eq!(
        jail.permanent_delete("Notes/Keep.md", "Notes/Keep.md", None)
            .unwrap_err()
            .code,
        ErrorCode::PolicyDenied
    );
    let trashed = jail.soft_delete("Notes/Keep.md", None).unwrap();
    assert!(!trashed.permanent);
    assert_eq!(trashed.trashed_to.as_deref(), Some(".trash/Notes/Keep.md"));
    assert!(!jail.exists("Notes/Keep.md").unwrap());
    assert!(vault.root_path().join(".trash/Notes/Keep.md").exists());
}

#[test]
#[allow(clippy::disallowed_methods)]
fn e2e_obsidian_json_discovery_picks_active_then_most_recent() {
    let tmp = TempDir::new().unwrap();
    let v_old_open = tmp.path().join("VaultOldOpen");
    let v_newer_closed = tmp.path().join("VaultNewerClosed");
    let v_active_latest = tmp.path().join("VaultActiveLatest");
    let v_missing = tmp.path().join("DoesNotExist");

    std::fs::create_dir_all(&v_old_open).unwrap();
    std::fs::create_dir_all(&v_newer_closed).unwrap();
    std::fs::create_dir_all(&v_active_latest).unwrap();

    let obs_json_path = tmp.path().join("obsidian.json");
    let json_payload = serde_json::json!({
        "vaults": {
            "1111111111111111": { "path": v_old_open, "ts": 1000, "open": true },
            "2222222222222222": { "path": v_newer_closed, "ts": 9999, "open": false },
            "3333333333333333": { "path": v_active_latest, "ts": 5000, "open": true },
            "4444444444444444": { "path": v_missing, "ts": 99999, "open": true }
        },
        "openSchemes": { "app": true }
    });
    std::fs::write(
        &obs_json_path,
        serde_json::to_string_pretty(&json_payload).unwrap(),
    )
    .unwrap();

    // Default single vault picks open==true with highest ts (VaultActiveLatest, even though closed has 9999)
    let active = discover_vaults(&[], None, false, Some(&obs_json_path)).unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].path, v_active_latest);
    assert_eq!(active[0].name, "VaultActiveLatest");

    // --all-vaults returns all 3 existing vaults, omitting nonexistent one
    let all = discover_vaults(&[], None, true, Some(&obs_json_path)).unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].path, v_active_latest);
    assert_eq!(all[1].path, v_old_open);
    assert_eq!(all[2].path, v_newer_closed);
}
