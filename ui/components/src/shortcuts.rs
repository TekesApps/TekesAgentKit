//! Non-modal sibling overlay. The original editor retains native text ownership.
//! A scoped Popover would move focus away from the inline editor.
use crate::{
    AgentLocale, COMPOSER_EDITOR_ID, ComposerSurface,
    ui_helpers::{card_panel, secondary_text},
};
use std::cell::Cell;
use tekes_agent_presentation::{ShortcutDescriptor, ShortcutQuery};
use tekes_ui_controls::{
    ButtonTextRenderer, ButtonVariant, ControlKey,
    composition::*,
    layout::{Insets, MeasuredChild},
};
use tekes_ui_scene::{Rect, Size};
use tekes_ui_tokens::proposal::layout::MainAxisDistribution;

pub const SHORTCUT_LAYER: ComponentId = ComponentId(435);
pub const SHORTCUT_PANEL: ComponentId = ComponentId(436);
pub const SHORTCUT_SEARCH: ComponentId = ComponentId(437);
const BODY: ComponentId = ComponentId(438);
const LIST: ComponentId = ComponentId(439);
const STATUS: ComponentId = ComponentId(440);
const FIRST: u64 = 441;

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
                has_selection: false,
                pending: false,
                plus_frame: Rect::default(),
            },
        )
    }
    pub fn open(host: &mut ContentHost, locale: AgentLocale, plus: bool) {
        let mut body = vec![];
        if plus {
            let title = locale.text(
                "Search commands, skills and references",
                "搜索命令、技能和引用",
            );
            let mut field = TextFieldContent::new(title, "");
            field.set_placeholder(Some(title.to_owned()));
            body.push(Content::new(SHORTCUT_SEARCH, field));
        }
        let card = card_panel(
            SHORTCUT_PANEL,
            Content::new(BODY, StackContent::vertical(4., body)),
            Insets::new(8., 8., 8., 8.),
        );
        host.insert(SHORTCUT_LAYER, card)
            .expect("shortcut layer mounted");
    }
    pub fn close(host: &mut ContentHost, restore_editor: bool) {
        if host.get(SHORTCUT_PANEL).is_some() {
            // Removing the focused search field first would clear focus and
            // invalidate the arranged geometry needed to reveal the editor.
            if restore_editor && host.focused() != Some(COMPOSER_EDITOR_ID) {
                host.focus(Some(COMPOSER_EDITOR_ID), true);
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
        let plus_frame = host
            .get(crate::COMPOSER_ATTACH_BTN_ID)
            .map(Content::frame)
            .unwrap_or_default();
        let layer = Self::get(host).expect("mounted shortcut layer");
        layer.plus_frame = plus_frame;
        layer.has_selection = selected.is_some();
        layer.pending = pending;
        if host.get(LIST).is_some() {
            host.remove(LIST).expect("mounted shortcuts");
        }
        let mut children = vec![];
        for (index, row) in rows.iter().take(8).enumerate() {
            let detail = row.unavailable.as_deref().unwrap_or(&row.detail);
            let mut text = row.title.clone();
            if !detail.is_empty() {
                text.push_str("   ·   ");
                text.push_str(detail)
            }
            let mut label = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if let Some((cut, _)) = label.char_indices().nth(96) {
                let prefix = &label[..cut];
                let boundary = prefix
                    .rfind(". ")
                    .map(|i| i + 1)
                    .or_else(|| prefix.rfind(' ').filter(|&i| i > cut / 2))
                    .unwrap_or(cut);
                label.truncate(boundary);
                if !label.ends_with('.') {
                    label.push('…');
                }
            }
            let mut button = Button::new(label)
                .with_accessible_name(row.title.clone())
                .with_content_alignment(MainAxisDistribution::Start);
            if button.label() != text {
                button.set_help(Some(text));
            }
            button.set_variant(if Some(index) == selected {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Panel
            });
            button.set_transparent_chrome(Some(index) != selected);
            button.set_disabled(row.unavailable.is_some());
            children
                .push(Content::new(ComponentId(FIRST + index as u64), button).preserving_focus());
        }
        if !status.is_empty() {
            children.push(Content::new(STATUS, secondary_text(status)));
        }
        host.insert(
            BODY,
            Content::new(LIST, StackContent::vertical(2., children)),
        )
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
        let bottom = self.children[0]
            .component::<StackContent>()
            .and_then(|stack| stack.children().last())
            .map(|c| c.frame().min_y())
            .unwrap_or(frame.max_y());
        if let Some(panel) = self.children.get_mut(1) {
            let width = (frame.size.width - 16.).clamp(0., 560.);
            let size = panel
                .measure(text, Size::new(width, frame.size.height))
                .size;
            let rect = Rect::new(
                frame.min_x() + (frame.size.width - width) / 2.,
                (bottom - size.height - 6.).max(frame.min_y()),
                width,
                size.height,
            );
            panel.arrange(text, rect, clip);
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
