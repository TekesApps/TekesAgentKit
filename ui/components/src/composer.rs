//! Unified Tekes-aligned Composer & top Run setup toolbar:
//! - `RunSetupToolbar`: top configuration strip (`Harness`, `Approval`, `Model`, `Effort`)
//!   with hairline separator, automatically wrapping to 2 compact rows when `< 520px`.
//! - `ComposerSurface`: single-row pure-input capsule (frameless IME-safe editor,
//!   `↑`/`■` Send/Stop, `+` attach) with optional context chips & queued-prompt strip.

use crate::ResponsiveWidthMode;
use crate::ids::*;
use crate::ui_helpers::{
    CONVERSATION_GUTTER, CenteredColumn, card_panel, composer_panel, plain_icon, secondary_text,
};
use std::collections::BTreeMap;
use tekes_agent_presentation::{
    ComposerArtifact, ComposerDestination, RunScope, RunSnapshot, draft_has_submittable_content,
};
use tekes_ui_controls::{
    ButtonFramePolicy, ButtonTextRenderer, ButtonVariant, DraftRevision, ExternalSelection,
    ExternalUndo, ExternalValueResult, ScrollArea, TextSurfacePresentation,
    composition::{
        Button, Component, ComponentId, Content, ContentActionKind, ContentActionPayload,
        ContentActionRecord, ContentHost, ContentRole, ContentSemantics, ContentTheme,
        CurveSubtreeCapability, MarkdownEditorContent, MenuContent, MenuEntry, ScrollContent,
        SeparatorContent, StackContent, TextContent, TextFieldContent, TextSubmitPolicy,
        TextViewport,
    },
    extended::Axis,
    layout::{AlignmentOverride, Insets, MeasuredChild, layout_measured_children},
};
use tekes_ui_scene::{Rect, Scene, Size};
use tekes_ui_tokens::{
    Spacing, proposal,
    proposal::layout::{CrossAxisAlignment, MainAxisDistribution},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunSetupIntent {
    SelectHarness(usize),
    SelectPreset(usize),
    SelectModel(usize),
    SelectEffort(usize),
}

/// Top configuration strip (`Harness`, `Approval`, `Model`, `Effort`) mounted at the top of
/// `AgentRunContainer` above `TranscriptSurface` and `ComposerSurface`.
#[derive(Debug)]
pub struct RunSetupToolbar {
    harnesses: Vec<String>,
    presets: Vec<String>,
    models: Vec<String>,
    efforts: Vec<String>,
    last_mode: ResponsiveWidthMode,
    last_harness: Option<(usize, bool)>,
    last_preset_idx: Option<usize>,
    last_model_idx: Option<usize>,
    last_effort_idx: Option<usize>,
}

impl Default for RunSetupToolbar {
    fn default() -> Self {
        Self::new()
    }
}

impl RunSetupToolbar {
    pub fn new() -> Self {
        Self {
            harnesses: Vec::new(),
            presets: Vec::new(),
            models: Vec::new(),
            efforts: Vec::new(),
            last_mode: ResponsiveWidthMode::Expanded,
            last_harness: None,
            last_preset_idx: None,
            last_model_idx: None,
            last_effort_idx: None,
        }
    }

    fn make_setup_menu(
        labels: &[String],
        selected_idx: usize,
        prefix: Option<&str>,
        locked: bool,
    ) -> MenuContent {
        let active = selected_idx.min(labels.len().saturating_sub(1));
        let prefix = prefix.unwrap_or("");
        let trigger_label = labels
            .get(active)
            .map(|l| {
                if locked {
                    format!("{prefix}{l}")
                } else {
                    format!("{prefix}{l} ▾")
                }
            })
            .unwrap_or_else(|| "Select ▾".to_owned());
        let mut menu = MenuContent::new(trigger_label, labels.to_vec());
        let entries: Vec<MenuEntry> = labels
            .iter()
            .enumerate()
            .map(|(i, label)| MenuEntry::Item {
                value: label.clone(),
                label: label.clone(),
                checked: Some(i == active),
                disabled: locked,
            })
            .collect();
        if !entries.is_empty() {
            let _ = menu.set_entries(entries);
        }
        menu.set_trigger_variant(ButtonVariant::Quiet);
        menu
    }

    fn sync_menu_state(
        host: &mut ContentHost,
        id: ComponentId,
        labels: &[String],
        selected_idx: usize,
        prefix: Option<&str>,
        locked: bool,
    ) {
        let Some(menu) = host
            .get_mut(id)
            .and_then(|c| c.component_mut::<MenuContent>())
        else {
            return;
        };
        let active = selected_idx.min(labels.len().saturating_sub(1));
        let prefix = prefix.unwrap_or("");
        if let Some(label) = labels.get(active) {
            let desired = if locked {
                format!("{prefix}{label}")
            } else {
                format!("{prefix}{label} ▾")
            };
            if menu.trigger().label() != desired {
                menu.set_trigger_contents(desired);
            }
        }
        let entries: Vec<MenuEntry> = labels
            .iter()
            .enumerate()
            .map(|(i, label)| MenuEntry::Item {
                value: label.clone(),
                label: label.clone(),
                checked: Some(i == active),
                disabled: locked,
            })
            .collect();
        if !entries.is_empty() {
            let _ = menu.set_entries(entries);
        }
    }

    fn cache_labels(host: &ContentHost, id: ComponentId, cache: &mut Vec<String>) {
        if cache.is_empty()
            && let Some(m) = host.get(id).and_then(|c| c.component::<MenuContent>())
        {
            *cache = m.labels().to_vec();
        }
    }

    pub fn build_content(
        harnesses: Vec<String>,
        presets: Vec<String>,
        models: Vec<String>,
        efforts: Vec<String>,
    ) -> Content {
        let harness_menu = Self::make_setup_menu(&harnesses, 0, None, false);
        let preset_menu = Self::make_setup_menu(&presets, 0, None, false);
        let model_menu = Self::make_setup_menu(&models, 0, None, false);
        let effort_menu = Self::make_setup_menu(&efforts, 1, Some("Effort: "), false);

        let primary_row = Content::new(
            COMPOSER_PRIMARY_ROW_ID,
            StackContent::horizontal(
                Spacing::Tight.value(),
                vec![
                    Content::new(COMPOSER_HARNESS_SELECT_ID, harness_menu),
                    Content::new(COMPOSER_PRESET_SELECT_ID, preset_menu),
                ],
            ),
        );

        let secondary_row = Content::new(
            COMPOSER_SECONDARY_ROW_ID,
            StackContent::horizontal(
                Spacing::Tight.value(),
                vec![
                    Content::new(COMPOSER_MODEL_SELECT_ID, model_menu),
                    Content::new(COMPOSER_EFFORT_SELECT_ID, effort_menu),
                ],
            ),
        );

        let controls =
            StackContent::horizontal(Spacing::Tight.value(), vec![primary_row, secondary_row])
                .into_content_with_distribution(
                    COMPOSER_CONTROLS_STACK_ID,
                    MainAxisDistribution::SpaceBetween,
                );

        let sep = Content::new(
            RUN_SETUP_TOOLBAR_SEP_ID,
            SeparatorContent::new(Axis::Horizontal),
        );

        Content::new(
            RUN_SETUP_TOOLBAR_ROOT_ID,
            StackContent::vertical(Spacing::Tight.value(), vec![controls, sep]),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sync(
        &mut self,
        host: &mut ContentHost,
        snapshot: &RunSnapshot,
        selected_harness_idx: usize,
        selected_preset_idx: usize,
        selected_model_idx: usize,
        selected_effort_idx: usize,
        width_mode: ResponsiveWidthMode,
    ) {
        Self::cache_labels(host, COMPOSER_HARNESS_SELECT_ID, &mut self.harnesses);
        Self::cache_labels(host, COMPOSER_PRESET_SELECT_ID, &mut self.presets);
        Self::cache_labels(host, COMPOSER_MODEL_SELECT_ID, &mut self.models);
        Self::cache_labels(host, COMPOSER_EFFORT_SELECT_ID, &mut self.efforts);

        if self.last_mode != width_mode {
            if let Some(controls) = host
                .get_mut(COMPOSER_CONTROLS_STACK_ID)
                .and_then(|c| c.component_mut::<StackContent>())
            {
                match width_mode {
                    ResponsiveWidthMode::Compact => {
                        controls.set_axis(Axis::Vertical);
                        controls.set_gap(2.0);
                    }
                    ResponsiveWidthMode::Expanded => {
                        controls.set_axis(Axis::Horizontal);
                        controls.set_gap(Spacing::Tight.value());
                    }
                }
            }
            self.last_mode = width_mode;
        }

        let harness_locked = snapshot.run.is_some() && !snapshot.transcript.items.is_empty();
        if self.last_harness != Some((selected_harness_idx, harness_locked)) {
            self.last_harness = Some((selected_harness_idx, harness_locked));
            let harnesses = self.harnesses.clone();
            Self::sync_menu_state(
                host,
                COMPOSER_HARNESS_SELECT_ID,
                &harnesses,
                selected_harness_idx,
                None,
                harness_locked,
            );
        }

        if self.last_preset_idx != Some(selected_preset_idx) {
            self.last_preset_idx = Some(selected_preset_idx);
            let presets = self.presets.clone();
            Self::sync_menu_state(
                host,
                COMPOSER_PRESET_SELECT_ID,
                &presets,
                selected_preset_idx,
                None,
                false,
            );
        }

        if self.last_model_idx != Some(selected_model_idx) {
            self.last_model_idx = Some(selected_model_idx);
            let models = self.models.clone();
            Self::sync_menu_state(
                host,
                COMPOSER_MODEL_SELECT_ID,
                &models,
                selected_model_idx,
                None,
                false,
            );
        }

        if self.last_effort_idx != Some(selected_effort_idx) {
            self.last_effort_idx = Some(selected_effort_idx);
            let efforts = self.efforts.clone();
            Self::sync_menu_state(
                host,
                COMPOSER_EFFORT_SELECT_ID,
                &efforts,
                selected_effort_idx,
                Some("Effort: "),
                false,
            );
        }
    }

    pub fn handle_actions(
        &mut self,
        snapshot: &RunSnapshot,
        records: &[ContentActionRecord],
    ) -> Vec<RunSetupIntent> {
        let mut out = Vec::new();
        let harness_locked = snapshot.run.is_some() && !snapshot.transcript.items.is_empty();
        for record in records {
            if let Some(ContentActionPayload::MenuSelection(sel)) = &record.payload {
                match record.action.target {
                    id if id == COMPOSER_HARNESS_SELECT_ID && !harness_locked => {
                        out.push(RunSetupIntent::SelectHarness(sel.index()));
                    }
                    id if id == COMPOSER_PRESET_SELECT_ID => {
                        out.push(RunSetupIntent::SelectPreset(sel.index()));
                    }
                    id if id == COMPOSER_MODEL_SELECT_ID => {
                        out.push(RunSetupIntent::SelectModel(sel.index()));
                    }
                    id if id == COMPOSER_EFFORT_SELECT_ID => {
                        out.push(RunSetupIntent::SelectEffort(sel.index()));
                    }
                    _ => {}
                }
            }
        }
        out
    }
}

/// Horizontal composer row that centers `+` and `↑`/`■` for single-line input and
/// bottom-aligns them with the last visible input line once text wraps/grows.
#[derive(Debug)]
struct ComposerInputRow {
    gap: f32,
    flexible_child: ComponentId,
    children: Vec<Content>,
    arranged: bool,
}

impl ComposerInputRow {
    fn new(gap: f32, flexible_child: ComponentId, children: Vec<Content>) -> Self {
        Self {
            gap,
            flexible_child,
            children,
            arranged: false,
        }
    }

    fn finite(v: f32) -> f32 {
        if v.is_finite() { v } else { 0.0 }
    }

    fn measurements(
        &mut self,
        text: &mut dyn ButtonTextRenderer,
        available: Size,
        intrinsic: bool,
    ) -> Vec<MeasuredChild> {
        let mut measured: Vec<_> = self
            .children
            .iter_mut()
            .map(|c| {
                let mut child = if intrinsic {
                    c.measure_intrinsic(text, available)
                } else {
                    c.measure(text, available)
                };
                if c.id() != self.flexible_child {
                    // Both trailing actions use the same 28 pt hit slot even
                    // when the Send glyph changes to Stop.
                    let side = child.size.height.max(28.0);
                    child.size = Size::new(side, side);
                }
                child
            })
            .collect();
        if let Some(i) = self
            .children
            .iter()
            .position(|c| c.id() == self.flexible_child)
        {
            let fixed: f32 = measured
                .iter()
                .enumerate()
                .filter(|(n, _)| *n != i)
                .map(|(_, m)| Self::finite(m.size.width).max(0.0))
                .sum();
            let gap_total =
                Self::finite(self.gap).max(0.0) * self.children.len().saturating_sub(1) as f32;
            let left = (available.width - fixed - gap_total).max(0.0);
            let constrained = Size::new(left, available.height);
            measured[i] = if intrinsic {
                self.children[i].measure_intrinsic(text, constrained)
            } else {
                self.children[i].measure(text, constrained)
            };
        }
        measured
    }

    fn measure_content(
        &mut self,
        text: &mut dyn ButtonTextRenderer,
        available: Size,
        intrinsic: bool,
    ) -> MeasuredChild {
        let measured = self.measurements(text, available, intrinsic);
        let mut main = 0.0_f32;
        let mut cross = 0.0_f32;
        for m in measured {
            main += Self::finite(m.size.width).clamp(0.0, 1e8);
            cross = cross.max(Self::finite(m.size.height).max(0.0));
        }
        main += Self::finite(self.gap).max(0.0) * self.children.len().saturating_sub(1) as f32;
        MeasuredChild::new(Size::new(
            if available.width.is_finite() {
                available.width.max(0.0)
            } else {
                main
            },
            cross,
        ))
    }
}

impl Component for ComposerInputRow {
    fn host_reveal_passthrough(&self) -> bool {
        self.arranged
    }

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

    fn semantics(&self) -> ContentSemantics {
        ContentSemantics::new(ContentRole::Group, "")
    }

    fn children(&self) -> &[Content] {
        &self.children
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Content>> {
        Some(&mut self.children)
    }

    fn measure(&mut self, text: &mut dyn ButtonTextRenderer, available: Size) -> MeasuredChild {
        self.measure_content(text, available, false)
    }

    fn measure_intrinsic(
        &mut self,
        text: &mut dyn ButtonTextRenderer,
        available: Size,
    ) -> MeasuredChild {
        self.measure_content(text, available, true)
    }

    fn arrange(&mut self, text: &mut dyn ButtonTextRenderer, frame: Rect, clip: Rect) {
        self.arranged = frame.size.width.is_finite()
            && frame.size.height.is_finite()
            && frame.size.width > 0.0
            && frame.size.height > 0.0;
        let measured = self.measurements(text, frame.size, false);
        let flex_idx = self
            .children
            .iter()
            .position(|c| c.id() == self.flexible_child);
        let max_fixed_h = measured
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != flex_idx)
            .map(|(_, m)| m.size.height)
            .fold(0.0_f32, f32::max);
        let editor_h = flex_idx.map_or(0.0, |i| measured[i].size.height);
        let cross_axis = if editor_h > max_fixed_h + 4.0 {
            CrossAxisAlignment::Trailing
        } else {
            CrossAxisAlignment::Center
        };
        let placements = layout_measured_children(
            frame,
            Axis::Horizontal,
            &measured,
            self.gap,
            proposal::layout::ROW,
            AlignmentOverride {
                cross_axis: Some(cross_axis),
                ..AlignmentOverride::default()
            },
        );
        for (child, placed) in self.children.iter_mut().zip(placements) {
            child.arrange(text, placed.frame, clip);
        }
    }

    fn paint(
        &mut self,
        _: &mut Scene,
        _: &mut dyn ButtonTextRenderer,
        _: Rect,
        _: Rect,
        _: ContentTheme,
    ) {
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftProjectOption {
    pub endpoint_id: String,
    pub workspace_id: String,
    pub label: String,
    pub path: String,
    pub is_remote: bool,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftSessionPresetOption {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftSessionPresetBarModel {
    pub active_label: String,
    pub selected_id: Option<String>,
    pub options: Vec<DraftSessionPresetOption>,
    pub unavailable_or_error: Option<String>,
    pub can_refresh: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftFolderOption {
    pub cwd: String,
    pub label: String,
    pub is_primary: bool,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftProjectBarModel {
    pub active_label: String,
    pub active_path: String,
    pub options: Vec<DraftProjectOption>,
    pub project_id: Option<String>,
    pub folder_options: Vec<DraftFolderOption>,
    pub supports_host_folder_picker: bool,
    pub session_preset: Option<DraftSessionPresetBarModel>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposerIntent {
    EditText {
        destination: ComposerDestination,
        text: String,
    },
    Send {
        destination: ComposerDestination,
    },
    Cancel {
        scope: RunScope,
        connection_epoch: u64,
    },
    Reconnect,
    PickFileReference {
        destination: ComposerDestination,
    },
    RemoveArtifact {
        destination: ComposerDestination,
        artifact_id: String,
    },
    RemoveAnnotation {
        destination: ComposerDestination,
        annotation_id: String,
    },
    RemoveQueued {
        item_id: String,
        session_id: String,
        epoch: u64,
    },
    SelectDraftProject {
        endpoint_id: String,
        workspace_id: String,
    },
    SelectDraftFolder {
        endpoint_id: String,
        project_id: String,
        cwd: String,
    },
    OpenLocalProjectForDraft,
    OpenHostFolderForDraft,
    SelectDraftSessionPreset {
        preset_id: Option<String>,
    },
    RefreshSessionPresets,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttachmentStatus {
    Preparing,
    Failed { message: String, retryable: bool },
    UploadFailed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ChipTarget {
    RetrySend,
    Artifact(String),
    Annotation(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct QueuedStripItem {
    id: String,
    session_id: String,
    epoch: u64,
    text: String,
}

#[derive(Debug)]
pub struct ComposerSurface {
    locale: crate::AgentLocale,
    brand_name: Option<String>,
    selected: Option<ComposerDestination>,
    editors: BTreeMap<String, Content>,
    format_composer_text: bool,
    restore_editor_focus: bool,
    showing_stop: Option<bool>,
    committed_text: String,
    synced_rev: u64,
    attachment_statuses: BTreeMap<String, AttachmentStatus>,
    attachment_retries: BTreeMap<ComponentId, String>,
    chips_sig: String,
    chip_targets: BTreeMap<ComponentId, ChipTarget>,
    active_queued: Option<QueuedStripItem>,
    last_queued_sig: String,
    last_draft_bar_sig: String,
}

impl Default for ComposerSurface {
    fn default() -> Self {
        Self::new()
    }
}

impl ComposerSurface {
    pub fn new() -> Self {
        Self::localized(crate::AgentLocale::default())
    }

    pub fn localized(locale: crate::AgentLocale) -> Self {
        Self {
            locale,
            brand_name: None,
            selected: None,
            editors: BTreeMap::new(),
            format_composer_text: false,
            restore_editor_focus: false,
            showing_stop: None,
            committed_text: String::new(),
            synced_rev: 0,
            attachment_statuses: BTreeMap::new(),
            attachment_retries: BTreeMap::new(),
            chips_sig: String::new(),
            chip_targets: BTreeMap::new(),
            active_queued: None,
            last_queued_sig: String::new(),
            last_draft_bar_sig: String::new(),
        }
    }

    pub fn with_brand_name(mut self, name: impl Into<String>) -> Self {
        self.set_brand_name(Some(name.into()));
        self
    }

    pub fn with_optional_brand_name(mut self, name: Option<String>) -> Self {
        self.set_brand_name(name);
        self
    }

    pub fn set_brand_name(&mut self, name: Option<String>) {
        self.brand_name = name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
    }

    pub fn brand_name(&self) -> Option<&str> {
        self.brand_name.as_deref()
    }

    fn placeholder_text(&self) -> String {
        match (&self.brand_name, self.locale) {
            (Some(brand), crate::AgentLocale::En) => format!("Ask {brand}…"),
            (Some(brand), crate::AgentLocale::ZhHans) => format!("告诉 {brand} 你想做什么…"),
            (None, _) => self
                .locale
                .text("Ask anything…", "输入你想做什么…")
                .to_owned(),
        }
    }

    pub fn set_format_composer_text(&mut self, enabled: bool) {
        self.format_composer_text = enabled;
    }

    /// A replacement editor must have been laid out before ContentHost can focus it.
    pub fn restore_focus_after_layout(&mut self, host: &mut ContentHost) {
        if self.restore_editor_focus
            && host
                .get(COMPOSER_EDITOR_ID)
                .is_some_and(|n| n.frame().size.width > 0.0)
        {
            self.restore_editor_focus = false;
            if host.focused().is_none() {
                host.focus_preserving_modality(Some(COMPOSER_EDITOR_ID));
            }
        }
    }

    pub fn needs_focus_after_layout(&self) -> bool {
        self.restore_editor_focus
    }

    fn make_editor(
        &self,
        formatted: bool,
        key: &str,
        source: &str,
        selection: (usize, usize),
    ) -> Content {
        let viewport = TextViewport::Grow {
            min: 28.0,
            max: 140.0,
        };
        let placeholder = self.placeholder_text();
        if formatted {
            let mut field = MarkdownEditorContent::new(key, 1, source)
                .expect("composer storage keys are nonempty")
                .with_viewport(viewport)
                .with_label(self.locale.composer_label())
                .with_placeholder(placeholder)
                .with_submit_policy(TextSubmitPolicy::Enter)
                .with_delegate_focus_ring(true);
            field.select_source_range(selection.0, selection.1);
            Content::new(COMPOSER_EDITOR_ID, field)
        } else {
            let mut field = TextFieldContent::multiline(self.locale.composer_label(), source)
                .with_delegate_focus_ring(true);
            field.set_surface_presentation(TextSurfacePresentation::Content);
            field.show_metadata = false;
            field.viewport = viewport;
            field.submit_policy = TextSubmitPolicy::Enter;
            field.set_placeholder(Some(placeholder));
            field.set_selection(selection.0, selection.1);
            Content::new(COMPOSER_EDITOR_ID, field)
        }
    }

    /// The author’s source, including Markdown delimiters hidden by the active projection.
    pub fn editor_source(host: &ContentHost) -> Option<&str> {
        let node = host.get(COMPOSER_EDITOR_ID)?;
        node.component::<MarkdownEditorContent>()
            .map(MarkdownEditorContent::source)
            .or_else(|| {
                node.component::<TextFieldContent>()
                    .map(TextFieldContent::text)
            })
    }

    pub fn build_content() -> Content {
        Self::new().content()
    }

    pub fn content(&self) -> Content {
        self.content_with_top_inset(0.0)
    }

    /// Build the composer with extra top padding (`20pt`) for a bottom feather-fade overlay.
    pub fn content_floating(&self) -> Content {
        self.content_with_top_inset(20.0)
    }

    fn content_with_top_inset(&self, top_inset: f32) -> Content {
        let queued_slot = Content::new(
            COMPOSER_QUEUED_SLOT_ID,
            StackContent::vertical(0.0, Vec::new()),
        );

        let chips_row = Content::new(
            COMPOSER_CHIPS_ROW_ID,
            StackContent::horizontal(Spacing::Tight.value(), Vec::new()),
        );

        let attach_label = self.locale.text("Add file reference", "添加文件引用");
        let mut attach_btn = Button::new(plain_icon(COMPOSER_ATTACH_ICON_ID, "tekes-new"))
            .with_accessible_name(attach_label)
            .with_help(attach_label);
        attach_btn.set_variant(ButtonVariant::Secondary);
        attach_btn.set_toolbar_icon_slot(true);
        attach_btn.set_frame_policy(ButtonFramePolicy::Exact);

        let send_label = self.locale.text("Send", "发送");
        let mut send_btn = Button::new(plain_icon(COMPOSER_SEND_ICON_ID, "tekes-send"))
            .with_accessible_name(send_label)
            .with_help(send_label);
        send_btn.set_variant(ButtonVariant::Primary);
        send_btn.set_toolbar_icon_slot(true);
        send_btn.set_frame_policy(ButtonFramePolicy::Exact);

        let input_row = Content::new(
            COMPOSER_INPUT_ROW_ID,
            ComposerInputRow::new(
                Spacing::Tight.value(),
                COMPOSER_EDITOR_ID,
                vec![
                    self.make_editor(false, "none", "", (0, 0)),
                    Content::new(COMPOSER_ATTACH_BTN_ID, attach_btn),
                    Content::new(COMPOSER_SEND_BTN_ID, send_btn),
                ],
            ),
        );

        let card_body = Content::new(
            COMPOSER_CARD_STACK_ID,
            StackContent::vertical(0.0, vec![chips_row, input_row]),
        );
        let card = composer_panel(
            COMPOSER_CARD_ID,
            card_body,
            Insets::new(8.0, 12.0, 8.0, 12.0),
        );

        let draft_project_slot = Content::new(
            COMPOSER_DRAFT_PROJECT_SLOT_ID,
            StackContent::horizontal(Spacing::Tight.value(), Vec::new()),
        );

        let column_body = Content::new(
            ComponentId(426),
            StackContent::vertical(0.0, vec![queued_slot, draft_project_slot, card]),
        );
        let centered = CenteredColumn::content(COMPOSER_CENTER_COLUMN_ID, column_body);

        StackContent::vertical(0.0, vec![centered])
            .into_content_with_padding(
                COMPOSER_ROOT_ID,
                Insets::new(top_inset, CONVERSATION_GUTTER, 12.0, CONVERSATION_GUTTER),
            )
            .with_surface("canvas")
            .expect("valid canvas surface")
    }

    pub fn set_file_picker_available(host: &mut ContentHost, available: bool) {
        if let Some(button) = host
            .get_mut(COMPOSER_ATTACH_BTN_ID)
            .and_then(|c| c.component_mut::<Button>())
        {
            button.set_disabled(!available);
        }
    }

    /// Native marked range in the currently displayed editor, in UTF-16 units.
    pub fn marked_range(host: &ContentHost) -> Option<std::ops::Range<usize>> {
        let node = host.get(COMPOSER_EDITOR_ID)?;
        if let Some(editor) = node.component::<MarkdownEditorContent>() {
            editor.text_surface()?.marked()
        } else {
            node.component::<TextFieldContent>()?.input().marked()
        }
    }

    pub fn composing(host: &ContentHost) -> bool {
        Self::marked_range(host).is_some()
    }

    fn sync_queued_strip(&mut self, host: &mut ContentHost, snapshot: &RunSnapshot) {
        let queued = snapshot.run.as_ref().and_then(|run| {
            let is_idle = run.phase == tekes_agent_presentation::RunPhase::Idle;
            let raw = run.queue.iter().find(|raw| {
                // During an idle submit, Kernel may briefly list the incoming RPC in
                // `run.queue` before emitting `turn/start` + `user/message`. Suppress
                // that transient queued-strip flash while keeping busy queuing intact.
                let rpc_id = raw
                    .get("rpcId")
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
                    });
                if is_idle
                    && let Some(rpc_id) = rpc_id
                    && snapshot.submissions.iter().any(|sub| {
                        sub.id == rpc_id
                            && !matches!(
                                sub.phase,
                                tekes_agent_presentation::SubmissionPhase::Failed
                                    | tekes_agent_presentation::SubmissionPhase::Unknown
                            )
                    })
                {
                    return false;
                }
                true
            })?;
            let text = raw
                .get("text")
                .and_then(|v| v.as_str())
                .or_else(|| raw.get("label").and_then(|v| v.as_str()))
                .unwrap_or(self.locale.text("Queued message", "排队中的消息"))
                .to_owned();
            let id = raw
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("queue-0")
                .to_owned();
            Some(QueuedStripItem {
                id,
                session_id: run.scope.session_id.clone(),
                epoch: run.connection_epoch,
                text,
            })
        });

        let sig = queued
            .as_ref()
            .map(|q| format!("{}:{}:{}", q.id, q.epoch, q.text))
            .unwrap_or_default();
        if sig == self.last_queued_sig {
            return;
        }
        self.last_queued_sig = sig;
        self.active_queued = queued.clone();

        let has_queued = queued.is_some();
        if let Some(item) = queued {
            let preview = item.text.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut steer_btn = Button::new(self.locale.text("Steer", "引导"));
            steer_btn.set_variant(ButtonVariant::Secondary);
            let remove_label = self.locale.text("Remove queued prompt", "移除排队中的消息");
            let mut remove_btn = Button::new(plain_icon(
                COMPOSER_QUEUED_REMOVE_ICON_ID,
                "tekes-remove-one",
            ))
            .with_accessible_name(remove_label)
            .with_help(remove_label);
            remove_btn.set_variant(ButtonVariant::Secondary);
            remove_btn.set_toolbar_icon_slot(true);
            remove_btn.set_frame_policy(ButtonFramePolicy::Exact);

            let actions = Content::new(
                ComponentId(421),
                StackContent::horizontal(
                    Spacing::Micro.value(),
                    vec![
                        Content::new(COMPOSER_QUEUED_STEER_BTN_ID, steer_btn),
                        Content::new(COMPOSER_QUEUED_REMOVE_BTN_ID, remove_btn),
                    ],
                ),
            );
            let row = StackContent::horizontal(
                Spacing::Tight.value(),
                vec![
                    Content::new(COMPOSER_QUEUED_TEXT_ID, secondary_text(preview))
                        .with_single_line_ellipsis(),
                    actions,
                ],
            )
            .with_flexible_child(COMPOSER_QUEUED_TEXT_ID)
            .into_content_with_distribution(
                COMPOSER_QUEUED_ROW_ID,
                MainAxisDistribution::SpaceBetween,
            );
            let panel = card_panel(
                COMPOSER_QUEUED_PANEL_ID,
                row,
                Insets::new(6.0, 12.0, 6.0, 12.0),
            );
            replace_stack_children(host, COMPOSER_QUEUED_SLOT_ID, vec![panel]);
        } else {
            replace_stack_children(host, COMPOSER_QUEUED_SLOT_ID, Vec::new());
        }
        if let Some(root) = host
            .get_mut(COMPOSER_ROOT_ID)
            .and_then(|c| c.component_mut::<StackContent>())
        {
            root.set_gap(if has_queued {
                Spacing::Tight.value()
            } else {
                0.0
            });
        }
    }

    fn sync_draft_project_bar(
        &mut self,
        host: &mut ContentHost,
        draft_projects: Option<&DraftProjectBarModel>,
    ) {
        let sig = match draft_projects {
            Some(bar) => {
                let mut s = format!(
                    "show:{}:{}:{}:",
                    bar.active_label, bar.active_path, bar.supports_host_folder_picker
                );
                for opt in &bar.options {
                    s.push_str(&format!(
                        "{}|{}|{}|{}|",
                        opt.endpoint_id, opt.workspace_id, opt.label, opt.selected
                    ));
                }
                if let Some(pid) = &bar.project_id {
                    s.push_str(&format!(";pid:{pid}:"));
                }
                for f in &bar.folder_options {
                    s.push_str(&format!("f:{}|{}|{}|", f.cwd, f.is_primary, f.selected));
                }
                if let Some(pbar) = &bar.session_preset {
                    s.push_str(&format!(
                        ";preset:{}:{}:{:?}:{}:",
                        pbar.active_label,
                        pbar.selected_id.as_deref().unwrap_or(""),
                        pbar.unavailable_or_error,
                        pbar.can_refresh,
                    ));
                    for opt in &pbar.options {
                        s.push_str(&format!("{}|{}|{}|", opt.id, opt.title, opt.selected));
                    }
                }
                s
            }
            None => "hidden".to_owned(),
        };
        if sig == self.last_draft_bar_sig {
            return;
        }
        self.last_draft_bar_sig = sig;

        let Some(bar) = draft_projects else {
            replace_stack_children(host, COMPOSER_DRAFT_PROJECT_SLOT_ID, Vec::new());
            return;
        };

        let mut entries: Vec<MenuEntry> = bar
            .options
            .iter()
            .map(|opt| MenuEntry::Item {
                value: format!("project:{}\x1f{}", opt.endpoint_id, opt.workspace_id),
                label: opt.label.clone(),
                checked: Some(opt.selected),
                disabled: false,
            })
            .collect();
        if !entries.is_empty() {
            entries.push(MenuEntry::Separator);
        }
        entries.push(MenuEntry::Item {
            value: "action:open_local".to_owned(),
            label: self
                .locale
                .text("Open Local Folder…", "打开本地文件夹…")
                .to_owned(),
            checked: None,
            disabled: false,
        });
        if bar.supports_host_folder_picker {
            entries.push(MenuEntry::Item {
                value: "action:open_host".to_owned(),
                label: self
                    .locale
                    .text("Browse Host Folder…", "浏览主机文件夹…")
                    .to_owned(),
                checked: None,
                disabled: false,
            });
        }

        let display_label = if bar.active_label.trim().is_empty() {
            self.locale.text("Choose project", "选择项目")
        } else {
            bar.active_label.trim()
        };
        let accessible_name = format!("{}{display_label}", self.locale.text("Project: ", "项目："));
        let trigger_content = Content::new(
            COMPOSER_DRAFT_PROJECT_TRIGGER_ROW_ID,
            StackContent::horizontal(
                Spacing::Tight.value(),
                vec![
                    plain_icon(COMPOSER_DRAFT_PROJECT_TRIGGER_ICON_ID, "tekes-folder"),
                    Content::new(
                        COMPOSER_DRAFT_PROJECT_TRIGGER_TEXT_ID,
                        TextContent::new(display_label),
                    ),
                    plain_icon(COMPOSER_DRAFT_PROJECT_TRIGGER_CHEVRON_ID, "tekes-expand"),
                ],
            ),
        );
        let mut menu = MenuContent::new(accessible_name.clone(), Vec::<String>::new())
            .with_trigger_content(accessible_name, trigger_content)
            .expect("valid project trigger content");
        let _ = menu.set_entries(entries);
        menu.set_trigger_variant(ButtonVariant::Quiet);
        menu.set_trigger_help(Some(
            self.locale.text("Choose project", "选择项目").to_owned(),
        ));

        let mut row_children = vec![Content::new(COMPOSER_DRAFT_PROJECT_MENU_ID, menu)];
        if bar.folder_options.len() > 1
            && let Some(pid) = &bar.project_id
        {
            let active_ep = bar
                .options
                .iter()
                .find(|o| o.selected)
                .map(|o| o.endpoint_id.as_str())
                .unwrap_or_default();
            let folder_entries: Vec<MenuEntry> = bar
                .folder_options
                .iter()
                .map(|f| {
                    let suffix = if f.is_primary {
                        self.locale.text(" (Default)", "（默认）")
                    } else {
                        ""
                    };
                    MenuEntry::Item {
                        value: format!("folder:{active_ep}\x1f{pid}\x1f{}", f.cwd),
                        label: format!("{}{suffix}", f.label),
                        checked: Some(f.selected),
                        disabled: false,
                    }
                })
                .collect();
            let active_folder = bar
                .folder_options
                .iter()
                .find(|f| f.selected)
                .or_else(|| bar.folder_options.iter().find(|f| f.is_primary))
                .or_else(|| bar.folder_options.first());
            let folder_label = active_folder
                .map(|f| f.label.as_str())
                .unwrap_or_else(|| self.locale.text("Folder", "目录"));
            let folder_ax = format!(
                "{}{folder_label}",
                self.locale.text("Working directory: ", "工作目录：")
            );
            let folder_trigger_content = Content::new(
                COMPOSER_DRAFT_FOLDER_TRIGGER_ROW_ID,
                StackContent::horizontal(
                    Spacing::Tight.value(),
                    vec![
                        plain_icon(COMPOSER_DRAFT_FOLDER_TRIGGER_ICON_ID, "tekes-folder"),
                        Content::new(
                            COMPOSER_DRAFT_FOLDER_TRIGGER_TEXT_ID,
                            TextContent::new(folder_label),
                        ),
                        plain_icon(COMPOSER_DRAFT_FOLDER_TRIGGER_CHEVRON_ID, "tekes-expand"),
                    ],
                ),
            );
            let mut folder_menu = MenuContent::new(folder_ax.clone(), Vec::<String>::new())
                .with_trigger_content(folder_ax, folder_trigger_content)
                .expect("valid folder trigger content");
            let _ = folder_menu.set_entries(folder_entries);
            folder_menu.set_trigger_variant(ButtonVariant::Quiet);
            folder_menu.set_trigger_help(Some(
                self.locale
                    .text(
                        "Choose working directory for this new thread",
                        "选择此新对话的工作目录",
                    )
                    .to_owned(),
            ));
            row_children.push(Content::new(COMPOSER_DRAFT_FOLDER_MENU_ID, folder_menu));
        }
        if let Some(pbar) = &bar.session_preset {
            if !pbar.options.is_empty() {
                let mut preset_entries = vec![MenuEntry::Item {
                    value: "preset:auto".to_owned(),
                    label: self.locale.text("Auto", "自动").to_owned(),
                    checked: Some(pbar.selected_id.is_none()),
                    disabled: false,
                }];
                for opt in &pbar.options {
                    preset_entries.push(MenuEntry::Item {
                        value: format!("preset:id:{}", opt.id),
                        label: opt.title.clone(),
                        checked: Some(opt.selected),
                        disabled: false,
                    });
                }
                if pbar.can_refresh {
                    preset_entries.push(MenuEntry::Separator);
                    preset_entries.push(MenuEntry::Item {
                        value: "action:refresh_presets".to_owned(),
                        label: self.locale.text("Refresh Presets", "刷新预设").to_owned(),
                        checked: None,
                        disabled: false,
                    });
                }
                let preset_label = if pbar.active_label.trim().is_empty() {
                    self.locale.text("Auto", "自动")
                } else {
                    pbar.active_label.trim()
                };
                let preset_accessible_name =
                    format!("{}{preset_label}", self.locale.text("Preset: ", "预设："));
                let preset_trigger_content = Content::new(
                    COMPOSER_DRAFT_PRESET_TRIGGER_ROW_ID,
                    StackContent::horizontal(
                        Spacing::Tight.value(),
                        vec![
                            Content::new(
                                COMPOSER_DRAFT_PRESET_TRIGGER_TEXT_ID,
                                TextContent::new(preset_label),
                            ),
                            plain_icon(COMPOSER_DRAFT_PRESET_TRIGGER_CHEVRON_ID, "tekes-expand"),
                        ],
                    ),
                );
                let mut preset_menu =
                    MenuContent::new(preset_accessible_name.clone(), Vec::<String>::new())
                        .with_trigger_content(preset_accessible_name, preset_trigger_content)
                        .expect("valid preset trigger content");
                let _ = preset_menu.set_entries(preset_entries);
                preset_menu.set_trigger_variant(ButtonVariant::Quiet);
                preset_menu.set_trigger_help(Some(
                    self.locale
                        .text("Choose session preset", "选择对话预设")
                        .to_owned(),
                ));
                row_children.push(Content::new(COMPOSER_DRAFT_PRESET_MENU_ID, preset_menu));
            }
            if let Some(status) = pbar
                .unavailable_or_error
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                row_children.push(Content::new(
                    COMPOSER_DRAFT_PRESET_STATUS_ID,
                    secondary_text(status),
                ));
            }
            if pbar.options.is_empty() && pbar.can_refresh {
                let mut refresh_btn = Button::new(self.locale.text("Refresh Presets", "刷新预设"));
                refresh_btn.set_variant(ButtonVariant::Quiet);
                row_children.push(Content::new(
                    COMPOSER_DRAFT_PRESET_REFRESH_BTN_ID,
                    refresh_btn,
                ));
            }
        }

        let row = StackContent::horizontal(Spacing::Tight.value(), row_children)
            .into_content_with_padding(
                COMPOSER_DRAFT_PROJECT_ROW_ID,
                Insets::new(0.0, 0.0, 6.0, 0.0),
            );
        replace_stack_children(host, COMPOSER_DRAFT_PROJECT_SLOT_ID, vec![row]);
    }

    pub fn sync(
        &mut self,
        host: &mut ContentHost,
        snapshot: &RunSnapshot,
        width_mode: ResponsiveWidthMode,
    ) {
        self.sync_with_draft_projects(host, snapshot, None, width_mode);
    }

    /// Apply a controlled source edit to the mounted editor and its delivered-text
    /// baseline together. Inline completion must do this before the next key,
    /// which can arrive before the next layout pass.
    pub fn sync_editor_source(
        &mut self,
        host: &mut ContentHost,
        snapshot: &RunSnapshot,
        selection: ExternalSelection,
    ) {
        if self.selected.as_ref() != snapshot.selection.as_ref().map(|s| &s.destination) {
            return;
        }
        if let Some(field) = host
            .get_mut(COMPOSER_EDITOR_ID)
            .and_then(|c| c.component_mut::<TextFieldContent>())
            && !field.composing()
            && field.text() != snapshot.draft.text
        {
            let baseline = field.input().external_baseline();
            self.synced_rev = self.synced_rev.saturating_add(1).max(1);
            let result = field.apply_external_value(
                &baseline,
                &DraftRevision {
                    identity: self
                        .selected
                        .as_ref()
                        .map(ComposerDestination::storage_key)
                        .unwrap_or_else(|| "none".to_owned()),
                    version: self.synced_rev,
                    payload: snapshot.draft.text.clone(),
                },
                selection,
                ExternalUndo::Transaction,
            );
            if matches!(result, ExternalValueResult::Applied { .. }) {
                self.committed_text = field.text().to_owned();
            }
        } else if let Some(field) = host
            .get_mut(COMPOSER_EDITOR_ID)
            .and_then(|node| node.component_mut::<MarkdownEditorContent>())
            && !field.is_composing()
            && field.source() != snapshot.draft.text
            && field.source() == self.committed_text
        {
            // A send can clear the draft in the same event batch as its last edit.
            // Acknowledge only the previously delivered source before applying that clear.
            let v = field.version();
            if let Ok(ExternalValueResult::Applied { .. }) = field.apply_external_source(
                &v,
                &self.committed_text,
                v.revision() + 1,
                ExternalSelection::Preserve,
                ExternalUndo::Preserve,
            ) {
                let v = field.version();
                if let Ok(ExternalValueResult::Applied { .. }) = field.apply_external_source(
                    &v,
                    &snapshot.draft.text,
                    v.revision() + 1,
                    selection,
                    ExternalUndo::Transaction,
                ) {
                    self.committed_text = field.source().to_owned();
                }
            }
        }
    }

    pub fn sync_with_draft_projects(
        &mut self,
        host: &mut ContentHost,
        snapshot: &RunSnapshot,
        draft_projects: Option<&DraftProjectBarModel>,
        _width_mode: ResponsiveWidthMode,
    ) {
        self.sync_queued_strip(host, snapshot);

        let destination = snapshot.selection.as_ref().map(|s| s.destination.clone());
        self.sync_draft_project_bar(
            host,
            destination
                .as_ref()
                .filter(|d| matches!(d, ComposerDestination::NewThread { .. }))
                .and(draft_projects),
        );
        let switching = self.selected != destination;
        let formatted = host
            .get(COMPOSER_EDITOR_ID)
            .is_some_and(|node| node.component::<MarkdownEditorContent>().is_some());
        if (switching || formatted != self.format_composer_text) && !Self::composing(host) {
            let materializing_new_thread = match (&self.selected, &destination) {
                (
                    Some(old_dest @ ComposerDestination::NewThread { .. }),
                    Some(ComposerDestination::Run { scope }),
                ) => snapshot.submissions.iter().any(|sub| {
                    sub.destination == *old_dest
                        && sub.resolved_scope.as_ref() == Some(scope)
                        && !matches!(
                            sub.phase,
                            tekes_agent_presentation::SubmissionPhase::Failed
                                | tekes_agent_presentation::SubmissionPhase::Unknown
                        )
                }),
                _ => false,
            };
            self.restore_editor_focus = (!switching || materializing_new_thread)
                && host.focused() == Some(COMPOSER_EDITOR_ID);
            if host.focused() == Some(COMPOSER_EDITOR_ID) {
                host.focus(None, false);
            }
            let old = host
                .remove(COMPOSER_EDITOR_ID)
                .expect("mounted composer editor");
            let next_key = destination
                .as_ref()
                .map(ComposerDestination::storage_key)
                .unwrap_or_else(|| "none".to_owned());
            let cached = if switching {
                if let Some(old_dest) = &self.selected {
                    self.editors.insert(old_dest.storage_key(), old);
                }
                self.editors.remove(&next_key)
            } else {
                Some(old)
            };
            let next_editor = match cached {
                Some(node)
                    if node.component::<MarkdownEditorContent>().is_some()
                        == self.format_composer_text =>
                {
                    node
                }
                other => {
                    let selection = other
                        .as_ref()
                        .and_then(|node| {
                            node.component::<MarkdownEditorContent>()
                                .map(MarkdownEditorContent::source_selection)
                                .or_else(|| {
                                    node.component::<TextFieldContent>()
                                        .map(|f| (f.input().anchor(), f.input().caret()))
                                })
                        })
                        .unwrap_or_default();
                    self.make_editor(
                        self.format_composer_text,
                        &next_key,
                        &snapshot.draft.text,
                        selection,
                    )
                }
            };
            host.insert(COMPOSER_INPUT_ROW_ID, next_editor)
                .expect("mounted composer input row");
            host.reorder(
                COMPOSER_INPUT_ROW_ID,
                &[
                    COMPOSER_EDITOR_ID,
                    COMPOSER_ATTACH_BTN_ID,
                    COMPOSER_SEND_BTN_ID,
                ],
            )
            .expect("composer input row has editor, attach and send controls");
            self.selected = destination.clone();
            self.committed_text = Self::editor_source(host).unwrap_or_default().to_owned();
        }

        self.sync_editor_source(host, snapshot, ExternalSelection::Preserve);

        self.sync_chips(host, snapshot);

        let composing_now = Self::composing(host);
        let can_cancel = snapshot.run.as_ref().is_some_and(|r| r.can_cancel);
        let can_send = self.can_send_now(host, snapshot, composing_now);
        let stop_changed = self.showing_stop != Some(can_cancel);
        if let Some(send) = host
            .get_mut(COMPOSER_SEND_BTN_ID)
            .and_then(|c| c.component_mut::<Button>())
        {
            if can_cancel {
                if stop_changed {
                    let label = self.locale.text("Stop", "停止");
                    send.set_variant(ButtonVariant::DestructiveSolid);
                    send.set_contents(plain_icon(COMPOSER_SEND_ICON_ID, "tekes-stop"));
                    send.set_accessible_name(Some(label.to_owned()));
                    send.set_help(Some(label.to_owned()));
                }
                send.set_disabled(false);
            } else {
                if stop_changed {
                    let label = self.locale.text("Send", "发送");
                    send.set_variant(ButtonVariant::Primary);
                    send.set_contents(plain_icon(COMPOSER_SEND_ICON_ID, "tekes-send"));
                    send.set_accessible_name(Some(label.to_owned()));
                    send.set_help(Some(label.to_owned()));
                }
                send.set_disabled(!can_send);
            }
        }
        self.showing_stop = Some(can_cancel);
    }

    fn can_send_now(&self, host: &ContentHost, snapshot: &RunSnapshot, composing: bool) -> bool {
        let effective_text = Self::editor_source(host).unwrap_or(snapshot.draft.text.as_str());
        let has_content = draft_has_submittable_content(
            effective_text,
            &snapshot.draft.artifacts,
            &snapshot.draft.annotations,
        );
        let uploading = self
            .attachment_statuses
            .values()
            .any(|s| !matches!(s, AttachmentStatus::UploadFailed(_)));
        snapshot.can_submit && has_content && !composing && !uploading
    }

    pub fn set_attachment_statuses(
        &mut self,
        host: &mut ContentHost,
        files: bool,
        statuses: BTreeMap<String, AttachmentStatus>,
    ) {
        if self.attachment_statuses != statuses {
            self.attachment_statuses = statuses;
            self.chips_sig.push('!');
        }
        if files
            && let Some(button) = host
                .get_mut(COMPOSER_ATTACH_BTN_ID)
                .and_then(|c| c.component_mut::<Button>())
        {
            button.set_accessible_name(Some(
                self.locale.text("Attach files", "添加附件").to_owned(),
            ));
        }
    }

    pub fn attachment_retries(
        &self,
        host: &ContentHost,
        records: &[ContentActionRecord],
    ) -> Vec<&str> {
        records
            .iter()
            .filter(|r| {
                matches!(r.action.kind, ContentActionKind::Activate)
                    && host
                        .get(r.action.target)
                        .is_some_and(|c| c.mount_identity() == r.mount)
            })
            .filter_map(|r| {
                self.attachment_retries
                    .get(&r.action.target)
                    .map(String::as_str)
            })
            .collect()
    }

    fn sync_chips(&mut self, host: &mut ContentHost, snapshot: &RunSnapshot) {
        let mut sig = String::new();
        for art in &snapshot.draft.artifacts {
            sig.push_str("a:");
            sig.push_str(art.id());
            sig.push(';');
        }
        for ann in &snapshot.draft.annotations {
            sig.push_str("q:");
            sig.push_str(&ann.id);
            sig.push(';');
        }
        if sig == self.chips_sig {
            return;
        }
        self.chips_sig = sig;
        self.chip_targets.clear();
        self.attachment_retries.clear();

        let mut next_id = COMPOSER_CHIP_BASE;
        let mut children = Vec::new();
        let has_attachments = snapshot
            .draft
            .artifacts
            .iter()
            .any(|a| matches!(a, ComposerArtifact::Attachment { .. }));
        let mut retry_send = false;
        for art in &snapshot.draft.artifacts {
            let mut row = Vec::new();
            let status = self.attachment_statuses.get(art.id());
            let (icon_name, label) = match art {
                ComposerArtifact::Reference { path: Some(p), .. } => (
                    "tekes-file-generic",
                    format!("{} ×", p.rsplit('/').next().unwrap_or(p)),
                ),
                ComposerArtifact::Attachment { name, facts, .. } => {
                    let visible = if name.chars().count() > 27 {
                        format!("{}…", name.chars().take(25).collect::<String>())
                    } else {
                        name.clone()
                    };
                    let media_type = facts
                        .as_ref()
                        .and_then(|facts| facts.media_type.as_deref())
                        .unwrap_or("");
                    let lower_name = name.to_ascii_lowercase();
                    let icon = if media_type.starts_with("image/")
                        || lower_name.ends_with(".png")
                        || lower_name.ends_with(".jpg")
                        || lower_name.ends_with(".jpeg")
                        || lower_name.ends_with(".gif")
                        || lower_name.ends_with(".webp")
                    {
                        "tekes-image"
                    } else {
                        "tekes-attach"
                    };
                    let text = match status {
                        Some(AttachmentStatus::Preparing) => format!(
                            "{visible} · {} ×",
                            self.locale.text("Preparing…", "准备中…")
                        ),
                        Some(_) => format!("{visible} · {} ×", self.locale.text("Failed", "失败")),
                        None => format!("{visible} ×"),
                    };
                    (icon, text)
                }
                ComposerArtifact::Command { name, .. } => ("tekes-commands", format!("/{name} ×")),
                ComposerArtifact::Skill { name, .. } => ("tekes-plugin", format!("{name} ×")),
                ComposerArtifact::Reference { id, .. } => ("tekes-file-generic", format!("{id} ×")),
            };
            let id = ComponentId(next_id);
            next_id += 1;
            self.chip_targets
                .insert(id, ChipTarget::Artifact(art.id().to_owned()));
            let mut btn =
                Button::icon_label(icon_name, label.clone()).unwrap_or_else(|_| Button::new(label));
            btn.set_variant(ButtonVariant::Secondary);
            if let ComposerArtifact::Attachment { name, .. } = art {
                btn.set_accessible_name(Some(format!(
                    "{} {name}",
                    self.locale.text("Remove", "移除")
                )));
            }
            if !has_attachments {
                children.push(Content::new(id, btn));
                continue;
            }
            row.push(Content::new(id, btn));
            let mut message = None;
            match status {
                Some(AttachmentStatus::Failed {
                    message: err,
                    retryable,
                }) => {
                    message = Some(err);
                    if *retryable {
                        let retry = ComponentId(next_id);
                        next_id += 1;
                        self.attachment_retries.insert(retry, art.id().to_owned());
                        let mut retry_btn = Button::new(self.locale.text("Retry", "重试"));
                        retry_btn.set_variant(ButtonVariant::Secondary);
                        row.push(Content::new(retry, retry_btn));
                    }
                }
                Some(AttachmentStatus::UploadFailed(err)) if !retry_send => {
                    retry_send = true;
                    message = Some(err);
                    let retry = ComponentId(next_id);
                    next_id += 1;
                    self.chip_targets.insert(retry, ChipTarget::RetrySend);
                    let mut retry_btn = Button::new(self.locale.text("Retry send", "重新发送"));
                    retry_btn.set_variant(ButtonVariant::Secondary);
                    row.push(Content::new(retry, retry_btn));
                }
                _ => {}
            }
            children.push(Content::new(
                ComponentId(next_id),
                StackContent::horizontal(Spacing::Tight.value(), row),
            ));
            next_id += 1;
            if let Some(err) = message {
                children.push(Content::new(
                    ComponentId(next_id),
                    secondary_text(err.clone()),
                ));
                next_id += 1;
            }
        }

        for ann in &snapshot.draft.annotations {
            let tag = if let Some(ref_val) = &ann.artifact_reference {
                let name = ref_val
                    .artifact_id
                    .rsplit('/')
                    .next()
                    .unwrap_or(&ref_val.artifact_id);
                format!("{name}@{} ×", ref_val.revision)
            } else {
                format!("{} ×", ann.source)
            };
            let id = ComponentId(next_id);
            next_id += 1;
            self.chip_targets
                .insert(id, ChipTarget::Annotation(ann.id.clone()));
            let mut btn =
                Button::icon_label("tekes-quote", tag.clone()).unwrap_or_else(|_| Button::new(tag));
            btn.set_variant(ButtonVariant::Secondary);
            children.push(Content::new(id, btn));
        }

        // Long multi-file batches must not push the editor and send controls off screen.
        if has_attachments && children.len() > 3 {
            let body = Content::new(
                ComponentId(next_id),
                StackContent::vertical(Spacing::Tight.value(), children),
            );
            children = vec![Content::new(
                ComponentId(next_id + 1),
                ScrollContent::new(ScrollArea::default(), body)
                    .with_viewport_height(Some(112.0))
                    .scrollbar(true),
            )];
        }
        if let Some(chips) = host
            .get_mut(COMPOSER_CHIPS_ROW_ID)
            .and_then(|c| c.component_mut::<StackContent>())
        {
            chips.set_axis(if has_attachments {
                Axis::Vertical
            } else {
                Axis::Horizontal
            });
        }
        let has_chips = !children.is_empty();
        replace_stack_children(host, COMPOSER_CHIPS_ROW_ID, children);
        if let Some(card_stack) = host
            .get_mut(COMPOSER_CARD_STACK_ID)
            .and_then(|c| c.component_mut::<StackContent>())
        {
            card_stack.set_gap(if has_chips {
                Spacing::Tight.value()
            } else {
                0.0
            });
        }
    }

    pub fn handle_actions(
        &mut self,
        host: &ContentHost,
        snapshot: &RunSnapshot,
        records: &[ContentActionRecord],
    ) -> Vec<ComposerIntent> {
        let mut out = Vec::new();
        let composing = Self::composing(host);
        if !composing
            && let Some(text) = Self::editor_source(host)
            && text != self.committed_text
        {
            self.committed_text = text.to_owned();
            if let Some(dest) = &self.selected {
                out.push(ComposerIntent::EditText {
                    destination: dest.clone(),
                    text: self.committed_text.clone(),
                });
            }
        }

        let can_cancel = snapshot.run.as_ref().is_some_and(|r| r.can_cancel);
        let can_send = self.can_send_now(host, snapshot, composing);
        let cancel_epoch = snapshot
            .run
            .as_ref()
            .map(|r| r.connection_epoch)
            .unwrap_or(0);

        for record in records {
            if let Some(ContentActionPayload::MenuSelection(sel)) = &record.payload
                && record.action.target == COMPOSER_DRAFT_PROJECT_MENU_ID
            {
                if let Some(value) = sel.value_path().and_then(|p| p.last()) {
                    if let Some(rest) = value.strip_prefix("project:")
                        && let Some((endpoint_id, workspace_id)) = rest.split_once('\x1f')
                    {
                        out.push(ComposerIntent::SelectDraftProject {
                            endpoint_id: endpoint_id.to_owned(),
                            workspace_id: workspace_id.to_owned(),
                        });
                    } else if value == "action:open_local" {
                        out.push(ComposerIntent::OpenLocalProjectForDraft);
                    } else if value == "action:open_host" {
                        out.push(ComposerIntent::OpenHostFolderForDraft);
                    }
                }
                continue;
            }
            if let Some(ContentActionPayload::MenuSelection(sel)) = &record.payload
                && record.action.target == COMPOSER_DRAFT_FOLDER_MENU_ID
            {
                if let Some(value) = sel.value_path().and_then(|p| p.last())
                    && let Some(rest) = value.strip_prefix("folder:")
                {
                    let mut parts = rest.splitn(3, '\x1f');
                    if let (Some(endpoint_id), Some(project_id), Some(cwd)) =
                        (parts.next(), parts.next(), parts.next())
                    {
                        out.push(ComposerIntent::SelectDraftFolder {
                            endpoint_id: endpoint_id.to_owned(),
                            project_id: project_id.to_owned(),
                            cwd: cwd.to_owned(),
                        });
                    }
                }
                continue;
            }
            if let Some(ContentActionPayload::MenuSelection(sel)) = &record.payload
                && record.action.target == COMPOSER_DRAFT_PRESET_MENU_ID
            {
                if let Some(value) = sel.value_path().and_then(|p| p.last()) {
                    if value == "preset:auto" {
                        out.push(ComposerIntent::SelectDraftSessionPreset { preset_id: None });
                    } else if let Some(id) = value.strip_prefix("preset:id:") {
                        out.push(ComposerIntent::SelectDraftSessionPreset {
                            preset_id: Some(id.to_owned()),
                        });
                    } else if value == "action:refresh_presets" {
                        out.push(ComposerIntent::RefreshSessionPresets);
                    }
                }
                continue;
            }
            if record.action.target == COMPOSER_DRAFT_PRESET_REFRESH_BTN_ID
                && matches!(record.action.kind, ContentActionKind::Activate)
            {
                out.push(ComposerIntent::RefreshSessionPresets);
                continue;
            }
            if let Some(chip) = self.chip_targets.get(&record.action.target)
                && host
                    .get(record.action.target)
                    .is_some_and(|node| node.mount_identity() == record.mount)
                && matches!(record.action.kind, ContentActionKind::Activate)
                && let Some(dest) = &self.selected
            {
                match chip {
                    ChipTarget::RetrySend => {
                        if can_send && !can_cancel {
                            out.push(ComposerIntent::Send {
                                destination: dest.clone(),
                            });
                        }
                    }
                    ChipTarget::Artifact(id) => out.push(ComposerIntent::RemoveArtifact {
                        destination: dest.clone(),
                        artifact_id: id.clone(),
                    }),
                    ChipTarget::Annotation(id) => out.push(ComposerIntent::RemoveAnnotation {
                        destination: dest.clone(),
                        annotation_id: id.clone(),
                    }),
                }
                continue;
            }
            match record.action.target {
                id if id == COMPOSER_EDITOR_ID
                    && matches!(record.action.kind, ContentActionKind::Submit)
                    && can_send =>
                {
                    if let Some(dest) = &self.selected {
                        out.push(ComposerIntent::Send {
                            destination: dest.clone(),
                        });
                    }
                }
                id if id == COMPOSER_SEND_BTN_ID
                    && matches!(record.action.kind, ContentActionKind::Activate) =>
                {
                    if can_cancel {
                        if let Some(ComposerDestination::Run { scope }) =
                            snapshot.selection.as_ref().map(|s| &s.destination)
                        {
                            out.push(ComposerIntent::Cancel {
                                scope: scope.clone(),
                                connection_epoch: cancel_epoch,
                            });
                        }
                    } else if can_send && let Some(dest) = &self.selected {
                        out.push(ComposerIntent::Send {
                            destination: dest.clone(),
                        });
                    }
                }
                id if id == COMPOSER_CANCEL_BTN_ID
                    && matches!(record.action.kind, ContentActionKind::Activate) =>
                {
                    if let Some(ComposerDestination::Run { scope }) =
                        snapshot.selection.as_ref().map(|s| &s.destination)
                    {
                        out.push(ComposerIntent::Cancel {
                            scope: scope.clone(),
                            connection_epoch: cancel_epoch,
                        });
                    }
                }
                id if id == COMPOSER_QUEUED_REMOVE_BTN_ID
                    && matches!(record.action.kind, ContentActionKind::Activate) =>
                {
                    if let Some(item) = &self.active_queued {
                        out.push(ComposerIntent::RemoveQueued {
                            item_id: item.id.clone(),
                            session_id: item.session_id.clone(),
                            epoch: item.epoch,
                        });
                    }
                }
                id if id == COMPOSER_ATTACH_BTN_ID
                    && matches!(record.action.kind, ContentActionKind::Activate) =>
                {
                    if let Some(dest) = &self.selected {
                        out.push(ComposerIntent::PickFileReference {
                            destination: dest.clone(),
                        });
                    }
                }
                _ => {}
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AgentLocale;
    use crate::test_support::{base_snapshot, render_host};
    use tekes_agent_presentation::{
        AttachmentFacts, ConnectionPhase, ConnectionPresentation, RunPhase, RunPresentation,
    };

    #[test]
    fn composer_card_insets_trailing_send_order_icons_and_focus_delegation() {
        let mut surface = ComposerSurface::new();
        let mut host = ContentHost::with_actions(surface.content()).expect("composer host");
        let snapshot = base_snapshot();

        surface.sync(&mut host, &snapshot, ResponsiveWidthMode::Expanded);
        let (_, text) = render_host(&mut host, 920.0, 320.0);

        let card_bounds = host
            .get(COMPOSER_CARD_ID)
            .expect("composer card mounted")
            .frame();
        let stack_bounds = host
            .get(COMPOSER_CARD_STACK_ID)
            .expect("composer card stack mounted")
            .frame();
        assert!((stack_bounds.min_x() - card_bounds.min_x() - 12.0).abs() < 0.5);
        assert!((card_bounds.max_x() - stack_bounds.max_x() - 12.0).abs() < 0.5);
        assert!((stack_bounds.min_y() - card_bounds.min_y() - 8.0).abs() < 0.5);
        assert!((card_bounds.max_y() - stack_bounds.max_y() - 8.0).abs() < 0.5);

        let input_row = host
            .get(COMPOSER_INPUT_ROW_ID)
            .and_then(|c| c.component::<ComposerInputRow>())
            .expect("input row");
        let child_ids: Vec<ComponentId> = input_row.children().iter().map(|c| c.id()).collect();
        assert_eq!(
            child_ids,
            vec![
                COMPOSER_EDITOR_ID,
                COMPOSER_ATTACH_BTN_ID,
                COMPOSER_SEND_BTN_ID
            ]
        );

        let attach_btn = host
            .get(COMPOSER_ATTACH_BTN_ID)
            .and_then(|c| c.component::<Button>())
            .expect("attach button");
        assert_eq!(attach_btn.variant(), ButtonVariant::Secondary);

        let send_btn = host
            .get(COMPOSER_SEND_BTN_ID)
            .and_then(|c| c.component::<Button>())
            .expect("send button");
        assert_eq!(send_btn.variant(), ButtonVariant::Primary);

        assert!(text.drawn_icons.iter().any(|name| name == "tekes-new"));
        assert!(text.drawn_icons.iter().any(|name| name == "tekes-send"));

        let editor = host
            .get(COMPOSER_EDITOR_ID)
            .and_then(|c| c.component::<TextFieldContent>())
            .expect("composer editor");
        assert!(editor.delegates_focus_ring());

        let mut running_snapshot = snapshot.clone();
        running_snapshot.run = Some(RunPresentation {
            scope: RunScope::main("local", "sess-1"),
            connection_epoch: 1,
            phase: RunPhase::Running,
            connection: ConnectionPresentation {
                phase: ConnectionPhase::Connected,
                can_submit: true,
                history_is_stale: false,
                message: None,
                read_only_reason: None,
            },
            can_submit: true,
            can_cancel: true,
            can_update_queue: false,
            actionables: Vec::new(),
            queue: Vec::new(),
            jobs: Vec::new(),
            error: None,
            read_only_reason: None,
        });
        surface.sync(&mut host, &running_snapshot, ResponsiveWidthMode::Expanded);
        let stop_btn = host
            .get(COMPOSER_SEND_BTN_ID)
            .and_then(|c| c.component::<Button>())
            .expect("stop button");
        assert_eq!(stop_btn.variant(), ButtonVariant::DestructiveSolid);
        let (_, running_text) = render_host(&mut host, 920.0, 320.0);
        assert!(
            running_text
                .drawn_icons
                .iter()
                .any(|name| name == "tekes-stop")
        );

        surface.sync(&mut host, &snapshot, ResponsiveWidthMode::Expanded);
        let resumed_send_btn = host
            .get(COMPOSER_SEND_BTN_ID)
            .and_then(|c| c.component::<Button>())
            .expect("resumed send button");
        assert_eq!(resumed_send_btn.variant(), ButtonVariant::Primary);
    }

    #[test]
    fn composer_attachment_chips_are_compact_left_aligned_icon_pills() {
        let mut surface = ComposerSurface::new();
        let mut host = ContentHost::with_actions(surface.content()).expect("composer host");
        let mut snapshot = base_snapshot();
        snapshot.draft.artifacts.push(ComposerArtifact::Attachment {
            id: "att-1".to_owned(),
            name: "screenshot.png".to_owned(),
            content: Default::default(),
            facts: Some(AttachmentFacts {
                byte_count: 1024,
                attachment_id: Some("file-1".to_owned()),
                media_type: Some("image/png".to_owned()),
            }),
        });

        surface.sync(&mut host, &snapshot, ResponsiveWidthMode::Expanded);
        let (_, text) = render_host(&mut host, 920.0, 320.0);

        let card_bounds = host.get(COMPOSER_CARD_ID).expect("card mounted").frame();
        let strip = host
            .get(COMPOSER_CHIPS_ROW_ID)
            .and_then(|c| c.component::<StackContent>())
            .expect("chips strip");
        assert_eq!(strip.children().len(), 1);
        let row_id = strip.children()[0].id();
        let row = host
            .get(row_id)
            .and_then(|c| c.component::<StackContent>())
            .expect("chip row");
        let chip_id = row.children()[0].id();
        let chip_btn = host
            .get(chip_id)
            .and_then(|c| c.component::<Button>())
            .expect("chip button");
        assert_eq!(chip_btn.variant(), ButtonVariant::Secondary);

        let chip_bounds = host.get(chip_id).expect("chip mounted").frame();
        assert!(
            chip_bounds.size.width < card_bounds.size.width * 0.5,
            "chip width {} should remain compact inside card {}",
            chip_bounds.size.width,
            card_bounds.size.width
        );
        assert!(text.drawn_icons.iter().any(|name| name == "tekes-image"));
    }

    #[test]
    fn composer_brand_name_is_configurable_and_defaults_neutral() {
        let mut surface = ComposerSurface::new();
        assert_eq!(surface.brand_name(), None);
        let mut host = ContentHost::with_actions(surface.content()).expect("composer host");
        let snapshot = base_snapshot();

        surface.sync(&mut host, &snapshot, ResponsiveWidthMode::Expanded);
        let (_, en_text) = render_host(&mut host, 920.0, 320.0);
        assert!(
            en_text.shaped_texts.iter().any(|t| t == "Ask anything…"),
            "expected neutral En placeholder, got {:?}",
            en_text.shaped_texts
        );
        assert!(
            en_text.shaped_texts.iter().all(|t| !t.contains("Tekes")),
            "default En composer must not hardcode Tekes"
        );

        let mut zh_surface = ComposerSurface::localized(AgentLocale::ZhHans);
        let mut zh_host =
            ContentHost::with_actions(zh_surface.content()).expect("zh composer host");
        zh_surface.sync(&mut zh_host, &snapshot, ResponsiveWidthMode::Expanded);
        let (_, zh_text) = render_host(&mut zh_host, 920.0, 320.0);
        assert!(zh_text.shaped_texts.iter().any(|t| t == "输入你想做什么…"));
        assert!(zh_text.shaped_texts.iter().all(|t| !t.contains("Tekes")));

        let mut branded = ComposerSurface::new().with_brand_name("Acme");
        assert_eq!(branded.brand_name(), Some("Acme"));
        let mut branded_host = ContentHost::with_actions(branded.content()).expect("branded host");
        branded.sync(&mut branded_host, &snapshot, ResponsiveWidthMode::Expanded);
        let (_, branded_en) = render_host(&mut branded_host, 920.0, 320.0);
        assert!(branded_en.shaped_texts.iter().any(|t| t == "Ask Acme…"));

        let mut branded_zh_surface =
            ComposerSurface::localized(AgentLocale::ZhHans).with_brand_name("Acme");
        let mut branded_zh_host =
            ContentHost::with_actions(branded_zh_surface.content()).expect("branded zh host");
        branded_zh_surface.sync(
            &mut branded_zh_host,
            &snapshot,
            ResponsiveWidthMode::Expanded,
        );
        let (_, branded_zh) = render_host(&mut branded_zh_host, 920.0, 320.0);
        assert!(
            branded_zh
                .shaped_texts
                .iter()
                .any(|t| t == "告诉 Acme 你想做什么…")
        );
    }

    #[test]
    fn draft_project_and_preset_chips_are_quiet_icon_chips_without_duplicate_prefixes() {
        let mut surface = ComposerSurface::new();
        let mut host = ContentHost::with_actions(surface.content()).expect("composer host");
        let snapshot = base_snapshot();
        let draft_bar = DraftProjectBarModel {
            active_label: "default-project".to_owned(),
            active_path: "/tmp/default-project".to_owned(),
            project_id: None,
            folder_options: Vec::new(),
            options: vec![DraftProjectOption {
                endpoint_id: "local".to_owned(),
                workspace_id: "ws-1".to_owned(),
                label: "default-project".to_owned(),
                path: "/tmp/default-project".to_owned(),
                is_remote: false,
                selected: true,
            }],
            supports_host_folder_picker: false,
            session_preset: Some(DraftSessionPresetBarModel {
                active_label: "Auto".to_owned(),
                selected_id: None,
                options: vec![DraftSessionPresetOption {
                    id: "coding".to_owned(),
                    title: "Coding".to_owned(),
                    description: None,
                    selected: false,
                }],
                unavailable_or_error: None,
                can_refresh: false,
            }),
        };

        surface.sync_with_draft_projects(
            &mut host,
            &snapshot,
            Some(&draft_bar),
            ResponsiveWidthMode::Expanded,
        );
        let (_, rendered) = render_host(&mut host, 920.0, 320.0);

        assert!(host.get(COMPOSER_DRAFT_PROJECT_LABEL_ID).is_none());
        assert!(host.get(COMPOSER_DRAFT_PRESET_LABEL_ID).is_none());

        let project_menu = host
            .get(COMPOSER_DRAFT_PROJECT_MENU_ID)
            .and_then(|n| n.component::<MenuContent>())
            .expect("project menu");
        assert_eq!(project_menu.trigger().variant(), ButtonVariant::Quiet);
        assert!(project_menu.trigger().label().contains("default-project"));

        let preset_menu = host
            .get(COMPOSER_DRAFT_PRESET_MENU_ID)
            .and_then(|n| n.component::<MenuContent>())
            .expect("preset menu");
        assert_eq!(preset_menu.trigger().variant(), ButtonVariant::Quiet);

        let preset_text = host
            .get(COMPOSER_DRAFT_PRESET_TRIGGER_TEXT_ID)
            .and_then(|n| n.component::<TextContent>())
            .expect("preset text");
        assert_eq!(preset_text.text(), "Auto");
        assert!(!preset_text.text().contains("Preset:"));

        assert!(rendered.drawn_icons.iter().any(|i| i == "tekes-folder"));
        assert!(rendered.drawn_icons.iter().any(|i| i == "tekes-expand"));

        let project_frame = host.get(COMPOSER_DRAFT_PROJECT_MENU_ID).unwrap().frame();
        let card_frame = host.get(COMPOSER_CARD_ID).unwrap().frame();
        assert!(
            card_frame.min_y() - project_frame.max_y() >= 4.0,
            "draft project chip must keep breathing room above composer card (project_bottom={}, card_top={})",
            project_frame.max_y(),
            card_frame.min_y()
        );
    }

    #[test]
    fn idle_queued_strip_suppressed_for_active_submit_while_busy_queue_preserved() {
        let mut surface = ComposerSurface::new();
        let mut host = ContentHost::with_actions(surface.content()).expect("composer host");
        let scope = tekes_agent_presentation::RunScope {
            endpoint_id: "local".to_owned(),
            session_id: "s1".to_owned(),
            thread_id: "s1".to_owned(),
        };
        let mut snapshot = base_snapshot();
        snapshot.selection = Some(tekes_agent_presentation::SelectionToken {
            destination: ComposerDestination::run(scope.clone()),
            generation: 1,
        });
        snapshot
            .submissions
            .push(tekes_agent_presentation::SubmissionState {
                id: "sub-idle".to_owned(),
                destination: ComposerDestination::run(scope.clone()),
                resolved_scope: Some(scope.clone()),
                phase: tekes_agent_presentation::SubmissionPhase::Dispatched,
                operation: "prompt".to_owned(),
                message: None,
                reconciled: true,
            });
        snapshot.run = Some(RunPresentation {
            scope: scope.clone(),
            connection_epoch: 1,
            phase: RunPhase::Idle,
            connection: ConnectionPresentation {
                phase: ConnectionPhase::Connected,
                can_submit: true,
                history_is_stale: false,
                read_only_reason: None,
                message: None,
            },
            can_submit: true,
            can_cancel: false,
            can_update_queue: false,
            actionables: Vec::new(),
            queue: vec![serde_json::json!({
                "id": "q-1",
                "rpcId": "sub-idle",
                "text": "transient idle submit"
            })],
            jobs: Vec::new(),
            error: None,
            read_only_reason: None,
        });

        surface.sync(&mut host, &snapshot, ResponsiveWidthMode::Expanded);
        assert!(
            host.get(COMPOSER_QUEUED_PANEL_ID).is_none(),
            "idle submit rpc in run.queue must not flash queued strip"
        );

        // When busy (`RunPhase::Running`), the queued strip must remain visible.
        if let Some(run) = snapshot.run.as_mut() {
            run.phase = RunPhase::Running;
            run.can_cancel = true;
        }
        surface.sync(&mut host, &snapshot, ResponsiveWidthMode::Expanded);
        assert!(
            host.get(COMPOSER_QUEUED_PANEL_ID).is_some(),
            "busy-time queue item must render queued strip"
        );
    }

    #[test]
    fn focus_restored_only_on_actual_new_thread_materialization_not_existing_session_switch() {
        let mut surface = ComposerSurface::new();
        let mut host = ContentHost::with_actions(surface.content()).expect("composer host");
        let new_dest = ComposerDestination::NewThread {
            endpoint_id: "local".to_owned(),
            workspace_id: "ws-a".to_owned(),
        };
        let mut new_snap = base_snapshot();
        new_snap.selection = Some(tekes_agent_presentation::SelectionToken {
            destination: new_dest.clone(),
            generation: 1,
        });
        surface.sync(&mut host, &new_snap, ResponsiveWidthMode::Expanded);
        render_host(&mut host, 920.0, 320.0);
        assert!(host.focus(Some(COMPOSER_EDITOR_ID), true));

        // Switching to an unrelated existing session on the same endpoint must NOT claim materialization.
        let existing_scope = tekes_agent_presentation::RunScope {
            endpoint_id: "local".to_owned(),
            session_id: "existing-session".to_owned(),
            thread_id: "existing-session".to_owned(),
        };
        let mut existing_snap = base_snapshot();
        existing_snap.selection = Some(tekes_agent_presentation::SelectionToken {
            destination: ComposerDestination::run(existing_scope),
            generation: 2,
        });
        surface.sync(&mut host, &existing_snap, ResponsiveWidthMode::Expanded);
        assert!(
            !surface.needs_focus_after_layout(),
            "switching to an existing session on the same endpoint must not restore focus as materialization"
        );

        // Return to NewThread, focus editor, then switch via an active materialized submission.
        surface.sync(&mut host, &new_snap, ResponsiveWidthMode::Expanded);
        render_host(&mut host, 920.0, 320.0);
        assert!(host.focus(Some(COMPOSER_EDITOR_ID), true));
        let materialized_scope = tekes_agent_presentation::RunScope {
            endpoint_id: "local".to_owned(),
            session_id: "new-session".to_owned(),
            thread_id: "new-session".to_owned(),
        };
        let mut mat_snap = base_snapshot();
        mat_snap.selection = Some(tekes_agent_presentation::SelectionToken {
            destination: ComposerDestination::run(materialized_scope.clone()),
            generation: 3,
        });
        mat_snap
            .submissions
            .push(tekes_agent_presentation::SubmissionState {
                id: "sub-mat".to_owned(),
                destination: new_dest,
                resolved_scope: Some(materialized_scope),
                phase: tekes_agent_presentation::SubmissionPhase::Dispatched,
                operation: "prompt".to_owned(),
                message: None,
                reconciled: false,
            });
        surface.sync(&mut host, &mat_snap, ResponsiveWidthMode::Expanded);
        assert!(
            surface.needs_focus_after_layout(),
            "actual NewThread -> Run materialization must preserve editor focus"
        );
    }

    fn send_disabled(host: &ContentHost) -> bool {
        host.get(COMPOSER_SEND_BTN_ID)
            .and_then(|n| n.component::<Button>())
            .expect("send button")
            .is_disabled()
    }

    fn activate_record(
        target: ComponentId,
        kind: ContentActionKind,
        mount: u64,
    ) -> ContentActionRecord {
        ContentActionRecord {
            action: tekes_ui_controls::composition::ContentAction {
                target,
                kind,
                source: tekes_ui_controls::composition::ContentActionSource::Pointer,
            },
            mount,
            payload: None,
        }
    }

    #[test]
    fn issue_184_empty_whitespace_ime_guard_and_non_text_content_parity() {
        let mut surface = ComposerSurface::new();
        let mut host = ContentHost::with_actions(surface.content()).expect("composer host");
        let base = base_snapshot();

        // 1. Empty draft disables Send and blocks both Enter (Submit) and Click (Activate).
        surface.sync(&mut host, &base, ResponsiveWidthMode::Expanded);
        assert!(send_disabled(&host));
        let send_mount = host.get(COMPOSER_SEND_BTN_ID).unwrap().mount_identity();
        let editor_mount = host.get(COMPOSER_EDITOR_ID).unwrap().mount_identity();
        assert!(
            surface
                .handle_actions(
                    &host,
                    &base,
                    &[
                        activate_record(
                            COMPOSER_EDITOR_ID,
                            ContentActionKind::Submit,
                            editor_mount
                        ),
                        activate_record(
                            COMPOSER_SEND_BTN_ID,
                            ContentActionKind::Activate,
                            send_mount
                        ),
                    ],
                )
                .is_empty()
        );

        // 2. Whitespace-only disables Send and blocks Submit/Click.
        let mut ws = base.clone();
        ws.draft.text = "   \t\n ".into();
        surface.sync(&mut host, &ws, ResponsiveWidthMode::Expanded);
        assert!(send_disabled(&host));
        assert!(
            surface
                .handle_actions(
                    &host,
                    &ws,
                    &[activate_record(
                        COMPOSER_SEND_BTN_ID,
                        ContentActionKind::Activate,
                        host.get(COMPOSER_SEND_BTN_ID).unwrap().mount_identity(),
                    )],
                )
                .is_empty()
        );

        // 3. First non-whitespace char enables Send and allows Enter/Click; deleting disables again.
        let mut typed = base.clone();
        typed.draft.text = "a".into();
        surface.sync(&mut host, &typed, ResponsiveWidthMode::Expanded);
        assert!(!send_disabled(&host));
        let intents = surface.handle_actions(
            &host,
            &typed,
            &[activate_record(
                COMPOSER_EDITOR_ID,
                ContentActionKind::Submit,
                host.get(COMPOSER_EDITOR_ID).unwrap().mount_identity(),
            )],
        );
        assert!(
            intents
                .iter()
                .any(|i| matches!(i, ComposerIntent::Send { .. }))
        );

        // 4. Switching from populated session to empty NewThread draft immediately disables Send.
        let mut empty_new = base.clone();
        empty_new.selection = Some(tekes_agent_presentation::SelectionToken {
            destination: ComposerDestination::NewThread {
                endpoint_id: "local".into(),
                workspace_id: "ws-1".into(),
            },
            generation: 9,
        });
        empty_new.draft.text.clear();
        surface.sync(&mut host, &empty_new, ResponsiveWidthMode::Expanded);
        assert!(send_disabled(&host));

        // 5. Pure attachment, reference, skill, command, and annotation keep Send enabled with empty text.
        for artifact in [
            ComposerArtifact::Attachment {
                id: "att-1".into(),
                name: "file.png".into(),
                content: serde_json::json!({"type": "image", "path": "file.png"}),
                facts: Some(AttachmentFacts {
                    byte_count: 10,
                    attachment_id: None,
                    media_type: Some("image/png".into()),
                }),
            },
            ComposerArtifact::Reference {
                id: "ref-1".into(),
                mention: None,
                path: Some("Cargo.toml".into()),
                excerpt: None,
            },
            ComposerArtifact::Skill {
                id: "sk-1".into(),
                name: "lint".into(),
                skill_id: "lint".into(),
            },
            ComposerArtifact::Command {
                id: "cmd-1".into(),
                name: "compact".into(),
                supports_attachments: false,
            },
        ] {
            let mut snap = base.clone();
            snap.draft.artifacts.push(artifact);
            surface.sync(&mut host, &snap, ResponsiveWidthMode::Expanded);
            assert!(!send_disabled(&host), "non-text artifact must enable Send");
        }

        // 6. Uploading attachment disables Send; failed upload does NOT count as active upload.
        let mut with_att = base.clone();
        with_att.draft.artifacts.push(ComposerArtifact::Attachment {
            id: "att-up".into(),
            name: "doc.pdf".into(),
            content: serde_json::json!({"type": "file", "path": "doc.pdf"}),
            facts: None,
        });
        let mut uploading = BTreeMap::new();
        uploading.insert("att-up".to_owned(), AttachmentStatus::Preparing);
        surface.set_attachment_statuses(&mut host, true, uploading);
        surface.sync(&mut host, &with_att, ResponsiveWidthMode::Expanded);
        assert!(send_disabled(&host));

        let mut failed = BTreeMap::new();
        failed.insert(
            "att-up".to_owned(),
            AttachmentStatus::UploadFailed("timeout".to_owned()),
        );
        surface.set_attachment_statuses(&mut host, true, failed);
        surface.sync(&mut host, &with_att, ResponsiveWidthMode::Expanded);
        assert!(!send_disabled(&host));
        surface.set_attachment_statuses(&mut host, true, BTreeMap::new());

        // 7. Running session keeps Stop enabled even when input is empty, and blocks empty queued Enter.
        let mut running = base.clone();
        running.run = Some(RunPresentation {
            scope: RunScope::main("local", "sess-1"),
            connection_epoch: 1,
            phase: RunPhase::Running,
            connection: ConnectionPresentation {
                phase: ConnectionPhase::Connected,
                can_submit: true,
                history_is_stale: false,
                message: None,
                read_only_reason: None,
            },
            can_submit: true,
            can_cancel: true,
            can_update_queue: false,
            actionables: Vec::new(),
            queue: Vec::new(),
            jobs: Vec::new(),
            error: None,
            read_only_reason: None,
        });
        surface.sync(&mut host, &running, ResponsiveWidthMode::Expanded);
        assert!(
            !send_disabled(&host),
            "Stop button must stay enabled while running"
        );
        let queued_empty = surface.handle_actions(
            &host,
            &running,
            &[activate_record(
                COMPOSER_EDITOR_ID,
                ContentActionKind::Submit,
                host.get(COMPOSER_EDITOR_ID).unwrap().mount_identity(),
            )],
        );
        assert!(
            queued_empty.is_empty(),
            "empty queued Enter must be blocked"
        );
    }
}
