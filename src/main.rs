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
    /// Watch agent activity as a Game of Life
    Tui {
        /// Project root (same resolution as `serve`)
        #[arg(long)]
        project: Option<PathBuf>,
    },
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
            let root = project_root(project)?;
            anyhow::bail!("serve not implemented yet ({})", root.display())
        }
        Cmd::Tui { project } => {
            let root = project_root(project)?;
            anyhow::bail!("tui not implemented yet ({})", root.display())
        }
    }
}
