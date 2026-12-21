#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use clap::{Args, Parser, Subcommand};
use obsidian_mcp::cli::init::{InitArgs, run_init};
use obsidian_mcp::cli::model::{ModelArgs, resolve_local_embedder, run_model};
use obsidian_mcp::cli::plugin::{PluginArgs, run_plugin};
use obsidian_mcp::cli::store::{
    ProjectsArgs, RemindersArgs, SpacesArgs, StoreArgs, TasksArgs, run_projects, run_reminders,
    run_spaces, run_store, run_tasks,
};
use obsidian_mcp::config::discover_vaults;
use obsidian_mcp::index::VaultEngine;
use obsidian_mcp::mcp::ObsidianServer;
use rmcp::ServiceExt;
use rmcp::transport::stdio;

#[derive(Debug, Parser)]
#[command(
    name = "obsidian-mcp",
    version,
    about = "Fast, secure, local-first Obsidian knowledgebase MCP server"
)]
struct Cli {
    #[command(flatten)]
    serve: ServeArgs,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Args, Clone)]
struct ServeArgs {
    /// Vault directory path (repeatable for multi-vault). Defaults to active vault in obsidian.json.
    #[arg(long = "vault", value_name = "PATH")]
    vaults: Vec<PathBuf>,

    /// Expose all valid vaults discovered in obsidian.json.
    #[arg(long)]
    all_vaults: bool,

    /// Enforce read-only mode (write tools are omitted from tools/list and rejected).
    #[arg(long)]
    read_only: bool,

    /// Allow permanent file deletion when confirm_path matches path (default: soft-delete to .trash/).
    #[arg(long)]
    allow_permanent_delete: bool,

    /// Disable out-of-vault index caching.
    #[arg(long)]
    no_cache: bool,

    /// Disable automatic Markdown projection writes to Spaces/ when store state changes.
    #[arg(long)]
    no_projections: bool,

    /// Custom directory containing downloaded local model files (model.safetensors, tokenizer.json, config.json).
    #[arg(long, value_name = "DIR")]
    model_dir: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the local MCP server over stdio.
    Serve(ServeArgs),
    /// Generate or apply MCP client configuration for supported harnesses.
    Init(InitArgs),
    /// Inspect or download the local semantic embedding model.
    Model(ModelArgs),
    /// Manage workspace spaces in the vault binary store.
    Spaces(SpacesArgs),
    /// Manage workspace projects in the vault binary store.
    Projects(ProjectsArgs),
    /// Manage tasks in the vault binary store.
    Tasks(TasksArgs),
    /// Manage reminders in the vault binary store.
    Reminders(RemindersArgs),
    /// Inspect, compact, or merge the vault binary store.
    Store(StoreArgs),
    /// Install or inspect the native Obsidian Companion Plugin in a vault.
    Plugin(PluginArgs),
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let result: Result<(), Box<dyn std::error::Error>> = match cli.command {
        Some(Command::Serve(serve_args)) => run_serve(serve_args).await,
        None => run_serve(cli.serve).await,
        Some(Command::Init(init_args)) => run_init(init_args).map_err(Into::into),
        Some(Command::Model(model_args)) => run_model(model_args).map_err(Into::into),
        Some(Command::Spaces(spaces_args)) => run_spaces(spaces_args).map_err(Into::into),
        Some(Command::Projects(projects_args)) => run_projects(projects_args).map_err(Into::into),
        Some(Command::Tasks(tasks_args)) => run_tasks(tasks_args).map_err(Into::into),
        Some(Command::Reminders(reminders_args)) => {
            run_reminders(reminders_args).map_err(Into::into)
        }
        Some(Command::Store(store_args)) => run_store(store_args).map_err(Into::into),
        Some(Command::Plugin(plugin_args)) => run_plugin(plugin_args).map_err(Into::into),
    };

    if let Err(err) = result {
        eprintln!("obsidian-mcp fatal error: {err}");
        std::process::exit(1);
    }
}

