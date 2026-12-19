//! Core Agent Run containers (`AgentRunContainer` combining Transcript + Composer,
//! plus split `TranscriptContainer` and `ComposerContainer` for custom layouts).

mod shortcuts;
use crate::{AgentContainerAdapter, ManagedAgentContainer, SharedAgentWorkbench};
use anyhow::Result;
use tekes_agent_components_ui::shortcuts::{SHORTCUT_LAYER, ShortcutLayer};
use tekes_agent_components_ui::{
    COMPOSER_CARD_ID, COMPOSER_EDITOR_ID, ComposerIntent, ComposerSurface, DraftProjectBarModel,
    DraftProjectOption, DraftSessionPresetBarModel, DraftSessionPresetOption,
    RUN_CONTAINER_SHELL_ID, RUN_CONTAINER_STACK_ID, ResponsiveWidthMode, TRANSCRIPT_ROOT_ID,
    TranscriptIntent, TranscriptSurface,
};
use tekes_agent_presentation::{ActionableApprovalLabels, ActionablePrompt, ComposerDestination};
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ToolbarCacheKey {
    workbench_revision: u64,
    run_ptr: usize,
    run_ui_revision: u64,
    locale: crate::AgentLocale,
    shows_session_preset_control: bool,
}

impl ToolbarCacheKey {
    fn capture(workbench: &SharedAgentWorkbench) -> Self {
        let (run_ptr, run_ui_revision) = workbench.run_binding().map_or((0, 0), |run| {
            (std::sync::Arc::as_ptr(&run) as usize, run.ui_revision())
        });
        Self {
            workbench_revision: workbench.revision(),
            run_ptr,
            run_ui_revision,
            locale: workbench.locale(),
            shows_session_preset_control: workbench.shows_session_preset_control(),
        }
    }
}

