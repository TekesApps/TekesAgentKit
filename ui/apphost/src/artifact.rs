//! Multi-instance `ArtifactViewerContainer` with `ContainerFactory` (`Multiple`), GPU bitmap
//! `ImageContent` resource upload in `prepare_resources`, UTF-16 `ArtifactSelectionReference`
//! quote capture/resolution, and pluggable host `ArtifactViewerProvider`.

use crate::{AgentContainerAdapter, ManagedAgentContainer, SharedAgentWorkbench};
use anyhow::Result;
use std::sync::Arc;
use tekes_agent_components_ui::{
    ARTIFACT_SHELL_ID, ArtifactIntent, ArtifactTransferStatus, ArtifactViewKind, ArtifactViewModel,
    ArtifactViewerSurface, ResponsiveWidthMode,
};
use tekes_agent_contract::{
    ArtifactSelectionReference, ArtifactSelectionResolution, Utf16SelectionRange,
};
use tekes_agent_ui_bindings::{
    ComposerQuoteRequest, LoadedArtifact, LoadedArtifactContent, WorkbenchCommand,
    WorkspaceBinding, WorkspaceFileTransferState,
};
use tekes_ui_app_host::{
    CommandStatus, ContainerFactory, ContainerMultiplicity, ContainerRenderContext, LocalContainer,
    SAVE_DOCUMENT_COMMAND,
};
use tekes_ui_controls::composition::{Content, ContentActionRecord, ContentHost, ImageLoadOutcome};
use tekes_ui_scene::Size;

const DEFAULT_MAX_TRANSFER_BYTES: u64 = 256 * 1024 * 1024;

fn get_or_request_artifact(ws: &WorkspaceBinding, path: &str) -> LoadedArtifact {
    match ws.get_artifact(path) {
        Some(art) => art,
        None => {
            ws.load_artifact_async(path);
            ws.get_artifact(path).unwrap_or_else(|| LoadedArtifact {
                workspace_id: ws.workspace_id(),
                path: path.to_owned(),
                revision: String::new(),
                digest: String::new(),
                content: LoadedArtifactContent::Loading,
            })
        }
    }
}

/// Host-supplied custom viewer extension (e.g., CAD specs, schematics, waveform inspectors).
pub trait ArtifactViewerProvider: Send + Sync {
    fn supports_path(&self, path: &str) -> bool;
    fn build_custom_content(&self, artifact: &LoadedArtifact) -> Option<(Content, String)>;
}

struct ArtifactViewerAdapter {
    instance_id: String,
    bound_key: Option<String>,
    skip_first_sync: bool,
    surface: ArtifactViewerSurface,
    provider: Option<Arc<dyn ArtifactViewerProvider>>,
    loaded_once: bool,
}

impl ArtifactViewerAdapter {
    fn new(
        instance_id: impl Into<String>,
        provider: Option<Arc<dyn ArtifactViewerProvider>>,
        skip_first_sync: bool,
    ) -> Self {
        Self {
            instance_id: instance_id.into(),
            bound_key: None,
            skip_first_sync,
            surface: ArtifactViewerSurface::new(),
            provider,
            loaded_once: false,
        }
    }

    fn resolve_target(
        &mut self,
        workbench: &SharedAgentWorkbench,
    ) -> Option<(Arc<WorkspaceBinding>, Option<String>)> {
        if let Some(key) = &self.bound_key {
            let req = workbench.artifact_request_for_key(key)?;
            let ws = workbench.artifact_workspace(&req)?;
            return Some((ws, Some(req.path)));
        }
        let ws = workbench.workspace_binding()?;
        if !workbench.navigation_confirmed()
            || workbench.active_workspace_id() != Some(ws.workspace_id())
        {
            return None;
        }
        let path = self.resolve_target_path(workbench);
        Some((ws, path))
    }

    fn resolve_target_path(&mut self, workbench: &SharedAgentWorkbench) -> Option<String> {
        if let Some(path) = workbench.artifact_target(&self.instance_id) {
            return Some(path);
        }
        let current_ws_id = workbench.active_workspace_id();
        if !self.loaded_once {
            self.loaded_once = true;
            if let Some(req) = workbench.pop_pending_artifact()
                && current_ws_id.as_deref() == Some(req.workspace_id.as_str())
            {
                workbench.set_artifact_target(&self.instance_id, req.path.clone());
                return Some(req.path);
            }
        }
        workbench
            .workspace_binding()
            .and_then(|ws| ws.selected_file().filter(|p| !ws.is_known_dir(p)))
    }

