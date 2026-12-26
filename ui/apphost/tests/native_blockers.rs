use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tekes_agent_apphost::{
    AgentRunContainer, AppHostWakeHub, SessionSidebarContainer, SharedAgentWorkbench,
    TasksQueueContainer,
};
use tekes_agent_components_ui::{
    COMPOSER_SEND_BTN_ID, ComposerIntent, ComposerSurface, RUN_CONTAINER_STACK_ID,
    ResponsiveWidthMode, SIDEBAR_ARCHIVED_NOTICE_LABEL_ID, SIDEBAR_ARCHIVED_RESTORE_BTN_ID,
    SIDEBAR_CONTEXT_MENU_ID, SIDEBAR_RENAME_BTN_ID, SIDEBAR_RENAME_INPUT_ID, SidebarIntent,
    SidebarSurface, SidebarViewModel, TASKS_ERROR_ID, TRANSCRIPT_ERROR_PANEL_ID,
    TRANSCRIPT_ROOT_ID, TRANSCRIPT_STATUS_ID, TasksQueueSurface, TasksQueueViewModel,
    TranscriptSurface,
};
use tekes_agent_contract::{
    EndpointCapabilities, EndpointConnector, Error, FrameStream, HistoryPage, HistoryRequest,
    HostDescription, SessionAddress, SessionEndpoint, StreamTarget, unsupported,
};
use tekes_agent_presentation::{
    ComposerDestination, RunController, RunScope, SidebarPreferences, ThreadPreferences,
};
use tekes_agent_session::{MemoryProjectionStore, SessionRuntime};
use tekes_agent_ui_bindings::{
    DEFAULT_MAIN_SESSION_ID, FixtureSessionEndpoint, RunWorkbenchBinding, SidebarWorkbenchBinding,
    UiWakeNotifier,
};
use tekes_ui_app_host::{AppWindow, PresentationOptions};
use tekes_ui_controls::{
    ControlKey,
    composition::{
        AccessibilityAction, Component, ComponentId, Content, ContentEvent, ContentHost,
        ContentKeyEvent, ContentRole, InputModifiers, KeyedSelectableListContent, MenuContent,
        PointerButton, PointerEvent, PointerModifiers, PointerPhase, StackContent, TextContent,
    },
};
use tekes_ui_scene::{Point, Rect, Scene};
use tekes_ui_text::{
    coretext::{CoreTextFonts, CoreTextShaper},
    traits::Shaper,
};
use tekes_ui_tokens::{Palette, Spacing, Theme, proposal};
use tokio::sync::{Notify, mpsc};

struct TestTextBackend(CoreTextShaper);

impl TestTextBackend {
    fn new() -> Self {
        Self(CoreTextShaper::new(CoreTextFonts::new()))
    }
}

impl tekes_ui_controls::TextSurfaceTextRenderer for TestTextBackend {
    fn push_visible(
        &mut self,
        _: &mut Scene,
        _: &tekes_ui_text::Paragraph,
        _: Point,
        _: tekes_ui_tokens::Rgba,
        _: Rect,
    ) {
    }
}

impl tekes_ui_controls::TextSurfaceHost for TestTextBackend {
    fn shape_surface(
        &mut self,
        text: &str,
        role: proposal::TextRole,
        width: Option<f32>,
    ) -> std::rc::Rc<tekes_ui_text::Paragraph> {
        std::rc::Rc::new(self.0.shape(
            text,
            &tekes_ui_text::TextStyle::system(role.style().size),
            &tekes_ui_text::ShapeOptions {
                width: width.map(f64::from),
                line_spacing: 0.0,
            },
        ))
    }
}

impl tekes_ui_controls::ButtonTextRenderer for TestTextBackend {
    fn measure(
        &mut self,
        text: &str,
        role: proposal::TextRole,
        width: f32,
    ) -> tekes_ui_scene::Size {
        let p = tekes_ui_controls::TextSurfaceHost::shape_surface(self, text, role, Some(width));
        tekes_ui_scene::Size::new(p.width as f32, p.height as f32)
    }

    fn draw(
        &mut self,
        _: &mut Scene,
        _: &str,
        _: proposal::TextRole,
        _: Rect,
        _: tekes_ui_controls::ButtonTextAlign,
        _: tekes_ui_tokens::Rgba,
    ) {
    }

    fn text_surface_host(&mut self) -> Option<&mut dyn tekes_ui_controls::TextSurfaceHost> {
        Some(self)
    }

    fn icon_renderer(&mut self) -> Option<&mut dyn tekes_ui_controls::layout_view::IconRenderer> {
        Some(self)
    }
}

impl tekes_ui_controls::layout_view::IconRenderer for TestTextBackend {
    fn draw_icon(&mut self, _: &mut Scene, _: &str, _: Rect, _: tekes_ui_tokens::Rgba) {}

    fn prepare_icon(
        &mut self,
        _: &str,
        _: f32,
        _: f32,
        _: tekes_ui_tokens::Rgba,
    ) -> Result<
        tekes_ui_controls::composition::IconImage,
        tekes_ui_controls::composition::IconRenderError,
    > {
        Ok(tekes_ui_controls::composition::IconImage::new(
            tekes_ui_scene::ImageId(1),
            std::rc::Rc::new(()),
        ))
    }
}

#[test]
fn blocker1_pointer_stop_after_rendered_turn_never_clears_geometry_and_cancels_at_epoch() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let endpoint = FixtureSessionEndpoint::with_timing(Duration::ZERO, Duration::from_millis(250));
    let runtime = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn("fixture", Arc::new(endpoint.clone())));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        runtime
    });
    let controller =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
    let wake: Arc<dyn UiWakeNotifier> = AppHostWakeHub::new();
    let binding = RunWorkbenchBinding::new(
        "fixture",
        Arc::clone(&runtime),
        controller,
        rt.handle().clone(),
        wake,
    );
    binding
        .open_initial_session(DEFAULT_MAIN_SESSION_ID)
        .unwrap();

    // Mount TranscriptSurface + ComposerSurface in one ContentHost matching AgentRunContainer.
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
    let mut host = ContentHost::new(root).unwrap();
    host.set_action_events(true);
    let mut transcript = TranscriptSurface::new();
    let mut composer = ComposerSurface::new();

    let mut text = TestTextBackend::new();
    let mut scene = Scene::new();
    let palette = Palette::from(Theme::LIGHT);
    let area = Rect::new(0.0, 0.0, 960.0, 680.0);

    // Send a turn so an active running stream starts with rendered assistant RichContent present.
    let dest = ComposerDestination::run(RunScope::main("fixture", DEFAULT_MAIN_SESSION_ID));
    binding.set_draft_text(&dest, "trigger running turn".into());
    binding.submit_destination(&dest);

    for _ in 0..80 {
        let snap = binding.run_snapshot();
        if snap.run.as_ref().is_some_and(|r| r.can_cancel)
            && snap.transcript.items.iter().any(|i| i.is_provisional)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let snap = binding.run_snapshot();
    assert!(snap.run.as_ref().is_some_and(|r| r.can_cancel));

    transcript.sync(&mut host, &snap, &[], ResponsiveWidthMode::Expanded);
    composer.sync(&mut host, &snap, ResponsiveWidthMode::Expanded);
    host.render(&mut scene, &mut text, area, area, palette)
        .unwrap();

    let stop_rect = host
        .focus_targets()
        .into_iter()
        .find(|(id, _)| *id == COMPOSER_SEND_BTN_ID)
        .map(|(_, rect)| rect)
        .expect("Stop button focus target bounds must be present");
    let center = Point::new(
        stop_rect.origin.x + stop_rect.size.width * 0.5,
        stop_rect.origin.y + stop_rect.size.height * 0.5,
    );

    // Simulate LocalContainer event -> on_action sequence WITHOUT any intermediate render.
    let mut cancel_intent = None;
    for phase in [PointerPhase::Move, PointerPhase::Down, PointerPhase::Up] {
        let button = if matches!(phase, PointerPhase::Move) {
            None
        } else {
            Some(PointerButton::Primary)
        };
        let resp = host
            .event_with_text(
                &ContentEvent::Pointer(PointerEvent {
                    phase,
                    position: center,
                    button,
                    modifiers: PointerModifiers::default(),
                    click_count: u32::from(!matches!(phase, PointerPhase::Move)),
                }),
                &mut text,
            )
            .unwrap();
        let records = host.drain_action_records();
        let _ = transcript.handle_actions(&mut host, &snap, &records);
        for intent in composer.handle_actions(&host, &snap, &records) {
            if let ComposerIntent::Cancel {
                scope,
                connection_epoch,
            } = intent
            {
                cancel_intent = Some((scope, connection_epoch));
            }
        }
        if matches!(phase, PointerPhase::Down | PointerPhase::Up) {
            assert!(
                resp.consumed || resp.activated,
                "pointer phase {phase:?} must NOT be dropped by geometry invalidation"
            );
        }
        assert!(
            host.geometry_snapshot().is_some(),
            "handle_actions must NOT invalidate ContentHost geometry during pointer sequence"
        );
    }

    let (scope, epoch) = cancel_intent.expect("PointerUp on Stop must emit ComposerIntent::Cancel");
    binding.cancel_scope_at_epoch(epoch, &scope);

    for _ in 0..80 {
        if !binding
            .run_snapshot()
            .run
            .as_ref()
            .is_some_and(|r| r.can_cancel)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(
        !binding
            .run_snapshot()
            .run
            .as_ref()
            .is_some_and(|r| r.can_cancel),
        "Cancel must end the running state cleanly"
    );
    rt.block_on(runtime.stop()).unwrap();
}

#[derive(Clone)]
struct ErrorScopeEndpoint {
    identity: String,
    inner: Arc<Mutex<ErrorScopeState>>,
    cancel_gate_a: Arc<Notify>,
    cancel_gate_entered: Arc<Notify>,
    cancel_ok_entered: Arc<Notify>,
    cancel_ok_release: Arc<Notify>,
}

struct ErrorScopeState {
    rpcs: Vec<(String, Value)>,
    journal_opens: Vec<String>,
    journal_txs: BTreeMap<String, mpsc::UnboundedSender<tekes_agent_contract::Result<Value>>>,
    journal_entries_a: Vec<Value>,
    inventory_tx: Option<mpsc::UnboundedSender<tekes_agent_contract::Result<Value>>>,
    custom_items: Option<Vec<Value>>,
    archived_ids: Vec<String>,
    running_a: bool,
    reject_cancel_a: bool,
    transport_error_cancel_a: bool,
    reject_cancel_b: bool,
    reject_archive: bool,
    reject_unarchive: bool,
    emit_inventory_archive_deltas: bool,
    gate_cancel_a: bool,
    gate_ok_a: bool,
    fail_create: bool,
}

impl ErrorScopeEndpoint {
    fn new() -> Self {
        Self::with_identity("error-scope")
    }

    fn with_identity(identity: impl Into<String>) -> Self {
        Self {
            identity: identity.into(),
            inner: Arc::new(Mutex::new(ErrorScopeState {
                rpcs: Vec::new(),
                journal_opens: Vec::new(),
                journal_txs: BTreeMap::new(),
                journal_entries_a: vec![
                    json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "init"}}}),
                ],
                inventory_tx: None,
                custom_items: None,
                archived_ids: Vec::new(),
                running_a: false,
                reject_cancel_a: true,
                transport_error_cancel_a: false,
                reject_cancel_b: false,
                reject_archive: false,
                reject_unarchive: false,
                emit_inventory_archive_deltas: false,
                gate_cancel_a: false,
                gate_ok_a: false,
                fail_create: false,
            })),
            cancel_gate_a: Arc::new(Notify::new()),
            cancel_gate_entered: Arc::new(Notify::new()),
            cancel_ok_entered: Arc::new(Notify::new()),
            cancel_ok_release: Arc::new(Notify::new()),
        }
    }

    fn drop_connection(&self) {
        if let Some(tx) = self.inner.lock().unwrap().inventory_tx.take() {
            let _ = tx.send(Err(Error::Disconnected));
        }
    }
}

struct ErrorScopeSessionEndpoint {
    host: HostDescription,
    source: ErrorScopeEndpoint,
}

#[async_trait]
impl EndpointConnector for ErrorScopeEndpoint {
    async fn connect(&self) -> tekes_agent_contract::Result<Arc<dyn SessionEndpoint>> {
        Ok(Arc::new(ErrorScopeSessionEndpoint {
            host: serde_json::from_value(json!({
                "protocolVersion": 4,
                "product": {"name": "Kernel", "version": "0.9.23"},
                "capabilities": [
                    "session-journal",
                    "actionable-sync",
                    "session-control-sync",
                    "session-inventory-sync"
                ],
                "cwd": "/fixture",
                "home": "/fixture",
                "attachedSessions": 0,
                "canOpenPath": false
            }))
            .unwrap(),
            source: self.clone(),
        }))
    }
}

#[async_trait]
impl SessionEndpoint for ErrorScopeSessionEndpoint {
    fn identity(&self) -> &str {
        &self.source.identity
    }
    fn host(&self) -> &HostDescription {
        &self.host
    }
    fn capabilities(&self) -> EndpointCapabilities {
        EndpointCapabilities::methods(&[
            "session.cancel",
            "session.create",
            "session.prompt",
            "session.rename",
            "session.archive",
            "session.unarchive",
        ])
    }
    async fn follow(&self, target: StreamTarget) -> tekes_agent_contract::Result<FrameStream> {
        match target {
            StreamTarget::SessionInventory => {
                let (tx, rx) = mpsc::unbounded_channel();
                let (running_a, custom_items) = {
                    let mut guard = self.source.inner.lock().unwrap();
                    guard.inventory_tx = Some(tx);
                    (guard.running_a, guard.custom_items.clone())
                };
                let items = custom_items.unwrap_or_else(|| {
                    vec![
                        json!({"sessionId": "a", "running": running_a, "blank": false, "updatedAt": 10}),
                        json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 20}),
                    ]
                });
                let baseline = json!({
                    "type": "baseline",
                    "generation": "g",
                    "snapshot": {
                        "items": items
                    }
                });
                let tail = stream::unfold(rx, |mut rx| async move {
                    rx.recv().await.map(|item| (item, rx))
                });
                Ok(Box::pin(stream::once(async { Ok(baseline) }).chain(tail)))
            }
            StreamTarget::SessionControl => {
                let baseline = json!({
                    "type": "baseline",
                    "generation": "g",
                    "snapshot": {"queues": [], "jobs": [], "projections": []}
                });
                Ok(Box::pin(
                    stream::once(async { Ok(baseline) }).chain(stream::pending()),
                ))
            }
            StreamTarget::Actionables => {
                let reset = json!({"type": "reset", "generation": "g"});
                Ok(Box::pin(
                    stream::once(async { Ok(reset) }).chain(stream::pending()),
                ))
            }
            StreamTarget::SessionJournal { address, .. } => {
                let sid = address.session_id.clone();
                let (tx, rx) = mpsc::unbounded_channel();
                let entries = {
                    let mut guard = self.source.inner.lock().unwrap();
                    guard.journal_opens.push(sid.clone());
                    guard.journal_txs.insert(sid.clone(), tx);
                    if sid == "a" {
                        guard.journal_entries_a.clone()
                    } else {
                        vec![
                            json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "init"}}}),
                        ]
                    }
                };
                let through = entries
                    .last()
                    .and_then(|e| e["event"]["seq"].as_i64())
                    .unwrap_or(0);
                let snap = json!({
                    "type": "snapshot",
                    "snapshot": {
                        "sessionId": sid,
                        "generation": "g",
                        "throughSequence": through,
                        "windowLimit": 50,
                        "entries": entries,
                        "hasMoreBefore": false
                    }
                });
                let tail = stream::unfold(rx, |mut rx| async move {
                    rx.recv().await.map(|item| (item, rx))
                });
                Ok(Box::pin(stream::once(async { Ok(snap) }).chain(tail)))
            }
            _ => Err(unsupported("unsupported stream")),
        }
    }
    async fn history_page(&self, _: HistoryRequest) -> tekes_agent_contract::Result<HistoryPage> {
        Err(unsupported("unsupported history"))
    }
    async fn respond(&self, _: &str, _: i64, _: Value) -> tekes_agent_contract::Result<()> {
        Ok(())
    }
    async fn call(
        &self,
        method: &str,
        payload: Value,
        _rpc_id: &str,
    ) -> tekes_agent_contract::Result<Value> {
        self.source
            .inner
            .lock()
            .unwrap()
            .rpcs
            .push((method.to_owned(), payload.clone()));
        match method {
            "session.cancel" => {
                let sid = payload["sessionId"].as_str().unwrap_or("");
                let (gate, gate_ok, reject, transport_err) = {
                    let guard = self.source.inner.lock().unwrap();
                    (
                        sid == "a" && guard.gate_cancel_a,
                        sid == "a" && guard.gate_ok_a,
                        (sid == "a" && guard.reject_cancel_a)
                            || (sid == "b" && guard.reject_cancel_b),
                        sid == "a" && guard.transport_error_cancel_a,
                    )
                };
                if gate {
                    let release = self.source.cancel_gate_a.notified();
                    tokio::pin!(release);
                    release.as_mut().enable();
                    self.source.cancel_gate_entered.notify_one();
                    release.await;
                } else if gate_ok {
                    let release = self.source.cancel_ok_release.notified();
                    tokio::pin!(release);
                    release.as_mut().enable();
                    self.source.cancel_ok_entered.notify_one();
                    release.await;
                }
                if transport_err {
                    return Err(Error::Transport("receipt dropped".into()));
                }
                if reject {
                    return Err(Error::Remote(format!("cancel rejected ({sid})").into()));
                }
                Ok(json!({ "cancelled": true }))
            }
            "session.create" => {
                if self.source.inner.lock().unwrap().fail_create {
                    return Err(Error::Remote("endpoint create rejected".into()));
                }
                Ok(json!({ "sessionId": "c" }))
            }
            "session.archive" => {
                let sid = payload["sessionId"].as_str().unwrap_or("").to_owned();
                let mut guard = self.source.inner.lock().unwrap();
                if guard.reject_archive {
                    return Err(Error::Remote("archive rejected".into()));
                }
                if let Some(items) = guard.custom_items.as_mut() {
                    items.retain(|item| item["sessionId"] != sid);
                }
                if !guard.archived_ids.iter().any(|id| id == &sid) {
                    guard.archived_ids.push(sid.clone());
                }
                if guard.emit_inventory_archive_deltas
                    && let Some(tx) = guard.inventory_tx.clone()
                {
                    let _ = tx.send(Ok(json!({
                        "type": "remove",
                        "generation": "g",
                        "sessionId": sid
                    })));
                }
                Ok(json!({ "archivedSessionIds": guard.archived_ids.clone() }))
            }
            "session.unarchive" => {
                let sid = payload["sessionId"].as_str().unwrap_or("").to_owned();
                let mut guard = self.source.inner.lock().unwrap();
                if guard.reject_unarchive || !guard.archived_ids.iter().any(|id| id == &sid) {
                    return Err(Error::Remote("session-not-found".into()));
                }
                guard.archived_ids.retain(|id| id != &sid);
                let restored_item = json!({
                    "sessionId": sid,
                    "running": false,
                    "blank": false,
                    "updatedAt": 25,
                    "projections": {"asOfSeq": 10, "values": {"title": "Acceptance B"}}
                });
                if let Some(items) = guard.custom_items.as_mut()
                    && !items.iter().any(|item| item["sessionId"] == sid)
                {
                    items.push(restored_item.clone());
                }
                if guard.emit_inventory_archive_deltas
                    && let Some(tx) = guard.inventory_tx.clone()
                {
                    let _ = tx.send(Ok(json!({
                        "type": "upsert",
                        "generation": "g",
                        "session": restored_item
                    })));
                }
                Ok(json!({ "sessionId": sid }))
            }
            "session.rename" => {
                let sid = payload["sessionId"].as_str().unwrap_or("").to_owned();
                let title = payload["title"].as_str().unwrap_or("").to_owned();
                let mut guard = self.source.inner.lock().unwrap();
                let mut snapshot_to_send = None;
                if let Some(items) = guard.custom_items.as_mut() {
                    for item in items.iter_mut() {
                        if item["sessionId"] == sid {
                            let next_seq = item["projections"]["asOfSeq"].as_i64().unwrap_or(1) + 1;
                            item["projections"] = json!({
                                "asOfSeq": next_seq,
                                "values": {"title": title}
                            });
                            snapshot_to_send = Some(json!({
                                "type": "upsert",
                                "generation": "g",
                                "session": item.clone()
                            }));
                        }
                    }
                }
                if let (Some(tx), Some(frame)) = (guard.inventory_tx.as_ref(), snapshot_to_send) {
                    let _ = tx.send(Ok(frame));
                }
                Ok(json!({ "sessionId": sid, "title": title }))
            }
            _ => Ok(json!({ "accepted": true })),
        }
    }
    async fn close(&self) {}
}