struct AgentRunAdapter {
    transcript: TranscriptSurface,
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

fn approval_icon_and_tone(value: &str) -> (&'static str, LocalToolbarTone) {
    match value {
        "read-only" | "deny-tools" => ("tekes-access-read", LocalToolbarTone::Secondary),
        "danger-full-access" | "allow-tools" | "yolo" => {
            ("tekes-access-full", LocalToolbarTone::Warning)
        }
        _ => ("tekes-access-workspace", LocalToolbarTone::Secondary),
    }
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

fn build_draft_session_preset_bar(
    run: &RunWorkbenchBinding,
    locale: crate::AgentLocale,
) -> DraftSessionPresetBarModel {
    let selected_id = run.selected_draft_session_preset_id();
    let active_label = if selected_id.is_none() {
        locale.text("Auto", "自动").to_owned()
    } else {
        run.selected_draft_session_preset_label()
    };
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
            unavailable_or_error: Some(locale.text("Loading presets…", "正在加载预设…").to_owned()),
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

fn draft_destination(
    snapshot: &tekes_agent_presentation::RunSnapshot,
) -> Option<&ComposerDestination> {
    let dest = &snapshot.selection.as_ref()?.destination;
    (matches!(dest, ComposerDestination::NewThread { .. })
        && !snapshot.submissions.iter().any(|s| s.blocks_submission()))
    .then_some(dest)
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
            return;
        };
        let snapshot = composer_snapshot(&run, workbench);
        if !self.composer_only {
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
                    session_preset: (workbench.shows_session_preset_control()
                        && workbench.routed_draft_harness(&snapshot).is_none())
                    .then(|| build_draft_session_preset_bar(run.as_ref(), workbench.locale())),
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
                    TranscriptIntent::OpenSettings => workbench.trigger_open_settings(),
                    TranscriptIntent::CopyText(text) => {
                        workbench.copy_to_clipboard(&text);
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
                    TranscriptIntent::FeedbackTurn { .. }
                    | TranscriptIntent::ForkTurn { .. }
                    | TranscriptIntent::CopyLatest
                    | TranscriptIntent::FeedbackLatest { .. }
                    | TranscriptIntent::ForkLatest => {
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
                    ComposerIntent::OpenLocalProjectForDraft => {
                        let _ = workbench.open_local_project(true);
                    }
                    ComposerIntent::OpenHostFolderForDraft => {
                        let _ = workbench.open_host_folder_for_draft();
                    }
                    ComposerIntent::SelectDraftSessionPreset { .. }
                    | ComposerIntent::RefreshSessionPresets
                        if workbench.routed_draft_harness(&snapshot).is_some() => {}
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
        let root = Content::new(
            RUN_CONTAINER_STACK_ID,
            StackContent::vertical(
                Spacing::Regular.value(),
                vec![
                    TranscriptSurface::build_content(),
                    adapter.composer.content(),
                ],
            )
            .with_flexible_child(TRANSCRIPT_ROOT_ID),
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
        let harness_locked = destination.is_none();

        let locale = workbench.locale();
        let routed = workbench.routed_draft_harness(&snapshot);
        let harness_name = routed.clone().unwrap_or_else(|| run.selected_harness());
        let harness_title = routed
            .as_ref()
            .map(|name| {
                format!(
                    "{name} · {}",
                    locale.text("Use connection defaults", "使用连接默认设置")
                )
            })
            .unwrap_or_else(|| harness_name.clone());
        let harness_menu = LocalToolbarItem::Menu(
            LocalToolbarMenu::new(
                RUN_TOOLBAR_HARNESS_CMD,
                harness_title,
                catalog_menu_entries(&AVAILABLE_HARNESSES, &harness_name, harness_locked),
            )
            .icon("tekes-app-server")
            .tooltip(if harness_locked {
                format!(
                    "{}{harness_name}{}",
                    locale.text("Harness: ", "运行环境："),
                    locale.text(" (locked for this thread)", "（当前对话已锁定）")
                )
            } else {
                format!("{}{harness_name}", locale.text("Harness: ", "运行环境："))
            })
            .dropdown_indicator(!harness_locked)
            .tone(LocalToolbarTone::Secondary),
        );
        if routed.is_some() {
            return vec![harness_menu];
        }
        let has_model = run.has_model_selection();
        let (model_name, effort_name, available_models, available_efforts) = if has_model {
            (
                run.selected_model(),
                run.selected_effort(),
                run.available_models(),
                run.available_efforts(),
            )
        } else {
            (
                locale.text("Model", "模型").to_owned(),
                locale.text("Effort", "推理强度").to_owned(),
                Vec::new(),
                Vec::new(),
            )
        };
        let model_refs: Vec<&str> = available_models.iter().map(String::as_str).collect();
        let effort_refs: Vec<&str> = available_efforts.iter().map(String::as_str).collect();

        let preset_name = run.selected_preset();
        let approval_label = if preset_name.trim().is_empty() {
            locale.text("Approval", "审批")
        } else {
            preset_name.as_str()
        };
        let selected_approval = run.selected_approval_value();
        let (approval_icon, approval_tone) =
            approval_icon_and_tone(selected_approval.as_deref().unwrap_or_default());
        let approval_entries = run
            .approval_options()
            .into_iter()
            .map(|option| MenuEntry::Item {
                checked: Some(selected_approval.as_ref() == Some(&option.value)),
                value: option.value,
                label: option.label,
                disabled: false,
            })
            .collect();
        let approval_menu = LocalToolbarItem::Menu(
            LocalToolbarMenu::new(RUN_TOOLBAR_APPROVAL_CMD, approval_label, approval_entries)
                .icon(approval_icon)
                .tooltip(format!(
                    "{}{approval_label}",
                    locale.text("Approval: ", "审批：")
                ))
                .dropdown_indicator(true)
                .tone(approval_tone),
        );

        let mut model_group_items = vec![LocalToolbarItem::Menu(
            LocalToolbarMenu::new(
                RUN_TOOLBAR_MODEL_CMD,
                &model_name,
                catalog_menu_entries(&model_refs, &model_name, false),
            )
            .enabled(has_model)
            .tooltip(format!("{}{model_name}", locale.text("Model: ", "模型：")))
            .dropdown_indicator(has_model)
            .tone(LocalToolbarTone::Secondary),
        )];
        // The legacy four-slot toolbar reserves a disabled placeholder while
        // loading. A catalog's sole "Default" sentinel has no selectable level.
        if (!has_model && !workbench.shows_session_preset_control())
            || (!effort_refs.is_empty() && effort_refs != ["Default"])
        {
            model_group_items.push(LocalToolbarItem::Menu(
                LocalToolbarMenu::new(
                    RUN_TOOLBAR_EFFORT_CMD,
                    &effort_name,
                    catalog_menu_entries(&effort_refs, &effort_name, false),
                )
                .enabled(has_model)
                .tooltip(format!(
                    "{}{effort_name}",
                    locale.text("Reasoning Effort: ", "推理强度：")
                ))
                .dropdown_indicator(has_model)
                .tone(LocalToolbarTone::Secondary),
            ));
        }
        let model_group = LocalToolbarItem::Group(
            LocalToolbarGroup::new(RUN_TOOLBAR_SETUP_GROUP_ID, model_group_items)
                .divided(true)
                .label(locale.text("Model and effort", "模型与推理强度"))
                .tooltip(locale.text("Model and reasoning effort", "模型与推理强度"))
                .overflow(LocalToolbarGroupOverflow::Together),
        );

        let mut items = vec![harness_menu, approval_menu, model_group];
        if workbench.shows_session_preset_control() {
            if run.is_new_thread_draft() {
                let pbar = build_draft_session_preset_bar(run.as_ref(), workbench.locale());
                let mut entries = vec![MenuEntry::Item {
                    value: "preset:auto".to_owned(),
                    label: locale.text("Auto", "自动").to_owned(),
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
                        label: locale.text("Refresh Presets", "刷新预设").to_owned(),
                        checked: None,
                        disabled: false,
                    });
                }
                let menu = LocalToolbarMenu::new(
                    RUN_TOOLBAR_SESSION_PRESET_CMD,
                    &pbar.active_label,
                    entries,
                )
                .tooltip(format!(
                    "{}{}",
                    locale.text("Session preset: ", "对话预设："),
                    pbar.active_label
                ))
                .dropdown_indicator(true)
                .tone(LocalToolbarTone::Secondary);
                items.push(LocalToolbarItem::Menu(menu));
            } else if let Some(preset) = run.locked_session_preset(None) {
                let title = preset.title;
                let menu = LocalToolbarMenu::new(
                    RUN_TOOLBAR_SESSION_PRESET_CMD,
                    &title,
                    vec![MenuEntry::Item {
                        value: title.clone(),
                        label: format!("{title}{}", locale.text(" (locked)", "（已锁定）")),
                        checked: Some(true),
                        disabled: true,
                    }],
                )
                .tooltip(format!(
                    "{}{title}{}",
                    locale.text("Session preset: ", "对话预设："),
                    locale.text(" (locked for this thread)", "（当前对话已锁定）")
                ))
                .dropdown_indicator(false)
                .tone(LocalToolbarTone::Secondary);
                items.push(LocalToolbarItem::Menu(menu));
            }
        }
        items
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
                if let Some(destination) = draft_destination(&snapshot)
                    && let Some(idx) = AVAILABLE_HARNESSES.iter().position(|&item| item == value)
                {
                    if !workbench.choose_draft_harness(destination, value) {
                        run.set_harness(idx);
                    }
                    workbench.bump_revision();
                }
                true
            }
            RUN_TOOLBAR_MODEL_CMD | RUN_TOOLBAR_EFFORT_CMD | RUN_TOOLBAR_SESSION_PRESET_CMD
                if workbench
                    .routed_draft_harness(&run.run_snapshot())
                    .is_some() =>
            {
                true
            }
            RUN_TOOLBAR_APPROVAL_CMD => {
                workbench.request_approval_mode(value);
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
mod tests {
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
        let root = Content::new(
            RUN_CONTAINER_STACK_ID,
            StackContent::vertical(
                Spacing::Regular.value(),
                vec![
                    TranscriptSurface::build_content(),
                    adapter.composer.content(),
                ],
            )
            .with_flexible_child(TRANSCRIPT_ROOT_ID),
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
        assert_eq!(first.len(), 3);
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
        assert_eq!(with_preset.len(), 4);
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
        assert_eq!(adapter.toolbar_build_count, 5);
    }

    #[test]
    fn run_header_splits_orthogonal_controls_with_dropdown_indicators_and_elevated_tone() {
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
        assert!(run.has_model_selection());

        let items = AgentRunContainer::build_toolbar_items(&wb);
        assert_eq!(items.len(), 4);

        // 1) Harness: standalone menu with visible name alongside icon + dropdown indicator in draft.
        let LocalToolbarItem::Menu(harness) = &items[0] else {
            panic!("expected standalone Harness menu");
        };
        assert_eq!(harness.id, RUN_TOOLBAR_HARNESS_CMD);
        assert_eq!(harness.title, run.selected_harness());
        assert_eq!(harness.icon.as_deref(), Some("tekes-app-server"));
        assert!(harness.dropdown_indicator);

        // 2) Approval: orthogonal menu with visible label + icon + warning tone when elevated.
        let LocalToolbarItem::Menu(approval) = &items[1] else {
            panic!("expected standalone Approval menu");
        };
        assert_eq!(approval.id, RUN_TOOLBAR_APPROVAL_CMD);
        assert!(!approval.title.trim().is_empty());
        assert!(approval.icon.is_some());
        assert!(approval.dropdown_indicator);
        assert_eq!(approval.tone, LocalToolbarTone::Secondary);

        // 3) Model + Effort: paired capsule group with dropdown indicators.
        let LocalToolbarItem::Group(model_group) = &items[2] else {
            panic!("expected Model + Effort group");
        };
        assert_eq!(model_group.id, RUN_TOOLBAR_SETUP_GROUP_ID);
        assert!(model_group.divided);
        assert_eq!(model_group.items.len(), 2);
        for member in &model_group.items {
            let LocalToolbarItem::Menu(menu) = member else {
                panic!("expected Model/Effort menu");
            };
            assert!(menu.dropdown_indicator);
        }

        // 4) Preset: separated standalone menu with dropdown indicator in draft.
        let LocalToolbarItem::Menu(preset) = &items[3] else {
            panic!("expected standalone Preset menu");
        };
        assert_eq!(preset.id, RUN_TOOLBAR_SESSION_PRESET_CMD);
        assert!(preset.dropdown_indicator);

        // Elevate approval to danger-full-access and verify Warning semantic tone.
        wb.set_full_access_confirmation(|| true);
        wb.request_approval_mode("danger-full-access");
        let elevated = AgentRunContainer::build_toolbar_items(&wb);
        let LocalToolbarItem::Menu(elevated_approval) = &elevated[1] else {
            panic!("expected standalone Approval menu");
        };
        assert_eq!(elevated_approval.title, "Full Access");
        assert_eq!(elevated_approval.icon.as_deref(), Some("tekes-access-full"));
        assert_eq!(elevated_approval.tone, LocalToolbarTone::Warning);
    }
}