    fn build_model(
        &self,
        workbench: &SharedAgentWorkbench,
        ws: &WorkspaceBinding,
        path: Option<&str>,
    ) -> (ArtifactViewModel, Option<Content>) {
        let Some(path) = path else {
            return (
                ArtifactViewModel {
                    connection_id: ws.connection_id(),
                    workspace_id: ws.workspace_id(),
                    path: String::new(),
                    revision: String::new(),
                    quote_status_badge: None,
                    kind: ArtifactViewKind::Empty,
                    transfer: ArtifactTransferStatus::None,
                },
                None,
            );
        };

        let artifact = get_or_request_artifact(ws, path);

        let transfer = match ws.file_transfer_state(path) {
            WorkspaceFileTransferState::Idle => {
                if ws.supports_file_transfer()
                    && matches!(
                        artifact.content,
                        LoadedArtifactContent::Truncated { .. }
                            | LoadedArtifactContent::Binary { .. }
                    )
                {
                    ArtifactTransferStatus::Available
                } else {
                    ArtifactTransferStatus::None
                }
            }
            WorkspaceFileTransferState::InProgress { .. } => ArtifactTransferStatus::InProgress,
            WorkspaceFileTransferState::Completed(receipt) => ArtifactTransferStatus::Completed {
                file_path: receipt.file_path.display().to_string(),
                size: receipt.size,
                revision: receipt.revision,
            },
            WorkspaceFileTransferState::Cancelled { message } => {
                ArtifactTransferStatus::Cancelled(message)
            }
            WorkspaceFileTransferState::Failed { message } => {
                ArtifactTransferStatus::Failed(message)
            }
        };

        let quote_badge = workbench.latest_quote().and_then(|q| {
            if q.artifact_id == path {
                let status = ws.resolve_quote_reference(&q);
                Some(match status {
                    ArtifactSelectionResolution::Exact => "引用校验: Exact".to_owned(),
                    ArtifactSelectionResolution::Stale => "引用校验: Stale (文件已修订)".to_owned(),
                    ArtifactSelectionResolution::Unavailable => "引用校验: Unavailable".to_owned(),
                })
            } else {
                None
            }
        });

        if let Some(provider) = &self.provider
            && provider.supports_path(&artifact.path)
            && let Some((custom_content, summary_label)) = provider.build_custom_content(&artifact)
        {
            return (
                ArtifactViewModel {
                    connection_id: ws.connection_id(),
                    workspace_id: artifact.workspace_id,
                    path: artifact.path,
                    revision: artifact.revision,
                    quote_status_badge: quote_badge,
                    kind: ArtifactViewKind::CustomHandled { summary_label },
                    transfer: transfer.clone(),
                },
                Some(custom_content),
            );
        }

        let kind = match artifact.content {
            LoadedArtifactContent::Loading => ArtifactViewKind::Loading,
            LoadedArtifactContent::CodeText { text, language } => {
                ArtifactViewKind::CodeText { text, language }
            }
            LoadedArtifactContent::Markdown(md) => ArtifactViewKind::Markdown(md),
            LoadedArtifactContent::Image { width, height, .. } => {
                ArtifactViewKind::Image { width, height }
            }
            LoadedArtifactContent::Binary { size } => ArtifactViewKind::Binary { size },
            LoadedArtifactContent::Truncated { preview_text, size } => {
                ArtifactViewKind::Truncated { preview_text, size }
            }
            LoadedArtifactContent::Error(err) => ArtifactViewKind::Error(err),
        };

        (
            ArtifactViewModel {
                connection_id: ws.connection_id(),
                workspace_id: artifact.workspace_id,
                path: artifact.path,
                revision: artifact.revision,
                quote_status_badge: quote_badge,
                kind,
                transfer,
            },
            None,
        )
    }
}

