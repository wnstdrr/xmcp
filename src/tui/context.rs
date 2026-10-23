//! Context-window usage per session, read from Claude Code's transcripts
//! (`<projects>/<dir>/<session_id>.jsonl`). Only the `usage` numbers of the
//! latest main-conversation assistant entry are used: context = input +
//! cache-creation + cache-read tokens of the newest request.

use serde_json::Value;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How much of a transcript's end the first read covers.
const FIRST_READ: u64 = 4 * 1024 * 1024;
/// How long to wait before looking again for a transcript that wasn't found.
const RELOOK: Duration = Duration::from_secs(10);

/// Context tokens of a transcript line, if it's a main-conversation
/// assistant entry with usage.
pub fn line_context(line: &str) -> Option<u64> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v["type"] != "assistant" || v["isSidechain"] == true {
        return None;
    }
    let usage = v["message"]["usage"].as_object()?;
    let n = |k: &str| usage.get(k).and_then(Value::as_u64).unwrap_or(0);
    Some(n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens"))
}

/// `850`, `12k`, `471k`, `1.2M`.
pub fn format_tokens(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{}k", n / 1_000),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

/// The transcripts directory: `$CLAUDE_CONFIG_DIR/projects`, else
/// `~/.claude/projects`.
pub fn projects_dir() -> Option<PathBuf> {
    let config = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".claude")))?;
    Some(config.join("projects"))
}

#[derive(Default)]
struct Tracked {
    path: Option<PathBuf>,
    /// Bytes consumed so far.
    offset: u64,
    /// Bytes after the last newline, waiting for the rest of their line.
    partial: Vec<u8>,
    /// The first read started mid-file: its first line is a fragment.
    skip_first: bool,
    tokens: Option<u64>,
    looked: Option<Instant>,
}

/// How much to read and how often to look for transcripts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    /// How much of a transcript's end the first read covers.
    pub first_read: u64,
    /// How long to wait before looking again for a missing transcript.
    pub relook: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            first_read: FIRST_READ,
            relook: RELOOK,
        }
    }
}

/// Follows transcripts incrementally, one per session.
pub struct ContextWatch {
    base: PathBuf,
    sessions: HashMap<String, Tracked>,
    limits: Limits,
}

impl ContextWatch {
    pub fn new(base: PathBuf) -> Self {
        ContextWatch {
            base,
            sessions: HashMap::new(),
            limits: Limits::default(),
        }
    }

    /// Applies to transcripts found from now on (and to the relook wait).
    pub fn set_limits(&mut self, limits: Limits) {
        self.limits = limits;
    }

    /// Read whatever the session's transcript gained and return its latest
    /// context size (`None` until a transcript with usage is found).
    pub fn refresh(&mut self, session: &str) -> Option<u64> {
        let t = self.sessions.entry(session.to_string()).or_default();
        if t.path.is_none() {
            if t.looked.is_some_and(|l| l.elapsed() < self.limits.relook) {
                return t.tokens;
            }
            t.looked = Some(Instant::now());
            let path = find(&self.base, session)?;
            let len = std::fs::metadata(&path).map_or(0, |m| m.len());
            if len > self.limits.first_read {
                t.offset = len - self.limits.first_read;
                t.skip_first = true;
            }
            t.path = Some(path);
        }
        let path = t.path.clone().expect("set above");
        let _ = read_new(&path, t);
        t.tokens
    }

    /// The last known context size, without reading.
    pub fn get(&self, session: &str) -> Option<u64> {
        self.sessions.get(session).and_then(|t| t.tokens)
    }

    /// Stop following a session (it ended).
    pub fn forget(&mut self, session: &str) {
        self.sessions.remove(session);
    }
}

/// `<base>/<any dir>/<session>.jsonl`.
fn find(base: &Path, session: &str) -> Option<PathBuf> {
    let file = format!("{session}.jsonl");
    std::fs::read_dir(base)
        .ok()?
        .flatten()
        .map(|d| d.path().join(&file))
        .find(|p| p.is_file())
}

