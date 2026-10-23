//! What the dashboard shows, read fresh from the global DB and the skills
//! directory: agents with their recent conversation, the feed, and what needs you.

use crate::skills::Skill;
use crate::store::{AgentStatus, Approval, CrewFilter, CrewMember, Message, SessionKind, Store};
use std::path::Path;

/// Agents that ended longer ago than this drop out of the stack.
const ENDED_SHOWN_SECS: u64 = 300;

#[derive(Debug, Clone, PartialEq)]
pub enum Who {
    /// Your prompt, or a message to the agent.
    You,
    Tool,
    /// The agent's reply.
    Agent,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub ts: String,
    pub who: Who,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub member: CrewMember,
    pub lines: Vec<Line>,
    pub ctx_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Need {
    Approval(Approval),
    Draft(Skill),
}

impl Need {
    /// What identifies it across snapshots.
    pub fn key(&self) -> String {
        match self {
            Need::Approval(a) => format!("approval {}", a.id),
            Need::Draft(s) => format!("draft {}", s.name),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    pub cards: Vec<Card>,
    pub feed: Vec<Message>,
    pub needs: Vec<Need>,
    /// No DB yet, or no agent at all.
    pub waiting: bool,
}

/// Stack order: what's happening first, then what needs you, then the rest.
fn group(s: AgentStatus) -> u8 {
    match s {
        AgentStatus::Working | AgentStatus::Starting => 0,
        AgentStatus::NeedsApproval => 1,
        AgentStatus::Blocked => 2,
        AgentStatus::Waiting => 3,
        AgentStatus::Idle => 4,
        AgentStatus::Done | AgentStatus::Failed | AgentStatus::Ended => 5,
    }
}

/// Recent conversation of one agent: hook observations merged with its
/// stream (for agents xmcp started), oldest first, at most `limit`.
fn lines(g: &Store, m: &CrewMember, limit: u32) -> Vec<Line> {
    let session = m.session_id.as_str();
    let mut out: Vec<Line> = vec![];
    // An agent xmcp started has its whole stream; its hooks would repeat it.
    let hooks = if m.spawned {
        vec![]
    } else {
        g.session_events_for(session, limit).unwrap_or_default()
    };
    for e in hooks {
        let who = match e.kind {
            Some(SessionKind::Prompt) => Who::You,
            Some(SessionKind::Tool) => Who::Tool,
            Some(SessionKind::Stop) if e.text.is_some() => Who::Agent,
            _ => continue,
        };
        out.push(Line {
            ts: e.ts,
            who,
            text: e.text.unwrap_or_default(),
        });
    }
    for (_, ts, _, kind, text) in g.agent_events_for(session, limit).unwrap_or_default() {
        let text = text.unwrap_or_default();
        let who = match kind.as_str() {
            "you" => Who::You,
            "tool" => Who::Tool,
            "assistant" | "result" if !text.trim().is_empty() => Who::Agent,
            _ => continue,
        };
        out.push(Line { ts, who, text });
    }
    out.sort_by(|a, b| a.ts.cmp(&b.ts));
    // A turn's result usually repeats its last reply.
    out.dedup_by(|b, a| a.who == Who::Agent && b.who == Who::Agent && a.text == b.text);
    let skip = out.len().saturating_sub(limit as usize);
    out.drain(..skip);
    out
}

/// Everything the dashboard shows, now. A missing DB is an empty, waiting
/// snapshot (it is never created here); a DB that can't be read right now is
/// `None`, so the caller keeps what it last showed.
pub fn snapshot(
    db: Option<&Path>,
    skills_dir: &Path,
    project: Option<&str>,
    card_lines: u32,
) -> Option<Snapshot> {
    let waiting = Snapshot {
        waiting: true,
        ..Default::default()
    };
    let Some(db) = db.filter(|p| p.exists()) else {
        return Some(waiting);
    };
    let g = Store::open_readonly(db).ok()?;
    let cutoff = g.ts_ago(ENDED_SHOWN_SECS).ok()?;
    let crew = g
        .crew_list(&CrewFilter {
            project: project.map(String::from),
            all: true,
            ..Default::default()
        })
        .ok()?;
    let mut members: Vec<CrewMember> = crew
        .into_iter()
        .filter(|m| {
            m.status.is_live() || m.ended_at.as_deref().unwrap_or(&m.last_seen) >= cutoff.as_str()
        })
        .collect();
    members.sort_by(|a, b| {
        group(a.status)
            .cmp(&group(b.status))
            .then_with(|| b.last_seen.cmp(&a.last_seen))
    });
    let cards: Vec<Card> = members
        .into_iter()
        .map(|m| Card {
            lines: lines(&g, &m, card_lines),
            member: m,
            ctx_tokens: None,
        })
        .collect();
    let mut needs: Vec<Need> = g
        .approvals_pending()
        .unwrap_or_default()
        .into_iter()
        .filter(|a| project.is_none() || cards.iter().any(|c| c.member.session_id == a.session_id))
        .map(Need::Approval)
        .collect();
    needs.extend(
        crate::skills::load(skills_dir)
            .0
            .into_iter()
            .filter(|s| s.draft)
            .map(Need::Draft),
    );
    Some(Snapshot {
        waiting: cards.is_empty(),
        feed: g.msg_feed(project, 200).unwrap_or_default(),
        cards,
        needs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{AgentStatus, SessionKind, SessionUpdate, Store};

    fn up(sid: &str, kind: SessionKind, text: Option<&str>) -> SessionUpdate {
        SessionUpdate {
            session_id: sid.into(),
            project: "/r/p".into(),
            kind,
            text: text.map(String::from),
            created: None,
            root: Some("/r/p".into()),
            claude_pid: None,
        }
    }

    /// aaaaaa11: hand-started (hook prompt, then a stop with a reply);
    /// bbbbbb11: spawned, with stream lines.
    fn seeded() -> (tempfile::TempDir, std::path::PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("global.db");
        let mut s = Store::open_path(&db).unwrap();
        s.record_session_event(&up("aaaaaa11", SessionKind::Prompt, Some("fix auth")))
            .unwrap();
        s.crew_ensure("bbbbbb11", "/r/p", None).unwrap();
        s.agent_event("bbbbbb11", "you", "add health").unwrap();
        s.agent_event("bbbbbb11", "tool", "Edit src/health.rs")
            .unwrap();
        s.agent_event("bbbbbb11", "assistant", "Added /health.")
            .unwrap();
        s.agent_event("bbbbbb11", "result", "Added /health.")
            .unwrap();
        s.record_session_event(&up("aaaaaa11", SessionKind::Stop, Some("done: fixed")))
            .unwrap();
        (d, db)
    }

    #[test]
    fn missing_db_is_an_empty_snapshot() {
        let d = tempfile::tempdir().unwrap();
        let s = snapshot(Some(&d.path().join("nope.db")), d.path(), None, 8).unwrap();
        assert!(s.waiting && s.cards.is_empty() && s.needs.is_empty());
        assert!(!d.path().join("nope.db").exists(), "never creates the DB");
        assert!(snapshot(None, d.path(), None, 8).unwrap().waiting);
    }

    #[test]
    fn cards_merge_hook_and_stream_lines_in_order() {
        let (d, db) = seeded();
        let s = snapshot(Some(&db), d.path(), None, 8).unwrap();
        let a = s
            .cards
            .iter()
            .find(|c| c.member.handle == "aaaaaa")
            .unwrap();
        assert_eq!(
            a.lines
                .iter()
                .map(|l| (&l.who, l.text.as_str()))
                .collect::<Vec<_>>(),
            [(&Who::You, "fix auth"), (&Who::Agent, "done: fixed")]
        );
        let b = s
            .cards
            .iter()
            .find(|c| c.member.handle == "bbbbbb")
            .unwrap();
        assert_eq!(
            b.lines.iter().map(|l| &l.who).collect::<Vec<_>>(),
            [&Who::You, &Who::Tool, &Who::Agent] // the result repeating the reply is dropped
        );
        assert!(!s.waiting);
    }

    #[test]
    fn spawned_agents_show_their_stream_once() {
        let (d, db) = seeded();
        {
            // hooks fire for spawned agents too
            let mut s = Store::open_path(&db).unwrap();
            s.crew_mark_spawned("bbbbbb11", None, None).unwrap();
            s.record_session_event(&up("bbbbbb11", SessionKind::Prompt, Some("add health")))
                .unwrap();
            s.record_session_event(&up(
                "bbbbbb11",
                SessionKind::Tool,
                Some("Edit src/health.rs"),
            ))
            .unwrap();
        }
        let s = snapshot(Some(&db), d.path(), None, 8).unwrap();
        let b = s
            .cards
            .iter()
            .find(|c| c.member.handle == "bbbbbb")
            .unwrap();
        assert_eq!(b.lines.len(), 3, "{:?}", b.lines);
    }

    #[test]
    fn reads_while_someone_holds_the_write_lock_and_bad_db_keeps_the_last() {
        let (d, db) = seeded();
        let locker = rusqlite::Connection::open(&db).unwrap();
        locker.execute_batch("BEGIN IMMEDIATE").unwrap();
        let t = std::time::Instant::now();
        let s = snapshot(Some(&db), d.path(), None, 8).expect("a read never waits for writers");
        assert!(
            t.elapsed() < std::time::Duration::from_millis(500),
            "{:?}",
            t.elapsed()
        );
        assert_eq!(s.cards.len(), 2);
        locker.execute_batch("ROLLBACK").unwrap();
        let bad = d.path().join("bad.db");
        std::fs::write(&bad, "not a database at all, just text").unwrap();
        assert_eq!(snapshot(Some(&bad), d.path(), None, 8), None);
    }

    #[test]
    fn ordering_needs_and_ended_cutoff() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("global.db");
        let mut s = Store::open_path(&db).unwrap();
        for (sid, st) in [
            ("idle1111", AgentStatus::Idle),
            ("work1111", AgentStatus::Working),
            ("gone1111", AgentStatus::Ended),
            ("just1111", AgentStatus::Ended),
        ] {
            s.crew_ensure(sid, "/r/p", None).unwrap();
            s.crew_set_status(sid, st, None).unwrap();
        }
        s.conn
            .execute(
                "UPDATE crew SET ended_at = '2000-01-01T00:00:00.000Z', last_seen = '2000-01-01T00:00:00.000Z'
                 WHERE session_id = 'gone1111'",
                [],
            )
            .unwrap();
        s.approval_request("work1111", "Write", &serde_json::json!({"file_path": "a"}))
            .unwrap();
        let skills = d.path().join("skills");
        crate::skills::write_draft(
            &skills,
            &crate::skills::NewSkill {
                name: "greet".into(),
                description: "say hi".into(),
                instructions: "go".into(),
                ..Default::default()
            },
            Some("@work11"),
            &["bash".into()],
        )
        .unwrap();
        let snap = snapshot(Some(&db), &skills, None, 8).unwrap();
        assert_eq!(
            snap.cards
                .iter()
                .map(|c| c.member.status.as_str())
                .collect::<Vec<_>>(),
            ["working", "idle", "ended"] // gone1111 ended long ago: dropped
        );
        assert!(matches!(snap.needs[0], Need::Approval(_)));
        assert!(matches!(&snap.needs[1], Need::Draft(s) if s.name == "greet"));
        // a project filter
        assert!(
            snapshot(Some(&db), &skills, Some("/r/q"), 8)
                .unwrap()
                .cards
                .is_empty()
        );
    }
}
