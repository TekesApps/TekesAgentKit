//! Structured Tekes-aligned Transcript surface over `RunSnapshot`, `TranscriptDocument`,
//! `ScrollContent` + `ContentReading`, centered `770 pt` conversation column, borderless tonal
//! user bubbles, quiet inline activity disclosures, per-turn `RichContent`, subtle footnote
//! icon actions, and rounded `PanelContent` approval cards.

use crate::ResponsiveWidthMode;
use crate::ids::*;
use crate::ui_helpers::{
    AccentPanel, CONVERSATION_GUTTER, CenteredColumn, UserBubble, caption_text, card_panel,
    icon_button, label_text, plain_icon, secondary_icon_row, secondary_text,
};
use chrono::{DateTime, Datelike, Local, TimeZone, Timelike};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};
use tekes_agent_contract::SessionMessageFeedbackRating;
use tekes_agent_presentation::{
    ActionablePrompt, ConnectionPhase, RunPhase, RunScope, RunSnapshot,
    TranscriptAttachmentDisplayItem, TranscriptBlockContent, TranscriptDocument, TranscriptItem,
    TranscriptItemKind, TranscriptToolCardModel, TranscriptToolReportWording,
    TranscriptToolRowInputs, TranscriptToolRowWording, TranscriptToolSearch, TranscriptToolWeb,
};
use tekes_ui_controls::{
    ButtonFramePolicy, ButtonTextAlign, ButtonTextRenderer, ButtonVariant, ReadingAnchorUpdate,
    ReadingController, ReadingDocumentVersion, ScrollArea, ScrollPolicy, ScrollRevealOptions,
    TextRangeMapping, TextSurface, TextSurfacePresentation,
    composition::{
        AccessibilityAction, BannerContent, Button, Component, ComponentId, Content,
        ContentActionKind, ContentActionPayload, ContentActionRecord, ContentEvent, ContentHost,
        ContentResponse, ContentRole, ContentSemantics, ContentTheme, CurveSubtreeCapability,
        EmptyStateContent, FloatingOverlayContent, FloatingSurface, HoverRevealContent,
        IconContent, ImageContent, ImageSemantics, OverlayAnchor, RichContent, RichDocument,
        ScrollContent, SearchCommandKind, SearchFieldContent, StackContent, TextContent,
        TextFieldContent, TextViewport,
    },
    extended::{Banner, EmptyState, NoticeTone},
    layout::{Insets, MeasuredChild},
};
use tekes_ui_scene::{Rect, Scene, Size};
use tekes_ui_tokens::{Spacing, proposal, proposal::layout::MainAxisDistribution};

#[derive(Clone, Debug, PartialEq)]
pub enum TranscriptIntent {
    LoadEarlier(RunScope),
    RespondActionable {
        scope: RunScope,
        actionable_id: String,
        revision: i64,
        choice_index: usize,
    },
    OpenLink(String),
    OpenToolArtifact {
        path: String,
    },
    OpenToolSubagent {
        call_id: String,
        title: String,
    },
    JumpToTurn {
        turn_key: String,
    },
    Reconnect,
    OpenSettings,
    CopyText(String),
    EditInput {
        turn_key: String,
        text: String,
    },
    FeedbackTurn {
        turn_key: String,
        positive: bool,
    },
    ForkTurn {
        turn_key: String,
    },
    CopyLatest,
    FeedbackLatest {
        positive: bool,
    },
    ForkLatest,
}

const TRANSCRIPT_TURN_STRIDE: u64 = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
enum FootnoteAction {
    Copy(String),
    EditInput { turn_key: String, text: String },
    Feedback { turn_key: String, positive: bool },
    Fork { turn_key: String },
}

/// Borderless scrollable reading surface driven by `ReadingController` so prepend pagination
/// preserves scroll anchors cleanly across AppHost renders and slot swaps (used by `ChildRun`).
#[derive(Debug)]
pub struct TranscriptReader {
    pub surface: TextSurface,
    pub reading: ReadingController,
    doc_key: String,
    doc_revision: u64,
    doc_version: Option<ReadingDocumentVersion>,
    doc_text: String,
    focused: bool,
    pub last_anchor_update: Option<ReadingAnchorUpdate>,
}

impl Default for TranscriptReader {
    fn default() -> Self {
        Self::new()
    }
}

impl TranscriptReader {
    pub fn new() -> Self {
        let mut surface = TextSurface::new("", true, true);
        surface.set_presentation(TextSurfacePresentation::Content);
        surface.set_role(proposal::TextRole::UiBody);
        let mut reading = ReadingController::default();
        reading.follow_latest(&mut surface);
        Self {
            surface,
            reading,
            doc_key: String::new(),
            doc_revision: 0,
            doc_version: None,
            doc_text: String::new(),
            focused: false,
            last_anchor_update: None,
        }
    }

    pub fn document_version(&self) -> Option<&ReadingDocumentVersion> {
        self.doc_version.as_ref()
    }

    pub fn follow_latest(&mut self) {
        self.reading.follow_latest(&mut self.surface);
    }

    pub fn stop_following(&mut self) {
        self.reading.stop_following(&mut self.surface);
    }

    pub fn set_or_update(&mut self, key: &str, new_text: &str) {
        if self.doc_key == key && self.doc_text == new_text {
            return;
        }
        let next_rev = self.doc_revision.saturating_add(1).max(1);
        if self.doc_key == key
            && let Some(expected) = &self.doc_version
            && !self.doc_text.is_empty()
            && new_text.len() > self.doc_text.len()
            && new_text.ends_with(&self.doc_text)
        {
            let prefix_len = new_text.len() - self.doc_text.len();
            let prefix_utf16 = new_text[..prefix_len].encode_utf16().count();
            let old_utf16 = self.doc_text.encode_utf16().count();
            if let Ok(update) = self.reading.update_document(
                &mut self.surface,
                expected,
                next_rev,
                new_text,
                &[TextRangeMapping {
                    old: 0..old_utf16,
                    new: prefix_utf16..(prefix_utf16 + old_utf16),
                }],
            ) {
                self.last_anchor_update = Some(update.anchor);
                self.doc_version = Some(update.version);
                self.doc_revision = next_rev;
                self.doc_text = new_text.to_owned();
                return;
            }
        }
        if self.doc_key == key
            && let Some(expected) = &self.doc_version
            && let Ok(update) =
                self.reading
                    .update_document(&mut self.surface, expected, next_rev, new_text, &[])
        {
            self.last_anchor_update = Some(update.anchor);
            self.doc_version = Some(update.version);
            self.doc_revision = next_rev;
            self.doc_text = new_text.to_owned();
            return;
        }

        if let Ok(ver) = self
            .reading
            .set_document(&mut self.surface, key, next_rev, new_text)
        {
            self.doc_key = key.to_owned();
            self.doc_revision = next_rev;
            self.doc_version = Some(ver);
            self.doc_text = new_text.to_owned();
            self.last_anchor_update = None;
        }
    }
}

impl Component for TranscriptReader {
    fn curve_subtree_capability(&self) -> CurveSubtreeCapability {
        CurveSubtreeCapability::Local
    }

    fn has_stable_hooks(&self) -> bool {
        true
    }

    fn supports_prepared_lifecycle(&self) -> bool {
        true
    }

    fn measure(&mut self, _: &mut dyn ButtonTextRenderer, available: Size) -> MeasuredChild {
        if self.doc_text.trim().is_empty() {
            MeasuredChild::new(Size::new(available.width, 0.0))
        } else {
            MeasuredChild::new(Size::new(available.width, available.height.max(120.0)))
        }
    }

    fn arrange(&mut self, text: &mut dyn ButtonTextRenderer, frame: Rect, clip: Rect) {
        let scale = text.backing_scale();
        let role = self.surface.role();
        if let Some(host) = text.text_surface_host() {
            let type_scale = host.type_scale();
            self.reading.layout_with(
                &mut self.surface,
                frame,
                Some(clip),
                scale,
                type_scale,
                |s, w| host.shape_surface(s, role, w),
            );
        }
    }

    fn paint(
        &mut self,
        scene: &mut Scene,
        text: &mut dyn ButtonTextRenderer,
        _frame: Rect,
        _clip: Rect,
        theme: ContentTheme,
    ) {
        if let Some(host) = text.text_surface_host() {
            self.surface
                .draw(host, scene, theme.palette(), self.focused, false);
        }
    }

    fn event(&mut self, event: &ContentEvent) -> ContentResponse {
        match event {
            ContentEvent::Scroll { delta, .. } => {
                self.surface.scroll_mut().scroll_by(delta.x, delta.y);
                if delta.y < -1.0 {
                    self.reading.stop_following(&mut self.surface);
                }
                ContentResponse::consumed(true)
            }
            _ => ContentResponse::default(),
        }
    }

    fn focusable(&self) -> bool {
        true
    }

    fn set_focus(&mut self, focused: bool, _visible: bool) {
        self.focused = focused;
    }

    fn text_surface(&self) -> Option<&TextSurface> {
        Some(&self.surface)
    }

    fn semantics(&self) -> ContentSemantics {
        ContentSemantics::new(ContentRole::Text, "Conversation transcript")
    }

    fn accessibility_action(
        &mut self,
        _part: Option<usize>,
        _action: &AccessibilityAction,
    ) -> ContentResponse {
        ContentResponse::default()
    }
}

#[derive(Debug, Clone)]
struct ActionableChoiceBinding {
    scope: RunScope,
    actionable_id: String,
    revision: i64,
    choice_index: usize,
}

