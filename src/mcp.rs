use crate::store::{
    Access, AgentStatus, CrewFilter, CrewMember, ListFilter, Store, StoreError, WriteMemory,
};
use rmcp::{
    ErrorData as McpError, Peer, RoleServer, ServerHandler, ServiceExt,
    handler::server::{common::schema_for_input, router::tool::ToolRouter},
    model::{
        CallToolResult, ContentBlock, InitializeRequestParams, InitializeResult, JsonObject,
        RequestMetaObject, ServerCapabilities, ServerConfig,
    },
    service::RequestContext,
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetArgs {
    pub id: i64,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SearchArgs {
    /// Free-text query; all words must match
    pub query: String,
    /// Max hits (default 10, max 50)
    pub limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AgentListArgs {
    /// Project root (default: this project; "all" = every project)
    pub project: Option<String>,
    /// Only agents with this status (default: running agents)
    pub status: Option<AgentStatus>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MsgSendArgs {
    /// The message
    pub body: String,
    /// Recipient handle (@abc123); omit to broadcast to every agent in this project
    pub to: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MsgInboxArgs {
    /// Only messages you haven't seen (default true)
    pub unread_only: Option<bool>,
    /// Max messages (default 20, max 100)
    pub limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LockArgs {
    /// Files to lock, relative to the project root (or absolute)
    pub paths: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LockReleaseArgs {
    /// Files to release (default: all of yours)
    pub paths: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NoArgs {}

/// What Claude Code passes its `--permission-prompt-tool`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ApproveArgs {
    pub tool_name: String,
    pub input: serde_json::Value,
    pub tool_use_id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SpawnArgs {
    /// What the new agent should do
    pub task: String,
    /// Ticket key for its commits, e.g. PREF-322 (default: yours)
    pub ticket: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SkillListArgs {
    /// Keywords; every word must match (default: all skills)
    pub query: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SkillGetArgs {
    pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SkillExportArgs {
    pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FinishArgs {
    /// What you did, for the agent that started you
    pub summary: String,
    /// Commit title; the ticket key (e.g. PREF-322) is prefixed for you
    pub commit_title: String,
    /// Up to 3 short lines; no Co-Authored-By or other trailers
    pub commit_body: Option<String>,
    /// Leave a handoff note for this agent handle
    pub handoff_to: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AgentStatusArgs {
    /// blocked, waiting or working
    pub status: AgentStatus,
    /// Why (shown to other agents and to you); give one for blocked
    pub reason: Option<String>,
}

const GLOBAL_OFF: &str =
    "agent tools need the global DB (~/.xmcp/global.db); XMCP_GLOBAL=0 turns it off";
const NO_SESSION: &str = "no Claude Code session: CLAUDE_CODE_SESSION_ID is unset and no hook has reported this claude process";

/// Input schema for a tool taking `T`.
fn schema<T: JsonSchema + 'static>() -> Arc<JsonObject> {
    schema_for_input::<T>().expect("tool input schema")
}

/// Tools take raw arguments so bad input (say, an unknown kind) is a tool
/// error the agent can read and fix, not a protocol error.
fn parse<T: DeserializeOwned>(args: JsonObject) -> Result<T, StoreError> {
    serde_json::from_value(serde_json::Value::Object(args))
        .map_err(|e| StoreError::Invalid(format!("invalid arguments: {e}")))
}

#[derive(Clone)]
pub struct XmcpServer {
    store: Arc<Mutex<Store>>,
    /// `~/.xmcp/global.db`, for agents; `None` when off or unopenable.
    global: Option<Arc<Mutex<Store>>>,
    /// Project key: the canonical project root.
    project: String,
    /// `CLAUDE_CODE_SESSION_ID` at startup.
    session: Option<String>,
    agent: Arc<OnceLock<i64>>,
    /// Starter skills are installed on the first skill tool call.
    starters: Arc<OnceLock<()>>,
    tool_router: ToolRouter<Self>,
}

/// Store results become tool results: Ok → JSON text, Err → `isError: true`.
fn to_result<T: Serialize>(r: Result<T, StoreError>) -> Result<CallToolResult, McpError> {
    Ok(match r {
        Ok(v) => CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&v).expect("tool output serializes"),
        )]),
        Err(e) => {
            if matches!(e, StoreError::Sql(_) | StoreError::Io(_)) {
                tracing::error!("{e}");
            }
            CallToolResult::error(vec![ContentBlock::text(e.to_string())])
        }
    })
}

#[tool_router(router = tool_router)]
impl XmcpServer {
    pub fn new(store: Store, global: Option<Store>, root: &Path) -> Self {
        Self {
            store: Arc::new(Mutex::new(store)),
            global: global.map(|g| Arc::new(Mutex::new(g))),
            project: crate::root::canonical(root).to_string_lossy().into_owned(),
            session: std::env::var("CLAUDE_CODE_SESSION_ID")
                .ok()
                .filter(|s| !s.is_empty()),
            agent: Arc::new(OnceLock::new()),
            starters: Arc::new(OnceLock::new()),
            tool_router: Self::tool_router() + Self::agent_router(),
        }
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap()
    }

    fn global(&self) -> Result<MutexGuard<'_, Store>, StoreError> {
        let g = self
            .global
            .as_ref()
            .ok_or_else(|| StoreError::Invalid(GLOBAL_OFF.into()))?;
        Ok(g.lock().unwrap())
    }

    /// The agent this server serves: its Claude session, or, once that has
    /// ended (`/clear`), the newest live session of the same `claude` process.
    fn me(&self) -> Result<CrewMember, StoreError> {
        let mut g = self.global()?;
        g.crew_reap()?;
        let pid = crate::pid::claude_pid();
        let own = match &self.session {
            Some(id) => match g.crew_get(id)? {
                Some(m) if !m.status.is_live() => Some(m),
                _ => return g.crew_ensure(id, &self.project, pid),
            },
            None => None,
        };
        // A pid can be reused, so only adopt a session of this project.
        if let Some(pid) = pid
            && let Some(m) = g.crew_by_claude_pid(pid)?
            && m.project == self.project
        {
            return Ok(m);
        }
        own.ok_or_else(|| StoreError::Invalid(NO_SESSION.into()))
    }

    /// Whose private memories this caller can read: its own, and those of
    /// agents that are no longer running. Without an identity, none.
    fn access(&self) -> Access {
        let Ok(me) = self.me() else {
            return Access::default();
        };
        // Every live session, not just this project's: a project key can differ
        // from the DB a memory lives in, and hiding too much is the safe side.
        let live_others = self.global().ok().and_then(|g| {
            let ids = g.crew_live_ids().ok()?;
            Some(ids.into_iter().filter(|id| id != &me.session_id).collect())
        });
        Access {
            me: Some(me.session_id),
            live_others,
        }
    }

    /// `memory_write`; a handoff note with `to` also messages its recipient,
    /// whose handle is checked before anything is stored.
    fn write_memory(&self, agent: Option<i64>, w: &WriteMemory) -> Result<i64, StoreError> {
        let Some(to) = &w.to else {
            return self.store().memory_write(agent, &self.access(), w);
        };
        let me = self.me()?;
        if self.global()?.crew_by_handle(to)?.is_none() {
            return Err(StoreError::UnknownAgent(to.trim_start_matches('@').into()));
        }
        let id = self.store().memory_write(agent, &self.access(), w)?;
        let body = format!("handoff note #{id}: {} (memory_get {id})", w.title);
        self.global()?
            .msg_send(&me.project, Some(&me.session_id), Some(to), &body)?;
        Ok(id)
    }

    fn agent_id(&self) -> Option<i64> {
        self.agent.get().copied()
    }

    /// This session's agent id, registering it on first use. Legacy clients
    /// register in `initialize`; 2026-07-28 clients skip the handshake and
    /// send their identity in each request's `_meta`.
    fn agent_for(&self, meta: &RequestMetaObject, peer: &Peer<RoleServer>) -> Option<i64> {
        if let Some(id) = self.agent_id() {
            return Some(id);
        }
        let name = meta
            .client_info()
            .or_else(|| peer.peer_info().map(|p| p.client_info.clone()))
            .map(|i| i.name)
            .unwrap_or_else(|| "agent".into());
        self.register(&name)
    }

    fn register(&self, name: &str) -> Option<i64> {
        let mut store = self.store();
        // Re-check under the lock: concurrent first requests must register once.
        if let Some(id) = self.agent_id() {
            return Some(id);
        }
        match store.register_agent(name, std::process::id()) {
            Ok(id) => {
                let _ = self.agent.set(id);
                Some(id)
            }
            Err(e) => {
                tracing::error!("registering agent: {e}");
                None
            }
        }
    }

    /// Record the disconnect for this session's agent, if it registered.
    pub fn finish(&self) {
        if let Some(id) = self.agent_id()
            && let Err(e) = self.store().disconnect_agent(id)
        {
            tracing::error!("recording disconnect: {e}");
        }
    }

    #[tool(
        description = "Create a project memory (decision, spec or note), or update one by id. Returns {\"id\": n}.",
        input_schema = schema::<WriteMemory>()
    )]
    async fn memory_write(
        &self,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
        args: JsonObject,
    ) -> Result<CallToolResult, McpError> {
        let agent = self.agent_for(&meta, &peer);
        let r = parse::<WriteMemory>(args).and_then(|w| self.write_memory(agent, &w));
        to_result(r.map(|id| serde_json::json!({ "id": id })))
    }

    #[tool(
        description = "Fetch one project memory by id, including its body.",
        input_schema = schema::<GetArgs>()
    )]
    async fn memory_get(
        &self,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
        args: JsonObject,
    ) -> Result<CallToolResult, McpError> {
        let agent = self.agent_for(&meta, &peer);
        to_result(
            parse::<GetArgs>(args)
                .and_then(|a| self.store().memory_get(agent, &self.access(), a.id)),
        )
    }

    #[tool(
        description = "List project memories newest first, without bodies. Optional kind/tag filters.",
        input_schema = schema::<ListFilter>()
    )]
    async fn memory_list(
        &self,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
        args: JsonObject,
    ) -> Result<CallToolResult, McpError> {
        let agent = self.agent_for(&meta, &peer);
        to_result(
            parse::<ListFilter>(args)
                .and_then(|f| self.store().memory_list(agent, &self.access(), &f)),
        )
    }

    #[tool(
        description = "Full-text search project memories (title, body, tags), best matches first.",
        input_schema = schema::<SearchArgs>()
    )]
    async fn memory_search(
        &self,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
        args: JsonObject,
    ) -> Result<CallToolResult, McpError> {
        let agent = self.agent_for(&meta, &peer);
        let r = parse::<SearchArgs>(args).and_then(|a| {
            self.store()
                .memory_search(agent, &self.access(), &a.query, a.limit)
        });
        to_result(r)
    }
}

