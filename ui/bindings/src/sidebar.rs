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
    SidebarPreferences, SidebarProjection, SidebarSort, ThreadPreferences, project_sidebar,
};
use tekes_agent_session::SessionRuntime;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

#[derive(Clone)]
struct SidebarEndpointEntry {
    endpoint_id: String,
    endpoint_label: String,
    harness_kind: String,
    run_binding: Arc<RunWorkbenchBinding>,
}

struct SidebarBindingState {
    endpoints: Vec<SidebarEndpointEntry>,
    watchers: Vec<JoinHandle<()>>,
    search_query: String,
    fallback_preferences: SidebarPreferences,
    fallback_pins: BTreeSet<SessionAddress>,
    fallback_archived: BTreeMap<String, BTreeSet<String>>,
    revision: u64,
}

/// Coordinates multi-endpoint session inventories and durable `ThreadPreferences` for the Sidebar.
pub struct SidebarWorkbenchBinding {
    handle: Handle,
    wake: Arc<dyn UiWakeNotifier>,
    preferences_store: Option<Arc<ThreadPreferences>>,
    state: Arc<Mutex<SidebarBindingState>>,
    _prefs_watcher: Option<JoinHandle<()>>,
}

impl Drop for SidebarWorkbenchBinding {
    fn drop(&mut self) {
        if let Some(watcher) = self._prefs_watcher.take() {
            watcher.abort();
        }
        if let Ok(mut guard) = self.state.lock() {
            for watcher in guard.watchers.drain(..) {
                watcher.abort();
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
            watchers: Vec::new(),
            search_query: String::new(),
            fallback_preferences: SidebarPreferences::default(),
            fallback_pins: BTreeSet::new(),
            fallback_archived: BTreeMap::new(),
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
        let endpoint_id = run_binding.endpoint_id();
        let endpoint_label = endpoint_label.into();
        let harness_kind = harness_kind.into();
        let runtime: Arc<SessionRuntime> = Arc::clone(run_binding.runtime());
        let mut rx = runtime.subscribe();
        let state_clone = Arc::clone(&self.state);
        let wake_clone = Arc::clone(&self.wake);

        {
            let mut guard = self.state.lock().expect("sidebar state lock");
            if let Some(existing) = guard
                .endpoints
                .iter_mut()
                .find(|entry| entry.endpoint_id == endpoint_id)
            {
                let same_binding = Arc::ptr_eq(&existing.run_binding, &run_binding);
                existing.endpoint_label = endpoint_label;
                existing.harness_kind = harness_kind;
                existing.run_binding = run_binding;
                if !same_binding {
                    let watcher = self.handle.spawn(async move {
                        while rx.changed().await.is_ok() {
                            {
                                let mut g = state_clone.lock().expect("sidebar state lock");
                                g.revision = g.revision.saturating_add(1);
                            }
                            wake_clone.wake();
                        }
                    });
                    guard.watchers.push(watcher);
                }
                guard.revision = guard.revision.saturating_add(1);
                drop(guard);
                self.wake.wake();
                return;
            }
            guard.endpoints.push(SidebarEndpointEntry {
                endpoint_id,
                endpoint_label,
                harness_kind,
                run_binding,
            });
            let watcher = self.handle.spawn(async move {
                while rx.changed().await.is_ok() {
                    {
                        let mut g = state_clone.lock().expect("sidebar state lock");
                        g.revision = g.revision.saturating_add(1);
                    }
                    wake_clone.wake();
                }
            });
            guard.watchers.push(watcher);
            guard.revision = guard.revision.saturating_add(1);
        }
        self.wake.wake();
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
        if let Some(store) = &self.preferences_store {
            store.sidebar_preferences().preferences
        } else {
            self.state
                .lock()
                .expect("sidebar state lock")
                .fallback_preferences
                .clone()
        }
    }

    pub fn search_query(&self) -> String {
        self.state
            .lock()
            .expect("sidebar state lock")
            .search_query
            .clone()
    }

    pub fn set_search_query(&self, query: String) {
        {
            let mut guard = self.state.lock().expect("sidebar state lock");
            if guard.search_query == query {
                return;
            }
            guard.search_query = query;
            guard.revision = guard.revision.saturating_add(1);
        }
        self.wake.wake();
    }

    fn update_preferences(&self, update: impl FnOnce(&mut SidebarPreferences)) {
        if let Some(store) = &self.preferences_store {
            let expected = store.sidebar_preferences();
            let mut next = expected.preferences.clone();
            update(&mut next);
            if next != expected.preferences {
                let _ = store.set_sidebar_preferences(&SidebarPreferenceChange {
                    expected,
                    value: next,
                });
            }
        } else {
            let mut guard = self.state.lock().expect("sidebar state lock");
            update(&mut guard.fallback_preferences);
        }
        self.bump();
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
    }

    pub fn toggle_show_archived(&self) {
        self.update_preferences(|prefs| prefs.show_archived = !prefs.show_archived);
    }

    pub fn is_pinned(&self, address: &SessionAddress) -> bool {
        if let Some(store) = &self.preferences_store {
            store
                .pin_state(&address.endpoint_id, &address.session_id)
                .is_some_and(|p| p.pinned)
        } else {
            self.state
                .lock()
                .expect("sidebar state lock")
                .fallback_pins
                .contains(address)
        }
    }

    fn run_thread_action(&self, endpoint_id: String, request: ThreadActionRequest) {
        let Some(store) = self.preferences_store.as_ref().map(Arc::clone) else {
            return;
        };
        let rpc_id = format!("sidebar-pref-{}", uuid::Uuid::new_v4());
        if Handle::try_current().is_err() {
            let _ = self
                .handle
                .block_on(store.perform(&endpoint_id, &request, &rpc_id));
            self.bump();
        } else {
            let state = Arc::clone(&self.state);
            let wake = Arc::clone(&self.wake);
            self.handle.spawn(async move {
                let _ = store.perform(&endpoint_id, &request, &rpc_id).await;
                {
                    let mut guard = state.lock().expect("sidebar state lock");
                    guard.revision = guard.revision.saturating_add(1);
                }
                wake.wake();
            });
        }
    }

    pub fn toggle_pin(&self, address: &SessionAddress) {
        if self.preferences_store.is_some() {
            let action = if self.is_pinned(address) {
                "unpin"
            } else {
                "pin"
            };
            self.run_thread_action(
                address.endpoint_id.clone(),
                ThreadActionRequest {
                    session_id: address.session_id.clone(),
                    action_id: action.to_owned(),
                    title: None,
                },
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
            self.run_thread_action(
                address.endpoint_id.clone(),
                ThreadActionRequest {
                    session_id: address.session_id.clone(),
                    action_id: if archived { "archive" } else { "unarchive" }.to_owned(),
                    title: None,
                },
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
        let app_archived = if let Some(store) = &self.preferences_store {
            store
                .application_archive_state(&address.endpoint_id, &address.session_id)
                .is_some_and(|s| s.archived)
        } else {
            self.state
                .lock()
                .expect("sidebar state lock")
                .fallback_archived
                .get(&address.endpoint_id)
                .is_some_and(|set| set.contains(&address.session_id))
        };
        if app_archived {
            self.set_application_archived(address, false);
        }

        let harness_archived = run.runtime().inspect(|store| {
            store
                .archived_session_ids
                .iter()
                .any(|id| id == &address.session_id)
                || store
                    .sessions
                    .get(&address.session_id)
                    .and_then(|s| s.summary.as_ref())
                    .and_then(|summary| summary.get("status"))
                    .and_then(serde_json::Value::as_str)
                    == Some("archived")
        });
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

    pub fn projection(&self) -> SidebarProjection {
        let (endpoints, query, fallback_prefs, fallback_pins, fallback_archived) = {
            let guard = self.state.lock().expect("sidebar state lock");
            (
                guard.endpoints.clone(),
                guard.search_query.clone(),
                guard.fallback_preferences.clone(),
                guard.fallback_pins.clone(),
                guard.fallback_archived.clone(),
            )
        };

        let (preferences, mut pinned_addresses, per_endpoint_archived) =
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

        for ep in &endpoints {
            for sid in ep.run_binding.local_pins() {
                pinned_addresses.insert(SessionAddress {
                    endpoint_id: ep.endpoint_id.clone(),
                    session_id: sid,
                });
            }
        }

        let snapshots: Vec<_> = endpoints
            .iter()
            .map(|ep| {
                let store = ep.run_binding.effective_sidebar_snapshot();
                let archived_set = per_endpoint_archived
                    .get(&ep.endpoint_id)
                    .cloned()
                    .unwrap_or_default();
                (ep, store, archived_set)
            })
            .collect();

        let sources: Vec<SidebarEndpointSource<'_>> = snapshots
            .iter()
            .map(|(ep, store, archived_set)| SidebarEndpointSource {
                endpoint_id: &ep.endpoint_id,
                endpoint_label: &ep.endpoint_label,
                harness_kind: &ep.harness_kind,
                store,
                application_archived: archived_set,
            })
            .collect();

        project_sidebar(
            &sources,
            &pinned_addresses,
            &preferences,
            &query,
            now_epoch_ms(),
        )
    }
}