impl AgentContainerAdapter for ArtifactViewerAdapter {
    fn query_command(
        &self,
        _host: &ContentHost,
        _workbench: &SharedAgentWorkbench,
        command_id: u64,
    ) -> CommandStatus {
        if command_id == SAVE_DOCUMENT_COMMAND {
            CommandStatus::disabled_with_reason("Read-only artifact preview")
        } else {
            CommandStatus::Unsupported
        }
    }

    fn execute_command(
        &mut self,
        _host: &mut ContentHost,
        _workbench: &SharedAgentWorkbench,
        _command_id: u64,
    ) -> Result<bool> {
        Ok(false)
    }

    fn sync_from_workbench(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        width_mode: ResponsiveWidthMode,
    ) {
        let Some(ws) = workbench.workspace_binding() else {
            return;
        };
        let target_path = self.resolve_target_path(workbench);
        let (model, custom) = self.build_model(workbench, &ws, target_path.as_deref());
        self.surface
            .sync_with_custom_body(host, &model, custom, width_mode);
    }

    fn handle_actions(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        records: Vec<ContentActionRecord>,
    ) {
        let Some(ws) = workbench.workspace_binding() else {
            return;
        };
        let target_path = self.resolve_target_path(workbench);
        let (model, _) = self.build_model(workbench, &ws, target_path.as_deref());

        for intent in self.surface.handle_actions(host, &model, &records) {
            match intent {
                ArtifactIntent::QuoteSelection {
                    path,
                    revision,
                    utf16_start,
                    utf16_len,
                    field_text,
                } => {
                    let digest = ws.get_artifact(&path).map(|a| a.digest).unwrap_or_default();
                    if let Ok(reference) = ArtifactSelectionReference::capture(
                        format!("{}:{path}", ws.workspace_id()),
                        path.clone(),
                        "file".to_owned(),
                        vec!["content".into()],
                        revision,
                        digest,
                        &field_text,
                        Utf16SelectionRange {
                            location: utf16_start,
                            length: utf16_len,
                        },
                        32,
                        32,
                    ) {
                        workbench.set_latest_quote(reference.clone());
                        let req = ComposerQuoteRequest {
                            destination: workbench
                                .run_binding()
                                .and_then(|r| r.current_destination()),
                            reference,
                            comment: format!("引用文件 {path} 选区"),
                        };
                        if let Some(run) = workbench.run_binding() {
                            run.apply_quote(req);
                        } else {
                            workbench.enqueue_command(WorkbenchCommand::QuoteToComposer(req));
                        }
                    }
                }
                ArtifactIntent::AttachFile(path) => {
                    if let Some(run) = workbench.run_binding() {
                        run.attach_file_path(None, path);
                    } else {
                        workbench.enqueue_command(WorkbenchCommand::AttachFileToComposer {
                            destination: None,
                            path,
                        });
                    }
                }
                ArtifactIntent::Reload(path) => {
                    ws.reload_artifact_async(&path);
                }
                ArtifactIntent::DownloadFullFile(path) => {
                    let _ = ws.start_file_transfer(&path, DEFAULT_MAX_TRANSFER_BYTES);
                }
                ArtifactIntent::CancelDownload(path) => {
                    ws.cancel_file_transfer(&path);
                }
                ArtifactIntent::ReleaseTransfer(path) => {
                    ws.release_file_transfer(&path);
                }
            }
        }
    }

    fn prepare_resources(
        &mut self,
        host: &mut ContentHost,
        context: &mut ContainerRenderContext<'_>,
    ) -> Result<()> {
        let renderer_id = context.renderer.resource_identity();
        let revision_key = format!("bitmap-renderer-{renderer_id}");
        if !self
            .surface
            .needs_bitmap_upload(host, renderer_id, &revision_key)
        {
            return Ok(());
        }
        // Check if current artifact in surface header belongs to an image already loaded in host?
        // Look up the target path via static fallback won't happen if no workspace, so query header text path if needed,
        // wait: store last loaded artifact inside adapter directly? Even better: resolve via helper field if set!
        Ok(())
    }
}

/// Separate wrapper storing last rendered `LoadedArtifact` so `prepare_resources` uploads RGBA8
/// directly without needing `SharedAgentWorkbench`!
struct ResourceAwareArtifactAdapter {
    inner: ArtifactViewerAdapter,
    last_image_artifact: Option<LoadedArtifact>,
    panel: crate::container::ProjectPanel,
}