#[derive(Clone, Debug)]
enum TranscriptToolTarget {
    Artifact(String),
    Subagent { call_id: String, title: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TurnToolModel {
    tool_id: String,
    icon_name: String,
    header: String,
    summary: String,
    running: bool,
    failed: bool,
    artifact_path: Option<String>,
    is_subagent: bool,
    card: Option<TranscriptToolCardModel>,
    detail_sections: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentKey {
    pub item_id: String,
    pub location: TranscriptAttachmentDisplayItem,
    pub attachment_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttachmentPreview {
    Loading,
    Text(String),
    Image { width: u32, height: u32 },
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HistoryAttachment {
    label: String,
    key: Option<AttachmentKey>,
    preview: Option<AttachmentPreview>,
}

fn history_attachments(
    item: &TranscriptItem,
    locale: crate::AgentLocale,
) -> Vec<HistoryAttachment> {
    if item.attachments.is_empty() && item.metadata.get("admittedFileReceipt").is_none() {
        return Vec::new();
    }
    let files = item.admitted_file_attachments();
    item.attachment_display_order()
        .into_iter()
        .filter_map(|location| {
            let (name, bytes, attachment_id, inline) = match location {
                TranscriptAttachmentDisplayItem::AdmittedFile { file_index } => {
                    let file = &files.get(file_index)?.file;
                    (
                        file.name.as_str(),
                        Some(file.bytes),
                        Some(file.attachment_id.clone()),
                        false,
                    )
                }
                TranscriptAttachmentDisplayItem::MessageAttachment { attachment_index } => {
                    let part = item.attachments.get(attachment_index)?;
                    let image = part["type"] == "image";
                    let source = &part["attachment"];
                    let name = source["name"]
                        .as_str()
                        .or_else(|| part["name"].as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| {
                            if image {
                                locale.text("Image", "图片")
                            } else {
                                locale.text("Attachment", "附件")
                            }
                        });
                    (
                        name,
                        source["bytes"].as_u64(),
                        tekes_agent_presentation::message_attachment_id(part),
                        image && part["data"].is_string(),
                    )
                }
            };
            let key = (!item.is_provisional && (attachment_id.is_some() || inline)).then(|| {
                AttachmentKey {
                    item_id: item.id.clone(),
                    location,
                    attachment_id,
                }
            });
            let label = bytes.map_or_else(|| name.to_owned(), |n| format!("{name} · {n} B"));
            Some(HistoryAttachment {
                label,
                key,
                preview: None,
            })
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TurnRenderModel {
    turn_key: String,
    user_text: String,
    input_timestamp_ms: Option<i64>,
    is_input_pending: bool,
    attachments: Vec<HistoryAttachment>,
    reasoning_parts: Vec<String>,
    reasoning_duration: Option<String>,
    tools: Vec<TurnToolModel>,
    assistant_markdown: String,
    output_ended_at_ms: Option<i64>,
    error_text: Option<String>,
    info_text: Option<String>,
    show_thinking: bool,
    is_settled_output: bool,
    is_latest_settled: bool,
    can_feedback: bool,
    can_fork: bool,
}

impl TurnRenderModel {
    fn activity_title(&self, locale: crate::AgentLocale) -> String {
        let has_reason = !self.reasoning_parts.is_empty();
        let tool_count = self.tools.len();
        let any_running = self.tools.iter().any(|t| t.running);
        let thought_label = match (&self.reasoning_duration, locale) {
            (Some(dur), crate::AgentLocale::En) => format!("Thought for {dur}"),
            (Some(dur), crate::AgentLocale::ZhHans) => format!("思考了 {dur}"),
            (None, _) => locale.text("Thought process", "推理过程").to_owned(),
        };
        if tool_count == 0 {
            return if has_reason {
                thought_label
            } else {
                String::new()
            };
        }
        let tool_summary = if tool_count == 1 {
            self.tools[0].summary.clone()
        } else {
            let mut unique_names = Vec::new();
            for t in &self.tools {
                let short = t.summary.split(" · ").next().unwrap_or(&t.summary);
                let short = truncate_single_line(short, 24);
                if !unique_names.contains(&short) {
                    unique_names.push(short);
                    if unique_names.len() == 3 {
                        break;
                    }
                }
            }
            let sep = locale.text(", ", "、");
            let mut joined = unique_names.join(sep);
            if self.tools.len() > unique_names.len() {
                joined.push_str(locale.text(", …", "等"));
            }
            match locale {
                crate::AgentLocale::En => format!("{tool_count} tools ({joined})"),
                crate::AgentLocale::ZhHans => format!("{tool_count} 个工具（{joined}）"),
            }
        };

        if has_reason {
            let prefix = if any_running {
                locale.text("Thinking", "思考中").to_owned()
            } else {
                thought_label
            };
            format!("{prefix} · {tool_summary}")
        } else if any_running {
            format!("{} · {tool_summary}", locale.text("Working", "执行中"))
        } else if tool_count == 1 {
            tool_summary
        } else {
            format!("{} {tool_summary}", locale.text("Used", "已使用"))
        }
    }
}

#[derive(Debug)]
pub struct TranscriptSurface {
    attachment_targets: BTreeMap<ComponentId, AttachmentKey>,
    preview: Option<(AttachmentKey, AttachmentPreview)>,
    preview_mount: Option<(ComponentId, ComponentId)>,
    locale: crate::AgentLocale,
    selected_key: String,
    last_dest_key: String,
    next_turn_slot: u64,
    next_tool_id: u64,
    turn_key_to_slot: BTreeMap<String, u64>,
    doc_revisions: BTreeMap<String, u64>,
    seen_doc_keys: BTreeSet<String>,
    doc_version: Option<ReadingDocumentVersion>,
    mounted_turn_sigs: BTreeMap<String, (TurnRenderModel, bool)>,
    mounted_turn_order: Vec<String>,
    turn_toggle_ids: BTreeMap<String, ComponentId>,
    turn_rich_ids: BTreeMap<String, ComponentId>,
    mounted_rich_ids: Vec<ComponentId>,
    activity_toggle_targets: BTreeMap<ComponentId, String>,
    tool_action_targets: BTreeMap<ComponentId, TranscriptToolTarget>,
    turn_tool_action_ids: BTreeMap<String, Vec<ComponentId>>,
    footnote_actions: BTreeMap<ComponentId, FootnoteAction>,
    turn_footnote_ids: BTreeMap<String, Vec<ComponentId>>,
    copy_button_icons: BTreeMap<ComponentId, ComponentId>,
    copied_button: Option<(ComponentId, Instant)>,
    turn_feedback_controls: BTreeMap<String, (ComponentId, ComponentId, ComponentId, ComponentId)>,
    turn_feedback_ratings: BTreeMap<String, SessionMessageFeedbackRating>,
    can_feedback: bool,
    can_fork: bool,
    feedback_eligible_turns: Option<BTreeSet<String>>,
    expanded_activity_turns: BTreeSet<String>,
    default_expand_thinking: bool,
    show_reasoning: bool,
    search_query: String,
    search_open: bool,
    rich_doc_revision: u64,
    last_notice_sig: String,
    last_has_earlier: bool,
    last_following: bool,
    session_error: Option<String>,
    navigation_notice: Option<String>,
    history_cached: bool,
    can_reconnect: bool,
    show_setup: bool,
    last_revealed_turn_key: Option<String>,
    choice_bindings: BTreeMap<ComponentId, ActionableChoiceBinding>,
    rendered_actionables: Vec<ActionablePrompt>,
}

impl Default for TranscriptSurface {
    fn default() -> Self {
        Self::new()
    }
}

impl TranscriptSurface {
    pub fn new() -> Self {
        Self::localized(crate::AgentLocale::default())
    }

    pub fn localized(locale: crate::AgentLocale) -> Self {
        Self {
            locale,
            attachment_targets: BTreeMap::new(),
            preview: None,
            preview_mount: None,
            selected_key: String::new(),
            last_dest_key: String::new(),
            next_turn_slot: 0,
            next_tool_id: TRANSCRIPT_TOOL_ROW_BASE,
            turn_key_to_slot: BTreeMap::new(),
            doc_revisions: BTreeMap::new(),
            seen_doc_keys: BTreeSet::new(),
            doc_version: None,
            mounted_turn_sigs: BTreeMap::new(),
            mounted_turn_order: Vec::new(),
            turn_toggle_ids: BTreeMap::new(),
            turn_rich_ids: BTreeMap::new(),
            mounted_rich_ids: Vec::new(),
            activity_toggle_targets: BTreeMap::new(),
            tool_action_targets: BTreeMap::new(),
            turn_tool_action_ids: BTreeMap::new(),
            footnote_actions: BTreeMap::new(),
            turn_footnote_ids: BTreeMap::new(),
            copy_button_icons: BTreeMap::new(),
            copied_button: None,
            turn_feedback_controls: BTreeMap::new(),
            turn_feedback_ratings: BTreeMap::new(),
            can_feedback: true,
            can_fork: true,
            feedback_eligible_turns: None,
            expanded_activity_turns: BTreeSet::new(),
            default_expand_thinking: false,
            show_reasoning: true,
            search_query: String::new(),
            search_open: false,
            rich_doc_revision: 1,
            last_notice_sig: String::new(),
            last_has_earlier: false,
            last_following: true,
            session_error: None,
            navigation_notice: None,
            history_cached: true,
            can_reconnect: true,
            show_setup: false,
            last_revealed_turn_key: None,
            choice_bindings: BTreeMap::new(),
            rendered_actionables: Vec::new(),
        }
    }

    pub fn set_session_error(&mut self, error: Option<String>) {
        self.session_error = error;
    }

    pub fn set_navigation_notice(&mut self, notice: Option<String>) {
        self.navigation_notice = notice;
    }

    pub fn set_history_cached(&mut self, cached: bool) {
        self.history_cached = cached;
    }

    pub fn set_show_setup(&mut self, show: bool) {
        self.show_setup = show;
    }

    pub fn set_can_reconnect(&mut self, can: bool) {
        self.can_reconnect = can;
    }

    pub fn set_can_feedback(&mut self, can: bool) {
        self.can_feedback = can;
    }

    pub fn set_can_fork(&mut self, can: bool) {
        self.can_fork = can;
    }

    pub fn set_feedback_eligible_turns(&mut self, eligible: Option<BTreeSet<String>>) {
        self.feedback_eligible_turns = eligible;
    }

    fn apply_turn_feedback_rating(
        &self,
        host: &mut ContentHost,
        turn_key: &str,
        rating: Option<SessionMessageFeedbackRating>,
    ) {
        let Some(&(up_btn_id, up_icon_id, down_btn_id, down_icon_id)) =
            self.turn_feedback_controls.get(turn_key)
        else {
            return;
        };
        let up_selected = rating == Some(SessionMessageFeedbackRating::Positive);
        let down_selected = rating == Some(SessionMessageFeedbackRating::Negative);
        if let Some(btn) = host
            .get_mut(up_btn_id)
            .and_then(|c| c.component_mut::<Button>())
        {
            btn.set_selected(up_selected);
        }
        if let Some(icon) = host
            .get_mut(up_icon_id)
            .and_then(|c| c.component_mut::<IconContent>())
        {
            let _ = icon.set_glyph(if up_selected {
                "tekes-thumbs-up-fill"
            } else {
                "tekes-thumbs-up"
            });
        }
        if let Some(btn) = host
            .get_mut(down_btn_id)
            .and_then(|c| c.component_mut::<Button>())
        {
            btn.set_selected(down_selected);
        }
        if let Some(icon) = host
            .get_mut(down_icon_id)
            .and_then(|c| c.component_mut::<IconContent>())
        {
            let _ = icon.set_glyph(if down_selected {
                "tekes-thumbs-down-fill"
            } else {
                "tekes-thumbs-down"
            });
        }
    }

    pub fn sync_feedback_ratings(
        &mut self,
        host: &mut ContentHost,
        ratings: BTreeMap<String, SessionMessageFeedbackRating>,
    ) {
        let mut changed_keys = Vec::new();
        for (key, next) in &ratings {
            if self.turn_feedback_ratings.get(key) != Some(next) {
                changed_keys.push((key.clone(), Some(*next)));
            }
        }
        for key in self.turn_feedback_ratings.keys() {
            if !ratings.contains_key(key) {
                changed_keys.push((key.clone(), None));
            }
        }
        self.turn_feedback_ratings = ratings;
        for (key, rating) in changed_keys {
            self.apply_turn_feedback_rating(host, &key, rating);
        }
    }

    fn set_copy_button_visual(
        &self,
        host: &mut ContentHost,
        button_id: ComponentId,
        confirmed: bool,
    ) {
        let icon_id = self.copy_button_icons.get(&button_id).copied();
        let help = if confirmed {
            self.locale.text("Copied", "已复制")
        } else {
            self.locale.text("Copy", "复制")
        };
        if let Some(btn) = host
            .get_mut(button_id)
            .and_then(|c| c.component_mut::<Button>())
        {
            btn.set_help(Some(help.to_owned()));
        }
        if let Some(icon_id) = icon_id
            && let Some(icon) = host
                .get_mut(icon_id)
                .and_then(|c| c.component_mut::<IconContent>())
        {
            let _ = icon.set_glyph(if confirmed {
                "tekes-confirm"
            } else {
                "tekes-copy"
            });
        }
    }

    pub fn mark_copy_confirmed(&mut self, host: &mut ContentHost, button_id: ComponentId) {
        if let Some((prev_id, _)) = self.copied_button.take()
            && prev_id != button_id
        {
            self.set_copy_button_visual(host, prev_id, false);
        }
        self.set_copy_button_visual(host, button_id, true);
        self.copied_button = Some((button_id, Instant::now()));
    }

    pub fn clear_expired_copy_confirmation(&mut self, host: &mut ContentHost) {
        if let Some((button_id, at)) = self.copied_button
            && at.elapsed() >= Duration::from_millis(1500)
        {
            self.set_copy_button_visual(host, button_id, false);
            self.copied_button = None;
        }
    }

    pub fn set_show_reasoning(&mut self, show: bool) {
        self.show_reasoning = show;
    }

    pub fn set_default_expand_thinking(&mut self, expanded: bool) {
        if self.default_expand_thinking != expanded {
            self.default_expand_thinking = expanded;
            self.expanded_activity_turns.clear();
        }
    }

    pub fn default_expand_thinking(&self) -> bool {
        self.default_expand_thinking
    }

    pub fn navigation_notice(&self) -> Option<&str> {
        self.navigation_notice.as_deref()
    }

    pub fn build_content() -> Content {
        Self::build_content_inner(false)
    }

    /// Build a transcript surface sized for a floating bottom composer overlay.
    /// Scroll content gets extra bottom inset (`112pt`), and the Jump-to-Bottom slot
    /// is omitted so the parent `AgentRunContainer` can dock it above the floating composer.
    pub fn build_content_for_floating_composer() -> Content {
        Self::build_content_inner(true)
    }

    fn build_content_inner(floating_composer: bool) -> Content {
        let search_row = Content::new(
            TRANSCRIPT_SEARCH_ROW_ID,
            StackContent::horizontal(Spacing::Tight.value(), Vec::new()),
        );

        let turns_stack = Content::new(
            TRANSCRIPT_TURNS_STACK_ID,
            StackContent::vertical(24.0, Vec::new()),
        );

        let actionables_stack = Content::new(
            TRANSCRIPT_ACTIONABLES_STACK_ID,
            StackContent::vertical(Spacing::Regular.value(), Vec::new()),
        );

        let scroll_inner = Content::new(
            TRANSCRIPT_SCROLL_INNER_ID,
            StackContent::vertical(18.0, vec![turns_stack, actionables_stack]),
        );

        let centered_column = CenteredColumn::content(TRANSCRIPT_SCROLL_COLUMN_ID, scroll_inner);

        let bottom_inset = if floating_composer { 112.0 } else { 16.0 };
        let scroll_content = Content::new(
            TRANSCRIPT_SCROLL_ID,
            ScrollContent::new(ScrollArea::default(), centered_column)
                .scrollbar(true)
                .content_insets(Insets::new(
                    12.0,
                    CONVERSATION_GUTTER,
                    bottom_inset,
                    CONVERSATION_GUTTER,
                )),
        );

        let (body, flex_id) = if floating_composer {
            (scroll_content, TRANSCRIPT_SCROLL_ID)
        } else {
            let latest_slot = Content::new(
                TRANSCRIPT_LATEST_SLOT_ID,
                StackContent::horizontal(0.0, Vec::new()),
            );

            let scroll_overlay = Content::new(
                TRANSCRIPT_SCROLL_OVERLAY_ID,
                FloatingOverlayContent::new(
                    scroll_content,
                    latest_slot,
                    OverlayAnchor::BottomCenter,
                    Insets::new(0.0, 0.0, Spacing::Regular.value(), 0.0),
                ),
            );
            (scroll_overlay, TRANSCRIPT_SCROLL_OVERLAY_ID)
        };

        Content::new(
            TRANSCRIPT_ROOT_ID,
            StackContent::vertical(Spacing::Tight.value(), vec![search_row, body])
                .with_flexible_child(flex_id),
        )
        .with_surface("canvas")
        .expect("canvas surface is declared")
    }

    pub fn set_search_open(&mut self, host: &mut ContentHost, open: bool) {
        self.search_open = open;
        let mounted = host.get(TRANSCRIPT_SEARCH_ID).is_some();
        if open && !mounted {
            let mut search = SearchFieldContent::new(
                self.locale.text("Search messages", "搜索消息"),
                &self.search_query,
            );
            search.set_placeholder(Some(
                self.locale
                    .text("Find in conversation…", "在对话中查找…")
                    .to_owned(),
            ));
            if let Some(row) = host
                .get_mut(TRANSCRIPT_SEARCH_ROW_ID)
                .and_then(|c| c.component_mut::<StackContent>())
            {
                row.set_flexible_child(Some(TRANSCRIPT_SEARCH_ID));
            }
            replace_stack_children(
                host,
                TRANSCRIPT_SEARCH_ROW_ID,
                vec![Content::new(TRANSCRIPT_SEARCH_ID, search)],
            );
            let _ = host.focus(Some(TRANSCRIPT_SEARCH_ID), true);
        } else if !open && mounted {
            if let Some(row) = host
                .get_mut(TRANSCRIPT_SEARCH_ROW_ID)
                .and_then(|c| c.component_mut::<StackContent>())
            {
                row.set_flexible_child(None);
            }
            replace_stack_children(host, TRANSCRIPT_SEARCH_ROW_ID, Vec::new());
        }
    }

    fn slot_for_turn(&mut self, turn_key: &str) -> u64 {
        if let Some(&slot) = self.turn_key_to_slot.get(turn_key) {
            return slot;
        }
        let slot = self.next_turn_slot;
        self.next_turn_slot = self.next_turn_slot.saturating_add(1);
        self.turn_key_to_slot.insert(turn_key.to_owned(), slot);
        slot
    }

    fn next_doc_revision(&mut self, reading_key: &str) -> u64 {
        let entry = self
            .doc_revisions
            .entry(reading_key.to_owned())
            .or_insert(0);
        *entry = entry.saturating_add(1).max(1);
        *entry
    }

    fn release_turn_metadata(&mut self, turn_key: &str) {
        if let Some(toggle_id) = self.turn_toggle_ids.remove(turn_key) {
            self.activity_toggle_targets.remove(&toggle_id);
        }
        if let Some(tool_ids) = self.turn_tool_action_ids.remove(turn_key) {
            for id in tool_ids {
                self.tool_action_targets.remove(&id);
                self.attachment_targets.remove(&id);
            }
        }
        if let Some(footnote_ids) = self.turn_footnote_ids.remove(turn_key) {
            for id in footnote_ids {
                self.footnote_actions.remove(&id);
                self.copy_button_icons.remove(&id);
                if self.copied_button.is_some_and(|(cid, _)| cid == id) {
                    self.copied_button = None;
                }
            }
        }
        self.turn_feedback_controls.remove(turn_key);
        self.turn_rich_ids.remove(turn_key);
    }

    fn build_turn_content(
        &mut self,
        dest_key: &str,
        turn: &TurnRenderModel,
        expanded: bool,
    ) -> Content {
        let slot = self.slot_for_turn(&turn.turn_key);
        let base = TRANSCRIPT_TURN_BASE + slot * TRANSCRIPT_TURN_STRIDE;
        let root_id = ComponentId(base);
        let mut children = Vec::new();
        let mut footnote_ids = Vec::new();

        if !turn.user_text.is_empty() {
            let bubble = UserBubble::content(
                ComponentId(base + 2),
                Content::new(
                    ComponentId(base + 3),
                    TextContent::new(turn.user_text.clone()),
                ),
            );
            let row = StackContent::horizontal(0.0, vec![bubble])
                .into_content_with_distribution(ComponentId(base + 1), MainAxisDistribution::End);

            let mut input_actions = Vec::new();
            let time_label = if turn.is_input_pending {
                Some(self.locale.text("Unread", "未读").to_owned())
            } else {
                turn.input_timestamp_ms
                    .and_then(|ms| format_short_clock_time(ms, self.locale))
            };
            if let Some(label) = time_label {
                input_actions.push(Content::new(ComponentId(base + 21), caption_text(label)));
            }
            let edit_id = ComponentId(base + 22);
            let edit_btn = icon_button(
                ComponentId(base + 23),
                "tekes-edit",
                self.locale.text("Edit and resend", "编辑并重发"),
            );
            self.footnote_actions.insert(
                edit_id,
                FootnoteAction::EditInput {
                    turn_key: turn.turn_key.clone(),
                    text: turn.user_text.clone(),
                },
            );
            footnote_ids.push(edit_id);
            input_actions.push(Content::new(edit_id, edit_btn).preserving_focus());

            let copy_input_id = ComponentId(base + 24);
            let copy_input_icon_id = ComponentId(base + 25);
            let copy_input_confirmed = self.copied_button.is_some_and(|(id, at)| {
                id == copy_input_id && at.elapsed() < Duration::from_millis(1500)
            });
            let copy_input_btn = icon_button(
                copy_input_icon_id,
                if copy_input_confirmed {
                    "tekes-confirm"
                } else {
                    "tekes-copy"
                },
                if copy_input_confirmed {
                    self.locale.text("Copied", "已复制")
                } else {
                    self.locale.text("Copy", "复制")
                },
            );
            self.copy_button_icons
                .insert(copy_input_id, copy_input_icon_id);
            self.footnote_actions
                .insert(copy_input_id, FootnoteAction::Copy(turn.user_text.clone()));
            footnote_ids.push(copy_input_id);
            input_actions.push(Content::new(copy_input_id, copy_input_btn).preserving_focus());

            let input_footnote_row =
                StackContent::horizontal(Spacing::Tight.value(), input_actions)
                    .into_content_with_distribution(
                        ComponentId(base + 20),
                        MainAxisDistribution::End,
                    );
            children.push(Content::new(
                ComponentId(base + 26),
                HoverRevealContent::new(row, input_footnote_row, 2.0),
            ));
        }

        if !turn.attachments.is_empty() {
            let mut att_items = Vec::new();
            for attachment in &turn.attachments {
                let id = ComponentId(self.next_tool_id);
                self.next_tool_id += 1;
                let pill = if let Some(key) = &attachment.key {
                    let action = match &attachment.preview {
                        None => self.locale.text("Preview", "预览"),
                        Some(AttachmentPreview::Failed(_)) => {
                            self.locale.text("Retry preview", "重试预览")
                        }
                        Some(_) => self.locale.text("Hide", "收起"),
                    };
                    let label = format!("{} · {action}", attachment.label);
                    let mut button = Button::icon_label("tekes-attach", label.clone())
                        .unwrap_or_else(|_| Button::new(label));
                    button.set_variant(ButtonVariant::Secondary);
                    self.attachment_targets.insert(id, key.clone());
                    self.turn_tool_action_ids
                        .entry(turn.turn_key.clone())
                        .or_default()
                        .push(id);
                    Content::new(id, button)
                } else {
                    let row_id = ComponentId(self.next_tool_id);
                    let icon_id = ComponentId(self.next_tool_id + 1);
                    let text_id = ComponentId(self.next_tool_id + 2);
                    self.next_tool_id += 3;
                    card_panel(
                        id,
                        secondary_icon_row(
                            row_id,
                            icon_id,
                            text_id,
                            "tekes-attach",
                            attachment.label.clone(),
                        ),
                        Insets::new(4.0, 8.0, 4.0, 8.0),
                    )
                };
                let pill_row_id = ComponentId(self.next_tool_id);
                self.next_tool_id += 1;
                att_items.push(
                    StackContent::horizontal(0.0, vec![pill])
                        .into_content_with_distribution(pill_row_id, MainAxisDistribution::End),
                );
                if let Some(preview) = &attachment.preview {
                    let preview_id = ComponentId(self.next_tool_id);
                    let card_id = ComponentId(self.next_tool_id + 1);
                    let preview_row_id = ComponentId(self.next_tool_id + 2);
                    self.next_tool_id += 3;
                    let inner = match preview {
                        AttachmentPreview::Text(s) => {
                            let mut field = TextFieldContent::read_only_content(
                                attachment.label.clone(),
                                s,
                                tekes_ui_tokens::proposal::TextRole::UiSecondary,
                            )
                            .with_viewport(TextViewport::Grow {
                                min: 0.0,
                                max: 180.0,
                            });
                            field.set_scroll_policy(ScrollPolicy::Disabled, ScrollPolicy::Auto);
                            field.set_scrollbar_visibility(false, true);
                            Content::new(preview_id, field)
                        }
                        AttachmentPreview::Failed(s) => {
                            Content::new(preview_id, secondary_text(s.clone()))
                        }
                        AttachmentPreview::Loading => Content::new(
                            preview_id,
                            secondary_text(self.locale.text("Loading…", "加载中…").to_owned()),
                        ),
                        AttachmentPreview::Image { width, height } => {
                            let scale = (480.0 / (*width as f32))
                                .min(320.0 / (*height as f32))
                                .min(1.0);
                            let size = Size::new(*width as f32 * scale, *height as f32 * scale);
                            let image = ImageContent::loading(
                                size,
                                ImageSemantics::Alternative(attachment.label.clone()),
                            )
                            .expect("validated image metadata");
                            self.preview_mount = Some((preview_id, ComponentId(base + 16)));
                            Content::new(preview_id, image)
                        }
                    };
                    let preview_card =
                        card_panel(card_id, inner, Insets::new(8.0, 10.0, 8.0, 10.0));
                    att_items.push(
                        StackContent::horizontal(0.0, vec![preview_card])
                            .into_content_with_distribution(
                                preview_row_id,
                                MainAxisDistribution::End,
                            ),
                    );
                }
            }
            children.push(Content::new(
                ComponentId(base + 19),
                StackContent::vertical(Spacing::Tight.value(), att_items),
            ));
        }

        if turn.show_thinking {
            children.push(Content::new(
                ComponentId(base + 9),
                secondary_text(self.locale.text("Thinking…", "思考中…")),
            ));
        }
        let activity_title = turn.activity_title(self.locale);
        if !activity_title.is_empty() {
            let toggle_id = ComponentId(base + 5);
            self.turn_toggle_ids
                .insert(turn.turn_key.clone(), toggle_id);
            self.activity_toggle_targets
                .insert(toggle_id, turn.turn_key.clone());
            let chevron = if expanded { "⌄" } else { "›" };
            let title_label = format!("{activity_title}  {chevron}");
            let toggle_inner = StackContent::horizontal(
                0.0,
                vec![Content::new(
                    ComponentId(base + 6),
                    secondary_text(title_label),
                )],
            )
            .into_content_with_padding(ComponentId(base + 10), Insets::new(3.0, 8.0, 3.0, 8.0));
            let mut toggle_btn = Button::new(toggle_inner)
                .with_accessible_name(activity_title)
                .with_frame_policy(ButtonFramePolicy::Exact);
            toggle_btn.set_variant(ButtonVariant::Quiet);
            let toggle_row = Content::new(
                ComponentId(base + 4),
                StackContent::horizontal(0.0, vec![Content::new(toggle_id, toggle_btn)]),
            );
            children.push(toggle_row);

            if expanded {
                let mut detail_children = Vec::new();
                if !turn.reasoning_parts.is_empty() {
                    let mut header_items = vec![Content::new(
                        ComponentId(base + 14),
                        caption_text(self.locale.text("Reasoning", "推理过程")),
                    )];
                    if let Some(dur) = &turn.reasoning_duration {
                        header_items.push(Content::new(
                            ComponentId(base + 15),
                            caption_text(dur.clone()),
                        ));
                    }
                    let header_row = StackContent::horizontal(Spacing::Tight.value(), header_items)
                        .into_content_with_distribution(
                            ComponentId(base + 13),
                            MainAxisDistribution::SpaceBetween,
                        );
                    let mut reasoning = TextFieldContent::read_only_content(
                        self.locale.text("Reasoning", "推理过程"),
                        &turn.reasoning_parts.join("\n\n"),
                        proposal::TextRole::UiSecondary,
                    )
                    .with_viewport(TextViewport::Grow { min: 0., max: 180. });
                    reasoning.set_scroll_policy(ScrollPolicy::Disabled, ScrollPolicy::Auto);
                    reasoning.set_scrollbar_visibility(false, true);
                    let reasoning_stack = Content::new(
                        ComponentId(base + 12),
                        StackContent::vertical(
                            Spacing::Tight.value(),
                            vec![header_row, Content::new(ComponentId(base + 8), reasoning)],
                        ),
                    );
                    detail_children.push(AccentPanel::content(
                        ComponentId(base + 11),
                        reasoning_stack,
                    ));
                }
                for tool in &turn.tools {
                    let action_target = if let Some(path) = &tool.artifact_path {
                        Some(TranscriptToolTarget::Artifact(path.clone()))
                    } else if tool.is_subagent {
                        Some(TranscriptToolTarget::Subagent {
                            call_id: tool.tool_id.clone(),
                            title: tool.header.clone(),
                        })
                    } else {
                        None
                    };
                    if let Some(target) = action_target {
                        let btn_id = ComponentId(self.next_tool_id);
                        let row_id = ComponentId(self.next_tool_id + 1);
                        let icon_id = ComponentId(self.next_tool_id + 2);
                        let text_id = ComponentId(self.next_tool_id + 3);
                        self.next_tool_id = self.next_tool_id.saturating_add(4);
                        let row_content = secondary_icon_row(
                            row_id,
                            icon_id,
                            text_id,
                            &tool.icon_name,
                            tool.header.clone(),
                        );
                        let mut btn = Button::new(row_content)
                            .with_accessible_name(&tool.header)
                            .with_frame_policy(ButtonFramePolicy::Exact);
                        btn.set_variant(ButtonVariant::Quiet);
                        self.tool_action_targets.insert(btn_id, target);
                        self.turn_tool_action_ids
                            .entry(turn.turn_key.clone())
                            .or_default()
                            .push(btn_id);
                        detail_children.push(Content::new(btn_id, btn));
                    } else {
                        let row_id = ComponentId(self.next_tool_id);
                        let icon_id = ComponentId(self.next_tool_id + 1);
                        let text_id = ComponentId(self.next_tool_id + 2);
                        self.next_tool_id = self.next_tool_id.saturating_add(4);
                        detail_children.push(secondary_icon_row(
                            row_id,
                            icon_id,
                            text_id,
                            &tool.icon_name,
                            tool.header.clone(),
                        ));
                    }
                    if let Some(card) = &tool.card {
                        if let Some(card_content) =
                            build_tool_card_content(card, self.locale, &mut self.next_tool_id)
                        {
                            detail_children.push(card_content);
                        }
                    } else if !tool.detail_sections.is_empty() {
                        let mut sec_rows = Vec::new();
                        for (title, body) in &tool.detail_sections {
                            let sec_id = ComponentId(self.next_tool_id);
                            self.next_tool_id = self.next_tool_id.saturating_add(2);
                            sec_rows.push(Content::new(
                                sec_id,
                                secondary_text(format!("{title}: {body}")),
                            ));
                        }
                        let sec_stack_id = ComponentId(self.next_tool_id);
                        self.next_tool_id = self.next_tool_id.saturating_add(2);
                        detail_children.push(
                            StackContent::vertical(4.0, sec_rows).into_content_with_padding(
                                sec_stack_id,
                                Insets::new(0.0, 0.0, 4.0, 20.0),
                            ),
                        );
                    }
                }
                let detail_stack = StackContent::vertical(6.0, detail_children)
                    .into_content_with_padding(
                        ComponentId(base + 7),
                        Insets::new(2.0, 0.0, 6.0, 12.0),
                    );
                children.push(detail_stack);
            }
        }

        let mut assistant_rich: Option<Content> = None;
        if !turn.assistant_markdown.is_empty() {
            self.rich_doc_revision = self.rich_doc_revision.saturating_add(1).max(1);
            let rich_id = ComponentId(base + 16);
            let doc = RichDocument::from_styled_markdown(&turn.assistant_markdown);
            let rich = RichContent::new(
                format!("turn-rich-{dest_key}-{}", turn.turn_key),
                self.rich_doc_revision,
                doc,
            )
            .expect("valid turn RichContent")
            .with_markdown_preferences();
            self.turn_rich_ids.insert(turn.turn_key.clone(), rich_id);
            if turn.is_settled_output {
                assistant_rich = Some(Content::new(rich_id, rich));
            } else {
                children.push(Content::new(rich_id, rich));
            }
        }

        if let Some(err) = &turn.error_text {
            let notice = BannerContent::new(
                self.locale.text("Turn error", "对话错误"),
                Banner {
                    message: err.clone(),
                    tone: NoticeTone::Error,
                    dismissible: false,
                    visible: true,
                },
                ComponentId(base + 18),
            )
            .expect("valid error BannerContent");
            children.push(Content::new(ComponentId(base + 17), notice));
        } else if let Some(info) = &turn.info_text {
            let notice = BannerContent::new(
                self.locale.text("Search status", "搜索结果"),
                Banner {
                    message: info.clone(),
                    tone: NoticeTone::Info,
                    dismissible: false,
                    visible: true,
                },
                ComponentId(base + 18),
            )
            .expect("valid info BannerContent");
            children.push(Content::new(ComponentId(base + 17), notice));
        }

        if turn.is_settled_output {
            let (
                row_id,
                copy_btn_id,
                copy_icon_id,
                up_btn_id,
                up_icon_id,
                down_btn_id,
                down_icon_id,
                fork_btn_id,
                fork_icon_id,
            ) = if turn.is_latest_settled {
                (
                    TRANSCRIPT_FOOTNOTE_ROW_ID,
                    TRANSCRIPT_COPY_BTN_ID,
                    TRANSCRIPT_COPY_ICON_ID,
                    TRANSCRIPT_UP_BTN_ID,
                    TRANSCRIPT_UP_ICON_ID,
                    TRANSCRIPT_DOWN_BTN_ID,
                    TRANSCRIPT_DOWN_ICON_ID,
                    TRANSCRIPT_FORK_BTN_ID,
                    TRANSCRIPT_FORK_ICON_ID,
                )
            } else {
                (
                    ComponentId(base + 30),
                    ComponentId(base + 31),
                    ComponentId(base + 32),
                    ComponentId(base + 33),
                    ComponentId(base + 34),
                    ComponentId(base + 35),
                    ComponentId(base + 36),
                    ComponentId(base + 37),
                    ComponentId(base + 38),
                )
            };
            let copy_confirmed = self.copied_button.is_some_and(|(id, at)| {
                id == copy_btn_id && at.elapsed() < Duration::from_millis(1500)
            });
            let copy_btn = icon_button(
                copy_icon_id,
                if copy_confirmed {
                    "tekes-confirm"
                } else {
                    "tekes-copy"
                },
                if copy_confirmed {
                    self.locale.text("Copied", "已复制")
                } else {
                    self.locale.text("Copy", "复制")
                },
            );
            self.copy_button_icons.insert(copy_btn_id, copy_icon_id);
            self.footnote_actions.insert(
                copy_btn_id,
                FootnoteAction::Copy(turn.assistant_markdown.clone()),
            );
            footnote_ids.push(copy_btn_id);

            let mut row_items = vec![Content::new(copy_btn_id, copy_btn).preserving_focus()];

            if turn.can_feedback {
                let rating = self.turn_feedback_ratings.get(&turn.turn_key).copied();
                let up_selected = rating == Some(SessionMessageFeedbackRating::Positive);
                let down_selected = rating == Some(SessionMessageFeedbackRating::Negative);
                let mut up_btn = icon_button(
                    up_icon_id,
                    if up_selected {
                        "tekes-thumbs-up-fill"
                    } else {
                        "tekes-thumbs-up"
                    },
                    self.locale.text("Good response", "赞成此回复"),
                );
                up_btn.set_selected(up_selected);
                let mut down_btn = icon_button(
                    down_icon_id,
                    if down_selected {
                        "tekes-thumbs-down-fill"
                    } else {
                        "tekes-thumbs-down"
                    },
                    self.locale.text("Bad response", "不赞成此回复"),
                );
                down_btn.set_selected(down_selected);
                self.footnote_actions.insert(
                    up_btn_id,
                    FootnoteAction::Feedback {
                        turn_key: turn.turn_key.clone(),
                        positive: true,
                    },
                );
                self.footnote_actions.insert(
                    down_btn_id,
                    FootnoteAction::Feedback {
                        turn_key: turn.turn_key.clone(),
                        positive: false,
                    },
                );
                self.turn_feedback_controls.insert(
                    turn.turn_key.clone(),
                    (up_btn_id, up_icon_id, down_btn_id, down_icon_id),
                );
                footnote_ids.extend([up_btn_id, down_btn_id]);
                row_items.push(Content::new(up_btn_id, up_btn).preserving_focus());
                row_items.push(Content::new(down_btn_id, down_btn).preserving_focus());
            }

            if turn.can_fork {
                let fork_btn = icon_button(
                    fork_icon_id,
                    "tekes-fork",
                    self.locale.text("Fork thread", "分叉对话"),
                );
                self.footnote_actions.insert(
                    fork_btn_id,
                    FootnoteAction::Fork {
                        turn_key: turn.turn_key.clone(),
                    },
                );
                footnote_ids.push(fork_btn_id);
                row_items.push(Content::new(fork_btn_id, fork_btn).preserving_focus());
            }
            if let Some(ended_at_ms) = turn.output_ended_at_ms
                && let Some(ts) = format_day_clock_time(ended_at_ms, self.locale)
            {
                row_items.push(Content::new(ComponentId(base + 39), caption_text(ts)));
            }
            let footnote_row = Content::new(
                row_id,
                StackContent::horizontal(Spacing::Tight.value(), row_items),
            );
            if let Some(rich_node) = assistant_rich {
                let wrap = Content::new(
                    ComponentId(base + 40),
                    HoverRevealContent::new(rich_node, footnote_row, 2.0),
                );
                let insert_at = if turn.error_text.is_some() || turn.info_text.is_some() {
                    children.len().saturating_sub(1)
                } else {
                    children.len()
                };
                children.insert(insert_at, wrap);
            } else {
                let placeholder = Content::new(
                    ComponentId(base + 41),
                    StackContent::vertical(0.0, Vec::new()),
                );
                children.push(Content::new(
                    ComponentId(base + 40),
                    HoverRevealContent::new(placeholder, footnote_row, 0.0),
                ));
            }
        }

        if !footnote_ids.is_empty() {
            self.turn_footnote_ids
                .insert(turn.turn_key.clone(), footnote_ids);
        }

        Content::new(root_id, StackContent::vertical(10.0, children))
    }

    fn sync_header_slot(&mut self, host: &mut ContentHost, snapshot: &RunSnapshot) {
        let has_run_selection = matches!(
            snapshot.selection.as_ref().map(|s| &s.destination),
            Some(tekes_agent_presentation::ComposerDestination::Run { .. })
        );
        let notice_text: Option<String> = if self.show_setup {
            Some(
                self.locale
                    .text(
                        "Set up an agent in Settings to start a conversation.",
                        "请先在设置中配置智能体，再开始对话。",
                    )
                    .to_owned(),
            )
        } else {
            match snapshot.connection.phase {
                ConnectionPhase::Connected => None,
                ConnectionPhase::Connecting => {
                    if has_run_selection && snapshot.connection.history_is_stale {
                        Some(
                            if self.history_cached {
                                self.locale.text(
                                    "Connecting to endpoint… Viewing cached history (read-only).",
                                    "正在连接，当前只读显示缓存记录。",
                                )
                            } else {
                                self.locale.text("Connecting to endpoint…", "正在连接…")
                            }
                            .to_owned(),
                        )
                    } else {
                        None
                    }
                }
                ConnectionPhase::Reconnecting => Some(
                    self.locale
                        .text(
                            "Reconnecting to runtime… Viewing cached history (read-only).",
                            "正在重新连接，当前只读显示缓存记录。",
                        )
                        .to_owned(),
                ),
                ConnectionPhase::Failed => {
                    if !self.can_reconnect && !has_run_selection {
                        let raw = snapshot.connection.message.as_deref().unwrap_or("");
                        if raw.trim().is_empty() || raw.trim().eq_ignore_ascii_case("unconfigured")
                        {
                            Some(
                                self.locale
                                    .text(
                                        "No agent configured. Open Settings to set up an agent.",
                                        "尚未配置智能体，请在设置中完成配置。",
                                    )
                                    .to_owned(),
                            )
                        } else {
                            snapshot.connection.message.clone()
                        }
                    } else if self.history_cached && has_run_selection {
                        Some(
                            self.locale
                                .text(
                                    "Endpoint offline (read-only) — viewing cached history.",
                                    "端点已离线，当前只读显示缓存记录。",
                                )
                                .to_owned(),
                        )
                    } else {
                        Some(
                            self.locale
                                .text("Endpoint offline (read-only).", "端点已离线（只读）。")
                                .to_owned(),
                        )
                    }
                }
                ConnectionPhase::Degraded => Some(
                    self.locale
                        .text("Connection degraded (read-only).", "连接不稳定（只读）。")
                        .to_owned(),
                ),
                ConnectionPhase::Stopped => Some(
                    self.locale
                        .text(
                            "Session connection stopped (read-only).",
                            "对话连接已停止（只读）。",
                        )
                        .to_owned(),
                ),
            }
        };
        let is_uncached_offline = !self.show_setup
            && has_run_selection
            && !self.history_cached
            && snapshot.connection.phase != ConnectionPhase::Connected;
        let has_earlier = snapshot.transcript.has_more_before;
        let connected = snapshot.connection.phase == ConnectionPhase::Connected;
        let has_turns =
            !snapshot.transcript.items.is_empty() || !snapshot.transcript.turns.is_empty();
        let sig = format!(
            "{notice_text:?}:{:?}:{:?}:{has_earlier}:{}:{}:{}:{has_turns}",
            self.session_error,
            self.navigation_notice,
            is_uncached_offline,
            self.can_reconnect,
            connected
        );
        if sig == self.last_notice_sig {
            return;
        }
        self.last_notice_sig = sig;
        self.last_has_earlier = has_earlier;

        let mut children = Vec::new();
        if let Some(msg) = &self.navigation_notice {
            children.push(card_panel(
                TRANSCRIPT_NAV_NOTICE_PANEL_ID,
                Content::new(TRANSCRIPT_NAV_NOTICE_TEXT_ID, secondary_text(msg.clone())),
                Insets::new(8.0, 12.0, 8.0, 12.0),
            ));
        }
        if self.show_setup
            && !has_turns
            && self.session_error.is_none()
            && self.navigation_notice.is_none()
        {
            let empty = EmptyStateContent::new(
                self.locale.text("Agent setup", "智能体配置"),
                EmptyState {
                    title: self
                        .locale
                        .text("No agent configured", "尚未配置智能体")
                        .to_owned(),
                    detail: self
                        .locale
                        .text(
                            "Set up an agent in Settings to start a conversation.",
                            "请先在设置中配置智能体，再开始对话。",
                        )
                        .to_owned(),
                    action: None,
                },
                TRANSCRIPT_EMPTY_STATE_PROXY_ID,
            )
            .expect("valid unconfigured EmptyStateContent");
            let mut settings_btn = Button::new(self.locale.text("Open Settings", "打开设置"));
            settings_btn.set_variant(ButtonVariant::Primary);
            children.push(Content::new(
                TRANSCRIPT_NOTICE_SLOT_ID,
                StackContent::vertical(
                    Spacing::Regular.value(),
                    vec![
                        Content::new(TRANSCRIPT_EMPTY_STATE_ID, empty),
                        Content::new(TRANSCRIPT_SETTINGS_BTN_ID, settings_btn),
                    ],
                ),
            ));
        } else if let Some(msg) = notice_text {
            let mut row_children =
                vec![Content::new(TRANSCRIPT_NOTICE_TEXT_ID, secondary_text(msg))];
            if self.show_setup {
                let mut button = Button::new(self.locale.text("Open Settings", "打开设置"));
                button.set_variant(ButtonVariant::Primary);
                row_children.push(Content::new(TRANSCRIPT_SETTINGS_BTN_ID, button));
            } else if self.can_reconnect {
                let mut reconnect_btn = Button::new(self.locale.text("Reconnect", "重新连接"));
                reconnect_btn.set_variant(ButtonVariant::Primary);
                row_children.push(Content::new(TRANSCRIPT_RECONNECT_BTN_ID, reconnect_btn));
            }
            let row = StackContent::horizontal(Spacing::Tight.value(), row_children)
                .with_flexible_child(TRANSCRIPT_NOTICE_TEXT_ID)
                .into_content_with_distribution(
                    TRANSCRIPT_NOTICE_SLOT_ID,
                    MainAxisDistribution::SpaceBetween,
                );
            children.push(card_panel(
                TRANSCRIPT_NOTICE_PANEL_ID,
                row,
                Insets::new(8.0, 12.0, 8.0, 12.0),
            ));
        }

        if is_uncached_offline {
            children.push(card_panel(
                TRANSCRIPT_UNCACHED_PANEL_ID,
                Content::new(
                    TRANSCRIPT_UNCACHED_TEXT_ID,
                    secondary_text(
                        self.locale.text("Messages for this session are not cached locally. Reconnect to load history.", "本地没有缓存此对话的消息，重新连接后可加载历史记录。"),
                    ),
                ),
                Insets::new(8.0, 12.0, 8.0, 12.0),
            ));
        }

        if let Some(err) = &self.session_error {
            children.push(card_panel(
                TRANSCRIPT_ERROR_PANEL_ID,
                Content::new(TRANSCRIPT_STATUS_ID, secondary_text(err.clone())),
                Insets::new(8.0, 12.0, 8.0, 12.0),
            ));
        }

        if has_earlier {
            let row_child = if connected {
                let mut earlier_btn = Button::new(
                    self.locale
                        .text("↑ Load earlier messages", "↑ 加载更早的消息"),
                );
                earlier_btn.set_variant(ButtonVariant::Secondary);
                Content::new(TRANSCRIPT_EARLIER_BTN_ID, earlier_btn)
            } else {
                Content::new(
                    TRANSCRIPT_OFFLINE_EARLIER_ID,
                    secondary_text(self.locale.text(
                        "Earlier messages are not cached locally — reconnect to load more.",
                        "本地没有缓存更早的消息，重新连接后可加载。",
                    )),
                )
            };
            let row = StackContent::horizontal(0.0, vec![row_child])
                .into_content_with_distribution(
                    TRANSCRIPT_EARLIER_ROW_ID,
                    MainAxisDistribution::Center,
                );
            children.push(row);
        }

        if children.is_empty() {
            if host.get(TRANSCRIPT_HEADER_ID).is_some() {
                let _ = host.remove(TRANSCRIPT_HEADER_ID);
            }
        } else {
            if host.get(TRANSCRIPT_HEADER_ID).is_none() {
                let header = Content::new(
                    TRANSCRIPT_HEADER_ID,
                    StackContent::vertical(Spacing::Tight.value(), children),
                );
                if host.insert(TRANSCRIPT_SCROLL_INNER_ID, header).is_ok() {
                    let _ = host.reorder(
                        TRANSCRIPT_SCROLL_INNER_ID,
                        &[
                            TRANSCRIPT_HEADER_ID,
                            TRANSCRIPT_TURNS_STACK_ID,
                            TRANSCRIPT_ACTIONABLES_STACK_ID,
                        ],
                    );
                }
            } else {
                replace_stack_children(host, TRANSCRIPT_HEADER_ID, children);
            }
        }
    }

    pub fn sync_jump_pill(&mut self, host: &mut ContentHost) {
        let following = Self::is_following_latest(host).unwrap_or(true);
        if following == self.last_following {
            return;
        }
        self.last_following = following;
        if following {
            replace_stack_children(host, TRANSCRIPT_LATEST_SLOT_ID, Vec::new());
        } else {
            let label = self.locale.text("Jump to latest", "跳至最新消息");
            let mut btn = Button::new(plain_icon(TRANSCRIPT_LATEST_ICON_ID, "tekes-jump-bottom"))
                .with_accessible_name(label)
                .with_help(label)
                .with_circular(true);
            btn.set_variant(ButtonVariant::Quiet);
            btn.set_toolbar_icon_slot(true);
            let surface = Content::new(
                TRANSCRIPT_LATEST_SURFACE_ID,
                FloatingSurface::new(
                    Content::new(TRANSCRIPT_LATEST_BTN_ID, btn).preserving_focus(),
                )
                .with_padding(Insets::ZERO)
                .with_viewport_margin(0.0)
                .with_circular(true),
            );
            replace_stack_children(host, TRANSCRIPT_LATEST_SLOT_ID, vec![surface]);
        }
    }

    pub fn set_attachment_preview(&mut self, preview: Option<(AttachmentKey, AttachmentPreview)>) {
        self.preview = preview;
    }

    pub fn preview_mount(&self) -> Option<(ComponentId, ComponentId)> {
        self.preview_mount
    }

    pub fn attachment_request(
        &self,
        host: &ContentHost,
        records: &[ContentActionRecord],
        snapshot: &RunSnapshot,
    ) -> Option<AttachmentKey> {
        if snapshot
            .selection
            .as_ref()
            .is_none_or(|s| s.destination.storage_key() != self.last_dest_key)
        {
            return None;
        }
        records
            .iter()
            .filter(|r| {
                matches!(r.action.kind, ContentActionKind::Activate)
                    && host
                        .get(r.action.target)
                        .is_some_and(|node| node.mount_identity() == r.mount)
            })
            .find_map(|r| self.attachment_targets.get(&r.action.target).cloned())
    }

    fn sync_turns(&mut self, host: &mut ContentHost, snapshot: &RunSnapshot, dest_key: &str) {
        let waiting_turn = snapshot
            .live_presentation_turn()
            .filter(|_| {
                !self.show_reasoning
                    && self.session_error.is_none()
                    && snapshot
                        .run
                        .as_ref()
                        .is_some_and(|run| run.phase == RunPhase::Running && run.error.is_none())
            })
            .map(|turn| turn.id.as_str());
        let turns = collect_turn_models(
            snapshot,
            &self.search_query,
            self.show_reasoning,
            waiting_turn,
            self.locale,
        );
        let reading_key = format!("transcript:{dest_key}:q:{}", self.search_query);

        let mut desired_keys = Vec::with_capacity(turns.len());
        let mut desired_sigs = BTreeMap::new();
        let mut turn_ids = Vec::with_capacity(turns.len());

        for mut turn in turns {
            if let Some((key, preview)) = &self.preview
                && let Some(a) = turn
                    .attachments
                    .iter_mut()
                    .find(|a| a.key.as_ref() == Some(key))
            {
                a.preview = Some(preview.clone());
            }
            turn.can_feedback = self.can_feedback
                && self
                    .feedback_eligible_turns
                    .as_ref()
                    .is_none_or(|eligible| eligible.contains(&turn.turn_key));
            turn.can_fork = self.can_fork;
            let slot = self.slot_for_turn(&turn.turn_key);
            let expanded = self.default_expand_thinking
                ^ self.expanded_activity_turns.contains(&turn.turn_key);
            desired_keys.push(turn.turn_key.clone());
            desired_sigs.insert(turn.turn_key.clone(), (turn, expanded));
            turn_ids.push(ComponentId(
                TRANSCRIPT_TURN_BASE + slot * TRANSCRIPT_TURN_STRIDE,
            ));
        }

        let switched_doc = self.selected_key != reading_key || self.doc_version.is_none();
        if switched_doc {
            let stale_keys: Vec<String> = self.mounted_turn_sigs.keys().cloned().collect();
            for key in stale_keys {
                self.release_turn_metadata(&key);
            }
            self.mounted_turn_sigs.clear();
            self.mounted_turn_order.clear();

            let mut built_turns = Vec::with_capacity(desired_keys.len());
            for key in &desired_keys {
                let (turn, expanded) = &desired_sigs[key];
                built_turns.push(self.build_turn_content(dest_key, turn, *expanded));
            }
            let rev = self.next_doc_revision(&reading_key);
            if let Ok((ver, ())) = host.set_scroll_reading_document(
                TRANSCRIPT_SCROLL_ID,
                reading_key.clone(),
                rev,
                turn_ids,
                move |h| {
                    replace_stack_children(h, TRANSCRIPT_TURNS_STACK_ID, built_turns);
                },
            ) {
                self.doc_version = Some(ver);
                self.selected_key = reading_key.clone();
                self.last_dest_key = dest_key.to_owned();
                self.mounted_turn_sigs = desired_sigs;
                self.mounted_turn_order = desired_keys;
                self.mounted_rich_ids = self
                    .mounted_turn_order
                    .iter()
                    .filter_map(|k| self.turn_rich_ids.get(k).copied())
                    .collect();
                if self.seen_doc_keys.insert(reading_key) {
                    Self::follow_latest(host);
                }
            }
            return;
        }

        let removed_keys: Vec<String> = self
            .mounted_turn_order
            .iter()
            .filter(|k| !desired_sigs.contains_key(k.as_str()))
            .cloned()
            .collect();

        let mut changed_indices = Vec::new();
        for (idx, key) in desired_keys.iter().enumerate() {
            let same = self
                .mounted_turn_sigs
                .get(key)
                .is_some_and(|prev| prev == &desired_sigs[key]);
            if !same {
                changed_indices.push(idx);
            }
        }
        let order_changed = self.mounted_turn_order != desired_keys;

        if removed_keys.is_empty() && changed_indices.is_empty() && !order_changed {
            return;
        }

        let mut remove_ids = Vec::new();
        for key in &removed_keys {
            self.release_turn_metadata(key);
            if let Some(&slot) = self.turn_key_to_slot.get(key) {
                remove_ids.push(ComponentId(
                    TRANSCRIPT_TURN_BASE + slot * TRANSCRIPT_TURN_STRIDE,
                ));
            }
        }
        for &idx in &changed_indices {
            let (turn, _) = &desired_sigs[&desired_keys[idx]];
            if self.mounted_turn_sigs.contains_key(&turn.turn_key) {
                self.release_turn_metadata(&turn.turn_key);
                let slot = self.slot_for_turn(&turn.turn_key);
                remove_ids.push(ComponentId(
                    TRANSCRIPT_TURN_BASE + slot * TRANSCRIPT_TURN_STRIDE,
                ));
            }
        }
        let mut insert_contents = Vec::with_capacity(changed_indices.len());
        for &idx in &changed_indices {
            let (turn, expanded) = &desired_sigs[&desired_keys[idx]];
            insert_contents.push(self.build_turn_content(dest_key, turn, *expanded));
        }

        let Some(expected) = self.doc_version.clone() else {
            return;
        };
        let rev = self.next_doc_revision(&reading_key);
        let reorder_ids = turn_ids.clone();
        if let Ok((ver, ())) = host.update_scroll_reading_document(
            TRANSCRIPT_SCROLL_ID,
            &expected,
            rev,
            turn_ids,
            move |h| {
                for id in remove_ids {
                    let _ = h.remove(id);
                }
                for content in insert_contents {
                    let _ = h.insert(TRANSCRIPT_TURNS_STACK_ID, content);
                }
                let _ = h.reorder(TRANSCRIPT_TURNS_STACK_ID, &reorder_ids);
            },
        ) {
            self.doc_version = Some(ver);
            self.mounted_turn_sigs = desired_sigs;
            self.mounted_turn_order = desired_keys;
            self.mounted_rich_ids = self
                .mounted_turn_order
                .iter()
                .filter_map(|k| self.turn_rich_ids.get(k).copied())
                .collect();
        }
    }

    pub fn sync(
        &mut self,
        host: &mut ContentHost,
        snapshot: &RunSnapshot,
        actionables: &[ActionablePrompt],
        _width_mode: ResponsiveWidthMode,
    ) {
        let dest_key = snapshot
            .selection
            .as_ref()
            .map(|s| s.destination.storage_key())
            .unwrap_or_default();

        if let Some(search) = host
            .get(TRANSCRIPT_SEARCH_ID)
            .and_then(|c| c.component::<SearchFieldContent>())
        {
            self.search_query = search.query().to_owned();
        }

        self.sync_header_slot(host, snapshot);
        self.sync_turns(host, snapshot, &dest_key);
        self.sync_jump_pill(host);
        self.sync_actionables(host, actionables);
    }

    fn sync_actionables(&mut self, host: &mut ContentHost, actionables: &[ActionablePrompt]) {
        if self.rendered_actionables == actionables {
            return;
        }
        actionables.clone_into(&mut self.rendered_actionables);
        self.choice_bindings.clear();

        let mut next_id = TRANSCRIPT_ACTIONABLE_BASE;
        let mut alloc_id = || {
            let id = ComponentId(next_id);
            next_id += 1;
            id
        };

        let mut cards = Vec::new();
        for prompt in actionables {
            let title_id = alloc_id();
            let detail_id = alloc_id();
            let buttons_row_id = alloc_id();
            let stack_id = alloc_id();
            let card_id = alloc_id();

            let mut buttons = Vec::new();
            for (choice_index, choice) in prompt.choices.iter().enumerate() {
                let btn_id = alloc_id();
                self.choice_bindings.insert(
                    btn_id,
                    ActionableChoiceBinding {
                        scope: prompt.scope().clone(),
                        actionable_id: prompt.id().to_owned(),
                        revision: prompt.revision(),
                        choice_index,
                    },
                );
                let mut btn = Button::new(choice.label.clone());
                btn.set_variant(if choice.id == "allow" || choice.id == "option-0" {
                    ButtonVariant::Primary
                } else if choice.id == "deny" || choice.id == "reject" {
                    ButtonVariant::Destructive
                } else {
                    ButtonVariant::Secondary
                });
                buttons.push(Content::new(btn_id, btn));
            }

            let mut card_children = vec![Content::new(title_id, label_text(&prompt.title))];
            if !prompt.detail.trim().is_empty() {
                card_children.push(Content::new(detail_id, secondary_text(&prompt.detail)));
            }
            card_children.push(Content::new(
                buttons_row_id,
                StackContent::horizontal(Spacing::Tight.value(), buttons),
            ));

            let body = Content::new(
                stack_id,
                StackContent::vertical(Spacing::Tight.value(), card_children),
            );
            cards.push(card_panel(
                card_id,
                body,
                Insets::new(12.0, 14.0, 12.0, 14.0),
            ));
        }

        replace_stack_children(host, TRANSCRIPT_ACTIONABLES_STACK_ID, cards);
    }

    pub fn handle_actions(
        &mut self,
        host: &mut ContentHost,
        snapshot: &RunSnapshot,
        records: &[ContentActionRecord],
    ) -> Vec<TranscriptIntent> {
        let mut out = Vec::new();
        let mut toggled_turn = false;

        for record in records {
            if let Some(binding) = self.choice_bindings.get(&record.action.target)
                && host
                    .get(record.action.target)
                    .is_some_and(|node| node.mount_identity() == record.mount)
                && matches!(record.action.kind, ContentActionKind::Activate)
            {
                out.push(TranscriptIntent::RespondActionable {
                    scope: binding.scope.clone(),
                    actionable_id: binding.actionable_id.clone(),
                    revision: binding.revision,
                    choice_index: binding.choice_index,
                });
                continue;
            }
            if let Some(ContentActionPayload::Search(search)) = &record.payload
                && record.action.target == TRANSCRIPT_SEARCH_ID
            {
                self.search_query = match search.kind {
                    SearchCommandKind::Submit => search.query.clone(),
                    SearchCommandKind::Clear => String::new(),
                };
                continue;
            }
            if matches!(record.action.kind, ContentActionKind::Activate) {
                if let Some(turn_key) = self
                    .activity_toggle_targets
                    .get(&record.action.target)
                    .cloned()
                {
                    if !self.expanded_activity_turns.remove(&turn_key) {
                        self.expanded_activity_turns.insert(turn_key);
                    }
                    toggled_turn = true;
                    continue;
                }
                if let Some(tool_target) = self.tool_action_targets.get(&record.action.target) {
                    match tool_target {
                        TranscriptToolTarget::Artifact(path) => {
                            out.push(TranscriptIntent::OpenToolArtifact { path: path.clone() });
                        }
                        TranscriptToolTarget::Subagent { call_id, title } => {
                            out.push(TranscriptIntent::OpenToolSubagent {
                                call_id: call_id.clone(),
                                title: title.clone(),
                            });
                        }
                    }
                    continue;
                }
                if let Some(action) = self.footnote_actions.get(&record.action.target).cloned() {
                    match action {
                        FootnoteAction::Copy(text) => {
                            self.mark_copy_confirmed(host, record.action.target);
                            out.push(TranscriptIntent::CopyText(text));
                        }
                        FootnoteAction::EditInput { turn_key, text } => {
                            out.push(TranscriptIntent::EditInput { turn_key, text });
                        }
                        FootnoteAction::Feedback { turn_key, positive } => {
                            let target_rating = if positive {
                                SessionMessageFeedbackRating::Positive
                            } else {
                                SessionMessageFeedbackRating::Negative
                            };
                            let next = if self.turn_feedback_ratings.get(&turn_key)
                                == Some(&target_rating)
                            {
                                self.turn_feedback_ratings.remove(&turn_key);
                                None
                            } else {
                                self.turn_feedback_ratings
                                    .insert(turn_key.clone(), target_rating);
                                Some(target_rating)
                            };
                            self.apply_turn_feedback_rating(host, &turn_key, next);
                            out.push(TranscriptIntent::FeedbackTurn { turn_key, positive });
                        }
                        FootnoteAction::Fork { turn_key } => {
                            out.push(TranscriptIntent::ForkTurn { turn_key });
                        }
                    }
                    continue;
                }
                match record.action.target {
                    id if id == TRANSCRIPT_EARLIER_BTN_ID => {
                        if let Some(tekes_agent_presentation::ComposerDestination::Run { scope }) =
                            snapshot.selection.as_ref().map(|s| &s.destination)
                        {
                            out.push(TranscriptIntent::LoadEarlier(scope.clone()));
                        }
                    }
                    id if id == TRANSCRIPT_LATEST_BTN_ID => {
                        Self::follow_latest(host);
                        self.sync_jump_pill(host);
                    }
                    id if id == TRANSCRIPT_SETTINGS_BTN_ID && self.show_setup => {
                        out.push(TranscriptIntent::OpenSettings)
                    }
                    id if id == TRANSCRIPT_RECONNECT_BTN_ID => {
                        out.push(TranscriptIntent::Reconnect)
                    }
                    id if id == TRANSCRIPT_COPY_BTN_ID => {
                        self.mark_copy_confirmed(host, TRANSCRIPT_COPY_BTN_ID);
                        out.push(TranscriptIntent::CopyLatest);
                    }
                    id if id == TRANSCRIPT_UP_BTN_ID => {
                        out.push(TranscriptIntent::FeedbackLatest { positive: true });
                    }
                    id if id == TRANSCRIPT_DOWN_BTN_ID => {
                        out.push(TranscriptIntent::FeedbackLatest { positive: false });
                    }
                    id if id == TRANSCRIPT_FORK_BTN_ID => out.push(TranscriptIntent::ForkLatest),
                    _ => {}
                }
            }
        }

        if toggled_turn {
            let dest_key = snapshot
                .selection
                .as_ref()
                .map(|s| s.destination.storage_key())
                .unwrap_or_else(|| self.last_dest_key.clone());
            self.sync_turns(host, snapshot, &dest_key);
        }

        out
    }

    pub fn drain_link_actions(&self, host: &mut ContentHost) -> Vec<TranscriptIntent> {
        let mut out = Vec::new();
        for &rich_id in &self.mounted_rich_ids {
            let has_links = host
                .get(rich_id)
                .and_then(|c| c.component::<RichContent>())
                .is_some_and(RichContent::has_link_actions);
            if !has_links {
                continue;
            }
            if let Some(rich) = host
                .get_mut(rich_id)
                .and_then(|c| c.component_mut::<RichContent>())
            {
                for link in rich.drain_link_actions() {
                    out.push(TranscriptIntent::OpenLink(link.target));
                }
            }
        }
        out
    }

    pub fn follow_latest(host: &mut ContentHost) {
        if let Some(scroll) = host
            .get_mut(TRANSCRIPT_SCROLL_ID)
            .and_then(|c| c.component_mut::<ScrollContent>())
        {
            scroll.follow_latest();
        }
    }

    pub fn stop_following(host: &mut ContentHost) {
        if let Some(scroll) = host
            .get_mut(TRANSCRIPT_SCROLL_ID)
            .and_then(|c| c.component_mut::<ScrollContent>())
        {
            scroll.stop_following();
        }
    }

    pub fn scroll_offset(host: &ContentHost) -> Option<f32> {
        host.get(TRANSCRIPT_SCROLL_ID)
            .and_then(|c| c.component::<ScrollContent>())
            .map(|s| s.offset().y)
    }

    pub fn is_following_latest(host: &ContentHost) -> Option<bool> {
        host.get(TRANSCRIPT_SCROLL_ID)
            .and_then(|c| c.component::<ScrollContent>())
            .map(|s| s.is_following_latest())
    }

    pub fn mounted_turn_count(&self, host: &ContentHost) -> usize {
        host.get(TRANSCRIPT_TURNS_STACK_ID)
            .and_then(|c| c.component::<StackContent>())
            .map_or(0, |stack| stack.children().len())
    }

    pub fn mounted_turn_ids(&self, host: &ContentHost) -> Vec<ComponentId> {
        host.get(TRANSCRIPT_TURNS_STACK_ID)
            .and_then(|c| c.component::<StackContent>())
            .map(|stack| stack.children().iter().map(Content::id).collect())
            .unwrap_or_default()
    }

    pub fn activity_toggle_id_for_turn_key(&self, turn_key: &str) -> Option<ComponentId> {
        self.turn_toggle_ids.get(turn_key).copied()
    }

    pub fn is_turn_activity_expanded(&self, turn_key: &str) -> bool {
        self.default_expand_thinking ^ self.expanded_activity_turns.contains(turn_key)
    }

    pub fn mounted_turn_keys(&self) -> &[String] {
        &self.mounted_turn_order
    }

    pub fn tool_action_ids_for_turn_key(&self, turn_key: &str) -> Vec<ComponentId> {
        self.turn_tool_action_ids
            .get(turn_key)
            .cloned()
            .unwrap_or_default()
    }

    pub fn last_revealed_turn_key(&self) -> Option<&str> {
        self.last_revealed_turn_key.as_deref()
    }

    pub fn reveal_turn_key(&mut self, host: &mut ContentHost, turn_key: &str) -> bool {
        self.try_reveal_turn_key(host, turn_key).is_ok()
    }

    pub fn try_reveal_turn_key(
        &mut self,
        host: &mut ContentHost,
        turn_key: &str,
    ) -> std::result::Result<(), String> {
        if !self.mounted_turn_order.iter().any(|k| k == turn_key) {
            return Err(format!("turn `{turn_key}` not in mounted_turn_order"));
        }
        let Some(&slot) = self.turn_key_to_slot.get(turn_key) else {
            return Err(format!("turn `{turn_key}` missing slot"));
        };
        let Some(doc_ver) = self.doc_version.as_ref().cloned() else {
            return Err("missing doc_version".to_owned());
        };
        let item_id = ComponentId(TRANSCRIPT_TURN_BASE + slot * TRANSCRIPT_TURN_STRIDE);
        let mut text = RevealTextAdapter;
        host.reveal_scroll_reading_item(
            TRANSCRIPT_SCROLL_ID,
            &doc_ver,
            item_id,
            ScrollRevealOptions {
                animated: false,
                ..Default::default()
            },
            &mut text,
        )
        .map_err(|err| format!("{err:?}"))?;
        Self::stop_following(host);
        self.sync_jump_pill(host);
        self.last_revealed_turn_key = Some(turn_key.to_owned());
        Ok(())
    }
}

struct RevealTextAdapter;

impl ButtonTextRenderer for RevealTextAdapter {
    fn measure(&mut self, _text: &str, _role: proposal::TextRole, _max_width: f32) -> Size {
        Size::new(0.0, 0.0)
    }

    fn draw(
        &mut self,
        _scene: &mut Scene,
        _text: &str,
        _role: proposal::TextRole,
        _rect: Rect,
        _align: ButtonTextAlign,
        _ink: tekes_ui_tokens::Rgba,
    ) {
    }
}

fn tool_wording<'a>(label: &'a str, locale: crate::AgentLocale) -> TranscriptToolRowWording<'a> {
    TranscriptToolRowWording {
        label,
        stopped: locale.text("Stopped", "已停止"),
        title_hint: None,
        detail: None,
        progress: None,
        result: None,
        settled_action: None,
    }
}

fn report_wording() -> TranscriptToolReportWording {
    TranscriptToolReportWording {
        subject_phrase: |verb, subject| format!("{verb} {subject}"),
        verb: |v| v.to_owned(),
        magnitude: |count, obj| format!("{count} {obj}"),
        join: |a, b| format!("{a} · {b}"),
    }
}

fn truncate_single_line(text: &str, max_chars: usize) -> String {
    let single: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= max_chars {
        return single;
    }
    let mut out: String = single.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn timestamp_to_ms(raw: f64) -> Option<i64> {
    if !raw.is_finite() || raw <= 0.0 {
        return None;
    }
    let ms = if raw >= 1e11 { raw } else { raw * 1000.0 };
    if ms < 0.0 || ms > (i64::MAX / 2) as f64 {
        return None;
    }
    Some(ms.round() as i64)
}

fn timestamp_ms_to_local(ms: i64) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(ms).single()
}

fn format_short_clock_time_at<Tz: TimeZone>(
    dt: DateTime<Tz>,
    locale: crate::AgentLocale,
) -> String {
    let (is_pm, hour12) = dt.hour12();
    let minute = dt.minute();
    match locale {
        crate::AgentLocale::En => {
            let period = if is_pm { "PM" } else { "AM" };
            format!("{hour12}:{minute:02} {period}")
        }
        crate::AgentLocale::ZhHans => {
            let period = if is_pm { "下午" } else { "上午" };
            format!("{period}{hour12}:{minute:02}")
        }
    }
}

fn format_short_clock_time(ms: i64, locale: crate::AgentLocale) -> Option<String> {
    let dt = timestamp_ms_to_local(ms)?;
    Some(format_short_clock_time_at(dt, locale))
}

/// Exact TekesSwift (`TurnEvaluationPresentation.dayClockTime`) formatting:
/// - `0..7` local calendar days (including today): abbreviated weekday + 12-hour clock.
/// - `>= 7` (or future): numeric month/day + 12-hour clock.
fn format_day_clock_time_at<Tz: TimeZone>(
    dt: DateTime<Tz>,
    now: DateTime<Tz>,
    locale: crate::AgentLocale,
) -> String {
    let clock = format_short_clock_time_at(dt.clone(), locale);
    let day_distance = (now.date_naive() - dt.date_naive()).num_days();
    if (0..7).contains(&day_distance) {
        let weekday = match (dt.weekday(), locale) {
            (chrono::Weekday::Mon, crate::AgentLocale::En) => "Mon",
            (chrono::Weekday::Tue, crate::AgentLocale::En) => "Tue",
            (chrono::Weekday::Wed, crate::AgentLocale::En) => "Wed",
            (chrono::Weekday::Thu, crate::AgentLocale::En) => "Thu",
            (chrono::Weekday::Fri, crate::AgentLocale::En) => "Fri",
            (chrono::Weekday::Sat, crate::AgentLocale::En) => "Sat",
            (chrono::Weekday::Sun, crate::AgentLocale::En) => "Sun",
            (chrono::Weekday::Mon, crate::AgentLocale::ZhHans) => "周一",
            (chrono::Weekday::Tue, crate::AgentLocale::ZhHans) => "周二",
            (chrono::Weekday::Wed, crate::AgentLocale::ZhHans) => "周三",
            (chrono::Weekday::Thu, crate::AgentLocale::ZhHans) => "周四",
            (chrono::Weekday::Fri, crate::AgentLocale::ZhHans) => "周五",
            (chrono::Weekday::Sat, crate::AgentLocale::ZhHans) => "周六",
            (chrono::Weekday::Sun, crate::AgentLocale::ZhHans) => "周日",
        };
        format!("{weekday} {clock}")
    } else {
        match locale {
            crate::AgentLocale::En => format!("{}/{}, {clock}", dt.month(), dt.day()),
            crate::AgentLocale::ZhHans => format!("{}月{}日 {clock}", dt.month(), dt.day()),
        }
    }
}

fn format_day_clock_time(ms: i64, locale: crate::AgentLocale) -> Option<String> {
    let dt = timestamp_ms_to_local(ms)?;
    Some(format_day_clock_time_at(dt, Local::now(), locale))
}

fn format_reasoning_duration(
    started_at: Option<f64>,
    ended_at: Option<f64>,
    locale: crate::AgentLocale,
) -> Option<String> {
    let (start, end) = (started_at?, ended_at?);
    if !start.is_finite() || !end.is_finite() || end < start {
        return None;
    }
    let elapsed_ms = end - start;
    if elapsed_ms < 100.0 {
        return None;
    }
    let total_secs = (elapsed_ms / 1000.0).round() as u64;
    if total_secs < 1 {
        let tenths = (elapsed_ms / 100.0).round() as u64;
        return Some(match locale {
            crate::AgentLocale::En => format!("0.{tenths}s"),
            crate::AgentLocale::ZhHans => format!("0.{tenths} 秒"),
        });
    }
    if total_secs < 60 {
        return Some(match locale {
            crate::AgentLocale::En => format!("{total_secs}s"),
            crate::AgentLocale::ZhHans => format!("{total_secs} 秒"),
        });
    }
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    Some(match locale {
        crate::AgentLocale::En => format!("{mins}m {secs}s"),
        crate::AgentLocale::ZhHans => format!("{mins} 分 {secs} 秒"),
    })
}

fn read_only_tool_block(id: ComponentId, name: &str, body: &str, max_height: f32) -> Content {
    let mut field =
        TextFieldContent::read_only_content(name, body, proposal::TextRole::UiSecondary)
            .with_viewport(TextViewport::Grow {
                min: 0.0,
                max: max_height,
            });
    field.set_scroll_policy(ScrollPolicy::Disabled, ScrollPolicy::Auto);
    field.set_scrollbar_visibility(false, true);
    Content::new(id, field)
}

fn build_tool_card_content(
    card: &TranscriptToolCardModel,
    locale: crate::AgentLocale,
    next_id: &mut u64,
) -> Option<Content> {
    let mut alloc = || {
        let id = ComponentId(*next_id);
        *next_id = next_id.saturating_add(1);
        id
    };
    let mut body_rows: Vec<Content> = Vec::new();
    match card {
        TranscriptToolCardModel::Terminal(term) => {
            let mut cmd_line = format!("$ {}", term.command.trim());
            if let Some(dir) = term.workdir.as_deref().filter(|d| !d.trim().is_empty()) {
                cmd_line.push_str(&format!("  ({dir})"));
            }
            let status = if term.running {
                locale.text("Running…", "运行中…").to_owned()
            } else if let Some(sig) = &term.signal {
                match locale {
                    crate::AgentLocale::En => format!("Signal {sig}"),
                    crate::AgentLocale::ZhHans => format!("信号 {sig}"),
                }
            } else if let Some(code) = term.exit_code {
                match locale {
                    crate::AgentLocale::En => format!("Exit {code}"),
                    crate::AgentLocale::ZhHans => format!("退出码 {code}"),
                }
            } else {
                locale.text("Done", "已完成").to_owned()
            };
            let cmd_id = alloc();
            let header_row = StackContent::horizontal(
                Spacing::Tight.value(),
                vec![
                    Content::new(cmd_id, label_text(truncate_single_line(&cmd_line, 90))),
                    Content::new(alloc(), caption_text(status)),
                ],
            )
            .with_flexible_child(cmd_id)
            .into_content_with_distribution(alloc(), MainAxisDistribution::SpaceBetween);
            body_rows.push(header_row);
            if let Some(output) = term
                .output
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let preview = truncate_tool_detail(output, 1600);
                body_rows.push(read_only_tool_block(
                    alloc(),
                    locale.text("Terminal output", "终端输出"),
                    &preview,
                    160.0,
                ));
            }
        }
        TranscriptToolCardModel::Read(read) => {
            let end_line = read.offset + (read.lines.len() as i64).saturating_sub(1);
            let meta = match locale {
                crate::AgentLocale::En => format!(
                    "{} · lines {}–{} of {}",
                    read.path, read.offset, end_line, read.total_lines
                ),
                crate::AgentLocale::ZhHans => format!(
                    "{} · 第 {}–{} 行（共 {} 行）",
                    read.path, read.offset, end_line, read.total_lines
                ),
            };
            body_rows.push(Content::new(alloc(), caption_text(meta)));
            if !read.lines.is_empty() {
                let snippet: String = read
                    .lines
                    .iter()
                    .take(40)
                    .map(|l| format!("{:>4} │ {}", l.number, l.text))
                    .collect::<Vec<_>>()
                    .join("\n");
                let preview = truncate_tool_detail(&snippet, 2000);
                body_rows.push(read_only_tool_block(
                    alloc(),
                    locale.text("File content", "文件内容"),
                    &preview,
                    180.0,
                ));
            }
        }
        TranscriptToolCardModel::Diff { hunks } => {
            if hunks.is_empty() {
                return None;
            }
            for hunk in hunks.iter().take(4) {
                body_rows.push(Content::new(alloc(), caption_text(hunk.path.clone())));
                let mut diff_lines = Vec::new();
                if let Some(old) = &hunk.old_text {
                    for line in old.lines().take(12) {
                        diff_lines.push(format!("- {line}"));
                    }
                }
                for line in hunk.new_text.lines().take(12) {
                    diff_lines.push(format!("+ {line}"));
                }
                if !diff_lines.is_empty() {
                    let preview = truncate_tool_detail(&diff_lines.join("\n"), 1600);
                    body_rows.push(read_only_tool_block(
                        alloc(),
                        locale.text("Diff hunk", "变更片段"),
                        &preview,
                        160.0,
                    ));
                }
            }
        }
        TranscriptToolCardModel::Search {
            result,
            truncated,
            total,
        } => {
            let suffix = if *truncated {
                locale.text(" (truncated)", "（已截断）")
            } else {
                ""
            };
            let summary = match (result, locale) {
                (TranscriptToolSearch::Matches(_), crate::AgentLocale::En) => {
                    format!("{total} matches{suffix}")
                }
                (TranscriptToolSearch::Matches(_), crate::AgentLocale::ZhHans) => {
                    format!("{total} 处匹配{suffix}")
                }
                (TranscriptToolSearch::Paths(_), crate::AgentLocale::En) => {
                    format!("{total} paths{suffix}")
                }
                (TranscriptToolSearch::Paths(_), crate::AgentLocale::ZhHans) => {
                    format!("{total} 个路径{suffix}")
                }
            };
            body_rows.push(Content::new(alloc(), caption_text(summary)));
            let mut lines = Vec::new();
            match result {
                TranscriptToolSearch::Matches(files) => {
                    for file in files.iter().take(6) {
                        for m in file.matches.iter().take(3) {
                            lines.push(format!(
                                "{}:{}: {}",
                                file.path,
                                m.line_number,
                                m.line.trim()
                            ));
                        }
                    }
                }
                TranscriptToolSearch::Paths(paths) => {
                    for path in paths.iter().take(10) {
                        lines.push(path.clone());
                    }
                }
            }
            if !lines.is_empty() {
                body_rows.push(read_only_tool_block(
                    alloc(),
                    locale.text("Search results", "搜索结果"),
                    &truncate_tool_detail(&lines.join("\n"), 1600),
                    140.0,
                ));
            }
        }
        TranscriptToolCardModel::Web { result, truncated } => {
            let suffix = if *truncated {
                locale.text(" (truncated)", "（已截断）")
            } else {
                ""
            };
            match result {
                TranscriptToolWeb::Fetch { url, status_code } => {
                    body_rows.push(Content::new(
                        alloc(),
                        caption_text(format!("{url} · HTTP {status_code}{suffix}")),
                    ));
                }
                TranscriptToolWeb::Search { sources, answer } => {
                    if let Some(ans) = answer.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        body_rows.push(Content::new(
                            alloc(),
                            secondary_text(truncate_tool_detail(ans, 600)),
                        ));
                    }
                    let mut source_lines = Vec::new();
                    for src in sources.iter().take(5) {
                        let title = src
                            .title
                            .as_deref()
                            .filter(|t| !t.trim().is_empty())
                            .unwrap_or(&src.url);
                        source_lines.push(format!("• {title} — {}", src.url));
                    }
                    if !source_lines.is_empty() {
                        body_rows.push(Content::new(
                            alloc(),
                            caption_text(format!("{}{suffix}", source_lines.join("\n"))),
                        ));
                    }
                }
            }
        }
    }
    if body_rows.is_empty() {
        return None;
    }
    let stack = Content::new(
        alloc(),
        StackContent::vertical(Spacing::Tight.value(), body_rows),
    );
    let card_panel_content = card_panel(alloc(), stack, Insets::new(8.0, 10.0, 8.0, 10.0));
    Some(
        StackContent::vertical(0.0, vec![card_panel_content])
            .into_content_with_padding(alloc(), Insets::new(0.0, 0.0, 4.0, 16.0)),
    )
}

fn tool_icon_name(tool_name: &str) -> &'static str {
    let base = tool_name
        .split('.')
        .next()
        .unwrap_or(tool_name)
        .to_ascii_lowercase();
    match base.as_str() {
        "shell" | "bash" | "pwsh" | "sh" | "zsh" | "exec" => "tekes-shell",
        "read" | "view" | "read_file" | "cat" | "list" | "ls" => "tekes-read",
        "write" | "edit" | "write_file" | "edit_file" | "patch" => "tekes-write",
        "web_search" | "search" => "tekes-web-search",
        "web_fetch" | "fetch" => "tekes-web-fetch",
        "terminal" | "command" | "run" => "tekes-command",
        "subagent" | "agent" | "task" => "tekes-task",
        _ => "tekes-tools",
    }
}

fn truncate_tool_detail(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(max_chars).collect();
    out.push_str("\n…");
    out
}

fn user_message_text(raw: &str, locale: crate::AgentLocale) -> Cow<'_, str> {
    let Some(input) = tekes_agent_presentation::presented_user_input(raw) else {
        return Cow::Borrowed(raw);
    };
    let mut parts = Vec::new();
    if !input.text.trim().is_empty() {
        parts.push(input.text);
    }
    for path in input.files {
        parts.push(format!("{} · {path}", locale.text("File", "文件")));
    }
    for annotation in input.annotations {
        let mut quote = format!("{} · {}", locale.text("Quote", "引用"), annotation.source);
        for line in annotation.excerpt.lines() {
            quote.push_str("\n│ ");
            quote.push_str(line);
        }
        if !annotation.comment.trim().is_empty() {
            quote.push_str(locale.text("\nComment · ", "\n批注 · "));
            quote.push_str(&annotation.comment);
        }
        parts.push(quote);
    }
    Cow::Owned(parts.join("\n\n"))
}

fn ends_initial_wait(item: &TranscriptItem) -> bool {
    match item.kind {
        TranscriptItemKind::Error => true,
        TranscriptItemKind::Assistant => {
            item.is_final
                || item.failure_message().is_some()
                || !item.text.trim().is_empty()
                || !item.attachments.is_empty()
                // A streamed tool reference can arrive before its full tool row.
                || item.content_blocks.iter().flatten().any(|block| match &block.content {
                    TranscriptBlockContent::Reasoning { .. } => false,
                    TranscriptBlockContent::Text { text } => !text.trim().is_empty(),
                    _ => true,
                })
        }
        _ => false,
    }
}

fn collect_turn_models(
    snapshot: &RunSnapshot,
    search_query: &str,
    show_reasoning: bool,
    waiting_turn: Option<&str>,
    locale: crate::AgentLocale,
) -> Vec<TurnRenderModel> {
    let query = search_query.trim().to_lowercase();
    let matches_query = |text: &str| query.is_empty() || text.to_lowercase().contains(&query);

    let Ok(doc) = TranscriptDocument::read(&snapshot.transcript) else {
        let mut fallback_turns = Vec::new();
        let mut current: Option<TurnRenderModel> = None;
        let mut idx = 0usize;
        for item in &snapshot.transcript.items {
            if !item.is_visible {
                continue;
            }
            let text = if item.kind == TranscriptItemKind::User {
                user_message_text(&item.text, locale)
            } else {
                Cow::Borrowed(item.text.as_str())
            };
            if !matches_query(&text) {
                continue;
            }
            match item.kind {
                TranscriptItemKind::User => {
                    if let Some(prev) = current.take() {
                        fallback_turns.push(prev);
                    }
                    let key = if item.id.is_empty() {
                        format!("fallback-turn-{idx}")
                    } else {
                        item.id.clone()
                    };
                    idx += 1;
                    current = Some(TurnRenderModel {
                        turn_key: key,
                        user_text: text.into_owned(),
                        input_timestamp_ms: item.time.and_then(timestamp_to_ms),
                        is_input_pending: item.is_provisional,
                        attachments: history_attachments(item, locale),
                        reasoning_parts: Vec::new(),
                        reasoning_duration: None,
                        tools: Vec::new(),
                        assistant_markdown: String::new(),
                        output_ended_at_ms: None,
                        error_text: None,
                        info_text: None,
                        show_thinking: false,
                        is_settled_output: false,
                        is_latest_settled: false,
                        can_feedback: false,
                        can_fork: false,
                    });
                }
                TranscriptItemKind::Error => {
                    let entry = current.get_or_insert_with(|| {
                        idx += 1;
                        TurnRenderModel {
                            turn_key: format!("fallback-turn-{idx}"),
                            user_text: String::new(),
                            input_timestamp_ms: None,
                            is_input_pending: false,
                            attachments: Vec::new(),
                            reasoning_parts: Vec::new(),
                            reasoning_duration: None,
                            tools: Vec::new(),
                            assistant_markdown: String::new(),
                            output_ended_at_ms: None,
                            error_text: None,
                            info_text: None,
                            show_thinking: false,
                            is_settled_output: false,
                            is_latest_settled: false,
                            can_feedback: false,
                            can_fork: false,
                        }
                    });
                    entry.error_text = Some(item.text.clone());
                }
                _ => {
                    let entry = current.get_or_insert_with(|| {
                        idx += 1;
                        TurnRenderModel {
                            turn_key: format!("fallback-turn-{idx}"),
                            user_text: String::new(),
                            input_timestamp_ms: None,
                            is_input_pending: false,
                            attachments: Vec::new(),
                            reasoning_parts: Vec::new(),
                            reasoning_duration: None,
                            tools: Vec::new(),
                            assistant_markdown: String::new(),
                            output_ended_at_ms: None,
                            error_text: None,
                            info_text: None,
                            show_thinking: false,
                            is_settled_output: false,
                            is_latest_settled: false,
                            can_feedback: false,
                            can_fork: false,
                        }
                    });
                    if show_reasoning {
                        let reasoning = item.display_reasoning();
                        if !reasoning.trim().is_empty() {
                            entry.reasoning_parts.push(reasoning.trim().to_owned());
                        }
                    }
                    if !item.text.trim().is_empty() {
                        if !entry.assistant_markdown.is_empty() {
                            entry.assistant_markdown.push_str("\n\n");
                        }
                        entry.assistant_markdown.push_str(&item.text);
                        if !item.is_provisional {
                            entry.output_ended_at_ms = item.time.and_then(timestamp_to_ms);
                            entry.is_settled_output = true;
                        }
                    }
                }
            }
        }
        if let Some(last) = current.take() {
            fallback_turns.push(last);
        }
        if !query.is_empty() && fallback_turns.is_empty() {
            let empty_msg = match locale {
                crate::AgentLocale::En => format!("No messages matching \"{search_query}\"."),
                crate::AgentLocale::ZhHans => format!("没有匹配“{search_query}”的消息。"),
            };
            fallback_turns.push(TurnRenderModel {
                turn_key: "__search-empty__".to_owned(),
                user_text: String::new(),
                input_timestamp_ms: None,
                is_input_pending: false,
                attachments: Vec::new(),
                reasoning_parts: Vec::new(),
                reasoning_duration: None,
                tools: Vec::new(),
                assistant_markdown: String::new(),
                output_ended_at_ms: None,
                error_text: None,
                info_text: Some(empty_msg),
                show_thinking: false,
                is_settled_output: false,
                is_latest_settled: false,
                can_feedback: false,
                can_fork: false,
            });
        }
        return fallback_turns;
    };

    let mut models = Vec::new();
    for (idx, notice) in doc.session_notices.iter().enumerate() {
        if notice.item.text.trim().is_empty() || !matches_query(&notice.item.text) {
            continue;
        }
        models.push(TurnRenderModel {
            turn_key: format!("__notice_{idx}__"),
            user_text: String::new(),
            input_timestamp_ms: None,
            is_input_pending: false,
            attachments: Vec::new(),
            reasoning_parts: Vec::new(),
            reasoning_duration: None,
            tools: Vec::new(),
            assistant_markdown: String::new(),
            output_ended_at_ms: None,
            error_text: Some(notice.item.text.clone()),
            info_text: None,
            show_thinking: false,
            is_settled_output: false,
            is_latest_settled: false,
            can_feedback: false,
            can_fork: false,
        });
    }

    let mut provisional_flags = Vec::new();
    for (idx, section) in doc.sections.iter().enumerate() {
        let turn_key = if section.id.trim().is_empty() {
            format!("turn-{idx}")
        } else {
            section.id.to_owned()
        };

        let attachments: Vec<_> = section
            .inputs
            .iter()
            .flat_map(|i| history_attachments(i.item, locale))
            .collect();
        let user_text = section
            .inputs
            .iter()
            .map(|i| user_message_text(i.item.text.trim(), locale))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");

        let mut tools = Vec::new();
        for tool in &section.tools {
            let header = tool.presentation_header(
                tool_wording(&tool.name, locale),
                &TranscriptToolRowInputs::default(),
                report_wording(),
            );
            let card = tool.presentation_card();
            let details = tool.presentation_details(
                tekes_agent_presentation::TranscriptToolDetailWording::default(),
            );
            let detail_sections = details
                .sections
                .into_iter()
                .filter_map(|s| {
                    let trimmed = s.text.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some((s.title, truncate_tool_detail(trimmed, 1200)))
                    }
                })
                .collect();
            let failed = tool.phase == "error"
                || card
                    .as_ref()
                    .is_some_and(TranscriptToolCardModel::exit_failed);
            let summary = match &card {
                Some(TranscriptToolCardModel::Read(read)) => {
                    let file = read.path.rsplit('/').next().unwrap_or(&read.path);
                    truncate_single_line(&format!("{} {file}", locale.text("Read", "读取")), 48)
                }
                Some(TranscriptToolCardModel::Diff { hunks }) if !hunks.is_empty() => {
                    let file = hunks[0].path.rsplit('/').next().unwrap_or(&hunks[0].path);
                    truncate_single_line(&format!("{} {file}", locale.text("Edit", "编辑")), 48)
                }
                Some(TranscriptToolCardModel::Terminal(term)) => {
                    if let Some(desc) = term
                        .description
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        truncate_single_line(desc, 48)
                    } else {
                        truncate_single_line(&format!("$ {}", term.command), 48)
                    }
                }
                Some(TranscriptToolCardModel::Search { total, .. }) => {
                    let base = truncate_single_line(&header.text, 34);
                    format!("{base} ({total})")
                }
                _ => truncate_single_line(&header.text, 48),
            };
            let artifact_path = tool.artifact_path();
            let is_subagent = matches!(tool.name.as_str(), "subagent" | "subagents");
            tools.push(TurnToolModel {
                tool_id: tool.id.clone(),
                icon_name: tool_icon_name(&tool.name).to_owned(),
                header: header.text,
                summary,
                running: details.running,
                failed,
                artifact_path,
                is_subagent,
                card,
                detail_sections,
            });
        }

        let mut reasoning_parts = Vec::new();
        let mut assistant_chunks = Vec::new();
        let mut error_chunks = Vec::new();
        let mut has_provisional = false;
        let mut last_settled_assistant_time: Option<f64> = None;
        for output in &section.outputs {
            if output.item.is_provisional {
                has_provisional = true;
            }
            if output.item.kind == TranscriptItemKind::Error {
                if !output.item.text.trim().is_empty() {
                    error_chunks.push(output.item.text.trim().to_owned());
                }
                continue;
            }
            if show_reasoning {
                let reasoning = output.item.display_reasoning();
                if !reasoning.trim().is_empty() {
                    reasoning_parts.push(reasoning.trim().to_owned());
                }
            }
            if !output.item.text.trim().is_empty() {
                assistant_chunks.push(output.item.text.clone());
                if !output.item.is_provisional && output.item.time.is_some() {
                    last_settled_assistant_time = output.item.time;
                }
            }
        }
        let input_timestamp_ms = section
            .inputs
            .first()
            .and_then(|i| i.item.time)
            .or_else(|| section.turn.and_then(|t| t.started_at))
            .and_then(timestamp_to_ms);
        let is_input_pending = section.inputs.iter().any(|i| i.item.is_provisional);
        let output_ended_at_ms = section
            .turn
            .and_then(|t| t.ended_at)
            .or(last_settled_assistant_time)
            .and_then(timestamp_to_ms);
        let reasoning_duration = if !reasoning_parts.is_empty() {
            section
                .turn
                .and_then(|t| format_reasoning_duration(t.started_at, t.ended_at, locale))
        } else {
            None
        };
        let assistant_markdown = assistant_chunks.join("\n\n");
        let error_text = if error_chunks.is_empty() {
            None
        } else {
            Some(error_chunks.join("\n"))
        };

        if !query.is_empty() {
            let hit = matches_query(&user_text)
                || attachments.iter().any(|a| matches_query(&a.label))
                || reasoning_parts.iter().any(|r| matches_query(r))
                || tools.iter().any(|t| {
                    matches_query(&t.header)
                        || matches_query(&t.summary)
                        || t.detail_sections
                            .iter()
                            .any(|(title, body)| matches_query(title) || matches_query(body))
                })
                || matches_query(&assistant_markdown)
                || error_text.as_deref().is_some_and(matches_query);
            if !hit {
                continue;
            }
        }

        let show_thinking = waiting_turn == Some(section.id)
            && tools.is_empty()
            && !section
                .outputs
                .iter()
                .any(|output| ends_initial_wait(output.item));
        if !show_thinking
            && user_text.is_empty()
            && attachments.is_empty()
            && reasoning_parts.is_empty()
            && tools.is_empty()
            && assistant_markdown.is_empty()
            && error_text.is_none()
        {
            continue;
        }

        let is_settled_output = !has_provisional
            && !show_thinking
            && (!assistant_markdown.is_empty() || section.turn.and_then(|t| t.ended_at).is_some());
        provisional_flags.push(has_provisional);
        models.push(TurnRenderModel {
            turn_key,
            user_text,
            input_timestamp_ms,
            is_input_pending,
            attachments,
            reasoning_parts,
            reasoning_duration,
            tools,
            assistant_markdown,
            output_ended_at_ms,
            error_text,
            info_text: None,
            show_thinking,
            is_settled_output,
            is_latest_settled: false,
            can_feedback: false,
            can_fork: false,
        });
    }

