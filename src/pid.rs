/// True if a process with this pid exists (we may lack permission to signal it).
pub fn pid_alive(pid: i64) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 performs only the existence/permission check.
    let r = unsafe { libc::kill(pid, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// A process's parent pid and executable basename, from `ps`.
pub fn parent_of(pid: i64) -> Option<(i64, String)> {
    let out = std::process::Command::new("ps")
        .args(["-o", "ppid=,comm=", "-p", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let line = String::from_utf8_lossy(&out.stdout);
    let (ppid, comm) = line.trim().split_once(char::is_whitespace)?;
    let comm = comm.trim();
    let base = comm.rsplit('/').next().unwrap_or(comm);
    Some((
        ppid.trim().parse().ok()?,
        base.trim_start_matches('-').to_string(),
    ))
}

const SHELLS: [&str; 5] = ["sh", "bash", "zsh", "dash", "fish"];

/// The `claude` process this one runs under: `$CLAUDE_PID`, else the nearest
/// ancestor that isn't a shell (hooks run via `sh -c`; MCP servers directly).
pub fn claude_pid() -> Option<i64> {
    if let Some(pid) = std::env::var("CLAUDE_PID")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return Some(pid);
    }
    let mut pid = std::os::unix::process::parent_id() as i64;
    for _ in 0..4 {
        let (ppid, comm) = parent_of(pid)?;
        if !SHELLS.contains(&comm.as_str()) {
            return Some(pid);
        }
        pid = ppid;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pid_alive_checks() {
        assert!(pid_alive(std::process::id() as i64));
        assert!(!pid_alive(0));
        assert!(!pid_alive(-5));
        assert!(!pid_alive(i32::MAX as i64));
        assert!(!pid_alive(i64::MAX));
    }

    #[test]
    fn parent_of_self_is_our_parent() {
        let (ppid, _comm) = parent_of(std::process::id() as i64).unwrap();
        assert_eq!(ppid, std::os::unix::process::parent_id() as i64);
        assert_eq!(parent_of(i32::MAX as i64), None);
    }
}
