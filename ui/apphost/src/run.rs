//! Core Agent Run containers (`AgentRunContainer` combining Transcript + Composer,
//! plus split `TranscriptContainer` and `ComposerContainer` for custom layouts).

mod shortcuts;
use crate::{AgentContainerAdapter, ManagedAgentContainer, SharedAgentWorkbench};
use anyhow::Result;
use tekes_agent_components_ui::shortcuts::{SHORTCUT_LAYER, ShortcutLayer};
use tekes_agent_components_ui::{
    COMPOSER_CARD_ID, COMPOSER_EDITOR_ID, ComposerIntent, ComposerSurface, DraftFolderOption,
    DraftProjectBarModel, DraftProjectOption, RUN_BOTTOM_DOCK_ID, RUN_COMPOSER_FADE_ID,
    RUN_CONTAINER_SHELL_ID, RUN_CONTAINER_STACK_ID, RUN_LATEST_ROW_ID, ResponsiveWidthMode,
    TRANSCRIPT_LATEST_SLOT_ID, TranscriptIntent, TranscriptSurface,
};
use tekes_agent_presentation::{ActionableApprovalLabels, ActionablePrompt, ComposerDestination};
use tekes_agent_ui_bindings::{
    AVAILABLE_HARNESSES, ArtifactOpenRequest, ChildRunOpenRequest, RunWorkbenchBinding,
    SessionPresetCatalogStatus,
};
use tekes_ui_app_host::{
    LocalContainer, LocalToolbarAction, LocalToolbarButton, LocalToolbarGroup,
    LocalToolbarGroupOverflow, LocalToolbarItem, LocalToolbarMenu, LocalToolbarTone,
    NavigationActivation,
};
use tekes_ui_controls::composition::{
    Content, ContentActionRecord, ContentHost, FloatingOverlayContent, GradientFadeContent,
    MenuEntry, OverlayAnchor, StackContent,
};
use tekes_ui_controls::layout::Insets;
use tekes_ui_tokens::{Spacing, proposal::layout::MainAxisDistribution};

pub const FOCUS_SWITCH_COMMAND: u64 = 9001;
pub const RUN_TOOLBAR_SETUP_GROUP_ID: u64 = 9100;
pub const RUN_TOOLBAR_HARNESS_CMD: u64 = 9101;
pub const RUN_TOOLBAR_APPROVAL_CMD: u64 = 9102;
pub const RUN_TOOLBAR_MODEL_CMD: u64 = 9103;
pub const RUN_TOOLBAR_EFFORT_CMD: u64 = 9104;
pub const RUN_TOOLBAR_SESSION_PRESET_CMD: u64 = 9105;
pub const RUN_TOOLBAR_MODEL_STATUS_CMD: u64 = 9106;
pub const RUN_TOOLBAR_CONTEXT_RING_CMD: u64 = 9107;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ToolbarCacheKey {
    workbench_revision: u64,
    run_ptr: usize,
    run_ui_revision: u64,
    locale: crate::AgentLocale,
    shows_session_preset_control: bool,
    compact_toolbar: bool,
}

impl ToolbarCacheKey {
    fn capture(workbench: &SharedAgentWorkbench) -> Self {
        let (run_ptr, run_ui_revision, compact_toolbar) =
            workbench.run_binding().map_or((0, 0, false), |run| {
                (
                    std::sync::Arc::as_ptr(&run) as usize,
                    run.ui_revision(),
                    run.compact_toolbar(),
                )
            });
        Self {
            workbench_revision: workbench.revision(),
            run_ptr,
            run_ui_revision,
            locale: workbench.locale(),
            shows_session_preset_control: workbench.shows_session_preset_control(),
            compact_toolbar,
        }
    }
}

struct AgentRunAdapter {
    transcript: TranscriptSurface,
    last_reply_fallback: Option<String>,
    preview: Option<tekes_agent_ui_bindings::HistoryPreview>,
    preview_renderer: Option<u64>,
    composer: ComposerSurface,
    palette: shortcuts::Palette,
    has_toolbar: bool,
    transcript_only: bool,
    composer_only: bool,
    last_editor_text: Option<String>,
    last_editor_composing: bool,
    toolbar_cache_key: Option<ToolbarCacheKey>,
    #[cfg(test)]
    toolbar_build_count: u64,
    #[cfg(test)]
    handle_actions_snapshot_count: u64,
}

impl AgentRunAdapter {
    fn new(
        locale: crate::AgentLocale,
        has_toolbar: bool,
        transcript_only: bool,
        composer_only: bool,
    ) -> Self {
        Self {
            transcript: TranscriptSurface::localized(locale),
            last_reply_fallback: None,
            preview: None,
            preview_renderer: None,
            composer: ComposerSurface::localized(locale),
            palette: shortcuts::Palette::default(),
            has_toolbar,
            transcript_only,
            composer_only,
            last_editor_text: Some(String::new()),
            last_editor_composing: false,
            toolbar_cache_key: None,
            #[cfg(test)]
            toolbar_build_count: 0,
            #[cfg(test)]
            handle_actions_snapshot_count: 0,
        }
    }

    fn sync_editor_tracking(&mut self, host: &ContentHost) {
        if self.transcript_only {
            return;
        }
        self.last_editor_composing = ComposerSurface::composing(host);
        if !self.last_editor_composing {
            self.last_editor_text = ComposerSurface::editor_source(host).map(str::to_owned);
        }
    }

    fn try_apply_pending_turn_reveal(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
    ) {
        if self.composer_only {
            return;
        }
        let Some((addr, turn_key)) = workbench.pending_turn_reveal() else {
            return;
        };
        if workbench.active_session().as_ref() != Some(&addr) {
            return;
        }
        if self.transcript.reveal_turn_key(host, &turn_key) {
            workbench.mark_turn_revealed(&turn_key);
        } else {
            workbench.notify_wakes();
        }
    }
}

fn approval_labels(locale: crate::AgentLocale) -> ActionableApprovalLabels {
    ActionableApprovalLabels {
        deny: locale.text("Deny", "拒绝").to_owned(),
        allow_once: locale.text("Allow once", "仅允许一次").to_owned(),
    }
}

fn localized_approval_label(locale: crate::AgentLocale, value: &str, raw_label: &str) -> String {
    let trimmed = raw_label.trim();
    match value {
        "workspace-write"
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("Workspace Write") =>
        {
            locale.text("Workspace Write", "工作区写入").to_owned()
        }
        "read-only" if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("Read Only") => {
            locale.text("Read Only", "只读").to_owned()
        }
        "danger-full-access"
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("Full Access") =>
        {
            locale.text("Full Access", "完全访问").to_owned()
        }
        "allow-tools" if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("Allow Tools") => {
            locale.text("Allow Tools", "允许工具").to_owned()
        }
        "ask-tools" if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("Ask Every Time") => {
            locale.text("Ask Every Time", "每次询问").to_owned()
        }
        "deny-tools" if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("Deny Tools") => {
            locale.text("Deny Tools", "拒绝工具").to_owned()
        }
        _ => raw_label.to_owned(),
    }
}

fn localized_effort_label(locale: crate::AgentLocale, raw_label: &str) -> String {
    tekes_agent_ui_bindings::EffortLevelPreset::localized_label(raw_label, locale)
}

fn compact_harness_icon(harness_name: &str) -> &'static str {
    match harness_name.trim().to_ascii_lowercase().as_str() {
        "tekes" => "tekes-app-server",
        "pi" => "tekes-shell",
        "dsh" => "tekes-router",
        _ => "tekes-provider",
    }
}

fn compact_approval_icon(value: Option<&str>) -> &'static str {
    match value {
        Some("read-only") => "tekes-access-read",
        Some("workspace-write") => "tekes-folder-edit",
        Some("danger-full-access" | "yolo") => "tekes-access-full",
        Some("ask-tools") => "tekes-approval",
        Some("allow-tools") => "tekes-verify",
        Some("deny-tools") => "tekes-lock-fill",
        _ => "tekes-trust",
    }
}

fn compact_effort_icon(preset: tekes_agent_ui_bindings::EffortLevelPreset) -> &'static str {
    use tekes_agent_ui_bindings::EffortLevelPreset;
    match preset {
        EffortLevelPreset::Off | EffortLevelPreset::None => "tekes-pause",
        EffortLevelPreset::Minimal => "tekes-flash",
        EffortLevelPreset::Low => "tekes-think",
        EffortLevelPreset::Medium => "tekes-context-usage",
        EffortLevelPreset::High => "tekes-brain",
        EffortLevelPreset::ExtraHigh => "tekes-memory",
        EffortLevelPreset::Max => "tekes-flash-fill",
        EffortLevelPreset::Default | EffortLevelPreset::Custom => "tekes-advanced-params",
    }
}

fn format_context_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        let tenths = ((tokens as f64) / 100_000.0).round() as u64;
        if tenths.is_multiple_of(10) {
            format!("{}M", tenths / 10)
        } else {
            format!("{}.{}M", tenths / 10, tenths % 10)
        }
    } else if tokens >= 1_000 {
        let tenths = ((tokens as f64) / 100.0).round() as u64;
        if tenths.is_multiple_of(10) {
            format!("{}k", tenths / 10)
        } else {
            format!("{}.{}k", tenths / 10, tenths % 10)
        }
    } else {
        tokens.to_string()
    }
}

fn format_context_usage_tooltip(
    locale: crate::AgentLocale,
    usage: &tekes_agent_ui_bindings::SessionContextUsage,
) -> String {
    use tekes_agent_ui_bindings::ContextUsageBasis;
    let pct = usage.percent();
    let used = format_context_tokens(usage.used_tokens);
    let limit = format_context_tokens(usage.context_window);
    match (locale, usage.basis) {
        (crate::AgentLocale::En, ContextUsageBasis::Reported) => {
            format!("Context: {pct}% ({used} / {limit} tokens)")
        }
        (crate::AgentLocale::ZhHans, ContextUsageBasis::Reported) => {
            format!("上下文：{pct}%（{used} / {limit} tokens）")
        }
        (crate::AgentLocale::En, ContextUsageBasis::Estimated) => {
            format!("Context: ~{pct}% ({used} / {limit} tokens, estimated)")
        }
        (crate::AgentLocale::ZhHans, ContextUsageBasis::Estimated) => {
            format!("上下文：约 {pct}%（{used} / {limit} tokens，估算）")
        }
        (crate::AgentLocale::En, ContextUsageBasis::UpperBound) => {
            format!("Context: ≤{pct}% ({used} / {limit} tokens, upper bound)")
        }
        (crate::AgentLocale::ZhHans, ContextUsageBasis::UpperBound) => {
            format!("上下文：≤{pct}%（{used} / {limit} tokens，上限估计）")
        }
    }
}

fn approval_tone(value: &str) -> LocalToolbarTone {
    match value {
        "danger-full-access" | "allow-tools" | "yolo" => LocalToolbarTone::Warning,
        _ => LocalToolbarTone::Secondary,
    }
}

