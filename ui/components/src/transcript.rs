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
mod a2ui_mount;
#[cfg(test)]
mod a2ui_tests;
mod text_reveal;
#[cfg(test)]
mod text_reveal_tests;
use a2ui_mount::*;
use chrono::{DateTime, Datelike, Local, TimeZone, Timelike};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::{Duration, Instant};
use tekes_agent_contract::SessionMessageFeedbackRating;
use tekes_agent_presentation::{
    ActionablePrompt, ComposerDestination, ConnectionPhase, RunPhase, RunScope, RunSnapshot,
    SubmissionPhase, TranscriptAttachmentDisplayItem, TranscriptBlockContent, TranscriptDocument,
    TranscriptItem, TranscriptItemKind, TranscriptToolCardModel, TranscriptToolReportWording,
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
        IconContent, IconImage, IconRenderError, ImageContent, ImageSemantics, Lifecycle,
        OverlayAnchor, RichContent, RichDocument, ScrollContent, SearchCommandKind,
        SearchFieldContent, StackContent, TextContent, TextFieldContent, TextViewport,
    },
    extended::{Banner, EmptyState, NoticeTone},
    layout::{Insets, MeasuredChild},
};
use tekes_ui_motion::state_transition::StateTransition;
use tekes_ui_motion::{Motion, MotionOptions, MotionSpec, Spring};
use tekes_ui_scene::{ImageQuad, Rect, Scene, Size, TransformedImageQuad};
use tekes_ui_text::{LabelOptions, LabelOverflow};
use tekes_ui_tokens::{Spacing, proposal, proposal::layout::MainAxisDistribution};
use text_reveal::*;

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
const TRANSCRIPT_TOOL_ROW_STRIDE: u64 = 16;
const CHEVRON_ICON_PRIMARY: &str = "tekes-chevron-right";
const CHEVRON_ICON_FALLBACK: &str = "tekes-forward";
const CHEVRON_EXPANDED_ANGLE: f64 = std::f64::consts::FRAC_PI_2;

fn disclosure_chevron_motion() -> Motion {
    let seconds = proposal::control_duration("disclosure_reveal").unwrap_or(0.22);
    let spring_duration = Duration::from_secs_f64(f64::from(seconds.max(0.001)));
    Motion::new(MotionSpec::Spring(
        Spring::new(8.0, 1.0).expect("validated disclosure_reveal spring"),
    ))
    .with_options(MotionOptions {
        logical_duration: Some(spring_duration),
        max_duration: spring_duration,
        ..MotionOptions::default()
    })
}

fn target_chevron_angle(expanded: bool) -> f64 {
    if expanded {
        CHEVRON_EXPANDED_ANGLE
    } else {
        0.0
    }
}

#[derive(Debug)]
struct ChevronRotationState {
    transition: Option<StateTransition<f64>>,
    angle: f64,
    target_expanded: bool,
    reduced_motion: bool,
    last_now: Duration,
}

impl ChevronRotationState {
    fn new(expanded: bool) -> Self {
        Self {
            transition: None,
            angle: target_chevron_angle(expanded),
            target_expanded: expanded,
            reduced_motion: false,
            last_now: Duration::ZERO,
        }
    }

    #[cfg(test)]
    fn current_angle(&self) -> f64 {
        self.angle
    }

    #[cfg(test)]
    fn target_expanded(&self) -> bool {
        self.target_expanded
    }

    #[cfg(test)]
    fn needs_animation(&self) -> bool {
        self.transition
            .as_ref()
            .is_some_and(StateTransition::needs_frame)
    }

    fn step(&mut self, expanded: bool, now: Duration, reduced_motion: bool) -> (f64, bool) {
        let target = target_chevron_angle(expanded);
        let safe_now = if now < self.last_now {
            self.last_now
        } else {
            now
        };
        if self.transition.is_none()
            && let Ok(t) = StateTransition::new(self.angle, safe_now, reduced_motion)
        {
            self.transition = Some(t);
            self.reduced_motion = reduced_motion;
            self.last_now = safe_now;
        }
        let Some(transition) = self.transition.as_mut() else {
            self.target_expanded = expanded;
            self.angle = target;
            self.reduced_motion = reduced_motion;
            return (target, false);
        };
        if self.reduced_motion != reduced_motion {
            let _ = transition.set_reduced_motion(reduced_motion, safe_now);
            self.reduced_motion = reduced_motion;
        }
        if expanded != self.target_expanded {
            self.target_expanded = expanded;
            let _ = transition.animate_to(target, disclosure_chevron_motion(), safe_now);
        }
        if reduced_motion {
            self.angle = target;
            self.last_now = safe_now;
            return (target, false);
        }
        if let Ok(frame) = transition.advance(safe_now) {
            self.angle = frame.sample.value;
        }
        self.last_now = safe_now;
        (self.angle, transition.needs_frame())
    }
}

#[derive(Debug)]
struct RotatingChevron {
    icon_name: &'static str,
    expanded: bool,
    state: Rc<RefCell<ChevronRotationState>>,
    resource: Option<IconImage>,
    error: Option<IconRenderError>,
}

impl RotatingChevron {
    fn new(expanded: bool, state: Rc<RefCell<ChevronRotationState>>) -> Self {
        Self {
            icon_name: CHEVRON_ICON_PRIMARY,
            expanded,
            state,
            resource: None,
            error: None,
        }
    }

    #[cfg(test)]
    fn icon_name(&self) -> &'static str {
        self.icon_name
    }

    #[cfg(test)]
    fn current_angle(&self) -> f64 {
        self.state.borrow().current_angle()
    }
}

impl Component for RotatingChevron {
    fn curve_subtree_capability(&self) -> CurveSubtreeCapability {
        CurveSubtreeCapability::Local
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

    fn rectangular_input_geometry(&self) -> bool {
        true
    }

    fn requires_icon_services(&self) -> bool {
        true
    }

    fn icon_error(&self) -> Option<IconRenderError> {
        self.error
    }

    fn semantic_hidden(&self) -> bool {
        true
    }

    fn measure(&mut self, text: &mut dyn ButtonTextRenderer, available: Size) -> MeasuredChild {
        self.error = None;
        let role = proposal::TextRole::UiBody;
        let scale = text.resolved_font_size(role) / role.style().size;
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let side = proposal::metric("size", "size-icon-standard").unwrap_or(14.0) * 0.85 * scale;
        let side = side.min(available.width).min(available.height).max(0.0);
        MeasuredChild::new(Size::new(side, side))
    }

    fn arrange(&mut self, _text: &mut dyn ButtonTextRenderer, frame: Rect, clip: Rect) {
        if frame.intersection(&clip).is_none() {
            self.resource = None;
        }
    }

    fn paint(
        &mut self,
        scene: &mut Scene,
        text: &mut dyn ButtonTextRenderer,
        frame: Rect,
        clip: Rect,
        theme: ContentTheme,
    ) {
        self.error = None;
        if frame.intersection(&clip).is_none()
            || frame.size.width <= 0.0
            || frame.size.height <= 0.0
        {
            self.resource = None;
            return;
        }
        let allow_frames = text.animation_frames_allowed();
        let (angle_f64, animate) = if let Some(motion) = text.motion_context() {
            let reduced = motion.reduced_motion || !allow_frames;
            self.state
                .borrow_mut()
                .step(self.expanded, motion.now, reduced)
        } else {
            let target = target_chevron_angle(self.expanded);
            let mut st = self.state.borrow_mut();
            st.target_expanded = self.expanded;
            st.angle = target;
            (target, false)
        };
        let angle = angle_f64 as f32;

        let tint = if let Some(ink) = theme.icon_foreground() {
            ink
        } else if let Some(fg) = theme.foreground() {
            fg
        } else {
            match tekes_ui_tokens::surface_palette::resolve_surface(
                theme.palette(),
                theme.surface(),
                "content",
                "rest",
            ) {
                Ok(colors) => colors.icon,
                Err(_) => {
                    self.error = Some(IconRenderError::UnsupportedTone);
                    self.resource = None;
                    return;
                }
            }
        };

        let backing = text.backing_scale();
        let Some(service) = text.icon_renderer() else {
            self.error = Some(IconRenderError::UnsupportedRenderer);
            self.resource = None;
            return;
        };

        let side = frame.size.width.min(frame.size.height).max(0.0);
        let draw_rect = Rect::new(
            frame.min_x() + (frame.size.width - side) * 0.5,
            frame.min_y() + (frame.size.height - side) * 0.5,
            side,
            side,
        );
        let prepared = service
            .prepare_icon(self.icon_name, side, backing, tint)
            .or_else(|err| {
                if err == IconRenderError::UnknownIcon && self.icon_name != CHEVRON_ICON_FALLBACK {
                    self.icon_name = CHEVRON_ICON_FALLBACK;
                    service.prepare_icon(CHEVRON_ICON_FALLBACK, side, backing, tint)
                } else {
                    Err(err)
                }
            });
        match prepared {
            Ok(image) => {
                let quad = ImageQuad {
                    rect: draw_rect,
                    image: image.id(),
                    opacity: 1.0,
                };
                scene.push_clip(clip);
                if angle.abs() <= 1e-4 {
                    scene.push_image(quad);
                } else {
                    scene.push_transformed_image(TransformedImageQuad::new(quad, angle));
                }
                scene.pop_clip();
                self.resource = Some(image);
            }
            Err(error) => {
                self.resource = None;
                self.error = Some(error);
            }
        }
        if self.error.is_none() && self.resource.is_some() && animate && allow_frames {
            text.request_animation_frame();
        }
    }

    fn lifecycle(&mut self, event: Lifecycle) {
        if event == Lifecycle::Unmounted {
            self.resource = None;
            self.error = None;
        }
    }

    fn semantics(&self) -> ContentSemantics {
        ContentSemantics::new(ContentRole::Text, "")
    }
}

fn normalize_single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Clone, Debug)]
struct BridgedEchoTurn {
    dest_key: String,
    source_destination: Option<ComposerDestination>,
    turn: TurnRenderModel,
    saw_in_queue: bool,
}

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
    reconciliation_ids: Vec<String>,
    user_text: String,
    input_timestamp_ms: Option<i64>,
    is_input_pending: bool,
    attachments: Vec<HistoryAttachment>,
    reasoning_parts: Vec<String>,
    reasoning_duration: Option<String>,
    tools: Vec<TurnToolModel>,
    assistant_markdown: String,
    output_messages: Vec<TurnOutputMessage>,
    output_ended_at_ms: Option<i64>,
    error_text: Option<String>,
    info_text: Option<String>,
    show_thinking: bool,
    is_turn_running: bool,
    is_settled_output: bool,
    is_latest_settled: bool,
    can_feedback: bool,
    can_fork: bool,
}

impl TurnRenderModel {
    fn same_except_activity(&self, other: &Self) -> bool {
        self.turn_key == other.turn_key
            && self.reconciliation_ids == other.reconciliation_ids
            && self.user_text == other.user_text
            && self.input_timestamp_ms == other.input_timestamp_ms
            && self.is_input_pending == other.is_input_pending
            && self.attachments == other.attachments
            && self.reasoning_parts == other.reasoning_parts
            && self.reasoning_duration == other.reasoning_duration
            && self.assistant_markdown == other.assistant_markdown
            && self.output_messages == other.output_messages
            && self.output_ended_at_ms == other.output_ended_at_ms
            && self.error_text == other.error_text
            && self.info_text == other.info_text
            && self.show_thinking == other.show_thinking
            && self.is_settled_output == other.is_settled_output
            && self.is_latest_settled == other.is_latest_settled
            && self.can_feedback == other.can_feedback
            && self.can_fork == other.can_fork
    }

    fn has_assistant_prose(&self) -> bool {
        self.output_messages
            .iter()
            .any(|m| m.is_assistant && !m.text.trim().is_empty())
    }

    fn has_provisional_assistant(&self) -> bool {
        self.output_messages
            .iter()
            .any(|m| m.is_assistant && m.is_provisional)
    }

    fn is_live_for_reveal(&self) -> bool {
        self.is_turn_running || self.has_provisional_assistant()
    }

