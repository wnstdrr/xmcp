use crate::store::{ListFilter, Store, StoreError, WriteMemory};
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
            agent: Arc::new(OnceLock::new()),
            tool_router: Self::tool_router(),
        }
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap()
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
        let r = parse::<WriteMemory>(args).and_then(|w| self.store().memory_write(agent, &w));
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
        to_result(parse::<GetArgs>(args).and_then(|a| self.store().memory_get(agent, a.id)))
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
        to_result(parse::<ListFilter>(args).and_then(|f| self.store().memory_list(agent, &f)))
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
        let r = parse::<SearchArgs>(args)
            .and_then(|a| self.store().memory_search(agent, &a.query, a.limit));
        to_result(r)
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
    let server = XmcpServer::new(Store::open(root)?);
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
