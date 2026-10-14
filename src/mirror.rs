//! Best-effort copy of a session's activity into the cross-project global DB.
//! Failures are logged and never affect the project store or tool results.

use crate::store::{Event, Store};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

pub struct Mirror {
    store: Mutex<Store>,
    project: String,
    agent: OnceLock<i64>,
}

impl Mirror {
    /// `None` (with a warning) if the global DB can't be opened.
    pub fn open(path: &Path, project: &Path) -> Option<Self> {
        match Store::open_path(path) {
            Ok(store) => Some(Mirror {
                store: Mutex::new(store),
                project: project.to_string_lossy().into_owned(),
                agent: OnceLock::new(),
            }),
            Err(e) => {
                tracing::warn!("global activity disabled ({}): {e}", path.display());
                None
            }
        }
    }

    pub fn register(&self, name: &str) {
        let r = self.store.lock().unwrap().register_agent_with_project(
            name,
            std::process::id(),
            &self.project,
        );
        match r {
            Ok(id) => {
                let _ = self.agent.set(id);
            }
            Err(e) => tracing::warn!("global register: {e}"),
        }
    }

    pub fn copy(&self, ev: &Event) {
        if let Some(&id) = self.agent.get()
            && let Err(e) = self.store.lock().unwrap().copy_event(ev, Some(id))
        {
            tracing::warn!("global event: {e}");
        }
    }

    pub fn disconnect(&self) {
        if let Some(&id) = self.agent.get()
            && let Err(e) = self.store.lock().unwrap().disconnect_agent(id)
        {
            tracing::warn!("global disconnect: {e}");
        }
    }
}