async fn wait_store(runtime: &SessionRuntime, pred: impl Fn(&MemoryProjectionStore) -> bool) {
    let mut sub = runtime.subscribe();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if runtime.inspect(&pred) {
                return;
            }
            sub.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
}

struct PersistentSurfaces {
    transcript_host: ContentHost,
    transcript: TranscriptSurface,
    tasks_host: ContentHost,
    tasks: TasksQueueSurface,
}

impl PersistentSurfaces {
    fn new() -> Self {
        Self {
            transcript_host: ContentHost::new(TranscriptSurface::build_content()).unwrap(),
            transcript: TranscriptSurface::new(),
            tasks_host: ContentHost::new(TasksQueueSurface::build_content()).unwrap(),
            tasks: TasksQueueSurface::new(),
        }
    }

    fn sync_and_read(
        &mut self,
        workbench: &SharedAgentWorkbench,
    ) -> ((bool, Option<String>), Option<String>) {
        let run = workbench.run_binding().expect("run binding attached");
        let snapshot = run.run_snapshot();
        let active_session = run.current_scope().map(|scope| scope.session_id);
        let session_error = run.error_for_session(active_session.as_deref());
        self.transcript.set_session_error(session_error.clone());
        let actionables = run.actionables_for(&snapshot);
        self.transcript.sync(
            &mut self.transcript_host,
            &snapshot,
            &actionables,
            ResponsiveWidthMode::Expanded,
        );
        self.tasks.sync(
            &mut self.tasks_host,
            &TasksQueueViewModel {
                epoch: run.connection_epoch(),
                queued: Vec::new(),
                tasks: Vec::new(),
                error: session_error,
            },
            ResponsiveWidthMode::Expanded,
        );
        let has_panel = self
            .transcript_host
            .get(TRANSCRIPT_ERROR_PANEL_ID)
            .is_some();
        let tr_err = self
            .transcript_host
            .get(TRANSCRIPT_STATUS_ID)
            .and_then(|node| node.component::<TextContent>())
            .map(|txt| txt.text().to_owned());
        let tq_err = self
            .tasks_host
            .get(TASKS_ERROR_ID)
            .and_then(|node| node.component::<TextContent>())
            .map(|txt| txt.text().to_owned());
        ((has_panel, tr_err), tq_err)
    }
}

fn inspect_rendered_errors(
    workbench: &SharedAgentWorkbench,
    persistent: &mut PersistentSurfaces,
) -> ((bool, Option<String>), Option<String>) {
    let mut run_container = AgentRunContainer::build("agent-run", workbench.clone()).unwrap();
    let mut tasks_container =
        TasksQueueContainer::build_tab("agent-tasks", workbench.clone()).unwrap();

    let mut has_panel = false;
    let mut tr_err = None;
    run_container.with_host(&mut |host| {
        has_panel = host.get(TRANSCRIPT_ERROR_PANEL_ID).is_some();
        tr_err = host
            .get(TRANSCRIPT_STATUS_ID)
            .and_then(|node| node.component::<TextContent>())
            .map(|txt| txt.text().to_owned());
    });
    let mut tq_err = None;
    tasks_container.with_host(&mut |host| {
        tq_err = host
            .get(TASKS_ERROR_ID)
            .and_then(|node| node.component::<TextContent>())
            .map(|txt| txt.text().to_owned());
    });

    let persistent_res = persistent.sync_and_read(workbench);
    assert_eq!(
        ((has_panel, tr_err.clone()), tq_err.clone()),
        persistent_res,
        "AppHost containers and persistent incremental surfaces must agree"
    );
    ((has_panel, tr_err), tq_err)
}

#[test]
fn session_cancel_error_isolated_in_transcript_and_tasks_queue_both_orders() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let endpoint = ErrorScopeEndpoint::new();
    let runtime = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            "error-scope",
            Arc::new(endpoint.clone()),
        ));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        runtime
    });
    let controller =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
    let workbench = SharedAgentWorkbench::new();
    let wake: Arc<dyn UiWakeNotifier> = workbench.wake_hub();
    let binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "error-scope",
            Arc::clone(&runtime),
            controller,
            rt.handle().clone(),
            wake,
        )
    };
    binding.open_initial_session("a").unwrap();
    workbench.attach_run_binding(Arc::clone(&binding));

    // Keep session A open/cancellable and prepare surface observer pair.
    let tx_a = endpoint.inner.lock().unwrap().journal_txs["a"].clone();
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions.get("a").is_some_and(|sess| sess.run_open)
    }));

    let mut surfaces = PersistentSurfaces::new();

    // Order 1: A cancel fails while A is active, then switch to B, then back to A.
    let epoch = runtime.inspect(|s| s.connection_epoch);
    let scope_a = RunScope::main("error-scope", "a");
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    for _ in 0..50 {
        if binding.session_error("a").is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ((has_panel, tr_err), tq_err) = inspect_rendered_errors(&workbench, &mut surfaces);
    assert!(has_panel);
    assert!(tr_err.is_some_and(|t| t.contains("Cancel failed")));
    assert!(tq_err.is_some_and(|t| t.contains("Cancel failed")));

    binding.select_session("b");
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions.get("b").is_some_and(|sess| sess.journal_ready)
    }));
    let ((has_panel_b, tr_err_b), tq_err_b) = inspect_rendered_errors(&workbench, &mut surfaces);
    assert!(!has_panel_b);
    assert_eq!(tr_err_b, None);
    assert_eq!(tq_err_b.as_deref(), Some(""));

    binding.select_session("a");
    let ((has_panel_a2, tr_err_a2), tq_err_a2) = inspect_rendered_errors(&workbench, &mut surfaces);
    assert!(has_panel_a2);
    assert!(tr_err_a2.is_some_and(|t| t.contains("Cancel failed")));
    assert!(tq_err_a2.is_some_and(|t| t.contains("Cancel failed")));

    // Order 2: Switch to B BEFORE A's gated cancel rejects (and while B has its own error).
    binding.clear_session_error("a");
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.gate_cancel_a = true;
        guard.reject_cancel_a = true;
    }
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    binding.select_session("b");
    let scope_b = RunScope::main("error-scope", "b");
    binding.cancel_scope_at_epoch(epoch + 99, &scope_b);
    for _ in 0..50 {
        if binding.session_error("b").is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ((_, _), b_err_opt) = inspect_rendered_errors(&workbench, &mut surfaces);
    let b_err_before = b_err_opt.unwrap();
    assert!(b_err_before.contains("Cancel failed"));
    assert!(!b_err_before.contains("cancel rejected (a)"));

    {
        endpoint.inner.lock().unwrap().gate_cancel_a = false;
    }
    endpoint.cancel_gate_a.notify_waiters();
    for _ in 0..50 {
        if binding.session_error("a").is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ((_, tr_b_after_a_fail), tq_b_after_a_fail) =
        inspect_rendered_errors(&workbench, &mut surfaces);
    assert_eq!(tr_b_after_a_fail.as_deref(), Some(b_err_before.as_str()));
    assert_eq!(tq_b_after_a_fail.as_deref(), Some(b_err_before.as_str()));

    // Late A cancel success must NOT clear B's error, while clearing A's own error.
    {
        endpoint.inner.lock().unwrap().reject_cancel_a = false;
    }
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    for _ in 0..50 {
        if binding.session_error("a").is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ((_, tr_b_after_a_ok), tq_b_after_a_ok) =
        inspect_rendered_errors(&workbench, &mut surfaces);
    assert_eq!(tr_b_after_a_ok.as_deref(), Some(b_err_before.as_str()));
    assert_eq!(tq_b_after_a_ok.as_deref(), Some(b_err_before.as_str()));

    // Also verify when B has no error, late A failure while B selected leaves B clean, and A visible.
    binding.clear_session_error("b");
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.gate_cancel_a = true;
        guard.reject_cancel_a = true;
    }
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    std::thread::sleep(Duration::from_millis(20));
    endpoint.inner.lock().unwrap().gate_cancel_a = false;
    endpoint.cancel_gate_a.notify_waiters();
    for _ in 0..50 {
        if binding.session_error("a").is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ((has_panel_b_clean, tr_b_clean), tq_b_clean) =
        inspect_rendered_errors(&workbench, &mut surfaces);
    assert!(!has_panel_b_clean);
    assert_eq!(tr_b_clean, None);
    assert_eq!(tq_b_clean.as_deref(), Some(""));

    binding.select_session("a");
    let ((has_panel_a3, tr_err_a3), tq_err_a3) = inspect_rendered_errors(&workbench, &mut surfaces);
    assert!(has_panel_a3);
    assert!(tr_err_a3.is_some_and(|t| t.contains("cancel rejected (a)")));
    assert!(tq_err_a3.is_some_and(|t| t.contains("cancel rejected (a)")));

    // True endpoint-level failure (`create_session`) surfaces in active session containers and clears.
    binding.clear_session_error("a");
    endpoint.inner.lock().unwrap().fail_create = true;
    binding.create_session("/fixture");
    for _ in 0..50 {
        if binding.last_error().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ((has_panel_ep, tr_err_ep), tq_err_ep) = inspect_rendered_errors(&workbench, &mut surfaces);
    assert!(has_panel_ep);
    assert!(tr_err_ep.is_some_and(|t| t.contains("endpoint create rejected")));
    assert!(tq_err_ep.is_some_and(|t| t.contains("endpoint create rejected")));
    binding.clear_error();
    let ((has_panel_ep_cleared, tr_err_ep_cleared), tq_err_ep_cleared) =
        inspect_rendered_errors(&workbench, &mut surfaces);
    assert!(!has_panel_ep_cleared);
    assert_eq!(tr_err_ep_cleared, None);
    assert_eq!(tq_err_ep_cleared.as_deref(), Some(""));

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn same_turn_stop_retry_clears_previous_error_in_transcript_and_tasks_queue() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let endpoint = ErrorScopeEndpoint::new();
    let runtime = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            "error-scope",
            Arc::new(endpoint.clone()),
        ));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        runtime
    });
    let controller =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
    let workbench = SharedAgentWorkbench::new();
    let wake: Arc<dyn UiWakeNotifier> = workbench.wake_hub();
    let binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "error-scope",
            Arc::clone(&runtime),
            controller,
            rt.handle().clone(),
            wake,
        )
    };
    binding.open_initial_session("b").unwrap();
    {
        endpoint.inner.lock().unwrap().reject_cancel_b = true;
    }
    binding.cancel_scope_at_epoch(999, &RunScope::main("error-scope", "b"));
    for _ in 0..50 {
        if binding.error_for_session(Some("b")).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    binding.select_session("a");
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions.get("a").is_some_and(|sess| sess.journal_ready)
    }));
    workbench.attach_run_binding(Arc::clone(&binding));

    let tx_a = endpoint.inner.lock().unwrap().journal_txs["a"].clone();
    endpoint.inner.lock().unwrap().running_a = true;
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions.get("a").is_some_and(|sess| sess.run_open)
    }));

    let mut surfaces = PersistentSurfaces::new();
    let scope_a = RunScope::main("error-scope", "a");

    // 1. Stale-epoch Stop shows error in both panels -> same-turn new-epoch Stop retry clears both panels.
    let old_epoch = runtime.inspect(|s| s.connection_epoch);
    endpoint.drop_connection();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection != tekes_agent_session::ConnectionState::Ready
    }));
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > old_epoch
            && s.sessions.get("a").is_some_and(|sess| sess.journal_ready)
    }));
    let new_epoch = runtime.inspect(|s| s.connection_epoch);
    let tx_a2 = endpoint.inner.lock().unwrap().journal_txs["a"].clone();
    tx_a2
        .send(Ok(json!({
            "type": "event",
            "generation": "g",
            "sessionId": "a",
            "entry": {"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}
        })))
        .unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].run_open));

    binding.cancel_scope_at_epoch(old_epoch, &scope_a);
    for _ in 0..50 {
        if binding.error_for_session(Some("a")).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ((has_panel, tr_err), tq_err) = inspect_rendered_errors(&workbench, &mut surfaces);
    assert!(has_panel);
    assert!(tr_err.is_some_and(|t| t.contains("Cancel failed")));
    assert!(tq_err.is_some_and(|t| t.contains("Cancel failed")));

    endpoint.inner.lock().unwrap().reject_cancel_a = false;
    binding.cancel_scope_at_epoch(new_epoch, &scope_a);
    for _ in 0..50 {
        if binding.error_for_session(Some("a")).is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ((has_panel_cleared, tr_cleared), tq_cleared) =
        inspect_rendered_errors(&workbench, &mut surfaces);
    assert!(!has_panel_cleared);
    assert_eq!(tr_cleared, None);
    assert_eq!(tq_cleared.as_deref(), Some(""));

    // 2. Same-turn 1st Stop explicit rejection -> aborted replay + 2nd Stop HTTP-only loss clears both panels,
    // stays clear after B -> A, while B keeps its own error.
    endpoint.inner.lock().unwrap().reject_cancel_a = true;
    binding.cancel_scope_at_epoch(new_epoch, &scope_a);
    for _ in 0..50 {
        if binding.error_for_session(Some("a")).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ((has_panel_rej, tr_rej), tq_rej) = inspect_rendered_errors(&workbench, &mut surfaces);
    assert!(has_panel_rej);
    assert!(tr_rej.is_some_and(|t| t.contains("cancel rejected (a)")));
    assert!(tq_rej.is_some_and(|t| t.contains("cancel rejected (a)")));

    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.reject_cancel_a = false;
        guard.transport_error_cancel_a = true;
        guard.gate_cancel_a = true;
    }
    binding.cancel_scope_at_epoch(new_epoch, &scope_a);
    std::thread::sleep(Duration::from_millis(20));
    endpoint.inner.lock().unwrap().running_a = false;
    {
        endpoint.inner.lock().unwrap().journal_entries_a = vec![
            json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "init"}}}),
            json!({"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}),
            json!({"event": {"type": "turn/end", "seq": 2, "time": 3, "data": {"turn": 1, "reason": "aborted"}}}),
        ];
    }
    tx_a2
        .send(Ok(json!({
            "type": "event",
            "generation": "g",
            "sessionId": "a",
            "entry": {"event": {"type": "turn/end", "seq": 2, "time": 3, "data": {"turn": 1, "reason": "aborted"}}}
        })))
        .unwrap();
    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    endpoint.inner.lock().unwrap().gate_cancel_a = false;
    endpoint.cancel_gate_a.notify_waiters();
    for _ in 0..50 {
        if binding.error_for_session(Some("a")).is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ((has_panel_after, tr_after), tq_after) =
        inspect_rendered_errors(&workbench, &mut surfaces);
    assert!(!has_panel_after);
    assert_eq!(tr_after, None);
    assert_eq!(tq_after.as_deref(), Some(""));

    // Switch B -> A: B still shows its own error, A remains clean.
    binding.select_session("b");
    rt.block_on(wait_store(&runtime, |s| s.sessions["b"].journal_ready));
    let ((has_panel_b, tr_b), tq_b) = inspect_rendered_errors(&workbench, &mut surfaces);
    assert!(has_panel_b);
    assert!(tr_b.is_some_and(|t| t.contains("Cancel failed")));
    assert!(tq_b.is_some_and(|t| t.contains("Cancel failed")));

    binding.select_session("a");
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions.get("a").is_some_and(|sess| sess.journal_ready)
    }));
    let ((has_panel_a2, tr_a2), tq_a2) = inspect_rendered_errors(&workbench, &mut surfaces);
    assert!(!has_panel_a2);
    assert_eq!(tr_a2, None);
    assert_eq!(tq_a2.as_deref(), Some(""));

    // 3. Control: stale-epoch Stop without retry preserves error across natural completion in both panels.
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.running_a = true;
        guard.journal_entries_a.push(
            json!({"event": {"type": "turn/start", "seq": 3, "time": 4, "data": {"turn": 2}}}),
        );
    }
    let tx_a3 = endpoint.inner.lock().unwrap().journal_txs["a"].clone();
    tx_a3
        .send(Ok(json!({
            "type": "event",
            "generation": "g",
            "sessionId": "a",
            "entry": {"event": {"type": "turn/start", "seq": 3, "time": 4, "data": {"turn": 2}}}
        })))
        .unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].run_open));
    binding.cancel_scope_at_epoch(old_epoch, &scope_a);
    for _ in 0..50 {
        if binding.error_for_session(Some("a")).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    endpoint.inner.lock().unwrap().running_a = false;
    tx_a3
        .send(Ok(json!({
            "type": "event",
            "generation": "g",
            "sessionId": "a",
            "entry": {"event": {"type": "turn/end", "seq": 4, "time": 5, "data": {"turn": 2, "reason": "completed"}}}
        })))
        .unwrap();
    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    std::thread::sleep(Duration::from_millis(30));
    let ((has_panel_ctrl, tr_ctrl), tq_ctrl) = inspect_rendered_errors(&workbench, &mut surfaces);
    assert!(has_panel_ctrl);
    assert!(tr_ctrl.is_some_and(|t| t.contains("Cancel failed")));
    assert!(tq_ctrl.is_some_and(|t| t.contains("Cancel failed")));

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn overlapping_same_turn_stop_late_rejection_does_not_resurrect_error_in_transcript_and_tasks_queue()
 {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let endpoint = ErrorScopeEndpoint::new();
    let runtime = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            "error-scope",
            Arc::new(endpoint.clone()),
        ));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        runtime
    });
    let controller =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
    let workbench = SharedAgentWorkbench::new();
    let wake: Arc<dyn UiWakeNotifier> = workbench.wake_hub();
    let binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "error-scope",
            Arc::clone(&runtime),
            controller,
            rt.handle().clone(),
            wake,
        )
    };
    binding.open_initial_session("b").unwrap();
    {
        endpoint.inner.lock().unwrap().reject_cancel_b = true;
    }
    binding.cancel_scope_at_epoch(999, &RunScope::main("error-scope", "b"));
    for _ in 0..50 {
        if binding.error_for_session(Some("b")).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    binding.select_session("a");
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions.get("a").is_some_and(|sess| sess.journal_ready)
    }));
    workbench.attach_run_binding(Arc::clone(&binding));

    let tx_a = endpoint.inner.lock().unwrap().journal_txs["a"].clone();
    endpoint.inner.lock().unwrap().running_a = true;
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].run_open));

    let mut surfaces = PersistentSurfaces::new();
    let scope_a = RunScope::main("error-scope", "a");
    let epoch = runtime.inspect(|s| s.connection_epoch);

    // 1. Overlap order: Stop #1 parked (will reject), Stop #2 succeeds + turn aborts -> release Stop #1 -> both panels remain clean.
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.gate_cancel_a = true;
        guard.reject_cancel_a = true;
    }
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    rt.block_on(endpoint.cancel_gate_entered.notified());

    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.gate_cancel_a = false;
        guard.gate_ok_a = true;
        guard.reject_cancel_a = false;
        guard.running_a = false;
        guard.journal_entries_a = vec![
            json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "init"}}}),
            json!({"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}),
            json!({"event": {"type": "turn/end", "seq": 2, "time": 3, "data": {"turn": 1, "reason": "aborted"}}}),
        ];
    }
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    rt.block_on(endpoint.cancel_ok_entered.notified());
    endpoint.inner.lock().unwrap().gate_ok_a = false;
    endpoint.cancel_ok_release.notify_one();
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/end", "seq": 2, "time": 3, "data": {"turn": 1, "reason": "aborted"}}}
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    std::thread::sleep(Duration::from_millis(20));
    let before_release = inspect_rendered_errors(&workbench, &mut surfaces);
    assert_eq!(before_release, ((false, None), Some(String::new())));

    endpoint.cancel_gate_a.notify_one();
    std::thread::sleep(Duration::from_millis(30));
    let after_late_release = inspect_rendered_errors(&workbench, &mut surfaces);
    assert_eq!(after_late_release, ((false, None), Some(String::new())));

    // Switch B -> A: B retains its own error, A stays clean.
    binding.select_session("b");
    rt.block_on(wait_store(&runtime, |s| s.sessions["b"].journal_ready));
    let ((has_panel_b, tr_b), tq_b) = inspect_rendered_errors(&workbench, &mut surfaces);
    assert!(has_panel_b);
    assert!(tr_b.is_some_and(|t| t.contains("Cancel failed")));
    assert!(tq_b.is_some_and(|t| t.contains("Cancel failed")));

    binding.select_session("a");
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].journal_ready));
    let after_switch_back = inspect_rendered_errors(&workbench, &mut surfaces);
    assert_eq!(after_switch_back, ((false, None), Some(String::new())));

    // 2. Ordered control: Turn 2 Stop #1 rejects first -> both panels show failure -> Stop #2 succeeds -> both panels clear.
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.running_a = true;
        guard.reject_cancel_a = true;
        guard.journal_entries_a.push(
            json!({"event": {"type": "turn/start", "seq": 3, "time": 4, "data": {"turn": 2}}}),
        );
    }
    let tx_a2 = endpoint.inner.lock().unwrap().journal_txs["a"].clone();
    tx_a2
        .send(Ok(json!({
            "type": "event",
            "generation": "g",
            "sessionId": "a",
            "entry": {"event": {"type": "turn/start", "seq": 3, "time": 4, "data": {"turn": 2}}}
        })))
        .unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].run_open));

    binding.cancel_scope_at_epoch(epoch, &scope_a);
    for _ in 0..50 {
        if binding.error_for_session(Some("a")).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ((has_panel_ord, tr_ord), tq_ord) = inspect_rendered_errors(&workbench, &mut surfaces);
    assert!(has_panel_ord);
    assert!(tr_ord.is_some_and(|t| t.contains("cancel rejected (a)")));
    assert!(tq_ord.is_some_and(|t| t.contains("cancel rejected (a)")));

    endpoint.inner.lock().unwrap().reject_cancel_a = false;
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    for _ in 0..50 {
        if binding.error_for_session(Some("a")).is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let after_ordered = inspect_rendered_errors(&workbench, &mut surfaces);
    assert_eq!(after_ordered, ((false, None), Some(String::new())));

    // 3. Adjacent ("between") permutation on Turn 3: Click 1 (parked) -> Click 2 (parked) -> Recv 1 rejects -> Recv 2 succeeds -> both panels clear & B -> A stays clean.
    endpoint.inner.lock().unwrap().running_a = false;
    endpoint.inner.lock().unwrap().journal_entries_a.push(
        json!({"event": {"type": "turn/end", "seq": 4, "time": 5, "data": {"turn": 2, "reason": "aborted"}}}),
    );
    tx_a2
        .send(Ok(json!({
            "type": "event",
            "generation": "g",
            "sessionId": "a",
            "entry": {"event": {"type": "turn/end", "seq": 4, "time": 5, "data": {"turn": 2, "reason": "aborted"}}}
        })))
        .unwrap();
    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    endpoint.inner.lock().unwrap().running_a = true;
    endpoint
        .inner
        .lock()
        .unwrap()
        .journal_entries_a
        .push(json!({"event": {"type": "turn/start", "seq": 5, "time": 6, "data": {"turn": 3}}}));
    tx_a2
        .send(Ok(json!({
            "type": "event",
            "generation": "g",
            "sessionId": "a",
            "entry": {"event": {"type": "turn/start", "seq": 5, "time": 6, "data": {"turn": 3}}}
        })))
        .unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].run_open));

    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.gate_cancel_a = true;
        guard.reject_cancel_a = true;
    }
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    rt.block_on(endpoint.cancel_gate_entered.notified());

    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.gate_cancel_a = false;
        guard.gate_ok_a = true;
        guard.reject_cancel_a = false;
    }
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    rt.block_on(endpoint.cancel_ok_entered.notified());

    endpoint.cancel_gate_a.notify_one();
    for _ in 0..200 {
        if binding.error_for_session(Some("a")).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let ((has_panel_bt1, tr_bt1), tq_bt1) = inspect_rendered_errors(&workbench, &mut surfaces);
    assert!(has_panel_bt1);
    assert!(tr_bt1.is_some_and(|t| t.contains("cancel rejected (a)")));
    assert!(tq_bt1.is_some_and(|t| t.contains("cancel rejected (a)")));

    endpoint.cancel_ok_release.notify_one();
    for _ in 0..200 {
        if binding.error_for_session(Some("a")).is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    endpoint.inner.lock().unwrap().running_a = false;
    endpoint.inner.lock().unwrap().journal_entries_a.push(
        json!({"event": {"type": "turn/end", "seq": 6, "time": 7, "data": {"turn": 3, "reason": "aborted"}}}),
    );
    tx_a2
        .send(Ok(json!({
            "type": "event",
            "generation": "g",
            "sessionId": "a",
            "entry": {"event": {"type": "turn/end", "seq": 6, "time": 7, "data": {"turn": 3, "reason": "aborted"}}}
        })))
        .unwrap();
    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    let after_between = inspect_rendered_errors(&workbench, &mut surfaces);
    assert_eq!(after_between, ((false, None), Some(String::new())));

    binding.select_session("b");
    rt.block_on(wait_store(&runtime, |s| s.sessions["b"].journal_ready));
    let ((has_panel_b2, tr_b2), tq_b2) = inspect_rendered_errors(&workbench, &mut surfaces);
    assert!(has_panel_b2);
    assert!(tr_b2.is_some_and(|t| t.contains("Cancel failed")));
    assert!(tq_b2.is_some_and(|t| t.contains("Cancel failed")));

    binding.select_session("a");
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].journal_ready));
    let after_b_to_a = inspect_rendered_errors(&workbench, &mut surfaces);
    assert_eq!(after_b_to_a, ((false, None), Some(String::new())));

    rt.block_on(runtime.stop()).unwrap();
}

