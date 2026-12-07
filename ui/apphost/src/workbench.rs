//! Shared workbench coordinator and `WindowWake` hub for `tekes-ui-app-host` containers.
//! Enforces zero-sibling-borrow coordination across `nav_bar`, `focus`, and `others`.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use tekes_agent_contract::{ArtifactSelectionReference, SessionAddress};
use tekes_agent_presentation::SidebarWorkspaceEntry;
use tekes_agent_ui_bindings::{
    ArtifactOpenRequest, ChildRunBinding, ChildRunOpenRequest, ComposerQuoteRequest,
    DraftProjectTarget, HarnessSettingsBinding, RunWorkbenchBinding, SideChatBinding,
    SideChatOpenRequest, SidebarWorkbenchBinding, UiWakeNotifier, WorkbenchCommand,
    WorkspaceBinding,
};
use tekes_ui_app_host::{
    ContainerOpenRequest, NavigationActivation, NavigationActivationKind, NavigationStatus,
    navigation,
};
use tekes_ui_platform_macos::{WakeResult, WindowWake};

/// Thread-safe registry of active `WindowWake` handles; safe to clone into Tokio tasks.
#[derive(Debug, Default)]
pub struct AppHostWakeHub {
    wakes: Mutex<Vec<WindowWake>>,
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

type WorkspaceResolverFn = Rc<dyn Fn(&str, &str, bool) -> anyhow::Result<Arc<WorkspaceBinding>>>;
type LocalFolderPickerFn = Rc<dyn Fn(Option<&str>) -> Option<String>>;
type HostFolderPickerFn = Rc<dyn Fn(&str, Option<&str>) -> Option<String>>;
type ProjectChangedHookFn = Rc<dyn Fn(&ActiveProjectContext)>;
type OpenSettingsHookFn = Rc<dyn Fn()>;
type HostPollHookFn = Rc<dyn Fn(&SharedAgentWorkbench)>;

struct ScopedNavigation {
    scope: String,
    project: Option<ActiveProjectContext>,
    ready: bool,
}

impl ScopedNavigation {
    fn matches_project(&self, active: Option<&ActiveProjectContext>) -> bool {
        match (self.project.as_ref(), active) {
            (Some(expected), Some(active)) => {
                expected.cwd == active.cwd
                    && expected.is_remote == active.is_remote
                    && (!active.is_remote || expected.endpoint_id == active.endpoint_id)
            }
            (None, None) => true,
            _ => false,
        }
    }
}

struct WorkbenchInner {
    revision: u64,
    active_session: Option<SessionAddress>,
    active_workspace_id: Option<String>,
    active_project: Option<ActiveProjectContext>,
    known_projects: BTreeMap<(String, String), ActiveProjectContext>,
    workspace_cache: BTreeMap<(String, String), Arc<WorkspaceBinding>>,
    workspace_resolver: Option<WorkspaceResolverFn>,
    local_folder_picker: Option<LocalFolderPickerFn>,
    host_folder_picker: Option<HostFolderPickerFn>,
    project_changed_hook: Option<ProjectChangedHookFn>,
    open_settings_hook: Option<OpenSettingsHookFn>,
    host_poll_hook: Option<HostPollHookFn>,
    expand_thinking_default: bool,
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
    scoped_navigation: Option<ScopedNavigation>,
    pending_navigation: VecDeque<navigation::Entry>,
    pending_container_opens: VecDeque<ContainerOpenRequest>,
    open_artifact_requests: BTreeMap<String, ArtifactOpenRequest>,
    open_child_run_requests: BTreeMap<String, ChildRunOpenRequest>,
    open_sidechat_requests: BTreeMap<String, SideChatOpenRequest>,
    navigation_notice: Option<String>,
    pending_turn_reveal: Option<(SessionAddress, String)>,
    last_revealed_turn: Option<(SessionAddress, String)>,
    next_navigation_seq: u64,
    seen_navigation_ids: BTreeSet<String>,
    pending_commands: VecDeque<WorkbenchCommand>,
    pending_quotes: VecDeque<ComposerQuoteRequest>,
    pending_artifacts: VecDeque<ArtifactOpenRequest>,
    pending_child_runs: VecDeque<ChildRunOpenRequest>,
    pending_sidechats: VecDeque<SideChatOpenRequest>,
    child_runs: BTreeMap<String, Arc<ChildRunBinding>>,
    sidechats: BTreeMap<String, Arc<SideChatBinding>>,
    harness_settings: Option<Arc<HarnessSettingsBinding>>,
    background_text_updates: BTreeMap<String, String>,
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
                revision: 1,
                active_session: None,
                active_workspace_id: Some("ws-main".to_owned()),
                active_project: None,
                known_projects: BTreeMap::new(),
                workspace_cache: BTreeMap::new(),
                workspace_resolver: None,
                local_folder_picker: None,
                host_folder_picker: None,
                project_changed_hook: None,
                open_settings_hook: None,
                host_poll_hook: None,
                expand_thinking_default: false,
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
                scoped_navigation: None,
                pending_navigation: VecDeque::new(),
                pending_container_opens: VecDeque::new(),
                open_artifact_requests: BTreeMap::new(),
                open_child_run_requests: BTreeMap::new(),
                open_sidechat_requests: BTreeMap::new(),
                navigation_notice: None,
                pending_turn_reveal: None,
                last_revealed_turn: None,
                next_navigation_seq: 1,
                seen_navigation_ids: BTreeSet::new(),
                pending_commands: VecDeque::new(),
                pending_quotes: VecDeque::new(),
                pending_artifacts: VecDeque::new(),
                pending_child_runs: VecDeque::new(),
                pending_sidechats: VecDeque::new(),
                child_runs: BTreeMap::new(),
                sidechats: BTreeMap::new(),
                harness_settings: None,
                background_text_updates: BTreeMap::new(),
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
    }

