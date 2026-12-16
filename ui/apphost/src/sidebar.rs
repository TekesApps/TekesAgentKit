//! Session Sidebar `AppHost` container emitting navigation entries on selection
//! and routing organization, search, and session actions by full `SessionAddress`.

use crate::{AgentContainerAdapter, ManagedAgentContainer, SharedAgentWorkbench};
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};
use tekes_agent_components_ui::{
    ResponsiveWidthMode, SIDEBAR_SHELL_ID, SidebarConnectionStatus, SidebarIntent,
    SidebarSearchRetryTargetModel, SidebarSearchStatusModel, SidebarSurface, SidebarViewModel,
};
use tekes_agent_contract::SessionAddress;
use tekes_agent_presentation::{
    SidebarEndpointSource, SidebarPreferences, SidebarProjection, SidebarSearchFallbackReason,
    SidebarWorkspaceEntry, project_sidebar_with_workspaces,
};
use tekes_agent_session::ConnectionState;
use tekes_ui_app_host::LocalContainer;
use tekes_ui_controls::composition::{ContentActionRecord, ContentHost};

struct SidebarAdapter {
    surface: SidebarSurface,
    fallback_prefs: SidebarPreferences,
    fallback_search_query: String,
}

impl SidebarAdapter {
    fn new(locale: crate::AgentLocale) -> Self {
        Self {
            surface: SidebarSurface::localized(locale),
            fallback_prefs: SidebarPreferences::default(),
            fallback_search_query: String::new(),
        }
    }

    fn project_from_runs(
        &self,
        workbench: &SharedAgentWorkbench,
    ) -> Option<(SidebarProjection, bool)> {
        let runs = workbench.run_bindings();
        if runs.is_empty() {
            return None;
        }
        let multi = runs.len() > 1;
        let query = if !self.fallback_search_query.is_empty() {
            self.fallback_search_query.clone()
        } else {
            runs.iter()
                .map(|r| r.search_query())
                .find(|q| !q.is_empty())
                .unwrap_or_default()
        };
        let empty_archived = BTreeSet::new();
        let mut pinned = BTreeSet::new();
        let snapshots: Vec<_> = runs
            .iter()
            .map(|run| {
                let store = run.effective_sidebar_snapshot();
                for sid in run.local_pins() {
                    pinned.insert(SessionAddress {
                        endpoint_id: store.endpoint_id.clone(),
                        session_id: sid,
                    });
                }
                (run, store)
            })
            .collect();
        let labels_kinds: Vec<(String, String)> = snapshots
            .iter()
            .map(|(run, _)| (run.endpoint_label(), run.harness_kind()))
            .collect();
        let sources: Vec<SidebarEndpointSource<'_>> = snapshots
            .iter()
            .zip(labels_kinds.iter())
            .map(|((_, store), (label, kind))| SidebarEndpointSource {
                endpoint_id: &store.endpoint_id,
                endpoint_label: label,
                harness_kind: kind,
                store,
                application_archived: &empty_archived,
            })
            .collect();
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let mut registered_workspaces: BTreeMap<String, Vec<SidebarWorkspaceEntry>> =
            BTreeMap::new();
        for ctx in workbench.known_projects() {
            registered_workspaces
                .entry(ctx.endpoint_id)
                .or_default()
                .push(SidebarWorkspaceEntry {
                    workspace_id: ctx.workspace_id,
                    label: ctx.label,
                    path: Some(ctx.cwd),
                    is_remote: ctx.is_remote,
                });
        }
        Some((
            project_sidebar_with_workspaces(
                &sources,
                &registered_workspaces,
                &pinned,
                &self.fallback_prefs,
                &query,
                now_ms,
            ),
            multi,
        ))
    }
}

