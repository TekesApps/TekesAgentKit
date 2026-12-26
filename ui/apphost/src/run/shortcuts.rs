use super::*;
use crate::ActiveProjectContext;
use std::sync::Arc;
use tekes_agent_components_ui::shortcuts::*;
use tekes_agent_presentation::{
    ShortcutDescriptor as Row, ShortcutQuery, ShortcutRequest, ShortcutResolution as Action,
    ShortcutTrigger as Trigger,
};
use tekes_agent_ui_bindings::{WorkspaceBinding, run::shortcuts::Discovery};
use tekes_ui_controls::composition::{Component, TextFieldContent};

#[derive(Default)]
pub(super) struct Palette {
    lookup: Option<Discovery>,
    workspace: Option<Arc<WorkspaceBinding>>,
    project: Option<ActiveProjectContext>,
    observed: Option<ShortcutRequest>,
    rows: Vec<Row>,
    selected: Option<usize>,
    focus_search: bool,
    pending_key: Option<PaletteKey>,
    recent: Vec<String>,
}

fn workspace(
    wb: &SharedAgentWorkbench,
    request: &ShortcutRequest,
) -> Option<Arc<WorkspaceBinding>> {
    let project = wb.active_project()?;
    if project.is_remote || !wb.attachment_destination_is_current(&request.selection.destination) {
        return None;
    }
    wb.workspace_binding_for(&project.workspace_id)
        .filter(|b| b.workspace_id() == project.workspace_id)
}

