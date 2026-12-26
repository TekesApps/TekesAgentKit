//! Ephemeral `SideChatSurface` with `PaneAccess` gating, isolated `TextFieldContent` draft/IME
//! state, non-destructive Collapse vs confirmed Discard branch control, and EN/ZH localization.

use crate::AgentLocale;
use crate::ResponsiveWidthMode;
use crate::ids::*;
use crate::transcript::format_transcript_body;
use crate::ui_helpers::{caption_text, card_panel, heading_text, plain_icon, secondary_text};
use tekes_agent_presentation::{RunSnapshot, draft_has_submittable_content};
use tekes_ui_controls::{
    ButtonFramePolicy, ButtonVariant, DraftRevision, ExternalSelection, ExternalUndo, ScrollArea,
    TextSurfacePresentation,
    composition::{
        Button, Component, ComponentId, Content, ContentActionKind, ContentActionRecord,
        ContentHost, RichContent, RichDocument, ScrollContent, StackContent, TextContent,
        TextFieldContent, TextSubmitPolicy, TextViewport,
    },
    layout::Insets,
};
use tekes_ui_tokens::{Spacing, proposal::layout::MainAxisDistribution};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SideChatSurfaceAccess {
    Available,
    Creating,
    Closing,
    Unsupported,
    Disconnected,
    Unknown(String),
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SideChatIntent {
    CreateBranch,
    CloseDiscard,
    EditDraft(String),
    SendPrompt,
}

#[derive(Debug)]
pub struct SideChatSurface {
    locale: AgentLocale,
    collapsed: bool,
    confirm_discard_open: bool,
    discard_in_flight: bool,
    last_can_edit: bool,
    last_can_discard: bool,
    last_can_send: bool,
    last_draft_non_text: bool,
    last_has_active_content: bool,
    last_header: String,
    last_access: String,
    last_error: String,
    last_body: String,
    last_confirm_sig: String,
    last_collapsed_sig: String,
    rich_rev: u64,
    draft_rev: u64,
    last_draft_synced: String,
    active_session_id: Option<String>,
}

impl Default for SideChatSurface {
    fn default() -> Self {
        Self::new()
    }
}

impl SideChatSurface {
    pub fn new() -> Self {
        Self::with_locale(AgentLocale::En)
    }

    pub fn with_locale(locale: AgentLocale) -> Self {
        Self {
            locale,
            collapsed: false,
            confirm_discard_open: false,
            discard_in_flight: false,
            last_can_edit: false,
            last_can_discard: false,
            last_can_send: false,
            last_draft_non_text: false,
            last_has_active_content: false,
            last_header: String::new(),
            last_access: String::new(),
            last_error: String::new(),
            last_body: String::new(),
            last_confirm_sig: String::new(),
            last_collapsed_sig: String::new(),
            rich_rev: 0,
            draft_rev: 0,
            last_draft_synced: String::new(),
            active_session_id: None,
        }
    }

    pub fn set_locale(&mut self, locale: AgentLocale) {
        self.locale = locale;
    }

    pub fn is_collapsed(&self) -> bool {
        self.collapsed
    }

    pub fn is_confirm_discard_open(&self) -> bool {
        self.confirm_discard_open
    }

    pub fn reset_transient_state(&mut self) {
        self.confirm_discard_open = false;
        self.discard_in_flight = false;
        self.last_can_edit = false;
        self.last_can_discard = false;
        self.last_can_send = false;
        self.last_draft_non_text = false;
        self.last_has_active_content = false;
    }

    pub fn build_content() -> Content {
        Self::build_content_with_locale(AgentLocale::En)
    }

    fn build_expanded_body(
        locale: AgentLocale,
        initial_md: &str,
        draft_text: &str,
    ) -> Vec<Content> {
        let rich = Content::new(
            SIDECHAT_RICH_ID,
            RichContent::new(
                "sidechat-doc",
                1,
                RichDocument::from_styled_markdown(initial_md),
            )
            .expect("valid sidechat RichContent")
            .with_markdown_preferences(),
        );
        let scroll = Content::new(
            SIDECHAT_SCROLL_ID,
            ScrollContent::new(ScrollArea::default(), rich),
        );

        let mut field =
            TextFieldContent::new(locale.text("SideChat input", "侧边对话输入"), draft_text)
                .with_delegate_focus_ring(true);
        field.set_surface_presentation(TextSurfacePresentation::Content);
        field.show_metadata = false;
        field.viewport = TextViewport::Grow {
            min: 28.0,
            max: 140.0,
        };
        field.submit_policy = TextSubmitPolicy::CommandEnter;
        field.set_placeholder(Some(
            locale
                .text("Ask a side question…", "输入侧边问题…")
                .to_owned(),
        ));
        let editor = Content::new(SIDECHAT_EDITOR_ID, field);

        let send_label = locale.text("Send SideChat prompt", "发送侧边对话消息");
        let mut send_btn = Button::new(plain_icon(SIDECHAT_SEND_ICON_ID, "tekes-send"))
            .with_accessible_name(send_label)
            .with_help(send_label);
        send_btn.set_variant(ButtonVariant::Primary);
        send_btn.set_toolbar_icon_slot(true);
        send_btn.set_frame_policy(ButtonFramePolicy::Exact);
        send_btn.set_disabled(true);
        let send = Content::new(SIDECHAT_SEND_BTN_ID, send_btn);

        let composer_row = Content::new(
            SIDECHAT_COMPOSER_ROW_ID,
            StackContent::horizontal(Spacing::Tight.value(), vec![editor, send])
                .with_flexible_child(SIDECHAT_EDITOR_ID),
        );
        let composer_panel = card_panel(
            SIDECHAT_COMPOSER_PANEL_ID,
            composer_row,
            Insets::new(6.0, 10.0, 6.0, 10.0),
        );
        vec![scroll, composer_panel]
    }

    pub fn build_content_with_locale(locale: AgentLocale) -> Content {
        let header = Content::new(
            SIDECHAT_HEADER_ID,
            heading_text(locale.text("SideChat", "侧边对话")),
        );
        let access_badge = Content::new(
            SIDECHAT_ACCESS_BADGE_ID,
            caption_text(locale.text("Available", "可用")),
        );
        let error = Content::new(SIDECHAT_ERROR_ID, secondary_text(""));

        let mut create_btn = Button::new(locale.text("New SideChat", "新建侧边对话"));
        create_btn.set_variant(ButtonVariant::Secondary);
        let create = Content::new(SIDECHAT_CREATE_BTN_ID, create_btn);

        let mut collapse_btn = Button::new(locale.text("Collapse", "收起"));
        collapse_btn.set_variant(ButtonVariant::Quiet);
        let collapse = Content::new(SIDECHAT_COLLAPSE_BTN_ID, collapse_btn);

        let mut close_btn = Button::new(locale.text("Discard branch", "丢弃分支"));
        close_btn.set_variant(ButtonVariant::Quiet);
        close_btn.set_disabled(true);
        let close = Content::new(SIDECHAT_CLOSE_BTN_ID, close_btn);

        let actions = Content::new(
            SIDECHAT_ACTIONS_ROW_ID,
            StackContent::horizontal(
                Spacing::Tight.value(),
                vec![access_badge, create, collapse, close],
            ),
        );

        let header_row = StackContent::horizontal(Spacing::Tight.value(), vec![header, actions])
            .with_flexible_child(SIDECHAT_HEADER_ID)
            .into_content_with_distribution(
                SIDECHAT_HEADER_ROW_ID,
                MainAxisDistribution::SpaceBetween,
            );

        let confirm_slot = Content::new(
            SIDECHAT_CONFIRM_SLOT_ID,
            StackContent::vertical(Spacing::Tight.value(), Vec::new()),
        );

        let welcome = locale.text(
            "Start a **SideChat** branch to discuss an aside without touching the main run.",
            "新建一个**侧边对话**分支，在不影响主对话的情况下讨论旁支问题。",
        );
        let body_slot = Content::new(
            SIDECHAT_BODY_SLOT_ID,
            StackContent::vertical(
                Spacing::Regular.value(),
                Self::build_expanded_body(locale, welcome, ""),
            )
            .with_flexible_child(SIDECHAT_SCROLL_ID),
        );

        Content::new(
            SIDECHAT_ROOT_ID,
            StackContent::vertical(
                Spacing::Regular.value(),
                vec![header_row, error, confirm_slot, body_slot],
            )
            .with_flexible_child(SIDECHAT_BODY_SLOT_ID),
        )
        .with_surface("canvas")
        .expect("valid canvas surface")
    }

    pub fn editor_composing(&self, host: &ContentHost) -> bool {
        host.get(SIDECHAT_EDITOR_ID)
            .and_then(|n| n.component::<TextFieldContent>())
            .is_some_and(|f| f.composing())
    }

    fn apply_draft_to_editor(&mut self, host: &mut ContentHost, identity: &str, text: &str) {
        if let Some(node) = host.get_mut(SIDECHAT_EDITOR_ID)
            && let Some(field) = node.component_mut::<TextFieldContent>()
            && !field.composing()
            && field.text() != text
        {
            let baseline = field.input().external_baseline();
            self.draft_rev = self.draft_rev.saturating_add(1).max(1);
            let _ = field.apply_external_value(
                &baseline,
                &DraftRevision {
                    identity: identity.to_owned(),
                    version: self.draft_rev,
                    payload: text.to_owned(),
                },
                ExternalSelection::Preserve,
                ExternalUndo::Transaction,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sync(
        &mut self,
        host: &mut ContentHost,
        title: Option<&str>,
        session_id: Option<&str>,
        access: &SideChatSurfaceAccess,
        run_snapshot: Option<&RunSnapshot>,
        error: Option<&str>,
        _mode: ResponsiveWidthMode,
    ) {
        let locale = self.locale;
        let new_sid = session_id.map(str::to_owned);
        let session_switched = self.active_session_id != new_sid;
        self.active_session_id = new_sid;

        let available = matches!(access, SideChatSurfaceAccess::Available);
        if session_switched || !available {
            self.confirm_discard_open = false;
        }
        if session_switched || (!matches!(access, SideChatSurfaceAccess::Closing) && !available) {
            self.discard_in_flight = false;
        }

        let header_text = match title {
            Some(t) if !t.trim().is_empty() => t.to_owned(),
            _ => locale.text("SideChat", "侧边对话").to_owned(),
        };
        if self.last_header != header_text {
            self.last_header = header_text.clone();
            if let Some(node) = host.get_mut(SIDECHAT_HEADER_ID)
                && let Some(txt) = node.component_mut::<TextContent>()
            {
                txt.set_text(header_text);
            }
        }

        let access_label = match access {
            SideChatSurfaceAccess::Available => locale.text("Available", "可用"),
            SideChatSurfaceAccess::Creating => locale.text("Creating", "创建中"),
            SideChatSurfaceAccess::Closing => locale.text("Closing", "关闭中"),
            SideChatSurfaceAccess::Unsupported => locale.text("Unsupported", "不支持"),
            SideChatSurfaceAccess::Disconnected => locale.text("Disconnected", "未连接"),
            SideChatSurfaceAccess::Unknown(_) => locale.text("Unknown", "状态未知"),
            SideChatSurfaceAccess::Closed => locale.text("Closed", "已关闭"),
        };
        if self.last_access != access_label {
            self.last_access = access_label.to_owned();
            if let Some(node) = host.get_mut(SIDECHAT_ACCESS_BADGE_ID)
                && let Some(txt) = node.component_mut::<TextContent>()
            {
                txt.set_text(access_label);
            }
        }

        let err_str = match access {
            SideChatSurfaceAccess::Unknown(reason) => error.unwrap_or(reason.as_str()).to_owned(),
            _ => error.unwrap_or("").to_owned(),
        };
        if self.last_error != err_str {
            self.last_error = err_str.clone();
            if let Some(node) = host.get_mut(SIDECHAT_ERROR_ID)
                && let Some(txt) = node.component_mut::<TextContent>()
            {
                txt.set_text(err_str);
            }
        }

        let md = match (run_snapshot, access) {
            (Some(snap), _) => format_transcript_body(snap),
            (None, SideChatSurfaceAccess::Closed) => locale
                .text(
                    "SideChat closed and discarded from the runtime; main run unaffected.",
                    "侧边对话已关闭并从运行时丢弃；主对话不受影响。",
                )
                .to_owned(),
            (None, SideChatSurfaceAccess::Unsupported) => locale
                .text(
                    "SideChat is unsupported by the active harness.",
                    "当前智能体后端不支持侧边对话。",
                )
                .to_owned(),
            (None, SideChatSurfaceAccess::Disconnected) => locale
                .text(
                    "Connection unavailable; SideChat disabled.",
                    "连接不可用，侧边对话已禁用。",
                )
                .to_owned(),
            (None, _) => locale
                .text(
                    "Start a **SideChat** branch to discuss an aside without touching the main run.",
                    "新建一个**侧边对话**分支，在不影响主对话的情况下讨论旁支问题。",
                )
                .to_owned(),
        };

        let collapsed_sig = format!("{}|{:?}", self.collapsed, locale);
        let body_rebuilt = collapsed_sig != self.last_collapsed_sig;
        if body_rebuilt {
            self.last_collapsed_sig = collapsed_sig;
            if self.collapsed {
                let mut expand_btn = Button::new(locale.text("Expand", "展开"));
                expand_btn.set_variant(ButtonVariant::Secondary);
                let panel = card_panel(
                    SIDECHAT_COLLAPSED_PANEL_ID,
                    Content::new(
                        SIDECHAT_COLLAPSED_TEXT_ID,
                        StackContent::horizontal(
                            Spacing::Tight.value(),
                            vec![
                                Content::new(SIDECHAT_COLLAPSED_EXPAND_BTN_ID, expand_btn),
                                Content::new(
                                    ComponentId(1728),
                                    secondary_text(locale.text(
                                        "SideChat collapsed — branch and draft kept.",
                                        "侧边对话已收起，当前分支与草稿已保留。",
                                    )),
                                ),
                            ],
                        ),
                    ),
                    Insets::new(8.0, 10.0, 8.0, 10.0),
                );
                replace_stack_children(host, SIDECHAT_BODY_SLOT_ID, vec![panel]);
                if let Some(stack) = host
                    .get_mut(SIDECHAT_BODY_SLOT_ID)
                    .and_then(|c| c.component_mut::<StackContent>())
                {
                    stack.set_flexible_child(None);
                }
            } else {
                let draft_to_restore = run_snapshot
                    .map(|s| s.draft.text.as_str())
                    .unwrap_or(self.last_draft_synced.as_str());
                replace_stack_children(
                    host,
                    SIDECHAT_BODY_SLOT_ID,
                    Self::build_expanded_body(locale, &md, draft_to_restore),
                );
                if let Some(stack) = host
                    .get_mut(SIDECHAT_BODY_SLOT_ID)
                    .and_then(|c| c.component_mut::<StackContent>())
                {
                    stack.set_flexible_child(Some(SIDECHAT_SCROLL_ID));
                }
                self.last_body = md.clone();
                self.rich_rev = self.rich_rev.saturating_add(1).max(1);
            }
        }

        if !self.collapsed && self.last_body != md {
            let next_rev = self.rich_rev.saturating_add(1).max(2);
            if let Some(node) = host.get_mut(SIDECHAT_RICH_ID)
                && let Some(rich) = node.component_mut::<RichContent>()
            {
                let expected = rich.version();
                if rich
                    .update(&expected, next_rev, RichDocument::from_styled_markdown(&md))
                    .is_ok()
                {
                    self.rich_rev = next_rev;
                    self.last_body = md;
                }
            }
        }

        if !self.collapsed {
            if let Some(snap) = run_snapshot {
                let target_draft = snap.draft.text.clone();
                if !self.editor_composing(host)
                    && (session_switched || body_rebuilt || self.last_draft_synced != target_draft)
                {
                    self.last_draft_synced = target_draft.clone();
                    let ident = session_id.unwrap_or("sidechat");
                    self.apply_draft_to_editor(host, ident, &target_draft);
                }
            } else if session_switched && !self.editor_composing(host) {
                self.last_draft_synced.clear();
                self.apply_draft_to_editor(host, "closed", "");
            }
        } else if let Some(snap) = run_snapshot
            && (session_switched || self.last_draft_synced != snap.draft.text)
        {
            self.last_draft_synced = snap.draft.text.clone();
        } else if run_snapshot.is_none() && session_switched {
            self.last_draft_synced.clear();
        }

        let has_chat = session_id.is_some();
        let can_edit = has_chat && available && !self.collapsed;
        let can_discard = has_chat && available;
        let composing = self.editor_composing(host);
        let allow_input = can_edit || composing;
        if let Some(node) = host.get_mut(SIDECHAT_EDITOR_ID)
            && let Some(field) = node.component_mut::<TextFieldContent>()
        {
            field.set_availability(!allow_input, !allow_input);
            field.set_placeholder(Some(
                if !has_chat {
                    locale.text("Create a SideChat branch first…", "请先新建侧边对话分支…")
                } else {
                    locale.text("Ask a side question…", "输入侧边问题…")
                }
                .to_owned(),
            ));
        }

        let effective_text = if can_edit {
            host.get(SIDECHAT_EDITOR_ID)
                .and_then(|n| n.component::<TextFieldContent>())
                .map(|f| f.text())
                .unwrap_or_else(|| run_snapshot.map(|s| s.draft.text.as_str()).unwrap_or(""))
        } else if has_chat {
            run_snapshot.map(|s| s.draft.text.as_str()).unwrap_or("")
        } else {
            ""
        };
        let (artifacts, annotations) = run_snapshot
            .map(|s| (s.draft.artifacts.as_slice(), s.draft.annotations.as_slice()))
            .unwrap_or((&[], &[]));
        let has_submittable = draft_has_submittable_content(effective_text, artifacts, annotations);
        let can_send = can_edit && !composing && has_submittable && !self.confirm_discard_open;
        let can_create = !has_chat
            && matches!(
                access,
                SideChatSurfaceAccess::Available | SideChatSurfaceAccess::Closed
            );
        let has_active_content = has_chat
            && (has_submittable
                || run_snapshot.is_some_and(|s| {
                    !s.transcript.turns.is_empty()
                        || !s.transcript.items.is_empty()
                        || !s.submissions.is_empty()
                        || s.run.as_ref().is_some_and(|r| r.can_cancel)
                }));
        self.last_can_edit = can_edit;
        self.last_can_discard = can_discard;
        self.last_can_send = can_send;
        self.last_draft_non_text = !artifacts.is_empty() || !annotations.is_empty();
        self.last_has_active_content = has_active_content;

        if let Some(node) = host.get_mut(SIDECHAT_CREATE_BTN_ID)
            && let Some(btn) = node.component_mut::<Button>()
        {
            let lbl = locale.text("New SideChat", "新建侧边对话");
            if btn.label() != lbl {
                btn.set_label(lbl);
            }
            btn.set_disabled(!can_create);
        }
        if let Some(node) = host.get_mut(SIDECHAT_COLLAPSE_BTN_ID)
            && let Some(btn) = node.component_mut::<Button>()
        {
            let lbl = if self.collapsed {
                locale.text("Expand", "展开")
            } else {
                locale.text("Collapse", "收起")
            };
            if btn.label() != lbl {
                btn.set_label(lbl);
            }
            btn.set_disabled(composing);
        }
        if let Some(node) = host.get_mut(SIDECHAT_CLOSE_BTN_ID)
            && let Some(btn) = node.component_mut::<Button>()
        {
            let lbl = locale.text("Discard branch", "丢弃分支");
            if btn.label() != lbl {
                btn.set_label(lbl);
            }
            btn.set_disabled(!can_discard || self.discard_in_flight || composing);
        }
        if let Some(node) = host.get_mut(SIDECHAT_SEND_BTN_ID)
            && let Some(btn) = node.component_mut::<Button>()
        {
            let send_label = locale.text("Send SideChat prompt", "发送侧边对话消息");
            btn.set_accessible_name(Some(send_label.to_owned()));
            btn.set_help(Some(send_label.to_owned()));
            btn.set_disabled(!can_send);
        }

        let show_confirm =
            self.confirm_discard_open && has_chat && available && !self.discard_in_flight;
        let confirm_sig = format!("{show_confirm}|{locale:?}");
        if confirm_sig != self.last_confirm_sig {
            self.last_confirm_sig = confirm_sig;
            if show_confirm {
                let mut discard_btn = Button::new(locale.text("Confirm discard", "确认丢弃"));
                discard_btn.set_variant(ButtonVariant::DestructiveSolid);
                let mut cancel_btn = Button::new(locale.text("Cancel", "取消"));
                cancel_btn.set_variant(ButtonVariant::Secondary);
                let panel = card_panel(
                    SIDECHAT_CONFIRM_PANEL_ID,
                    Content::new(
                        SIDECHAT_CONFIRM_STACK_ID,
                        StackContent::vertical(
                            Spacing::Tight.value(),
                            vec![
                                Content::new(
                                    SIDECHAT_CONFIRM_TEXT_ID,
                                    secondary_text(locale.text(
                                        "Discard this SideChat branch and its draft? The main thread will not be affected.",
                                        "确认丢弃此侧边对话分支及草稿？主对话不会受影响。",
                                    )),
                                ),
                                Content::new(
                                    SIDECHAT_CONFIRM_ACTIONS_ROW_ID,
                                    StackContent::horizontal(
                                        Spacing::Tight.value(),
                                        vec![
                                            Content::new(
                                                SIDECHAT_CONFIRM_DISCARD_BTN_ID,
                                                discard_btn,
                                            ),
                                            Content::new(
                                                SIDECHAT_CONFIRM_CANCEL_BTN_ID,
                                                cancel_btn,
                                            ),
                                        ],
                                    ),
                                ),
                            ],
                        ),
                    ),
                    Insets::new(8.0, 10.0, 8.0, 10.0),
                );
                replace_stack_children(host, SIDECHAT_CONFIRM_SLOT_ID, vec![panel]);
            } else {
                replace_stack_children(host, SIDECHAT_CONFIRM_SLOT_ID, Vec::new());
            }
        }
    }

    pub fn handle_actions(
        &mut self,
        host: &ContentHost,
        records: &[ContentActionRecord],
    ) -> Vec<SideChatIntent> {
        let mut intents = Vec::new();
        let composing = self.editor_composing(host);

        // Step A: always commit editor text changes BEFORE any SendPrompt in the same batch.
        if !composing
            && self.last_can_edit
            && let Some(text) = host
                .get(SIDECHAT_EDITOR_ID)
                .and_then(|n| n.component::<TextFieldContent>())
                .map(|f| f.text().to_owned())
            && text != self.last_draft_synced
        {
            self.last_draft_synced = text.clone();
            intents.push(SideChatIntent::EditDraft(text));
        }

        let has_content_now = self.last_draft_non_text
            || draft_has_submittable_content(&self.last_draft_synced, &[], &[]);
        let can_send_now =
            self.last_can_edit && !composing && !self.confirm_discard_open && has_content_now;

        // Step B: process button/submit actions after draft edit intent.
        for rec in records {
            let target = rec.action.target;
            if matches!(rec.action.kind, ContentActionKind::Submit) && target == SIDECHAT_EDITOR_ID
            {
                if can_send_now {
                    intents.push(SideChatIntent::SendPrompt);
                }
                continue;
            }
            if !matches!(rec.action.kind, ContentActionKind::Activate) {
                continue;
            }
            if target == SIDECHAT_CREATE_BTN_ID {
                self.confirm_discard_open = false;
                self.collapsed = false;
                intents.push(SideChatIntent::CreateBranch);
            } else if target == SIDECHAT_COLLAPSE_BTN_ID
                || target == SIDECHAT_COLLAPSED_EXPAND_BTN_ID
            {
                if composing {
                    continue;
                }
                self.collapsed = !self.collapsed;
                self.confirm_discard_open = false;
            } else if target == SIDECHAT_CLOSE_BTN_ID {
                if composing || self.discard_in_flight || !self.last_can_discard {
                    continue;
                }
                if self.last_has_active_content || has_content_now {
                    self.confirm_discard_open = true;
                } else {
                    self.discard_in_flight = true;
                    intents.push(SideChatIntent::CloseDiscard);
                }
            } else if target == SIDECHAT_CONFIRM_CANCEL_BTN_ID {
                self.confirm_discard_open = false;
            } else if target == SIDECHAT_CONFIRM_DISCARD_BTN_ID {
                if !composing
                    && !self.discard_in_flight
                    && self.confirm_discard_open
                    && self.last_can_discard
                {
                    self.confirm_discard_open = false;
                    self.discard_in_flight = true;
                    intents.push(SideChatIntent::CloseDiscard);
                }
            } else if target == SIDECHAT_SEND_BTN_ID && can_send_now {
                intents.push(SideChatIntent::SendPrompt);
            }
        }
        intents
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::base_snapshot;
    use tekes_ui_controls::composition::{ContentAction, ContentActionSource, ContentEvent};

    fn act(
        host: &ContentHost,
        target: ComponentId,
        kind: ContentActionKind,
    ) -> ContentActionRecord {
        ContentActionRecord {
            action: ContentAction {
                target,
                kind,
                source: ContentActionSource::Pointer,
            },
            mount: host.get(target).unwrap().mount_identity(),
            payload: None,
        }
    }

    #[test]
    fn issue_182_collapse_discard_confirm_order_and_locale() {
        // 1. EN defaults contain no hardcoded Chinese labels.
        let mut surface = SideChatSurface::with_locale(AgentLocale::En);
        let mut host =
            ContentHost::new(SideChatSurface::build_content_with_locale(AgentLocale::En)).unwrap();
        surface.sync(
            &mut host,
            None,
            None,
            &SideChatSurfaceAccess::Available,
            None,
            None,
            ResponsiveWidthMode::Expanded,
        );
        let editor_no_branch = host
            .get(SIDECHAT_EDITOR_ID)
            .unwrap()
            .component::<TextFieldContent>()
            .unwrap();
        assert!(editor_no_branch.is_read_only());
        assert_eq!(
            host.get(SIDECHAT_CLOSE_BTN_ID)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .label(),
            "Discard branch"
        );
        assert_eq!(
            host.get(SIDECHAT_COLLAPSE_BTN_ID)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .label(),
            "Collapse"
        );

        // 2. Active branch with draft: blank send disabled, edit+send batch emits EditDraft FIRST.
        let mut snap = base_snapshot();
        snap.draft.text.clear();
        surface.sync(
            &mut host,
            Some("Side branch"),
            Some("sc-1"),
            &SideChatSurfaceAccess::Available,
            Some(&snap),
            None,
            ResponsiveWidthMode::Expanded,
        );
        assert!(
            host.get(SIDECHAT_SEND_BTN_ID)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .is_disabled()
        );

        // Type final character into editor and click Send in the SAME handle_actions batch.
        {
            let field = host
                .get_mut(SIDECHAT_EDITOR_ID)
                .unwrap()
                .component_mut::<TextFieldContent>()
                .unwrap();
            let _ = field.insert_text("hello!", None);
        }
        let batch = surface.handle_actions(
            &host,
            &[act(
                &host,
                SIDECHAT_SEND_BTN_ID,
                ContentActionKind::Activate,
            )],
        );
        assert_eq!(
            batch,
            vec![
                SideChatIntent::EditDraft("hello!".to_owned()),
                SideChatIntent::SendPrompt,
            ],
            "EditDraft must precede SendPrompt in same batch"
        );

        // 3. Collapse hides body without discarding; Expand restores draft!
        let _ = surface.handle_actions(
            &host,
            &[act(
                &host,
                SIDECHAT_COLLAPSE_BTN_ID,
                ContentActionKind::Activate,
            )],
        );
        assert!(surface.is_collapsed());
        snap.draft.text = "hello!".to_owned();
        surface.sync(
            &mut host,
            Some("Side branch"),
            Some("sc-1"),
            &SideChatSurfaceAccess::Available,
            Some(&snap),
            None,
            ResponsiveWidthMode::Expanded,
        );
        assert!(host.get(SIDECHAT_COLLAPSED_PANEL_ID).is_some());
        let _ = surface.handle_actions(
            &host,
            &[act(
                &host,
                SIDECHAT_COLLAPSED_EXPAND_BTN_ID,
                ContentActionKind::Activate,
            )],
        );
        surface.sync(
            &mut host,
            Some("Side branch"),
            Some("sc-1"),
            &SideChatSurfaceAccess::Available,
            Some(&snap),
            None,
            ResponsiveWidthMode::Expanded,
        );
        assert_eq!(
            host.get(SIDECHAT_EDITOR_ID)
                .unwrap()
                .component::<TextFieldContent>()
                .unwrap()
                .text(),
            "hello!"
        );

        // 4. Discard with active draft opens confirmation; Cancel keeps branch; Confirm emits once.
        let intents = surface.handle_actions(
            &host,
            &[act(
                &host,
                SIDECHAT_CLOSE_BTN_ID,
                ContentActionKind::Activate,
            )],
        );
        assert!(intents.is_empty());
        assert!(surface.is_confirm_discard_open());
        surface.sync(
            &mut host,
            Some("Side branch"),
            Some("sc-1"),
            &SideChatSurfaceAccess::Available,
            Some(&snap),
            None,
            ResponsiveWidthMode::Expanded,
        );
        assert!(host.get(SIDECHAT_CONFIRM_PANEL_ID).is_some());

        // Cancel preserves branch.
        let cancel_intents = surface.handle_actions(
            &host,
            &[act(
                &host,
                SIDECHAT_CONFIRM_CANCEL_BTN_ID,
                ContentActionKind::Activate,
            )],
        );
        assert!(cancel_intents.is_empty());
        assert!(!surface.is_confirm_discard_open());

        // Open confirm again, confirm discard, verify repeated click is suppressed.
        let _ = surface.handle_actions(
            &host,
            &[act(
                &host,
                SIDECHAT_CLOSE_BTN_ID,
                ContentActionKind::Activate,
            )],
        );
        surface.sync(
            &mut host,
            Some("Side branch"),
            Some("sc-1"),
            &SideChatSurfaceAccess::Available,
            Some(&snap),
            None,
            ResponsiveWidthMode::Expanded,
        );
        let confirm_act = act(
            &host,
            SIDECHAT_CONFIRM_DISCARD_BTN_ID,
            ContentActionKind::Activate,
        );
        let d1 = surface.handle_actions(&host, &[confirm_act.clone(), confirm_act]);
        assert_eq!(d1, vec![SideChatIntent::CloseDiscard]);

        // 5. Disconnect cancels pending confirmation cleanly.
        surface.reset_transient_state();
        surface.sync(
            &mut host,
            Some("Side branch"),
            Some("sc-1"),
            &SideChatSurfaceAccess::Disconnected,
            Some(&snap),
            None,
            ResponsiveWidthMode::Expanded,
        );
        assert!(!surface.is_confirm_discard_open());

        // 6. ZH locale localizes controls & badges.
        let mut zh_surface = SideChatSurface::with_locale(AgentLocale::ZhHans);
        let mut zh_host = ContentHost::new(SideChatSurface::build_content_with_locale(
            AgentLocale::ZhHans,
        ))
        .unwrap();
        zh_surface.sync(
            &mut zh_host,
            None,
            None,
            &SideChatSurfaceAccess::Available,
            None,
            None,
            ResponsiveWidthMode::Expanded,
        );
        assert_eq!(
            zh_host
                .get(SIDECHAT_ACCESS_BADGE_ID)
                .unwrap()
                .component::<TextContent>()
                .unwrap()
                .text(),
            "可用"
        );
        assert_eq!(
            zh_host
                .get(SIDECHAT_CLOSE_BTN_ID)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .label(),
            "丢弃分支"
        );
        assert_eq!(
            zh_host
                .get(SIDECHAT_COLLAPSE_BTN_ID)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .label(),
            "收起"
        );

        // Ensure unused import guard for IME composition helper in case test extends.
        let _ = ContentEvent::Cancel;
    }

    #[test]
    fn sidechat_collapsed_discard_ime_guard_and_non_text_parity() {
        let mut surface = SideChatSurface::with_locale(AgentLocale::En);
        let mut host =
            ContentHost::with_actions(SideChatSurface::build_content_with_locale(AgentLocale::En))
                .unwrap();
        let mut snap = base_snapshot();
        snap.draft.text.clear();

        // 1. Discard while collapsed must open confirmation and emit CloseDiscard on confirm.
        surface.sync(
            &mut host,
            Some("Side branch"),
            Some("sc-collapsed"),
            &SideChatSurfaceAccess::Available,
            Some(&snap),
            None,
            ResponsiveWidthMode::Expanded,
        );
        let _ = surface.handle_actions(
            &host,
            &[act(
                &host,
                SIDECHAT_COLLAPSE_BTN_ID,
                ContentActionKind::Activate,
            )],
        );
        assert!(surface.is_collapsed());
        surface.sync(
            &mut host,
            Some("Side branch"),
            Some("sc-collapsed"),
            &SideChatSurfaceAccess::Available,
            Some(&snap),
            None,
            ResponsiveWidthMode::Expanded,
        );
        assert!(
            !host
                .get(SIDECHAT_CLOSE_BTN_ID)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .is_disabled(),
            "Discard branch must remain enabled while collapsed"
        );
        let intents = surface.handle_actions(
            &host,
            &[act(
                &host,
                SIDECHAT_CLOSE_BTN_ID,
                ContentActionKind::Activate,
            )],
        );
        assert_eq!(intents, vec![SideChatIntent::CloseDiscard]);

        // With active content while collapsed, first click opens confirm and second confirms.
        let mut surface = SideChatSurface::with_locale(AgentLocale::En);
        let mut host =
            ContentHost::with_actions(SideChatSurface::build_content_with_locale(AgentLocale::En))
                .unwrap();
        let mut active_snap = base_snapshot();
        active_snap.draft.text = "keep draft".into();
        surface.sync(
            &mut host,
            Some("Side branch"),
            Some("sc-active"),
            &SideChatSurfaceAccess::Available,
            Some(&active_snap),
            None,
            ResponsiveWidthMode::Expanded,
        );
        let _ = surface.handle_actions(
            &host,
            &[act(
                &host,
                SIDECHAT_COLLAPSE_BTN_ID,
                ContentActionKind::Activate,
            )],
        );
        surface.sync(
            &mut host,
            Some("Side branch"),
            Some("sc-active"),
            &SideChatSurfaceAccess::Available,
            Some(&active_snap),
            None,
            ResponsiveWidthMode::Expanded,
        );
        let _ = surface.handle_actions(
            &host,
            &[act(
                &host,
                SIDECHAT_CLOSE_BTN_ID,
                ContentActionKind::Activate,
            )],
        );
        assert!(surface.is_confirm_discard_open());
        surface.sync(
            &mut host,
            Some("Side branch"),
            Some("sc-active"),
            &SideChatSurfaceAccess::Available,
            Some(&active_snap),
            None,
            ResponsiveWidthMode::Expanded,
        );
        let confirmed = surface.handle_actions(
            &host,
            &[act(
                &host,
                SIDECHAT_CONFIRM_DISCARD_BTN_ID,
                ContentActionKind::Activate,
            )],
        );
        assert_eq!(confirmed, vec![SideChatIntent::CloseDiscard]);

        // 2. Non-text-only draft enables send and triggers discard confirmation.
        let mut surface = SideChatSurface::with_locale(AgentLocale::En);
        let mut host =
            ContentHost::with_actions(SideChatSurface::build_content_with_locale(AgentLocale::En))
                .unwrap();
        let mut non_text_snap = base_snapshot();
        non_text_snap.draft.text.clear();
        non_text_snap.draft.artifacts.push(
            tekes_agent_presentation::ComposerArtifact::Attachment {
                id: "art-1".into(),
                name: "notes.md".into(),
                content: serde_json::json!({"type": "file", "name": "notes.md"}),
                facts: None,
            },
        );
        surface.sync(
            &mut host,
            Some("Side branch"),
            Some("sc-nontext"),
            &SideChatSurfaceAccess::Available,
            Some(&non_text_snap),
            None,
            ResponsiveWidthMode::Expanded,
        );
        assert!(
            !host
                .get(SIDECHAT_SEND_BTN_ID)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .is_disabled()
        );
        let send = surface.handle_actions(
            &host,
            &[act(
                &host,
                SIDECHAT_SEND_BTN_ID,
                ContentActionKind::Activate,
            )],
        );
        assert_eq!(send, vec![SideChatIntent::SendPrompt]);

        // 3. Active IME composition disables collapse, ignores collapse action, and keeps editor writable.
        let mut surface = SideChatSurface::with_locale(AgentLocale::En);
        let mut host =
            ContentHost::with_actions(SideChatSurface::build_content_with_locale(AgentLocale::En))
                .unwrap();
        let mut snap = base_snapshot();
        snap.draft.text.clear();
        surface.sync(
            &mut host,
            Some("Side branch"),
            Some("sc-ime"),
            &SideChatSurfaceAccess::Available,
            Some(&snap),
            None,
            ResponsiveWidthMode::Expanded,
        );
        {
            let ed = host
                .get_mut(SIDECHAT_EDITOR_ID)
                .unwrap()
                .component_mut::<TextFieldContent>()
                .unwrap();
            let baseline = ed.input().external_baseline();
            let _ = ed.apply_external_value(
                &baseline,
                &tekes_ui_controls::DraftRevision {
                    identity: "sc-ime-test".into(),
                    version: 1,
                    payload: "ni".into(),
                },
                tekes_ui_controls::ExternalSelection::Preserve,
                tekes_ui_controls::ExternalUndo::Reset,
            );
            assert!(ed.set_marked_range(Some(0..2)));
        }
        surface.sync(
            &mut host,
            Some("Side branch"),
            Some("sc-ime"),
            &SideChatSurfaceAccess::Disconnected,
            Some(&snap),
            None,
            ResponsiveWidthMode::Expanded,
        );
        assert!(
            host.get(SIDECHAT_COLLAPSE_BTN_ID)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .is_disabled(),
            "collapse must be disabled while composing"
        );
        assert!(
            !host
                .get(SIDECHAT_EDITOR_ID)
                .unwrap()
                .component::<TextFieldContent>()
                .unwrap()
                .is_disabled(),
            "editor must stay writable while IME preedit is active"
        );
        let _ = surface.handle_actions(
            &host,
            &[act(
                &host,
                SIDECHAT_COLLAPSE_BTN_ID,
                ContentActionKind::Activate,
            )],
        );
        assert!(
            !surface.is_collapsed(),
            "collapse action must be ignored while composing"
        );
    }
}
