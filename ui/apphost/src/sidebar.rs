//! Session Sidebar `AppHost` container emitting navigation entries on selection
//! and routing organization, search, and session actions by full `SessionAddress`.

use crate::{AgentContainerAdapter, ManagedAgentContainer, SharedAgentWorkbench};
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};
use tekes_agent_components_ui::{
    ResponsiveWidthMode, SIDEBAR_SHELL_ID, SidebarArchivedProjectItem, SidebarConnectionStatus,
    SidebarIntent, SidebarSearchRetryTargetModel, SidebarSearchStatusModel, SidebarSurface,
    SidebarViewModel,
};
use tekes_agent_contract::SessionAddress;
use tekes_agent_presentation::{
    SidebarEndpointSource, SidebarGroupBy, SidebarPreferences, SidebarProjection,
    SidebarSearchFallbackReason, SidebarSort, SidebarWorkspaceEntry,
    project_sidebar_with_workspaces,
};
use tekes_agent_session::ConnectionState;
use tekes_ui_app_host::{
    LocalContainer, LocalToolbarAction, LocalToolbarButton, LocalToolbarItem, LocalToolbarMenu,
};
use tekes_ui_controls::composition::{ContentActionRecord, ContentHost};

/// Stable window Toolbar item IDs contributed by `SessionSidebarContainer` (`WINDOW_NAV_BUSINESS`).
/// Empty `retained_buttons` guarantees both disappear when the NavBar is hidden.
pub const SIDEBAR_TOOLBAR_SEARCH_ID: u64 = 1;
pub const SIDEBAR_TOOLBAR_VIEW_MENU_ID: u64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SidebarToolbarKey {
    locale: crate::AgentLocale,
    search_open: bool,
    group_by: SidebarGroupBy,
    sort: SidebarSort,
    show_archived: bool,
    archived_project_count: usize,
}

struct SidebarAdapter {
    surface: SidebarSurface,
    fallback_prefs: SidebarPreferences,
    fallback_search_query: String,
    last_binding_search_query: String,
    last_toolbar_key: Option<SidebarToolbarKey>,
    last_prefs_state: (SidebarGroupBy, SidebarSort, bool),
}