impl Palette {
    fn close(&mut self, host: &mut ContentHost, focus: bool) {
        self.lookup = None;
        self.workspace = None;
        self.focus_search = false;
        self.pending_key = None;
        self.rows.clear();
        self.selected = None;
        ShortcutLayer::close(host, focus);
    }
    fn start(
        &mut self,
        host: &mut ContentHost,
        wb: &SharedAgentWorkbench,
        run: &RunWorkbenchBinding,
        request: ShortcutRequest,
    ) {
        let plus = request.query.trigger == Trigger::Plus;
        if self.lookup.is_none() || plus != ShortcutLayer::search(host).is_some() {
            self.close(host, false);
            ShortcutLayer::open(host, wb.locale(), plus);
            self.focus_search = plus;
            if plus {
                wb.notify_wakes();
            }
        }
        self.project = wb.active_project();
        self.workspace = workspace(wb, &request);
        self.lookup = Some(run.discover_shortcuts(request, self.workspace.clone()));
        self.selected = None;
        self.refresh(host, wb, run);
    }
    pub(super) fn toggle(
        &mut self,
        host: &mut ContentHost,
        wb: &SharedAgentWorkbench,
        run: &RunWorkbenchBinding,
    ) {
        if ComposerSurface::composing(host)
            || ShortcutLayer::search(host).is_some_and(Component::composing)
        {
            return;
        }
        if ShortcutLayer::search(host).is_some() {
            self.close(host, true);
            return;
        }
        let snapshot = run.run_snapshot();
        if let Some(request) = ShortcutRequest::capture(
            &snapshot,
            ShortcutQuery {
                trigger: Trigger::Plus,
                text: String::new(),
                range: None,
            },
        ) {
            self.start(host, wb, run, request);
        }
    }
    fn refresh(
        &mut self,
        host: &mut ContentHost,
        wb: &SharedAgentWorkbench,
        run: &RunWorkbenchBinding,
    ) {
        let Some(load) = &self.lookup else { return };
        let locale = wb.locale();
        let q = &load.request.query;
        let needle = if q.actions_only() {
            q.text.trim_start_matches('/')
        } else {
            q.text.trim_start_matches('"')
        }
        .to_lowercase();
        let snapshot = run.run_snapshot();
        let mut rows = load.rows.clone();
        if q.trigger == Trigger::Plus && !q.actions_only() && wb.has_local_file_picker() {
            rows.push(Row {
                title: locale.text("Attach files…", "添加附件…").into(),
                detail: String::new(),
                resolution: Action::Picker,
                unavailable: None,
            });
        }
        rows.retain_mut(|r| {
            if !r.resolution.compatible(&snapshot.draft) {
                r.unavailable = Some(
                    locale
                        .text("Incompatible with this draft", "与当前草稿不兼容")
                        .into(),
                )
            }
            matches!(r.resolution, Action::File { .. } | Action::Turn { .. })
                || needle.is_empty()
                || format!("{} {} {}", r.title, r.detail, r.resolution.id())
                    .to_lowercase()
                    .contains(&needle)
        });
        rows.sort_by_key(|r| {
            let group = match r.resolution {
                Action::Picker => 0,
                Action::Command { .. } => 1,
                Action::Skill { .. } => 2,
                Action::File { .. } => 3,
                Action::Turn { .. } => 4,
            };
            let first = if needle.is_empty() && q.trigger == Trigger::Plus {
                group
            } else if group >= 3 {
                group - 3
            } else {
                2
            };
            let title = r.title.trim_start_matches('/').to_lowercase();
            let lexical = if group >= 3 || title == needle {
                0
            } else if title.starts_with(&needle) {
                1
            } else {
                2
            };
            let recent = self
                .recent
                .iter()
                .position(|id| id == &r.resolution.id())
                .unwrap_or(usize::MAX);
            (
                first,
                lexical,
                r.unavailable.is_some(),
                if group >= 3 { 0 } else { recent },
            )
        });
        if q.trigger == Trigger::Plus && needle.is_empty() {
            let mut seen = std::collections::BTreeSet::new();
            let mut overview = vec![];
            rows.retain(|r| {
                let kind = match r.resolution {
                    Action::Picker => 0,
                    Action::Command { .. } => 1,
                    Action::Skill { .. } => 2,
                    _ => 3,
                };
                if seen.insert(kind) {
                    overview.push(r.clone());
                    false
                } else {
                    true
                }
            });
            overview.extend(rows);
            rows = overview;
        }
        rows.truncate(8);
        let old = self
            .selected
            .and_then(|i| self.rows.get(i))
            .map(|r| r.resolution.id());
        self.selected = rows
            .iter()
            .position(|r| r.unavailable.is_none() && Some(r.resolution.id()) == old)
            .or_else(|| rows.iter().position(|r| r.unavailable.is_none()));
        self.rows = rows;
        self.paint(host, wb);
    }
    fn paint(&self, host: &mut ContentHost, wb: &SharedAgentWorkbench) {
        let Some(load) = &self.lookup else { return };
        let locale = wb.locale();
        let status = if let Some(error) = load.failures.first() {
            error.as_str()
        } else if load.pending > 0 {
            locale.text("Loading…", "正在加载…")
        } else if self.rows.is_empty() {
            if load.rows.is_empty() && load.request.query.actions_only() {
                locale.text("No commands or skills available", "暂无可用的命令或技能")
            } else {
                locale.text("No matches", "没有匹配项")
            }
        } else {
            ""
        };
        ShortcutLayer::show(host, &self.rows, self.selected, load.pending > 0, status);
    }
    pub(super) fn has_pending_work(&mut self, host: &ContentHost) -> bool {
        if host.get(SHORTCUT_LAYER).is_none()
            || ComposerSurface::composing(host)
            || ShortcutLayer::search(host).is_some_and(Component::composing)
        {
            return false;
        }
        if let Some(key) = ShortcutLayer::take_key(host) {
            self.pending_key = Some(key);
            return true;
        }
        if self.pending_key.is_some() || self.focus_search {
            return true;
        }
        let plus = ShortcutLayer::search(host).is_some();
        let inline_query = if !plus && host.focused() == Some(COMPOSER_EDITOR_ID) {
            ShortcutLayer::inline(host)
        } else {
            None
        };
        if let Some(load) = &self.lookup {
            if load.pending > 0 {
                return true;
            }
            if ShortcutLayer::search(host)
                .is_some_and(|field| field.text() != load.request.query.text)
            {
                return true;
            }
            if !plus && self.observed.as_ref().map(|r| &r.query) != inline_query.as_ref() {
                return true;
            }
            return false;
        }
        self.observed.is_some() || inline_query.is_some()
    }
    pub(super) fn observe(
        &mut self,
        host: &mut ContentHost,
        wb: &SharedAgentWorkbench,
        run: &RunWorkbenchBinding,
        composer: &mut ComposerSurface,
        records: &[ContentActionRecord],
    ) {
        if host.get(SHORTCUT_LAYER).is_none()
            || ComposerSurface::composing(host)
            || ShortcutLayer::search(host).is_some_and(Component::composing)
        {
            return;
        }
        let key = self
            .pending_key
            .take()
            .or_else(|| ShortcutLayer::take_key(host));
        let clicked = records.iter().find_map(|r| ShortcutLayer::row(host, r));
        let plus = ShortcutLayer::search(host).is_some();
        let inline_query = if !plus && host.focused() == Some(COMPOSER_EDITOR_ID) {
            ShortcutLayer::inline(host)
        } else {
            None
        };
        if self.lookup.is_none()
            && !self.focus_search
            && key.is_none()
            && clicked.is_none()
            && inline_query.is_none()
        {
            self.observed = None;
            return;
        }
        let snapshot = run.run_snapshot();
        if self.focus_search
            && host
                .get(SHORTCUT_SEARCH)
                .is_some_and(|c| c.frame().size.width > 0.)
        {
            host.focus(Some(SHORTCUT_SEARCH), true);
            self.focus_search = false;
        }
        let inline = inline_query
            .filter(|_| ComposerSurface::editor_source(host) == Some(snapshot.draft.text.as_str()))
            .and_then(|q| ShortcutRequest::capture(&snapshot, q));
        let changed = !plus && self.observed != inline;
        if !plus {
            self.observed = inline.clone()
        }
        if let Some(load) = &self.lookup {
            let req = &load.request;
            let same_workspace = match (&self.workspace, workspace(wb, req)) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, &b),
                (None, None) => true,
                _ => false,
            };
            if self.project != wb.active_project()
                || !same_workspace
                || snapshot.selection.as_ref() != Some(&req.selection)
                || snapshot.connection_epoch != req.epoch
                || snapshot.draft_context_revision != req.revision
                || !wb.navigation_confirmed()
            {
                self.close(host, false);
                return;
            }
            if plus && snapshot.draft.text != req.source {
                self.close(host, false);
                return;
            }
        }
        if let Some(PaletteKey::Outside | PaletteKey::Escape) = key {
            self.close(host, key == Some(PaletteKey::Escape));
            return;
        }
        if changed {
            if let Some(request) = inline {
                self.start(host, wb, run, request)
            } else {
                self.close(host, false)
            }
            return;
        }
        let Some(load) = &mut self.lookup else { return };
        if let Some(field) = ShortcutLayer::search(host)
            && field.text() != load.request.query.text
        {
            let mut req = load.request.clone();
            req.query.text = field.text().into();
            self.start(host, wb, run, req);
            return;
        }
        if matches!(key, Some(PaletteKey::Up | PaletteKey::Down)) {
            if let Some(index) = self.selected {
                let nav = if key == Some(PaletteKey::Up) {
                    tekes_ui_controls::composition::SearchNavigationKey::Previous
                } else {
                    tekes_ui_controls::composition::SearchNavigationKey::Next
                };
                let enabled: Vec<bool> =
                    self.rows.iter().map(|r| r.unavailable.is_none()).collect();
                self.selected = nav.step_index(Some(index), &enabled, true);
                self.paint(host, wb);
            }
            return;
        }
        if clicked.is_some() || matches!(key, Some(PaletteKey::Accept | PaletteKey::Complete)) {
            let Some(row) = clicked.or(self.selected).and_then(|i| self.rows.get(i)) else {
                return;
            };
            if row.unavailable.is_some() || !load.request.current(&snapshot) {
                return;
            }
            let action = row.resolution.clone();
            if load.pending > 0 && load.request.query.trigger == Trigger::At {
                return;
            }
            let request = load.request.clone();
            let drill = key == Some(PaletteKey::Complete)
                && matches!(
                    action,
                    Action::File {
                        directory: true,
                        ..
                    }
                );
            if drill
                && plus
                && let Action::File { path, .. } = &action
            {
                if let Some(field) = host
                    .get_mut(SHORTCUT_SEARCH)
                    .and_then(|n| n.component_mut::<TextFieldContent>())
                {
                    let end = field.text().encode_utf16().count();
                    field.insert_text(&format!("{}/", path.trim_end_matches('/')), Some(0..end));
                }
                wb.notify_wakes();
                return;
            }
            self.close(host, true);
            if action == Action::Picker {
                wb.pick_composer_files(request.selection.destination);
            } else {
                match run.controller().apply_shortcut(&request, &action, drill) {
                    Ok(caret) => {
                        if !plus {
                            let updated = run.run_snapshot();
                            if updated.selection.as_ref() == Some(&request.selection) {
                                composer.sync_editor_source(
                                    host,
                                    &updated,
                                    tekes_ui_controls::ExternalSelection::Set(caret..caret),
                                );
                                if ComposerSurface::editor_source(host)
                                    != Some(updated.draft.text.as_str())
                                {
                                    wb.set_navigation_notice(Some(
                                        wb.locale()
                                            .text(
                                                "Unable to update the editor after selection",
                                                "选择后无法更新输入框",
                                            )
                                            .to_owned(),
                                    ));
                                }
                            }
                        }
                        self.recent.retain(|id| id != &action.id());
                        self.recent.insert(0, action.id());
                        self.recent.truncate(20);
                        wb.bump_revision();
                    }
                    Err(e) => wb.set_navigation_notice(Some(e.to_string())),
                }
            }
            return;
        }
        if load.poll() {
            self.refresh(host, wb, run)
        }
    }
}