fn format_search_retry_message(
    locale: crate::AgentLocale,
    reason: Option<SidebarSearchFallbackReason>,
    raw_message: &str,
) -> String {
    match reason {
        Some(SidebarSearchFallbackReason::EndpointUnavailable) => locale
            .text(
                "Endpoint offline — filtering titles & folders locally",
                "端点已离线 — 仅在本地筛选标题和目录",
            )
            .to_owned(),
        Some(SidebarSearchFallbackReason::SearchUnsupported) => locale
            .text(
                "Body search unavailable on this endpoint — filtering titles & folders locally",
                "此端点不支持正文搜索 — 仅在本地筛选标题和目录",
            )
            .to_owned(),
        Some(SidebarSearchFallbackReason::RemoteFailed) | None => raw_message.to_owned(),
    }
}

impl AgentContainerAdapter for SidebarAdapter {
    fn sync_from_workbench(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        width_mode: ResponsiveWidthMode,
    ) {
        self.surface.set_brand_name(workbench.brand_name());
        self.surface
            .set_show_brand_header(workbench.show_brand_header());
        let selected_session = workbench.active_session().or_else(|| {
            workbench
                .run_binding()
                .and_then(|r| r.active_session_address())
        });
        let locale = workbench.locale();
        let (view_model, search_status) = if let Some(sidebar_binding) = workbench.sidebar_binding()
        {
            let status = sidebar_binding
                .search_status()
                .map(|s| SidebarSearchStatusModel {
                    query: s.query,
                    searching: s.searching,
                    has_more_remote: s.has_more_remote,
                    retryable_failures: s
                        .retryable_failures
                        .into_iter()
                        .map(|t| SidebarSearchRetryTargetModel {
                            endpoint_id: t.endpoint_id,
                            endpoint_label: t.endpoint_label,
                            message: format_search_retry_message(
                                locale,
                                t.fallback_reason,
                                &t.message,
                            ),
                            key: t.key,
                        })
                        .collect(),
                    local_only_endpoints: s.local_only_endpoints,
                    body_search_endpoints: s.body_search_endpoints,
                    body_hit_count: s.body_hit_count,
                });
            (
                SidebarViewModel {
                    projection: sidebar_binding.projection(),
                    selected_session,
                    show_endpoint_badges: sidebar_binding.endpoint_count() > 1,
                },
                status,
            )
        } else if let Some((projection, show_endpoint_badges)) = self.project_from_runs(workbench) {
            (
                SidebarViewModel {
                    projection,
                    selected_session,
                    show_endpoint_badges,
                },
                None,
            )
        } else {
            return;
        };
        let active_run = workbench.run_binding();
        let all_runs = workbench.run_bindings();
        let offline_status = active_run
            .into_iter()
            .chain(all_runs)
            .filter(|run| run.endpoint_id() != "unconfigured")
            .find_map(|run| match run.connection_state() {
                ConnectionState::Ready => None,
                ConnectionState::Connecting => Some(SidebarConnectionStatus {
                    endpoint_id: run.endpoint_id(),
                    message: format!(
                        "{}{}…",
                        workbench.locale().text("Connecting to ", "正在连接 "),
                        run.endpoint_label()
                    ),
                    can_reconnect: true,
                }),
                ConnectionState::Failed(_) | ConnectionState::Stopped => {
                    Some(SidebarConnectionStatus {
                        endpoint_id: run.endpoint_id(),
                        message: format!(
                            "{}{}",
                            run.endpoint_label(),
                            workbench
                                .locale()
                                .text(" offline (read-only)", " 已离线（只读）")
                        ),
                        can_reconnect: true,
                    })
                }
            });
        self.surface
            .sync_connection_status(host, offline_status.as_ref());
        self.surface
            .sync_search_status(host, search_status.as_ref());
        self.surface.sync(host, &view_model, width_mode);
    }

    fn drain_deferred_intents(&mut self, host: &mut ContentHost, workbench: &SharedAgentWorkbench) {
        let selected_session = workbench.active_session().or_else(|| {
            workbench
                .run_binding()
                .and_then(|r| r.active_session_address())
        });
        self.surface
            .sync_list_context_menus(host, selected_session.as_ref());
    }

