//! Shared workbench coordinator and `WindowWake` hub for `tekes-ui-app-host` containers.
//! Enforces zero-sibling-borrow coordination across `nav_bar`, `focus`, and `others`.

use crate::AgentLocale;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use tekes_agent_contract::{ArtifactSelectionReference, SessionAddress};
use tekes_agent_presentation::{
    ComposerArtifact, ComposerDestination, ComposerDraft, SelectionToken, SidebarWorkspaceEntry,
};
use tekes_agent_ui_bindings::{
    ArtifactOpenRequest, ChildRunBinding, ChildRunOpenRequest, ComposerQuoteRequest,
    DraftProjectTarget, HarnessSettingsBinding, RunWorkbenchBinding, SideChatBinding,
    SideChatOpenRequest, SidebarWorkbenchBinding, UiWakeNotifier, WorkbenchCommand,
    WorkspaceBinding,
};
use tekes_ui_app_host::{
    ContainerOpenRequest, NavigationActivation, NavigationActivationKind, navigation,
};
use tekes_ui_platform_macos::{WakeResult, WindowWake};

/// Thread-safe registry of active `WindowWake` handles; safe to clone into Tokio tasks.
#[derive(Debug, Default)]
pub struct AppHostWakeHub {
    wakes: Mutex<Vec<WindowWake>>,
    #[cfg(test)]
    notifications: std::sync::atomic::AtomicUsize,
}

impl AppHostWakeHub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn register(&self, wake: WindowWake) {
        let mut guard = self.wakes.lock().expect("wake hub lock poisoned");
        guard.push(wake);
    }

    pub fn active_wake_count(&self) -> usize {
        self.wakes.lock().expect("wake hub lock poisoned").len()
    }
}

