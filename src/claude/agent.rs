//! Run one Claude Code process in stream-json mode: write user messages to its
//! stdin, read events from its stdout.

use super::events::{StreamEvent, parse_line, user_message};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;

/// Overrides where agents' stderr logs go (default `~/.xmcp/agents`).
pub const LOGS_ENV: &str = "XMCP_AGENT_LOGS";

/// Variables that would make the child think it is the parent's session.
const IDENTITY_ENV: [&str; 4] = [
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_PID",
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
];

pub struct SpawnOpts {
    pub claude_bin: String,
    pub cwd: PathBuf,
    /// Arguments after the binary.
    pub args: Vec<String>,
    /// Where `<pid>.log` gets the process's stderr; `None` discards it.
    pub log_dir: Option<PathBuf>,
}

pub struct AgentProc {
    child: Child,
    stdin: Option<ChildStdin>,
    log: Option<PathBuf>,
    /// The process group `claude` leads: it and everything it starts.
    pgid: Option<i32>,
}

/// `$XMCP_AGENT_LOGS`, else `~/.xmcp/agents`.
pub fn logs_dir() -> Option<PathBuf> {
    std::env::var_os(LOGS_ENV)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".xmcp").join("agents")))
}

/// Start `claude` and send it `first` as the opening user message. Events
/// arrive on the receiver, which closes when the process's stdout does.
/// The process is killed if the handle is dropped.
pub async fn spawn(
    opts: &SpawnOpts,
    first: &str,
) -> io::Result<(AgentProc, mpsc::Receiver<StreamEvent>)> {
    let mut cmd = Command::new(&opts.claude_bin);
    cmd.args(&opts.args)
        .current_dir(&opts.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(if opts.log_dir.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        // Its own process group, so stopping it stops what it started too.
        .process_group(0)
        .kill_on_drop(true);
    for k in IDENTITY_ENV {
        cmd.env_remove(k);
    }
    // Hooks prefer $XMCP_PROJECT over the cwd; the daemon's own must not leak in.
    cmd.env("XMCP_PROJECT", &opts.cwd);
    let mut child = cmd.spawn()?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stdin = child.stdin.take();
    // stderr goes to a per-process log, for "why did it die?".
    let log = opts
        .log_dir
        .clone()
        .zip(child.id())
        .map(|(d, pid)| d.join(format!("{pid}.log")));
    if let (Some(path), Some(stderr)) = (log.clone(), child.stderr.take()) {
        tokio::spawn(async move {
            let _ = tokio::fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).await;
            if let Ok(mut f) = tokio::fs::File::create(&path).await {
                let mut stderr = stderr;
                let _ = tokio::io::copy(&mut stderr, &mut f).await;
            }
        });
    }
    let (tx, rx) = mpsc::channel(256);
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(e) = parse_line(&line)
                && tx.send(e).await.is_err()
            {
                break;
            }
        }
    });
    let pgid = child.id().and_then(|p| i32::try_from(p).ok());
    let mut proc = AgentProc {
        child,
        stdin,
        log,
        pgid,
    };
    // A process that dies at once breaks the pipe; the closed event channel
    // tells the caller, with its stderr.
    let _ = proc.send(first).await;
    Ok((proc, rx))
}

impl AgentProc {
    /// Send a user message (a new turn, or queued behind the current one).
    pub async fn send(&mut self, text: &str) -> io::Result<()> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| io::Error::other("agent input is closed"))?;
        stdin.write_all(user_message(text).as_bytes()).await?;
        stdin.write_all(b"\n").await?;
        stdin.flush().await
    }

    /// Close stdin: the process finishes its turn and exits.
    pub fn close(&mut self) {
        self.stdin.take();
    }

    /// Stop `claude` and everything it started: SIGTERM to the group, SIGKILL
    /// to whatever is left a moment later.
    pub fn kill(&mut self) {
        self.signal_group(libc::SIGTERM);
        let _ = self.child.start_kill();
        if let Some(pgid) = self.pgid {
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                // SAFETY: signalling a process group we created; errors ignored.
                unsafe { libc::killpg(pgid, libc::SIGKILL) };
            });
        }
    }

    /// Stop anything `claude` left running after it exited (background shells,
    /// dev servers).
    pub fn reap_group(&self) {
        self.signal_group(libc::SIGKILL);
    }

    fn signal_group(&self, sig: i32) {
        if let Some(pgid) = self.pgid {
            // SAFETY: signalling a process group we created; errors ignored.
            unsafe { libc::killpg(pgid, sig) };
        }
    }

    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        self.child.wait().await
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    /// The last non-empty line the process wrote to stderr, if any.
    pub fn last_stderr(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.log.as_ref()?).ok()?;
        text.lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .map(String::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake() -> SpawnOpts {
        SpawnOpts {
            claude_bin: format!(
                "{}/tests/fixtures/fake_claude.py",
                env!("CARGO_MANIFEST_DIR")
            ),
            cwd: std::env::temp_dir(),
            args: vec![],
            log_dir: None,
        }
    }

    #[tokio::test]
    async fn kill_takes_the_agents_own_processes_with_it() {
        // stand-in for FAKE_MODE=bg without touching this process's env
        let mut opts = fake();
        opts.claude_bin = "/usr/bin/env".into();
        opts.args = vec![
            "FAKE_MODE=bg".into(),
            format!(
                "{}/tests/fixtures/fake_claude.py",
                env!("CARGO_MANIFEST_DIR")
            ),
        ];
        let (mut p, mut rx) = spawn(&opts, "hi").await.unwrap();
        let mut bg = None;
        while let Some(e) = rx.recv().await {
            if let StreamEvent::Assistant { text, .. } = e {
                bg = text
                    .rsplit("bg=")
                    .next()
                    .and_then(|n| n.parse::<i64>().ok());
                break;
            }
        }
        let bg = bg.expect("fake reported its background pid");
        assert!(crate::pid::pid_alive(bg));
        p.kill();
        p.wait().await.unwrap();
        for _ in 0..40 {
            if !crate::pid::pid_alive(bg) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("background process {bg} outlived its agent");
    }

    #[tokio::test]
    async fn two_turns_then_close() {
        let (mut p, mut rx) = spawn(&fake(), "hello").await.unwrap();
        let mut texts = vec![];
        while let Some(e) = rx.recv().await {
            match e {
                StreamEvent::Assistant { text, .. } => texts.push(text),
                StreamEvent::Result { .. } if texts.len() == 1 => p.send("again").await.unwrap(),
                StreamEvent::Result { .. } => p.close(),
                _ => {}
            }
        }
        assert_eq!(texts, ["echo: hello", "echo: again"]);
        assert!(p.wait().await.unwrap().success());
    }
}