async fn run_serve(args: ServeArgs) -> Result<(), Box<dyn std::error::Error>> {
    let env_vault = std::env::var("OBSIDIAN_VAULT_PATH").ok();
    let descriptors = discover_vaults(&args.vaults, env_vault.as_deref(), args.all_vaults, None)?;

    let embedder = resolve_local_embedder(args.model_dir.as_deref());
    let mut engines = BTreeMap::new();
    let mut default_vault = None;

    for desc in &descriptors {
        let engine = VaultEngine::open_with_options(
            desc,
            args.read_only,
            args.allow_permanent_delete,
            None,
            Arc::clone(&embedder),
            !args.no_cache,
            !args.no_projections,
        )?;
        if default_vault.is_none() {
            default_vault = Some(desc.name.clone());
        }
        engines.insert(desc.name.clone(), Arc::new(engine));
    }

    let default_name = default_vault.ok_or("No Obsidian vault resolved")?;
    let server = ObsidianServer::new(engines, default_name, args.read_only)?;

    eprintln!(
        "obsidian-mcp serving {} vault(s) on stdio (read_only={}, model={})",
        descriptors.len(),
        args.read_only,
        embedder.model_id()
    );

    let running = server.clone().serve(stdio()).await?;
    let notifier_handle =
        obsidian_mcp::mcp::server::spawn_reminder_notifier(server.clone(), running.peer().clone());
    let staleness_handle =
        obsidian_mcp::mcp::server::spawn_staleness_watcher(server.clone(), running.peer().clone());
    let wait_res = running.waiting().await;
    notifier_handle.abort();
    staleness_handle.abort();
    wait_res?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use obsidian_mcp::cli::init::Harness;
    use obsidian_mcp::cli::model::{ModelCommand, ModelPreset};
    use obsidian_mcp::cli::store::{RemindersCommand, StoreCommand, TasksCommand};

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_default_serve_init_and_model_subcommands() {
        let default_cli = Cli::try_parse_from(["obsidian-mcp", "--vault", "/v", "--read-only"])
            .expect("default serve args");
        assert!(default_cli.command.is_none());
        assert_eq!(default_cli.serve.vaults, vec![PathBuf::from("/v")]);
        assert!(default_cli.serve.read_only);

        let explicit_serve =
            Cli::try_parse_from(["obsidian-mcp", "serve", "--all-vaults"]).expect("explicit serve");
        match explicit_serve.command {
            Some(Command::Serve(args)) => assert!(args.all_vaults),
            other => panic!("unexpected command: {other:?}"),
        }

        let init_cli = Cli::try_parse_from([
            "obsidian-mcp",
            "init",
            "cursor",
            "--vault",
            "/v",
            "--read-only",
            "--project",
            "--apply",
        ])
        .expect("init args");
        match init_cli.command {
            Some(Command::Init(args)) => {
                assert_eq!(args.harness, Harness::Cursor);
                assert_eq!(args.vault, Some(PathBuf::from("/v")));
                assert!(args.read_only);
                assert!(args.project);
                assert!(args.apply);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let model_cli = Cli::try_parse_from([
            "obsidian-mcp",
            "model",
            "status",
            "--model-dir",
            "/tmp/models",
        ])
        .expect("model status args");
        match model_cli.command {
            Some(Command::Model(ModelArgs {
                command: ModelCommand::Status { model_dir, model },
            })) => {
                assert_eq!(model_dir, Some(PathBuf::from("/tmp/models")));
                assert_eq!(model, ModelPreset::PotionBase8M);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let model_status_default = Cli::try_parse_from(["obsidian-mcp", "model", "status"])
            .expect("model status default args");
        match model_status_default.command {
            Some(Command::Model(ModelArgs {
                command: ModelCommand::Status { model_dir, model },
            })) => {
                assert_eq!(model_dir, None);
                assert_eq!(model, ModelPreset::PotionBase8M);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let model_download_32m = Cli::try_parse_from([
            "obsidian-mcp",
            "model",
            "download",
            "--model",
            "potion-retrieval-32m",
        ])
        .expect("model download 32m args");
        match model_download_32m.command {
            Some(Command::Model(ModelArgs {
                command:
                    ModelCommand::Download {
                        model_dir, model, ..
                    },
            })) => {
                assert_eq!(model_dir, None);
                assert_eq!(model, ModelPreset::PotionRetrieval32M);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let model_status_mrl = Cli::try_parse_from([
            "obsidian-mcp",
            "model",
            "status",
            "--model",
            "static-retrieval-mrl",
        ])
        .expect("model status static-retrieval-mrl args");
        match model_status_mrl.command {
            Some(Command::Model(ModelArgs {
                command: ModelCommand::Status { model, .. },
            })) => {
                assert_eq!(model, ModelPreset::StaticRetrievalMrl);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_no_projections_and_store_subcommands() {
        let serve_no_proj =
            Cli::try_parse_from(["obsidian-mcp", "--no-projections"]).expect("default no-proj");
        assert!(serve_no_proj.command.is_none());
        assert!(serve_no_proj.serve.no_projections);

        let explicit_serve_no_proj =
            Cli::try_parse_from(["obsidian-mcp", "serve", "--no-projections"])
                .expect("serve no-proj");
        match explicit_serve_no_proj.command {
            Some(Command::Serve(args)) => assert!(args.no_projections),
            other => panic!("unexpected command: {other:?}"),
        }

        let tasks_list = Cli::try_parse_from([
            "obsidian-mcp",
            "tasks",
            "list",
            "--vault",
            "/v",
            "--status",
            "todo",
            "--json",
        ])
        .expect("tasks list");
        match tasks_list.command {
            Some(Command::Tasks(TasksArgs {
                command:
                    TasksCommand::List {
                        vault,
                        status,
                        json,
                        ..
                    },
            })) => {
                assert_eq!(vault, Some(PathBuf::from("/v")));
                assert_eq!(status.as_deref(), Some("todo"));
                assert!(json);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let reminders_due = Cli::try_parse_from(["obsidian-mcp", "reminders", "due", "--json"])
            .expect("reminders due");
        match reminders_due.command {
            Some(Command::Reminders(RemindersArgs {
                command: RemindersCommand::Due { vault, json },
            })) => {
                assert_eq!(vault, None);
                assert!(json);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let store_status =
            Cli::try_parse_from(["obsidian-mcp", "store", "status", "--vault", "/v"])
                .expect("store status");
        match store_status.command {
            Some(Command::Store(StoreArgs {
                command: StoreCommand::Status { vault, json },
            })) => {
                assert_eq!(vault, Some(PathBuf::from("/v")));
                assert!(!json);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let store_merge = Cli::try_parse_from([
            "obsidian-mcp",
            "store",
            "merge",
            "--from",
            "/tmp/ext.obsp",
            "--no-projections",
            "--json",
        ])
        .expect("store merge");
        match store_merge.command {
            Some(Command::Store(StoreArgs {
                command:
                    StoreCommand::Merge {
                        from,
                        no_projections,
                        json,
                        ..
                    },
            })) => {
                assert_eq!(from, PathBuf::from("/tmp/ext.obsp"));
                assert!(no_projections);
                assert!(json);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }
}
