//! Multi-endpoint Sidebar projection, grouping, sorting, search, and durable organization binding.
//! Delegates all session mutations (`rename`, `archive`, `unarchive`) to the target endpoint's
//! `RunWorkbenchBinding` so there is only one source of truth for optimistic overlays, receipts,
//! error isolation, and `#56` history lease semantics.

use crate::{RunWorkbenchBinding, UiWakeNotifier};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tekes_agent_contract::{SessionAddress, ThreadActionHost, ThreadActionRequest};
use tekes_agent_presentation::{
    SidebarEndpointSource, SidebarGroupBy, SidebarGroupKey, SidebarPreferenceChange,
    SidebarPreferences, SidebarProjection, SidebarSearchAugmentation, SidebarSearchController,
    SidebarSearchFallbackReason, SidebarSearchIntent, SidebarSearchKey, SidebarSearchMessages,
    SidebarSearchPhase, SidebarSort, SidebarWorkspaceEntry, ThreadPreferences,
    project_sidebar_with_search,
};
use tekes_agent_session::{ConnectionState, ProjectionSubscription, SessionRuntime};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

pub const DEFAULT_SIDEBAR_PAGE_SIZE: usize = 25;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarSearchRetryTarget {
    pub endpoint_id: String,
    pub endpoint_label: String,
    pub message: String,
    pub fallback_reason: Option<SidebarSearchFallbackReason>,
    pub key: SidebarSearchKey,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SidebarSearchStatus {
    pub query: String,
    pub searching: bool,
    pub has_more_remote: bool,
    pub retryable_failures: Vec<SidebarSearchRetryTarget>,
    pub local_only_endpoints: Vec<String>,
    pub body_search_endpoints: Vec<String>,
    pub body_hit_count: usize,
}

#[derive(Clone)]
struct SidebarEndpointEntry {
    endpoint_id: String,
    endpoint_label: String,
    harness_kind: String,
    run_binding: Arc<RunWorkbenchBinding>,
    search_controller: Arc<SidebarSearchController>,
}

impl SidebarEndpointEntry {
    fn source<'a>(
        &'a self,
        store: &'a tekes_agent_session::MemoryProjectionStore,
        application_archived: &'a BTreeSet<String>,
    ) -> SidebarEndpointSource<'a> {
        SidebarEndpointSource {
            endpoint_id: &self.endpoint_id,
            endpoint_label: &self.endpoint_label,
            harness_kind: &self.harness_kind,
            store,
            application_archived,
        }
    }
}

struct SidebarBindingState {
    endpoints: Vec<SidebarEndpointEntry>,
    watchers: BTreeMap<String, Vec<JoinHandle<()>>>,
    registered_workspaces: BTreeMap<String, Vec<SidebarWorkspaceEntry>>,
    search_query: String,
    page_size: usize,
    visible_limit: usize,
    fallback_preferences: SidebarPreferences,
    fallback_pins: BTreeSet<SessionAddress>,
    fallback_archived: BTreeMap<String, BTreeSet<String>>,
    pending_preferences: Option<(u64, SidebarPreferences)>,
    pending_pins: BTreeMap<SessionAddress, (u64, bool)>,
    pending_app_archives: BTreeMap<SessionAddress, (u64, bool)>,
    next_pref_op_gen: u64,
    revision: u64,
}

/// Coordinates multi-endpoint session inventories and durable `ThreadPreferences` for the Sidebar.
pub struct SidebarWorkbenchBinding {
    handle: Handle,
    wake: Arc<dyn UiWakeNotifier>,
    preferences_store: Option<Arc<ThreadPreferences>>,
    pref_write_mutex: Arc<tokio::sync::Mutex<()>>,
    state: Arc<Mutex<SidebarBindingState>>,
    _prefs_watcher: Option<JoinHandle<()>>,
}

impl Drop for SidebarWorkbenchBinding {
    fn drop(&mut self) {
        if let Some(watcher) = self._prefs_watcher.take() {
            watcher.abort();
        }
        if let Ok(mut guard) = self.state.lock() {
            for (_, handles) in std::mem::take(&mut guard.watchers) {
                for watcher in handles {
                    watcher.abort();
                }
            }
        }
    }
}