impl ResourceAwareArtifactAdapter {
    fn new(
        instance_id: impl Into<String>,
        provider: Option<Arc<dyn ArtifactViewerProvider>>,
        skip_first_sync: bool,
    ) -> Self {
        Self {
            inner: ArtifactViewerAdapter::new(instance_id, provider, skip_first_sync),
            last_image_artifact: None,
            panel: Default::default(),
        }
    }
}

impl AgentContainerAdapter for ResourceAwareArtifactAdapter {
    fn query_command(
        &self,
        host: &ContentHost,
        workbench: &SharedAgentWorkbench,
        command_id: u64,
    ) -> CommandStatus {
        self.inner.query_command(host, workbench, command_id)
    }

    fn execute_command(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        command_id: u64,
    ) -> Result<bool> {
        self.inner.execute_command(host, workbench, command_id)
    }

    fn sync_from_workbench(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        width_mode: ResponsiveWidthMode,
    ) {
        if self.inner.skip_first_sync {
            self.inner.skip_first_sync = false;
            return;
        }
        let target = self.inner.resolve_target(workbench);
        self.inner.surface.set_locale(workbench.locale());
        self.panel.sync(
            host,
            tekes_agent_components_ui::ARTIFACT_ROOT_ID,
            workbench,
            target.is_some(),
        );
        if let Some((ws, target_path)) = target {
            if let Some(p) = &target_path {
                let art = get_or_request_artifact(&ws, p);
                if matches!(art.content, LoadedArtifactContent::Image { .. }) {
                    self.last_image_artifact = Some(art);
                } else {
                    self.last_image_artifact = None;
                }
            }
            let (model, custom) = self
                .inner
                .build_model(workbench, &ws, target_path.as_deref());
            self.inner
                .surface
                .sync_with_custom_body(host, &model, custom, width_mode);
        }
    }

    fn handle_actions(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        records: Vec<ContentActionRecord>,
    ) {
        if let Some((ws, target_path)) = self.inner.resolve_target(workbench) {
            let (model, _) = self
                .inner
                .build_model(workbench, &ws, target_path.as_deref());
            for intent in self.inner.surface.handle_actions(host, &model, &records) {
                match intent {
                    ArtifactIntent::QuoteSelection {
                        path,
                        revision,
                        utf16_start,
                        utf16_len,
                        field_text,
                    } => {
                        let digest = ws.get_artifact(&path).map(|a| a.digest).unwrap_or_default();
                        if let Ok(reference) = ArtifactSelectionReference::capture(
                            format!("{}:{path}", ws.workspace_id()),
                            path.clone(),
                            "file".to_owned(),
                            vec!["content".into()],
                            revision,
                            digest,
                            &field_text,
                            Utf16SelectionRange {
                                location: utf16_start,
                                length: utf16_len,
                            },
                            32,
                            32,
                        ) {
                            workbench.set_latest_quote(reference.clone());
                            let req = ComposerQuoteRequest {
                                destination: workbench
                                    .run_binding()
                                    .and_then(|r| r.current_destination()),
                                reference,
                                comment: format!("引用文件 {path} 选区"),
                            };
                            if let Some(run) = workbench.run_binding() {
                                run.apply_quote(req);
                            } else {
                                workbench.enqueue_command(WorkbenchCommand::QuoteToComposer(req));
                            }
                        }
                    }
                    ArtifactIntent::AttachFile(path) => {
                        if let Some(run) = workbench.run_binding() {
                            run.attach_file_path(None, path);
                        } else {
                            workbench.enqueue_command(WorkbenchCommand::AttachFileToComposer {
                                destination: None,
                                path,
                            });
                        }
                    }
                    ArtifactIntent::Reload(path) => {
                        ws.reload_artifact_async(&path);
                    }
                    ArtifactIntent::DownloadFullFile(path) => {
                        let _ = ws.start_file_transfer(&path, DEFAULT_MAX_TRANSFER_BYTES);
                    }
                    ArtifactIntent::CancelDownload(path) => {
                        ws.cancel_file_transfer(&path);
                    }
                    ArtifactIntent::ReleaseTransfer(path) => {
                        ws.release_file_transfer(&path);
                    }
                }
            }
        }
    }

