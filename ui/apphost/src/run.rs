//! Core Agent Run containers (`AgentRunContainer` combining Transcript + Composer,
//! plus split `TranscriptContainer` and `ComposerContainer` for custom layouts).

use crate::{AgentContainerAdapter, ManagedAgentContainer, SharedAgentWorkbench};
use anyhow::Result;
use std::sync::Arc;
use tekes_agent_components_ui::{
    ComposerIntent, ComposerSurface, DraftProjectBarModel, DraftProjectOption,
    DraftSessionPresetBarModel, DraftSessionPresetOption, RUN_CONTAINER_SHELL_ID,
    RUN_CONTAINER_STACK_ID, ResponsiveWidthMode, TRANSCRIPT_ROOT_ID, TranscriptIntent,
    TranscriptSurface,
};
use tekes_agent_presentation::{ActionablePrompt, ComposerDestination};
use tekes_agent_ui_bindings::{
    AVAILABLE_HARNESSES, ArtifactOpenRequest, ChildRunOpenRequest, RunWorkbenchBinding,
    SessionPresetCatalogStatus,
};
use tekes_ui_app_host::{
    LocalContainer, LocalToolbarAction, LocalToolbarGroup, LocalToolbarGroupOverflow,
    LocalToolbarItem, LocalToolbarMenu, LocalToolbarTone, NavigationActivation,
};
use tekes_ui_controls::composition::{
    Content, ContentActionRecord, ContentHost, MenuEntry, StackContent,
};
use tekes_ui_tokens::Spacing;

pub const FOCUS_SWITCH_COMMAND: u64 = 9001;
pub const RUN_TOOLBAR_SETUP_GROUP_ID: u64 = 9100;
pub const RUN_TOOLBAR_HARNESS_CMD: u64 = 9101;
pub const RUN_TOOLBAR_APPROVAL_CMD: u64 = 9102;
pub const RUN_TOOLBAR_MODEL_CMD: u64 = 9103;
pub const RUN_TOOLBAR_EFFORT_CMD: u64 = 9104;
pub const RUN_TOOLBAR_SESSION_PRESET_CMD: u64 = 9105;

struct AgentRunAdapter {
    transcript: TranscriptSurface,
    composer: ComposerSurface,
    has_toolbar: bool,
    transcript_only: bool,
    composer_only: bool,
}

impl AgentRunAdapter {
    fn new(has_toolbar: bool, transcript_only: bool, composer_only: bool) -> Self {
        Self {
            transcript: TranscriptSurface::new(),
            composer: ComposerSurface::new(),
            has_toolbar,
            transcript_only,
            composer_only,
        }
    }