fn visible_sidebar_names(host: &ContentHost, surface: &SidebarSurface) -> Vec<String> {
    surface
        .group_list_ids()
        .into_iter()
        .flat_map(|list_id| {
            host.get(list_id)
                .and_then(|c| c.component::<KeyedSelectableListContent>())
                .map(|list| {
                    list.semantic_parts()
                        .into_iter()
                        .filter(|p| p.semantics.role != ContentRole::Button)
                        .map(|p| p.semantics.name)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
        .collect()
}

fn find_row_list_and_frame(
    host: &ContentHost,
    surface: &SidebarSurface,
    label: &str,
) -> (tekes_ui_controls::composition::ComponentId, Rect, usize) {
    for list_id in surface.group_list_ids() {
        if let Some(list) = host
            .get(list_id)
            .and_then(|n| n.component::<KeyedSelectableListContent>())
            && let Some(part) = list
                .semantic_parts()
                .into_iter()
                .find(|p| p.semantics.name == label)
        {
            return (list_id, part.frame, part.index);
        }
    }
    panic!("missing row `{label}` in rendered sidebar groups");
}

fn row_center_in_groups(host: &ContentHost, surface: &SidebarSurface, label: &str) -> Point {
    let (_, frame, _) = find_row_list_and_frame(host, surface, label);
    Point::new(
        frame.origin.x + frame.size.width * 0.5,
        frame.origin.y + frame.size.height * 0.5,
    )
}

fn sync_binding_sidebar(
    binding: &RunWorkbenchBinding,
    prefs: &SidebarPreferences,
    host: &mut ContentHost,
    surface: &mut SidebarSurface,
    text: &mut TestTextBackend,
    rect: Rect,
) {
    let vm = SidebarViewModel {
        projection: binding.sidebar_projection(prefs),
        selected_session: binding.active_session_address(),
        show_endpoint_badges: false,
    };
    surface.sync(host, &vm, ResponsiveWidthMode::Expanded);
    host.render(
        &mut Scene::new(),
        text,
        rect,
        rect,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
}

#[test]
fn session_sidebar_container_renders_confirmed_titles_matches_search_and_routes_explicit_archive_unarchive()
 {
    let endpoint = ErrorScopeEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "running": false, "blank": false, "updatedAt": 10, "projections": {"asOfSeq": 1, "values": {"title": "Acceptance A"}}}),
            json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 20, "projections": {"asOfSeq": 10, "values": {"title": "Acceptance B"}}}),
            json!({"sessionId": "c", "running": false, "blank": false, "updatedAt": 5, "status": "archived", "projections": {"asOfSeq": 2, "values": {"title": "Archived C"}}}),
        ]);
        guard.archived_ids = vec!["c".to_owned()];
    }

    let rt = tokio::runtime::Runtime::new().unwrap();
    let runtime = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            "error-scope",
            Arc::new(endpoint.clone()),
        ));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        runtime
    });
    let controller =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
    let workbench = SharedAgentWorkbench::new();
    let binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "error-scope",
            Arc::clone(&runtime),
            controller,
            rt.handle().clone(),
            workbench.wake_hub(),
        )
    };
    binding.open_initial_session("a").unwrap();
    workbench.attach_run_binding(Arc::clone(&binding));

    let main = AgentRunContainer::build("run", workbench.clone()).unwrap();
    let sidebar = SessionSidebarContainer::build("sidebar", workbench).unwrap();
    let _app = AppWindow::from_containers(
        vec![sidebar.into(), main.into()],
        PresentationOptions::new("run").nav_bar("sidebar"),
    )
    .unwrap();

    let mut host = ContentHost::new(SidebarSurface::build_content()).unwrap();
    host.set_window_active(true);
    host.set_action_events(true);
    SidebarSurface::bind_context_menu(&mut host);
    let mut surface = SidebarSurface::new();
    let mut text = TestTextBackend::new();
    let rect = Rect::new(0.0, 0.0, 320.0, 640.0);
    let prefs = SidebarPreferences {
        show_archived: true,
        ..Default::default()
    };

    sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);
    let names = visible_sidebar_names(&host, &surface);
    assert!(
        names.iter().any(|n| n == "Acceptance B"),
        "names: {names:?}"
    );

    binding.select_session("b");
    rt.block_on(wait_store(&runtime, |s| s.sessions["b"].journal_ready));
    sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);

    let trigger_menu_item = |host: &mut ContentHost,
                             surface: &mut SidebarSurface,
                             text: &mut TestTextBackend,
                             target_title: &str,
                             item_label: &str| {
        let (list_id, _, _) = find_row_list_and_frame(host, surface, target_title);
        let menu_id = surface
            .list_context_menu_id(list_id)
            .expect("list context menu bound");
        assert!(
            host.accessibility_action(list_id, None, AccessibilityAction::ShowMenu)
                .consumed
        );
        host.render(
            &mut Scene::new(),
            text,
            rect,
            rect,
            Palette::from(Theme::LIGHT),
        )
        .unwrap();
        let part_id = host
            .get(menu_id)
            .and_then(|c| c.component::<MenuContent>())
            .unwrap()
            .semantic_parts()
            .into_iter()
            .find(|p| p.semantics.role == ContentRole::MenuItem && p.semantics.name == item_label)
            .unwrap_or_else(|| panic!("expected MenuItem `{item_label}`"))
            .index;
        let pick_resp =
            host.accessibility_action(menu_id, Some(part_id), AccessibilityAction::Press);
        assert!(pick_resp.activated);
        let records = host.drain_action_records();
        let selected = binding.active_session_address();
        for intent in surface.handle_actions(host, selected.as_ref(), &records) {
            match intent {
                SidebarIntent::ArchiveSession(addr) => binding.archive_session(&addr.session_id),
                SidebarIntent::UnarchiveSession(addr) => {
                    binding.unarchive_session(&addr.session_id)
                }
                _ => {}
            }
        }
    };

    // Archive B, restore B externally, reconnect -> B reappears active -> menu "Archive thread" sends session.archive to B.
    trigger_menu_item(
        &mut host,
        &mut surface,
        &mut text,
        "Acceptance B",
        "Archive thread",
    );
    for _ in 0..80 {
        if endpoint
            .inner
            .lock()
            .unwrap()
            .rpcs
            .iter()
            .any(|(m, p)| m == "session.archive" && p["sessionId"] == "b")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    rt.block_on(runtime.reconnect()).unwrap();
    rt.block_on(runtime.unarchive("b", "ext-restore")).unwrap();
    rt.block_on(runtime.reconnect()).unwrap();
    binding.select_session("b");
    rt.block_on(wait_store(&runtime, |s| s.sessions["b"].journal_ready));
    sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);
    assert!(
        visible_sidebar_names(&host, &surface)
            .iter()
            .any(|n| n == "Acceptance B")
    );

    let rpc_start = endpoint.inner.lock().unwrap().rpcs.len();
    trigger_menu_item(
        &mut host,
        &mut surface,
        &mut text,
        "Acceptance B",
        "Archive thread",
    );
    for _ in 0..80 {
        if endpoint.inner.lock().unwrap().rpcs[rpc_start..]
            .iter()
            .any(|(m, p)| m == "session.archive" && p["sessionId"] == "b")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let after_rpcs = endpoint.inner.lock().unwrap().rpcs[rpc_start..].to_vec();
    assert!(
        after_rpcs
            .iter()
            .any(|(m, p)| m == "session.archive" && p["sessionId"] == "b")
    );
    assert!(!after_rpcs.iter().any(|(m, _)| m == "session.unarchive"));

    // Selecting authoritatively archived row C flips context menu to "Unarchive" and routes to session.unarchive.
    binding.select_session("c");
    rt.block_on(wait_store(&runtime, |s| s.sessions["c"].journal_ready));
    sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);
    assert!(
        visible_sidebar_names(&host, &surface)
            .iter()
            .any(|n| n == "Archived C (Archived)")
    );
    let c_rpc_start = endpoint.inner.lock().unwrap().rpcs.len();
    trigger_menu_item(
        &mut host,
        &mut surface,
        &mut text,
        "Archived C (Archived)",
        "Unarchive",
    );
    for _ in 0..80 {
        if endpoint.inner.lock().unwrap().rpcs[c_rpc_start..]
            .iter()
            .any(|(m, p)| m == "session.unarchive" && p["sessionId"] == "c")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let c_rpcs = endpoint.inner.lock().unwrap().rpcs[c_rpc_start..].to_vec();
    assert!(
        c_rpcs
            .iter()
            .any(|(m, p)| m == "session.unarchive" && p["sessionId"] == "c")
    );
    assert!(!c_rpcs.iter().any(|(m, _)| m == "session.archive"));

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn sidebar_secondary_click_targets_clicked_row_preserving_selection_and_cancels_when_row_disappears()
 {
    let endpoint = ErrorScopeEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "running": false, "blank": false, "updatedAt": 10, "projections": {"asOfSeq": 1, "values": {"title": "Acceptance A"}}}),
            json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 20, "status": "archived", "projections": {"asOfSeq": 2, "values": {"title": "Archived B"}}}),
            json!({"sessionId": "c", "running": false, "blank": false, "updatedAt": 30, "projections": {"asOfSeq": 3, "values": {"title": "Acceptance C"}}}),
        ]);
        guard.archived_ids = vec!["b".to_owned()];
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    let runtime = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            "error-scope",
            Arc::new(endpoint.clone()),
        ));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        runtime
    });
    let controller =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
    let workbench = SharedAgentWorkbench::new();
    let binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "error-scope",
            Arc::clone(&runtime),
            controller,
            rt.handle().clone(),
            workbench.wake_hub(),
        )
    };
    binding.open_initial_session("a").unwrap();
    workbench.attach_run_binding(Arc::clone(&binding));

    let main = AgentRunContainer::build("run", workbench.clone()).unwrap();
    let sidebar = SessionSidebarContainer::build("sidebar", workbench).unwrap();
    let _app = AppWindow::from_containers(
        vec![sidebar.into(), main.into()],
        PresentationOptions::new("run").nav_bar("sidebar"),
    )
    .unwrap();

    let mut host = ContentHost::new(SidebarSurface::build_content()).unwrap();
    host.set_window_active(true);
    host.set_action_events(true);
    SidebarSurface::bind_context_menu(&mut host);
    let mut surface = SidebarSurface::new();
    let mut text = TestTextBackend::new();
    let rect = Rect::new(0.0, 0.0, 320.0, 640.0);
    let mut prefs = SidebarPreferences {
        show_archived: true,
        ..Default::default()
    };

    let addr = |sid: &str| SessionAddress {
        endpoint_id: "error-scope".to_owned(),
        session_id: sid.to_owned(),
    };

    let dispatch_row_menu = |host: &mut ContentHost,
                             surface: &mut SidebarSurface,
                             text: &mut TestTextBackend,
                             row_label: &str,
                             expected_sid: &str,
                             item_label: &str|
     -> Vec<SidebarIntent> {
        let point = row_center_in_groups(host, surface, row_label);
        let resp = host
            .event_with_text(
                &ContentEvent::Pointer(PointerEvent {
                    position: point,
                    phase: PointerPhase::Down,
                    button: Some(PointerButton::Secondary),
                    modifiers: PointerModifiers::default(),
                    click_count: 1,
                }),
                text,
            )
            .unwrap();
        assert!(
            resp.consumed,
            "secondary click on `{row_label}` must consume"
        );
        host.render(
            &mut Scene::new(),
            text,
            rect,
            rect,
            Palette::from(Theme::LIGHT),
        )
        .unwrap();
        let menu_id = surface
            .open_context_menu_id(host)
            .expect("row context menu must open");
        assert_eq!(
            Some(menu_id),
            surface.row_context_menu_id(&addr(expected_sid))
        );
        let part_id = host
            .get(menu_id)
            .and_then(|c| c.component::<MenuContent>())
            .unwrap()
            .semantic_parts()
            .into_iter()
            .find(|p| p.semantics.role == ContentRole::MenuItem && p.semantics.name == item_label)
            .unwrap_or_else(|| panic!("expected menu item `{item_label}` on `{expected_sid}`"))
            .index;
        let pick_resp =
            host.accessibility_action(menu_id, Some(part_id), AccessibilityAction::Press);
        assert!(pick_resp.activated);
        let records = host.drain_action_records();
        let selected = binding.active_session_address();
        surface.handle_actions(host, selected.as_ref(), &records)
    };

    sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);
    assert_eq!(binding.current_scope().unwrap().session_id, "a");

    // 1. While A is selected, right-clicking archived B opens B's menu ("Unarchive") and dispatches to B.
    let intents = dispatch_row_menu(
        &mut host,
        &mut surface,
        &mut text,
        "Archived B (Archived)",
        "b",
        "Unarchive",
    );
    assert_eq!(intents, vec![SidebarIntent::UnarchiveSession(addr("b"))]);
    assert_eq!(binding.current_scope().unwrap().session_id, "a");
    let rpc_start = endpoint.inner.lock().unwrap().rpcs.len();
    binding.unarchive_session("b");
    for _ in 0..80 {
        if endpoint.inner.lock().unwrap().rpcs[rpc_start..]
            .iter()
            .any(|(m, p)| m == "session.unarchive" && p["sessionId"] == "b")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    rt.block_on(runtime.reconnect()).unwrap();
    sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);

    // 2. While A is selected, right-clicking active C -> Archive targets C, NOT A.
    let rpc_start_c = endpoint.inner.lock().unwrap().rpcs.len();
    let intents_c = dispatch_row_menu(
        &mut host,
        &mut surface,
        &mut text,
        "Acceptance C",
        "c",
        "Archive thread",
    );
    assert_eq!(intents_c, vec![SidebarIntent::ArchiveSession(addr("c"))]);
    for intent in intents_c {
        if let SidebarIntent::ArchiveSession(a) = intent {
            binding.archive_session(&a.session_id);
        }
    }
    for _ in 0..80 {
        if endpoint.inner.lock().unwrap().rpcs[rpc_start_c..]
            .iter()
            .any(|(m, p)| m == "session.archive" && p["sessionId"] == "c")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let c_rpcs = endpoint.inner.lock().unwrap().rpcs[rpc_start_c..].to_vec();
    assert!(
        c_rpcs
            .iter()
            .any(|(m, p)| m == "session.archive" && p["sessionId"] == "c")
    );
    assert!(
        !c_rpcs
            .iter()
            .any(|(m, p)| m == "session.archive" && p["sessionId"] == "a")
    );
    assert_eq!(binding.current_scope().unwrap().session_id, "a");
    rt.block_on(runtime.reconnect()).unwrap();
    sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);

    // 3. While A is selected, Pin / Unpin and Rename on visible B target B while keeping A selected.
    let pin_intents = dispatch_row_menu(
        &mut host,
        &mut surface,
        &mut text,
        "Archived B (Archived)",
        "b",
        "Pin",
    );
    assert_eq!(pin_intents, vec![SidebarIntent::TogglePin(addr("b"))]);
    assert_eq!(binding.current_scope().unwrap().session_id, "a");

    let rename_open = dispatch_row_menu(
        &mut host,
        &mut surface,
        &mut text,
        "Archived B (Archived)",
        "b",
        "Rename",
    );
    assert!(rename_open.is_empty());
    host.render(
        &mut Scene::new(),
        &mut text,
        rect,
        rect,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    let rename_field = host
        .get_mut(SIDEBAR_RENAME_INPUT_ID)
        .and_then(|n| n.component_mut::<tekes_ui_controls::composition::TextFieldContent>())
        .unwrap();
    rename_field.select_all();
    rename_field.insert_text("B Renamed Off Selection", None);
    let save_resp =
        host.accessibility_action(SIDEBAR_RENAME_BTN_ID, None, AccessibilityAction::Press);
    assert!(save_resp.activated);
    let save_records = host.drain_action_records();
    let a_addr = addr("a");
    let rename_intents = surface.handle_actions(&mut host, Some(&a_addr), &save_records);
    assert_eq!(
        rename_intents,
        vec![SidebarIntent::RenameSession {
            address: addr("b"),
            title: "B Renamed Off Selection".to_owned(),
        }]
    );
    assert_eq!(binding.current_scope().unwrap().session_id, "a");

    // 4. Empty space right-click inside group 0 list does NOT target selected A.
    let list0_id = surface.group_list_ids()[0];
    let list_frame = host.get(list0_id).unwrap().frame();
    let empty_point = Point::new(
        list_frame.origin.x + list_frame.size.width * 0.5,
        list_frame.origin.y + list_frame.size.height + 2.0,
    );
    let _ = host.event_with_text(
        &ContentEvent::Pointer(PointerEvent {
            position: empty_point,
            phase: PointerPhase::Down,
            button: Some(PointerButton::Secondary),
            modifiers: PointerModifiers::default(),
            click_count: 1,
        }),
        &mut text,
    );
    host.render(
        &mut Scene::new(),
        &mut text,
        rect,
        rect,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    if host
        .get(SIDEBAR_CONTEXT_MENU_ID)
        .and_then(|c| c.component::<MenuContent>())
        .is_some_and(MenuContent::is_open)
    {
        let part_id = host
            .get(SIDEBAR_CONTEXT_MENU_ID)
            .and_then(|c| c.component::<MenuContent>())
            .unwrap()
            .semantic_parts()
            .into_iter()
            .find(|p| {
                p.semantics.role == ContentRole::MenuItem && p.semantics.name == "Archive thread"
            })
            .unwrap()
            .index;
        let _ = host.accessibility_action(
            SIDEBAR_CONTEXT_MENU_ID,
            Some(part_id),
            AccessibilityAction::Press,
        );
        let empty_records = host.drain_action_records();
        let empty_intents = surface.handle_actions(&mut host, Some(&a_addr), &empty_records);
        assert!(
            empty_intents.is_empty(),
            "empty-space pointer menu must not hit A: {empty_intents:?}"
        );
    }

    // 5. If clicked row B disappears after menu/rename opened, action cancels (never falls back to A).
    let open_rename = dispatch_row_menu(
        &mut host,
        &mut surface,
        &mut text,
        "Archived B (Archived)",
        "b",
        "Rename",
    );
    assert!(open_rename.is_empty());
    host.get_mut(SIDEBAR_RENAME_INPUT_ID)
        .and_then(|n| n.component_mut::<tekes_ui_controls::composition::TextFieldContent>())
        .unwrap()
        .insert_text("Should Cancel", None);
    prefs.show_archived = false;
    sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);
    assert!(host.get(SIDEBAR_RENAME_INPUT_ID).is_none());
    assert!(surface.row_context_menu_id(&addr("b")).is_none());

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn list_context_menu_pins_or_retires_target_across_accessibility_keyboard_and_pointer_flows() {
    let endpoint = ErrorScopeEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "running": false, "blank": false, "updatedAt": 30, "projections": {"asOfSeq": 1, "values": {"title": "Acceptance A"}}}),
            json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 20, "projections": {"asOfSeq": 1, "values": {"title": "Acceptance B"}}}),
            json!({"sessionId": "c", "running": false, "blank": false, "updatedAt": 10, "projections": {"asOfSeq": 1, "values": {"title": "Acceptance C"}}}),
        ]);
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    let runtime = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            "error-scope",
            Arc::new(endpoint.clone()),
        ));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        runtime
    });
    let controller =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
    let workbench = SharedAgentWorkbench::new();
    let binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "error-scope",
            Arc::clone(&runtime),
            controller,
            rt.handle().clone(),
            workbench.wake_hub(),
        )
    };
    binding.open_initial_session("a").unwrap();
    workbench.attach_run_binding(Arc::clone(&binding));

    let main = AgentRunContainer::build("run", workbench.clone()).unwrap();
    let sidebar = SessionSidebarContainer::build("sidebar", workbench).unwrap();
    let _app = AppWindow::from_containers(
        vec![sidebar.into(), main.into()],
        PresentationOptions::new("run").nav_bar("sidebar"),
    )
    .unwrap();

    let mut host = ContentHost::new(SidebarSurface::build_content()).unwrap();
    host.set_window_active(true);
    host.set_action_events(true);
    let mut surface = SidebarSurface::new();
    let mut text = TestTextBackend::new();
    let rect = Rect::new(0.0, 0.0, 320.0, 640.0);
    let prefs = SidebarPreferences::default();

    let addr = |sid: &str| SessionAddress {
        endpoint_id: "error-scope".to_owned(),
        session_id: sid.to_owned(),
    };

    let trigger_archive_item =
        |host: &mut ContentHost,
         surface: &mut SidebarSurface,
         menu_id: tekes_ui_controls::composition::ComponentId| {
            let part_id = host
                .get(menu_id)
                .and_then(|c| c.component::<MenuContent>())
                .unwrap()
                .semantic_parts()
                .into_iter()
                .find(|p| {
                    p.semantics.role == ContentRole::MenuItem
                        && p.semantics.name == "Archive thread"
                })
                .unwrap()
                .index;
            let resp =
                host.accessibility_action(menu_id, Some(part_id), AccessibilityAction::Press);
            assert!(resp.activated);
            let records = host.drain_action_records();
            let selected = binding.active_session_address();
            surface.handle_actions(host, selected.as_ref(), &records)
        };

    sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);
    SidebarSurface::bind_context_menu(&mut host);
    let list_id = surface.group_list_ids()[0];

    // 1. Accessibility ShowMenu on A without list focus -> switch to C + sync retires stale menu and NEVER archives C.
    let list_keys = host
        .get(list_id)
        .and_then(|c| c.component::<KeyedSelectableListContent>())
        .map(|l| (l.focused_key(), l.selected_key()))
        .unwrap();
    assert!(list_keys.0.is_none() && list_keys.1.is_some());
    assert!(
        host.accessibility_action(list_id, None, AccessibilityAction::ShowMenu)
            .consumed
    );
    host.render(
        &mut Scene::new(),
        &mut text,
        rect,
        rect,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    assert_eq!(
        surface.open_context_menu_id(&host),
        Some(SIDEBAR_CONTEXT_MENU_ID)
    );
    binding.select_session("c");
    assert_eq!(binding.current_scope().unwrap().session_id, "c");
    sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);
    assert_eq!(surface.open_context_menu_id(&host), None);
    let _ = host.drain_action_records();

    // Subsequent ShowMenu on C still opens cleanly and targets C.
    assert!(
        host.accessibility_action(list_id, None, AccessibilityAction::ShowMenu)
            .consumed
    );
    host.render(
        &mut Scene::new(),
        &mut text,
        rect,
        rect,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    assert_eq!(
        surface.open_context_menu_id(&host),
        Some(SIDEBAR_CONTEXT_MENU_ID)
    );
    let c_intents = trigger_archive_item(&mut host, &mut surface, SIDEBAR_CONTEXT_MENU_ID);
    assert_eq!(c_intents, vec![SidebarIntent::ArchiveSession(addr("c"))]);

    // 2. Stable ShowMenu on A (selection stays A) archives A.
    binding.select_session("a");
    sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);
    assert!(
        host.accessibility_action(list_id, None, AccessibilityAction::ShowMenu)
            .consumed
    );
    host.render(
        &mut Scene::new(),
        &mut text,
        rect,
        rect,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    let stable_intents = trigger_archive_item(&mut host, &mut surface, SIDEBAR_CONTEXT_MENU_ID);
    assert_eq!(
        stable_intents,
        vec![SidebarIntent::ArchiveSession(addr("a"))]
    );

    // 3. Keyboard Shift+F10 on focused row A -> switch selection to C + sync keeps focus on A -> archives A.
    sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);
    let _ = host.focus(Some(list_id), true);
    let shift_f10 = ContentKeyEvent {
        key: None,
        down: true,
        repeat: false,
        modifiers: InputModifiers {
            shift: true,
            ..Default::default()
        },
        native_code: 109,
        characters: "\u{f70d}".into(),
        characters_ignoring_modifiers: "\u{f70d}".into(),
    };
    assert!(host.event(&ContentEvent::KeyInput(shift_f10)).consumed);
    host.render(
        &mut Scene::new(),
        &mut text,
        rect,
        rect,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    let a_menu_id = surface
        .row_context_menu_id(&addr("a"))
        .expect("per-row menu bound to a");
    assert_eq!(surface.open_context_menu_id(&host), Some(a_menu_id));
    binding.select_session("c");
    sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);
    assert_eq!(surface.open_context_menu_id(&host), Some(a_menu_id));
    let kbd_intents = trigger_archive_item(&mut host, &mut surface, a_menu_id);
    assert_eq!(kbd_intents, vec![SidebarIntent::ArchiveSession(addr("a"))]);

    // 4. Pointer right-click on non-current row B -> switch selection to C + sync -> archives B.
    let point_b = row_center_in_groups(&host, &surface, "Acceptance B");
    assert!(
        host.event(&ContentEvent::Pointer(PointerEvent {
            position: point_b,
            phase: PointerPhase::Down,
            button: Some(PointerButton::Secondary),
            modifiers: PointerModifiers::default(),
            click_count: 1,
        }))
        .consumed
    );
    host.render(
        &mut Scene::new(),
        &mut text,
        rect,
        rect,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    let row_b_menu = surface.row_context_menu_id(&addr("b")).unwrap();
    assert_eq!(surface.open_context_menu_id(&host), Some(row_b_menu));
    binding.select_session("c");
    sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);
    let ptr_intents = trigger_archive_item(&mut host, &mut surface, row_b_menu);
    assert_eq!(ptr_intents, vec![SidebarIntent::ArchiveSession(addr("b"))]);

    assert!(
        !endpoint
            .inner
            .lock()
            .unwrap()
            .rpcs
            .iter()
            .any(|(m, _)| m == "session.archive")
    );
    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn list_context_menu_dismiss_refocus_reopen_targets_new_focused_row_after_background_sync() {
    let endpoint = ErrorScopeEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "running": false, "blank": false, "updatedAt": 30, "projections": {"asOfSeq": 1, "values": {"title": "Acceptance A"}}}),
            json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 20, "projections": {"asOfSeq": 1, "values": {"title": "Acceptance B"}}}),
            json!({"sessionId": "c", "running": false, "blank": false, "updatedAt": 10, "projections": {"asOfSeq": 1, "values": {"title": "Acceptance C"}}}),
        ]);
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    let runtime = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            "error-scope",
            Arc::new(endpoint.clone()),
        ));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        runtime
    });
    let controller =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
    let workbench = SharedAgentWorkbench::new();
    let binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "error-scope",
            Arc::clone(&runtime),
            controller,
            rt.handle().clone(),
            workbench.wake_hub(),
        )
    };
    binding.open_initial_session("a").unwrap();
    workbench.attach_run_binding(Arc::clone(&binding));

    let main = AgentRunContainer::build("run", workbench.clone()).unwrap();
    let sidebar = SessionSidebarContainer::build("sidebar", workbench.clone()).unwrap();
    let _app = AppWindow::from_containers(
        vec![sidebar.into(), main.into()],
        PresentationOptions::new("run").nav_bar("sidebar"),
    )
    .unwrap();

    let mut host = ContentHost::new(SidebarSurface::build_content()).unwrap();
    host.set_window_active(true);
    host.set_action_events(true);
    let mut surface = SidebarSurface::new();
    let mut text = TestTextBackend::new();
    let rect = Rect::new(0.0, 0.0, 320.0, 640.0);
    let prefs = SidebarPreferences::default();
    let addr = |sid: &str| SessionAddress {
        endpoint_id: "error-scope".to_owned(),
        session_id: sid.to_owned(),
    };
    let a_addr = addr("a");

    sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);
    SidebarSurface::bind_context_menu(&mut host);
    let list_id = surface.group_list_ids()[0];

    // 1. Open list menu #1 on selected A (no focused row).
    assert!(
        host.accessibility_action(list_id, None, AccessibilityAction::ShowMenu)
            .consumed
    );
    host.render(
        &mut Scene::new(),
        &mut text,
        rect,
        rect,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    assert_eq!(
        surface.open_context_menu_id(&host),
        Some(SIDEBAR_CONTEXT_MENU_ID)
    );
    let first_archive_idx = host
        .get(SIDEBAR_CONTEXT_MENU_ID)
        .and_then(|c| c.component::<MenuContent>())
        .unwrap()
        .semantic_parts()
        .into_iter()
        .find(|p| p.semantics.role == ContentRole::MenuItem && p.semantics.name == "Archive thread")
        .unwrap()
        .index;

    // 2. Publish unrelated workbench background note -> advances revision -> sync with menu #1 open on A.
    let prev_rev = workbench.sync_background_revision();
    let sender = workbench.publish_background_note_sender();
    sender.publish("Unrelated background note");
    assert!(workbench.sync_background_revision() > prev_rev);
    sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);
    assert_eq!(
        surface.open_context_menu_id(&host),
        Some(SIDEBAR_CONTEXT_MENU_ID)
    );

    // 3. Dismiss menu #1 via Escape WITHOUT syncing sidebar afterward.
    let _ = host.drain_action_records();
    let esc = ContentEvent::KeyInput(ContentKeyEvent {
        key: Some(ControlKey::Escape),
        down: true,
        repeat: false,
        modifiers: InputModifiers::default(),
        native_code: 53,
        characters: "\u{1b}".into(),
        characters_ignoring_modifiers: "\u{1b}".into(),
    });
    assert!(host.event(&esc).consumed);
    assert_eq!(surface.open_context_menu_id(&host), None);
    let esc_records = host.drain_action_records();
    assert!(
        surface
            .handle_actions(&mut host, Some(&a_addr), &esc_records)
            .is_empty()
    );

    // 4. Move AX focus ONLY to C while binding selection remains A (no sync in between).
    let (_, _, c_item_idx) = find_row_list_and_frame(&host, &surface, "Acceptance C");
    let _ = host.accessibility_action(list_id, Some(c_item_idx), AccessibilityAction::Focus);
    let focus_records = host.drain_action_records();
    assert!(
        surface
            .handle_actions(&mut host, Some(&a_addr), &focus_records)
            .is_empty()
    );
    assert_eq!(binding.current_scope().unwrap().session_id, "a");

    // 5. Reopen list menu #2, verify fresh Archive token != first_archive_idx, also test sync while menu #2 is open!
    assert!(
        host.accessibility_action(list_id, None, AccessibilityAction::ShowMenu)
            .consumed
    );
    host.render(
        &mut Scene::new(),
        &mut text,
        rect,
        rect,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    assert_eq!(
        surface.open_context_menu_id(&host),
        Some(SIDEBAR_CONTEXT_MENU_ID)
    );
    let next_archive_idx = host
        .get(SIDEBAR_CONTEXT_MENU_ID)
        .and_then(|c| c.component::<MenuContent>())
        .unwrap()
        .semantic_parts()
        .into_iter()
        .find(|p| p.semantics.role == ContentRole::MenuItem && p.semantics.name == "Archive thread")
        .unwrap()
        .index;
    assert_ne!(first_archive_idx, next_archive_idx);

    sender.publish("Second background note");
    sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);
    assert_eq!(
        surface.open_context_menu_id(&host),
        Some(SIDEBAR_CONTEXT_MENU_ID)
    );

    // Stale first token must never activate anything.
    let stale = host.accessibility_action(
        SIDEBAR_CONTEXT_MENU_ID,
        Some(first_archive_idx),
        AccessibilityAction::Press,
    );
    assert!(!stale.activated);
    let stale_records = host.drain_action_records();
    assert!(
        surface
            .handle_actions(&mut host, Some(&a_addr), &stale_records)
            .is_empty()
    );

    // Fresh token activates Archive for C ONLY (NOT A!).
    let press = host.accessibility_action(
        SIDEBAR_CONTEXT_MENU_ID,
        Some(next_archive_idx),
        AccessibilityAction::Press,
    );
    assert!(press.activated);
    let press_records = host.drain_action_records();
    let intents = surface.handle_actions(&mut host, Some(&a_addr), &press_records);
    assert_eq!(intents, vec![SidebarIntent::ArchiveSession(addr("c"))]);

    // 6. Verify removing focused/selected target under search filter retires open menu without changing A selection.
    assert!(
        host.accessibility_action(list_id, None, AccessibilityAction::ShowMenu)
            .consumed
    );
    host.render(
        &mut Scene::new(),
        &mut text,
        rect,
        rect,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    assert_eq!(
        surface.open_context_menu_id(&host),
        Some(SIDEBAR_CONTEXT_MENU_ID)
    );
    binding.set_search_query("Acceptance A".to_owned());
    sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);
    assert_eq!(surface.open_context_menu_id(&host), None);
    assert_eq!(binding.current_scope().unwrap().session_id, "a");

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn list_context_menu_same_open_refocus_preserves_original_target_and_bridge_sync_retires() {
    let endpoint = ErrorScopeEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "running": false, "blank": false, "updatedAt": 30, "projections": {"asOfSeq": 1, "values": {"title": "Acceptance A"}}}),
            json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 20, "projections": {"asOfSeq": 1, "values": {"title": "Acceptance B"}}}),
            json!({"sessionId": "c", "running": false, "blank": false, "updatedAt": 10, "projections": {"asOfSeq": 1, "values": {"title": "Acceptance C"}}}),
        ]);
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    let runtime = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            "error-scope",
            Arc::new(endpoint.clone()),
        ));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        runtime
    });
    let controller =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
    let workbench = SharedAgentWorkbench::new();
    let binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "error-scope",
            Arc::clone(&runtime),
            controller,
            rt.handle().clone(),
            workbench.wake_hub(),
        )
    };
    binding.open_initial_session("a").unwrap();
    workbench.attach_run_binding(Arc::clone(&binding));

    let main = AgentRunContainer::build("run", workbench.clone()).unwrap();
    let sidebar = SessionSidebarContainer::build("sidebar", workbench.clone()).unwrap();
    let _app = AppWindow::from_containers(
        vec![sidebar.into(), main.into()],
        PresentationOptions::new("run").nav_bar("sidebar"),
    )
    .unwrap();

    let prefs = SidebarPreferences::default();
    let addr = |sid: &str| SessionAddress {
        endpoint_id: "error-scope".to_owned(),
        session_id: sid.to_owned(),
    };
    let a_addr = addr("a");

    for with_background_sync in [false, true] {
        let mut host = ContentHost::new(SidebarSurface::build_content()).unwrap();
        host.set_window_active(true);
        host.set_action_events(true);
        let mut surface = SidebarSurface::new();
        let mut text = TestTextBackend::new();
        let rect = Rect::new(0.0, 0.0, 320.0, 640.0);

        sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);
        SidebarSurface::bind_context_menu(&mut host);
        let list_id = surface.group_list_ids()[0];

        assert!(
            host.accessibility_action(list_id, None, AccessibilityAction::ShowMenu)
                .consumed
        );
        let open_records = host.drain_action_records();
        assert!(
            surface
                .handle_actions(&mut host, Some(&a_addr), &open_records)
                .is_empty()
        );
        host.render(
            &mut Scene::new(),
            &mut text,
            rect,
            rect,
            Palette::from(Theme::LIGHT),
        )
        .unwrap();
        assert_eq!(
            surface.open_context_menu_id(&host),
            Some(SIDEBAR_CONTEXT_MENU_ID)
        );
        let first_archive_idx = host
            .get(SIDEBAR_CONTEXT_MENU_ID)
            .and_then(|c| c.component::<MenuContent>())
            .unwrap()
            .semantic_parts()
            .into_iter()
            .find(|p| {
                p.semantics.role == ContentRole::MenuItem && p.semantics.name == "Archive thread"
            })
            .unwrap()
            .index;

        if with_background_sync {
            workbench
                .publish_background_note_sender()
                .publish("Background note during open A menu");
            sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);
            assert_eq!(
                surface.open_context_menu_id(&host),
                Some(SIDEBAR_CONTEXT_MENU_ID)
            );
        }

        let (_, _, c_item_idx) = find_row_list_and_frame(&host, &surface, "Acceptance C");
        let focus_resp =
            host.accessibility_action(list_id, Some(c_item_idx), AccessibilityAction::Focus);
        assert!(focus_resp.consumed && focus_resp.changed);
        let focus_records = host.drain_action_records();
        assert!(
            surface
                .handle_actions(&mut host, Some(&a_addr), &focus_records)
                .is_empty()
        );
        host.render(
            &mut Scene::new(),
            &mut text,
            rect,
            rect,
            Palette::from(Theme::LIGHT),
        )
        .unwrap();
        assert_eq!(
            surface.open_context_menu_id(&host),
            Some(SIDEBAR_CONTEXT_MENU_ID)
        );

        let press = host.accessibility_action(
            SIDEBAR_CONTEXT_MENU_ID,
            Some(first_archive_idx),
            AccessibilityAction::Press,
        );
        assert!(press.activated);
        let press_records = host.drain_action_records();
        let intents = surface.handle_actions(&mut host, Some(&a_addr), &press_records);
        assert_eq!(intents, vec![SidebarIntent::ArchiveSession(a_addr.clone())]);

        assert!(
            host.accessibility_action(list_id, None, AccessibilityAction::ShowMenu)
                .consumed
        );
        let reopen_records = host.drain_action_records();
        assert!(
            surface
                .handle_actions(&mut host, Some(&a_addr), &reopen_records)
                .is_empty()
        );
        let (_, _, b_item_idx) = find_row_list_and_frame(&host, &surface, "Acceptance B");
        let _ = host.accessibility_action(list_id, Some(b_item_idx), AccessibilityAction::Focus);
        sync_binding_sidebar(&binding, &prefs, &mut host, &mut surface, &mut text, rect);
        assert_eq!(surface.open_context_menu_id(&host), None);
    }

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn dual_endpoint_same_session_id_context_menu_routes_strictly_by_endpoint_and_keeps_selection() {
    use tekes_agent_components_ui::SIDEBAR_GROUP_DISC_BASE;
    use tekes_ui_controls::composition::DisclosureContent;

    let alpha_ep = ErrorScopeEndpoint::with_identity("ep-alpha");
    {
        let mut guard = alpha_ep.inner.lock().unwrap();
        guard.custom_items = Some(vec![
            json!({
                "sessionId": "shared-id",
                "cwd": "/work/alpha",
                "running": false,
                "blank": false,
                "updatedAt": 40,
                "projections": {"asOfSeq": 1, "values": {"title": "Alpha Shared"}}
            }),
            json!({
                "sessionId": "session-b",
                "cwd": "/work/alpha",
                "running": false,
                "blank": false,
                "updatedAt": 30,
                "projections": {"asOfSeq": 1, "values": {"title": "Alpha Row B"}}
            }),
        ]);
    }
    let beta_ep = ErrorScopeEndpoint::with_identity("ep-beta");
    {
        let mut guard = beta_ep.inner.lock().unwrap();
        guard.custom_items = Some(vec![json!({
            "sessionId": "shared-id",
            "cwd": "/work/beta",
            "running": false,
            "blank": false,
            "updatedAt": 20,
            "projections": {"asOfSeq": 1, "values": {"title": "Beta Colliding Shared"}}
        })]);
    }

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (alpha_runtime, beta_runtime) = rt.block_on(async {
        let a = Arc::new(SessionRuntime::spawn(
            "ep-alpha",
            Arc::new(alpha_ep.clone()),
        ));
        let b = Arc::new(SessionRuntime::spawn("ep-beta", Arc::new(beta_ep.clone())));
        a.wait_ready(Duration::from_secs(2)).await.unwrap();
        b.wait_ready(Duration::from_secs(2)).await.unwrap();
        (a, b)
    });
    let alpha_ctrl =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&alpha_runtime)).unwrap()) });
    let beta_ctrl =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&beta_runtime)).unwrap()) });

    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temp_dir = std::env::temp_dir().join(format!(
        "agentkit-dual-ep-accept-{}-{unique}",
        std::process::id()
    ));
    let prefs_path = temp_dir.join("thread-preferences.json");
    let store = Arc::new(ThreadPreferences::open(&prefs_path, "dual-accept").unwrap());

    let workbench = SharedAgentWorkbench::new();
    let wake: Arc<dyn UiWakeNotifier> = workbench.wake_hub();
    let alpha_binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "ep-alpha",
            Arc::clone(&alpha_runtime),
            alpha_ctrl,
            rt.handle().clone(),
            Arc::clone(&wake),
        )
    };
    let beta_binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "ep-beta",
            Arc::clone(&beta_runtime),
            beta_ctrl,
            rt.handle().clone(),
            Arc::clone(&wake),
        )
    };
    alpha_binding.open_initial_session("shared-id").unwrap();
    beta_binding.open_initial_session("shared-id").unwrap();

    let sidebar_binding = {
        let _guard = rt.enter();
        SidebarWorkbenchBinding::new(rt.handle().clone(), Arc::clone(&wake), Some(store))
    };
    workbench.attach_run_binding(Arc::clone(&alpha_binding));
    workbench.attach_run_binding(Arc::clone(&beta_binding));
    workbench.attach_sidebar_binding(Arc::clone(&sidebar_binding));

    // Confirm public SessionSidebarContainer wires inside AppWindow.
    let main = AgentRunContainer::build("run", workbench.clone()).unwrap();
    let sidebar = SessionSidebarContainer::build("sidebar", workbench.clone()).unwrap();
    let _app = AppWindow::from_containers(
        vec![sidebar.into(), main.into()],
        PresentationOptions::new("run").nav_bar("sidebar"),
    )
    .unwrap();

    let alpha_shared = SessionAddress {
        endpoint_id: "ep-alpha".to_owned(),
        session_id: "shared-id".to_owned(),
    };
    let alpha_b = SessionAddress {
        endpoint_id: "ep-alpha".to_owned(),
        session_id: "session-b".to_owned(),
    };
    let beta_shared = SessionAddress {
        endpoint_id: "ep-beta".to_owned(),
        session_id: "shared-id".to_owned(),
    };
    assert_eq!(workbench.active_session(), Some(alpha_shared.clone()));

    let mut host = ContentHost::new(SidebarSurface::build_content()).unwrap();
    host.set_window_active(true);
    host.set_action_events(true);
    let mut surface = SidebarSurface::new();
    let mut text = TestTextBackend::new();
    let rect = Rect::new(0.0, 0.0, 320.0, 640.0);

    let sync_sidebar =
        |host: &mut ContentHost, surface: &mut SidebarSurface, text: &mut TestTextBackend| {
            let vm = SidebarViewModel {
                projection: sidebar_binding.projection(),
                selected_session: workbench.active_session(),
                show_endpoint_badges: sidebar_binding.endpoint_count() > 1,
            };
            surface.sync(host, &vm, ResponsiveWidthMode::Expanded);
            host.render(
                &mut Scene::new(),
                text,
                rect,
                rect,
                Palette::from(Theme::LIGHT),
            )
            .unwrap();
        };

    let apply_intents = |intents: Vec<SidebarIntent>| {
        for intent in intents {
            match intent {
                SidebarIntent::SelectSession(a) => workbench.select_session(a),
                SidebarIntent::SearchChanged(q) => sidebar_binding.set_search_query(q),
                SidebarIntent::SetGroupCollapsed { group, collapsed } => {
                    sidebar_binding.set_group_collapsed(group, collapsed)
                }
                SidebarIntent::TogglePin(a) => sidebar_binding.toggle_pin(&a),
                SidebarIntent::RenameSession { address, title } => {
                    sidebar_binding.rename_session(&address, title)
                }
                SidebarIntent::ArchiveSession(a) => sidebar_binding.archive_session(&a),
                SidebarIntent::UnarchiveSession(a) => sidebar_binding.unarchive_session(&a),
                _ => {}
            }
        }
    };

    let trigger_row_action = |host: &mut ContentHost,
                              surface: &mut SidebarSurface,
                              text: &mut TestTextBackend,
                              row_label: &str,
                              expected_addr: &SessionAddress,
                              menu_item: &str| {
        let point = row_center_in_groups(host, surface, row_label);
        let resp = host
            .event_with_text(
                &ContentEvent::Pointer(PointerEvent {
                    position: point,
                    phase: PointerPhase::Down,
                    button: Some(PointerButton::Secondary),
                    modifiers: PointerModifiers::default(),
                    click_count: 1,
                }),
                text,
            )
            .unwrap();
        assert!(resp.consumed);
        host.render(
            &mut Scene::new(),
            text,
            rect,
            rect,
            Palette::from(Theme::LIGHT),
        )
        .unwrap();
        let menu_id = surface.open_context_menu_id(host).expect("menu opened");
        assert_eq!(Some(menu_id), surface.row_context_menu_id(expected_addr));
        let part_id = host
            .get(menu_id)
            .and_then(|c| c.component::<MenuContent>())
            .unwrap()
            .semantic_parts()
            .into_iter()
            .find(|p| p.semantics.role == ContentRole::MenuItem && p.semantics.name == menu_item)
            .unwrap_or_else(|| panic!("missing menu item `{menu_item}`"))
            .index;
        assert!(
            host.accessibility_action(menu_id, Some(part_id), AccessibilityAction::Press)
                .activated
        );
        let selected = workbench.active_session();
        let records = host.drain_action_records();
        let intents = surface.handle_actions(host, selected.as_ref(), &records);
        apply_intents(intents);
    };

    sync_sidebar(&mut host, &mut surface, &mut text);

    // 1. Archive non-selected Alpha Row B while (ep-alpha, shared-id) stays selected.
    let alpha_rpc_0 = alpha_ep.inner.lock().unwrap().rpcs.len();
    let beta_rpc_0 = beta_ep.inner.lock().unwrap().rpcs.len();
    trigger_row_action(
        &mut host,
        &mut surface,
        &mut text,
        "Alpha Row B",
        &alpha_b,
        "Archive thread",
    );
    for _ in 0..80 {
        if alpha_ep.inner.lock().unwrap().rpcs[alpha_rpc_0..]
            .iter()
            .any(|(m, p)| m == "session.archive" && p["sessionId"] == "session-b")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let alpha_rpcs_1 = alpha_ep.inner.lock().unwrap().rpcs[alpha_rpc_0..].to_vec();
    assert_eq!(
        alpha_rpcs_1,
        vec![(
            "session.archive".to_owned(),
            json!({"sessionId": "session-b"})
        )]
    );
    assert!(beta_ep.inner.lock().unwrap().rpcs[beta_rpc_0..].is_empty());
    assert_eq!(workbench.active_session(), Some(alpha_shared.clone()));

    // 2. Rename colliding Beta ("ep-beta", "shared-id") while ("ep-alpha", "shared-id") stays selected.
    let alpha_rpc_1 = alpha_ep.inner.lock().unwrap().rpcs.len();
    let beta_rpc_1 = beta_ep.inner.lock().unwrap().rpcs.len();
    trigger_row_action(
        &mut host,
        &mut surface,
        &mut text,
        "Beta Colliding Shared",
        &beta_shared,
        "Rename",
    );
    host.render(
        &mut Scene::new(),
        &mut text,
        rect,
        rect,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    let rename_field = host
        .get_mut(SIDEBAR_RENAME_INPUT_ID)
        .and_then(|n| n.component_mut::<tekes_ui_controls::composition::TextFieldContent>())
        .unwrap();
    rename_field.select_all();
    rename_field.insert_text("Beta Colliding Renamed", None);
    assert!(
        host.accessibility_action(SIDEBAR_RENAME_BTN_ID, None, AccessibilityAction::Press)
            .activated
    );
    let rename_records = host.drain_action_records();
    let rename_intents = surface.handle_actions(&mut host, Some(&alpha_shared), &rename_records);
    apply_intents(rename_intents);
    for _ in 0..80 {
        if beta_ep.inner.lock().unwrap().rpcs[beta_rpc_1..]
            .iter()
            .any(|(m, p)| m == "session.rename" && p["sessionId"] == "shared-id")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(alpha_ep.inner.lock().unwrap().rpcs[alpha_rpc_1..].is_empty());
    assert_eq!(
        beta_ep.inner.lock().unwrap().rpcs[beta_rpc_1..],
        [(
            "session.rename".to_owned(),
            json!({"sessionId": "shared-id", "title": "Beta Colliding Renamed"})
        )]
    );
    assert_eq!(workbench.active_session(), Some(alpha_shared.clone()));
    for _ in 0..80 {
        if sidebar_binding
            .projection()
            .groups
            .iter()
            .flat_map(|g| g.items.iter())
            .any(|item| item.address == beta_shared && item.title == "Beta Colliding Renamed")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    sync_sidebar(&mut host, &mut surface, &mut text);
    let names_after_rename = visible_sidebar_names(&host, &surface);
    assert!(names_after_rename.iter().any(|n| n == "Alpha Shared"));
    assert!(
        names_after_rename
            .iter()
            .any(|n| n == "Beta Colliding Renamed"),
        "expected Beta Colliding Renamed in {names_after_rename:?}; proj={:#?}",
        sidebar_binding.projection()
    );

    // 3. Archive colliding Beta ("ep-beta", "shared-id"): ONLY ep-beta receives Archive; ep-alpha untouched & selected!
    let alpha_rpc_2 = alpha_ep.inner.lock().unwrap().rpcs.len();
    let beta_rpc_2 = beta_ep.inner.lock().unwrap().rpcs.len();
    trigger_row_action(
        &mut host,
        &mut surface,
        &mut text,
        "Beta Colliding Renamed",
        &beta_shared,
        "Archive thread",
    );
    for _ in 0..80 {
        if beta_ep.inner.lock().unwrap().rpcs[beta_rpc_2..]
            .iter()
            .any(|(m, p)| m == "session.archive" && p["sessionId"] == "shared-id")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(alpha_ep.inner.lock().unwrap().rpcs[alpha_rpc_2..].is_empty());
    assert_eq!(
        beta_ep.inner.lock().unwrap().rpcs[beta_rpc_2..],
        [(
            "session.archive".to_owned(),
            json!({"sessionId": "shared-id"})
        )]
    );
    assert_eq!(workbench.active_session(), Some(alpha_shared.clone()));

    // 4. Search & group collapse NEVER alter active session identity ("ep-alpha", "shared-id").
    sidebar_binding.set_search_query("NoMatchXYZ".to_owned());
    sync_sidebar(&mut host, &mut surface, &mut text);
    assert_eq!(workbench.active_session(), Some(alpha_shared.clone()));
    sidebar_binding.set_search_query(String::new());
    sync_sidebar(&mut host, &mut surface, &mut text);
    let trigger0 = ComponentId(SIDEBAR_GROUP_DISC_BASE + 1);
    let _ = host.accessibility_action(trigger0, None, AccessibilityAction::Press);
    let collapse_records = host.drain_action_records();
    let active_after_collapse = workbench.active_session();
    let collapse_intents =
        surface.handle_actions(&mut host, active_after_collapse.as_ref(), &collapse_records);
    apply_intents(collapse_intents);
    sync_sidebar(&mut host, &mut surface, &mut text);
    assert!(
        !host
            .get(ComponentId(SIDEBAR_GROUP_DISC_BASE))
            .and_then(|c| c.component::<DisclosureContent>())
            .unwrap()
            .expanded()
    );
    assert_eq!(workbench.active_session(), Some(alpha_shared));
    assert_eq!(
        alpha_binding.current_scope().unwrap().session_id,
        "shared-id"
    );

    rt.block_on(alpha_runtime.stop()).unwrap();
    rt.block_on(beta_runtime.stop()).unwrap();
    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn archived_row_primary_click_keeps_active_session_avoids_journal_open_and_offers_restore() {
    let endpoint = ErrorScopeEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "running": false, "blank": false, "updatedAt": 30, "projections": {"asOfSeq": 1, "values": {"title": "Acceptance A"}}}),
            json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 20, "status": "archived", "projections": {"asOfSeq": 2, "values": {"title": "Archived B"}}}),
        ]);
        guard.archived_ids = vec!["b".to_owned()];
        guard.journal_entries_a = vec![json!({
            "event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "active-a-body"}}
        })];
    }

    let rt = tokio::runtime::Runtime::new().unwrap();
    let runtime = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            "error-scope",
            Arc::new(endpoint.clone()),
        ));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        runtime
    });
    let controller =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
    let workbench = SharedAgentWorkbench::new();
    let wake: Arc<dyn UiWakeNotifier> = workbench.wake_hub();
    let binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "error-scope",
            Arc::clone(&runtime),
            controller,
            rt.handle().clone(),
            Arc::clone(&wake),
        )
    };
    let sidebar_binding = {
        let _guard = rt.enter();
        SidebarWorkbenchBinding::new(rt.handle().clone(), Arc::clone(&wake), None)
    };
    workbench.attach_run_binding(Arc::clone(&binding));
    workbench.attach_sidebar_binding(Arc::clone(&sidebar_binding));
    binding.open_initial_session("a").unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions.get("a").is_some_and(|sess| sess.journal_ready) && s.sessions.contains_key("b")
    }));
    workbench.set_active_session(SessionAddress {
        endpoint_id: "error-scope".to_owned(),
        session_id: "a".to_owned(),
    });
    sidebar_binding.set_show_archived(true);

    let mut host = ContentHost::new(SidebarSurface::build_content()).unwrap();
    host.set_window_active(true);
    host.set_action_events(true);
    SidebarSurface::bind_context_menu(&mut host);
    let mut surface = SidebarSurface::new();
    let mut text = TestTextBackend::new();
    let rect = Rect::new(0.0, 0.0, 320.0, 720.0);
    let sync_ui =
        |host: &mut ContentHost, surface: &mut SidebarSurface, text: &mut TestTextBackend| {
            let vm = SidebarViewModel {
                projection: sidebar_binding.projection(),
                selected_session: workbench.active_session(),
                show_endpoint_badges: false,
            };
            surface.sync(host, &vm, ResponsiveWidthMode::Expanded);
            host.render(
                &mut Scene::new(),
                text,
                rect,
                rect,
                Palette::from(Theme::LIGHT),
            )
            .unwrap();
        };
    sync_ui(&mut host, &mut surface, &mut text);
    let _ = host.drain_action_records();

    let (archived_list_id, row_frame, _) =
        find_row_list_and_frame(&host, &surface, "Archived B (Archived)");
    let click_pt = Point::new(
        row_frame.origin.x + row_frame.size.width * 0.5,
        row_frame.origin.y + row_frame.size.height * 0.5,
    );
    for phase in [PointerPhase::Down, PointerPhase::Up] {
        let _ = host.event_with_text(
            &ContentEvent::Pointer(PointerEvent {
                position: click_pt,
                phase,
                button: Some(PointerButton::Primary),
                modifiers: PointerModifiers::default(),
                click_count: 1,
            }),
            &mut text,
        );
    }
    let records = host.drain_action_records();
    let active_addr = workbench.active_session();
    let intents = surface.handle_actions(&mut host, active_addr.as_ref(), &records);
    assert!(
        !intents
            .iter()
            .any(|i| matches!(i, SidebarIntent::SelectSession(_))),
        "left-clicking archived row must not emit SelectSession: {intents:?}"
    );
    assert_eq!(
        workbench.active_session().map(|a| a.session_id).as_deref(),
        Some("a")
    );
    assert_eq!(
        binding.current_scope().map(|s| s.session_id).as_deref(),
        Some("a")
    );
    assert!(
        host.get(archived_list_id)
            .and_then(|c| c.component::<KeyedSelectableListContent>())
            .is_some_and(|l| l.selected_key().is_none()),
        "Archived list must remain unselected after primary click"
    );
    assert!(
        format!("{:?}", binding.run_snapshot().transcript.items).contains("active-a-body"),
        "active session A transcript must stay visible"
    );
    assert!(
        endpoint
            .inner
            .lock()
            .unwrap()
            .journal_opens
            .iter()
            .all(|sid| sid != "b"),
        "primary click on archived row must not open session-journal for B"
    );
    assert!(host.get(SIDEBAR_ARCHIVED_RESTORE_BTN_ID).is_some());
    let notice_text = host
        .get(SIDEBAR_ARCHIVED_NOTICE_LABEL_ID)
        .and_then(|c| c.component::<TextContent>())
        .map(|t| t.text().to_owned());
    assert_eq!(
        notice_text.as_deref(),
        Some("Archived: Archived B (Archived)")
    );

    // Direct workbench.select_session(archived_b) also guards against selecting archived rows.
    workbench.select_session(SessionAddress {
        endpoint_id: "error-scope".to_owned(),
        session_id: "b".to_owned(),
    });
    assert_eq!(
        workbench.active_session().map(|a| a.session_id).as_deref(),
        Some("a")
    );
    assert!(
        endpoint
            .inner
            .lock()
            .unwrap()
            .journal_opens
            .iter()
            .all(|sid| sid != "b")
    );

    // Clicking Restore in the inline notice sends single session.unarchive for B.
    let rpc_start = endpoint.inner.lock().unwrap().rpcs.len();
    assert!(
        host.accessibility_action(
            SIDEBAR_ARCHIVED_RESTORE_BTN_ID,
            None,
            AccessibilityAction::Press
        )
        .activated
    );
    let restore_records = host.drain_action_records();
    let active_addr = workbench.active_session();
    let restore_intents = surface.handle_actions(&mut host, active_addr.as_ref(), &restore_records);
    assert_eq!(
        restore_intents,
        vec![SidebarIntent::UnarchiveSession(SessionAddress {
            endpoint_id: "error-scope".to_owned(),
            session_id: "b".to_owned(),
        })]
    );
    sidebar_binding.unarchive_session(&SessionAddress {
        endpoint_id: "error-scope".to_owned(),
        session_id: "b".to_owned(),
    });
    for _ in 0..80 {
        if endpoint.inner.lock().unwrap().rpcs[rpc_start..]
            .iter()
            .any(|(m, p)| m == "session.unarchive" && p["sessionId"] == "b")
            && !binding.has_pending_archive_op("b")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        endpoint.inner.lock().unwrap().rpcs[rpc_start..]
            .iter()
            .filter(|(m, p)| m == "session.unarchive" && p["sessionId"] == "b")
            .count(),
        1
    );
    sync_ui(&mut host, &mut surface, &mut text);
    assert!(host.get(SIDEBAR_ARCHIVED_RESTORE_BTN_ID).is_none());

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn duplicate_untitled_archived_rows_render_disambiguated_tails_and_restore_targeted_row() {
    let endpoint = ErrorScopeEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.emit_inventory_archive_deltas = true;
        guard.custom_items = Some(vec![
            json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 50, "projections": {"asOfSeq": 1, "values": {"title": "Active B"}}}),
            json!({"sessionId": "untitled-111111", "running": false, "blank": true, "updatedAt": 30}),
            json!({"sessionId": "untitled-222222", "running": false, "blank": true, "updatedAt": 20}),
        ]);
    }

    let rt = tokio::runtime::Runtime::new().unwrap();
    let runtime = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            "error-scope",
            Arc::new(endpoint.clone()),
        ));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        runtime
    });
    let controller =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
    let workbench = SharedAgentWorkbench::new();
    let wake: Arc<dyn UiWakeNotifier> = workbench.wake_hub();
    let binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "error-scope",
            Arc::clone(&runtime),
            controller,
            rt.handle().clone(),
            Arc::clone(&wake),
        )
    };
    let sidebar_binding = {
        let _guard = rt.enter();
        SidebarWorkbenchBinding::new(rt.handle().clone(), Arc::clone(&wake), None)
    };
    workbench.attach_run_binding(Arc::clone(&binding));
    workbench.attach_sidebar_binding(Arc::clone(&sidebar_binding));
    binding.open_initial_session("b").unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions.get("b").is_some_and(|sess| sess.journal_ready)
            && s.sessions.contains_key("untitled-111111")
            && s.sessions.contains_key("untitled-222222")
    }));
    workbench.set_active_session(SessionAddress {
        endpoint_id: "error-scope".to_owned(),
        session_id: "b".to_owned(),
    });
    sidebar_binding.set_show_archived(true);

    let addr_1 = SessionAddress {
        endpoint_id: "error-scope".to_owned(),
        session_id: "untitled-111111".to_owned(),
    };
    let addr_2 = SessionAddress {
        endpoint_id: "error-scope".to_owned(),
        session_id: "untitled-222222".to_owned(),
    };
    sidebar_binding.archive_session(&addr_1);
    sidebar_binding.archive_session(&addr_2);
    for _ in 0..80 {
        let proj = sidebar_binding.projection();
        let archived_count = proj.archived.as_ref().map_or(0, |g| g.items.len());
        if archived_count == 2
            && !binding.has_pending_archive_op("untitled-111111")
            && !binding.has_pending_archive_op("untitled-222222")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    let mut host = ContentHost::new(SidebarSurface::build_content()).unwrap();
    host.set_window_active(true);
    host.set_action_events(true);
    SidebarSurface::bind_context_menu(&mut host);
    let mut surface = SidebarSurface::new();
    let mut text = TestTextBackend::new();
    let rect = Rect::new(0.0, 0.0, 320.0, 720.0);
    let sync_ui =
        |host: &mut ContentHost, surface: &mut SidebarSurface, text: &mut TestTextBackend| {
            let vm = SidebarViewModel {
                projection: sidebar_binding.projection(),
                selected_session: workbench.active_session(),
                show_endpoint_badges: false,
            };
            surface.sync(host, &vm, ResponsiveWidthMode::Expanded);
            host.render(
                &mut Scene::new(),
                text,
                rect,
                rect,
                Palette::from(Theme::LIGHT),
            )
            .unwrap();
        };
    sync_ui(&mut host, &mut surface, &mut text);
    let _ = host.drain_action_records();

    let names = visible_sidebar_names(&host, &surface);
    assert!(
        names
            .iter()
            .any(|n| n == "New conversation \u{00b7} 111111 (Archived)"),
        "expected disambiguated tail 111111 in {names:?}"
    );
    assert!(
        names
            .iter()
            .any(|n| n == "New conversation \u{00b7} 222222 (Archived)"),
        "expected disambiguated tail 222222 in {names:?}"
    );

    // Trigger row context menu "Unarchive" on untitled-111111 only.
    let point = row_center_in_groups(
        &host,
        &surface,
        "New conversation \u{00b7} 111111 (Archived)",
    );
    let resp = host
        .event_with_text(
            &ContentEvent::Pointer(PointerEvent {
                position: point,
                phase: PointerPhase::Down,
                button: Some(PointerButton::Secondary),
                modifiers: PointerModifiers::default(),
                click_count: 1,
            }),
            &mut text,
        )
        .unwrap();
    assert!(resp.consumed);
    host.render(
        &mut Scene::new(),
        &mut text,
        rect,
        rect,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    let menu_id = surface
        .open_context_menu_id(&host)
        .expect("row menu opened");
    assert_eq!(Some(menu_id), surface.row_context_menu_id(&addr_1));
    let part_id = host
        .get(menu_id)
        .and_then(|c| c.component::<MenuContent>())
        .unwrap()
        .semantic_parts()
        .into_iter()
        .find(|p| p.semantics.role == ContentRole::MenuItem && p.semantics.name == "Unarchive")
        .expect("Unarchive menu item")
        .index;
    assert!(
        host.accessibility_action(menu_id, Some(part_id), AccessibilityAction::Press)
            .activated
    );
    let rpc_start = endpoint.inner.lock().unwrap().rpcs.len();
    let records = host.drain_action_records();
    let active_addr = workbench.active_session();
    let intents = surface.handle_actions(&mut host, active_addr.as_ref(), &records);
    assert_eq!(
        intents,
        vec![SidebarIntent::UnarchiveSession(addr_1.clone())]
    );
    sidebar_binding.unarchive_session(&addr_1);
    for _ in 0..80 {
        if endpoint.inner.lock().unwrap().rpcs[rpc_start..]
            .iter()
            .any(|(m, p)| m == "session.unarchive" && p["sessionId"] == "untitled-111111")
            && !binding.has_pending_archive_op("untitled-111111")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let unarchive_rpcs: Vec<_> = endpoint.inner.lock().unwrap().rpcs[rpc_start..]
        .iter()
        .filter(|(m, _)| m == "session.unarchive")
        .cloned()
        .collect();
    assert_eq!(
        unarchive_rpcs,
        vec![(
            "session.unarchive".to_owned(),
            json!({"sessionId": "untitled-111111"})
        )]
    );
    assert!(binding.is_harness_archived("untitled-222222"));

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn archived_list_keyboard_and_ax_menu_uses_target_row_without_intervening_sync() {
    use tekes_agent_presentation::SidebarGroupBy;

    let endpoint = ErrorScopeEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.emit_inventory_archive_deltas = true;
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "cwd": "/work/proj", "running": false, "blank": false, "updatedAt": 50, "projections": {"asOfSeq": 1, "values": {"title": "Active A"}}}),
            json!({"sessionId": "c", "cwd": "/work/proj", "running": false, "blank": false, "updatedAt": 30, "status": "archived", "projections": {"asOfSeq": 2, "values": {"title": "Archived C"}}}),
            json!({"sessionId": "d", "cwd": "/work/proj", "running": false, "blank": false, "updatedAt": 20, "status": "archived", "projections": {"asOfSeq": 2, "values": {"title": "Archived D"}}}),
        ]);
        guard.archived_ids = vec!["c".to_owned(), "d".to_owned()];
    }

    let rt = tokio::runtime::Runtime::new().unwrap();
    let runtime = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            "error-scope",
            Arc::new(endpoint.clone()),
        ));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        runtime
    });
    let controller =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
    let workbench = SharedAgentWorkbench::new();
    let wake: Arc<dyn UiWakeNotifier> = workbench.wake_hub();
    let binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "error-scope",
            Arc::clone(&runtime),
            controller,
            rt.handle().clone(),
            Arc::clone(&wake),
        )
    };
    let sidebar_binding = {
        let _guard = rt.enter();
        SidebarWorkbenchBinding::new(rt.handle().clone(), Arc::clone(&wake), None)
    };
    workbench.attach_run_binding(Arc::clone(&binding));
    workbench.attach_sidebar_binding(Arc::clone(&sidebar_binding));
    binding.open_initial_session("a").unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions.get("a").is_some_and(|sess| sess.journal_ready)
            && s.sessions.contains_key("c")
            && s.sessions.contains_key("d")
    }));
    let active_a = SessionAddress {
        endpoint_id: "error-scope".to_owned(),
        session_id: "a".to_owned(),
    };
    workbench.set_active_session(active_a.clone());
    sidebar_binding.set_show_archived(true);

    for _ in 0..80 {
        let proj = sidebar_binding.projection();
        let archived_count = proj.archived.as_ref().map_or(0, |g| g.items.len());
        if archived_count == 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    let mut host = ContentHost::new(SidebarSurface::build_content()).unwrap();
    host.set_window_active(true);
    host.set_action_events(true);
    SidebarSurface::bind_context_menu(&mut host);
    let mut surface = SidebarSurface::new();
    let mut text = TestTextBackend::new();
    let rect = Rect::new(0.0, 0.0, 320.0, 720.0);
    let sync_ui =
        |host: &mut ContentHost, surface: &mut SidebarSurface, text: &mut TestTextBackend| {
            let vm = SidebarViewModel {
                projection: sidebar_binding.projection(),
                selected_session: workbench.active_session(),
                show_endpoint_badges: false,
            };
            surface.sync(host, &vm, ResponsiveWidthMode::Expanded);
            host.render(
                &mut Scene::new(),
                text,
                rect,
                rect,
                Palette::from(Theme::LIGHT),
            )
            .unwrap();
        };
    sync_ui(&mut host, &mut surface, &mut text);
    let _ = host.drain_action_records();

    let shift_f10 = ContentEvent::KeyInput(ContentKeyEvent {
        key: None,
        down: true,
        repeat: false,
        modifiers: InputModifiers {
            shift: true,
            ..Default::default()
        },
        native_code: 109,
        characters: "\u{f70d}".into(),
        characters_ignoring_modifiers: "\u{f70d}".into(),
    });

    // 1. Cold AXFocus on archived C (with A selected in Projects and NO intervening sync) -> Shift+F10.
    let (archived_list_id, _, c_part) =
        find_row_list_and_frame(&host, &surface, "Archived C (Archived)");
    assert!(
        host.accessibility_action(archived_list_id, Some(c_part), AccessibilityAction::Focus)
            .consumed
    );
    let focus_records = host.drain_action_records();
    assert!(
        surface
            .handle_actions(&mut host, Some(&active_a), &focus_records)
            .is_empty()
    );
    assert!(host.event(&shift_f10).consumed);
    let open_records = host.drain_action_records();
    assert!(
        surface
            .handle_actions(&mut host, Some(&active_a), &open_records)
            .is_empty()
    );
    host.render(
        &mut Scene::new(),
        &mut text,
        rect,
        rect,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    let menu_id_c = surface
        .open_context_menu_id(&host)
        .expect("Shift+F10 opens Archived list menu");
    let addr_c = SessionAddress {
        endpoint_id: "error-scope".to_owned(),
        session_id: "c".to_owned(),
    };
    assert_eq!(Some(menu_id_c), surface.row_context_menu_id(&addr_c));
    let menu_labels_c: Vec<String> = host
        .get(menu_id_c)
        .and_then(|c| c.component::<MenuContent>())
        .unwrap()
        .semantic_parts()
        .into_iter()
        .filter(|p| p.semantics.role == ContentRole::MenuItem)
        .map(|p| p.semantics.name)
        .collect();
    assert!(
        menu_labels_c.iter().any(|l| l == "Unarchive")
            && !menu_labels_c.iter().any(|l| l == "Archive thread"),
        "expected Unarchive (never Archive) on Shift+F10 for C: {menu_labels_c:?}"
    );
    let unarchive_part_c = host
        .get(menu_id_c)
        .and_then(|c| c.component::<MenuContent>())
        .unwrap()
        .semantic_parts()
        .into_iter()
        .find(|p| p.semantics.role == ContentRole::MenuItem && p.semantics.name == "Unarchive")
        .unwrap()
        .index;
    let rpc_start_c = endpoint.inner.lock().unwrap().rpcs.len();
    assert!(
        host.accessibility_action(
            menu_id_c,
            Some(unarchive_part_c),
            AccessibilityAction::Press
        )
        .activated
    );
    let sel_records_c = host.drain_action_records();
    let intents_c = surface.handle_actions(&mut host, Some(&active_a), &sel_records_c);
    let addr_c = SessionAddress {
        endpoint_id: "error-scope".to_owned(),
        session_id: "c".to_owned(),
    };
    assert_eq!(
        intents_c,
        vec![SidebarIntent::UnarchiveSession(addr_c.clone())]
    );
    sidebar_binding.unarchive_session(&addr_c);
    for _ in 0..80 {
        if endpoint.inner.lock().unwrap().rpcs[rpc_start_c..]
            .iter()
            .any(|(m, p)| m == "session.unarchive" && p["sessionId"] == "c")
            && !binding.has_pending_archive_op("c")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let archive_rpcs_c: Vec<_> = endpoint.inner.lock().unwrap().rpcs[rpc_start_c..]
        .iter()
        .filter(|(m, _)| m == "session.archive" || m == "session.unarchive")
        .cloned()
        .collect();
    assert_eq!(
        archive_rpcs_c,
        vec![("session.unarchive".to_owned(), json!({"sessionId": "c"}))]
    );
    assert_eq!(workbench.active_session(), Some(active_a.clone()));
    assert_eq!(binding.current_scope().unwrap().session_id, "a");
    sync_ui(&mut host, &mut surface, &mut text);

    // 2. Cold AXFocus on archived D (without intervening sync) -> AXShowMenu on Archived list.
    let (archived_list_id_2, _, d_part) =
        find_row_list_and_frame(&host, &surface, "Archived D (Archived)");
    assert!(
        host.accessibility_action(archived_list_id_2, Some(d_part), AccessibilityAction::Focus)
            .consumed
    );
    // Intentionally skip draining Focus action records before AXShowMenu to also prove same-batch reconciliation!
    assert!(
        host.accessibility_action(archived_list_id_2, None, AccessibilityAction::ShowMenu)
            .consumed
    );
    let open_records_d = host.drain_action_records();
    assert!(
        surface
            .handle_actions(&mut host, Some(&active_a), &open_records_d)
            .is_empty()
    );
    host.render(
        &mut Scene::new(),
        &mut text,
        rect,
        rect,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    let menu_id_d = surface
        .open_context_menu_id(&host)
        .expect("AXShowMenu opens Archived list menu");
    let menu_labels_d: Vec<String> = host
        .get(menu_id_d)
        .and_then(|c| c.component::<MenuContent>())
        .unwrap()
        .semantic_parts()
        .into_iter()
        .filter(|p| p.semantics.role == ContentRole::MenuItem)
        .map(|p| p.semantics.name)
        .collect();
    assert!(
        menu_labels_d.iter().any(|l| l == "Unarchive")
            && !menu_labels_d.iter().any(|l| l == "Archive thread"),
        "expected Unarchive (never Archive) on AXShowMenu for D: {menu_labels_d:?}"
    );
    let unarchive_part_d = host
        .get(menu_id_d)
        .and_then(|c| c.component::<MenuContent>())
        .unwrap()
        .semantic_parts()
        .into_iter()
        .find(|p| p.semantics.role == ContentRole::MenuItem && p.semantics.name == "Unarchive")
        .unwrap()
        .index;
    let rpc_start_d = endpoint.inner.lock().unwrap().rpcs.len();
    assert!(
        host.accessibility_action(
            menu_id_d,
            Some(unarchive_part_d),
            AccessibilityAction::Press
        )
        .activated
    );
    let sel_records_d = host.drain_action_records();
    let intents_d = surface.handle_actions(&mut host, Some(&active_a), &sel_records_d);
    let addr_d = SessionAddress {
        endpoint_id: "error-scope".to_owned(),
        session_id: "d".to_owned(),
    };
    assert_eq!(
        intents_d,
        vec![SidebarIntent::UnarchiveSession(addr_d.clone())]
    );
    sidebar_binding.unarchive_session(&addr_d);
    for _ in 0..80 {
        if endpoint.inner.lock().unwrap().rpcs[rpc_start_d..]
            .iter()
            .any(|(m, p)| m == "session.unarchive" && p["sessionId"] == "d")
            && !binding.has_pending_archive_op("d")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let archive_rpcs_d: Vec<_> = endpoint.inner.lock().unwrap().rpcs[rpc_start_d..]
        .iter()
        .filter(|(m, _)| m == "session.archive" || m == "session.unarchive")
        .cloned()
        .collect();
    assert_eq!(
        archive_rpcs_d,
        vec![("session.unarchive".to_owned(), json!({"sessionId": "d"}))]
    );
    assert_eq!(workbench.active_session(), Some(active_a.clone()));
    sync_ui(&mut host, &mut surface, &mut text);

    // 3. Re-archive C -> switch to flat None view -> open list menu on C via AXShowMenu, then retire stale menu when target changes.
    let addr_c = SessionAddress {
        endpoint_id: "error-scope".to_owned(),
        session_id: "c".to_owned(),
    };
    sidebar_binding.archive_session(&addr_c);
    for _ in 0..80 {
        if binding.is_harness_archived("c") && !binding.has_pending_archive_op("c") {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // ErrorScopeEndpoint::session.unarchive restores C with title "Acceptance B",
    // so re-archiving C yields "Acceptance B (Archived)".
    sidebar_binding.set_group_by(SidebarGroupBy::None);
    sync_ui(&mut host, &mut surface, &mut text);
    let (flat_list_id, _, flat_c_part) =
        find_row_list_and_frame(&host, &surface, "Acceptance B (Archived)");
    assert!(
        host.accessibility_action(flat_list_id, Some(flat_c_part), AccessibilityAction::Focus)
            .consumed
    );
    let _ = host.drain_action_records();
    assert!(
        host.accessibility_action(flat_list_id, None, AccessibilityAction::ShowMenu)
            .consumed
    );
    let open_records_flat = host.drain_action_records();
    assert!(
        surface
            .handle_actions(&mut host, Some(&active_a), &open_records_flat)
            .is_empty()
    );
    host.render(
        &mut Scene::new(),
        &mut text,
        rect,
        rect,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    let flat_menu_id = surface
        .open_context_menu_id(&host)
        .expect("flat Shift+F10 menu open");
    let flat_labels: Vec<String> = host
        .get(flat_menu_id)
        .and_then(|c| c.component::<MenuContent>())
        .unwrap()
        .semantic_parts()
        .into_iter()
        .filter(|p| p.semantics.role == ContentRole::MenuItem)
        .map(|p| p.semantics.name)
        .collect();
    assert!(
        flat_labels.iter().any(|l| l == "Unarchive")
            && !flat_labels.iter().any(|l| l == "Archive thread"),
        "expected Unarchive in flat view: {flat_labels:?}"
    );
    // Focus active row A in Threads + sync() must retire the stale open list menu for C.
    let (_, _, active_a_part) = find_row_list_and_frame(&host, &surface, "Active A");
    let threads_list_id = find_row_list_and_frame(&host, &surface, "Active A").0;
    let _ = host.accessibility_action(
        threads_list_id,
        Some(active_a_part),
        AccessibilityAction::Focus,
    );
    let _ = host.drain_action_records();
    sync_ui(&mut host, &mut surface, &mut text);
    assert_eq!(
        surface.open_context_menu_id(&host),
        None,
        "stale list menu must cancel once target changes and sync runs"
    );

    assert!(
        endpoint
            .inner
            .lock()
            .unwrap()
            .journal_opens
            .iter()
            .all(|sid| sid == "a"),
        "archived rows must never trigger session-journal opens"
    );
    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn same_endpoint_same_title_same_tail6_archived_rows_disambiguate_visual_ax_and_menu_targets() {
    let endpoint = ErrorScopeEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.emit_inventory_archive_deltas = true;
        guard.custom_items = Some(vec![
            json!({"sessionId": "active-a", "running": false, "blank": false, "updatedAt": 100, "projections": {"asOfSeq": 1, "values": {"title": "Active A"}}}),
            json!({"sessionId": "earlier-123456", "running": false, "blank": false, "updatedAt": 90, "status": "archived", "projections": {"asOfSeq": 2, "values": {"title": "Same title"}}}),
            json!({"sessionId": "later-123456", "running": false, "blank": false, "updatedAt": 80, "status": "archived", "projections": {"asOfSeq": 2, "values": {"title": "Same title"}}}),
            json!({"sessionId": "alpha-111111", "running": false, "blank": false, "updatedAt": 70, "status": "archived", "projections": {"asOfSeq": 2, "values": {"title": "Normal Dup"}}}),
            json!({"sessionId": "beta-222222", "running": false, "blank": false, "updatedAt": 60, "status": "archived", "projections": {"asOfSeq": 2, "values": {"title": "Normal Dup"}}}),
        ]);
        guard.archived_ids = vec![
            "earlier-123456".to_owned(),
            "later-123456".to_owned(),
            "alpha-111111".to_owned(),
            "beta-222222".to_owned(),
        ];
    }

    let rt = tokio::runtime::Runtime::new().unwrap();
    let runtime = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            "error-scope",
            Arc::new(endpoint.clone()),
        ));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        runtime
    });
    let controller =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
    let workbench = SharedAgentWorkbench::new();
    let wake: Arc<dyn UiWakeNotifier> = workbench.wake_hub();
    let binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "error-scope",
            Arc::clone(&runtime),
            controller,
            rt.handle().clone(),
            Arc::clone(&wake),
        )
    };
    let sidebar_binding = {
        let _guard = rt.enter();
        SidebarWorkbenchBinding::new(rt.handle().clone(), Arc::clone(&wake), None)
    };
    workbench.attach_run_binding(Arc::clone(&binding));
    workbench.attach_sidebar_binding(Arc::clone(&sidebar_binding));
    binding.open_initial_session("active-a").unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions
            .get("active-a")
            .is_some_and(|sess| sess.journal_ready)
            && s.sessions.contains_key("earlier-123456")
            && s.sessions.contains_key("later-123456")
    }));
    let active_a = SessionAddress {
        endpoint_id: "error-scope".to_owned(),
        session_id: "active-a".to_owned(),
    };
    workbench.set_active_session(active_a.clone());
    sidebar_binding.set_show_archived(true);
    for _ in 0..80 {
        let count = sidebar_binding
            .projection()
            .archived
            .as_ref()
            .map_or(0, |g| g.items.len());
        if count == 4 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    let mut host = ContentHost::new(SidebarSurface::build_content()).unwrap();
    host.set_window_active(true);
    host.set_action_events(true);
    SidebarSurface::bind_context_menu(&mut host);
    let mut surface = SidebarSurface::new();
    let mut text = TestTextBackend::new();
    let rect = Rect::new(0.0, 0.0, 320.0, 720.0);
    let vm = SidebarViewModel {
        projection: sidebar_binding.projection(),
        selected_session: workbench.active_session(),
        show_endpoint_badges: false,
    };
    surface.sync(&mut host, &vm, ResponsiveWidthMode::Expanded);
    host.render(
        &mut Scene::new(),
        &mut text,
        rect,
        rect,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    let _ = host.drain_action_records();

    // Non-colliding duplicate titles preserve compact 6-char suffix.
    let names = visible_sidebar_names(&host, &surface);
    assert!(
        names
            .iter()
            .any(|n| n == "Normal Dup \u{00b7} 111111 (Archived)"),
        "expected short tail6 for non-colliding duplicate title: {names:?}"
    );
    assert!(
        names
            .iter()
            .any(|n| n == "Normal Dup \u{00b7} 222222 (Archived)"),
        "expected short tail6 for non-colliding duplicate title: {names:?}"
    );

    // Colliding same-endpoint + same-title + same-tail6 rows render distinct visual & accessible names!
    let same_title_ax: Vec<String> = names
        .iter()
        .filter(|n| n.starts_with("Same title"))
        .cloned()
        .collect();
    assert_eq!(same_title_ax.len(), 2, "names={names:?}");
    assert_ne!(
        same_title_ax[0], same_title_ax[1],
        "same-endpoint same-tail6 AX names must be distinct: {same_title_ax:?}"
    );
    assert!(
        same_title_ax
            .iter()
            .any(|n| n == "Same title \u{00b7} ier-123456 (Archived)")
            && same_title_ax
                .iter()
                .any(|n| n == "Same title \u{00b7} ter-123456 (Archived)"),
        "expected minimally extended distinct suffixes in AX names: {same_title_ax:?}"
    );

    // Check visual row TextContent strings directly inside the ContentHost tree.
    let visual_titles: Vec<String> = (1..=32)
        .filter_map(|k| {
            let title_id =
                ComponentId(tekes_agent_components_ui::SIDEBAR_ROW_DECOR_BASE + k * 12 + 2);
            host.get(title_id)
                .and_then(|node| node.component::<TextContent>())
                .map(|t| t.text().to_owned())
        })
        .collect();
    let same_title_visual: Vec<String> = visual_titles
        .into_iter()
        .filter(|t| t.starts_with("Same title"))
        .collect();
    assert_eq!(
        same_title_visual.len(),
        2,
        "visual_titles={same_title_visual:?}"
    );
    assert_ne!(same_title_visual[0], same_title_visual[1]);
    assert!(
        same_title_visual
            .iter()
            .any(|t| t == "Same title \u{00b7} ier-123456 (Archived)")
            && same_title_visual
                .iter()
                .any(|t| t == "Same title \u{00b7} ter-123456 (Archived)"),
        "expected distinct visual TextContent strings: {same_title_visual:?}"
    );

    // Row menu Unarchive on each colliding row targets ONLY its full SessionAddress.
    // Once "earlier-123456" is unarchived, only one "Same title" remains in Archived so its label simplifies cleanly.
    for (label, expected_sid, other_sid) in [
        (
            "Same title \u{00b7} ier-123456 (Archived)",
            "earlier-123456",
            "later-123456",
        ),
        ("Same title (Archived)", "later-123456", "earlier-123456"),
    ] {
        let vm_now = SidebarViewModel {
            projection: sidebar_binding.projection(),
            selected_session: workbench.active_session(),
            show_endpoint_badges: false,
        };
        surface.sync(&mut host, &vm_now, ResponsiveWidthMode::Expanded);
        host.render(
            &mut Scene::new(),
            &mut text,
            rect,
            rect,
            Palette::from(Theme::LIGHT),
        )
        .unwrap();
        let _ = host.drain_action_records();

        let point = row_center_in_groups(&host, &surface, label);
        assert!(
            host.event_with_text(
                &ContentEvent::Pointer(PointerEvent {
                    position: point,
                    phase: PointerPhase::Down,
                    button: Some(PointerButton::Secondary),
                    modifiers: PointerModifiers::default(),
                    click_count: 1,
                }),
                &mut text,
            )
            .unwrap()
            .consumed
        );
        host.render(
            &mut Scene::new(),
            &mut text,
            rect,
            rect,
            Palette::from(Theme::LIGHT),
        )
        .unwrap();
        let addr_expected = SessionAddress {
            endpoint_id: "error-scope".to_owned(),
            session_id: expected_sid.to_owned(),
        };
        let menu_id = surface
            .open_context_menu_id(&host)
            .expect("row menu opened");
        assert_eq!(Some(menu_id), surface.row_context_menu_id(&addr_expected));
        let part_id = host
            .get(menu_id)
            .and_then(|c| c.component::<MenuContent>())
            .unwrap()
            .semantic_parts()
            .into_iter()
            .find(|p| p.semantics.role == ContentRole::MenuItem && p.semantics.name == "Unarchive")
            .unwrap()
            .index;
        let rpc_start = endpoint.inner.lock().unwrap().rpcs.len();
        assert!(
            host.accessibility_action(menu_id, Some(part_id), AccessibilityAction::Press)
                .activated
        );
        let records = host.drain_action_records();
        let intents = surface.handle_actions(&mut host, Some(&active_a), &records);
        assert_eq!(
            intents,
            vec![SidebarIntent::UnarchiveSession(addr_expected.clone())]
        );
        sidebar_binding.unarchive_session(&addr_expected);
        for _ in 0..80 {
            if endpoint.inner.lock().unwrap().rpcs[rpc_start..]
                .iter()
                .any(|(m, p)| m == "session.unarchive" && p["sessionId"] == expected_sid)
                && !binding.has_pending_archive_op(expected_sid)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let unarchive_rpcs: Vec<_> = endpoint.inner.lock().unwrap().rpcs[rpc_start..]
            .iter()
            .filter(|(m, _)| m == "session.unarchive")
            .cloned()
            .collect();
        assert_eq!(
            unarchive_rpcs,
            vec![(
                "session.unarchive".to_owned(),
                json!({"sessionId": expected_sid})
            )]
        );
        if expected_sid == "earlier-123456" {
            assert!(binding.is_harness_archived(other_sid));
        }
    }

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn archived_final_display_title_collision_with_literal_disambiguated_title_and_cross_endpoint_same_id()
 {
    use std::collections::BTreeSet;

    // Part 1: Single endpoint — two untitled archived rows + a third archived row whose literal
    // user title equals one of their generated labels ("New conversation · 04b352"), plus a
    // chained-collision fourth row ("New conversation · 04b352 · e4c417").
    let sid_fe = "01a230e6-07de-7db0-937b-f03942fe398f";
    let sid_04 = "01a230e6-02fb-7036-9b7d-64159d04b352";
    let sid_lit1 = "01a230e6-279b-74c0-987d-4e6cb9e4c417";
    let sid_lit2 = "01a230e6-9999-7000-8000-112233abcdef";
    let literal_title_1 = "New conversation \u{00b7} 04b352";
    let literal_title_2 = "New conversation \u{00b7} 04b352 \u{00b7} e4c417";

    let endpoint = ErrorScopeEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.emit_inventory_archive_deltas = true;
        guard.custom_items = Some(vec![
            json!({"sessionId": "active-b", "running": false, "blank": false, "updatedAt": 100, "projections": {"asOfSeq": 1, "values": {"title": "Active B"}}}),
            json!({"sessionId": sid_fe, "running": false, "blank": true, "updatedAt": 90, "status": "archived"}),
            json!({"sessionId": sid_04, "running": false, "blank": true, "updatedAt": 80, "status": "archived"}),
            json!({"sessionId": sid_lit1, "running": false, "blank": false, "updatedAt": 70, "status": "archived", "projections": {"asOfSeq": 2, "values": {"title": literal_title_1}}}),
            json!({"sessionId": sid_lit2, "running": false, "blank": false, "updatedAt": 60, "status": "archived", "projections": {"asOfSeq": 2, "values": {"title": literal_title_2}}}),
        ]);
        guard.archived_ids = vec![
            sid_fe.to_owned(),
            sid_04.to_owned(),
            sid_lit1.to_owned(),
            sid_lit2.to_owned(),
        ];
    }

    let rt = tokio::runtime::Runtime::new().unwrap();
    let runtime = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            "error-scope",
            Arc::new(endpoint.clone()),
        ));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        runtime
    });
    let controller =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
    let workbench = SharedAgentWorkbench::new();
    let wake: Arc<dyn UiWakeNotifier> = workbench.wake_hub();
    let binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "error-scope",
            Arc::clone(&runtime),
            controller,
            rt.handle().clone(),
            Arc::clone(&wake),
        )
    };
    let sidebar_binding = {
        let _guard = rt.enter();
        SidebarWorkbenchBinding::new(rt.handle().clone(), Arc::clone(&wake), None)
    };
    workbench.attach_run_binding(Arc::clone(&binding));
    workbench.attach_sidebar_binding(Arc::clone(&sidebar_binding));
    binding.open_initial_session("active-b").unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions
            .get("active-b")
            .is_some_and(|sess| sess.journal_ready)
            && s.sessions.contains_key(sid_fe)
            && s.sessions.contains_key(sid_04)
            && s.sessions.contains_key(sid_lit1)
            && s.sessions.contains_key(sid_lit2)
    }));
    let active_b = SessionAddress {
        endpoint_id: "error-scope".to_owned(),
        session_id: "active-b".to_owned(),
    };
    workbench.set_active_session(active_b.clone());
    sidebar_binding.set_show_archived(true);
    for _ in 0..80 {
        let count = sidebar_binding
            .projection()
            .archived
            .as_ref()
            .map_or(0, |g| g.items.len());
        if count == 4 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    // Raw literal titles in the projection remain untouched.
    let proj_archived = sidebar_binding.projection().archived.unwrap();
    assert_eq!(
        proj_archived
            .items
            .iter()
            .find(|i| i.address.session_id == sid_lit1)
            .map(|i| i.title.as_str()),
        Some(literal_title_1)
    );
    assert_eq!(
        proj_archived
            .items
            .iter()
            .find(|i| i.address.session_id == sid_lit2)
            .map(|i| i.title.as_str()),
        Some(literal_title_2)
    );

    let mut host = ContentHost::new(SidebarSurface::build_content()).unwrap();
    host.set_window_active(true);
    host.set_action_events(true);
    SidebarSurface::bind_context_menu(&mut host);
    let mut surface = SidebarSurface::new();
    let mut text = TestTextBackend::new();
    let rect = Rect::new(0.0, 0.0, 320.0, 720.0);
    let sync_ui =
        |host: &mut ContentHost, surface: &mut SidebarSurface, text: &mut TestTextBackend| {
            let vm = SidebarViewModel {
                projection: sidebar_binding.projection(),
                selected_session: workbench.active_session(),
                show_endpoint_badges: false,
            };
            surface.sync(host, &vm, ResponsiveWidthMode::Expanded);
            host.render(
                &mut Scene::new(),
                text,
                rect,
                rect,
                Palette::from(Theme::LIGHT),
            )
            .unwrap();
        };
    sync_ui(&mut host, &mut surface, &mut text);
    let _ = host.drain_action_records();

    let expected_fe = "New conversation \u{00b7} fe398f (Archived)";
    let expected_04 = "New conversation \u{00b7} 04b352 (Archived)";
    let expected_lit1 = "New conversation \u{00b7} 04b352 \u{00b7} e4c417 (Archived)";
    let expected_lit2 =
        "New conversation \u{00b7} 04b352 \u{00b7} e4c417 \u{00b7} abcdef (Archived)";
    let expected_set: BTreeSet<String> = [expected_fe, expected_04, expected_lit1, expected_lit2]
        .into_iter()
        .map(str::to_owned)
        .collect();

    let ax_archived: Vec<String> = visible_sidebar_names(&host, &surface)
        .into_iter()
        .filter(|n| n.ends_with("(Archived)"))
        .collect();
    assert_eq!(ax_archived.len(), 4, "ax_archived={ax_archived:?}");
    assert_eq!(
        ax_archived.iter().cloned().collect::<BTreeSet<_>>(),
        expected_set,
        "AXRow names must all be pairwise distinct: {ax_archived:?}"
    );

    let visual_archived: Vec<String> = (1..=32)
        .filter_map(|k| {
            let title_id =
                ComponentId(tekes_agent_components_ui::SIDEBAR_ROW_DECOR_BASE + k * 12 + 2);
            host.get(title_id)
                .and_then(|node| node.component::<TextContent>())
                .map(|t| t.text().to_owned())
        })
        .filter(|t| t.ends_with("(Archived)"))
        .collect();
    assert_eq!(visual_archived.len(), 4, "visual={visual_archived:?}");
    assert_eq!(
        visual_archived.iter().cloned().collect::<BTreeSet<_>>(),
        expected_set,
        "visual TextContent strings must all be pairwise distinct: {visual_archived:?}"
    );

    // Row context menus still target each exact SessionAddress cleanly.
    for (label, expected_sid) in [(expected_lit1, sid_lit1), (expected_04, sid_04)] {
        sync_ui(&mut host, &mut surface, &mut text);
        let _ = host.drain_action_records();

        let point = row_center_in_groups(&host, &surface, label);
        assert!(
            host.event_with_text(
                &ContentEvent::Pointer(PointerEvent {
                    position: point,
                    phase: PointerPhase::Down,
                    button: Some(PointerButton::Secondary),
                    modifiers: PointerModifiers::default(),
                    click_count: 1,
                }),
                &mut text,
            )
            .unwrap()
            .consumed
        );
        host.render(
            &mut Scene::new(),
            &mut text,
            rect,
            rect,
            Palette::from(Theme::LIGHT),
        )
        .unwrap();
        let addr_expected = SessionAddress {
            endpoint_id: "error-scope".to_owned(),
            session_id: expected_sid.to_owned(),
        };
        let menu_id = surface
            .open_context_menu_id(&host)
            .expect("row menu opened");
        assert_eq!(Some(menu_id), surface.row_context_menu_id(&addr_expected));
        let part_id = host
            .get(menu_id)
            .and_then(|c| c.component::<MenuContent>())
            .unwrap()
            .semantic_parts()
            .into_iter()
            .find(|p| p.semantics.role == ContentRole::MenuItem && p.semantics.name == "Unarchive")
            .unwrap()
            .index;
        let rpc_start = endpoint.inner.lock().unwrap().rpcs.len();
        assert!(
            host.accessibility_action(menu_id, Some(part_id), AccessibilityAction::Press)
                .activated
        );
        let records = host.drain_action_records();
        let intents = surface.handle_actions(&mut host, Some(&active_b), &records);
        assert_eq!(
            intents,
            vec![SidebarIntent::UnarchiveSession(addr_expected.clone())]
        );
        sidebar_binding.unarchive_session(&addr_expected);
        for _ in 0..80 {
            if endpoint.inner.lock().unwrap().rpcs[rpc_start..]
                .iter()
                .any(|(m, p)| m == "session.unarchive" && p["sessionId"] == expected_sid)
                && !binding.has_pending_archive_op(expected_sid)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let unarchive_rpcs: Vec<_> = endpoint.inner.lock().unwrap().rpcs[rpc_start..]
            .iter()
            .filter(|(m, _)| m == "session.unarchive")
            .cloned()
            .collect();
        assert_eq!(
            unarchive_rpcs,
            vec![(
                "session.unarchive".to_owned(),
                json!({"sessionId": expected_sid})
            )]
        );
    }
    assert!(binding.is_harness_archived(sid_fe));
    assert!(binding.is_harness_archived(sid_lit2));
    rt.block_on(runtime.stop()).unwrap();

    // Part 2: Cross-endpoint identical session_id + identical title control.
    let alpha_ep = ErrorScopeEndpoint::with_identity("ep-alpha");
    {
        let mut guard = alpha_ep.inner.lock().unwrap();
        guard.emit_inventory_archive_deltas = true;
        guard.custom_items = Some(vec![
            json!({"sessionId": "active-a", "running": false, "blank": false, "updatedAt": 100, "projections": {"asOfSeq": 1, "values": {"title": "Alpha Active"}}}),
            json!({"sessionId": "shared-123456", "running": false, "blank": false, "updatedAt": 80, "status": "archived", "projections": {"asOfSeq": 2, "values": {"title": "Cross Shared"}}}),
        ]);
        guard.archived_ids = vec!["shared-123456".to_owned()];
    }
    let beta_ep = ErrorScopeEndpoint::with_identity("ep-beta");
    {
        let mut guard = beta_ep.inner.lock().unwrap();
        guard.emit_inventory_archive_deltas = true;
        guard.custom_items = Some(vec![json!({
            "sessionId": "shared-123456",
            "running": false,
            "blank": false,
            "updatedAt": 70,
            "status": "archived",
            "projections": {"asOfSeq": 2, "values": {"title": "Cross Shared"}}
        })]);
        guard.archived_ids = vec!["shared-123456".to_owned()];
    }

    let (alpha_rt, beta_rt) = rt.block_on(async {
        let a = Arc::new(SessionRuntime::spawn(
            "ep-alpha",
            Arc::new(alpha_ep.clone()),
        ));
        let b = Arc::new(SessionRuntime::spawn("ep-beta", Arc::new(beta_ep.clone())));
        a.wait_ready(Duration::from_secs(2)).await.unwrap();
        b.wait_ready(Duration::from_secs(2)).await.unwrap();
        (a, b)
    });
    let alpha_ctrl =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&alpha_rt)).unwrap()) });
    let beta_ctrl =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&beta_rt)).unwrap()) });

    let wb2 = SharedAgentWorkbench::new();
    let wake2: Arc<dyn UiWakeNotifier> = wb2.wake_hub();
    let alpha_bind = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "ep-alpha",
            Arc::clone(&alpha_rt),
            alpha_ctrl,
            rt.handle().clone(),
            Arc::clone(&wake2),
        )
    };
    let beta_bind = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "ep-beta",
            Arc::clone(&beta_rt),
            beta_ctrl,
            rt.handle().clone(),
            Arc::clone(&wake2),
        )
    };
    let sidebar_bind_2 = {
        let _guard = rt.enter();
        SidebarWorkbenchBinding::new(rt.handle().clone(), Arc::clone(&wake2), None)
    };
    wb2.attach_run_binding(Arc::clone(&alpha_bind));
    wb2.attach_run_binding(Arc::clone(&beta_bind));
    wb2.attach_sidebar_binding(Arc::clone(&sidebar_bind_2));
    alpha_bind.open_initial_session("active-a").unwrap();
    rt.block_on(wait_store(&alpha_rt, |s| {
        s.sessions
            .get("active-a")
            .is_some_and(|sess| sess.journal_ready)
            && s.sessions.contains_key("shared-123456")
    }));
    rt.block_on(wait_store(&beta_rt, |s| {
        s.sessions.contains_key("shared-123456")
    }));
    let active_alpha = SessionAddress {
        endpoint_id: "ep-alpha".to_owned(),
        session_id: "active-a".to_owned(),
    };
    wb2.set_active_session(active_alpha.clone());
    sidebar_bind_2.set_show_archived(true);
    for _ in 0..80 {
        let count = sidebar_bind_2
            .projection()
            .archived
            .as_ref()
            .map_or(0, |g| g.items.len());
        if count == 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    let mut host2 = ContentHost::new(SidebarSurface::build_content()).unwrap();
    host2.set_window_active(true);
    host2.set_action_events(true);
    SidebarSurface::bind_context_menu(&mut host2);
    let mut surface2 = SidebarSurface::new();
    let sync_ui2 =
        |host: &mut ContentHost, surface: &mut SidebarSurface, text: &mut TestTextBackend| {
            let vm = SidebarViewModel {
                projection: sidebar_bind_2.projection(),
                selected_session: wb2.active_session(),
                show_endpoint_badges: true,
            };
            surface.sync(host, &vm, ResponsiveWidthMode::Expanded);
            host.render(
                &mut Scene::new(),
                text,
                rect,
                rect,
                Palette::from(Theme::LIGHT),
            )
            .unwrap();
        };
    sync_ui2(&mut host2, &mut surface2, &mut text);
    let _ = host2.drain_action_records();

    let expected_alpha = "Cross Shared \u{00b7} ep-alpha:123456 (Archived)";
    let expected_beta = "Cross Shared \u{00b7} ep-beta:123456 (Archived)";
    let ax_cross: BTreeSet<String> = visible_sidebar_names(&host2, &surface2)
        .into_iter()
        .filter(|n| n.starts_with("Cross Shared"))
        .collect();
    assert_eq!(
        ax_cross,
        [expected_alpha.to_owned(), expected_beta.to_owned()]
            .into_iter()
            .collect(),
        "cross-endpoint identical IDs must be distinct in AXRow names"
    );
    let visual_cross: BTreeSet<String> = (1..=32)
        .filter_map(|k| {
            let title_id =
                ComponentId(tekes_agent_components_ui::SIDEBAR_ROW_DECOR_BASE + k * 12 + 2);
            host2
                .get(title_id)
                .and_then(|node| node.component::<TextContent>())
                .map(|t| t.text().to_owned())
        })
        .filter(|t| t.starts_with("Cross Shared"))
        .collect();
    assert_eq!(
        visual_cross,
        [expected_alpha.to_owned(), expected_beta.to_owned()]
            .into_iter()
            .collect(),
        "cross-endpoint identical IDs must be distinct in visual TextContent"
    );

    // Trigger beta row menu first while both are archived; once beta is restored, alpha becomes
    // the sole remaining "Cross Shared" row in Archived and simplifies cleanly.
    for (label, ep_id, own_ep, other_ep, own_bind) in [
        (expected_beta, "ep-beta", &beta_ep, &alpha_ep, &beta_bind),
        (
            "Cross Shared (Archived)",
            "ep-alpha",
            &alpha_ep,
            &beta_ep,
            &alpha_bind,
        ),
    ] {
        sync_ui2(&mut host2, &mut surface2, &mut text);
        let _ = host2.drain_action_records();
        let pt = row_center_in_groups(&host2, &surface2, label);
        assert!(
            host2
                .event_with_text(
                    &ContentEvent::Pointer(PointerEvent {
                        position: pt,
                        phase: PointerPhase::Down,
                        button: Some(PointerButton::Secondary),
                        modifiers: PointerModifiers::default(),
                        click_count: 1,
                    }),
                    &mut text,
                )
                .unwrap()
                .consumed
        );
        host2
            .render(
                &mut Scene::new(),
                &mut text,
                rect,
                rect,
                Palette::from(Theme::LIGHT),
            )
            .unwrap();
        let addr_expected = SessionAddress {
            endpoint_id: ep_id.to_owned(),
            session_id: "shared-123456".to_owned(),
        };
        let menu_id = surface2.open_context_menu_id(&host2).unwrap();
        assert_eq!(Some(menu_id), surface2.row_context_menu_id(&addr_expected));
        let part_id = host2
            .get(menu_id)
            .and_then(|c| c.component::<MenuContent>())
            .unwrap()
            .semantic_parts()
            .into_iter()
            .find(|p| p.semantics.role == ContentRole::MenuItem && p.semantics.name == "Unarchive")
            .unwrap()
            .index;
        let own_start = own_ep.inner.lock().unwrap().rpcs.len();
        let other_start = other_ep.inner.lock().unwrap().rpcs.len();
        assert!(
            host2
                .accessibility_action(menu_id, Some(part_id), AccessibilityAction::Press)
                .activated
        );
        let recs = host2.drain_action_records();
        let intents = surface2.handle_actions(&mut host2, Some(&active_alpha), &recs);
        assert_eq!(
            intents,
            vec![SidebarIntent::UnarchiveSession(addr_expected.clone())]
        );
        sidebar_bind_2.unarchive_session(&addr_expected);
        for _ in 0..80 {
            if own_ep.inner.lock().unwrap().rpcs[own_start..]
                .iter()
                .any(|(m, _)| m == "session.unarchive")
                && !own_bind.has_pending_archive_op("shared-123456")
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            own_ep.inner.lock().unwrap().rpcs[own_start..]
                .iter()
                .filter(|(m, _)| m == "session.unarchive")
                .cloned()
                .collect::<Vec<_>>(),
            vec![(
                "session.unarchive".to_owned(),
                json!({"sessionId": "shared-123456"})
            )]
        );
        assert!(
            other_ep.inner.lock().unwrap().rpcs[other_start..]
                .iter()
                .all(|(m, _)| m != "session.unarchive")
        );
    }

    rt.block_on(alpha_rt.stop()).unwrap();
    rt.block_on(beta_rt.stop()).unwrap();
}