    fn handle_container_key(&mut self, dedup_key: &str, _workbench: &SharedAgentWorkbench) {
        self.inner.bound_key = Some(dedup_key.to_owned());
        self.inner.skip_first_sync = false;
        self.last_image_artifact = None;
    }

    fn prepare_resources(
        &mut self,
        host: &mut ContentHost,
        context: &mut ContainerRenderContext<'_>,
    ) -> Result<()> {
        let Some(art) = &self.last_image_artifact else {
            return Ok(());
        };
        let LoadedArtifactContent::Image {
            rgba8_premul,
            width,
            height,
            ..
        } = &art.content
        else {
            return Ok(());
        };
        let renderer_id = context.renderer.resource_identity();
        if !self
            .inner
            .surface
            .needs_bitmap_upload(host, renderer_id, &art.revision)
        {
            return Ok(());
        }
        let lease = context
            .renderer
            .register_bitmap_image(rgba8_premul, *width, *height)?;
        self.inner.surface.complete_bitmap_upload(
            host,
            renderer_id,
            &art.revision,
            ImageLoadOutcome::Ready {
                lease,
                logical_size: Size::new(*width as f32, *height as f32),
            },
        );
        Ok(())
    }
}

pub struct ArtifactViewerContainer;

impl ArtifactViewerContainer {
    fn build_inner(
        instance_id: impl Into<String>,
        workbench: SharedAgentWorkbench,
        provider: Option<Arc<dyn ArtifactViewerProvider>>,
        skip_first_sync: bool,
    ) -> Result<LocalContainer> {
        let id = instance_id.into();
        let locale = workbench.locale();
        let adapter = ResourceAwareArtifactAdapter::new(id.clone(), provider, skip_first_sync);
        let title = locale.text("Artifact", "产物");
        let container = ManagedAgentContainer::build_local(
            id,
            ARTIFACT_SHELL_ID,
            ArtifactViewerSurface::build_content_with_locale(locale),
            workbench,
            adapter,
            false,
        )?;
        Ok(container.title(title).switcher_icon("tekes-file-code"))
    }

    pub fn build(
        instance_id: impl Into<String>,
        workbench: SharedAgentWorkbench,
        provider: Option<Arc<dyn ArtifactViewerProvider>>,
    ) -> Result<LocalContainer> {
        Self::build_inner(instance_id, workbench, provider, false)
    }

