use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    version,
    about = "Shared project memory MCP server + Game-of-Life activity TUI"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the MCP server over stdio (one per agent)
    Serve {
        /// Project root (default: $XMCP_PROJECT, else nearest dir with .xmcp/ or .git, else cwd)
        #[arg(long)]
        project: Option<PathBuf>,
    },
    /// Record a Claude Code hook event (reads hook JSON on stdin; prints nothing)
    Hook,
    /// Add or remove xmcp's entries in ~/.claude/settings.json
    Hooks {
        #[command(subcommand)]
        action: HooksAction,
    },
    /// How to get the graphical viewer (xmcp-view)
    View,
    /// Watch agent activity as a Game of Life
    Tui {
        /// Project root (same resolution as `serve`)
        #[arg(long, conflicts_with = "global")]
        project: Option<PathBuf>,
        /// Watch every project's agents (~/.xmcp/global.db, or $XMCP_GLOBAL_DB)
        #[arg(long)]
        global: bool,
    },
}

#[derive(Subcommand)]
enum HooksAction {
    /// Register `xmcp hook` for SessionStart, UserPromptSubmit, PreToolUse, Notification, Stop, SessionEnd
    Install,
    /// Remove xmcp's hook entries, leaving all others
    Uninstall,
}

fn hooks(action: HooksAction) -> anyhow::Result<()> {
    use xmcp::hooks_config as hc;
    let Some(path) = hc::settings_path() else {
        anyhow::bail!("no HOME and no $CLAUDE_SETTINGS")
    };
    let changed = match action {
        HooksAction::Install => {
            let cmd = hc::hook_command(&std::env::current_exe()?);
            hc::edit_file(&path, |s| hc::install(s, &cmd))?
        }
        HooksAction::Uninstall => hc::edit_file(&path, |s| Ok(hc::uninstall(s)))?,
    };
    println!(
        "{}: {}",
        path.display(),
        if changed {
            "updated (backup: settings.json.bak)"
        } else {
            "already up to date"
        }
    );
    Ok(())
}

fn project_root(flag: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    let env = std::env::var_os(xmcp::root::ENV_VAR).map(PathBuf::from);
    let cwd = std::env::current_dir()?;
    Ok(xmcp::root::resolve(flag.as_deref(), env.as_deref(), &cwd))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .init();
    match Cli::parse().cmd {
        Cmd::Serve { project } => {
            let result = xmcp::mcp::serve(&project_root(project)?).await;
            // Exit now: runtime shutdown would otherwise wait on the blocking
            // stdin read until the client closes the pipe.
            if let Err(e) = &result {
                eprintln!("Error: {e:?}");
            }
            std::process::exit(i32::from(result.is_err()));
        }
        Cmd::Hook => {
            xmcp::hook::run();
            Ok(())
        }
        Cmd::Hooks { action } => hooks(action),
        Cmd::View => {
            println!("The graphical viewer is a separate binary:");
            println!("  cargo install --path view   # from the xmcp repo");
            println!("  xmcp-view [--project DIR]");
            Ok(())
        }
        Cmd::Tui { global: true, .. } => {
            let Some(db) = xmcp::root::global_db_from_env() else {
                anyhow::bail!("global view is off (XMCP_GLOBAL=0 or no HOME)");
            };
            xmcp::tui::run(xmcp::tui::Source::Global(db))
        }
        Cmd::Tui { project, .. } => {
            xmcp::tui::run(xmcp::tui::Source::Project(project_root(project)?))
        }
    }
}
