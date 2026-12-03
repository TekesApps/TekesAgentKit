//! Stateful UI projection binding over `WorkspaceServiceEndpoint` with
//! `(connection_id, workspace_id, browse_generation, revision)` fencing, on-demand directory
//! browsing, search, honest failure classification, isolated child-process file transfers,
//! and citation resolution.

use crate::UiWakeNotifier;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tekes_agent_contract::{
    ArtifactSelectionReference, ArtifactSelectionResolution, ArtifactSelectionTarget,
    WorkspaceFileContent, WorkspaceFileListing, WorkspaceMethod, WorkspaceServiceCapabilities,
    WorkspaceServiceEndpoint, WorkspaceTurnChanges,
};
pub use tekes_agent_web::{
    FileTransferError, FileTransferProcessManager, FileTransferReceipt, FileTransferRequest,
    FileTransferSource, HTTPWorkspaceServiceEndpoint, SubprocessWorkspaceServiceEndpoint,
    UnavailableWorkspaceServiceEndpoint,
};
use tokio::runtime::Handle;

const BOUNDED_PREVIEW_BYTES: u64 = 262_144;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChangesViewMode {
    #[default]
    WorkingTree,
    TurnChanges,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceTreeItem {
    pub path: String,
    pub parent_path: Option<String>,
    pub name: String,
    pub is_dir: bool,
    pub hidden: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WorkspaceFilesStatus {
    #[default]
    Loading,
    Ready {
        truncated: bool,
        is_search: bool,
        total_entries: usize,
    },
    Empty {
        is_search: bool,
    },
    PermissionDenied(String),
    Disconnected(String),
    Error(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WorkspaceFileTransferState {
    #[default]
    Idle,
    InProgress {
        transfer_id: String,
    },
    Completed(FileTransferReceipt),
    Cancelled {
        message: String,
    },
    Failed {
        message: String,
    },
}

/// Host-supplied isolated file transfer builder matching a mounted `WorkspaceServiceEndpoint`.
pub trait WorkspaceFileTransferProvider: Send + Sync {
    fn manager(&self) -> Arc<FileTransferProcessManager>;

    fn build_request(
        &self,
        workspace_id: &str,
        path: &str,
        maximum_bytes: u64,
    ) -> std::result::Result<FileTransferRequest, FileTransferError>;
}

pub type LocalSessionFileResolver =
    Arc<dyn Fn() -> Option<(String, Vec<(String, String)>, String)> + Send + Sync>;

/// Target mode resolved by the desktop host for `ManagedFileTransferProvider`.
#[derive(Clone)]
pub enum ManagedTransferTarget {
    HttpWorkspace {
        base_url: String,
        headers: Vec<(String, String)>,
    },
    Local {
        helper_executable: PathBuf,
        registered_root: PathBuf,
        session_source: Option<LocalSessionFileResolver>,
    },
}

impl std::fmt::Debug for ManagedTransferTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::HttpWorkspace { base_url, .. } => f
                .debug_struct("HttpWorkspace")
                .field("base_url", base_url)
                .finish_non_exhaustive(),
            Self::Local {
                helper_executable,
                registered_root,
                ..
            } => f
                .debug_struct("Local")
                .field("helper_executable", helper_executable)
                .field("registered_root", registered_root)
                .finish_non_exhaustive(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ManagedFileTransferProvider {
    manager: Arc<FileTransferProcessManager>,
    cache_root: PathBuf,
    target: ManagedTransferTarget,
}

impl ManagedFileTransferProvider {
    pub fn new(
        manager: Arc<FileTransferProcessManager>,
        cache_root: PathBuf,
        target: ManagedTransferTarget,
    ) -> Self {
        Self {
            manager,
            cache_root,
            target,
        }
    }
}

impl WorkspaceFileTransferProvider for ManagedFileTransferProvider {
    fn manager(&self) -> Arc<FileTransferProcessManager> {
        Arc::clone(&self.manager)
    }

    fn build_request(
        &self,
        workspace_id: &str,
        path: &str,
        maximum_bytes: u64,
    ) -> std::result::Result<FileTransferRequest, FileTransferError> {
        let source = match &self.target {
            ManagedTransferTarget::HttpWorkspace { base_url, headers } => {
                FileTransferSource::HttpWorkspaceFile {
                    base_url: base_url.clone(),
                    headers: headers.clone(),
                    workspace_id: workspace_id.to_owned(),
                    path: path.to_owned(),
                }
            }
            ManagedTransferTarget::Local {
                helper_executable,
                registered_root,
                session_source,
            } => {
                if let Some(resolver) = session_source
                    && let Some((base_url, headers, session_id)) = resolver()
                {
                    FileTransferSource::HttpSessionFile {
                        base_url,
                        headers,
                        session_id,
                        path: path.to_owned(),
                    }
                } else {
                    FileTransferSource::LocalWorkspaceSubprocess {
                        helper_executable: helper_executable.clone(),
                        registered_root: registered_root.clone(),
                        workspace_id: workspace_id.to_owned(),
                        path: path.to_owned(),
                    }
                }
            }
        };
        Ok(FileTransferRequest {
            source,
            cache_root: self.cache_root.clone(),
            maximum_bytes,
            prefer_local: false,
            timeout_secs: Some(120),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceChangedItem {
    pub path: String,
    pub status: String,
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LoadedArtifactContent {
    Loading,
    CodeText {
        text: String,
        language: String,
    },
    Markdown(String),
    Image {
        rgba8_premul: Vec<u8>,
        width: u32,
        height: u32,
        raw_bytes: Vec<u8>,
    },
    Binary {
        size: u64,
    },
    Truncated {
        preview_text: String,
        size: u64,
    },
    Error(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct LoadedArtifact {
    pub workspace_id: String,
    pub path: String,
    pub revision: String,
    pub digest: String,
    pub content: LoadedArtifactContent,
}

struct WorkspaceUiState {
    connection_id: String,
    workspace_id: String,
    revision_seq: u64,
    browse_generation: u64,
    capabilities: Option<WorkspaceServiceCapabilities>,
    current_dir: String,
    show_hidden: bool,
    files_status: WorkspaceFilesStatus,
    tree_items: Vec<WorkspaceTreeItem>,
    selected_file_path: Option<String>,
    file_search_query: String,
    search_results: Vec<WorkspaceTreeItem>,
    changes_mode: ChangesViewMode,
    git_branch: String,
    git_revision: String,
    working_files: Vec<WorkspaceChangedItem>,
    turn_changes: Option<WorkspaceTurnChanges>,
    selected_change_path: Option<String>,
    selected_diff_revision: String,
    selected_diff_digest: String,
    selected_diff_text: String,
    commit_message: String,
    last_commit_status: Option<String>,
    loaded_artifacts: BTreeMap<String, LoadedArtifact>,
    transfer_provider: Option<Arc<dyn WorkspaceFileTransferProvider>>,
    transfers: BTreeMap<String, WorkspaceFileTransferState>,
}

pub struct WorkspaceBinding {
    endpoint: Arc<dyn WorkspaceServiceEndpoint>,
    handle: Handle,
    wake: Arc<dyn UiWakeNotifier>,
    state: Mutex<WorkspaceUiState>,
}

impl std::fmt::Debug for WorkspaceBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceBinding")
            .field("connection_id", &self.connection_id())
            .field("workspace_id", &self.workspace_id())
            .finish_non_exhaustive()
    }
}

fn classify_workspace_error(err: &tekes_agent_contract::Error) -> WorkspaceFilesStatus {
    match err {
        tekes_agent_contract::Error::Transport(msg) => {
            WorkspaceFilesStatus::Disconnected(msg.clone())
        }
        tekes_agent_contract::Error::Timeout => {
            WorkspaceFilesStatus::Disconnected("Workspace host timed out".into())
        }
        tekes_agent_contract::Error::Remote(val) => {
            let code = val["code"].as_str().unwrap_or("");
            let msg = val["message"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| err.to_string());
            if matches!(
                code,
                "permission-denied"
                    | "forbidden"
                    | "unauthorized"
                    | "path-outside-workspace"
                    | "http-401"
                    | "http-403"
            ) {
                WorkspaceFilesStatus::PermissionDenied(msg)
            } else if matches!(code, "disconnected" | "offline") || code.starts_with("http-5") {
                WorkspaceFilesStatus::Disconnected(msg)
            } else {
                WorkspaceFilesStatus::Error(msg)
            }
        }
        other => WorkspaceFilesStatus::Error(other.to_string()),
    }
}

impl WorkspaceBinding {
    pub fn new(
        workspace_id: impl Into<String>,
        endpoint: Arc<dyn WorkspaceServiceEndpoint>,
        handle: Handle,
        wake: Arc<dyn UiWakeNotifier>,
    ) -> Arc<Self> {
        let conn_id = endpoint.connection_id().to_owned();
        Arc::new(Self {
            endpoint,
            handle,
            wake,
            state: Mutex::new(WorkspaceUiState {
                connection_id: conn_id,
                workspace_id: workspace_id.into(),
                revision_seq: 1,
                browse_generation: 1,
                capabilities: None,
                current_dir: String::new(),
                show_hidden: false,
                files_status: WorkspaceFilesStatus::Loading,
                tree_items: Vec::new(),
                selected_file_path: None,
                file_search_query: String::new(),
                search_results: Vec::new(),
                changes_mode: ChangesViewMode::WorkingTree,
                git_branch: "main".into(),
                git_revision: "r1".into(),
                working_files: Vec::new(),
                turn_changes: None,
                selected_change_path: None,
                selected_diff_revision: String::new(),
                selected_diff_digest: String::new(),
                selected_diff_text: String::new(),
                commit_message: String::new(),
                last_commit_status: None,
                loaded_artifacts: BTreeMap::new(),
                transfer_provider: None,
                transfers: BTreeMap::new(),
            }),
        })
    }

    pub fn connection_id(&self) -> String {
        self.state.lock().expect("ws lock").connection_id.clone()
    }

    pub fn workspace_id(&self) -> String {
        self.state.lock().expect("ws lock").workspace_id.clone()
    }

    pub fn current_dir(&self) -> String {
        self.state.lock().expect("ws lock").current_dir.clone()
    }

    pub fn show_hidden(&self) -> bool {
        self.state.lock().expect("ws lock").show_hidden
    }

    pub fn files_status(&self) -> WorkspaceFilesStatus {
        self.state.lock().expect("ws lock").files_status.clone()
    }

    pub fn file_search_query(&self) -> String {
        self.state
            .lock()
            .expect("ws lock")
            .file_search_query
            .clone()
    }

    pub fn ui_revision(&self) -> u64 {
        self.state.lock().expect("ws lock").revision_seq
    }

    pub fn set_file_transfer_provider(&self, provider: Arc<dyn WorkspaceFileTransferProvider>) {
        self.state.lock().expect("ws lock").transfer_provider = Some(provider);
        self.bump();
    }

    pub fn supports_file_transfer(&self) -> bool {
        self.state
            .lock()
            .expect("ws lock")
            .transfer_provider
            .is_some()
    }

    pub fn file_transfer_state(&self, path: &str) -> WorkspaceFileTransferState {
        self.state
            .lock()
            .expect("ws lock")
            .transfers
            .get(path)
            .cloned()
            .unwrap_or_default()
    }

    pub fn is_known_dir(&self, path: &str) -> bool {
        let g = self.state.lock().expect("ws lock");
        g.tree_items
            .iter()
            .chain(g.search_results.iter())
            .any(|i| i.is_dir && i.path == path)
    }

    fn bump(&self) {
        {
            let mut g = self.state.lock().expect("ws lock");
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        self.wake.wake();
    }

    pub fn set_show_hidden(&self, show: bool) {
        {
            let mut g = self.state.lock().expect("ws lock");
            g.show_hidden = show;
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        self.wake.wake();
    }

    pub fn toggle_show_hidden(&self) {
        let next = !self.show_hidden();
        self.set_show_hidden(next);
    }

    pub fn navigate_to_dir(&self, path: &str) -> tekes_agent_contract::Result<()> {
        let clean = path.trim_matches('/').to_owned();
        {
            let mut g = self.state.lock().expect("ws lock");
            g.file_search_query.clear();
            g.search_results.clear();
            g.current_dir = clean;
            g.files_status = WorkspaceFilesStatus::Loading;
            g.browse_generation = g.browse_generation.saturating_add(1);
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        self.wake.wake();
        self.browse_current_dir_blocking()
    }

    pub fn go_to_parent_dir(&self) -> tekes_agent_contract::Result<()> {
        let parent = {
            let cur = self.current_dir();
            match cur.rsplit_once('/') {
                Some((head, _)) => head.to_owned(),
                None => String::new(),
            }
        };
        self.navigate_to_dir(&parent)
    }

    pub fn browse_current_dir_blocking(&self) -> tekes_agent_contract::Result<()> {
        let (conn_id, ws_id, dir_path, browse_gen) = {
            let mut g = self.state.lock().expect("ws lock");
            g.browse_generation = g.browse_generation.saturating_add(1);
            (
                g.connection_id.clone(),
                g.workspace_id.clone(),
                g.current_dir.clone(),
                g.browse_generation,
            )
        };
        let endpoint = Arc::clone(&self.endpoint);
        let listing_res = self.handle.block_on(endpoint.call(
            WorkspaceMethod::FilesList,
            json!({ "workspaceId": ws_id, "path": dir_path, "limit": 2000 }),
            &format!("wse-list-{browse_gen}"),
        ));

        match listing_res {
            Err(err) => {
                let status = classify_workspace_error(&err);
                {
                    let mut g = self.state.lock().expect("ws lock");
                    if g.connection_id != conn_id
                        || g.workspace_id != ws_id
                        || g.browse_generation != browse_gen
                    {
                        return Ok(());
                    }
                    g.tree_items.clear();
                    g.files_status = status;
                    g.revision_seq = g.revision_seq.saturating_add(1);
                }
                self.wake.wake();
                Err(err)
            }
            Ok(val) => {
                let listing: WorkspaceFileListing = serde_json::from_value(val)?;
                let mut items: Vec<WorkspaceTreeItem> = Vec::with_capacity(listing.entries.len());
                for entry in listing.entries {
                    if entry.name == ".git" {
                        continue;
                    }
                    let is_dir = entry.kind == "directory";
                    items.push(WorkspaceTreeItem {
                        path: entry.path,
                        parent_path: (!dir_path.is_empty()).then(|| dir_path.clone()),
                        name: entry.name,
                        is_dir,
                        hidden: entry.hidden,
                    });
                }
                items.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
                let total_entries = items.len();
                let status = if total_entries == 0 {
                    WorkspaceFilesStatus::Empty { is_search: false }
                } else {
                    WorkspaceFilesStatus::Ready {
                        truncated: listing.truncated,
                        is_search: false,
                        total_entries,
                    }
                };
                {
                    let mut g = self.state.lock().expect("ws lock");
                    if g.connection_id != conn_id
                        || g.workspace_id != ws_id
                        || g.browse_generation != browse_gen
                    {
                        return Ok(());
                    }
                    g.tree_items = items;
                    g.files_status = status;
                    if g.selected_file_path.is_none() {
                        g.selected_file_path = g
                            .tree_items
                            .iter()
                            .filter(|i| g.show_hidden || !i.hidden)
                            .find(|i| !i.is_dir)
                            .or_else(|| g.tree_items.iter().find(|i| g.show_hidden || !i.hidden))
                            .map(|i| i.path.clone());
                    }
                    g.revision_seq = g.revision_seq.saturating_add(1);
                }
                self.wake.wake();
                Ok(())
            }
        }
    }

    pub fn refresh_all_blocking(&self) -> tekes_agent_contract::Result<()> {
        let (conn_id, ws_id, search_q) = {
            let g = self.state.lock().expect("ws lock");
            (
                g.connection_id.clone(),
                g.workspace_id.clone(),
                g.file_search_query.clone(),
            )
        };
        let endpoint = Arc::clone(&self.endpoint);
        let caps_res = self.handle.block_on(endpoint.call(
            WorkspaceMethod::Capabilities,
            json!({}),
            "wse-caps",
        ));
        let caps: WorkspaceServiceCapabilities = match caps_res {
            Ok(val) => serde_json::from_value(val)?,
            Err(err) => {
                let status = classify_workspace_error(&err);
                {
                    let mut g = self.state.lock().expect("ws lock");
                    if g.connection_id == conn_id && g.workspace_id == ws_id {
                        g.tree_items.clear();
                        g.search_results.clear();
                        g.files_status = status;
                        g.revision_seq = g.revision_seq.saturating_add(1);
                    }
                }
                self.wake.wake();
                return Err(err);
            }
        };

        {
            let mut g = self.state.lock().expect("ws lock");
            if g.connection_id == conn_id && g.workspace_id == ws_id {
                g.capabilities = Some(caps.clone());
            }
        }

        if search_q.trim().is_empty() {
            self.browse_current_dir_blocking()?;
        } else {
            self.set_file_search_query(search_q);
        }

        let mut git_branch = "main".to_owned();
        let mut git_revision = "r1".to_owned();
        let mut working_files = Vec::new();
        if caps.supports(WorkspaceMethod::GitStatus)
            && let Ok(status_val) = self.handle.block_on(endpoint.call(
                WorkspaceMethod::GitStatus,
                json!({ "workspaceId": ws_id }),
                "wse-status",
            ))
        {
            git_branch = status_val["branch"].as_str().unwrap_or("main").to_owned();
            git_revision = status_val["revision"].as_str().unwrap_or("r1").to_owned();
            if let Some(arr) = status_val["files"].as_array() {
                for f in arr {
                    if let Some(p) = f["path"].as_str() {
                        working_files.push(WorkspaceChangedItem {
                            path: p.to_owned(),
                            status: f["status"].as_str().unwrap_or("modified").to_owned(),
                            additions: f["additions"].as_u64().unwrap_or(0),
                            deletions: f["deletions"].as_u64().unwrap_or(0),
                        });
                    }
                }
            }
        }

        let first_change = working_files.first().map(|f| f.path.clone());
        {
            let mut g = self.state.lock().expect("ws lock");
            if g.connection_id != conn_id || g.workspace_id != ws_id {
                return Ok(());
            }
            g.git_branch = git_branch;
            g.git_revision = git_revision;
            g.working_files = working_files;
            if g.selected_change_path.is_none() {
                g.selected_change_path = first_change.clone();
            }
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        if let Some(path) = first_change {
            let _ = self.load_diff_blocking(&path);
        }
        self.wake.wake();
        Ok(())
    }

    pub fn refresh_async(&self, session_id_for_turn_changes: Option<String>) {
        let _ = session_id_for_turn_changes;
        let _ = self.refresh_all_blocking();
    }

    pub fn load_turn_changes_blocking(
        &self,
        session_id: &str,
        turn_id: &str,
    ) -> tekes_agent_contract::Result<()> {
        let ws_id = self.workspace_id();
        let val = self.handle.block_on(self.endpoint.call(
            WorkspaceMethod::TurnChanges,
            json!({
                "workspaceId": ws_id,
                "sessionId": session_id,
                "turnId": turn_id,
                "includeDiff": true,
            }),
            "wse-turn-changes",
        ))?;
        let tc: WorkspaceTurnChanges = serde_json::from_value(val)?;
        {
            let mut g = self.state.lock().expect("ws lock");
            g.turn_changes = Some(tc);
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        self.wake.wake();
        Ok(())
    }

    pub fn set_file_search_query(&self, query: String) {
        let (conn_id, ws_id, browse_gen) = {
            let mut g = self.state.lock().expect("ws lock");
            g.browse_generation = g.browse_generation.saturating_add(1);
            (
                g.connection_id.clone(),
                g.workspace_id.clone(),
                g.browse_generation,
            )
        };
        if query.trim().is_empty() {
            {
                let mut g = self.state.lock().expect("ws lock");
                if g.connection_id != conn_id
                    || g.workspace_id != ws_id
                    || g.browse_generation != browse_gen
                {
                    return;
                }
                g.file_search_query = String::new();
                g.search_results.clear();
                g.revision_seq = g.revision_seq.saturating_add(1);
            }
            let _ = self.browse_current_dir_blocking();
            return;
        }

        let res = self.handle.block_on(self.endpoint.call(
            WorkspaceMethod::FilesSearch,
            json!({ "workspaceId": ws_id, "query": query.trim() }),
            &format!("wse-search-{browse_gen}"),
        ));

        match res {
            Err(err) => {
                let status = classify_workspace_error(&err);
                {
                    let mut g = self.state.lock().expect("ws lock");
                    if g.connection_id != conn_id
                        || g.workspace_id != ws_id
                        || g.browse_generation != browse_gen
                    {
                        return;
                    }
                    g.file_search_query = query;
                    g.search_results.clear();
                    g.files_status = status;
                    g.revision_seq = g.revision_seq.saturating_add(1);
                }
                self.wake.wake();
            }
            Ok(val) => {
                let Ok(listing) = serde_json::from_value::<WorkspaceFileListing>(val) else {
                    let mut g = self.state.lock().expect("ws lock");
                    g.file_search_query = query;
                    g.search_results.clear();
                    g.files_status = WorkspaceFilesStatus::Error("Invalid search response".into());
                    g.revision_seq = g.revision_seq.saturating_add(1);
                    drop(g);
                    self.wake.wake();
                    return;
                };
                let results: Vec<WorkspaceTreeItem> = listing
                    .entries
                    .into_iter()
                    .map(|e| WorkspaceTreeItem {
                        path: e.path,
                        parent_path: None,
                        name: e.name,
                        is_dir: e.kind == "directory",
                        hidden: e.hidden,
                    })
                    .collect();
                let total_entries = results.len();
                let status = if total_entries == 0 {
                    WorkspaceFilesStatus::Empty { is_search: true }
                } else {
                    WorkspaceFilesStatus::Ready {
                        truncated: listing.truncated,
                        is_search: true,
                        total_entries,
                    }
                };
                {
                    let mut g = self.state.lock().expect("ws lock");
                    if g.connection_id != conn_id
                        || g.workspace_id != ws_id
                        || g.browse_generation != browse_gen
                    {
                        return;
                    }
                    g.file_search_query = query;
                    g.search_results = results;
                    g.files_status = status;
                    g.revision_seq = g.revision_seq.saturating_add(1);
                }
                self.wake.wake();
            }
        }
    }

    pub fn select_file(&self, path: Option<String>) {
        self.state.lock().expect("ws lock").selected_file_path = path;
        self.bump();
    }

    pub fn selected_file(&self) -> Option<String> {
        self.state
            .lock()
            .expect("ws lock")
            .selected_file_path
            .clone()
    }

    pub fn visible_tree_items(&self) -> Vec<WorkspaceTreeItem> {
        let g = self.state.lock().expect("ws lock");
        let show_hidden = g.show_hidden;
        if !g.file_search_query.trim().is_empty() {
            g.search_results
                .iter()
                .filter(|i| show_hidden || !i.hidden)
                .cloned()
                .collect()
        } else {
            g.tree_items
                .iter()
                .filter(|i| show_hidden || !i.hidden)
                .cloned()
                .collect()
        }
    }

    /// Starts a bounded, isolated child-process file acquisition for `path`.
    pub fn start_file_transfer(self: &Arc<Self>, path: &str, maximum_bytes: u64) -> Option<String> {
        let (ws_id, provider_opt, prev_receipt) = {
            let g = self.state.lock().expect("ws lock");
            let prev = if let Some(WorkspaceFileTransferState::Completed(r)) = g.transfers.get(path)
            {
                Some(r.file_path.clone())
            } else {
                None
            };
            (g.workspace_id.clone(), g.transfer_provider.clone(), prev)
        };
        let Some(provider) = provider_opt else {
            {
                let mut g = self.state.lock().expect("ws lock");
                g.transfers.insert(
                    path.to_owned(),
                    WorkspaceFileTransferState::Failed {
                        message: "Full file transfer is unavailable for this workspace.".to_owned(),
                    },
                );
                g.revision_seq = g.revision_seq.saturating_add(1);
            }
            self.wake.wake();
            return None;
        };
        if let Some(old_path) = prev_receipt {
            provider.manager().release(&old_path);
        }
        let req = match provider.build_request(&ws_id, path, maximum_bytes) {
            Ok(req) => req,
            Err(err) => {
                {
                    let mut g = self.state.lock().expect("ws lock");
                    g.transfers.insert(
                        path.to_owned(),
                        WorkspaceFileTransferState::Failed {
                            message: err.to_string(),
                        },
                    );
                    g.revision_seq = g.revision_seq.saturating_add(1);
                }
                self.wake.wake();
                return None;
            }
        };

        let transfer_id = format!("ft-{}", uuid::Uuid::new_v4().simple());
        {
            let mut g = self.state.lock().expect("ws lock");
            g.transfers.insert(
                path.to_owned(),
                WorkspaceFileTransferState::InProgress {
                    transfer_id: transfer_id.clone(),
                },
            );
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        self.wake.wake();

        let weak_self = Arc::downgrade(self);
        let manager = provider.manager();
        let path_owned = path.to_owned();
        let tid = transfer_id.clone();
        self.handle.spawn(async move {
            let outcome = manager.acquire_with_id(&tid, req).await;
            let Some(me) = weak_self.upgrade() else {
                if let Ok(receipt) = outcome {
                    manager.release(&receipt.file_path);
                }
                return;
            };
            {
                let mut g = me.state.lock().expect("ws lock");
                let is_current = matches!(
                    g.transfers.get(&path_owned),
                    Some(WorkspaceFileTransferState::InProgress { transfer_id: cur }) if cur == &tid
                );
                if !is_current {
                    if let Ok(receipt) = outcome {
                        manager.release(&receipt.file_path);
                    }
                    return;
                }
                let next_state = match outcome {
                    Ok(receipt) => WorkspaceFileTransferState::Completed(receipt),
                    Err(FileTransferError::Cancelled) => WorkspaceFileTransferState::Cancelled {
                        message: "Download cancelled".to_owned(),
                    },
                    Err(err) => WorkspaceFileTransferState::Failed {
                        message: err.to_string(),
                    },
                };
                g.transfers.insert(path_owned, next_state);
                g.revision_seq = g.revision_seq.saturating_add(1);
            }
            me.wake.wake();
        });

        Some(transfer_id)
    }

    pub fn cancel_file_transfer(&self, path: &str) -> bool {
        let (provider_opt, tid_opt) = {
            let g = self.state.lock().expect("ws lock");
            let tid = match g.transfers.get(path) {
                Some(WorkspaceFileTransferState::InProgress { transfer_id }) => {
                    Some(transfer_id.clone())
                }
                _ => None,
            };
            (g.transfer_provider.clone(), tid)
        };
        let (Some(provider), Some(tid)) = (provider_opt, tid_opt) else {
            return false;
        };
        let cancelled = provider.manager().cancel(&tid);
        if cancelled {
            let mut g = self.state.lock().expect("ws lock");
            if matches!(
                g.transfers.get(path),
                Some(WorkspaceFileTransferState::InProgress { transfer_id }) if transfer_id == &tid
            ) {
                g.transfers.insert(
                    path.to_owned(),
                    WorkspaceFileTransferState::Cancelled {
                        message: "Download cancelled".to_owned(),
                    },
                );
                g.revision_seq = g.revision_seq.saturating_add(1);
            }
            drop(g);
            self.wake.wake();
        }
        cancelled
    }

    pub fn release_file_transfer(&self, path: &str) -> bool {
        let (provider_opt, file_path_opt) = {
            let mut g = self.state.lock().expect("ws lock");
            let fp = match g.transfers.remove(path) {
                Some(WorkspaceFileTransferState::Completed(receipt)) => Some(receipt.file_path),
                _ => None,
            };
            if fp.is_some() {
                g.revision_seq = g.revision_seq.saturating_add(1);
            }
            (g.transfer_provider.clone(), fp)
        };
        self.wake.wake();
        if let (Some(provider), Some(fp)) = (provider_opt, file_path_opt) {
            provider.manager().release(&fp)
        } else {
            false
        }
    }

    pub fn set_changes_mode(&self, mode: ChangesViewMode, session_id: Option<&str>) {
        {
            let mut g = self.state.lock().expect("ws lock");
            g.changes_mode = mode;
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        if matches!(mode, ChangesViewMode::TurnChanges)
            && let Some(sid) = session_id
        {
            let _ = self.load_turn_changes_blocking(sid, "turn-latest");
        }
        self.wake.wake();
    }

    pub fn select_change_and_load_diff(&self, path: String) {
        {
            let mut g = self.state.lock().expect("ws lock");
            g.selected_change_path = Some(path.clone());
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        let _ = self.load_diff_blocking(&path);
    }

    /// Loads diff while enforcing `(workspace_id, revision)` fencing so stale responses
    /// from an older workspace/revision never overwrite a newer selection.
    pub fn load_diff_blocking(&self, path: &str) -> tekes_agent_contract::Result<()> {
        let (ws_id, expected_rev) = {
            let g = self.state.lock().expect("ws lock");
            (g.workspace_id.clone(), g.git_revision.clone())
        };
        let val = self.handle.block_on(self.endpoint.call(
            WorkspaceMethod::GitDiff,
            json!({
                "workspaceId": ws_id,
                "paths": [path],
                "scope": "all",
            }),
            "wse-diff",
        ))?;
        let resp_ws = val["workspaceId"].as_str().unwrap_or("");
        let resp_rev = val["revision"].as_str().unwrap_or("");
        let mut g = self.state.lock().expect("ws lock");
        if g.workspace_id != ws_id
            || resp_ws != ws_id
            || g.selected_change_path.as_deref() != Some(path)
            || (!resp_rev.is_empty() && resp_rev != expected_rev && g.git_revision != resp_rev)
        {
            return Ok(());
        }
        g.selected_diff_revision = resp_rev.to_owned();
        g.selected_diff_digest = val["digest"].as_str().unwrap_or("").to_owned();
        g.selected_diff_text = val["diff"].as_str().unwrap_or("").to_owned();
        g.revision_seq = g.revision_seq.saturating_add(1);
        drop(g);
        self.wake.wake();
        Ok(())
    }

    pub fn apply_diff_if_current(
        &self,
        workspace_id: &str,
        revision: &str,
        path: &str,
        diff: &str,
    ) -> bool {
        let mut g = self.state.lock().expect("ws lock");
        if g.workspace_id == workspace_id
            && g.git_revision == revision
            && g.selected_change_path.as_deref() == Some(path)
        {
            g.selected_diff_revision = revision.to_owned();
            g.selected_diff_text = diff.to_owned();
            g.revision_seq = g.revision_seq.saturating_add(1);
            true
        } else {
            false
        }
    }

    pub fn set_commit_message(&self, message: String) {
        self.state.lock().expect("ws lock").commit_message = message;
    }

    pub fn can_commit(&self) -> bool {
        let g = self.state.lock().expect("ws lock");
        g.capabilities
            .as_ref()
            .is_some_and(|c| c.mutations && c.supports(WorkspaceMethod::GitCommit))
            && !g.working_files.is_empty()
    }

    pub fn commit_selected(&self, message: &str) -> tekes_agent_contract::Result<()> {
        let (ws_id, paths) = {
            let g = self.state.lock().expect("ws lock");
            let selected = g
                .selected_change_path
                .clone()
                .map(|p| vec![p])
                .unwrap_or_else(|| g.working_files.iter().map(|f| f.path.clone()).collect());
            (g.workspace_id.clone(), selected)
        };
        if paths.is_empty() || message.trim().is_empty() {
            return Ok(());
        }
        let res = self.handle.block_on(self.endpoint.call(
            WorkspaceMethod::GitCommit,
            json!({
                "workspaceId": ws_id,
                "message": message.trim(),
                "paths": paths,
            }),
            "wse-commit",
        ))?;
        self.state.lock().expect("ws lock").last_commit_status = Some(format!(
            "已提交到 {}",
            res["revision"].as_str().unwrap_or("head")
        ));
        let _ = self.refresh_all_blocking();
        Ok(())
    }

    pub fn load_artifact_blocking(&self, path: &str) -> LoadedArtifact {
        let ws_id = self.workspace_id();
        let result = self.handle.block_on(self.endpoint.call(
            WorkspaceMethod::FilesRead,
            json!({
                "workspaceId": ws_id,
                "path": path,
                "maxBytes": BOUNDED_PREVIEW_BYTES,
            }),
            "wse-read-artifact",
        ));

        let artifact = match result {
            Err(err) => LoadedArtifact {
                workspace_id: ws_id,
                path: path.to_owned(),
                revision: "err".into(),
                digest: String::new(),
                content: LoadedArtifactContent::Error(err.to_string()),
            },
            Ok(val) => {
                let parsed: tekes_agent_contract::Result<WorkspaceFileContent> =
                    serde_json::from_value(val).map_err(Into::into);
                match parsed {
                    Err(err) => LoadedArtifact {
                        workspace_id: ws_id,
                        path: path.to_owned(),
                        revision: "err".into(),
                        digest: String::new(),
                        content: LoadedArtifactContent::Error(err.to_string()),
                    },
                    Ok(file) => decode_artifact(&file),
                }
            }
        };
        {
            let mut g = self.state.lock().expect("ws lock");
            g.loaded_artifacts.insert(path.to_owned(), artifact.clone());
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        self.wake.wake();
        artifact
    }

    pub fn get_artifact(&self, path: &str) -> Option<LoadedArtifact> {
        self.state
            .lock()
            .expect("ws lock")
            .loaded_artifacts
            .get(path)
            .cloned()
    }

    pub fn resolve_quote_reference(
        &self,
        reference: &ArtifactSelectionReference,
    ) -> ArtifactSelectionResolution {
        let artifact = self.get_artifact(&reference.artifact_id);
        match artifact {
            None => ArtifactSelectionResolution::Unavailable,
            Some(art) => {
                let text_opt = match &art.content {
                    LoadedArtifactContent::CodeText { text, .. } => Some(text.as_str()),
                    LoadedArtifactContent::Markdown(text) => Some(text.as_str()),
                    _ => None,
                };
                reference.resolve(&ArtifactSelectionTarget {
                    document_id: Some(&format!("{}:{}", art.workspace_id, art.path)),
                    artifact_id: Some(&art.path),
                    artifact_type: Some("file"),
                    field_path: Some(&reference.field_path),
                    revision: Some(&art.revision),
                    digest: Some(&art.digest),
                    field_text: text_opt,
                })
            }
        }
    }

    pub fn snapshot_changes(&self) -> ChangesSnapshot {
        let g = self.state.lock().expect("ws lock");
        ChangesSnapshot {
            workspace_id: g.workspace_id.clone(),
            branch: g.git_branch.clone(),
            git_revision: g.git_revision.clone(),
            mode: g.changes_mode,
            working_files: g.working_files.clone(),
            turn_changes: g.turn_changes.clone(),
            selected_path: g.selected_change_path.clone(),
            selected_diff_revision: g.selected_diff_revision.clone(),
            selected_diff_digest: g.selected_diff_digest.clone(),
            selected_diff_text: g.selected_diff_text.clone(),
            can_commit: g
                .capabilities
                .as_ref()
                .is_some_and(|c| c.mutations && c.supports(WorkspaceMethod::GitCommit))
                && !g.working_files.is_empty(),
            last_commit_status: g.last_commit_status.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChangesSnapshot {
    pub workspace_id: String,
    pub branch: String,
    pub git_revision: String,
    pub mode: ChangesViewMode,
    pub working_files: Vec<WorkspaceChangedItem>,
    pub turn_changes: Option<WorkspaceTurnChanges>,
    pub selected_path: Option<String>,
    pub selected_diff_revision: String,
    pub selected_diff_digest: String,
    pub selected_diff_text: String,
    pub can_commit: bool,
    pub last_commit_status: Option<String>,
}

pub fn sha256_prefixed(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("sha256-{:x}", hasher.finalize())
}

fn sha256_hex(bytes: &[u8]) -> String {
    sha256_prefixed(bytes)
}

fn is_image_ext(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".gif")
        || lower.ends_with(".webp")
}

fn decode_artifact(file: &WorkspaceFileContent) -> LoadedArtifact {
    let rev = file.revision.clone().unwrap_or_else(|| "r0".to_owned());
    let Ok(bytes) = STANDARD.decode(&file.content) else {
        return LoadedArtifact {
            workspace_id: file.workspace_id.clone(),
            path: file.path.clone(),
            revision: rev,
            digest: String::new(),
            content: LoadedArtifactContent::Error("Invalid base64 payload".into()),
        };
    };
    let digest = sha256_hex(&bytes);

    if is_image_ext(&file.path)
        && let Ok(dyn_img) = image::load_from_memory(&bytes)
    {
        let rgba = dyn_img.into_rgba8();
        let (width, height) = (rgba.width(), rgba.height());
        let mut premul = rgba.into_raw();
        for px in premul.chunks_exact_mut(4) {
            let a = u16::from(px[3]);
            px[0] = ((u16::from(px[0]) * a) / 255) as u8;
            px[1] = ((u16::from(px[1]) * a) / 255) as u8;
            px[2] = ((u16::from(px[2]) * a) / 255) as u8;
        }
        return LoadedArtifact {
            workspace_id: file.workspace_id.clone(),
            path: file.path.clone(),
            revision: rev,
            digest,
            content: LoadedArtifactContent::Image {
                rgba8_premul: premul,
                width,
                height,
                raw_bytes: bytes,
            },
        };
    }

    if let Ok(text) = String::from_utf8(bytes.clone()) {
        if file.truncated {
            return LoadedArtifact {
                workspace_id: file.workspace_id.clone(),
                path: file.path.clone(),
                revision: rev,
                digest,
                content: LoadedArtifactContent::Truncated {
                    preview_text: text,
                    size: file.size,
                },
            };
        }
        let lower = file.path.to_lowercase();
        if lower.ends_with(".md") || lower.ends_with(".markdown") {
            return LoadedArtifact {
                workspace_id: file.workspace_id.clone(),
                path: file.path.clone(),
                revision: rev,
                digest,
                content: LoadedArtifactContent::Markdown(text),
            };
        }
        let lang = lower.rsplit('.').next().unwrap_or("txt").to_owned();
        return LoadedArtifact {
            workspace_id: file.workspace_id.clone(),
            path: file.path.clone(),
            revision: rev,
            digest,
            content: LoadedArtifactContent::CodeText {
                text,
                language: lang,
            },
        };
    }

    if file.truncated {
        let valid_end = match std::str::from_utf8(&bytes) {
            Ok(_) => bytes.len(),
            Err(err) => err.valid_up_to(),
        };
        if valid_end > 0
            && let Ok(text) = std::str::from_utf8(&bytes[..valid_end])
        {
            return LoadedArtifact {
                workspace_id: file.workspace_id.clone(),
                path: file.path.clone(),
                revision: rev,
                digest,
                content: LoadedArtifactContent::Truncated {
                    preview_text: text.to_owned(),
                    size: file.size,
                },
            };
        }
    }

    LoadedArtifact {
        workspace_id: file.workspace_id.clone(),
        path: file.path.clone(),
        revision: rev,
        digest,
        content: LoadedArtifactContent::Binary { size: file.size },
    }
}
