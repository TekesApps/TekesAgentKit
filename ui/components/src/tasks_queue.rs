//! `TasksQueueSurface`: renders queued prompts (with epoch-fenced inline edit & remove)
//! and background/subagent tasks (`AgentTask` / `jobs`), emitting `OpenChildRun` intents.

use crate::ids::*;
use crate::ui_helpers::{heading_text, icon_row, secondary_text};
use crate::{AgentLocale, ResponsiveWidthMode};
use std::collections::BTreeMap;
use tekes_agent_presentation::RunScope;
use tekes_ui_controls::{
    ButtonVariant, ExternalSelection, ExternalUndo, ExternalValueResult, ScrollArea,
    composition::{
        Button, Component, ComponentId, Content, ContentActionKind, ContentActionPayload,
        ContentActionRecord, ContentHost, ListDisplayUpdate, ListIntentKind, ListRowDisplay,
        ScrollContent, SelectableListContent, StackContent, TextContent, TextFieldContent,
    },
    extended::{KeyedListItem, KeyedListSnapshot, ListDatasetKey, ListItemKey},
};
use tekes_ui_tokens::Spacing;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedPromptViewModel {
    pub item_id: String,
    pub session_id: String,
    pub text: String,
    pub connection_epoch: u64,
    pub can_mutate: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRowViewModel {
    pub id: String,
    pub title: String,
    pub status: String,
    pub canonical_status: String,
    pub kind: String,
    pub parent_scope: Option<RunScope>,
    pub child_session_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TasksQueueViewModel {
    pub epoch: u64,
    pub queued: Vec<QueuedPromptViewModel>,
    pub tasks: Vec<TaskRowViewModel>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TasksQueueIntent {
    EditQueued {
        item_id: String,
        session_id: String,
        epoch: u64,
        text: String,
    },
    RemoveQueued {
        item_id: String,
        session_id: String,
        epoch: u64,
    },
    OpenChildRun {
        parent_scope: RunScope,
        task_id: String,
        child_session_id: String,
        title: String,
    },
}

#[derive(Debug, Default)]
pub struct TasksQueueSurface {
    locale: AgentLocale,
    last_sig: String,
    last_error_sig: Option<String>,
    selected_queue_key: Option<(String, String)>,
    loaded_editor_key: Option<(String, String)>,
    queue_key_map: BTreeMap<ListItemKey, (String, String)>,
    queue_dataset: u64,
    synced_rev: u64,
    open_targets: Vec<(ComponentId, TaskRowViewModel)>,
}

impl TasksQueueSurface {
    fn queue_preview(text: &str) -> String {
        let mut preview = String::new();
        let mut chars = text
            .chars()
            .map(|ch| if matches!(ch, '\r' | '\n') { ' ' } else { ch });
        for ch in chars.by_ref().take(240) {
            preview.push(ch);
        }
        if chars.next().is_some() {
            preview.push('…');
        }
        preview
    }

    pub fn selected_queue_key(&self) -> Option<(&str, &str)> {
        self.selected_queue_key
            .as_ref()
            .map(|(sid, iid)| (sid.as_str(), iid.as_str()))
    }
    pub fn new() -> Self {
        Self::localized(AgentLocale::default())
    }

    pub fn localized(locale: AgentLocale) -> Self {
        Self {
            locale,
            ..Self::default()
        }
    }

    pub fn build_content() -> Content {
        let locale = AgentLocale::default();
        let header = Content::new(
            TASKS_HEADER_ID,
            heading_text(locale.text("Queue 0 · Tasks 0", "队列 0 · 任务 0")),
        );
        let error = Content::new(TASKS_ERROR_ID, secondary_text(""));

        let edit_row = Content::new(
            TASKS_QUEUE_EDIT_ROW_ID,
            StackContent::horizontal(Spacing::Tight.value(), Vec::new()),
        );

        let queue_section = Content::new(
            TASKS_QUEUE_SECTION_ID,
            StackContent::vertical(Spacing::Tight.value(), Vec::new()),
        );
        let jobs_section = Content::new(
            TASKS_JOBS_SECTION_ID,
            StackContent::vertical(Spacing::Tight.value(), Vec::new()),
        );

        let scroll = Content::new(
            TASKS_SCROLL_ID,
            ScrollContent::new(
                ScrollArea::default(),
                Content::new(
                    TASKS_STACK_ID,
                    StackContent::vertical(
                        Spacing::Regular.value(),
                        vec![queue_section, jobs_section],
                    ),
                ),
            ),
        );

        Content::new(
            TASKS_ROOT_ID,
            StackContent::vertical(
                Spacing::Regular.value(),
                vec![header, error, edit_row, scroll],
            )
            .with_flexible_child(TASKS_SCROLL_ID),
        )
        .with_surface("canvas")
        .expect("valid canvas surface")
    }

    fn make_edit_row_children(locale: AgentLocale) -> Vec<Content> {
        let mut edit_field =
            TextFieldContent::new(locale.text("Edit queued prompt", "编辑排队指令"), "");
        edit_field.show_metadata = false;
        edit_field.set_placeholder(Some(
            locale
                .text("Edit queued prompt…", "编辑排队指令…")
                .to_owned(),
        ));
        let edit_input = Content::new(TASKS_QUEUE_EDIT_INPUT_ID, edit_field);

        let mut apply_btn = Button::new(locale.text("Update", "更新"));
        apply_btn.set_variant(ButtonVariant::Primary);
        let apply = Content::new(TASKS_QUEUE_APPLY_BTN_ID, apply_btn);

        let mut rm_btn = Button::new(locale.text("Remove", "移除"));
        rm_btn.set_variant(ButtonVariant::Quiet);
        let remove = Content::new(TASKS_QUEUE_REMOVE_BTN_ID, rm_btn);

        vec![edit_input, apply, remove]
    }

    fn sync_edit_row_visibility(&self, host: &mut ContentHost, has_queued: bool) {
        let currently_mounted = host.get(TASKS_QUEUE_EDIT_INPUT_ID).is_some();
        if has_queued && !currently_mounted {
            if let Some(row) = host
                .get_mut(TASKS_QUEUE_EDIT_ROW_ID)
                .and_then(|n| n.component_mut::<StackContent>())
            {
                row.set_flexible_child(Some(TASKS_QUEUE_EDIT_INPUT_ID));
            }
            replace_stack_children(
                host,
                TASKS_QUEUE_EDIT_ROW_ID,
                Self::make_edit_row_children(self.locale),
            );
        } else if !has_queued && currently_mounted {
            if let Some(row) = host
                .get_mut(TASKS_QUEUE_EDIT_ROW_ID)
                .and_then(|n| n.component_mut::<StackContent>())
            {
                row.set_flexible_child(None);
            }
            replace_stack_children(host, TASKS_QUEUE_EDIT_ROW_ID, Vec::new());
        }
    }

    fn set_external_editor_value(&mut self, host: &mut ContentHost, new_text: &str) -> bool {
        let Some(field) = host
            .get_mut(TASKS_QUEUE_EDIT_INPUT_ID)
            .and_then(|n| n.component_mut::<TextFieldContent>())
        else {
            return false;
        };
        if field.composing() {
            return false;
        }
        self.synced_rev = self.synced_rev.saturating_add(1).max(1);
        let result = field.replace_value(
            new_text.to_owned(),
            ExternalSelection::Reset,
            ExternalUndo::Reset,
        );
        !matches!(result, ExternalValueResult::Conflict(_))
    }

    pub fn sync(
        &mut self,
        host: &mut ContentHost,
        model: &TasksQueueViewModel,
        _mode: ResponsiveWidthMode,
    ) {
        let header_text = match self.locale {
            AgentLocale::En => {
                format!("Queue {} · Tasks {}", model.queued.len(), model.tasks.len())
            }
            AgentLocale::ZhHans => {
                format!("队列 {} · 任务 {}", model.queued.len(), model.tasks.len())
            }
        };
        if let Some(node) = host.get_mut(TASKS_HEADER_ID)
            && let Some(txt) = node.component_mut::<TextContent>()
            && txt.text() != header_text
        {
            txt.set_text(header_text);
        }

        if self.last_error_sig != model.error {
            self.last_error_sig = model.error.clone();
            if let Some(node) = host.get_mut(TASKS_ERROR_ID)
                && let Some(txt) = node.component_mut::<TextContent>()
            {
                txt.set_text(model.error.clone().unwrap_or_default());
            }
        }

        let active_item = self
            .selected_queue_key
            .as_ref()
            .and_then(|(sid, iid)| {
                model
                    .queued
                    .iter()
                    .find(|q| q.session_id == *sid && q.item_id == *iid)
            })
            .or_else(|| model.queued.first());

        self.sync_edit_row_visibility(host, active_item.is_some());

        if let Some(item) = active_item.cloned() {
            let key = (item.session_id.clone(), item.item_id.clone());
            let selection_changed = self.loaded_editor_key.as_ref() != Some(&key);
            self.selected_queue_key = Some(key.clone());
            if selection_changed && self.set_external_editor_value(host, &item.text) {
                self.loaded_editor_key = Some(key);
            }
        } else {
            self.selected_queue_key = None;
            self.loaded_editor_key = None;
        }

        let editor_matches_selection = self.selected_queue_key.is_some()
            && self.loaded_editor_key.as_ref() == self.selected_queue_key.as_ref();
        let can_mutate = editor_matches_selection && active_item.is_some_and(|q| q.can_mutate);
        if let Some(field) = host
            .get_mut(TASKS_QUEUE_EDIT_INPUT_ID)
            .and_then(|n| n.component_mut::<TextFieldContent>())
        {
            // Keep the editor writable while an in-flight IME composition finishes for a
            // superseded/dequeued item; otherwise Commit cannot end composition. Mutation
            // buttons remain disabled until the editor reloads the selected item cleanly.
            let allow_input = field.composing() || can_mutate;
            field.set_availability(!allow_input, false);
        }
        for btn_id in [TASKS_QUEUE_APPLY_BTN_ID, TASKS_QUEUE_REMOVE_BTN_ID] {
            if let Some(node) = host.get_mut(btn_id)
                && let Some(btn) = node.component_mut::<Button>()
            {
                btn.set_disabled(!can_mutate);
            }
        }

        let selected_list_key = self.selected_queue_key.as_ref().and_then(|target| {
            model
                .queued
                .iter()
                .enumerate()
                .find(|(_, q)| q.session_id == target.0 && q.item_id == target.1)
                .map(|(idx, _)| ListItemKey(idx as u64))
        });

        let sig = format!("{model:?}|sel={selected_list_key:?}");
        if self.last_sig == sig {
            return;
        }
        self.last_sig = sig;

        self.queue_key_map.clear();
        let mut queue_children = Vec::new();
        if model.queued.is_empty() {
            queue_children.push(Content::new(
                ComponentId(TASKS_QUEUE_ROW_BASE),
                secondary_text(self.locale.text("No queued prompts", "暂无排队指令")),
            ));
        } else {
            self.queue_dataset = self.queue_dataset.wrapping_add(1).max(1);
            let mut items = Vec::with_capacity(model.queued.len());
            let mut display_items = Vec::with_capacity(model.queued.len());
            let mut rows = Vec::with_capacity(model.queued.len());
            for (idx, q) in model.queued.iter().enumerate() {
                let key = ListItemKey(idx as u64);
                self.queue_key_map
                    .insert(key, (q.session_id.clone(), q.item_id.clone()));
                // Keep list rows bounded for fast CoreText single-line shaping; full text
                // stays intact in `model.queued` and in the inline editor draft.
                let preview = Self::queue_preview(&q.text);
                items.push(KeyedListItem {
                    key,
                    name: preview.clone(),
                });
                display_items.push(key);
                rows.push(ListRowDisplay {
                    key,
                    row_id: ComponentId(TASKS_QUEUE_ROW_BASE + idx as u64),
                    display: ListDisplayUpdate::Replace(
                        Content::new(
                            ComponentId(TASKS_QUEUE_TEXT_BASE + idx as u64),
                            TextContent::new(preview),
                        )
                        .with_single_line_ellipsis(),
                    ),
                });
            }
            let list_label = self.locale.text("Queued prompts", "排队指令");
            let snap = KeyedListSnapshot {
                dataset: ListDatasetKey(self.queue_dataset),
                items,
                display_items,
            };
            let budget = SelectableListContent::budget_for_rows(list_label, &snap, &rows);
            match SelectableListContent::keyed(list_label, &snap, &mut rows, budget) {
                Ok(mut list) => {
                    list.set_navigation_layout(true);
                    list.set_navigation_selection_fill_only(true);
                    queue_children.push(Content::new(TASKS_QUEUE_LIST_ID, list));
                }
                Err(err) => {
                    queue_children.push(Content::new(
                        ComponentId(TASKS_QUEUE_ROW_BASE),
                        secondary_text(format!(
                            "{}: {err:?}",
                            self.locale
                                .text("Unable to display queued prompts", "无法显示排队指令")
                        )),
                    ));
                }
            }
        }
        replace_stack_children(host, TASKS_QUEUE_SECTION_ID, queue_children);
        if host.get(TASKS_QUEUE_LIST_ID).is_some() {
            let _ = host.set_keyed_list_selection(TASKS_QUEUE_LIST_ID, selected_list_key);
        }

        self.open_targets.clear();
        let mut task_children = Vec::new();
        if model.tasks.is_empty() {
            task_children.push(Content::new(
                ComponentId(TASKS_TASK_ROW_BASE),
                secondary_text(self.locale.text("No background tasks", "暂无后台任务")),
            ));
        } else {
            for (idx, task) in model.tasks.iter().enumerate() {
                let idx_u64 = idx as u64;
                let row_id = ComponentId(TASKS_TASK_ROW_BASE + idx_u64);
                let content_id = ComponentId(TASKS_TASK_CONTENT_BASE + idx_u64);
                let icon_id = ComponentId(TASKS_TASK_ICON_BASE + idx_u64);
                let text_id = ComponentId(TASKS_TASK_ROW_BASE + 250 + idx_u64);

                let icon_name = if task.canonical_status.eq_ignore_ascii_case("completed") {
                    "tekes-goal-completed"
                } else {
                    "tekes-pending-task"
                };
                let row_content = icon_row(
                    content_id,
                    icon_id,
                    text_id,
                    icon_name,
                    format!("{} · {}", task.title, task.canonical_status),
                );
                let mut row_children = vec![row_content];
                if task.child_session_id.is_some() {
                    let btn_id = ComponentId(TASKS_TASK_OPEN_BTN_BASE + idx_u64);
                    let mut btn = Button::new(self.locale.text("Open Trace", "查看轨迹"));
                    btn.set_variant(ButtonVariant::Quiet);
                    row_children.push(Content::new(btn_id, btn));
                    self.open_targets.push((btn_id, task.clone()));
                }
                task_children.push(Content::new(
                    row_id,
                    StackContent::horizontal(Spacing::Tight.value(), row_children)
                        .with_flexible_child(content_id),
                ));
            }
        }
        replace_stack_children(host, TASKS_JOBS_SECTION_ID, task_children);
    }

    pub fn handle_actions(
        &mut self,
        host: &mut ContentHost,
        model: &TasksQueueViewModel,
        records: &[ContentActionRecord],
    ) -> Vec<TasksQueueIntent> {
        let mut intents = Vec::new();

        for rec in records {
            if rec.action.target == TASKS_QUEUE_LIST_ID
                && let Some(ContentActionPayload::ListIntent(intent)) = &rec.payload
                && matches!(
                    intent.kind,
                    ListIntentKind::SelectionChanged | ListIntentKind::Activated
                )
            {
                // Reject stale selections from superseded queue snapshots.
                if intent.dataset != ListDatasetKey(self.queue_dataset) {
                    continue;
                }
                if let Some(target_key) = self.queue_key_map.get(&intent.key).cloned()
                    && let Some(item) = model
                        .queued
                        .iter()
                        .find(|q| q.session_id == target_key.0 && q.item_id == target_key.1)
                {
                    let changed = self.selected_queue_key.as_ref() != Some(&target_key);
                    self.selected_queue_key = Some(target_key.clone());
                    if changed && self.set_external_editor_value(host, &item.text) {
                        self.loaded_editor_key = Some(target_key);
                        self.last_sig.clear();
                    }
                    let _ = host.set_keyed_list_selection(TASKS_QUEUE_LIST_ID, Some(intent.key));
                }
                continue;
            }
            if !matches!(rec.action.kind, ContentActionKind::Activate) {
                continue;
            }
            // Strictly bind mutations to the currently selected AND loaded (session_id, item_id);
            // never submit a stale/composing draft to another item or fall back to queued.first().
            if self.loaded_editor_key.as_ref() != self.selected_queue_key.as_ref() {
                continue;
            }
            let active_item = self.selected_queue_key.as_ref().and_then(|(sid, iid)| {
                model
                    .queued
                    .iter()
                    .find(|q| q.session_id == *sid && q.item_id == *iid && q.can_mutate)
            });
            if rec.action.target == TASKS_QUEUE_APPLY_BTN_ID
                && let Some(item) = active_item
            {
                let text = host
                    .get(TASKS_QUEUE_EDIT_INPUT_ID)
                    .and_then(|n| n.component::<TextFieldContent>())
                    .map(|f| f.text().to_owned())
                    .unwrap_or_else(|| item.text.clone());
                intents.push(TasksQueueIntent::EditQueued {
                    item_id: item.item_id.clone(),
                    session_id: item.session_id.clone(),
                    epoch: model.epoch,
                    text,
                });
            } else if rec.action.target == TASKS_QUEUE_REMOVE_BTN_ID
                && let Some(item) = active_item
            {
                intents.push(TasksQueueIntent::RemoveQueued {
                    item_id: item.item_id.clone(),
                    session_id: item.session_id.clone(),
                    epoch: model.epoch,
                });
            } else if let Some((_, task)) = self
                .open_targets
                .iter()
                .find(|(btn_id, _)| *btn_id == rec.action.target)
                && let (Some(parent), Some(child_id)) = (&task.parent_scope, &task.child_session_id)
            {
                intents.push(TasksQueueIntent::OpenChildRun {
                    parent_scope: parent.clone(),
                    task_id: task.id.clone(),
                    child_session_id: child_id.clone(),
                    title: task.title.clone(),
                });
            }
        }
        intents
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tekes_ui_controls::composition::ContentAction;

    fn q(session_id: &str, item_id: &str, text: &str, can_mutate: bool) -> QueuedPromptViewModel {
        QueuedPromptViewModel {
            item_id: item_id.to_owned(),
            session_id: session_id.to_owned(),
            text: text.to_owned(),
            connection_epoch: 7,
            can_mutate,
        }
    }

    #[test]
    fn tasks_queue_selects_any_queued_item_preserves_draft_on_dequeue_and_guards_readonly() {
        let mut surface = TasksQueueSurface::localized(AgentLocale::En);
        let mut host = ContentHost::with_actions(TasksQueueSurface::build_content()).unwrap();
        let model = TasksQueueViewModel {
            epoch: 7,
            queued: vec![
                q("s1", "q1", "first", true),
                q("s1", "q2", "second", true),
                q("s1", "q3", "third", true),
            ],
            tasks: Vec::new(),
            error: None,
        };
        surface.sync(&mut host, &model, ResponsiveWidthMode::Expanded);
        assert_eq!(surface.selected_queue_key(), Some(("s1", "q1")));

        // Select the second queued item via host pointer event on row 1.
        let viewport = tekes_ui_scene::Rect::new(0., 0., 320., 400.);
        struct NoopText;
        impl tekes_ui_controls::ButtonTextRenderer for NoopText {
            fn measure(
                &mut self,
                text: &str,
                role: tekes_ui_tokens::proposal::TextRole,
                width: f32,
            ) -> tekes_ui_scene::Size {
                tekes_ui_scene::Size::new(
                    (text.chars().count() as f32 * 7.).min(width),
                    role.style().line_height,
                )
            }
            fn draw(
                &mut self,
                _: &mut tekes_ui_scene::Scene,
                _: &str,
                _: tekes_ui_tokens::proposal::TextRole,
                _: tekes_ui_scene::Rect,
                _: tekes_ui_controls::ButtonTextAlign,
                _: tekes_ui_tokens::Rgba,
            ) {
            }
            fn text_surface_host(&mut self) -> Option<&mut dyn tekes_ui_controls::TextSurfaceHost> {
                Some(self)
            }
        }
        impl tekes_ui_controls::TextSurfaceTextRenderer for NoopText {
            fn push_visible(
                &mut self,
                _: &mut tekes_ui_scene::Scene,
                _: &tekes_ui_text::Paragraph,
                _: tekes_ui_scene::Point,
                _: tekes_ui_tokens::Rgba,
                _: tekes_ui_scene::Rect,
            ) {
            }
        }
        impl tekes_ui_controls::TextSurfaceHost for NoopText {
            fn shape_surface(
                &mut self,
                text: &str,
                role: tekes_ui_tokens::proposal::TextRole,
                _: Option<f32>,
            ) -> std::rc::Rc<tekes_ui_text::Paragraph> {
                let len = text.encode_utf16().count();
                let h = f64::from(role.style().line_height);
                std::rc::Rc::new(tekes_ui_text::Paragraph {
                    lines: vec![tekes_ui_text::Line {
                        index: 0,
                        utf16: 0..len,
                        bytes: 0..text.len(),
                        ascent: h * 0.8,
                        descent: h * 0.2,
                        leading: 0.,
                        height: h,
                        top: 0.,
                        baseline_y: h * 0.8,
                        width: len as f64 * 8.,
                        width_trimmed: len as f64 * 8.,
                        runs: vec![],
                        carets: (0..=len).map(|i| (i, i as f64 * 8.)).collect(),
                        graphemes: vec![],
                        has_newline: false,
                    }],
                    height: h,
                    width: len as f64 * 8.,
                    default_line_height: h,
                    fonts: vec![],
                    utf16_len: len,
                })
            }
            fn shape_label(
                &mut self,
                text: &str,
                role: tekes_ui_tokens::proposal::TextRole,
                width: f32,
                _: tekes_ui_text::LabelOptions,
            ) -> Option<std::rc::Rc<tekes_ui_text::LabelLayout>> {
                let paragraph = (*self.shape_surface(text, role, Some(width))).clone();
                Some(std::rc::Rc::new(tekes_ui_text::LabelLayout::new(
                    text,
                    paragraph,
                    f64::from(width),
                    0.,
                    Vec::new(),
                )))
            }
        }
        host.render(
            &mut tekes_ui_scene::Scene::new(),
            &mut NoopText,
            viewport,
            viewport,
            tekes_ui_tokens::Theme::LIGHT.into(),
        )
        .unwrap();
        let row2 = host
            .get(ComponentId(TASKS_QUEUE_ROW_BASE + 1))
            .unwrap()
            .frame();
        let _ = host.event(&tekes_ui_controls::composition::ContentEvent::Pointer(
            tekes_ui_controls::composition::PointerEvent {
                position: row2.center(),
                phase: tekes_ui_controls::composition::PointerPhase::Down,
                button: Some(tekes_ui_controls::composition::PointerButton::Primary),
                modifiers: Default::default(),
                click_count: 1,
            },
        ));
        let _ = host.event(&tekes_ui_controls::composition::ContentEvent::Pointer(
            tekes_ui_controls::composition::PointerEvent {
                position: row2.center(),
                phase: tekes_ui_controls::composition::PointerPhase::Up,
                button: Some(tekes_ui_controls::composition::PointerButton::Primary),
                modifiers: Default::default(),
                click_count: 1,
            },
        ));
        let sel_records = host.drain_action_records();
        let _ = surface.handle_actions(&mut host, &model, &sel_records);
        assert_eq!(surface.selected_queue_key(), Some(("s1", "q2")));
        assert_eq!(
            host.get(TASKS_QUEUE_EDIT_INPUT_ID)
                .unwrap()
                .component::<TextFieldContent>()
                .unwrap()
                .text(),
            "second"
        );

        // Edit draft text locally.
        host.get_mut(TASKS_QUEUE_EDIT_INPUT_ID)
            .unwrap()
            .component_mut::<TextFieldContent>()
            .unwrap()
            .replace_value(
                "second edited",
                ExternalSelection::Reset,
                ExternalUndo::Reset,
            );

        // Dequeue q1 while q2 is selected -> q2 stays selected and draft is preserved!
        let model_after_dequeue = TasksQueueViewModel {
            epoch: 7,
            queued: vec![q("s1", "q2", "second", true), q("s1", "q3", "third", true)],
            tasks: Vec::new(),
            error: None,
        };
        surface.sync(
            &mut host,
            &model_after_dequeue,
            ResponsiveWidthMode::Expanded,
        );
        assert_eq!(surface.selected_queue_key(), Some(("s1", "q2")));
        assert_eq!(
            host.get(TASKS_QUEUE_EDIT_INPUT_ID)
                .unwrap()
                .component::<TextFieldContent>()
                .unwrap()
                .text(),
            "second edited"
        );

        // Clicking Update emits EditQueued specifically targeting q2.
        let apply_rec = ContentActionRecord {
            action: ContentAction {
                target: TASKS_QUEUE_APPLY_BTN_ID,
                kind: ContentActionKind::Activate,
                source: tekes_ui_controls::composition::ContentActionSource::Programmatic,
            },
            mount: host.get(TASKS_QUEUE_APPLY_BTN_ID).unwrap().mount_identity(),
            payload: None,
        };
        let intents = surface.handle_actions(&mut host, &model_after_dequeue, &[apply_rec]);
        assert_eq!(
            intents,
            vec![TasksQueueIntent::EditQueued {
                item_id: "q2".to_owned(),
                session_id: "s1".to_owned(),
                epoch: 7,
                text: "second edited".to_owned(),
            }]
        );

        // If selected item disappears (dequeued), draft resets to next item (never mis-submits old draft).
        let model_q2_gone = TasksQueueViewModel {
            epoch: 7,
            queued: vec![q("s1", "q3", "third", false)],
            tasks: Vec::new(),
            error: None,
        };
        surface.sync(&mut host, &model_q2_gone, ResponsiveWidthMode::Expanded);
        assert_eq!(surface.selected_queue_key(), Some(("s1", "q3")));
        assert_eq!(
            host.get(TASKS_QUEUE_EDIT_INPUT_ID)
                .unwrap()
                .component::<TextFieldContent>()
                .unwrap()
                .text(),
            "third"
        );
        // Read-only disables Update & Remove buttons and prevents mutation intents.
        assert!(
            host.get(TASKS_QUEUE_APPLY_BTN_ID)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .is_disabled()
        );
        assert!(
            host.get(TASKS_QUEUE_REMOVE_BTN_ID)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .is_disabled()
        );

        // IME composing guard: if selected item disappears while marked text is active,
        // loaded_editor_key MUST NOT advance to the next item and mutations stay blocked.
        let model_live = TasksQueueViewModel {
            epoch: 7,
            queued: vec![q("s1", "q3", "third", true), q("s1", "q4", "fourth", true)],
            tasks: Vec::new(),
            error: None,
        };
        surface.sync(&mut host, &model_live, ResponsiveWidthMode::Expanded);
        assert!(host.focus(Some(TASKS_QUEUE_EDIT_INPUT_ID), true));
        {
            let f = host
                .get_mut(TASKS_QUEUE_EDIT_INPUT_ID)
                .unwrap()
                .component_mut::<TextFieldContent>()
                .unwrap();
            f.replace_value("draft-q3", ExternalSelection::Reset, ExternalUndo::Reset);
        }
        let _ = host.event(&tekes_ui_controls::composition::ContentEvent::Preedit {
            text: "ni".into(),
            selection: 2..2,
            clauses: Vec::new(),
            replacement: None,
        });
        assert!(
            host.get(TASKS_QUEUE_EDIT_INPUT_ID)
                .unwrap()
                .component::<TextFieldContent>()
                .unwrap()
                .composing()
        );
        let model_q3_gone = TasksQueueViewModel {
            epoch: 7,
            queued: vec![q("s1", "q4", "fourth", true)],
            tasks: Vec::new(),
            error: None,
        };
        surface.sync(&mut host, &model_q3_gone, ResponsiveWidthMode::Expanded);
        assert_eq!(surface.selected_queue_key(), Some(("s1", "q4")));
        assert!(
            host.get(TASKS_QUEUE_APPLY_BTN_ID)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .is_disabled(),
            "Update must stay disabled while composing draft belongs to disappeared item"
        );
        // Clear IME marked text -> next sync loads q4 cleanly and re-enables mutation.
        let _ = host.event(&tekes_ui_controls::composition::ContentEvent::Commit {
            text: "你".into(),
            replacement: None,
        });
        assert!(
            !host
                .get(TASKS_QUEUE_EDIT_INPUT_ID)
                .unwrap()
                .component::<TextFieldContent>()
                .unwrap()
                .composing()
        );
        surface.sync(&mut host, &model_q3_gone, ResponsiveWidthMode::Expanded);
        assert_eq!(
            host.get(TASKS_QUEUE_EDIT_INPUT_ID)
                .unwrap()
                .component::<TextFieldContent>()
                .unwrap()
                .text(),
            "fourth"
        );
        assert!(
            !host
                .get(TASKS_QUEUE_APPLY_BTN_ID)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .is_disabled()
        );
    }

    #[test]
    fn tasks_queue_scales_for_large_utf8_and_many_items_without_dropping_list_or_text() {
        for (n, len) in [(3usize, 8usize), (4, 22_000), (251, 5), (257, 5)] {
            let mut host = ContentHost::with_actions(TasksQueueSurface::build_content()).unwrap();
            let mut surface = TasksQueueSurface::localized(AgentLocale::ZhHans);
            let queued: Vec<_> = (0..n)
                .map(|i| QueuedPromptViewModel {
                    item_id: format!("q{i}"),
                    session_id: "demo".into(),
                    text: format!("{i}{}", "文".repeat(len)),
                    connection_epoch: 77,
                    can_mutate: true,
                })
                .collect();
            let model = TasksQueueViewModel {
                epoch: 77,
                queued,
                tasks: Vec::new(),
                error: None,
            };
            surface.sync(&mut host, &model, ResponsiveWidthMode::Expanded);
            assert!(
                host.get(TASKS_QUEUE_LIST_ID).is_some(),
                "n={n} len={len}: TASKS_QUEUE_LIST_ID must stay mounted"
            );
            assert!(
                host.get(TASKS_QUEUE_EDIT_INPUT_ID).is_some(),
                "n={n} len={len}: TASKS_QUEUE_EDIT_INPUT_ID must stay mounted"
            );
            let last_row = ComponentId(TASKS_QUEUE_ROW_BASE + (n - 1) as u64);
            assert!(
                host.get(last_row).is_some(),
                "n={n} len={len}: last row must be mounted without ID collision"
            );

            if n == 4 && len == 22_000 {
                // Verify list display text is bounded (prevents CoreText O(n^2) shaping hang).
                let row0_text = host
                    .get(ComponentId(TASKS_QUEUE_TEXT_BASE))
                    .unwrap()
                    .component::<TextContent>()
                    .unwrap()
                    .text();
                assert!(
                    row0_text.chars().count() <= 241,
                    "list row display must stay bounded, got {} chars",
                    row0_text.chars().count()
                );

                // Render and drive real pointer click on row 2 (q2).
                struct NoopText;
                impl tekes_ui_controls::ButtonTextRenderer for NoopText {
                    fn measure(
                        &mut self,
                        text: &str,
                        role: tekes_ui_tokens::proposal::TextRole,
                        width: f32,
                    ) -> tekes_ui_scene::Size {
                        tekes_ui_scene::Size::new(
                            (text.chars().count() as f32 * 7.).min(width),
                            role.style().line_height,
                        )
                    }
                    fn draw(
                        &mut self,
                        _: &mut tekes_ui_scene::Scene,
                        _: &str,
                        _: tekes_ui_tokens::proposal::TextRole,
                        _: tekes_ui_scene::Rect,
                        _: tekes_ui_controls::ButtonTextAlign,
                        _: tekes_ui_tokens::Rgba,
                    ) {
                    }
                    fn text_surface_host(
                        &mut self,
                    ) -> Option<&mut dyn tekes_ui_controls::TextSurfaceHost> {
                        Some(self)
                    }
                }
                impl tekes_ui_controls::TextSurfaceTextRenderer for NoopText {
                    fn push_visible(
                        &mut self,
                        _: &mut tekes_ui_scene::Scene,
                        _: &tekes_ui_text::Paragraph,
                        _: tekes_ui_scene::Point,
                        _: tekes_ui_tokens::Rgba,
                        _: tekes_ui_scene::Rect,
                    ) {
                    }
                }
                impl tekes_ui_controls::TextSurfaceHost for NoopText {
                    fn shape_surface(
                        &mut self,
                        text: &str,
                        role: tekes_ui_tokens::proposal::TextRole,
                        _: Option<f32>,
                    ) -> std::rc::Rc<tekes_ui_text::Paragraph> {
                        let len = text.encode_utf16().count();
                        let h = f64::from(role.style().line_height);
                        std::rc::Rc::new(tekes_ui_text::Paragraph {
                            lines: vec![tekes_ui_text::Line {
                                index: 0,
                                utf16: 0..len,
                                bytes: 0..text.len(),
                                ascent: h * 0.8,
                                descent: h * 0.2,
                                leading: 0.,
                                height: h,
                                top: 0.,
                                baseline_y: h * 0.8,
                                width: len as f64 * 8.,
                                width_trimmed: len as f64 * 8.,
                                runs: vec![],
                                carets: (0..=len).map(|i| (i, i as f64 * 8.)).collect(),
                                graphemes: vec![],
                                has_newline: false,
                            }],
                            height: h,
                            width: len as f64 * 8.,
                            default_line_height: h,
                            fonts: vec![],
                            utf16_len: len,
                        })
                    }
                    fn shape_label(
                        &mut self,
                        text: &str,
                        role: tekes_ui_tokens::proposal::TextRole,
                        width: f32,
                        _: tekes_ui_text::LabelOptions,
                    ) -> Option<std::rc::Rc<tekes_ui_text::LabelLayout>> {
                        let paragraph = (*self.shape_surface(text, role, Some(width))).clone();
                        Some(std::rc::Rc::new(tekes_ui_text::LabelLayout::new(
                            text,
                            paragraph,
                            f64::from(width),
                            0.,
                            Vec::new(),
                        )))
                    }
                }
                let viewport = tekes_ui_scene::Rect::new(0., 0., 360., 620.);
                host.render(
                    &mut tekes_ui_scene::Scene::new(),
                    &mut NoopText,
                    viewport,
                    viewport,
                    tekes_ui_tokens::Theme::LIGHT.into(),
                )
                .unwrap();

                let target_idx = 2usize;
                let expected_full = model.queued[target_idx].text.clone();
                let row2 = host
                    .get(ComponentId(TASKS_QUEUE_ROW_BASE + target_idx as u64))
                    .unwrap()
                    .frame();
                for phase in [
                    tekes_ui_controls::composition::PointerPhase::Move,
                    tekes_ui_controls::composition::PointerPhase::Down,
                    tekes_ui_controls::composition::PointerPhase::Up,
                ] {
                    let button =
                        if matches!(phase, tekes_ui_controls::composition::PointerPhase::Move) {
                            None
                        } else {
                            Some(tekes_ui_controls::composition::PointerButton::Primary)
                        };
                    let _ = host.event(&tekes_ui_controls::composition::ContentEvent::Pointer(
                        tekes_ui_controls::composition::PointerEvent {
                            position: row2.center(),
                            phase,
                            button,
                            modifiers: Default::default(),
                            click_count: u32::from(button.is_some()),
                        },
                    ));
                }
                let records = host.drain_action_records();
                let _ = surface.handle_actions(&mut host, &model, &records);
                surface.sync(&mut host, &model, ResponsiveWidthMode::Expanded);
                assert_eq!(surface.selected_queue_key(), Some(("demo", "q2")));
                let editor_text = host
                    .get(TASKS_QUEUE_EDIT_INPUT_ID)
                    .unwrap()
                    .component::<TextFieldContent>()
                    .unwrap()
                    .text();
                assert_eq!(
                    editor_text, expected_full,
                    "editor must preserve the full un-truncated 22,000-char prompt"
                );
                let apply_rec = ContentActionRecord {
                    action: ContentAction {
                        target: TASKS_QUEUE_APPLY_BTN_ID,
                        kind: ContentActionKind::Activate,
                        source: tekes_ui_controls::composition::ContentActionSource::Pointer,
                    },
                    mount: host.get(TASKS_QUEUE_APPLY_BTN_ID).unwrap().mount_identity(),
                    payload: None,
                };
                let remove_rec = ContentActionRecord {
                    action: ContentAction {
                        target: TASKS_QUEUE_REMOVE_BTN_ID,
                        kind: ContentActionKind::Activate,
                        source: tekes_ui_controls::composition::ContentActionSource::Pointer,
                    },
                    mount: host
                        .get(TASKS_QUEUE_REMOVE_BTN_ID)
                        .unwrap()
                        .mount_identity(),
                    payload: None,
                };
                let intents = surface.handle_actions(&mut host, &model, &[apply_rec, remove_rec]);
                assert_eq!(
                    intents,
                    vec![
                        TasksQueueIntent::EditQueued {
                            item_id: "q2".into(),
                            session_id: "demo".into(),
                            epoch: 77,
                            text: expected_full,
                        },
                        TasksQueueIntent::RemoveQueued {
                            item_id: "q2".into(),
                            session_id: "demo".into(),
                            epoch: 77,
                        },
                    ]
                );
            } else if n >= 251 {
                let last_idx = n - 1;
                let last_row = ComponentId(TASKS_QUEUE_ROW_BASE + last_idx as u64);
                let last_text = ComponentId(TASKS_QUEUE_TEXT_BASE + last_idx as u64);
                assert!(host.get(last_row).is_some());
                assert!(host.get(last_text).is_some());
                let key = ListItemKey(last_idx as u64);
                assert!(
                    host.set_keyed_list_selection(TASKS_QUEUE_LIST_ID, Some(key))
                        .unwrap()
                );
                assert_eq!(
                    surface
                        .queue_key_map
                        .get(&key)
                        .map(|(s, i)| (s.as_str(), i.as_str())),
                    Some(("demo", format!("q{last_idx}").as_str()))
                );
            }
        }
    }
}