    fn catalog_index(catalog: &[&str], name: &str) -> usize {
        catalog.iter().position(|item| *item == name).unwrap_or(0)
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

fn approval_icon_and_tone(preset_name: &str) -> (&'static str, LocalToolbarTone) {
    match preset_name {
        "Read Only" | "read-only" | "Deny Tools" | "deny-tools" => {
            ("tekes-access-read", LocalToolbarTone::Secondary)
        }
        "Full Access" | "danger-full-access" | "Allow Tools" | "allow-tools" => {
            ("tekes-access-full", LocalToolbarTone::Warning)
        }
        _ => ("tekes-access-workspace", LocalToolbarTone::Secondary),
    }
}

fn catalog_menu_entries(catalog: &[&str], selected_idx: usize, disabled: bool) -> Vec<MenuEntry> {
    catalog
        .iter()
        .enumerate()
        .map(|(idx, &label)| MenuEntry::Item {
            value: label.to_owned(),
            label: label.to_owned(),
            checked: Some(idx == selected_idx),
            disabled,
        })
        .collect()
}

fn build_draft_session_preset_bar(run: &RunWorkbenchBinding) -> DraftSessionPresetBarModel {
    let selected_id = run.selected_draft_session_preset_id();
    let active_label = run.selected_draft_session_preset_label();
    let stale_notice = run.draft_preset_stale_notice();
    match run.session_preset_catalog_status() {
        SessionPresetCatalogStatus::Ready { choices, .. } => DraftSessionPresetBarModel {
            active_label,
            selected_id: selected_id.clone(),
            options: choices
                .into_iter()
                .map(|c| {
                    let selected = selected_id.as_deref() == Some(c.id.as_str());
                    DraftSessionPresetOption {
                        id: c.id,
                        title: c.title,
                        description: c.description,
                        selected,
                    }
                })
                .collect(),
            unavailable_or_error: stale_notice,
            can_refresh: true,
        },
        SessionPresetCatalogStatus::Stale { reason, choices } => DraftSessionPresetBarModel {
            active_label,
            selected_id: selected_id.clone(),
            options: choices
                .into_iter()
                .map(|c| {
                    let selected = selected_id.as_deref() == Some(c.id.as_str());
                    DraftSessionPresetOption {
                        id: c.id,
                        title: c.title,
                        description: c.description,
                        selected,
                    }
                })
                .collect(),
            unavailable_or_error: Some(reason),
            can_refresh: true,
        },
        SessionPresetCatalogStatus::Loading => DraftSessionPresetBarModel {
            active_label,
            selected_id,
            options: Vec::new(),
            unavailable_or_error: Some("Loading presets…".to_owned()),
            can_refresh: false,
        },
        SessionPresetCatalogStatus::Unavailable { reason } => DraftSessionPresetBarModel {
            active_label,
            selected_id,
            options: Vec::new(),
            unavailable_or_error: Some(reason),
            can_refresh: false,
        },
        SessionPresetCatalogStatus::Failed { reason } => DraftSessionPresetBarModel {
            active_label,
            selected_id,
            options: Vec::new(),
            unavailable_or_error: Some(reason),
            can_refresh: true,
        },
    }
}

impl AgentContainerAdapter for AgentRunAdapter {
    fn sync_from_workbench(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        width_mode: ResponsiveWidthMode,
    ) {
        let navigation_confirmed = workbench.navigation_actions_allowed();
        workbench.pump_composer_requests();
        let Some(run) = workbench.run_binding() else {
            return;
        };
        let mut snapshot = run.run_snapshot();
        if !navigation_confirmed && snapshot.can_submit {
            Arc::make_mut(&mut snapshot).can_submit = false;
        }
        if !self.composer_only {
            let active_session = run.current_scope().map(|scope| scope.session_id);
            let session_error = run.error_for_session(active_session.as_deref());
            self.transcript.set_session_error(session_error);
            self.transcript
                .set_navigation_notice(workbench.navigation_notice());
            self.transcript
                .set_history_cached(run.selected_history_cached());
            self.transcript
                .set_can_reconnect(run.endpoint_id() != "unconfigured");
            self.transcript
                .set_default_expand_thinking(workbench.expand_thinking_default());
            let actionables: Vec<ActionablePrompt> = run.actionables_for(&snapshot);
            self.transcript
                .sync(host, &snapshot, &actionables, width_mode);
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
                Some(DraftProjectBarModel {
                    active_label,
                    active_path,
                    options,
                    supports_host_folder_picker: run.supports_host_directory_picker(),
                    session_preset: workbench
                        .shows_session_preset_control()
                        .then(|| build_draft_session_preset_bar(run.as_ref())),
                })
            } else {
                None
            };
            self.composer
                .sync_with_draft_projects(host, &snapshot, draft_bar.as_ref(), width_mode);
        }
    }

    fn drain_deferred_intents(&mut self, host: &mut ContentHost, workbench: &SharedAgentWorkbench) {
        if self.composer_only {
            return;
        }
        let Some(run) = workbench.run_binding() else {
            return;
        };
        let links = self.transcript.drain_link_actions(host);
        if !workbench.navigation_actions_allowed() {
            return;
        }
        for intent in links {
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
        let Some(run) = workbench.run_binding() else {
            return;
        };
        let snapshot = run.run_snapshot();

        if !self.composer_only {
            for intent in self.transcript.handle_actions(host, &snapshot, &records) {
                match intent {
                    TranscriptIntent::LoadEarlier(scope) => run.load_earlier(&scope),
                    TranscriptIntent::RespondActionable {
                        scope,
                        actionable_id,
                        revision,
                        choice_index,
                    } => {
                        let actionables = run.actionables_for(&snapshot);
                        if let Some(prompt) = actionables.iter().find(|p| p.id() == actionable_id)
                            && let Some(choice) = prompt.choices.get(choice_index)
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
                    TranscriptIntent::CopyLatest
                    | TranscriptIntent::FeedbackLatest { .. }
                    | TranscriptIntent::ForkLatest => {
                        workbench.bump_revision();
                    }
                }
            }
        }

        if !self.transcript_only {
            for intent in self.composer.handle_actions(host, &snapshot, &records) {
                match intent {
                    ComposerIntent::EditText { destination, text } => {
                        run.set_draft_text(&destination, text);
                    }
                    ComposerIntent::Send { destination } => {
                        run.submit_destination(&destination);
                    }
                    ComposerIntent::Cancel {
                        scope,
                        connection_epoch,
                    } => run.cancel_scope_at_epoch(connection_epoch, &scope),
                    ComposerIntent::Reconnect => run.reconnect(),
                    ComposerIntent::AttachDemoFile { destination } => {
                        run.attach_file_path(
                            Some(destination),
                            "docs/tekesui-apphost-architecture.md".to_owned(),
                        );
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
                    ComposerIntent::OpenLocalProjectForDraft => {
                        let _ = workbench.open_local_project(true);
                    }
                    ComposerIntent::OpenHostFolderForDraft => {
                        let _ = workbench.open_host_folder_for_draft();
                    }
                    ComposerIntent::SelectDraftSessionPreset { preset_id } => {
                        run.set_draft_session_preset(preset_id.as_deref());
                        workbench.bump_revision();
                    }
                    ComposerIntent::RefreshSessionPresets => {
                        run.refresh_session_preset_catalog();
                    }
                }
            }
        }
    }

    fn toolbar_items(&mut self, workbench: &SharedAgentWorkbench) -> Option<Vec<LocalToolbarItem>> {
        self.has_toolbar
            .then(|| AgentRunContainer::build_toolbar_items(workbench))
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

impl AgentRunContainer {
    pub fn build(id: impl Into<String>, workbench: SharedAgentWorkbench) -> Result<LocalContainer> {
        let root = Content::new(
            RUN_CONTAINER_STACK_ID,
            StackContent::vertical(
                Spacing::Regular.value(),
                vec![
                    TranscriptSurface::build_content(),
                    ComposerSurface::build_content(),
                ],
            )
            .with_flexible_child(TRANSCRIPT_ROOT_ID),
        );
        let container = ManagedAgentContainer::build_local(
            id,
            RUN_CONTAINER_SHELL_ID,
            root,
            workbench,
            AgentRunAdapter::new(true, false, false),
            true,
        )?;
        Ok(container
            .title("Conversation")
            .switcher_icon("tekes-side-chat")
            .content_padding(0.0))
    }

    pub fn build_toolbar_items(workbench: &SharedAgentWorkbench) -> Vec<LocalToolbarItem> {
        let Some(run) = workbench.run_binding() else {
            return Vec::new();
        };
        let snapshot = run.run_snapshot();
        let harness_locked = snapshot.run.is_some() || !snapshot.transcript.items.is_empty();

        let available_presets = run.available_presets();
        let available_models = run.available_models();
        let available_efforts = run.available_efforts();
        let preset_refs: Vec<&str> = available_presets.iter().map(String::as_str).collect();
        let model_refs: Vec<&str> = available_models.iter().map(String::as_str).collect();
        let effort_refs: Vec<&str> = available_efforts.iter().map(String::as_str).collect();

        let harness_idx =
            AgentRunAdapter::catalog_index(&AVAILABLE_HARNESSES, &run.selected_harness());
        let preset_idx = AgentRunAdapter::catalog_index(&preset_refs, &run.selected_preset());
        let model_idx = AgentRunAdapter::catalog_index(&model_refs, &run.selected_model());
        let effort_idx = AgentRunAdapter::catalog_index(&effort_refs, &run.selected_effort());

        let harness_name = AVAILABLE_HARNESSES
            .get(harness_idx)
            .copied()
            .unwrap_or("Tekes");
        let preset_name = preset_refs
            .get(preset_idx)
            .copied()
            .unwrap_or("Workspace Write");
        let model_name = model_refs
            .get(model_idx)
            .copied()
            .unwrap_or("claude-sonnet-4");
        let effort_name = effort_refs.get(effort_idx).copied().unwrap_or("Medium");

        let (approval_icon, approval_tone) = approval_icon_and_tone(preset_name);
        let mut group_items = vec![
            LocalToolbarItem::Menu(
                LocalToolbarMenu::new(
                    RUN_TOOLBAR_HARNESS_CMD,
                    "",
                    catalog_menu_entries(&AVAILABLE_HARNESSES, harness_idx, harness_locked),
                )
                .icon("tekes-app-server")
                .tooltip(if harness_locked {
                    format!("Harness: {harness_name} (locked for this thread)")
                } else {
                    format!("Harness: {harness_name}")
                })
                .dropdown_indicator(false)
                .tone(LocalToolbarTone::Secondary),
            ),
            LocalToolbarItem::Menu(
                LocalToolbarMenu::new(
                    RUN_TOOLBAR_APPROVAL_CMD,
                    "",
                    catalog_menu_entries(&preset_refs, preset_idx, false),
                )
                .icon(approval_icon)
                .tooltip(format!("Approval: {preset_name}"))
                .dropdown_indicator(false)
                .tone(approval_tone),
            ),
            LocalToolbarItem::Menu(
                LocalToolbarMenu::new(
                    RUN_TOOLBAR_MODEL_CMD,
                    model_name,
                    catalog_menu_entries(&model_refs, model_idx, false),
                )
                .tooltip(format!("Model: {model_name}"))
                .dropdown_indicator(false)
                .tone(LocalToolbarTone::Secondary),
            ),
            LocalToolbarItem::Menu(
                LocalToolbarMenu::new(
                    RUN_TOOLBAR_EFFORT_CMD,
                    effort_name,
                    catalog_menu_entries(&effort_refs, effort_idx, false),
                )
                .tooltip(format!("Reasoning Effort: {effort_name}"))
                .dropdown_indicator(false)
                .tone(LocalToolbarTone::Secondary),
            ),
        ];
        if workbench.shows_session_preset_control() {
            let preset_item = if run.is_new_thread_draft() {
                let pbar = build_draft_session_preset_bar(run.as_ref());
                let mut entries = vec![MenuEntry::Item {
                    value: "preset:auto".to_owned(),
                    label: "Auto".to_owned(),
                    checked: Some(pbar.selected_id.is_none()),
                    disabled: pbar.options.is_empty(),
                }];
                for opt in &pbar.options {
                    entries.push(MenuEntry::Item {
                        value: format!("preset:id:{}", opt.id),
                        label: opt.title.clone(),
                        checked: Some(opt.selected),
                        disabled: false,
                    });
                }
                if let Some(status) = &pbar.unavailable_or_error
                    && pbar.options.is_empty()
                {
                    entries.push(MenuEntry::Item {
                        value: "preset:status".to_owned(),
                        label: status.clone(),
                        checked: None,
                        disabled: true,
                    });
                }
                if pbar.can_refresh {
                    entries.push(MenuEntry::Separator);
                    entries.push(MenuEntry::Item {
                        value: "action:refresh_presets".to_owned(),
                        label: "Refresh Presets".to_owned(),
                        checked: None,
                        disabled: false,
                    });
                }
                LocalToolbarMenu::new(RUN_TOOLBAR_SESSION_PRESET_CMD, &pbar.active_label, entries)
                    .tooltip(format!("Session preset: {}", pbar.active_label))
                    .dropdown_indicator(false)
                    .tone(LocalToolbarTone::Secondary)
            } else {
                let active_sid = run.current_scope().map(|s| s.session_id);
                let title = run
                    .locked_session_preset(active_sid.as_deref())
                    .map(|p| p.title)
                    .unwrap_or_else(|| "General".to_owned());
                LocalToolbarMenu::new(
                    RUN_TOOLBAR_SESSION_PRESET_CMD,
                    &title,
                    vec![MenuEntry::Item {
                        value: title.clone(),
                        label: format!("{title} (locked)"),
                        checked: Some(true),
                        disabled: true,
                    }],
                )
                .tooltip(format!("Session preset: {title} (locked for this thread)"))
                .dropdown_indicator(false)
                .tone(LocalToolbarTone::Secondary)
            };
            group_items.push(LocalToolbarItem::Menu(preset_item));
        }
        vec![LocalToolbarItem::Group(
            LocalToolbarGroup::new(RUN_TOOLBAR_SETUP_GROUP_ID, group_items)
                .divided(true)
                .label("Conversation setup")
                .tooltip("Conversation setup")
                .overflow(LocalToolbarGroupOverflow::Together),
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
                let harness_locked =
                    snapshot.run.is_some() || !snapshot.transcript.items.is_empty();
                if !harness_locked
                    && let Some(idx) = AVAILABLE_HARNESSES.iter().position(|&item| item == value)
                {
                    run.set_harness(idx);
                    workbench.bump_revision();
                }
                true
            }
            RUN_TOOLBAR_APPROVAL_CMD => {
                let presets = run.available_presets();
                if let Some(idx) = presets.iter().position(|item| item == value) {
                    run.set_preset(idx);
                    workbench.bump_revision();
                }
                true
            }
            RUN_TOOLBAR_MODEL_CMD => {
                let models = run.available_models();
                if let Some(idx) = models.iter().position(|item| item == value) {
                    run.set_model(idx);
                    workbench.bump_revision();
                }
                true
            }
            RUN_TOOLBAR_EFFORT_CMD => {
                let efforts = run.available_efforts();
                if let Some(idx) = efforts.iter().position(|item| item == value) {
                    run.set_effort(idx);
                    workbench.bump_revision();
                }
                true
            }
            RUN_TOOLBAR_SESSION_PRESET_CMD => {
                if run.is_new_thread_draft() {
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
        let container = ManagedAgentContainer::build_local(
            id,
            tekes_ui_controls::composition::ComponentId(11),
            TranscriptSurface::build_content(),
            workbench,
            AgentRunAdapter::new(false, true, false),
            false,
        )?;
        Ok(container
            .title("Conversation")
            .switcher_icon("tekes-side-chat")
            .content_padding(0.0))
    }
}

pub struct ComposerContainer;

impl ComposerContainer {
    pub fn build(id: impl Into<String>, workbench: SharedAgentWorkbench) -> Result<LocalContainer> {
        let container = ManagedAgentContainer::build_local(
            id,
            tekes_ui_controls::composition::ComponentId(12),
            ComposerSurface::build_content(),
            workbench,
            AgentRunAdapter::new(false, false, true),
            false,
        )?;
        Ok(container
            .title("Composer")
            .switcher_icon("tekes-send")
            .content_padding(0.0))
    }
}
