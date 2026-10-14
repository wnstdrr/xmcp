use crate::mirror::Mirror;
use crate::store::{ListFilter, Store, StoreError, WriteMemory};
use rmcp::{
    ErrorData as McpError, Peer, RoleServer, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{
        CallToolResult, ContentBlock, InitializeRequestParams, InitializeResult, RequestMetaObject,
        ServerCapabilities, ServerConfig,
    },
    service::RequestContext,
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WriteArgs {
    /// One of: decision, spec, note
    pub kind: String,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Existing memory id to update; omit to create a new entry
    pub id: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetArgs {
    pub id: i64,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ListArgs {
    /// Filter by kind: decision, spec, note
    pub kind: Option<String>,
    /// Only entries carrying this exact tag
    pub tag: Option<String>,
    /// Max entries (default 20, max 200)
    pub limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SearchArgs {
    /// Free-text query; all words must match
    pub query: String,
    /// Max hits (default 10, max 50)
    pub limit: Option<u32>,
}

#[derive(Clone)]
pub struct XmcpServer {
    store: Arc<Mutex<Store>>,
    mirror: Option<Arc<Mirror>>,
    agent: Arc<OnceLock<i64>>,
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
    pub fn new(store: Store) -> Self {
        Self {
            store: Arc::new(Mutex::new(store)),
            mirror: None,
            agent: Arc::new(OnceLock::new()),
            tool_router: Self::tool_router(),
        }
    }

    /// Also copy this session's activity into the global DB.
    pub fn with_mirror(mut self, mirror: Option<Mirror>) -> Self {
        self.mirror = mirror.map(Arc::new);
        self
    }

    /// Run a store operation; on success copy the event it logged to the mirror.
    fn run<T>(
        &self,
        op: impl FnOnce(&mut Store) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let mut store = self.store.lock().unwrap();
        let r = op(&mut store);
        if r.is_ok()
            && let Some(m) = &self.mirror
            && let Ok(Some(ev)) = store.last_event()
        {
            m.copy(&ev);
        }
        r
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
        let mut store = self.store.lock().unwrap();
        // Re-check under the lock: concurrent first requests must register once.
        if let Some(id) = self.agent_id() {
            return Some(id);
        }
        match store.register_agent(name, std::process::id()) {
            Ok(id) => {
                let _ = self.agent.set(id);
                if let Some(m) = &self.mirror {
                    m.register(name);
                }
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
            && let Err(e) = self.store.lock().unwrap().disconnect_agent(id)
        {
            tracing::error!("recording disconnect: {e}");
        }
        if let Some(m) = &self.mirror {
            m.disconnect();
        }
    }

    #[tool(
        description = "Create a project memory (decision, spec or note), or update one by id. Returns {\"id\": n}."
    )]
    async fn memory_write(
        &self,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
        Parameters(a): Parameters<WriteArgs>,
    ) -> Result<CallToolResult, McpError> {
        let agent = self.agent_for(&meta, &peer);
        let w = WriteMemory {
            id: a.id,
            kind: a.kind,
            title: a.title,
            body: a.body,
            tags: a.tags,
        };
        let r = self.run(|s| s.memory_write(agent, &w));
        to_result(r.map(|id| serde_json::json!({ "id": id })))
    }

    #[tool(description = "Fetch one project memory by id, including its body.")]
    async fn memory_get(
        &self,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
        Parameters(a): Parameters<GetArgs>,
    ) -> Result<CallToolResult, McpError> {
        let agent = self.agent_for(&meta, &peer);
        to_result(self.run(|s| s.memory_get(agent, a.id)))
    }

    #[tool(
        description = "List project memories newest first, without bodies. Optional kind/tag filters."
    )]
    async fn memory_list(
        &self,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
        Parameters(a): Parameters<ListArgs>,
    ) -> Result<CallToolResult, McpError> {
        let agent = self.agent_for(&meta, &peer);
        let f = ListFilter {
            kind: a.kind,
            tag: a.tag,
            limit: a.limit,
        };
        to_result(self.run(|s| s.memory_list(agent, &f)))
    }

    #[tool(
        description = "Full-text search project memories (title, body, tags), best matches first."
    )]
    async fn memory_search(
        &self,
        meta: RequestMetaObject,
        peer: Peer<RoleServer>,
        Parameters(a): Parameters<SearchArgs>,
    ) -> Result<CallToolResult, McpError> {
        let agent = self.agent_for(&meta, &peer);
        to_result(self.run(|s| s.memory_search(agent, &a.query, a.limit)))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for XmcpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions("Shared project memory for agents working on this repo. Record decisions, specs and notes with memory_write; check memory_search before starting work.")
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
    let project = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mirror = crate::root::global_db_from_env().and_then(|p| Mirror::open(&p, &project));
    let server = XmcpServer::new(Store::open(root)?).with_mirror(mirror);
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