impl SidebarAdapter {
    fn new(locale: crate::AgentLocale) -> Self {
        Self {
            surface: SidebarSurface::localized(locale),
            fallback_prefs: SidebarPreferences::default(),
            fallback_search_query: String::new(),
            last_binding_search_query: String::new(),
            last_toolbar_key: None,
            last_prefs_state: (SidebarGroupBy::Folder, SidebarSort::RecentActivity, false),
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
                    ..Default::default()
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

fn resolve_displayed_session(workbench: &SharedAgentWorkbench) -> Option<SessionAddress> {
    if workbench
        .run_binding()
        .is_some_and(|run| run.is_new_thread_draft())
    {
        return None;
    }
    workbench.active_session().or_else(|| {
        workbench
            .run_binding()
            .and_then(|r| r.active_session_address())
    })
}

impl AgentContainerAdapter for SidebarAdapter {
    fn on_became_active(&mut self, _host: &mut ContentHost, _workbench: &SharedAgentWorkbench) {
        self.surface.note_reopened();
    }

    fn sync_from_workbench(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        width_mode: ResponsiveWidthMode,
    ) {
        self.surface.set_brand_name(workbench.brand_name());
        self.surface
            .set_show_brand_header(workbench.show_brand_header());
        let selected_session = resolve_displayed_session(workbench);
        let locale = workbench.locale();
        let (view_model, search_status) = if let Some(sidebar_binding) = workbench.sidebar_binding()
        {
            let binding_query = sidebar_binding.search_query();
            if binding_query != self.last_binding_search_query {
                self.last_binding_search_query = binding_query.clone();
                if binding_query.trim().is_empty() && !self.surface.search_query().trim().is_empty()
                {
                    self.surface.sync_external_search_query(host, "");
                }
            }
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
                    show_endpoint_badges: sidebar_binding.configured_endpoint_count() > 1,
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
        self.last_prefs_state = (
            view_model.projection.group_by,
            view_model.projection.sort,
            view_model.projection.show_archived,
        );
        self.surface
            .sync_connection_status(host, offline_status.as_ref());
        self.surface
            .sync_search_status(host, search_status.as_ref());
        let archived_items = workbench
            .archived_managed_projects()
            .into_iter()
            .map(|p| SidebarArchivedProjectItem {
                project_id: p.project_id,
                endpoint_id: p.endpoint_id,
                name: p.name,
                primary_folder: p.primary_folder,
            })
            .collect();
        self.surface.sync_archived_projects(host, archived_items);
        self.surface.sync(host, &view_model, width_mode);
        workbench.publish_sidebar_diagnostics(self.surface.selection_diagnostics(host));
        if let Some(expand_intent) = self.surface.take_pending_auto_expand() {
            self.apply_intents(host, workbench, vec![expand_intent]);
            workbench.bump_revision();
        }
        if self.surface.has_pending_reveal() || self.surface.needs_reveal_wake(host) {
            workbench.notify_wakes();
        }
    }

    fn toolbar_items(&mut self, workbench: &SharedAgentWorkbench) -> Option<Vec<LocalToolbarItem>> {
        let locale = workbench.locale();
        let (group_by, sort, show_archived) = if let Some(sb) = workbench.sidebar_binding() {
            let p = sb.preferences();
            (p.group_by, p.sort, p.show_archived)
        } else {
            self.last_prefs_state
        };
        self.last_prefs_state = (group_by, sort, show_archived);
        let search_open = self.surface.search_open();
        let archived_project_count = workbench.archived_managed_projects().len();
        let key = SidebarToolbarKey {
            locale,
            search_open,
            group_by,
            sort,
            show_archived,
            archived_project_count,
        };
        if self.last_toolbar_key == Some(key) {
            return None;
        }
        self.last_toolbar_key = Some(key);
        let search_label = if search_open {
            locale.text("Close search", "关闭搜索")
        } else {
            locale.text("Search threads", "搜索对话")
        };
        let search_btn = LocalToolbarItem::Button(
            LocalToolbarButton::new(SIDEBAR_TOOLBAR_SEARCH_ID, search_label)
                .icon("tekes-search")
                .tooltip(search_label)
                .selected(search_open)
                .overflow_priority(10),
        );
        let view_menu_tooltip = locale.text("Group and sort threads", "对话分组和排序");
        let view_menu = LocalToolbarItem::Menu(
            LocalToolbarMenu::new(
                SIDEBAR_TOOLBAR_VIEW_MENU_ID,
                "",
                self.surface.view_menu_entries_with_archived_projects(
                    group_by,
                    sort,
                    show_archived,
                    archived_project_count,
                ),
            )
            .icon("tekes-sort")
            .tooltip(view_menu_tooltip)
            .dropdown_indicator(false)
            .overflow_priority(20),
        );
        Some(vec![search_btn, view_menu])
    }

    fn handle_toolbar_action(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        action: &LocalToolbarAction,
    ) -> Result<bool> {
        match action.id {
            SIDEBAR_TOOLBAR_SEARCH_ID => {
                let next_open = !self.surface.search_open();
                let intents = self.surface.set_search_open(host, next_open, true);
                self.apply_intents(host, workbench, intents);
                workbench.bump_revision();
                Ok(true)
            }
            SIDEBAR_TOOLBAR_VIEW_MENU_ID => {
                if let Some(value) = action.menu_value()
                    && let Some(intent) = self.surface.handle_view_menu_value(value)
                {
                    self.apply_intents(host, workbench, vec![intent]);
                    workbench.bump_revision();
                    return Ok(true);
                }
                Ok(false)
            }
            _ => Ok(false),
        }
    }

    fn drain_deferred_intents(&mut self, host: &mut ContentHost, workbench: &SharedAgentWorkbench) {
        let was_open = self.surface.search_open();
        let selected_session = resolve_displayed_session(workbench);
        let intents = self
            .surface
            .drain_deferred_intents(host, selected_session.as_ref());
        let scroll_before = host
            .get(tekes_agent_components_ui::SIDEBAR_LIST_SCROLL_ID)
            .and_then(|n| n.component::<tekes_ui_controls::composition::ScrollContent>())
            .map(|s| s.offset().y);
        let revealed = self.surface.try_reveal_selected_row(host);
        let scroll_after = host
            .get(tekes_agent_components_ui::SIDEBAR_LIST_SCROLL_ID)
            .and_then(|n| n.component::<tekes_ui_controls::composition::ScrollContent>())
            .map(|s| s.offset().y);
        let scrolled = scroll_before != scroll_after;
        if (!revealed && self.surface.needs_reveal_wake(host)) || scrolled {
            workbench.notify_wakes();
        }
        workbench.publish_sidebar_diagnostics(self.surface.selection_diagnostics(host));
        let search_closed = was_open && !self.surface.search_open();
        self.apply_intents(host, workbench, intents);
        if search_closed {
            workbench.bump_revision();
        }
    }

    fn handle_actions(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        records: Vec<ContentActionRecord>,
    ) {
        let selected_session = resolve_displayed_session(workbench);
        let intents = self
            .surface
            .handle_actions(host, selected_session.as_ref(), &records);
        self.apply_intents(host, workbench, intents);
    }
}

impl SidebarAdapter {
    fn apply_intents(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        intents: Vec<SidebarIntent>,
    ) {
        let sidebar_binding = workbench.sidebar_binding();
        for intent in intents {
            match intent {
                SidebarIntent::SelectSession(address) => {
                    workbench.select_session(address);
                }
                SidebarIntent::CreateSession => {
                    workbench.begin_new_thread_for_active_project();
                }
                SidebarIntent::OpenProject => {
                    if let Some(folder) = workbench.pick_project_folder() {
                        let ep = workbench
                            .run_binding()
                            .map(|r| r.endpoint_id())
                            .unwrap_or_else(|| "default".to_owned());
                        self.surface.open_create_project_form(host, ep, folder);
                        workbench.bump_revision();
                    }
                }
                SidebarIntent::CreateManagedProject {
                    endpoint_id,
                    name,
                    folders,
                    primary_folder,
                } => match workbench.create_managed_project(
                    &endpoint_id,
                    &name,
                    &folders,
                    Some(&primary_folder),
                    false,
                ) {
                    Ok(_) => {
                        self.surface.close_project_form(host);
                        workbench.bump_revision();
                    }
                    Err(err) => {
                        self.surface.set_project_form_error(host, Some(err));
                        workbench.bump_revision();
                    }
                },
                SidebarIntent::UpdateManagedProject {
                    project_id,
                    name,
                    folders,
                    primary_folder,
                } => match workbench.update_managed_project(
                    &project_id,
                    &name,
                    &folders,
                    Some(&primary_folder),
                ) {
                    Ok(_) => {
                        self.surface.close_project_form(host);
                        workbench.bump_revision();
                    }
                    Err(err) => {
                        self.surface.set_project_form_error(host, Some(err));
                        workbench.bump_revision();
                    }
                },
                SidebarIntent::ArchiveManagedProject {
                    project_id,
                    endpoint_id,
                    path,
                } => {
                    let target_id = project_id
                        .or_else(|| {
                            workbench
                                .project_for_cwd(&endpoint_id, &path)
                                .map(|p| p.project_id)
                        })
                        .or_else(|| {
                            if endpoint_id.trim().is_empty() || path.trim().is_empty() {
                                return None;
                            }
                            let label = std::path::Path::new(&path)
                                .file_name()
                                .and_then(|n| n.to_str())
                                .filter(|s| !s.is_empty())
                                .unwrap_or(&path)
                                .to_owned();
                            workbench
                                .create_managed_project(
                                    &endpoint_id,
                                    &label,
                                    std::slice::from_ref(&path),
                                    Some(&path),
                                    false,
                                )
                                .ok()
                                .map(|p| p.project_id)
                        });
                    if let Some(pid) = target_id
                        && workbench.set_managed_project_archived(&pid, true).is_ok()
                    {
                        workbench.bump_revision();
                    }
                }
                SidebarIntent::RestoreManagedProject { project_id } => {
                    if workbench
                        .set_managed_project_archived(&project_id, false)
                        .is_ok()
                    {
                        let remaining = workbench
                            .archived_managed_projects()
                            .into_iter()
                            .map(|p| SidebarArchivedProjectItem {
                                project_id: p.project_id,
                                endpoint_id: p.endpoint_id,
                                name: p.name,
                                primary_folder: p.primary_folder,
                            })
                            .collect::<Vec<_>>();
                        self.surface.sync_archived_projects(host, remaining);
                        workbench.bump_revision();
                    }
                }
                SidebarIntent::PickFolderForProjectForm => {
                    if let Some(folder) = workbench.pick_project_folder() {
                        self.surface.add_folder_to_project_form(host, folder);
                        workbench.bump_revision();
                    }
                }
                SidebarIntent::RequestEditProject {
                    endpoint_id,
                    project_id,
                    path,
                } => {
                    let managed = project_id
                        .as_deref()
                        .and_then(|pid| workbench.project_by_id(pid))
                        .or_else(|| workbench.project_for_cwd(&endpoint_id, &path));
                    if let Some(p) = managed {
                        self.surface.open_edit_project_form(
                            host,
                            p.project_id,
                            p.endpoint_id,
                            p.name,
                            p.folders,
                            p.primary_folder,
                        );
                    } else if !path.trim().is_empty() {
                        let default_name = std::path::Path::new(&path)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&path)
                            .to_owned();
                        let implicit_id = format!("implicit:{endpoint_id}\x1f{path}");
                        self.surface.open_edit_project_form(
                            host,
                            implicit_id,
                            endpoint_id,
                            default_name,
                            vec![path.clone()],
                            path,
                        );
                    }
                    workbench.bump_revision();
                }
                SidebarIntent::OpenArchivedProjects => {
                    let items = workbench
                        .archived_managed_projects()
                        .into_iter()
                        .map(|p| SidebarArchivedProjectItem {
                            project_id: p.project_id,
                            endpoint_id: p.endpoint_id,
                            name: p.name,
                            primary_folder: p.primary_folder,
                        })
                        .collect();
                    self.surface.open_archived_projects_panel(host, items);
                    workbench.bump_revision();
                }
                SidebarIntent::CopyText(text) => {
                    let _ = workbench.copy_to_clipboard(&text);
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
                        self.last_binding_search_query = q.clone();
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

    #[test]
    fn sidebar_adapter_toolbar_items_toggle_search_escape_and_view_menu() {
        use tekes_ui_controls::composition::{
            AccessibilityAction, Component, Content, ContentActionPayload, ContentActionSource,
            MenuContent, MenuEntry,
        };

        let wb = SharedAgentWorkbench::new();
        wb.set_locale(crate::AgentLocale::ZhHans);
        let mut adapter = SidebarAdapter::new(wb.locale());
        let mut host = ContentHost::with_actions(adapter.surface.content()).unwrap();
        host.set_window_active(true);

        // Initial toolbar items: icon-only Search (non-empty title for ToolbarControl AX name, icon present -> box_size square slot)
        // + icon-only Group/Sort menu (title "" + tooltip -> MenuContent icon_slot).
        let items = adapter.toolbar_items(&wb).expect("initial toolbar items");
        assert_eq!(items.len(), 2);
        match &items[0] {
            LocalToolbarItem::Button(b) => {
                assert_eq!(b.id, SIDEBAR_TOOLBAR_SEARCH_ID);
                assert_eq!(b.title, "搜索对话");
                assert_eq!(b.icon.as_deref(), Some("tekes-search"));
                assert_eq!(b.tooltip.as_deref(), Some("搜索对话"));
                assert!(!b.selected);
            }
            other => panic!("expected Search button, got {other:?}"),
        }
        let view_entries = match &items[1] {
            LocalToolbarItem::Menu(m) => {
                assert_eq!(m.id, SIDEBAR_TOOLBAR_VIEW_MENU_ID);
                assert_eq!(m.title, "");
                assert_eq!(m.icon.as_deref(), Some("tekes-sort"));
                assert_eq!(m.tooltip.as_deref(), Some("对话分组和排序"));
                assert!(!m.dropdown_indicator);
                m.entries.clone()
            }
            other => panic!("expected View menu, got {other:?}"),
        };
        // Unchanged key returns None to avoid redundant host rebuilds.
        assert!(adapter.toolbar_items(&wb).is_none());

        // Clicking Toolbar Search opens & focuses search, flips toggle to selected/"关闭搜索", bumps revision.
        let rev0 = wb.revision();
        let handled = adapter
            .handle_toolbar_action(
                &mut host,
                &wb,
                &LocalToolbarAction {
                    id: SIDEBAR_TOOLBAR_SEARCH_ID,
                    source: ContentActionSource::Pointer,
                    payload: Some(ContentActionPayload::ToolbarCommand(
                        SIDEBAR_TOOLBAR_SEARCH_ID,
                    )),
                },
            )
            .unwrap();
        assert!(handled);
        assert!(wb.revision() > rev0);
        assert!(adapter.surface.search_open());
        assert_eq!(
            host.focused(),
            Some(tekes_agent_components_ui::SIDEBAR_SEARCH_ID)
        );
        let items_open = adapter.toolbar_items(&wb).expect("updated toolbar items");
        match &items_open[0] {
            LocalToolbarItem::Button(b) => {
                assert!(b.selected);
                assert_eq!(b.title, "关闭搜索");
                assert_eq!(b.tooltip.as_deref(), Some("关闭搜索"));
            }
            other => panic!("expected Search button, got {other:?}"),
        }

        // Escape inside focused search collapses search, bumps revision, and flips button back.
        let rev1 = wb.revision();
        host.event(&tekes_ui_controls::composition::ContentEvent::Key {
            key: tekes_ui_controls::ControlKey::Escape,
            down: true,
        });
        adapter.drain_deferred_intents(&mut host, &wb);
        assert!(!adapter.surface.search_open());
        assert!(wb.revision() > rev1);
        let items_closed = adapter.toolbar_items(&wb).expect("restored toolbar items");
        match &items_closed[0] {
            LocalToolbarItem::Button(b) => {
                assert!(!b.selected);
                assert_eq!(b.title, "搜索对话");
                assert_eq!(b.tooltip.as_deref(), Some("搜索对话"));
            }
            other => panic!("expected Search button, got {other:?}"),
        }

        // Toolbar view menu selection via real MenuContent AXPress updates fallback preferences & bumps revision.
        let menu_id = tekes_ui_controls::composition::ComponentId(999);
        let mut menu_content = MenuContent::new("Group and sort", Vec::new());
        menu_content.set_entries(view_entries).unwrap();
        menu_content.open();
        let mut menu_host = ContentHost::with_actions(Content::new(menu_id, menu_content)).unwrap();
        menu_host.set_window_active(true);
        let menu_rect = tekes_ui_scene::Rect::new(0.0, 0.0, 320.0, 480.0);
        menu_host
            .render(
                &mut tekes_ui_scene::Scene::new(),
                &mut crate::run::tests::TestTextRenderer,
                menu_rect,
                menu_rect,
                tekes_ui_tokens::Theme::LIGHT.into(),
            )
            .unwrap();
        let status_part = menu_host
            .get(menu_id)
            .and_then(|c| c.component::<MenuContent>())
            .unwrap()
            .semantic_parts()
            .into_iter()
            .find(|p| {
                p.semantics.role == tekes_ui_controls::composition::ContentRole::MenuItem
                    && p.semantics.name == "状态"
            })
            .expect("missing 状态 menu item")
            .index;
        assert!(
            menu_host
                .accessibility_action(menu_id, Some(status_part), AccessibilityAction::Press)
                .activated
        );
        let rec = menu_host.drain_action_records().pop().expect("menu record");
        assert!(matches!(
            rec.payload,
            Some(ContentActionPayload::MenuSelection(_))
        ));
        let _ = MenuEntry::Separator;

        let rev2 = wb.revision();
        let menu_handled = adapter
            .handle_toolbar_action(
                &mut host,
                &wb,
                &LocalToolbarAction {
                    id: SIDEBAR_TOOLBAR_VIEW_MENU_ID,
                    source: ContentActionSource::Pointer,
                    payload: rec.payload,
                },
            )
            .unwrap();
        assert!(menu_handled);
        assert_eq!(adapter.fallback_prefs.group_by, SidebarGroupBy::Activity);
        assert!(wb.revision() > rev2);
    }

    #[test]
    fn p12_clipboard_archive_restore_and_multifolder_draft_routing() {
        use tekes_ui_controls::composition::MenuEntry;

        let locale = crate::AgentLocale::ZhHans;
        let wb = SharedAgentWorkbench::new();
        wb.set_locale(locale);
        let copied = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let copied_cap = std::rc::Rc::clone(&copied);
        wb.set_clipboard_hook(move |text| {
            copied_cap.borrow_mut().push(text.to_owned());
        });

        let mut adapter = SidebarAdapter::new(locale);
        let mut host = ContentHost::with_actions(adapter.surface.content()).unwrap();

        // CopyText writes ONLY through workbench clipboard hook (never touches system clipboard).
        adapter.apply_intents(
            &mut host,
            &wb,
            vec![
                SidebarIntent::CopyText("raw-sid-42".to_owned()),
                SidebarIntent::CopyText("示例标题".to_owned()),
            ],
        );
        assert_eq!(*copied.borrow(), vec!["raw-sid-42", "示例标题"]);

        // Create managed multi-folder project, verify dedupe + conflict rejection + archive + restore.
        let p1 = wb
            .create_managed_project(
                "ep-1",
                "Alpha",
                &[
                    "/tmp/p12-unit-alpha".to_owned(),
                    "/tmp/p12-unit-alpha".to_owned(),
                    "/tmp/p12-unit-beta".to_owned(),
                ],
                Some("/tmp/p12-unit-alpha"),
                false,
            )
            .expect("create managed project");
        assert_eq!(p1.folders.len(), 2);

        let conflict = wb.create_managed_project(
            "ep-1",
            "Hijack",
            &["/tmp/p12-unit-beta".to_owned()],
            None,
            false,
        );
        assert!(conflict.is_err(), "same-endpoint conflict must fail");

        let cross_ep = wb.create_managed_project(
            "ep-2",
            "Alpha",
            &["/tmp/p12-unit-beta".to_owned()],
            None,
            false,
        );
        assert!(
            cross_ep.is_ok(),
            "different endpoint same path must succeed"
        );

        wb.set_managed_project_archived(&p1.project_id, true)
            .expect("archive project");
        assert_eq!(wb.archived_managed_projects().len(), 1);

        // Toolbar View Options menu exposes 已归档项目… (1) at bottom separator.
        let items = adapter.toolbar_items(&wb).expect("toolbar items");
        let entries = match &items[1] {
            LocalToolbarItem::Menu(m) => m.entries.clone(),
            other => panic!("expected view menu, got {other:?}"),
        };
        let archived_entry = entries
            .iter()
            .find_map(|e| match e {
                MenuEntry::Item { value, label, .. } if value == "action:archived_projects" => {
                    Some(label.clone())
                }
                _ => None,
            })
            .expect("toolbar view menu must expose archived projects recovery entry");
        assert!(archived_entry.contains("已归档项目"), "{archived_entry}");

        // Selecting 已归档项目… opens recovery panel; restoring returns project to active list.
        adapter.apply_intents(&mut host, &wb, vec![SidebarIntent::OpenArchivedProjects]);
        assert!(
            host.get(tekes_agent_components_ui::SIDEBAR_ARCHIVED_PROJECTS_PANEL_ID)
                .is_some()
        );
        adapter.apply_intents(
            &mut host,
            &wb,
            vec![SidebarIntent::RestoreManagedProject {
                project_id: p1.project_id.clone(),
            }],
        );
        assert!(wb.archived_managed_projects().is_empty());
        assert!(
            wb.active_managed_projects()
                .iter()
                .any(|p| p.project_id == p1.project_id)
        );
    }

    #[test]
    fn local_search_clear_keeps_search_open_while_external_clear_closes_it() {
        use std::sync::Arc;
        use tekes_agent_ui_bindings::{SidebarWorkbenchBinding, UiWakeNotifier};
        use tekes_ui_controls::composition::SearchFieldContent;

        struct NoopWake;
        impl UiWakeNotifier for NoopWake {
            fn wake(&self) {}
        }

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let wake: Arc<dyn UiWakeNotifier> = Arc::new(NoopWake);
        let sidebar_binding =
            SidebarWorkbenchBinding::new(rt.handle().clone(), Arc::clone(&wake), None);
        let wb = SharedAgentWorkbench::new();
        wb.attach_sidebar_binding(Arc::clone(&sidebar_binding));

        let mut adapter = SidebarAdapter::new(crate::AgentLocale::En);
        let mut host = ContentHost::with_actions(adapter.surface.content()).expect("host");
        host.set_window_active(true);

        // Open search and type an initial query routed through SidebarIntent::SearchChanged.
        let _ = adapter.surface.set_search_open(&mut host, true, true);
        adapter.apply_intents(
            &mut host,
            &wb,
            vec![SidebarIntent::SearchChanged("amber-zephyr-719".to_owned())],
        );
        adapter.surface.sync_search_status(
            &mut host,
            Some(&SidebarSearchStatusModel {
                query: "amber-zephyr-719".to_owned(),
                ..Default::default()
            }),
        );
        adapter.sync_from_workbench(&mut host, &wb, ResponsiveWidthMode::Expanded);
        assert!(adapter.surface.search_open());
        assert_eq!(adapter.last_binding_search_query, "amber-zephyr-719");

        // Local clear (e.g. Cmd+A + Backspace or Clear button) must keep search open & focused.
        let _ = host.focus(Some(tekes_agent_components_ui::SIDEBAR_SEARCH_ID), true);
        let field = host
            .get_mut(tekes_agent_components_ui::SIDEBAR_SEARCH_ID)
            .and_then(|c| c.component_mut::<SearchFieldContent>())
            .expect("search field");
        let baseline = field.input().external_baseline();
        let _ = field.apply_query(
            &baseline,
            &tekes_ui_controls::DraftRevision {
                identity: "sidebar-search".to_owned(),
                version: 1,
                payload: String::new(),
            },
            tekes_ui_controls::ExternalSelection::Preserve,
            tekes_ui_controls::ExternalUndo::Transaction,
        );
        adapter.handle_actions(&mut host, &wb, Vec::new());
        adapter.sync_from_workbench(&mut host, &wb, ResponsiveWidthMode::Expanded);
        assert!(
            adapter.surface.search_open(),
            "local clear must not close the sidebar search bar mid-edit"
        );
        assert!(
            host.get(tekes_agent_components_ui::SIDEBAR_SEARCH_ID)
                .is_some(),
            "search field must stay mounted after local clear"
        );
        assert_eq!(
            host.focused(),
            Some(tekes_agent_components_ui::SIDEBAR_SEARCH_ID),
            "search field must retain focus after local clear"
        );

        // User types replacement query immediately after clearing.
        adapter.apply_intents(
            &mut host,
            &wb,
            vec![SidebarIntent::SearchChanged("cobalt-prism-404".to_owned())],
        );
        adapter.surface.sync_search_status(
            &mut host,
            Some(&SidebarSearchStatusModel {
                query: "cobalt-prism-404".to_owned(),
                ..Default::default()
            }),
        );
        adapter.sync_from_workbench(&mut host, &wb, ResponsiveWidthMode::Expanded);
        assert_eq!(sidebar_binding.search_query(), "cobalt-prism-404");

        // External clear directly on the binding (bypassing SidebarIntent) must still close search.
        sidebar_binding.set_search_query(String::new());
        adapter.sync_from_workbench(&mut host, &wb, ResponsiveWidthMode::Expanded);
        assert!(
            !adapter.surface.search_open(),
            "external binding clear must collapse the sidebar search bar"
        );
        assert!(
            host.get(tekes_agent_components_ui::SIDEBAR_SEARCH_ID)
                .is_none(),
            "search field must unmount after external clear"
        );
    }

    #[test]
    fn sidebar_toolbar_prioritizes_sort_over_search_for_narrow_overflow() {
        let mut adapter = SidebarAdapter::new(crate::AgentLocale::En);
        let wb = SharedAgentWorkbench::new();
        let items = adapter
            .toolbar_items(&wb)
            .expect("initial sidebar toolbar items");
        let search = items
            .iter()
            .find(|item| item.id() == SIDEBAR_TOOLBAR_SEARCH_ID)
            .expect("search item");
        let view_menu = items
            .iter()
            .find(|item| item.id() == SIDEBAR_TOOLBAR_VIEW_MENU_ID)
            .expect("view/sort menu item");
        assert!(
            view_menu.overflow_priority() > search.overflow_priority(),
            "Sort menu priority ({}) must exceed Search button priority ({})",
            view_menu.overflow_priority(),
            search.overflow_priority()
        );
        // Preserve declared left-to-right order [Search, Sort].
        assert_eq!(items[0].id(), SIDEBAR_TOOLBAR_SEARCH_ID);
        assert_eq!(items[1].id(), SIDEBAR_TOOLBAR_VIEW_MENU_ID);
    }
}
