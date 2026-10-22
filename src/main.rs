use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    version,
    about = "Shared project memory MCP server + Claude Code session hooks"
)]
#[command(args_conflicts_with_subcommands = true)]
struct Cli {
    /// Run the agent daemon in the foreground (normally started on demand)
    #[arg(short, long)]
    daemon: bool,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the MCP server over stdio (one per agent)
    Serve {
        /// Project root (default: $XMCP_PROJECT, else nearest dir with .xmcp/ or .git, else cwd)
        #[arg(short, long)]
        project: Option<PathBuf>,
    },
    /// Message agents as yourself: `@handle text` for one, otherwise everyone in the project
    Say {
        /// Project root for broadcasts (default: the project of the current directory)
        #[arg(short, long)]
        project: Option<PathBuf>,
        /// `@handle` (optional) and the message
        #[arg(required = true, trailing_var_arg = true)]
        text: Vec<String>,
    },
    /// List skills and review, approve, reject or export them
    #[command(group(clap::ArgGroup::new("action").multiple(false)))]
    Skills {
        /// List skills, drafts and broken skills (the default)
        #[arg(short, long, group = "action")]
        list: bool,
        /// Print a skill (its draft, if any) and its script for review
        #[arg(short, long, group = "action", value_name = "NAME")]
        show: Option<String>,
        /// Approve a draft: it replaces the skill of that name
        #[arg(short, long, group = "action", value_name = "NAME")]
        approve: Option<String>,
        /// Reject (delete) a draft
        #[arg(short, long, group = "action", value_name = "NAME")]
        reject: Option<String>,
        /// Copy a skill into the project's .claude/skills
        #[arg(short, long, group = "action", value_name = "NAME")]
        export: Option<String>,
        /// Project for --export (default: the project of the current directory)
        #[arg(short, long)]
        project: Option<PathBuf>,
    },
    /// Permission prompts of agents xmcp started: list, allow or deny them
    Approvals {
        /// List pending prompts (the default)
        #[arg(short, long)]
        list: bool,
        /// Allow one
        #[arg(short, long, value_name = "ID", conflicts_with = "deny")]
        allow: Option<i64>,
        /// Deny one
        #[arg(short, long, value_name = "ID")]
        deny: Option<i64>,
        /// Why (sent to the agent with --deny)
        #[arg(short, long, requires = "deny")]
        message: Option<String>,
    },
    /// Terminal dashboard: agents, conversations, messages and what needs you
    Tui {
        /// Only this project (default: every project)
        #[arg(short, long)]
        project: Option<PathBuf>,
        /// Print the feed to stdout instead of drawing (reads commands on stdin)
        #[arg(short = 'H', long)]
        headless: bool,
    },
    /// Show agents (Claude Code sessions) and their status
    Agents {
        /// List agents (the default)
        #[arg(short, long)]
        list: bool,
        /// Project root (default: the project of the current directory)
        #[arg(short, long)]
        project: Option<PathBuf>,
        /// Every project, ended agents included
        #[arg(short, long)]
        all: bool,
        /// Start an agent on this task in the project (you are its parent)
        #[arg(short, long, value_name = "TASK", conflicts_with_all = ["kill", "all"])]
        spawn: Option<String>,
        /// Ticket key for the new agent's commits, e.g. PREF-322
        #[arg(short, long, requires = "spawn")]
        ticket: Option<String>,
        /// Stop an agent xmcp started
        #[arg(short, long, value_name = "HANDLE")]
        kill: Option<String>,
    },
    /// Record a Claude Code hook event (reads hook JSON on stdin; prints nothing)
    Hook,
    /// Add or remove xmcp's entries in ~/.claude/settings.json
    Hooks {
        #[command(subcommand)]
        action: HooksAction,
    },
}

