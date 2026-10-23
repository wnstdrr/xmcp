//! Talking to the daemon, and starting it when it isn't running.

use super::proto::Request;
use super::socket_path;
use anyhow::{Context, bail};
use serde_json::Value;
use std::os::unix::process::CommandExt;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

/// Send one request; the reply's `data`, or its `error` as an error.
pub async fn call(req: &Request) -> anyhow::Result<Value> {
    let path = socket_path();
    let mut s = UnixStream::connect(&path)
        .await
        .with_context(|| format!("xmcp daemon not reachable at {}", path.display()))?;
    let mut line = serde_json::to_string(req)?;
    line.push('\n');
    s.write_all(line.as_bytes()).await?;
    let mut reply = String::new();
    BufReader::new(s).read_line(&mut reply).await?;
    let v: Value = serde_json::from_str(&reply).context("bad reply from the xmcp daemon")?;
    if v["ok"] == true {
        Ok(v["data"].clone())
    } else {
        bail!("{}", v["error"].as_str().unwrap_or("xmcp daemon error"))
    }
}

/// Start `xmcp -d` in the background unless one answers already.
pub async fn ensure_running() -> anyhow::Result<()> {
    if call(&Request::Ping).await.is_ok() {
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    std::process::Command::new(exe)
        .arg("--daemon")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .context("starting the xmcp daemon")?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if call(&Request::Ping).await.is_ok() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    bail!("the xmcp daemon didn't start within 3s")
}

/// [`call`] without an async runtime, against the socket at `sock`.
pub fn call_sync_at(sock: &std::path::Path, req: &Request) -> anyhow::Result<Value> {
    use std::io::{BufRead, Write};
    let mut s = std::os::unix::net::UnixStream::connect(sock)
        .with_context(|| format!("xmcp daemon not reachable at {}", sock.display()))?;
    s.set_read_timeout(Some(Duration::from_secs(40)))?;
    writeln!(s, "{}", serde_json::to_string(req)?)?;
    let mut reply = String::new();
    std::io::BufReader::new(s).read_line(&mut reply)?;
    let v: Value = serde_json::from_str(&reply).context("bad reply from the xmcp daemon")?;
    if v["ok"] == true {
        Ok(v["data"].clone())
    } else {
        bail!("{}", v["error"].as_str().unwrap_or("xmcp daemon error"))
    }
}

/// [`ensure_running`] without an async runtime.
pub fn ensure_running_sync(sock: &std::path::Path) -> anyhow::Result<()> {
    if call_sync_at(sock, &Request::Ping).is_ok() {
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    std::process::Command::new(exe)
        .arg("--daemon")
        .env(super::SOCK_ENV, sock)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .context("starting the xmcp daemon")?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if call_sync_at(sock, &Request::Ping).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    bail!("the xmcp daemon didn't start within 3s")
}
