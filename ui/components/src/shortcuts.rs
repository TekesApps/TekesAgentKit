//! Non-modal sibling overlay. The original editor retains native text ownership.
//! A scoped Popover would move focus away from the inline editor.
use crate::{
    AgentLocale, COMPOSER_EDITOR_ID, ComposerSurface,
    ui_helpers::{caption_text, secondary_text},
};
use std::cell::Cell;
use tekes_agent_presentation::{ShortcutDescriptor, ShortcutQuery, ShortcutResolution};
use tekes_ui_controls::{
    ButtonTextRenderer, ButtonVariant, ControlKey, ScrollArea,
    composition::*,
    layout::{Insets, MeasuredChild},
};
use tekes_ui_scene::{Rect, Size};

pub const SHORTCUT_LAYER: ComponentId = ComponentId(435);
pub const SHORTCUT_PANEL: ComponentId = ComponentId(436);
pub const SHORTCUT_SEARCH: ComponentId = ComponentId(437);
const RESULTS: ComponentId = ComponentId(552);
const BODY: ComponentId = ComponentId(438);
const LIST: ComponentId = ComponentId(439);
const STATUS: ComponentId = ComponentId(440);
const FIRST: u64 = 441;
const HINTS: ComponentId = ComponentId(449);
const GROUP_HEADER_BASE: u64 = 492;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteKey {
    Up,
    Down,
    Accept,
    Complete,
    Escape,
    Outside,
}
#[derive(Debug)]
pub struct ShortcutLayer {
    children: Vec<Content>,
    queued: Cell<Option<PaletteKey>>,
    locale: AgentLocale,
    has_selection: bool,
    pending: bool,
    plus_frame: Rect,
}
impl ShortcutLayer {
    pub fn wrap(main: Content) -> Content {
        Content::new(
            SHORTCUT_LAYER,
            Self {
                children: vec![main],
                queued: Cell::new(None),
                locale: AgentLocale::default(),
                has_selection: false,
                pending: false,
                plus_frame: Rect::default(),
            },
        )
    }
    pub fn open(host: &mut ContentHost, locale: AgentLocale, plus: bool) {
        if let Some(layer) = Self::get(host) {
            layer.locale = locale;
        }
        let mut body = vec![];
        if plus {
            let title = locale.text(
                "Search commands, skills and references",
                "搜索命令、技能和引用",
            );
            let mut field = TextFieldContent::new(title, "")
                .with_show_metadata(false)
                .with_delegate_focus_ring(true);
            field.set_placeholder(Some(title.to_owned()));
            body.push(Content::new(SHORTCUT_SEARCH, field));
        }
        let floating = FloatingSurface::new(Content::new(
            BODY,
            StackContent::vertical(6., body).with_flexible_child(RESULTS),
        ))
        .with_padding(Insets::new(10., 10., 10., 10.));
        host.insert(SHORTCUT_LAYER, Content::new(SHORTCUT_PANEL, floating))
            .expect("shortcut layer mounted");
    }
    pub fn close(host: &mut ContentHost, restore_editor: bool) {
        if host.get(SHORTCUT_PANEL).is_some() {
            // Removing the focused search field first would clear focus and
            // invalidate the arranged geometry needed to reveal the editor.
            if restore_editor && host.focused() != Some(COMPOSER_EDITOR_ID) {
                host.focus_preserving_modality(Some(COMPOSER_EDITOR_ID));
            }
            host.remove(SHORTCUT_PANEL).expect("mounted shortcut panel");
            Self::take_key(host);
        }
    }
    fn get(host: &mut ContentHost) -> Option<&mut Self> {
        host.get_mut(SHORTCUT_LAYER)?.component_mut::<Self>()
    }
    // Draining a key is not a layout change. ContentHost::get_mut retires the
    // current pointer/AX geometry even between a button press and its release.
    pub fn take_key(host: &ContentHost) -> Option<PaletteKey> {
        host.get(SHORTCUT_LAYER)?.component::<Self>()?.queued.take()
    }
    pub fn row(host: &ContentHost, record: &ContentActionRecord) -> Option<usize> {
        let id = record.action.target;
        if (FIRST..FIRST + 8).contains(&id.0)
            && matches!(record.action.kind, ContentActionKind::Activate)
            && host.get(id)?.mount_identity() == record.mount
        {
            Some((id.0 - FIRST) as usize)
        } else {
            None
        }
    }
    pub fn show(
        host: &mut ContentHost,
        rows: &[ShortcutDescriptor],
        selected: Option<usize>,
        pending: bool,
        status: &str,
    ) {
        let layer = Self::get(host).expect("mounted shortcut layer");
        layer.has_selection = selected.is_some();
        layer.pending = pending;
        let locale = layer.locale;
        if host.get(RESULTS).is_some() {
            host.remove(RESULTS).expect("mounted shortcuts");
        }
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum ShortcutGroup {
            Actions,
            Skills,
            Files,
            RecentTurns,
        }
        let classify = |res: &ShortcutResolution| -> (ShortcutGroup, &'static str) {
            match res {
                ShortcutResolution::Picker => (ShortcutGroup::Actions, "tekes-attach"),
                ShortcutResolution::Command { .. } => (ShortcutGroup::Actions, "tekes-commands"),
                ShortcutResolution::Skill { .. } => (ShortcutGroup::Skills, "tekes-plugin"),
                ShortcutResolution::File { directory, .. } => (
                    ShortcutGroup::Files,
                    if *directory {
                        "tekes-folder"
                    } else {
                        "tekes-file-generic"
                    },
                ),
                ShortcutResolution::Turn { .. } => (ShortcutGroup::RecentTurns, "tekes-chat"),
            }
        };
        let group_title = |group: ShortcutGroup| -> &'static str {
            match group {
                ShortcutGroup::Actions => locale.text("Actions", "操作与命令"),
                ShortcutGroup::Skills => locale.text("Skills", "技能"),
                ShortcutGroup::Files => locale.text("Files", "文件"),
                ShortcutGroup::RecentTurns => locale.text("Recent Turns", "历史对话"),
            }
        };