#[derive(Subcommand)]
enum HooksAction {
    /// Register `xmcp hook` for every session event xmcp tracks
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

fn approvals(allow: Option<i64>, deny: Option<i64>, message: Option<String>) -> anyhow::Result<()> {
    use xmcp::store::Store;
    let Some(db) = xmcp::root::global_db_from_env() else {
        anyhow::bail!("global activity is off (XMCP_GLOBAL=0 or no HOME)")
    };
    let mut store = Store::open_path(&db)?;
    if let Some(id) = allow {
        store.approval_decide(id, true, None)?;
        println!("allowed #{id}");
        return Ok(());
    }
    if let Some(id) = deny {
        store.approval_decide(id, false, message.as_deref())?;
        println!("denied #{id}");
        return Ok(());
    }
    let pending = store.approvals_pending()?;
    if pending.is_empty() {
        println!("no pending approvals");
    }
    for a in pending {
        let input: String = a.input.to_string().chars().take(100).collect();
        let who = a.handle.as_deref().unwrap_or(&a.session_id);
        println!("#{} @{who} {} {input}", a.id, a.tool);
    }
    Ok(())
}

async fn spawn_agent(
    project: Option<PathBuf>,
    task: String,
    ticket: Option<String>,
) -> anyhow::Result<()> {
    use xmcp::daemon::{client, proto::Request};
    let root = xmcp::root::canonical(&project_root(project)?);
    client::ensure_running().await?;
    let v = client::call(&Request::Spawn {
        project: root.to_string_lossy().into_owned(),
        task,
        parent: None,
        ticket,
    })
    .await?;
    println!("started @{}", v["handle"].as_str().unwrap_or("?"));
    Ok(())
}

async fn kill_agent(handle: String) -> anyhow::Result<()> {
    use xmcp::daemon::{client, proto::Request};
    let handle = handle.trim_start_matches('@').to_string();
    client::call(&Request::Kill {
        handle: handle.clone(),
    })
    .await?;
    println!("killed @{handle}");
    Ok(())
}

fn agents(project: Option<PathBuf>, all: bool) -> anyhow::Result<()> {
    use xmcp::store::{CrewFilter, Store};
    let Some(db) = xmcp::root::global_db_from_env() else {
        anyhow::bail!("global activity is off (XMCP_GLOBAL=0 or no HOME)")
    };
    let project = if all {
        None
    } else {
        let root = project_root(project)?;
        Some(xmcp::root::canonical(&root).to_string_lossy().into_owned())
    };
    let mut store = Store::open_path(&db)?;
    store.crew_reap()?;
    let crew = store.crew_list(&CrewFilter {
        project,
        status: None,
        all,
    })?;
    if crew.is_empty() {
        println!("no agents");
    }
    for m in crew {
        let name = std::path::Path::new(&m.project)
            .file_name()
            .map_or(m.project.clone(), |n| n.to_string_lossy().into_owned());
        let reason = m
            .status_reason
            .map(|r| format!(" — {r}"))
            .unwrap_or_default();
        println!(
            "@{:<8} {:<14} {:<16} {}{reason}",
            m.handle,
            m.status.as_str(),
            name,
            m.task.as_deref().unwrap_or("-")
        );
    }
    Ok(())
}

fn say(project: Option<PathBuf>, text: Vec<String>) -> anyhow::Result<()> {
    use xmcp::store::Store;
    let Some(db) = xmcp::root::global_db_from_env() else {
        anyhow::bail!("global activity is off (XMCP_GLOBAL=0 or no HOME)")
    };
    let (to, words) = match text.split_first() {
        Some((first, rest)) if first.starts_with('@') => (Some(first.as_str()), rest),
        _ => (None, &text[..]),
    };
    let root = xmcp::root::canonical(&project_root(project)?);
    let key = root.to_string_lossy();
    let m = Store::open_path(&db)?.msg_send(&key, None, to, &words.join(" "))?;
    match &m.recipient_handle {
        Some(h) => println!("sent #{} to @{h}", m.id),
        None => {
            let name = root
                .file_name()
                .map_or(key.to_string(), |n| n.to_string_lossy().into_owned());
            println!("sent #{} to all agents in {name}", m.id)
        }
    }
    Ok(())
}

struct SkillsCmd {
    show: Option<String>,
    approve: Option<String>,
    reject: Option<String>,
    export: Option<String>,
    project: Option<PathBuf>,
}

fn skills(c: SkillsCmd) -> anyhow::Result<()> {
    use xmcp::skills as sk;
    let cfg = xmcp::config::load_default();
    let dir = sk::skills_dir(&cfg);
    sk::ensure_starters(&dir)?;
    let fail = |e: String| anyhow::anyhow!(e);
    if let Some(name) = c.approve {
        sk::approve(&dir, &name).map_err(fail)?;
        println!("approved {name}");
        return Ok(());
    }
    if let Some(name) = c.reject {
        sk::reject(&dir, &name).map_err(fail)?;
        println!("rejected {name}");
        return Ok(());
    }
    let (all, broken) = sk::load(&dir);
    let find = |name: &str, draft: bool| all.iter().find(|s| s.name == name && s.draft == draft);
    if let Some(name) = c.show {
        let s = find(&name, true)
            .or_else(|| find(&name, false))
            .ok_or_else(|| anyhow::anyhow!("no skill named {name}"))?;
        print!("{}", std::fs::read_to_string(s.dir.join("SKILL.md"))?);
        let mut files: Vec<_> = std::fs::read_dir(&s.dir)?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|f| f != "SKILL.md")
            .collect();
        files.sort();
        for f in files {
            println!(
                "--- {f} ---\n{}",
                std::fs::read_to_string(s.dir.join(&f))?.trim_end()
            );
        }
        return Ok(());
    }
    if let Some(name) = c.export {
        let s = find(&name, false).ok_or_else(|| anyhow::anyhow!("no skill named {name}"))?;
        let root = project_root(c.project)?;
        let out = sk::export(s, &root.join(".claude").join("skills"))?;
        println!("exported to {}", out.display());
        return Ok(());
    }
    for s in all.iter().filter(|s| !s.draft) {
        println!("{:<20} {}", s.name, s.description);
    }
    let drafts: Vec<_> = all.iter().filter(|s| s.draft).collect();
    if !drafts.is_empty() {
        println!("drafts:");
        for s in drafts {
            let by = s.author.as_deref().unwrap_or("the user");
            println!(
                "{:<20} {}  (by {by}; xmcp skills -s {} to review)",
                s.name, s.description, s.name
            );
        }
    }
    if !broken.is_empty() {
        println!("broken:");
        for b in broken {
            println!("{}: {}", b.dir.display(), b.reason);
        }
    }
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
    let cli = Cli::parse();
    if cli.daemon {
        return xmcp::daemon::run().await;
    }
    let Some(cmd) = cli.cmd else {
        use clap::CommandFactory;
        Cli::command().print_help()?;
        return Ok(());
    };
    match cmd {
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
        Cmd::Say { project, text } => say(project, text),
        Cmd::Tui { project, headless } => xmcp::tui::run(project, headless),
        // Listing is the default; `-l` names it explicitly.
        Cmd::Approvals {
            list: _,
            allow,
            deny,
            message,
        } => approvals(allow, deny, message),
        // Listing is the default; `-l` names it explicitly.
        Cmd::Skills {
            list: _,
            show,
            approve,
            reject,
            export,
            project,
        } => skills(SkillsCmd {
            show,
            approve,
            reject,
            export,
            project,
        }),
        // Listing is the only action so far; `-l` names it explicitly.
        Cmd::Agents {
            list: _,
            project,
            all,
            spawn,
            ticket,
            kill,
        } => match (spawn, kill) {
            (Some(task), _) => spawn_agent(project, task, ticket).await,
            (_, Some(handle)) => kill_agent(handle).await,
            _ => agents(project, all),
        },
    }
}