#[tool_router(router = agent_router, vis = "pub(crate)")]
impl XmcpServer {
    #[tool(
        description = "List agents (Claude sessions) in this project: handle, status, reason, task. \"you\" is your own handle.",
        input_schema = schema::<AgentListArgs>()
    )]
    async fn agent_list(&self, args: JsonObject) -> Result<CallToolResult, McpError> {
        let r = parse::<AgentListArgs>(args).and_then(|a| {
            let me = self.me().ok();
            // Default to the project hooks keyed this agent by (it can differ from `-p`).
            let project = match a.project.as_deref() {
                Some("all") => None,
                Some(p) => Some(
                    crate::root::canonical(Path::new(p))
                        .to_string_lossy()
                        .into_owned(),
                ),
                None => Some(
                    me.as_ref()
                        .map_or(self.project.clone(), |m| m.project.clone()),
                ),
            };
            let you = me.map(|m| m.handle);
            let f = CrewFilter {
                project,
                status: a.status,
                all: false,
            };
            let mut g = self.global()?;
            g.crew_reap()?;
            let agents = g.crew_list(&f)?;
            Ok(serde_json::json!({ "you": you, "agents": agents }))
        });
        to_result(r)
    }

    #[tool(
        description = "Set your own status: blocked (give a reason), waiting, or working.",
        input_schema = schema::<AgentStatusArgs>()
    )]
    async fn agent_status(&self, args: JsonObject) -> Result<CallToolResult, McpError> {
        let r = parse::<AgentStatusArgs>(args).and_then(|a| {
            if !matches!(
                a.status,
                AgentStatus::Blocked | AgentStatus::Waiting | AgentStatus::Working
            ) {
                return Err(StoreError::Invalid(
                    "agents can set status to blocked, waiting or working".into(),
                ));
            }
            let me = self.me()?;
            self.global()?
                .crew_set_status(&me.session_id, a.status, a.reason.as_deref())
        });
        to_result(r)
    }

    /// `paths` relative to `me`'s project root; one outside it is an error.
    fn rel_paths(me: &CrewMember, paths: &[String]) -> Result<Vec<String>, StoreError> {
        let root = Path::new(&me.project);
        paths
            .iter()
            .map(|p| {
                crate::root::rel_path(root, root, p)
                    .ok_or_else(|| StoreError::Invalid(format!("{p} is outside the project")))
            })
            .collect()
    }

    #[tool(
        description = "Lock files before editing them another way (Bash, scripts). Edits through Edit/Write lock automatically. All or nothing; names the holder on conflict.",
        input_schema = schema::<LockArgs>()
    )]
    async fn lock_acquire(&self, args: JsonObject) -> Result<CallToolResult, McpError> {
        let r = parse::<LockArgs>(args).and_then(|a| {
            let me = self.me()?;
            let paths = Self::rel_paths(&me, &a.paths)?;
            let stale = crate::config::load_default().locks.stale_secs;
            self.global()?
                .lock_acquire(&me.project, &me.session_id, &paths, stale)
        });
        to_result(r)
    }

    #[tool(
        description = "Release your file locks (all of them if paths is omitted).",
        input_schema = schema::<LockReleaseArgs>()
    )]
    async fn lock_release(&self, args: JsonObject) -> Result<CallToolResult, McpError> {
        let r = parse::<LockReleaseArgs>(args).and_then(|a| {
            let me = self.me()?;
            let paths = a.paths.map(|p| Self::rel_paths(&me, &p)).transpose()?;
            let n = self
                .global()?
                .lock_release(&me.project, &me.session_id, paths.as_deref())?;
            Ok(serde_json::json!({ "released": n }))
        });
        to_result(r)
    }

    /// The ticket key for `me`'s commits: its own, its parent's, or the branch's.
    fn ticket_for(&self, me: &CrewMember, pattern: &str) -> Result<Option<String>, StoreError> {
        if me.ticket.is_some() {
            return Ok(me.ticket.clone());
        }
        if let Some(parent) = &me.parent
            && let Some(t) = self.global()?.crew_get(parent)?.and_then(|p| p.ticket)
        {
            return Ok(Some(t));
        }
        Ok(crate::git::current_branch(Path::new(&me.project))
            .and_then(|b| crate::git::ticket_from_branch(&b, pattern)))
    }

    #[tool(
        description = "Finish your task: commits the files you locked (locally, never pushed) as \"<TICKET> <title>\", releases your locks, reports your summary to the agent that started you, and marks you done.",
        input_schema = schema::<FinishArgs>()
    )]
    async fn agent_finish(
        &self,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
        args: JsonObject,
    ) -> Result<CallToolResult, McpError> {
        let agent = self.agent_for(&meta, &peer);
        let r = parse::<FinishArgs>(args).and_then(|a| {
            let me = self.me()?;
            if !me.status.is_live() {
                return Err(StoreError::Invalid("you have already finished".into()));
            }
            // Check the handoff recipient before anything is committed or released.
            if let Some(to) = &a.handoff_to
                && self.global()?.crew_by_handle(to)?.is_none()
            {
                return Err(StoreError::UnknownAgent(to.trim_start_matches('@').into()));
            }
            let cfg = crate::config::load_default();
            let paths: Vec<String> = self
                .global()?
                .lock_list(&me.project)?
                .into_iter()
                .filter(|l| l.holder == me.session_id)
                .map(|l| l.path)
                .collect();
            let ticket = self.ticket_for(&me, &cfg.commits.ticket_pattern)?;
            let message = crate::git::commit_message(
                ticket.as_deref(),
                &a.commit_title,
                a.commit_body.as_deref(),
                cfg.commits.subject_max,
            )
            .map_err(StoreError::Invalid)?;
            let commit = crate::git::commit_paths(Path::new(&me.project), &paths, &message)
                .map_err(|e| StoreError::Invalid(format!("git commit failed: {e}")))?;
            let released = self
                .global()?
                .lock_release(&me.project, &me.session_id, None)?;
            let mut notified = None;
            if let Some(parent) = &me.parent {
                let mut g = self.global()?;
                if let Some(p) = g.crew_get(parent)? {
                    let suffix = commit
                        .as_ref()
                        .map(|c| format!(" (commit {c})"))
                        .unwrap_or_default();
                    let body = format!("@{} finished: {}{suffix}", me.handle, a.summary);
                    g.msg_send(&me.project, Some(&me.session_id), Some(&p.handle), &body)?;
                    notified = Some(p.handle);
                }
            }
            let handoff = match &a.handoff_to {
                Some(to) => {
                    let subject = message.lines().next().unwrap_or_default().to_string();
                    let w = WriteMemory {
                        kind: crate::store::MemoryKind::Handoff,
                        title: subject,
                        body: a.summary.clone(),
                        to: Some(to.clone()),
                        ..Default::default()
                    };
                    Some(self.write_memory(agent, &w)?)
                }
                None => None,
            };
            self.global()?
                .crew_set_status(&me.session_id, AgentStatus::Done, None)?;
            Ok(serde_json::json!({
                "commit": commit,
                "message": message,
                "released": released,
                "notified": notified,
                "handoff": handoff,
            }))
        });
        to_result(r)
    }

    /// The skills directory and settings, installing the starter skills once.
    fn skills_env(&self) -> (std::path::PathBuf, crate::config::Config) {
        let cfg = crate::config::load_default();
        let dir = crate::skills::skills_dir(&cfg);
        self.starters.get_or_init(|| {
            if let Err(e) = crate::skills::ensure_starters(&dir) {
                tracing::warn!("installing starter skills in {}: {e}", dir.display());
            }
        });
        (dir, cfg)
    }

    fn approved_skill(dir: &Path, name: &str) -> Result<crate::skills::Skill, StoreError> {
        crate::skills::load(dir)
            .0
            .into_iter()
            .find(|s| !s.draft && s.name == name)
            .ok_or_else(|| StoreError::Invalid(format!("no skill named {name}")))
    }

    #[tool(
        description = "Find skills (shared, reusable instructions and scripts) by keyword. Check here before doing a repeatable task by hand.",
        input_schema = schema::<SkillListArgs>()
    )]
    async fn skill_list(&self, args: JsonObject) -> Result<CallToolResult, McpError> {
        let r = parse::<SkillListArgs>(args).map(|a| {
            let (dir, _) = self.skills_env();
            let (skills, _) = crate::skills::load(&dir);
            crate::skills::search(&skills, a.query.as_deref())
                .into_iter()
                .map(|s| serde_json::json!({ "name": s.name, "description": s.description }))
                .collect::<Vec<_>>()
        });
        to_result(r)
    }

    #[tool(
        description = "Get a skill's instructions and the command to run its script (run it yourself with Bash).",
        input_schema = schema::<SkillGetArgs>()
    )]
    async fn skill_get(&self, args: JsonObject) -> Result<CallToolResult, McpError> {
        let r = parse::<SkillGetArgs>(args).and_then(|a| {
            let (dir, cfg) = self.skills_env();
            let s = Self::approved_skill(&dir, &a.name)?;
            let run = crate::skills::run_command(&s, &cfg.skills.interpreters)
                .map_err(StoreError::Invalid)?;
            Ok(serde_json::json!({
                "name": s.name,
                "description": s.description,
                "instructions": s.instructions,
                "run": run,
                "args": s.args,
            }))
        });
        to_result(r)
    }

    #[tool(
        description = "Draft a new skill (instructions, optional script) when none fits. It can't be used until the user approves it: tell them to run the approve command in the result.",
        input_schema = schema::<crate::skills::NewSkill>()
    )]
    async fn skill_write(&self, args: JsonObject) -> Result<CallToolResult, McpError> {
        let r = parse::<crate::skills::NewSkill>(args).and_then(|new| {
            let (dir, cfg) = self.skills_env();
            let author = self.me().ok().map(|m| format!("@{}", m.handle));
            let s =
                crate::skills::write_draft(&dir, &new, author.as_deref(), &cfg.skills.interpreters)
                    .map_err(StoreError::Invalid)?;
            let test_with = crate::skills::run_command(&s, &cfg.skills.interpreters)
                .ok()
                .flatten();
            Ok(serde_json::json!({
                "name": s.name,
                "status": "draft",
                "test_with": test_with,
                "approve": format!("xmcp skills -a {}", s.name),
            }))
        });
        to_result(r)
    }

    #[tool(
        description = "Copy an approved skill into a project's .claude/skills so Claude Code loads it natively. Only when the user asks for it.",
        input_schema = schema::<SkillExportArgs>()
    )]
    async fn skill_export(&self, args: JsonObject) -> Result<CallToolResult, McpError> {
        let r = parse::<SkillExportArgs>(args).and_then(|a| {
            let (dir, _) = self.skills_env();
            let s = Self::approved_skill(&dir, &a.name)?;
            // Always this project's .claude/skills, never a path an agent picks.
            let project = self.me().map_or(self.project.clone(), |m| m.project);
            let dest = Path::new(&project).join(".claude").join("skills");
            let out = crate::skills::export(&s, &dest)?;
            Ok(serde_json::json!({ "exported_to": out }))
        });
        to_result(r)
    }

    #[tool(
        description = "Permission prompts for agents xmcp started; the user answers them with xmcp approvals.",
        input_schema = schema::<ApproveArgs>()
    )]
    async fn approve(&self, args: JsonObject) -> Result<CallToolResult, McpError> {
        let r = async {
            let a = parse::<ApproveArgs>(args)?;
            let me = self.me()?;
            let timeout = crate::config::load_default().approval.timeout_secs;
            let id = {
                let mut g = self.global()?;
                let id = g.approval_request(&me.session_id, &a.tool_name, &a.input)?;
                let why = format!("{} waits for xmcp approvals -a {id}", a.tool_name);
                g.crew_set_status(&me.session_id, AgentStatus::NeedsApproval, Some(&why))?;
                id
            };
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout);
            let decision = loop {
                let status = self
                    .global()?
                    .approval_get(id)?
                    .map(|x| (x.status, x.reason));
                match status {
                    Some((s, reason)) if s != "pending" => break Some((s == "allowed", reason)),
                    _ if std::time::Instant::now() >= deadline => break None,
                    _ => tokio::time::sleep(std::time::Duration::from_millis(250)).await,
                }
            };
            // An answer that lands just as the time runs out still counts.
            let decision = match decision {
                Some(d) => Some(d),
                None if self.global()?.approval_expire(id).is_ok() => None,
                None => self
                    .global()?
                    .approval_get(id)?
                    .map(|x| (x.status == "allowed", x.reason)),
            };
            let reply = match decision {
                Some((true, _)) => {
                    serde_json::json!({ "behavior": "allow", "updatedInput": a.input })
                }
                Some((false, reason)) => serde_json::json!({
                    "behavior": "deny",
                    "message": match reason {
                        Some(r) => format!("denied by the user: {r}"),
                        None => "denied by the user".to_string(),
                    },
                }),
                None => serde_json::json!({
                    "behavior": "deny",
                    "message": format!("no answer from the user in {timeout}s"),
                }),
            };
            self.global()?
                .crew_set_status(&me.session_id, AgentStatus::Working, None)?;
            Ok::<_, StoreError>(reply.to_string())
        }
        .await;
        Ok(match r {
            Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
            Err(e) => CallToolResult::error(vec![ContentBlock::text(e.to_string())]),
        })
    }

    #[tool(
        description = "Start another agent on a task in this project. It reports back to you with a message when it finishes (agent_finish). Limited by agents.max_running and agents.max_depth.",
        input_schema = schema::<SpawnArgs>()
    )]
    async fn agent_spawn(&self, args: JsonObject) -> Result<CallToolResult, McpError> {
        use crate::daemon::{client, proto::Request};
        let r = async {
            let a = parse::<SpawnArgs>(args)?;
            let me = self.me()?;
            let daemon = |e: anyhow::Error| StoreError::Invalid(format!("{e:#}"));
            client::ensure_running().await.map_err(daemon)?;
            let v = client::call(&Request::Spawn {
                project: me.project.clone(),
                task: a.task,
                parent: Some(me.session_id.clone()),
                ticket: a.ticket.or(me.ticket),
            })
            .await
            .map_err(daemon)?;
            Ok(serde_json::json!({ "handle": v["handle"] }))
        }
        .await;
        to_result(r)
    }

    #[tool(
        description = "Files locked in this project and who holds them.",
        input_schema = schema::<NoArgs>()
    )]
    async fn lock_list(&self, args: JsonObject) -> Result<CallToolResult, McpError> {
        let r = parse::<NoArgs>(args).and_then(|_| {
            let project = self.me().map_or(self.project.clone(), |m| m.project);
            self.global()?.lock_list(&project)
        });
        to_result(r)
    }

    #[tool(
        description = "Message agents: omit \"to\" to broadcast to every agent in this project, or give a handle (@abc123) for one agent. They see it on their next turn.",
        input_schema = schema::<MsgSendArgs>()
    )]
    async fn msg_send(&self, args: JsonObject) -> Result<CallToolResult, McpError> {
        let r = parse::<MsgSendArgs>(args).and_then(|a| {
            let me = self.me()?;
            self.global()?
                .msg_send(&me.project, Some(&me.session_id), a.to.as_deref(), &a.body)
        });
        to_result(r)
    }

    #[tool(
        description = "Your messages (direct and project broadcasts), oldest first; returned messages are marked read.",
        input_schema = schema::<MsgInboxArgs>()
    )]
    async fn msg_inbox(&self, args: JsonObject) -> Result<CallToolResult, McpError> {
        let r = parse::<MsgInboxArgs>(args).and_then(|a| {
            let me = self.me()?;
            let limit = a.limit.unwrap_or(20).clamp(1, 100);
            let mut g = self.global()?;
            let msgs = if a.unread_only.unwrap_or(true) {
                g.msg_unread(&me.session_id, limit)?
            } else {
                g.msg_recent(&me.session_id, limit)?
            };
            let ids: Vec<i64> = msgs.iter().map(|m| m.id).collect();
            g.msg_mark_read(&me.session_id, &ids)?;
            Ok(msgs)
        });
        to_result(r)
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for XmcpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions("Shared project memory and messaging for agents working on this repo. Record decisions, specs and notes with memory_write; check memory_search before starting work. Talk to other agents with msg_send; agent_list shows who is here.")
    }

    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<InitializeResult, McpError> {
        self.register(&request.client_info.name);
        context.peer.set_peer_info(request.clone());
        self.negotiate_initialize(&request)
    }
}

/// Run the stdio server until the client hangs up or we get SIGINT/SIGTERM/SIGHUP.
/// The agent's disconnect is recorded on every exit path.
pub async fn serve(root: &Path) -> anyhow::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let global = crate::root::global_db_from_env().and_then(|p| {
        Store::open_path(&p)
            .inspect_err(|e| tracing::warn!("global DB {}: {e}", p.display()))
            .ok()
    });
    let server = XmcpServer::new(Store::open(root)?, global, root);
    let handle = server.clone();
    let (mut term, mut hup) = (
        signal(SignalKind::terminate())?,
        signal(SignalKind::hangup())?,
    );
    let result = async {
        let service = server.serve(rmcp::transport::stdio()).await?;
        tokio::select! {
            r = service.waiting() => { r?; }
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
            _ = hup.recv() => {}
        }
        anyhow::Ok(())
    }
    .await;
    handle.finish();
    result
}