fn build_model_menu_content(
    run: &RunWorkbenchBinding,
    model_options: &[tekes_agent_ui_bindings::ModelToolbarOption],
    locale: crate::AgentLocale,
    run_running: bool,
) -> (String, String, Vec<MenuEntry>) {
    let mut groups: Vec<(String, Vec<&tekes_agent_ui_bindings::ModelToolbarOption>)> = Vec::new();
    for opt in model_options {
        if let Some((_, list)) = groups.iter_mut().find(|(pid, _)| pid == &opt.provider) {
            list.push(opt);
        } else {
            groups.push((opt.provider.clone(), vec![opt]));
        }
    }

    // Snapshot resolved readable provider labels once per build; when a provider lacks a
    // distinct readable label, fall back to localized "Other" (numbered if multiple) without
    // merging distinct providers or inspecting/parsing provider IDs.
    let provider_labels = run.resolved_provider_labels();
    let fallback_base = locale.text("Other", "其他");
    let raw_labels: Vec<Option<&str>> = groups
        .iter()
        .map(|(pid, _)| provider_labels.get(pid.trim()).map(String::as_str))
        .collect();
    let unnamed_count = raw_labels.iter().filter(|l| l.is_none()).count();
    let mut unnamed_idx = 0usize;
    let resolved_labels: Vec<String> = raw_labels
        .into_iter()
        .map(|label| match label {
            Some(name) => name.to_owned(),
            None => {
                unnamed_idx += 1;
                if unnamed_count > 1 {
                    format!("{fallback_base} {unnamed_idx}")
                } else {
                    fallback_base.to_owned()
                }
            }
        })
        .collect();

    let label_for_provider = |provider: &str| -> &str {
        groups
            .iter()
            .position(|(pid, _)| pid == provider)
            .map_or(fallback_base, |idx| resolved_labels[idx].as_str())
    };

    let selected_opt = model_options
        .iter()
        .find(|opt| opt.selected)
        .or_else(|| model_options.first());
    let (model_display, tooltip_model) = match selected_opt {
        Some(opt) => {
            let duplicate_count = model_options
                .iter()
                .filter(|other| other.model_id == opt.model_id)
                .count();
            let provider_label = label_for_provider(&opt.provider);
            // Keep the toolbar button compact: only append the readable provider when
            // the model ID appears under more than one provider.
            let trigger = if duplicate_count > 1 {
                format!("{} · {provider_label}", opt.model_id)
            } else {
                opt.model_id.clone()
            };
            let has_label = provider_labels.contains_key(opt.provider.trim());
            let tooltip_val = if groups.len() > 1 || has_label {
                format!("{provider_label} · {}", opt.model_id)
            } else {
                opt.model_id.clone()
            };
            (trigger, tooltip_val)
        }
        None => {
            let fallback = locale.text("Select model", "选择模型").to_owned();
            (fallback.clone(), fallback)
        }
    };

    let model_entries: Vec<MenuEntry> = if run_running {
        Vec::new()
    } else {
        groups
            .iter()
            .zip(resolved_labels.iter())
            .enumerate()
            .map(|(idx, ((_, opts), provider_label))| {
                let children = opts
                    .iter()
                    .map(|opt| MenuEntry::Item {
                        value: opt.value.clone(),
                        label: opt.model_id.clone(),
                        checked: Some(opt.selected),
                        disabled: false,
                    })
                    .collect();
                // Opaque unique sibling value; selection always uses the leaf model value.
                MenuEntry::submenu(
                    format!("provider-group:{idx}"),
                    provider_label.clone(),
                    children,
                )
            })
            .collect()
    };

    let model_tooltip = if run_running {
        format!(
            "{}{tooltip_model}{}",
            locale.text("Model: ", "模型："),
            locale.text(" (locked while running)", "（运行中已锁定）")
        )
    } else {
        format!("{}{tooltip_model}", locale.text("Model: ", "模型："))
    };
    (model_display, model_tooltip, model_entries)
}

fn catalog_menu_entries(catalog: &[&str], selected: &str, disabled: bool) -> Vec<MenuEntry> {
    catalog
        .iter()
        .map(|&label| MenuEntry::Item {
            value: label.to_owned(),
            label: label.to_owned(),
            checked: Some(label == selected),
            disabled,
        })
        .collect()
}

fn is_default_coding_locked(run: &RunWorkbenchBinding, locked_title: &str) -> bool {
    let trimmed = locked_title.trim();
    if trimmed.eq_ignore_ascii_case("coding") {
        return true;
    }
    match run.session_preset_catalog_status() {
        SessionPresetCatalogStatus::Ready { choices, .. }
        | SessionPresetCatalogStatus::Stale { choices, .. } => choices
            .iter()
            .find(|c| c.id == "coding")
            .is_some_and(|c| c.title.trim() == trimmed),
        _ => false,
    }
}

fn matching_locked_choice_id<'a>(
    choices: &'a [tekes_agent_ui_bindings::SessionPresetChoice],
    locked_title: &str,
) -> Option<&'a str> {
    let trimmed = locked_title.trim();
    if let Some(exact) = choices.iter().find(|c| c.title.trim() == trimmed) {
        return Some(exact.id.as_str());
    }
    if let Some(ci) = choices
        .iter()
        .find(|c| c.title.trim().eq_ignore_ascii_case(trimmed))
    {
        return Some(ci.id.as_str());
    }
    if trimmed.eq_ignore_ascii_case("coding") {
        return choices
            .iter()
            .find(|c| c.id == "coding")
            .map(|c| c.id.as_str());
    }
    if trimmed.eq_ignore_ascii_case("general") {
        return choices
            .iter()
            .find(|c| c.id == "general")
            .map(|c| c.id.as_str());
    }
    None
}

fn apply_draft_preset_action(
    workbench: &SharedAgentWorkbench,
    run: &RunWorkbenchBinding,
    value: &str,
) {
    if value == "preset:auto" {
        run.set_draft_session_preset(None);
        workbench.bump_revision();
    } else if let Some(id) = value.strip_prefix("preset:id:") {
        run.set_draft_session_preset(Some(id));
        workbench.bump_revision();
    } else if value == "action:refresh_presets" {
        run.refresh_session_preset_catalog();
    }
}

fn build_harness_toolbar_menu(
    workbench: &SharedAgentWorkbench,
    run: &RunWorkbenchBinding,
    snapshot: &tekes_agent_presentation::RunSnapshot,
    locale: crate::AgentLocale,
    destination: Option<&ComposerDestination>,
    routed: Option<&str>,
    compact: bool,
) -> LocalToolbarItem {
    let harness_locked = destination.is_none();
    let harness_name = routed
        .map(str::to_owned)
        .unwrap_or_else(|| run.selected_harness());
    let harness_prefix = locale.text("Harness: ", "运行环境：");
    let locked_suffix = locale.text(" (locked for this thread)", "（当前对话已锁定）");
    let mut entries = catalog_menu_entries(&AVAILABLE_HARNESSES, &harness_name, false);

    if routed.is_some() {
        let title = format!(
            "{harness_name} · {}",
            locale.text("Use connection defaults", "使用连接默认设置")
        );
        let tooltip = if harness_locked {
            format!("{harness_prefix}{title}{locked_suffix}")
        } else {
            format!("{harness_prefix}{title}")
        };
        let mut menu = if compact {
            LocalToolbarMenu::new(RUN_TOOLBAR_HARNESS_CMD, "", entries)
                .icon(compact_harness_icon(&harness_name))
        } else {
            LocalToolbarMenu::new(RUN_TOOLBAR_HARNESS_CMD, title, entries)
        }
        .tooltip(tooltip)
        .enabled(true)
        .dropdown_indicator(false)
        .tone(LocalToolbarTone::Secondary);
        if harness_locked {
            menu = menu.read_only(true);
        }
        return LocalToolbarItem::Menu(menu);
    }

    let is_in_flight_draft = harness_locked
        && snapshot
            .selection
            .as_ref()
            .is_some_and(|s| matches!(s.destination, ComposerDestination::NewThread { .. }));
    let is_existing_session = harness_locked && !is_in_flight_draft;
    let use_draft_mode = !is_existing_session;
    let shows_presets = workbench.shows_session_preset_control();
    let existing_mode = (is_existing_session && shows_presets)
        .then(|| {
            run.locked_session_preset(None)
                .map(|p| p.title.trim().to_owned())
                .filter(|t| !t.is_empty())
        })
        .flatten();

    let mut title = harness_name.clone();
    let mut tooltip = if harness_locked {
        format!("{harness_prefix}{harness_name}{locked_suffix}")
    } else {
        format!("{harness_prefix}{harness_name}")
    };

    if shows_presets {
        let mut mode_section_started = false;
        let mut matched_locked_mode = false;
        match run.session_preset_catalog_status() {
            SessionPresetCatalogStatus::Unavailable { .. } => {}
            SessionPresetCatalogStatus::Loading => {
                let loading = locale.text("Loading presets…", "正在加载预设…");
                if !harness_locked {
                    tooltip = format!("{harness_prefix}{harness_name} · {loading}");
                }
                entries.push(MenuEntry::Separator);
                mode_section_started = true;
                entries.push(MenuEntry::Item {
                    value: "preset:status".to_owned(),
                    label: loading.to_owned(),
                    checked: None,
                    disabled: true,
                });
            }
            SessionPresetCatalogStatus::Failed { reason } => {
                let status = if reason.trim().is_empty() {
                    locale
                        .text("Failed to load presets", "预设加载失败")
                        .to_owned()
                } else {
                    reason
                };
                if !harness_locked {
                    tooltip = format!("{harness_prefix}{harness_name} · {status}");
                }
                entries.push(MenuEntry::Separator);
                mode_section_started = true;
                entries.push(MenuEntry::Item {
                    value: "preset:status".to_owned(),
                    label: status,
                    checked: None,
                    disabled: true,
                });
                entries.push(MenuEntry::Item {
                    value: "action:refresh_presets".to_owned(),
                    label: locale.text("Refresh Presets", "刷新预设").to_owned(),
                    checked: None,
                    disabled: false,
                });
            }
            status @ (SessionPresetCatalogStatus::Ready { .. }
            | SessionPresetCatalogStatus::Stale { .. }) => {
                let (is_stale, choices, catalog_notice) = match status {
                    SessionPresetCatalogStatus::Ready { choices, .. } => (
                        false,
                        choices,
                        use_draft_mode
                            .then(|| run.draft_preset_stale_notice())
                            .flatten(),
                    ),
                    SessionPresetCatalogStatus::Stale { reason, choices } => {
                        (true, choices, Some(reason))
                    }
                    _ => unreachable!("matched Ready or Stale"),
                };
                let draft_selected_id = use_draft_mode
                    .then(|| run.selected_draft_session_preset_id())
                    .flatten();
                let matched_existing_id = if is_existing_session {
                    existing_mode
                        .as_deref()
                        .and_then(|mode| matching_locked_choice_id(&choices, mode))
                } else {
                    None
                };
                let status_notice = catalog_notice
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let single_mode_no_choice = !is_stale
                    && choices.len() <= 1
                    && draft_selected_id.is_none()
                    && existing_mode.is_none()
                    && status_notice.is_none();
                if !single_mode_no_choice {
                    if use_draft_mode {
                        let show_draft_mode_label =
                            !harness_locked || draft_selected_id.is_some() || choices.len() > 1;
                        if show_draft_mode_label {
                            let active_label = if draft_selected_id.is_none() {
                                locale.text("Auto", "自动").to_owned()
                            } else {
                                run.selected_draft_session_preset_label()
                            };
                            let is_default_coding = draft_selected_id.as_deref() == Some("coding");
                            let mode_label = active_label.trim();
                            if !mode_label.is_empty() {
                                if !is_default_coding {
                                    title = format!("{harness_name} · {mode_label}");
                                }
                                tooltip = if harness_locked {
                                    format!(
                                        "{harness_prefix}{harness_name} · {mode_label}{locked_suffix}"
                                    )
                                } else {
                                    format!("{harness_prefix}{harness_name} · {mode_label}")
                                };
                            }
                        }
                    }
                    entries.push(MenuEntry::Separator);
                    mode_section_started = true;
                    if choices.len() > 1
                        || draft_selected_id.is_some()
                        || is_stale
                        || existing_mode.is_some()
                    {
                        let auto_checked = use_draft_mode && draft_selected_id.is_none();
                        entries.push(MenuEntry::Item {
                            value: "preset:auto".to_owned(),
                            label: locale.text("Auto", "自动").to_owned(),
                            checked: Some(auto_checked),
                            disabled: choices.is_empty(),
                        });
                        for opt in &choices {
                            let checked = if use_draft_mode {
                                draft_selected_id.as_deref() == Some(opt.id.as_str())
                            } else {
                                matched_existing_id == Some(opt.id.as_str())
                            };
                            if is_existing_session && checked {
                                matched_locked_mode = true;
                            }
                            let label = if opt.title.trim().is_empty() {
                                opt.id.clone()
                            } else {
                                opt.title.clone()
                            };
                            entries.push(MenuEntry::Item {
                                value: format!("preset:id:{}", opt.id),
                                label,
                                checked: Some(checked),
                                disabled: false,
                            });
                        }
                        if is_existing_session
                            && !matched_locked_mode
                            && let Some(mode) = existing_mode.clone()
                        {
                            entries.push(MenuEntry::Item {
                                value: "preset:locked".to_owned(),
                                label: mode,
                                checked: Some(true),
                                disabled: false,
                            });
                            matched_locked_mode = true;
                        }
                    }
                    if let Some(notice) = status_notice {
                        entries.push(MenuEntry::Item {
                            value: "preset:status".to_owned(),
                            label: notice.to_owned(),
                            checked: None,
                            disabled: true,
                        });
                    }
                    entries.push(MenuEntry::Separator);
                    entries.push(MenuEntry::Item {
                        value: "action:refresh_presets".to_owned(),
                        label: locale.text("Refresh Presets", "刷新预设").to_owned(),
                        checked: None,
                        disabled: false,
                    });
                }
            }
        }

        if is_existing_session && let Some(mode) = existing_mode {
            let is_default_coding = is_default_coding_locked(run, &mode);
            title = if is_default_coding {
                harness_name.clone()
            } else {
                format!("{harness_name} · {mode}")
            };
            tooltip = format!("{harness_prefix}{harness_name} · {mode}{locked_suffix}");
            if !matched_locked_mode {
                let locked_entry = MenuEntry::Item {
                    value: "preset:locked".to_owned(),
                    label: mode,
                    checked: Some(true),
                    disabled: false,
                };
                if !mode_section_started {
                    entries.push(MenuEntry::Separator);
                    entries.push(locked_entry);
                } else if let Some(refresh_idx) = entries.iter().position(|e| {
                    matches!(e, MenuEntry::Item { value, .. } if value == "action:refresh_presets")
                }) {
                    entries.insert(refresh_idx, locked_entry);
                } else {
                    entries.push(locked_entry);
                }
            }
        }
    }

    let mut menu = if compact {
        LocalToolbarMenu::new(RUN_TOOLBAR_HARNESS_CMD, "", entries)
            .icon(compact_harness_icon(&harness_name))
    } else {
        LocalToolbarMenu::new(RUN_TOOLBAR_HARNESS_CMD, title, entries)
    }
    .tooltip(tooltip)
    .enabled(true)
    .dropdown_indicator(false)
    .tone(LocalToolbarTone::Secondary);
    if harness_locked {
        menu = menu.read_only(true);
    }
    LocalToolbarItem::Menu(menu)
}