impl std::fmt::Debug for SidebarWorkbenchBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.state.lock().map_or(0, |s| s.endpoints.len());
        f.debug_struct("SidebarWorkbenchBinding")
            .field("endpoint_count", &count)
            .finish_non_exhaustive()
    }
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl SidebarWorkbenchBinding {
    pub fn new(
        handle: Handle,
        wake: Arc<dyn UiWakeNotifier>,
        preferences_store: Option<Arc<ThreadPreferences>>,
    ) -> Arc<Self> {
        let state = Arc::new(Mutex::new(SidebarBindingState {
            endpoints: Vec::new(),
            watchers: BTreeMap::new(),
            registered_workspaces: BTreeMap::new(),
            search_query: String::new(),
            page_size: DEFAULT_SIDEBAR_PAGE_SIZE,
            visible_limit: DEFAULT_SIDEBAR_PAGE_SIZE,
            fallback_preferences: SidebarPreferences::default(),
            fallback_pins: BTreeSet::new(),
            fallback_archived: BTreeMap::new(),
            pending_preferences: None,
            pending_pins: BTreeMap::new(),
            pending_app_archives: BTreeMap::new(),
            next_pref_op_gen: 0,
            revision: 1,
        }));

        let prefs_watcher = preferences_store.as_ref().map(|store| {
            let mut rx = store.subscribe();
            let state_clone = Arc::clone(&state);
            let wake_clone = Arc::clone(&wake);
            handle.spawn(async move {
                while rx.changed().await.is_ok() {
                    {
                        let mut guard = state_clone.lock().expect("sidebar state lock");
                        guard.revision = guard.revision.saturating_add(1);
                    }
                    wake_clone.wake();
                }
            })
        });

        Arc::new(Self {
            handle,
            wake,
            preferences_store,
            pref_write_mutex: Arc::new(tokio::sync::Mutex::new(())),
            state,
            _prefs_watcher: prefs_watcher,
        })
    }

    pub fn register_run_binding(&self, run_binding: Arc<RunWorkbenchBinding>) {
        self.register_endpoint_run(
            run_binding.endpoint_label(),
            run_binding.harness_kind(),
            run_binding,
        );
    }

    pub fn register_endpoint_run(
        &self,
        endpoint_label: impl Into<String>,
        harness_kind: impl Into<String>,
        run_binding: Arc<RunWorkbenchBinding>,
    ) {
        if let Some(store) = &self.preferences_store {
            run_binding.attach_archived_hint_store(Arc::clone(store));
        }
        let endpoint_id = run_binding.endpoint_id();
        let endpoint_label = endpoint_label.into();
        let harness_kind = harness_kind.into();
        let runtime: Arc<SessionRuntime> = Arc::clone(run_binding.runtime());
        let rx = runtime.subscribe();
        let state_clone = Arc::clone(&self.state);
        let wake_clone = Arc::clone(&self.wake);
        let prefs_clone = self.preferences_store.clone();
        let initial_ready = runtime.inspect(|s| (s.ready(), s.connection_epoch));

        let spawn_watcher =
            |mut rx: ProjectionSubscription,
             runtime_w: Arc<SessionRuntime>,
             run_w: Arc<RunWorkbenchBinding>,
             state_w: Arc<Mutex<SidebarBindingState>>,
             wake_w: Arc<dyn UiWakeNotifier>,
             prefs_w: Option<Arc<ThreadPreferences>>,
             (mut last_ready, mut last_epoch): (bool, u64)| {
                self.handle.spawn(async move {
                    while rx.changed().await.is_ok() {
                        let (ready, epoch) = runtime_w.inspect(|s| (s.ready(), s.connection_epoch));
                        let became_ready_epoch = ready && (!last_ready || epoch != last_epoch);
                        last_ready = ready;
                        last_epoch = epoch;
                        let (query, pending_show_archived, fallback_show_archived) = {
                            let mut g = state_w.lock().expect("sidebar state lock");
                            g.revision = g.revision.saturating_add(1);
                            (
                                g.search_query.clone(),
                                g.pending_preferences.as_ref().map(|(_, p)| p.show_archived),
                                g.fallback_preferences.show_archived,
                            )
                        };
                        if became_ready_epoch {
                            let show_archived = pending_show_archived.unwrap_or_else(|| {
                                prefs_w.as_ref().map_or(fallback_show_archived, |p| {
                                    p.sidebar_preferences().preferences.show_archived
                                })
                            });
                            if show_archived && !query.trim().is_empty() {
                                run_w.search_archived_threads(query.trim());
                            } else {
                                run_w.cancel_archived_search();
                            }
                        }
                        wake_w.wake();
                    }
                })
            };

        let spawn_search_watcher =
            |search_controller: &SidebarSearchController,
             state_w: Arc<Mutex<SidebarBindingState>>,
             wake_w: Arc<dyn UiWakeNotifier>| {
                let mut rx = search_controller.subscribe();
                self.handle.spawn(async move {
                    while rx.changed().await.is_ok() {
                        {
                            let mut g = state_w.lock().expect("sidebar state lock");
                            g.revision = g.revision.saturating_add(1);
                        }
                        wake_w.wake();
                    }
                })
            };

        let existing_same = {
            let guard = self.state.lock().expect("sidebar state lock");
            guard
                .endpoints
                .iter()
                .find(|entry| entry.endpoint_id == endpoint_id)
                .map(|entry| Arc::ptr_eq(&entry.run_binding, &run_binding))
        };

        if let Some(true) = existing_same {
            let mut guard = self.state.lock().expect("sidebar state lock");
            if let Some(existing) = guard
                .endpoints
                .iter_mut()
                .find(|entry| entry.endpoint_id == endpoint_id)
            {
                existing.endpoint_label = endpoint_label;
                existing.harness_kind = harness_kind;
                existing.run_binding = Arc::clone(&run_binding);
                guard.revision = guard.revision.saturating_add(1);
            }
            drop(guard);
            self.wake.wake();
            return;
        }

        let search_controller = {
            let _enter = self.handle.enter();
            Arc::new(
                SidebarSearchController::new_with_messages(
                    Arc::clone(&runtime),
                    SidebarSearchMessages {
                        unavailable: "Endpoint offline — filtering titles & folders locally".into(),
                        unsupported:
                            "Body search unavailable on this endpoint — filtering titles & folders locally"
                                .into(),
                    },
                )
                .expect("sidebar search controller requires tokio runtime"),
            )
        };

        let initial_query = {
            let mut guard = self.state.lock().expect("sidebar state lock");
            if let Some(old_watchers) = guard.watchers.remove(&endpoint_id) {
                for w in old_watchers {
                    w.abort();
                }
            }
            let watcher = spawn_watcher(
                rx,
                runtime,
                Arc::clone(&run_binding),
                Arc::clone(&state_clone),
                Arc::clone(&wake_clone),
                prefs_clone,
                initial_ready,
            );
            let search_watcher = spawn_search_watcher(&search_controller, state_clone, wake_clone);
            if let Some(existing) = guard
                .endpoints
                .iter_mut()
                .find(|entry| entry.endpoint_id == endpoint_id)
            {
                existing.endpoint_label = endpoint_label;
                existing.harness_kind = harness_kind;
                existing.run_binding = run_binding;
                existing.search_controller = Arc::clone(&search_controller);
            } else {
                guard.endpoints.push(SidebarEndpointEntry {
                    endpoint_id: endpoint_id.clone(),
                    endpoint_label,
                    harness_kind,
                    run_binding,
                    search_controller: Arc::clone(&search_controller),
                });
            }
            guard
                .watchers
                .insert(endpoint_id, vec![watcher, search_watcher]);
            guard.revision = guard.revision.saturating_add(1);
            guard.search_query.clone()
        };
        if !initial_query.trim().is_empty() {
            let _ = search_controller.set_query(initial_query);
        }
        self.wake.wake();
    }

    pub fn unregister_run_binding(&self, endpoint_id: &str) {
        let changed = {
            let mut guard = self.state.lock().expect("sidebar state lock");
            let before = guard.endpoints.len();
            guard
                .endpoints
                .retain(|entry| entry.endpoint_id != endpoint_id);
            let mut removed = before != guard.endpoints.len();
            if let Some(watchers) = guard.watchers.remove(endpoint_id) {
                for w in watchers {
                    w.abort();
                }
                removed = true;
            }
            if removed {
                guard.revision = guard.revision.saturating_add(1);
            }
            removed
        };
        if changed {
            self.wake.wake();
        }
    }

    fn run_binding_for(&self, endpoint_id: &str) -> Option<Arc<RunWorkbenchBinding>> {
        self.state
            .lock()
            .expect("sidebar state lock")
            .endpoints
            .iter()
            .find(|entry| entry.endpoint_id == endpoint_id)
            .map(|entry| Arc::clone(&entry.run_binding))
    }

    pub fn endpoint_count(&self) -> usize {
        self.state
            .lock()
            .expect("sidebar state lock")
            .endpoints
            .len()
    }

    /// Count real configured endpoints (excluding the empty `"unconfigured"` placeholder).
    pub fn configured_endpoint_count(&self) -> usize {
        self.state
            .lock()
            .expect("sidebar state lock")
            .endpoints
            .iter()
            .filter(|e| e.endpoint_id != "unconfigured")
            .count()
    }

    pub fn ui_revision(&self) -> u64 {
        let (local_rev, run_bindings) = {
            let guard = self.state.lock().expect("sidebar state lock");
            let runs: Vec<_> = guard
                .endpoints
                .iter()
                .map(|entry| Arc::clone(&entry.run_binding))
                .collect();
            (guard.revision, runs)
        };
        let run_revs = run_bindings
            .iter()
            .fold(0u64, |acc, r| acc.wrapping_add(r.ui_revision()));
        local_rev.wrapping_add(run_revs)
    }

    fn bump(&self) {
        {
            let mut guard = self.state.lock().expect("sidebar state lock");
            guard.revision = guard.revision.saturating_add(1);
        }
        self.wake.wake();
    }

    pub fn preferences(&self) -> SidebarPreferences {
        let guard = self.state.lock().expect("sidebar state lock");
        if let Some((_, pending)) = &guard.pending_preferences {
            return pending.clone();
        }
        if let Some(store) = &self.preferences_store {
            drop(guard);
            store.sidebar_preferences().preferences
        } else {
            guard.fallback_preferences.clone()
        }
    }

    pub fn search_query(&self) -> String {
        self.state
            .lock()
            .expect("sidebar state lock")
            .search_query
            .clone()
    }

    fn trigger_archived_search_if_enabled(&self, query: &str) {
        let trimmed = query.trim();
        let runs: Vec<Arc<RunWorkbenchBinding>> = self
            .state
            .lock()
            .expect("sidebar state lock")
            .endpoints
            .iter()
            .map(|entry| Arc::clone(&entry.run_binding))
            .collect();
        if trimmed.is_empty() || !self.preferences().show_archived {
            for run in runs {
                run.cancel_archived_search();
            }
            return;
        }
        for run in runs {
            run.search_archived_threads(trimmed);
        }
    }

    pub fn set_search_query(&self, query: String) {
        let controllers: Vec<Arc<SidebarSearchController>> = {
            let mut guard = self.state.lock().expect("sidebar state lock");
            if guard.search_query == query {
                return;
            }
            guard.search_query = query.clone();
            guard.visible_limit = guard.page_size;
            guard.revision = guard.revision.saturating_add(1);
            guard
                .endpoints
                .iter()
                .map(|entry| Arc::clone(&entry.search_controller))
                .collect()
        };
        for controller in controllers {
            let _ = controller.set_query(query.clone());
        }
        self.trigger_archived_search_if_enabled(&query);
        self.wake.wake();
    }

    pub fn set_page_size(&self, page_size: usize) {
        let normalized = page_size.max(1);
        {
            let mut guard = self.state.lock().expect("sidebar state lock");
            guard.page_size = normalized;
            guard.visible_limit = normalized;
            guard.revision = guard.revision.saturating_add(1);
        }
        self.wake.wake();
    }

    pub fn page_size(&self) -> usize {
        self.state.lock().expect("sidebar state lock").page_size
    }

    pub fn visible_limit(&self) -> usize {
        self.state.lock().expect("sidebar state lock").visible_limit
    }

    pub fn load_more(&self) {
        {
            let mut guard = self.state.lock().expect("sidebar state lock");
            guard.visible_limit = guard.visible_limit.saturating_add(guard.page_size);
            guard.revision = guard.revision.saturating_add(1);
        }
        self.wake.wake();
    }

    pub fn retry_search(&self, endpoint_id: &str, key: &SidebarSearchKey) -> bool {
        let controller = self
            .state
            .lock()
            .expect("sidebar state lock")
            .endpoints
            .iter()
            .find(|entry| entry.endpoint_id == endpoint_id)
            .map(|entry| Arc::clone(&entry.search_controller));
        let Some(controller) = controller else {
            return false;
        };
        let ok = controller
            .retry(&SidebarSearchIntent::Retry { key: key.clone() })
            .is_ok();
        if ok {
            self.bump();
        }
        ok
    }

    pub fn search_status(&self) -> Option<SidebarSearchStatus> {
        let (query, endpoints) = {
            let guard = self.state.lock().expect("sidebar state lock");
            (guard.search_query.clone(), guard.endpoints.clone())
        };
        if query.trim().is_empty() {
            return None;
        }
        let has_real_endpoint = endpoints.iter().any(|ep| ep.endpoint_id != "unconfigured");
        let mut status = SidebarSearchStatus {
            query: query.clone(),
            ..Default::default()
        };
        for ep in endpoints {
            if has_real_endpoint && ep.endpoint_id == "unconfigured" {
                continue;
            }
            let snapshot = ep.search_controller.snapshot();
            if snapshot.query != query {
                let supported = ep.run_binding.runtime().inspect(|s| {
                    s.connection == ConnectionState::Ready
                        && s.ready()
                        && s.endpoint_capabilities.supports("session.search")
                });
                if supported {
                    status.body_search_endpoints.push(ep.endpoint_label);
                } else {
                    status.local_only_endpoints.push(ep.endpoint_label);
                }
                continue;
            }
            match &snapshot.input.phase {
                SidebarSearchPhase::Searching => {
                    status.searching = true;
                    status.body_search_endpoints.push(ep.endpoint_label);
                }
                SidebarSearchPhase::Complete { has_more } => {
                    status.has_more_remote |= *has_more;
                    status.body_hit_count =
                        status.body_hit_count.saturating_add(snapshot.hits.len());
                    status.body_search_endpoints.push(ep.endpoint_label);
                }
                SidebarSearchPhase::Failed {
                    message,
                    has_more,
                    retryable,
                } => {
                    status.has_more_remote |= *has_more;
                    if *retryable {
                        status.body_search_endpoints.push(ep.endpoint_label.clone());
                        if let Some(key) = snapshot.input.key.clone() {
                            status.retryable_failures.push(SidebarSearchRetryTarget {
                                endpoint_id: ep.endpoint_id,
                                endpoint_label: ep.endpoint_label,
                                message: message.clone(),
                                fallback_reason: snapshot.fallback_reason(),
                                key,
                            });
                        }
                    } else {
                        status.local_only_endpoints.push(ep.endpoint_label);
                    }
                }
                SidebarSearchPhase::Idle => {
                    let supported = ep.run_binding.runtime().inspect(|s| {
                        s.connection == ConnectionState::Ready
                            && s.ready()
                            && s.endpoint_capabilities.supports("session.search")
                    });
                    if supported {
                        status.body_search_endpoints.push(ep.endpoint_label);
                    } else {
                        status.local_only_endpoints.push(ep.endpoint_label);
                    }
                }
            }
        }
        Some(status)
    }

    fn update_preferences(&self, update: impl FnOnce(&mut SidebarPreferences)) {
        if let Some(store) = &self.preferences_store {
            let spawn_info = {
                let mut guard = self.state.lock().expect("sidebar state lock");
                let current = guard
                    .pending_preferences
                    .as_ref()
                    .map(|(_, prefs)| prefs.clone())
                    .unwrap_or_else(|| store.sidebar_preferences().preferences);
                let mut next = current.clone();
                update(&mut next);
                if next != current {
                    guard.next_pref_op_gen = guard.next_pref_op_gen.saturating_add(1);
                    let op_gen = guard.next_pref_op_gen;
                    guard.pending_preferences = Some((op_gen, next.clone()));
                    guard.revision = guard.revision.saturating_add(1);
                    Some((op_gen, next))
                } else {
                    guard.revision = guard.revision.saturating_add(1);
                    None
                }
            };
            self.wake.wake();
            if let Some((op_gen, next)) = spawn_info {
                let store = Arc::clone(store);
                let state = Arc::clone(&self.state);
                let wake = Arc::clone(&self.wake);
                let write_mutex = Arc::clone(&self.pref_write_mutex);
                self.handle.spawn(async move {
                    let _write_guard = write_mutex.lock().await;
                    let still_current = state
                        .lock()
                        .expect("sidebar state lock")
                        .pending_preferences
                        .as_ref()
                        .is_some_and(|(g, _)| *g == op_gen);
                    if !still_current {
                        return;
                    }
                    let store_for_blocking = Arc::clone(&store);
                    let next_for_blocking = next.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let expected = store_for_blocking.sidebar_preferences();
                        if expected.preferences != next_for_blocking {
                            let _ = store_for_blocking.set_sidebar_preferences(
                                &SidebarPreferenceChange {
                                    expected,
                                    value: next_for_blocking,
                                },
                            );
                        }
                    })
                    .await;
                    let updated = {
                        let mut guard = state.lock().expect("sidebar state lock");
                        if guard
                            .pending_preferences
                            .as_ref()
                            .is_some_and(|(g, _)| *g == op_gen)
                        {
                            guard.pending_preferences = None;
                            guard.revision = guard.revision.saturating_add(1);
                            true
                        } else {
                            false
                        }
                    };
                    if updated {
                        wake.wake();
                    }
                });
            }
        } else {
            {
                let mut guard = self.state.lock().expect("sidebar state lock");
                update(&mut guard.fallback_preferences);
                guard.revision = guard.revision.saturating_add(1);
            }
            self.wake.wake();
        }
    }

    pub fn set_group_by(&self, group_by: SidebarGroupBy) {
        self.update_preferences(|prefs| prefs.set_group_by(group_by));
    }

    pub fn set_sort(&self, sort: SidebarSort) {
        self.update_preferences(|prefs| prefs.sort = sort);
    }

    pub fn set_group_collapsed(&self, key: SidebarGroupKey, collapsed: bool) {
        self.update_preferences(|prefs| prefs.set_group_collapsed(key, collapsed));
    }

    pub fn toggle_group_collapsed(&self, key: &SidebarGroupKey) {
        self.update_preferences(|prefs| {
            let next = !prefs.is_group_collapsed(key);
            prefs.set_group_collapsed(key.clone(), next);
        });
    }

    pub fn set_show_archived(&self, show: bool) {
        self.update_preferences(|prefs| prefs.show_archived = show);
        let query = self.search_query();
        self.trigger_archived_search_if_enabled(&query);
    }

    pub fn toggle_show_archived(&self) {
        self.update_preferences(|prefs| prefs.show_archived = !prefs.show_archived);
        let query = self.search_query();
        self.trigger_archived_search_if_enabled(&query);
    }

    pub fn is_pinned(&self, address: &SessionAddress) -> bool {
        let guard = self.state.lock().expect("sidebar state lock");
        if let Some((_, pinned)) = guard.pending_pins.get(address) {
            return *pinned;
        }
        if let Some(store) = &self.preferences_store {
            drop(guard);
            store
                .pin_state(&address.endpoint_id, &address.session_id)
                .is_some_and(|p| p.pinned)
        } else {
            guard.fallback_pins.contains(address)
        }
    }

    fn run_thread_action(
        &self,
        address: SessionAddress,
        request: ThreadActionRequest,
        op_gen: u64,
        is_pin: bool,
    ) {
        let Some(store) = self.preferences_store.as_ref().map(Arc::clone) else {
            return;
        };
        let rpc_id = format!("sidebar-pref-{}", uuid::Uuid::new_v4());
        let state = Arc::clone(&self.state);
        let wake = Arc::clone(&self.wake);
        let write_mutex = Arc::clone(&self.pref_write_mutex);
        self.handle.spawn(async move {
            let _write_guard = write_mutex.lock().await;
            let still_current = {
                let guard = state.lock().expect("sidebar state lock");
                if is_pin {
                    guard
                        .pending_pins
                        .get(&address)
                        .is_some_and(|(g, _)| *g == op_gen)
                } else {
                    guard
                        .pending_app_archives
                        .get(&address)
                        .is_some_and(|(g, _)| *g == op_gen)
                }
            };
            if !still_current {
                return;
            }
            let _ = store.perform(&address.endpoint_id, &request, &rpc_id).await;
            let updated = {
                let mut guard = state.lock().expect("sidebar state lock");
                let is_latest = if is_pin {
                    guard
                        .pending_pins
                        .get(&address)
                        .is_some_and(|(g, _)| *g == op_gen)
                } else {
                    guard
                        .pending_app_archives
                        .get(&address)
                        .is_some_and(|(g, _)| *g == op_gen)
                };
                if is_latest {
                    if is_pin {
                        guard.pending_pins.remove(&address);
                    } else {
                        guard.pending_app_archives.remove(&address);
                    }
                    guard.revision = guard.revision.saturating_add(1);
                    true
                } else {
                    false
                }
            };
            if updated {
                wake.wake();
            }
        });
    }

    pub fn toggle_pin(&self, address: &SessionAddress) {
        if let Some(store) = &self.preferences_store {
            let (action_id, op_gen) = {
                let mut guard = self.state.lock().expect("sidebar state lock");
                let currently_pinned = guard
                    .pending_pins
                    .get(address)
                    .map(|(_, pinned)| *pinned)
                    .unwrap_or_else(|| {
                        store
                            .pin_state(&address.endpoint_id, &address.session_id)
                            .is_some_and(|p| p.pinned)
                    });
                let next_pinned = !currently_pinned;
                guard.next_pref_op_gen = guard.next_pref_op_gen.saturating_add(1);
                let op_gen = guard.next_pref_op_gen;
                guard
                    .pending_pins
                    .insert(address.clone(), (op_gen, next_pinned));
                guard.revision = guard.revision.saturating_add(1);
                (if next_pinned { "pin" } else { "unpin" }, op_gen)
            };
            self.wake.wake();
            self.run_thread_action(
                address.clone(),
                ThreadActionRequest {
                    session_id: address.session_id.clone(),
                    action_id: action_id.to_owned(),
                    title: None,
                },
                op_gen,
                true,
            );
        } else {
            {
                let mut guard = self.state.lock().expect("sidebar state lock");
                if !guard.fallback_pins.remove(address) {
                    guard.fallback_pins.insert(address.clone());
                }
                guard.revision = guard.revision.saturating_add(1);
            }
            self.wake.wake();
        }
    }

    fn set_application_archived(&self, address: &SessionAddress, archived: bool) {
        if self.preferences_store.is_some() {
            let op_gen = {
                let mut guard = self.state.lock().expect("sidebar state lock");
                guard.next_pref_op_gen = guard.next_pref_op_gen.saturating_add(1);
                let op_gen = guard.next_pref_op_gen;
                guard
                    .pending_app_archives
                    .insert(address.clone(), (op_gen, archived));
                guard.revision = guard.revision.saturating_add(1);
                op_gen
            };
            self.wake.wake();
            self.run_thread_action(
                address.clone(),
                ThreadActionRequest {
                    session_id: address.session_id.clone(),
                    action_id: if archived { "archive" } else { "unarchive" }.to_owned(),
                    title: None,
                },
                op_gen,
                false,
            );
        } else {
            {
                let mut guard = self.state.lock().expect("sidebar state lock");
                let set = guard
                    .fallback_archived
                    .entry(address.endpoint_id.clone())
                    .or_default();
                if archived {
                    set.insert(address.session_id.clone());
                } else {
                    set.remove(&address.session_id);
                }
                guard.revision = guard.revision.saturating_add(1);
            }
            self.wake.wake();
        }
    }

    pub fn archive_session(&self, address: &SessionAddress) {
        let Some(run) = self.run_binding_for(&address.endpoint_id) else {
            return;
        };
        if run.supports_harness_archive() {
            run.archive_session(&address.session_id);
            self.bump();
        } else {
            self.set_application_archived(address, true);
        }
    }

    pub fn unarchive_session(&self, address: &SessionAddress) {
        let Some(run) = self.run_binding_for(&address.endpoint_id) else {
            return;
        };
        let app_archived = {
            let guard = self.state.lock().expect("sidebar state lock");
            if let Some((_, archived)) = guard.pending_app_archives.get(address) {
                *archived
            } else if let Some(store) = &self.preferences_store {
                drop(guard);
                store
                    .application_archive_state(&address.endpoint_id, &address.session_id)
                    .is_some_and(|s| s.archived)
            } else {
                guard
                    .fallback_archived
                    .get(&address.endpoint_id)
                    .is_some_and(|set| set.contains(&address.session_id))
            }
        };
        if app_archived {
            self.set_application_archived(address, false);
        }

        let harness_archived = run.is_harness_archived(&address.session_id);
        if (harness_archived || run.has_pending_archive_op(&address.session_id) || !app_archived)
            && run.supports_harness_unarchive()
        {
            run.unarchive_session(&address.session_id);
            self.bump();
        }
    }

    pub fn toggle_archive(&self, address: &SessionAddress) {
        let projection = self.projection();
        let existing = projection
            .pinned
            .iter()
            .chain(projection.groups.iter())
            .chain(projection.archived.iter())
            .flat_map(|g| g.items.iter())
            .find(|item| &item.address == address);
        if existing.is_some_and(|item| item.archived) {
            self.unarchive_session(address);
        } else {
            self.archive_session(address);
        }
    }

    pub fn rename_session(&self, address: &SessionAddress, title: String) {
        let Some(run) = self.run_binding_for(&address.endpoint_id) else {
            return;
        };
        run.rename_session(&address.session_id, title);
        self.bump();
    }

    pub fn register_workspace(&self, endpoint_id: impl Into<String>, entry: SidebarWorkspaceEntry) {
        let endpoint_id = endpoint_id.into();
        let norm_new_path = entry
            .path
            .as_deref()
            .map(str::trim)
            .map(|p| p.trim_end_matches('/').to_owned());
        {
            let mut guard = self.state.lock().expect("sidebar state lock");
            let entries = guard.registered_workspaces.entry(endpoint_id).or_default();
            if let Some(existing) = entries.iter_mut().find(|existing| {
                existing.workspace_id == entry.workspace_id
                    || (norm_new_path.is_some()
                        && existing
                            .path
                            .as_deref()
                            .map(str::trim)
                            .map(|p| p.trim_end_matches('/').to_owned())
                            == norm_new_path)
            }) {
                if existing == &entry {
                    return;
                }
                *existing = entry;
            } else {
                entries.push(entry);
            }
            guard.revision = guard.revision.saturating_add(1);
        }
        self.wake.wake();
    }

    pub fn retain_registered_workspaces(&self, endpoint: &str) {
        {
            let mut guard = self.state.lock().expect("sidebar state lock");
            guard.registered_workspaces.retain(|id, _| id == endpoint);
            guard.revision = guard.revision.saturating_add(1);
        }
        self.wake.wake();
    }

    /// Atomically replace the registered workspace/project list for `endpoint_id`.
    /// Used by hosts managing persistent multi-folder/archived project records.
    pub fn replace_registered_workspaces(
        &self,
        endpoint_id: impl Into<String>,
        entries: Vec<SidebarWorkspaceEntry>,
    ) {
        let endpoint_id = endpoint_id.into();
        {
            let mut guard = self.state.lock().expect("sidebar state lock");
            guard.registered_workspaces.insert(endpoint_id, entries);
            guard.revision = guard.revision.saturating_add(1);
        }
        self.wake.wake();
    }

    pub fn registered_workspaces(&self, endpoint_id: &str) -> Vec<SidebarWorkspaceEntry> {
        self.state
            .lock()
            .expect("sidebar state lock")
            .registered_workspaces
            .get(endpoint_id)
            .cloned()
            .unwrap_or_default()
    }

    pub fn projection(&self) -> SidebarProjection {
        let (
            endpoints,
            registered_workspaces,
            query,
            visible_limit,
            fallback_prefs,
            fallback_pins,
            fallback_archived,
            pending_prefs,
            pending_pins,
            pending_app_archives,
        ) = {
            let guard = self.state.lock().expect("sidebar state lock");
            (
                guard.endpoints.clone(),
                guard.registered_workspaces.clone(),
                guard.search_query.clone(),
                guard.visible_limit,
                guard.fallback_preferences.clone(),
                guard.fallback_pins.clone(),
                guard.fallback_archived.clone(),
                guard.pending_preferences.clone(),
                guard.pending_pins.clone(),
                guard.pending_app_archives.clone(),
            )
        };

        let mut content_hits = BTreeMap::new();
        if !query.trim().is_empty() {
            for ep in &endpoints {
                let snapshot = ep.search_controller.snapshot();
                if snapshot.query == query
                    && matches!(snapshot.input.phase, SidebarSearchPhase::Complete { .. })
                {
                    for m in &snapshot.hits {
                        content_hits.insert(m.address.clone(), m.hit.snippet.clone());
                    }
                }
            }
        }

        let (mut preferences, mut pinned_addresses, mut per_endpoint_archived) =
            if let Some(store) = &self.preferences_store {
                let prefs = store.sidebar_preferences().preferences;
                let pins: BTreeSet<SessionAddress> = store
                    .pins()
                    .into_iter()
                    .map(|p| SessionAddress {
                        endpoint_id: p.endpoint,
                        session_id: p.session_id,
                    })
                    .collect();
                let mut archived = BTreeMap::new();
                for ep in &endpoints {
                    archived.insert(
                        ep.endpoint_id.clone(),
                        store
                            .application_archive_snapshot(&ep.endpoint_id)
                            .session_ids,
                    );
                }
                (prefs, pins, archived)
            } else {
                (fallback_prefs, fallback_pins, fallback_archived)
            };

        if let Some((_, pending)) = pending_prefs {
            preferences = pending;
        }
        for (addr, (_, pinned)) in pending_pins {
            if pinned {
                pinned_addresses.insert(addr);
            } else {
                pinned_addresses.remove(&addr);
            }
        }
        for (addr, (_, archived)) in pending_app_archives {
            let set = per_endpoint_archived.entry(addr.endpoint_id).or_default();
            if archived {
                set.insert(addr.session_id);
            } else {
                set.remove(&addr.session_id);
            }
        }

        for ep in &endpoints {
            for sid in ep.run_binding.local_pins() {
                pinned_addresses.insert(SessionAddress {
                    endpoint_id: ep.endpoint_id.clone(),
                    session_id: sid,
                });
            }
        }

        let augmentation = SidebarSearchAugmentation {
            content_hits,
            page_limit: Some(visible_limit),
        };
        let project = |sources: &[SidebarEndpointSource<'_>]| {
            project_sidebar_with_search(
                sources,
                &registered_workspaces,
                &pinned_addresses,
                &preferences,
                &query,
                &augmentation,
                now_epoch_ms(),
            )
        };
        let empty = BTreeSet::new();
        if let [ep] = endpoints.as_slice() {
            return ep.run_binding.with_effective_sidebar(|store| {
                project(&[ep.source(
                    &store,
                    per_endpoint_archived.get(&ep.endpoint_id).unwrap_or(&empty),
                )])
            });
        }
        // Never nest runtime read locks for different endpoints.
        let snapshots: Vec<_> = endpoints
            .iter()
            .map(|ep| ep.run_binding.effective_sidebar_snapshot())
            .collect();
        let sources: Vec<_> = endpoints
            .iter()
            .zip(&snapshots)
            .map(|(ep, store)| {
                ep.source(
                    store,
                    per_endpoint_archived.get(&ep.endpoint_id).unwrap_or(&empty),
                )
            })
            .collect();
        project(&sources)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use futures_util::{StreamExt, stream};
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};
    use tekes_agent_contract::{
        EndpointCapabilities, EndpointConnector, FrameStream, HistoryPage, HistoryRequest,
        HostDescription, SessionEndpoint, StreamTarget, unsupported,
    };
    use tekes_agent_presentation::RunController;

    struct AppArchiveTestEndpoint {
        host: HostDescription,
    }

    #[async_trait]
    impl SessionEndpoint for AppArchiveTestEndpoint {
        fn identity(&self) -> &str {
            "ep-local"
        }
        fn host(&self) -> &HostDescription {
            &self.host
        }
        fn capabilities(&self) -> EndpointCapabilities {
            EndpointCapabilities::default()
        }
        async fn follow(&self, target: StreamTarget) -> tekes_agent_contract::Result<FrameStream> {
            match target {
                StreamTarget::SessionInventory => Ok(Box::pin(
                    stream::once(async {
                        Ok(json!({
                            "type": "baseline",
                            "generation": "g",
                            "snapshot": {
                                "items": [
                                    {"sessionId": "sess-app", "running": false, "blank": false, "updatedAt": 10}
                                ]
                            }
                        }))
                    })
                    .chain(stream::pending()),
                )),
                StreamTarget::SessionControl => Ok(Box::pin(
                    stream::once(async {
                        Ok(json!({
                            "type": "baseline",
                            "generation": "g",
                            "snapshot": {"queues": [], "jobs": [], "projections": []}
                        }))
                    })
                    .chain(stream::pending()),
                )),
                StreamTarget::Actionables => Ok(Box::pin(
                    stream::once(async { Ok(json!({"type": "reset", "generation": "g"})) })
                        .chain(stream::pending()),
                )),
                _ => Err(unsupported("unsupported stream")),
            }
        }
        async fn history_page(
            &self,
            _: HistoryRequest,
        ) -> tekes_agent_contract::Result<HistoryPage> {
            Err(unsupported("unsupported"))
        }
        async fn respond(&self, _: &str, _: i64, _: Value) -> tekes_agent_contract::Result<()> {
            Ok(())
        }
        async fn call(&self, _: &str, _: Value, _: &str) -> tekes_agent_contract::Result<Value> {
            Ok(json!({}))
        }
        async fn close(&self) {}
    }

    struct AppArchiveTestConnector;

    #[async_trait]
    impl EndpointConnector for AppArchiveTestConnector {
        async fn connect(&self) -> tekes_agent_contract::Result<Arc<dyn SessionEndpoint>> {
            Ok(Arc::new(AppArchiveTestEndpoint {
                host: serde_json::from_value(json!({
                    "protocolVersion": 4,
                    "product": {"name": "Kernel", "version": "0.9.24"},
                    "capabilities": ["session-journal", "actionable-sync", "session-control-sync", "session-inventory-sync"],
                    "cwd": "/fixture",
                    "home": "/fixture",
                    "attachedSessions": 0,
                    "canOpenPath": false
                }))
                .unwrap(),
            }))
        }
    }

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

    #[test]
    fn non_tokio_thread_pin_and_preferences_are_nonblocking_and_fenced() {
        let temp_dir =
            std::env::temp_dir().join(format!("ak-sidebar-async-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let prefs_path = temp_dir.join("prefs.json");
        let prefs = Arc::new(ThreadPreferences::open(&prefs_path, "scope-async").unwrap());

        let rt = tokio::runtime::Runtime::new().unwrap();
        let wake = Arc::new(CountingWake::default());
        let wake_dyn: Arc<dyn UiWakeNotifier> = Arc::clone(&wake) as _;
        let sidebar = {
            let _guard = rt.enter();
            SidebarWorkbenchBinding::new(rt.handle().clone(), wake_dyn, Some(Arc::clone(&prefs)))
        };

        let addr = SessionAddress {
            endpoint_id: "ep-1".to_owned(),
            session_id: "sess-1".to_owned(),
        };

        // Execute rapid clicks on a plain non-tokio thread (simulating AppKit main thread).
        let sb_thread = Arc::clone(&sidebar);
        let addr_thread = addr.clone();
        std::thread::spawn(move || {
            assert!(Handle::try_current().is_err());
            let start = Instant::now();
            sb_thread.toggle_pin(&addr_thread); // pin
            sb_thread.toggle_pin(&addr_thread); // unpin
            sb_thread.toggle_pin(&addr_thread); // pin
            sb_thread.set_group_by(SidebarGroupBy::None);
            sb_thread.set_group_by(SidebarGroupBy::Endpoint);
            sb_thread.set_show_archived(true);
            assert!(
                start.elapsed() < Duration::from_millis(200),
                "click dispatch must not block main thread"
            );
            assert!(sb_thread.is_pinned(&addr_thread));
            let current_prefs = sb_thread.preferences();
            assert_eq!(current_prefs.group_by, SidebarGroupBy::Endpoint);
            assert!(current_prefs.show_archived);
        })
        .join()
        .unwrap();

        wait_until("durable preferences settled to latest rapid values", || {
            let pinned = prefs
                .pin_state("ep-1", "sess-1")
                .is_some_and(|state| state.pinned);
            let persisted = prefs.sidebar_preferences().preferences;
            pinned && persisted.group_by == SidebarGroupBy::Endpoint && persisted.show_archived
        });
        assert!(wake.count.load(Ordering::Relaxed) >= 4);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn non_tokio_thread_application_archive_unarchive_is_nonblocking_and_fenced() {
        let temp_dir =
            std::env::temp_dir().join(format!("ak-sidebar-arch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let prefs_path = temp_dir.join("prefs.json");
        let prefs = Arc::new(ThreadPreferences::open(&prefs_path, "scope-arch").unwrap());

        let rt = tokio::runtime::Runtime::new().unwrap();
        let runtime = rt.block_on(async {
            let r = Arc::new(SessionRuntime::spawn(
                "ep-local",
                Arc::new(AppArchiveTestConnector),
            ));
            r.wait_ready(Duration::from_secs(2)).await.unwrap();
            r
        });
        let controller =
            rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
        let wake = Arc::new(CountingWake::default());
        let wake_dyn: Arc<dyn UiWakeNotifier> = Arc::clone(&wake) as _;
        let run_binding = {
            let _guard = rt.enter();
            RunWorkbenchBinding::new(
                "ep-local",
                Arc::clone(&runtime),
                controller,
                rt.handle().clone(),
                Arc::clone(&wake_dyn),
            )
        };
        let sidebar = {
            let _guard = rt.enter();
            SidebarWorkbenchBinding::new(
                rt.handle().clone(),
                Arc::clone(&wake_dyn),
                Some(Arc::clone(&prefs)),
            )
        };
        sidebar.register_run_binding(Arc::clone(&run_binding));

        let addr = SessionAddress {
            endpoint_id: "ep-local".to_owned(),
            session_id: "sess-app".to_owned(),
        };
        let sb_thread = Arc::clone(&sidebar);
        let addr_thread = addr.clone();
        std::thread::spawn(move || {
            assert!(Handle::try_current().is_err());
            sb_thread.set_show_archived(true);
            sb_thread.archive_session(&addr_thread);
            sb_thread.unarchive_session(&addr_thread);
            sb_thread.archive_session(&addr_thread);
            let proj = sb_thread.projection();
            assert!(
                proj.archived
                    .as_ref()
                    .is_some_and(|g| g.items.iter().any(|i| i.address == addr_thread))
            );
        })
        .join()
        .unwrap();

        wait_until("application archive persisted as archived=true", || {
            prefs
                .application_archive_state("ep-local", "sess-app")
                .is_some_and(|s| s.archived)
        });

        rt.block_on(runtime.stop()).unwrap();
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