    fn handle_actions(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        records: Vec<ContentActionRecord>,
    ) {
        let selected_session = workbench.active_session().or_else(|| {
            workbench
                .run_binding()
                .and_then(|r| r.active_session_address())
        });
        let sidebar_binding = workbench.sidebar_binding();
        for intent in self
            .surface
            .handle_actions(host, selected_session.as_ref(), &records)
        {
            match intent {
                SidebarIntent::SelectSession(address) => {
                    workbench.select_session(address);
                }
                SidebarIntent::CreateSession => {
                    workbench.begin_new_thread_for_active_project();
                }
                SidebarIntent::OpenProject => {
                    let _ = workbench.open_local_project(false);
                }
                SidebarIntent::SelectWorkspace {
                    endpoint_id, path, ..
                } => {
                    let ep = if endpoint_id.is_empty() {
                        workbench
                            .run_binding()
                            .map(|r| r.endpoint_id())
                            .unwrap_or_default()
                    } else {
                        endpoint_id
                    };
                    if !ep.is_empty() {
                        let _ = workbench.select_project(&ep, &path, false);
                    }
                }
                SidebarIntent::CreateThreadInWorkspace {
                    endpoint_id, path, ..
                } => {
                    let ep = if endpoint_id.is_empty() {
                        workbench
                            .run_binding()
                            .map(|r| r.endpoint_id())
                            .unwrap_or_default()
                    } else {
                        endpoint_id
                    };
                    if !ep.is_empty() {
                        workbench.request_new_thread_in_project(&ep, &path, false);
                    }
                }
                SidebarIntent::SearchChanged(q) => {
                    if let Some(sb) = &sidebar_binding {
                        sb.set_search_query(q);
                    } else {
                        self.fallback_search_query = q.clone();
                        for run in workbench.run_bindings() {
                            run.set_search_query(q.clone());
                        }
                        workbench.bump_revision();
                    }
                }
                SidebarIntent::SetGroupBy(group_by) => {
                    if let Some(sb) = &sidebar_binding {
                        sb.set_group_by(group_by);
                    } else {
                        self.fallback_prefs.set_group_by(group_by);
                        workbench.bump_revision();
                    }
                }
                SidebarIntent::SetSort(sort) => {
                    if let Some(sb) = &sidebar_binding {
                        sb.set_sort(sort);
                    } else {
                        self.fallback_prefs.sort = sort;
                        workbench.bump_revision();
                    }
                }
                SidebarIntent::SetGroupCollapsed { group, collapsed } => {
                    if let Some(sb) = &sidebar_binding {
                        sb.set_group_collapsed(group, collapsed);
                    } else {
                        self.fallback_prefs.set_group_collapsed(group, collapsed);
                        workbench.bump_revision();
                    }
                }
                SidebarIntent::ToggleShowArchived => {
                    if let Some(sb) = &sidebar_binding {
                        sb.toggle_show_archived();
                    } else {
                        self.fallback_prefs.show_archived = !self.fallback_prefs.show_archived;
                        workbench.bump_revision();
                    }
                }
                SidebarIntent::TogglePin(address) => {
                    if let Some(sb) = &sidebar_binding {
                        sb.toggle_pin(&address);
                    } else if let Some(run) = workbench.run_binding_for(&address.endpoint_id) {
                        run.toggle_pin(&address.session_id);
                    }
                }
                SidebarIntent::RenameSession { address, title } => {
                    if let Some(sb) = &sidebar_binding {
                        sb.rename_session(&address, title);
                    } else if let Some(run) = workbench.run_binding_for(&address.endpoint_id) {
                        run.rename_session(&address.session_id, title);
                    }
                }
                SidebarIntent::ArchiveSession(address) => {
                    if let Some(sb) = &sidebar_binding {
                        sb.archive_session(&address);
                    } else if let Some(run) = workbench.run_binding_for(&address.endpoint_id) {
                        run.archive_session(&address.session_id);
                    }
                }
                SidebarIntent::UnarchiveSession(address) => {
                    if let Some(sb) = &sidebar_binding {
                        sb.unarchive_session(&address);
                    } else if let Some(run) = workbench.run_binding_for(&address.endpoint_id) {
                        run.unarchive_session(&address.session_id);
                    }
                }
                SidebarIntent::ReconnectEndpoint(endpoint_id) => {
                    if !endpoint_id.is_empty()
                        && let Some(run) = workbench.run_binding_for(&endpoint_id)
                    {
                        run.reconnect();
                    } else {
                        for run in workbench.run_bindings() {
                            if run.endpoint_id() != "unconfigured"
                                && run.connection_state() != ConnectionState::Ready
                            {
                                run.reconnect();
                            }
                        }
                    }
                }
                SidebarIntent::RetrySearch(targets) => {
                    if let Some(sb) = &sidebar_binding {
                        for (endpoint_id, key) in targets {
                            sb.retry_search(&endpoint_id, &key);
                        }
                    }
                }
                SidebarIntent::LoadMore => {
                    if let Some(sb) = &sidebar_binding {
                        sb.load_more();
                    }
                }
                SidebarIntent::OpenSettings => {
                    workbench.trigger_open_settings();
                    workbench.bump_revision();
                }
            }
        }
    }
}