    fn activity_title(&self, locale: crate::AgentLocale) -> String {
        let has_reason = !self.reasoning_parts.is_empty();
        let tool_count = self.tools.len();
        let any_running = self.is_turn_running || self.tools.iter().any(|t| t.running);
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct MountedTurnSig {
    turn: TurnRenderModel,
    expanded: bool,
    expanded_tools: BTreeSet<String>,
    a2ui: Option<TurnA2uiSig>,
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
    next_tool_row_slot: u64,
    next_tool_id: u64,
    next_body_part_id: u64,
    next_a2ui_slot: u64,
    turn_key_to_slot: BTreeMap<String, u64>,
    tool_row_slots: BTreeMap<(String, String), u64>,
    a2ui_block_slots: BTreeMap<String, u64>,
    doc_revisions: BTreeMap<String, u64>,
    seen_doc_keys: BTreeSet<String>,
    doc_version: Option<ReadingDocumentVersion>,
    mounted_turn_sigs: BTreeMap<String, MountedTurnSig>,
    mounted_turn_order: Vec<String>,
    turn_toggle_ids: BTreeMap<String, ComponentId>,
    turn_chevron_ids: BTreeMap<String, ComponentId>,
    turn_rich_ids: BTreeMap<String, ComponentId>,
    turn_all_rich_ids: BTreeMap<String, Vec<ComponentId>>,
    mounted_rich_ids: Vec<ComponentId>,
    a2ui_scope: Option<(RunScope, u64)>,
    active_a2ui_scope: Option<(RunScope, u64)>,
    active_a2ui_interactive: bool,
    a2ui_reset_generation: u64,
    a2ui_surfaces: A2uiSurfaceStore,
    pending_a2ui_actions: Vec<(RunScope, u64, String, String)>,
    turn_a2ui_slots: BTreeMap<String, Vec<u64>>,
    turn_a2ui_keys: BTreeMap<String, Vec<String>>,
    turn_a2ui_interactive_ids: BTreeMap<String, Vec<ComponentId>>,
    turn_a2ui_blocks: BTreeMap<String, Vec<(String, String)>>,
    mounted_a2ui_blocks: Vec<(String, String)>,
    mounted_a2ui_keys: BTreeSet<String>,
    mounted_interactive_a2ui_ids: BTreeSet<ComponentId>,
    activity_toggle_targets: BTreeMap<ComponentId, String>,
    tool_toggle_targets: BTreeMap<ComponentId, (String, String)>,
    turn_tool_toggle_ids: BTreeMap<String, BTreeMap<String, ComponentId>>,
    turn_tool_chevron_ids: BTreeMap<String, BTreeMap<String, ComponentId>>,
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
    expanded_tool_calls: BTreeMap<String, BTreeSet<String>>,
    chevron_states: BTreeMap<String, Rc<RefCell<ChevronRotationState>>>,
    bridged_echo_turns: BTreeMap<String, BridgedEchoTurn>,
    default_expand_thinking: bool,
    show_reasoning: bool,
    search_query: String,
    search_open: bool,
    rich_doc_revision: u64,
    last_notice_sig: String,
    last_has_earlier: bool,
    last_jump_pill_visible: bool,
    session_error: Option<String>,
    navigation_notice: Option<String>,
    history_cached: bool,
    can_reconnect: bool,
    show_setup: bool,
    last_revealed_turn_key: Option<String>,
    choice_bindings: BTreeMap<ComponentId, ActionableChoiceBinding>,
    rendered_actionables: Vec<ActionablePrompt>,
    paged_output: crate::transcript_paged_output::PagedOutputController,
    last_turn_is_live: bool,
    has_pending_submission: bool,
    last_composer_occlusion: f32,
    needs_post_layout_paged_reconcile: bool,
    text_reveal: TranscriptTextRevealTracker,
}

impl Default for TranscriptSurface {
    fn default() -> Self {
        Self::new()
    }
}

/// Ceiling applied to unbounded vertical `available.height` (e.g. `ScrollContent`'s `1e8_f32`)
/// during transcript document measurement. At `2^18` (ULP = `1/64 pt`), `Content::measure_content`'s
/// `outer_available.height - inset_edges(...).height` preserves small vertical paddings
/// (2pt/3pt/4pt/6pt) bit-for-bit while leaving ample headroom for long single turns.
const TRANSCRIPT_MEASURE_HEIGHT_CEILING: f32 = 262_144.0;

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
            next_tool_row_slot: 0,
            next_tool_id: TRANSCRIPT_TOOL_DETAIL_BASE,
            next_body_part_id: TRANSCRIPT_BODY_PART_BASE,
            next_a2ui_slot: 0,
            turn_key_to_slot: BTreeMap::new(),
            tool_row_slots: BTreeMap::new(),
            a2ui_block_slots: BTreeMap::new(),
            doc_revisions: BTreeMap::new(),
            seen_doc_keys: BTreeSet::new(),
            doc_version: None,
            mounted_turn_sigs: BTreeMap::new(),
            mounted_turn_order: Vec::new(),
            turn_toggle_ids: BTreeMap::new(),
            turn_chevron_ids: BTreeMap::new(),
            turn_rich_ids: BTreeMap::new(),
            turn_all_rich_ids: BTreeMap::new(),
            mounted_rich_ids: Vec::new(),
            a2ui_scope: None,
            active_a2ui_scope: None,
            active_a2ui_interactive: false,
            a2ui_reset_generation: 0,
            a2ui_surfaces: A2uiSurfaceStore::new(),
            pending_a2ui_actions: Vec::new(),
            turn_a2ui_slots: BTreeMap::new(),
            turn_a2ui_keys: BTreeMap::new(),
            turn_a2ui_interactive_ids: BTreeMap::new(),
            turn_a2ui_blocks: BTreeMap::new(),
            mounted_a2ui_blocks: Vec::new(),
            mounted_a2ui_keys: BTreeSet::new(),
            mounted_interactive_a2ui_ids: BTreeSet::new(),
            activity_toggle_targets: BTreeMap::new(),
            tool_toggle_targets: BTreeMap::new(),
            turn_tool_toggle_ids: BTreeMap::new(),
            turn_tool_chevron_ids: BTreeMap::new(),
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
            expanded_tool_calls: BTreeMap::new(),
            chevron_states: BTreeMap::new(),
            bridged_echo_turns: BTreeMap::new(),
            default_expand_thinking: false,
            show_reasoning: true,
            search_query: String::new(),
            search_open: false,
            rich_doc_revision: 1,
            last_notice_sig: String::new(),
            last_has_earlier: false,
            last_jump_pill_visible: false,
            session_error: None,
            navigation_notice: None,
            history_cached: true,
            can_reconnect: true,
            show_setup: false,
            last_revealed_turn_key: None,
            choice_bindings: BTreeMap::new(),
            rendered_actionables: Vec::new(),
            paged_output: crate::transcript_paged_output::PagedOutputController::new(),
            last_turn_is_live: false,
            has_pending_submission: false,
            last_composer_occlusion: 0.0,
            needs_post_layout_paged_reconcile: false,
            text_reveal: TranscriptTextRevealTracker::new(),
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

    pub fn set_a2ui_scope(&mut self, scope: Option<(RunScope, u64)>) {
        if self.a2ui_scope == scope {
            return;
        }
        self.a2ui_scope = scope;
        self.reset_a2ui_runtime();
        self.text_reveal.mark_auth_changed();
    }

    pub fn drain_a2ui_actions(&mut self) -> Vec<(RunScope, u64, String, String)> {
        if self.active_a2ui_scope.is_none()
            || self.active_a2ui_scope != self.a2ui_scope
            || !self.active_a2ui_interactive
        {
            self.pending_a2ui_actions.clear();
            let _ = self.a2ui_surfaces.0.drain_actions();
            return Vec::new();
        }
        self.harvest_pending_a2ui_actions();
        std::mem::take(&mut self.pending_a2ui_actions)
    }

    fn reset_a2ui_runtime(&mut self) {
        self.a2ui_surfaces.0.reset();
        let _ = self.a2ui_surfaces.0.drain_actions();
        self.active_a2ui_scope = None;
        self.active_a2ui_interactive = false;
        self.pending_a2ui_actions.clear();
        self.mounted_a2ui_blocks.clear();
        self.mounted_a2ui_keys.clear();
        self.mounted_interactive_a2ui_ids.clear();
        self.a2ui_reset_generation = self.a2ui_reset_generation.saturating_add(1);
    }

    fn harvest_pending_a2ui_actions(&mut self) {
        let Some((scope, epoch)) = &self.active_a2ui_scope else {
            let _ = self.a2ui_surfaces.0.drain_actions();
            return;
        };
        if !self.active_a2ui_interactive {
            let _ = self.a2ui_surfaces.0.drain_actions();
            return;
        }
        for (key, json) in self.a2ui_surfaces.0.drain_actions() {
            if self.mounted_a2ui_keys.contains(&key) {
                self.pending_a2ui_actions
                    .push((scope.clone(), *epoch, key, json));
            }
        }
    }

    fn slot_for_a2ui_block(&mut self, block_key: &str) -> u64 {
        if let Some(&slot) = self.a2ui_block_slots.get(block_key) {
            return slot;
        }
        let slot = self.next_a2ui_slot;
        self.next_a2ui_slot = self.next_a2ui_slot.saturating_add(1);
        self.a2ui_block_slots.insert(block_key.to_owned(), slot);
        slot
    }

    fn alloc_body_part_id(&mut self) -> ComponentId {
        let id = ComponentId(self.next_body_part_id);
        self.next_body_part_id = self.next_body_part_id.saturating_add(1);
        id
    }

    fn refresh_mounted_turn_indices(&mut self) {
        self.mounted_rich_ids = self
            .mounted_turn_order
            .iter()
            .flat_map(|k| {
                self.turn_all_rich_ids
                    .get(k)
                    .into_iter()
                    .flat_map(|ids| ids.iter().copied())
            })
            .collect();
        self.mounted_a2ui_blocks = self
            .mounted_turn_order
            .iter()
            .flat_map(|k| {
                self.turn_a2ui_blocks
                    .get(k)
                    .into_iter()
                    .flat_map(|blocks| blocks.iter().cloned())
            })
            .collect();
        self.mounted_a2ui_keys = self
            .mounted_turn_order
            .iter()
            .flat_map(|k| {
                self.turn_a2ui_keys
                    .get(k)
                    .into_iter()
                    .flat_map(|keys| keys.iter().cloned())
            })
            .collect();
        self.mounted_interactive_a2ui_ids = self
            .mounted_turn_order
            .iter()
            .flat_map(|k| {
                self.turn_a2ui_interactive_ids
                    .get(k)
                    .into_iter()
                    .flat_map(|ids| ids.iter().copied())
            })
            .collect();
        self.pending_a2ui_actions
            .retain(|(_, _, key, _)| self.mounted_a2ui_keys.contains(key));
    }

    #[cfg(test)]
    fn a2ui_surface_ids_for_turn(&self, turn_key: &str) -> Vec<ComponentId> {
        self.turn_a2ui_slots
            .get(turn_key)
            .into_iter()
            .flat_map(|slots| {
                slots.iter().map(|&slot| {
                    ComponentId(TRANSCRIPT_A2UI_BLOCK_BASE + slot * TRANSCRIPT_A2UI_BLOCK_STRIDE)
                })
            })
            .collect()
    }

    #[cfg(test)]
    fn a2ui_keys_for_turn(&self, turn_key: &str) -> Vec<String> {
        self.turn_a2ui_keys
            .get(turn_key)
            .cloned()
            .unwrap_or_default()
    }

    #[cfg(test)]
    fn tracked_reveal_segment_count(&self) -> usize {
        self.text_reveal.tracked_segment_count()
    }

    #[cfg(test)]
    fn has_tracked_reveal_segment(&self, turn_key: &str, segment_idx: usize) -> bool {
        self.text_reveal.has_segment(turn_key, segment_idx)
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

        let centered_column = CenteredColumn::content_with_measure_height_ceiling(
            TRANSCRIPT_SCROLL_COLUMN_ID,
            scroll_inner,
            TRANSCRIPT_MEASURE_HEIGHT_CEILING,
        );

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

    fn slot_for_tool_row(&mut self, turn_key: &str, tool_id: &str) -> u64 {
        let key = (turn_key.to_owned(), tool_id.to_owned());
        if let Some(&slot) = self.tool_row_slots.get(&key) {
            return slot;
        }
        let slot = self.next_tool_row_slot;
        self.next_tool_row_slot = self.next_tool_row_slot.saturating_add(1);
        self.tool_row_slots.insert(key, slot);
        slot
    }

    fn chevron_state(&mut self, key: String, expanded: bool) -> Rc<RefCell<ChevronRotationState>> {
        self.chevron_states
            .entry(key)
            .or_insert_with(|| Rc::new(RefCell::new(ChevronRotationState::new(expanded))))
            .clone()
    }

    fn adopt_turn_identity(&mut self, old_key: &str, new_key: &str) {
        if old_key == new_key {
            return;
        }
        if let Some(slot) = self.turn_key_to_slot.remove(old_key) {
            self.turn_key_to_slot
                .entry(new_key.to_owned())
                .or_insert(slot);
        }
        if let Some(mut sig) = self.mounted_turn_sigs.remove(old_key) {
            sig.turn.turn_key = new_key.to_owned();
            self.mounted_turn_sigs
                .entry(new_key.to_owned())
                .or_insert(sig);
        }
        for key in &mut self.mounted_turn_order {
            if key == old_key {
                *key = new_key.to_owned();
            }
        }
        if let Some(toggle_id) = self.turn_toggle_ids.remove(old_key) {
            self.activity_toggle_targets
                .insert(toggle_id, new_key.to_owned());
            self.turn_toggle_ids.insert(new_key.to_owned(), toggle_id);
        }
        if let Some(chev_id) = self.turn_chevron_ids.remove(old_key) {
            self.turn_chevron_ids.insert(new_key.to_owned(), chev_id);
        }
        if let Some(rich_id) = self.turn_rich_ids.remove(old_key) {
            self.turn_rich_ids.insert(new_key.to_owned(), rich_id);
        }
        if let Some(rich_ids) = self.turn_all_rich_ids.remove(old_key) {
            self.turn_all_rich_ids.insert(new_key.to_owned(), rich_ids);
        }
        if let Some(slots) = self.turn_a2ui_slots.remove(old_key) {
            self.turn_a2ui_slots.insert(new_key.to_owned(), slots);
        }
        if let Some(keys) = self.turn_a2ui_keys.remove(old_key) {
            self.turn_a2ui_keys.insert(new_key.to_owned(), keys);
        }
        if let Some(ids) = self.turn_a2ui_interactive_ids.remove(old_key) {
            self.turn_a2ui_interactive_ids
                .insert(new_key.to_owned(), ids);
        }
        if let Some(blocks) = self.turn_a2ui_blocks.remove(old_key) {
            self.turn_a2ui_blocks.insert(new_key.to_owned(), blocks);
        }
        if let Some(tool_toggles) = self.turn_tool_toggle_ids.remove(old_key) {
            let mut moved = BTreeMap::new();
            for (tool_id, comp_id) in tool_toggles {
                self.tool_toggle_targets
                    .insert(comp_id, (new_key.to_owned(), tool_id.clone()));
                moved.insert(tool_id, comp_id);
            }
            self.turn_tool_toggle_ids.insert(new_key.to_owned(), moved);
        }
        if let Some(tool_chevs) = self.turn_tool_chevron_ids.remove(old_key) {
            self.turn_tool_chevron_ids
                .insert(new_key.to_owned(), tool_chevs);
        }
        if let Some(tool_actions) = self.turn_tool_action_ids.remove(old_key) {
            self.turn_tool_action_ids
                .insert(new_key.to_owned(), tool_actions);
        }
        if let Some(footnotes) = self.turn_footnote_ids.remove(old_key) {
            self.turn_footnote_ids.insert(new_key.to_owned(), footnotes);
        }
        if let Some(feedback) = self.turn_feedback_controls.remove(old_key) {
            self.turn_feedback_controls
                .insert(new_key.to_owned(), feedback);
        }
        if let Some(rating) = self.turn_feedback_ratings.remove(old_key) {
            self.turn_feedback_ratings
                .entry(new_key.to_owned())
                .or_insert(rating);
        }
        if self.expanded_activity_turns.remove(old_key) {
            self.expanded_activity_turns.insert(new_key.to_owned());
        }
        if let Some(tools) = self.expanded_tool_calls.remove(old_key) {
            self.expanded_tool_calls
                .entry(new_key.to_owned())
                .or_default()
                .extend(tools);
        }
        let old_chev_key = format!("turn:{old_key}");
        let new_chev_key = format!("turn:{new_key}");
        if let Some(st) = self.chevron_states.remove(&old_chev_key) {
            self.chevron_states.entry(new_chev_key).or_insert(st);
        }
        self.text_reveal.adopt_turn_identity(old_key, new_key);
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
        self.turn_chevron_ids.remove(turn_key);
        if let Some(tool_toggles) = self.turn_tool_toggle_ids.remove(turn_key) {
            for id in tool_toggles.into_values() {
                self.tool_toggle_targets.remove(&id);
            }
        }
        self.turn_tool_chevron_ids.remove(turn_key);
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
        self.turn_all_rich_ids.remove(turn_key);
        self.turn_a2ui_slots.remove(turn_key);
        self.turn_a2ui_keys.remove(turn_key);
        self.turn_a2ui_interactive_ids.remove(turn_key);
        self.turn_a2ui_blocks.remove(turn_key);
    }

    fn build_tool_row_content(
        &mut self,
        turn_key: &str,
        tool: &TurnToolModel,
        tool_expanded: bool,
    ) -> (ComponentId, Content) {
        let slot = self.slot_for_tool_row(turn_key, &tool.tool_id);
        let row_base = TRANSCRIPT_TOOL_ROW_BASE + slot * TRANSCRIPT_TOOL_ROW_STRIDE;
        let row_container_id = ComponentId(row_base);
        let tool_toggle_id = ComponentId(row_base + 1);
        let tool_toggle_inner_id = ComponentId(row_base + 2);
        let tool_icon_id = ComponentId(row_base + 3);
        let tool_label_id = ComponentId(row_base + 4);
        let tool_chevron_id = ComponentId(row_base + 5);
        let tool_action_btn_id = ComponentId(row_base + 6);
        let tool_action_icon_id = ComponentId(row_base + 7);

        let raw_label = if !tool.header.trim().is_empty() {
            &tool.header
        } else {
            &tool.summary
        };
        let row_label = normalize_single_line(raw_label);
        let label_content = Content::new(tool_label_id, secondary_text(row_label.clone()))
            .with_label_layout(LabelOptions::single_line(LabelOverflow::TailEllipsis))
            .expect("TextContent supports single-line tail ellipsis");
        let tool_chev_state =
            self.chevron_state(format!("tool:{turn_key}:{}", tool.tool_id), tool_expanded);
        let tool_inner = StackContent::horizontal(
            Spacing::Tight.value(),
            vec![
                plain_icon(tool_icon_id, &tool.icon_name),
                label_content,
                Content::new(
                    tool_chevron_id,
                    RotatingChevron::new(tool_expanded, tool_chev_state),
                ),
            ],
        )
        .with_flexible_child(tool_label_id)
        .into_content_with_padding(tool_toggle_inner_id, Insets::new(2.0, 6.0, 2.0, 6.0));
        let tool_help = if tool_expanded {
            self.locale.text("Collapse tool details", "收起工具详情")
        } else {
            self.locale.text("Expand tool details", "展开工具详情")
        };
        let mut tool_btn = Button::new(tool_inner)
            .with_accessible_name(&row_label)
            .with_help(tool_help)
            .with_frame_policy(ButtonFramePolicy::Exact)
            .with_content_alignment(MainAxisDistribution::SpaceBetween);
        tool_btn.set_variant(ButtonVariant::Quiet);
        self.tool_toggle_targets
            .insert(tool_toggle_id, (turn_key.to_owned(), tool.tool_id.clone()));
        self.turn_tool_toggle_ids
            .entry(turn_key.to_owned())
            .or_default()
            .insert(tool.tool_id.clone(), tool_toggle_id);
        self.turn_tool_chevron_ids
            .entry(turn_key.to_owned())
            .or_default()
            .insert(tool.tool_id.clone(), tool_chevron_id);

        let action_target = if let Some(path) = &tool.artifact_path {
            Some((
                TranscriptToolTarget::Artifact(path.clone()),
                "tekes-open-external",
                self.locale.text("Open file", "打开文件"),
            ))
        } else if tool.is_subagent {
            Some((
                TranscriptToolTarget::Subagent {
                    call_id: tool.tool_id.clone(),
                    title: tool.header.clone(),
                },
                "tekes-open-external",
                self.locale.text("Open subagent", "打开子代理"),
            ))
        } else {
            None
        };
        let mut row_items = vec![Content::new(tool_toggle_id, tool_btn)];
        if let Some((target, action_icon, action_label)) = action_target {
            let mut act_btn = icon_button(tool_action_icon_id, action_icon, action_label);
            act_btn.set_variant(ButtonVariant::Quiet);
            self.tool_action_targets.insert(tool_action_btn_id, target);
            let ids = self
                .turn_tool_action_ids
                .entry(turn_key.to_owned())
                .or_default();
            if !ids.contains(&tool_action_btn_id) {
                ids.push(tool_action_btn_id);
            }
            row_items.push(Content::new(tool_action_btn_id, act_btn));
        }
        (
            row_container_id,
            Content::new(
                row_container_id,
                StackContent::horizontal(Spacing::Micro.value(), row_items)
                    .with_flexible_child(tool_toggle_id),
            ),
        )
    }

    fn build_tool_detail_content(
        &mut self,
        tool: &TurnToolModel,
        row_base: u64,
    ) -> (ComponentId, Content) {
        let tool_detail_wrap_id = ComponentId(row_base + 8);
        let tool_detail_empty_id = ComponentId(row_base + 9);
        let tool_detail_sections_id = ComponentId(row_base + 10);
        let mut io_rows = Vec::new();
        if let Some(card) = &tool.card
            && let Some(card_content) =
                build_tool_card_content(card, self.locale, &mut self.next_tool_id)
        {
            io_rows.push(card_content);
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
            io_rows.push(Content::new(
                tool_detail_sections_id,
                StackContent::vertical(4.0, sec_rows),
            ));
        } else {
            io_rows.push(Content::new(
                tool_detail_empty_id,
                caption_text(
                    self.locale
                        .text("No input/output details yet", "暂无输入输出明细"),
                ),
            ));
        }
        (
            tool_detail_wrap_id,
            StackContent::vertical(4.0, io_rows)
                .into_content_with_padding(tool_detail_wrap_id, Insets::new(2.0, 0.0, 6.0, 20.0)),
        )
    }

    fn turn_owns_captured_control(&self, turn_key: &str, captured: ComponentId) -> bool {
        if self.turn_toggle_ids.get(turn_key) == Some(&captured) {
            return true;
        }
        if self
            .turn_tool_toggle_ids
            .get(turn_key)
            .is_some_and(|m| m.values().any(|&id| id == captured))
        {
            return true;
        }
        if self
            .turn_tool_action_ids
            .get(turn_key)
            .is_some_and(|ids| ids.contains(&captured))
        {
            return true;
        }
        if self
            .turn_footnote_ids
            .get(turn_key)
            .is_some_and(|ids| ids.contains(&captured))
        {
            return true;
        }
        if self
            .turn_all_rich_ids
            .get(turn_key)
            .is_some_and(|ids| ids.contains(&captured))
        {
            return true;
        }
        if self.turn_a2ui_slots.get(turn_key).is_some_and(|slots| {
            slots.iter().any(|&slot| {
                let block_base = TRANSCRIPT_A2UI_BLOCK_BASE + slot * TRANSCRIPT_A2UI_BLOCK_STRIDE;
                captured.0 >= block_base && captured.0 < block_base + TRANSCRIPT_A2UI_BLOCK_STRIDE
            })
        }) {
            return true;
        }
        if let Some(&slot) = self.turn_key_to_slot.get(turn_key) {
            let base = TRANSCRIPT_TURN_BASE + slot * TRANSCRIPT_TURN_STRIDE;
            if captured.0 >= base && captured.0 < base + TRANSCRIPT_TURN_STRIDE {
                return true;
            }
        }
        false
    }

    fn tool_action_kind(tool: &TurnToolModel) -> u8 {
        if tool.artifact_path.is_some() {
            1
        } else if tool.is_subagent {
            2
        } else {
            0
        }
    }

    fn apply_inplace_activity_title(
        &self,
        host: &mut ContentHost,
        turn_key: &str,
        next_title: &str,
    ) {
        if let Some(&slot) = self.turn_key_to_slot.get(turn_key) {
            let base = TRANSCRIPT_TURN_BASE + slot * TRANSCRIPT_TURN_STRIDE;
            if let Some(label) = host
                .get_mut(ComponentId(base + 6))
                .and_then(|n| n.component_mut::<TextContent>())
            {
                label.set_text(next_title.to_owned());
            }
            if let Some(btn) = host
                .get_mut(ComponentId(base + 5))
                .and_then(|n| n.component_mut::<Button>())
            {
                btn.set_accessible_name(Some(next_title.to_owned()));
            }
        }
    }

    fn apply_inplace_expanded_update(
        &mut self,
        host: &mut ContentHost,
        prev_turn: &TurnRenderModel,
        next_turn: &TurnRenderModel,
        expanded_tools: &BTreeSet<String>,
        next_title: &str,
    ) {
        self.apply_inplace_activity_title(host, &next_turn.turn_key, next_title);
        let Some(&slot) = self.turn_key_to_slot.get(&next_turn.turn_key) else {
            return;
        };
        let detail_stack_id = ComponentId(TRANSCRIPT_TURN_BASE + slot * TRANSCRIPT_TURN_STRIDE + 7);
        let reasoning_id = ComponentId(TRANSCRIPT_TURN_BASE + slot * TRANSCRIPT_TURN_STRIDE + 11);

        let prev_by_id: BTreeMap<&str, &TurnToolModel> = prev_turn
            .tools
            .iter()
            .map(|t| (t.tool_id.as_str(), t))
            .collect();
        let next_ids: BTreeSet<&str> = next_turn.tools.iter().map(|t| t.tool_id.as_str()).collect();

        // Remove obsolete tool rows/details whose tool_id disappeared.
        for prev_tool in &prev_turn.tools {
            if next_ids.contains(prev_tool.tool_id.as_str()) {
                continue;
            }
            if let Some(row_slot) = self
                .tool_row_slots
                .get(&(next_turn.turn_key.clone(), prev_tool.tool_id.clone()))
                .copied()
            {
                let row_base = TRANSCRIPT_TOOL_ROW_BASE + row_slot * TRANSCRIPT_TOOL_ROW_STRIDE;
                let _ = host.remove(ComponentId(row_base));
                let _ = host.remove(ComponentId(row_base + 8));
                self.tool_toggle_targets.remove(&ComponentId(row_base + 1));
                self.tool_action_targets.remove(&ComponentId(row_base + 6));
                if let Some(ids) = self.turn_tool_action_ids.get_mut(&next_turn.turn_key) {
                    ids.retain(|&id| id != ComponentId(row_base + 6));
                }
            }
            if let Some(m) = self.turn_tool_toggle_ids.get_mut(&next_turn.turn_key) {
                m.remove(&prev_tool.tool_id);
            }
            if let Some(m) = self.turn_tool_chevron_ids.get_mut(&next_turn.turn_key) {
                m.remove(&prev_tool.tool_id);
            }
        }

        let mut desired_detail_ids = Vec::with_capacity(next_turn.tools.len() + 1);
        if host.get(reasoning_id).is_some() {
            desired_detail_ids.push(reasoning_id);
        }

        for tool in &next_turn.tools {
            let tool_expanded = expanded_tools.contains(&tool.tool_id);
            let row_slot = self.slot_for_tool_row(&next_turn.turn_key, &tool.tool_id);
            let row_base = TRANSCRIPT_TOOL_ROW_BASE + row_slot * TRANSCRIPT_TOOL_ROW_STRIDE;
            let row_container_id = ComponentId(row_base);
            let detail_wrap_id = ComponentId(row_base + 8);
            let prev_tool = prev_by_id.get(tool.tool_id.as_str()).copied();
            let same_action_kind = prev_tool
                .is_some_and(|p| Self::tool_action_kind(p) == Self::tool_action_kind(tool));

            if host.get(row_container_id).is_some() && same_action_kind {
                // Keep existing row/Button mounted (preserving press/capture/hover/focus/chevron).
                let raw_label = if !tool.header.trim().is_empty() {
                    &tool.header
                } else {
                    &tool.summary
                };
                let row_label = normalize_single_line(raw_label);
                let prev_label = prev_tool.map(|p| {
                    let raw = if !p.header.trim().is_empty() {
                        &p.header
                    } else {
                        &p.summary
                    };
                    normalize_single_line(raw)
                });
                if prev_label.as_deref() != Some(row_label.as_str()) {
                    if let Some(label) = host
                        .get_mut(ComponentId(row_base + 4))
                        .and_then(|n| n.component_mut::<TextContent>())
                    {
                        label.set_text(row_label.clone());
                    }
                    if let Some(btn) = host
                        .get_mut(ComponentId(row_base + 1))
                        .and_then(|n| n.component_mut::<Button>())
                    {
                        btn.set_accessible_name(Some(row_label));
                    }
                }
                if prev_tool.is_none_or(|p| p.icon_name != tool.icon_name)
                    && let Some(icon) = host
                        .get_mut(ComponentId(row_base + 3))
                        .and_then(|n| n.component_mut::<IconContent>())
                {
                    let _ = icon.set_glyph(&tool.icon_name);
                }
                if let Some(path) = &tool.artifact_path {
                    self.tool_action_targets.insert(
                        ComponentId(row_base + 6),
                        TranscriptToolTarget::Artifact(path.clone()),
                    );
                } else if tool.is_subagent {
                    self.tool_action_targets.insert(
                        ComponentId(row_base + 6),
                        TranscriptToolTarget::Subagent {
                            call_id: tool.tool_id.clone(),
                            title: tool.header.clone(),
                        },
                    );
                }
            } else {
                if host.get(row_container_id).is_some() {
                    let _ = host.remove(row_container_id);
                    self.tool_toggle_targets.remove(&ComponentId(row_base + 1));
                    self.tool_action_targets.remove(&ComponentId(row_base + 6));
                    if let Some(ids) = self.turn_tool_action_ids.get_mut(&next_turn.turn_key) {
                        ids.retain(|&id| id != ComponentId(row_base + 6));
                    }
                }
                let (_, row_content) =
                    self.build_tool_row_content(&next_turn.turn_key, tool, tool_expanded);
                let _ = host.insert(detail_stack_id, row_content);
            }
            desired_detail_ids.push(row_container_id);

            if tool_expanded {
                let detail_changed = prev_tool.is_none_or(|p| {
                    p.card != tool.card || p.detail_sections != tool.detail_sections
                });
                if detail_changed || host.get(detail_wrap_id).is_none() {
                    if host.get(detail_wrap_id).is_some() {
                        let _ = host.remove(detail_wrap_id);
                    }
                    let (_, detail_content) = self.build_tool_detail_content(tool, row_base);
                    let _ = host.insert(detail_stack_id, detail_content);
                }
                desired_detail_ids.push(detail_wrap_id);
            } else if host.get(detail_wrap_id).is_some() {
                let _ = host.remove(detail_wrap_id);
            }
        }

        let _ = host.reorder(detail_stack_id, &desired_detail_ids);
    }

    fn build_assistant_body(
        &mut self,
        dest_key: &str,
        turn: &TurnRenderModel,
        base: u64,
        parsed_body: Option<&ParsedTurnBody>,
        reveal_ctx: TurnRevealContext,
    ) -> Option<Content> {
        let mut active_reveal_segments = BTreeSet::new();
        let is_live_turn = turn.is_live_for_reveal();
        let make_rich = |surface: &mut Self,
                         id: ComponentId,
                         markdown: &str,
                         suffix: &str,
                         is_assistant: bool,
                         segment_idx: usize,
                         active_reveal_segments: &mut BTreeSet<usize>| {
            surface.rich_doc_revision = surface.rich_doc_revision.saturating_add(1).max(1);
            let doc = RichDocument::from_styled_markdown(markdown);
            let reveal_state = surface.text_reveal.resolve_segment(
                &turn.turn_key,
                segment_idx,
                doc.text(),
                is_assistant,
                is_live_turn,
                reveal_ctx,
            );
            if is_assistant && !surface.text_reveal.is_empty() {
                active_reveal_segments.insert(segment_idx);
            }
            let mut rich = RichContent::new(
                format!("turn-rich-{dest_key}-{}{suffix}", turn.turn_key),
                surface.rich_doc_revision,
                doc,
            )
            .expect("valid turn RichContent")
            .with_markdown_preferences();
            if let Some(state) = reveal_state {
                rich = rich.with_text_reveal(state);
            }
            Content::new(id, rich)
        };

        let Some(parsed) = parsed_body.filter(|p| p.has_a2ui) else {
            let (markdown, is_assistant) = match parsed_body {
                Some(parsed) => match parsed.single_markdown.as_deref() {
                    Some(md) => (md, parsed.single_markdown_is_assistant),
                    None => {
                        self.text_reveal
                            .prune_turn_segments(&turn.turn_key, &active_reveal_segments);
                        return None;
                    }
                },
                None if !turn.assistant_markdown.is_empty() => {
                    (turn.assistant_markdown.as_str(), turn.has_assistant_prose())
                }
                None => {
                    self.text_reveal
                        .prune_turn_segments(&turn.turn_key, &active_reveal_segments);
                    return None;
                }
            };
            let rich_id = ComponentId(base + 16);
            let content = make_rich(
                self,
                rich_id,
                markdown,
                "",
                is_assistant,
                0,
                &mut active_reveal_segments,
            );
            self.text_reveal
                .prune_turn_segments(&turn.turn_key, &active_reveal_segments);
            self.turn_rich_ids.insert(turn.turn_key.clone(), rich_id);
            self.turn_all_rich_ids
                .insert(turn.turn_key.clone(), vec![rich_id]);
            return Some(content);
        };

        let mut body_parts = Vec::with_capacity(parsed.parts.len());
        let mut all_rich_ids = Vec::new();
        let mut a2ui_slots = Vec::new();
        let mut a2ui_keys = Vec::new();
        let mut a2ui_interactive_ids = Vec::new();
        let mut a2ui_blocks = Vec::new();
        let mut preceding_a2ui = 0usize;

        for (part_idx, part) in parsed.parts.iter().enumerate() {
            match part {
                ParsedBodyPart::Markdown {
                    text: md,
                    is_assistant,
                } => {
                    let is_first = all_rich_ids.is_empty();
                    let rich_id = if is_first {
                        ComponentId(base + 16)
                    } else {
                        self.alloc_body_part_id()
                    };
                    let suffix = if is_first {
                        String::new()
                    } else {
                        format!("-part-{part_idx}")
                    };
                    body_parts.push(make_rich(
                        self,
                        rich_id,
                        md,
                        &suffix,
                        *is_assistant,
                        preceding_a2ui,
                        &mut active_reveal_segments,
                    ));
                    if is_first {
                        self.turn_rich_ids.insert(turn.turn_key.clone(), rich_id);
                    }
                    all_rich_ids.push(rich_id);
                }
                ParsedBodyPart::A2ui {
                    key,
                    raw,
                    interactive,
                } => {
                    let slot = self.slot_for_a2ui_block(key);
                    let surface_id = ComponentId(
                        TRANSCRIPT_A2UI_BLOCK_BASE + slot * TRANSCRIPT_A2UI_BLOCK_STRIDE,
                    );
                    match self
                        .a2ui_surfaces
                        .0
                        .render(key, raw, surface_id, *interactive)
                    {
                        Ok(content) => {
                            body_parts.push(content);
                            a2ui_slots.push(slot);
                            a2ui_keys.push(key.clone());
                            if *interactive {
                                a2ui_interactive_ids.push(surface_id);
                            }
                        }
                        Err(err) => {
                            let error_content =
                                build_a2ui_error_content(self.locale, &err, raw, &mut || {
                                    self.alloc_body_part_id()
                                });
                            body_parts.push(error_content);
                        }
                    }
                    a2ui_blocks.push((key.clone(), raw.clone()));
                    preceding_a2ui = preceding_a2ui.saturating_add(1);
                }
            }
        }
        self.text_reveal
            .prune_turn_segments(&turn.turn_key, &active_reveal_segments);

        if !all_rich_ids.is_empty() {
            self.turn_all_rich_ids
                .insert(turn.turn_key.clone(), all_rich_ids);
        }
        if !a2ui_slots.is_empty() {
            self.turn_a2ui_slots
                .insert(turn.turn_key.clone(), a2ui_slots);
        }
        if !a2ui_keys.is_empty() {
            self.turn_a2ui_keys.insert(turn.turn_key.clone(), a2ui_keys);
        }
        if !a2ui_interactive_ids.is_empty() {
            self.turn_a2ui_interactive_ids
                .insert(turn.turn_key.clone(), a2ui_interactive_ids);
        }
        if !a2ui_blocks.is_empty() {
            self.turn_a2ui_blocks
                .insert(turn.turn_key.clone(), a2ui_blocks);
        }

        if body_parts.is_empty() {
            None
        } else if body_parts.len() == 1 {
            body_parts.pop()
        } else {
            Some(Content::new(
                ComponentId(base + 43),
                StackContent::vertical(Spacing::Regular.value(), body_parts),
            ))
        }
    }

    fn build_turn_content(
        &mut self,
        dest_key: &str,
        turn: &TurnRenderModel,
        expanded: bool,
        parsed_body: Option<&ParsedTurnBody>,
        reveal_ctx: TurnRevealContext,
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
            let chevron_id = ComponentId(base + 42);
            self.turn_toggle_ids
                .insert(turn.turn_key.clone(), toggle_id);
            self.turn_chevron_ids
                .insert(turn.turn_key.clone(), chevron_id);
            self.activity_toggle_targets
                .insert(toggle_id, turn.turn_key.clone());
            let chev_state = self.chevron_state(format!("turn:{}", turn.turn_key), expanded);
            let toggle_inner = StackContent::horizontal(
                Spacing::Micro.value(),
                vec![
                    Content::new(
                        ComponentId(base + 6),
                        secondary_text(activity_title.clone()),
                    ),
                    Content::new(chevron_id, RotatingChevron::new(expanded, chev_state)),
                ],
            )
            .into_content_with_padding(ComponentId(base + 10), Insets::new(3.0, 8.0, 3.0, 8.0));
            let toggle_help = if expanded {
                self.locale.text("Collapse details", "收起详情")
            } else {
                self.locale.text("Expand details", "展开详情")
            };
            let mut toggle_btn = Button::new(toggle_inner)
                .with_accessible_name(activity_title)
                .with_help(toggle_help)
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
                    let tool_expanded = self.is_tool_expanded(&turn.turn_key, &tool.tool_id);
                    let slot = self.slot_for_tool_row(&turn.turn_key, &tool.tool_id);
                    let row_base = TRANSCRIPT_TOOL_ROW_BASE + slot * TRANSCRIPT_TOOL_ROW_STRIDE;
                    let (_, row_content) =
                        self.build_tool_row_content(&turn.turn_key, tool, tool_expanded);
                    detail_children.push(row_content);
                    if tool_expanded {
                        let (_, detail_content) = self.build_tool_detail_content(tool, row_base);
                        detail_children.push(detail_content);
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

        let mut assistant_body: Option<Content> = None;
        if let Some(body) = self.build_assistant_body(dest_key, turn, base, parsed_body, reveal_ctx)
        {
            if turn.is_settled_output {
                assistant_body = Some(body);
            } else {
                children.push(body);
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
            if let Some(body_node) = assistant_body {
                let wrap = Content::new(
                    ComponentId(base + 40),
                    HoverRevealContent::new(body_node, footnote_row, 2.0),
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
            const MODEL_UNAVAILABLE_PREFIX: &str = "Model unavailable; previous selection kept. Choose another model or check Settings.\nDetails: ";
            let panel_content = if let Some(detail) = err.strip_prefix(MODEL_UNAVAILABLE_PREFIX) {
                let headline = self.locale.text(
                    "Model unavailable; previous selection kept. Choose another model or check Settings.",
                    "模型不可用，已保留原选择。请切换其他模型或在设置中检查配置。",
                );
                let detail_line = format!("{}: {detail}", self.locale.text("Details", "详情"));
                Content::new(
                    ComponentId(389),
                    StackContent::vertical(
                        Spacing::Micro.value(),
                        vec![
                            Content::new(TRANSCRIPT_STATUS_ID, label_text(headline)),
                            Content::new(TRANSCRIPT_ERROR_DETAIL_ID, caption_text(detail_line)),
                        ],
                    ),
                )
            } else {
                Content::new(TRANSCRIPT_STATUS_ID, secondary_text(err.clone()))
            };
            children.push(card_panel(
                TRANSCRIPT_ERROR_PANEL_ID,
                panel_content,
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

    pub fn unrevealed_tail(&self, host: &ContentHost) -> f32 {
        host.get(TRANSCRIPT_SCROLL_ID)
            .and_then(|c| c.component::<ScrollContent>())
            .and_then(ScrollContent::reading_viewport_metrics)
            .map_or(0.0, |m| {
                m.unrevealed_content_tail(self.last_composer_occlusion)
            })
    }

    pub fn has_unrevealed_tail(&self, host: &ContentHost) -> bool {
        self.unrevealed_tail(host) > 0.0
    }

    fn should_show_jump_pill(&self, host: &ContentHost) -> bool {
        let Some(scroll) = host
            .get(TRANSCRIPT_SCROLL_ID)
            .and_then(|c| c.component::<ScrollContent>())
        else {
            return false;
        };
        if scroll.is_following_latest() {
            return false;
        }
        scroll
            .reading_viewport_metrics()
            .is_some_and(|m| m.has_unrevealed_tail(self.last_composer_occlusion))
    }

    pub fn sync_jump_pill(&mut self, host: &mut ContentHost) -> bool {
        let show = self.should_show_jump_pill(host);
        let mounted = host.get(TRANSCRIPT_LATEST_BTN_ID).is_some();
        if show == self.last_jump_pill_visible && mounted == show {
            return false;
        }
        self.last_jump_pill_visible = show;
        if !show {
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
        true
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
        let current_dest = snapshot.selection.as_ref().map(|s| &s.destination);
        let run_is_idle = snapshot
            .run
            .as_ref()
            .is_some_and(|run| run.phase == RunPhase::Idle);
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
        let mut turns = collect_turn_models(
            snapshot,
            &self.search_query,
            self.show_reasoning,
            waiting_turn,
            self.locale,
        );

        let durable_rec_ids: BTreeSet<String> = turns
            .iter()
            .filter(|t| !t.turn_key.starts_with("echo-turn:"))
            .flat_map(|t| t.reconciliation_ids.iter().cloned())
            .collect();
        let queue_rec_ids: BTreeSet<String> = snapshot
            .run
            .as_ref()
            .into_iter()
            .flat_map(|r| r.queue.iter())
            .filter_map(|raw| {
                raw.get("rpcId")
                    .and_then(|v| v.as_str())
                    .or_else(|| {
                        raw.get("message")
                            .and_then(|m| m.get("rpcId"))
                            .and_then(|v| v.as_str())
                    })
                    .or_else(|| {
                        let message = raw.get("message")?;
                        if message.get("role").and_then(|v| v.as_str()) == Some("user")
                            && message
                                .get("source")
                                .and_then(|s| s.get("kind"))
                                .and_then(|v| v.as_str())
                                == Some("user")
                        {
                            message
                                .get("source")
                                .and_then(|s| s.get("rpcId"))
                                .and_then(|v| v.as_str())
                        } else {
                            None
                        }
                    })
            })
            .map(str::to_owned)
            .collect();
        let has_settled_non_echo = turns
            .iter()
            .any(|t| !t.turn_key.starts_with("echo-turn:") && t.is_settled_output);

        // Capture non-busy echo turns so a transient `run.queue` reconciliation on idle submit
        // never makes the user bubble vanish before the durable `user/message` arrives.
        if run_is_idle || snapshot.run.is_none() {
            for turn in &turns {
                if let Some(sub_id) = turn.turn_key.strip_prefix("echo-turn:") {
                    let sub_ok = snapshot.submissions.iter().any(|s| {
                        s.id == sub_id
                            && !matches!(
                                s.phase,
                                SubmissionPhase::Failed | SubmissionPhase::Unknown
                            )
                    });
                    if sub_ok {
                        let saw_in_queue = self
                            .bridged_echo_turns
                            .get(sub_id)
                            .is_some_and(|b| b.saw_in_queue)
                            || queue_rec_ids.contains(sub_id);
                        self.bridged_echo_turns.insert(
                            sub_id.to_owned(),
                            BridgedEchoTurn {
                                dest_key: dest_key.to_owned(),
                                source_destination: current_dest.cloned(),
                                turn: turn.clone(),
                                saw_in_queue,
                            },
                        );
                    }
                }
            }
        }

        // Update / retire bridged echo turns with strict destination & submission scoping.
        let mut to_remove_bridges = Vec::new();
        for (sub_id, bridge) in &mut self.bridged_echo_turns {
            if queue_rec_ids.contains(sub_id) {
                bridge.saw_in_queue = true;
            }
            let same_dest = bridge.dest_key == dest_key;
            let materialized_to_current = !same_dest
                && matches!(
                    (&bridge.source_destination, current_dest),
                    (
                        Some(old_dest @ ComposerDestination::NewThread { .. }),
                        Some(ComposerDestination::Run { scope }),
                    ) if snapshot.submissions.iter().any(|s| {
                        s.id == *sub_id
                            && s.destination == *old_dest
                            && s.resolved_scope.as_ref() == Some(scope)
                            && !matches!(
                                s.phase,
                                SubmissionPhase::Failed | SubmissionPhase::Unknown
                            )
                    })
                );
            if materialized_to_current {
                bridge.dest_key = dest_key.to_owned();
                bridge.source_destination = current_dest.cloned();
            } else if !same_dest {
                to_remove_bridges.push(sub_id.clone());
                continue;
            }
            let sub_alive = snapshot.submissions.iter().any(|s| {
                s.id == *sub_id
                    && !matches!(s.phase, SubmissionPhase::Failed | SubmissionPhase::Unknown)
            });
            if durable_rec_ids.contains(sub_id)
                || !sub_alive
                || (bridge.saw_in_queue
                    && run_is_idle
                    && !queue_rec_ids.contains(sub_id)
                    && has_settled_non_echo)
            {
                to_remove_bridges.push(sub_id.clone());
            }
        }
        let mut migrated_echo_slot: Option<String> = None;
        for (sub_id, bridge) in &self.bridged_echo_turns {
            if to_remove_bridges.contains(sub_id) {
                continue;
            }
            let echo_key = format!("echo-turn:{sub_id}");
            if !turns.iter().any(|t| t.turn_key == echo_key) {
                turns.push(bridge.turn.clone());
                if !self.last_dest_key.is_empty() && self.last_dest_key != dest_key {
                    migrated_echo_slot = Some(echo_key);
                }
            }
        }
        for sub_id in to_remove_bridges {
            self.bridged_echo_turns.remove(&sub_id);
        }

        // Adopt existing echo-turn slots when their durable `turn:N` arrives so the UserBubble
        // stays mounted in the exact same slot without unmounting/remounting.
        for turn in &turns {
            if turn.turn_key.starts_with("echo-turn:") {
                continue;
            }
            for rec_id in &turn.reconciliation_ids {
                let echo_key = format!("echo-turn:{rec_id}");
                if self.turn_key_to_slot.contains_key(&echo_key)
                    && !self.turn_key_to_slot.contains_key(&turn.turn_key)
                {
                    self.adopt_turn_identity(&echo_key, &turn.turn_key);
                    break;
                }
            }
        }

        let reading_key = format!("transcript:{dest_key}:q:{}", self.search_query);
        let switched_doc = self.selected_key != reading_key || self.doc_version.is_none();
        let run_running = snapshot
            .run
            .as_ref()
            .is_some_and(|run| run.phase == RunPhase::Running && run.error.is_none());
        // Preserve the already-mounted provisional foreground user turn across the
        // transient Kernel `run.queue` handoff gap (same reading document, active
        // submission ownership, exact reconciliation-ID match, non-failed, and no
        // prior turn currently open/live). Never fabricates content and clears
        // immediately on confirmation, failure/cancel, queue removal, or switch.
        if !switched_doc
            && self.session_error.is_none()
            && snapshot.connection.phase == ConnectionPhase::Connected
            && snapshot.run.as_ref().is_none_or(|r| {
                r.error.is_none()
                    && !matches!(
                        r.phase,
                        RunPhase::Archived
                            | RunPhase::Unavailable
                            | RunPhase::Interrupted
                            | RunPhase::WaitingForInput
                    )
            })
            && let Some(prev_last_key) = self.mounted_turn_order.last()
            && let Some(MountedTurnSig {
                turn: prev_last_turn,
                ..
            }) = self.mounted_turn_sigs.get(prev_last_key)
            && (prev_last_turn.is_input_pending
                || prev_last_turn.turn_key.starts_with("echo-turn:"))
            && !prev_last_turn.reconciliation_ids.is_empty()
            && !turns.iter().any(|t| t.turn_key == prev_last_turn.turn_key)
            && !turns.iter().any(|t| {
                t.reconciliation_ids
                    .iter()
                    .any(|id| prev_last_turn.reconciliation_ids.iter().any(|p| p == id))
            })
        {
            let prev_prefix = &self.mounted_turn_order[..self.mounted_turn_order.len() - 1];
            let prefix_matches = turns.len() >= prev_prefix.len()
                && turns[..prev_prefix.len()]
                    .iter()
                    .zip(prev_prefix.iter())
                    .all(|(t, k)| t.turn_key == *k);
            let exact_regression = prefix_matches && turns.len() == prev_prefix.len();
            let trailing_empty_thinking_turn = prefix_matches
                && turns.len() == prev_prefix.len() + 1
                && turns.last().is_some_and(|last| {
                    last.show_thinking
                        && last.user_text.is_empty()
                        && last.attachments.is_empty()
                        && last.reasoning_parts.is_empty()
                        && last.tools.is_empty()
                        && last.assistant_markdown.is_empty()
                        && last.error_text.is_none()
                        && last.info_text.is_none()
                        && last.reconciliation_ids.is_empty()
                });
            let prefix_turns = if trailing_empty_thinking_turn {
                &turns[..prev_prefix.len()]
            } else {
                &turns[..]
            };
            let trailing_empty_key = trailing_empty_thinking_turn
                .then(|| turns.last().map(|t| t.turn_key.as_str()))
                .flatten();
            let owned_by_active_submit = self
                .paged_output
                .active_turn_key()
                .is_some_and(|k| k == prev_last_turn.turn_key)
                || (self.paged_output.diagnostics().armed_for_submit
                    && (trailing_empty_thinking_turn
                        || snapshot.run.as_ref().is_none_or(|r| {
                            matches!(r.phase, RunPhase::Idle | RunPhase::Loading)
                        })));
            let prior_turn_live = prefix_turns.iter().any(|t| {
                t.show_thinking
                    || t.tools.iter().any(|tool| tool.running)
                    || t.is_input_pending
                    || (!t.is_settled_output && t.error_text.is_none())
                    || (run_running && t.error_text.is_none() && t.output_ended_at_ms.is_none())
            });
            let open_prior_turn = !prefix_turns.is_empty()
                && snapshot.transcript.turns.iter().any(|t| {
                    Some(t.id.as_str()) != trailing_empty_key
                        && t.ended_at.is_none()
                        && !matches!(
                            t.status.as_str(),
                            "completed" | "error" | "interrupted" | "cancelled" | "aborted"
                        )
                });
            let matched_sub_failed_or_unknown = snapshot.submissions.iter().any(|s| {
                prev_last_turn
                    .reconciliation_ids
                    .iter()
                    .any(|id| id == &s.id)
                    && matches!(
                        s.phase,
                        tekes_agent_presentation::SubmissionPhase::Failed
                            | tekes_agent_presentation::SubmissionPhase::Unknown
                    )
            });
            let matched_in_queue = snapshot.run.as_ref().is_some_and(|r| {
                r.queue.iter().any(|q| {
                    let rpc_id = q
                        .get("rpcId")
                        .and_then(|v| v.as_str())
                        .or_else(|| {
                            q.get("message")
                                .and_then(|m| m.get("rpcId"))
                                .and_then(|v| v.as_str())
                        })
                        .or_else(|| {
                            let message = q.get("message")?;
                            if message.get("role").and_then(|v| v.as_str()) == Some("user")
                                && message
                                    .get("source")
                                    .and_then(|s| s.get("kind"))
                                    .and_then(|v| v.as_str())
                                    == Some("user")
                            {
                                message
                                    .get("source")
                                    .and_then(|s| s.get("rpcId"))
                                    .and_then(|v| v.as_str())
                            } else {
                                None
                            }
                        })
                        .filter(|id| !id.is_empty());
                    rpc_id
                        .is_some_and(|id| prev_last_turn.reconciliation_ids.iter().any(|p| p == id))
                })
            });
            let matched_unreconciled_sub = snapshot.submissions.iter().any(|s| {
                !s.reconciled
                    && prev_last_turn
                        .reconciliation_ids
                        .iter()
                        .any(|id| id == &s.id)
                    && matches!(
                        s.phase,
                        tekes_agent_presentation::SubmissionPhase::Prepared
                            | tekes_agent_presentation::SubmissionPhase::Dispatched
                            | tekes_agent_presentation::SubmissionPhase::Admitted
                    )
            });
            if (exact_regression || trailing_empty_thinking_turn)
                && owned_by_active_submit
                && !prior_turn_live
                && !open_prior_turn
                && !matched_sub_failed_or_unknown
                && (matched_in_queue || matched_unreconciled_sub)
            {
                let mut bridged = prev_last_turn.clone();
                if trailing_empty_thinking_turn {
                    bridged.show_thinking = true;
                    turns.pop();
                }
                turns.push(bridged);
            }
        }
        self.last_turn_is_live = turns.last().is_some_and(|t| {
            !t.is_settled_output
                || t.show_thinking
                || t.tools.iter().any(|tool| tool.running)
                || (run_running && t.error_text.is_none() && t.output_ended_at_ms.is_none())
        });
        self.has_pending_submission = snapshot.submissions.iter().any(|s| s.blocks_submission())
            || snapshot.run.as_ref().is_some_and(|r| !r.queue.is_empty());
        let auth_scope = authorized_a2ui_scope(self.a2ui_scope.as_ref(), snapshot);
        let a2ui_interactive = auth_scope.is_some() && is_a2ui_interactive(snapshot);

        let mut parsed_bodies: BTreeMap<String, ParsedTurnBody> = BTreeMap::new();
        let mut desired_a2ui_seq: Vec<(String, String)> = Vec::new();
        if auth_scope.is_some() {
            for turn in &turns {
                let parsed =
                    parse_turn_body(&turn.turn_key, &turn.output_messages, a2ui_interactive);
                if parsed.has_a2ui {
                    for part in &parsed.parts {
                        if let ParsedBodyPart::A2ui { key, raw, .. } = part {
                            desired_a2ui_seq.push((key.clone(), raw.clone()));
                        }
                    }
                }
                parsed_bodies.insert(turn.turn_key.clone(), parsed);
            }
        }

        let auth_changed = self.active_a2ui_scope != auth_scope;
        let interactivity_lost = self.active_a2ui_interactive && !a2ui_interactive;
        let non_monotonic_a2ui = !switched_doc
            && !auth_changed
            && auth_scope.is_some()
            && !is_monotonic_a2ui_sequence(&self.mounted_a2ui_blocks, &desired_a2ui_seq);
        if switched_doc || auth_changed || interactivity_lost || non_monotonic_a2ui {
            self.reset_a2ui_runtime();
        } else if auth_scope.is_some() && a2ui_interactive {
            self.harvest_pending_a2ui_actions();
        }
        let turn_a2ui_sig = auth_scope.as_ref().map(|(scope, epoch)| TurnA2uiSig {
            scope: scope.clone(),
            epoch: *epoch,
            interactive: a2ui_interactive,
            reset_generation: self.a2ui_reset_generation,
        });
        self.active_a2ui_scope = auth_scope.clone();
        self.active_a2ui_interactive = a2ui_interactive;

        let mut desired_keys = Vec::with_capacity(turns.len());
        let mut desired_sigs: BTreeMap<String, MountedTurnSig> = BTreeMap::new();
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
            let expanded_tools = self
                .expanded_tool_calls
                .get(&turn.turn_key)
                .cloned()
                .unwrap_or_default();
            desired_keys.push(turn.turn_key.clone());
            desired_sigs.insert(
                turn.turn_key.clone(),
                MountedTurnSig {
                    turn,
                    expanded,
                    expanded_tools,
                    a2ui: turn_a2ui_sig.clone(),
                },
            );
            turn_ids.push(ComponentId(
                TRANSCRIPT_TURN_BASE + slot * TRANSCRIPT_TURN_STRIDE,
            ));
        }

        if switched_doc {
            let was_empty_or_draft = self.mounted_turn_order.is_empty()
                || self.last_dest_key.is_empty()
                || self.last_dest_key.contains("new-thread")
                || self.last_dest_key.starts_with("draft:");
            self.paged_output.on_document_switched(was_empty_or_draft);
            if self.paged_output.diagnostics().armed_for_submit {
                self.needs_post_layout_paged_reconcile = true;
            }
            let stale_keys: Vec<String> = self
                .mounted_turn_sigs
                .keys()
                .filter(|k| migrated_echo_slot.as_deref() != Some(k.as_str()))
                .cloned()
                .collect();
            for key in stale_keys {
                self.release_turn_metadata(&key);
            }
            self.mounted_turn_sigs.clear();
            self.mounted_turn_order.clear();

            let reveal_plan = self.text_reveal.begin_switched_document(
                &reading_key,
                &self.search_query,
                snapshot,
                current_dest,
                migrated_echo_slot.as_deref(),
                &desired_keys,
                |k| desired_sigs[k].turn.is_live_for_reveal(),
                |k| desired_sigs[k].turn.has_assistant_prose(),
            );
            let mut built_turns = Vec::with_capacity(desired_keys.len());
            for key in &desired_keys {
                let sig = &desired_sigs[key];
                let parsed = parsed_bodies.get(key);
                let reveal_ctx =
                    reveal_plan.context_for_turn(sig.turn.is_live_for_reveal(), desired_keys.len());
                built_turns.push(self.build_turn_content(
                    dest_key,
                    &sig.turn,
                    sig.expanded,
                    parsed,
                    reveal_ctx,
                ));
            }
            let _ = self.a2ui_surfaces.0.drain_actions();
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
                self.text_reveal.commit_destination(current_dest);
                self.mounted_turn_sigs = desired_sigs;
                self.mounted_turn_order = desired_keys;
                self.refresh_mounted_turn_indices();
                if self.seen_doc_keys.insert(reading_key) {
                    Self::follow_latest(host);
                }
            }
            return;
        }

        let reveal_plan = self.text_reveal.begin_same_document(
            &reading_key,
            snapshot,
            auth_changed,
            &self.mounted_turn_order,
            &desired_keys,
        );
        if matches!(
            reveal_plan,
            SameDocRevealPlan::SnapshotBoundary | SameDocRevealPlan::AuthChanged
        ) {
            self.text_reveal
                .rebaseline_mounted_segments(host, &self.turn_all_rich_ids);
        }
        if matches!(reveal_plan, SameDocRevealPlan::SnapshotBoundary) {
            self.text_reveal.prune_non_live_turns(|k| {
                desired_sigs
                    .get(k)
                    .is_some_and(|s| s.turn.is_live_for_reveal())
            });
        } else {
            self.text_reveal.prune_superseded_turns(&desired_keys, |k| {
                desired_sigs
                    .get(k)
                    .is_some_and(|s| s.turn.is_live_for_reveal())
            });
        }

        let captured_id = host.pointer_capture().map(|(id, _)| id);
        let focused_a2ui = host
            .focused()
            .filter(|id| self.mounted_interactive_a2ui_ids.contains(id));
        let following = Self::is_following_latest(host).unwrap_or(false);

        let removed_keys: Vec<String> = self
            .mounted_turn_order
            .iter()
            .filter(|k| !desired_sigs.contains_key(k.as_str()))
            .cloned()
            .collect();

        let mut changed_indices = Vec::new();
        let mut inplace_title_updates = Vec::new();
        let mut inplace_expanded_updates = Vec::new();
        let mut deferred_keys = BTreeSet::new();
        for (idx, key) in desired_keys.iter().enumerate() {
            let next_sig = &desired_sigs[key];
            if let Some(prev_sig) = self.mounted_turn_sigs.get(key) {
                if prev_sig == next_sig {
                    continue;
                }
                let turn_captured =
                    captured_id.is_some_and(|cid| self.turn_owns_captured_control(key, cid));
                let same_a2ui_sig = prev_sig.a2ui == next_sig.a2ui;
                let prev_turn = &prev_sig.turn;
                let next_turn = &next_sig.turn;
                if same_a2ui_sig
                    && !prev_sig.expanded
                    && !next_sig.expanded
                    && prev_turn.same_except_activity(next_turn)
                {
                    let prev_title = prev_turn.activity_title(self.locale);
                    let next_title = next_turn.activity_title(self.locale);
                    if !prev_title.is_empty() && !next_title.is_empty() {
                        inplace_title_updates.push((key.clone(), next_title));
                        continue;
                    }
                }
                if same_a2ui_sig
                    && prev_sig.expanded
                    && next_sig.expanded
                    && prev_turn.same_except_activity(next_turn)
                    && prev_sig.expanded_tools == next_sig.expanded_tools
                    && (!turn_captured || !following)
                {
                    let prev_title = prev_turn.activity_title(self.locale);
                    let next_title = next_turn.activity_title(self.locale);
                    let captured_row_action_changed = turn_captured
                        && captured_id.is_some_and(|cid| {
                            prev_turn.tools.iter().any(|p| {
                                let Some(row_slot) = self
                                    .tool_row_slots
                                    .get(&(key.clone(), p.tool_id.clone()))
                                    .copied()
                                else {
                                    return false;
                                };
                                let row_base = TRANSCRIPT_TOOL_ROW_BASE
                                    + row_slot * TRANSCRIPT_TOOL_ROW_STRIDE;
                                if cid != ComponentId(row_base + 1)
                                    && cid != ComponentId(row_base + 6)
                                {
                                    return false;
                                }
                                next_turn
                                    .tools
                                    .iter()
                                    .find(|n| n.tool_id == p.tool_id)
                                    .is_none_or(|n| {
                                        Self::tool_action_kind(p) != Self::tool_action_kind(n)
                                    })
                            })
                        });
                    let detail_stack_mounted =
                        self.turn_key_to_slot.get(key).is_some_and(|&slot| {
                            host.get(ComponentId(
                                TRANSCRIPT_TURN_BASE + slot * TRANSCRIPT_TURN_STRIDE + 7,
                            ))
                            .is_some()
                        });
                    if !prev_title.is_empty()
                        && !next_title.is_empty()
                        && detail_stack_mounted
                        && !captured_row_action_changed
                    {
                        inplace_expanded_updates.push((
                            key.clone(),
                            prev_turn.clone(),
                            next_turn.clone(),
                            next_sig.expanded_tools.clone(),
                            next_title,
                        ));
                        continue;
                    }
                }
                if turn_captured && same_a2ui_sig {
                    // Defer full turn rebuild until pointer capture releases so an active
                    // click/press is never cancelled by a mid-press tool/result/final arrival.
                    deferred_keys.insert(key.clone());
                    continue;
                }
            }
            changed_indices.push(idx);
        }
        let order_changed = self.mounted_turn_order != desired_keys;
        self.text_reveal
            .mark_deferred_on_boundary(&reveal_plan, &deferred_keys);

        // Preserve previous signatures for deferred turns so the next sync after release applies them.
        let mut next_mounted_sigs = desired_sigs.clone();
        for key in &deferred_keys {
            if let Some(prev) = self.mounted_turn_sigs.get(key) {
                next_mounted_sigs.insert(key.clone(), prev.clone());
            }
        }

        if removed_keys.is_empty() && changed_indices.is_empty() && !order_changed {
            let had_inplace =
                !inplace_title_updates.is_empty() || !inplace_expanded_updates.is_empty();
            for (key, next_title) in inplace_title_updates {
                self.apply_inplace_activity_title(host, &key, &next_title);
            }
            for (_, prev_turn, next_turn, expanded_tools, next_title) in inplace_expanded_updates {
                self.apply_inplace_expanded_update(
                    host,
                    &prev_turn,
                    &next_turn,
                    &expanded_tools,
                    &next_title,
                );
            }
            if had_inplace {
                self.mounted_turn_sigs = next_mounted_sigs;
            }
            if self.paged_output.is_active() && !self.last_turn_is_live {
                self.needs_post_layout_paged_reconcile = true;
            }
            return;
        }
        if self.paged_output.is_active() || self.paged_output.diagnostics().armed_for_submit {
            self.needs_post_layout_paged_reconcile = true;
        }

        for (key, next_title) in inplace_title_updates {
            self.apply_inplace_activity_title(host, &key, &next_title);
        }
        for (_, prev_turn, next_turn, expanded_tools, next_title) in inplace_expanded_updates {
            self.apply_inplace_expanded_update(
                host,
                &prev_turn,
                &next_turn,
                &expanded_tools,
                &next_title,
            );
        }

        let mut remove_ids = Vec::new();
        for key in &removed_keys {
            self.release_turn_metadata(key);
            self.text_reveal.remove_turn(key);
            if let Some(&slot) = self.turn_key_to_slot.get(key) {
                remove_ids.push(ComponentId(
                    TRANSCRIPT_TURN_BASE + slot * TRANSCRIPT_TURN_STRIDE,
                ));
            }
        }
        for &idx in &changed_indices {
            let key = &desired_keys[idx];
            if self.mounted_turn_sigs.contains_key(key) {
                self.release_turn_metadata(key);
                let slot = self.slot_for_turn(key);
                remove_ids.push(ComponentId(
                    TRANSCRIPT_TURN_BASE + slot * TRANSCRIPT_TURN_STRIDE,
                ));
            }
        }
        let mut insert_contents = Vec::with_capacity(changed_indices.len());
        for &idx in &changed_indices {
            let key = &desired_keys[idx];
            let sig = &desired_sigs[key];
            let parsed = parsed_bodies.get(key);
            let reveal_ctx = self.text_reveal.context_for_same_doc_turn(
                &reveal_plan,
                idx,
                key,
                self.mounted_turn_sigs
                    .get(key)
                    .map(|s| s.turn.is_live_for_reveal()),
                self.mounted_turn_sigs
                    .get(key)
                    .map(|s| s.turn.has_assistant_prose()),
                sig.turn.is_live_for_reveal(),
            );
            insert_contents.push(self.build_turn_content(
                dest_key,
                &sig.turn,
                sig.expanded,
                parsed,
                reveal_ctx,
            ));
        }
        let _ = self.a2ui_surfaces.0.drain_actions();

        let Some(expected) = self.doc_version.clone() else {
            return;
        };
        let rev = self.next_doc_revision(&reading_key);
        let reorder_ids = turn_ids.clone();
        let update_res = host.update_scroll_reading_document(
            TRANSCRIPT_SCROLL_ID,
            &expected,
            rev,
            turn_ids.clone(),
            move |h| {
                for id in remove_ids {
                    let _ = h.remove(id);
                }
                for content in insert_contents {
                    let _ = h.insert(TRANSCRIPT_TURNS_STACK_ID, content);
                }
                let _ = h.reorder(TRANSCRIPT_TURNS_STACK_ID, &reorder_ids);
            },
        );
        match update_res {
            Ok((ver, ())) => {
                self.doc_version = Some(ver);
                self.mounted_turn_sigs = next_mounted_sigs;
                self.mounted_turn_order = desired_keys;
                self.refresh_mounted_turn_indices();
                if let Some(prev_focus) = focused_a2ui
                    && host.focused().is_none()
                    && self.mounted_interactive_a2ui_ids.contains(&prev_focus)
                {
                    let _ = host.focus_preserving_modality(Some(prev_focus));
                }
            }
            Err(_) => {
                // Recover from a stale reading token/document error instead of leaving UI frozen.
                let stale_keys: Vec<String> = self.mounted_turn_sigs.keys().cloned().collect();
                for key in stale_keys {
                    self.release_turn_metadata(&key);
                }
                if auth_scope.is_some() {
                    self.a2ui_surfaces.0.reset();
                }
                let mut rebuilt = Vec::with_capacity(desired_keys.len());
                for key in &desired_keys {
                    let sig = &desired_sigs[key];
                    let parsed = parsed_bodies.get(key);
                    rebuilt.push(self.build_turn_content(
                        dest_key,
                        &sig.turn,
                        sig.expanded,
                        parsed,
                        TurnRevealContext::passive(),
                    ));
                }
                let _ = self.a2ui_surfaces.0.drain_actions();
                let fallback_rev = self.next_doc_revision(&reading_key);
                if let Ok((ver, ())) = host.set_scroll_reading_document(
                    TRANSCRIPT_SCROLL_ID,
                    reading_key,
                    fallback_rev,
                    turn_ids,
                    move |h| {
                        replace_stack_children(h, TRANSCRIPT_TURNS_STACK_ID, rebuilt);
                    },
                ) {
                    self.doc_version = Some(ver);
                    self.mounted_turn_sigs = desired_sigs;
                    self.mounted_turn_order = desired_keys;
                    self.refresh_mounted_turn_indices();
                }
            }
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
                if let Some((turn_key, tool_id)) =
                    self.tool_toggle_targets.get(&record.action.target).cloned()
                {
                    let set = self.expanded_tool_calls.entry(turn_key).or_default();
                    if !set.remove(&tool_id) {
                        set.insert(tool_id);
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
                        let live_key = self
                            .last_turn_is_live
                            .then(|| self.mounted_turn_order.last().cloned())
                            .flatten();
                        self.paged_output.on_jump_to_latest(live_key);
                        if let Some(scroll) = host
                            .get_mut(TRANSCRIPT_SCROLL_ID)
                            .and_then(|c| c.component_mut::<ScrollContent>())
                        {
                            let _ = scroll.set_trailing_slack(0.0);
                        }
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
            // Preserve the current viewport position when expanding/collapsing a group or
            // tool details so long tool lists open from row #1 under the header instead of
            // jumping to the bottom (#103) under `FollowingLatest`.
            Self::stop_following(host);
            self.sync_jump_pill(host);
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

    /// Arm streaming paged output for an explicit user send and resume following.
    pub fn on_user_submit(&mut self, host: &mut ContentHost) {
        self.text_reveal.on_user_submit();
        self.paged_output
            .on_user_submit(self.mounted_turn_order.last().cloned());
        Self::follow_latest(host);
        self.sync_jump_pill(host);
    }

    /// Synchronize actual floating composer overlay height into `ScrollContent`'s
    /// dynamic bottom inset (avoiding double deduction or hardcoded 112pt).
    pub fn sync_floating_composer_occlusion(
        &mut self,
        host: &mut ContentHost,
        composer_height: f32,
    ) {
        let floating = host.get(TRANSCRIPT_SCROLL_OVERLAY_ID).is_none();
        let occlusion = if floating && composer_height.is_finite() {
            composer_height.max(0.0)
        } else {
            0.0
        };
        self.last_composer_occlusion = occlusion;
        if floating && occlusion > 0.0 {
            let desired_bottom = occlusion + crate::transcript_paged_output::COMPOSER_CLEARANCE_GAP;
            let needs_update = host
                .get(TRANSCRIPT_SCROLL_ID)
                .and_then(|c| c.component::<ScrollContent>())
                .is_some_and(|s| {
                    s.reading_viewport_metrics()
                        .is_some_and(|m| (m.bottom_inset - desired_bottom).abs() > 0.5)
                });
            if needs_update
                && let Some(scroll) = host
                    .get_mut(TRANSCRIPT_SCROLL_ID)
                    .and_then(|c| c.component_mut::<ScrollContent>())
            {
                let _ = scroll.set_dynamic_bottom_inset(desired_bottom);
            }
        }
    }

    fn last_turn_reply_anchor_doc_y(
        &self,
        host: &ContentHost,
        viewport_top: f32,
        scroll_y: f32,
    ) -> Option<f32> {
        let turn_key = self.mounted_turn_order.last()?;
        let &slot = self.turn_key_to_slot.get(turn_key)?;
        let base = TRANSCRIPT_TURN_BASE + slot * TRANSCRIPT_TURN_STRIDE;
        // Prefer assistant reply first line top, else Thinking/activity top.
        for candidate in [
            ComponentId(base + 16),
            ComponentId(base + 9),
            ComponentId(base + 4),
        ] {
            if let Some(node) = host.get(candidate) {
                let f = node.frame();
                if f.size.height > 0.0 {
                    return Some((f.min_y() - viewport_top + scroll_y).max(0.0));
                }
            }
        }
        // Fallback before first token arrives: just below attachments or user prompt bubble
        // (NEVER the user prompt bubble top!).
        for after_candidate in [ComponentId(base + 19), ComponentId(base + 26)] {
            if let Some(node) = host.get(after_candidate) {
                let f = node.frame();
                if f.size.height > 0.0 {
                    return Some((f.max_y() + 10.0 - viewport_top + scroll_y).max(0.0));
                }
            }
        }
        None
    }

    /// Reconcile streaming paged output against laid-out viewport geometry.
    pub fn take_needs_post_layout_paged_reconcile(&mut self) -> bool {
        std::mem::take(&mut self.needs_post_layout_paged_reconcile)
    }

    pub fn reconcile_paged_output(&mut self, host: &mut ContentHost, composer_height: f32) {
        if host.pointer_capture().is_some() {
            return;
        }
        self.needs_post_layout_paged_reconcile = false;
        self.sync_floating_composer_occlusion(host, composer_height);
        let Some(metrics) = host
            .get(TRANSCRIPT_SCROLL_ID)
            .and_then(|c| c.component::<ScrollContent>())
            .and_then(ScrollContent::reading_viewport_metrics)
        else {
            return;
        };
        let reply_anchor_doc_y =
            self.last_turn_reply_anchor_doc_y(host, metrics.viewport_top, metrics.scroll_y);
        let last_turn_key = self.mounted_turn_order.last().cloned();
        let (last_turn_reconciliation_ids, last_turn_is_provisional) = last_turn_key
            .as_deref()
            .and_then(|k| self.mounted_turn_sigs.get(k))
            .map(|MountedTurnSig { turn, .. }| {
                (
                    turn.reconciliation_ids.clone(),
                    turn.is_input_pending || turn.turn_key.starts_with("echo-turn:"),
                )
            })
            .unwrap_or_default();
        let input = crate::transcript_paged_output::PagedOutputFrameInput {
            scroll_y: metrics.scroll_y,
            viewport_height: metrics.viewport_height,
            top_inset: metrics.top_inset,
            composer_occlusion: self.last_composer_occlusion,
            content_end: metrics.content_height,
            base_document_height: metrics.base_document_height,
            following: metrics.following,
            last_turn_key: last_turn_key.clone(),
            last_turn_reconciliation_ids: last_turn_reconciliation_ids.clone(),
            last_turn_is_provisional,
            has_pending_submission: self.has_pending_submission,
            last_turn_is_live: self.last_turn_is_live,
            reply_anchor_doc_y,
        };
        let action = {
            let scroll_ref = host
                .get(TRANSCRIPT_SCROLL_ID)
                .and_then(|c| c.component::<ScrollContent>());
            self.paged_output
                .reconcile(&input, |target_doc_y, min_doc_y| {
                    scroll_ref.and_then(|s| s.aligned_line_top_for_doc_y(target_doc_y, min_doc_y))
                })
        };
        match action {
            crate::transcript_paged_output::PagedOutputAction::None => {}
            crate::transcript_paged_output::PagedOutputAction::Hold {
                page_origin,
                trailing_slack,
            } => {
                let needs_slack = (metrics.trailing_slack - trailing_slack).abs() > 0.5;
                let needs_origin = metrics
                    .page_origin
                    .is_none_or(|prev| (prev - page_origin).abs() > 0.5);
                let animating_to_origin = host
                    .get(TRANSCRIPT_SCROLL_ID)
                    .and_then(|c| c.component::<ScrollContent>())
                    .is_some_and(|s| s.is_page_animating_to(page_origin));
                let needs_scroll = (!animating_to_origin
                    && (metrics.scroll_y - page_origin).abs() > 0.5)
                    || metrics.limit_y + 0.005 < page_origin;
                if (needs_slack || needs_origin || needs_scroll)
                    && let Some(scroll) = host
                        .get_mut(TRANSCRIPT_SCROLL_ID)
                        .and_then(|c| c.component_mut::<ScrollContent>())
                {
                    let _ = scroll.set_trailing_slack(trailing_slack);
                    if scroll.set_reading_page_origin_with_motion(
                        Some(page_origin),
                        tekes_ui_controls::ReadingPageMotion::SimplifiedWhenReduced,
                    ) {
                        self.needs_post_layout_paged_reconcile = true;
                    }
                    if let Some(updated) = scroll.reading_viewport_metrics() {
                        self.paged_output.sync_observed_scroll_y(updated.scroll_y);
                    }
                }
            }
            crate::transcript_paged_output::PagedOutputAction::SettleToBottom => {
                let needs_cleanup = metrics.trailing_slack > 0.5 || metrics.page_origin.is_some();
                if needs_cleanup
                    && let Some(scroll) = host
                        .get_mut(TRANSCRIPT_SCROLL_ID)
                        .and_then(|c| c.component_mut::<ScrollContent>())
                {
                    let _ = scroll.set_reading_page_origin_animated(None);
                    let _ = scroll.set_trailing_slack(0.0);
                    let _ = scroll.follow_latest();
                    if let Some(updated) = scroll.reading_viewport_metrics() {
                        self.paged_output.sync_observed_scroll_y(updated.scroll_y);
                    }
                }
            }
            crate::transcript_paged_output::PagedOutputAction::Release => {
                let needs_cleanup = metrics.trailing_slack > 0.5 || metrics.page_origin.is_some();
                if needs_cleanup
                    && let Some(scroll) = host
                        .get_mut(TRANSCRIPT_SCROLL_ID)
                        .and_then(|c| c.component_mut::<ScrollContent>())
                {
                    let _ = scroll.set_reading_page_origin_animated(None);
                    let _ = scroll.set_trailing_slack(0.0);
                    if let Some(updated) = scroll.reading_viewport_metrics() {
                        self.paged_output.sync_observed_scroll_y(updated.scroll_y);
                    }
                }
            }
        }
    }

    pub fn paged_output_diagnostics(
        &self,
    ) -> crate::transcript_paged_output::PagedOutputDiagnostics {
        self.paged_output.diagnostics()
    }

    pub fn paged_output_diagnostics_with_host(
        &self,
        host: &ContentHost,
    ) -> crate::transcript_paged_output::PagedOutputDiagnostics {
        let mut diag = self.paged_output.diagnostics();
        if let Some(m) = host
            .get(TRANSCRIPT_SCROLL_ID)
            .and_then(|c| c.component::<ScrollContent>())
            .and_then(ScrollContent::reading_viewport_metrics)
        {
            diag.scroll_y = m.scroll_y;
            diag.following = m.following;
            diag.content_end = m.content_height;
            diag.base_document_height = m.base_document_height;
            diag.unrevealed_tail = m.unrevealed_content_tail(self.last_composer_occlusion);
            diag.has_unrevealed_tail = diag.unrevealed_tail > 0.0;
        }
        let btn = host.get(TRANSCRIPT_LATEST_BTN_ID);
        diag.jump_pill_mounted = btn.is_some();
        diag.jump_pill_frame = btn.map(|n| {
            let f = n.frame();
            [f.origin.x, f.origin.y, f.size.width, f.size.height]
        });
        diag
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

    pub fn activity_chevron_id_for_turn_key(&self, turn_key: &str) -> Option<ComponentId> {
        self.turn_chevron_ids.get(turn_key).copied()
    }

    pub fn is_turn_activity_expanded(&self, turn_key: &str) -> bool {
        self.default_expand_thinking ^ self.expanded_activity_turns.contains(turn_key)
    }

    pub fn tool_toggle_id_for(&self, turn_key: &str, tool_id: &str) -> Option<ComponentId> {
        self.turn_tool_toggle_ids
            .get(turn_key)
            .and_then(|m| m.get(tool_id).copied())
    }

    pub fn tool_chevron_id_for(&self, turn_key: &str, tool_id: &str) -> Option<ComponentId> {
        self.turn_tool_chevron_ids
            .get(turn_key)
            .and_then(|m| m.get(tool_id).copied())
    }

    pub fn is_tool_expanded(&self, turn_key: &str, tool_id: &str) -> bool {
        self.expanded_tool_calls
            .get(turn_key)
            .is_some_and(|set| set.contains(tool_id))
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

fn display_error_item_text(item: &TranscriptItem, locale: crate::AgentLocale) -> String {
    let classification = item.metadata.get("classification").and_then(|v| v.as_str());
    let code = item.metadata.get("errorCode").and_then(|v| v.as_str());
    if classification == Some("provider_terminal") && code == Some("provider_auth_failed") {
        return locale
            .text(
                "Provider authentication failed (401). Check this provider's API key or credentials and retry.",
                "服务商认证失败（401）。请检查该服务商的 API Key 或凭据后重试。",
            )
            .to_owned();
    }
    item.text.trim().to_owned()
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
        let mut seen_fallback_msg_keys = BTreeSet::new();
        let mut fallback_msg_counter = 0usize;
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
                    let reconciliation_ids = item
                        .reconciliation_id
                        .as_deref()
                        .filter(|id| !id.is_empty())
                        .map(|id| vec![id.to_owned()])
                        .unwrap_or_default();
                    current = Some(TurnRenderModel {
                        turn_key: key,
                        reconciliation_ids,
                        user_text: text.into_owned(),
                        input_timestamp_ms: item.time.and_then(timestamp_to_ms),
                        is_input_pending: item.is_provisional,
                        attachments: history_attachments(item, locale),
                        reasoning_parts: Vec::new(),
                        reasoning_duration: None,
                        tools: Vec::new(),
                        assistant_markdown: String::new(),
                        output_messages: Vec::new(),
                        output_ended_at_ms: None,
                        error_text: None,
                        info_text: None,
                        show_thinking: false,
                        is_turn_running: false,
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
                            reconciliation_ids: Vec::new(),
                            user_text: String::new(),
                            input_timestamp_ms: None,
                            is_input_pending: false,
                            attachments: Vec::new(),
                            reasoning_parts: Vec::new(),
                            reasoning_duration: None,
                            tools: Vec::new(),
                            assistant_markdown: String::new(),
                            output_messages: Vec::new(),
                            output_ended_at_ms: None,
                            error_text: None,
                            info_text: None,
                            show_thinking: false,
                            is_turn_running: false,
                            is_settled_output: false,
                            is_latest_settled: false,
                            can_feedback: false,
                            can_fork: false,
                        }
                    });
                    entry.error_text = Some(display_error_item_text(item, locale));
                }
                _ => {
                    let entry = current.get_or_insert_with(|| {
                        idx += 1;
                        TurnRenderModel {
                            turn_key: format!("fallback-turn-{idx}"),
                            reconciliation_ids: Vec::new(),
                            user_text: String::new(),
                            input_timestamp_ms: None,
                            is_input_pending: false,
                            attachments: Vec::new(),
                            reasoning_parts: Vec::new(),
                            reasoning_duration: None,
                            tools: Vec::new(),
                            assistant_markdown: String::new(),
                            output_messages: Vec::new(),
                            output_ended_at_ms: None,
                            error_text: None,
                            info_text: None,
                            show_thinking: false,
                            is_turn_running: false,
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
                        let base_key = if item.id.trim().is_empty() {
                            format!("fallback-msg-{fallback_msg_counter}")
                        } else {
                            format!("fallback-item:{}", item.id)
                        };
                        let mut message_key = base_key.clone();
                        let mut dup = 1usize;
                        while !seen_fallback_msg_keys.insert(message_key.clone()) {
                            message_key = format!("{base_key}#{dup}");
                            dup += 1;
                        }
                        fallback_msg_counter = fallback_msg_counter.saturating_add(1);
                        let allow_a2ui = item.kind == TranscriptItemKind::Assistant
                            && item.is_visible
                            && item.metadata["hidden"] != true;
                        let aborted_or_errored = matches!(
                            item.metadata["stopReason"].as_str(),
                            Some("error" | "aborted")
                        ) || item.failure_message().is_some();
                        entry.output_messages.push(TurnOutputMessage {
                            message_key,
                            text: item.text.clone(),
                            is_assistant: item.kind == TranscriptItemKind::Assistant,
                            is_provisional: item.is_provisional,
                            allow_a2ui,
                            settled: !item.is_provisional && item.is_final,
                            aborted_or_errored,
                        });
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
                reconciliation_ids: Vec::new(),
                user_text: String::new(),
                input_timestamp_ms: None,
                is_input_pending: false,
                attachments: Vec::new(),
                reasoning_parts: Vec::new(),
                reasoning_duration: None,
                tools: Vec::new(),
                assistant_markdown: String::new(),
                output_messages: Vec::new(),
                output_ended_at_ms: None,
                error_text: None,
                info_text: Some(empty_msg),
                show_thinking: false,
                is_turn_running: false,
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
            reconciliation_ids: Vec::new(),
            user_text: String::new(),
            input_timestamp_ms: None,
            is_input_pending: false,
            attachments: Vec::new(),
            reasoning_parts: Vec::new(),
            reasoning_duration: None,
            tools: Vec::new(),
            assistant_markdown: String::new(),
            output_messages: Vec::new(),
            output_ended_at_ms: None,
            error_text: Some(notice.item.text.clone()),
            info_text: None,
            show_thinking: false,
            is_turn_running: false,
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

        let run_is_active = snapshot.run.as_ref().is_some_and(|r| {
            matches!(r.phase, RunPhase::Running | RunPhase::WaitingForInput) && r.error.is_none()
        });
        let is_turn_running = waiting_turn == Some(section.id)
            || ((run_is_active || snapshot.run.is_none())
                && section
                    .turn
                    .is_some_and(|t| t.status == "running" && t.ended_at.is_none()));
        let turn_failed = section
            .turn
            .is_some_and(|t| matches!(t.status.as_str(), "error" | "aborted"));
        let last_assistant_idx = section
            .outputs
            .iter()
            .enumerate()
            .filter(|(_, output)| {
                output.item.kind == TranscriptItemKind::Assistant
                    && output.item.is_visible
                    && output.item.metadata["hidden"] != true
                    && !output.item.text.trim().is_empty()
            })
            .map(|(i, _)| i)
            .next_back();

        let mut reasoning_parts = Vec::new();
        let mut assistant_chunks = Vec::new();
        let mut output_messages = Vec::new();
        let mut error_chunks = Vec::new();
        let mut has_provisional = false;
        let mut last_settled_assistant_time: Option<f64> = None;
        for (output_idx, output) in section.outputs.iter().enumerate() {
            if output.item.is_provisional {
                has_provisional = true;
            }
            if output.item.kind == TranscriptItemKind::Error {
                let text = display_error_item_text(output.item, locale);
                if !text.is_empty() {
                    error_chunks.push(text);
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
                let allow_a2ui = output.item.kind == TranscriptItemKind::Assistant
                    && output.item.is_visible
                    && output.item.metadata["hidden"] != true;
                let stop_failed = matches!(
                    output.item.metadata["stopReason"].as_str(),
                    Some("error" | "aborted")
                );
                let aborted_or_errored =
                    turn_failed || stop_failed || output.item.failure_message().is_some();
                let is_last_assistant = last_assistant_idx == Some(output_idx);
                let settled = !output.item.is_provisional
                    && (output.item.is_final || !is_turn_running || !is_last_assistant);
                output_messages.push(TurnOutputMessage {
                    message_key: message_key_from_doc(output.key),
                    text: output.item.text.clone(),
                    is_assistant: output.item.kind == TranscriptItemKind::Assistant,
                    is_provisional: output.item.is_provisional,
                    allow_a2ui,
                    settled,
                    aborted_or_errored,
                });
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
        let mut reconciliation_ids: Vec<String> = section
            .inputs
            .iter()
            .filter_map(|i| i.item.reconciliation_id.as_deref())
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .collect();
        reconciliation_ids.sort();
        reconciliation_ids.dedup();
        models.push(TurnRenderModel {
            turn_key,
            reconciliation_ids,
            user_text,
            input_timestamp_ms,
            is_input_pending,
            attachments,
            reasoning_parts,
            reasoning_duration,
            tools,
            assistant_markdown,
            output_messages,
            output_ended_at_ms,
            error_text,
            info_text: None,
            show_thinking,
            is_turn_running,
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
            reconciliation_ids: Vec::new(),
            user_text: String::new(),
            input_timestamp_ms: None,
            is_input_pending: false,
            attachments: Vec::new(),
            reasoning_parts: Vec::new(),
            reasoning_duration: None,
            tools: Vec::new(),
            assistant_markdown: String::new(),
            output_messages: Vec::new(),
            output_ended_at_ms: None,
            error_text: None,
            info_text: Some(empty_msg),
            show_thinking: false,
            is_turn_running: false,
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
        for i in 1..20 {
            let tid = format!("extra-t{i}");
            snapshot
                .transcript
                .turns
                .push(make_turn(&tid, "completed", None, None));
            snapshot.transcript.items.push(make_item(
                &format!("extra-a{i}"),
                &tid,
                TranscriptItemKind::Assistant,
                &format!("Reply line {i}\n\nMore detail {i}"),
            ));
        }
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        render_host(&mut host, 720.0, 320.0);
        let center = host.get(TRANSCRIPT_SCROLL_ID).unwrap().frame().center();
        let _ = host.event(&ContentEvent::Scroll {
            position: center,
            delta: tekes_ui_scene::Point::new(0.0, -240.0),
            precise: true,
            begin: false,
            end: false,
            momentum: false,
            time: 0.0,
        });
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
        for i in 0..20 {
            let tid = format!("t{i}");
            snapshot
                .transcript
                .turns
                .push(make_turn(&tid, "completed", None, None));
            snapshot.transcript.items.push(make_item(
                &format!("a{i}"),
                &tid,
                TranscriptItemKind::Assistant,
                &format!("Hello {i}\n\nline two {i}\n\nline three {i}"),
            ));
        }

        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        render_host(&mut host, 800.0, 600.0);
        let center = host.get(TRANSCRIPT_SCROLL_ID).unwrap().frame().center();
        let _ = host.event(&ContentEvent::Scroll {
            position: center,
            delta: tekes_ui_scene::Point::new(0.0, -240.0),
            precise: true,
            begin: false,
            end: false,
            momentum: false,
            time: 0.0,
        });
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
            tekes_ui_tokens::Palette::from(tekes_ui_tokens::Theme::LIGHT),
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
            tekes_ui_tokens::Palette::from(tekes_ui_tokens::Theme::LIGHT),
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
            tekes_ui_tokens::Palette::from(tekes_ui_tokens::Theme::LIGHT),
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
            tekes_ui_tokens::Palette::from(tekes_ui_tokens::Theme::LIGHT),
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
            tekes_ui_tokens::Palette::from(tekes_ui_tokens::Theme::LIGHT),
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

    fn make_completed_tool(
        id: &str,
        turn_id: &str,
        name: &str,
        command: &str,
        output: &str,
    ) -> tekes_agent_presentation::TranscriptToolCall {
        tekes_agent_presentation::TranscriptToolCall {
            id: id.to_owned(),
            turn_id: turn_id.to_owned(),
            name: name.to_owned(),
            arguments: serde_json::json!({ "command": command }),
            result: Some(serde_json::json!({ "stdout": output })),
            result_meta: None,
            result_error: None,
            phase: "done".to_owned(),
            call_view: None,
            result_view: None,
            source_position: None,
            result_position: None,
        }
    }

    fn make_run(
        scope: &RunScope,
        phase: RunPhase,
        queue: Vec<serde_json::Value>,
    ) -> tekes_agent_presentation::RunPresentation {
        let can_cancel = phase == RunPhase::Running;
        tekes_agent_presentation::RunPresentation {
            scope: scope.clone(),
            connection_epoch: 1,
            phase,
            connection: tekes_agent_presentation::ConnectionPresentation {
                phase: ConnectionPhase::Connected,
                can_submit: true,
                history_is_stale: false,
                read_only_reason: None,
                message: None,
            },
            can_submit: true,
            can_cancel,
            can_update_queue: false,
            actionables: Vec::new(),
            queue,
            jobs: Vec::new(),
            error: None,
            read_only_reason: None,
        }
    }

    #[test]
    fn rotating_chevron_animates_reverses_snaps_on_reduced_motion_and_falls_back() {
        let chev_state = Rc::new(RefCell::new(ChevronRotationState::new(false)));
        let chev = RotatingChevron::new(false, chev_state.clone());
        // Starts requesting `tekes-chevron-right` so host-registered extension icons are used.
        assert_eq!(chev.icon_name(), CHEVRON_ICON_PRIMARY);
        assert!((chev.current_angle() - 0.0).abs() < 1e-6);
        assert!(chev.semantic_hidden());
        assert!(chev.ignores_pointer_actions());

        // Verify runtime fallback to `tekes-forward` when IconRenderer rejects `tekes-chevron-right`.
        #[derive(Default)]
        struct UnknownChevronStub {
            requested: Vec<String>,
        }
        impl tekes_ui_controls::layout_view::IconRenderer for UnknownChevronStub {
            fn draw_icon(&mut self, _: &mut Scene, _: &str, _: Rect, _: tekes_ui_tokens::Rgba) {}
            fn prepare_icon(
                &mut self,
                name: &str,
                _: f32,
                _: f32,
                _: tekes_ui_tokens::Rgba,
            ) -> Result<IconImage, IconRenderError> {
                self.requested.push(name.to_owned());
                if name == CHEVRON_ICON_PRIMARY {
                    Err(IconRenderError::UnknownIcon)
                } else {
                    Ok(IconImage::new(tekes_ui_scene::ImageId(7), Rc::new(())))
                }
            }
        }
        struct FallbackTextStub(UnknownChevronStub);
        impl ButtonTextRenderer for FallbackTextStub {
            fn measure(&mut self, _: &str, _: proposal::TextRole, _: f32) -> Size {
                Size::new(12.0, 12.0)
            }
            fn draw(
                &mut self,
                _: &mut Scene,
                _: &str,
                _: proposal::TextRole,
                _: Rect,
                _: ButtonTextAlign,
                _: tekes_ui_tokens::Rgba,
            ) {
            }
            fn icon_renderer(
                &mut self,
            ) -> Option<&mut dyn tekes_ui_controls::layout_view::IconRenderer> {
                Some(&mut self.0)
            }
        }
        let mut fallback_chev = RotatingChevron::new(
            false,
            Rc::new(RefCell::new(ChevronRotationState::new(false))),
        );
        let mut fallback_text = FallbackTextStub(UnknownChevronStub::default());
        let rect = Rect::new(0.0, 0.0, 14.0, 14.0);
        fallback_chev.paint(
            &mut Scene::new(),
            &mut fallback_text,
            rect,
            rect,
            tekes_ui_tokens::Palette::from(tekes_ui_tokens::Theme::LIGHT).into(),
        );
        assert_eq!(
            fallback_text.0.requested,
            vec![
                CHEVRON_ICON_PRIMARY.to_owned(),
                CHEVRON_ICON_FALLBACK.to_owned()
            ]
        );
        assert_eq!(fallback_chev.icon_name(), CHEVRON_ICON_FALLBACK);
        assert_eq!(fallback_chev.icon_error(), None);

        // Start opening at t = 10ms.
        let (a0, active0) = chev_state
            .borrow_mut()
            .step(true, Duration::from_millis(10), false);
        assert!(active0, "opening transition should request frames");
        assert!(chev_state.borrow().target_expanded());
        assert!((0.0..=CHEVRON_EXPANDED_ANGLE).contains(&a0));

        // Advance mid-flight (t = 60ms): strictly between 0 and 90 deg.
        let (mid, active_mid) =
            chev_state
                .borrow_mut()
                .step(true, Duration::from_millis(60), false);
        assert!(
            mid > 0.05 && mid < CHEVRON_EXPANDED_ANGLE - 0.05,
            "expected mid-flight angle between 0 and PI/2, got {mid}"
        );
        assert!(active_mid || chev_state.borrow().needs_animation());

        // Reverse mid-flight toward collapsed: continuous start near `mid`.
        let (rev_start, rev_active) =
            chev_state
                .borrow_mut()
                .step(false, Duration::from_millis(60), false);
        assert!(
            (rev_start - mid).abs() < 0.05,
            "mid-flight reversal must not jump: mid={mid}, rev_start={rev_start}"
        );
        assert!(rev_active);
        let (rev_later, _) = chev_state
            .borrow_mut()
            .step(false, Duration::from_millis(180), false);
        assert!(rev_later < mid, "reversed chevron must move back toward 0");

        // Reduced motion snaps immediately with no frame request.
        let (snap_open, snap_active) =
            chev_state
                .borrow_mut()
                .step(true, Duration::from_millis(200), true);
        assert!((snap_open - CHEVRON_EXPANDED_ANGLE).abs() < 1e-6);
        assert!(!snap_active);
        assert!(!chev_state.borrow().needs_animation());
    }

    fn run_scope_s1() -> RunScope {
        RunScope {
            endpoint_id: "local".to_owned(),
            session_id: "s1".to_owned(),
            thread_id: "s1".to_owned(),
        }
    }

    #[test]
    fn two_level_tool_group_defaults_compact_preserves_state_and_anchors_viewport_for_103_tools() {
        let mut surface = TranscriptSurface::localized(AgentLocale::En);
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let mut snapshot = base_snapshot();
        snapshot.connection.phase = ConnectionPhase::Connected;
        let scope = run_scope_s1();
        snapshot.selection = Some(tekes_agent_presentation::SelectionToken {
            destination: ComposerDestination::run(scope.clone()),
            generation: 1,
        });
        snapshot.run = Some(make_run(&scope, RunPhase::Idle, Vec::new()));
        snapshot
            .transcript
            .turns
            .push(make_turn("t1", "completed", Some(1_000.0), Some(10_000.0)));
        snapshot.transcript.items.push(make_item(
            "u1",
            "t1",
            TranscriptItemKind::User,
            "Investigate across 103 commands",
        ));
        for i in 0..103 {
            snapshot.transcript.tools.push(make_completed_tool(
                &format!("tool-{i}"),
                "t1",
                "shell",
                &format!("echo command-{i} with a very long argument list for tail ellipsis"),
                &format!("output payload for tool-{i}"),
            ));
        }
        snapshot.transcript.items.push(make_item(
            "a1",
            "t1",
            TranscriptItemKind::Assistant,
            "Final summary after 103 tool calls.",
        ));

        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        render_host(&mut host, 800.0, 600.0);

        let toggle_id = surface
            .activity_toggle_id_for_turn_key("t1")
            .expect("level-1 toggle mounted");
        let slot_t1 = surface.turn_key_to_slot["t1"];
        let base_t1 = TRANSCRIPT_TURN_BASE + slot_t1 * TRANSCRIPT_TURN_STRIDE;
        let label_id = ComponentId(base_t1 + 6);
        assert!(!surface.is_turn_activity_expanded("t1"));
        assert!(host.get(toggle_id).unwrap().component::<Button>().is_some());
        assert!(
            surface.tool_toggle_id_for("t1", "tool-0").is_none(),
            "collapsed level-1 must not mount tool rows"
        );
        let chev_id = surface
            .activity_chevron_id_for_turn_key("t1")
            .expect("level-1 chevron mounted");
        assert_eq!(
            host.get(chev_id)
                .unwrap()
                .component::<RotatingChevron>()
                .unwrap()
                .icon_name(),
            CHEVRON_ICON_PRIMARY
        );

        // 1. REAL pointer click on Level-1 title text expands Level 1 (from following==true).
        let label_center = host.get(label_id).unwrap().frame().center();
        pointer_click(&mut host, label_center);
        let records = host.drain_action_records();
        assert!(
            records.iter().any(|r| r.action.target == toggle_id
                && matches!(r.action.kind, ContentActionKind::Activate)),
            "real pointer down/up on Level-1 title text must produce Activate on toggle Button"
        );
        let _ = surface.handle_actions(&mut host, &snapshot, &records);
        render_host(&mut host, 800.0, 600.0);

        assert!(surface.is_turn_activity_expanded("t1"));
        assert_eq!(
            TranscriptSurface::is_following_latest(&host),
            Some(false),
            "expanding a tool group must stop following latest so viewport stays at header"
        );

        // 2. REAL pointer click directly on Level-1 chevron collapses Level 1.
        let chev_center = host.get(chev_id).unwrap().frame().center();
        pointer_click(&mut host, chev_center);
        let chev_records = host.drain_action_records();
        assert!(
            chev_records.iter().any(|r| r.action.target == toggle_id
                && matches!(r.action.kind, ContentActionKind::Activate)),
            "real pointer down/up on Level-1 chevron must produce Activate on toggle Button"
        );
        let _ = surface.handle_actions(&mut host, &snapshot, &chev_records);
        render_host(&mut host, 800.0, 600.0);
        assert!(!surface.is_turn_activity_expanded("t1"));

        // 3. REAL AX Press re-expands Level 1 cleanly.
        assert!(
            host.accessibility_action(toggle_id, None, AccessibilityAction::Press)
                .activated
        );
        let ax_records = host.drain_action_records();
        assert!(
            ax_records.iter().any(|r| r.action.target == toggle_id
                && matches!(r.action.kind, ContentActionKind::Activate)),
            "real AX Press on Level-1 toggle Button must produce Activate"
        );
        let _ = surface.handle_actions(&mut host, &snapshot, &ax_records);
        render_host(&mut host, 800.0, 600.0);
        assert!(surface.is_turn_activity_expanded("t1"));

        // All 103 rows exist as plain Buttons, NONE has Input/Output details mounted by default.
        for i in 0..103 {
            let tid = format!("tool-{i}");
            let t_toggle = surface
                .tool_toggle_id_for("t1", &tid)
                .unwrap_or_else(|| panic!("missing tool toggle for {tid}"));
            let slot = surface.tool_row_slots[&("t1".to_owned(), tid.clone())];
            let detail_wrap =
                ComponentId(TRANSCRIPT_TOOL_ROW_BASE + slot * TRANSCRIPT_TOOL_ROW_STRIDE + 8);
            assert!(
                host.get(detail_wrap).is_none(),
                "tool {tid} must not mount Input/Output details before Level-2 click"
            );
            assert!(host.get(t_toggle).unwrap().component::<Button>().is_some());
        }

        // Viewport must show group header + tool #0 directly underneath (NOT jump to tool #102).
        let scroll_frame = host.get(TRANSCRIPT_SCROLL_ID).unwrap().frame();
        let header_frame = host.get(toggle_id).unwrap().frame();
        let first_row_id = surface.tool_toggle_id_for("t1", "tool-0").unwrap();
        let first_row_frame = host.get(first_row_id).unwrap().frame();
        let last_row_id = surface.tool_toggle_id_for("t1", "tool-102").unwrap();
        let last_row_frame = host.get(last_row_id).unwrap().frame();
        assert!(
            header_frame.max_y() > scroll_frame.min_y()
                && header_frame.min_y() < scroll_frame.max_y(),
            "group header must remain visible in viewport: header={header_frame:?} scroll={scroll_frame:?}"
        );
        assert!(
            first_row_frame.min_y() >= header_frame.max_y() - 2.0
                && first_row_frame.min_y() < scroll_frame.max_y(),
            "first tool row (#0) must appear directly under group header: first={first_row_frame:?} header={header_frame:?} scroll={scroll_frame:?}"
        );
        assert!(
            last_row_frame.min_y() > scroll_frame.max_y(),
            "103rd tool row (#102) must stay below viewport when opening long group"
        );

        // 4. REAL pointer click on Level-2 tool-0 label expands ONLY tool-0; scroll offset stays put.
        let y_before_detail = TranscriptSurface::scroll_offset(&host).unwrap();
        let slot0 = surface.tool_row_slots[&("t1".to_owned(), "tool-0".to_owned())];
        let tool0_label_id =
            ComponentId(TRANSCRIPT_TOOL_ROW_BASE + slot0 * TRANSCRIPT_TOOL_ROW_STRIDE + 4);
        let tool0_chev_id =
            ComponentId(TRANSCRIPT_TOOL_ROW_BASE + slot0 * TRANSCRIPT_TOOL_ROW_STRIDE + 5);
        let tool0_label_center = host.get(tool0_label_id).unwrap().frame().center();
        pointer_click(&mut host, tool0_label_center);
        let t0_records = host.drain_action_records();
        assert!(
            t0_records.iter().any(|r| r.action.target == first_row_id
                && matches!(r.action.kind, ContentActionKind::Activate)),
            "real pointer click on tool-0 label must activate tool-0 Button"
        );
        let _ = surface.handle_actions(&mut host, &snapshot, &t0_records);
        render_host(&mut host, 800.0, 600.0);
        let y_after_detail = TranscriptSurface::scroll_offset(&host).unwrap();
        assert!(
            (y_after_detail - y_before_detail).abs() < 2.0,
            "toggling tool-0 detail must preserve viewport offset: before={y_before_detail}, after={y_after_detail}"
        );
        assert!(surface.is_tool_expanded("t1", "tool-0"));
        assert!(!surface.is_tool_expanded("t1", "tool-1"));
        assert!(
            host.get(ComponentId(
                TRANSCRIPT_TOOL_ROW_BASE + slot0 * TRANSCRIPT_TOOL_ROW_STRIDE + 8
            ))
            .is_some()
        );
        let slot1 = surface.tool_row_slots[&("t1".to_owned(), "tool-1".to_owned())];
        assert!(
            host.get(ComponentId(
                TRANSCRIPT_TOOL_ROW_BASE + slot1 * TRANSCRIPT_TOOL_ROW_STRIDE + 8
            ))
            .is_none()
        );

        // 5. REAL pointer click on Level-2 tool-0 chevron collapses, then clicks again to re-expand.
        let tool0_chev_center = host.get(tool0_chev_id).unwrap().frame().center();
        pointer_click(&mut host, tool0_chev_center);
        let t0_collapse_records = host.drain_action_records();
        let _ = surface.handle_actions(&mut host, &snapshot, &t0_collapse_records);
        render_host(&mut host, 800.0, 600.0);
        assert!(!surface.is_tool_expanded("t1", "tool-0"));
        let tool0_chev_center2 = host.get(tool0_chev_id).unwrap().frame().center();
        pointer_click(&mut host, tool0_chev_center2);
        let t0_reopen_records = host.drain_action_records();
        let _ = surface.handle_actions(&mut host, &snapshot, &t0_reopen_records);
        render_host(&mut host, 800.0, 600.0);
        assert!(surface.is_tool_expanded("t1", "tool-0"));

        // 6. Scroll so tool-50 is visible mid-viewport, trigger REAL AX Press on tool-50, and
        // verify both tool-0 and tool-50 stay open without jumping the viewport.
        let mid_row_id = surface.tool_toggle_id_for("t1", "tool-50").unwrap();
        let mid_scroll_delta = {
            let scroll_top = host.get(TRANSCRIPT_SCROLL_ID).unwrap().frame().min_y();
            let mid_y = host.get(mid_row_id).unwrap().frame().min_y();
            (mid_y - scroll_top - 160.0).max(0.0)
        };
        if let Some(scroll) = host
            .get_mut(TRANSCRIPT_SCROLL_ID)
            .and_then(|n| n.component_mut::<ScrollContent>())
        {
            scroll.scroll_by(0.0, mid_scroll_delta);
        }
        render_host(&mut host, 800.0, 600.0);
        let y_before_mid = TranscriptSurface::scroll_offset(&host).unwrap();
        assert!(
            host.accessibility_action(mid_row_id, None, AccessibilityAction::Press)
                .activated
        );
        let t50_records = host.drain_action_records();
        assert!(
            t50_records.iter().any(|r| r.action.target == mid_row_id
                && matches!(r.action.kind, ContentActionKind::Activate)),
            "real AX Press on tool-50 Button must produce Activate"
        );
        let _ = surface.handle_actions(&mut host, &snapshot, &t50_records);
        render_host(&mut host, 800.0, 600.0);
        let y_after_mid = TranscriptSurface::scroll_offset(&host).unwrap();
        assert!(
            (y_after_mid - y_before_mid).abs() < 2.0,
            "toggling mid-list tool-50 detail must preserve viewport offset: before={y_before_mid}, after={y_after_mid}"
        );
        assert!(surface.is_tool_expanded("t1", "tool-0"));
        assert!(surface.is_tool_expanded("t1", "tool-50"));

        // Live append of tool-103 while running must NOT auto-expand or reset tool-0 or tool-50.
        snapshot.transcript.turns[0].status = "running".to_owned();
        snapshot.transcript.turns[0].ended_at = None;
        snapshot.run = Some(make_run(&scope, RunPhase::Running, Vec::new()));
        snapshot.transcript.tools.push(make_completed_tool(
            "tool-103", "t1", "shell", "echo 104", "out 104",
        ));
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        render_host(&mut host, 800.0, 600.0);
        assert!(surface.is_turn_activity_expanded("t1"));
        assert!(surface.is_tool_expanded("t1", "tool-0"));
        assert!(surface.is_tool_expanded("t1", "tool-50"));
        assert!(!surface.is_tool_expanded("t1", "tool-103"));
    }

    #[test]
    fn running_turn_keeps_working_title_between_tools_and_updates_collapsed_title_in_place() {
        let mut surface = TranscriptSurface::localized(AgentLocale::En);
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let mut snapshot = base_snapshot();
        snapshot.connection.phase = ConnectionPhase::Connected;
        let scope = run_scope_s1();
        snapshot.selection = Some(tekes_agent_presentation::SelectionToken {
            destination: ComposerDestination::run(scope.clone()),
            generation: 1,
        });
        snapshot.run = Some(make_run(&scope, RunPhase::Running, Vec::new()));
        snapshot
            .transcript
            .turns
            .push(make_turn("t1", "running", Some(1_000.0), None));
        snapshot
            .transcript
            .items
            .push(make_item("u1", "t1", TranscriptItemKind::User, "Search"));
        for i in 0..59 {
            snapshot.transcript.tools.push(make_completed_tool(
                &format!("tool-{i}"),
                "t1",
                "shell",
                &format!("cmd-{i}"),
                "ok",
            ));
        }

        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        let toggle_id = surface.activity_toggle_id_for_turn_key("t1").unwrap();
        let initial_mount = host.get(toggle_id).unwrap().mount_identity();
        let slot = surface.turn_key_to_slot["t1"];
        let label_id = ComponentId(TRANSCRIPT_TURN_BASE + slot * TRANSCRIPT_TURN_STRIDE + 6);
        let text_59 = host
            .get(label_id)
            .unwrap()
            .component::<TextContent>()
            .unwrap()
            .text()
            .to_owned();
        assert!(
            text_59.starts_with("Working") && text_59.contains("59 tools"),
            "gap between tools while turn is still running must stay Working, got {text_59:?}"
        );

        // Tool #60 finishes; collapsed header updates in-place without remounting toggle.
        snapshot.transcript.tools.push(make_completed_tool(
            "tool-59", "t1", "shell", "cmd-59", "ok",
        ));
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        assert_eq!(
            host.get(toggle_id).unwrap().mount_identity(),
            initial_mount,
            "collapsed tool-count update must update title in-place without remount"
        );
        let text_60 = host
            .get(label_id)
            .unwrap()
            .component::<TextContent>()
            .unwrap()
            .text()
            .to_owned();
        assert!(
            text_60.starts_with("Working") && text_60.contains("60 tools"),
            "expected Working 60 tools, got {text_60:?}"
        );

        // Finish turn with 103 tools + final text -> switches to Used 103 tools.
        for i in 60..103 {
            snapshot.transcript.tools.push(make_completed_tool(
                &format!("tool-{i}"),
                "t1",
                "shell",
                &format!("cmd-{i}"),
                "ok",
            ));
        }
        snapshot.transcript.turns[0].status = "completed".to_owned();
        snapshot.transcript.turns[0].ended_at = Some(20_000.0);
        snapshot.run = Some(make_run(&scope, RunPhase::Idle, Vec::new()));
        snapshot.transcript.items.push(make_item(
            "a1",
            "t1",
            TranscriptItemKind::Assistant,
            "Done",
        ));
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        let final_text = host
            .get(label_id)
            .unwrap()
            .component::<TextContent>()
            .unwrap()
            .text()
            .to_owned();
        assert!(
            final_text.starts_with("Used 103 tools"),
            "completed turn must show Used 103 tools, got {final_text:?}"
        );
    }

    #[test]
    fn idle_submit_echo_bridges_transient_queue_and_adopts_durable_slot_without_cross_session_leak()
    {
        let mut surface = TranscriptSurface::localized(AgentLocale::En);
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let mut snapshot = base_snapshot();
        snapshot.connection.phase = ConnectionPhase::Connected;
        let scope = run_scope_s1();
        snapshot.selection = Some(tekes_agent_presentation::SelectionToken {
            destination: ComposerDestination::run(scope.clone()),
            generation: 1,
        });
        snapshot.run = Some(make_run(&scope, RunPhase::Idle, Vec::new()));
        snapshot
            .submissions
            .push(tekes_agent_presentation::SubmissionState {
                id: "sub-1".to_owned(),
                destination: ComposerDestination::run(scope.clone()),
                resolved_scope: Some(scope.clone()),
                phase: SubmissionPhase::Dispatched,
                operation: "prompt".to_owned(),
                message: None,
                reconciled: false,
            });
        let mut echo_item = make_item(
            "echo-item:sub-1",
            "echo-turn:sub-1",
            TranscriptItemKind::User,
            "Hello smooth submit",
        );
        echo_item.reconciliation_id = Some("sub-1".to_owned());
        echo_item.is_provisional = true;
        snapshot
            .transcript
            .turns
            .push(make_turn("echo-turn:sub-1", "running", None, None));
        snapshot.transcript.items.push(echo_item);

        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        let echo_slot = surface.turn_key_to_slot["echo-turn:sub-1"];
        assert_eq!(surface.mounted_turn_keys(), &["echo-turn:sub-1".to_owned()]);

        // Transient idle `run.queue` reconciliation drops echo-turn from snapshot.transcript.
        snapshot.submissions[0].reconciled = true;
        snapshot.transcript.turns.clear();
        snapshot.transcript.items.clear();
        snapshot.run = Some(make_run(
            &scope,
            RunPhase::Idle,
            vec![
                serde_json::json!({ "id": "q-1", "rpcId": "sub-1", "text": "Hello smooth submit" }),
            ],
        ));
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        assert_eq!(
            surface.mounted_turn_keys(),
            &["echo-turn:sub-1".to_owned()],
            "bridged echo must survive transient idle queue reconciliation"
        );
        assert_eq!(surface.turn_key_to_slot["echo-turn:sub-1"], echo_slot);

        // Durable turn:1 arrives with matching reconciliation_id -> adopts the exact same slot.
        let mut durable_user = make_item(
            "u1",
            "turn:1",
            TranscriptItemKind::User,
            "Hello smooth submit",
        );
        durable_user.reconciliation_id = Some("sub-1".to_owned());
        snapshot.run = Some(make_run(&scope, RunPhase::Running, Vec::new()));
        snapshot
            .transcript
            .turns
            .push(make_turn("turn:1", "running", Some(2_000.0), None));
        snapshot.transcript.items.push(durable_user);
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        assert_eq!(surface.mounted_turn_keys(), &["turn:1".to_owned()]);
        assert_eq!(
            surface.turn_key_to_slot["turn:1"], echo_slot,
            "durable turn must adopt echo-turn slot"
        );
        assert!(surface.bridged_echo_turns.is_empty());

        // Switching to a different session clears any bridged echo (cross-session isolation).
        let other_scope = RunScope {
            endpoint_id: scope.endpoint_id.clone(),
            session_id: "s-other".to_owned(),
            thread_id: "s-other".to_owned(),
        };
        let mut echo_s2 = base_snapshot();
        echo_s2.selection = Some(tekes_agent_presentation::SelectionToken {
            destination: ComposerDestination::run(scope.clone()),
            generation: 2,
        });
        echo_s2.run = Some(make_run(&scope, RunPhase::Idle, Vec::new()));
        echo_s2
            .submissions
            .push(tekes_agent_presentation::SubmissionState {
                id: "sub-2".to_owned(),
                destination: ComposerDestination::run(scope.clone()),
                resolved_scope: Some(scope.clone()),
                phase: SubmissionPhase::Dispatched,
                operation: "prompt".to_owned(),
                message: None,
                reconciled: false,
            });
        let mut item2 = make_item(
            "echo-item:sub-2",
            "echo-turn:sub-2",
            TranscriptItemKind::User,
            "s1 draft",
        );
        item2.reconciliation_id = Some("sub-2".to_owned());
        item2.is_provisional = true;
        echo_s2
            .transcript
            .turns
            .push(make_turn("echo-turn:sub-2", "running", None, None));
        echo_s2.transcript.items.push(item2);
        surface.sync(&mut host, &echo_s2, &[], ResponsiveWidthMode::Expanded);
        assert!(surface.bridged_echo_turns.contains_key("sub-2"));

        let mut switch_s2 = base_snapshot();
        switch_s2.selection = Some(tekes_agent_presentation::SelectionToken {
            destination: ComposerDestination::run(other_scope.clone()),
            generation: 3,
        });
        switch_s2.run = Some(make_run(&other_scope, RunPhase::Idle, Vec::new()));
        surface.sync(&mut host, &switch_s2, &[], ResponsiveWidthMode::Expanded);
        assert!(
            surface.bridged_echo_turns.is_empty(),
            "unrelated session switch must clear bridged echo turns"
        );
        assert!(surface.mounted_turn_keys().is_empty());
    }

    #[test]
    fn live_tool_append_between_pointer_down_and_up_preserves_press_and_activates() {
        use tekes_ui_controls::composition::{PointerButton, PointerEvent, PointerPhase};

        let mut surface = TranscriptSurface::localized(AgentLocale::En);
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let mut snapshot = base_snapshot();
        snapshot.connection.phase = ConnectionPhase::Connected;
        let scope = run_scope_s1();
        snapshot.selection = Some(tekes_agent_presentation::SelectionToken {
            destination: ComposerDestination::run(scope.clone()),
            generation: 1,
        });
        snapshot.run = Some(make_run(&scope, RunPhase::Running, Vec::new()));
        snapshot
            .transcript
            .turns
            .push(make_turn("t1", "running", Some(1_000.0), None));
        snapshot.transcript.items.push(make_item(
            "u1",
            "t1",
            TranscriptItemKind::User,
            "Run tools",
        ));
        for i in 0..27 {
            snapshot.transcript.tools.push(make_completed_tool(
                &format!("tool-{i}"),
                "t1",
                "shell",
                &format!("echo step-{i}"),
                &format!("out-{i}"),
            ));
        }

        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        render_host(&mut host, 800.0, 600.0);

        // Expand Level 1 first so compact tool rows are visible.
        let toggle_id = surface.activity_toggle_id_for_turn_key("t1").unwrap();
        let slot_t1 = surface.turn_key_to_slot["t1"];
        let base_t1 = TRANSCRIPT_TURN_BASE + slot_t1 * TRANSCRIPT_TURN_STRIDE;
        let header_label_id = ComponentId(base_t1 + 6);
        let header_center = host.get(header_label_id).unwrap().frame().center();
        pointer_click(&mut host, header_center);
        let expand_records = host.drain_action_records();
        let _ = surface.handle_actions(&mut host, &snapshot, &expand_records);
        render_host(&mut host, 800.0, 600.0);
        assert!(surface.is_turn_activity_expanded("t1"));

        // 1. Level-2 row #2 (tool-1): PointerDown -> live append + result update -> PointerUp.
        let tool1_toggle_id = surface.tool_toggle_id_for("t1", "tool-1").unwrap();
        let tool1_slot = surface.tool_row_slots[&("t1".to_owned(), "tool-1".to_owned())];
        let tool1_label_id =
            ComponentId(TRANSCRIPT_TOOL_ROW_BASE + tool1_slot * TRANSCRIPT_TOOL_ROW_STRIDE + 4);
        let tool1_mount_before = host.get(tool1_toggle_id).unwrap().mount_identity();
        let tool1_center = host.get(tool1_label_id).unwrap().frame().center();

        let _ = host.event(&ContentEvent::PointerMove(tool1_center));
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: tool1_center,
            phase: PointerPhase::Down,
            button: Some(PointerButton::Primary),
            click_count: 1,
            modifiers: Default::default(),
        }));
        assert_eq!(
            host.pointer_capture().map(|(id, _)| id),
            Some(tool1_toggle_id),
            "pointer down must capture tool-1 toggle Button"
        );
        assert!(
            host.get(tool1_toggle_id)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .is_pressed()
        );

        // Append tool #28 and update tool-1 header/result while mouse button is held down.
        snapshot.transcript.tools[1].arguments =
            serde_json::json!({ "command": "echo step-1-updated" });
        snapshot.transcript.tools[1].result =
            Some(serde_json::json!({ "stdout": "out-1-updated" }));
        snapshot.transcript.tools.push(make_completed_tool(
            "tool-27",
            "t1",
            "shell",
            "echo step-27",
            "out-27",
        ));
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        render_host(&mut host, 800.0, 600.0);

        assert_eq!(
            host.get(tool1_toggle_id).unwrap().mount_identity(),
            tool1_mount_before,
            "live tool append must NOT remount pressed tool-1 Button"
        );
        assert_eq!(
            host.pointer_capture().map(|(id, _)| id),
            Some(tool1_toggle_id),
            "pointer capture on tool-1 must survive live tool append"
        );
        assert!(
            surface.tool_toggle_id_for("t1", "tool-27").is_some(),
            "new tool-27 row must append cleanly in-place"
        );

        // Release at the exact same coordinates -> must Activate and expand tool-1!
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: tool1_center,
            phase: PointerPhase::Up,
            button: Some(PointerButton::Primary),
            click_count: 1,
            modifiers: Default::default(),
        }));
        let tool1_records = host.drain_action_records();
        assert!(
            tool1_records
                .iter()
                .any(|r| r.action.target == tool1_toggle_id
                    && matches!(r.action.kind, ContentActionKind::Activate)),
            "pointer up after live tool append must still emit Activate on tool-1"
        );
        let _ = surface.handle_actions(&mut host, &snapshot, &tool1_records);
        render_host(&mut host, 800.0, 600.0);
        assert!(surface.is_tool_expanded("t1", "tool-1"));

        // 2. Level-1 header hold across 77 -> 78 -> 79 tools (simulating ~220ms hold at 1-2 tools/s).
        for i in 28..77 {
            snapshot.transcript.tools.push(make_completed_tool(
                &format!("tool-{i}"),
                "t1",
                "shell",
                &format!("echo step-{i}"),
                "ok",
            ));
        }
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        render_host(&mut host, 800.0, 600.0);

        let header_mount_before = host.get(toggle_id).unwrap().mount_identity();
        let header_center_77 = host.get(header_label_id).unwrap().frame().center();
        let _ = host.event(&ContentEvent::PointerMove(header_center_77));
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: header_center_77,
            phase: PointerPhase::Down,
            button: Some(PointerButton::Primary),
            click_count: 1,
            modifiers: Default::default(),
        }));
        assert_eq!(host.pointer_capture().map(|(id, _)| id), Some(toggle_id));

        for i in 77..79 {
            snapshot.transcript.tools.push(make_completed_tool(
                &format!("tool-{i}"),
                "t1",
                "shell",
                &format!("echo step-{i}"),
                "ok",
            ));
            surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
            render_host(&mut host, 800.0, 600.0);
        }
        assert_eq!(
            host.get(toggle_id).unwrap().mount_identity(),
            header_mount_before,
            "live appends #78/#79 must NOT remount pressed Level-1 header Button"
        );
        assert_eq!(
            host.pointer_capture().map(|(id, _)| id),
            Some(toggle_id),
            "Level-1 header pointer capture must survive multiple live appends"
        );

        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: header_center_77,
            phase: PointerPhase::Up,
            button: Some(PointerButton::Primary),
            click_count: 1,
            modifiers: Default::default(),
        }));
        let collapse_records = host.drain_action_records();
        assert!(
            collapse_records.iter().any(|r| r.action.target == toggle_id
                && matches!(r.action.kind, ContentActionKind::Activate)),
            "Level-1 release must emit Activate on the very first press"
        );
        let _ = surface.handle_actions(&mut host, &snapshot, &collapse_records);
        render_host(&mut host, 800.0, 600.0);
        assert!(!surface.is_turn_activity_expanded("t1"));

        // 3. Deferred full rebuild across mid-press `final` arrival.
        let reopen_center = host.get(header_label_id).unwrap().frame().center();
        pointer_click(&mut host, reopen_center);
        let reopen_records = host.drain_action_records();
        let _ = surface.handle_actions(&mut host, &snapshot, &reopen_records);
        render_host(&mut host, 800.0, 600.0);
        assert!(surface.is_turn_activity_expanded("t1"));

        let held_mount = host.get(toggle_id).unwrap().mount_identity();
        let held_center = host.get(header_label_id).unwrap().frame().center();
        let _ = host.event(&ContentEvent::PointerMove(held_center));
        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: held_center,
            phase: PointerPhase::Down,
            button: Some(PointerButton::Primary),
            click_count: 1,
            modifiers: Default::default(),
        }));
        assert_eq!(host.pointer_capture().map(|(id, _)| id), Some(toggle_id));

        // Final answer + turn completion arrive mid-press -> rebuild MUST defer until PointerUp.
        snapshot.transcript.turns[0].status = "completed".to_owned();
        snapshot.transcript.turns[0].ended_at = Some(25_000.0);
        snapshot.run = Some(make_run(&scope, RunPhase::Idle, Vec::new()));
        snapshot.transcript.items.push(make_item(
            "a1",
            "t1",
            TranscriptItemKind::Assistant,
            "Final answer",
        ));
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        render_host(&mut host, 800.0, 600.0);
        assert_eq!(host.get(toggle_id).unwrap().mount_identity(), held_mount);
        assert_eq!(host.pointer_capture().map(|(id, _)| id), Some(toggle_id));

        let _ = host.event(&ContentEvent::Pointer(PointerEvent {
            position: held_center,
            phase: PointerPhase::Up,
            button: Some(PointerButton::Primary),
            click_count: 1,
            modifiers: Default::default(),
        }));
        let final_press_records = host.drain_action_records();
        assert!(
            final_press_records
                .iter()
                .any(|r| r.action.target == toggle_id
                    && matches!(r.action.kind, ContentActionKind::Activate)),
            "deferred full rebuild must still let PointerUp activate"
        );
        let _ = surface.handle_actions(&mut host, &snapshot, &final_press_records);
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        render_host(&mut host, 800.0, 600.0);
        assert!(!surface.is_turn_activity_expanded("t1"));
        assert!(
            surface.turn_rich_ids.contains_key("t1"),
            "deferred final answer must mount immediately after pointer release"
        );
    }

    #[test]
    fn expanded_103_tools_scrolls_to_last_tool_and_final_reply_and_expands_last_io() {
        fn node_contains_text(node: &Content, needle: &str) -> bool {
            if node
                .component::<TextContent>()
                .is_some_and(|t| t.text().contains(needle))
            {
                return true;
            }
            if node
                .component::<TextFieldContent>()
                .is_some_and(|f| f.text().contains(needle))
            {
                return true;
            }
            if let Some(stack) = node.component::<StackContent>() {
                return stack
                    .children()
                    .iter()
                    .any(|c| node_contains_text(c, needle));
            }
            if let Some(panel) = node.component::<PanelContent>() {
                return node_contains_text(panel.child(), needle);
            }
            if let Some(accent) = node.component::<crate::ui_helpers::AccentPanel>() {
                return accent
                    .children()
                    .iter()
                    .any(|c| node_contains_text(c, needle));
            }
            false
        }

        let make_103_tool_snapshot = || {
            let mut snapshot = base_snapshot();
            snapshot.connection.phase = ConnectionPhase::Connected;
            let scope = run_scope_s1();
            snapshot.selection = Some(tekes_agent_presentation::SelectionToken {
                destination: ComposerDestination::run(scope.clone()),
                generation: 1,
            });
            snapshot.run = Some(make_run(&scope, RunPhase::Idle, Vec::new()));

            snapshot.transcript.turns.push(make_turn(
                "t1",
                "completed",
                Some(1_000.0),
                Some(2_000.0),
            ));
            snapshot.transcript.items.push(make_item(
                "u1",
                "t1",
                TranscriptItemKind::User,
                "Hello",
            ));
            snapshot.transcript.items.push(make_item(
                "a1",
                "t1",
                TranscriptItemKind::Assistant,
                "Hi there.",
            ));

            snapshot.transcript.turns.push(make_turn(
                "t2",
                "completed",
                Some(3_000.0),
                Some(300_000.0),
            ));
            snapshot.transcript.items.push(make_item(
                "u2",
                "t2",
                TranscriptItemKind::User,
                "Run 103 steps",
            ));
            for i in 0..103 {
                let step = i + 1;
                let mut tool = make_completed_tool(
                    &format!("tool-{i}"),
                    "t2",
                    "shell",
                    &format!("printf 'step %d\\n' {step}"),
                    &format!("step {step}"),
                );
                tool.result = Some(serde_json::json!({ "text": format!("step {step}") }));
                snapshot.transcript.tools.push(tool);
            }
            snapshot.transcript.items.push(make_item(
                "a2",
                "t2",
                TranscriptItemKind::Assistant,
                "Final summary after 103 tools",
            ));
            snapshot
        };

        let viewport_w = 1512.0_f32;
        let viewport_h = 865.0_f32;
        let floating_composer_inset = 112.0_f32;
        let snapshot = make_103_tool_snapshot();

        let mut surface = TranscriptSurface::localized(AgentLocale::En);
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content_for_floating_composer())
                .expect("floating-composer transcript host");
        surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
        render_host(&mut host, viewport_w, viewport_h);

        // Expand Turn 2's "Used 103 tools" disclosure via real pointer click.
        let toggle_id = surface.activity_toggle_id_for_turn_key("t2").unwrap();
        let toggle_center = host.get(toggle_id).unwrap().frame().center();
        pointer_click(&mut host, toggle_center);
        let expand_records = host.drain_action_records();
        let _ = surface.handle_actions(&mut host, &snapshot, &expand_records);
        render_host(&mut host, viewport_w, viewport_h);
        assert!(surface.is_turn_activity_expanded("t2"));
        for i in 0..103 {
            assert!(
                surface
                    .tool_toggle_id_for("t2", &format!("tool-{i}"))
                    .is_some(),
                "expected tool-{i} toggle after expanding group"
            );
        }

        // Measured document height must fit arranged turns stack, final reply, and footnote.
        let column_max_y = host
            .get(TRANSCRIPT_SCROLL_COLUMN_ID)
            .unwrap()
            .frame()
            .max_y();
        let turns_max_y = host.get(TRANSCRIPT_TURNS_STACK_ID).unwrap().frame().max_y();
        let final_rich_id = surface.turn_rich_ids["t2"];
        let final_max_y = host.get(final_rich_id).unwrap().frame().max_y();
        let footnote_max_y = host
            .get(TRANSCRIPT_FOOTNOTE_ROW_ID)
            .unwrap()
            .frame()
            .max_y();
        assert!(
            turns_max_y <= column_max_y + 0.5,
            "arranged turns_stack max_y ({turns_max_y}) exceeded measured column max_y ({column_max_y})"
        );
        assert!(
            final_max_y <= column_max_y + 0.5,
            "final reply max_y ({final_max_y}) exceeded measured column max_y ({column_max_y})"
        );
        assert!(
            footnote_max_y <= column_max_y + 0.5,
            "footnote row max_y ({footnote_max_y}) exceeded measured column max_y ({column_max_y})"
        );

        // Repeated downward wheel scroll must reach the very bottom.
        for _ in 0..64 {
            let max_y = host
                .get(TRANSCRIPT_SCROLL_ID)
                .unwrap()
                .component::<ScrollContent>()
                .unwrap()
                .max_offset()
                .y;
            let off_y = host
                .get(TRANSCRIPT_SCROLL_ID)
                .unwrap()
                .component::<ScrollContent>()
                .unwrap()
                .offset()
                .y;
            if off_y >= max_y - 0.5 {
                break;
            }
            let _ = host.event(&ContentEvent::Scroll {
                position: tekes_ui_scene::Point::new(viewport_w * 0.5, 400.0),
                delta: tekes_ui_scene::Point::new(0.0, 240.0),
                precise: true,
                begin: false,
                end: false,
                momentum: false,
                time: 0.0,
            });
            render_host(&mut host, viewport_w, viewport_h);
        }
        let scroll = host
            .get(TRANSCRIPT_SCROLL_ID)
            .unwrap()
            .component::<ScrollContent>()
            .unwrap();
        assert!(
            scroll.offset().y >= scroll.max_offset().y - 0.5,
            "wheel scroll did not reach max_offset: {} < {}",
            scroll.offset().y,
            scroll.max_offset().y
        );

        let scroll_frame = host.get(TRANSCRIPT_SCROLL_ID).unwrap().frame();
        let composer_top = scroll_frame.max_y() - floating_composer_inset;
        let last_toggle_id = surface.tool_toggle_id_for("t2", "tool-102").unwrap();
        let last_tool_node = host.get(last_toggle_id).unwrap();
        let last_tool_frame = last_tool_node.frame();
        let final_node = host.get(final_rich_id).unwrap();
        let final_frame = final_node.frame();
        let footnote_frame = host.get(TRANSCRIPT_FOOTNOTE_ROW_ID).unwrap().frame();
        assert!(
            last_tool_frame.min_y() >= scroll_frame.min_y()
                && last_tool_frame.max_y() <= composer_top + 0.5
                && last_tool_node.visible().is_some(),
            "tool-102 ({last_tool_frame:?}) must be fully visible above composer ({composer_top})"
        );
        assert!(
            final_frame.min_y() >= scroll_frame.min_y()
                && final_frame.max_y() <= composer_top + 0.5
                && final_node.visible().is_some(),
            "final reply ({final_frame:?}) must be fully visible above composer ({composer_top})"
        );
        assert!(
            footnote_frame.max_y() <= composer_top + 0.5,
            "footnote row ({footnote_frame:?}) must clear composer ({composer_top})"
        );

        // Jump-to-bottom (follow_latest) from top must also expose row #103 and final reply.
        let _ = host
            .get_mut(TRANSCRIPT_SCROLL_ID)
            .unwrap()
            .component_mut::<ScrollContent>()
            .unwrap()
            .scroll_to(0.0, 0.0);
        render_host(&mut host, viewport_w, viewport_h);
        TranscriptSurface::follow_latest(&mut host);
        render_host(&mut host, viewport_w, viewport_h);
        let scroll = host
            .get(TRANSCRIPT_SCROLL_ID)
            .unwrap()
            .component::<ScrollContent>()
            .unwrap();
        assert!(scroll.offset().y >= scroll.max_offset().y - 0.5);
        assert!(host.get(last_toggle_id).unwrap().frame().max_y() <= composer_top + 0.5);
        assert!(host.get(final_rich_id).unwrap().frame().max_y() <= composer_top + 0.5);

        // Click row #103 (tool-102) via real pointer click and verify its I/O expands and stays reachable.
        let last_center = host.get(last_toggle_id).unwrap().frame().center();
        pointer_click(&mut host, last_center);
        let detail_records = host.drain_action_records();
        let _ = surface.handle_actions(&mut host, &snapshot, &detail_records);
        render_host(&mut host, viewport_w, viewport_h);
        assert!(surface.is_tool_expanded("t2", "tool-102"));
        let last_slot = surface.tool_row_slots[&("t2".to_owned(), "tool-102".to_owned())];
        let last_detail_id =
            ComponentId(TRANSCRIPT_TOOL_ROW_BASE + last_slot * TRANSCRIPT_TOOL_ROW_STRIDE + 8);
        let detail_node = host.get(last_detail_id).expect("tool-102 detail wrapper");
        assert!(detail_node.frame().size.height > 0.0);
        assert!(
            node_contains_text(detail_node, "step 103"),
            "expanded tool-102 detail must contain stdout 'step 103'"
        );

        TranscriptSurface::follow_latest(&mut host);
        render_host(&mut host, viewport_w, viewport_h);
        let column_max_y = host
            .get(TRANSCRIPT_SCROLL_COLUMN_ID)
            .unwrap()
            .frame()
            .max_y();
        let turns_max_y = host.get(TRANSCRIPT_TURNS_STACK_ID).unwrap().frame().max_y();
        assert!(turns_max_y <= column_max_y + 0.5);
        assert!(host.get(last_detail_id).unwrap().frame().max_y() <= composer_top + 0.5);
        assert!(host.get(final_rich_id).unwrap().frame().max_y() <= composer_top + 0.5);

        // Static reopen with default_expand_thinking(true) must likewise reach row #103 and final reply.
        let mut reopened_surface = TranscriptSurface::localized(AgentLocale::En);
        reopened_surface.set_default_expand_thinking(true);
        let mut reopened_host =
            ContentHost::with_actions(TranscriptSurface::build_content_for_floating_composer())
                .expect("reopened floating-composer transcript host");
        reopened_surface.sync(
            &mut reopened_host,
            &snapshot,
            &[],
            ResponsiveWidthMode::Expanded,
        );
        render_host(&mut reopened_host, viewport_w, viewport_h);
        TranscriptSurface::follow_latest(&mut reopened_host);
        render_host(&mut reopened_host, viewport_w, viewport_h);
        let reopened_last_id = reopened_surface
            .tool_toggle_id_for("t2", "tool-102")
            .unwrap();
        let reopened_final_id = reopened_surface.turn_rich_ids["t2"];
        let reopened_scroll_frame = reopened_host.get(TRANSCRIPT_SCROLL_ID).unwrap().frame();
        let reopened_composer_top = reopened_scroll_frame.max_y() - floating_composer_inset;
        assert!(
            reopened_host.get(reopened_last_id).unwrap().frame().max_y()
                <= reopened_composer_top + 0.5
        );
        assert!(
            reopened_host
                .get(reopened_final_id)
                .unwrap()
                .frame()
                .max_y()
                <= reopened_composer_top + 0.5
        );
    }

    #[test]
    fn p15_transcript_surface_echo_to_confirmed_turn_keeps_rendered_scroll_at_ten_percent() {
        let mut surface = TranscriptSurface::new();
        let mut host =
            ContentHost::with_actions(TranscriptSurface::build_content()).expect("transcript host");
        let bounds = Rect::new(0.0, 0.0, 960.0, 620.0);
        let mut text = crate::test_support::StubTextRenderer::default();

        let ts = 1_760_100_900_000.0;
        let long_reply = (1..=45)
            .map(|i| format!("{i}. Itinerary line {i} from Tokyo to Hakata with transfer buffer."))
            .collect::<Vec<_>>()
            .join("\n\n");
        let mut snapshot = base_snapshot();
        snapshot.connection.phase = ConnectionPhase::Connected;
        snapshot.transcript.turns.push(make_turn(
            "s-p15:turn:1",
            "completed",
            Some(ts),
            Some(ts + 5_000.0),
        ));
        snapshot.transcript.items.push(make_item(
            "u1",
            "s-p15:turn:1",
            TranscriptItemKind::User,
            "HISTORY15 Japan itinerary",
        ));
        snapshot.transcript.items.push(make_item(
            "a1",
            "s-p15:turn:1",
            TranscriptItemKind::Assistant,
            &long_reply,
        ));

        let render_step = |surface: &mut TranscriptSurface,
                           host: &mut ContentHost,
                           text: &mut crate::test_support::StubTextRenderer,
                           snapshot: &RunSnapshot| {
            surface.sync(host, snapshot, &[], ResponsiveWidthMode::Expanded);
            host.render(
                &mut Scene::new(),
                text,
                bounds,
                bounds,
                tekes_ui_tokens::Theme::LIGHT.into(),
            )
            .expect("render step");
            surface.reconcile_paged_output(host, 96.0);
            host.render(
                &mut Scene::new(),
                text,
                bounds,
                bounds,
                tekes_ui_tokens::Theme::LIGHT.into(),
            )
            .expect("post-reconcile render");
            host.get(TRANSCRIPT_SCROLL_ID)
                .unwrap()
                .component::<ScrollContent>()
                .unwrap()
                .reading_viewport_metrics()
                .unwrap()
        };

        // 1. Seed long history turn and verify scroll is at bottom.
        let m_seed = render_step(&mut surface, &mut host, &mut text, &snapshot);
        assert!(m_seed.content_height > m_seed.viewport_height);

        // 2. Explicit user submit + optimistic echo-turn:sub-1.
        surface.on_user_submit(&mut host);
        let mut echo_snap = snapshot.clone();
        echo_snap
            .transcript
            .turns
            .push(make_turn("echo-turn:sub-1", "running", None, None));
        let mut echo_user = make_item(
            "echo-item:sub-1",
            "echo-turn:sub-1",
            TranscriptItemKind::User,
            "FOLLOWUP15 What about Kumamoto?",
        );
        echo_user.is_provisional = true;
        echo_user.is_final = false;
        echo_user.reconciliation_id = Some("sub-1".to_owned());
        echo_snap.transcript.items.push(echo_user);
        let m_echo = render_step(&mut surface, &mut host, &mut text, &echo_snap);
        let p0 = m_echo.page_origin.expect("echo turn must hold page_origin");
        assert!(
            (m_echo.scroll_y - p0).abs() <= 1.0,
            "echo scroll_y {} != page_origin {p0}",
            m_echo.scroll_y
        );
        assert!(m_echo.trailing_slack > 100.0);

        // 3. Transient run.queue/submission gap: echo disappears while submission is still pending.
        let mut gap_snap = snapshot.clone();
        gap_snap
            .submissions
            .push(tekes_agent_presentation::SubmissionState {
                id: "sub-1".to_owned(),
                destination: snapshot.selection.as_ref().unwrap().destination.clone(),
                resolved_scope: None,
                phase: tekes_agent_presentation::SubmissionPhase::Dispatched,
                operation: "prompt".to_owned(),
                message: None,
                reconciled: false,
            });
        let m_gap = render_step(&mut surface, &mut host, &mut text, &gap_snap);
        assert!(
            m_gap.page_origin.is_some_and(|p| (p - p0).abs() <= 1.0),
            "queue gap dropped page_origin: {m_gap:?}"
        );
        assert!(
            (m_gap.scroll_y - p0).abs() <= 1.0,
            "queue gap clamped scroll_y {} away from {p0} (limit={})",
            m_gap.scroll_y,
            m_gap.limit_y
        );

        // 4. Kernel confirms s-p15:turn:2 with matching reconciliation_id = sub-1.
        let mut confirmed_snap = snapshot.clone();
        confirmed_snap.transcript.turns.push(make_turn(
            "s-p15:turn:2",
            "running",
            Some(ts + 6_000.0),
            None,
        ));
        let mut confirmed_user = make_item(
            "u2",
            "s-p15:turn:2",
            TranscriptItemKind::User,
            "FOLLOWUP15 What about Kumamoto?",
        );
        confirmed_user.reconciliation_id = Some("sub-1".to_owned());
        confirmed_snap.transcript.items.push(confirmed_user);
        let m_confirmed = render_step(&mut surface, &mut host, &mut text, &confirmed_snap);
        assert!(
            m_confirmed
                .page_origin
                .is_some_and(|p| (p - p0).abs() <= 1.0),
            "confirmed turn overwrote page_origin: {m_confirmed:?}"
        );
        assert!(
            (m_confirmed.scroll_y - p0).abs() <= 1.0,
            "confirmed turn snapped scroll_y {} away from {p0}",
            m_confirmed.scroll_y
        );

        // 5. Intra-page chunk keeps scroll_y rock-steady, then 2-page overflow advances ~90%.
        let mut stream_snap = confirmed_snap.clone();
        let mut a2 = make_item(
            "a2",
            "s-p15:turn:2",
            TranscriptItemKind::Assistant,
            "## FIRST OUTPUT\n\nLine 1 of answer.",
        );
        a2.is_provisional = true;
        a2.is_final = false;
        stream_snap.transcript.items.push(a2);
        let m_intra = render_step(&mut surface, &mut host, &mut text, &stream_snap);
        assert!((m_intra.scroll_y - p0).abs() <= 1.0);

        let long_stream = (1..=65)
            .map(|i| format!("{i}. Streaming line {i} verifying automatic page advance."))
            .collect::<Vec<_>>()
            .join("\n\n");
        stream_snap.transcript.items.last_mut().unwrap().text = long_stream;
        let m_paged = render_step(&mut surface, &mut host, &mut text, &stream_snap);
        assert!(
            m_paged.page_origin.is_some_and(|p| p > p0 + 100.0),
            "long stream must advance page_origin past {p0}: {m_paged:?}"
        );
        assert!(surface.paged_output_diagnostics().advance_count >= 2);

        // 6. Completion cleans up trailing slack and page_origin.
        let mut done_snap = stream_snap.clone();
        done_snap.transcript.turns.last_mut().unwrap().status = "completed".to_owned();
        done_snap.transcript.turns.last_mut().unwrap().ended_at = Some(ts + 12_000.0);
        let last_item = done_snap.transcript.items.last_mut().unwrap();
        last_item.is_provisional = false;
        last_item.is_final = true;
        let m_done = render_step(&mut surface, &mut host, &mut text, &done_snap);
        assert_eq!(m_done.page_origin, None);
        assert_eq!(m_done.trailing_slack, 0.0);
    }

    #[test]
    fn p17_transcript_surface_animates_push_and_page_advance_including_reduced_motion() {
        struct ClockTextRenderer {
            inner: crate::test_support::StubTextRenderer,
            now: std::time::Duration,
            reduced_motion: bool,
            requested_frames: usize,
        }
        impl ButtonTextRenderer for ClockTextRenderer {
            fn measure(&mut self, text: &str, role: proposal::TextRole, max_width: f32) -> Size {
                self.inner.measure(text, role, max_width)
            }
            fn draw(
                &mut self,
                scene: &mut Scene,
                text: &str,
                role: proposal::TextRole,
                bounds: Rect,
                align: ButtonTextAlign,
                color: tekes_ui_tokens::Rgba,
            ) {
                self.inner.draw(scene, text, role, bounds, align, color);
            }
            fn text_surface_host(&mut self) -> Option<&mut dyn tekes_ui_controls::TextSurfaceHost> {
                self.inner.text_surface_host()
            }
            fn icon_renderer(
                &mut self,
            ) -> Option<&mut dyn tekes_ui_controls::layout_view::IconRenderer> {
                self.inner.icon_renderer()
            }
            fn motion_context(&self) -> Option<tekes_ui_controls::ControlMotionContext> {
                Some(tekes_ui_controls::ControlMotionContext {
                    now: self.now,
                    reduced_motion: self.reduced_motion,
                })
            }
            fn request_animation_frame(&mut self) {
                self.requested_frames += 1;
            }
        }

        for reduced_motion in [false, true] {
            let mut surface = TranscriptSurface::new();
            let mut host = ContentHost::with_actions(TranscriptSurface::build_content())
                .expect("transcript host");
            let bounds = Rect::new(0.0, 0.0, 960.0, 620.0);
            let mut text = ClockTextRenderer {
                inner: crate::test_support::StubTextRenderer::default(),
                now: std::time::Duration::ZERO,
                reduced_motion,
                requested_frames: 0,
            };
            let ts = 1_760_100_900_000.0;
            let long_reply = (1..=45)
                .map(|i| format!("{i}. Itinerary line {i} from Tokyo to Hakata."))
                .collect::<Vec<_>>()
                .join("\n\n");
            let mut snapshot = base_snapshot();
            snapshot.connection.phase = ConnectionPhase::Connected;
            snapshot.transcript.turns.push(make_turn(
                "s-p17:turn:1",
                "completed",
                Some(ts),
                Some(ts + 5_000.0),
            ));
            snapshot.transcript.items.push(make_item(
                "u1",
                "s-p17:turn:1",
                TranscriptItemKind::User,
                "HISTORY17",
            ));
            snapshot.transcript.items.push(make_item(
                "a1",
                "s-p17:turn:1",
                TranscriptItemKind::Assistant,
                &long_reply,
            ));

            let render_frame = |host: &mut ContentHost, text: &mut ClockTextRenderer| {
                host.render(
                    &mut Scene::new(),
                    text,
                    bounds,
                    bounds,
                    tekes_ui_tokens::Theme::LIGHT.into(),
                )
                .expect("render frame");
                let s = host
                    .get(TRANSCRIPT_SCROLL_ID)
                    .unwrap()
                    .component::<ScrollContent>()
                    .unwrap();
                (s.reading_viewport_metrics().unwrap(), s.is_page_animating())
            };

            surface.sync(&mut host, &snapshot, &[], ResponsiveWidthMode::Expanded);
            let (m_seed, anim_seed) = render_frame(&mut host, &mut text);
            assert!(!anim_seed);
            let start_y = m_seed.scroll_y;

            // Submit follow-up: must trigger ease-out animation even when reduced_motion=true.
            surface.on_user_submit(&mut host);
            let mut echo_snap = snapshot.clone();
            echo_snap
                .transcript
                .turns
                .push(make_turn("echo-turn:p17-1", "running", None, None));
            let mut echo_user = make_item(
                "echo-u",
                "echo-turn:p17-1",
                TranscriptItemKind::User,
                "FOLLOWUP17",
            );
            echo_user.is_provisional = true;
            echo_user.is_final = false;
            echo_user.reconciliation_id = Some("p17-1".to_owned());
            echo_snap.transcript.items.push(echo_user);

            surface.sync(&mut host, &echo_snap, &[], ResponsiveWidthMode::Expanded);
            render_frame(&mut host, &mut text);
            surface.reconcile_paged_output(&mut host, 96.0);
            let target_y = host
                .get(TRANSCRIPT_SCROLL_ID)
                .unwrap()
                .component::<ScrollContent>()
                .unwrap()
                .reading_page_origin()
                .expect("echo turn must set page_origin");
            assert!(
                target_y > start_y + 10.0,
                "expected upward push: start={start_y} target={target_y}"
            );
            assert!(
                host.get(TRANSCRIPT_SCROLL_ID)
                    .unwrap()
                    .component::<ScrollContent>()
                    .unwrap()
                    .is_page_animating(),
                "reduced={reduced_motion}: initial push must animate"
            );

            // Step through intermediate frames; verify monotonic convergence without overshoot.
            let mut ys = Vec::new();
            let base = text.now;
            let schedule: &[u64] = if reduced_motion {
                &[16, 60, 120, 220]
            } else {
                &[16, 60, 130, 220, 340]
            };
            for &ms in schedule {
                text.now = base + std::time::Duration::from_millis(ms);
                let (m, anim) = render_frame(&mut host, &mut text);
                surface.reconcile_paged_output(&mut host, 96.0);
                ys.push((ms, m.scroll_y, anim));
            }
            assert!(
                ys[0].1 > start_y && ys[0].1 < target_y,
                "reduced={reduced_motion}: first frame must be intermediate: {ys:?} (start={start_y}, target={target_y})"
            );
            for pair in ys.windows(2) {
                assert!(
                    pair[1].1 >= pair[0].1 - 0.05 && pair[1].1 <= target_y + 0.5,
                    "reduced={reduced_motion}: non-monotonic or overshoot: {ys:?}"
                );
            }
            assert!(
                (ys.last().unwrap().1 - target_y).abs() < 0.5 && !ys.last().unwrap().2,
                "reduced={reduced_motion}: must settle cleanly at {target_y}: {ys:?}"
            );
            assert!(text.requested_frames > 0);

            // Completion clears any residual animation and trailing slack.
            let mut done_snap = echo_snap.clone();
            done_snap.transcript.turns.last_mut().unwrap().status = "completed".to_owned();
            done_snap.transcript.turns.last_mut().unwrap().ended_at = Some(ts + 9_000.0);
            surface.sync(&mut host, &done_snap, &[], ResponsiveWidthMode::Expanded);
            render_frame(&mut host, &mut text);
            surface.reconcile_paged_output(&mut host, 96.0);
            let s_done = host
                .get(TRANSCRIPT_SCROLL_ID)
                .unwrap()
                .component::<ScrollContent>()
                .unwrap();
            assert!(!s_done.is_page_animating());
            assert_eq!(s_done.reading_page_origin(), None);
            assert_eq!(s_done.trailing_slack(), 0.0);
        }
    }

    #[test]
    fn p17b_foreground_echo_stays_mounted_across_run_queue_gap_without_blank_flash_or_duplicate() {
        struct ClockTextRenderer {
            inner: crate::test_support::StubTextRenderer,
            now: std::time::Duration,
            reduced_motion: bool,
        }
        impl ButtonTextRenderer for ClockTextRenderer {
            fn measure(&mut self, text: &str, role: proposal::TextRole, max_width: f32) -> Size {
                self.inner.measure(text, role, max_width)
            }
            fn draw(
                &mut self,
                scene: &mut Scene,
                text: &str,
                role: proposal::TextRole,
                bounds: Rect,
                align: ButtonTextAlign,
                color: tekes_ui_tokens::Rgba,
            ) {
                self.inner.draw(scene, text, role, bounds, align, color);
            }
            fn text_surface_host(&mut self) -> Option<&mut dyn tekes_ui_controls::TextSurfaceHost> {
                self.inner.text_surface_host()
            }
            fn icon_renderer(
                &mut self,
            ) -> Option<&mut dyn tekes_ui_controls::layout_view::IconRenderer> {
                self.inner.icon_renderer()
            }
            fn motion_context(&self) -> Option<tekes_ui_controls::ControlMotionContext> {
                Some(tekes_ui_controls::ControlMotionContext {
                    now: self.now,
                    reduced_motion: self.reduced_motion,
                })
            }
        }

        let make_run_snap = |session_id: &str, phase: RunPhase, queue: Vec<serde_json::Value>| {
            let scope = RunScope::main("local", session_id);
            let mut snap = base_snapshot();
            snap.connection.phase = ConnectionPhase::Connected;
            snap.selection = Some(tekes_agent_presentation::SelectionToken {
                destination: tekes_agent_presentation::ComposerDestination::run(scope.clone()),
                generation: 1,
            });
            let can_cancel = matches!(phase, RunPhase::Running);
            snap.run = Some(tekes_agent_presentation::RunPresentation {
                scope,
                connection_epoch: 1,
                phase,
                connection: snap.connection.clone(),
                can_submit: true,
                can_cancel,
                can_update_queue: true,
                actionables: Vec::new(),
                queue,
                jobs: Vec::new(),
                error: None,
                read_only_reason: None,
            });
            snap
        };
        let queue_item = |rpc_id: &str, text: &str| {
            serde_json::json!({
                "id": "input:42",
                "placement": "queued",
                "message": {
                    "id": "input-42",
                    "role": "user",
                    "content": [{ "type": "text", "text": text }],
                    "source": { "kind": "user", "rpcId": rpc_id }
                }
            })
        };
        let render_frame = |host: &mut ContentHost, text: &mut ClockTextRenderer, bounds: Rect| {
            host.render(
                &mut Scene::new(),
                text,
                bounds,
                bounds,
                tekes_ui_tokens::Theme::LIGHT.into(),
            )
            .expect("render frame");
            let s = host
                .get(TRANSCRIPT_SCROLL_ID)
                .unwrap()
                .component::<ScrollContent>()
                .unwrap();
            (s.reading_viewport_metrics().unwrap(), s.is_page_animating())
        };
        let turn_height = |surface: &TranscriptSurface, host: &ContentHost, turn_key: &str| {
            let slot = *surface.turn_key_to_slot.get(turn_key)?;
            let id = ComponentId(TRANSCRIPT_TURN_BASE + slot * TRANSCRIPT_TURN_STRIDE);
            Some(host.get(id)?.frame().size.height)
        };

        for reduced_motion in [false, true] {
            let bounds = Rect::new(0.0, 0.0, 960.0, 620.0);
            let ts = 1_760_100_900_000.0;
            let long_reply = (1..=45)
                .map(|i| format!("{i}. Itinerary line {i} from Tokyo to Hakata."))
                .collect::<Vec<_>>()
                .join("\n\n");

            // 1. Follow-up (`more`) scenario.
            let mut surface = TranscriptSurface::new();
            let mut host = ContentHost::with_actions(TranscriptSurface::build_content())
                .expect("transcript host");
            let mut text = ClockTextRenderer {
                inner: crate::test_support::StubTextRenderer::default(),
                now: std::time::Duration::ZERO,
                reduced_motion,
            };
            let mut base_more = make_run_snap("s-p17b-more", RunPhase::Idle, Vec::new());
            base_more.transcript.turns.push(make_turn(
                "s-p17b:turn:1",
                "completed",
                Some(ts),
                Some(ts + 5_000.0),
            ));
            base_more.transcript.items.push(make_item(
                "u1",
                "s-p17b:turn:1",
                TranscriptItemKind::User,
                "HISTORY17B",
            ));
            base_more.transcript.items.push(make_item(
                "a1",
                "s-p17b:turn:1",
                TranscriptItemKind::Assistant,
                &long_reply,
            ));
            surface.sync(&mut host, &base_more, &[], ResponsiveWidthMode::Expanded);
            let (m_seed, _) = render_frame(&mut host, &mut text, bounds);
            let start_y = m_seed.scroll_y;

            // Submit + optimistic echo-turn:sub-1 starts P17 ease-out animation.
            surface.on_user_submit(&mut host);
            let mut echo_snap = base_more.clone();
            echo_snap
                .transcript
                .turns
                .push(make_turn("echo-turn:sub-1", "running", None, None));
            let mut echo_user = make_item(
                "echo-u1",
                "echo-turn:sub-1",
                TranscriptItemKind::User,
                "FOLLOWUP17B",
            );
            echo_user.is_provisional = true;
            echo_user.is_final = false;
            echo_user.reconciliation_id = Some("sub-1".to_owned());
            echo_snap.transcript.items.push(echo_user);

            surface.sync(&mut host, &echo_snap, &[], ResponsiveWidthMode::Expanded);
            render_frame(&mut host, &mut text, bounds);
            surface.reconcile_paged_output(&mut host, 96.0);
            let target_y = host
                .get(TRANSCRIPT_SCROLL_ID)
                .unwrap()
                .component::<ScrollContent>()
                .unwrap()
                .reading_page_origin()
                .expect("echo turn must anchor page_origin");
            assert!(target_y > start_y + 10.0);

            // Step to t=60ms (mid-animation), then feed Kernel run.queue gap snapshot.
            let t0 = text.now;
            text.now = t0 + std::time::Duration::from_millis(60);
            let (m60, anim60) = render_frame(&mut host, &mut text, bounds);
            surface.reconcile_paged_output(&mut host, 96.0);
            assert!(anim60, "reduced={reduced_motion}: animation active at 60ms");

            let mut gap_snap = base_more.clone();
            gap_snap.run.as_mut().unwrap().queue = vec![queue_item("sub-1", "FOLLOWUP17B")];
            gap_snap
                .submissions
                .push(tekes_agent_presentation::SubmissionState {
                    id: "sub-1".to_owned(),
                    destination: base_more.selection.as_ref().unwrap().destination.clone(),
                    resolved_scope: None,
                    phase: tekes_agent_presentation::SubmissionPhase::Admitted,
                    operation: "prompt".to_owned(),
                    message: None,
                    reconciled: true,
                });
            surface.sync(&mut host, &gap_snap, &[], ResponsiveWidthMode::Expanded);
            assert_eq!(
                surface.mounted_turn_order,
                vec!["s-p17b:turn:1", "echo-turn:sub-1"],
                "reduced={reduced_motion}: echo turn must remain mounted across run.queue gap"
            );
            let (m_gap, anim_gap) = render_frame(&mut host, &mut text, bounds);
            surface.reconcile_paged_output(&mut host, 96.0);
            assert!(
                turn_height(&surface, &host, "echo-turn:sub-1").is_some_and(|h| h > 0.0),
                "reduced={reduced_motion}: echo bubble must stay visible with positive height"
            );
            assert!(
                anim_gap,
                "reduced={reduced_motion}: P17 animation must stay active across queue gap"
            );
            assert!(m_gap.scroll_y >= m60.scroll_y - 0.05 && m_gap.scroll_y <= target_y + 0.5);

            text.now = t0 + std::time::Duration::from_millis(120);
            let (m120, _) = render_frame(&mut host, &mut text, bounds);
            surface.reconcile_paged_output(&mut host, 96.0);
            assert!(
                m120.scroll_y >= m_gap.scroll_y - 0.05 && m120.scroll_y <= target_y + 0.5,
                "reduced={reduced_motion}: monotonic continuation failed ({} -> {} -> {})",
                m60.scroll_y,
                m_gap.scroll_y,
                m120.scroll_y
            );

            // Kernel confirms s-p17b:turn:2 with matching reconciliation_id; zero duplicate.
            let mut confirmed = base_more.clone();
            confirmed.run.as_mut().unwrap().phase = RunPhase::Running;
            confirmed.transcript.turns.push(make_turn(
                "s-p17b:turn:2",
                "running",
                Some(ts + 6_000.0),
                None,
            ));
            let mut confirmed_user = make_item(
                "u2",
                "s-p17b:turn:2",
                TranscriptItemKind::User,
                "FOLLOWUP17B",
            );
            confirmed_user.reconciliation_id = Some("sub-1".to_owned());
            confirmed.transcript.items.push(confirmed_user);
            surface.sync(&mut host, &confirmed, &[], ResponsiveWidthMode::Expanded);
            assert_eq!(
                surface.mounted_turn_order,
                vec!["s-p17b:turn:1", "s-p17b:turn:2"],
                "reduced={reduced_motion}: confirmed turn must swap cleanly with no duplicate"
            );
            text.now = t0 + std::time::Duration::from_millis(360);
            let (m_done, anim_done) = render_frame(&mut host, &mut text, bounds);
            surface.reconcile_paged_output(&mut host, 96.0);
            assert!(
                (m_done.scroll_y - target_y).abs() < 0.5 && !anim_done,
                "reduced={reduced_motion}: animation must settle at {target_y}, got {} (anim={anim_done})",
                m_done.scroll_y
            );

            // 2. Empty session (`seed`) scenario.
            let mut seed_surface = TranscriptSurface::new();
            seed_surface.set_show_reasoning(false);
            let mut seed_host =
                ContentHost::with_actions(TranscriptSurface::build_content()).expect("seed host");
            let mut seed_text = ClockTextRenderer {
                inner: crate::test_support::StubTextRenderer::default(),
                now: std::time::Duration::ZERO,
                reduced_motion,
            };
            let empty_seed = make_run_snap("s-p17b-seed", RunPhase::Idle, Vec::new());
            seed_surface.sync(
                &mut seed_host,
                &empty_seed,
                &[],
                ResponsiveWidthMode::Expanded,
            );
            render_frame(&mut seed_host, &mut seed_text, bounds);

            seed_surface.on_user_submit(&mut seed_host);
            let mut seed_echo = empty_seed.clone();
            seed_echo
                .transcript
                .turns
                .push(make_turn("echo-turn:seed-1", "running", None, None));
            let mut seed_user = make_item(
                "echo-seed",
                "echo-turn:seed-1",
                TranscriptItemKind::User,
                "SEED17B",
            );
            seed_user.is_provisional = true;
            seed_user.is_final = false;
            seed_user.reconciliation_id = Some("seed-1".to_owned());
            seed_echo.transcript.items.push(seed_user);
            seed_surface.sync(
                &mut seed_host,
                &seed_echo,
                &[],
                ResponsiveWidthMode::Expanded,
            );
            render_frame(&mut seed_host, &mut seed_text, bounds);
            seed_surface.reconcile_paged_output(&mut seed_host, 96.0);

            let mut seed_gap = empty_seed.clone();
            seed_gap.run.as_mut().unwrap().queue = vec![queue_item("seed-1", "SEED17B")];
            seed_gap
                .submissions
                .push(tekes_agent_presentation::SubmissionState {
                    id: "seed-1".to_owned(),
                    destination: empty_seed.selection.as_ref().unwrap().destination.clone(),
                    resolved_scope: None,
                    phase: tekes_agent_presentation::SubmissionPhase::Admitted,
                    operation: "prompt".to_owned(),
                    message: None,
                    reconciled: true,
                });
            seed_surface.sync(
                &mut seed_host,
                &seed_gap,
                &[],
                ResponsiveWidthMode::Expanded,
            );
            assert_eq!(
                seed_surface.mounted_turn_order,
                vec!["echo-turn:seed-1"],
                "reduced={reduced_motion}: seed echo must remain mounted across run.queue gap"
            );
            render_frame(&mut seed_host, &mut seed_text, bounds);
            assert!(
                turn_height(&seed_surface, &seed_host, "echo-turn:seed-1").is_some_and(|h| h > 0.0),
                "reduced={reduced_motion}: seed echo bubble must have positive height"
            );

            // P17c: single-frame empty running turn (Thinking only, no user/output yet) before
            // user/message arrives must keep the user bubble mounted alongside Thinking.
            let mut seed_thinking_only = seed_gap.clone();
            seed_thinking_only.run.as_mut().unwrap().phase = RunPhase::Running;
            seed_thinking_only.transcript.turns.push(make_turn(
                "s-seed:turn:1",
                "running",
                Some(ts),
                None,
            ));
            seed_surface.sync(
                &mut seed_host,
                &seed_thinking_only,
                &[],
                ResponsiveWidthMode::Expanded,
            );
            assert_eq!(
                seed_surface.mounted_turn_order,
                vec!["echo-turn:seed-1"],
                "reduced={reduced_motion}: seed bubble must stay mounted on Thinking-only turn/start"
            );
            assert!(
                seed_surface
                    .mounted_turn_sigs
                    .get("echo-turn:seed-1")
                    .is_some_and(
                        |MountedTurnSig { turn: t, .. }| t.show_thinking && !t.user_text.is_empty()
                    ),
                "reduced={reduced_motion}: bridged turn must carry both user text and Thinking"
            );
            render_frame(&mut seed_host, &mut seed_text, bounds);
            assert!(
                turn_height(&seed_surface, &seed_host, "echo-turn:seed-1").is_some_and(|h| h > 0.0),
                "reduced={reduced_motion}: bridged seed turn must have positive height"
            );

            let mut seed_confirmed = empty_seed.clone();
            seed_confirmed.run.as_mut().unwrap().phase = RunPhase::Running;
            seed_confirmed.transcript.turns.push(make_turn(
                "s-seed:turn:1",
                "running",
                Some(ts),
                None,
            ));
            let mut sc_user = make_item(
                "u-seed",
                "s-seed:turn:1",
                TranscriptItemKind::User,
                "SEED17B",
            );
            sc_user.reconciliation_id = Some("seed-1".to_owned());
            seed_confirmed.transcript.items.push(sc_user);
            seed_surface.sync(
                &mut seed_host,
                &seed_confirmed,
                &[],
                ResponsiveWidthMode::Expanded,
            );
            assert_eq!(
                seed_surface.mounted_turn_order,
                vec!["s-seed:turn:1"],
                "reduced={reduced_motion}: seed confirmed turn must swap cleanly with no duplicate"
            );
        }
    }

    #[test]
    fn p17b_foreground_echo_gap_guard_clears_on_cancel_failure_switch_and_real_queue() {
        let make_run_snap = |session_id: &str, phase: RunPhase, queue: Vec<serde_json::Value>| {
            let scope = RunScope::main("local", session_id);
            let mut snap = base_snapshot();
            snap.connection.phase = ConnectionPhase::Connected;
            snap.selection = Some(tekes_agent_presentation::SelectionToken {
                destination: tekes_agent_presentation::ComposerDestination::run(scope.clone()),
                generation: 1,
            });
            let can_cancel = matches!(phase, RunPhase::Running);
            snap.run = Some(tekes_agent_presentation::RunPresentation {
                scope,
                connection_epoch: 1,
                phase,
                connection: snap.connection.clone(),
                can_submit: true,
                can_cancel,
                can_update_queue: true,
                actionables: Vec::new(),
                queue,
                jobs: Vec::new(),
                error: None,
                read_only_reason: None,
            });
            snap
        };
        let queue_item = |rpc_id: &str, text: &str| {
            serde_json::json!({
                "id": "input:99",
                "placement": "queued",
                "message": {
                    "id": "input-99",
                    "role": "user",
                    "content": [{ "type": "text", "text": text }],
                    "source": { "kind": "user", "rpcId": rpc_id }
                }
            })
        };
        let add_echo = |snap: &mut RunSnapshot, sub_id: &str, body: &str| {
            let turn_id = format!("echo-turn:{sub_id}");
            snap.transcript
                .turns
                .push(make_turn(&turn_id, "running", None, None));
            let mut item = make_item(
                &format!("echo-item:{sub_id}"),
                &turn_id,
                TranscriptItemKind::User,
                body,
            );
            item.is_provisional = true;
            item.is_final = false;
            item.reconciliation_id = Some(sub_id.to_owned());
            snap.transcript.items.push(item);
        };
        let setup_echo = |session_id: &str, sub_id: &str| {
            let mut surface = TranscriptSurface::new();
            let mut host = ContentHost::with_actions(TranscriptSurface::build_content())
                .expect("transcript host");
            let base = make_run_snap(session_id, RunPhase::Idle, Vec::new());
            surface.sync(&mut host, &base, &[], ResponsiveWidthMode::Expanded);
            surface.on_user_submit(&mut host);
            let mut echo = base.clone();
            add_echo(&mut echo, sub_id, "MSG");
            surface.sync(&mut host, &echo, &[], ResponsiveWidthMode::Expanded);
            assert_eq!(
                surface.mounted_turn_order,
                vec![format!("echo-turn:{sub_id}")]
            );
            (surface, host, base)
        };

        // 1. Queue removal / cancel unmounts immediately.
        {
            let (mut surface, mut host, base) = setup_echo("s-cancel", "sub-c");
            let mut in_queue = base.clone();
            in_queue.run.as_mut().unwrap().queue = vec![queue_item("sub-c", "MSG")];
            surface.sync(&mut host, &in_queue, &[], ResponsiveWidthMode::Expanded);
            assert_eq!(surface.mounted_turn_order, vec!["echo-turn:sub-c"]);

            let mut cleared = base.clone();
            cleared
                .submissions
                .push(tekes_agent_presentation::SubmissionState {
                    id: "sub-c".to_owned(),
                    destination: base.selection.as_ref().unwrap().destination.clone(),
                    resolved_scope: None,
                    phase: tekes_agent_presentation::SubmissionPhase::Admitted,
                    operation: "prompt".to_owned(),
                    message: None,
                    reconciled: true,
                });
            surface.sync(&mut host, &cleared, &[], ResponsiveWidthMode::Expanded);
            assert!(surface.mounted_turn_order.is_empty());
        }

        // 2. Submission failure unmounts immediately even while rpcId is in queue.
        {
            let (mut surface, mut host, base) = setup_echo("s-fail", "sub-f");
            let mut failed = base.clone();
            failed.run.as_mut().unwrap().queue = vec![queue_item("sub-f", "MSG")];
            failed
                .submissions
                .push(tekes_agent_presentation::SubmissionState {
                    id: "sub-f".to_owned(),
                    destination: base.selection.as_ref().unwrap().destination.clone(),
                    resolved_scope: None,
                    phase: tekes_agent_presentation::SubmissionPhase::Failed,
                    operation: "prompt".to_owned(),
                    message: Some("rejected".to_owned()),
                    reconciled: true,
                });
            surface.sync(&mut host, &failed, &[], ResponsiveWidthMode::Expanded);
            assert!(surface.mounted_turn_order.is_empty());
        }

        // 3. Mismatched queue rpcId unmounts immediately.
        {
            let (mut surface, mut host, base) = setup_echo("s-mismatch", "sub-a");
            let mut other = base.clone();
            other.run.as_mut().unwrap().queue = vec![queue_item("other-id", "OTHER")];
            surface.sync(&mut host, &other, &[], ResponsiveWidthMode::Expanded);
            assert!(surface.mounted_turn_order.is_empty());
        }

        // 4. Session switch never bleeds echo turn into session B.
        {
            let (mut surface, mut host, _base) = setup_echo("s-a", "sub-sw");
            let mut session_b =
                make_run_snap("s-b", RunPhase::Idle, vec![queue_item("sub-sw", "MSG")]);
            session_b.selection.as_mut().unwrap().generation = 2;
            surface.sync(&mut host, &session_b, &[], ResponsiveWidthMode::Expanded);
            assert!(surface.mounted_turn_order.is_empty());
        }

        // 5. Genuinely queued 2nd request while turn 1 is open/running retires echo immediately.
        {
            let mut surface = TranscriptSurface::new();
            let mut host = ContentHost::with_actions(TranscriptSurface::build_content())
                .expect("transcript host");
            let mut running = make_run_snap("s-real-q", RunPhase::Running, Vec::new());
            running.transcript.turns.push(make_turn(
                "s-real-q:turn:1",
                "running",
                Some(1_000.0),
                None,
            ));
            running.transcript.items.push(make_item(
                "u1",
                "s-real-q:turn:1",
                TranscriptItemKind::User,
                "FIRST",
            ));
            let mut a1 = make_item(
                "a1",
                "s-real-q:turn:1",
                TranscriptItemKind::Assistant,
                "Working...",
            );
            a1.is_provisional = true;
            a1.is_final = false;
            running.transcript.items.push(a1);
            surface.sync(&mut host, &running, &[], ResponsiveWidthMode::Expanded);

            surface.on_user_submit(&mut host);
            let mut with_echo = running.clone();
            add_echo(&mut with_echo, "sub-q2", "QUEUED SECOND");
            surface.sync(&mut host, &with_echo, &[], ResponsiveWidthMode::Expanded);
            assert_eq!(
                surface.mounted_turn_order,
                vec!["s-real-q:turn:1", "echo-turn:sub-q2"]
            );

            let mut queued_only = running.clone();
            queued_only.run.as_mut().unwrap().queue = vec![queue_item("sub-q2", "QUEUED SECOND")];
            surface.sync(&mut host, &queued_only, &[], ResponsiveWidthMode::Expanded);
            assert_eq!(surface.mounted_turn_order, vec!["s-real-q:turn:1"]);
        }
    }

    #[test]
    fn p18_jump_pill_tracks_real_unrevealed_tail_across_manual_scroll_resize_and_updates() {
        let make_floating_host = || {
            let latest_slot = Content::new(
                TRANSCRIPT_LATEST_SLOT_ID,
                StackContent::horizontal(0.0, Vec::new()),
            );
            let root = Content::new(
                RUN_CONTAINER_STACK_ID,
                FloatingOverlayContent::new(
                    TranscriptSurface::build_content_for_floating_composer(),
                    latest_slot,
                    OverlayAnchor::BottomCenter,
                    Insets::ZERO,
                ),
            );
            ContentHost::with_actions(root).expect("floating transcript host")
        };
        let make_long_snapshot = |session_id: &str, count: usize| {
            let scope = RunScope::main("local", session_id);
            let mut snap = base_snapshot();
            snap.connection.phase = ConnectionPhase::Connected;
            snap.selection = Some(tekes_agent_presentation::SelectionToken {
                destination: tekes_agent_presentation::ComposerDestination::run(scope),
                generation: 1,
            });
            let ts = 1_797_648_000_000.0;
            for i in 0..count {
                let tid = format!("{session_id}:turn:{i}");
                snap.transcript.turns.push(make_turn(
                    &tid,
                    "completed",
                    Some(ts),
                    Some(ts + 1_000.0),
                ));
                snap.transcript.items.push(make_item(
                    &format!("u-{session_id}-{i}"),
                    &tid,
                    TranscriptItemKind::User,
                    &format!("prompt {i}"),
                ));
                snap.transcript.items.push(make_item(
                    &format!("a-{session_id}-{i}"),
                    &tid,
                    TranscriptItemKind::Assistant,
                    &format!("reply line {i}\n\nmore detail {i}\n\neven more text {i}"),
                ));
            }
            snap
        };
        let render = |surface: &mut TranscriptSurface,
                      host: &mut ContentHost,
                      bounds: Rect,
                      occlusion: f32| {
            let mut text = crate::test_support::StubTextRenderer::default();
            surface.sync_floating_composer_occlusion(host, occlusion);
            host.render(
                &mut Scene::new(),
                &mut text,
                bounds,
                bounds,
                tekes_ui_tokens::Theme::LIGHT.into(),
            )
            .expect("render");
            surface.sync_jump_pill(host);
            host.render(
                &mut Scene::new(),
                &mut text,
                bounds,
                bounds,
                tekes_ui_tokens::Theme::LIGHT.into(),
            )
            .expect("post-pill render");
        };
        let wheel = |host: &mut ContentHost, center: tekes_ui_scene::Point, dy: f32| {
            let _ = host.event(&ContentEvent::Scroll {
                position: center,
                delta: tekes_ui_scene::Point::new(0.0, dy),
                precise: true,
                begin: false,
                end: false,
                momentum: false,
                time: 0.0,
            });
        };
        let scroll_to_offset_from_bottom =
            |host: &mut ContentHost, center: tekes_ui_scene::Point, from_bottom: f32| {
                let m = host
                    .get(TRANSCRIPT_SCROLL_ID)
                    .unwrap()
                    .component::<ScrollContent>()
                    .unwrap()
                    .reading_viewport_metrics()
                    .unwrap();
                let real_limit = (m.base_document_height - m.viewport_height).max(0.0);
                let target = (real_limit - from_bottom).max(0.0);
                wheel(host, center, target - m.scroll_y);
            };

        let bounds = Rect::new(0.0, 0.0, 720.0, 420.0);
        let composer_occlusion = 76.0; // bottom_inset = 76 + 16 = 92pt
        let mut surface = TranscriptSurface::new();
        let mut host = make_floating_host();
        let mut snap = make_long_snapshot("p18-main", 20);

        // 1. Initially following at bottom: pill hidden.
        surface.sync(&mut host, &snap, &[], ResponsiveWidthMode::Expanded);
        render(&mut surface, &mut host, bounds, composer_occlusion);
        let center = host.get(TRANSCRIPT_SCROLL_ID).unwrap().frame().center();
        assert_eq!(TranscriptSurface::is_following_latest(&host), Some(true));
        assert!(host.get(TRANSCRIPT_LATEST_BTN_ID).is_none());

        // 2. Scroll up 240pt: detached & pill mounted. Focus the pill.
        wheel(&mut host, center, -240.0);
        render(&mut surface, &mut host, bounds, composer_occlusion);
        assert_eq!(TranscriptSurface::is_following_latest(&host), Some(false));
        assert!(host.get(TRANSCRIPT_LATEST_BTN_ID).is_some());
        host.focus(Some(TRANSCRIPT_LATEST_BTN_ID), true);
        assert_eq!(host.focused(), Some(TRANSCRIPT_LATEST_BTN_ID));

        // 3. Manual scroll all the way back to bottom: still detached, pill unmounted, no stale focus.
        wheel(&mut host, center, 400.0);
        render(&mut surface, &mut host, bounds, composer_occlusion);
        assert_eq!(TranscriptSurface::is_following_latest(&host), Some(false));
        assert!(
            host.get(TRANSCRIPT_LATEST_BTN_ID).is_none(),
            "manual scroll to bottom must hide jump pill even when following=false"
        );
        assert_eq!(
            host.focused(),
            None,
            "unmounting focused jump pill must leave zero stale focus"
        );

        // 4. Relative-bottom geometry thresholds (matching real screenshots: 0/8/16 hidden, 32/64 shown).
        for offset in [0.0_f32, 8.0, 16.0] {
            scroll_to_offset_from_bottom(&mut host, center, offset);
            render(&mut surface, &mut host, bounds, composer_occlusion);
            assert!(
                host.get(TRANSCRIPT_LATEST_BTN_ID).is_none(),
                "pill must remain hidden at {offset}pt from bottom (action bar visible)"
            );
        }
        for offset in [32.0_f32, 64.0] {
            scroll_to_offset_from_bottom(&mut host, center, offset);
            render(&mut surface, &mut host, bounds, composer_occlusion);
            assert!(
                host.get(TRANSCRIPT_LATEST_BTN_ID).is_some(),
                "pill must appear at {offset}pt from bottom (entering fade / behind composer)"
            );
        }

        // 5. Return to bottom manually, then scroll up and click pill to restore following.
        scroll_to_offset_from_bottom(&mut host, center, 0.0);
        render(&mut surface, &mut host, bounds, composer_occlusion);
        assert!(host.get(TRANSCRIPT_LATEST_BTN_ID).is_none());

        wheel(&mut host, center, -240.0);
        render(&mut surface, &mut host, bounds, composer_occlusion);
        assert!(host.get(TRANSCRIPT_LATEST_BTN_ID).is_some());
        let btn_center = host.get(TRANSCRIPT_LATEST_BTN_ID).unwrap().frame().center();
        pointer_click(&mut host, btn_center);
        let records = host.drain_action_records();
        let _ = surface.handle_actions(&mut host, &snap, &records);
        assert_eq!(TranscriptSurface::is_following_latest(&host), Some(true));
        assert!(host.get(TRANSCRIPT_LATEST_BTN_ID).is_none());

        // 6. New content arriving while detached at bottom reveals the pill.
        wheel(&mut host, center, -240.0);
        render(&mut surface, &mut host, bounds, composer_occlusion);
        scroll_to_offset_from_bottom(&mut host, center, 0.0);
        render(&mut surface, &mut host, bounds, composer_occlusion);
        assert_eq!(TranscriptSurface::is_following_latest(&host), Some(false));
        assert!(host.get(TRANSCRIPT_LATEST_BTN_ID).is_none());
        snap.transcript.turns.push(make_turn(
            "p18-main:turn:20",
            "completed",
            Some(1_797_648_050_000.0),
            Some(1_797_648_052_000.0),
        ));
        snap.transcript.items.push(make_item(
            "a-p18-main-20",
            "p18-main:turn:20",
            TranscriptItemKind::Assistant,
            "New arriving answer\n\nline 2\n\nline 3\n\nline 4\n\nline 5",
        ));
        surface.sync(&mut host, &snap, &[], ResponsiveWidthMode::Expanded);
        render(&mut surface, &mut host, bounds, composer_occlusion);
        assert!(
            host.get(TRANSCRIPT_LATEST_BTN_ID).is_some(),
            "new content below detached bottom must reveal jump pill"
        );

        // 7. Resize taller enough to expose the tail automatically unmounts the pill.
        scroll_to_offset_from_bottom(&mut host, center, 80.0);
        render(&mut surface, &mut host, bounds, composer_occlusion);
        assert!(host.get(TRANSCRIPT_LATEST_BTN_ID).is_some());
        render(
            &mut surface,
            &mut host,
            Rect::new(0.0, 0.0, 720.0, 660.0),
            composer_occlusion,
        );
        assert!(
            host.get(TRANSCRIPT_LATEST_BTN_ID).is_none(),
            "resizing taller to reveal the tail must hide jump pill"
        );

        // 8. Session switch from scrolled-up long session A to short session B hides the pill.
        render(&mut surface, &mut host, bounds, composer_occlusion);
        wheel(&mut host, center, -240.0);
        render(&mut surface, &mut host, bounds, composer_occlusion);
        assert!(host.get(TRANSCRIPT_LATEST_BTN_ID).is_some());
        let mut short_snap = make_long_snapshot("p18-short", 1);
        short_snap.selection.as_mut().unwrap().generation = 2;
        surface.sync(&mut host, &short_snap, &[], ResponsiveWidthMode::Expanded);
        render(&mut surface, &mut host, bounds, composer_occlusion);
        assert!(
            host.get(TRANSCRIPT_LATEST_BTN_ID).is_none(),
            "switching to short session must hide jump pill"
        );

        // 9. Short 1-turn transcript with explicit stop_following() keeps pill hidden.
        TranscriptSurface::stop_following(&mut host);
        surface.sync_jump_pill(&mut host);
        assert!(
            host.get(TRANSCRIPT_LATEST_BTN_ID).is_none(),
            "unscrollable short transcript must never mount jump pill"
        );
    }

    #[test]
    fn provider_auth_failed_error_localizes_by_structured_code_not_prose() {
        let mut structured = make_item(
            "e-401",
            "t1",
            TranscriptItemKind::Error,
            "Opaque fallback text without status digits",
        );
        structured.metadata = serde_json::json!({
            "classification": "provider_terminal",
            "errorCode": "provider_auth_failed",
            "httpStatus": 401,
        });
        assert_eq!(
            display_error_item_text(&structured, crate::AgentLocale::En),
            "Provider authentication failed (401). Check this provider's API key or credentials and retry."
        );
        assert_eq!(
            display_error_item_text(&structured, crate::AgentLocale::ZhHans),
            "服务商认证失败（401）。请检查该服务商的 API Key 或凭据后重试。"
        );

        // Human prose without structured errorCode must NOT trigger localization.
        let mut prose_only = make_item(
            "e-prose",
            "t1",
            TranscriptItemKind::Error,
            "Provider authentication failed (401). Check this provider's API key or credentials and retry.",
        );
        prose_only.metadata = serde_json::json!({
            "classification": "provider_terminal",
        });
        assert_eq!(
            display_error_item_text(&prose_only, crate::AgentLocale::ZhHans),
            "Provider authentication failed (401). Check this provider's API key or credentials and retry."
        );

        // Wrong classification must NOT trigger 401 localization even with errorCode.
        for wrong_class in ["transport", "rate_limit", "internal"] {
            let mut wrong = make_item("e-wrong", "t1", TranscriptItemKind::Error, "Other failure");
            wrong.metadata = serde_json::json!({
                "classification": wrong_class,
                "errorCode": "provider_auth_failed",
            });
            assert_eq!(
                display_error_item_text(&wrong, crate::AgentLocale::ZhHans),
                "Other failure"
            );
        }

        // Generic provider_terminal / 403 / user_stop preserve their original text.
        for text in [
            "The provider ended the response with an error.",
            "The response was stopped by the user.",
        ] {
            let mut other = make_item("e-other", "t1", TranscriptItemKind::Error, text);
            other.metadata = serde_json::json!({
                "classification": "provider_terminal",
            });
            assert_eq!(
                display_error_item_text(&other, crate::AgentLocale::ZhHans),
                text
            );
        }
    }
}