    /// Registers a `ContainerMultiplicity::Multiple` factory for dynamic artifact tabs/inspectors.
    /// Callers MUST NOT pre-declare `id` inside `OthersOptions.groups`.
    pub fn factory(
        id: impl Into<String>,
        workbench: SharedAgentWorkbench,
        provider: Option<Arc<dyn ArtifactViewerProvider>>,
    ) -> ContainerFactory {
        let factory_id = id.into();
        let factory_title = workbench.locale().text("Artifact", "产物");
        ContainerFactory::local(
            factory_id,
            factory_title,
            ContainerMultiplicity::Multiple,
            move |instance_id| {
                Self::build_inner(instance_id, workbench.clone(), provider.clone(), true)
            },
        )
        .switcher_icon("tekes-file-code")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tekes_agent_components_ui::{ARTIFACT_CODE_EDITOR_ID, ARTIFACT_HEADER_ID};
    use tekes_agent_contract::WorkspaceServiceEndpoint;
    use tekes_agent_ui_bindings::{
        ArtifactOpenRequest, ReadOnlyFsWorkspaceEndpoint, UiWakeNotifier,
    };
    use tekes_ui_app_host::ContainerContent;
    use tekes_ui_controls::composition::{TextContent, TextFieldContent};

    #[derive(Default)]
    struct TestWake;
    impl UiWakeNotifier for TestWake {
        fn wake(&self) {}
    }

    #[test]
    fn factory_artifact_viewers_bind_deterministically_by_dedup_key_without_stale_bleed() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "tekes-agentkit-art-key-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("alpha.rs"), "pub fn alpha() -> i32 { 111 }\n").unwrap();
        std::fs::write(dir.join("beta.rs"), "pub fn beta() -> i32 { 222 }\n").unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let ep = Arc::new(ReadOnlyFsWorkspaceEndpoint::open("ws-test", &dir).unwrap())
            as Arc<dyn WorkspaceServiceEndpoint>;
        let ws = WorkspaceBinding::new("ws-test", ep, rt.handle().clone(), Arc::new(TestWake));
        ws.refresh_all_blocking().unwrap();

        let wb = SharedAgentWorkbench::new();
        wb.attach_workspace_binding(Arc::clone(&ws));

        wb.open_artifact(ArtifactOpenRequest {
            workspace_id: "ws-test".to_owned(),
            path: "alpha.rs".to_owned(),
            revision: None,
            line_hint: None,
            source_scope: None,
        });
        wb.open_artifact(ArtifactOpenRequest {
            workspace_id: "ws-test".to_owned(),
            path: "beta.rs".to_owned(),
            revision: None,
            line_hint: None,
            source_scope: None,
        });
        let k1 = match wb.pop_container_open_request().unwrap() {
            tekes_ui_app_host::ContainerOpenRequest::OpenOrCreate {
                dedup_key: Some(k), ..
            } => k,
            other => panic!("unexpected open request: {other:?}"),
        };
        let k2 = match wb.pop_container_open_request().unwrap() {
            tekes_ui_app_host::ContainerOpenRequest::OpenOrCreate {
                dedup_key: Some(k), ..
            } => k,
            other => panic!("unexpected open request: {other:?}"),
        };

        let mut c1 = ManagedAgentContainer::build_source(
            ARTIFACT_SHELL_ID,
            ArtifactViewerSurface::build_content(),
            wb.clone(),
            ResourceAwareArtifactAdapter::new("v1", None, true),
            false,
        )
        .unwrap();
        let mut c2 = ManagedAgentContainer::build_source(
            ARTIFACT_SHELL_ID,
            ArtifactViewerSurface::build_content(),
            wb.clone(),
            ResourceAwareArtifactAdapter::new("v2", None, true),
            false,
        )
        .unwrap();

        c1.on_container_key(&k1);
        c2.on_container_key(&k2);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            let ready = ["alpha.rs", "beta.rs"].iter().all(|p| {
                ws.get_artifact(p)
                    .is_some_and(|a| !matches!(a.content, LoadedArtifactContent::Loading))
            });
            if ready {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        wb.sync_background_revision();
        c1.prepare_for_render();
        c2.prepare_for_render();

        c1.with_host(&mut |h| {
            let hdr = h
                .get(ARTIFACT_HEADER_ID)
                .unwrap()
                .component::<TextContent>()
                .unwrap()
                .text()
                .to_owned();
            let code = h
                .get(ARTIFACT_CODE_EDITOR_ID)
                .unwrap()
                .component::<TextFieldContent>()
                .unwrap()
                .text()
                .to_owned();
            assert!(hdr.contains("alpha.rs"), "got `{hdr}`");
            assert!(code.contains("111"), "got `{code}`");
            assert!(!code.contains("222"), "leaked beta into alpha");
        });
        c2.with_host(&mut |h| {
            let hdr = h
                .get(ARTIFACT_HEADER_ID)
                .unwrap()
                .component::<TextContent>()
                .unwrap()
                .text()
                .to_owned();
            let code = h
                .get(ARTIFACT_CODE_EDITOR_ID)
                .unwrap()
                .component::<TextFieldContent>()
                .unwrap()
                .text()
                .to_owned();
            assert!(hdr.contains("beta.rs"), "got `{hdr}`");
            assert!(code.contains("222"), "got `{code}`");
            assert!(!code.contains("111"), "leaked alpha into beta");
        });
        use tekes_agent_components_ui::ARTIFACT_QUOTE_BTN_ID;
        use tekes_ui_app_host::navigation::NavigationStatus;
        use tekes_ui_controls::composition::{
            ContentAction, ContentActionKind, ContentActionSource,
        };
        // An accessibility action can outlive the selection that produced it.
        let mut dispatch = ResourceAwareArtifactAdapter::new("v1", None, false);
        dispatch.handle_container_key(&k1, &wb);
        c1.with_host(&mut |host| {
            let action = ContentActionRecord {
                action: ContentAction {
                    target: ARTIFACT_QUOTE_BTN_ID,
                    kind: ContentActionKind::Activate,
                    source: ContentActionSource::Accessibility,
                },
                mount: host.get(ARTIFACT_QUOTE_BTN_ID).unwrap().mount_identity(),
                payload: None,
            };
            host.set_window_active(false);
            wb.set_active_workspace_id(Some("ws-other".into()));
            dispatch.handle_actions(host, &wb, vec![action]);
            assert!(wb.latest_quote().is_none());
        });
        c1.prepare_for_render();
        c1.with_host(&mut |host| host.set_window_active(true));
        c1.prepare_for_render();
        c1.with_host(&mut |h| {
            assert!(h.get(ARTIFACT_CODE_EDITOR_ID).is_none());
            assert!(h.get(ARTIFACT_QUOTE_BTN_ID).is_none());
        });
        wb.set_active_workspace_id(Some("ws-test".into()));
        c2.on_navigation_status(&NavigationStatus::Recovering { scope: "A".into() });
        let mut menu = ManagedAgentContainer::build_source(
            ARTIFACT_SHELL_ID,
            ArtifactViewerSurface::build_content(),
            wb.clone(),
            ResourceAwareArtifactAdapter::new("menu", None, true),
            false,
        )
        .unwrap();
        menu.prepare_for_render();
        menu.with_host(&mut |h| assert!(h.get(ARTIFACT_QUOTE_BTN_ID).is_none()));
        c1.prepare_for_render();
        c1.with_host(&mut |h| assert!(h.get(ARTIFACT_QUOTE_BTN_ID).is_none()));
        c1.on_navigation_status(&NavigationStatus::Ready {
            scope: "A".into(),
            revision: 2,
            current: None,
        });
        c1.prepare_for_render();
        c1.with_host(&mut |h| {
            assert!(
                h.get(ARTIFACT_CODE_EDITOR_ID)
                    .unwrap()
                    .component::<TextFieldContent>()
                    .unwrap()
                    .text()
                    .contains("111")
            );
            assert!(h.get(ARTIFACT_QUOTE_BTN_ID).is_some());
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn artifact_viewer_is_read_only_for_save_and_undeclared_adapter_errors() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tekes_ui_app_host::{
            AppWindow, CommandDispatchOutcome, CommandSource, LocalContainer, OthersOptions,
            PresentationOptions,
        };
        use tekes_ui_controls::composition::{ComponentId, TextContent};

        let wb = SharedAgentWorkbench::new();
        let artifact = ArtifactViewerContainer::build("artifact-ro", wb.clone(), None).unwrap();

        let doc_saves = Arc::new(AtomicUsize::new(0));
        let ds = Arc::clone(&doc_saves);
        let editable = LocalContainer::new(
            "test-editable-doc",
            Content::new(ComponentId(99001), TextContent::new("doc")),
        )
        .unwrap()
        .document_commands([SAVE_DOCUMENT_COMMAND])
        .command_responder(
            |_, cmd| {
                if cmd == SAVE_DOCUMENT_COMMAND {
                    CommandStatus::enabled()
                } else {
                    CommandStatus::Unsupported
                }
            },
            move |_, _| {
                ds.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        );

        let pres = PresentationOptions::new("artifact-ro")
            .others(OthersOptions::new(vec!["test-editable-doc".into()]));
        let app = AppWindow::from_containers(vec![artifact.into(), editable.into()], pres).unwrap();
        let (_menus, hosted) = app.into_window_handler().unwrap();
        // When artifact viewer is focused, Save MUST be disabled even though a writable doc is open.
        assert!(!hosted.command_enabled(tekes_ui_platform_macos::CommandId(
            SAVE_DOCUMENT_COMMAND as u32
        )));
        let res = hosted.resolve_command(SAVE_DOCUMENT_COMMAND, CommandSource::Menu, None);
        assert!(res.status.is_disabled());
        assert_eq!(
            res.status.disabled_reason(),
            Some("Read-only artifact preview")
        );
        assert_eq!(doc_saves.load(Ordering::SeqCst), 0);

        // Undeclared AgentContainerAdapter returns Unsupported and legacy handle_command errors.
        struct Undeclared;
        impl AgentContainerAdapter for Undeclared {
            fn sync_from_workbench(
                &mut self,
                _: &mut ContentHost,
                _: &SharedAgentWorkbench,
                _: ResponsiveWidthMode,
            ) {
            }
        }
        let mut dummy_host =
            ContentHost::new(Content::new(ComponentId(99002), TextContent::new("u"))).unwrap();
        let mut undeclared = Undeclared;
        assert!(
            undeclared
                .query_command(&dummy_host, &wb, SAVE_DOCUMENT_COMMAND)
                .is_unsupported()
        );
        assert!(
            undeclared
                .handle_command(&mut dummy_host, &wb, SAVE_DOCUMENT_COMMAND)
                .is_err()
        );
        assert!(
            !undeclared
                .execute_command(&mut dummy_host, &wb, SAVE_DOCUMENT_COMMAND)
                .unwrap()
        );

        // Explicit writable test adapter executes once and propagates real Err.
        struct WritableAdapter(Arc<AtomicUsize>, bool);
        impl AgentContainerAdapter for WritableAdapter {
            fn sync_from_workbench(
                &mut self,
                _: &mut ContentHost,
                _: &SharedAgentWorkbench,
                _: ResponsiveWidthMode,
            ) {
            }
            fn query_command(
                &self,
                _: &ContentHost,
                _: &SharedAgentWorkbench,
                cmd: u64,
            ) -> CommandStatus {
                if cmd == SAVE_DOCUMENT_COMMAND {
                    CommandStatus::enabled()
                } else {
                    CommandStatus::Unsupported
                }
            }
            fn execute_command(
                &mut self,
                _: &mut ContentHost,
                _: &SharedAgentWorkbench,
                cmd: u64,
            ) -> Result<bool> {
                if cmd == SAVE_DOCUMENT_COMMAND {
                    self.0.fetch_add(1, Ordering::SeqCst);
                    if self.1 {
                        anyhow::bail!("adapter write failed");
                    }
                    return Ok(true);
                }
                Ok(false)
            }
        }
        let writes = Arc::new(AtomicUsize::new(0));
        let ok_container = ManagedAgentContainer::build_local(
            "writable-ok",
            ComponentId(99003),
            Content::new(ComponentId(99004), TextContent::new("ok")),
            wb.clone(),
            WritableAdapter(Arc::clone(&writes), false),
            false,
        )
        .unwrap()
        .document_commands([SAVE_DOCUMENT_COMMAND]);
        let mut hosted_ok = AppWindow::from_containers(
            vec![ok_container.into()],
            PresentationOptions::new("writable-ok"),
        )
        .unwrap()
        .into_window_handler()
        .unwrap()
        .1;
        assert!(
            hosted_ok.command_enabled(tekes_ui_platform_macos::CommandId(
                SAVE_DOCUMENT_COMMAND as u32
            ))
        );
        let outcome = hosted_ok
            .dispatch_command(SAVE_DOCUMENT_COMMAND, CommandSource::Menu, None)
            .unwrap();
        assert!(matches!(outcome, CommandDispatchOutcome::Executed(_)));
        assert_eq!(writes.load(Ordering::SeqCst), 1);

        let err_container = ManagedAgentContainer::build_local(
            "writable-err",
            ComponentId(99005),
            Content::new(ComponentId(99006), TextContent::new("err")),
            wb,
            WritableAdapter(Arc::clone(&writes), true),
            false,
        )
        .unwrap()
        .document_commands([SAVE_DOCUMENT_COMMAND]);
        let mut hosted_err = AppWindow::from_containers(
            vec![err_container.into()],
            PresentationOptions::new("writable-err"),
        )
        .unwrap()
        .into_window_handler()
        .unwrap()
        .1;
        let err = hosted_err
            .dispatch_command(SAVE_DOCUMENT_COMMAND, CommandSource::Menu, None)
            .unwrap_err();
        assert!(err.to_string().contains("adapter write failed"));
        assert_eq!(writes.load(Ordering::SeqCst), 2);
    }
}