pub struct SessionSidebarContainer;

impl SessionSidebarContainer {
    pub fn build(id: impl Into<String>, workbench: SharedAgentWorkbench) -> Result<LocalContainer> {
        let adapter = SidebarAdapter::new(workbench.locale());
        let mut container = ManagedAgentContainer::build_local(
            id,
            SIDEBAR_SHELL_ID,
            adapter.surface.content(),
            workbench,
            adapter,
            true,
        )?;
        container.with_host(&mut SidebarSurface::bind_context_menu);
        Ok(container
            .switcher_icon("tekes-side-bar")
            .content_padding(0.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tekes_agent_components_ui::SIDEBAR_BRAND_LABEL_ID;
    use tekes_ui_controls::composition::TextContent;

    #[test]
    fn sidebar_adapter_syncs_brand_header_and_localized_search_fallback_messages() {
        let wb = SharedAgentWorkbench::new();
        wb.set_locale(crate::AgentLocale::ZhHans);
        assert_eq!(wb.brand_name(), None);
        assert!(wb.show_brand_header());

        let msg = format_search_retry_message(
            wb.locale(),
            Some(SidebarSearchFallbackReason::EndpointUnavailable),
            "raw",
        );
        assert!(msg.contains("端点已离线"));
        let msg_raw = format_search_retry_message(
            wb.locale(),
            Some(SidebarSearchFallbackReason::RemoteFailed),
            "custom error",
        );
        assert_eq!(msg_raw, "custom error");

        let mut surface = SidebarSurface::localized(wb.locale());
        let mut host = ContentHost::new(surface.content()).unwrap();
        assert_eq!(
            host.get(SIDEBAR_BRAND_LABEL_ID)
                .unwrap()
                .component::<TextContent>()
                .unwrap()
                .text(),
            "对话"
        );
        wb.set_brand_name(Some("Acme".to_owned()));
        surface.set_brand_name(wb.brand_name());
        surface.set_show_brand_header(wb.show_brand_header());
        let empty = project_sidebar_with_workspaces(
            &[],
            &BTreeMap::new(),
            &BTreeSet::new(),
            &SidebarPreferences::default(),
            "",
            0,
        );
        let vm = SidebarViewModel {
            projection: empty,
            selected_session: None,
            show_endpoint_badges: false,
        };
        surface.sync(&mut host, &vm, ResponsiveWidthMode::Expanded);
        assert_eq!(
            host.get(SIDEBAR_BRAND_LABEL_ID)
                .unwrap()
                .component::<TextContent>()
                .unwrap()
                .text(),
            "Acme"
        );
        wb.set_show_brand_header(false);
        surface.set_show_brand_header(wb.show_brand_header());
        surface.sync(&mut host, &vm, ResponsiveWidthMode::Expanded);
        assert!(host.get(SIDEBAR_BRAND_LABEL_ID).is_none());
    }
}