        let mut children = vec![];
        let mut last_group: Option<ShortcutGroup> = None;
        let mut header_idx: u64 = 0;
        for (index, row) in rows.iter().take(8).enumerate() {
            let (group, icon_name) = classify(&row.resolution);
            if last_group != Some(group) {
                last_group = Some(group);
                children.push(Content::new(
                    ComponentId(GROUP_HEADER_BASE + header_idx),
                    caption_text(group_title(group)),
                ));
                header_idx += 1;
            }
            let detail = row.unavailable.as_deref().unwrap_or(&row.detail);
            let mut text = row.title.clone();
            if !detail.is_empty() {
                text.push_str("   ·   ");
                text.push_str(detail)
            }
            let full_label = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let base = 520 + index as u64 * 4;
            let row_stack_id = ComponentId(base);
            let icon_id = ComponentId(base + 1);
            let text_id = ComponentId(base + 2);
            let mut row_children = Vec::with_capacity(2);
            if let Ok(icon) = IconContent::new(icon_name) {
                row_children.push(Content::new(icon_id, icon));
            }
            row_children.push(
                Content::new(text_id, TextContent::new(full_label.clone()))
                    .with_single_line_ellipsis(),
            );
            let custom = Content::new(
                row_stack_id,
                StackContent::horizontal(NavigationMetrics::current().icon_gap, row_children)
                    .with_flexible_child(text_id),
            );
            let mut button = Button::new(custom)
                .with_accessible_name(row.title.clone())
                .with_navigation_row();
            button.set_help(Some(text));
            button.set_variant(ButtonVariant::Quiet);
            button.set_selected(Some(index) == selected);
            button.set_selection_fill_only(true);
            button.set_disabled(row.unavailable.is_some());
            children
                .push(Content::new(ComponentId(FIRST + index as u64), button).preserving_focus());
        }
        if !status.is_empty() {
            children.push(Content::new(STATUS, secondary_text(status)));
        }
        if !rows.is_empty() {
            let hints = locale.text(
                "↑↓ Navigate · ↵ Insert · Tab Complete · Esc Close",
                "↑↓ 选择 · ↵ 插入 · Tab 补全 · Esc 关闭",
            );
            children.push(Content::new(HINTS, caption_text(hints)));
        }
        let results = ScrollContent::new(
            ScrollArea::default(),
            Content::new(LIST, StackContent::vertical(2., children)),
        )
        .fit_content_height()
        .with_initial_reveal(selected.map(|i| ComponentId(FIRST + i as u64)));
        host.insert(BODY, Content::new(RESULTS, results))
            .expect("mount shortcut rows");
    }
    pub fn search(host: &ContentHost) -> Option<&TextFieldContent> {
        host.get(SHORTCUT_SEARCH)?.component::<TextFieldContent>()
    }
    pub fn inline(host: &ContentHost) -> Option<ShortcutQuery> {
        let editor = host.get(COMPOSER_EDITOR_ID)?;
        let (a, c) = editor
            .component::<MarkdownEditorContent>()
            .map(MarkdownEditorContent::source_selection)
            .or_else(|| {
                editor
                    .component::<TextFieldContent>()
                    .map(|f| (f.input().anchor(), f.input().caret()))
            })?;
        ShortcutQuery::inline(ComposerSurface::editor_source(host)?, a, c)
    }
}
impl Component for ShortcutLayer {
    fn curve_subtree_capability(&self) -> CurveSubtreeCapability {
        CurveSubtreeCapability::Recursive
    }
    fn has_stable_hooks(&self) -> bool {
        true
    }
    fn supports_prepared_lifecycle(&self) -> bool {
        true
    }
    fn ignores_pointer_actions(&self) -> bool {
        true
    }
    fn host_reveal_passthrough(&self) -> bool {
        true
    }
    fn children(&self) -> &[Content] {
        &self.children
    }
    fn children_mut(&mut self) -> Option<&mut Vec<Content>> {
        Some(&mut self.children)
    }
    fn measure(&mut self, text: &mut dyn ButtonTextRenderer, available: Size) -> MeasuredChild {
        self.children[0].measure(text, available)
    }
    fn arrange(&mut self, text: &mut dyn ButtonTextRenderer, frame: Rect, clip: Rect) {
        self.children[0].arrange(text, frame, clip);
        let [main, panel] = self.children.as_mut_slice() else {
            return;
        };
        self.plus_frame = main
            .anchor_frame(crate::COMPOSER_ATTACH_BTN_ID)
            .unwrap_or_default();
        if let Some(card) = main.anchor_frame(crate::COMPOSER_CARD_ID) {
            FloatingSurface::arrange_above(
                panel,
                text,
                card,
                frame.intersection(&clip).unwrap_or_default(),
            );
        } else {
            panel.arrange(text, Rect::default(), clip);
        }
    }
    fn overlay_open(&self) -> bool {
        self.children.len() > 1
    }
    fn overlay_key_event(&mut self, key: &ContentKeyEvent) -> ContentResponse {
        let m = key.modifiers;
        if m.shift || m.alt || m.control || m.command {
            return ContentResponse::default();
        }
        if let Some(keycode) = key.key {
            return self.overlay_event(&ContentEvent::Key {
                key: keycode,
                down: key.down,
            });
        }
        ContentResponse::default()
    }
    fn overlay_event(&mut self, event: &ContentEvent) -> ContentResponse {
        if let ContentEvent::PointerDown(p) = event
            && !self.children[1].frame().contains(*p)
            && !self.plus_frame.contains(*p)
        {
            self.queued.set(Some(PaletteKey::Outside));
            return ContentResponse::default();
        }
        let ContentEvent::Key { key, down: true } = event else {
            return ContentResponse::default();
        };
        let action = match key {
            ControlKey::Up => PaletteKey::Up,
            ControlKey::Down => PaletteKey::Down,
            ControlKey::Escape => PaletteKey::Escape,
            ControlKey::Enter if self.has_selection || self.pending => PaletteKey::Accept,
            ControlKey::Tab { reverse: false } if self.has_selection || self.pending => {
                PaletteKey::Complete
            }
            _ => return ContentResponse::default(),
        };
        self.queued.set(Some(action));
        ContentResponse::consumed(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::COMPOSER_EDITOR_ID;
    use crate::test_support::render_host;
    use crate::ui_helpers::CONVERSATION_COLUMN_MAX_WIDTH;
    use tekes_agent_presentation::ShortcutResolution;
    use tekes_ui_controls::composition::TextFieldContent;

    fn sample_items() -> Vec<ShortcutDescriptor> {
        vec![
            ShortcutDescriptor {
                title: "/plan".to_owned(),
                detail: "Plan next steps".to_owned(),
                resolution: ShortcutResolution::Command {
                    name: "plan".to_owned(),
                    attachments: false,
                },
                unavailable: None,
            },
            ShortcutDescriptor {
                title: "rust-expert".to_owned(),
                detail: "Rust skill".to_owned(),
                resolution: ShortcutResolution::Skill {
                    name: "rust-expert".to_owned(),
                    id: "skill-1".to_owned(),
                },
                unavailable: None,
            },
            ShortcutDescriptor {
                title: "src/lib.rs".to_owned(),
                detail: "Rust source".to_owned(),
                resolution: ShortcutResolution::File {
                    path: "src/lib.rs".to_owned(),
                    directory: false,
                },
                unavailable: None,
            },
            ShortcutDescriptor {
                title: "Turn 1".to_owned(),
                detail: "Earlier prompt".to_owned(),
                resolution: ShortcutResolution::Turn {
                    id: "t1".to_owned(),
                    excerpt: "Earlier prompt".to_owned(),
                },
                unavailable: None,
            },
        ]
    }

    #[test]
    fn shortcut_layer_tracks_the_floating_card_and_scrolls_only_the_results() {
        let main = Content::new(
            ComponentId(9000),
            FloatingOverlayContent::new(
                Content::new(ComponentId(9001), TextContent::new("Transcript")),
                ComposerSurface::new().content_floating(),
                OverlayAnchor::BottomFill,
                Insets::ZERO,
            ),
        );
        let mut host = ContentHost::with_actions(ShortcutLayer::wrap(main)).unwrap();
        let mut items = sample_items();
        items.extend(sample_items());
        for plus in [true, false] {
            ShortcutLayer::open(&mut host, AgentLocale::En, plus);
            for (width, height, selection) in [(1200., 720., 0), (560., 300., 7), (560., 300., 0)] {
                ShortcutLayer::show(&mut host, &items, Some(selection), false, "");
                render_host(&mut host, width, height);
                let card = host.get(crate::COMPOSER_CARD_ID).unwrap().frame();
                let panel = host.get(SHORTCUT_PANEL).unwrap().frame();
                assert_eq!(panel.min_x(), card.min_x());
                assert_eq!(panel.max_x(), card.max_x());
                assert_eq!(panel.max_y() + FloatingSurface::anchor_gap(), card.min_y());
                assert!(panel.min_y() >= 0.);
                if width == 1200. {
                    assert_eq!(panel.size.width, CONVERSATION_COLUMN_MAX_WIDTH);
                    assert!(panel.min_y() > 50.);
                }
                let row = host.get(ComponentId(FIRST + selection as u64)).unwrap();
                assert_eq!(row.visible().unwrap().size.height, row.frame().size.height);
                if plus {
                    let search = host.get(SHORTCUT_SEARCH).unwrap();
                    assert_eq!(
                        search.visible().unwrap().size.height,
                        search.frame().size.height
                    );
                }
            }
            ShortcutLayer::close(&mut host, false);
        }
    }

    #[test]
    fn shortcut_layer_uses_floating_surface_row_selection_groups_and_hints() {
        let editor = TextFieldContent::multiline("Prompt", "");
        let main = Content::new(
            crate::COMPOSER_CARD_ID,
            StackContent::vertical(0.0, vec![Content::new(COMPOSER_EDITOR_ID, editor)]),
        );
        let mut host = ContentHost::with_actions(ShortcutLayer::wrap(main)).expect("shortcut host");
        assert!(host.focus(Some(COMPOSER_EDITOR_ID), true));

        let preedit = host.event(&ContentEvent::Preedit {
            text: "ni".to_owned(),
            selection: 2..2,
            replacement: None,
            clauses: Vec::new(),
        });
        assert!(preedit.consumed);
        assert!(
            host.get(COMPOSER_EDITOR_ID)
                .and_then(|c| c.component::<TextFieldContent>())
                .is_some_and(|tf| tf.input().marked().is_some())
        );

        let items = sample_items();
        ShortcutLayer::open(&mut host, AgentLocale::En, false);
        ShortcutLayer::show(&mut host, &items, Some(0), false, "");

        // Non-modal FloatingSurface preserves editor focus and IME preedit.
        assert_eq!(host.focused(), Some(COMPOSER_EDITOR_ID));
        assert!(
            host.get(COMPOSER_EDITOR_ID)
                .and_then(|c| c.component::<TextFieldContent>())
                .is_some_and(|tf| tf.input().marked().is_some()),
            "opening ShortcutLayer must not clear active IME preedit"
        );

        render_host(&mut host, 1200.0, 720.0);

        let surface = host
            .get(SHORTCUT_PANEL)
            .and_then(|c| c.component::<FloatingSurface>())
            .expect("SHORTCUT_PANEL mounts FloatingSurface");
        assert_eq!(surface.child().id(), BODY);

        // Selected item uses Quiet + row-selection (never Primary).
        let row0 = host
            .get(ComponentId(FIRST))
            .and_then(|c| c.component::<Button>())
            .expect("first shortcut row");
        assert_eq!(row0.variant(), ButtonVariant::Quiet);
        assert!(row0.is_selected());

        // Group headers and hint bar are mounted.
        let list = host
            .get(LIST)
            .and_then(|c| c.component::<StackContent>())
            .expect("shortcut list");
        let headers: Vec<String> = list
            .children()
            .iter()
            .filter(|c| c.id().0 >= GROUP_HEADER_BASE)
            .filter_map(|c| host.get(c.id())?.component::<TextContent>())
            .map(|t| t.text().to_owned())
            .collect();
        assert_eq!(headers, vec!["Actions", "Skills", "Files", "Recent Turns"]);
        let hints = host
            .get(HINTS)
            .and_then(|c| c.component::<TextContent>())
            .expect("keyboard hint bar should mount");
        assert!(hints.text().contains("Navigate"));
    }

    #[test]
    fn shortcut_layer_close_preserves_pointer_vs_keyboard_focus_modality() {
        let editor = TextFieldContent::multiline("Prompt", "");
        let main = Content::new(
            ComponentId(9000),
            StackContent::vertical(0.0, vec![Content::new(COMPOSER_EDITOR_ID, editor)]),
        );
        let mut host = ContentHost::with_actions(ShortcutLayer::wrap(main)).expect("shortcut host");
        host.set_window_active(true);

        // Pointer flow: clicking search field sets Pointer modality -> close preserves false!
        ShortcutLayer::open(&mut host, AgentLocale::En, true);
        assert!(
            host.get(SHORTCUT_SEARCH)
                .and_then(|c| c.component::<TextFieldContent>())
                .is_some_and(TextFieldContent::delegates_focus_ring)
        );
        assert!(host.focus(Some(SHORTCUT_SEARCH), false));
        assert_eq!(host.focused(), Some(SHORTCUT_SEARCH));
        assert!(!host.focus_visible_for_modality());
        ShortcutLayer::close(&mut host, true);
        assert_eq!(host.focused(), Some(COMPOSER_EDITOR_ID));
        assert!(
            !host.focus_visible_for_modality(),
            "closing shortcut overlay after pointer interaction must not force keyboard focus ring"
        );

        // Keyboard flow: keyboard focus on search field -> Esc close preserves true!
        ShortcutLayer::open(&mut host, AgentLocale::En, true);
        assert!(host.focus(Some(SHORTCUT_SEARCH), true));
        assert_eq!(host.focused(), Some(SHORTCUT_SEARCH));
        assert!(host.focus_visible_for_modality());
        ShortcutLayer::close(&mut host, true);
        assert_eq!(host.focused(), Some(COMPOSER_EDITOR_ID));
        assert!(
            host.focus_visible_for_modality(),
            "closing shortcut overlay after keyboard navigation preserves focus ring"
        );
    }
}