    pub(crate) fn trigger_open_settings(&self) {
        let hook = self.inner.borrow().open_settings_hook.clone();
        if let Some(cb) = hook {
            cb();
        }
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
            let desired_project = {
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
                            let nav_id = Self::allocate_unique_nav_id(
                                &mut inner,
                                format!(
                                    "visit:{}:{}",
                                    scope_addr.endpoint_id, scope_addr.session_id
                                ),
                            );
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
                            let is_remote = inner.scoped_navigation.is_some()
                                && Self::known_remote_endpoint(
                                    &inner.known_projects,
                                    &scope_addr.endpoint_id,
                                );
                            let canonical = Self::canonicalize_project_cwd(&cwd, is_remote);
                            let needs_switch = inner.active_project.as_ref().is_none_or(|p| {
                                p.endpoint_id != scope_addr.endpoint_id
                                    || p.cwd != canonical
                                    || inner.scoped_navigation.is_some() && p.is_remote != is_remote
                            });
                            needs_switch.then_some((scope_addr.endpoint_id, canonical, is_remote))
                        })
                    } else if run.is_new_thread_draft() {
                        inner.active_session = None;
                        run.active_draft_target().and_then(|draft| {
                            let canonical =
                                Self::canonicalize_project_cwd(&draft.cwd, draft.is_remote);
                            let needs_switch = inner.active_project.as_ref().is_none_or(|p| {
                                p.endpoint_id != draft.endpoint_id || p.cwd != canonical
                            });
                            needs_switch.then_some((
                                draft.endpoint_id,
                                canonical,
                                inner.scoped_navigation.is_some() && draft.is_remote,
                            ))
                        })
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some((ep, cwd, is_remote)) = desired_project {
                let _ = self.activate_project(&ep, &cwd, is_remote);
            }
            return self.inner.borrow().revision;
        }
        self.inner.borrow().revision
    }

    /// Deliver any pending Composer quotes/attachments into the active `RunWorkbenchBinding`.
    pub fn pump_composer_requests(&self) {
        if !self.navigation_actions_allowed() {
            return;
        }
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
            let scoped = self.uses_scoped_navigation();
            let selected = run.current_destination();
            for q in quotes {
                if !scoped || q.destination.is_some() && q.destination == selected {
                    self.set_latest_quote(q.reference.clone());
                    run.apply_quote(q);
                }
            }
            for (dest, path) in attachments {
                if !scoped || dest.is_some() && dest == selected {
                    run.attach_file_path(dest, path);
                }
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

    pub fn bump_revision(&self) -> u64 {
        let rev = {
            let mut inner = self.inner.borrow_mut();
            inner.revision = inner.revision.saturating_add(1);
            inner.revision
        };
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

    pub fn active_session(&self) -> Option<SessionAddress> {
        self.inner.borrow().active_session.clone()
    }

    /// Bind this window's navigation scope to the active project. Call after selecting the project.
    pub fn set_navigation_scope(&self, scope: &str) {
        let mut inner = self.inner.borrow_mut();
        if inner.scoped_navigation.as_ref().is_some_and(|current| {
            current.scope == scope && current.matches_project(inner.active_project.as_ref())
        }) {
            return;
        }
        inner.scoped_navigation = Some(ScopedNavigation {
            scope: scope.to_owned(),
            project: inner.active_project.clone(),
            ready: false,
        });
        inner.pending_turn_reveal = None;
        inner.last_revealed_turn = None;
        drop(inner);
        self.bump_revision();
    }

    /// Pass this window's AppHost navigation status through `NavigationOptions::on_status_change`.
    pub fn update_navigation_status(&self, status: &NavigationStatus) {
        let (scope, ready) = match status {
            NavigationStatus::Ready { scope, .. } => (scope, true),
            NavigationStatus::Recovering { scope } => (scope, false),
            NavigationStatus::Failed(failure) => (&failure.scope, false),
        };
        let mut inner = self.inner.borrow_mut();
        let Some(current) = inner.scoped_navigation.as_mut() else {
            return;
        };
        if current.scope == *scope && current.ready != ready {
            current.ready = ready;
            drop(inner);
            self.bump_revision();
        }
    }

    pub(crate) fn uses_scoped_navigation(&self) -> bool {
        self.inner.borrow().scoped_navigation.is_some()
    }

    /// Scoped windows allow target-dependent actions only after AppHost has opened the expected
    /// scope and the current selection still belongs to the active project.
    pub fn navigation_actions_allowed(&self) -> bool {
        {
            let inner = self.inner.borrow();
            match &inner.scoped_navigation {
                None => return true,
                Some(nav) if !nav.ready || !nav.matches_project(inner.active_project.as_ref()) => {
                    return false;
                }
                Some(_) => {}
            }
        }
        let Some(run) = self.run_binding() else {
            return false;
        };
        if let Some(address) = run.active_session_address() {
            return self.session_in_active_project(&address);
        }
        run.is_new_thread_draft()
            && run.active_draft_target().is_some_and(|draft| {
                self.active_project().is_some_and(|project| {
                    draft.endpoint_id == project.endpoint_id
                        && draft.workspace_id == project.workspace_id
                        && draft.cwd == project.cwd
                })
            })
    }

    pub(crate) fn session_in_active_project(&self, address: &SessionAddress) -> bool {
        self.active_project().is_some_and(|project| {
            project.endpoint_id == address.endpoint_id
                && self
                    .run_binding_for(&address.endpoint_id)
                    .is_some_and(|run| {
                        run.has_session(&address.session_id)
                            && run.session_cwd(&address.session_id).is_some_and(|cwd| {
                                Self::canonicalize_project_cwd(&cwd, project.is_remote)
                                    == project.cwd
                            })
                    })
        })
    }

    fn allocate_unique_nav_id(inner: &mut WorkbenchInner, base: String) -> String {
        if !base.is_empty() && inner.seen_navigation_ids.insert(base.clone()) {
            return base;
        }
        loop {
            let seq = inner.next_navigation_seq;
            inner.next_navigation_seq = inner.next_navigation_seq.saturating_add(1);
            let candidate = if base.is_empty() {
                format!("visit-{seq}")
            } else {
                format!("{base}#{seq}")
            };
            if inner.seen_navigation_ids.insert(candidate.clone()) {
                return candidate;
            }
        }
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
            let is_remote = self.session_project_is_remote(&address.endpoint_id, &cwd);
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
            let is_remote = self.session_project_is_remote(&address.endpoint_id, &cwd);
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
            let nav_id = Self::allocate_unique_nav_id(
                &mut inner,
                format!(
                    "turn:{}:{}:{}",
                    address.endpoint_id, address.session_id, turn_key
                ),
            );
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
        let scoped = self.uses_scoped_navigation();
        if scoped && activation.entry.route != "agent-session" {
            return false;
        }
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
            .or_else(|| {
                if scoped {
                    None
                } else {
                    self.run_binding().map(|r| r.endpoint_id())
                }
            })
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
        if scoped {
            if !self.session_in_active_project(&target) {
                self.set_navigation_notice(Some(
                    "The saved session is unavailable in the current project.".to_owned(),
                ));
                return false;
            }
            if activation.kind == NavigationActivationKind::Restore
                && self
                    .run_binding()
                    .and_then(|run| run.active_session_address())
                    .is_some_and(|current| {
                        current != target && self.session_in_active_project(&current)
                    })
            {
                return true;
            }
        }

        match activation.kind {
            NavigationActivationKind::Restore => {
                if !scoped && let Some(current) = self.active_session() {
                    if current != target {
                        let nav_id =
                            format!("visit:{}:{}", current.endpoint_id, current.session_id);
                        self.enqueue_navigation(navigation::Entry {
                            id: nav_id,
                            route: "agent-session".to_owned(),
                            params: serde_json::json!({
                                "endpointId": current.endpoint_id,
                                "sessionId": current.session_id,
                            }),
                        });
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
            NavigationActivationKind::Push => {
                let already_selected = if scoped {
                    self.run_binding()
                        .and_then(|run| run.active_session_address())
                        .as_ref()
                        == Some(&target)
                } else {
                    self.active_session().as_ref() == Some(&target)
                };
                if already_selected {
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

    fn extract_summary_cwd(summary: &serde_json::Value) -> Option<String> {
        [
            summary.get("cwd").and_then(serde_json::Value::as_str),
            summary
                .get("workspace")
                .and_then(|w| w.get("cwd"))
                .and_then(serde_json::Value::as_str),
            summary
                .get("execution")
                .and_then(|e| e.get("cwd"))
                .and_then(serde_json::Value::as_str),
            summary
                .get("workspacePath")
                .and_then(serde_json::Value::as_str),
        ]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(str::to_owned)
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

    fn known_remote_endpoint(
        projects: &BTreeMap<(String, String), ActiveProjectContext>,
        endpoint_id: &str,
    ) -> bool {
        projects
            .values()
            .any(|project| project.endpoint_id == endpoint_id && project.is_remote)
    }

    fn session_project_is_remote(&self, endpoint_id: &str, cwd: &str) -> bool {
        let inner = self.inner.borrow();
        if inner.scoped_navigation.is_some() {
            Self::known_remote_endpoint(&inner.known_projects, endpoint_id)
        } else {
            inner
                .known_projects
                .get(&(endpoint_id.to_owned(), cwd.to_owned()))
                .is_some_and(|project| project.is_remote)
        }
    }

    pub fn active_project(&self) -> Option<ActiveProjectContext> {
        self.inner.borrow().active_project.clone()
    }

    pub fn known_projects(&self) -> Vec<ActiveProjectContext> {
        let (mut known, runs, scoped) = {
            let inner = self.inner.borrow();
            let runs = inner
                .run_order
                .iter()
                .filter_map(|id| inner.run_bindings.get(id).cloned())
                .collect::<Vec<_>>();
            (
                inner.known_projects.clone(),
                runs,
                inner.scoped_navigation.is_some(),
            )
        };
        for run in runs {
            let endpoint_id = run.endpoint_id();
            let is_remote = scoped && Self::known_remote_endpoint(&known, &endpoint_id);
            let snap = run.effective_sidebar_snapshot();
            for proj in snap.sessions.values() {
                if let Some(raw_cwd) = proj.summary.as_ref().and_then(Self::extract_summary_cwd) {
                    let ctx = Self::make_project_context(&endpoint_id, &raw_cwd, is_remote);
                    if !ctx.cwd.is_empty() {
                        known
                            .entry((ctx.endpoint_id.clone(), ctx.cwd.clone()))
                            .or_insert(ctx);
                    }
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
                if inner.scoped_navigation.is_some() {
                    inner.workspace = None;
                }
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
        self.begin_new_thread_in_project(&endpoint_id, &cwd, is_remote);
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
        run.begin_new_thread_draft(DraftProjectTarget {
            endpoint_id: ctx.endpoint_id,
            workspace_id: ctx.workspace_id,
            cwd: ctx.cwd,
            label: ctx.label,
            is_remote: ctx.is_remote,
        });
        self.notify_wakes();
    }

    pub fn retarget_draft_project(&self, endpoint_id: &str, workspace_id: &str) {
        let target_ctx = self
            .known_projects()
            .into_iter()
            .find(|p| p.endpoint_id == endpoint_id && p.workspace_id == workspace_id);
        let Some(ctx) = target_ctx else {
            return;
        };
        let prev_run = self.run_binding();
        let Some(next_run) = self.run_binding_for(&ctx.endpoint_id) else {
            return;
        };
        let target = DraftProjectTarget {
            endpoint_id: ctx.endpoint_id.clone(),
            workspace_id: ctx.workspace_id.clone(),
            cwd: ctx.cwd.clone(),
            label: ctx.label.clone(),
            is_remote: ctx.is_remote,
        };
        let _ = self.activate_project(&ctx.endpoint_id, &ctx.cwd, ctx.is_remote);
        match prev_run {
            Some(ref old_run) if old_run.endpoint_id() == next_run.endpoint_id() => {
                next_run.retarget_new_thread_draft(target);
            }
            Some(old_run) => {
                let prev_dest = old_run.current_destination();
                let saved_draft = old_run.draft_snapshot();
                next_run.begin_new_thread_draft(target);
                let next_dest = tekes_agent_presentation::ComposerDestination::NewThread {
                    endpoint_id: ctx.endpoint_id.clone(),
                    workspace_id: ctx.workspace_id.clone(),
                };
                if !saved_draft.text.is_empty()
                    || !saved_draft.artifacts.is_empty()
                    || !saved_draft.annotations.is_empty()
                    || !saved_draft.settings.is_empty()
                {
                    next_run.apply_draft_snapshot(&next_dest, saved_draft);
                }
                if let Some(old_dest) = prev_dest
                    && matches!(
                        old_dest,
                        tekes_agent_presentation::ComposerDestination::NewThread { .. }
                    )
                {
                    old_run.controller().forget_destination(&old_dest);
                }
            }
            None => {
                next_run.begin_new_thread_draft(target);
            }
        }
        {
            let mut inner = self.inner.borrow_mut();
            inner.active_endpoint_id = Some(ctx.endpoint_id);
            inner.active_session = None;
            inner.revision = inner.revision.saturating_add(1);
        }
        self.notify_wakes();
    }

    pub fn open_local_project(&self, for_draft: bool) -> Option<ActiveProjectContext> {
        let (picker, initial_dir, endpoint_id, currently_in_draft) = {
            let inner = self.inner.borrow();
            let run = Self::active_run_from_inner(&inner);
            (
                inner.local_folder_picker.clone(),
                inner.active_project.as_ref().map(|p| p.cwd.clone()),
                run.as_ref()
                    .map(|r| r.endpoint_id())
                    .or_else(|| inner.active_endpoint_id.clone())
                    .unwrap_or_default(),
                run.as_ref().is_some_and(|r| r.is_new_thread_draft()),
            )
        };
        let picker = picker?;
        let chosen = picker(initial_dir.as_deref())?;
        if endpoint_id.is_empty() {
            return None;
        }
        let ctx = self.activate_project(&endpoint_id, &chosen, false)?;
        if for_draft || currently_in_draft {
            self.retarget_draft_project(&ctx.endpoint_id, &ctx.workspace_id);
        }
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
        let ctx = self.activate_project(&endpoint_id, &chosen, true)?;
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
                let nav_id = loop {
                    let seq = inner.next_navigation_seq;
                    inner.next_navigation_seq = inner.next_navigation_seq.saturating_add(1);
                    let candidate =
                        format!("visit-{seq}:{}:{}", address.endpoint_id, address.session_id);
                    if inner.seen_navigation_ids.insert(candidate.clone()) {
                        break candidate;
                    }
                };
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
            let base = std::mem::take(&mut entry.id);
            entry.id = Self::allocate_unique_nav_id(&mut inner, base);
            inner.pending_navigation.push_back(entry);
            inner.revision = inner.revision.saturating_add(1);
        }
        self.notify_wakes();
    }

    pub fn pop_navigation(&self) -> Option<navigation::Entry> {
        loop {
            let entry = self.inner.borrow_mut().pending_navigation.pop_front()?;
            if !self.uses_scoped_navigation() {
                return Some(entry);
            }
            if let (Some(endpoint_id), Some(session_id)) = (
                entry.params.get("endpointId").and_then(|v| v.as_str()),
                entry.params.get("sessionId").and_then(|v| v.as_str()),
            ) && entry.route == "agent-session"
                && self.session_in_active_project(&SessionAddress {
                    endpoint_id: endpoint_id.to_owned(),
                    session_id: session_id.to_owned(),
                })
            {
                return Some(entry);
            }
        }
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

    pub fn open_artifact(&self, req: ArtifactOpenRequest) {
        if let Some(ws) = self.workspace_binding_for(&req.workspace_id) {
            let _ = ws.load_artifact_blocking(&req.path);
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