impl UiWakeNotifier for AppHostWakeHub {
    fn wake(&self) {
        #[cfg(test)]
        self.notifications
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut guard = self.wakes.lock().expect("wake hub lock poisoned");
        guard.retain(|proxy| !matches!(proxy.wake(), WakeResult::Closed));
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveProjectContext {
    pub endpoint_id: String,
    pub workspace_id: String,
    pub cwd: String,
    pub label: String,
    pub is_remote: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedProjectInfo {
    pub project_id: String,
    pub endpoint_id: String,
    pub name: String,
    pub folders: Vec<String>,
    pub primary_folder: String,
    pub archived: bool,
    pub is_remote: bool,
    pub historical_folders: Vec<String>,
}

impl ManagedProjectInfo {
    pub fn owns_folder(&self, endpoint_id: &str, cwd: &str) -> bool {
        if self.endpoint_id != endpoint_id {
            return false;
        }
        let target = cwd.trim().trim_end_matches('/');
        if target.is_empty() {
            return false;
        }
        self.folders
            .iter()
            .chain(self.historical_folders.iter())
            .any(|p| p.trim().trim_end_matches('/') == target)
    }

    pub fn to_sidebar_entry(&self) -> SidebarWorkspaceEntry {
        SidebarWorkspaceEntry {
            workspace_id: self.project_id.clone(),
            label: self.name.clone(),
            path: Some(self.primary_folder.clone()),
            is_remote: self.is_remote,
            project_id: Some(self.project_id.clone()),
            folders: self.folders.clone(),
            historical_folders: self.historical_folders.clone(),
            archived: self.archived,
        }
    }
}

type WorkspaceResolverFn = Rc<dyn Fn(&str, &str, bool) -> anyhow::Result<Arc<WorkspaceBinding>>>;
type LocalFilesPickerFn = Rc<dyn Fn(Option<&str>) -> Vec<std::path::PathBuf>>;
type LocalPathPickerFn = Rc<dyn Fn(Option<&str>) -> Option<String>>;
type HostFolderPickerFn = Rc<dyn Fn(&str, Option<&str>) -> Option<String>>;
type ProjectChangedHookFn = Rc<dyn Fn(&ActiveProjectContext)>;
type CreateProjectHookFn =
    Rc<dyn Fn(&str, &str, &[String], Option<&str>, bool) -> Result<ManagedProjectInfo, String>>;
type UpdateProjectHookFn =
    Rc<dyn Fn(&str, &str, &[String], Option<&str>) -> Result<ManagedProjectInfo, String>>;
type SetProjectArchivedHookFn = Rc<dyn Fn(&str, bool) -> Result<ManagedProjectInfo, String>>;
type NewThreadHookFn = Rc<dyn Fn(&SharedAgentWorkbench, &str, &str, bool)>;
type OpenSettingsHookFn = Rc<dyn Fn()>;
type ClipboardHookFn = Rc<dyn Fn(&str)>;
type OpenExternalUrlHookFn = Rc<dyn Fn(&str)>;
type HostPollHookFn = Rc<dyn Fn(&SharedAgentWorkbench)>;

/// An explicit Send gesture, bound to the window's original selection.
#[derive(Clone)]
pub struct DraftSubmission {
    pub selection: SelectionToken,
    pub draft: ComposerDraft,
    pub project: DraftProjectTarget,
    source: Arc<RunWorkbenchBinding>,
    context_revision: u64,
}

impl DraftSubmission {
    pub fn has_attachments(&self) -> bool {
        self.draft
            .artifacts
            .iter()
            .any(|a| matches!(a, ComposerArtifact::Attachment { .. }))
    }
}

type DraftProjection = dyn Fn(&SharedAgentWorkbench, &ComposerDestination) -> Option<String>;
type DraftChoice = dyn Fn(&SharedAgentWorkbench, &ComposerDestination, &str);
type DraftRetarget = dyn Fn(&ComposerDestination, &ComposerDestination);
type DraftSend = dyn Fn(&SharedAgentWorkbench, DraftSubmission);
struct DraftHarnessHooks {
    project: Box<DraftProjection>,
    choose: Box<DraftChoice>,
    send: Box<DraftSend>,
}

struct WorkbenchInner {
    draft_harness: Option<Rc<DraftHarnessHooks>>,
    draft_retarget: Option<Rc<DraftRetarget>>,
    locale: AgentLocale,
    brand_name: Option<String>,
    show_brand_header: bool,
    revision: u64,
    active_session: Option<SessionAddress>,
    active_workspace_id: Option<String>,
    active_project: Option<ActiveProjectContext>,
    navigation_confirmed: bool,
    known_projects: BTreeMap<(String, String), ActiveProjectContext>,
    managed_projects: Vec<ManagedProjectInfo>,
    create_project_hook: Option<CreateProjectHookFn>,
    update_project_hook: Option<UpdateProjectHookFn>,
    set_project_archived_hook: Option<SetProjectArchivedHookFn>,
    workspace_cache: BTreeMap<(String, String), Arc<WorkspaceBinding>>,
    workspace_resolver: Option<WorkspaceResolverFn>,
    local_folder_picker: Option<LocalPathPickerFn>,
    local_file_picker: Option<LocalPathPickerFn>,
    full_access_confirmation: Option<Rc<dyn Fn() -> bool>>,
    local_files_picker: Option<LocalFilesPickerFn>,
    host_folder_picker: Option<HostFolderPickerFn>,
    project_changed_hook: Option<ProjectChangedHookFn>,
    open_settings_hook: Option<OpenSettingsHookFn>,
    configure_agent_hook: Option<OpenSettingsHookFn>,
    clipboard_hook: Option<ClipboardHookFn>,
    open_external_url_hook: Option<OpenExternalUrlHookFn>,
    new_thread_hook: Option<NewThreadHookFn>,
    host_poll_hook: Option<HostPollHookFn>,
    expand_thinking_default: bool,
    show_reasoning: bool,
    format_composer_text: bool,
    diff_context_lines: usize,
    shows_session_preset_control: bool,
    host_session_preset_entries: Vec<tekes_agent_ui_bindings::SessionPresetEntry>,
    active_endpoint_id: Option<String>,
    run_bindings: BTreeMap<String, Arc<RunWorkbenchBinding>>,
    run_order: Vec<String>,
    sidebar: Option<Arc<SidebarWorkbenchBinding>>,
    workspace: Option<Arc<WorkspaceBinding>>,
    artifact_targets: BTreeMap<(String, String), String>,
    latest_quote: Option<ArtifactSelectionReference>,
    pending_navigation: VecDeque<navigation::Entry>,
    pending_container_opens: VecDeque<ContainerOpenRequest>,
    open_artifact_requests: BTreeMap<String, ArtifactOpenRequest>,
    open_child_run_requests: BTreeMap<String, ChildRunOpenRequest>,
    open_sidechat_requests: BTreeMap<String, SideChatOpenRequest>,
    navigation_notice: Option<String>,
    pending_turn_reveal: Option<(SessionAddress, String)>,
    last_revealed_turn: Option<(SessionAddress, String)>,
    pending_commands: VecDeque<WorkbenchCommand>,
    pending_quotes: VecDeque<ComposerQuoteRequest>,
    pending_artifacts: VecDeque<ArtifactOpenRequest>,
    pending_child_runs: VecDeque<ChildRunOpenRequest>,
    pending_sidechats: VecDeque<SideChatOpenRequest>,
    child_runs: BTreeMap<String, Arc<ChildRunBinding>>,
    sidechats: BTreeMap<String, Arc<SideChatBinding>>,
    harness_settings: Option<Arc<HarnessSettingsBinding>>,
    background_text_updates: BTreeMap<String, String>,
    latest_sidebar_diagnostics: Option<tekes_agent_components_ui::SidebarSelectionDiagnostics>,
    latest_paged_output_diagnostics: Option<tekes_agent_components_ui::PagedOutputDiagnostics>,
}

/// Shared UI-thread coordinator passed into all AgentKit `AppHost` containers in a window.
/// Callers must never hold a `SharedAgentWorkbench` borrow while calling into a sibling `ContentHost`.
#[derive(Clone)]
pub struct SharedAgentWorkbench {
    inner: Rc<RefCell<WorkbenchInner>>,
    wake_hub: Arc<AppHostWakeHub>,
    background_revision: Arc<std::sync::atomic::AtomicU64>,
    background_note: Arc<Mutex<Option<String>>>,
    last_observed_bg_revision: Rc<Cell<u64>>,
    last_observed_run_revision: Rc<Cell<u64>>,
    last_observed_sidebar_revision: Rc<Cell<u64>>,
    last_observed_ws_revision: Rc<Cell<u64>>,
    last_observed_aux_revision: Rc<Cell<u64>>,
    polling_host_hook: Rc<Cell<bool>>,
    confirming_full_access: Rc<Cell<bool>>,
}

impl std::fmt::Debug for SharedAgentWorkbench {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.inner.borrow();
        f.debug_struct("SharedAgentWorkbench")
            .field("revision", &inner.revision)
            .field("has_run", &!inner.run_bindings.is_empty())
            .field("endpoint_count", &inner.run_bindings.len())
            .field("has_sidebar", &inner.sidebar.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for SharedAgentWorkbench {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedAgentWorkbench {
    pub fn new() -> Self {
        Self {
            inner: Rc::new(RefCell::new(WorkbenchInner {
                locale: AgentLocale::default(),
                brand_name: None,
                show_brand_header: true,
                revision: 1,
                active_session: None,
                active_workspace_id: Some("ws-main".to_owned()),
                active_project: None,
                navigation_confirmed: true, // Hosts without navigation never receive a status.
                known_projects: BTreeMap::new(),
                managed_projects: Vec::new(),
                create_project_hook: None,
                update_project_hook: None,
                set_project_archived_hook: None,
                workspace_cache: BTreeMap::new(),
                workspace_resolver: None,
                local_folder_picker: None,
                local_file_picker: None,
                full_access_confirmation: None,
                local_files_picker: None,
                host_folder_picker: None,
                project_changed_hook: None,
                open_settings_hook: None,
                configure_agent_hook: None,
                clipboard_hook: None,
                open_external_url_hook: None,
                new_thread_hook: None,
                draft_harness: None,
                draft_retarget: None,
                host_poll_hook: None,
                expand_thinking_default: false,
                show_reasoning: true,
                format_composer_text: false,
                diff_context_lines: 3,
                shows_session_preset_control: false,
                host_session_preset_entries: Vec::new(),
                active_endpoint_id: None,
                run_bindings: BTreeMap::new(),
                run_order: Vec::new(),
                sidebar: None,
                workspace: None,
                artifact_targets: BTreeMap::new(),
                latest_quote: None,
                pending_navigation: VecDeque::new(),
                pending_container_opens: VecDeque::new(),
                open_artifact_requests: BTreeMap::new(),
                open_child_run_requests: BTreeMap::new(),
                open_sidechat_requests: BTreeMap::new(),
                navigation_notice: None,
                pending_turn_reveal: None,
                last_revealed_turn: None,
                pending_commands: VecDeque::new(),
                pending_quotes: VecDeque::new(),
                pending_artifacts: VecDeque::new(),
                pending_child_runs: VecDeque::new(),
                pending_sidechats: VecDeque::new(),
                child_runs: BTreeMap::new(),
                sidechats: BTreeMap::new(),
                harness_settings: None,
                background_text_updates: BTreeMap::new(),
                latest_sidebar_diagnostics: None,
                latest_paged_output_diagnostics: None,
            })),
            wake_hub: AppHostWakeHub::new(),
            background_revision: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            background_note: Arc::new(Mutex::new(None)),
            last_observed_bg_revision: Rc::new(Cell::new(0)),
            last_observed_run_revision: Rc::new(Cell::new(0)),
            last_observed_sidebar_revision: Rc::new(Cell::new(0)),
            last_observed_ws_revision: Rc::new(Cell::new(0)),
            last_observed_aux_revision: Rc::new(Cell::new(0)),
            polling_host_hook: Rc::new(Cell::new(false)),
            confirming_full_access: Rc::new(Cell::new(false)),
        }
    }

    pub fn wake_hub(&self) -> Arc<AppHostWakeHub> {
        Arc::clone(&self.wake_hub)
    }

    pub fn register_wake(&self, wake: WindowWake) {
        self.wake_hub.register(wake);
    }

    pub fn notify_wakes(&self) {
        self.wake_hub.wake();
    }

    fn active_run_from_inner(inner: &WorkbenchInner) -> Option<Arc<RunWorkbenchBinding>> {
        inner
            .active_endpoint_id
            .as_ref()
            .and_then(|id| inner.run_bindings.get(id))
            .or_else(|| {
                inner
                    .run_order
                    .first()
                    .and_then(|id| inner.run_bindings.get(id))
            })
            .cloned()
    }

    pub fn attach_run_binding(&self, binding: Arc<RunWorkbenchBinding>) {
        let endpoint_id = binding.endpoint_id();
        let scope = binding.current_scope();
        let (total_rev, sidebar_opt, show_presets, preset_entries) = {
            let mut inner = self.inner.borrow_mut();
            inner
                .run_bindings
                .insert(endpoint_id.clone(), Arc::clone(&binding));
            if !inner.run_order.contains(&endpoint_id) {
                inner.run_order.push(endpoint_id.clone());
            }
            let is_active = match inner.active_endpoint_id.as_deref() {
                None => {
                    inner.active_endpoint_id = Some(endpoint_id.clone());
                    true
                }
                Some(active) => active == endpoint_id,
            };
            if is_active && let Some(s) = scope {
                inner.active_session = Some(s.address());
            }
            inner.revision = inner.revision.saturating_add(1);
            let total_rev = inner
                .run_bindings
                .values()
                .fold(0u64, |acc, r| acc.wrapping_add(r.ui_revision()));
            (
                total_rev,
                inner.sidebar.clone(),
                inner.shows_session_preset_control,
                inner.host_session_preset_entries.clone(),
            )
        };
        binding.set_shows_session_preset_control(show_presets);
        binding.set_host_session_preset_entries(preset_entries);
        if let Some(sb) = sidebar_opt {
            sb.register_run_binding(binding);
        }
        self.last_observed_run_revision.set(total_rev);
        self.notify_wakes();
    }

    /// Explicit connection reset. Ordinary draft sends retain every attached endpoint.
    pub fn replace_all_run_bindings(&self, binding: Arc<RunWorkbenchBinding>) {
        let endpoint = binding.endpoint_id();
        let (previous, sidebar) = {
            let mut inner = self.inner.borrow_mut();
            inner.run_bindings.clear();
            inner.known_projects.retain(|(id, _), _| id == &endpoint);
            inner.workspace_cache.retain(|(id, _), _| id == &endpoint);
            if inner.active_endpoint_id.as_ref() != Some(&endpoint)
                || inner
                    .active_project
                    .as_ref()
                    .is_some_and(|p| p.endpoint_id != endpoint)
            {
                inner.active_project = None;
                inner.active_workspace_id = None;
                inner.workspace = None;
            }
            (std::mem::take(&mut inner.run_order), inner.sidebar.clone())
        };
        if let Some(sidebar) = sidebar {
            for id in previous {
                if id != endpoint {
                    sidebar.unregister_run_binding(&id);
                }
            }
            sidebar.retain_registered_workspaces(&endpoint);
        }
        self.replace_active_run_binding(None, binding);
    }

    pub fn replace_active_run_binding(
        &self,
        previous_endpoint_id: Option<&str>,
        binding: Arc<RunWorkbenchBinding>,
    ) {
        let endpoint_id = binding.endpoint_id();
        let scope = binding.current_scope();
        let (total_rev, sidebar_opt, show_presets, preset_entries) = {
            let mut inner = self.inner.borrow_mut();
            if let Some(prev) = previous_endpoint_id
                && prev != endpoint_id
            {
                inner.run_bindings.remove(prev);
                inner.run_order.retain(|id| id != prev);
            }
            inner
                .run_bindings
                .insert(endpoint_id.clone(), Arc::clone(&binding));
            if !inner.run_order.contains(&endpoint_id) {
                inner.run_order.push(endpoint_id.clone());
            }
            inner.active_endpoint_id = Some(endpoint_id.clone());
            inner.active_session = scope.map(|s| s.address());
            inner.navigation_notice = None;
            inner.revision = inner.revision.saturating_add(1);
            let total_rev = inner
                .run_bindings
                .values()
                .fold(0u64, |acc, r| acc.wrapping_add(r.ui_revision()));
            (
                total_rev,
                inner.sidebar.clone(),
                inner.shows_session_preset_control,
                inner.host_session_preset_entries.clone(),
            )
        };
        binding.set_shows_session_preset_control(show_presets);
        binding.set_host_session_preset_entries(preset_entries);
        if let Some(sb) = sidebar_opt {
            if let Some(prev) = previous_endpoint_id
                && prev != endpoint_id
            {
                sb.unregister_run_binding(prev);
            }
            sb.register_run_binding(binding);
        }
        self.last_observed_run_revision.set(total_rev);
        self.notify_wakes();
    }

    pub fn set_shows_session_preset_control(&self, enabled: bool) {
        let bindings = {
            let mut inner = self.inner.borrow_mut();
            if inner.shows_session_preset_control == enabled {
                return;
            }
            inner.shows_session_preset_control = enabled;
            inner.revision = inner.revision.saturating_add(1);
            inner.run_bindings.values().cloned().collect::<Vec<_>>()
        };
        for b in bindings {
            b.set_shows_session_preset_control(enabled);
        }
        self.notify_wakes();
    }

    pub fn shows_session_preset_control(&self) -> bool {
        self.inner.borrow().shows_session_preset_control
    }

    pub fn set_host_session_preset_entries(
        &self,
        entries: Vec<tekes_agent_ui_bindings::SessionPresetEntry>,
    ) {
        let bindings = {
            let mut inner = self.inner.borrow_mut();
            if inner.host_session_preset_entries == entries {
                return;
            }
            inner.host_session_preset_entries = entries.clone();
            inner.revision = inner.revision.saturating_add(1);
            inner.run_bindings.values().cloned().collect::<Vec<_>>()
        };
        for b in bindings {
            b.set_host_session_preset_entries(entries.clone());
        }
        self.notify_wakes();
    }

    pub fn host_session_preset_entries(&self) -> Vec<tekes_agent_ui_bindings::SessionPresetEntry> {
        self.inner.borrow().host_session_preset_entries.clone()
    }

    /// Choose native workbench copy before constructing containers. Existing
    /// mounts keep their original language, focus, and draft editor.
    pub fn set_locale(&self, locale: AgentLocale) {
        self.inner.borrow_mut().locale = locale;
    }

    pub fn locale(&self) -> AgentLocale {
        self.inner.borrow().locale
    }

    /// Configure the optional product brand name shown in the sidebar header and
    /// composer placeholder. Defaults to `None` (neutral copy).
    pub fn set_brand_name(&self, name: Option<String>) {
        let normalized = name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
        if self.inner.borrow().brand_name != normalized {
            self.inner.borrow_mut().brand_name = normalized;
            self.bump_revision();
        }
    }

    pub fn brand_name(&self) -> Option<String> {
        self.inner.borrow().brand_name.clone()
    }

    /// Control whether the sidebar renders its top brand/section header row.
    pub fn set_show_brand_header(&self, show: bool) {
        if self.inner.borrow().show_brand_header != show {
            self.inner.borrow_mut().show_brand_header = show;
            self.bump_revision();
        }
    }

    pub fn show_brand_header(&self) -> bool {
        self.inner.borrow().show_brand_header
    }

    /// Opt into editable Markdown live preview. Source text owns the draft and submission.
    pub fn set_format_composer_text(&self, enabled: bool) {
        if self.format_composer_text() != enabled {
            self.inner.borrow_mut().format_composer_text = enabled;
            self.bump_revision();
        }
    }

    pub fn format_composer_text(&self) -> bool {
        self.inner.borrow().format_composer_text
    }

    /// Hide reasoning text independently of tool activity disclosure.
    pub fn set_show_reasoning(&self, show: bool) {
        if self.show_reasoning() != show {
            self.inner.borrow_mut().show_reasoning = show;
            self.bump_revision();
        }
    }

    pub fn show_reasoning(&self) -> bool {
        self.inner.borrow().show_reasoning
    }

    pub fn set_expand_thinking_default(&self, expanded: bool) {
        let changed = {
            let mut inner = self.inner.borrow_mut();
            if inner.expand_thinking_default == expanded {
                false
            } else {
                inner.expand_thinking_default = expanded;
                inner.revision = inner.revision.saturating_add(1);
                true
            }
        };
        if changed {
            self.notify_wakes();
        }
    }

    pub fn expand_thinking_default(&self) -> bool {
        self.inner.borrow().expand_thinking_default
    }

    pub fn set_diff_context_lines(&self, lines: usize) {
        let changed = {
            let mut inner = self.inner.borrow_mut();
            if inner.diff_context_lines == lines {
                false
            } else {
                inner.diff_context_lines = lines;
                inner.revision = inner.revision.saturating_add(1);
                true
            }
        };
        if changed {
            self.notify_wakes();
        }
    }

    pub fn diff_context_lines(&self) -> usize {
        self.inner.borrow().diff_context_lines
    }

    pub fn set_open_settings_hook<F: Fn() + 'static>(&self, hook: F) {
        self.inner.borrow_mut().open_settings_hook = Some(Rc::new(hook));
        self.bump_revision();
    }

    pub fn set_configure_agent_hook<F: Fn() + 'static>(&self, hook: F) {
        self.inner.borrow_mut().configure_agent_hook = Some(Rc::new(hook));
        self.bump_revision();
    }

    pub(crate) fn has_settings_hook(&self) -> bool {
        let inner = self.inner.borrow();
        inner.open_settings_hook.is_some() || inner.configure_agent_hook.is_some()
    }

    /// Invoke the host’s settings action from the sidebar, a menu, or navigation recovery.
    pub fn trigger_open_settings(&self) {
        let hook = self.inner.borrow().open_settings_hook.clone();
        if let Some(cb) = hook {
            cb();
        }
    }

    /// Invoke the host’s agent-configuration destination when triggered from the
    /// transcript setup CTA; falls back to [`Self::trigger_open_settings`] when unset.
    pub fn trigger_configure_agent(&self) {
        let hook = self.inner.borrow().configure_agent_hook.clone();
        if let Some(cb) = hook {
            cb();
        } else {
            self.trigger_open_settings();
        }
    }

    pub fn set_clipboard_hook<F: Fn(&str) + 'static>(&self, hook: F) {
        self.inner.borrow_mut().clipboard_hook = Some(Rc::new(hook));
    }

    pub fn copy_to_clipboard(&self, text: &str) -> bool {
        let hook = self.inner.borrow().clipboard_hook.clone();
        if let Some(cb) = hook {
            cb(text);
            true
        } else {
            false
        }
    }

    pub fn set_open_external_url_hook<F: Fn(&str) + 'static>(&self, hook: F) {
        self.inner.borrow_mut().open_external_url_hook = Some(Rc::new(hook));
    }

    pub fn set_host_poll_hook<F: Fn(&SharedAgentWorkbench) + 'static>(&self, hook: F) {
        self.inner.borrow_mut().host_poll_hook = Some(Rc::new(hook));
    }

    pub fn poll_host_updates(&self) {
        if self.polling_host_hook.get() {
            return;
        }
        let hook = self.inner.borrow().host_poll_hook.clone();
        if let Some(cb) = hook {
            self.polling_host_hook.set(true);
            cb(self);
            self.polling_host_hook.set(false);
        }
    }

    pub fn run_binding(&self) -> Option<Arc<RunWorkbenchBinding>> {
        let inner = self.inner.borrow();
        Self::active_run_from_inner(&inner)
    }

    pub fn run_binding_for(&self, endpoint_id: &str) -> Option<Arc<RunWorkbenchBinding>> {
        self.inner.borrow().run_bindings.get(endpoint_id).cloned()
    }

    pub fn run_bindings(&self) -> Vec<Arc<RunWorkbenchBinding>> {
        let inner = self.inner.borrow();
        inner
            .run_order
            .iter()
            .filter_map(|id| inner.run_bindings.get(id).cloned())
            .collect()
    }

    pub fn attach_sidebar_binding(&self, binding: Arc<SidebarWorkbenchBinding>) {
        let existing_runs: Vec<Arc<RunWorkbenchBinding>> = {
            let mut inner = self.inner.borrow_mut();
            let runs = inner
                .run_order
                .iter()
                .filter_map(|id| inner.run_bindings.get(id).cloned())
                .collect();
            inner.sidebar = Some(Arc::clone(&binding));
            inner.revision = inner.revision.saturating_add(1);
            runs
        };
        for run in existing_runs {
            binding.register_run_binding(run);
        }
        self.last_observed_sidebar_revision
            .set(binding.ui_revision());
        self.notify_wakes();
    }

    pub fn sidebar_binding(&self) -> Option<Arc<SidebarWorkbenchBinding>> {
        self.inner.borrow().sidebar.clone()
    }

    pub fn attach_workspace_binding(&self, binding: Arc<WorkspaceBinding>) {
        let ws_id = binding.workspace_id();
        let rev = binding.ui_revision();
        self.last_observed_ws_revision.set(rev);
        {
            let mut inner = self.inner.borrow_mut();
            // Single-workspace hosts may attach a binding before the first
            // render discovers the selected session's project. Keep its actual
            // ID for that project only, never as a fallback for a different one.
            if inner.workspace_resolver.is_none() {
                let key = inner
                    .active_project
                    .as_ref()
                    .map(|p| (p.endpoint_id.clone(), p.cwd.clone()))
                    .or_else(|| {
                        let session = inner.active_session.as_ref()?;
                        let run = inner.run_bindings.get(&session.endpoint_id)?;
                        let cwd = run.session_cwd(&session.session_id)?;
                        Some((
                            session.endpoint_id.clone(),
                            Self::canonicalize_project_cwd(&cwd, false),
                        ))
                    });
                if let Some(key) = key {
                    inner.workspace_cache.insert(key, Arc::clone(&binding));
                }
            }
            inner.active_workspace_id = Some(ws_id);
            inner.workspace = Some(binding);
            inner.revision = inner.revision.saturating_add(1);
        }
        self.notify_wakes();
    }

    pub fn workspace_binding(&self) -> Option<Arc<WorkspaceBinding>> {
        self.inner.borrow().workspace.clone()
    }

    pub fn workspace_binding_for(&self, workspace_id: &str) -> Option<Arc<WorkspaceBinding>> {
        let inner = self.inner.borrow();
        if let Some(ws) = inner.workspace.as_ref()
            && ws.workspace_id() == workspace_id
        {
            return Some(Arc::clone(ws));
        }
        if let Some(ws) = inner
            .workspace_cache
            .values()
            .find(|ws| ws.workspace_id() == workspace_id)
        {
            return Some(Arc::clone(ws));
        }
        inner.workspace.clone()
    }

    pub fn set_artifact_target(&self, instance_id: impl Into<String>, path: impl Into<String>) {
        let path = path.into();
        let instance_id = instance_id.into();
        {
            let mut inner = self.inner.borrow_mut();
            let ws_id = inner
                .active_workspace_id
                .clone()
                .unwrap_or_else(|| "ws-main".to_owned());
            inner
                .artifact_targets
                .insert((ws_id.clone(), instance_id), path.clone());
            inner
                .artifact_targets
                .insert((ws_id, "default".to_owned()), path);
            inner.revision = inner.revision.saturating_add(1);
        }
        self.notify_wakes();
    }

    pub fn artifact_target(&self, instance_id: &str) -> Option<String> {
        let inner = self.inner.borrow();
        let ws_id = inner
            .active_workspace_id
            .clone()
            .unwrap_or_else(|| "ws-main".to_owned());
        inner
            .artifact_targets
            .get(&(ws_id.clone(), instance_id.to_owned()))
            .or_else(|| inner.artifact_targets.get(&(ws_id, "default".to_owned())))
            .cloned()
    }

    pub fn pop_pending_artifact(&self) -> Option<ArtifactOpenRequest> {
        self.inner.borrow_mut().pending_artifacts.pop_front()
    }

    pub fn attach_child_run_binding(
        &self,
        instance_id: impl Into<String>,
        binding: Arc<ChildRunBinding>,
    ) {
        let key = instance_id.into();
        {
            let mut inner = self.inner.borrow_mut();
            inner.child_runs.insert(key, binding);
            inner.revision = inner.revision.saturating_add(1);
        }
        self.notify_wakes();
    }

    pub fn child_run_binding(&self, instance_id: &str) -> Option<Arc<ChildRunBinding>> {
        let inner = self.inner.borrow();
        inner
            .child_runs
            .get(instance_id)
            .or_else(|| inner.child_runs.get("default"))
            .cloned()
    }

    pub fn pop_pending_child_run(&self) -> Option<ChildRunOpenRequest> {
        self.inner.borrow_mut().pending_child_runs.pop_front()
    }

    pub fn attach_sidechat_binding(
        &self,
        instance_id: impl Into<String>,
        binding: Arc<SideChatBinding>,
    ) {
        let key = instance_id.into();
        {
            let mut inner = self.inner.borrow_mut();
            inner.sidechats.insert(key, binding);
            inner.revision = inner.revision.saturating_add(1);
        }
        self.notify_wakes();
    }

    pub fn sidechat_binding(&self, instance_id: &str) -> Option<Arc<SideChatBinding>> {
        let inner = self.inner.borrow();
        inner
            .sidechats
            .get(instance_id)
            .or_else(|| inner.sidechats.get("default"))
            .cloned()
    }

    pub fn pop_pending_sidechat(&self) -> Option<SideChatOpenRequest> {
        self.inner.borrow_mut().pending_sidechats.pop_front()
    }

    pub fn attach_harness_settings_binding(&self, binding: Arc<HarnessSettingsBinding>) {
        {
            let mut inner = self.inner.borrow_mut();
            inner.harness_settings = Some(binding);
            inner.revision = inner.revision.saturating_add(1);
        }
        self.notify_wakes();
    }

    pub fn harness_settings_binding(&self) -> Option<Arc<HarnessSettingsBinding>> {
        self.inner.borrow().harness_settings.clone()
    }

    pub fn set_latest_quote(&self, quote: ArtifactSelectionReference) {
        {
            let mut inner = self.inner.borrow_mut();
            inner.latest_quote = Some(quote);
            inner.revision = inner.revision.saturating_add(1);
        }
        self.notify_wakes();
    }

    pub fn latest_quote(&self) -> Option<ArtifactSelectionReference> {
        self.inner.borrow().latest_quote.clone()
    }

    /// Reconcile any background-published state or async `RunController` / `WorkspaceBinding` changes into UI revision.
    pub fn sync_background_revision(&self) -> u64 {
        let bg_rev = self
            .background_revision
            .load(std::sync::atomic::Ordering::Acquire);
        let (run_list, active_run, sidebar_opt, ws_opt, settings_opt, child_list, side_list) = {
            let inner = self.inner.borrow();
            (
                inner.run_bindings.values().cloned().collect::<Vec<_>>(),
                Self::active_run_from_inner(&inner),
                inner.sidebar.clone(),
                inner.workspace.clone(),
                inner.harness_settings.clone(),
                inner.child_runs.values().cloned().collect::<Vec<_>>(),
                inner.sidechats.values().cloned().collect::<Vec<_>>(),
            )
        };
        let run_rev = run_list
            .iter()
            .fold(0u64, |acc, r| acc.wrapping_add(r.ui_revision()));
        let sidebar_rev = sidebar_opt.as_ref().map_or(0, |s| s.ui_revision());
        let ws_rev = ws_opt.as_ref().map_or(0, |w| w.ui_revision());
        let mut aux_rev = settings_opt.as_ref().map_or(0, |s| s.ui_revision());
        for c in child_list {
            aux_rev = aux_rev.saturating_add(c.view_snapshot().revision);
        }
        for s in side_list {
            aux_rev = aux_rev.saturating_add(s.view_snapshot().revision);
        }

        let bg_changed = bg_rev != self.last_observed_bg_revision.get();
        let run_changed = run_rev != self.last_observed_run_revision.get();
        let sidebar_changed = sidebar_rev != self.last_observed_sidebar_revision.get();
        let ws_changed = ws_rev != self.last_observed_ws_revision.get();
        let aux_changed = aux_rev != self.last_observed_aux_revision.get();

        if bg_changed || run_changed || sidebar_changed || ws_changed || aux_changed {
            self.last_observed_bg_revision.set(bg_rev);
            self.last_observed_run_revision.set(run_rev);
            self.last_observed_sidebar_revision.set(sidebar_rev);
            self.last_observed_ws_revision.set(ws_rev);
            self.last_observed_aux_revision.set(aux_rev);
            let desired_project: Option<(String, String)> = {
                let mut inner = self.inner.borrow_mut();
                inner.revision = inner.revision.saturating_add(1);
                if bg_changed
                    && let Some(note) = self
                        .background_note
                        .lock()
                        .expect("background note lock")
                        .clone()
                {
                    inner
                        .background_text_updates
                        .insert("background_status".to_owned(), note);
                }
                if let Some(ref run) = active_run {
                    if let Some(scope_addr) = run.active_session_address() {
                        let changed = inner.active_session.as_ref() != Some(&scope_addr);
                        if changed {
                            inner.active_session = Some(scope_addr.clone());
                            inner.navigation_notice = None;
                            let nav_id = Self::navigation_id("visit");
                            inner.pending_navigation.push_back(navigation::Entry {
                                id: nav_id,
                                route: "agent-session".to_owned(),
                                params: serde_json::json!({
                                    "endpointId": scope_addr.endpoint_id,
                                    "sessionId": scope_addr.session_id,
                                }),
                            });
                        }
                        run.session_cwd(&scope_addr.session_id).and_then(|cwd| {
                            let canonical = Self::canonicalize_project_cwd(&cwd, false);
                            let needs_switch = inner.active_project.as_ref().is_none_or(|p| {
                                p.endpoint_id != scope_addr.endpoint_id || p.cwd != canonical
                            });
                            needs_switch.then_some((scope_addr.endpoint_id, canonical))
                        })
                    } else if run.is_new_thread_draft() {
                        inner.active_session = None;
                        run.active_draft_target().and_then(|draft| {
                            let canonical =
                                Self::canonicalize_project_cwd(&draft.cwd, draft.is_remote);
                            let needs_switch = inner.active_project.as_ref().is_none_or(|p| {
                                p.endpoint_id != draft.endpoint_id || p.cwd != canonical
                            });
                            needs_switch.then_some((draft.endpoint_id, canonical))
                        })
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some((ep, cwd)) = desired_project {
                let _ = self.activate_project(&ep, &cwd, false);
            }
            return self.inner.borrow().revision;
        }
        self.inner.borrow().revision
    }

    /// Deliver any pending Composer quotes/attachments into the active `RunWorkbenchBinding`.
    pub fn pump_composer_requests(&self) {
        let run = self.run_binding();
        let (quotes, attachments) = {
            let mut inner = self.inner.borrow_mut();
            let quotes: Vec<_> = inner.pending_quotes.drain(..).collect();
            let mut remaining = VecDeque::new();
            let mut attachments = Vec::new();
            for cmd in inner.pending_commands.drain(..) {
                match cmd {
                    WorkbenchCommand::AttachFileToComposer { destination, path } => {
                        attachments.push((destination, path));
                    }
                    other => remaining.push_back(other),
                }
            }
            inner.pending_commands = remaining;
            (quotes, attachments)
        };
        if let Some(run) = run {
            for q in quotes {
                self.set_latest_quote(q.reference.clone());
                run.apply_quote(q);
            }
            for (dest, path) in attachments {
                run.attach_file_path(dest, path);
            }
        }
    }

    /// Publish a status/note from any background thread and wake registered `AppWindow` handlers.
    pub fn publish_background_note_sender(&self) -> BackgroundNotePublisher {
        BackgroundNotePublisher {
            wake_hub: Arc::clone(&self.wake_hub),
            background_revision: Arc::clone(&self.background_revision),
            background_note: Arc::clone(&self.background_note),
        }
    }

    pub fn revision(&self) -> u64 {
        self.inner.borrow().revision
    }

    /// Advance the revision during a host poll for a result whose publisher
    /// already woke the windows. Containers see it in this render pass.
    /// Use [`Self::bump_revision`] for new events that still need a wake.
    pub fn advance_host_revision(&self) -> u64 {
        let mut inner = self.inner.borrow_mut();
        inner.revision = inner.revision.saturating_add(1);
        inner.revision
    }

    pub fn bump_revision(&self) -> u64 {
        let rev = self.advance_host_revision();
        self.notify_wakes();
        rev
    }

    pub fn background_status(&self) -> Option<String> {
        self.inner
            .borrow()
            .background_text_updates
            .get("background_status")
            .cloned()
    }

    pub fn publish_sidebar_diagnostics(
        &self,
        diag: tekes_agent_components_ui::SidebarSelectionDiagnostics,
    ) {
        self.inner.borrow_mut().latest_sidebar_diagnostics = Some(diag);
    }

    pub fn latest_sidebar_diagnostics(
        &self,
    ) -> Option<tekes_agent_components_ui::SidebarSelectionDiagnostics> {
        self.inner.borrow().latest_sidebar_diagnostics.clone()
    }

    pub fn publish_paged_output_diagnostics(
        &self,
        diag: tekes_agent_components_ui::PagedOutputDiagnostics,
    ) {
        self.inner.borrow_mut().latest_paged_output_diagnostics = Some(diag);
    }

    pub fn latest_paged_output_diagnostics(
        &self,
    ) -> Option<tekes_agent_components_ui::PagedOutputDiagnostics> {
        self.inner.borrow().latest_paged_output_diagnostics.clone()
    }

    pub fn active_session(&self) -> Option<SessionAddress> {
        self.inner.borrow().active_session.clone()
    }

    pub fn active_session_title(&self) -> Option<String> {
        let address = self.active_session()?;
        self.run_binding_for(&address.endpoint_id)?
            .session_title(&address.session_id)
    }

    // History spans processes. A fresh workbench cannot infer previously used
    // visit IDs from its own sequence or from the most recently restored entry.
    fn navigation_id(base: &str) -> String {
        format!("{base}#{}", uuid::Uuid::new_v4())
    }

    pub fn select_session(&self, address: SessionAddress) {
        let Some(target_run) = self.run_binding_for(&address.endpoint_id) else {
            return;
        };
        if target_run.is_harness_archived(&address.session_id) {
            return;
        }
        {
            let mut inner = self.inner.borrow_mut();
            inner.active_endpoint_id = Some(address.endpoint_id.clone());
            inner.navigation_notice = None;
            inner.pending_turn_reveal = None;
        }
        target_run.select_session(&address.session_id);
        let session_cwd = target_run.session_cwd(&address.session_id);
        self.set_active_session(address.clone());
        if let Some(cwd) = session_cwd {
            let is_remote = self.known_project_is_remote(&address.endpoint_id, &cwd);
            let _ = self.activate_project(&address.endpoint_id, &cwd, is_remote);
        }
    }

    fn select_session_without_history(&self, address: SessionAddress) -> bool {
        let Some(target_run) = self.run_binding_for(&address.endpoint_id) else {
            return false;
        };
        if !target_run.has_session(&address.session_id) {
            return false;
        }
        {
            let mut inner = self.inner.borrow_mut();
            inner.active_endpoint_id = Some(address.endpoint_id.clone());
            inner.active_session = Some(address.clone());
            inner.navigation_notice = None;
            inner.revision = inner.revision.saturating_add(1);
        }
        target_run.select_session(&address.session_id);
        if let Some(cwd) = target_run.session_cwd(&address.session_id) {
            let is_remote = self.known_project_is_remote(&address.endpoint_id, &cwd);
            let _ = self.activate_project(&address.endpoint_id, &cwd, is_remote);
        }
        self.notify_wakes();
        true
    }

    pub fn seed_initial_session(&self, address: SessionAddress) -> navigation::Entry {
        {
            let mut inner = self.inner.borrow_mut();
            if inner.run_bindings.contains_key(&address.endpoint_id) {
                inner.active_endpoint_id = Some(address.endpoint_id.clone());
            }
            inner.active_session = Some(address.clone());
            inner.revision = inner.revision.saturating_add(1);
        }
        navigation::Entry {
            id: format!("visit-0:{}:{}", address.endpoint_id, address.session_id),
            route: "agent-session".to_owned(),
            params: serde_json::json!({
                "endpointId": address.endpoint_id,
                "sessionId": address.session_id,
            }),
        }
    }

    pub fn navigate_to_turn(&self, address: SessionAddress, turn_key: impl Into<String>) {
        let turn_key = turn_key.into();
        let Some(target_run) = self.run_binding_for(&address.endpoint_id) else {
            return;
        };
        if target_run.is_harness_archived(&address.session_id)
            || !target_run.has_session(&address.session_id)
        {
            self.set_navigation_notice(Some(format!(
                "Target session is unavailable or archived ({})",
                address.session_id
            )));
            return;
        }
        if self.active_session().as_ref() != Some(&address) {
            let _ = self.select_session_without_history(address.clone());
        }
        {
            let mut inner = self.inner.borrow_mut();
            inner.navigation_notice = None;
            inner.pending_turn_reveal = Some((address.clone(), turn_key.clone()));
            let nav_id = Self::navigation_id("turn");
            inner.pending_navigation.push_back(navigation::Entry {
                id: nav_id,
                route: "agent-session".to_owned(),
                params: serde_json::json!({
                    "endpointId": address.endpoint_id,
                    "sessionId": address.session_id,
                    "turnKey": turn_key,
                }),
            });
            inner.revision = inner.revision.saturating_add(1);
        }
        self.notify_wakes();
    }

    pub fn apply_navigation_activation(&self, activation: &NavigationActivation) -> bool {
        let Some(session_id) = activation
            .entry
            .params
            .get("sessionId")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        else {
            return false;
        };
        let endpoint_id = activation
            .entry
            .params
            .get("endpointId")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| self.run_binding().map(|r| r.endpoint_id()))
            .unwrap_or_default();
        if endpoint_id.is_empty() {
            return false;
        }
        let turn_key = activation
            .entry
            .params
            .get("turnKey")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let target = SessionAddress {
            endpoint_id,
            session_id,
        };

        match activation.kind {
            NavigationActivationKind::Restore => {
                // Restored history never selects a send destination. A host may be
                // starting in an unconfirmed workspace or an explicit new-thread draft.
                if let Some(current) = self.active_session()
                    && current != target
                {
                    let nav_id = format!("visit:{}:{}", current.endpoint_id, current.session_id);
                    self.enqueue_navigation(navigation::Entry {
                        id: nav_id,
                        route: "agent-session".to_owned(),
                        params: serde_json::json!({
                            "endpointId": current.endpoint_id,
                            "sessionId": current.session_id,
                        }),
                    });
                }
                true
            }
            NavigationActivationKind::Push => {
                if self.active_session().as_ref() == Some(&target) {
                    let mut inner = self.inner.borrow_mut();
                    inner.navigation_notice = None;
                    if let Some(k) = turn_key {
                        inner.pending_turn_reveal = Some((target, k));
                        inner.revision = inner.revision.saturating_add(1);
                        drop(inner);
                        self.notify_wakes();
                    }
                    return true;
                }
                if !self.select_session_without_history(target.clone()) {
                    return false;
                }
                {
                    let mut inner = self.inner.borrow_mut();
                    inner.pending_turn_reveal = turn_key.map(|k| (target, k));
                    inner.revision = inner.revision.saturating_add(1);
                }
                self.notify_wakes();
                true
            }
            NavigationActivationKind::Back | NavigationActivationKind::Forward => {
                let valid = self
                    .run_binding_for(&target.endpoint_id)
                    .is_some_and(|r| r.has_session(&target.session_id));
                if !valid {
                    self.set_navigation_notice(Some(format!(
                        "Target session is unavailable or archived ({})",
                        target.session_id
                    )));
                    return false;
                }
                if !self.select_session_without_history(target.clone()) {
                    return false;
                }
                {
                    let mut inner = self.inner.borrow_mut();
                    inner.pending_turn_reveal = turn_key.map(|k| (target, k));
                    inner.revision = inner.revision.saturating_add(1);
                }
                self.notify_wakes();
                true
            }
        }
    }

    pub fn navigation_notice(&self) -> Option<String> {
        self.inner.borrow().navigation_notice.clone()
    }

    pub fn set_navigation_notice(&self, notice: Option<String>) {
        {
            let mut inner = self.inner.borrow_mut();
            if inner.navigation_notice == notice {
                return;
            }
            inner.navigation_notice = notice;
            inner.revision = inner.revision.saturating_add(1);
        }
        self.notify_wakes();
    }

    pub fn pending_turn_reveal(&self) -> Option<(SessionAddress, String)> {
        self.inner.borrow().pending_turn_reveal.clone()
    }

    pub fn mark_turn_revealed(&self, turn_key: &str) {
        let mut inner = self.inner.borrow_mut();
        if let Some((addr, pending_key)) = &inner.pending_turn_reveal
            && pending_key == turn_key
        {
            let addr = addr.clone();
            inner.last_revealed_turn = Some((addr, turn_key.to_owned()));
            inner.pending_turn_reveal = None;
            inner.revision = inner.revision.saturating_add(1);
        }
    }

    pub fn last_revealed_turn(&self) -> Option<(SessionAddress, String)> {
        self.inner.borrow().last_revealed_turn.clone()
    }

    pub fn set_workspace_resolver<F>(&self, resolver: F)
    where
        F: Fn(&str, &str, bool) -> anyhow::Result<Arc<WorkspaceBinding>> + 'static,
    {
        self.inner.borrow_mut().workspace_resolver = Some(Rc::new(resolver));
    }

    pub fn set_local_folder_picker<F>(&self, picker: F)
    where
        F: Fn(Option<&str>) -> Option<String> + 'static,
    {
        self.inner.borrow_mut().local_folder_picker = Some(Rc::new(picker));
    }

    /// Return true only for an explicit grant in the native warning.
    pub fn set_full_access_confirmation<F: Fn() -> bool + 'static>(&self, confirm: F) {
        self.inner.borrow_mut().full_access_confirmation = Some(Rc::new(confirm));
    }

    pub fn request_approval_mode(&self, value: &str) {
        let Some(run) = self.run_binding() else {
            return;
        };
        let target = run.run_snapshot();
        let selected = run.selected_approval_value();
        if target.selection.is_none()
            || selected.as_deref() == Some(value)
            || self.routed_draft_harness(&target).is_some()
        {
            return;
        }
        if value == "danger-full-access" {
            let Some(confirm) = self.inner.borrow().full_access_confirmation.clone() else {
                return;
            };
            if self.confirming_full_access.get()
                || !run
                    .approval_options()
                    .iter()
                    .any(|option| option.value == value)
            {
                return;
            }
            // A modal loop can change windows, projects, or sessions. Hold no borrow across it.
            let project = self.active_project();
            let cwd = run.active_cwd();
            self.confirming_full_access.set(true);
            let granted = confirm();
            self.confirming_full_access.set(false);
            if !granted
                || !self
                    .run_binding()
                    .is_some_and(|current| Arc::ptr_eq(&run, &current))
                || self.active_project() != project
                || self.routed_draft_harness(&target).is_some()
                || run.active_cwd() != cwd
                || run.selected_approval_value() != selected
            {
                return;
            }
        }
        if run.select_approval_value(value, &target) {
            self.bump_revision();
        }
    }

    /// Install the host's file-reference picker. Cancellation leaves the draft unchanged.
    pub fn set_local_file_picker<F>(&self, picker: F)
    where
        F: Fn(Option<&str>) -> Option<String> + 'static,
    {
        self.inner.borrow_mut().local_file_picker = Some(Rc::new(picker));
        self.bump_revision();
    }

    /// Opt in to local bytes via picker, file drop and focused image paste.
    /// The original picker remains an explicit path-reference API.
    pub fn set_local_files_picker(
        &self,
        picker: impl Fn(Option<&str>) -> Vec<std::path::PathBuf> + 'static,
    ) {
        self.inner.borrow_mut().local_files_picker = Some(Rc::new(picker));
        self.bump_revision();
    }

    pub fn has_local_file_picker(&self) -> bool {
        let inner = self.inner.borrow();
        inner.local_file_picker.is_some() || inner.local_files_picker.is_some()
    }

    pub(crate) fn accepts_attachments(&self) -> bool {
        self.inner.borrow().local_files_picker.is_some()
    }

    pub(crate) fn attachment_destination_is_current(&self, dest: &ComposerDestination) -> bool {
        self.navigation_confirmed()
            && self
                .run_binding()
                .is_some_and(|run| run.current_destination().as_ref() == Some(dest))
            && match dest {
                ComposerDestination::Run { scope } => self.panel_parent_is_current(scope),
                ComposerDestination::NewThread {
                    endpoint_id,
                    workspace_id,
                } => self.active_project().is_none_or(|p| {
                    p.endpoint_id == *endpoint_id && p.workspace_id == *workspace_id
                }),
            }
    }

    pub(crate) fn pick_composer_files(&self, destination: ComposerDestination) {
        let picker = self.inner.borrow().local_files_picker.clone();
        let Some(picker) = picker else {
            return self.pick_file_reference(destination);
        };
        if !self.attachment_destination_is_current(&destination) {
            return;
        }
        let Some(run) = self.run_binding() else {
            return;
        };
        let project = self.active_project().filter(|p| !p.is_remote);
        let paths = picker(project.as_ref().map(|p| p.cwd.as_str()));
        if !paths.is_empty()
            && self.attachment_destination_is_current(&destination)
            && self.run_binding().is_some_and(|r| Arc::ptr_eq(&run, &r))
        {
            run.stage_attachments(
                &destination,
                paths
                    .into_iter()
                    .map(tekes_agent_ui_bindings::LocalAttachment::File)
                    .collect(),
            );
        }
    }

    /// Resolve the original destination before opening a modal picker. The panel
    /// can re-enter the host and change the active session.
    pub fn pick_file_reference(&self, destination: ComposerDestination) {
        let picker = self.inner.borrow().local_file_picker.clone();
        if let Some(picker) = picker
            && let Some(run) = self.run_binding_for(destination.endpoint_id())
        {
            let project = self.active_project().filter(|p| !p.is_remote);
            if let Some(path) = picker(project.as_ref().map(|p| p.cwd.as_str())) {
                run.attach_file_path(Some(destination), path);
            }
        }
    }

    pub fn set_host_folder_picker<F>(&self, picker: F)
    where
        F: Fn(&str, Option<&str>) -> Option<String> + 'static,
    {
        self.inner.borrow_mut().host_folder_picker = Some(Rc::new(picker));
    }

    pub fn set_project_changed_hook<F>(&self, hook: F)
    where
        F: Fn(&ActiveProjectContext) + 'static,
    {
        self.inner.borrow_mut().project_changed_hook = Some(Rc::new(hook));
    }

    pub fn set_create_project_hook<F>(&self, hook: F)
    where
        F: Fn(&str, &str, &[String], Option<&str>, bool) -> Result<ManagedProjectInfo, String>
            + 'static,
    {
        self.inner.borrow_mut().create_project_hook = Some(Rc::new(hook));
    }

    pub fn set_update_project_hook<F>(&self, hook: F)
    where
        F: Fn(&str, &str, &[String], Option<&str>) -> Result<ManagedProjectInfo, String> + 'static,
    {
        self.inner.borrow_mut().update_project_hook = Some(Rc::new(hook));
    }

    pub fn set_set_project_archived_hook<F>(&self, hook: F)
    where
        F: Fn(&str, bool) -> Result<ManagedProjectInfo, String> + 'static,
    {
        self.inner.borrow_mut().set_project_archived_hook = Some(Rc::new(hook));
    }

    pub fn set_managed_projects(&self, projects: Vec<ManagedProjectInfo>) {
        let (sidebar_opt, per_ep) = {
            let mut inner = self.inner.borrow_mut();
            let mut per_ep: BTreeMap<String, Vec<SidebarWorkspaceEntry>> = BTreeMap::new();
            for old in &inner.managed_projects {
                per_ep.entry(old.endpoint_id.clone()).or_default();
            }
            inner.managed_projects = projects;
            inner.known_projects.clear();
            let mut active_contexts = Vec::new();
            for p in &inner.managed_projects {
                per_ep
                    .entry(p.endpoint_id.clone())
                    .or_default()
                    .push(p.to_sidebar_entry());
                if !p.archived {
                    active_contexts.push(ActiveProjectContext {
                        endpoint_id: p.endpoint_id.clone(),
                        workspace_id: p.project_id.clone(),
                        cwd: p.primary_folder.clone(),
                        label: p.name.clone(),
                        is_remote: p.is_remote,
                    });
                }
            }
            for ctx in active_contexts {
                inner
                    .known_projects
                    .insert((ctx.endpoint_id.clone(), ctx.cwd.clone()), ctx);
            }
            inner.revision = inner.revision.saturating_add(1);
            (inner.sidebar.clone(), per_ep)
        };
        if let Some(sb) = sidebar_opt {
            for (ep, entries) in per_ep {
                sb.replace_registered_workspaces(ep, entries);
            }
        }
        self.notify_wakes();
    }

    fn upsert_managed_project(&self, info: ManagedProjectInfo) {
        let mut list = self.managed_projects();
        if let Some(existing) = list.iter_mut().find(|p| p.project_id == info.project_id) {
            *existing = info;
        } else {
            list.push(info);
        }
        self.set_managed_projects(list);
    }

    fn clear_active_session_if_owned(&self, project: &ManagedProjectInfo) {
        let active_addr = self.inner.borrow().active_session.clone();
        if let Some(addr) = active_addr
            && addr.endpoint_id == project.endpoint_id
        {
            let cwd_opt = self
                .run_binding_for(&addr.endpoint_id)
                .and_then(|r| r.session_cwd(&addr.session_id));
            let owned = cwd_opt.is_some_and(|cwd| {
                let canon = Self::canonicalize_project_cwd(&cwd, project.is_remote);
                project.owns_folder(&addr.endpoint_id, &canon)
                    || project.owns_folder(&addr.endpoint_id, &cwd)
            });
            if owned {
                let mut inner = self.inner.borrow_mut();
                if inner.active_session.as_ref() == Some(&addr) {
                    inner.active_session = None;
                    inner.revision = inner.revision.saturating_add(1);
                }
            }
        }
    }

    pub fn managed_projects(&self) -> Vec<ManagedProjectInfo> {
        self.inner.borrow().managed_projects.clone()
    }

    pub fn active_managed_projects(&self) -> Vec<ManagedProjectInfo> {
        self.inner
            .borrow()
            .managed_projects
            .iter()
            .filter(|p| !p.archived)
            .cloned()
            .collect()
    }

    pub fn archived_managed_projects(&self) -> Vec<ManagedProjectInfo> {
        self.inner
            .borrow()
            .managed_projects
            .iter()
            .filter(|p| p.archived)
            .cloned()
            .collect()
    }

    pub fn project_by_id(&self, project_id: &str) -> Option<ManagedProjectInfo> {
        self.inner
            .borrow()
            .managed_projects
            .iter()
            .find(|p| p.project_id == project_id)
            .cloned()
    }

    pub fn project_for_cwd(&self, endpoint_id: &str, cwd: &str) -> Option<ManagedProjectInfo> {
        let canon = Self::canonicalize_project_cwd(cwd, false);
        self.inner
            .borrow()
            .managed_projects
            .iter()
            .find(|p| p.owns_folder(endpoint_id, &canon) || p.owns_folder(endpoint_id, cwd))
            .cloned()
    }

    fn normalize_folder_list(folders: &[String], is_remote: bool) -> Vec<String> {
        let mut out = Vec::new();
        for raw in folders {
            let canon = Self::canonicalize_project_cwd(raw, is_remote);
            if !canon.is_empty() && !out.contains(&canon) {
                out.push(canon);
            }
        }
        out
    }

    pub fn create_managed_project(
        &self,
        endpoint_id: &str,
        name: &str,
        folders: &[String],
        primary_folder: Option<&str>,
        is_remote: bool,
    ) -> Result<ManagedProjectInfo, String> {
        let ep = if endpoint_id.trim().is_empty() {
            self.run_binding()
                .map(|r| r.endpoint_id())
                .unwrap_or_else(|| "default".to_owned())
        } else {
            endpoint_id.to_owned()
        };
        let hook = self.inner.borrow().create_project_hook.clone();
        let created = if let Some(hook) = hook {
            let info = hook(&ep, name, folders, primary_folder, is_remote)?;
            self.upsert_managed_project(info.clone());
            info
        } else {
            let deduped = Self::normalize_folder_list(folders, is_remote);
            if deduped.is_empty() {
                return Err(self
                    .locale()
                    .text(
                        "Project must contain at least one folder",
                        "项目至少需要包含一个文件夹",
                    )
                    .to_owned());
            }
            let primary = primary_folder
                .map(|p| Self::canonicalize_project_cwd(p, is_remote))
                .filter(|p| deduped.contains(p))
                .unwrap_or_else(|| deduped[0].clone());
            let final_name = if name.trim().is_empty() {
                Self::project_label_for(&primary)
            } else {
                name.trim().to_owned()
            };
            {
                let inner = self.inner.borrow();
                for f in &deduped {
                    if let Some(conflict) = inner
                        .managed_projects
                        .iter()
                        .find(|p| p.owns_folder(&ep, f))
                    {
                        let base = Self::project_label_for(f);
                        return Err(match self.locale() {
                            crate::AgentLocale::ZhHans => {
                                format!("文件夹「{base}」已属于项目「{}」", conflict.name)
                            }
                            crate::AgentLocale::En => {
                                format!(
                                    "Folder \"{base}\" already belongs to \"{}\"",
                                    conflict.name
                                )
                            }
                        });
                    }
                }
            }
            let info = ManagedProjectInfo {
                project_id: format!("proj-{}", uuid::Uuid::new_v4()),
                endpoint_id: ep.clone(),
                name: final_name,
                folders: deduped,
                primary_folder: primary,
                archived: false,
                is_remote,
                historical_folders: Vec::new(),
            };
            let mut list = self.managed_projects();
            list.push(info.clone());
            self.set_managed_projects(list);
            info
        };
        Ok(created)
    }

    pub fn update_managed_project(
        &self,
        project_id: &str,
        name: &str,
        folders: &[String],
        primary_folder: Option<&str>,
    ) -> Result<ManagedProjectInfo, String> {
        let hook = self.inner.borrow().update_project_hook.clone();
        if let Some(hook) = hook {
            let info = hook(project_id, name, folders, primary_folder)?;
            self.upsert_managed_project(info.clone());
            return Ok(info);
        }
        let trimmed_name = name.trim();
        if trimmed_name.is_empty() {
            return Err(self
                .locale()
                .text("Project name cannot be empty", "项目名称不能为空")
                .to_owned());
        }
        let mut list = self.managed_projects();
        let idx = if let Some(idx) = list.iter().position(|p| p.project_id == project_id) {
            idx
        } else if let Some(rest) = project_id.strip_prefix("implicit:")
            && let Some((ep_raw, orig_path)) = rest.split_once('\x1f')
        {
            let canon = Self::canonicalize_project_cwd(orig_path, false);
            if let Some(existing) = list.iter().position(|p| p.owns_folder(ep_raw, &canon)) {
                existing
            } else {
                let is_remote = false;
                let deduped = Self::normalize_folder_list(folders, is_remote);
                if deduped.is_empty() {
                    return Err(self
                        .locale()
                        .text(
                            "Project must contain at least one folder",
                            "项目至少需要包含一个文件夹",
                        )
                        .to_owned());
                }
                for f in &deduped {
                    if let Some(conflict) = list.iter().find(|p| p.owns_folder(ep_raw, f)) {
                        let base = Self::project_label_for(f);
                        return Err(match self.locale() {
                            crate::AgentLocale::ZhHans => {
                                format!("文件夹「{base}」已属于项目「{}」", conflict.name)
                            }
                            crate::AgentLocale::En => {
                                format!(
                                    "Folder \"{base}\" already belongs to \"{}\"",
                                    conflict.name
                                )
                            }
                        });
                    }
                }
                let primary = primary_folder
                    .map(|p| Self::canonicalize_project_cwd(p, is_remote))
                    .filter(|p| deduped.contains(p))
                    .unwrap_or_else(|| deduped[0].clone());
                let mut historical_folders = Vec::new();
                if !canon.is_empty() && !deduped.contains(&canon) {
                    historical_folders.push(canon);
                }
                let created = ManagedProjectInfo {
                    project_id: format!("proj-{}", uuid::Uuid::new_v4()),
                    endpoint_id: ep_raw.to_owned(),
                    name: trimmed_name.to_owned(),
                    folders: deduped,
                    primary_folder: primary,
                    archived: false,
                    is_remote,
                    historical_folders,
                };
                list.push(created.clone());
                self.set_managed_projects(list);
                return Ok(created);
            }
        } else {
            return Err(format!("Project not found: {project_id}"));
        };
        let ep = list[idx].endpoint_id.clone();
        let is_remote = list[idx].is_remote;
        let deduped = Self::normalize_folder_list(folders, is_remote);
        if deduped.is_empty() {
            return Err(self
                .locale()
                .text(
                    "Project must contain at least one folder",
                    "项目至少需要包含一个文件夹",
                )
                .to_owned());
        }
        for f in &deduped {
            if let Some(conflict) = list
                .iter()
                .find(|p| p.project_id != project_id && p.owns_folder(&ep, f))
            {
                let base = Self::project_label_for(f);
                return Err(match self.locale() {
                    crate::AgentLocale::ZhHans => {
                        format!("文件夹「{base}」已属于项目「{}」", conflict.name)
                    }
                    crate::AgentLocale::En => {
                        format!("Folder \"{base}\" already belongs to \"{}\"", conflict.name)
                    }
                });
            }
        }
        let primary = primary_folder
            .map(|p| Self::canonicalize_project_cwd(p, is_remote))
            .filter(|p| deduped.contains(p))
            .unwrap_or_else(|| deduped[0].clone());
        let old = list[idx].folders.clone();
        for removed in old {
            if !deduped.contains(&removed) && !list[idx].historical_folders.contains(&removed) {
                list[idx].historical_folders.push(removed);
            }
        }
        list[idx]
            .historical_folders
            .retain(|f| !deduped.contains(f));
        list[idx].name = trimmed_name.to_owned();
        list[idx].folders = deduped;
        list[idx].primary_folder = primary;
        let updated = list[idx].clone();
        self.set_managed_projects(list);
        Ok(updated)
    }

    pub fn set_managed_project_archived(
        &self,
        project_id: &str,
        archived: bool,
    ) -> Result<ManagedProjectInfo, String> {
        let hook = self.inner.borrow().set_project_archived_hook.clone();
        if let Some(hook) = hook {
            let info = hook(project_id, archived)?;
            self.upsert_managed_project(info.clone());
            if archived {
                self.clear_active_session_if_owned(&info);
            }
            return Ok(info);
        }
        let mut list = self.managed_projects();
        let Some(idx) = list.iter().position(|p| p.project_id == project_id) else {
            return Err(format!("Project not found: {project_id}"));
        };
        list[idx].archived = archived;
        let updated = list[idx].clone();
        self.set_managed_projects(list);
        if archived {
            self.clear_active_session_if_owned(&updated);
        }
        Ok(updated)
    }

    pub fn retarget_draft_folder(&self, endpoint_id: &str, project_id: &str, cwd: &str) {
        let Some(project) = self.project_by_id(project_id) else {
            return;
        };
        if project.archived || project.endpoint_id != endpoint_id {
            return;
        }
        let canon = Self::canonicalize_project_cwd(cwd, project.is_remote);
        if !project
            .folders
            .iter()
            .any(|f| Self::canonicalize_project_cwd(f, project.is_remote) == canon)
        {
            return;
        }
        let (Some(source), Some(receiver)) =
            (self.run_binding(), self.run_binding_for(endpoint_id))
        else {
            return;
        };
        // Use a cwd-scoped workspace_id when selecting a non-primary folder so
        // strict workspaceId-first adapters (e.g. Pi) never resolve the primary path instead.
        let target_workspace_id = if Self::canonicalize_project_cwd(
            &project.primary_folder,
            project.is_remote,
        ) == canon
        {
            project.project_id.clone()
        } else {
            Self::workspace_id_for(endpoint_id, &canon)
        };
        let target = DraftProjectTarget {
            endpoint_id: endpoint_id.to_owned(),
            workspace_id: target_workspace_id,
            cwd: canon.clone(),
            label: project.name.clone(),
            is_remote: project.is_remote,
        };
        match receiver.retarget_new_thread_draft_from(&source, target) {
            Ok(Some((previous, next))) => {
                let hook = self.inner.borrow().draft_retarget.clone();
                if let Some(hook) = hook {
                    hook(&previous, &next);
                }
            }
            Ok(None) => {}
            Err(error) => {
                self.set_navigation_notice(Some(error.user_facing_message()));
                return;
            }
        }
        receiver.set_active_draft_project_folders(project.folders.clone());
        self.inner.borrow_mut().active_session = None;
        self.activate_project(endpoint_id, &canon, project.is_remote);
    }

    fn canonicalize_project_cwd(cwd: &str, is_remote: bool) -> String {
        let trimmed = cwd.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        if !is_remote && let Ok(canon) = std::fs::canonicalize(trimmed) {
            return canon.to_string_lossy().into_owned();
        }
        let no_trailing = trimmed.trim_end_matches('/');
        if no_trailing.is_empty() && trimmed.starts_with('/') {
            "/".to_owned()
        } else {
            no_trailing.to_owned()
        }
    }

    fn project_label_for(cwd: &str) -> String {
        std::path::Path::new(cwd)
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(cwd)
            .to_owned()
    }

    fn workspace_id_for(endpoint_id: &str, canonical_cwd: &str) -> String {
        let mut hash: u64 = 0xcbf29ce484222325;
        for byte in endpoint_id
            .as_bytes()
            .iter()
            .chain(std::iter::once(&0xffu8))
            .chain(canonical_cwd.as_bytes().iter())
        {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        let slug: String = Self::project_label_for(canonical_cwd)
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() {
                    ch.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let slug = slug.trim_matches('-');
        let slug = if slug.is_empty() { "project" } else { slug };
        format!("ws-{slug}-{:08x}", (hash & 0xffff_ffff) as u32)
    }

    fn make_project_context(endpoint_id: &str, cwd: &str, is_remote: bool) -> ActiveProjectContext {
        let canonical = Self::canonicalize_project_cwd(cwd, is_remote);
        ActiveProjectContext {
            endpoint_id: endpoint_id.to_owned(),
            workspace_id: Self::workspace_id_for(endpoint_id, &canonical),
            label: Self::project_label_for(&canonical),
            cwd: canonical,
            is_remote,
        }
    }

    pub fn active_project(&self) -> Option<ActiveProjectContext> {
        self.inner.borrow().active_project.clone()
    }

    fn known_project_is_remote(&self, endpoint_id: &str, cwd: &str) -> bool {
        self.inner
            .borrow()
            .known_projects
            .get(&(endpoint_id.to_owned(), cwd.to_owned()))
            .is_some_and(|p| p.is_remote)
    }

    pub fn known_projects(&self) -> Vec<ActiveProjectContext> {
        let (mut known, runs, managed) = {
            let inner = self.inner.borrow();
            let runs = inner
                .run_order
                .iter()
                .filter_map(|id| inner.run_bindings.get(id).cloned())
                .collect::<Vec<_>>();
            (
                inner.known_projects.clone(),
                runs,
                inner.managed_projects.clone(),
            )
        };
        for run in runs {
            let endpoint_id = run.endpoint_id();
            for raw_cwd in run.project_directories() {
                let canon = Self::canonicalize_project_cwd(&raw_cwd, false);
                if managed.iter().any(|p| {
                    p.owns_folder(&endpoint_id, &canon) || p.owns_folder(&endpoint_id, &raw_cwd)
                }) {
                    continue;
                }
                let ctx = Self::make_project_context(&endpoint_id, &raw_cwd, false);
                if !ctx.cwd.is_empty() {
                    known
                        .entry((ctx.endpoint_id.clone(), ctx.cwd.clone()))
                        .or_insert(ctx);
                }
            }
        }
        known.into_values().collect()
    }

    pub fn register_open_project(
        &self,
        endpoint_id: &str,
        cwd: &str,
        is_remote: bool,
    ) -> ActiveProjectContext {
        if let Some(managed) = self.project_for_cwd(endpoint_id, cwd) {
            return ActiveProjectContext {
                endpoint_id: managed.endpoint_id,
                workspace_id: managed.project_id,
                cwd: Self::canonicalize_project_cwd(cwd, is_remote),
                label: managed.name,
                is_remote: managed.is_remote,
            };
        }
        let ctx = Self::make_project_context(endpoint_id, cwd, is_remote);
        if ctx.cwd.is_empty() {
            return ctx;
        }
        let (ctx, sidebar_opt) = {
            let mut inner = self.inner.borrow_mut();
            let stored = inner
                .known_projects
                .entry((ctx.endpoint_id.clone(), ctx.cwd.clone()))
                .or_insert_with(|| ctx.clone())
                .clone();
            inner.revision = inner.revision.saturating_add(1);
            (stored, inner.sidebar.clone())
        };
        if let Some(sb) = sidebar_opt {
            sb.register_workspace(
                endpoint_id.to_owned(),
                SidebarWorkspaceEntry {
                    workspace_id: ctx.workspace_id.clone(),
                    label: ctx.label.clone(),
                    path: Some(ctx.cwd.clone()),
                    is_remote: ctx.is_remote,
                    ..Default::default()
                },
            );
        }
        self.notify_wakes();
        ctx
    }

    pub fn invalidate_workspace_cache(&self) {
        {
            let mut inner = self.inner.borrow_mut();
            inner.workspace_cache.clear();
            inner.revision = inner.revision.saturating_add(1);
        }
        self.notify_wakes();
    }

    pub fn activate_project(
        &self,
        endpoint_id: &str,
        cwd: &str,
        is_remote: bool,
    ) -> Option<ActiveProjectContext> {
        let ctx = self.register_open_project(endpoint_id, cwd, is_remote);
        if ctx.cwd.is_empty() {
            return None;
        }
        let key = (ctx.endpoint_id.clone(), ctx.cwd.clone());
        let (cached_ws, resolver, run_opt) = {
            let inner = self.inner.borrow();
            (
                inner.workspace_cache.get(&key).cloned(),
                inner.workspace_resolver.clone(),
                inner.run_bindings.get(endpoint_id).cloned(),
            )
        };
        let resolved_ws = cached_ws.or_else(|| {
            resolver
                .as_ref()
                .and_then(|resolve| resolve(&ctx.endpoint_id, &ctx.cwd, is_remote).ok())
        });
        let hook_opt = {
            let mut inner = self.inner.borrow_mut();
            inner.active_endpoint_id = Some(ctx.endpoint_id.clone());
            inner.active_project = Some(ctx.clone());
            if let Some(ws) = resolved_ws {
                let ws_rev = ws.ui_revision();
                let ws_id = ws.workspace_id();
                inner.workspace_cache.insert(key, Arc::clone(&ws));
                inner.active_workspace_id = Some(ws_id);
                inner.workspace = Some(ws);
                self.last_observed_ws_revision.set(ws_rev);
            } else {
                inner.active_workspace_id = Some(ctx.workspace_id.clone());
            }
            inner.revision = inner.revision.saturating_add(1);
            inner.project_changed_hook.clone()
        };
        if let Some(run) = run_opt {
            run.set_default_cwd(ctx.cwd.clone());
        }
        if let Some(hook) = hook_opt {
            hook(&ctx);
        }
        self.notify_wakes();
        Some(ctx)
    }

    /// The host owns stable instance identities per destination. Once installed
    /// the send hook owns every new-thread send, even if the source is offline.
    /// Project None for the source instance, Some(menu label) for a different one.
    pub fn set_draft_harness_hooks(
        &self,
        project: impl Fn(&SharedAgentWorkbench, &ComposerDestination) -> Option<String> + 'static,
        choose: impl Fn(&SharedAgentWorkbench, &ComposerDestination, &str) + 'static,
        send: impl Fn(&SharedAgentWorkbench, DraftSubmission) + 'static,
    ) {
        self.inner.borrow_mut().draft_harness = Some(Rc::new(DraftHarnessHooks {
            project: Box::new(project),
            choose: Box::new(choose),
            send: Box::new(send),
        }));
        self.bump_revision();
    }

    pub(crate) fn routed_draft_harness(
        &self,
        snapshot: &tekes_agent_presentation::RunSnapshot,
    ) -> Option<String> {
        let hooks = self.inner.borrow().draft_harness.clone()?;
        let destination = &snapshot.selection.as_ref()?.destination;
        match destination {
            ComposerDestination::NewThread { .. } => (hooks.project)(self, destination),
            ComposerDestination::Run { .. } => None,
        }
    }

    pub(crate) fn choose_draft_harness(
        &self,
        destination: &ComposerDestination,
        value: &str,
    ) -> bool {
        let hooks = self.inner.borrow().draft_harness.clone();
        let Some(hooks) = hooks else { return false };
        (hooks.choose)(self, destination, value);
        true
    }

    /// Route Send from the originally mounted composer, including keyboard shortcuts.
    pub fn request_composer_send(
        &self,
        source: &Arc<RunWorkbenchBinding>,
        destination: &ComposerDestination,
    ) {
        if !self
            .run_binding()
            .is_some_and(|run| Arc::ptr_eq(&run, source))
            || (source.controller().has_draft_attachments(destination)
                && !self.attachment_destination_is_current(destination))
        {
            return;
        }
        let hooks = self.inner.borrow().draft_harness.clone();
        let (
            Some(hooks),
            ComposerDestination::NewThread {
                endpoint_id,
                workspace_id,
            },
        ) = (hooks, destination)
        else {
            source.submit_destination(destination);
            return;
        };
        let snapshot = source.run_snapshot();
        let Some(selection) = snapshot
            .selection
            .as_ref()
            .filter(|s| &s.destination == destination)
        else {
            return;
        };
        if snapshot.submissions.iter().any(|s| s.blocks_submission()) {
            return;
        }
        let Some(project) = source
            .active_draft_target()
            .filter(|p| &p.endpoint_id == endpoint_id && &p.workspace_id == workspace_id)
        else {
            self.set_navigation_notice(Some(
                self.locale()
                    .text("Select a project before sending", "请先选择项目再发送")
                    .to_owned(),
            ));
            return;
        };
        (hooks.send)(
            self,
            DraftSubmission {
                selection: selection.clone(),
                draft: snapshot.draft.clone(),
                project,
                source: Arc::clone(source),
                context_revision: snapshot.draft_context_revision,
            },
        );
    }

    /// Called on the UI thread after resolving the chosen instance. A successful
    /// return means dispatch started, not that the endpoint accepted the prompt.
    pub fn submit_draft_to(
        &self,
        request: &DraftSubmission,
        target_endpoint_id: &str,
        policy: Option<&tekes_agent_contract::AttachmentPolicy>,
    ) -> Result<(), String> {
        let source = &request.source;
        let snapshot = source.run_snapshot();
        let dest = &request.selection.destination;
        if !self
            .run_binding()
            .is_some_and(|run| Arc::ptr_eq(&run, source))
            || snapshot.selection.as_ref() != Some(&request.selection)
            || snapshot.draft != request.draft
            || snapshot.draft_context_revision != request.context_revision
            || source.active_draft_target().as_ref() != Some(&request.project)
            || (request.has_attachments() && !self.attachment_destination_is_current(dest))
        {
            return Err("Draft changed while connecting".into());
        }
        if target_endpoint_id == dest.endpoint_id() {
            return source
                .try_submit_destination(dest)
                .map_err(|e| e.user_facing_message());
        }
        let target = self
            .run_binding_for(target_endpoint_id)
            .ok_or("Selected endpoint is unavailable")?;
        let project = &request.project;
        let target_project = DraftProjectTarget {
            endpoint_id: target_endpoint_id.to_owned(),
            workspace_id: Self::workspace_id_for(target_endpoint_id, &project.cwd),
            ..project.clone()
        };
        target
            .submit_new_thread_from(
                source,
                &request.selection,
                &request.draft,
                target_project,
                policy,
            )
            .map_err(|e| e.user_facing_message())?;
        self.inner.borrow_mut().active_session = None;
        self.activate_project(target_endpoint_id, &project.cwd, project.is_remote);
        Ok(())
    }

    /// Route an explicit New Thread request to the host's chosen endpoint. A
    /// hook owns completion, including any decision to leave the current draft
    /// untouched. Call begin_new_thread_in_project to select a registered target.
    pub fn set_new_thread_hook<F>(&self, hook: F)
    where
        F: Fn(&SharedAgentWorkbench, &str, &str, bool) + 'static,
    {
        self.inner.borrow_mut().new_thread_hook = Some(Rc::new(hook));
    }

    pub fn request_new_thread_in_project(&self, endpoint_id: &str, cwd: &str, is_remote: bool) {
        // Folder groups carry only an endpoint and path. Recover remote
        // ownership before the host chooses a default for a new thread.
        let is_remote = is_remote || self.known_project_is_remote(endpoint_id, cwd);
        let hook = self.inner.borrow().new_thread_hook.clone();
        if let Some(hook) = hook {
            hook(self, endpoint_id, cwd, is_remote);
        } else {
            self.begin_new_thread_in_project(endpoint_id, cwd, is_remote);
        }
    }

    pub fn begin_new_thread_for_active_project(&self) {
        let Some(run) = self.run_binding() else {
            return;
        };
        let active = self.active_project();
        let (endpoint_id, cwd, is_remote) = match active {
            Some(ctx) if ctx.endpoint_id == run.endpoint_id() => {
                (ctx.endpoint_id, ctx.cwd, ctx.is_remote)
            }
            _ => (
                run.endpoint_id(),
                run.active_cwd().unwrap_or_else(|| run.default_cwd()),
                false,
            ),
        };
        self.request_new_thread_in_project(&endpoint_id, &cwd, is_remote);
    }

    pub fn begin_new_thread_in_project(&self, endpoint_id: &str, cwd: &str, is_remote: bool) {
        let Some(run) = self
            .run_binding_for(endpoint_id)
            .or_else(|| self.run_binding())
        else {
            return;
        };
        let resolved_ep = run.endpoint_id();
        let ctx = self
            .activate_project(&resolved_ep, cwd, is_remote)
            .unwrap_or_else(|| ActiveProjectContext {
                endpoint_id: resolved_ep.clone(),
                workspace_id: Self::workspace_id_for(&resolved_ep, cwd),
                cwd: cwd.to_owned(),
                label: Self::project_label_for(cwd),
                is_remote,
            });
        {
            let mut inner = self.inner.borrow_mut();
            inner.active_endpoint_id = Some(resolved_ep.clone());
            inner.active_session = None;
            inner.revision = inner.revision.saturating_add(1);
        }
        let managed_folders = self
            .project_for_cwd(&ctx.endpoint_id, &ctx.cwd)
            .map(|p| p.folders)
            .unwrap_or_default();
        run.begin_new_thread_draft(DraftProjectTarget {
            endpoint_id: ctx.endpoint_id,
            workspace_id: ctx.workspace_id,
            cwd: ctx.cwd,
            label: ctx.label,
            is_remote: ctx.is_remote,
        });
        run.set_active_draft_project_folders(managed_folders);
        self.notify_wakes();
    }

    /// Move host-owned choices only when a project change actually moved a draft.
    /// Replace any stale target choice even if the source used its default.
    pub fn set_draft_retarget_hook(
        &self,
        hook: impl Fn(&ComposerDestination, &ComposerDestination) + 'static,
    ) {
        self.inner.borrow_mut().draft_retarget = Some(Rc::new(hook));
    }

    pub fn retarget_draft_project(&self, endpoint_id: &str, workspace_id: &str) {
        let target_ctx = self
            .known_projects()
            .into_iter()
            .find(|p| p.endpoint_id == endpoint_id && p.workspace_id == workspace_id);
        let Some(ctx) = target_ctx else {
            return;
        };
        let (Some(source), Some(receiver)) =
            (self.run_binding(), self.run_binding_for(&ctx.endpoint_id))
        else {
            return;
        };
        let target = DraftProjectTarget {
            endpoint_id: ctx.endpoint_id.clone(),
            workspace_id: ctx.workspace_id,
            cwd: ctx.cwd.clone(),
            label: ctx.label,
            is_remote: ctx.is_remote,
        };
        match receiver.retarget_new_thread_draft_from(&source, target) {
            Ok(Some((previous, next))) => {
                let hook = self.inner.borrow().draft_retarget.clone();
                if let Some(hook) = hook {
                    hook(&previous, &next);
                }
            }
            Ok(None) => {}
            Err(error) => {
                self.set_navigation_notice(Some(error.user_facing_message()));
                return;
            }
        }
        let managed_folders = self
            .project_for_cwd(&ctx.endpoint_id, &ctx.cwd)
            .map(|p| p.folders)
            .unwrap_or_default();
        receiver.set_active_draft_project_folders(managed_folders);
        self.inner.borrow_mut().active_session = None;
        self.activate_project(&ctx.endpoint_id, &ctx.cwd, ctx.is_remote);
    }

    /// Choose a recovery workspace without activating it or migrating the current draft.
    pub fn pick_project_folder(&self) -> Option<String> {
        let project = self.active_project();
        if let Some(remote) = project.as_ref().filter(|p| p.is_remote) {
            let picker = self.inner.borrow().host_folder_picker.clone()?;
            picker(&remote.endpoint_id, Some(&remote.cwd))
        } else {
            let picker = self.inner.borrow().local_folder_picker.clone()?;
            picker(project.as_ref().map(|p| p.cwd.as_str()))
        }
    }

    /// Selecting a different folder opens its own draft. Only an explicit
    /// project change in the composer can move an existing draft.
    pub fn select_project(
        &self,
        endpoint_id: &str,
        cwd: &str,
        is_remote: bool,
    ) -> Option<ActiveProjectContext> {
        self.run_binding_for(endpoint_id)?;
        let is_remote = is_remote || self.known_project_is_remote(endpoint_id, cwd);
        let ctx = Self::make_project_context(endpoint_id, cwd, is_remote);
        if ctx.cwd.is_empty() {
            return None;
        }
        if self.active_project().as_ref() != Some(&ctx) {
            self.begin_new_thread_in_project(endpoint_id, &ctx.cwd, is_remote);
        }
        self.active_project()
    }

    pub fn open_local_project(&self, for_draft: bool) -> Option<ActiveProjectContext> {
        let endpoint_id = self.run_binding()?.endpoint_id();
        let picker = self.inner.borrow().local_folder_picker.clone()?;
        let project = self.active_project().filter(|p| !p.is_remote);
        let chosen = picker(project.as_ref().map(|p| p.cwd.as_str()))?;
        if !for_draft {
            return self.select_project(&endpoint_id, &chosen, false);
        }
        let ctx = self.register_open_project(&endpoint_id, &chosen, false);
        self.retarget_draft_project(&ctx.endpoint_id, &ctx.workspace_id);
        Some(ctx)
    }

    pub fn open_host_folder_for_draft(&self) -> Option<ActiveProjectContext> {
        let (picker, initial_dir, endpoint_id) = {
            let inner = self.inner.borrow();
            let run = Self::active_run_from_inner(&inner);
            (
                inner.host_folder_picker.clone(),
                inner.active_project.as_ref().map(|p| p.cwd.clone()),
                run.as_ref()
                    .map(|r| r.endpoint_id())
                    .or_else(|| inner.active_endpoint_id.clone())
                    .unwrap_or_default(),
            )
        };
        let picker = picker?;
        if endpoint_id.is_empty() {
            return None;
        }
        let chosen = picker(&endpoint_id, initial_dir.as_deref())?;
        let ctx = self.register_open_project(&endpoint_id, &chosen, true);
        self.retarget_draft_project(&ctx.endpoint_id, &ctx.workspace_id);
        Some(ctx)
    }

    pub fn set_active_session(&self, address: SessionAddress) {
        {
            let mut inner = self.inner.borrow_mut();
            let changed = inner.active_session.as_ref() != Some(&address);
            if inner.run_bindings.contains_key(&address.endpoint_id) {
                inner.active_endpoint_id = Some(address.endpoint_id.clone());
            }
            inner.active_session = Some(address.clone());
            if changed {
                inner.revision = inner.revision.saturating_add(1);
                let nav_id = Self::navigation_id("visit");
                inner.pending_navigation.push_back(navigation::Entry {
                    id: nav_id,
                    route: "agent-session".to_owned(),
                    params: serde_json::json!({
                        "endpointId": address.endpoint_id,
                        "sessionId": address.session_id,
                    }),
                });
            }
        }
        self.notify_wakes();
    }

    pub fn active_workspace_id(&self) -> Option<String> {
        self.inner.borrow().active_workspace_id.clone()
    }

    pub fn set_active_workspace_id(&self, workspace_id: Option<String>) {
        {
            let mut inner = self.inner.borrow_mut();
            if inner.active_workspace_id != workspace_id {
                inner.active_workspace_id = workspace_id;
                inner.revision = inner.revision.saturating_add(1);
            }
        }
        self.notify_wakes();
    }

    pub fn enqueue_navigation(&self, mut entry: navigation::Entry) {
        {
            let mut inner = self.inner.borrow_mut();
            entry.id = Self::navigation_id(&entry.id);
            inner.pending_navigation.push_back(entry);
            inner.revision = inner.revision.saturating_add(1);
        }
        self.notify_wakes();
    }

    pub fn pop_navigation(&self) -> Option<navigation::Entry> {
        self.inner.borrow_mut().pending_navigation.pop_front()
    }

    pub fn pop_container_open_request(&self) -> Option<ContainerOpenRequest> {
        self.inner.borrow_mut().pending_container_opens.pop_front()
    }

    pub fn enqueue_container_open(&self, request: ContainerOpenRequest) {
        {
            let mut inner = self.inner.borrow_mut();
            inner.pending_container_opens.push_back(request);
            inner.revision = inner.revision.saturating_add(1);
        }
        self.notify_wakes();
    }

    pub(crate) fn navigation_confirmed(&self) -> bool {
        self.inner.borrow().navigation_confirmed
    }

    pub(crate) fn set_navigation_confirmed(&self, ready: bool) {
        if self.navigation_confirmed() != ready {
            self.inner.borrow_mut().navigation_confirmed = ready;
            self.bump_revision();
        }
    }

    pub fn can_open_sidechat(&self) -> bool {
        let (Some(address), Some(run)) = (self.active_session(), self.run_binding()) else {
            return false;
        };
        let Some(parent) = run.current_scope() else {
            return false;
        };
        parent.endpoint_id == address.endpoint_id
            && parent.session_id == address.session_id
            && self.panel_parent_is_current(&parent)
            && tekes_agent_presentation::SideChatController::can_create(run.runtime(), &parent)
    }

    pub(crate) fn panel_parent_is_current(
        &self,
        parent: &tekes_agent_presentation::RunScope,
    ) -> bool {
        if !self.navigation_confirmed() {
            return false;
        }
        let Some(project) = self.active_project() else {
            return true;
        };
        project.endpoint_id == parent.endpoint_id
            && self
                .run_binding_for(&parent.endpoint_id)
                .and_then(|run| run.session_cwd(&parent.session_id))
                .is_some_and(|cwd| {
                    cwd == project.cwd
                        || Self::canonicalize_project_cwd(&cwd, project.is_remote) == project.cwd
                })
    }

    pub(crate) fn artifact_workspace(
        &self,
        req: &ArtifactOpenRequest,
    ) -> Option<Arc<WorkspaceBinding>> {
        if !self.navigation_confirmed()
            || self.active_workspace_id().as_ref() != Some(&req.workspace_id)
            || req
                .source_scope
                .as_ref()
                .is_some_and(|parent| !self.panel_parent_is_current(parent))
        {
            return None;
        }
        self.workspace_binding()
            .filter(|ws| ws.workspace_id() == req.workspace_id)
    }

    pub fn open_artifact(&self, req: ArtifactOpenRequest) {
        if let Some(ws) = self.artifact_workspace(&req) {
            ws.load_artifact_async(&req.path);
        }
        let dedup_key = format!("artifact:{}:{}", req.workspace_id, req.path);
        let title = req
            .path
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(&req.path)
            .to_owned();
        {
            let mut inner = self.inner.borrow_mut();
            inner
                .open_artifact_requests
                .insert(dedup_key.clone(), req.clone());
            inner.pending_artifacts.push_back(req.clone());
            inner
                .pending_commands
                .push_back(WorkbenchCommand::OpenArtifact(req));
            inner
                .pending_container_opens
                .push_back(ContainerOpenRequest::OpenOrCreate {
                    factory_id: "artifact-viewer".to_owned(),
                    dedup_key: Some(dedup_key),
                    title: Some(title),
                });
            inner.revision = inner.revision.saturating_add(1);
        }
        self.notify_wakes();
    }

    pub fn artifact_request_for_key(&self, dedup_key: &str) -> Option<ArtifactOpenRequest> {
        self.inner
            .borrow()
            .open_artifact_requests
            .get(dedup_key)
            .cloned()
    }

    pub fn open_child_run(&self, req: ChildRunOpenRequest) {
        let dedup_key = format!(
            "child-run:{}:{}",
            req.scope.endpoint_id, req.child_session_id
        );
        let title = if req.title.trim().is_empty() {
            "Subagent".to_owned()
        } else {
            req.title.clone()
        };
        {
            let mut inner = self.inner.borrow_mut();
            inner
                .open_child_run_requests
                .insert(dedup_key.clone(), req.clone());
            inner.pending_child_runs.push_back(req.clone());
            inner
                .pending_commands
                .push_back(WorkbenchCommand::OpenChildRun(req));
            inner
                .pending_container_opens
                .push_back(ContainerOpenRequest::OpenOrCreate {
                    factory_id: "child-run".to_owned(),
                    dedup_key: Some(dedup_key),
                    title: Some(title),
                });
            inner.revision = inner.revision.saturating_add(1);
        }
        self.notify_wakes();
    }

    pub fn child_run_request_for_key(&self, dedup_key: &str) -> Option<ChildRunOpenRequest> {
        self.inner
            .borrow()
            .open_child_run_requests
            .get(dedup_key)
            .cloned()
    }

    pub fn open_sidechat(&self, req: SideChatOpenRequest) {
        let dedup_key = format!("sidechat:{}", req.sidechat_id);
        let title = if req.title.trim().is_empty() {
            "SideChat".to_owned()
        } else {
            req.title.clone()
        };
        {
            let mut inner = self.inner.borrow_mut();
            inner
                .open_sidechat_requests
                .insert(dedup_key.clone(), req.clone());
            inner.pending_sidechats.push_back(req.clone());
            inner
                .pending_commands
                .push_back(WorkbenchCommand::OpenSideChat(req));
            inner
                .pending_container_opens
                .push_back(ContainerOpenRequest::OpenOrCreate {
                    factory_id: "sidechat".to_owned(),
                    dedup_key: Some(dedup_key),
                    title: Some(title),
                });
            inner.revision = inner.revision.saturating_add(1);
        }
        self.notify_wakes();
    }

    pub fn sidechat_request_for_key(&self, dedup_key: &str) -> Option<SideChatOpenRequest> {
        self.inner
            .borrow()
            .open_sidechat_requests
            .get(dedup_key)
            .cloned()
    }

    pub fn open_tasks_panel(&self) {
        self.enqueue_container_open(ContainerOpenRequest::OpenOrCreate {
            factory_id: "tasks-queue".to_owned(),
            dedup_key: Some("tasks-queue".to_owned()),
            title: Some("Tasks & Queue".to_owned()),
        });
    }

    pub fn open_transcript_link(
        &self,
        link: &str,
        source_scope: Option<tekes_agent_presentation::RunScope>,
    ) {
        let effective_scope =
            source_scope.or_else(|| self.run_binding().and_then(|r| r.current_scope()));
        let workspace_id = self
            .active_workspace_id()
            .unwrap_or_else(|| "ws-main".to_owned());
        if let Some(path) = link
            .strip_prefix("doc:")
            .or_else(|| link.strip_prefix("file:"))
            .or_else(|| link.strip_prefix("artifact:"))
        {
            let trimmed = path.trim();
            if !trimmed.is_empty() {
                self.open_artifact(ArtifactOpenRequest {
                    workspace_id,
                    path: trimmed.to_owned(),
                    revision: None,
                    line_hint: None,
                    source_scope: effective_scope,
                });
            }
        } else if let Some(turn_key) = link.strip_prefix("turn:") {
            let trimmed = turn_key.trim();
            let addr = effective_scope
                .as_ref()
                .map(|s| s.address())
                .or_else(|| self.active_session());
            if !trimmed.is_empty()
                && let Some(addr) = addr
            {
                self.navigate_to_turn(addr, trimmed);
            }
        } else if let Some(rest) = link.strip_prefix("session:") {
            let (session_part, turn_part) = rest
                .split_once('#')
                .map_or((rest.trim(), None), |(s, t)| (s.trim(), Some(t.trim())));
            let endpoint_id = effective_scope
                .as_ref()
                .map(|s| s.endpoint_id.clone())
                .or_else(|| self.active_session().map(|a| a.endpoint_id))
                .or_else(|| self.run_binding().map(|r| r.endpoint_id()))
                .unwrap_or_default();
            if !session_part.is_empty() && !endpoint_id.is_empty() {
                let addr = SessionAddress {
                    endpoint_id,
                    session_id: session_part.to_owned(),
                };
                if let Some(turn_key) = turn_part.filter(|t| !t.is_empty()) {
                    self.navigate_to_turn(addr, turn_key);
                } else {
                    self.select_session(addr);
                }
            }
        } else if link == "tasks:" || link.starts_with("tasks:") {
            self.open_tasks_panel();
        } else {
            let trimmed = link.trim();
            if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
                let hook = self.inner.borrow().open_external_url_hook.clone();
                if let Some(cb) = hook {
                    cb(trimmed);
                } else {
                    self.bump_revision();
                }
            }
        }
    }

    pub fn enqueue_command(&self, command: WorkbenchCommand) {
        {
            let mut inner = self.inner.borrow_mut();
            match &command {
                WorkbenchCommand::QuoteToComposer(req) => {
                    inner.pending_quotes.push_back(req.clone());
                }
                WorkbenchCommand::OpenArtifact(req) => {
                    inner.pending_artifacts.push_back(req.clone());
                }
                WorkbenchCommand::OpenChildRun(req) => {
                    inner.pending_child_runs.push_back(req.clone());
                }
                WorkbenchCommand::OpenSideChat(req) => {
                    inner.pending_sidechats.push_back(req.clone());
                }
                _ => {}
            }
            inner.pending_commands.push_back(command);
            inner.revision = inner.revision.saturating_add(1);
        }
        self.notify_wakes();
    }

    pub fn drain_commands(&self) -> Vec<WorkbenchCommand> {
        self.inner.borrow_mut().pending_commands.drain(..).collect()
    }

    pub fn drain_composer_quotes(&self) -> Vec<ComposerQuoteRequest> {
        self.inner.borrow_mut().pending_quotes.drain(..).collect()
    }

    pub fn drain_artifact_opens(&self) -> Vec<ArtifactOpenRequest> {
        self.inner
            .borrow_mut()
            .pending_artifacts
            .drain(..)
            .collect()
    }

    pub fn drain_child_run_opens(&self) -> Vec<ChildRunOpenRequest> {
        self.inner
            .borrow_mut()
            .pending_child_runs
            .drain(..)
            .collect()
    }

    pub fn drain_sidechat_opens(&self) -> Vec<SideChatOpenRequest> {
        self.inner
            .borrow_mut()
            .pending_sidechats
            .drain(..)
            .collect()
    }
}

/// `Send + Sync` background publisher handle that updates shared state and calls `WindowWake`.
#[derive(Clone, Debug)]
pub struct BackgroundNotePublisher {
    wake_hub: Arc<AppHostWakeHub>,
    background_revision: Arc<std::sync::atomic::AtomicU64>,
    background_note: Arc<Mutex<Option<String>>>,
}

impl BackgroundNotePublisher {
    pub fn publish(&self, note: impl Into<String>) {
        *self
            .background_note
            .lock()
            .expect("background note lock poisoned") = Some(note.into());
        self.background_revision
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        self.wake_hub.wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polling_an_already_published_result_does_not_schedule_another_wake() {
        let workbench = SharedAgentWorkbench::new();
        let wakes = || {
            workbench
                .wake_hub
                .notifications
                .load(std::sync::atomic::Ordering::Relaxed)
        };
        let before = workbench.revision();
        let pending = Cell::new(true);
        workbench.set_host_poll_hook(move |workbench| {
            if pending.take() {
                assert_eq!(workbench.advance_host_revision(), before + 1);
            }
        });

        // A service publishes once. Navigation and detail both poll in this frame.
        workbench.notify_wakes();
        for _ in 0..2 {
            workbench.poll_host_updates();
            assert_eq!(workbench.sync_background_revision(), before + 1);
        }
        assert_eq!(wakes(), 1);

        // A subsequent user action and an independent publication must still wake.
        assert_eq!(workbench.bump_revision(), before + 2);
        assert_eq!(wakes(), 2);
        workbench.publish_background_note_sender().publish("ready");
        assert_eq!(wakes(), 3);
        assert_eq!(workbench.sync_background_revision(), before + 3);
        assert_eq!(workbench.background_status().as_deref(), Some("ready"));
    }

    #[test]
    fn clipboard_and_external_url_hooks_fire_for_copy_and_http_links() {
        let workbench = SharedAgentWorkbench::new();
        assert!(!workbench.copy_to_clipboard("noop"));

        let copied = Rc::new(RefCell::new(Vec::<String>::new()));
        let copied_sink = copied.clone();
        workbench.set_clipboard_hook(move |text| copied_sink.borrow_mut().push(text.to_owned()));
        assert!(workbench.copy_to_clipboard("hello clipboard"));
        assert_eq!(copied.borrow().as_slice(), ["hello clipboard"]);

        let opened = Rc::new(RefCell::new(Vec::<String>::new()));
        let opened_sink = opened.clone();
        workbench.set_open_external_url_hook(move |url| {
            opened_sink.borrow_mut().push(url.to_owned());
        });
        workbench.open_transcript_link("https://jalan.net", None);
        workbench.open_transcript_link(" http://travel.rakuten.co.jp ", None);
        workbench.open_transcript_link("javascript:alert(1)", None);
        assert_eq!(
            opened.borrow().as_slice(),
            ["https://jalan.net", "http://travel.rakuten.co.jp"]
        );
    }
}