    if query.is_empty()
        && let (Some(last), Some(&is_provisional)) = (models.last_mut(), provisional_flags.last())
        && !last.assistant_markdown.is_empty()
        && !is_provisional
    {
        last.is_latest_settled = true;
    }

    if !query.is_empty() && models.is_empty() {
        let empty_msg = match locale {
            crate::AgentLocale::En => format!("No messages matching \"{search_query}\"."),
            crate::AgentLocale::ZhHans => format!("没有匹配“{search_query}”的消息。"),
        };
        models.push(TurnRenderModel {
            turn_key: "__search-empty__".to_owned(),
            user_text: String::new(),
            input_timestamp_ms: None,
            is_input_pending: false,
            attachments: Vec::new(),
            reasoning_parts: Vec::new(),
            reasoning_duration: None,
            tools: Vec::new(),
            assistant_markdown: String::new(),
            output_ended_at_ms: None,
            error_text: None,
            info_text: Some(empty_msg),
            show_thinking: false,
            is_settled_output: false,
            is_latest_settled: false,
            can_feedback: false,
            can_fork: false,
        });
    }

    models
}

pub(crate) fn format_transcript_body(snapshot: &RunSnapshot) -> String {
    let models = collect_turn_models(snapshot, "", true, None, crate::AgentLocale::default());
    let mut chunks = Vec::new();
    for m in models {
        if !m.user_text.is_empty() {
            chunks.push(format!("You\n{}", m.user_text));
        }
        if !m.assistant_markdown.is_empty() {
            chunks.push(m.assistant_markdown);
        }
        if let Some(err) = m.error_text {
            chunks.push(err);
        }
    }
    chunks.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AgentLocale;
    use crate::test_support::{base_snapshot, render_host};
    use crate::ui_helpers::CenteredColumn;
    use tekes_agent_contract::ThreadActionDefinition;
    use tekes_agent_presentation::{
        TokenUsage, TranscriptItem, TranscriptItemKind, TranscriptToolCall, TranscriptTurn,
    };
    use tekes_ui_controls::ControlKey;
    use tekes_ui_controls::composition::{ContentKeyEvent, InputModifiers, PanelContent};
    use tekes_ui_controls::extended::NoticeTone;

    fn make_turn(
        id: &str,
        status: &str,
        started_at: Option<f64>,
        ended_at: Option<f64>,
    ) -> TranscriptTurn {
        TranscriptTurn {
            id: id.to_owned(),
            status: status.to_owned(),
            input: String::new(),
            started_at,
            ended_at,
            usage: TokenUsage::default(),
            fork_boundary: None,
            footnote_actions: Vec::new(),
            live_usage: None,
            reported_usage: None,
        }
    }

    fn make_item(id: &str, turn_id: &str, kind: TranscriptItemKind, text: &str) -> TranscriptItem {
        TranscriptItem {
            id: id.to_owned(),
            record_id: None,
            reconciliation_id: None,
            turn_id: turn_id.to_owned(),
            kind,
            text: text.to_owned(),
            reasoning: String::new(),
            attachments: Vec::new(),
            content_blocks: None,
            is_visible: true,
            is_final: true,
            is_provisional: false,
            reasoning_ended: false,
            source_sequence: None,
            source_position: None,
            time: None,
            metadata: Default::default(),
        }
    }

    fn make_tool(id: &str, turn_id: &str, name: &str, phase: &str) -> TranscriptToolCall {
        TranscriptToolCall {
            id: id.to_owned(),
            turn_id: turn_id.to_owned(),
            name: name.to_owned(),
            arguments: Default::default(),
            result: None,
            result_meta: None,
            result_error: None,
            phase: phase.to_owned(),
            call_view: None,
            result_view: None,
            source_position: None,
            result_position: None,
        }
    }

    fn collect_components(host: &ContentHost, id: ComponentId, out: &mut Vec<ComponentId>) {
        let Some(node) = host.get(id) else {
            return;
        };
        out.push(id);
        if let Some(stack) = node.component::<StackContent>() {
            for child in stack.children() {
                collect_components(host, child.id(), out);
            }
        } else if let Some(panel) = node.component::<PanelContent>() {
            collect_components(host, panel.child().id(), out);
        } else if let Some(scroll) = node.component::<ScrollContent>() {
            for child in scroll.children() {
                collect_components(host, child.id(), out);
            }
        } else if let Some(column) = node.component::<CenteredColumn>() {
            for child in column.children() {
                collect_components(host, child.id(), out);
            }
        } else if let Some(accent) = node.component::<crate::ui_helpers::AccentPanel>() {
            for child in accent.children() {
                collect_components(host, child.id(), out);
            }
        } else if let Some(hover) = node.component::<HoverRevealContent>() {
            for child in hover.children() {
                collect_components(host, child.id(), out);
            }
        } else if let Some(overlay) = node.component::<FloatingOverlayContent>() {
            for child in overlay.children() {
                collect_components(host, child.id(), out);
            }
        } else if let Some(surface) = node.component::<FloatingSurface>() {
            collect_components(host, surface.child().id(), out);
        }
    }

    #[test]
    fn drain_link_actions_on_static_transcript_leaves_host_clean() {
        let mut surface = TranscriptSurface::new();
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let mut snapshot = base_snapshot();
        snapshot
            .transcript
            .turns
            .push(make_turn("t1", "completed", Some(1000.0), Some(2000.0)));
        snapshot.transcript.items.push(make_item(
            "u1",
            "t1",
            TranscriptItemKind::User,
            "Open docs",
        ));
        snapshot.transcript.items.push(make_item(
            "a1",
            "t1",
            TranscriptItemKind::Assistant,
            "[Tekes](https://example.com)",
        ));

        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        render_host(&mut host, 920.0, 640.0);
        assert!(!host.has_visual_changes());
        assert!(!host.needs_render());

        let intents = surface.drain_link_actions(&mut host);
        assert!(intents.is_empty());
        assert!(!host.has_visual_changes());
        assert!(!host.needs_render());

        let rich_id = *surface
            .turn_rich_ids
            .values()
            .find(|id| {
                host.get(**id)
                    .and_then(|c| c.component::<RichContent>())
                    .is_some_and(|r| {
                        r.document()
                            .links()
                            .iter()
                            .any(|link| link.target().contains("example.com"))
                    })
            })
            .expect("assistant rich content mounted");
        assert!(host.focus(Some(rich_id), true));
        let key_resp = host.event(&ContentEvent::KeyInput(ContentKeyEvent {
            key: Some(ControlKey::Enter),
            down: true,
            repeat: false,
            modifiers: InputModifiers {
                command: true,
                shift: false,
                control: false,
                alt: false,
                caps_lock: false,
                function: false,
            },
            native_code: 0,
            characters: String::new(),
            characters_ignoring_modifiers: String::new(),
        }));
        assert!(key_resp.consumed);
        let intents = surface.drain_link_actions(&mut host);
        assert_eq!(
            intents,
            vec![TranscriptIntent::OpenLink("https://example.com".to_owned())]
        );
    }

    #[test]
    fn connection_and_nav_buttons_use_visible_variants_and_sanitize_unconfigured() {
        let mut surface = TranscriptSurface::new();
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let mut snapshot = base_snapshot();
        snapshot.connection.phase = ConnectionPhase::Failed;
        snapshot.connection.message = Some("unconfigured".to_owned());
        snapshot.transcript.has_more_before = true;
        snapshot
            .transcript
            .turns
            .push(make_turn("t1", "completed", None, None));
        snapshot.transcript.items.push(make_item(
            "a1",
            "t1",
            TranscriptItemKind::Assistant,
            "Hello",
        ));

        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);

        let reconnect = host
            .get(TRANSCRIPT_RECONNECT_BTN_ID)
            .and_then(|c| c.component::<Button>())
            .expect("reconnect button");
        assert_eq!(reconnect.variant(), ButtonVariant::Primary);

        let mut all_ids = Vec::new();
        collect_components(&host, TRANSCRIPT_ROOT_ID, &mut all_ids);
        let texts: Vec<String> = all_ids
            .iter()
            .filter_map(|id| host.get(*id)?.component::<TextContent>())
            .map(|t| t.text().to_owned())
            .collect();
        assert!(!texts.is_empty());
        assert!(
            texts
                .iter()
                .all(|t| !t.to_lowercase().contains("unconfigured")),
            "raw 'unconfigured' must never be exposed in UI copy"
        );

        snapshot.connection.phase = ConnectionPhase::Connected;
        snapshot.connection.message = None;
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        TranscriptSurface::stop_following(&mut host);
        surface.sync_jump_pill(&mut host);

        let earlier = host
            .get(TRANSCRIPT_EARLIER_BTN_ID)
            .and_then(|c| c.component::<Button>())
            .expect("load earlier button");
        assert_eq!(earlier.variant(), ButtonVariant::Secondary);

        let latest = host
            .get(TRANSCRIPT_LATEST_BTN_ID)
            .and_then(|c| c.component::<Button>())
            .expect("jump to latest button");
        assert_eq!(latest.variant(), ButtonVariant::Quiet);
        assert!(latest.is_circular());
        let surface = host
            .get(TRANSCRIPT_LATEST_SURFACE_ID)
            .and_then(|c| c.component::<FloatingSurface>())
            .expect("floating jump surface");
        assert!(surface.is_circular());
    }

    #[test]
    fn empty_header_unmounts_and_unconfigured_uses_empty_state() {
        let mut surface = TranscriptSurface::new();
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let snapshot = base_snapshot();

        surface.set_show_setup(false);
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        assert!(
            host.get(TRANSCRIPT_HEADER_ID).is_none(),
            "empty header must not mount a 34pt top slot"
        );

        surface.set_show_setup(true);
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        let empty = host
            .get(TRANSCRIPT_EMPTY_STATE_ID)
            .and_then(|c| c.component::<EmptyStateContent>())
            .expect("unconfigured transcript uses EmptyStateContent");
        assert!(empty.model().action.is_none());
        let settings_btn = host
            .get(TRANSCRIPT_SETTINGS_BTN_ID)
            .and_then(|c| c.component::<Button>())
            .expect("unconfigured setup mounts Primary Button for Open Settings");
        assert_eq!(settings_btn.variant(), ButtonVariant::Primary);
    }

    #[test]
    fn turns_render_reasoning_accent_tool_summary_error_notice_and_user_attachments() {
        let mut surface = TranscriptSurface::new();
        surface.set_default_expand_thinking(true);
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let mut snapshot = base_snapshot();
        snapshot
            .transcript
            .turns
            .push(make_turn("t1", "error", Some(1_000.0), Some(3_500.0)));
        let mut user = make_item("u1", "t1", TranscriptItemKind::User, "Inspect files");
        user.attachments.push(Default::default());
        snapshot.transcript.items.push(user);

        let mut assistant = make_item(
            "a1",
            "t1",
            TranscriptItemKind::Assistant,
            "Checked repository.",
        );
        assistant.reasoning = "Reading tool output first".to_owned();
        assistant.reasoning_ended = true;
        snapshot.transcript.items.push(assistant);
        snapshot.transcript.items.push(make_item(
            "e1",
            "t1",
            TranscriptItemKind::Error,
            "Execution failed cleanly",
        ));

        snapshot.transcript.tools = vec![
            make_tool("c1", "t1", "read", "completed"),
            make_tool("c2", "t1", "edit", "completed"),
            make_tool("c3", "t1", "bash", "completed"),
            make_tool("c4", "t1", "grep", "completed"),
            make_tool("c5", "t1", "web_search", "completed"),
        ];

        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        render_host(&mut host, 920.0, 900.0);

        let mut all_ids = Vec::new();
        collect_components(&host, TRANSCRIPT_ROOT_ID, &mut all_ids);

        let accent_count = all_ids
            .iter()
            .filter(|id| {
                host.get(**id)
                    .and_then(|c| c.component::<crate::ui_helpers::AccentPanel>())
                    .is_some()
            })
            .count();
        assert!(
            accent_count >= 1,
            "reasoning block should render in AccentPanel"
        );

        let error_notices = all_ids
            .iter()
            .filter_map(|id| host.get(*id)?.component::<BannerContent>())
            .filter(|b| b.model().tone == NoticeTone::Error)
            .count();
        assert!(
            error_notices >= 1,
            "turn error must render via BannerContent NoticeTone::Error"
        );

        let buttons: Vec<_> = all_ids
            .iter()
            .filter_map(|id| host.get(*id)?.component::<Button>())
            .collect();
        assert!(
            buttons
                .iter()
                .all(|b| b.label() != "Used 1 tool" && b.label() != "Used 5 tools"),
            "tool summary should describe structured activity, not generic 'Used N tool(s)'"
        );
    }

    #[test]
    fn localizes_footnote_tooltips_and_search_empty_in_zh_hans() {
        let mut surface = TranscriptSurface::localized(AgentLocale::ZhHans);
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let mut snapshot = base_snapshot();
        let mut turn = make_turn("t1", "completed", Some(1000.0), Some(2000.0));
        turn.footnote_actions.push(ThreadActionDefinition {
            id: "copy".to_owned(),
            label: "Copy".to_owned(),
            icon: String::new(),
            interaction: "copy".to_owned(),
            enabled: true,
            disabled_reason: None,
            copy_text: Some("你好".to_owned()),
        });
        snapshot.transcript.turns.push(turn);
        snapshot.transcript.items.push(make_item(
            "a1",
            "t1",
            TranscriptItemKind::Assistant,
            "你好",
        ));

        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        let mut all_ids = Vec::new();
        collect_components(&host, TRANSCRIPT_ROOT_ID, &mut all_ids);
        let button_names: Vec<String> = all_ids
            .iter()
            .filter_map(|id| host.get(*id)?.component::<Button>())
            .map(|b| b.accessible_name().to_owned())
            .collect();
        assert!(button_names.iter().any(|n| n == "复制"));
        assert!(button_names.iter().any(|n| n == "赞成此回复"));
        assert!(button_names.iter().any(|n| n == "不赞成此回复"));
        assert!(button_names.iter().any(|n| n == "分叉对话"));

        surface.search_query = "no-such-match-xyz".to_owned();
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        all_ids.clear();
        collect_components(&host, TRANSCRIPT_ROOT_ID, &mut all_ids);
        let info_notices: Vec<String> = all_ids
            .iter()
            .filter_map(|id| host.get(*id)?.component::<BannerContent>())
            .filter(|b| b.model().tone == NoticeTone::Info)
            .map(|b| b.model().message.clone())
            .collect();
        assert!(!info_notices.is_empty());
        assert!(info_notices.iter().any(|m| m.contains("没有匹配")));
    }

    #[test]
    fn approval_deny_and_reject_map_to_destructive_and_allow_to_primary() {
        let snapshot = base_snapshot();
        let scope = RunScope::main("local", "sess-1");
        let mut prompt = ActionablePrompt::read(
            scope.clone(),
            serde_json::json!({
                "id": "a1",
                "sessionId": scope.session_id,
                "revision": 1,
                "kind": "approval",
                "payload": {
                    "approvalId": "ap-1",
                    "toolName": "bash",
                    "reason": "Run command"
                }
            }),
        )
        .unwrap();
        let mut reject_prompt = prompt.clone();
        reject_prompt.choices[0].id = "reject".to_owned();
        reject_prompt.choices[0].label = "Reject".to_owned();
        prompt.choices.push(reject_prompt.choices[0].clone());

        let mut surface = TranscriptSurface::localized(AgentLocale::En);
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        surface.sync(
            &mut host,
            &snapshot,
            &[prompt],
            ResponsiveWidthMode::Expanded,
        );

        let mut all_ids = Vec::new();
        collect_components(&host, TRANSCRIPT_ROOT_ID, &mut all_ids);
        let variants: Vec<(String, ButtonVariant)> = all_ids
            .iter()
            .filter_map(|id| host.get(*id)?.component::<Button>())
            .map(|b| (b.label().to_owned(), b.variant()))
            .collect();
        assert!(variants.contains(&("Deny".to_owned(), ButtonVariant::Destructive)));
        assert!(variants.contains(&("Reject".to_owned(), ButtonVariant::Destructive)));
        assert!(variants.contains(&("Allow once".to_owned(), ButtonVariant::Primary)));
    }

    #[test]
    fn jump_to_latest_button_is_horizontally_centered() {
        let mut surface = TranscriptSurface::new();
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let mut snapshot = base_snapshot();
        snapshot.connection.phase = ConnectionPhase::Connected;
        snapshot
            .transcript
            .turns
            .push(make_turn("t1", "completed", None, None));
        snapshot.transcript.items.push(make_item(
            "a1",
            "t1",
            TranscriptItemKind::Assistant,
            "Hello",
        ));

        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        render_host(&mut host, 800.0, 600.0);
        TranscriptSurface::stop_following(&mut host);
        surface.sync_jump_pill(&mut host);
        render_host(&mut host, 800.0, 600.0);

        let btn_frame = host
            .get(TRANSCRIPT_LATEST_BTN_ID)
            .expect("jump to latest button mounted")
            .frame();
        assert!(
            btn_frame.size.width > 0.0 && btn_frame.size.height > 0.0,
            "jump to latest button should have non-zero size: {btn_frame:?}"
        );
        assert!(
            (btn_frame.center().x - 400.0).abs() <= 1.0,
            "jump to latest button center X should align with 400.0pt, got {}",
            btn_frame.center().x
        );
    }

    #[test]
    fn transcript_strips_inline_markdown_including_cjk() {
        let mut surface = TranscriptSurface::new();
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let mut snapshot = base_snapshot();
        snapshot.connection.phase = ConnectionPhase::Connected;
        snapshot
            .transcript
            .turns
            .push(make_turn("t1", "completed", None, None));
        snapshot.transcript.items.push(make_item(
            "a1",
            "t1",
            TranscriptItemKind::Assistant,
            "日本的首都是**东京**。\n\n- 常被混淆为首都的**纽约**是美国最大城市\n- *斜体*与~~删除~~",
        ));

        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        let rich_id = *surface
            .turn_rich_ids
            .values()
            .next()
            .expect("assistant rich content mounted");
        let rich = host
            .get(rich_id)
            .and_then(|c| c.component::<RichContent>())
            .expect("RichContent component");
        let plain = rich.document().text();
        assert!(
            plain.contains("日本的首都是东京。"),
            "expected stripped CJK bold, got: {plain:?}"
        );
        assert!(
            plain.contains("常被混淆为首都的纽约是美国最大城市"),
            "expected stripped CJK bold in bullet, got: {plain:?}"
        );
        assert!(
            plain.contains("斜体与删除"),
            "expected stripped CJK italic/strike, got: {plain:?}"
        );
        assert!(!plain.contains("**"), "unexpected raw ** in: {plain:?}");
        assert!(
            !plain.contains("*斜体*"),
            "unexpected raw *斜体* in: {plain:?}"
        );
        assert!(!plain.contains("~~"), "unexpected raw ~~ in: {plain:?}");
    }

    #[test]
    fn timestamp_formatters_match_tekes_swift_day_clock_rules() {
        use chrono::FixedOffset;
        let tz = FixedOffset::east_opt(8 * 3600).expect("UTC+8");
        let now = tz.with_ymd_and_hms(2026, 12, 19, 15, 0, 0).unwrap();

        // Today (0 days): abbreviated weekday + 12h clock.
        assert_eq!(
            format_short_clock_time_at(now, crate::AgentLocale::En),
            "3:00 PM"
        );
        assert_eq!(
            format_short_clock_time_at(now, crate::AgentLocale::ZhHans),
            "下午3:00"
        );
        assert_eq!(
            format_day_clock_time_at(now, now, crate::AgentLocale::En),
            "Sat 3:00 PM"
        );
        assert_eq!(
            format_day_clock_time_at(now, now, crate::AgentLocale::ZhHans),
            "周六 下午3:00"
        );

        // 3 days ago (< 7): weekday + 12h clock.
        let three_days = tz.with_ymd_and_hms(2026, 12, 16, 10, 42, 0).unwrap();
        assert_eq!(
            format_day_clock_time_at(three_days, now, crate::AgentLocale::En),
            "Wed 10:42 AM"
        );
        assert_eq!(
            format_day_clock_time_at(three_days, now, crate::AgentLocale::ZhHans),
            "周三 上午10:42"
        );

        // 6 days ago (< 7): still weekday + 12h clock.
        let six_days = tz.with_ymd_and_hms(2026, 12, 13, 0, 5, 0).unwrap();
        assert_eq!(
            format_day_clock_time_at(six_days, now, crate::AgentLocale::En),
            "Sun 12:05 AM"
        );
        assert_eq!(
            format_day_clock_time_at(six_days, now, crate::AgentLocale::ZhHans),
            "周日 上午12:05"
        );

        // 7 days ago (>= 7): month/day + 12h clock.
        let seven_days = tz.with_ymd_and_hms(2026, 12, 12, 10, 42, 0).unwrap();
        assert_eq!(
            format_day_clock_time_at(seven_days, now, crate::AgentLocale::En),
            "12/12, 10:42 AM"
        );
        assert_eq!(
            format_day_clock_time_at(seven_days, now, crate::AgentLocale::ZhHans),
            "12月12日 上午10:42"
        );
    }

    #[test]
    fn transcript_declares_canvas_surface_and_renders_input_and_output_footnotes_on_every_turn() {
        let root = TranscriptSurface::build_content();
        assert_eq!(root.surface(), Some("canvas"));

        let mut surface = TranscriptSurface::new();
        let mut host = ContentHost::with_actions(root).expect("transcript host");
        let mut snapshot = base_snapshot();
        snapshot.connection.phase = ConnectionPhase::Connected;

        let ts1 = 1_797_648_000_000.0;
        let ts2 = 1_797_648_060_000.0;
        snapshot.transcript.turns.push(make_turn(
            "t1",
            "completed",
            Some(ts1),
            Some(ts1 + 5_000.0),
        ));
        snapshot.transcript.items.push(make_item(
            "u1",
            "t1",
            TranscriptItemKind::User,
            "first prompt",
        ));
        snapshot.transcript.items.push(make_item(
            "a1",
            "t1",
            TranscriptItemKind::Assistant,
            "first reply",
        ));

        snapshot.transcript.turns.push(make_turn(
            "t2",
            "completed",
            Some(ts2),
            Some(ts2 + 5_000.0),
        ));
        snapshot.transcript.items.push(make_item(
            "u2",
            "t2",
            TranscriptItemKind::User,
            "second prompt",
        ));
        snapshot.transcript.items.push(make_item(
            "a2",
            "t2",
            TranscriptItemKind::Assistant,
            "second reply",
        ));

        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);

        // Both settled turns have output footnotes; latest uses singleton TRANSCRIPT_COPY_BTN_ID.
        let slot1 = surface.turn_key_to_slot["t1"];
        let base1 = TRANSCRIPT_TURN_BASE + slot1 * TRANSCRIPT_TURN_STRIDE;
        let slot2 = surface.turn_key_to_slot["t2"];
        let base2 = TRANSCRIPT_TURN_BASE + slot2 * TRANSCRIPT_TURN_STRIDE;

        assert!(
            host.get(ComponentId(base1 + 20)).is_some(),
            "t1 input footnote"
        );
        assert!(
            host.get(ComponentId(base1 + 30)).is_some(),
            "t1 output footnote"
        );
        assert!(
            host.get(ComponentId(base1 + 39)).is_some(),
            "t1 output timestamp"
        );
        assert!(
            host.get(ComponentId(base2 + 20)).is_some(),
            "t2 input footnote"
        );
        assert!(
            host.get(TRANSCRIPT_FOOTNOTE_ROW_ID).is_some(),
            "t2 singleton footnote"
        );
        assert!(host.get(TRANSCRIPT_COPY_BTN_ID).is_some(), "t2 copy button");
        assert!(
            host.get(ComponentId(base2 + 39)).is_some(),
            "t2 output timestamp"
        );

        // Clicking input Copy emits CopyText; clicking input Edit emits EditInput.
        let click = |target: ComponentId, h: &ContentHost| ContentActionRecord {
            action: tekes_ui_controls::composition::ContentAction {
                target,
                kind: ContentActionKind::Activate,
                source: tekes_ui_controls::composition::ContentActionSource::Pointer,
            },
            mount: h.get(target).unwrap().mount_identity(),
            payload: None,
        };
        let copy_rec = click(ComponentId(base1 + 24), &host);
        let copy_intents = surface.handle_actions(&mut host, &snapshot, &[copy_rec]);
        assert_eq!(
            copy_intents,
            vec![TranscriptIntent::CopyText("first prompt".to_owned())]
        );
        let edit_rec = click(ComponentId(base1 + 22), &host);
        let edit_intents = surface.handle_actions(&mut host, &snapshot, &[edit_rec]);
        assert_eq!(
            edit_intents,
            vec![TranscriptIntent::EditInput {
                turn_key: "t1".to_owned(),
                text: "first prompt".to_owned(),
            }]
        );
        let latest_rec = click(TRANSCRIPT_COPY_BTN_ID, &host);
        let latest_copy = surface.handle_actions(&mut host, &snapshot, &[latest_rec]);
        assert_eq!(
            latest_copy,
            vec![TranscriptIntent::CopyText("second reply".to_owned())]
        );

        // Provisional user message shows "Unread" / "未读".
        let mut pending = snapshot.clone();
        pending.transcript.items[2].is_provisional = true;
        surface.sync(&mut host, &pending, &[], ResponsiveWidthMode::Expanded);
        let pending_time = host
            .get(ComponentId(base2 + 21))
            .and_then(|n| n.component::<TextContent>())
            .expect("pending input caption");
        assert_eq!(pending_time.text(), "Unread");
    }

    #[test]
    fn hover_only_footnotes_use_tight_gap_and_expose_text_and_link_cursors() {
        let mut surface = TranscriptSurface::new();
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let mut snapshot = base_snapshot();
        snapshot.connection.phase = ConnectionPhase::Connected;
        let ts = 1_797_648_000_000.0;
        snapshot
            .transcript
            .turns
            .push(make_turn("t1", "completed", Some(ts), Some(ts + 4_000.0)));
        snapshot.transcript.items.push(make_item(
            "u1",
            "t1",
            TranscriptItemKind::User,
            "check hotel sites",
        ));
        snapshot.transcript.items.push(make_item(
            "a1",
            "t1",
            TranscriptItemKind::Assistant,
            "Try jalan.net and Booking.com",
        ));
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);

        let mut text = crate::test_support::StubTextRenderer::default();
        let bounds = Rect::new(0.0, 0.0, 720.0, 500.0);
        host.render(
            &mut Scene::new(),
            &mut text,
            bounds,
            bounds,
            tekes_ui_tokens::Theme::LIGHT.into(),
        )
        .expect("render transcript");

        let slot = surface.turn_key_to_slot["t1"];
        let base = TRANSCRIPT_TURN_BASE + slot * TRANSCRIPT_TURN_STRIDE;
        let input_wrap_id = ComponentId(base + 26);
        let output_wrap_id = ComponentId(base + 40);

        // Footnotes start hidden with tight 2pt spacing.
        let input_wrap = host
            .get(input_wrap_id)
            .and_then(|n| n.component::<HoverRevealContent>())
            .expect("input HoverRevealContent");
        assert!(!input_wrap.is_hovered());
        assert_eq!(input_wrap.gap(), 2.0);
        let output_wrap = host
            .get(output_wrap_id)
            .and_then(|n| n.component::<HoverRevealContent>())
            .expect("output HoverRevealContent");
        assert!(!output_wrap.is_hovered());
        assert_eq!(output_wrap.gap(), 2.0);
        let output_frame_before = host.get(output_wrap_id).unwrap().frame();

        // Hovering user bubble reveals input footnote; hovering assistant text reveals output footnote.
        let bubble_center = host.get(ComponentId(base + 2)).unwrap().frame().center();
        let _ = host.event(&ContentEvent::PointerMove(bubble_center));
        assert!(
            host.get(input_wrap_id)
                .unwrap()
                .component::<HoverRevealContent>()
                .unwrap()
                .is_hovered()
        );
        assert!(
            !host
                .get(output_wrap_id)
                .unwrap()
                .component::<HoverRevealContent>()
                .unwrap()
                .is_hovered()
        );

        let rich_center = host.get(ComponentId(base + 16)).unwrap().frame().center();
        let _ = host.event(&ContentEvent::PointerMove(rich_center));
        assert!(
            host.get(output_wrap_id)
                .unwrap()
                .component::<HoverRevealContent>()
                .unwrap()
                .is_hovered()
        );
        assert_eq!(
            host.get(output_wrap_id).unwrap().frame(),
            output_frame_before,
            "hover reveal must not shift layout height"
        );

        // Moving away hides both footnotes.
        let _ = host.event(&ContentEvent::PointerMove(tekes_ui_scene::Point::new(
            710.0, 490.0,
        )));
        assert!(
            !host
                .get(input_wrap_id)
                .unwrap()
                .component::<HoverRevealContent>()
                .unwrap()
                .is_hovered()
        );
        assert!(
            !host
                .get(output_wrap_id)
                .unwrap()
                .component::<HoverRevealContent>()
                .unwrap()
                .is_hovered()
        );

        // Text and link cursor regions are exposed from Transcript RichContent.
        let text_regions = host.text_cursor_regions();
        assert!(
            !text_regions.is_empty(),
            "Transcript RichContent must expose IBeam regions"
        );
        let hand_regions = host.pointer_hand_cursor_regions();
        assert!(
            !hand_regions.is_empty(),
            "Transcript autolinks must expose PointingHand regions"
        );
    }

    fn pointer_click(host: &mut ContentHost, point: tekes_ui_scene::Point) {
        use tekes_ui_controls::composition::{PointerButton, PointerEvent, PointerPhase};
        let _ = host.event(&ContentEvent::PointerMove(point));
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: point,
            phase: PointerPhase::Down,
            button: Some(PointerButton::Primary),
            click_count: 1,
            modifiers: Default::default(),
        }));
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: point,
            phase: PointerPhase::Up,
            button: Some(PointerButton::Primary),
            click_count: 1,
            modifiers: Default::default(),
        }));
    }

    #[test]
    fn jump_to_latest_floats_circular_overlay_without_shrinking_scroll_and_forwards_wheel() {
        let mut surface = TranscriptSurface::new();
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let mut snapshot = base_snapshot();
        snapshot.connection.phase = ConnectionPhase::Connected;
        let ts = 1_797_648_000_000.0;
        for i in 0..20 {
            let tid = format!("t{i}");
            snapshot.transcript.turns.push(make_turn(
                &tid,
                "completed",
                Some(ts),
                Some(ts + 1_000.0),
            ));
            snapshot.transcript.items.push(make_item(
                &format!("u{i}"),
                &tid,
                TranscriptItemKind::User,
                &format!("prompt {i}"),
            ));
            snapshot.transcript.items.push(make_item(
                &format!("a{i}"),
                &tid,
                TranscriptItemKind::Assistant,
                &format!("reply line {i}\n\nmore detail {i}\n\neven more text {i}"),
            ));
        }

        let bounds = Rect::new(0.0, 0.0, 720.0, 320.0);
        let mut text = crate::test_support::StubTextRenderer::default();
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        host.render(
            &mut Scene::new(),
            &mut text,
            bounds,
            bounds,
            tekes_ui_tokens::Theme::LIGHT.into(),
        )
        .expect("render following");
        let scroll_frame_hidden = host.get(TRANSCRIPT_SCROLL_ID).unwrap().frame();
        assert!(host.get(TRANSCRIPT_LATEST_BTN_ID).is_none());

        // Scroll up to reveal the floating Jump-to-Latest disc.
        TranscriptSurface::stop_following(&mut host);
        let _ = host.event(&ContentEvent::Scroll {
            position: scroll_frame_hidden.center(),
            delta: tekes_ui_scene::Point::new(0.0, -240.0),
            precise: true,
            begin: false,
            end: false,
            momentum: false,
            time: 0.0,
        });
        surface.sync_jump_pill(&mut host);
        host.render(
            &mut Scene::new(),
            &mut text,
            bounds,
            bounds,
            tekes_ui_tokens::Theme::LIGHT.into(),
        )
        .expect("render floating jump button");

        let scroll_frame_shown = host.get(TRANSCRIPT_SCROLL_ID).unwrap().frame();
        assert_eq!(
            scroll_frame_shown, scroll_frame_hidden,
            "floating Jump-to-Latest must not shrink transcript scroll viewport"
        );
        let btn_frame = host.get(TRANSCRIPT_LATEST_BTN_ID).unwrap().frame();
        assert!(
            (btn_frame.center().x - scroll_frame_shown.center().x).abs() <= 1.0,
            "jump button must be centered horizontally: {btn_frame:?} vs {scroll_frame_shown:?}"
        );
        assert!(
            (scroll_frame_shown.max_y() - btn_frame.max_y() - Spacing::Regular.value()).abs()
                <= 1.0,
            "jump button must sit 12pt above bottom edge: {btn_frame:?} vs {scroll_frame_shown:?}"
        );
        assert!(
            host.get(TRANSCRIPT_LATEST_SURFACE_ID)
                .and_then(|n| n.component::<FloatingSurface>())
                .is_some_and(FloatingSurface::is_circular)
        );
        assert!(
            host.get(TRANSCRIPT_LATEST_BTN_ID)
                .and_then(|n| n.component::<Button>())
                .is_some_and(Button::is_circular)
        );

        // Scroll wheel over the floating button passes through to ScrollContent.
        let before_scroll = host
            .get(TRANSCRIPT_SCROLL_ID)
            .unwrap()
            .component::<ScrollContent>()
            .unwrap()
            .offset()
            .y;
        let wheel = host.event(&ContentEvent::Scroll {
            position: btn_frame.center(),
            delta: tekes_ui_scene::Point::new(0.0, 48.0),
            precise: true,
            begin: false,
            end: false,
            momentum: false,
            time: 0.0,
        });
        assert!(wheel.consumed);
        let after_scroll = host
            .get(TRANSCRIPT_SCROLL_ID)
            .unwrap()
            .component::<ScrollContent>()
            .unwrap()
            .offset()
            .y;
        assert!(after_scroll > before_scroll);

        // Real pointer click follows latest and hides the floating overlay.
        pointer_click(&mut host, btn_frame.center());
        let records = host.drain_action_records();
        let _ = surface.handle_actions(&mut host, &snapshot, &records);
        assert!(host.get(TRANSCRIPT_LATEST_BTN_ID).is_none());
    }

    #[test]
    fn footnote_buttons_activate_on_real_pointer_clicks_with_in_place_feedback_preserving_hover() {
        let mut surface = TranscriptSurface::new();
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let mut snapshot = base_snapshot();
        snapshot.connection.phase = ConnectionPhase::Connected;
        let ts = 1_797_648_000_000.0;
        snapshot
            .transcript
            .turns
            .push(make_turn("t1", "completed", Some(ts), Some(ts + 2_000.0)));
        snapshot
            .transcript
            .items
            .push(make_item("u1", "t1", TranscriptItemKind::User, "hello"));
        snapshot.transcript.items.push(make_item(
            "a1",
            "t1",
            TranscriptItemKind::Assistant,
            "first reply",
        ));
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);

        let bounds = Rect::new(0.0, 0.0, 720.0, 500.0);
        let mut text = crate::test_support::StubTextRenderer::default();
        host.render(
            &mut Scene::new(),
            &mut text,
            bounds,
            bounds,
            tekes_ui_tokens::Theme::LIGHT.into(),
        )
        .expect("render transcript");

        let slot1 = surface.turn_key_to_slot["t1"];
        let base1 = TRANSCRIPT_TURN_BASE + slot1 * TRANSCRIPT_TURN_STRIDE;
        let output_wrap_id = ComponentId(base1 + 40);

        // Hover output so footnote becomes visible, then click Copy.
        let rich_center = host.get(ComponentId(base1 + 16)).unwrap().frame().center();
        let _ = host.event(&ContentEvent::PointerMove(rich_center));
        assert!(
            host.get(output_wrap_id)
                .unwrap()
                .component::<HoverRevealContent>()
                .unwrap()
                .is_hovered()
        );

        let copy_center = host.get(TRANSCRIPT_COPY_BTN_ID).unwrap().frame().center();
        pointer_click(&mut host, copy_center);
        let records = host.drain_action_records();
        let intents = surface.handle_actions(&mut host, &snapshot, &records);
        assert_eq!(
            intents,
            vec![TranscriptIntent::CopyText("first reply".to_owned())]
        );
        assert_eq!(
            host.get(TRANSCRIPT_COPY_ICON_ID)
                .and_then(|n| n.component::<IconContent>())
                .expect("copy icon")
                .glyph()
                .name,
            "tekes-confirm"
        );
        assert!(
            host.get(output_wrap_id)
                .unwrap()
                .component::<HoverRevealContent>()
                .unwrap()
                .is_hovered(),
            "in-place copy confirmation must preserve hover state"
        );

        // Real pointer click on Thumbs Up switches icon and selected state in-place.
        let up_center = host.get(TRANSCRIPT_UP_BTN_ID).unwrap().frame().center();
        pointer_click(&mut host, up_center);
        let records = host.drain_action_records();
        let intents = surface.handle_actions(&mut host, &snapshot, &records);
        assert_eq!(
            intents,
            vec![TranscriptIntent::FeedbackTurn {
                turn_key: "t1".to_owned(),
                positive: true,
            }]
        );
        assert_eq!(
            host.get(TRANSCRIPT_UP_ICON_ID)
                .and_then(|n| n.component::<IconContent>())
                .expect("up icon")
                .glyph()
                .name,
            "tekes-thumbs-up-fill"
        );
        assert!(
            host.get(TRANSCRIPT_UP_BTN_ID)
                .and_then(|n| n.component::<Button>())
                .expect("up button")
                .is_selected()
        );
        assert!(
            host.get(output_wrap_id)
                .unwrap()
                .component::<HoverRevealContent>()
                .unwrap()
                .is_hovered(),
            "in-place feedback toggle must preserve hover state"
        );

        // Settling a second turn must release t1's singleton metadata before building t2
        // so TRANSCRIPT_COPY_BTN_ID maps to t2's CopyText (not CopyLatest fallback).
        snapshot.transcript.turns.push(make_turn(
            "t2",
            "completed",
            Some(ts + 5_000.0),
            Some(ts + 7_000.0),
        ));
        snapshot
            .transcript
            .items
            .push(make_item("u2", "t2", TranscriptItemKind::User, "second"));
        snapshot.transcript.items.push(make_item(
            "a2",
            "t2",
            TranscriptItemKind::Assistant,
            "second reply",
        ));
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        host.render(
            &mut Scene::new(),
            &mut text,
            bounds,
            bounds,
            tekes_ui_tokens::Theme::LIGHT.into(),
        )
        .expect("render second turn");
        let copy2_center = host.get(TRANSCRIPT_COPY_BTN_ID).unwrap().frame().center();
        pointer_click(&mut host, copy2_center);
        let records2 = host.drain_action_records();
        let intents2 = surface.handle_actions(&mut host, &snapshot, &records2);
        assert_eq!(
            intents2,
            vec![TranscriptIntent::CopyText("second reply".to_owned())]
        );
    }
}