fn draft_destination(
    snapshot: &tekes_agent_presentation::RunSnapshot,
) -> Option<&ComposerDestination> {
    let dest = &snapshot.selection.as_ref()?.destination;
    (matches!(dest, ComposerDestination::NewThread { .. })
        && !snapshot.submissions.iter().any(|s| s.blocks_submission()))
    .then_some(dest)
}

fn latest_settled_assistant_markdown(
    snapshot: &tekes_agent_presentation::RunSnapshot,
) -> Option<String> {
    if let Ok(doc) = tekes_agent_presentation::TranscriptDocument::read(&snapshot.transcript)
        && let Some(section) = doc.sections.iter().rev().find(|s| {
            !s.outputs.is_empty()
                && s.outputs.iter().all(|o| !o.item.is_provisional)
                && s.outputs.iter().any(|o| !o.item.text.trim().is_empty())
        })
    {
        let joined = section
            .outputs
            .iter()
            .filter(|o| o.item.kind != tekes_agent_presentation::TranscriptItemKind::Error)
            .map(|o| o.item.text.as_str())
            .filter(|t| !t.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        if !joined.is_empty() {
            return Some(joined);
        }
    }
    snapshot
        .transcript
        .items
        .iter()
        .rev()
        .find(|item| {
            item.kind == tekes_agent_presentation::TranscriptItemKind::Assistant
                && !item.is_provisional
                && !item.text.trim().is_empty()
        })
        .map(|item| item.text.clone())
}

fn composer_snapshot(
    run: &RunWorkbenchBinding,
    workbench: &SharedAgentWorkbench,
) -> std::sync::Arc<tekes_agent_presentation::RunSnapshot> {
    let mut snapshot = run.run_snapshot();
    // An explicitly routed draft can connect on demand, independently of the
    // current endpoint. Never bypass reconciliation for a previous submission.
    if !snapshot.can_submit
        && draft_destination(&snapshot).is_some()
        && workbench.routed_draft_harness(&snapshot).is_some()
    {
        std::sync::Arc::make_mut(&mut snapshot).can_submit = true;
    }
    snapshot
}

impl AgentContainerAdapter for AgentRunAdapter {
    fn sync_from_workbench(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        width_mode: ResponsiveWidthMode,
    ) {
        workbench.pump_composer_requests();
        let Some(run) = workbench.run_binding() else {
            self.transcript.set_a2ui_scope(None);
            self.last_reply_fallback = None;
            return;
        };
        if let Some(addr) = run.take_pending_fork_navigation() {
            workbench.select_session(addr);
        }
        let snapshot = composer_snapshot(&run, workbench);
        if !self.composer_only {
            let fallback = run.a2ui_fallback_reason();
            if self.last_reply_fallback != fallback {
                if let Some(reason) = &fallback
                    && workbench.navigation_notice().is_none()
                {
                    let label = workbench.locale().text(
                        "Interactive replies unavailable for this session.",
                        "此会话使用普通文字回复。",
                    );
                    workbench.set_navigation_notice(Some(format!("{label} {reason}")));
                }
                self.last_reply_fallback = fallback;
            }
            self.transcript
                .set_a2ui_scope(run.a2ui_scope().filter(|(scope, _)| {
                    snapshot
                        .run
                        .as_ref()
                        .is_some_and(|visible| &visible.scope == scope)
                        && workbench.panel_parent_is_current(scope)
                }));
            self.preview = run.attachment_preview(&snapshot).filter(|_| {
                snapshot
                    .run
                    .as_ref()
                    .is_some_and(|r| workbench.panel_parent_is_current(&r.scope))
            });
            self.transcript.set_attachment_preview(
                self.preview
                    .as_ref()
                    .map(|p| (p.key.clone(), p.state.clone())),
            );
            let active_session = run.current_scope().map(|scope| scope.session_id);
            if let Some(ref sid) = active_session {
                run.ensure_feedback_loaded(sid);
            }
            let session_error = run.error_for_session(active_session.as_deref());
            self.transcript.set_session_error(session_error);
            self.transcript
                .set_show_reasoning(workbench.show_reasoning());
            self.transcript
                .set_navigation_notice(workbench.navigation_notice());
            self.transcript
                .set_history_cached(run.selected_history_cached());
            let unconfigured = run.endpoint_id() == "unconfigured";
            self.transcript.set_can_reconnect(!unconfigured);
            self.transcript.set_can_feedback(run.supports_feedback());
            self.transcript.set_can_fork(run.can_fork_turn());
            self.transcript
                .set_feedback_eligible_turns(Some(run.feedback_eligible_turns(&snapshot)));
            self.transcript.set_show_setup(
                unconfigured
                    && workbench.has_settings_hook()
                    && snapshot.transcript.items.is_empty(),
            );
            self.transcript
                .set_default_expand_thinking(workbench.expand_thinking_default());
            let actionables: Vec<ActionablePrompt> =
                run.actionables_for_with_labels(&snapshot, &approval_labels(workbench.locale()));
            self.transcript
                .sync(host, &snapshot, &actionables, width_mode);
            let need_post_layout_wake = self.transcript.take_needs_post_layout_paged_reconcile();
            let composer_h = host
                .get(RUN_COMPOSER_FADE_ID)
                .map(|n| n.frame().size.height)
                .unwrap_or(0.0);
            self.transcript.reconcile_paged_output(host, composer_h);
            let need_anim_wake = self.transcript.take_needs_post_layout_paged_reconcile();
            let jump_changed = self.transcript.sync_jump_pill(host);
            workbench.publish_paged_output_diagnostics(
                self.transcript.paged_output_diagnostics_with_host(host),
            );
            if need_post_layout_wake || need_anim_wake || jump_changed {
                workbench.notify_wakes();
            }
            self.transcript
                .sync_feedback_ratings(host, run.turn_feedback_ratings(&snapshot));
            self.transcript.clear_expired_copy_confirmation(host);
            self.try_apply_pending_turn_reveal(host, workbench);
        }
        if !self.transcript_only {
            let draft_bar = if run.is_new_thread_draft() {
                let active_target = run.active_draft_target();
                let (selected_ep, selected_ws, active_label, active_path) =
                    if let Some(ref target) = active_target {
                        (
                            target.endpoint_id.clone(),
                            target.workspace_id.clone(),
                            target.label.clone(),
                            target.cwd.clone(),
                        )
                    } else if let Some(ComposerDestination::NewThread {
                        endpoint_id,
                        workspace_id,
                    }) = snapshot.selection.as_ref().map(|s| &s.destination)
                    {
                        let fallback_cwd = run.active_cwd().unwrap_or_else(|| run.default_cwd());
                        let label = std::path::Path::new(&fallback_cwd)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or(&fallback_cwd)
                            .to_owned();
                        (
                            endpoint_id.clone(),
                            workspace_id.clone(),
                            label,
                            fallback_cwd,
                        )
                    } else {
                        (
                            run.endpoint_id(),
                            workbench.active_workspace_id().unwrap_or_default(),
                            "Choose project".to_owned(),
                            String::new(),
                        )
                    };
                let mut options: Vec<DraftProjectOption> = workbench
                    .known_projects()
                    .into_iter()
                    .map(|p| DraftProjectOption {
                        selected: p.endpoint_id == selected_ep && p.workspace_id == selected_ws,
                        endpoint_id: p.endpoint_id,
                        workspace_id: p.workspace_id,
                        label: p.label,
                        path: p.cwd,
                        is_remote: p.is_remote,
                    })
                    .collect();
                if !options
                    .iter()
                    .any(|o| o.endpoint_id == selected_ep && o.workspace_id == selected_ws)
                    && !active_path.is_empty()
                {
                    options.insert(
                        0,
                        DraftProjectOption {
                            endpoint_id: selected_ep.clone(),
                            workspace_id: selected_ws.clone(),
                            label: active_label.clone(),
                            path: active_path.clone(),
                            is_remote: false,
                            selected: true,
                        },
                    );
                }
                let active_project = (!active_path.is_empty())
                    .then(|| workbench.project_for_cwd(&selected_ep, &active_path))
                    .flatten()
                    .filter(|p| !p.archived);
                let (project_id, folder_options) = if let Some(proj) = &active_project {
                    let norm_active = active_path.trim().trim_end_matches('/');
                    let norm_primary = proj.primary_folder.trim().trim_end_matches('/');
                    let opts: Vec<DraftFolderOption> = proj
                        .folders
                        .iter()
                        .map(|f| {
                            let norm = f.trim().trim_end_matches('/');
                            let label = std::path::Path::new(f)
                                .file_name()
                                .and_then(|n| n.to_str())
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or(f.as_str())
                                .to_owned();
                            DraftFolderOption {
                                cwd: f.clone(),
                                label,
                                is_primary: norm == norm_primary,
                                selected: norm == norm_active,
                            }
                        })
                        .collect();
                    (Some(proj.project_id.clone()), opts)
                } else {
                    (None, Vec::new())
                };
                Some(DraftProjectBarModel {
                    active_label,
                    active_path,
                    options,
                    project_id,
                    folder_options,
                    supports_host_folder_picker: run.supports_host_directory_picker(),
                    // Session Preset / Mode lives inside the merged top window toolbar Harness menu
                    // (`RUN_TOOLBAR_HARNESS_CMD`; `RUN_TOOLBAR_SESSION_PRESET_CMD` remains for compatibility),
                    // so the draft bar above the Composer shows only the Project chip.
                    session_preset: None,
                })
            } else {
                None
            };
            self.composer.set_attachment_statuses(
                host,
                workbench.accepts_attachments(),
                run.attachment_statuses(&snapshot.draft),
            );
            self.composer.set_brand_name(workbench.brand_name());
            self.composer
                .set_format_composer_text(workbench.format_composer_text());
            self.composer
                .sync_with_draft_projects(host, &snapshot, draft_bar.as_ref(), width_mode);
            if self.composer.needs_focus_after_layout() {
                workbench.notify_wakes();
            }
            let shortcuts = host.get(SHORTCUT_LAYER).is_some();
            ComposerSurface::set_file_picker_available(
                host,
                (workbench.has_local_file_picker() || shortcuts) && snapshot.selection.is_some(),
            );
            if shortcuts
                && let Some(button) = host
                    .get_mut(tekes_agent_components_ui::COMPOSER_ATTACH_BTN_ID)
                    .and_then(|c| c.component_mut::<tekes_ui_controls::composition::Button>())
            {
                button.set_accessible_name(Some(
                    workbench
                        .locale()
                        .text(
                            "Add attachments, commands or references",
                            "添加附件、命令或引用",
                        )
                        .to_owned(),
                ));
            }
            self.last_editor_composing = ComposerSurface::composing(host);
            if !self.last_editor_composing {
                let current = ComposerSurface::editor_source(host);
                self.last_editor_text = (current == Some(snapshot.draft.text.as_str()))
                    .then(|| current.expect("matched editor source").to_owned());
            }
        }
    }

    fn drain_deferred_intents(&mut self, host: &mut ContentHost, workbench: &SharedAgentWorkbench) {
        self.composer.restore_focus_after_layout(host);
        if !self.transcript_only
            && let Some(run) = workbench.run_binding()
        {
            self.palette
                .observe(host, workbench, &run, &mut self.composer, &[]);
            self.sync_editor_tracking(host);
        }
        if self.composer_only {
            return;
        }
        let Some(run) = workbench.run_binding() else {
            return;
        };
        if let Some(addr) = run.take_pending_fork_navigation() {
            workbench.select_session(addr);
        }
        // Nested ContentHosts can produce actions without a top-level record.
        // Consume once and never redirect a delayed click to a new selection.
        for (scope, epoch, key, json) in self.transcript.drain_a2ui_actions() {
            if workbench.panel_parent_is_current(&scope)
                && let Err(error) = run.submit_a2ui_action(&scope, epoch, &key, &json)
            {
                workbench.set_navigation_notice(Some(error.user_facing_message()));
            }
        }
        let composer_h = host
            .get(RUN_COMPOSER_FADE_ID)
            .map(|n| n.frame().size.height)
            .unwrap_or(0.0);
        self.transcript.reconcile_paged_output(host, composer_h);
        if self.transcript.take_needs_post_layout_paged_reconcile() {
            workbench.notify_wakes();
        }
        let _ = self.transcript.sync_jump_pill(host);
        workbench.publish_paged_output_diagnostics(
            self.transcript.paged_output_diagnostics_with_host(host),
        );
        self.transcript.clear_expired_copy_confirmation(host);
        for intent in self.transcript.drain_link_actions(host) {
            if let TranscriptIntent::OpenLink(link) = intent {
                workbench.open_transcript_link(&link, run.current_scope());
            }
        }
        self.try_apply_pending_turn_reveal(host, workbench);
    }

    fn handle_actions(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        records: Vec<ContentActionRecord>,
    ) {
        if records.is_empty() {
            if self.transcript_only {
                return;
            }
            let composing = ComposerSurface::composing(host);
            let editor_text = (!composing)
                .then(|| ComposerSurface::editor_source(host))
                .flatten();
            let text_mutated = !composing
                && (self.last_editor_composing || editor_text != self.last_editor_text.as_deref());
            if !text_mutated && !self.palette.has_pending_work(host) {
                return;
            }
        }
        let Some(run) = workbench.run_binding() else {
            return;
        };
        let snapshot = composer_snapshot(&run, workbench);
        #[cfg(test)]
        {
            self.handle_actions_snapshot_count =
                self.handle_actions_snapshot_count.saturating_add(1);
        }

        if !self.composer_only && !records.is_empty() {
            if let Some(key) = self
                .transcript
                .attachment_request(host, &records, &snapshot)
                && let Some(scope) = run.current_scope()
                && workbench.panel_parent_is_current(&scope)
            {
                run.toggle_attachment_preview(key);
            }
            for intent in self.transcript.handle_actions(host, &snapshot, &records) {
                match intent {
                    TranscriptIntent::LoadEarlier(scope) => run.load_earlier(&scope),
                    TranscriptIntent::RespondActionable {
                        scope,
                        actionable_id,
                        revision,
                        choice_index,
                    } => {
                        let actionables = run.actionables_for_with_labels(
                            &snapshot,
                            &approval_labels(workbench.locale()),
                        );
                        if let Some(prompt) = actionables.iter().find(|p| {
                            p.scope() == &scope
                                && p.id() == actionable_id
                                && p.revision() == revision
                        }) && let Some(choice) = prompt.choices.get(choice_index)
                        {
                            run.respond_actionable(
                                &scope,
                                &actionable_id,
                                revision,
                                choice.outcome().clone(),
                            );
                        }
                    }
                    TranscriptIntent::OpenLink(link) => {
                        workbench.open_transcript_link(&link, run.current_scope());
                    }
                    TranscriptIntent::OpenToolArtifact { path } => {
                        workbench.open_artifact(ArtifactOpenRequest {
                            workspace_id: workbench
                                .active_workspace_id()
                                .unwrap_or_else(|| "ws-main".to_owned()),
                            path,
                            revision: None,
                            line_hint: None,
                            source_scope: run.current_scope(),
                        });
                    }
                    TranscriptIntent::OpenToolSubagent { call_id, title } => {
                        let resolved = run.summary_facts_for(&snapshot).and_then(|facts| {
                            facts
                                .subagents
                                .into_iter()
                                .find(|s| s.id == call_id)
                                .and_then(|s| s.session_id.map(|cid| (facts.scope, cid)))
                        });
                        if let Some((scope, child_session_id)) = resolved {
                            workbench.open_child_run(ChildRunOpenRequest {
                                scope,
                                task_id: call_id,
                                child_session_id,
                                title,
                            });
                        } else {
                            workbench.set_navigation_notice(Some(format!(
                                "Subagent session is unavailable ({title})"
                            )));
                        }
                    }
                    TranscriptIntent::JumpToTurn { turn_key } => {
                        if let Some(addr) = workbench.active_session() {
                            workbench.navigate_to_turn(addr, turn_key);
                        }
                    }
                    TranscriptIntent::Reconnect => run.reconnect(),
                    TranscriptIntent::OpenSettings => workbench.trigger_configure_agent(),
                    TranscriptIntent::CopyText(text) => {
                        workbench.copy_to_clipboard(&text);
                        run.schedule_revision_wake(std::time::Duration::from_millis(1600));
                        workbench.bump_revision();
                    }
                    TranscriptIntent::EditInput { text, .. } => {
                        if !self.transcript_only
                            && let Some(dest) =
                                snapshot.selection.as_ref().map(|s| s.destination.clone())
                        {
                            let end = text.encode_utf16().count();
                            run.set_draft_text(&dest, text);
                            let updated = run.run_snapshot();
                            self.composer.sync_editor_source(
                                host,
                                &updated,
                                tekes_ui_controls::ExternalSelection::Set(end..end),
                            );
                            self.last_editor_composing = ComposerSurface::composing(host);
                            if !self.last_editor_composing {
                                let current = ComposerSurface::editor_source(host);
                                self.last_editor_text = (current
                                    == Some(updated.draft.text.as_str()))
                                .then(|| current.expect("matched editor source").to_owned());
                            }
                            let _ = host.focus(Some(COMPOSER_EDITOR_ID), true);
                        }
                        workbench.bump_revision();
                    }
                    TranscriptIntent::CopyLatest => {
                        if let Some(text) = latest_settled_assistant_markdown(&snapshot) {
                            workbench.copy_to_clipboard(&text);
                            run.schedule_revision_wake(std::time::Duration::from_millis(1600));
                        }
                        workbench.bump_revision();
                    }
                    TranscriptIntent::FeedbackTurn { turn_key, positive } => {
                        if let Some(sid) = run.current_scope().map(|s| s.session_id) {
                            run.toggle_turn_feedback(&sid, &turn_key, positive);
                        }
                        workbench.bump_revision();
                    }
                    TranscriptIntent::FeedbackLatest { positive } => {
                        if let Some(sid) = run.current_scope().map(|s| s.session_id) {
                            run.toggle_turn_feedback(&sid, "", positive);
                        }
                        workbench.bump_revision();
                    }
                    TranscriptIntent::ForkTurn { turn_key } => {
                        if let Some(sid) = run.current_scope().map(|s| s.session_id) {
                            run.fork_from_turn(&sid, Some(&turn_key));
                        }
                        workbench.bump_revision();
                    }
                    TranscriptIntent::ForkLatest => {
                        if let Some(sid) = run.current_scope().map(|s| s.session_id) {
                            run.fork_from_turn(&sid, None);
                        }
                        workbench.bump_revision();
                    }
                }
            }
        }

        if !self.transcript_only {
            if let Some(dest) = snapshot.selection.as_ref().map(|s| &s.destination) {
                for id in self.composer.attachment_retries(host, &records) {
                    run.retry_attachment(dest, id);
                }
            }
            self.palette
                .observe(host, workbench, &run, &mut self.composer, &records);
            for intent in self.composer.handle_actions(host, &snapshot, &records) {
                match intent {
                    ComposerIntent::EditText { destination, text } => {
                        run.set_draft_text(&destination, text);
                    }
                    ComposerIntent::Send { destination } => {
                        if !self.composer_only {
                            self.transcript.on_user_submit(host);
                        }
                        workbench.request_composer_send(&run, &destination);
                    }
                    ComposerIntent::Cancel {
                        scope,
                        connection_epoch,
                    } => run.cancel_scope_at_epoch(connection_epoch, &scope),
                    ComposerIntent::Reconnect => run.reconnect(),
                    ComposerIntent::PickFileReference { destination } => {
                        if host.get(SHORTCUT_LAYER).is_some() {
                            self.palette.toggle(host, workbench, &run);
                        } else {
                            workbench.pick_composer_files(destination);
                        }
                    }
                    ComposerIntent::RemoveArtifact {
                        destination,
                        artifact_id,
                    } => {
                        run.remove_artifact(&destination, &artifact_id);
                    }
                    ComposerIntent::RemoveAnnotation {
                        destination,
                        annotation_id,
                    } => {
                        run.remove_annotation(&destination, &annotation_id);
                    }
                    ComposerIntent::RemoveQueued {
                        item_id,
                        session_id,
                        epoch,
                    } => {
                        let _ = run.remove_queued_prompt_at_epoch(epoch, &session_id, &item_id);
                    }
                    ComposerIntent::SelectDraftProject {
                        endpoint_id,
                        workspace_id,
                    } => {
                        workbench.retarget_draft_project(&endpoint_id, &workspace_id);
                    }
                    ComposerIntent::SelectDraftFolder {
                        endpoint_id,
                        project_id,
                        cwd,
                    } => {
                        workbench.retarget_draft_folder(&endpoint_id, &project_id, &cwd);
                    }
                    ComposerIntent::OpenLocalProjectForDraft => {
                        let _ = workbench.open_local_project(true);
                    }
                    ComposerIntent::OpenHostFolderForDraft => {
                        let _ = workbench.open_host_folder_for_draft();
                    }
                    ComposerIntent::SelectDraftSessionPreset { .. }
                    | ComposerIntent::RefreshSessionPresets
                        if !workbench.shows_session_preset_control()
                            || draft_destination(&snapshot).is_none()
                            || workbench.routed_draft_harness(&snapshot).is_some() => {}
                    ComposerIntent::SelectDraftSessionPreset { preset_id } => {
                        run.set_draft_session_preset(preset_id.as_deref());
                        workbench.bump_revision();
                    }
                    ComposerIntent::RefreshSessionPresets => {
                        run.refresh_session_preset_catalog();
                    }
                }
            }
            self.sync_editor_tracking(host);
        }
    }

    fn toolbar_items(&mut self, workbench: &SharedAgentWorkbench) -> Option<Vec<LocalToolbarItem>> {
        if !self.has_toolbar {
            return None;
        }
        let key = ToolbarCacheKey::capture(workbench);
        if self.toolbar_cache_key == Some(key) {
            return None;
        }
        let items = AgentRunContainer::build_toolbar_items(workbench);
        self.toolbar_cache_key = Some(key);
        #[cfg(test)]
        {
            self.toolbar_build_count = self.toolbar_build_count.saturating_add(1);
        }
        Some(items)
    }

    fn prepare_resources(
        &mut self,
        host: &mut ContentHost,
        context: &mut tekes_ui_app_host::ContainerRenderContext<'_>,
    ) -> Result<()> {
        use tekes_ui_controls::composition::{
            ImageContent, ImageLoadStatus, ImageSemantics, RichContent,
        };
        let Some(preview) = &self.preview else {
            return Ok(());
        };
        let (Some(bitmap), Some((id, rich_id))) =
            (&preview.bitmap, self.transcript.preview_mount())
        else {
            return Ok(());
        };
        let Some(image) = host
            .get_mut(id)
            .and_then(|c| c.component_mut::<ImageContent>())
        else {
            return Ok(());
        };
        let renderer = context.renderer.resource_identity();
        if image.status() == ImageLoadStatus::Ready && self.preview_renderer == Some(renderer) {
            return Ok(());
        }
        let lease =
            context
                .renderer
                .register_bitmap_image(&bitmap.pixels, bitmap.width, bitmap.height)?;
        let size = image.logical_size();
        let request = image.begin_load().expect("mounted image");
        image
            .complete(
                request,
                tekes_ui_controls::composition::ImageLoadOutcome::Ready {
                    lease: lease.clone(),
                    logical_size: size,
                },
            )
            .expect("valid preview image");
        if let Some(key) = &preview.key.attachment_id
            && let Some(rich) = host
                .get_mut(rich_id)
                .and_then(|node| node.component_mut::<RichContent>())
        {
            rich.set_markdown_image(
                key,
                ImageContent::ready(lease, size, ImageSemantics::Alternative(key.clone()))
                    .expect("valid markdown image"),
            );
        }
        self.preview_renderer = Some(renderer);
        Ok(())
    }

    fn post_render_sync(&mut self, host: &mut ContentHost, workbench: &SharedAgentWorkbench) {
        if self.composer_only {
            return;
        }
        let composer_h = host
            .get(RUN_COMPOSER_FADE_ID)
            .map(|n| n.frame().size.height)
            .unwrap_or(0.0);
        self.transcript
            .sync_floating_composer_occlusion(host, composer_h);
        let changed = self.transcript.sync_jump_pill(host);
        workbench.publish_paged_output_diagnostics(
            self.transcript.paged_output_diagnostics_with_host(host),
        );
        if changed {
            workbench.notify_wakes();
        }
    }

    fn handle_toolbar_action(
        &mut self,
        _host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        action: &LocalToolbarAction,
    ) -> Result<bool> {
        if !self.has_toolbar {
            return Ok(false);
        }
        Ok(AgentRunContainer::handle_toolbar_action(workbench, action))
    }

    fn handle_navigation_entry(
        &mut self,
        _host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        activation: &NavigationActivation,
    ) -> Result<()> {
        workbench.apply_navigation_activation(activation);
        Ok(())
    }
}

pub struct AgentRunContainer;

fn with_native_attachments(
    container: LocalContainer,
    workbench: SharedAgentWorkbench,
) -> LocalContainer {
    use tekes_agent_ui_bindings::LocalAttachment;
    use tekes_ui_app_host::ExternalInput;
    if !workbench.accepts_attachments() {
        return container;
    }
    container
        .on_external_input(COMPOSER_EDITOR_ID, move |host, inputs| {
            if ComposerSurface::composing(host) || inputs.is_empty() {
                return false;
            }
            let Some(run) = workbench.run_binding() else {
                return false;
            };
            let Some(dest) = run.current_destination() else {
                return false;
            };
            if !workbench.attachment_destination_is_current(&dest) {
                return false;
            }
            let inputs = inputs
                .into_iter()
                .map(|source| match source {
                    ExternalInput::File(path) => LocalAttachment::File(path),
                    ExternalInput::Image { media_type, bytes } => {
                        LocalAttachment::Image { media_type, bytes }
                    }
                    ExternalInput::Rejected(message) => LocalAttachment::Rejected(message),
                })
                .collect();
            run.stage_attachments(&dest, inputs)
        })
        .external_drop_target(COMPOSER_CARD_ID)
}

impl AgentRunContainer {
    pub fn build(id: impl Into<String>, workbench: SharedAgentWorkbench) -> Result<LocalContainer> {
        let locale = workbench.locale();
        let adapter = AgentRunAdapter::new(locale, true, false, false);
        let latest_slot = Content::new(
            TRANSCRIPT_LATEST_SLOT_ID,
            StackContent::horizontal(0.0, Vec::new()),
        );
        let centered_latest = StackContent::horizontal(0.0, vec![latest_slot])
            .into_content_with_distribution(RUN_LATEST_ROW_ID, MainAxisDistribution::Center);
        let composer_faded = Content::new(
            RUN_COMPOSER_FADE_ID,
            GradientFadeContent::new(adapter.composer.content_floating(), 28.0, 0.0, 0.94),
        )
        .with_surface("canvas")
        .expect("canvas surface is declared");
        let bottom_dock = Content::new(
            RUN_BOTTOM_DOCK_ID,
            StackContent::vertical(
                Spacing::Tight.value(),
                vec![centered_latest, composer_faded],
            ),
        );
        let root = Content::new(
            RUN_CONTAINER_STACK_ID,
            FloatingOverlayContent::new(
                TranscriptSurface::build_content_for_floating_composer(),
                bottom_dock,
                OverlayAnchor::BottomFill,
                Insets::ZERO,
            ),
        );
        let container = ManagedAgentContainer::build_local(
            id,
            RUN_CONTAINER_SHELL_ID,
            ShortcutLayer::wrap(root),
            workbench.clone(),
            adapter,
            true,
        )?;
        Ok(with_native_attachments(container, workbench)
            .title(locale.text("Conversation", "对话"))
            .switcher_icon("tekes-side-chat")
            .content_padding(0.0))
    }

    pub fn build_toolbar_items(workbench: &SharedAgentWorkbench) -> Vec<LocalToolbarItem> {
        let Some(run) = workbench.run_binding() else {
            return Vec::new();
        };
        if run.endpoint_id() == "unconfigured" {
            return Vec::new();
        }
        let snapshot = run.run_snapshot();
        let destination = draft_destination(&snapshot);
        let locale = workbench.locale();
        let compact = run.compact_toolbar();
        let routed = workbench.routed_draft_harness(&snapshot);
        let harness_menu = build_harness_toolbar_menu(
            workbench,
            run.as_ref(),
            &snapshot,
            locale,
            destination,
            routed.as_deref(),
            compact,
        );
        if routed.is_some() {
            return vec![LocalToolbarItem::Group(
                LocalToolbarGroup::new(RUN_TOOLBAR_SETUP_GROUP_ID, vec![harness_menu])
                    .plain()
                    .overflow(LocalToolbarGroupOverflow::Split),
            )];
        }
        let run_running = snapshot
            .run
            .as_ref()
            .is_some_and(|r| r.phase == tekes_agent_presentation::RunPhase::Running);
        let selected_approval = run.selected_approval_value();
        let approval_options = run.approval_options();
        let preset_name = run.selected_preset();
        let approval_label = if let Some(sel) = selected_approval.as_deref() {
            let raw = approval_options
                .iter()
                .find(|opt| opt.value == sel)
                .map(|opt| opt.label.as_str())
                .unwrap_or(preset_name.as_str());
            localized_approval_label(locale, sel, raw)
        } else if preset_name.trim().is_empty() {
            locale.text("Approval", "审批").to_owned()
        } else {
            preset_name.clone()
        };
        let approval_tone = approval_tone(selected_approval.as_deref().unwrap_or_default());
        let approval_locked = run_running || approval_options.is_empty();
        let approval_entries = if approval_locked {
            Vec::new()
        } else {
            approval_options
                .into_iter()
                .map(|option| MenuEntry::Item {
                    checked: Some(selected_approval.as_ref() == Some(&option.value)),
                    label: localized_approval_label(locale, &option.value, &option.label),
                    value: option.value,
                    disabled: false,
                })
                .collect()
        };
        let approval_tooltip = if run_running {
            format!(
                "{}{approval_label}{}",
                locale.text("Approval: ", "审批："),
                locale.text(" (locked while running)", "（运行中已锁定）")
            )
        } else {
            format!("{}{approval_label}", locale.text("Approval: ", "审批："))
        };
        let approval_menu = LocalToolbarItem::Menu(
            if compact {
                LocalToolbarMenu::new(RUN_TOOLBAR_APPROVAL_CMD, "", approval_entries)
                    .icon(compact_approval_icon(selected_approval.as_deref()))
            } else {
                LocalToolbarMenu::new(RUN_TOOLBAR_APPROVAL_CMD, &approval_label, approval_entries)
            }
            .tooltip(approval_tooltip)
            .enabled(!approval_locked)
            .dropdown_indicator(false)
            .tone(approval_tone),
        );

        let mut setup_items = vec![harness_menu, approval_menu];
        let model_options = run.model_options();
        if !model_options.is_empty() {
            let (model_display, model_tooltip, model_entries) =
                build_model_menu_content(run.as_ref(), &model_options, locale, run_running);
            setup_items.push(LocalToolbarItem::Menu(
                LocalToolbarMenu::new(RUN_TOOLBAR_MODEL_CMD, model_display, model_entries)
                    .tooltip(model_tooltip)
                    .enabled(!run_running)
                    .dropdown_indicator(false)
                    .tone(LocalToolbarTone::Secondary),
            ));

            if let Some(effort_state) = run.effort_toolbar_state() {
                let effort_display = localized_effort_label(locale, &effort_state.active_value);
                let effort_entries: Vec<MenuEntry> = if run_running {
                    Vec::new()
                } else {
                    effort_state
                        .options
                        .iter()
                        .map(|opt| MenuEntry::Item {
                            value: opt.value.clone(),
                            label: localized_effort_label(locale, &opt.value),
                            checked: Some(opt.selected),
                            disabled: false,
                        })
                        .collect()
                };
                let effort_tooltip = if run_running {
                    format!(
                        "{}{effort_display}{}",
                        locale.text("Reasoning Effort: ", "推理强度："),
                        locale.text(" (locked while running)", "（运行中已锁定）")
                    )
                } else {
                    format!(
                        "{}{effort_display}",
                        locale.text("Reasoning Effort: ", "推理强度：")
                    )
                };
                setup_items.push(LocalToolbarItem::Menu(
                    if compact {
                        LocalToolbarMenu::new(RUN_TOOLBAR_EFFORT_CMD, "", effort_entries)
                            .icon(compact_effort_icon(effort_state.active_preset))
                    } else {
                        LocalToolbarMenu::new(
                            RUN_TOOLBAR_EFFORT_CMD,
                            &effort_display,
                            effort_entries,
                        )
                    }
                    .tooltip(effort_tooltip)
                    .enabled(!run_running)
                    .dropdown_indicator(false)
                    .tone(LocalToolbarTone::Secondary),
                ));
            }
        } else {
            use tekes_agent_presentation::ConnectionPhase;
            let (status_label, status_tooltip) = match snapshot.connection.phase {
                ConnectionPhase::Connecting | ConnectionPhase::Reconnecting => (
                    locale.text("Loading models…", "模型加载中…"),
                    locale.text(
                        "Waiting for the endpoint to return its model catalog.",
                        "正在等待端点返回可用模型目录。",
                    ),
                ),
                ConnectionPhase::Failed | ConnectionPhase::Degraded | ConnectionPhase::Stopped => (
                    locale.text("Disconnected", "连接已断开"),
                    locale.text(
                        "Reconnect or open Settings to restore available models.",
                        "请重新连接或在设置中检查连接以恢复模型列表。",
                    ),
                ),
                ConnectionPhase::Connected => (
                    locale.text("No models", "暂无可用模型"),
                    locale.text(
                        "This endpoint has no selectable models. Configure models in Settings or refresh.",
                        "当前端点暂无可选模型，请在设置中配置模型或刷新。",
                    ),
                ),
            };
            setup_items.push(LocalToolbarItem::Button(
                LocalToolbarButton::new(RUN_TOOLBAR_MODEL_STATUS_CMD, status_label)
                    .enabled(false)
                    .tooltip(status_tooltip)
                    .tone(LocalToolbarTone::Secondary),
            ));
        }

        if let Some(ctx) = run.active_context_usage() {
            setup_items.push(LocalToolbarItem::progress_ring(
                RUN_TOOLBAR_CONTEXT_RING_CMD,
                ctx.fraction(),
                format_context_usage_tooltip(locale, &ctx),
            ));
        }

        vec![LocalToolbarItem::Group(
            LocalToolbarGroup::new(RUN_TOOLBAR_SETUP_GROUP_ID, setup_items)
                .plain()
                .overflow(LocalToolbarGroupOverflow::Split)
                .overflow_cluster([RUN_TOOLBAR_MODEL_CMD, RUN_TOOLBAR_EFFORT_CMD]),
        )]
    }

    pub fn handle_toolbar_action(
        workbench: &SharedAgentWorkbench,
        action: &LocalToolbarAction,
    ) -> bool {
        let (Some(run), Some(value)) = (workbench.run_binding(), action.menu_value()) else {
            return false;
        };
        match action.id {
            RUN_TOOLBAR_HARNESS_CMD => {
                let snapshot = run.run_snapshot();
                if let Some(destination) = draft_destination(&snapshot) {
                    if let Some(idx) = AVAILABLE_HARNESSES.iter().position(|&item| item == value) {
                        if !workbench.choose_draft_harness(destination, value) {
                            run.set_harness(idx);
                        }
                        workbench.bump_revision();
                    } else if workbench.shows_session_preset_control()
                        && workbench.routed_draft_harness(&snapshot).is_none()
                    {
                        apply_draft_preset_action(workbench, run.as_ref(), value);
                    }
                }
                true
            }
            RUN_TOOLBAR_MODEL_CMD | RUN_TOOLBAR_EFFORT_CMD
                if workbench
                    .routed_draft_harness(&run.run_snapshot())
                    .is_some() =>
            {
                true
            }
            RUN_TOOLBAR_APPROVAL_CMD | RUN_TOOLBAR_MODEL_CMD | RUN_TOOLBAR_EFFORT_CMD
                if run
                    .run_snapshot()
                    .run
                    .as_ref()
                    .is_some_and(|r| r.phase == tekes_agent_presentation::RunPhase::Running) =>
            {
                true
            }
            RUN_TOOLBAR_APPROVAL_CMD => {
                workbench.request_approval_mode(value);
                true
            }
            RUN_TOOLBAR_MODEL_CMD => {
                if run.select_model_option_key(value) {
                    workbench.bump_revision();
                }
                true
            }
            RUN_TOOLBAR_EFFORT_CMD => {
                if run.select_effort_value(value) {
                    workbench.bump_revision();
                }
                true
            }
            RUN_TOOLBAR_SESSION_PRESET_CMD => {
                let snapshot = run.run_snapshot();
                if workbench.shows_session_preset_control()
                    && draft_destination(&snapshot).is_some()
                    && workbench.routed_draft_harness(&snapshot).is_none()
                {
                    apply_draft_preset_action(workbench, run.as_ref(), value);
                }
                true
            }
            _ => false,
        }
    }

    pub fn follow_latest_in_host(host: &mut ContentHost) {
        TranscriptSurface::follow_latest(host);
    }
}

pub struct TranscriptContainer;

impl TranscriptContainer {
    pub fn build(id: impl Into<String>, workbench: SharedAgentWorkbench) -> Result<LocalContainer> {
        let locale = workbench.locale();
        let adapter = AgentRunAdapter::new(locale, false, true, false);
        let container = ManagedAgentContainer::build_local(
            id,
            tekes_ui_controls::composition::ComponentId(11),
            TranscriptSurface::build_content(),
            workbench,
            adapter,
            false,
        )?;
        Ok(container
            .title(locale.text("Conversation", "对话"))
            .switcher_icon("tekes-side-chat")
            .content_padding(0.0))
    }
}

pub struct ComposerContainer;

impl ComposerContainer {
    pub fn build(id: impl Into<String>, workbench: SharedAgentWorkbench) -> Result<LocalContainer> {
        let locale = workbench.locale();
        let adapter = AgentRunAdapter::new(locale, false, false, true);
        let container = ManagedAgentContainer::build_local(
            id,
            tekes_ui_controls::composition::ComponentId(12),
            ShortcutLayer::wrap(adapter.composer.content()),
            workbench.clone(),
            adapter,
            false,
        )?;
        Ok(with_native_attachments(container, workbench)
            .title(locale.text("Composer", "输入消息"))
            .switcher_icon("tekes-send")
            .content_padding(0.0))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};
    use tekes_agent_components_ui::{TRANSCRIPT_RECONNECT_BTN_ID, TRANSCRIPT_SETTINGS_BTN_ID};
    use tekes_agent_presentation::RunController;
    use tekes_agent_session::SessionRuntime;
    use tekes_agent_ui_bindings::FixtureSessionEndpoint;
    use tekes_ui_controls::composition::{ContentAction, ContentActionKind, ContentActionSource};

    #[tokio::test]
    async fn routed_button_and_return_reach_the_host_while_the_source_is_connecting() {
        use tekes_agent_components_ui::COMPOSER_SEND_BTN_ID;
        let wb = SharedAgentWorkbench::new();
        let runtime = Arc::new(SessionRuntime::spawn(
            "fixture",
            Arc::new(FixtureSessionEndpoint::with_timing(
                Duration::from_secs(60),
                Duration::ZERO,
            )),
        ));
        let controller = Arc::new(RunController::new(runtime.clone()).unwrap());
        let run = RunWorkbenchBinding::new(
            "fixture",
            runtime,
            controller,
            tokio::runtime::Handle::current(),
            wb.wake_hub(),
        );
        wb.attach_run_binding(run.clone());
        wb.begin_new_thread_in_project("fixture", "/project-a", false);
        let dest = run.current_destination().unwrap();
        run.set_draft_text(&dest, "send to Pi".into());
        assert!(!run.run_snapshot().can_submit);
        let sends = Rc::new(Cell::new(0));
        let calls = sends.clone();
        wb.set_draft_harness_hooks(
            |_, _| Some("Pi".into()),
            |_, _, _| {},
            move |wb, request| {
                assert_eq!(request.selection.destination, dest);
                assert_eq!(request.draft.text, "send to Pi");
                assert!(wb.submit_draft_to(&request, "missing", None).is_err());
                calls.set(calls.get() + 1);
            },
        );
        let mut adapter = AgentRunAdapter::new(wb.locale(), false, false, true);
        let mut host = ContentHost::with_actions(adapter.composer.content()).unwrap();
        adapter.sync_from_workbench(&mut host, &wb, ResponsiveWidthMode::Expanded);
        for (target, kind) in [
            (COMPOSER_SEND_BTN_ID, ContentActionKind::Activate),
            (COMPOSER_EDITOR_ID, ContentActionKind::Submit),
        ] {
            let record = ContentActionRecord {
                action: ContentAction {
                    target,
                    kind,
                    source: ContentActionSource::Programmatic,
                },
                mount: host.get(target).unwrap().mount_identity(),
                payload: None,
            };
            adapter.handle_actions(&mut host, &wb, vec![record]);
        }
        assert_eq!(sends.get(), 2);
        assert_eq!(run.draft_snapshot().text, "send to Pi");
        assert!(run.run_snapshot().submissions.is_empty());
    }

    #[tokio::test]
    async fn native_picker_reentry_and_reused_chip_ids_cannot_attach_or_remove_in_another_draft() {
        use tekes_agent_components_ui::{COMPOSER_ATTACH_BTN_ID, COMPOSER_CHIP_BASE};
        use tekes_ui_controls::composition::ComponentId;
        let wb = SharedAgentWorkbench::new();
        let runtime = Arc::new(SessionRuntime::spawn(
            "fixture",
            Arc::new(FixtureSessionEndpoint::new()),
        ));
        let controller = Arc::new(RunController::new(runtime.clone()).unwrap());
        let run = RunWorkbenchBinding::new(
            "fixture",
            runtime,
            controller,
            tokio::runtime::Handle::current(),
            wb.wake_hub(),
        );
        wb.attach_run_binding(run.clone());
        wb.begin_new_thread_in_project("fixture", "/project-a", false);
        let original = run.current_destination().unwrap();
        let selected = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let file = selected.clone();
        let switch = run.clone();
        wb.set_local_files_picker(move |_| {
            switch.select_session(tekes_agent_ui_bindings::SECONDARY_SESSION_ID);
            vec![file.clone()]
        });
        wb.pick_composer_files(original);
        assert!(run.draft_snapshot().artifacts.is_empty());
        wb.begin_new_thread_in_project("fixture", "/project-a", false);
        wb.set_local_files_picker(move |_| {
            vec![
                selected.clone(),
                selected.with_file_name("src").join("run.rs"),
            ]
        });
        let mut adapter = AgentRunAdapter::new(wb.locale(), false, false, true);
        let mut host = ContentHost::with_actions(adapter.composer.content()).unwrap();
        let activate = |host: &ContentHost, target: ComponentId| ContentActionRecord {
            action: ContentAction {
                target,
                kind: ContentActionKind::Activate,
                source: ContentActionSource::Programmatic,
            },
            mount: host.get(target).unwrap().mount_identity(),
            payload: None,
        };
        adapter.sync_from_workbench(&mut host, &wb, ResponsiveWidthMode::Expanded);
        let pick = activate(&host, COMPOSER_ATTACH_BTN_ID);
        adapter.handle_actions(&mut host, &wb, vec![pick]);
        adapter.sync_from_workbench(&mut host, &wb, ResponsiveWidthMode::Expanded);
        let artifacts = run.draft_snapshot().artifacts;
        assert_eq!(artifacts.len(), 2);
        let remove = activate(&host, ComponentId(COMPOSER_CHIP_BASE));
        adapter.handle_actions(&mut host, &wb, vec![remove.clone()]);
        adapter.sync_from_workbench(&mut host, &wb, ResponsiveWidthMode::Expanded);
        adapter.handle_actions(&mut host, &wb, vec![remove]);
        assert_eq!(run.draft_snapshot().artifacts, artifacts[1..]);
    }

    #[tokio::test]
    async fn clean_start_offers_settings_instead_of_demo_setup_or_reconnect() {
        let workbench = SharedAgentWorkbench::new();
        let runtime = Arc::new(SessionRuntime::spawn(
            "unconfigured",
            Arc::new(FixtureSessionEndpoint::with_timing(
                Duration::ZERO,
                Duration::ZERO,
            )),
        ));
        let controller = Arc::new(RunController::new(runtime.clone()).unwrap());
        let run = RunWorkbenchBinding::new(
            "unconfigured",
            runtime,
            controller,
            tokio::runtime::Handle::current(),
            workbench.wake_hub(),
        );
        workbench.attach_run_binding(run);
        let opened = Rc::new(Cell::new(false));
        let flag = opened.clone();
        workbench.set_open_settings_hook(move || flag.set(true));
        assert!(AgentRunContainer::build_toolbar_items(&workbench).is_empty());
        let mut adapter = AgentRunAdapter::new(workbench.locale(), false, true, false);
        let mut host = ContentHost::with_actions(TranscriptSurface::build_content()).unwrap();
        adapter.sync_from_workbench(&mut host, &workbench, ResponsiveWidthMode::Expanded);
        assert!(host.get(TRANSCRIPT_RECONNECT_BTN_ID).is_none());
        let button = host
            .get(TRANSCRIPT_SETTINGS_BTN_ID)
            .expect("mounted settings button");
        let actions = vec![ContentActionRecord {
            action: ContentAction {
                target: TRANSCRIPT_SETTINGS_BTN_ID,
                kind: ContentActionKind::Activate,
                source: ContentActionSource::Programmatic,
            },
            mount: button.mount_identity(),
            payload: None,
        }];
        adapter.handle_actions(&mut host, &workbench, actions);
        assert!(opened.get());
    }

    #[tokio::test]
    async fn empty_handle_actions_skips_run_snapshot_until_text_or_shortcut_mutates() {
        use tekes_ui_controls::composition::TextFieldContent;

        let wb = SharedAgentWorkbench::new();
        let runtime = Arc::new(SessionRuntime::spawn(
            "fixture",
            Arc::new(FixtureSessionEndpoint::with_timing(
                Duration::ZERO,
                Duration::ZERO,
            )),
        ));
        let controller = Arc::new(RunController::new(runtime.clone()).unwrap());
        let run = RunWorkbenchBinding::new(
            "fixture",
            runtime,
            controller,
            tokio::runtime::Handle::current(),
            wb.wake_hub(),
        );
        wb.attach_run_binding(run.clone());
        wb.begin_new_thread_in_project("fixture", "/project-a", false);

        let mut adapter = AgentRunAdapter::new(wb.locale(), true, false, false);
        let latest_slot = Content::new(
            TRANSCRIPT_LATEST_SLOT_ID,
            StackContent::horizontal(0.0, Vec::new()),
        );
        let centered_latest = StackContent::horizontal(0.0, vec![latest_slot])
            .into_content_with_distribution(RUN_LATEST_ROW_ID, MainAxisDistribution::Center);
        let composer_faded = Content::new(
            RUN_COMPOSER_FADE_ID,
            GradientFadeContent::new(adapter.composer.content_floating(), 28.0, 0.0, 0.94),
        )
        .with_surface("canvas")
        .expect("canvas surface is declared");
        let bottom_dock = Content::new(
            RUN_BOTTOM_DOCK_ID,
            StackContent::vertical(
                Spacing::Tight.value(),
                vec![centered_latest, composer_faded],
            ),
        );
        let root = Content::new(
            RUN_CONTAINER_STACK_ID,
            FloatingOverlayContent::new(
                TranscriptSurface::build_content_for_floating_composer(),
                bottom_dock,
                OverlayAnchor::BottomFill,
                Insets::ZERO,
            ),
        );
        let mut host = ContentHost::with_actions(ShortcutLayer::wrap(root)).unwrap();
        adapter.sync_from_workbench(&mut host, &wb, ResponsiveWidthMode::Expanded);

        // Idle empty-action passes (e.g. passive mouse move / no-op event) skip run_snapshot().
        for _ in 0..5 {
            adapter.handle_actions(&mut host, &wb, Vec::new());
            adapter.drain_deferred_intents(&mut host, &wb);
        }
        assert_eq!(adapter.handle_actions_snapshot_count, 0);

        // Typing into the editor without emitting a ContentActionRecord wakes handle_actions().
        host.get_mut(COMPOSER_EDITOR_ID)
            .and_then(|node| node.component_mut::<TextFieldContent>())
            .expect("composer text field")
            .insert_text("hello", None);
        adapter.handle_actions(&mut host, &wb, Vec::new());
        assert_eq!(adapter.handle_actions_snapshot_count, 1);
        assert_eq!(run.draft_snapshot().text, "hello");

        // Subsequent empty passes go right back to skipping run_snapshot().
        adapter.handle_actions(&mut host, &wb, Vec::new());
        adapter.handle_actions(&mut host, &wb, Vec::new());
        assert_eq!(adapter.handle_actions_snapshot_count, 1);

        // Transcript-only containers also skip run_snapshot() on empty records.
        let mut transcript_only = AgentRunAdapter::new(wb.locale(), false, true, false);
        let mut transcript_host =
            ContentHost::with_actions(TranscriptSurface::build_content()).unwrap();
        transcript_only.sync_from_workbench(
            &mut transcript_host,
            &wb,
            ResponsiveWidthMode::Expanded,
        );
        transcript_only.handle_actions(&mut transcript_host, &wb, Vec::new());
        assert_eq!(transcript_only.handle_actions_snapshot_count, 0);
    }

    #[test]
    fn toolbar_items_caches_unchanged_revisions_and_invalidates_on_state_change() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let wb = SharedAgentWorkbench::new();
        let runtime = {
            let _guard = rt.enter();
            Arc::new(SessionRuntime::spawn(
                "fixture",
                Arc::new(FixtureSessionEndpoint::with_timing(
                    Duration::ZERO,
                    Duration::ZERO,
                )),
            ))
        };
        rt.block_on(runtime.wait_ready(Duration::from_secs(5)))
            .unwrap();
        let (controller, run) = {
            let _guard = rt.enter();
            let controller = Arc::new(RunController::new(runtime.clone()).unwrap());
            let run = RunWorkbenchBinding::new(
                "fixture",
                runtime.clone(),
                controller.clone(),
                rt.handle().clone(),
                wb.wake_hub(),
            );
            (controller, run)
        };
        let _ = (runtime, controller);
        run.refresh_controls_blocking();
        wb.attach_run_binding(run.clone());
        wb.begin_new_thread_in_project("fixture", "/project-a", false);

        let mut adapter = AgentRunAdapter::new(wb.locale(), true, false, false);
        let first = adapter
            .toolbar_items(&wb)
            .expect("initial toolbar items should be built");
        assert_eq!(first.len(), 1);
        let LocalToolbarItem::Group(first_group) = &first[0] else {
            panic!("expected single compact setup group");
        };
        assert_eq!(first_group.items.len(), 3);
        assert_eq!(adapter.toolbar_build_count, 1);

        // Unchanged passive frames return None so AppHost retains existing items without cloning.
        assert!(adapter.toolbar_items(&wb).is_none());
        assert!(adapter.toolbar_items(&wb).is_none());
        assert_eq!(adapter.toolbar_build_count, 1);

        // Model/effort change invalidates the cache.
        run.set_model(1);
        assert!(adapter.toolbar_items(&wb).is_some());
        assert_eq!(adapter.toolbar_build_count, 2);
        assert!(adapter.toolbar_items(&wb).is_none());

        // Workbench preset control toggle invalidates the cache.
        wb.set_shows_session_preset_control(true);
        let with_preset = adapter
            .toolbar_items(&wb)
            .expect("preset toggle invalidates toolbar cache");
        assert_eq!(with_preset.len(), 1);
        let LocalToolbarItem::Group(preset_group) = &with_preset[0] else {
            panic!("expected single compact setup group");
        };
        assert_eq!(preset_group.items.len(), 3);
        assert!(
            !preset_group
                .items
                .iter()
                .any(|item| item.id() == RUN_TOOLBAR_SESSION_PRESET_CMD)
        );
        assert_eq!(adapter.toolbar_build_count, 3);
        assert!(adapter.toolbar_items(&wb).is_none());

        // Locale change invalidates the cache even without a workbench revision bump.
        wb.set_locale(crate::AgentLocale::ZhHans);
        assert!(adapter.toolbar_items(&wb).is_some());
        assert_eq!(adapter.toolbar_build_count, 4);
        assert!(adapter.toolbar_items(&wb).is_none());

        // Routed draft harness change invalidates the cache.
        wb.set_draft_harness_hooks(|_, _| Some("Pi".to_owned()), |_, _, _| {}, |_, _| {});
        let routed = adapter
            .toolbar_items(&wb)
            .expect("routed harness invalidates toolbar cache");
        assert_eq!(routed.len(), 1);
        let LocalToolbarItem::Group(routed_group) = &routed[0] else {
            panic!("expected single compact setup group");
        };
        assert_eq!(routed_group.items.len(), 1);
        assert_eq!(adapter.toolbar_build_count, 5);
    }

    #[test]
    fn run_header_groups_text_only_controls_with_split_overflow_and_elevated_tone() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let wb = SharedAgentWorkbench::new();
        let runtime = {
            let _guard = rt.enter();
            Arc::new(SessionRuntime::spawn(
                "fixture",
                Arc::new(FixtureSessionEndpoint::with_timing(
                    Duration::ZERO,
                    Duration::ZERO,
                )),
            ))
        };
        rt.block_on(runtime.wait_ready(Duration::from_secs(5)))
            .unwrap();
        let (controller, run) = {
            let _guard = rt.enter();
            let controller = Arc::new(RunController::new(runtime.clone()).unwrap());
            let run = RunWorkbenchBinding::new(
                "fixture",
                runtime.clone(),
                controller.clone(),
                rt.handle().clone(),
                wb.wake_hub(),
            );
            (controller, run)
        };
        let _ = (runtime, controller);
        wb.attach_run_binding(run.clone());
        wb.set_shows_session_preset_control(true);
        wb.begin_new_thread_in_project("fixture", "/project-a", false);
        run.set_model(0);
        run.set_effort(1);
        assert!(!run.has_model_selection());

        let items = AgentRunContainer::build_toolbar_items(&wb);
        assert_eq!(items.len(), 1);
        let LocalToolbarItem::Group(group) = &items[0] else {
            panic!("expected single compact setup group");
        };
        assert_eq!(group.id, RUN_TOOLBAR_SETUP_GROUP_ID);
        assert!(group.plain);
        assert_eq!(group.overflow, LocalToolbarGroupOverflow::Split);
        assert_eq!(
            group.overflow_clusters,
            vec![vec![RUN_TOOLBAR_MODEL_CMD, RUN_TOOLBAR_EFFORT_CMD]]
        );
        assert_eq!(group.items.len(), 3);

        // 1) Merged Harness menu: text-only enabled menu in draft (no icon, no dropdown indicator, no fake Coding).
        let LocalToolbarItem::Menu(harness) = &group.items[0] else {
            panic!("expected Harness menu");
        };
        assert_eq!(harness.id, RUN_TOOLBAR_HARNESS_CMD);
        assert_eq!(harness.title, run.selected_harness());
        assert!(harness.enabled);
        assert!(!harness.read_only);
        assert!(harness.icon.is_none());
        assert!(!harness.dropdown_indicator);
        assert!(
            !harness
                .tooltip
                .as_deref()
                .is_some_and(|t| t.contains("Coding"))
        );
        assert!(
            !group
                .items
                .iter()
                .any(|item| item.id() == RUN_TOOLBAR_SESSION_PRESET_CMD)
        );

        // 2) Approval: text-only menu with warning tone when elevated.
        let LocalToolbarItem::Menu(approval) = &group.items[1] else {
            panic!("expected Approval menu");
        };
        assert_eq!(approval.id, RUN_TOOLBAR_APPROVAL_CMD);
        assert!(!approval.title.trim().is_empty());
        assert!(approval.enabled);
        assert!(approval.icon.is_none());
        assert!(!approval.dropdown_indicator);
        assert_eq!(approval.tone, LocalToolbarTone::Secondary);

        // 3) Empty-catalog fixture renders a disabled non-menu status button.
        let LocalToolbarItem::Button(status_btn) = &group.items[2] else {
            panic!("expected non-menu model status button when catalog is empty");
        };
        assert_eq!(status_btn.id, RUN_TOOLBAR_MODEL_STATUS_CMD);
        assert!(!status_btn.enabled);
        assert_eq!(status_btn.title, "No models");
        assert!(status_btn.tooltip.is_some());

        // Elevate approval to danger-full-access and verify Warning semantic tone.
        wb.set_full_access_confirmation(|| true);
        wb.request_approval_mode("danger-full-access");
        let elevated = AgentRunContainer::build_toolbar_items(&wb);
        let LocalToolbarItem::Group(elevated_group) = &elevated[0] else {
            panic!("expected setup group");
        };
        let LocalToolbarItem::Menu(elevated_approval) = &elevated_group.items[1] else {
            panic!("expected Approval menu");
        };
        assert_eq!(elevated_approval.title, "Full Access");
        assert!(elevated_approval.icon.is_none());
        assert!(!elevated_approval.dropdown_indicator);
        assert_eq!(elevated_approval.tone, LocalToolbarTone::Warning);
    }

    #[test]
    fn draft_preset_stays_in_top_toolbar_without_duplicating_above_composer() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let wb = SharedAgentWorkbench::new();
        wb.set_shows_session_preset_control(true);
        let runtime = {
            let _guard = rt.enter();
            Arc::new(SessionRuntime::spawn(
                "fixture",
                Arc::new(FixtureSessionEndpoint::with_timing(
                    Duration::ZERO,
                    Duration::ZERO,
                )),
            ))
        };
        rt.block_on(runtime.wait_ready(Duration::from_secs(5)))
            .unwrap();
        let controller = {
            let _guard = rt.enter();
            Arc::new(RunController::new(Arc::clone(&runtime)).unwrap())
        };
        let run = {
            let _guard = rt.enter();
            Arc::new(RunWorkbenchBinding::new(
                "fixture",
                runtime,
                controller,
                rt.handle().clone(),
                wb.wake_hub(),
            ))
        };
        wb.attach_run_binding(Arc::clone(&run));
        wb.begin_new_thread_for_active_project();
        assert!(run.is_new_thread_draft());

        let items = AgentRunContainer::build_toolbar_items(&wb);
        assert!(
            items.iter().any(|item| matches!(
                item,
                LocalToolbarItem::Group(g)
                    if g.items.iter().any(|m| matches!(m, LocalToolbarItem::Menu(m) if m.id == RUN_TOOLBAR_HARNESS_CMD))
                        && !g.items.iter().any(|m| m.id() == RUN_TOOLBAR_SESSION_PRESET_CMD)
            )),
            "expected merged Harness menu without separate Session Preset item in top toolbar setup group"
        );

        let mut container = AgentRunContainer::build("run", wb).unwrap();
        container.with_host(&mut |h| {
            assert!(
                h.get(tekes_agent_components_ui::COMPOSER_DRAFT_PROJECT_MENU_ID)
                    .is_some(),
                "expected Project chip above draft composer"
            );
            assert!(
                h.get(tekes_agent_components_ui::COMPOSER_DRAFT_PRESET_MENU_ID)
                    .is_none(),
                "draft composer must not duplicate Session Preset menu above input"
            );
            assert!(
                h.get(tekes_agent_components_ui::COMPOSER_DRAFT_PRESET_LABEL_ID)
                    .is_none(),
                "draft composer must not mount Preset label above input"
            );
        });
    }

    #[derive(Default)]
    pub(crate) struct TestTextRenderer;
    impl tekes_ui_controls::TextSurfaceTextRenderer for TestTextRenderer {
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
    impl tekes_ui_controls::TextSurfaceHost for TestTextRenderer {
        fn shape_surface(
            &mut self,
            text: &str,
            role: tekes_ui_tokens::proposal::TextRole,
            _width: Option<f32>,
        ) -> Rc<tekes_ui_text::Paragraph> {
            use tekes_ui_scene::FontKey;
            use tekes_ui_text::{FontInfo, Line, Paragraph, ShapedGlyph, ShapedRun};
            let line_height = f64::from(role.style().line_height.max(14.0));
            let ascent = line_height * 0.8;
            let descent = line_height - ascent;
            let font_key = FontKey(1);
            let mut lines = Vec::new();
            let mut y = 0.0;
            let mut utf16 = 0usize;
            let mut byte = 0usize;
            let mut max_w = 0.0_f64;
            for segment in text.split_inclusive('\n') {
                let has_nl = segment.ends_with('\n');
                let len_utf16 = segment.encode_utf16().count();
                let end_utf16 = utf16 + len_utf16;
                let end_byte = byte + segment.len();
                let mut glyphs = Vec::new();
                let mut carets = Vec::new();
                let mut x = 0.0;
                let mut cur_u16 = utf16;
                for ch in segment.chars() {
                    carets.push((cur_u16, x));
                    if ch != '\n' {
                        glyphs.push(ShapedGlyph {
                            id: ch as u16,
                            x,
                            y: 0.0,
                            utf16_index: cur_u16,
                            cluster_utf16: cur_u16..cur_u16 + ch.len_utf16(),
                        });
                        x += 8.0;
                    }
                    cur_u16 += ch.len_utf16();
                }
                carets.push((end_utf16, x));
                max_w = max_w.max(x);
                lines.push(Line {
                    index: lines.len(),
                    utf16: utf16..end_utf16,
                    bytes: byte..end_byte,
                    ascent,
                    descent,
                    leading: 0.0,
                    height: line_height,
                    top: y,
                    baseline_y: y + ascent,
                    width: x,
                    width_trimmed: x,
                    runs: if glyphs.is_empty() {
                        Vec::new()
                    } else {
                        vec![ShapedRun {
                            font: font_key,
                            utf16: utf16..end_utf16,
                            glyphs,
                        }]
                    },
                    carets,
                    graphemes: Vec::new(),
                    has_newline: has_nl,
                });
                y += line_height;
                utf16 = end_utf16;
                byte = end_byte;
            }
            if lines.is_empty() || text.ends_with('\n') {
                lines.push(Line {
                    index: lines.len(),
                    utf16: utf16..utf16,
                    bytes: byte..byte,
                    ascent,
                    descent,
                    leading: 0.0,
                    height: line_height,
                    top: y,
                    baseline_y: y + ascent,
                    width: 0.0,
                    width_trimmed: 0.0,
                    runs: Vec::new(),
                    carets: vec![(utf16, 0.0)],
                    graphemes: Vec::new(),
                    has_newline: false,
                });
                y += line_height;
            }
            Rc::new(Paragraph {
                lines,
                height: y.max(line_height),
                width: max_w,
                default_line_height: line_height,
                fonts: vec![FontInfo {
                    key: font_key,
                    post_script_name: "TestFont".into(),
                    size: f64::from(role.style().size),
                    is_color: false,
                }],
                utf16_len: text.encode_utf16().count(),
            })
        }
    }
    impl tekes_ui_controls::layout_view::IconRenderer for TestTextRenderer {
        fn draw_icon(
            &mut self,
            _: &mut tekes_ui_scene::Scene,
            _: &str,
            _: tekes_ui_scene::Rect,
            _: tekes_ui_tokens::Rgba,
        ) {
        }
        fn prepare_icon(
            &mut self,
            _: &str,
            _: f32,
            _: f32,
            _: tekes_ui_tokens::Rgba,
        ) -> std::result::Result<
            tekes_ui_controls::composition::IconImage,
            tekes_ui_controls::composition::IconRenderError,
        > {
            Ok(tekes_ui_controls::composition::IconImage::new(
                tekes_ui_scene::ImageId(1),
                Rc::new(()),
            ))
        }
    }
    impl tekes_ui_controls::ButtonTextRenderer for TestTextRenderer {
        fn measure(
            &mut self,
            text: &str,
            role: tekes_ui_tokens::proposal::TextRole,
            width: f32,
        ) -> tekes_ui_scene::Size {
            let p =
                tekes_ui_controls::TextSurfaceHost::shape_surface(self, text, role, Some(width));
            tekes_ui_scene::Size::new((p.width as f32).min(width), p.height as f32)
        }
        fn draw(
            &mut self,
            _scene: &mut tekes_ui_scene::Scene,
            _text: &str,
            _role: tekes_ui_tokens::proposal::TextRole,
            _frame: tekes_ui_scene::Rect,
            _align: tekes_ui_controls::ButtonTextAlign,
            _ink: tekes_ui_tokens::Rgba,
        ) {
        }
        fn text_surface_host(&mut self) -> Option<&mut dyn tekes_ui_controls::TextSurfaceHost> {
            Some(self)
        }
        fn icon_renderer(
            &mut self,
        ) -> Option<&mut dyn tekes_ui_controls::layout_view::IconRenderer> {
            Some(self)
        }
    }

    fn pointer_click_and_handle(
        host: &mut ContentHost,
        adapter: &mut AgentRunAdapter,
        wb: &SharedAgentWorkbench,
        text: &mut TestTextRenderer,
        bounds: tekes_ui_scene::Rect,
        point: tekes_ui_scene::Point,
    ) {
        use tekes_ui_controls::composition::{
            ContentEvent, PointerButton, PointerEvent, PointerPhase,
        };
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
        let records = host.drain_action_records();
        adapter.handle_actions(host, wb, records);
        if host.has_visual_changes() {
            host.render(
                &mut tekes_ui_scene::Scene::new(),
                text,
                bounds,
                bounds,
                tekes_ui_tokens::Theme::LIGHT.into(),
            )
            .expect("re-render after visual change");
        }
    }

    #[tokio::test]
    async fn agent_run_footnote_buttons_work_end_to_end_with_real_pointer_clicks() {
        use tekes_agent_components_ui::{
            TRANSCRIPT_COPY_BTN_ID, TRANSCRIPT_COPY_ICON_ID, TRANSCRIPT_FORK_BTN_ID,
            TRANSCRIPT_TURN_BASE, TRANSCRIPT_UP_BTN_ID, TRANSCRIPT_UP_ICON_ID,
        };
        use tekes_ui_controls::composition::{Button, ComponentId, IconContent};
        use tekes_ui_scene::{Rect, Scene};

        let wb = SharedAgentWorkbench::new();
        let copied = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let copied_hook = Arc::clone(&copied);
        wb.set_clipboard_hook(move |text| {
            copied_hook.lock().unwrap().push(text.to_owned());
        });

        let runtime = Arc::new(SessionRuntime::spawn(
            "fixture",
            Arc::new(FixtureSessionEndpoint::with_timing(
                Duration::ZERO,
                Duration::ZERO,
            )),
        ));
        runtime.wait_ready(Duration::from_secs(5)).await.unwrap();
        let controller = Arc::new(RunController::new(Arc::clone(&runtime)).unwrap());
        let run = Arc::new(RunWorkbenchBinding::new(
            "fixture",
            runtime,
            controller,
            tokio::runtime::Handle::current(),
            wb.wake_hub(),
        ));
        wb.attach_run_binding(Arc::clone(&run));
        let secondary = tekes_agent_contract::SessionAddress {
            endpoint_id: "fixture".into(),
            session_id: tekes_agent_ui_bindings::SECONDARY_SESSION_ID.into(),
        };
        wb.select_session(secondary.clone());

        // Wait until secondary session history finishes loading.
        for _ in 0..100 {
            let snap = run.run_snapshot();
            if snap
                .transcript
                .items
                .iter()
                .any(|i| !i.is_provisional && i.text.contains("子代理已启动"))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            run.run_snapshot()
                .transcript
                .items
                .iter()
                .any(|i| i.text.contains("子代理已启动")),
            "expected secondary session history to load"
        );

        let mut adapter = AgentRunAdapter::new(wb.locale(), true, false, false);
        let latest_slot = Content::new(
            TRANSCRIPT_LATEST_SLOT_ID,
            StackContent::horizontal(0.0, Vec::new()),
        );
        let centered_latest = StackContent::horizontal(0.0, vec![latest_slot])
            .into_content_with_distribution(RUN_LATEST_ROW_ID, MainAxisDistribution::Center);
        let composer_faded = Content::new(
            RUN_COMPOSER_FADE_ID,
            GradientFadeContent::new(adapter.composer.content_floating(), 28.0, 0.0, 0.94),
        )
        .with_surface("canvas")
        .expect("canvas surface is declared");
        let bottom_dock = Content::new(
            RUN_BOTTOM_DOCK_ID,
            StackContent::vertical(
                Spacing::Tight.value(),
                vec![centered_latest, composer_faded],
            ),
        );
        let root = Content::new(
            RUN_CONTAINER_STACK_ID,
            FloatingOverlayContent::new(
                TranscriptSurface::build_content_for_floating_composer(),
                bottom_dock,
                OverlayAnchor::BottomFill,
                Insets::ZERO,
            ),
        );
        let shell = tekes_agent_components_ui::AgentContainerShell::new(
            ShortcutLayer::wrap(root),
            Rc::new(Cell::new(true)),
            Rc::new(Cell::new(0.0)),
            Rc::new(Cell::new(ResponsiveWidthMode::Expanded)),
        );
        let mut host = ContentHost::with_actions(Content::new(RUN_CONTAINER_SHELL_ID, shell))
            .expect("agent run host");
        let bounds = Rect::new(0.0, 0.0, 900.0, 760.0);
        let mut text = TestTextRenderer;
        let render = |h: &mut ContentHost, t: &mut TestTextRenderer| {
            h.render(
                &mut Scene::new(),
                t,
                bounds,
                bounds,
                tekes_ui_tokens::Theme::LIGHT.into(),
            )
            .expect("render agent run");
        };

        adapter.sync_from_workbench(&mut host, &wb, ResponsiveWidthMode::Expanded);
        render(&mut host, &mut text);
        // Focus Composer editor so we prove footnote clicks preserve editor focus.
        assert!(host.focus(Some(COMPOSER_EDITOR_ID), true));
        assert_eq!(host.focused(), Some(COMPOSER_EDITOR_ID));

        // 1. Copy output footnote button.
        let copy_center = host.get(TRANSCRIPT_COPY_BTN_ID).unwrap().frame().center();
        pointer_click_and_handle(&mut host, &mut adapter, &wb, &mut text, bounds, copy_center);
        assert_eq!(
            copied.lock().unwrap().as_slice(),
            &["子代理已启动并完成初步边界扫描，可在 Summary 或 Tasks 中点击查看只读执行轨迹。"]
        );
        assert_eq!(
            host.focused(),
            Some(COMPOSER_EDITOR_ID),
            "Copy click must keep Composer focused"
        );
        assert_eq!(
            host.get(TRANSCRIPT_COPY_ICON_ID)
                .and_then(|n| n.component::<IconContent>())
                .expect("copy icon")
                .glyph()
                .name,
            "tekes-confirm"
        );

        // 2. Thumbs Up toggle ON (`feedback.put`) then OFF (`feedback.delete`).
        let up_center = host.get(TRANSCRIPT_UP_BTN_ID).unwrap().frame().center();
        pointer_click_and_handle(&mut host, &mut adapter, &wb, &mut text, bounds, up_center);
        assert_eq!(
            host.get(TRANSCRIPT_UP_ICON_ID)
                .and_then(|n| n.component::<IconContent>())
                .unwrap()
                .glyph()
                .name,
            "tekes-thumbs-up-fill"
        );
        assert!(
            host.get(TRANSCRIPT_UP_BTN_ID)
                .and_then(|n| n.component::<Button>())
                .unwrap()
                .is_selected()
        );
        for _ in 0..100 {
            let ratings = run.turn_feedback_ratings(&run.run_snapshot());
            if !ratings.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
        adapter.sync_from_workbench(&mut host, &wb, ResponsiveWidthMode::Expanded);
        render(&mut host, &mut text);
        assert_eq!(
            host.get(TRANSCRIPT_UP_ICON_ID)
                .and_then(|n| n.component::<IconContent>())
                .unwrap()
                .glyph()
                .name,
            "tekes-thumbs-up-fill"
        );

        pointer_click_and_handle(&mut host, &mut adapter, &wb, &mut text, bounds, up_center);
        for _ in 0..100 {
            let ratings = run.turn_feedback_ratings(&run.run_snapshot());
            if ratings.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
        adapter.sync_from_workbench(&mut host, &wb, ResponsiveWidthMode::Expanded);
        render(&mut host, &mut text);
        assert_eq!(
            host.get(TRANSCRIPT_UP_ICON_ID)
                .and_then(|n| n.component::<IconContent>())
                .unwrap()
                .glyph()
                .name,
            "tekes-thumbs-up"
        );
        assert!(
            !host
                .get(TRANSCRIPT_UP_BTN_ID)
                .and_then(|n| n.component::<Button>())
                .unwrap()
                .is_selected()
        );

        // 3. Edit input footnote button loads user prompt into Composer and focuses editor.
        let edit_btn_id = ComponentId(TRANSCRIPT_TURN_BASE + 22);
        let edit_center = host.get(edit_btn_id).unwrap().frame().center();
        pointer_click_and_handle(&mut host, &mut adapter, &wb, &mut text, bounds, edit_center);
        assert_eq!(
            run.draft_snapshot().text,
            "请派发只读子代理检查工作区服务权限，并汇总摘要。"
        );
        assert_eq!(host.focused(), Some(COMPOSER_EDITOR_ID));

        // 4. Fork output footnote button calls `session.fork` and navigates to the forked session.
        let fork_center = host.get(TRANSCRIPT_FORK_BTN_ID).unwrap().frame().center();
        pointer_click_and_handle(&mut host, &mut adapter, &wb, &mut text, bounds, fork_center);
        let mut navigated = false;
        for _ in 0..100 {
            adapter.drain_deferred_intents(&mut host, &wb);
            if let Some(active) = wb.active_session()
                && active != secondary
            {
                navigated = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            navigated,
            "Fork click must create a forked session and navigate to it"
        );
    }

    #[test]
    fn agent_run_container_mounts_floating_composer_gradient_fade_and_latest_slot() {
        let wb = SharedAgentWorkbench::new();
        let mut container = AgentRunContainer::build("run-floating", wb).expect("run container");
        let mut visited = false;
        container.with_host(&mut |host| {
            visited = true;
            let overlay = host
                .get(RUN_CONTAINER_STACK_ID)
                .and_then(|n| n.component::<FloatingOverlayContent>())
                .expect("RUN_CONTAINER_STACK_ID must be FloatingOverlayContent");
            assert_eq!(overlay.anchor(), OverlayAnchor::BottomFill);
            assert!(
                host.get(RUN_COMPOSER_FADE_ID)
                    .and_then(|n| n.component::<GradientFadeContent>())
                    .is_some(),
                "composer must be wrapped in GradientFadeContent"
            );
            assert!(
                host.get(TRANSCRIPT_LATEST_SLOT_ID).is_some(),
                "TRANSCRIPT_LATEST_SLOT_ID must remain mounted above the floating composer"
            );
        });
        assert!(visited);
    }
}
