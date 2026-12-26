//! Stateful UI projection binding over `WorkspaceServiceEndpoint` with
//! `(connection_id, workspace_id, browse_generation, revision)` fencing, on-demand directory
//! browsing, search, honest failure classification, isolated child-process file transfers,
//! and citation resolution.

use crate::UiWakeNotifier;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tekes_agent_contract::{
    ArtifactSelectionReference, ArtifactSelectionResolution, ArtifactSelectionTarget, Error,
    WorkspaceFileContent, WorkspaceFileListing, WorkspaceMethod, WorkspaceServiceCapabilities,
    WorkspaceServiceEndpoint, WorkspaceTurnChanges,
};
pub use tekes_agent_web::{
    FileTransferError, FileTransferProcessManager, FileTransferReceipt, FileTransferRequest,
    FileTransferSource, HTTPWorkspaceServiceEndpoint, SubprocessAuthorityPolicy,
    SubprocessWorkspaceServiceEndpoint, UnavailableWorkspaceServiceEndpoint,
};
use tokio::runtime::Handle;

const BOUNDED_PREVIEW_BYTES: u64 = 262_144;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChangesViewMode {
    #[default]
    WorkingTree,
    TurnChanges,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChangesScope {
    LastTurn,
    #[default]
    Uncommitted,
    Unstaged,
    Staged,
    Committed,
    Branch,
}

impl ChangesScope {
    pub fn title(self) -> &'static str {
        match self {
            Self::LastTurn => "Last Turn",
            Self::Uncommitted => "Uncommitted",
            Self::Unstaged => "Unstaged",
            Self::Staged => "Staged",
            Self::Committed => "Committed",
            Self::Branch => "Branch",
        }
    }

    pub fn git_scope(self) -> Option<&'static str> {
        match self {
            Self::LastTurn => None,
            Self::Uncommitted => Some("all"),
            Self::Unstaged => Some("unstaged"),
            Self::Staged => Some("staged"),
            Self::Committed => Some("committed"),
            Self::Branch => Some("branch"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiffLayoutMode {
    #[default]
    Unified,
    SideBySide,
    Stacked,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WorkspaceGitStatusState {
    #[default]
    Loading,
    NotRepository(String),
    Ready,
    Unavailable(String),
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceGitRepository {
    pub repository_root: String,
    pub relative_path: String,
    pub name: String,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub detached: bool,
    pub upstream: Option<String>,
    pub uncommitted_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceGitBranch {
    pub name: String,
    pub is_current: bool,
    pub upstream: Option<String>,
    pub head: String,
    pub is_merged: Option<bool>,
    pub ahead_of_upstream: Option<u64>,
    pub behind_upstream: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceGitCommit {
    pub id: String,
    pub short_id: String,
    pub author: String,
    pub date: String,
    pub subject: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceGitFileChange {
    pub path: String,
    pub original_path: Option<String>,
    pub kind: String,
    pub status_badge: String,
    pub index_status: String,
    pub work_tree_status: String,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
    pub is_binary: bool,
    pub is_conflict: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionTurnOption {
    pub turn_id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedFileDiff {
    pub path: String,
    pub original_path: Option<String>,
    pub is_binary: bool,
    pub additions: u64,
    pub deletions: u64,
    pub unified_diff: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitReviewSnapshot {
    pub connection_id: String,
    pub workspace_id: String,
    pub status_state: WorkspaceGitStatusState,
    pub repositories: Vec<WorkspaceGitRepository>,
    pub selected_repository_path: Option<String>,
    pub selected_repository_name: String,
    pub branch: String,
    pub head: Option<String>,
    pub detached: bool,
    pub upstream: Option<String>,
    pub git_revision: String,
    pub branches: Vec<WorkspaceGitBranch>,
    pub default_branch: Option<String>,
    pub commits: Vec<WorkspaceGitCommit>,
    pub next_commit_offset: Option<u64>,
    pub scope: ChangesScope,
    pub selected_commit_id: Option<String>,
    pub base_branch: Option<String>,
    pub diff_layout: DiffLayoutMode,
    pub session_turns: Vec<SessionTurnOption>,
    pub selected_turn_id: Option<String>,
    pub comparison_label: String,
    pub files: Vec<WorkspaceGitFileChange>,
    pub uncommitted_files: Vec<WorkspaceGitFileChange>,
    pub checked_commit_paths: BTreeSet<String>,
    pub selected_file_path: Option<String>,
    pub selected_file_diff: String,
    pub selected_file_is_binary: bool,
    pub full_unified_diff: String,
    pub diff_revision: String,
    pub diff_truncated: bool,
    pub scope_notice: Option<String>,
    pub total_additions: u64,
    pub total_deletions: u64,
    pub can_change_branch: bool,
    pub can_commit: bool,
    pub has_conflicts: bool,
    pub mutation_notice: Option<String>,
    pub mutation_error: Option<String>,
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
    git_load_gen: u64,
    git_status_state: WorkspaceGitStatusState,
    repositories: Vec<WorkspaceGitRepository>,
    selected_repository_path: Option<String>,
    git_head: Option<String>,
    git_detached: bool,
    git_upstream: Option<String>,
    branches: Vec<WorkspaceGitBranch>,
    default_branch: Option<String>,
    commits: Vec<WorkspaceGitCommit>,
    next_commit_offset: Option<u64>,
    commit_log_head: Option<String>,
    review_scope: ChangesScope,
    selected_commit_id: Option<String>,
    base_branch: Option<String>,
    diff_layout: DiffLayoutMode,
    active_session_id: Option<String>,
    session_turns: Vec<SessionTurnOption>,
    selected_turn_id: Option<String>,
    uncommitted_files: Vec<WorkspaceGitFileChange>,
    scope_files: Vec<WorkspaceGitFileChange>,
    parsed_scope_diffs: BTreeMap<String, ParsedFileDiff>,
    checked_commit_paths: BTreeSet<String>,
    commit_selection_initialized: bool,
    selected_file_is_binary: bool,
    full_unified_diff: String,
    diff_truncated: bool,
    scope_notice: Option<String>,
    mutation_notice: Option<String>,
    mutation_error: Option<String>,
    diff_load_gen: u64,
    commit_load_gen: u64,
    commits_loading: bool,
    git_mutation_gen: u64,
    git_mutation_in_flight: bool,
    artifact_generations: BTreeMap<String, u64>,
    loaded_artifacts: BTreeMap<String, LoadedArtifact>,
    transfer_provider: Option<Arc<dyn WorkspaceFileTransferProvider>>,
    transfers: BTreeMap<String, WorkspaceFileTransferState>,
}

pub struct WorkspaceBinding {
    endpoint: Arc<dyn WorkspaceServiceEndpoint>,
    handle: Handle,
    wake: Arc<dyn UiWakeNotifier>,
    state: Arc<Mutex<WorkspaceUiState>>,
    git_mutation_mutex: Arc<tokio::sync::Mutex<()>>,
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
            state: Arc::new(Mutex::new(WorkspaceUiState {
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
                git_load_gen: 1,
                git_status_state: WorkspaceGitStatusState::Loading,
                repositories: Vec::new(),
                selected_repository_path: None,
                git_head: None,
                git_detached: false,
                git_upstream: None,
                branches: Vec::new(),
                default_branch: None,
                commits: Vec::new(),
                next_commit_offset: None,
                commit_log_head: None,
                review_scope: ChangesScope::Uncommitted,
                selected_commit_id: None,
                base_branch: None,
                diff_layout: DiffLayoutMode::Unified,
                active_session_id: None,
                session_turns: Vec::new(),
                selected_turn_id: None,
                uncommitted_files: Vec::new(),
                scope_files: Vec::new(),
                parsed_scope_diffs: BTreeMap::new(),
                checked_commit_paths: BTreeSet::new(),
                commit_selection_initialized: false,
                selected_file_is_binary: false,
                full_unified_diff: String::new(),
                diff_truncated: false,
                scope_notice: None,
                mutation_notice: None,
                mutation_error: None,
                diff_load_gen: 1,
                commit_load_gen: 1,
                commits_loading: false,
                git_mutation_gen: 1,
                git_mutation_in_flight: false,
                artifact_generations: BTreeMap::new(),
                loaded_artifacts: BTreeMap::new(),
                transfer_provider: None,
                transfers: BTreeMap::new(),
            })),
            git_mutation_mutex: Arc::new(tokio::sync::Mutex::new(())),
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
        let (conn_id, ws_id, dir_path, browse_gen) = self.prepare_navigate_to_dir(path);
        self.wake.wake();
        self.handle.block_on(browse_current_dir_task(
            Arc::clone(&self.state),
            Arc::clone(&self.endpoint),
            Arc::clone(&self.wake),
            conn_id,
            ws_id,
            dir_path,
            browse_gen,
        ))
    }

    pub fn navigate_to_dir_async(&self, path: &str) {
        let (conn_id, ws_id, dir_path, browse_gen) = self.prepare_navigate_to_dir(path);
        self.wake.wake();
        let state = Arc::clone(&self.state);
        let endpoint = Arc::clone(&self.endpoint);
        let wake = Arc::clone(&self.wake);
        self.handle.spawn(async move {
            let _ = browse_current_dir_task(
                state, endpoint, wake, conn_id, ws_id, dir_path, browse_gen,
            )
            .await;
        });
    }

    fn prepare_navigate_to_dir(&self, path: &str) -> (String, String, String, u64) {
        let clean = path.trim_matches('/').to_owned();
        let mut g = self.state.lock().expect("ws lock");
        g.file_search_query.clear();
        g.search_results.clear();
        g.current_dir = clean;
        g.files_status = WorkspaceFilesStatus::Loading;
        g.browse_generation = g.browse_generation.saturating_add(1);
        g.revision_seq = g.revision_seq.saturating_add(1);
        (
            g.connection_id.clone(),
            g.workspace_id.clone(),
            g.current_dir.clone(),
            g.browse_generation,
        )
    }

    pub fn go_to_parent_dir(&self) -> tekes_agent_contract::Result<()> {
        let parent = self.parent_dir_path();
        self.navigate_to_dir(&parent)
    }

    pub fn go_to_parent_dir_async(&self) {
        let parent = self.parent_dir_path();
        self.navigate_to_dir_async(&parent);
    }

    fn parent_dir_path(&self) -> String {
        let cur = self.current_dir();
        match cur.rsplit_once('/') {
            Some((head, _)) => head.to_owned(),
            None => String::new(),
        }
    }

    /// Independent lookup against the mounted project. No changes to the Files panel.
    pub async fn shortcut_files(
        &self,
        query: &str,
    ) -> tekes_agent_contract::Result<Vec<tekes_agent_contract::WorkspaceFileEntry>> {
        let id = self.workspace_id();
        let (method, payload) = if query.is_empty() || query.ends_with('/') {
            let dir = query.trim_end_matches('/');
            tekes_agent_contract::require(
                !query.starts_with('/') && !dir.split('/').any(|s| s == ".."),
                "expected a workspace-relative directory",
            )?;
            (
                WorkspaceMethod::FilesList,
                json!({"workspaceId":id,"path":dir,"limit":2000}),
            )
        } else {
            (
                WorkspaceMethod::FilesSearch,
                json!({"workspaceId":id,"query":query}),
            )
        };
        let response = self
            .endpoint
            .call(
                method,
                payload,
                &format!("shortcut-{}", uuid::Uuid::new_v4()),
            )
            .await?;
        let listing: WorkspaceFileListing = serde_json::from_value(response)?;
        tekes_agent_contract::require(
            listing.workspace_id == id,
            "workspace changed during reference lookup",
        )?;
        let hidden = self.show_hidden();
        Ok(listing
            .entries
            .into_iter()
            .filter(|entry| {
                matches!(entry.kind.as_str(), "file" | "directory")
                    && !entry.path.is_empty()
                    && !entry.path.starts_with('/')
                    && !entry.path.contains(['\n', '\r', '"'])
                    && entry.path.split('/').all(|part| {
                        !part.is_empty() && part != ".." && (hidden || !part.starts_with('.'))
                    })
                    && (hidden || !entry.hidden)
            })
            .take(8)
            .collect())
    }

    fn prepare_browse_current_dir(&self, set_loading: bool) -> (String, String, String, u64) {
        let mut g = self.state.lock().expect("ws lock");
        g.browse_generation = g.browse_generation.saturating_add(1);
        if set_loading {
            g.files_status = WorkspaceFilesStatus::Loading;
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        (
            g.connection_id.clone(),
            g.workspace_id.clone(),
            g.current_dir.clone(),
            g.browse_generation,
        )
    }

    pub fn browse_current_dir_async(&self) {
        let (conn_id, ws_id, dir_path, browse_gen) = self.prepare_browse_current_dir(true);
        self.wake.wake();
        let state = Arc::clone(&self.state);
        let endpoint = Arc::clone(&self.endpoint);
        let wake = Arc::clone(&self.wake);
        self.handle.spawn(async move {
            let _ = browse_current_dir_task(
                state, endpoint, wake, conn_id, ws_id, dir_path, browse_gen,
            )
            .await;
        });
    }

    pub fn browse_current_dir_blocking(&self) -> tekes_agent_contract::Result<()> {
        let (conn_id, ws_id, dir_path, browse_gen) = self.prepare_browse_current_dir(false);
        self.handle.block_on(browse_current_dir_task(
            Arc::clone(&self.state),
            Arc::clone(&self.endpoint),
            Arc::clone(&self.wake),
            conn_id,
            ws_id,
            dir_path,
            browse_gen,
        ))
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

        let _ = self.refresh_git_review_blocking();
        Ok(())
    }

    pub fn refresh_async(&self, session_id_for_turn_changes: Option<String>) {
        let _ = session_id_for_turn_changes;
        let (conn_id, ws_id, search_q, dir_path, browse_gen, git_gen, existing_selected_repo) = {
            let mut g = self.state.lock().expect("ws lock");
            g.browse_generation = g.browse_generation.saturating_add(1);
            g.git_load_gen = g.git_load_gen.saturating_add(1);
            g.diff_load_gen = g.diff_load_gen.saturating_add(1);
            g.commits_loading = false;
            g.files_status = WorkspaceFilesStatus::Loading;
            g.git_status_state = WorkspaceGitStatusState::Loading;
            g.revision_seq = g.revision_seq.saturating_add(1);
            (
                g.connection_id.clone(),
                g.workspace_id.clone(),
                g.file_search_query.clone(),
                g.current_dir.clone(),
                g.browse_generation,
                g.git_load_gen,
                g.selected_repository_path.clone(),
            )
        };
        self.wake.wake();

        let state = Arc::clone(&self.state);
        let endpoint = Arc::clone(&self.endpoint);
        let wake = Arc::clone(&self.wake);
        self.handle.spawn(async move {
            let caps_res = endpoint
                .call(WorkspaceMethod::Capabilities, json!({}), "wse-caps")
                .await;
            let caps: WorkspaceServiceCapabilities = match caps_res {
                Ok(val) => match serde_json::from_value(val) {
                    Ok(c) => c,
                    Err(err) => {
                        let mut g = state.lock().expect("ws lock");
                        if g.connection_id == conn_id && g.workspace_id == ws_id {
                            if g.browse_generation == browse_gen {
                                g.tree_items.clear();
                                g.search_results.clear();
                                g.files_status = WorkspaceFilesStatus::Error(err.to_string());
                            }
                            if g.git_load_gen == git_gen {
                                g.git_status_state =
                                    WorkspaceGitStatusState::Error(err.to_string());
                            }
                            g.revision_seq = g.revision_seq.saturating_add(1);
                        }
                        drop(g);
                        wake.wake();
                        return;
                    }
                },
                Err(err) => {
                    let files_err = classify_workspace_error(&err);
                    let git_err = classify_git_error(&err);
                    {
                        let mut g = state.lock().expect("ws lock");
                        if g.connection_id == conn_id && g.workspace_id == ws_id {
                            if g.browse_generation == browse_gen {
                                g.tree_items.clear();
                                g.search_results.clear();
                                g.files_status = files_err;
                            }
                            if g.git_load_gen == git_gen {
                                g.git_status_state = git_err;
                            }
                            g.revision_seq = g.revision_seq.saturating_add(1);
                        }
                    }
                    wake.wake();
                    return;
                }
            };

            {
                let mut g = state.lock().expect("ws lock");
                if g.connection_id == conn_id && g.workspace_id == ws_id {
                    g.capabilities = Some(caps.clone());
                }
            }

            let files_fut = async {
                if search_q.trim().is_empty() {
                    let _ = browse_current_dir_task(
                        Arc::clone(&state),
                        Arc::clone(&endpoint),
                        Arc::clone(&wake),
                        conn_id.clone(),
                        ws_id.clone(),
                        dir_path,
                        browse_gen,
                    )
                    .await;
                } else {
                    search_files_task(
                        Arc::clone(&state),
                        Arc::clone(&endpoint),
                        Arc::clone(&wake),
                        conn_id.clone(),
                        ws_id.clone(),
                        search_q,
                        browse_gen,
                    )
                    .await;
                }
            };
            let git_fut = refresh_git_review_task(
                Arc::clone(&state),
                Arc::clone(&endpoint),
                Arc::clone(&wake),
                conn_id.clone(),
                ws_id.clone(),
                git_gen,
                existing_selected_repo,
                Some(caps),
            );
            let (_, _) = tokio::join!(files_fut, git_fut);
        });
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

    pub fn set_file_search_query_async(&self, query: String) {
        let (conn_id, ws_id, dir_path, browse_gen) = {
            let mut g = self.state.lock().expect("ws lock");
            g.browse_generation = g.browse_generation.saturating_add(1);
            let browse_gen = g.browse_generation;
            g.file_search_query = query.clone();
            g.search_results.clear();
            g.files_status = WorkspaceFilesStatus::Loading;
            g.revision_seq = g.revision_seq.saturating_add(1);
            (
                g.connection_id.clone(),
                g.workspace_id.clone(),
                g.current_dir.clone(),
                browse_gen,
            )
        };
        self.wake.wake();
        let state = Arc::clone(&self.state);
        let endpoint = Arc::clone(&self.endpoint);
        let wake = Arc::clone(&self.wake);
        if query.trim().is_empty() {
            self.handle.spawn(async move {
                let _ = browse_current_dir_task(
                    state, endpoint, wake, conn_id, ws_id, dir_path, browse_gen,
                )
                .await;
            });
        } else {
            self.handle.spawn(async move {
                search_files_task(state, endpoint, wake, conn_id, ws_id, query, browse_gen).await;
            });
        }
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

        self.handle.block_on(search_files_task(
            Arc::clone(&self.state),
            Arc::clone(&self.endpoint),
            Arc::clone(&self.wake),
            conn_id,
            ws_id,
            query,
            browse_gen,
        ));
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
        if self.apply_cached_change_diff(&path, false) {
            self.wake.wake();
            return;
        }
        let _ = self.load_diff_blocking(&path);
    }

    pub fn select_change_and_load_diff_async(&self, path: String) {
        if self.apply_cached_change_diff(&path, true) {
            self.wake.wake();
            return;
        }
        self.load_diff_async(&path);
    }

    fn apply_cached_change_diff(&self, path: &str, clear_on_miss: bool) -> bool {
        let mut g = self.state.lock().expect("ws lock");
        g.selected_change_path = Some(path.to_owned());
        if let Some(parsed) = g.parsed_scope_diffs.get(path).cloned() {
            g.diff_load_gen = g.diff_load_gen.saturating_add(1);
            g.selected_diff_text = parsed.unified_diff;
            g.selected_file_is_binary = parsed.is_binary;
            g.selected_diff_digest = sha256_prefixed(g.selected_diff_text.as_bytes());
            if g.scope_notice
                .as_deref()
                .is_some_and(|n| n.starts_with("Loading diff for "))
            {
                g.scope_notice = None;
            }
            g.revision_seq = g.revision_seq.saturating_add(1);
            true
        } else {
            if clear_on_miss {
                g.selected_diff_text.clear();
                g.selected_file_is_binary = false;
            }
            g.revision_seq = g.revision_seq.saturating_add(1);
            false
        }
    }

    fn prepare_load_diff(
        &self,
        set_loading: bool,
    ) -> (String, String, String, u64, Option<String>) {
        let mut g = self.state.lock().expect("ws lock");
        g.diff_load_gen = g.diff_load_gen.saturating_add(1);
        if set_loading {
            g.scope_notice = g
                .selected_change_path
                .as_deref()
                .map(|p| format!("Loading diff for {p}…"));
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        (
            g.connection_id.clone(),
            g.workspace_id.clone(),
            g.git_revision.clone(),
            g.diff_load_gen,
            selected_repo_relative_path(&g),
        )
    }

    pub fn load_diff_async(&self, path: &str) {
        let (conn_id, ws_id, expected_rev, diff_gen, repo_rel) = self.prepare_load_diff(true);
        self.wake.wake();
        let state = Arc::clone(&self.state);
        let endpoint = Arc::clone(&self.endpoint);
        let wake = Arc::clone(&self.wake);
        let path = path.to_owned();
        self.handle.spawn(async move {
            let _ = load_diff_task(
                state,
                endpoint,
                wake,
                conn_id,
                ws_id,
                expected_rev,
                diff_gen,
                path,
                repo_rel,
            )
            .await;
        });
    }

    /// Loads diff while enforcing `(workspace_id, revision)` fencing so stale responses
    /// from an older workspace/revision never overwrite a newer selection.
    pub fn load_diff_blocking(&self, path: &str) -> tekes_agent_contract::Result<()> {
        let (conn_id, ws_id, expected_rev, diff_gen, repo_rel) = self.prepare_load_diff(false);
        self.handle.block_on(load_diff_task(
            Arc::clone(&self.state),
            Arc::clone(&self.endpoint),
            Arc::clone(&self.wake),
            conn_id,
            ws_id,
            expected_rev,
            diff_gen,
            path.to_owned(),
            repo_rel,
        ))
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
        !g.git_mutation_in_flight
            && caps_allow_commit(g.capabilities.as_ref())
            && !g.working_files.is_empty()
    }

    pub fn commit_selected(&self, message: &str) -> tekes_agent_contract::Result<()> {
        let (ws_id, paths, repo_rel) = {
            let g = self.state.lock().expect("ws lock");
            let selected = g
                .selected_change_path
                .clone()
                .map(|p| vec![p])
                .unwrap_or_else(|| g.working_files.iter().map(|f| f.path.clone()).collect());
            (
                g.workspace_id.clone(),
                selected,
                selected_repo_relative_path(&g),
            )
        };
        if paths.is_empty() || message.trim().is_empty() {
            return Ok(());
        }
        let mut payload = json!({
            "workspaceId": ws_id,
            "message": message.trim(),
            "paths": paths,
        });
        if let Some(rel) = repo_rel {
            payload["repositoryPath"] = Value::String(rel);
        }
        let res = self.handle.block_on(self.endpoint.call(
            WorkspaceMethod::GitCommit,
            payload,
            "wse-commit",
        ))?;
        let short = res["shortCommit"]
            .as_str()
            .or_else(|| res["revision"].as_str())
            .or_else(|| res["commit"].as_str())
            .unwrap_or("head");
        {
            let mut g = self.state.lock().expect("ws lock");
            g.last_commit_status = Some(format!("已提交到 {short}"));
            g.mutation_notice = Some(format!("Committed {short}"));
            g.mutation_error = None;
        }
        let _ = self.refresh_all_blocking();
        Ok(())
    }

    fn prepare_commit_checked_paths(
        &self,
        message: &str,
        set_busy: bool,
    ) -> tekes_agent_contract::Result<CommitCheckedPathsParams> {
        let msg = message.trim();
        if msg.is_empty() {
            let err = Error::Protocol("Commit message cannot be empty.".into());
            let mut g = self.state.lock().expect("ws lock");
            g.mutation_notice = None;
            g.mutation_error = Some(err.to_string());
            g.revision_seq = g.revision_seq.saturating_add(1);
            drop(g);
            self.wake.wake();
            return Err(err);
        }
        let (conn_id, ws_id, paths, repo_rel, can_commit, has_conflicts, in_flight) = {
            let g = self.state.lock().expect("ws lock");
            let selected: Vec<String> = g.checked_commit_paths.iter().cloned().collect();
            let has_conflicts = g.uncommitted_files.iter().any(|f| f.is_conflict);
            (
                g.connection_id.clone(),
                g.workspace_id.clone(),
                selected,
                selected_repo_relative_path(&g),
                caps_allow_commit(g.capabilities.as_ref()),
                has_conflicts,
                g.git_mutation_in_flight,
            )
        };
        if in_flight {
            return Err(Error::Protocol(
                "A Git operation is already in progress.".into(),
            ));
        }
        if !can_commit {
            let err = Error::Protocol(
                "Git commits are disabled or unsupported for this workspace.".into(),
            );
            let mut g = self.state.lock().expect("ws lock");
            g.mutation_notice = None;
            g.mutation_error = Some(err.to_string());
            g.revision_seq = g.revision_seq.saturating_add(1);
            drop(g);
            self.wake.wake();
            return Err(err);
        }
        if has_conflicts {
            let err = Error::Protocol("Resolve merge conflicts before committing.".into());
            let mut g = self.state.lock().expect("ws lock");
            g.mutation_notice = None;
            g.mutation_error = Some(err.to_string());
            g.revision_seq = g.revision_seq.saturating_add(1);
            drop(g);
            self.wake.wake();
            return Err(err);
        }
        if paths.is_empty() {
            let err = Error::Protocol("Select at least one changed file to commit.".into());
            let mut g = self.state.lock().expect("ws lock");
            g.mutation_notice = None;
            g.mutation_error = Some(err.to_string());
            g.revision_seq = g.revision_seq.saturating_add(1);
            drop(g);
            self.wake.wake();
            return Err(err);
        }

        let mut_gen = {
            let mut g = self.state.lock().expect("ws lock");
            g.git_mutation_gen = g.git_mutation_gen.saturating_add(1);
            if set_busy {
                g.git_mutation_in_flight = true;
                g.mutation_error = None;
                g.mutation_notice = Some("Committing changes…".to_owned());
                g.revision_seq = g.revision_seq.saturating_add(1);
            }
            g.git_mutation_gen
        };
        Ok(CommitCheckedPathsParams {
            conn_id,
            ws_id,
            paths,
            repo_rel,
            msg: msg.to_owned(),
            mut_gen,
        })
    }

    pub fn commit_checked_paths_async(&self, message: &str) {
        let Ok(params) = self.prepare_commit_checked_paths(message, true) else {
            return;
        };
        self.wake.wake();
        let state = Arc::clone(&self.state);
        let endpoint = Arc::clone(&self.endpoint);
        let wake = Arc::clone(&self.wake);
        let write_mutex = Arc::clone(&self.git_mutation_mutex);
        self.handle.spawn(async move {
            let _guard = write_mutex.lock().await;
            let _ = commit_checked_paths_task(
                state,
                endpoint,
                wake,
                params.conn_id,
                params.ws_id,
                params.paths,
                params.repo_rel,
                params.msg,
                params.mut_gen,
            )
            .await;
        });
    }

    pub fn commit_checked_paths_blocking(&self, message: &str) -> tekes_agent_contract::Result<()> {
        let params = self.prepare_commit_checked_paths(message, false)?;
        let write_mutex = Arc::clone(&self.git_mutation_mutex);
        self.handle.block_on(async move {
            let _guard = write_mutex.lock().await;
            commit_checked_paths_task(
                Arc::clone(&self.state),
                Arc::clone(&self.endpoint),
                Arc::clone(&self.wake),
                params.conn_id,
                params.ws_id,
                params.paths,
                params.repo_rel,
                params.msg,
                params.mut_gen,
            )
            .await
        })
    }

    pub fn create_branch_async(&self, name: &str) {
        self.mutate_branch_async("create", name);
    }

    pub fn switch_branch_async(&self, name: &str) {
        self.mutate_branch_async("switch", name);
    }

    pub fn create_branch_blocking(&self, name: &str) -> tekes_agent_contract::Result<()> {
        self.mutate_branch_blocking("create", name)
    }

    pub fn switch_branch_blocking(&self, name: &str) -> tekes_agent_contract::Result<()> {
        self.mutate_branch_blocking("switch", name)
    }

    fn prepare_mutate_branch(
        &self,
        operation: &str,
        name: &str,
        set_busy: bool,
    ) -> tekes_agent_contract::Result<(String, String, Option<String>, String, u64)> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            let err = Error::Protocol("Branch name cannot be empty.".into());
            let mut g = self.state.lock().expect("ws lock");
            g.mutation_notice = None;
            g.mutation_error = Some(err.to_string());
            g.revision_seq = g.revision_seq.saturating_add(1);
            drop(g);
            self.wake.wake();
            return Err(err);
        }
        let required_op = if operation == "create" {
            "branch.create"
        } else {
            "branch.switch"
        };
        let (conn_id, ws_id, repo_rel, allowed, in_flight) = {
            let g = self.state.lock().expect("ws lock");
            (
                g.connection_id.clone(),
                g.workspace_id.clone(),
                selected_repo_relative_path(&g),
                caps_allow_branch_op(g.capabilities.as_ref(), required_op),
                g.git_mutation_in_flight,
            )
        };
        if in_flight {
            return Err(Error::Protocol(
                "A Git operation is already in progress.".into(),
            ));
        }
        if !allowed {
            let err = Error::Protocol(format!(
                "Git branch operation `{required_op}` is disabled or unsupported."
            ));
            let mut g = self.state.lock().expect("ws lock");
            g.mutation_notice = None;
            g.mutation_error = Some(err.to_string());
            g.revision_seq = g.revision_seq.saturating_add(1);
            drop(g);
            self.wake.wake();
            return Err(err);
        }
        let mut_gen = {
            let mut g = self.state.lock().expect("ws lock");
            g.git_mutation_gen = g.git_mutation_gen.saturating_add(1);
            if set_busy {
                g.git_mutation_in_flight = true;
                g.mutation_error = None;
                g.mutation_notice = Some(if operation == "create" {
                    format!("Creating branch `{trimmed}`…")
                } else {
                    format!("Switching to branch `{trimmed}`…")
                });
                g.revision_seq = g.revision_seq.saturating_add(1);
            }
            g.git_mutation_gen
        };
        Ok((conn_id, ws_id, repo_rel, trimmed.to_owned(), mut_gen))
    }

    fn mutate_branch_async(&self, operation: &str, name: &str) {
        let Ok((conn_id, ws_id, repo_rel, trimmed, mut_gen)) =
            self.prepare_mutate_branch(operation, name, true)
        else {
            return;
        };
        self.wake.wake();
        let state = Arc::clone(&self.state);
        let endpoint = Arc::clone(&self.endpoint);
        let wake = Arc::clone(&self.wake);
        let write_mutex = Arc::clone(&self.git_mutation_mutex);
        let op = operation.to_owned();
        self.handle.spawn(async move {
            let _guard = write_mutex.lock().await;
            let _ = mutate_branch_task(
                state, endpoint, wake, conn_id, ws_id, repo_rel, op, trimmed, mut_gen,
            )
            .await;
        });
    }

    fn mutate_branch_blocking(
        &self,
        operation: &str,
        name: &str,
    ) -> tekes_agent_contract::Result<()> {
        let (conn_id, ws_id, repo_rel, trimmed, mut_gen) =
            self.prepare_mutate_branch(operation, name, false)?;
        let write_mutex = Arc::clone(&self.git_mutation_mutex);
        let op = operation.to_owned();
        self.handle.block_on(async move {
            let _guard = write_mutex.lock().await;
            mutate_branch_task(
                Arc::clone(&self.state),
                Arc::clone(&self.endpoint),
                Arc::clone(&self.wake),
                conn_id,
                ws_id,
                repo_rel,
                op,
                trimmed,
                mut_gen,
            )
            .await
        })
    }

    pub fn set_diff_layout(&self, mode: DiffLayoutMode) {
        {
            let mut g = self.state.lock().expect("ws lock");
            if g.diff_layout == mode {
                return;
            }
            g.diff_layout = mode;
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        self.wake.wake();
    }

    pub fn toggle_commit_path(&self, path: &str) {
        let mut g = self.state.lock().expect("ws lock");
        if g.checked_commit_paths.contains(path) {
            g.checked_commit_paths.remove(path);
        } else {
            g.checked_commit_paths.insert(path.to_owned());
        }
        g.commit_selection_initialized = true;
        g.revision_seq = g.revision_seq.saturating_add(1);
        drop(g);
        self.wake.wake();
    }

    pub fn set_commit_path_checked(&self, path: &str, checked: bool) {
        let mut g = self.state.lock().expect("ws lock");
        if checked {
            g.checked_commit_paths.insert(path.to_owned());
        } else {
            g.checked_commit_paths.remove(path);
        }
        g.commit_selection_initialized = true;
        g.revision_seq = g.revision_seq.saturating_add(1);
        drop(g);
        self.wake.wake();
    }

    pub fn clear_mutation_feedback(&self) {
        let mut g = self.state.lock().expect("ws lock");
        g.mutation_notice = None;
        g.mutation_error = None;
        g.revision_seq = g.revision_seq.saturating_add(1);
        drop(g);
        self.wake.wake();
    }

    fn update_session_turns_state(
        &self,
        session_id: Option<String>,
        turns: Vec<SessionTurnOption>,
    ) -> Option<bool> {
        let mut g = self.state.lock().expect("ws lock");
        let changed = g.active_session_id != session_id || g.session_turns != turns;
        if !changed {
            return None;
        }
        let session_changed = g.active_session_id != session_id;
        g.active_session_id = session_id;
        g.session_turns = turns;
        if session_changed
            || !g
                .selected_turn_id
                .as_ref()
                .is_some_and(|tid| g.session_turns.iter().any(|t| &t.turn_id == tid))
        {
            g.selected_turn_id = g.session_turns.last().map(|t| t.turn_id.clone());
        }
        g.revision_seq = g.revision_seq.saturating_add(1);
        Some(matches!(g.review_scope, ChangesScope::LastTurn))
    }

    pub fn set_session_turns(&self, session_id: Option<String>, turns: Vec<SessionTurnOption>) {
        let Some(should_reload) = self.update_session_turns_state(session_id, turns) else {
            return;
        };
        if should_reload {
            let _ = self.reload_scope_diff_blocking();
        } else {
            self.wake.wake();
        }
    }

    pub fn set_session_turns_async(
        &self,
        session_id: Option<String>,
        turns: Vec<SessionTurnOption>,
    ) {
        let Some(should_reload) = self.update_session_turns_state(session_id, turns) else {
            return;
        };
        if should_reload {
            self.reload_scope_diff_async();
        } else {
            self.wake.wake();
        }
    }

    fn apply_select_turn(&self, turn_id: &str) {
        let mut g = self.state.lock().expect("ws lock");
        g.selected_turn_id = Some(turn_id.to_owned());
        g.review_scope = ChangesScope::LastTurn;
        g.changes_mode = ChangesViewMode::TurnChanges;
        g.mutation_error = None;
        g.revision_seq = g.revision_seq.saturating_add(1);
    }

    pub fn select_turn_async(&self, turn_id: &str) {
        self.apply_select_turn(turn_id);
        self.reload_scope_diff_async();
    }

    pub fn select_turn_blocking(&self, turn_id: &str) -> tekes_agent_contract::Result<()> {
        self.apply_select_turn(turn_id);
        self.reload_scope_diff_blocking()
    }

    fn apply_select_repository(&self, repo_root: &str) {
        let mut g = self.state.lock().expect("ws lock");
        g.selected_repository_path = Some(repo_root.to_owned());
        g.selected_commit_id = None;
        g.base_branch = None;
        g.commits.clear();
        g.next_commit_offset = None;
        g.commit_log_head = None;
        g.checked_commit_paths.clear();
        g.commit_selection_initialized = false;
        g.selected_change_path = None;
        g.mutation_notice = None;
        g.mutation_error = None;
        g.revision_seq = g.revision_seq.saturating_add(1);
    }

    pub fn select_repository_async(&self, repo_root: &str) {
        self.apply_select_repository(repo_root);
        self.refresh_git_review_async();
    }

    pub fn select_repository_blocking(&self, repo_root: &str) -> tekes_agent_contract::Result<()> {
        self.apply_select_repository(repo_root);
        self.refresh_git_review_blocking()
    }

    fn apply_set_review_scope(&self, scope: ChangesScope) {
        let mut g = self.state.lock().expect("ws lock");
        g.review_scope = scope;
        g.changes_mode = if matches!(scope, ChangesScope::LastTurn) {
            ChangesViewMode::TurnChanges
        } else {
            ChangesViewMode::WorkingTree
        };
        if matches!(scope, ChangesScope::Committed) && g.selected_commit_id.is_none() {
            g.selected_commit_id = g
                .commits
                .first()
                .map(|c| c.id.clone())
                .or_else(|| g.git_head.clone());
        }
        if matches!(scope, ChangesScope::Branch) && g.base_branch.is_none() {
            g.base_branch = g
                .default_branch
                .clone()
                .or_else(|| g.git_upstream.clone())
                .or_else(|| {
                    g.branches
                        .iter()
                        .find(|b| !b.is_current)
                        .map(|b| b.name.clone())
                });
        }
        g.mutation_error = None;
        g.revision_seq = g.revision_seq.saturating_add(1);
    }

    pub fn set_review_scope_async(&self, scope: ChangesScope) {
        self.apply_set_review_scope(scope);
        self.reload_scope_diff_async();
    }

    pub fn set_review_scope_blocking(
        &self,
        scope: ChangesScope,
    ) -> tekes_agent_contract::Result<()> {
        self.apply_set_review_scope(scope);
        self.reload_scope_diff_blocking()
    }

    fn apply_select_commit(&self, commit_id: &str) {
        let mut g = self.state.lock().expect("ws lock");
        g.selected_commit_id = Some(commit_id.to_owned());
        g.review_scope = ChangesScope::Committed;
        g.changes_mode = ChangesViewMode::WorkingTree;
        g.mutation_error = None;
        g.revision_seq = g.revision_seq.saturating_add(1);
    }

    pub fn select_commit_async(&self, commit_id: &str) {
        self.apply_select_commit(commit_id);
        self.reload_scope_diff_async();
    }

    pub fn select_commit_blocking(&self, commit_id: &str) -> tekes_agent_contract::Result<()> {
        self.apply_select_commit(commit_id);
        self.reload_scope_diff_blocking()
    }

    fn prepare_load_more_commits(&self, set_loading: bool) -> Option<LoadMoreCommitsParams> {
        let mut g = self.state.lock().expect("ws lock");
        let offset = g.next_commit_offset?;
        if set_loading && g.commits_loading {
            return None;
        }
        g.commit_load_gen = g.commit_load_gen.saturating_add(1);
        if set_loading {
            g.commits_loading = true;
            g.scope_notice = Some("Loading more commits…".to_owned());
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        Some(LoadMoreCommitsParams {
            conn_id: g.connection_id.clone(),
            ws_id: g.workspace_id.clone(),
            repo_rel: selected_repo_relative_path(&g),
            head_opt: g.commit_log_head.clone(),
            offset,
            git_gen: g.git_load_gen,
            commit_gen: g.commit_load_gen,
        })
    }

    pub fn load_more_commits_async(&self) {
        let Some(params) = self.prepare_load_more_commits(true) else {
            return;
        };
        self.wake.wake();
        let state = Arc::clone(&self.state);
        let endpoint = Arc::clone(&self.endpoint);
        let wake = Arc::clone(&self.wake);
        self.handle.spawn(async move {
            let _ = load_more_commits_task(
                state,
                endpoint,
                wake,
                params.conn_id,
                params.ws_id,
                params.repo_rel,
                params.head_opt,
                params.offset,
                params.git_gen,
                params.commit_gen,
            )
            .await;
        });
    }

    pub fn load_more_commits_blocking(&self) -> tekes_agent_contract::Result<()> {
        let Some(params) = self.prepare_load_more_commits(false) else {
            return Ok(());
        };
        self.handle.block_on(load_more_commits_task(
            Arc::clone(&self.state),
            Arc::clone(&self.endpoint),
            Arc::clone(&self.wake),
            params.conn_id,
            params.ws_id,
            params.repo_rel,
            params.head_opt,
            params.offset,
            params.git_gen,
            params.commit_gen,
        ))
    }

    fn apply_select_base_branch(&self, branch: &str) {
        let mut g = self.state.lock().expect("ws lock");
        g.base_branch = Some(branch.to_owned());
        g.review_scope = ChangesScope::Branch;
        g.changes_mode = ChangesViewMode::WorkingTree;
        g.mutation_error = None;
        g.revision_seq = g.revision_seq.saturating_add(1);
    }

    pub fn select_base_branch_async(&self, branch: &str) {
        self.apply_select_base_branch(branch);
        self.reload_scope_diff_async();
    }

    pub fn select_base_branch_blocking(&self, branch: &str) -> tekes_agent_contract::Result<()> {
        self.apply_select_base_branch(branch);
        self.reload_scope_diff_blocking()
    }

    fn prepare_refresh_git_review(
        &self,
        set_loading: bool,
    ) -> (
        String,
        String,
        u64,
        Option<String>,
        Option<WorkspaceServiceCapabilities>,
    ) {
        let mut g = self.state.lock().expect("ws lock");
        g.git_load_gen = g.git_load_gen.saturating_add(1);
        g.diff_load_gen = g.diff_load_gen.saturating_add(1);
        g.commits_loading = false;
        if set_loading {
            g.git_status_state = WorkspaceGitStatusState::Loading;
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        (
            g.connection_id.clone(),
            g.workspace_id.clone(),
            g.git_load_gen,
            g.selected_repository_path.clone(),
            g.capabilities.clone(),
        )
    }

    pub fn refresh_git_review_async(&self) {
        let (conn_id, ws_id, load_gen, existing_selected_repo, caps_opt) =
            self.prepare_refresh_git_review(true);
        self.wake.wake();
        let state = Arc::clone(&self.state);
        let endpoint = Arc::clone(&self.endpoint);
        let wake = Arc::clone(&self.wake);
        self.handle.spawn(async move {
            let _ = refresh_git_review_task(
                state,
                endpoint,
                wake,
                conn_id,
                ws_id,
                load_gen,
                existing_selected_repo,
                caps_opt,
            )
            .await;
        });
    }

    pub fn refresh_git_review_blocking(&self) -> tekes_agent_contract::Result<()> {
        let (conn_id, ws_id, load_gen, existing_selected_repo, caps_opt) =
            self.prepare_refresh_git_review(false);
        self.handle.block_on(refresh_git_review_task(
            Arc::clone(&self.state),
            Arc::clone(&self.endpoint),
            Arc::clone(&self.wake),
            conn_id,
            ws_id,
            load_gen,
            existing_selected_repo,
            caps_opt,
        ))
    }

    fn prepare_reload_scope_diff(&self, set_loading: bool) -> ReloadScopeParams {
        let mut g = self.state.lock().expect("ws lock");
        g.git_load_gen = g.git_load_gen.saturating_add(1);
        g.diff_load_gen = g.diff_load_gen.saturating_add(1);
        if set_loading {
            g.scope_notice = Some("Loading changes…".to_owned());
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        extract_reload_scope_params(&g)
    }

    pub fn reload_scope_diff_async(&self) {
        let params = self.prepare_reload_scope_diff(true);
        self.wake.wake();
        let state = Arc::clone(&self.state);
        let endpoint = Arc::clone(&self.endpoint);
        let wake = Arc::clone(&self.wake);
        self.handle.spawn(async move {
            let _ = reload_scope_diff_task(state, endpoint, wake, params).await;
        });
    }

    pub fn reload_scope_diff_blocking(&self) -> tekes_agent_contract::Result<()> {
        let params = self.prepare_reload_scope_diff(false);
        self.handle.block_on(reload_scope_diff_task(
            Arc::clone(&self.state),
            Arc::clone(&self.endpoint),
            Arc::clone(&self.wake),
            params,
        ))
    }

    pub fn snapshot_git_review(&self) -> GitReviewSnapshot {
        let g = self.state.lock().expect("ws lock");
        let selected_repo_name = g
            .selected_repository_path
            .as_deref()
            .and_then(|sel| {
                g.repositories
                    .iter()
                    .find(|r| r.repository_root == sel)
                    .map(|r| r.name.clone())
            })
            .unwrap_or_else(|| "Repository".to_owned());
        let comparison_label = match g.review_scope {
            ChangesScope::LastTurn => match &g.selected_turn_id {
                Some(t) => format!("Recorded edits in Turn {t}"),
                None => "Recorded edits in the latest turn".to_owned(),
            },
            ChangesScope::Uncommitted => "HEAD -> Working tree".to_owned(),
            ChangesScope::Unstaged => "Index -> Working tree".to_owned(),
            ChangesScope::Staged => "HEAD -> Index".to_owned(),
            ChangesScope::Committed => {
                let rev = g
                    .selected_commit_id
                    .as_deref()
                    .or(g.git_head.as_deref())
                    .unwrap_or("HEAD");
                let short: String = rev.chars().take(8).collect();
                format!("Commit {short}")
            }
            ChangesScope::Branch => {
                let base = g
                    .base_branch
                    .as_deref()
                    .or(g.default_branch.as_deref())
                    .or(g.git_upstream.as_deref())
                    .unwrap_or("Select branch");
                format!("{base} -> Working tree (merge base)")
            }
        };
        let total_additions: u64 = g.scope_files.iter().filter_map(|f| f.additions).sum();
        let total_deletions: u64 = g.scope_files.iter().filter_map(|f| f.deletions).sum();
        let has_conflicts = g.uncommitted_files.iter().any(|f| f.is_conflict);
        let ready = matches!(g.git_status_state, WorkspaceGitStatusState::Ready);
        let can_change_branch = ready
            && !g.git_mutation_in_flight
            && (caps_allow_branch_op(g.capabilities.as_ref(), "branch.create")
                || caps_allow_branch_op(g.capabilities.as_ref(), "branch.switch"));
        let can_commit = ready
            && !g.git_mutation_in_flight
            && caps_allow_commit(g.capabilities.as_ref())
            && !g.checked_commit_paths.is_empty()
            && !has_conflicts;

        GitReviewSnapshot {
            connection_id: g.connection_id.clone(),
            workspace_id: g.workspace_id.clone(),
            status_state: g.git_status_state.clone(),
            repositories: g.repositories.clone(),
            selected_repository_path: g.selected_repository_path.clone(),
            selected_repository_name: selected_repo_name,
            branch: g.git_branch.clone(),
            head: g.git_head.clone(),
            detached: g.git_detached,
            upstream: g.git_upstream.clone(),
            git_revision: g.git_revision.clone(),
            branches: g.branches.clone(),
            default_branch: g.default_branch.clone(),
            commits: g.commits.clone(),
            next_commit_offset: g.next_commit_offset,
            scope: g.review_scope,
            selected_commit_id: g.selected_commit_id.clone(),
            base_branch: g.base_branch.clone(),
            diff_layout: g.diff_layout,
            session_turns: g.session_turns.clone(),
            selected_turn_id: g.selected_turn_id.clone(),
            comparison_label,
            files: g.scope_files.clone(),
            uncommitted_files: g.uncommitted_files.clone(),
            checked_commit_paths: g.checked_commit_paths.clone(),
            selected_file_path: g.selected_change_path.clone(),
            selected_file_diff: g.selected_diff_text.clone(),
            selected_file_is_binary: g.selected_file_is_binary,
            full_unified_diff: g.full_unified_diff.clone(),
            diff_revision: g.selected_diff_revision.clone(),
            diff_truncated: g.diff_truncated,
            scope_notice: g.scope_notice.clone(),
            total_additions,
            total_deletions,
            can_change_branch,
            can_commit,
            has_conflicts,
            mutation_notice: g.mutation_notice.clone(),
            mutation_error: g.mutation_error.clone(),
        }
    }

    fn prepare_load_artifact(&self, path: &str, force_loading: bool) -> (String, String, u64) {
        let mut g = self.state.lock().expect("ws lock");
        let conn_id = g.connection_id.clone();
        let ws_id = g.workspace_id.clone();
        let next_gen = g
            .artifact_generations
            .get(path)
            .copied()
            .unwrap_or(0)
            .saturating_add(1);
        g.artifact_generations.insert(path.to_owned(), next_gen);
        if force_loading || !g.loaded_artifacts.contains_key(path) {
            g.loaded_artifacts.insert(
                path.to_owned(),
                LoadedArtifact {
                    workspace_id: ws_id.clone(),
                    path: path.to_owned(),
                    revision: String::new(),
                    digest: String::new(),
                    content: LoadedArtifactContent::Loading,
                },
            );
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        (conn_id, ws_id, next_gen)
    }

    pub fn load_artifact_async(&self, path: &str) {
        let (conn_id, ws_id, art_gen) = self.prepare_load_artifact(path, false);
        self.wake.wake();
        let state = Arc::clone(&self.state);
        let endpoint = Arc::clone(&self.endpoint);
        let wake = Arc::clone(&self.wake);
        let path = path.to_owned();
        self.handle.spawn(async move {
            let _ = load_artifact_task(state, endpoint, wake, conn_id, ws_id, path, art_gen).await;
        });
    }

    pub fn reload_artifact_async(&self, path: &str) {
        let (conn_id, ws_id, art_gen) = self.prepare_load_artifact(path, true);
        self.wake.wake();
        let state = Arc::clone(&self.state);
        let endpoint = Arc::clone(&self.endpoint);
        let wake = Arc::clone(&self.wake);
        let path = path.to_owned();
        self.handle.spawn(async move {
            let _ = load_artifact_task(state, endpoint, wake, conn_id, ws_id, path, art_gen).await;
        });
    }

    pub fn load_artifact_blocking(&self, path: &str) -> LoadedArtifact {
        let (conn_id, ws_id, art_gen) = self.prepare_load_artifact(path, false);
        self.handle.block_on(load_artifact_task(
            Arc::clone(&self.state),
            Arc::clone(&self.endpoint),
            Arc::clone(&self.wake),
            conn_id,
            ws_id,
            path.to_owned(),
            art_gen,
        ))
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
        if reference.artifact_type == "git-diff" {
            let g = self.state.lock().expect("ws lock");
            let doc_id = format!("{}:{}", g.workspace_id, reference.artifact_id);
            let matched_diff =
                if g.selected_change_path.as_deref() == Some(reference.artifact_id.as_str()) {
                    Some(g.selected_diff_text.as_str())
                } else {
                    g.parsed_scope_diffs
                        .get(&reference.artifact_id)
                        .map(|d| d.unified_diff.as_str())
                };
            let Some(diff_text) = matched_diff else {
                return ArtifactSelectionResolution::Stale;
            };
            let digest = sha256_prefixed(diff_text.as_bytes());
            return reference.resolve(&ArtifactSelectionTarget {
                document_id: Some(&doc_id),
                artifact_id: Some(&reference.artifact_id),
                artifact_type: Some("git-diff"),
                field_path: Some(&reference.field_path),
                revision: Some(&g.selected_diff_revision),
                digest: Some(&digest),
                field_text: Some(diff_text),
            });
        }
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

fn selected_repo_relative_path(g: &WorkspaceUiState) -> Option<String> {
    let sel = g.selected_repository_path.as_deref()?;
    g.repositories
        .iter()
        .find(|r| r.repository_root == sel)
        .map(|r| r.relative_path.clone())
        .filter(|rel| !rel.is_empty())
}

fn caps_allow_commit(caps: Option<&WorkspaceServiceCapabilities>) -> bool {
    caps.is_some_and(|c| {
        c.mutations
            && c.supports(WorkspaceMethod::GitCommit)
            && c.allowed_git_operations
                .as_ref()
                .is_none_or(|ops| ops.iter().any(|op| op == "commit" || op == "gitCommit"))
    })
}

fn caps_allow_branch_op(caps: Option<&WorkspaceServiceCapabilities>, required_op: &str) -> bool {
    caps.is_some_and(|c| {
        c.mutations
            && c.supports(WorkspaceMethod::GitChangeBranch)
            && c.allowed_git_operations
                .as_ref()
                .is_none_or(|ops| ops.iter().any(|op| op == required_op || op == "branch"))
    })
}

fn format_workspace_error(err: &Error) -> String {
    match err {
        Error::Remote(val) => val["message"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| err.to_string()),
        other => other.to_string(),
    }
}

fn classify_git_error(err: &Error) -> WorkspaceGitStatusState {
    match err {
        Error::Transport(msg) => WorkspaceGitStatusState::Unavailable(msg.clone()),
        Error::Timeout => WorkspaceGitStatusState::Unavailable("Workspace host timed out.".into()),
        Error::Remote(val) => {
            let code = val["code"].as_str().unwrap_or("");
            let msg = val["message"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| err.to_string());
            if code == "not-repository" {
                WorkspaceGitStatusState::NotRepository(msg)
            } else if matches!(code, "disconnected" | "offline" | "unsupported")
                || code.starts_with("http-5")
            {
                WorkspaceGitStatusState::Unavailable(msg)
            } else {
                WorkspaceGitStatusState::Error(msg)
            }
        }
        other => WorkspaceGitStatusState::Error(other.to_string()),
    }
}

fn parse_git_commits(val: &Value) -> Vec<WorkspaceGitCommit> {
    let mut out = Vec::new();
    if let Some(arr) = val["commits"].as_array() {
        for c in arr {
            let Some(id) = c["id"].as_str() else {
                continue;
            };
            let short_id = id.chars().take(8).collect();
            out.push(WorkspaceGitCommit {
                id: id.to_owned(),
                short_id,
                author: c["author"].as_str().unwrap_or("").to_owned(),
                date: c["date"].as_str().unwrap_or("").to_owned(),
                subject: c["subject"].as_str().unwrap_or("").to_owned(),
            });
        }
    }
    out
}

fn clean_git_diff_path(raw: &str, expected_prefix: &str) -> String {
    let trimmed = raw.trim();
    let unquoted = if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
        let inner = &trimmed[1..trimmed.len() - 1];
        inner
            .replace("\\\\", "\\")
            .replace("\\\"", "\"")
            .replace("\\t", "\t")
    } else {
        trimmed.to_owned()
    };
    unquoted
        .strip_prefix(expected_prefix)
        .unwrap_or(&unquoted)
        .to_owned()
}

pub fn parse_multi_file_unified_diff(raw: &str) -> Vec<ParsedFileDiff> {
    if raw.trim().is_empty() {
        return Vec::new();
    }
    let mut sections: Vec<Vec<&str>> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for line in raw.lines() {
        if line.starts_with("diff --git ") && !current.is_empty() {
            sections.push(current);
            current = Vec::new();
        }
        current.push(line);
    }
    if !current.is_empty() {
        sections.push(current);
    }

    let mut parsed = Vec::with_capacity(sections.len());
    for (idx, sec) in sections.into_iter().enumerate() {
        let mut a_path: Option<String> = None;
        let mut b_path: Option<String> = None;
        let mut rename_from: Option<String> = None;
        let mut rename_to: Option<String> = None;
        let mut is_binary = false;
        let mut additions = 0u64;
        let mut deletions = 0u64;
        let mut in_hunk = false;

        for &line in &sec {
            if let Some(rest) = line.strip_prefix("diff --git ") {
                if let Some((left, right)) = rest.split_once(" b/") {
                    if let Some(a) = left.strip_prefix("a/")
                        && a != "dev/null"
                    {
                        a_path = Some(clean_git_diff_path(a, ""));
                    }
                    b_path = Some(clean_git_diff_path(right, ""));
                } else if let Some((left, right)) = rest.rsplit_once(' ') {
                    let lc = clean_git_diff_path(left, "a/");
                    let rc = clean_git_diff_path(right, "b/");
                    if lc != "/dev/null" && lc != "dev/null" {
                        a_path = Some(lc);
                    }
                    if rc != "/dev/null" && rc != "dev/null" {
                        b_path = Some(rc);
                    }
                }
                continue;
            }
            if let Some(orig) = line.strip_prefix("rename from ") {
                rename_from = Some(clean_git_diff_path(orig, ""));
                continue;
            }
            if let Some(dest) = line.strip_prefix("rename to ") {
                rename_to = Some(clean_git_diff_path(dest, ""));
                continue;
            }
            if (line.starts_with("Binary files ") && line.ends_with(" differ"))
                || line == "GIT binary patch"
            {
                is_binary = true;
                continue;
            }
            if let Some(p) = line.strip_prefix("--- ") {
                in_hunk = false;
                let p = p.trim();
                if p != "/dev/null" {
                    a_path = Some(clean_git_diff_path(p, "a/"));
                }
                continue;
            }
            if let Some(p) = line.strip_prefix("+++ ") {
                in_hunk = false;
                let p = p.trim();
                if p != "/dev/null" {
                    b_path = Some(clean_git_diff_path(p, "b/"));
                } else {
                    b_path = None;
                }
                continue;
            }
            if line.starts_with("@@") {
                in_hunk = true;
                continue;
            }
            if in_hunk {
                if line.starts_with('+') {
                    additions += 1;
                } else if line.starts_with('-') {
                    deletions += 1;
                }
            }
        }

        let path = rename_to
            .or(b_path)
            .or_else(|| a_path.clone())
            .or_else(|| rename_from.clone())
            .unwrap_or_else(|| format!("file-{}", idx + 1));
        let original_path = rename_from.or_else(|| a_path.filter(|a| a != &path));

        parsed.push(ParsedFileDiff {
            path,
            original_path,
            is_binary,
            additions,
            deletions,
            unified_diff: sec.join("\n"),
        });
    }
    parsed
}

struct CommitCheckedPathsParams {
    conn_id: String,
    ws_id: String,
    paths: Vec<String>,
    repo_rel: Option<String>,
    msg: String,
    mut_gen: u64,
}

struct LoadMoreCommitsParams {
    conn_id: String,
    ws_id: String,
    repo_rel: Option<String>,
    head_opt: Option<String>,
    offset: u64,
    git_gen: u64,
    commit_gen: u64,
}

struct ReloadScopeParams {
    conn_id: String,
    ws_id: String,
    load_gen: u64,
    repo_root_opt: Option<String>,
    repo_rel: Option<String>,
    scope: ChangesScope,
    selected_commit_id: Option<String>,
    base_branch: Option<String>,
    default_branch: Option<String>,
    git_head: Option<String>,
    git_upstream: Option<String>,
    git_revision: String,
    uncommitted_files: Vec<WorkspaceGitFileChange>,
    active_session_id: Option<String>,
    selected_turn_id: Option<String>,
    prev_selected_file: Option<String>,
    caps_opt: Option<WorkspaceServiceCapabilities>,
}

fn extract_reload_scope_params(g: &WorkspaceUiState) -> ReloadScopeParams {
    ReloadScopeParams {
        conn_id: g.connection_id.clone(),
        ws_id: g.workspace_id.clone(),
        load_gen: g.git_load_gen,
        repo_root_opt: g.selected_repository_path.clone(),
        repo_rel: selected_repo_relative_path(g),
        scope: g.review_scope,
        selected_commit_id: g.selected_commit_id.clone(),
        base_branch: g.base_branch.clone(),
        default_branch: g.default_branch.clone(),
        git_head: g.git_head.clone(),
        git_upstream: g.git_upstream.clone(),
        git_revision: g.git_revision.clone(),
        uncommitted_files: g.uncommitted_files.clone(),
        active_session_id: g.active_session_id.clone(),
        selected_turn_id: g.selected_turn_id.clone(),
        prev_selected_file: g.selected_change_path.clone(),
        caps_opt: g.capabilities.clone(),
    }
}

async fn browse_current_dir_task(
    state: Arc<Mutex<WorkspaceUiState>>,
    endpoint: Arc<dyn WorkspaceServiceEndpoint>,
    wake: Arc<dyn UiWakeNotifier>,
    conn_id: String,
    ws_id: String,
    dir_path: String,
    browse_gen: u64,
) -> tekes_agent_contract::Result<()> {
    let listing_res = endpoint
        .call(
            WorkspaceMethod::FilesList,
            json!({ "workspaceId": ws_id, "path": dir_path, "limit": 2000 }),
            &format!("wse-list-{browse_gen}"),
        )
        .await;

    match listing_res {
        Err(err) => {
            let status = classify_workspace_error(&err);
            let applied = {
                let mut g = state.lock().expect("ws lock");
                if g.connection_id != conn_id
                    || g.workspace_id != ws_id
                    || g.browse_generation != browse_gen
                {
                    return Ok(());
                }
                g.tree_items.clear();
                g.files_status = status;
                g.revision_seq = g.revision_seq.saturating_add(1);
                true
            };
            if applied {
                wake.wake();
            }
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
                let mut g = state.lock().expect("ws lock");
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
            wake.wake();
            Ok(())
        }
    }
}

async fn search_files_task(
    state: Arc<Mutex<WorkspaceUiState>>,
    endpoint: Arc<dyn WorkspaceServiceEndpoint>,
    wake: Arc<dyn UiWakeNotifier>,
    conn_id: String,
    ws_id: String,
    query: String,
    browse_gen: u64,
) {
    let res = endpoint
        .call(
            WorkspaceMethod::FilesSearch,
            json!({ "workspaceId": ws_id, "query": query.trim() }),
            &format!("wse-search-{browse_gen}"),
        )
        .await;

    match res {
        Err(err) => {
            let status = classify_workspace_error(&err);
            {
                let mut g = state.lock().expect("ws lock");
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
            wake.wake();
        }
        Ok(val) => {
            let Ok(listing) = serde_json::from_value::<WorkspaceFileListing>(val) else {
                {
                    let mut g = state.lock().expect("ws lock");
                    if g.connection_id != conn_id
                        || g.workspace_id != ws_id
                        || g.browse_generation != browse_gen
                    {
                        return;
                    }
                    g.file_search_query = query;
                    g.search_results.clear();
                    g.files_status = WorkspaceFilesStatus::Error("Invalid search response".into());
                    g.revision_seq = g.revision_seq.saturating_add(1);
                }
                wake.wake();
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
                let mut g = state.lock().expect("ws lock");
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
            wake.wake();
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn load_diff_task(
    state: Arc<Mutex<WorkspaceUiState>>,
    endpoint: Arc<dyn WorkspaceServiceEndpoint>,
    wake: Arc<dyn UiWakeNotifier>,
    conn_id: String,
    ws_id: String,
    expected_rev: String,
    diff_gen: u64,
    path: String,
    repo_rel: Option<String>,
) -> tekes_agent_contract::Result<()> {
    let mut req = json!({
        "workspaceId": ws_id,
        "paths": [path],
        "scope": "all",
    });
    if let Some(rel) = repo_rel {
        req["repositoryPath"] = Value::String(rel);
    }
    let val = match endpoint
        .call(
            WorkspaceMethod::GitDiff,
            req,
            &format!("wse-diff-{diff_gen}"),
        )
        .await
    {
        Ok(v) => v,
        Err(err) => {
            let applied = {
                let mut g = state.lock().expect("ws lock");
                if g.connection_id == conn_id
                    && g.workspace_id == ws_id
                    && g.diff_load_gen == diff_gen
                    && g.selected_change_path.as_deref() == Some(path.as_str())
                {
                    g.scope_notice = Some(format_workspace_error(&err));
                    g.revision_seq = g.revision_seq.saturating_add(1);
                    true
                } else {
                    false
                }
            };
            if applied {
                wake.wake();
            }
            return Err(err);
        }
    };
    let resp_ws = val["workspaceId"].as_str().unwrap_or("");
    let resp_rev = val["revision"].as_str().unwrap_or("");
    let raw_diff = val["unifiedDiff"]
        .as_str()
        .or_else(|| val["diff"].as_str())
        .unwrap_or("")
        .to_owned();
    let is_binary = val["isBinary"].as_bool().unwrap_or(false);
    let digest = val["digest"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| sha256_prefixed(raw_diff.as_bytes()));
    let mut g = state.lock().expect("ws lock");
    if g.connection_id != conn_id
        || g.workspace_id != ws_id
        || g.diff_load_gen != diff_gen
        || (!resp_ws.is_empty() && resp_ws != ws_id)
        || g.selected_change_path.as_deref() != Some(path.as_str())
        || (!resp_rev.is_empty() && resp_rev != expected_rev && g.git_revision != resp_rev)
    {
        return Ok(());
    }
    let effective_rev = if resp_rev.is_empty() {
        g.git_revision.clone()
    } else {
        resp_rev.to_owned()
    };
    g.selected_diff_revision = effective_rev;
    g.selected_diff_digest = digest;
    g.selected_diff_text = raw_diff;
    g.selected_file_is_binary = is_binary;
    if g.scope_notice
        .as_deref()
        .is_some_and(|n| n.starts_with("Loading diff for "))
    {
        g.scope_notice = None;
    }
    g.revision_seq = g.revision_seq.saturating_add(1);
    drop(g);
    wake.wake();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn commit_checked_paths_task(
    state: Arc<Mutex<WorkspaceUiState>>,
    endpoint: Arc<dyn WorkspaceServiceEndpoint>,
    wake: Arc<dyn UiWakeNotifier>,
    conn_id: String,
    ws_id: String,
    paths: Vec<String>,
    repo_rel: Option<String>,
    msg: String,
    mut_gen: u64,
) -> tekes_agent_contract::Result<()> {
    let mut payload = json!({
        "workspaceId": ws_id,
        "message": msg,
        "paths": paths,
    });
    if let Some(rel) = repo_rel {
        payload["repositoryPath"] = Value::String(rel);
    }
    let res = match endpoint
        .call(
            WorkspaceMethod::GitCommit,
            payload,
            &format!("wse-commit-checked-{mut_gen}"),
        )
        .await
    {
        Ok(v) => v,
        Err(err) => {
            let mut g = state.lock().expect("ws lock");
            if g.connection_id == conn_id
                && g.workspace_id == ws_id
                && g.git_mutation_gen == mut_gen
            {
                g.git_mutation_in_flight = false;
                g.mutation_notice = None;
                g.mutation_error = Some(format_workspace_error(&err));
                g.revision_seq = g.revision_seq.saturating_add(1);
            }
            drop(g);
            wake.wake();
            return Err(err);
        }
    };
    let short = res["shortCommit"]
        .as_str()
        .or_else(|| res["revision"].as_str())
        .or_else(|| res["commit"].as_str())
        .unwrap_or("head");
    let subject = res["subject"].as_str().unwrap_or(&msg);
    let refresh_params = {
        let mut g = state.lock().expect("ws lock");
        if g.connection_id != conn_id || g.workspace_id != ws_id || g.git_mutation_gen != mut_gen {
            return Ok(());
        }
        g.git_mutation_in_flight = false;
        for committed in &paths {
            g.checked_commit_paths.remove(committed);
        }
        g.commit_selection_initialized = true;
        g.last_commit_status = Some(format!("已提交到 {short}"));
        g.mutation_notice = Some(format!("Committed {short}: {subject}"));
        g.mutation_error = None;
        g.git_load_gen = g.git_load_gen.saturating_add(1);
        g.diff_load_gen = g.diff_load_gen.saturating_add(1);
        g.commits_loading = false;
        g.revision_seq = g.revision_seq.saturating_add(1);
        (
            g.git_load_gen,
            g.selected_repository_path.clone(),
            g.capabilities.clone(),
        )
    };
    wake.wake();
    let _ = refresh_git_review_task(
        state,
        endpoint,
        wake,
        conn_id,
        ws_id,
        refresh_params.0,
        refresh_params.1,
        refresh_params.2,
    )
    .await;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn mutate_branch_task(
    state: Arc<Mutex<WorkspaceUiState>>,
    endpoint: Arc<dyn WorkspaceServiceEndpoint>,
    wake: Arc<dyn UiWakeNotifier>,
    conn_id: String,
    ws_id: String,
    repo_rel: Option<String>,
    operation: String,
    trimmed: String,
    mut_gen: u64,
) -> tekes_agent_contract::Result<()> {
    let mut payload = json!({
        "workspaceId": ws_id,
        "operation": operation,
        "name": trimmed,
    });
    if let Some(rel) = repo_rel {
        payload["repositoryPath"] = Value::String(rel);
    }
    if let Err(err) = endpoint
        .call(
            WorkspaceMethod::GitChangeBranch,
            payload,
            &format!("wse-branch-{mut_gen}"),
        )
        .await
    {
        let mut g = state.lock().expect("ws lock");
        if g.connection_id == conn_id && g.workspace_id == ws_id && g.git_mutation_gen == mut_gen {
            g.git_mutation_in_flight = false;
            g.mutation_notice = None;
            g.mutation_error = Some(format_workspace_error(&err));
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        drop(g);
        wake.wake();
        return Err(err);
    }
    let refresh_params = {
        let mut g = state.lock().expect("ws lock");
        if g.connection_id != conn_id || g.workspace_id != ws_id || g.git_mutation_gen != mut_gen {
            return Ok(());
        }
        g.git_mutation_in_flight = false;
        g.mutation_error = None;
        g.mutation_notice = Some(if operation == "create" {
            format!("Created branch `{trimmed}`")
        } else {
            format!("Switched to branch `{trimmed}`")
        });
        g.git_load_gen = g.git_load_gen.saturating_add(1);
        g.diff_load_gen = g.diff_load_gen.saturating_add(1);
        g.commits_loading = false;
        g.revision_seq = g.revision_seq.saturating_add(1);
        (
            g.git_load_gen,
            g.selected_repository_path.clone(),
            g.capabilities.clone(),
        )
    };
    wake.wake();
    let _ = refresh_git_review_task(
        state,
        endpoint,
        wake,
        conn_id,
        ws_id,
        refresh_params.0,
        refresh_params.1,
        refresh_params.2,
    )
    .await;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn load_more_commits_task(
    state: Arc<Mutex<WorkspaceUiState>>,
    endpoint: Arc<dyn WorkspaceServiceEndpoint>,
    wake: Arc<dyn UiWakeNotifier>,
    conn_id: String,
    ws_id: String,
    repo_rel: Option<String>,
    head_opt: Option<String>,
    offset: u64,
    git_gen: u64,
    commit_gen: u64,
) -> tekes_agent_contract::Result<()> {
    let mut payload = json!({
        "workspaceId": ws_id,
        "limit": 50,
        "offset": offset,
    });
    if let Some(rel) = repo_rel {
        payload["repositoryPath"] = Value::String(rel);
    }
    if let Some(head) = head_opt {
        payload["head"] = Value::String(head);
    }
    let val = match endpoint
        .call(
            WorkspaceMethod::GitLog,
            payload,
            &format!("wse-git-log-more-{commit_gen}"),
        )
        .await
    {
        Ok(v) => v,
        Err(err) => {
            let applied = {
                let mut g = state.lock().expect("ws lock");
                if g.connection_id == conn_id
                    && g.workspace_id == ws_id
                    && g.git_load_gen == git_gen
                    && g.commit_load_gen == commit_gen
                {
                    g.commits_loading = false;
                    g.scope_notice = Some(format_workspace_error(&err));
                    g.revision_seq = g.revision_seq.saturating_add(1);
                    true
                } else {
                    false
                }
            };
            if applied {
                wake.wake();
            }
            return Err(err);
        }
    };
    let new_commits = parse_git_commits(&val);
    let next_offset = val["nextOffset"].as_u64();
    {
        let mut g = state.lock().expect("ws lock");
        if g.connection_id != conn_id
            || g.workspace_id != ws_id
            || g.git_load_gen != git_gen
            || g.commit_load_gen != commit_gen
        {
            return Ok(());
        }
        g.commits_loading = false;
        g.commits.extend(new_commits);
        g.next_commit_offset = next_offset;
        if g.scope_notice
            .as_deref()
            .is_some_and(|n| n == "Loading more commits…")
        {
            g.scope_notice = None;
        }
        g.revision_seq = g.revision_seq.saturating_add(1);
    }
    wake.wake();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn refresh_git_review_task(
    state: Arc<Mutex<WorkspaceUiState>>,
    endpoint: Arc<dyn WorkspaceServiceEndpoint>,
    wake: Arc<dyn UiWakeNotifier>,
    conn_id: String,
    ws_id: String,
    load_gen: u64,
    existing_selected_repo: Option<String>,
    caps_opt: Option<WorkspaceServiceCapabilities>,
) -> tekes_agent_contract::Result<()> {
    let caps = match caps_opt {
        Some(c) => c,
        None => {
            let val = match endpoint
                .call(WorkspaceMethod::Capabilities, json!({}), "wse-git-caps")
                .await
            {
                Ok(v) => v,
                Err(err) => {
                    let st = classify_git_error(&err);
                    let mut g = state.lock().expect("ws lock");
                    if g.connection_id == conn_id
                        && g.workspace_id == ws_id
                        && g.git_load_gen == load_gen
                    {
                        g.git_status_state = st;
                        g.revision_seq = g.revision_seq.saturating_add(1);
                    }
                    drop(g);
                    wake.wake();
                    return Err(err);
                }
            };
            let parsed: WorkspaceServiceCapabilities = serde_json::from_value(val)?;
            let mut g = state.lock().expect("ws lock");
            if g.connection_id == conn_id && g.workspace_id == ws_id {
                g.capabilities = Some(parsed.clone());
            }
            parsed
        }
    };

    let mut repositories = Vec::new();
    let mut navigator_uncommitted: BTreeMap<String, (Option<u64>, Option<u64>, bool)> =
        BTreeMap::new();

    if caps.supports(WorkspaceMethod::GitChangesNavigator) {
        let nav_res = endpoint
            .call(
                WorkspaceMethod::GitChangesNavigator,
                json!({ "workspaceId": ws_id, "includeClean": true }),
                &format!("wse-git-nav-{load_gen}"),
            )
            .await;
        match nav_res {
            Err(err) => {
                let git_st = classify_git_error(&err);
                let mut g = state.lock().expect("ws lock");
                if g.connection_id == conn_id
                    && g.workspace_id == ws_id
                    && g.git_load_gen == load_gen
                {
                    g.git_status_state = git_st;
                    g.revision_seq = g.revision_seq.saturating_add(1);
                }
                drop(g);
                wake.wake();
                return Err(err);
            }
            Ok(nav_val) => {
                let root_repo_path = if caps.supports(WorkspaceMethod::GitRepository) {
                    endpoint
                        .call(
                            WorkspaceMethod::GitRepository,
                            json!({ "workspaceId": ws_id, "repositoryPath": "" }),
                            &format!("wse-git-root-{load_gen}"),
                        )
                        .await
                        .ok()
                        .filter(|v| v["isRepository"] == true)
                        .and_then(|v| v["repositoryRoot"].as_str().map(str::to_owned))
                } else {
                    None
                };
                if let Some(arr) = nav_val["repositories"].as_array() {
                    for r in arr {
                        let Some(abs_root) = r["repositoryRoot"].as_str() else {
                            continue;
                        };
                        let name = r["name"].as_str().unwrap_or("repo").to_owned();
                        let is_ws_root = root_repo_path.as_deref() == Some(abs_root)
                            || arr.iter().any(|other| {
                                other["repositoryRoot"].as_str().is_some_and(|cand| {
                                    cand != abs_root && cand.starts_with(&format!("{abs_root}/"))
                                })
                            });
                        let rel_path = if is_ws_root {
                            String::new()
                        } else {
                            name.clone()
                        };
                        let uncommitted_len =
                            r["uncommitted"].as_array().map(|u| u.len()).unwrap_or(0);
                        if (existing_selected_repo.as_deref() == Some(abs_root)
                            || (existing_selected_repo.is_none() && repositories.is_empty()))
                            && let Some(uarr) = r["uncommitted"].as_array()
                        {
                            for item in uarr {
                                if let Some(p) = item["path"].as_str() {
                                    navigator_uncommitted.insert(
                                        p.to_owned(),
                                        (
                                            item["additions"].as_u64(),
                                            item["deletions"].as_u64(),
                                            item["isBinary"].as_bool().unwrap_or(false),
                                        ),
                                    );
                                }
                            }
                        }
                        repositories.push(WorkspaceGitRepository {
                            repository_root: abs_root.to_owned(),
                            relative_path: rel_path,
                            name,
                            branch: r["branch"].as_str().map(str::to_owned),
                            head: r["head"].as_str().map(str::to_owned),
                            detached: r["detached"].as_bool().unwrap_or(false),
                            upstream: r["upstream"].as_str().map(str::to_owned),
                            uncommitted_count: uncommitted_len,
                        });
                    }
                }
                if repositories.is_empty() {
                    let mut g = state.lock().expect("ws lock");
                    if g.connection_id == conn_id
                        && g.workspace_id == ws_id
                        && g.git_load_gen == load_gen
                    {
                        g.git_status_state = WorkspaceGitStatusState::NotRepository(
                            "This workspace does not contain a Git repository.".into(),
                        );
                        g.repositories.clear();
                        g.selected_repository_path = None;
                        g.git_branch = "No repo".into();
                        g.git_head = None;
                        g.git_detached = false;
                        g.git_upstream = None;
                        g.branches.clear();
                        g.default_branch = None;
                        g.commits.clear();
                        g.next_commit_offset = None;
                        g.working_files.clear();
                        g.uncommitted_files.clear();
                        g.scope_files.clear();
                        g.parsed_scope_diffs.clear();
                        g.checked_commit_paths.clear();
                        g.selected_change_path = None;
                        g.selected_diff_text.clear();
                        g.full_unified_diff.clear();
                        g.selected_file_is_binary = false;
                        g.revision_seq = g.revision_seq.saturating_add(1);
                    }
                    drop(g);
                    wake.wake();
                    return Ok(());
                }
            }
        }
    } else if caps.supports(WorkspaceMethod::GitStatus) {
        repositories.push(WorkspaceGitRepository {
            repository_root: String::new(),
            relative_path: String::new(),
            name: "Workspace".to_owned(),
            branch: None,
            head: None,
            detached: false,
            upstream: None,
            uncommitted_count: 0,
        });
    } else {
        let mut g = state.lock().expect("ws lock");
        if g.connection_id == conn_id && g.workspace_id == ws_id && g.git_load_gen == load_gen {
            g.git_status_state = WorkspaceGitStatusState::Unavailable(
                "Git review is unavailable for this endpoint.".into(),
            );
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        drop(g);
        wake.wake();
        return Ok(());
    }

    let selected_repo = existing_selected_repo
        .filter(|sel| repositories.iter().any(|r| &r.repository_root == sel))
        .unwrap_or_else(|| repositories[0].repository_root.clone());
    let repo_rel = repositories
        .iter()
        .find(|r| r.repository_root == selected_repo)
        .map(|r| r.relative_path.clone())
        .filter(|rel| !rel.is_empty());

    let with_repo_path = |mut obj: Value| -> Value {
        if let Some(rel) = &repo_rel {
            obj["repositoryPath"] = Value::String(rel.clone());
        }
        obj
    };

    let mut git_branch = "main".to_owned();
    let mut git_head: Option<String> = None;
    let mut git_detached = false;
    let mut git_upstream: Option<String> = None;
    let mut git_revision = "r1".to_owned();
    let mut uncommitted_files = Vec::new();
    let mut working_files = Vec::new();

    if caps.supports(WorkspaceMethod::GitStatus) {
        match endpoint
            .call(
                WorkspaceMethod::GitStatus,
                with_repo_path(json!({ "workspaceId": ws_id })),
                &format!("wse-git-status-{load_gen}"),
            )
            .await
        {
            Err(err) => {
                let git_st = classify_git_error(&err);
                let mut g = state.lock().expect("ws lock");
                if g.connection_id == conn_id
                    && g.workspace_id == ws_id
                    && g.git_load_gen == load_gen
                {
                    g.git_status_state = git_st;
                    g.repositories = repositories;
                    g.selected_repository_path = Some(selected_repo);
                    g.revision_seq = g.revision_seq.saturating_add(1);
                }
                drop(g);
                wake.wake();
                return Err(err);
            }
            Ok(status_val) => {
                git_detached = status_val["detached"].as_bool().unwrap_or(false);
                git_head = status_val["head"].as_str().map(str::to_owned);
                git_upstream = status_val["upstream"].as_str().map(str::to_owned);
                git_branch = status_val["branch"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        if git_detached {
                            "Detached HEAD".to_owned()
                        } else if git_head.is_none() {
                            "Unborn branch".to_owned()
                        } else {
                            "HEAD".to_owned()
                        }
                    });
                git_revision = status_val["revision"]
                    .as_str()
                    .or(git_head.as_deref())
                    .unwrap_or("unborn")
                    .to_owned();

                if let Some(arr) = status_val["changes"].as_array() {
                    for c in arr {
                        let Some(path) = c["path"].as_str() else {
                            continue;
                        };
                        let original_path = c["originalPath"].as_str().map(str::to_owned);
                        let kind = c["kind"].as_str().unwrap_or("ordinary").to_owned();
                        let index_status = c["indexStatus"].as_str().unwrap_or(".").to_owned();
                        let work_tree_status =
                            c["workTreeStatus"].as_str().unwrap_or(".").to_owned();
                        let is_conflict = c["isConflict"].as_bool().unwrap_or(false);
                        let badge = if is_conflict {
                            "U".to_owned()
                        } else if kind == "untracked" {
                            "?".to_owned()
                        } else if kind == "renamed" {
                            "R".to_owned()
                        } else if kind == "copied" {
                            "C".to_owned()
                        } else if work_tree_status != "." {
                            work_tree_status.clone()
                        } else {
                            index_status.clone()
                        };
                        let (add, del, is_bin) = navigator_uncommitted
                            .get(path)
                            .cloned()
                            .unwrap_or((None, None, false));
                        uncommitted_files.push(WorkspaceGitFileChange {
                            path: path.to_owned(),
                            original_path,
                            kind: kind.clone(),
                            status_badge: badge,
                            index_status,
                            work_tree_status,
                            additions: add,
                            deletions: del,
                            is_binary: is_bin,
                            is_conflict,
                        });
                        working_files.push(WorkspaceChangedItem {
                            path: path.to_owned(),
                            status: kind,
                            additions: add.unwrap_or(0),
                            deletions: del.unwrap_or(0),
                        });
                    }
                } else if let Some(arr) = status_val["files"].as_array() {
                    for f in arr {
                        let Some(path) = f["path"].as_str() else {
                            continue;
                        };
                        let st = f["status"].as_str().unwrap_or("modified").to_owned();
                        let add = f["additions"].as_u64().unwrap_or(0);
                        let del = f["deletions"].as_u64().unwrap_or(0);
                        uncommitted_files.push(WorkspaceGitFileChange {
                            path: path.to_owned(),
                            original_path: None,
                            kind: st.clone(),
                            status_badge: "M".to_owned(),
                            index_status: ".".to_owned(),
                            work_tree_status: "M".to_owned(),
                            additions: Some(add),
                            deletions: Some(del),
                            is_binary: false,
                            is_conflict: false,
                        });
                        working_files.push(WorkspaceChangedItem {
                            path: path.to_owned(),
                            status: st,
                            additions: add,
                            deletions: del,
                        });
                    }
                }
            }
        }
    }

    let mut branches = Vec::new();
    let mut default_branch = None;
    if caps.supports(WorkspaceMethod::GitBranches)
        && let Ok(b_val) = endpoint
            .call(
                WorkspaceMethod::GitBranches,
                with_repo_path(json!({ "workspaceId": ws_id })),
                &format!("wse-git-branches-{load_gen}"),
            )
            .await
    {
        default_branch = b_val["defaultBranch"].as_str().map(str::to_owned);
        if let Some(arr) = b_val["branches"].as_array() {
            for b in arr {
                let Some(name) = b["name"].as_str() else {
                    continue;
                };
                branches.push(WorkspaceGitBranch {
                    name: name.to_owned(),
                    is_current: b["isCurrent"].as_bool().unwrap_or(false),
                    upstream: b["upstream"].as_str().map(str::to_owned),
                    head: b["head"].as_str().unwrap_or("").to_owned(),
                    is_merged: b["isMerged"].as_bool(),
                    ahead_of_upstream: b["aheadOfUpstream"].as_u64(),
                    behind_upstream: b["behindUpstream"].as_u64(),
                });
            }
        }
    }

    let mut commits = Vec::new();
    let mut next_commit_offset = None;
    let mut commit_log_head = None;
    if caps.supports(WorkspaceMethod::GitLog)
        && let Ok(log_val) = endpoint
            .call(
                WorkspaceMethod::GitLog,
                with_repo_path(json!({ "workspaceId": ws_id, "limit": 50, "offset": 0 })),
                &format!("wse-git-log-{load_gen}"),
            )
            .await
    {
        commit_log_head = log_val["head"].as_str().map(str::to_owned);
        next_commit_offset = log_val["nextOffset"].as_u64();
        commits = parse_git_commits(&log_val);
    }

    let scope_params = {
        let mut g = state.lock().expect("ws lock");
        if g.connection_id != conn_id || g.workspace_id != ws_id || g.git_load_gen != load_gen {
            return Ok(());
        }
        g.git_status_state = WorkspaceGitStatusState::Ready;
        g.repositories = repositories;
        g.selected_repository_path = Some(selected_repo);
        g.git_branch = git_branch;
        g.git_head = git_head;
        g.git_detached = git_detached;
        g.git_upstream = git_upstream;
        g.git_revision = git_revision;
        g.branches = branches;
        g.default_branch = default_branch;
        g.commits = commits;
        g.next_commit_offset = next_commit_offset;
        g.commit_log_head = commit_log_head;
        g.working_files = working_files;
        let valid_uncommitted: BTreeSet<String> = uncommitted_files
            .iter()
            .filter(|f| !f.is_conflict)
            .map(|f| f.path.clone())
            .collect();
        if !g.commit_selection_initialized {
            g.checked_commit_paths = valid_uncommitted;
            g.commit_selection_initialized = !uncommitted_files.is_empty();
        } else {
            g.checked_commit_paths
                .retain(|p| valid_uncommitted.contains(p));
        }
        g.uncommitted_files = uncommitted_files;
        if g.selected_commit_id.is_none() {
            g.selected_commit_id = g
                .commits
                .first()
                .map(|c| c.id.clone())
                .or_else(|| g.git_head.clone());
        }
        if g.base_branch.is_none() {
            g.base_branch = g
                .default_branch
                .clone()
                .or_else(|| g.git_upstream.clone())
                .or_else(|| {
                    g.branches
                        .iter()
                        .find(|b| !b.is_current)
                        .map(|b| b.name.clone())
                });
        }
        g.diff_load_gen = g.diff_load_gen.saturating_add(1);
        g.revision_seq = g.revision_seq.saturating_add(1);
        extract_reload_scope_params(&g)
    };

    reload_scope_diff_task(state, endpoint, wake, scope_params).await
}

async fn reload_scope_diff_task(
    state: Arc<Mutex<WorkspaceUiState>>,
    endpoint: Arc<dyn WorkspaceServiceEndpoint>,
    wake: Arc<dyn UiWakeNotifier>,
    params: ReloadScopeParams,
) -> tekes_agent_contract::Result<()> {
    let ReloadScopeParams {
        conn_id,
        ws_id,
        load_gen,
        repo_root_opt,
        repo_rel,
        scope,
        selected_commit_id,
        base_branch,
        default_branch,
        git_head,
        git_upstream,
        git_revision,
        uncommitted_files,
        active_session_id,
        selected_turn_id,
        prev_selected_file,
        caps_opt,
    } = params;

    if matches!(scope, ChangesScope::LastTurn) {
        let (Some(sid), Some(tid)) = (active_session_id, selected_turn_id) else {
            let mut g = state.lock().expect("ws lock");
            if g.connection_id == conn_id && g.workspace_id == ws_id && g.git_load_gen == load_gen {
                g.scope_files.clear();
                g.parsed_scope_diffs.clear();
                g.selected_change_path = None;
                g.selected_diff_text.clear();
                g.full_unified_diff.clear();
                g.selected_diff_revision = "turn-none".into();
                g.selected_file_is_binary = false;
                g.scope_notice =
                    Some("No recorded turn is available for this conversation.".into());
                g.revision_seq = g.revision_seq.saturating_add(1);
            }
            drop(g);
            wake.wake();
            return Ok(());
        };
        let turn_res = endpoint
            .call(
                WorkspaceMethod::TurnChanges,
                json!({
                    "workspaceId": ws_id,
                    "sessionId": sid,
                    "turnId": tid,
                    "includeDiff": true,
                }),
                &format!("wse-turn-changes-{load_gen}"),
            )
            .await;
        match turn_res {
            Err(err) => {
                let mut g = state.lock().expect("ws lock");
                if g.connection_id == conn_id
                    && g.workspace_id == ws_id
                    && g.git_load_gen == load_gen
                {
                    g.scope_files.clear();
                    g.parsed_scope_diffs.clear();
                    g.selected_change_path = None;
                    g.selected_diff_text.clear();
                    g.full_unified_diff.clear();
                    g.scope_notice = Some(format_workspace_error(&err));
                    g.revision_seq = g.revision_seq.saturating_add(1);
                }
                drop(g);
                wake.wake();
                return Err(err);
            }
            Ok(val) => {
                let tc: WorkspaceTurnChanges = serde_json::from_value(val)?;
                let rev = format!("turn-{}-r{}", tc.turn_id, tc.revision);
                let mut files = Vec::new();
                let mut parsed_map = BTreeMap::new();
                let mut combined = String::new();
                let repo_prefix = repo_root_opt
                    .as_deref()
                    .filter(|r| !r.is_empty())
                    .map(|r| format!("{}/", r.trim_end_matches('/')));

                for f in &tc.files {
                    let display_path = match &repo_prefix {
                        Some(pref) if f.path.starts_with(pref) => {
                            f.path.trim_start_matches(pref).to_owned()
                        }
                        _ => f.path.clone(),
                    };
                    let diff_text = f.unified_diff.clone().unwrap_or_default();
                    if !diff_text.is_empty() {
                        if !combined.is_empty() {
                            combined.push('\n');
                        }
                        combined.push_str(&diff_text);
                    }
                    let add = f.additions;
                    let del = f.deletions;
                    let is_bin = diff_text
                        .lines()
                        .any(|l| l.starts_with("Binary files ") && l.ends_with(" differ"));
                    parsed_map.insert(
                        display_path.clone(),
                        ParsedFileDiff {
                            path: display_path.clone(),
                            original_path: None,
                            is_binary: is_bin,
                            additions: add.unwrap_or(0),
                            deletions: del.unwrap_or(0),
                            unified_diff: diff_text,
                        },
                    );
                    files.push(WorkspaceGitFileChange {
                        path: display_path,
                        original_path: None,
                        kind: f.state.clone(),
                        status_badge: "T".to_owned(),
                        index_status: ".".to_owned(),
                        work_tree_status: "M".to_owned(),
                        additions: add,
                        deletions: del,
                        is_binary: is_bin,
                        is_conflict: false,
                    });
                }
                let next_selected = prev_selected_file
                    .filter(|p| files.iter().any(|f| &f.path == p))
                    .or_else(|| files.first().map(|f| f.path.clone()));
                let (sel_diff, sel_bin) = next_selected
                    .as_deref()
                    .and_then(|p| parsed_map.get(p))
                    .map(|d| (d.unified_diff.clone(), d.is_binary))
                    .unwrap_or_default();
                let notice = match tc.state.as_str() {
                    "available" if files.is_empty() => {
                        Some(format!("No recorded edits in Turn {}.", tc.turn_id))
                    }
                    "available" => None,
                    "unobserved" => Some(format!("No recorded edits in Turn {}.", tc.turn_id)),
                    other => Some(format!(
                        "Recorded edits for Turn {} are {} (incomplete diff).",
                        tc.turn_id, other
                    )),
                };

                let mut g = state.lock().expect("ws lock");
                if g.connection_id == conn_id
                    && g.workspace_id == ws_id
                    && g.git_load_gen == load_gen
                {
                    g.turn_changes = Some(tc);
                    g.scope_files = files;
                    g.parsed_scope_diffs = parsed_map;
                    g.selected_change_path = next_selected;
                    g.selected_diff_text = sel_diff.clone();
                    g.selected_diff_revision = rev;
                    g.selected_diff_digest = sha256_prefixed(sel_diff.as_bytes());
                    g.selected_file_is_binary = sel_bin;
                    g.full_unified_diff = combined;
                    g.diff_truncated = false;
                    g.scope_notice = notice;
                    g.revision_seq = g.revision_seq.saturating_add(1);
                }
                drop(g);
                wake.wake();
                return Ok(());
            }
        }
    }

    let Some(git_scope) = scope.git_scope() else {
        return Ok(());
    };
    let revision_arg = match scope {
        ChangesScope::Committed => selected_commit_id.clone().or_else(|| git_head.clone()),
        ChangesScope::Branch => base_branch
            .clone()
            .or(default_branch)
            .or(git_upstream.clone()),
        _ => None,
    };
    if matches!(scope, ChangesScope::Committed) && revision_arg.is_none() {
        let mut g = state.lock().expect("ws lock");
        if g.connection_id == conn_id && g.workspace_id == ws_id && g.git_load_gen == load_gen {
            g.scope_files.clear();
            g.parsed_scope_diffs.clear();
            g.selected_change_path = None;
            g.selected_diff_text.clear();
            g.full_unified_diff.clear();
            g.selected_diff_revision = "unborn".into();
            g.selected_file_is_binary = false;
            g.scope_notice = Some("No commits yet in this repository.".into());
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        drop(g);
        wake.wake();
        return Ok(());
    }
    if matches!(scope, ChangesScope::Branch) && revision_arg.is_none() {
        let mut g = state.lock().expect("ws lock");
        if g.connection_id == conn_id && g.workspace_id == ws_id && g.git_load_gen == load_gen {
            g.scope_files.clear();
            g.parsed_scope_diffs.clear();
            g.selected_change_path = None;
            g.selected_diff_text.clear();
            g.full_unified_diff.clear();
            g.selected_diff_revision = git_revision;
            g.selected_file_is_binary = false;
            g.scope_notice = Some("Select a comparison branch.".into());
            g.revision_seq = g.revision_seq.saturating_add(1);
        }
        drop(g);
        wake.wake();
        return Ok(());
    }

    let supports_git_diff = caps_opt
        .as_ref()
        .is_none_or(|c| c.supports(WorkspaceMethod::GitDiff));
    if !supports_git_diff {
        return Ok(());
    }

    let mut payload = json!({
        "workspaceId": ws_id,
        "scope": git_scope,
    });
    if let Some(rel) = &repo_rel {
        payload["repositoryPath"] = Value::String(rel.clone());
    }
    if let Some(rev) = &revision_arg {
        payload["revision"] = Value::String(rev.clone());
    }
    let diff_res = endpoint
        .call(
            WorkspaceMethod::GitDiff,
            payload,
            &format!("wse-git-diff-{load_gen}"),
        )
        .await;
    let val = match diff_res {
        Ok(v) => v,
        Err(err) => {
            let mut g = state.lock().expect("ws lock");
            if g.connection_id == conn_id && g.workspace_id == ws_id && g.git_load_gen == load_gen {
                g.scope_files.clear();
                g.parsed_scope_diffs.clear();
                g.selected_change_path = None;
                g.selected_diff_text.clear();
                g.full_unified_diff.clear();
                g.scope_notice = Some(format_workspace_error(&err));
                g.revision_seq = g.revision_seq.saturating_add(1);
            }
            drop(g);
            wake.wake();
            return Err(err);
        }
    };

    let mut combined_diff = val["unifiedDiff"]
        .as_str()
        .or_else(|| val["diff"].as_str())
        .unwrap_or("")
        .to_owned();
    let mut truncated = val["truncated"].as_bool().unwrap_or(false);

    if matches!(scope, ChangesScope::Uncommitted | ChangesScope::Unstaged) {
        let untracked_paths: Vec<String> = uncommitted_files
            .iter()
            .filter(|f| f.kind == "untracked")
            .map(|f| f.path.clone())
            .collect();
        if !untracked_paths.is_empty() {
            let mut ut_payload = json!({
                "workspaceId": ws_id,
                "scope": git_scope,
                "paths": untracked_paths,
            });
            if let Some(rel) = &repo_rel {
                ut_payload["repositoryPath"] = Value::String(rel.clone());
            }
            if let Ok(ut_val) = endpoint
                .call(
                    WorkspaceMethod::GitDiff,
                    ut_payload,
                    &format!("wse-git-diff-untracked-{load_gen}"),
                )
                .await
            {
                let ut_diff = ut_val["unifiedDiff"].as_str().unwrap_or("");
                if !ut_diff.is_empty() {
                    if !combined_diff.is_empty() && !combined_diff.ends_with('\n') {
                        combined_diff.push('\n');
                    }
                    combined_diff.push_str(ut_diff);
                }
                truncated |= ut_val["truncated"].as_bool().unwrap_or(false);
            }
        }
    }

    let parsed_list = parse_multi_file_unified_diff(&combined_diff);
    let mut parsed_map = BTreeMap::new();
    for p in &parsed_list {
        parsed_map.insert(p.path.clone(), p.clone());
    }

    let mut scope_files = Vec::new();
    let mut seen = BTreeSet::new();
    let status_map: BTreeMap<String, WorkspaceGitFileChange> = uncommitted_files
        .iter()
        .map(|f| (f.path.clone(), f.clone()))
        .collect();

    for p in &parsed_list {
        seen.insert(p.path.clone());
        if let Some(existing) = status_map.get(&p.path) {
            let mut item = existing.clone();
            if item.additions.is_none() {
                item.additions = Some(p.additions);
            }
            if item.deletions.is_none() {
                item.deletions = Some(p.deletions);
            }
            item.is_binary |= p.is_binary;
            scope_files.push(item);
        } else {
            scope_files.push(WorkspaceGitFileChange {
                path: p.path.clone(),
                original_path: p.original_path.clone(),
                kind: "diff".to_owned(),
                status_badge: if p.original_path.is_some() {
                    "R".to_owned()
                } else if p.deletions > 0 && p.additions == 0 {
                    "D".to_owned()
                } else if p.additions > 0 && p.deletions == 0 {
                    "A".to_owned()
                } else {
                    "M".to_owned()
                },
                index_status: ".".to_owned(),
                work_tree_status: "M".to_owned(),
                additions: Some(p.additions),
                deletions: Some(p.deletions),
                is_binary: p.is_binary,
                is_conflict: false,
            });
        }
    }

    if matches!(
        scope,
        ChangesScope::Uncommitted | ChangesScope::Unstaged | ChangesScope::Staged
    ) {
        for f in &uncommitted_files {
            let include = match scope {
                ChangesScope::Uncommitted => true,
                ChangesScope::Staged => f.index_status != "." && f.index_status != "?",
                ChangesScope::Unstaged => {
                    f.kind == "untracked"
                        || (f.work_tree_status != "." && f.work_tree_status != " ")
                }
                _ => false,
            };
            if include && seen.insert(f.path.clone()) {
                scope_files.push(f.clone());
            }
        }
    }

    let diff_rev = match scope {
        ChangesScope::Committed => revision_arg.as_deref().unwrap_or(&git_revision).to_owned(),
        ChangesScope::Branch => format!(
            "branch:{}@{}",
            revision_arg.as_deref().unwrap_or("base"),
            git_head.as_deref().unwrap_or("HEAD")
        ),
        _ => val["revision"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| git_revision.clone()),
    };

    let next_selected = prev_selected_file
        .filter(|p| scope_files.iter().any(|f| &f.path == p))
        .or_else(|| scope_files.first().map(|f| f.path.clone()));
    let (sel_diff, sel_bin) = next_selected
        .as_deref()
        .and_then(|p| parsed_map.get(p))
        .map(|d| (d.unified_diff.clone(), d.is_binary))
        .unwrap_or_default();
    let empty_notice = if truncated {
        Some("Diff is truncated; totals cover the displayed portion.".into())
    } else if scope_files.is_empty() {
        Some(match scope {
            ChangesScope::Uncommitted => "Working tree is clean (no uncommitted changes).".into(),
            ChangesScope::Staged => "No staged changes in index.".into(),
            ChangesScope::Unstaged => "No unstaged changes in working tree.".into(),
            ChangesScope::Committed => "Selected commit has no file diff.".into(),
            ChangesScope::Branch => "No differences against comparison branch.".into(),
            ChangesScope::LastTurn => "No recorded edits in turn.".into(),
        })
    } else {
        None
    };

    let mut g = state.lock().expect("ws lock");
    if g.connection_id != conn_id || g.workspace_id != ws_id || g.git_load_gen != load_gen {
        return Ok(());
    }
    g.scope_files = scope_files;
    g.parsed_scope_diffs = parsed_map;
    g.selected_change_path = next_selected;
    g.selected_diff_text = sel_diff.clone();
    g.selected_diff_revision = diff_rev;
    g.selected_diff_digest = sha256_prefixed(sel_diff.as_bytes());
    g.selected_file_is_binary = sel_bin;
    g.full_unified_diff = combined_diff;
    g.diff_truncated = truncated;
    g.scope_notice = empty_notice;
    g.revision_seq = g.revision_seq.saturating_add(1);
    drop(g);
    wake.wake();
    Ok(())
}

async fn load_artifact_task(
    state: Arc<Mutex<WorkspaceUiState>>,
    endpoint: Arc<dyn WorkspaceServiceEndpoint>,
    wake: Arc<dyn UiWakeNotifier>,
    conn_id: String,
    ws_id: String,
    path: String,
    art_gen: u64,
) -> LoadedArtifact {
    let result = endpoint
        .call(
            WorkspaceMethod::FilesRead,
            json!({
                "workspaceId": ws_id,
                "path": path,
                "maxBytes": BOUNDED_PREVIEW_BYTES,
            }),
            &format!("wse-read-artifact-{art_gen}"),
        )
        .await;

    let artifact = match result {
        Err(err) => LoadedArtifact {
            workspace_id: ws_id.clone(),
            path: path.clone(),
            revision: "err".into(),
            digest: String::new(),
            content: LoadedArtifactContent::Error(err.to_string()),
        },
        Ok(val) => {
            let parsed: tekes_agent_contract::Result<WorkspaceFileContent> =
                serde_json::from_value(val).map_err(Into::into);
            match parsed {
                Err(err) => LoadedArtifact {
                    workspace_id: ws_id.clone(),
                    path: path.clone(),
                    revision: "err".into(),
                    digest: String::new(),
                    content: LoadedArtifactContent::Error(err.to_string()),
                },
                Ok(file) => tokio::task::spawn_blocking(move || decode_artifact(&file))
                    .await
                    .unwrap_or_else(|err| LoadedArtifact {
                        workspace_id: ws_id.clone(),
                        path: path.clone(),
                        revision: "err".into(),
                        digest: String::new(),
                        content: LoadedArtifactContent::Error(err.to_string()),
                    }),
            }
        }
    };
    let applied = {
        let mut g = state.lock().expect("ws lock");
        if g.connection_id == conn_id
            && g.workspace_id == ws_id
            && g.artifact_generations.get(&path).copied() == Some(art_gen)
        {
            g.loaded_artifacts.insert(path, artifact.clone());
            g.revision_seq = g.revision_seq.saturating_add(1);
            true
        } else {
            false
        }
    };
    if applied {
        wake.wake();
    }
    artifact
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};
    use tokio::sync::oneshot;

    #[derive(Default)]
    struct CountingWake {
        count: AtomicUsize,
    }

    impl UiWakeNotifier for CountingWake {
        fn wake(&self) {
            self.count.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn wait_until(label: &str, mut cond: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if cond() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for: {label}");
    }

    struct DelayedMockEndpoint {
        gates: Mutex<BTreeMap<String, VecDeque<oneshot::Receiver<()>>>>,
        artifact_texts: Mutex<BTreeMap<String, VecDeque<(String, String)>>>,
        diff_texts: Mutex<BTreeMap<String, VecDeque<String>>>,
        committed: Mutex<Vec<String>>,
        calls: Mutex<Vec<String>>,
    }

    impl DelayedMockEndpoint {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                gates: Mutex::new(BTreeMap::new()),
                artifact_texts: Mutex::new(BTreeMap::new()),
                diff_texts: Mutex::new(BTreeMap::new()),
                committed: Mutex::new(Vec::new()),
                calls: Mutex::new(Vec::new()),
            })
        }

        fn arm_gate(&self, key: &str) -> oneshot::Sender<()> {
            let (tx, rx) = oneshot::channel();
            self.gates
                .lock()
                .expect("gates lock")
                .entry(key.to_owned())
                .or_default()
                .push_back(rx);
            tx
        }

        fn push_artifact(&self, path: &str, rev: &str, text: &str) {
            self.artifact_texts
                .lock()
                .expect("art lock")
                .entry(path.to_owned())
                .or_default()
                .push_back((rev.to_owned(), text.to_owned()));
        }

        fn push_diff(&self, key: &str, diff: &str) {
            self.diff_texts
                .lock()
                .expect("diff lock")
                .entry(key.to_owned())
                .or_default()
                .push_back(diff.to_owned());
        }

        fn take_gate(&self, key: &str) -> Option<oneshot::Receiver<()>> {
            self.gates
                .lock()
                .expect("gates lock")
                .get_mut(key)
                .and_then(VecDeque::pop_front)
        }
    }

    #[async_trait]
    impl WorkspaceServiceEndpoint for DelayedMockEndpoint {
        fn connection_id(&self) -> &str {
            "mock-conn"
        }

        async fn call(
            &self,
            method: WorkspaceMethod,
            payload: Value,
            _rpc_id: &str,
        ) -> tekes_agent_contract::Result<Value> {
            self.calls
                .lock()
                .expect("calls lock")
                .push(format!("{method:?}:{payload}"));
            match method {
                WorkspaceMethod::Capabilities => {
                    if let Some(rx) = self.take_gate("caps") {
                        let _ = rx.await;
                    }
                    Ok(serde_json::to_value(WorkspaceServiceCapabilities {
                        version: 1,
                        methods: vec![
                            "capabilities".into(),
                            "filesList".into(),
                            "filesSearch".into(),
                            "filesRead".into(),
                            "gitChangesNavigator".into(),
                            "gitRepository".into(),
                            "gitStatus".into(),
                            "gitBranches".into(),
                            "gitLog".into(),
                            "gitDiff".into(),
                            "gitCommit".into(),
                            "gitChangeBranch".into(),
                        ],
                        mutations: true,
                        allowed_git_operations: Some(vec![
                            "commit".into(),
                            "branch.create".into(),
                            "branch.switch".into(),
                        ]),
                        turn_changes: false,
                    })?)
                }
                WorkspaceMethod::FilesList => {
                    let path = payload["path"].as_str().unwrap_or("").to_owned();
                    if let Some(rx) = self.take_gate(&format!("list:{path}")) {
                        let _ = rx.await;
                    }
                    let entries = if path.is_empty() {
                        vec![
                            json!({"name": "dir-a", "path": "dir-a", "kind": "directory", "hidden": false}),
                            json!({"name": "root.rs", "path": "root.rs", "kind": "file", "hidden": false}),
                        ]
                    } else {
                        let file_name = format!("{path}-item.rs");
                        vec![json!({
                            "name": file_name,
                            "path": format!("{path}/{path}-item.rs"),
                            "kind": "file",
                            "hidden": false
                        })]
                    };
                    Ok(json!({
                        "workspaceId": payload["workspaceId"],
                        "path": path,
                        "entries": entries,
                        "truncated": false
                    }))
                }
                WorkspaceMethod::FilesSearch => {
                    let query = payload["query"].as_str().unwrap_or("").to_owned();
                    if let Some(rx) = self.take_gate(&format!("search:{query}")) {
                        let _ = rx.await;
                    }
                    Ok(json!({
                        "workspaceId": payload["workspaceId"],
                        "path": "",
                        "entries": [{
                            "name": format!("{query}.rs"),
                            "path": format!("hits/{query}.rs"),
                            "kind": "file",
                            "hidden": false
                        }],
                        "truncated": false
                    }))
                }
                WorkspaceMethod::FilesRead => {
                    let path = payload["path"].as_str().unwrap_or("").to_owned();
                    let (rev, body) = self
                        .artifact_texts
                        .lock()
                        .expect("art lock")
                        .get_mut(&path)
                        .and_then(VecDeque::pop_front)
                        .unwrap_or_else(|| ("r1".to_owned(), format!("content of {path}")));
                    if let Some(rx) = self.take_gate(&format!("read:{path}")) {
                        let _ = rx.await;
                    }
                    Ok(json!({
                        "workspaceId": payload["workspaceId"],
                        "path": path,
                        "encoding": "base64",
                        "content": STANDARD.encode(body.as_bytes()),
                        "size": body.len(),
                        "truncated": false,
                        "revision": rev
                    }))
                }
                WorkspaceMethod::GitChangesNavigator => Ok(json!({
                    "workspaceId": payload["workspaceId"],
                    "repositories": [{
                        "repositoryRoot": "/repo",
                        "name": "repo",
                        "branch": "main",
                        "head": "abc12345",
                        "detached": false,
                        "uncommitted": [
                            {"path": "a.rs", "additions": 1, "deletions": 0, "isBinary": false},
                            {"path": "b.rs", "additions": 2, "deletions": 0, "isBinary": false}
                        ]
                    }]
                })),
                WorkspaceMethod::GitStatus => Ok(json!({
                    "workspaceId": payload["workspaceId"],
                    "branch": "main",
                    "head": "abc12345",
                    "detached": false,
                    "revision": "rev-1",
                    "changes": [
                        {"path": "a.rs", "kind": "modified", "indexStatus": "M", "workTreeStatus": "M", "isConflict": false},
                        {"path": "b.rs", "kind": "modified", "indexStatus": "M", "workTreeStatus": "M", "isConflict": false}
                    ]
                })),
                WorkspaceMethod::GitBranches => Ok(json!({
                    "defaultBranch": "main",
                    "branches": [
                        {"name": "main", "isCurrent": true, "head": "abc12345"},
                        {"name": "feat/next", "isCurrent": false, "head": "def67890"}
                    ]
                })),
                WorkspaceMethod::GitLog => {
                    if let Some(rx) = self.take_gate("git_log") {
                        let _ = rx.await;
                    }
                    let offset = payload["offset"].as_u64().unwrap_or(0);
                    Ok(json!({
                        "head": "abc12345",
                        "commits": [{
                            "id": format!("commit-{offset}"),
                            "author": "Dev",
                            "date": "2026-01-01",
                            "subject": format!("msg-{offset}")
                        }],
                        "nextOffset": offset + 50
                    }))
                }
                WorkspaceMethod::GitDiff => {
                    let scope = payload["scope"].as_str().unwrap_or("all");
                    let single_path = payload["paths"]
                        .as_array()
                        .and_then(|arr| arr.first())
                        .and_then(Value::as_str);
                    let key = if let Some(p) = single_path {
                        format!("diff_path:{p}")
                    } else {
                        format!("diff_scope:{scope}")
                    };
                    let diff_text = self
                        .diff_texts
                        .lock()
                        .expect("diff lock")
                        .get_mut(&key)
                        .and_then(VecDeque::pop_front)
                        .unwrap_or_else(|| {
                            let target = single_path.unwrap_or("a.rs");
                            format!(
                                "diff --git a/{target} b/{target}\n--- a/{target}\n+++ b/{target}\n@@ -1 +1 @@\n-old\n+new {key}\n"
                            )
                        });
                    if let Some(rx) = self.take_gate(&key) {
                        let _ = rx.await;
                    }
                    Ok(json!({
                        "workspaceId": payload["workspaceId"],
                        "revision": "rev-1",
                        "unifiedDiff": diff_text,
                        "truncated": false,
                        "isBinary": false
                    }))
                }
                WorkspaceMethod::GitCommit => {
                    if let Some(rx) = self.take_gate("commit") {
                        let _ = rx.await;
                    }
                    let msg = payload["message"].as_str().unwrap_or("").to_owned();
                    self.committed
                        .lock()
                        .expect("committed lock")
                        .push(msg.clone());
                    Ok(json!({
                        "shortCommit": "deadbeef",
                        "subject": msg
                    }))
                }
                WorkspaceMethod::GitChangeBranch => {
                    if let Some(rx) = self.take_gate("branch") {
                        let _ = rx.await;
                    }
                    Ok(json!({ "ok": true }))
                }
                _ => Ok(json!({})),
            }
        }
    }

    #[test]
    fn interactive_click_methods_never_block_on_non_tokio_thread() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ep = DelayedMockEndpoint::new();
        let wake = Arc::new(CountingWake::default());
        let ws = WorkspaceBinding::new(
            "ws-nonblock",
            Arc::clone(&ep) as Arc<dyn WorkspaceServiceEndpoint>,
            rt.handle().clone(),
            Arc::clone(&wake) as Arc<dyn UiWakeNotifier>,
        );
        ws.refresh_all_blocking().unwrap();

        let list_gate = ep.arm_gate("list:slow-dir");
        let search_gate = ep.arm_gate("search:slow-q");
        let caps_gate = ep.arm_gate("caps");
        let read_gate = ep.arm_gate("read:slow.rs");
        let diff_gate = ep.arm_gate("diff_scope:staged");
        let path_diff_gate = ep.arm_gate("diff_path:uncached.rs");
        let log_gate = ep.arm_gate("git_log");
        let commit_gate = ep.arm_gate("commit");

        let ws_t = Arc::clone(&ws);
        std::thread::spawn(move || {
            assert!(Handle::try_current().is_err());
            let start = Instant::now();
            ws_t.navigate_to_dir_async("slow-dir");
            assert_eq!(ws_t.files_status(), WorkspaceFilesStatus::Loading);
            ws_t.go_to_parent_dir_async();
            ws_t.set_file_search_query_async("slow-q".into());
            ws_t.refresh_async(None);
            assert!(matches!(
                ws_t.snapshot_git_review().status_state,
                WorkspaceGitStatusState::Loading
            ));
            ws_t.load_artifact_async("slow.rs");
            ws_t.reload_artifact_async("slow.rs");
            assert!(matches!(
                ws_t.get_artifact("slow.rs").map(|a| a.content),
                Some(LoadedArtifactContent::Loading)
            ));
            ws_t.set_review_scope_async(ChangesScope::Staged);
            ws_t.select_change_and_load_diff_async("uncached.rs".into());
            ws_t.load_more_commits_async();
            assert!(
                start.elapsed() < Duration::from_millis(200),
                "async workspace actions must never block non-tokio thread"
            );
        })
        .join()
        .unwrap();

        // Release all first-batch gates before synchronous refresh so a racing
        // async task cannot leave `caps` or another gate blocking `refresh_all_blocking`.
        for gate in [
            list_gate,
            search_gate,
            caps_gate,
            read_gate,
            diff_gate,
            path_diff_gate,
            log_gate,
            commit_gate,
        ] {
            let _ = gate.send(());
        }
        // Also test commit busy indicator while commit RPC is paused.
        ws.refresh_all_blocking().unwrap();
        let commit_gate_2 = ep.arm_gate("commit");
        let ws_c = Arc::clone(&ws);
        std::thread::spawn(move || {
            assert!(Handle::try_current().is_err());
            ws_c.commit_checked_paths_async("feat: async commit");
            let snap = ws_c.snapshot_git_review();
            assert!(!snap.can_commit);
            assert!(!snap.can_change_branch);
            assert_eq!(snap.mutation_notice.as_deref(), Some("Committing changes…"));
        })
        .join()
        .unwrap();

        let _ = commit_gate_2.send(());
        wait_until("async commit completes and refreshes", || {
            let snap = ws.snapshot_git_review();
            snap.can_change_branch
                && snap
                    .mutation_notice
                    .as_deref()
                    .is_some_and(|n| n.starts_with("Committed deadbeef"))
        });
        assert_eq!(
            ep.committed.lock().unwrap().as_slice(),
            ["feat: async commit"]
        );
    }

    #[test]
    fn generation_fencing_drops_stale_files_dir_and_search_results() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ep = DelayedMockEndpoint::new();
        let wake = Arc::new(CountingWake::default());
        let ws = WorkspaceBinding::new(
            "ws-files-fence",
            Arc::clone(&ep) as Arc<dyn WorkspaceServiceEndpoint>,
            rt.handle().clone(),
            Arc::clone(&wake) as Arc<dyn UiWakeNotifier>,
        );

        let dir_a_gate = ep.arm_gate("list:dir-a");
        let ws_t = Arc::clone(&ws);
        std::thread::spawn(move || {
            assert!(Handle::try_current().is_err());
            ws_t.navigate_to_dir_async("dir-a");
            ws_t.navigate_to_dir_async("dir-b");
        })
        .join()
        .unwrap();

        wait_until("dir-b listing completes first", || {
            ws.current_dir() == "dir-b"
                && ws
                    .visible_tree_items()
                    .iter()
                    .any(|i| i.path == "dir-b/dir-b-item.rs")
        });

        // Release stale dir-a response and ensure dir-b stays authoritative.
        let _ = dir_a_gate.send(());
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(ws.current_dir(), "dir-b");
        let paths: Vec<String> = ws
            .visible_tree_items()
            .into_iter()
            .map(|i| i.path)
            .collect();
        assert_eq!(paths, vec!["dir-b/dir-b-item.rs"]);

        // Rapid search switch: alpha (slow) -> beta (fast), release alpha -> beta wins.
        let alpha_gate = ep.arm_gate("search:alpha");
        let ws_s = Arc::clone(&ws);
        std::thread::spawn(move || {
            assert!(Handle::try_current().is_err());
            ws_s.set_file_search_query_async("alpha".into());
            ws_s.set_file_search_query_async("beta".into());
        })
        .join()
        .unwrap();

        wait_until("beta search completes", || {
            ws.file_search_query() == "beta"
                && ws
                    .visible_tree_items()
                    .iter()
                    .any(|i| i.path == "hits/beta.rs")
        });
        let _ = alpha_gate.send(());
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(ws.file_search_query(), "beta");
        let search_paths: Vec<String> = ws
            .visible_tree_items()
            .into_iter()
            .map(|i| i.path)
            .collect();
        assert_eq!(search_paths, vec!["hits/beta.rs"]);
    }

    #[test]
    fn generation_fencing_drops_stale_git_scope_diff_and_artifact_results() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ep = DelayedMockEndpoint::new();
        let wake = Arc::new(CountingWake::default());
        let ws = WorkspaceBinding::new(
            "ws-git-fence",
            Arc::clone(&ep) as Arc<dyn WorkspaceServiceEndpoint>,
            rt.handle().clone(),
            Arc::clone(&wake) as Arc<dyn UiWakeNotifier>,
        );
        ws.refresh_all_blocking().unwrap();

        // 1. Rapid scope switch: Staged (delayed) -> Unstaged (fast).
        let staged_gate = ep.arm_gate("diff_scope:staged");
        ep.push_diff(
            "diff_scope:staged",
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-old\n+STALE_STAGED\n",
        );
        ep.push_diff(
            "diff_scope:unstaged",
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-old\n+CURRENT_UNSTAGED\n",
        );

        let ws_g = Arc::clone(&ws);
        std::thread::spawn(move || {
            assert!(Handle::try_current().is_err());
            ws_g.set_review_scope_async(ChangesScope::Staged);
            ws_g.set_review_scope_async(ChangesScope::Unstaged);
        })
        .join()
        .unwrap();

        wait_until("unstaged diff applied", || {
            let snap = ws.snapshot_git_review();
            snap.scope == ChangesScope::Unstaged
                && snap.selected_file_diff.contains("CURRENT_UNSTAGED")
        });
        let _ = staged_gate.send(());
        std::thread::sleep(Duration::from_millis(30));
        let snap = ws.snapshot_git_review();
        assert_eq!(snap.scope, ChangesScope::Unstaged);
        assert!(snap.selected_file_diff.contains("CURRENT_UNSTAGED"));
        assert!(!snap.selected_file_diff.contains("STALE_STAGED"));

        // 2. Rapid file diff click: uncached_old.rs (delayed) -> uncached_new.rs (fast).
        let old_diff_gate = ep.arm_gate("diff_path:uncached_old.rs");
        ep.push_diff("diff_path:uncached_old.rs", "+STALE_OLD_FILE_DIFF");
        ep.push_diff("diff_path:uncached_new.rs", "+CURRENT_NEW_FILE_DIFF");
        let ws_d = Arc::clone(&ws);
        std::thread::spawn(move || {
            assert!(Handle::try_current().is_err());
            ws_d.select_change_and_load_diff_async("uncached_old.rs".into());
            ws_d.select_change_and_load_diff_async("uncached_new.rs".into());
        })
        .join()
        .unwrap();
        wait_until("uncached_new.rs diff applied", || {
            let snap = ws.snapshot_git_review();
            snap.selected_file_path.as_deref() == Some("uncached_new.rs")
                && snap.selected_file_diff.contains("CURRENT_NEW_FILE_DIFF")
        });
        let _ = old_diff_gate.send(());
        std::thread::sleep(Duration::from_millis(30));
        let snap = ws.snapshot_git_review();
        assert_eq!(snap.selected_file_path.as_deref(), Some("uncached_new.rs"));
        assert!(snap.selected_file_diff.contains("CURRENT_NEW_FILE_DIFF"));
        assert!(!snap.selected_file_diff.contains("STALE_OLD_FILE_DIFF"));

        // 3. Rapid artifact reload: v1 (delayed) -> v2 (fast), release v1 -> v2 remains.
        let art_v1_gate = ep.arm_gate("read:doc.rs");
        ep.push_artifact("doc.rs", "r1", "STALE_V1_BODY");
        ep.push_artifact("doc.rs", "r2", "CURRENT_V2_BODY");
        let ws_a = Arc::clone(&ws);
        let ep_a = Arc::clone(&ep);
        std::thread::spawn(move || {
            assert!(Handle::try_current().is_err());
            ws_a.reload_artifact_async("doc.rs");
            // The endpoint assigns payloads in arrival order. Wait for the first
            // read to claim both v1 and its gate before issuing the fast reload.
            wait_until("doc.rs v1 blocked", || {
                ep_a.gates
                    .lock()
                    .expect("gates lock")
                    .get("read:doc.rs")
                    .is_some_and(VecDeque::is_empty)
            });
            ws_a.reload_artifact_async("doc.rs");
        })
        .join()
        .unwrap();

        wait_until("doc.rs v2 loaded", || {
            matches!(
                ws.get_artifact("doc.rs").map(|a| a.content),
                Some(LoadedArtifactContent::CodeText { text, .. }) if text == "CURRENT_V2_BODY"
            )
        });
        let _ = art_v1_gate.send(());
        std::thread::sleep(Duration::from_millis(30));
        assert!(matches!(
            ws.get_artifact("doc.rs").map(|a| a.content),
            Some(LoadedArtifactContent::CodeText { text, .. }) if text == "CURRENT_V2_BODY"
        ));
    }
}
