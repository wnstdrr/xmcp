//! `xmcp -d`: one per user. Owns the agents xmcp starts, answers requests on a
//! Unix socket, and exits once it has had nothing to do for a while.

mod agents;
pub mod client;
pub mod proto;

use crate::config::Config;
use proto::Request;
use serde_json::{Value, json};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Mutex;

/// Overrides the daemon socket (default `~/.xmcp/daemon.sock`).
pub const SOCK_ENV: &str = "XMCP_DAEMON_SOCK";

/// `$XMCP_DAEMON_SOCK`, else `~/.xmcp/daemon.sock`.
pub fn socket_path() -> PathBuf {
    std::env::var_os(SOCK_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default();
            home.join(".xmcp").join("daemon.sock")
        })
}

struct Daemon {
    cfg: Config,
    last_activity: Instant,
    /// Running agents by session id.
    children: std::collections::HashMap<String, agents::Running>,
    /// Spawns past the cap check that haven't started yet.
    starting: usize,
    shutting_down: bool,
}

type Shared = Arc<Mutex<Daemon>>;

/// Run the daemon until it is idle for `daemon.idle_exit_secs` or signalled.
/// If another daemon holds the pidfile, say so and return.
pub async fn run() -> anyhow::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let sock = socket_path();
    if let Some(dir) = sock.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let pid_path = sock.with_file_name("daemon.pid");
    let pidfile = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&pid_path)?;
    // SAFETY: flock on an open fd; held until the process exits.
    if unsafe { libc::flock(pidfile.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let pid = std::fs::read_to_string(&pid_path).unwrap_or_default();
        println!("daemon already running (pid {})", pid.trim());
        return Ok(());
    }
    pidfile.set_len(0)?;
    std::fs::write(&pid_path, std::process::id().to_string())?;
    agents::end_orphans();
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock)?;
    let shared: Shared = Arc::new(Mutex::new(Daemon {
        cfg: crate::config::load_default(),
        last_activity: Instant::now(),
        children: Default::default(),
        starting: 0,
        shutting_down: false,
    }));
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let (mut term, mut int, mut hup) = (
        signal(SignalKind::terminate())?,
        signal(SignalKind::interrupt())?,
        signal(SignalKind::hangup())?,
    );
    loop {
        tokio::select! {
            conn = listener.accept() => {
                if let Ok((stream, _)) = conn {
                    tokio::spawn(serve_conn(shared.clone(), stream));
                }
            }
            _ = tick.tick() => {
                agents::close_finished(&shared).await;
                agents::wake_idle(&shared).await;
                if idle_long_enough(&shared).await {
                    break;
                }
            }
            _ = term.recv() => break,
            _ = int.recv() => break,
            _ = hup.recv() => break,
        }
    }
    agents::shutdown(&shared).await;
    let _ = std::fs::remove_file(&sock);
    let _ = std::fs::remove_file(&pid_path);
    drop(pidfile);
    Ok(())
}

/// No agents, none starting, and no requests for `idle_exit_secs`.
async fn idle_long_enough(shared: &Shared) -> bool {
    let d = shared.lock().await;
    d.children.is_empty()
        && d.starting == 0
        && d.last_activity.elapsed() >= Duration::from_secs(d.cfg.daemon.idle_exit_secs)
}

async fn serve_conn(shared: Shared, stream: UnixStream) {
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    if BufReader::new(read).read_line(&mut line).await.is_err() {
        return;
    }
    let reply = match serde_json::from_str::<Request>(&line) {
        Ok(req) => dispatch(&shared, req).await,
        Err(e) => proto::err(format!("bad request: {e}")),
    };
    let mut out = reply.to_string();
    out.push('\n');
    let _ = write.write_all(out.as_bytes()).await;
}

async fn dispatch(shared: &Shared, req: Request) -> Value {
    shared.lock().await.last_activity = Instant::now();
    let r = match req {
        Request::Ping => Ok(json!({ "pid": std::process::id() })),
        Request::Spawn {
            project,
            task,
            parent,
            ticket,
        } => agents::spawn(shared, project, task, parent, ticket).await,
        Request::Send { handle, text } => agents::send(shared, &handle, &text).await,
        Request::Kill { handle } => agents::kill(shared, &handle).await,
        Request::List => agents::list(shared).await,
    };
    // A long spawn shouldn't count as idle time.
    shared.lock().await.last_activity = Instant::now();
    match r {
        Ok(v) => proto::ok(v),
        Err(e) => proto::err(e),
    }
}