/// Consume the bytes appended since the last read, updating `t.tokens`.
fn read_new(path: &Path, t: &mut Tracked) -> std::io::Result<()> {
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    if len < t.offset {
        // Rewritten from scratch: start over.
        *t = Tracked {
            path: t.path.take(),
            looked: t.looked,
            ..Tracked::default()
        };
    }
    f.seek(SeekFrom::Start(t.offset))?;
    let mut buf = std::mem::take(&mut t.partial);
    let n = f.read_to_end(&mut buf)?;
    t.offset += n as u64;
    let mut lines: Vec<&[u8]> = buf.split(|&b| b == b'\n').collect();
    let rest = lines.pop().unwrap_or_default().to_vec();
    if std::mem::take(&mut t.skip_first) && !lines.is_empty() {
        lines.remove(0);
    }
    for line in lines {
        // Cheap filter first: most lines aren't assistant usage entries.
        if line.windows(7).any(|w| w == b"\"usage\"")
            && let Some(c) = line_context(&String::from_utf8_lossy(line))
        {
            t.tokens = Some(c);
        }
    }
    t.partial = rest;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn assistant(input: u64, created: u64, read: u64, sidechain: bool) -> String {
        format!(
            r#"{{"type":"assistant","isSidechain":{sidechain},"message":{{"model":"m","usage":{{"input_tokens":{input},"cache_creation_input_tokens":{created},"cache_read_input_tokens":{read},"output_tokens":9}}}}}}"#
        )
    }

    fn transcript(base: &Path, session: &str) -> PathBuf {
        let dir = base.join("-Users-me-proj");
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(format!("{session}.jsonl"))
    }

    fn append(path: &Path, text: &str) {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    #[test]
    fn line_context_sums_the_request_inputs() {
        assert_eq!(
            line_context(&assistant(2, 1_576, 468_685, false)),
            Some(470_263)
        );
        assert_eq!(line_context(&assistant(2, 0, 10, true)), None, "sidechain");
        assert_eq!(line_context(r#"{"type":"user","message":{}}"#), None);
        assert_eq!(line_context(r#"{"type":"assistant","message":{}}"#), None);
        assert_eq!(line_context("not json"), None);
    }

    #[test]
    fn tokens_format_compactly() {
        assert_eq!(format_tokens(850), "850");
        assert_eq!(format_tokens(12_400), "12k");
        assert_eq!(format_tokens(471_459), "471k");
        assert_eq!(format_tokens(1_234_567), "1.2M");
    }

    #[test]
    fn follows_a_transcript_incrementally() {
        let dir = tempfile::tempdir().unwrap();
        let path = transcript(dir.path(), "s-1");
        let mut w = ContextWatch::new(dir.path().to_path_buf());
        assert_eq!(w.refresh("s-1"), None, "no file yet");
        append(
            &path,
            &format!(
                "{}\n{}\n",
                assistant(1, 0, 100, false),
                assistant(1, 0, 900, true)
            ),
        );
        // Not found a moment ago: the watcher waits before looking again.
        assert_eq!(w.refresh("s-1"), None);
        let mut w = ContextWatch::new(dir.path().to_path_buf());
        assert_eq!(w.refresh("s-1"), Some(101), "sidechain lines don't count");
        // Half a line: nothing new until it's complete.
        let next = assistant(5, 5, 5_000, false);
        let (a, b) = next.split_at(30);
        append(&path, a);
        assert_eq!(w.refresh("s-1"), Some(101));
        append(&path, &format!("{b}\n"));
        assert_eq!(w.refresh("s-1"), Some(5_010));
        assert_eq!(w.get("s-1"), Some(5_010));
        w.forget("s-1");
        assert_eq!(w.get("s-1"), None);
        assert_eq!(w.get("other"), None);
    }

    #[test]
    fn first_read_only_covers_the_end_of_big_transcripts() {
        let dir = tempfile::tempdir().unwrap();
        let path = transcript(dir.path(), "big");
        let filler = format!("{{\"type\":\"user\",\"pad\":\"{}\"}}\n", "x".repeat(1_000));
        let mut text = assistant(1, 1, 1, false) + "\n";
        while (text.len() as u64) < FIRST_READ + 10_000 {
            text.push_str(&filler);
        }
        text.push_str(&(assistant(7, 0, 0, false) + "\n"));
        append(&path, &text);
        let mut w = ContextWatch::new(dir.path().to_path_buf());
        assert_eq!(w.refresh("big"), Some(7));
    }
}
