//! Integration tests for Batch 6 (#26):
//! 1. Structured session preset catalog (`session.presets.describe`), identityProfile sugar vs structured `preset`,
//!    and `SessionPresetDefaults` vs `user_chose_model_controls` precedence.
//! 2. Unavailable, Failed, Stale catalog states, disappeared preset recovery notice, and `preset-invalid` refusal.
//! 3. Read-only locked session preset resolution for existing sessions & draft/toolbar isolation.
//! 4. `session.selectModel` success reconciliation, backend rejection rollback, error display, and target isolation.
//! 5. Legacy setup toolbar preserved when `shows_session_preset_control` is disabled.

use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tekes_agent_apphost::{
    AgentRunContainer, RUN_TOOLBAR_EFFORT_CMD, RUN_TOOLBAR_HARNESS_CMD,
    RUN_TOOLBAR_SESSION_PRESET_CMD, RUN_TOOLBAR_SETUP_GROUP_ID, SharedAgentWorkbench,
};
use tekes_agent_contract::{
    EndpointCapabilities, EndpointConnector, Error as AgentError, FrameStream, HistoryPage,
    HistoryRequest, HostDescription, Result as AgentResult, SessionEndpoint, SessionPreset,
    SessionPresetDefaults, SessionPresetLayer, StreamTarget, unsupported,
};
use tekes_agent_presentation::{ComposerDestination, RunController};
use tekes_agent_session::SessionRuntime;
use tekes_agent_ui_bindings::{
    DraftProjectTarget, RunWorkbenchBinding, SessionPresetCatalogStatus, SessionPresetEntry,
    UiWakeNotifier,
};
use tekes_ui_app_host::{LocalToolbarAction, LocalToolbarItem};
use tekes_ui_controls::composition::{
    AccessibilityAction, Component, ComponentId, Content, ContentActionPayload,
    ContentActionSource, ContentHost, ContentRole, MenuContent, MenuEntry,
};
use tekes_ui_scene::{Point, Rect, Scene, Size};
use tekes_ui_text::{
    coretext::{CoreTextFonts, CoreTextShaper},
    traits::Shaper,
};
use tekes_ui_tokens::{Palette, Theme, proposal};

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
    fn measure(&mut self, text: &str, role: proposal::TextRole, width: f32) -> Size {
        let p = tekes_ui_controls::TextSurfaceHost::shape_surface(self, text, role, Some(width));
        Size::new(p.width as f32, p.height as f32)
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
}

fn menu_selection_payload(value: &str) -> Option<ContentActionPayload> {
    let mut text = TestTextBackend::new();
    let mut menu = MenuContent::new("toolbar-test", vec![value.to_owned()]);
    menu.set_entries(vec![MenuEntry::item(value, value)])
        .unwrap();
    let mut h = ContentHost::new(Content::new(ComponentId(1), menu)).unwrap();
    h.set_action_events(true);
    let open_resp = h.accessibility_action(ComponentId(1), None, AccessibilityAction::Press);
    assert!(open_resp.consumed);
    let rect = Rect::new(0.0, 0.0, 240.0, 240.0);
    h.render(
        &mut Scene::new(),
        &mut text,
        rect,
        rect,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    let part_id = h
        .get(ComponentId(1))
        .unwrap()
        .component::<MenuContent>()
        .unwrap()
        .semantic_parts()
        .into_iter()
        .find(|p| p.semantics.role == ContentRole::MenuItem)
        .expect("rendered MenuItem semantic part")
        .index;
    let pick_resp =
        h.accessibility_action(ComponentId(1), Some(part_id), AccessibilityAction::Press);
    assert!(pick_resp.activated);
    h.drain_action_records().into_iter().find_map(|r| r.payload)
}

#[derive(Default)]
struct NoopWake;
impl UiWakeNotifier for NoopWake {
    fn wake(&self) {}
}

fn mock_host(cwd: &str) -> HostDescription {
    serde_json::from_value(json!({
        "protocolVersion": 4,
        "product": { "name": "Kernel", "version": "0.9.24" },
        "capabilities": [
            "session-journal",
            "actionable-sync",
            "session-control-sync",
            "session-inventory-sync",
            "models.list",
            "session.models",
            "session.selectModel",
            "session.presets.describe",
            "session.presets.resolve"
        ],
        "cwd": cwd,
        "home": cwd,
        "attachedSessions": 0,
        "canOpenPath": false
    }))
    .unwrap()
}

fn caps_for(methods: &[&str]) -> EndpointCapabilities {
    let mut caps = EndpointCapabilities::default();
    for m in methods {
        caps.methods.insert((*m).to_owned());
    }
    caps
}

#[derive(Default)]
struct MockState {
    describe_layers: Vec<Value>,
    describe_error: Option<Value>,
    create_calls: Vec<Value>,
    create_error: Option<Value>,
    select_model_calls: Vec<Value>,
    select_model_error: Option<Value>,
    select_model_delay: Option<Duration>,
    prompt_calls: Vec<Value>,
    upload_calls: Vec<Value>,
    reject_upload: Option<usize>,
    history: Vec<Value>,
    history_by_session: BTreeMap<String, Vec<Value>>,
    preview_calls: Vec<Value>,
    session_models_map: BTreeMap<String, (String, String, Option<String>)>,
    inventory_items: Vec<Value>,
    next_session_num: u64,
    custom_models_groups: Option<Vec<Value>>,
    approvals_policy: Option<Value>,
    initial_control_projections: Vec<Value>,
    control_rx: Option<tokio::sync::mpsc::UnboundedReceiver<Value>>,
}

struct PresetMockConnector {
    endpoint_id: String,
    cwd: String,
    caps: EndpointCapabilities,
    state: Arc<Mutex<MockState>>,
}

#[async_trait]
impl EndpointConnector for PresetMockConnector {
    async fn connect(&self) -> AgentResult<Arc<dyn SessionEndpoint>> {
        Ok(Arc::new(PresetMockEndpoint {
            endpoint_id: self.endpoint_id.clone(),
            host: mock_host(&self.cwd),
            caps: self.caps.clone(),
            state: Arc::clone(&self.state),
        }))
    }
}

struct PresetMockEndpoint {
    endpoint_id: String,
    host: HostDescription,
    caps: EndpointCapabilities,
    state: Arc<Mutex<MockState>>,
}

#[async_trait]
impl SessionEndpoint for PresetMockEndpoint {
    fn identity(&self) -> &str {
        &self.endpoint_id
    }

    fn host(&self) -> &HostDescription {
        &self.host
    }

    fn capabilities(&self) -> EndpointCapabilities {
        self.caps.clone()
    }

    async fn follow(&self, target: StreamTarget) -> AgentResult<FrameStream> {
        match target {
            StreamTarget::SessionInventory => {
                let items = self.state.lock().unwrap().inventory_items.clone();
                Ok(Box::pin(
                    stream::once(async move {
                        Ok(json!({
                            "type": "baseline",
                            "generation": "g1",
                            "snapshot": { "items": items }
                        }))
                    })
                    .chain(stream::pending()),
                ))
            }
            StreamTarget::SessionControl => {
                let (projections, rx_opt) = {
                    let mut st = self.state.lock().unwrap();
                    (st.initial_control_projections.clone(), st.control_rx.take())
                };
                let baseline = json!({
                    "type": "baseline",
                    "generation": "g1",
                    "snapshot": { "queues": [], "jobs": [], "projections": projections }
                });
                let tail: FrameStream = match rx_opt {
                    Some(rx) => Box::pin(stream::unfold(rx, |mut rx| async move {
                        rx.recv().await.map(|frame| (Ok(frame), rx))
                    })),
                    None => Box::pin(stream::pending()),
                };
                Ok(Box::pin(
                    stream::once(async move { Ok(baseline) }).chain(tail),
                ))
            }
            StreamTarget::Actionables => Ok(Box::pin(
                stream::once(async { Ok(json!({ "type": "reset", "generation": "g1" })) })
                    .chain(stream::pending()),
            )),
            StreamTarget::SessionJournal { address, .. } => {
                let history = {
                    let st = self.state.lock().unwrap();
                    st.history_by_session
                        .get(&address.session_id)
                        .cloned()
                        .unwrap_or_else(|| st.history.clone())
                };
                let frame = json!({
                    "type": "snapshot",
                    "snapshot": {
                        "sessionId": address.session_id,
                        "generation": "g1",
                        "historyRevision": "rev-1",
                        "throughSequence": history.len() as i64 - 1,
                        "windowLimit": 200,
                        "entries": history,
                        "hasMoreBefore": false
                    }
                });
                Ok(Box::pin(
                    stream::once(async move { Ok(frame) }).chain(stream::pending()),
                ))
            }
            _ => Err(unsupported("unsupported stream")),
        }
    }

    async fn history_page(&self, request: HistoryRequest) -> AgentResult<HistoryPage> {
        Ok(HistoryPage {
            session_id: request.session_id,
            through_sequence: 0,
            entries: Vec::new(),
            has_more_before: false,
        })
    }

    async fn respond(&self, _: &str, _: i64, _: Value) -> AgentResult<()> {
        Ok(())
    }

    async fn call(&self, method: &str, payload: Value, _rpc_id: &str) -> AgentResult<Value> {
        match method {
            "session.presets.describe" => {
                let st = self.state.lock().unwrap();
                if let Some(err) = &st.describe_error {
                    return Err(AgentError::Remote(err.clone()));
                }
                Ok(json!({
                    "format": 1,
                    "renderVersion": 1,
                    "bases": [
                        { "id": "general", "identity": "General identity", "rules": "General rules" },
                        { "id": "blank" }
                    ],
                    "kernelLayers": st.describe_layers,
                    "limits": {
                        "maxLayers": 8,
                        "maxIdBytes": 64,
                        "maxVersionBytes": 32,
                        "maxIdentityBytes": 4096,
                        "maxDutyBytes": 4096,
                        "maxTextBytes": 16384,
                        "maxTools": 32,
                        "maxMcpServers": 16,
                        "maxMcpToolsPerServer": 64,
                        "maxSkills": 32
                    },
                    "invalidReasons": ["unknown-tool", "unknown-model"],
                    "selectableTools": ["read", "write"]
                }))
            }
            "session.create" => {
                let mut st = self.state.lock().unwrap();
                st.create_calls.push(payload.clone());
                if let Some(err) = &st.create_error {
                    return Err(AgentError::Remote(err.clone()));
                }
                st.next_session_num += 1;
                let sid = format!("created-{}", st.next_session_num);
                if let Some(defaults) = payload
                    .get("preset")
                    .and_then(|p| p.get("defaults"))
                    .or_else(|| {
                        payload
                            .get("preset")
                            .and_then(|p| p.get("layers"))
                            .and_then(Value::as_array)
                            .and_then(|arr| arr.last())
                            .and_then(|l| l.get("defaults"))
                    })
                {
                    let p = defaults["provider"].as_str().unwrap_or("p1").to_owned();
                    let m = defaults["model"]
                        .as_str()
                        .unwrap_or("gpt-5-mini")
                        .to_owned();
                    let e = defaults
                        .get("reasoningEffort")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    st.session_models_map.insert(sid.clone(), (p, m, e));
                }
                Ok(json!({ "sessionId": sid }))
            }
            "attachments.policy" => Ok(
                json!({"inlineMediaTypes":["image/png"],"maxAttachmentsPerMessage":3,"maxImagePixels":16}),
            ),
            "session.uploadFile" => {
                let mut state = self.state.lock().unwrap();
                state.upload_calls.push(payload.clone());
                let n = state.upload_calls.len();
                if state.reject_upload == Some(n) {
                    return Err(AgentError::Remote(json!({"message":"upload rejected"})));
                }
                Ok(
                    json!({"receiptId":format!("receipt-{n}"),"file":{"name":payload["name"],"bytes":3,"attachmentId":format!("public-{n}")}}),
                )
            }
            "session.attachment" => {
                self.state.lock().unwrap().preview_calls.push(payload);
                Ok(
                    json!({"attachment":{"attachmentId":"img-1","bytes":IMAGE.len()},"data":ENCODED_IMAGE}),
                )
            }
            "session.prompt" => {
                self.state.lock().unwrap().prompt_calls.push(payload);
                Ok(json!({ "accepted": true }))
            }
            "approvals.policy" => {
                let st = self.state.lock().unwrap();
                Ok(st.approvals_policy.clone().unwrap_or_else(|| {
                    json!({
                        "threadLevel": [
                            { "value": "workspace-write", "title": "Workspace Write" },
                            { "value": "read-only", "title": "Read Only" },
                            { "value": "danger-full-access", "title": "Full Access" }
                        ]
                    })
                }))
            }
            "approvals.mode" => Ok(json!({ "mode": "workspace-write" })),
            "approvals.select" => Ok(json!({ "mode": payload["mode"] })),
            "session.models" | "models.list" => {
                let st = self.state.lock().unwrap();
                let sid = payload.get("sessionId").and_then(Value::as_str);
                let (cur_p, cur_m, cur_e) = sid
                    .and_then(|s| st.session_models_map.get(s).cloned())
                    .unwrap_or_else(|| {
                        (
                            "p1".to_owned(),
                            "gpt-5".to_owned(),
                            Some("medium".to_owned()),
                        )
                    });
                let mut current = json!({ "provider": cur_p, "model": cur_m });
                if let Some(eff) = cur_e {
                    current["reasoningEffort"] = json!(eff);
                }
                let groups = st.custom_models_groups.clone().unwrap_or_else(|| vec![json!({
                        "id": "p1",
                        "name": "Primary",
                        "models": [
                            {
                                "id": "gpt-5",
                                "name": "gpt-5",
                                "enabled": true,
                                "reasoning": {
                                    "efforts": [{ "id": "low" }, { "id": "medium" }, { "id": "high" }],
                                    "defaultEffort": "medium"
                                }
                            },
                            {
                                "id": "gpt-5-mini",
                                "name": "gpt-5-mini",
                                "enabled": true,
                                "reasoning": {
                                    "efforts": [{ "id": "low" }, { "id": "high" }],
                                    "defaultEffort": "low"
                                }
                            },
                            {"id":"plain", "name":"plain", "enabled":true}
                        ]
                    })]);
                Ok(json!({
                    "current": current,
                    "groups": groups
                }))
            }
            "session.selectModel" => {
                let (delay, err) = {
                    let mut st = self.state.lock().unwrap();
                    st.select_model_calls.push(payload.clone());
                    (st.select_model_delay, st.select_model_error.clone())
                };
                if let Some(d) = delay {
                    tokio::time::sleep(d).await;
                }
                if let Some(err) = err {
                    return Err(AgentError::Remote(err));
                }
                let sid = payload["sessionId"].as_str().unwrap_or("").to_owned();
                let p = payload["provider"].as_str().unwrap_or("p1").to_owned();
                let m = payload["model"].as_str().unwrap_or("gpt-5").to_owned();
                let e = payload
                    .get("reasoningEffort")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                self.state
                    .lock()
                    .unwrap()
                    .session_models_map
                    .insert(sid, (p.clone(), m.clone(), e.clone()));
                let mut selected = json!({ "provider": p, "model": m });
                if let Some(eff) = e {
                    selected["reasoningEffort"] = json!(eff);
                }
                Ok(json!({ "selected": selected }))
            }
            _ => Ok(json!({ "ok": true })),
        }
    }

    async fn close(&self) {}
}

fn reviewer_host_entry() -> SessionPresetEntry {
    SessionPresetEntry {
        id: "reviewer".to_owned(),
        title: "Read-Only Reviewer".to_owned(),
        description: Some("Review safely".to_owned()),
        preset: SessionPreset {
            layers: Some(vec![SessionPresetLayer::Inline {
                id: "reviewer".to_owned(),
                version: "1".to_owned(),
                identity: Some("Reviewer".to_owned()),
                duty: Some("Read only review".to_owned()),
                tools: None,
                mcp: None,
                skills: None,
                defaults: None,
            }]),
            tools: Some(vec!["read".to_owned()]),
            mcp: None,
            skills: None,
            defaults: Some(SessionPresetDefaults {
                provider: "p1".to_owned(),
                model: "gpt-5-mini".to_owned(),
                reasoning_effort: Some("low".to_owned()),
            }),
        },
    }
}

fn setup_binding(
    rt: &tokio::runtime::Runtime,
    caps: EndpointCapabilities,
    state: Arc<Mutex<MockState>>,
) -> (SharedAgentWorkbench, Arc<RunWorkbenchBinding>) {
    let wb = SharedAgentWorkbench::new();
    let run = endpoint_binding(rt, "kernel-local", caps, state);
    wb.attach_run_binding(Arc::clone(&run));
    (wb, run)
}

fn endpoint_binding(
    rt: &tokio::runtime::Runtime,
    endpoint: &str,
    caps: EndpointCapabilities,
    state: Arc<Mutex<MockState>>,
) -> Arc<RunWorkbenchBinding> {
    let handle = rt.handle().clone();
    let wake: Arc<dyn UiWakeNotifier> = Arc::new(NoopWake);
    let conn: Arc<dyn EndpointConnector> = Arc::new(PresetMockConnector {
        endpoint_id: endpoint.to_owned(),
        cwd: "/tmp/proj-26".to_owned(),
        caps,
        state,
    });
    let session_rt = {
        let _g = handle.enter();
        Arc::new(SessionRuntime::spawn(endpoint, conn))
    };
    rt.block_on(session_rt.wait_ready(Duration::from_secs(3)))
        .unwrap();
    let ctrl = {
        let _g = handle.enter();
        Arc::new(RunController::new(Arc::clone(&session_rt)).unwrap())
    };
    {
        let _g = handle.enter();
        RunWorkbenchBinding::new(endpoint, session_rt, ctrl, handle, wake)
    }
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    pred()
}

#[test]
fn preset_catalog_sugar_vs_structured_and_defaults_precedence() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let state = Arc::new(Mutex::new(MockState {
        describe_layers: vec![json!({
            "kind": "kernel",
            "id": "coding",
            "version": "1",
            "title": "Coding",
            "identity": "Coding identity",
            "duty": "Coding rules"
        })],
        ..Default::default()
    }));
    let caps = caps_for(&[
        "session.create",
        "session.prompt",
        "session.models",
        "models.list",
        "session.selectModel",
        "session.presets.describe",
        "session.presets.resolve",
    ]);
    let (wb, run) = setup_binding(&rt, caps, Arc::clone(&state));
    wb.set_shows_session_preset_control(true);
    wb.set_host_session_preset_entries(vec![reviewer_host_entry()]);
    run.refresh_controls_blocking();

    match run.session_preset_catalog_status() {
        SessionPresetCatalogStatus::Ready { choices, .. } => {
            let ids: Vec<&str> = choices.iter().map(|c| c.id.as_str()).collect();
            assert_eq!(ids, vec!["general", "coding", "host:reviewer"]);
        }
        other => panic!("expected Ready catalog, got {other:?}"),
    }

    // 1) Selecting Coding submits identityProfile="coding" sugar without structured preset.
    run.begin_new_thread_draft(DraftProjectTarget {
        endpoint_id: "kernel-local".to_owned(),
        workspace_id: "ws-1".to_owned(),
        cwd: "/tmp/proj-26".to_owned(),
        label: "proj-26".to_owned(),
        is_remote: false,
    });
    run.set_draft_session_preset(Some("coding"));
    let dest = ComposerDestination::NewThread {
        endpoint_id: "kernel-local".to_owned(),
        workspace_id: "ws-1".to_owned(),
    };
    run.set_draft_text(&dest, "Use coding sugar".to_owned());
    run.submit_destination(&dest);

    assert!(wait_until(Duration::from_secs(3), || {
        !state.lock().unwrap().prompt_calls.is_empty()
    }));
    {
        let st = state.lock().unwrap();
        assert_eq!(st.create_calls[0]["identityProfile"], json!("coding"));
        assert!(st.create_calls[0].get("preset").is_none());
    }

    // 2) Selecting structured preset with `defaults` skips `session.selectModel` override
    // when the user did NOT explicitly pick a model/effort on the draft, and syncs to defaults.
    let select_count_before = state.lock().unwrap().select_model_calls.len();
    run.begin_new_thread_draft(DraftProjectTarget {
        endpoint_id: "kernel-local".to_owned(),
        workspace_id: "ws-1".to_owned(),
        cwd: "/tmp/proj-26".to_owned(),
        label: "proj-26".to_owned(),
        is_remote: false,
    });
    run.set_draft_session_preset(Some("host:reviewer"));
    run.set_draft_text(&dest, "Use structured defaults".to_owned());
    run.submit_destination(&dest);

    assert!(wait_until(Duration::from_secs(3), || {
        state.lock().unwrap().prompt_calls.len() >= 2
    }));
    assert!(wait_until(Duration::from_secs(3), || {
        run.selected_model() == "gpt-5-mini" && run.selected_effort() == "Low"
    }));
    {
        let st = state.lock().unwrap();
        assert_eq!(st.create_calls.len(), 2);
        assert!(st.create_calls[1].get("identityProfile").is_none());
        assert_eq!(st.create_calls[1]["preset"]["tools"], json!(["read"]));
        assert_eq!(
            st.create_calls[1]["preset"]["defaults"]["model"],
            json!("gpt-5-mini")
        );
        // No session.selectModel call overwrote the preset's defaults.
        assert_eq!(st.select_model_calls.len(), select_count_before);
    }

    // 3) If user explicitly selects model/effort on the draft before sending structured preset
    // with defaults, the explicit choice DOES apply after create.
    run.begin_new_thread_draft(DraftProjectTarget {
        endpoint_id: "kernel-local".to_owned(),
        workspace_id: "ws-1".to_owned(),
        cwd: "/tmp/proj-26".to_owned(),
        label: "proj-26".to_owned(),
        is_remote: false,
    });
    run.set_draft_session_preset(Some("host:reviewer"));
    run.set_model(0); // explicit user choice: gpt-5
    run.set_draft_text(&dest, "Explicit model overrides defaults".to_owned());
    run.submit_destination(&dest);

    assert!(wait_until(Duration::from_secs(3), || {
        state.lock().unwrap().prompt_calls.len() >= 3
            && state.lock().unwrap().select_model_calls.len() > select_count_before
    }));
}

#[test]
fn preset_catalog_unavailable_failed_stale_and_invalid_refusal() {
    let rt = tokio::runtime::Runtime::new().unwrap();

    // Unavailable when endpoint lacks session.presets.describe.
    let state_unavail = Arc::new(Mutex::new(MockState::default()));
    let (wb_u, run_u) = setup_binding(
        &rt,
        caps_for(&["session.create", "session.prompt", "models.list"]),
        Arc::clone(&state_unavail),
    );
    wb_u.set_shows_session_preset_control(true);
    run_u.refresh_controls_blocking();
    assert!(matches!(
        run_u.session_preset_catalog_status(),
        SessionPresetCatalogStatus::Unavailable { .. }
    ));

    // Failed, Disappeared/Stale recovery, and Kernel `preset-invalid` refusal.
    let state = Arc::new(Mutex::new(MockState {
        describe_layers: vec![json!({
            "kind": "kernel",
            "id": "coding",
            "version": "1",
            "title": "Coding"
        })],
        describe_error: Some(json!({ "code": "internal", "message": "describe exploded" })),
        ..Default::default()
    }));
    let (wb, run) = setup_binding(
        &rt,
        caps_for(&[
            "session.create",
            "session.prompt",
            "session.models",
            "session.presets.describe",
        ]),
        Arc::clone(&state),
    );
    wb.set_shows_session_preset_control(true);
    run.refresh_controls_blocking();
    match run.session_preset_catalog_status() {
        SessionPresetCatalogStatus::Failed { reason } => {
            assert!(reason.contains("describe exploded"), "got {reason}");
        }
        other => panic!("expected Failed, got {other:?}"),
    }

    // Recover catalog -> select Coding -> remove Coding & refresh -> notice + reset to Auto.
    state.lock().unwrap().describe_error = None;
    run.refresh_session_preset_catalog_blocking();
    run.begin_new_thread_draft(DraftProjectTarget {
        endpoint_id: "kernel-local".to_owned(),
        workspace_id: "ws-1".to_owned(),
        cwd: "/tmp/proj-26".to_owned(),
        label: "proj-26".to_owned(),
        is_remote: false,
    });
    run.set_draft_session_preset(Some("coding"));
    assert_eq!(
        run.selected_draft_session_preset_id().as_deref(),
        Some("coding")
    );

    state.lock().unwrap().describe_layers.clear();
    run.refresh_session_preset_catalog_blocking();
    assert_eq!(run.selected_draft_session_preset_id(), None);
    assert!(
        run.draft_preset_stale_notice()
            .as_deref()
            .is_some_and(|n| n.contains("coding")),
        "expected stale notice, got {:?}",
        run.draft_preset_stale_notice()
    );

    // Kernel `preset-invalid` refusal preserves draft text & surfaces structured error.
    wb.set_host_session_preset_entries(vec![reviewer_host_entry()]);
    run.refresh_session_preset_catalog_blocking();
    run.set_draft_session_preset(Some("host:reviewer"));
    state.lock().unwrap().create_error = Some(json!({
        "code": "preset-invalid",
        "message": "Session preset is invalid",
        "details": { "reason": "unknown-tool", "layer": "inline:reviewer", "field": "tools[0]" }
    }));
    let dest = ComposerDestination::NewThread {
        endpoint_id: "kernel-local".to_owned(),
        workspace_id: "ws-1".to_owned(),
    };
    run.set_draft_text(&dest, "Keep my unsent prompt".to_owned());
    run.submit_destination(&dest);

    assert!(wait_until(Duration::from_secs(3), || {
        run.error_for_session(None).is_some()
    }));
    let err = run.error_for_session(None).unwrap();
    assert!(err.contains("Session preset is invalid"), "got {err}");
    assert!(err.contains("unknown-tool"), "got {err}");
    assert_eq!(run.run_snapshot().draft.text, "Keep my unsent prompt");
}

#[test]
fn existing_session_displays_locked_preset_and_ignores_toolbar_edits() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let state = Arc::new(Mutex::new(MockState {
        describe_layers: vec![json!({
            "kind": "kernel",
            "id": "coding",
            "version": "1",
            "title": "Coding"
        })],
        inventory_items: vec![
            json!({
                "sessionId": "s-coding",
                "title": "Coding Session",
                "cwd": "/tmp/proj-26",
                "status": "idle",
                "running": false,
                "blank": false,
                "updatedAt": 1_760_000_000_000_i64,
                "identityProfile": "coding"
            }),
            json!({
                "sessionId": "s-reviewer",
                "title": "Reviewer Session",
                "cwd": "/tmp/proj-26",
                "status": "idle",
                "running": false,
                "blank": false,
                "updatedAt": 1_760_000_000_001_i64,
                "preset": {
                    "base": "general",
                    "layers": [{ "kind": "inline", "id": "reviewer", "version": "1", "identity": "Reviewer" }]
                }
            }),
            json!({
                "sessionId": "s-inline",
                "title": "Inline Session",
                "cwd": "/tmp/proj-26",
                "status": "idle",
                "running": false,
                "blank": false,
                "updatedAt": 1_760_000_000_002_i64,
                "preset": {
                    "base": "general",
                    "layers": [{ "kind": "inline", "id": "sec", "version": "1", "identity": "Security Auditor" }]
                }
            }),
        ],
        ..Default::default()
    }));
    let caps = caps_for(&[
        "session.create",
        "session.prompt",
        "session.models",
        "session.selectModel",
        "session.presets.describe",
    ]);
    let (wb, run) = setup_binding(&rt, caps, Arc::clone(&state));
    wb.set_shows_session_preset_control(true);
    wb.set_host_session_preset_entries(vec![reviewer_host_entry()]);
    run.refresh_controls_blocking();

    let extract_harness_item = |wb: &SharedAgentWorkbench| {
        let items = AgentRunContainer::build_toolbar_items(wb);
        assert_eq!(items.len(), 1);
        let LocalToolbarItem::Group(group) = &items[0] else {
            panic!("expected single compact setup group, got {items:?}");
        };
        assert_eq!(group.id, RUN_TOOLBAR_SETUP_GROUP_ID);
        assert!(group.plain);
        assert_eq!(
            group.overflow,
            tekes_ui_app_host::LocalToolbarGroupOverflow::Split
        );
        assert_eq!(
            group.overflow_clusters,
            vec![vec![
                tekes_agent_apphost::RUN_TOOLBAR_MODEL_CMD,
                RUN_TOOLBAR_EFFORT_CMD
            ]]
        );
        assert!(
            !group
                .items
                .iter()
                .any(|item| item.id() == RUN_TOOLBAR_SESSION_PRESET_CMD),
            "session preset must be merged into the Harness menu"
        );
        match group.items.first() {
            Some(LocalToolbarItem::Menu(m)) => {
                assert_eq!(m.id, RUN_TOOLBAR_HARNESS_CMD);
                assert!(m.icon.is_none());
                assert!(!m.dropdown_indicator);
                m.clone()
            }
            other => panic!("expected merged Harness menu at start of setup group, got {other:?}"),
        }
    };

    let expected_full_menu = |checked_value: &str, extra_locked: Option<&str>| {
        let mut entries = vec![
            MenuEntry::Item {
                value: "Tekes".to_owned(),
                label: "Tekes".to_owned(),
                checked: Some(true),
                disabled: false,
            },
            MenuEntry::Item {
                value: "Pi".to_owned(),
                label: "Pi".to_owned(),
                checked: Some(false),
                disabled: false,
            },
            MenuEntry::Item {
                value: "DSH".to_owned(),
                label: "DSH".to_owned(),
                checked: Some(false),
                disabled: false,
            },
            MenuEntry::Separator,
            MenuEntry::Item {
                value: "preset:auto".to_owned(),
                label: "Auto".to_owned(),
                checked: Some(checked_value == "preset:auto"),
                disabled: false,
            },
            MenuEntry::Item {
                value: "preset:id:general".to_owned(),
                label: "General".to_owned(),
                checked: Some(checked_value == "preset:id:general"),
                disabled: false,
            },
            MenuEntry::Item {
                value: "preset:id:coding".to_owned(),
                label: "Coding".to_owned(),
                checked: Some(checked_value == "preset:id:coding"),
                disabled: false,
            },
            MenuEntry::Item {
                value: "preset:id:host:reviewer".to_owned(),
                label: "Read-Only Reviewer".to_owned(),
                checked: Some(checked_value == "preset:id:host:reviewer"),
                disabled: false,
            },
        ];
        if let Some(label) = extra_locked {
            entries.push(MenuEntry::Item {
                value: "preset:locked".to_owned(),
                label: label.to_owned(),
                checked: Some(true),
                disabled: false,
            });
        }
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::Item {
            value: "action:refresh_presets".to_owned(),
            label: "Refresh Presets".to_owned(),
            checked: None,
            disabled: false,
        });
        entries
    };

    // Leave a stale draft selection before switching to an existing session so we prove
    // read-only existing sessions check their actual mode rather than the draft selection.
    run.begin_new_thread_draft(DraftProjectTarget {
        endpoint_id: "kernel-local".to_owned(),
        workspace_id: "ws-1".to_owned(),
        cwd: "/tmp/proj-26".to_owned(),
        label: "proj-26".to_owned(),
        is_remote: false,
    });
    run.set_draft_session_preset(Some("general"));

    run.open_initial_session("s-coding").unwrap();
    let m1 = extract_harness_item(&wb);
    assert_eq!(m1.title, "Tekes");
    assert!(
        m1.tooltip
            .as_deref()
            .is_some_and(|t| t.contains("Tekes · Coding")),
        "expected tooltip with Tekes · Coding, got {:?}",
        m1.tooltip
    );
    assert!(m1.enabled);
    assert!(m1.read_only);
    assert_eq!(m1.entries, expected_full_menu("preset:id:coding", None));

    // Toolbar edits on an existing session must not alter harness or draft selection.
    for (cmd, val) in [
        (RUN_TOOLBAR_HARNESS_CMD, "Pi"),
        (RUN_TOOLBAR_HARNESS_CMD, "preset:id:host:reviewer"),
        (RUN_TOOLBAR_HARNESS_CMD, "preset:auto"),
        (RUN_TOOLBAR_HARNESS_CMD, "preset:locked"),
        (RUN_TOOLBAR_HARNESS_CMD, "action:refresh_presets"),
        (RUN_TOOLBAR_SESSION_PRESET_CMD, "preset:id:host:reviewer"),
        (RUN_TOOLBAR_SESSION_PRESET_CMD, "preset:auto"),
    ] {
        assert!(AgentRunContainer::handle_toolbar_action(
            &wb,
            &LocalToolbarAction {
                id: cmd,
                source: ContentActionSource::Pointer,
                payload: menu_selection_payload(val),
            }
        ));
    }
    assert_eq!(run.selected_harness(), "Tekes");
    assert_eq!(
        run.selected_draft_session_preset_id().as_deref(),
        Some("general")
    );

    run.open_initial_session("s-reviewer").unwrap();
    let m_reviewer = extract_harness_item(&wb);
    assert_eq!(m_reviewer.title, "Tekes · Read-Only Reviewer");
    assert!(
        m_reviewer
            .tooltip
            .as_deref()
            .is_some_and(|t| t.contains("Tekes · Read-Only Reviewer"))
    );
    assert!(m_reviewer.enabled);
    assert!(m_reviewer.read_only);
    assert_eq!(
        m_reviewer.entries,
        expected_full_menu("preset:id:host:reviewer", None)
    );

    run.open_initial_session("s-inline").unwrap();
    let m_inline = extract_harness_item(&wb);
    assert_eq!(m_inline.title, "Tekes · Security Auditor");
    assert!(
        m_inline
            .tooltip
            .as_deref()
            .is_some_and(|t| t.contains("Tekes · Security Auditor"))
    );
    assert!(m_inline.enabled);
    assert!(m_inline.read_only);
    assert_eq!(
        m_inline.entries,
        expected_full_menu("", Some("Security Auditor"))
    );

    // Clear draft selection before asserting the draft starts on Auto.
    run.set_draft_session_preset(None);

    // Returning to a new-thread draft must not inherit the locked session preset.
    run.begin_new_thread_draft(DraftProjectTarget {
        endpoint_id: "kernel-local".to_owned(),
        workspace_id: "ws-1".to_owned(),
        cwd: "/tmp/proj-26".to_owned(),
        label: "proj-26".to_owned(),
        is_remote: false,
    });
    let draft_menu = extract_harness_item(&wb);
    assert!(draft_menu.enabled);
    assert!(!draft_menu.read_only);
    assert_eq!(draft_menu.title, "Tekes · Auto");
    assert!(
        draft_menu
            .tooltip
            .as_deref()
            .is_some_and(|t| t.contains("Tekes · Auto") && !t.contains("Coding"))
    );
    assert_eq!(draft_menu.entries, expected_full_menu("preset:auto", None));

    // Selecting Coding via merged Harness menu collapses trigger to harness name while tooltip shows Coding.
    assert!(AgentRunContainer::handle_toolbar_action(
        &wb,
        &LocalToolbarAction {
            id: RUN_TOOLBAR_HARNESS_CMD,
            source: ContentActionSource::Pointer,
            payload: menu_selection_payload("preset:id:coding"),
        }
    ));
    let draft_coding = extract_harness_item(&wb);
    assert_eq!(draft_coding.title, "Tekes");
    assert!(
        draft_coding
            .tooltip
            .as_deref()
            .is_some_and(|t| t.contains("Tekes · Coding"))
    );

    // Selecting a non-default preset via merged Harness menu shows `Harness · <mode>`.
    assert!(AgentRunContainer::handle_toolbar_action(
        &wb,
        &LocalToolbarAction {
            id: RUN_TOOLBAR_HARNESS_CMD,
            source: ContentActionSource::Pointer,
            payload: menu_selection_payload("preset:id:host:reviewer"),
        }
    ));
    let draft_reviewer = extract_harness_item(&wb);
    assert_eq!(draft_reviewer.title, "Tekes · Read-Only Reviewer");
    assert!(
        draft_reviewer
            .tooltip
            .as_deref()
            .is_some_and(|t| t.contains("Tekes · Read-Only Reviewer"))
    );

    // Legacy RUN_TOOLBAR_SESSION_PRESET_CMD remains compatible on drafts.
    assert!(AgentRunContainer::handle_toolbar_action(
        &wb,
        &LocalToolbarAction {
            id: RUN_TOOLBAR_SESSION_PRESET_CMD,
            source: ContentActionSource::Pointer,
            payload: menu_selection_payload("preset:auto"),
        }
    ));
    assert_eq!(run.selected_draft_session_preset_id(), None);
    assert_eq!(extract_harness_item(&wb).title, "Tekes · Auto");
}

#[test]
fn select_model_reconciles_success_rolls_back_rejection_and_isolates_sessions() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let state = Arc::new(Mutex::new(MockState {
        inventory_items: vec![
            json!({
                "sessionId": "s1",
                "title": "Session 1",
                "cwd": "/tmp/proj-26",
                "status": "idle",
                "running": false,
                "blank": false,
                "updatedAt": 1_760_000_000_000_i64
            }),
            json!({
                "sessionId": "s2",
                "title": "Session 2",
                "cwd": "/tmp/proj-26",
                "status": "idle",
                "running": false,
                "blank": false,
                "updatedAt": 1_760_000_000_001_i64
            }),
        ],
        ..Default::default()
    }));
    let caps = caps_for(&[
        "session.create",
        "session.prompt",
        "session.models",
        "models.list",
        "session.selectModel",
    ]);
    let (_wb, run) = setup_binding(&rt, caps, Arc::clone(&state));
    run.open_initial_session("s1").unwrap();
    run.refresh_controls_blocking();
    assert_eq!(run.selected_model(), "gpt-5");
    assert_eq!(run.selected_effort(), "Medium");

    // 1) Explicit failure rolls back s1 and records session-scoped error.
    state.lock().unwrap().select_model_error = Some(json!({
        "code": "model-unavailable",
        "message": "Model is unavailable",
        "details": { "provider": "p1", "model": "bad-model" }
    }));
    run.select_model_explicit("p1", "bad-model", Some("high"));

    assert!(wait_until(Duration::from_secs(3), || {
        run.error_for_session(Some("s1")).is_some()
            && run.selected_model() == "gpt-5"
            && run.selected_effort() == "Medium"
    }));
    let err_s1 = run.error_for_session(Some("s1")).unwrap();
    assert!(
        err_s1.contains("Model unavailable; previous selection kept"),
        "got {err_s1}"
    );
    assert!(
        err_s1.contains("Choose another model or check Settings"),
        "got {err_s1}"
    );
    assert!(err_s1.contains("Model is unavailable"), "got {err_s1}");
    assert!(err_s1.contains("model-unavailable"), "got {err_s1}");
    assert!(err_s1.contains("bad-model"), "got {err_s1}");

    // 2) Switching to s2 must show clean error=None and s2's own model state.
    run.open_initial_session("s2").unwrap();
    run.refresh_controls_blocking();
    assert_eq!(run.error_for_session(Some("s2")), None);

    // 3) Switching back to s1 and succeeding clears s1's error and updates model/effort.
    state.lock().unwrap().select_model_error = None;
    run.open_initial_session("s1").unwrap();
    run.set_model(1); // gpt-5-mini (default effort Low)
    assert!(wait_until(Duration::from_secs(3), || {
        run.selected_model() == "gpt-5-mini"
            && run.selected_effort() == "Low"
            && run.error_for_session(Some("s1")).is_none()
    }));

    // 4) Superseded slow failure must not clobber newer rapid selection.
    {
        let mut st = state.lock().unwrap();
        st.select_model_delay = Some(Duration::from_millis(200));
        st.select_model_error = Some(json!({
            "code": "model-unavailable",
            "message": "Late failure"
        }));
    }
    run.select_model_explicit("p1", "slow-bad", Some("high"));
    {
        let mut st = state.lock().unwrap();
        st.select_model_delay = None;
        st.select_model_error = None;
    }
    run.set_model(0); // immediate valid gpt-5 switch supersedes `slow-bad`
    assert!(wait_until(Duration::from_secs(3), || {
        run.selected_model() == "gpt-5"
    }));
    std::thread::sleep(Duration::from_millis(260));
    assert_eq!(run.selected_model(), "gpt-5");
    assert_eq!(run.error_for_session(Some("s1")), None);
}

#[test]
fn switching_to_a_model_without_reasoning_removes_effort_but_keeps_the_preset_menu() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let state = Arc::new(Mutex::new(MockState {
        describe_layers: vec![json!({
            "kind": "kernel",
            "id": "coding",
            "version": "1",
            "title": "Coding"
        })],
        ..Default::default()
    }));
    let (wb, run) = setup_binding(
        &rt,
        caps_for(&["models.list", "session.presets.describe"]),
        state,
    );
    wb.set_shows_session_preset_control(true);
    run.begin_new_thread_draft(DraftProjectTarget {
        endpoint_id: "kernel-local".into(),
        workspace_id: "ws-1".into(),
        cwd: "/tmp/proj-26".into(),
        label: "proj-26".into(),
        is_remote: false,
    });
    run.refresh_controls_blocking();
    for (model, supports_effort) in [("gpt-5", true), ("plain", false), ("gpt-5-mini", true)] {
        assert!(run.select_provider_and_model(Some("p1"), model));
        let items = AgentRunContainer::build_toolbar_items(&wb);
        assert_eq!(items.len(), 1);
        let LocalToolbarItem::Group(group) = &items[0] else {
            panic!("expected single compact setup group")
        };
        assert_eq!(
            group
                .items
                .iter()
                .any(|item| item.id() == RUN_TOOLBAR_EFFORT_CMD),
            supports_effort
        );
        assert!(
            !group
                .items
                .iter()
                .any(|item| item.id() == RUN_TOOLBAR_SESSION_PRESET_CMD)
        );
        let LocalToolbarItem::Menu(harness) = &group.items[0] else {
            panic!("expected merged Harness menu at index 0");
        };
        assert_eq!(harness.id, RUN_TOOLBAR_HARNESS_CMD);
        assert!(
            harness
                .entries
                .iter()
                .any(|e| matches!(e, MenuEntry::Item { value, .. } if value == "preset:auto"))
        );
        assert!(
            harness
                .entries
                .iter()
                .any(|e| matches!(e, MenuEntry::Item { value, .. } if value == "preset:id:coding"))
        );
    }
}

#[test]
fn disabled_session_preset_control_keeps_legacy_four_item_toolbar() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let state = Arc::new(Mutex::new(MockState::default()));
    let (wb, _run) = setup_binding(
        &rt,
        caps_for(&["session.presets.describe"]),
        Arc::clone(&state),
    );
    assert!(!wb.shows_session_preset_control());
    let items = AgentRunContainer::build_toolbar_items(&wb);
    assert_eq!(items.len(), 1);
    let LocalToolbarItem::Group(group) = &items[0] else {
        panic!("expected single compact setup group");
    };
    assert_eq!(group.items.len(), 3);
    let LocalToolbarItem::Menu(harness) = &group.items[0] else {
        panic!("expected merged Harness menu at index 0");
    };
    assert_eq!(harness.id, RUN_TOOLBAR_HARNESS_CMD);
    assert!(
        !harness
            .entries
            .iter()
            .any(|e| matches!(e, MenuEntry::Item { value, .. } if value.starts_with("preset:")))
    );
    assert!(!harness.title.contains("Coding"));
    assert!(
        !harness
            .tooltip
            .as_deref()
            .is_some_and(|t| t.contains("Coding"))
    );
    match &group.items[2] {
        LocalToolbarItem::Button(status) => {
            assert_eq!(status.id, tekes_agent_apphost::RUN_TOOLBAR_MODEL_STATUS_CMD);
            assert!(!status.enabled);
            assert_eq!(status.title, "No models");
            assert!(
                status
                    .tooltip
                    .as_deref()
                    .is_some_and(|t| t.contains("Settings") || t.contains("models"))
            );
        }
        other => panic!("expected non-menu model status button, got {other:?}"),
    }
}

#[test]
fn new_thread_attachment_retry_reuses_materialized_session_and_only_successful_receipts() {
    use tekes_agent_components_ui::composer::AttachmentStatus;
    use tekes_agent_ui_bindings::LocalAttachment;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let state = Arc::new(Mutex::new(MockState {
        reject_upload: Some(2),
        ..Default::default()
    }));
    let (wb, run) = setup_binding(
        &rt,
        caps_for(&[
            "session.create",
            "session.prompt",
            "attachments.policy",
            "session.uploadFile",
        ]),
        Arc::clone(&state),
    );
    let root = std::env::temp_dir().join(format!("agent-upload-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let first = root.join("notes.txt");
    let second = root.join("readme.txt");
    std::fs::write(&first, b"one").unwrap();
    wb.begin_new_thread_in_project("kernel-local", "/tmp/project-a", false);
    let draft = run.current_destination().unwrap();
    run.set_draft_text(&draft, "inspect both".into());
    run.stage_attachments(
        &draft,
        vec![
            LocalAttachment::File(first.clone()),
            LocalAttachment::File(second.clone()),
        ],
    );
    let wait = Duration::from_secs(5);
    assert!(wait_until(wait, || run
        .attachment_statuses(&run.draft_snapshot())
        .values()
        .any(|s| matches!(s, AttachmentStatus::Failed { .. }))));
    run.submit_destination(&draft);
    let failed = run.draft_snapshot().artifacts[1].id().to_owned();
    std::fs::write(&second, b"two").unwrap();
    run.retry_attachment(&draft, &failed);
    let b = wb.register_open_project("kernel-local", "/tmp/project-b", false);
    wb.set_draft_retarget_hook(|_, _| panic!("A separated attachment draft must keep its route"));
    wb.retarget_draft_project("kernel-local", &b.workspace_id);
    assert!(run.draft_snapshot().artifacts.is_empty());
    wb.begin_new_thread_in_project("kernel-local", "/tmp/project-a", false);
    assert!(wait_until(wait, || run
        .attachment_statuses(&run.draft_snapshot())
        .is_empty()));
    assert_eq!(run.draft_snapshot().artifacts.len(), 2);
    assert!(state.lock().unwrap().create_calls.is_empty());
    std::fs::remove_dir_all(root).unwrap();
    run.submit_destination(&draft);
    assert!(wait_until(wait, || run
        .attachment_statuses(&run.draft_snapshot())
        .values()
        .any(|s| matches!(s, AttachmentStatus::UploadFailed(_)))));
    assert_eq!(run.draft_snapshot().text, "inspect both");
    assert!(state.lock().unwrap().prompt_calls.is_empty());
    let dest = run.current_destination().unwrap();
    assert!(matches!(dest, ComposerDestination::Run { .. }));
    assert!(wait_until(wait, || run.run_snapshot().can_submit));
    run.submit_destination(&dest);
    assert!(wait_until(wait, || !state
        .lock()
        .unwrap()
        .prompt_calls
        .is_empty()));
    let s = state.lock().unwrap();
    assert_eq!(s.create_calls.len(), 1);
    assert_eq!(run.error_for_session(Some("different-session")), None);
    assert_eq!(run.error_for_session(Some("created-1")), None);
    assert_eq!(s.upload_calls.len(), 3);
    assert!(s.upload_calls.iter().all(|v| v["sessionId"] == "created-1"));
    assert_eq!(s.upload_calls[0]["data"], "b25l");
    assert_eq!(s.upload_calls[2]["data"], "dHdv");
    assert_eq!(
        s.prompt_calls[0]["content"],
        json!([
            {"type":"text","text":"inspect both"},
            {"type":"file","receiptId":"receipt-1"},
            {"type":"file","receiptId":"receipt-3"}
        ])
    );
}

#[test]
fn unavailable_upload_never_sends_path_or_partial_prompt() {
    use tekes_agent_ui_bindings::LocalAttachment;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let state = Arc::new(Mutex::new(MockState::default()));
    let (wb, run) = setup_binding(
        &rt,
        caps_for(&["session.create", "session.prompt", "attachments.policy"]),
        Arc::clone(&state),
    );
    wb.begin_new_thread_in_project("kernel-local", "/tmp/project", false);
    let dest = run.current_destination().unwrap();
    run.set_draft_text(&dest, "read this".into());
    run.stage_attachments(
        &dest,
        vec![LocalAttachment::File(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"),
        )],
    );
    let wait = Duration::from_secs(5);
    assert!(wait_until(wait, || run
        .attachment_statuses(&run.draft_snapshot())
        .is_empty()));
    run.submit_destination(&dest);
    assert!(wait_until(wait, || !run
        .attachment_statuses(&run.draft_snapshot())
        .is_empty()));
    let failed = run.draft_snapshot();
    assert_eq!(failed.text, "read this");
    assert_eq!(failed.artifacts.len(), 1);
    assert!(state.lock().unwrap().prompt_calls.is_empty());
    let dest = run.current_destination().unwrap();
    run.remove_artifact(&dest, failed.artifacts[0].id());
    assert!(wait_until(wait, || run.run_snapshot().can_submit));
    run.submit_destination(&dest);
    assert!(wait_until(wait, || !state
        .lock()
        .unwrap()
        .prompt_calls
        .is_empty()));
    assert_eq!(
        state.lock().unwrap().prompt_calls[0]["content"],
        json!([{"type":"text","text":"read this"}])
    );
}

// One translucent RGBA pixel. The expected request and rendered pixel check both directions.
const IMAGE: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0,
    0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 104, 112, 96, 104, 0, 0, 3,
    69, 1, 65, 36, 230, 91, 93, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];
const ENCODED_IMAGE: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNocGBoAAADRQFBJOZbXQAAAABJRU5ErkJggg==";

#[test]
fn pasted_image_only_is_inline_and_reopened_history_preview_is_scoped() {
    use tekes_agent_components_ui::transcript::AttachmentKey;
    use tekes_agent_presentation::TranscriptAttachmentDisplayItem;
    use tekes_agent_ui_bindings::LocalAttachment;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let caps = caps_for(&[
        "session.create",
        "session.prompt",
        "attachments.policy",
        "session.attachment",
    ]);
    let state = Arc::new(Mutex::new(MockState::default()));
    let (wb, run) = setup_binding(&rt, caps.clone(), Arc::clone(&state));
    wb.begin_new_thread_in_project("kernel-local", "/tmp/project", false);
    let dest = run.current_destination().unwrap();
    run.stage_attachments(
        &dest,
        vec![LocalAttachment::Image {
            media_type: "image/png".into(),
            bytes: IMAGE.to_vec(),
        }],
    );
    let wait = Duration::from_secs(5);
    assert!(wait_until(wait, || run
        .attachment_statuses(&run.draft_snapshot())
        .is_empty()));
    run.submit_destination(&dest);
    assert!(wait_until(wait, || !state
        .lock()
        .unwrap()
        .prompt_calls
        .is_empty()));
    assert_eq!(
        state.lock().unwrap().prompt_calls[0]["content"],
        json!([
            {"type":"image","mediaType":"image/png","data":ENCODED_IMAGE,"name":"Clipboard.png"}
        ])
    );
    drop(wb);
    drop(run);
    state.lock().unwrap().history = vec![
        json!({"event":{"seq":0,"time":1700000000000_f64,"type":"turn/start","data":{"turn":1}}}),
        json!({"event":{"seq":1,"time":1700000000001_f64,"type":"user/message","data":{"turn":1,"id":"image-only","content":[{"type":"image","attachment":{"attachmentId":"img-1","bytes":IMAGE.len(),"width":1,"height":1,"mediaType":"image/png","name":"Clipboard.png"}}]}}}),
    ];
    let (_wb, run) = setup_binding(&rt, caps, Arc::clone(&state));
    run.open_initial_session("created-1").unwrap();
    assert!(wait_until(wait, || run
        .run_snapshot()
        .transcript
        .items
        .iter()
        .any(|i| !i.attachments.is_empty())));
    let snap = run.run_snapshot();
    let item = snap
        .transcript
        .items
        .iter()
        .find(|i| !i.attachments.is_empty())
        .unwrap();
    assert!(state.lock().unwrap().preview_calls.is_empty());
    run.toggle_attachment_preview(AttachmentKey {
        item_id: item.id.clone(),
        location: TranscriptAttachmentDisplayItem::MessageAttachment {
            attachment_index: 0,
        },
        attachment_id: Some("img-1".into()),
    });
    assert!(wait_until(wait, || run
        .attachment_preview(&snap)
        .is_some_and(|p| p.bitmap.is_some())));
    let preview = run.attachment_preview(&snap).unwrap();
    assert_eq!(preview.bitmap.unwrap().pixels, [64, 32, 0, 128]);
    assert_eq!(
        state.lock().unwrap().preview_calls,
        vec![json!({"sessionId":"created-1","attachmentId":"img-1"})]
    );
    run.select_session("other");
    assert!(run.attachment_preview(&run.run_snapshot()).is_none());
}

#[test]
fn draft_harness_routes_only_the_captured_input_and_local_bytes_to_the_chosen_endpoint() {
    use std::{cell::RefCell, rc::Rc};
    use tekes_agent_ui_bindings::LocalAttachment;

    let rt = tokio::runtime::Runtime::new().unwrap();
    let caps = caps_for(&[
        "session.create",
        "session.prompt",
        "attachments.policy",
        "session.uploadFile",
    ]);
    let source_state = Arc::new(Mutex::new(MockState::default()));
    let target_state = Arc::new(Mutex::new(MockState::default()));
    let (wb, source) = setup_binding(&rt, caps.clone(), source_state.clone());
    let target = endpoint_binding(&rt, "pi-local", caps, target_state.clone());
    let chosen = Rc::new(RefCell::new(None));
    let pending = Rc::new(RefCell::new(None));
    wb.set_draft_harness_hooks(
        {
            let chosen = chosen.clone();
            move |_, dest| {
                chosen
                    .borrow()
                    .as_ref()
                    .filter(|(d, _)| d == dest)
                    .map(|_| "Pi".to_owned())
            }
        },
        {
            let chosen = chosen.clone();
            move |_, dest, label| *chosen.borrow_mut() = Some((dest.clone(), label.to_owned()))
        },
        {
            let pending = pending.clone();
            move |_, request| *pending.borrow_mut() = Some(request)
        },
    );
    let action = LocalToolbarAction {
        id: tekes_agent_apphost::RUN_TOOLBAR_HARNESS_CMD,
        source: ContentActionSource::Programmatic,
        payload: menu_selection_payload("Pi"),
    };
    source.select_session("empty");
    assert!(AgentRunContainer::handle_toolbar_action(&wb, &action));
    assert!(chosen.borrow().is_none());

    wb.begin_new_thread_in_project("kernel-local", "/tmp/proj-26", false);
    let dest = source.current_destination().unwrap();
    source.set_draft_text(&dest, "inspect".into());
    let path = std::env::temp_dir().join(format!("route-{}.txt", uuid::Uuid::new_v4()));
    std::fs::write(&path, b"one").unwrap();
    source.stage_attachments(&dest, vec![LocalAttachment::File(path.clone())]);
    let wait = Duration::from_secs(5);
    assert!(wait_until(wait, || source
        .attachment_statuses(&source.draft_snapshot())
        .is_empty()));
    std::fs::remove_file(path).unwrap();
    let original = source.draft_snapshot();
    assert!(AgentRunContainer::handle_toolbar_action(&wb, &action));
    assert_eq!(*chosen.borrow(), Some((dest.clone(), "Pi".to_owned())));
    assert_eq!(source.selected_harness(), "Tekes");
    assert_eq!(source.draft_snapshot(), original);
    let items = AgentRunContainer::build_toolbar_items(&wb);
    assert_eq!(items.len(), 1);
    let LocalToolbarItem::Group(group) = &items[0] else {
        panic!("routed harness group")
    };
    assert_eq!(group.items.len(), 1);
    let LocalToolbarItem::Menu(menu) = &group.items[0] else {
        panic!("harness menu")
    };
    assert!(menu.enabled);
    assert!(!menu.read_only);
    assert!(menu.icon.is_none());
    assert!(!menu.dropdown_indicator);
    assert!(!menu.title.contains("Coding"));
    assert!(
        !menu
            .tooltip
            .as_deref()
            .is_some_and(|t| t.contains("Coding"))
    );
    assert!(
        menu.entries.iter().any(
            |e| matches!(e, MenuEntry::Item { value, checked: Some(true), .. } if value == "Pi")
        )
    );

    assert!(menu.title.contains("Pi · "));
    let approval = source.selected_approval_value();
    let model = source.selected_model();
    let effort = source.selected_effort();
    for (id, value) in [
        (
            tekes_agent_apphost::RUN_TOOLBAR_APPROVAL_CMD,
            "read-only".to_owned(),
        ),
        (
            tekes_agent_apphost::RUN_TOOLBAR_MODEL_CMD,
            source
                .available_models()
                .into_iter()
                .find(|m| m != &model)
                .unwrap(),
        ),
        (
            RUN_TOOLBAR_EFFORT_CMD,
            source
                .available_efforts()
                .into_iter()
                .find(|e| e != &effort)
                .unwrap(),
        ),
        (RUN_TOOLBAR_HARNESS_CMD, "preset:auto".to_owned()),
        (RUN_TOOLBAR_SESSION_PRESET_CMD, "preset:auto".to_owned()),
    ] {
        let stale = LocalToolbarAction {
            id,
            source: ContentActionSource::Programmatic,
            payload: menu_selection_payload(&value),
        };
        assert!(AgentRunContainer::handle_toolbar_action(&wb, &stale));
    }
    assert_eq!(*chosen.borrow(), Some((dest.clone(), "Pi".to_owned())));
    assert_eq!(source.selected_harness(), "Tekes");
    assert_eq!(source.selected_draft_session_preset_id(), None);
    assert_eq!(source.selected_approval_value(), approval);
    assert_eq!(source.selected_model(), model);
    assert_eq!(source.selected_effort(), effort);
    assert_eq!(source.draft_snapshot(), original);

    let capture = || {
        wb.request_composer_send(&source, &dest);
        pending.borrow_mut().take().unwrap()
    };
    let request = capture();
    assert!(request.has_attachments());
    assert!(wb.submit_draft_to(&request, "pi-local", None).is_err());
    wb.attach_run_binding(target.clone());
    let policy = rt
        .block_on(target.runtime().attachment_policy(None))
        .unwrap();
    source.set_draft_text(&dest, "changed".into());
    assert!(
        wb.submit_draft_to(&request, "pi-local", Some(&policy))
            .is_err()
    );
    source.set_draft_text(&dest, "inspect".into());
    wb.begin_new_thread_in_project("kernel-local", "/tmp/proj-26", false);
    assert!(
        wb.submit_draft_to(&request, "pi-local", Some(&policy))
            .is_err()
    );
    let request = capture();
    let mut restricted = policy.clone();
    restricted.max_attachment_bytes = Some(2);
    assert!(
        wb.submit_draft_to(&request, "pi-local", Some(&restricted))
            .is_err()
    );
    let project = wb.register_open_project("pi-local", &request.project.cwd, false);
    target.begin_new_thread_draft(DraftProjectTarget {
        endpoint_id: project.endpoint_id,
        workspace_id: project.workspace_id,
        cwd: project.cwd,
        label: project.label,
        is_remote: false,
    });
    let other = target.current_destination().unwrap();
    target.set_draft_text(&other, "keep this".into());
    target.select_session("another-thread");
    let selected = target.run_snapshot().selection.clone();
    assert!(
        wb.submit_draft_to(&request, "pi-local", Some(&policy))
            .is_err()
    );
    assert_eq!(target.run_snapshot().selection, selected);
    assert_eq!(
        target
            .controller()
            .available_new_thread_draft(&other)
            .unwrap()
            .text,
        "keep this"
    );
    assert_eq!(source.draft_snapshot(), original);
    assert!(target_state.lock().unwrap().create_calls.is_empty());
    target.set_draft_text(&other, String::new());
    wb.submit_draft_to(&request, "pi-local", Some(&policy))
        .unwrap();
    assert!(
        wb.submit_draft_to(&request, "pi-local", Some(&policy))
            .is_err()
    );
    assert!(wait_until(wait, || !target_state
        .lock()
        .unwrap()
        .prompt_calls
        .is_empty()));
    assert_eq!(wb.run_binding().unwrap().endpoint_id(), "pi-local");
    assert_eq!(wb.active_project().unwrap().cwd, request.project.cwd);
    assert!(source.current_destination().is_none());
    let origin = source_state.lock().unwrap();
    assert!(
        origin.create_calls.is_empty()
            && origin.upload_calls.is_empty()
            && origin.prompt_calls.is_empty()
    );
    let received = target_state.lock().unwrap();
    assert_eq!(received.create_calls.len(), 1);
    assert_eq!(received.create_calls[0]["cwd"], request.project.cwd);
    assert_eq!(received.upload_calls.len(), 1);
    assert_eq!(received.upload_calls[0]["data"], "b25l");
    assert_eq!(received.prompt_calls.len(), 1);
    assert_eq!(
        received.prompt_calls[0]["content"],
        json!([
            {"type":"text", "text":"inspect"}, {"type":"file", "receiptId":"receipt-1"}
        ])
    );
}

#[test]
fn project_picker_moves_routes_only_with_unblocked_new_thread_inputs() {
    use std::{cell::RefCell, rc::Rc};
    use tekes_agent_contract::PromptMode;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let caps = caps_for(&["session.create", "session.prompt"]);
    let (wb, source) = setup_binding(&rt, caps.clone(), Arc::default());
    let target = endpoint_binding(&rt, "pi-local", caps, Arc::default());
    wb.attach_run_binding(target.clone());
    let moves = Rc::new(RefCell::new(Vec::new()));
    wb.set_draft_retarget_hook({
        let moves = moves.clone();
        move |from, to| moves.borrow_mut().push((from.clone(), to.clone()))
    });

    // Identical project labels on two endpoints must not alias drafts.
    wb.begin_new_thread_in_project("pi-local", "/tmp/team/b", false);
    let pi = target.current_destination().unwrap();
    target.set_draft_text(&pi, "separate input".into());
    let remote_project = wb.active_project().unwrap();
    let ticket = target.controller().prepare(&pi, PromptMode::Queue).unwrap();

    wb.begin_new_thread_in_project("kernel-local", "/tmp/team/a", false);
    let original = source.current_destination().unwrap();
    source.set_draft_text(&original, "my prompt".into());
    let local_project = wb.register_open_project("kernel-local", "/tmp/team/b", false);
    wb.retarget_draft_project("kernel-local", &local_project.workspace_id);
    let local = source.current_destination().unwrap();
    assert_eq!(source.draft_snapshot().text, "my prompt");
    assert_eq!(*moves.borrow(), vec![(original.clone(), local.clone())]);
    assert!(
        source
            .controller()
            .available_new_thread_draft(&original)
            .unwrap()
            .text
            .is_empty()
    );

    // A pending ticket has already cleared the receiver's visible text.
    wb.retarget_draft_project("pi-local", &remote_project.workspace_id);
    assert_eq!(wb.active_project(), Some(local_project.clone()));
    assert_eq!(moves.borrow().len(), 1);
    target.controller().cancel_prepared(ticket).unwrap();
    wb.retarget_draft_project("pi-local", &remote_project.workspace_id);
    assert_eq!(wb.active_project(), Some(remote_project.clone()));
    assert_eq!(target.draft_snapshot().text, "separate input");
    assert_eq!(source.draft_snapshot().text, "my prompt");
    assert_eq!(moves.borrow().len(), 1);

    target.set_draft_text(&pi, String::new());
    wb.retarget_draft_project("kernel-local", &local_project.workspace_id);
    assert_eq!(source.draft_snapshot().text, "my prompt");
    assert_eq!(moves.borrow().len(), 1);
    let ticket = source
        .controller()
        .prepare(&local, PromptMode::Queue)
        .unwrap();
    wb.retarget_draft_project("pi-local", &remote_project.workspace_id);
    assert_eq!(wb.active_project(), Some(local_project));
    assert_eq!(moves.borrow().len(), 1);
    source.controller().cancel_prepared(ticket).unwrap();
    wb.retarget_draft_project("pi-local", &remote_project.workspace_id);
    assert_eq!(target.draft_snapshot().text, "my prompt");
    assert_eq!(
        *moves.borrow(),
        vec![(original, local.clone()), (local, pi)]
    );
}

#[test]
fn p23a_configure_agent_hook_distinct_from_settings_with_fallback() {
    use std::cell::Cell;
    use std::rc::Rc;

    let wb = SharedAgentWorkbench::new();
    let settings_calls = Rc::new(Cell::new(0u32));
    let configure_calls = Rc::new(Cell::new(0u32));

    let sc = settings_calls.clone();
    wb.set_open_settings_hook(move || sc.set(sc.get() + 1));

    // Unset configure_agent_hook falls back to open_settings_hook.
    wb.trigger_configure_agent();
    assert_eq!(settings_calls.get(), 1);
    assert_eq!(configure_calls.get(), 0);

    // Once set, configure_agent_hook and open_settings_hook dispatch independently.
    let cc = configure_calls.clone();
    wb.set_configure_agent_hook(move || cc.set(cc.get() + 1));
    wb.trigger_configure_agent();
    assert_eq!(settings_calls.get(), 1);
    assert_eq!(configure_calls.get(), 1);
    wb.trigger_open_settings();
    assert_eq!(settings_calls.get(), 2);
    assert_eq!(configure_calls.get(), 1);
}

#[test]
fn p23a_zh_approvals_localize_preserve_custom_and_enforce_full_access_confirm() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let state = Arc::new(Mutex::new(MockState {
        approvals_policy: Some(json!({
            "threadLevel": [
                { "value": "workspace-write", "title": "Workspace Write" },
                { "value": "read-only", "title": "Read Only" },
                { "value": "danger-full-access", "title": "Full Access" },
                { "value": "team-sandbox", "title": "Team Sandbox" }
            ]
        })),
        ..Default::default()
    }));
    let (wb, run) = setup_binding(
        &rt,
        caps_for(&[
            "approvals.policy",
            "approvals.mode",
            "approvals.select",
            "models.list",
        ]),
        Arc::clone(&state),
    );
    wb.set_locale(tekes_agent_apphost::AgentLocale::ZhHans);
    wb.begin_new_thread_in_project("kernel-local", "/tmp/proj-zh", false);
    run.refresh_controls_blocking();

    let items = AgentRunContainer::build_toolbar_items(&wb);
    let LocalToolbarItem::Group(group) = &items[0] else {
        panic!("expected setup group");
    };
    let LocalToolbarItem::Menu(approval) = &group.items[1] else {
        panic!("expected approval menu");
    };
    assert_eq!(approval.title, "工作区写入");
    assert!(approval.icon.is_none());
    assert!(!approval.dropdown_indicator);
    assert!(approval.enabled);
    let pairs: Vec<(&str, &str)> = approval
        .entries
        .iter()
        .filter_map(|e| match e {
            MenuEntry::Item { value, label, .. } => Some((value.as_str(), label.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("workspace-write", "工作区写入"),
            ("read-only", "只读"),
            ("danger-full-access", "完全访问"),
            ("team-sandbox", "Team Sandbox"),
        ]
    );

    // Full Access confirmation still blocks in ZH when unconfirmed, succeeds when confirmed.
    let full_action = LocalToolbarAction {
        id: tekes_agent_apphost::RUN_TOOLBAR_APPROVAL_CMD,
        source: ContentActionSource::Pointer,
        payload: menu_selection_payload("danger-full-access"),
    };
    assert!(AgentRunContainer::handle_toolbar_action(&wb, &full_action));
    assert_eq!(
        run.selected_approval_value().as_deref(),
        Some("workspace-write")
    );

    wb.set_full_access_confirmation(|| true);
    assert!(AgentRunContainer::handle_toolbar_action(&wb, &full_action));
    assert_eq!(
        run.selected_approval_value().as_deref(),
        Some("danger-full-access")
    );
    let updated = AgentRunContainer::build_toolbar_items(&wb);
    let LocalToolbarItem::Group(updated_group) = &updated[0] else {
        panic!("expected setup group");
    };
    let LocalToolbarItem::Menu(updated_approval) = &updated_group.items[1] else {
        panic!("expected approval menu");
    };
    assert_eq!(updated_approval.title, "完全访问");
    assert!(updated_approval.icon.is_none());
    assert!(!updated_approval.dropdown_indicator);
    assert_eq!(
        updated_approval.tone,
        tekes_ui_app_host::LocalToolbarTone::Warning
    );
}

#[test]
fn p23a_duplicate_models_disambiguate_send_raw_ids_and_single_model_hides_default_effort() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let state = Arc::new(Mutex::new(MockState {
        inventory_items: vec![json!({
            "sessionId": "s-dup",
            "title": "Dup Test",
            "cwd": "/tmp/proj-dup",
            "status": "idle",
            "running": false,
            "blank": false,
            "updatedAt": 1_760_000_000_000_i64
        })],
        custom_models_groups: Some(vec![
            json!({
                "id": "provider-a",
                "name": "Alpha",
                "models": [{
                    "id": "shared-model",
                    "name": "shared-model",
                    "enabled": true,
                    "reasoning": { "efforts": [{ "id": "low" }, { "id": "high" }], "defaultEffort": "low" }
                }]
            }),
            json!({
                "id": "provider-b",
                "name": "Beta",
                "models": [{
                    "id": "shared-model",
                    "name": "shared-model",
                    "enabled": true,
                    "reasoning": { "efforts": [{ "id": "Default" }] }
                }]
            }),
        ]),
        ..Default::default()
    }));
    let (wb, run) = setup_binding(
        &rt,
        caps_for(&["models.list", "session.models", "session.selectModel"]),
        Arc::clone(&state),
    );
    wb.set_locale(tekes_agent_apphost::AgentLocale::ZhHans);
    run.select_session("s-dup");
    run.refresh_controls_blocking();

    let items = AgentRunContainer::build_toolbar_items(&wb);
    let LocalToolbarItem::Group(group) = &items[0] else {
        panic!("expected setup group");
    };
    let LocalToolbarItem::Menu(model_menu) = &group.items[2] else {
        panic!("expected model menu");
    };
    assert_eq!(
        model_menu.entries,
        vec![
            MenuEntry::submenu(
                "provider-group:0",
                "Alpha",
                vec![MenuEntry::Item {
                    value: serde_json::to_string(&["provider-a", "shared-model"]).unwrap(),
                    label: "shared-model".to_owned(),
                    checked: Some(true),
                    disabled: false,
                }],
            ),
            MenuEntry::submenu(
                "provider-group:1",
                "Beta",
                vec![MenuEntry::Item {
                    value: serde_json::to_string(&["provider-b", "shared-model"]).unwrap(),
                    label: "shared-model".to_owned(),
                    checked: Some(false),
                    disabled: false,
                }],
            ),
        ]
    );
    assert_eq!(model_menu.title, "shared-model · Alpha");
    let model_entries: Vec<(String, String)> = model_menu
        .entries
        .iter()
        .filter_map(|e| match e {
            MenuEntry::Submenu { entries, .. } => Some(entries),
            _ => None,
        })
        .flatten()
        .filter_map(|e| match e {
            MenuEntry::Item { value, label, .. } => Some((value.clone(), label.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(model_entries.len(), 2);
    assert_ne!(model_entries[0].0, model_entries[1].0);

    // Select provider-b's duplicate model using its stable encoded key.
    let pick_b = LocalToolbarAction {
        id: tekes_agent_apphost::RUN_TOOLBAR_MODEL_CMD,
        source: ContentActionSource::Pointer,
        payload: menu_selection_payload(&model_entries[1].0),
    };
    assert!(AgentRunContainer::handle_toolbar_action(&wb, &pick_b));

    let deadline = Instant::now() + Duration::from_secs(3);
    while state.lock().unwrap().select_model_calls.is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let sent = state
        .lock()
        .unwrap()
        .select_model_calls
        .last()
        .cloned()
        .expect("selectModel call");
    assert_eq!(sent["provider"], "provider-b");
    assert_eq!(sent["model"], "shared-model");

    // Sole "Default" effort on provider-b hides the Effort selector entirely.
    let after = AgentRunContainer::build_toolbar_items(&wb);
    let LocalToolbarItem::Group(after_group) = &after[0] else {
        panic!("expected setup group after selecting provider-b");
    };
    assert_eq!(after_group.items.len(), 3);
    assert_eq!(
        after_group.items[2].id(),
        tekes_agent_apphost::RUN_TOOLBAR_MODEL_CMD
    );
}

#[test]
fn p23a_single_model_works_and_running_session_locks_toolbar() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let state = Arc::new(Mutex::new(MockState {
        inventory_items: vec![json!({
            "sessionId": "s-run",
            "title": "Running Test",
            "cwd": "/tmp/proj-run",
            "status": "running",
            "running": true,
            "blank": false,
            "updatedAt": 1_760_000_000_000_i64
        })],
        history_by_session: BTreeMap::from([
            (
                "s-idle".to_owned(),
                vec![
                    json!({
                        "event": {
                            "seq": 0,
                            "time": 1_760_000_000_000_f64,
                            "type": "turn/start",
                            "data": { "turn": 1 }
                        }
                    }),
                    json!({
                        "event": {
                            "seq": 1,
                            "time": 1_760_000_001_000_f64,
                            "type": "turn/end",
                            "data": { "turn": 1 }
                        }
                    }),
                ],
            ),
            (
                "s-run".to_owned(),
                vec![json!({
                    "event": {
                        "seq": 0,
                        "time": 1_760_000_000_000_f64,
                        "type": "turn/start",
                        "data": { "turn": 1 }
                    }
                })],
            ),
        ]),
        custom_models_groups: Some(vec![json!({
            "id": "solo-provider",
            "name": "Solo",
            "models": [{
                "id": "solo-model",
                "name": "solo-model",
                "enabled": true
            }]
        })]),
        ..Default::default()
    }));
    let (wb, run) = setup_binding(
        &rt,
        caps_for(&[
            "models.list",
            "session.models",
            "session.selectModel",
            "approvals.policy",
            "approvals.mode",
            "approvals.select",
        ]),
        Arc::clone(&state),
    );
    wb.set_locale(tekes_agent_apphost::AgentLocale::ZhHans);
    run.select_session("s-run");
    assert!(wait_until(Duration::from_secs(2), || {
        run.run_snapshot()
            .run
            .as_ref()
            .is_some_and(|r| r.phase == tekes_agent_presentation::RunPhase::Running)
    }));
    run.refresh_controls_blocking();
    assert_eq!(
        run.run_snapshot().run.as_ref().map(|r| r.phase.clone()),
        Some(tekes_agent_presentation::RunPhase::Running)
    );

    let items = AgentRunContainer::build_toolbar_items(&wb);
    let LocalToolbarItem::Group(group) = &items[0] else {
        panic!("expected single setup group");
    };
    assert_eq!(group.items.len(), 3);
    let LocalToolbarItem::Menu(harness) = &group.items[0] else {
        panic!("expected harness menu");
    };
    assert!(harness.enabled);
    assert!(harness.read_only);
    assert!(!harness.dropdown_indicator);
    assert!(harness.icon.is_none());
    assert_eq!(harness.title, "Tekes");
    assert!(
        !harness
            .tooltip
            .as_deref()
            .is_some_and(|t| t.contains("Coding"))
    );
    assert_eq!(
        harness.entries,
        vec![
            MenuEntry::Item {
                value: "Tekes".to_owned(),
                label: "Tekes".to_owned(),
                checked: Some(true),
                disabled: false,
            },
            MenuEntry::Item {
                value: "Pi".to_owned(),
                label: "Pi".to_owned(),
                checked: Some(false),
                disabled: false,
            },
            MenuEntry::Item {
                value: "DSH".to_owned(),
                label: "DSH".to_owned(),
                checked: Some(false),
                disabled: false,
            },
        ]
    );

    let LocalToolbarItem::Menu(approval) = &group.items[1] else {
        panic!("expected approval menu");
    };
    assert!(!approval.enabled);
    assert!(!approval.dropdown_indicator);
    assert!(approval.icon.is_none());
    assert!(approval.entries.is_empty());

    let LocalToolbarItem::Menu(model_menu) = &group.items[2] else {
        panic!("expected single model menu");
    };
    assert_eq!(model_menu.title, "solo-model");
    assert!(!model_menu.enabled);
    assert!(!model_menu.dropdown_indicator);
    assert!(model_menu.icon.is_none());
    assert!(model_menu.entries.is_empty());

    // Attempting to change approval while running must be ignored.
    let attempt = LocalToolbarAction {
        id: tekes_agent_apphost::RUN_TOOLBAR_APPROVAL_CMD,
        source: ContentActionSource::Pointer,
        payload: menu_selection_payload("read-only"),
    };
    assert!(AgentRunContainer::handle_toolbar_action(&wb, &attempt));
    assert_eq!(
        run.selected_approval_value().as_deref(),
        Some("workspace-write")
    );
}

#[test]
fn p27_running_session_locks_model_and_effort_while_idle_session_keeps_them_interactive_and_text_only()
 {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let state = Arc::new(Mutex::new(MockState {
        describe_layers: vec![json!({
            "kind": "kernel",
            "id": "coding",
            "version": "1",
            "title": "Coding"
        })],
        inventory_items: vec![
            json!({
                "sessionId": "s-idle",
                "title": "Idle Session",
                "cwd": "/tmp/proj-p27",
                "status": "idle",
                "running": false,
                "blank": false,
                "updatedAt": 1_760_000_000_000_i64,
                "preset": {
                    "base": "general",
                    "layers": [{ "kind": "inline", "id": "coding", "version": "1", "identity": "Coding" }]
                }
            }),
            json!({
                "sessionId": "s-run",
                "title": "Running Session",
                "cwd": "/tmp/proj-p27",
                "status": "running",
                "running": true,
                "blank": false,
                "updatedAt": 1_760_000_000_001_i64,
                "preset": {
                    "base": "general",
                    "layers": [{ "kind": "inline", "id": "coding", "version": "1", "identity": "Coding" }]
                }
            }),
        ],
        history_by_session: BTreeMap::from([
            (
                "s-idle".to_owned(),
                vec![
                    json!({
                        "event": {
                            "seq": 0,
                            "time": 1_760_000_000_000_f64,
                            "type": "turn/start",
                            "data": { "turn": 1 }
                        }
                    }),
                    json!({
                        "event": {
                            "seq": 1,
                            "time": 1_760_000_001_000_f64,
                            "type": "turn/end",
                            "data": { "turn": 1 }
                        }
                    }),
                ],
            ),
            (
                "s-run".to_owned(),
                vec![json!({
                    "event": {
                        "seq": 0,
                        "time": 1_760_000_000_000_f64,
                        "type": "turn/start",
                        "data": { "turn": 1 }
                    }
                })],
            ),
        ]),
        ..Default::default()
    }));
    let (wb, run) = setup_binding(
        &rt,
        caps_for(&[
            "models.list",
            "session.models",
            "session.selectModel",
            "approvals.policy",
            "approvals.mode",
            "approvals.select",
            "session.presets.describe",
        ]),
        Arc::clone(&state),
    );
    wb.set_shows_session_preset_control(true);

    // 1. Draft: all 4 items interactive (Harness+Mode merged), text-only, Auto mode checked.
    wb.begin_new_thread_in_project("kernel-local", "/tmp/proj-p27", false);
    run.refresh_controls_blocking();
    let draft_items = AgentRunContainer::build_toolbar_items(&wb);
    assert_eq!(draft_items.len(), 1);
    let LocalToolbarItem::Group(draft_group) = &draft_items[0] else {
        panic!("expected single setup group");
    };
    assert!(draft_group.plain);
    assert_eq!(
        draft_group.overflow,
        tekes_ui_app_host::LocalToolbarGroupOverflow::Split
    );
    assert_eq!(
        draft_group.overflow_clusters,
        vec![vec![
            tekes_agent_apphost::RUN_TOOLBAR_MODEL_CMD,
            RUN_TOOLBAR_EFFORT_CMD
        ]]
    );
    assert_eq!(draft_group.items.len(), 4);
    assert!(
        !draft_group
            .items
            .iter()
            .any(|item| item.id() == RUN_TOOLBAR_SESSION_PRESET_CMD)
    );
    for item in &draft_group.items {
        let LocalToolbarItem::Menu(m) = item else {
            panic!("expected menu item in draft 4-item group, got {item:?}");
        };
        assert!(m.icon.is_none());
        assert!(!m.dropdown_indicator);
        assert!(m.enabled);
        assert!(!m.read_only);
        if m.id == tekes_agent_apphost::RUN_TOOLBAR_MODEL_CMD {
            let expected_key = serde_json::to_string(&["p1", "gpt-5"]).unwrap();
            assert!(m.entries.iter().any(|e| matches!(
                e,
                MenuEntry::Submenu {
                    value,
                    label,
                    disabled: false,
                    entries,
                } if value == "provider-group:0"
                    && label == "Primary"
                    && entries.iter().any(|leaf| matches!(
                        leaf,
                        MenuEntry::Item {
                            value: leaf_value,
                            label: leaf_label,
                            checked: Some(true),
                            disabled: false,
                        } if leaf_value == &expected_key && leaf_label == "gpt-5"
                    ))
            )));
        } else {
            assert!(m.entries.iter().any(|e| matches!(
                e,
                MenuEntry::Item {
                    checked: Some(true),
                    disabled: false,
                    ..
                }
            )));
        }
    }
    let LocalToolbarItem::Menu(draft_harness) = &draft_group.items[0] else {
        panic!("expected merged Harness menu");
    };
    assert_eq!(draft_harness.title, "Tekes · Auto");
    assert!(
        draft_harness
            .entries
            .iter()
            .any(|e| matches!(e, MenuEntry::Item { value, checked: Some(true), .. } if value == "preset:auto"))
    );

    // 2. Idle existing session: Harness+Mode opens read-only (enabled=true, read_only=true)
    //    with readable checked entries; Approval, Model & Effort remain interactive with checkmarks.
    run.open_initial_session("s-idle").unwrap();
    assert!(wait_until(Duration::from_secs(2), || {
        run.run_snapshot()
            .run
            .as_ref()
            .is_some_and(|r| r.phase == tekes_agent_presentation::RunPhase::Idle)
    }));
    run.refresh_controls_blocking();
    assert!(
        !run.approval_options().is_empty(),
        "idle session must have approval options loaded"
    );
    let idle_items = AgentRunContainer::build_toolbar_items(&wb);
    let LocalToolbarItem::Group(idle_group) = &idle_items[0] else {
        panic!("expected setup group");
    };
    assert_eq!(idle_group.items.len(), 4);
    for (idx, (expected_enabled, expected_read_only)) in [
        (0, (true, true)),
        (1, (true, false)),
        (2, (true, false)),
        (3, (true, false)),
    ] {
        let LocalToolbarItem::Menu(m) = &idle_group.items[idx] else {
            panic!("expected menu item at index {idx}");
        };
        assert!(m.icon.is_none());
        assert!(!m.dropdown_indicator);
        assert_eq!(
            m.enabled, expected_enabled,
            "unexpected enabled at index {idx}"
        );
        assert_eq!(
            m.read_only, expected_read_only,
            "unexpected read_only at index {idx}"
        );
        assert!(!m.entries.is_empty());
    }
    let expected_p27_coding_entries = vec![
        MenuEntry::Item {
            value: "Tekes".to_owned(),
            label: "Tekes".to_owned(),
            checked: Some(true),
            disabled: false,
        },
        MenuEntry::Item {
            value: "Pi".to_owned(),
            label: "Pi".to_owned(),
            checked: Some(false),
            disabled: false,
        },
        MenuEntry::Item {
            value: "DSH".to_owned(),
            label: "DSH".to_owned(),
            checked: Some(false),
            disabled: false,
        },
        MenuEntry::Separator,
        MenuEntry::Item {
            value: "preset:auto".to_owned(),
            label: "Auto".to_owned(),
            checked: Some(false),
            disabled: false,
        },
        MenuEntry::Item {
            value: "preset:id:general".to_owned(),
            label: "General".to_owned(),
            checked: Some(false),
            disabled: false,
        },
        MenuEntry::Item {
            value: "preset:id:coding".to_owned(),
            label: "Coding".to_owned(),
            checked: Some(true),
            disabled: false,
        },
        MenuEntry::Separator,
        MenuEntry::Item {
            value: "action:refresh_presets".to_owned(),
            label: "Refresh Presets".to_owned(),
            checked: None,
            disabled: false,
        },
    ];
    let LocalToolbarItem::Menu(idle_harness) = &idle_group.items[0] else {
        panic!("expected merged Harness menu on idle session");
    };
    assert_eq!(idle_harness.title, "Tekes");
    assert!(
        idle_harness
            .tooltip
            .as_deref()
            .is_some_and(|t| t.contains("Tekes · Coding"))
    );
    assert_eq!(idle_harness.entries, expected_p27_coding_entries);

    // 3. Running existing session: Harness+Mode stays inspectable read-only (enabled=true, read_only=true);
    //    Approval, Model & Effort are disabled with empty entries, and handle_toolbar_action ignores mutations.
    run.select_session("s-run");
    assert!(wait_until(Duration::from_secs(2), || {
        run.run_snapshot()
            .run
            .as_ref()
            .is_some_and(|r| r.phase == tekes_agent_presentation::RunPhase::Running)
    }));
    run.refresh_controls_blocking();
    let running_items = AgentRunContainer::build_toolbar_items(&wb);
    let LocalToolbarItem::Group(running_group) = &running_items[0] else {
        panic!("expected setup group");
    };
    assert_eq!(running_group.items.len(), 4);
    let LocalToolbarItem::Menu(running_harness) = &running_group.items[0] else {
        panic!("expected merged Harness menu on running session");
    };
    assert!(running_harness.icon.is_none());
    assert!(!running_harness.dropdown_indicator);
    assert!(running_harness.enabled);
    assert!(running_harness.read_only);
    assert_eq!(running_harness.title, "Tekes");
    assert!(
        running_harness
            .tooltip
            .as_deref()
            .is_some_and(|t| t.contains("Tekes · Coding"))
    );
    assert_eq!(running_harness.entries, expected_p27_coding_entries);
    for idx in 1..4 {
        let LocalToolbarItem::Menu(m) = &running_group.items[idx] else {
            panic!("expected menu item at index {idx}");
        };
        assert!(m.icon.is_none());
        assert!(!m.dropdown_indicator);
        assert!(!m.enabled);
        assert!(!m.read_only);
        assert!(m.entries.is_empty());
    }
    let before_harness = run.selected_harness();
    let before_model = run.selected_model();
    let before_effort = run.selected_effort();
    for (cmd, val) in [
        (RUN_TOOLBAR_HARNESS_CMD, "Pi"),
        (RUN_TOOLBAR_HARNESS_CMD, "preset:id:general"),
        (RUN_TOOLBAR_HARNESS_CMD, "preset:auto"),
        (RUN_TOOLBAR_SESSION_PRESET_CMD, "preset:id:general"),
        (tekes_agent_apphost::RUN_TOOLBAR_MODEL_CMD, "gpt-5-mini"),
        (RUN_TOOLBAR_EFFORT_CMD, "High"),
    ] {
        assert!(AgentRunContainer::handle_toolbar_action(
            &wb,
            &LocalToolbarAction {
                id: cmd,
                source: ContentActionSource::Pointer,
                payload: menu_selection_payload(val),
            }
        ));
    }
    assert_eq!(run.selected_harness(), before_harness);
    assert_eq!(run.selected_draft_session_preset_id(), None);
    assert_eq!(run.selected_model(), before_model);
    assert_eq!(run.selected_effort(), before_effort);
}

#[test]
fn merged_harness_mode_menu_covers_locale_auto_single_failed_pi_dsh_missing_and_routed() {
    let rt = tokio::runtime::Runtime::new().unwrap();

    let extract_harness = |wb: &SharedAgentWorkbench| {
        let items = AgentRunContainer::build_toolbar_items(wb);
        assert_eq!(items.len(), 1);
        let LocalToolbarItem::Group(group) = &items[0] else {
            panic!("expected setup group");
        };
        assert!(
            !group
                .items
                .iter()
                .any(|item| item.id() == RUN_TOOLBAR_SESSION_PRESET_CMD)
        );
        let LocalToolbarItem::Menu(harness) = &group.items[0] else {
            panic!("expected merged Harness menu");
        };
        assert_eq!(harness.id, RUN_TOOLBAR_HARNESS_CMD);
        assert!(harness.icon.is_none());
        assert!(!harness.dropdown_indicator);
        (group.items.len(), harness.clone())
    };

    // 1. Kernel multi-mode draft & missing-preset existing session in En and ZhHans.
    let kernel_state = Arc::new(Mutex::new(MockState {
        describe_layers: vec![json!({
            "kind": "kernel",
            "id": "coding",
            "version": "1",
            "title": "Coding"
        })],
        inventory_items: vec![json!({
            "sessionId": "s-no-preset",
            "title": "Legacy Session",
            "cwd": "/tmp/proj-26",
            "status": "idle",
            "running": false,
            "blank": false,
            "updatedAt": 1_760_000_000_000_i64
        })],
        ..Default::default()
    }));
    let (wb, run) = setup_binding(
        &rt,
        caps_for(&[
            "session.create",
            "session.prompt",
            "session.models",
            "models.list",
            "session.presets.describe",
        ]),
        Arc::clone(&kernel_state),
    );
    wb.set_host_session_preset_entries(vec![reviewer_host_entry()]);
    wb.begin_new_thread_in_project("kernel-local", "/tmp/proj-26", false);
    run.refresh_controls_blocking();

    // When shows_session_preset_control is false, direct/stale preset commands are blocked.
    for cmd in [RUN_TOOLBAR_HARNESS_CMD, RUN_TOOLBAR_SESSION_PRESET_CMD] {
        assert!(AgentRunContainer::handle_toolbar_action(
            &wb,
            &LocalToolbarAction {
                id: cmd,
                source: ContentActionSource::Pointer,
                payload: menu_selection_payload("preset:id:coding"),
            }
        ));
    }
    assert_eq!(run.selected_draft_session_preset_id(), None);

    wb.set_shows_session_preset_control(true);

    // En Auto draft never fabricates Coding.
    let (_, en_auto) = extract_harness(&wb);
    assert!(en_auto.enabled && !en_auto.read_only);
    assert_eq!(en_auto.title, "Tekes · Auto");
    assert_eq!(en_auto.tooltip.as_deref(), Some("Harness: Tekes · Auto"));

    // ZhHans Auto draft localizes Auto without fabricating Coding.
    wb.set_locale(tekes_agent_apphost::AgentLocale::ZhHans);
    let (_, zh_auto) = extract_harness(&wb);
    assert_eq!(zh_auto.title, "Tekes · 自动");
    assert_eq!(zh_auto.tooltip.as_deref(), Some("运行环境：Tekes · 自动"));
    assert!(zh_auto.entries.iter().any(|e| matches!(
        e,
        MenuEntry::Item {
            value,
            label,
            checked: Some(true),
            disabled: false,
        } if value == "preset:auto" && label == "自动"
    )));

    // Coding shows only harness name on trigger and `Harness · Coding` in tooltip in both locales.
    run.set_draft_session_preset(Some("coding"));
    let (_, zh_coding) = extract_harness(&wb);
    assert_eq!(zh_coding.title, "Tekes");
    assert_eq!(
        zh_coding.tooltip.as_deref(),
        Some("运行环境：Tekes · Coding")
    );
    wb.set_locale(tekes_agent_apphost::AgentLocale::En);
    let (_, en_coding) = extract_harness(&wb);
    assert_eq!(en_coding.title, "Tekes");
    assert_eq!(
        en_coding.tooltip.as_deref(),
        Some("Harness: Tekes · Coding")
    );

    // Non-default modes (General, host preset) show `Harness · <actual mode>`.
    run.set_draft_session_preset(Some("general"));
    assert_eq!(extract_harness(&wb).1.title, "Tekes · General");
    run.set_draft_session_preset(Some("host:reviewer"));
    assert_eq!(extract_harness(&wb).1.title, "Tekes · Read-Only Reviewer");

    // Routed draft in En & ZhHans never fabricates Coding and blocks stale preset commands.
    wb.set_draft_harness_hooks(|_, _| Some("Pi".to_owned()), |_, _, _| {}, |_, _| {});
    let (routed_en_len, routed_en) = extract_harness(&wb);
    assert_eq!(routed_en_len, 1);
    assert!(routed_en.enabled && !routed_en.read_only);
    assert_eq!(routed_en.title, "Pi · Use connection defaults");
    assert!(
        !routed_en
            .tooltip
            .as_deref()
            .is_some_and(|t| t.contains("Coding"))
    );
    assert!(
        !routed_en
            .entries
            .iter()
            .any(|e| matches!(e, MenuEntry::Item { value, .. } if value.starts_with("preset:")))
    );
    wb.set_locale(tekes_agent_apphost::AgentLocale::ZhHans);
    let (routed_zh_len, routed_zh) = extract_harness(&wb);
    assert_eq!(routed_zh_len, 1);
    assert_eq!(routed_zh.title, "Pi · 使用连接默认设置");
    assert!(
        !routed_zh
            .tooltip
            .as_deref()
            .is_some_and(|t| t.contains("Coding"))
    );
    for (cmd, val) in [
        (RUN_TOOLBAR_HARNESS_CMD, "preset:id:general"),
        (RUN_TOOLBAR_SESSION_PRESET_CMD, "preset:auto"),
    ] {
        assert!(AgentRunContainer::handle_toolbar_action(
            &wb,
            &LocalToolbarAction {
                id: cmd,
                source: ContentActionSource::Pointer,
                payload: menu_selection_payload(val),
            }
        ));
    }
    assert_eq!(
        run.selected_draft_session_preset_id().as_deref(),
        Some("host:reviewer")
    );
    wb.set_draft_harness_hooks(|_, _| None, |_, _, _| {}, |_, _| {});
    wb.set_locale(tekes_agent_apphost::AgentLocale::En);

    // Existing Kernel session with missing preset metadata shows the full read-only catalog
    // with only its actual Harness checked and never fabricates Coding or Auto.
    run.open_initial_session("s-no-preset").unwrap();
    let (_, missing_preset) = extract_harness(&wb);
    assert!(missing_preset.enabled && missing_preset.read_only);
    assert_eq!(missing_preset.title, "Tekes");
    assert_eq!(
        missing_preset.tooltip.as_deref(),
        Some("Harness: Tekes (locked for this thread)")
    );
    assert_eq!(
        missing_preset.entries,
        vec![
            MenuEntry::Item {
                value: "Tekes".to_owned(),
                label: "Tekes".to_owned(),
                checked: Some(true),
                disabled: false,
            },
            MenuEntry::Item {
                value: "Pi".to_owned(),
                label: "Pi".to_owned(),
                checked: Some(false),
                disabled: false,
            },
            MenuEntry::Item {
                value: "DSH".to_owned(),
                label: "DSH".to_owned(),
                checked: Some(false),
                disabled: false,
            },
            MenuEntry::Separator,
            MenuEntry::Item {
                value: "preset:auto".to_owned(),
                label: "Auto".to_owned(),
                checked: Some(false),
                disabled: false,
            },
            MenuEntry::Item {
                value: "preset:id:general".to_owned(),
                label: "General".to_owned(),
                checked: Some(false),
                disabled: false,
            },
            MenuEntry::Item {
                value: "preset:id:coding".to_owned(),
                label: "Coding".to_owned(),
                checked: Some(false),
                disabled: false,
            },
            MenuEntry::Item {
                value: "preset:id:host:reviewer".to_owned(),
                label: "Read-Only Reviewer".to_owned(),
                checked: Some(false),
                disabled: false,
            },
            MenuEntry::Separator,
            MenuEntry::Item {
                value: "action:refresh_presets".to_owned(),
                label: "Refresh Presets".to_owned(),
                checked: None,
                disabled: false,
            },
        ]
    );

    // 2. Single-mode catalog hides redundant mode entries and does not fabricate Coding.
    let single_state = Arc::new(Mutex::new(MockState::default()));
    let (wb_single, run_single) = setup_binding(
        &rt,
        caps_for(&["session.create", "session.presets.describe"]),
        single_state,
    );
    wb_single.set_shows_session_preset_control(true);
    wb_single.begin_new_thread_in_project("kernel-local", "/tmp/proj-26", false);
    run_single.refresh_controls_blocking();
    let (_, single_menu) = extract_harness(&wb_single);
    assert!(single_menu.enabled && !single_menu.read_only);
    assert_eq!(single_menu.title, "Tekes");
    assert_eq!(single_menu.tooltip.as_deref(), Some("Harness: Tekes"));
    assert_eq!(
        single_menu
            .entries
            .iter()
            .filter_map(|e| match e {
                MenuEntry::Item { value, .. } => Some(value.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        vec!["Tekes", "Pi", "DSH"]
    );

    // 3. Failed catalog exposes status + Refresh Presets inside merged Harness menu and recovers.
    let failed_state = Arc::new(Mutex::new(MockState {
        describe_layers: vec![json!({
            "kind": "kernel",
            "id": "coding",
            "version": "1",
            "title": "Coding"
        })],
        describe_error: Some(json!({ "code": "internal", "message": "catalog down" })),
        ..Default::default()
    }));
    let (wb_failed, run_failed) = setup_binding(
        &rt,
        caps_for(&["session.create", "session.presets.describe"]),
        Arc::clone(&failed_state),
    );
    wb_failed.set_shows_session_preset_control(true);
    wb_failed.begin_new_thread_in_project("kernel-local", "/tmp/proj-26", false);
    run_failed.refresh_controls_blocking();
    let (_, failed_menu) = extract_harness(&wb_failed);
    assert_eq!(failed_menu.title, "Tekes");
    assert!(
        !failed_menu
            .tooltip
            .as_deref()
            .is_some_and(|t| t.contains("Coding"))
    );
    assert!(failed_menu.entries.iter().any(|e| matches!(
        e,
        MenuEntry::Item {
            value,
            label,
            disabled: true,
            ..
        } if value == "preset:status" && label.contains("catalog down")
    )));
    assert!(failed_menu.entries.iter().any(|e| matches!(
        e,
        MenuEntry::Item {
            value,
            disabled: false,
            ..
        } if value == "action:refresh_presets"
    )));
    failed_state.lock().unwrap().describe_error = None;
    assert!(AgentRunContainer::handle_toolbar_action(
        &wb_failed,
        &LocalToolbarAction {
            id: RUN_TOOLBAR_HARNESS_CMD,
            source: ContentActionSource::Pointer,
            payload: menu_selection_payload("action:refresh_presets"),
        }
    ));
    assert!(wait_until(Duration::from_secs(3), || matches!(
        run_failed.session_preset_catalog_status(),
        SessionPresetCatalogStatus::Ready { .. }
    )));
    let (_, recovered_menu) = extract_harness(&wb_failed);
    assert_eq!(recovered_menu.title, "Tekes · Auto");
    assert!(
        recovered_menu
            .entries
            .iter()
            .any(|e| matches!(e, MenuEntry::Item { value, .. } if value == "preset:id:coding"))
    );

    // 4. Pi and DSH (no session.presets.describe) never fabricate Coding or Auto in draft or existing sessions.
    for (endpoint_id, expected_harness) in [("pi-local", "Pi"), ("dsh-local", "DSH")] {
        let ep_state = Arc::new(Mutex::new(MockState {
            inventory_items: vec![json!({
                "sessionId": "s-existing",
                "title": "Existing",
                "cwd": "/tmp/proj-26",
                "status": "idle",
                "running": false,
                "blank": false,
                "updatedAt": 1_760_000_000_000_i64
            })],
            ..Default::default()
        }));
        let wb_ep = SharedAgentWorkbench::new();
        let run_ep = endpoint_binding(
            &rt,
            endpoint_id,
            caps_for(&["session.create", "session.prompt"]),
            ep_state,
        );
        wb_ep.attach_run_binding(Arc::clone(&run_ep));
        wb_ep.set_shows_session_preset_control(true);
        wb_ep.begin_new_thread_in_project(endpoint_id, "/tmp/proj-26", false);
        run_ep.refresh_controls_blocking();

        let (_, draft_ep) = extract_harness(&wb_ep);
        assert!(draft_ep.enabled && !draft_ep.read_only);
        assert_eq!(draft_ep.title, expected_harness);
        assert_eq!(
            draft_ep.tooltip.as_deref(),
            Some(format!("Harness: {expected_harness}").as_str())
        );
        assert!(
            !draft_ep.entries.iter().any(
                |e| matches!(e, MenuEntry::Item { value, .. } if value.starts_with("preset:"))
            )
        );

        run_ep.open_initial_session("s-existing").unwrap();
        let (_, existing_ep) = extract_harness(&wb_ep);
        assert!(existing_ep.enabled && existing_ep.read_only);
        assert_eq!(existing_ep.title, expected_harness);
        assert_eq!(
            existing_ep.tooltip.as_deref(),
            Some(format!("Harness: {expected_harness} (locked for this thread)").as_str())
        );
        assert_eq!(
            existing_ep.entries,
            vec![
                MenuEntry::Item {
                    value: "Tekes".to_owned(),
                    label: "Tekes".to_owned(),
                    checked: Some(expected_harness == "Tekes"),
                    disabled: false,
                },
                MenuEntry::Item {
                    value: "Pi".to_owned(),
                    label: "Pi".to_owned(),
                    checked: Some(expected_harness == "Pi"),
                    disabled: false,
                },
                MenuEntry::Item {
                    value: "DSH".to_owned(),
                    label: "DSH".to_owned(),
                    checked: Some(expected_harness == "DSH"),
                    disabled: false,
                },
            ]
        );
    }
}

#[test]
fn models_menu_groups_by_provider_uses_host_labels_hides_internal_ids_and_handles_single_and_interleaved()
 {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let state = Arc::new(Mutex::new(MockState {
        inventory_items: vec![json!({
            "sessionId": "s-grouped",
            "title": "Grouped Models",
            "cwd": "/tmp/proj-models",
            "status": "idle",
            "running": false,
            "blank": false,
            "updatedAt": 1_760_000_000_000_i64
        })],
        custom_models_groups: Some(vec![
            json!({
                "id": "tekesas-ds-1",
                "name": "tekesas-ds-1",
                "models": [
                    { "id": "shared-model", "name": "shared-model", "enabled": true }
                ]
            }),
            json!({
                "id": "tekesas-g-2",
                "models": [
                    { "id": "gemini-2.5-pro", "name": "gemini-2.5-pro", "enabled": true }
                ]
            }),
            json!({
                "id": "tekesas-ds-1",
                "models": [
                    { "id": "deepseek-r1", "name": "deepseek-r1", "enabled": true }
                ]
            }),
            json!({
                "id": "provider-a",
                "name": "Alpha",
                "models": [
                    { "id": "shared-model", "name": "shared-model", "enabled": true }
                ]
            }),
            json!({
                "id": "tekesas-anon-3",
                "models": [
                    { "id": "anon-model", "name": "anon-model", "enabled": true }
                ]
            }),
        ]),
        ..Default::default()
    }));
    let (wb, run) = setup_binding(
        &rt,
        caps_for(&["models.list", "session.models", "session.selectModel"]),
        Arc::clone(&state),
    );
    run.select_session("s-grouped");
    run.refresh_controls_blocking();

    let extract_model_menu = |wb: &SharedAgentWorkbench| {
        let items = AgentRunContainer::build_toolbar_items(wb);
        let LocalToolbarItem::Group(group) = &items[0] else {
            panic!("expected setup group");
        };
        group
            .items
            .iter()
            .find_map(|item| match item {
                LocalToolbarItem::Menu(m) if m.id == tekes_agent_apphost::RUN_TOOLBAR_MODEL_CMD => {
                    Some(m.clone())
                }
                _ => None,
            })
            .expect("expected model menu")
    };

    fn submenu_labels(entries: &[MenuEntry]) -> Vec<&str> {
        entries
            .iter()
            .filter_map(|e| match e {
                MenuEntry::Submenu { label, .. } => Some(label.as_str()),
                _ => None,
            })
            .collect()
    }
    let checked_leaf_count = |entries: &[MenuEntry]| -> usize {
        entries
            .iter()
            .filter_map(|e| match e {
                MenuEntry::Submenu { entries, .. } => Some(entries),
                _ => None,
            })
            .flatten()
            .filter(|e| {
                matches!(
                    e,
                    MenuEntry::Item {
                        checked: Some(true),
                        ..
                    }
                )
            })
            .count()
    };

    // 1. Without host labels, internal `tekesas-...` IDs never leak and unnamed providers do not merge.
    let before = extract_model_menu(&wb);
    assert!(!before.title.contains("tekesas-"));
    assert!(
        !before
            .tooltip
            .as_deref()
            .is_some_and(|t| t.contains("tekesas-"))
    );
    assert!(before.entries.iter().all(|e| matches!(
        e,
        MenuEntry::Submenu {
            disabled: false,
            ..
        }
    )));
    assert_eq!(checked_leaf_count(&before.entries), 1);
    assert_eq!(
        before.entries,
        vec![
            MenuEntry::submenu(
                "provider-group:0",
                "Other 1",
                vec![
                    MenuEntry::Item {
                        value: serde_json::to_string(&["tekesas-ds-1", "shared-model"]).unwrap(),
                        label: "shared-model".to_owned(),
                        checked: Some(true),
                        disabled: false,
                    },
                    MenuEntry::Item {
                        value: serde_json::to_string(&["tekesas-ds-1", "deepseek-r1"]).unwrap(),
                        label: "deepseek-r1".to_owned(),
                        checked: Some(false),
                        disabled: false,
                    },
                ],
            ),
            MenuEntry::submenu(
                "provider-group:1",
                "Other 2",
                vec![MenuEntry::Item {
                    value: serde_json::to_string(&["tekesas-g-2", "gemini-2.5-pro"]).unwrap(),
                    label: "gemini-2.5-pro".to_owned(),
                    checked: Some(false),
                    disabled: false,
                }],
            ),
            MenuEntry::submenu(
                "provider-group:2",
                "Alpha",
                vec![MenuEntry::Item {
                    value: serde_json::to_string(&["provider-a", "shared-model"]).unwrap(),
                    label: "shared-model".to_owned(),
                    checked: Some(false),
                    disabled: false,
                }],
            ),
            MenuEntry::submenu(
                "provider-group:3",
                "Other 3",
                vec![MenuEntry::Item {
                    value: serde_json::to_string(&["tekesas-anon-3", "anon-model"]).unwrap(),
                    label: "anon-model".to_owned(),
                    checked: Some(false),
                    disabled: false,
                }],
            ),
        ]
    );

    // 2. Host-supplied readable names take precedence; empty values fall back to localized "Other",
    //    while explicit host labels equal to raw IDs are honored verbatim.
    let rev_before = run.ui_revision();
    let mut labels = BTreeMap::new();
    labels.insert("tekesas-ds-1".to_owned(), "DeepSeek".to_owned());
    labels.insert("tekesas-g-2".to_owned(), "Google".to_owned());
    labels.insert("provider-a".to_owned(), "Alpha Override".to_owned());
    labels.insert("tekesas-anon-3".to_owned(), "   ".to_owned());
    run.set_provider_labels(labels);
    assert!(run.ui_revision() > rev_before);

    let after_labels = extract_model_menu(&wb);
    assert_eq!(after_labels.title, "shared-model · DeepSeek");
    assert_eq!(
        after_labels.tooltip.as_deref(),
        Some("Model: DeepSeek · shared-model")
    );
    assert_eq!(
        submenu_labels(&after_labels.entries),
        vec!["DeepSeek", "Google", "Alpha Override", "Other"]
    );
    assert!(!after_labels.title.contains("tekesas-"));

    // Explicit host label matching raw ID is accepted (no product-prefix filtering).
    let mut same_as_id = BTreeMap::new();
    same_as_id.insert("tekesas-ds-1".to_owned(), "DeepSeek".to_owned());
    same_as_id.insert("tekesas-g-2".to_owned(), "Google".to_owned());
    same_as_id.insert("provider-a".to_owned(), "provider-a".to_owned());
    run.set_provider_labels(same_as_id);
    assert_eq!(
        submenu_labels(&extract_model_menu(&wb).entries),
        vec!["DeepSeek", "Google", "provider-a", "Other"]
    );

    // 3. Selecting a unique model sends raw provider+model IDs and keeps trigger compact.
    let r1_key = serde_json::to_string(&["tekesas-ds-1", "deepseek-r1"]).unwrap();
    assert!(AgentRunContainer::handle_toolbar_action(
        &wb,
        &LocalToolbarAction {
            id: tekes_agent_apphost::RUN_TOOLBAR_MODEL_CMD,
            source: ContentActionSource::Pointer,
            payload: menu_selection_payload(&r1_key),
        }
    ));
    assert!(wait_until(Duration::from_secs(3), || {
        state
            .lock()
            .unwrap()
            .select_model_calls
            .last()
            .is_some_and(|c| c["provider"] == "tekesas-ds-1" && c["model"] == "deepseek-r1")
            && run.selected_model() == "deepseek-r1"
    }));
    let after_pick = extract_model_menu(&wb);
    assert_eq!(after_pick.title, "deepseek-r1");
    assert_eq!(
        after_pick.tooltip.as_deref(),
        Some("Model: DeepSeek · deepseek-r1")
    );

    // 4. Unique-checkmark guarantee even when `selected_provider` is absent on duplicate model IDs.
    let no_provider_state = Arc::new(Mutex::new(MockState {
        custom_models_groups: Some(vec![
            json!({
                "id": "tekesas-cat-1",
                "name": "DeepSeek",
                "models": [{ "id": "shared-model", "name": "shared-model", "enabled": true }]
            }),
            json!({
                "id": "provider-b",
                "name": "Beta",
                "models": [{ "id": "shared-model", "name": "shared-model", "enabled": true }]
            }),
        ]),
        ..Default::default()
    }));
    let (wb_cat, run_cat) = setup_binding(&rt, caps_for(&["models.list"]), no_provider_state);
    run_cat.refresh_controls_blocking();
    let cat_menu = extract_model_menu(&wb_cat);
    assert_eq!(submenu_labels(&cat_menu.entries), vec!["DeepSeek", "Beta"]);
    assert_eq!(checked_leaf_count(&cat_menu.entries), 1);

    // 5. Single selectable model stays inside its provider submenu with existing enabled policy.
    let solo_state = Arc::new(Mutex::new(MockState {
        custom_models_groups: Some(vec![json!({
            "id": "tekesas-solo",
            "name": "Solo",
            "models": [{ "id": "solo-model", "name": "solo-model", "enabled": true }]
        })]),
        ..Default::default()
    }));
    let (wb_solo, run_solo) = setup_binding(&rt, caps_for(&["models.list"]), solo_state);
    run_solo.refresh_controls_blocking();
    let solo_menu = extract_model_menu(&wb_solo);
    assert!(solo_menu.enabled);
    assert_eq!(solo_menu.title, "solo-model");
    assert_eq!(
        solo_menu.tooltip.as_deref(),
        Some("Model: Solo · solo-model")
    );
    assert_eq!(
        solo_menu.entries,
        vec![MenuEntry::submenu(
            "provider-group:0",
            "Solo",
            vec![MenuEntry::Item {
                value: serde_json::to_string(&["tekesas-solo", "solo-model"]).unwrap(),
                label: "solo-model".to_owned(),
                checked: Some(true),
                disabled: false,
            }],
        )]
    );
}

#[test]
fn compact_toolbar_toggle_icons_tooltips_and_locked_harness_mode() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let state = Arc::new(Mutex::new(MockState {
        describe_layers: vec![json!({
            "kind": "kernel",
            "id": "coding",
            "version": "1",
            "title": "Coding"
        })],
        inventory_items: vec![json!({
            "sessionId": "s-locked-coding",
            "title": "Locked Coding",
            "cwd": "/tmp/proj-compact",
            "status": "idle",
            "running": false,
            "blank": false,
            "updatedAt": 1_760_000_000_000_i64,
            "preset": {
                "base": "general",
                "layers": [{ "kind": "inline", "id": "coding", "version": "1", "identity": "Coding" }]
            }
        })],
        custom_models_groups: Some(vec![json!({
            "id": "p-multi",
            "name": "Multi",
            "models": [{
                "id": "helium",
                "name": "helium",
                "enabled": true,
                "reasoning": {
                    "efforts": ["minimal", "low", "medium", "high", "xhigh", "max", "custom_z"],
                    "defaultEffort": "medium"
                }
            }]
        })]),
        approvals_policy: Some(json!({
            "threadLevel": [
                { "value": "workspace-write", "title": "Workspace Write" },
                { "value": "read-only", "title": "Read Only" },
                { "value": "danger-full-access", "title": "Full Access" }
            ]
        })),
        ..Default::default()
    }));
    let (wb, run) = setup_binding(
        &rt,
        caps_for(&[
            "models.list",
            "session.models",
            "session.selectModel",
            "approvals.policy",
            "approvals.mode",
            "approvals.select",
            "session.presets.describe",
        ]),
        Arc::clone(&state),
    );
    wb.set_shows_session_preset_control(true);
    wb.set_full_access_confirmation(|| true);
    wb.begin_new_thread_in_project("kernel-local", "/tmp/proj-compact", false);
    run.refresh_controls_blocking();

    let extract_menu = |wb: &SharedAgentWorkbench, id: u64| {
        let items = AgentRunContainer::build_toolbar_items(wb);
        let LocalToolbarItem::Group(group) = &items[0] else {
            panic!("expected setup group");
        };
        group
            .items
            .iter()
            .find_map(|item| match item {
                LocalToolbarItem::Menu(m) if m.id == id => Some(m.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing menu {id}"))
    };

    // Default is Full text mode; setting false again is idempotent.
    assert!(!run.compact_toolbar());
    let rev0 = run.ui_revision();
    run.set_compact_toolbar(false);
    assert_eq!(run.ui_revision(), rev0);
    assert!(extract_menu(&wb, RUN_TOOLBAR_HARNESS_CMD).icon.is_none());
    assert!(
        extract_menu(&wb, tekes_agent_apphost::RUN_TOOLBAR_APPROVAL_CMD)
            .icon
            .is_none()
    );
    assert!(
        extract_menu(&wb, tekes_agent_apphost::RUN_TOOLBAR_MODEL_CMD)
            .icon
            .is_none()
    );
    assert!(extract_menu(&wb, RUN_TOOLBAR_EFFORT_CMD).icon.is_none());

    // Switching to Compact bumps revision once and repeated calls are idempotent.
    run.set_compact_toolbar(true);
    let rev1 = run.ui_revision();
    assert!(rev1 > rev0);
    run.set_compact_toolbar(true);
    assert_eq!(run.ui_revision(), rev1);

    // Compact mode: Harness, Approval, Effort are icon-only with valid Glyph::CORE icons & tooltips;
    // Model ALWAYS stays text with no icon.
    let harness_c = extract_menu(&wb, RUN_TOOLBAR_HARNESS_CMD);
    assert_eq!(harness_c.title, "");
    assert!(!harness_c.dropdown_indicator);
    assert_eq!(harness_c.icon.as_deref(), Some("tekes-app-server"));
    assert!(tekes_ui_icons::Glyph::named("tekes-app-server").is_some());
    assert!(
        harness_c
            .tooltip
            .as_deref()
            .is_some_and(|t| t.contains("Tekes"))
    );

    let model_c = extract_menu(&wb, tekes_agent_apphost::RUN_TOOLBAR_MODEL_CMD);
    assert!(model_c.icon.is_none());
    assert_eq!(model_c.title, "helium");

    // Verify distinct Harness icons.
    for (idx, expected_icon) in [
        (0, "tekes-app-server"),
        (1, "tekes-shell"),
        (2, "tekes-router"),
    ] {
        run.set_harness(idx);
        let icon = extract_menu(&wb, RUN_TOOLBAR_HARNESS_CMD)
            .icon
            .expect("harness icon in compact mode");
        assert_eq!(icon, expected_icon);
        assert!(tekes_ui_icons::Glyph::named(&icon).is_some());
    }
    run.set_harness(0);

    // Verify distinct Approval icons and Warning tone for Full Access.
    for (mode, expected_icon, expected_tone) in [
        (
            "workspace-write",
            "tekes-folder-edit",
            tekes_ui_app_host::LocalToolbarTone::Secondary,
        ),
        (
            "read-only",
            "tekes-access-read",
            tekes_ui_app_host::LocalToolbarTone::Secondary,
        ),
        (
            "danger-full-access",
            "tekes-access-full",
            tekes_ui_app_host::LocalToolbarTone::Warning,
        ),
    ] {
        wb.request_approval_mode(mode);
        let approval_c = extract_menu(&wb, tekes_agent_apphost::RUN_TOOLBAR_APPROVAL_CMD);
        assert_eq!(approval_c.title, "");
        assert!(!approval_c.dropdown_indicator);
        assert_eq!(approval_c.icon.as_deref(), Some(expected_icon));
        assert_eq!(approval_c.tone, expected_tone);
        assert!(tekes_ui_icons::Glyph::named(expected_icon).is_some());
        assert!(
            approval_c
                .tooltip
                .as_deref()
                .is_some_and(|t| t.starts_with("Approval: "))
        );
    }

    // Verify distinct Effort icons for known and custom tiers.
    let mut seen_effort_icons = std::collections::BTreeSet::new();
    for (wire, expected_icon, expected_label) in [
        ("minimal", "tekes-flash", "Minimal"),
        ("low", "tekes-think", "Low"),
        ("medium", "tekes-context-usage", "Medium"),
        ("high", "tekes-brain", "High"),
        ("xhigh", "tekes-memory", "Extra High"),
        ("max", "tekes-flash-fill", "Max"),
        ("custom_z", "tekes-advanced-params", "custom_z"),
    ] {
        assert!(run.select_effort_value(wire));
        let eff_c = extract_menu(&wb, RUN_TOOLBAR_EFFORT_CMD);
        assert_eq!(eff_c.title, "");
        assert!(!eff_c.dropdown_indicator);
        assert_eq!(eff_c.icon.as_deref(), Some(expected_icon));
        assert!(tekes_ui_icons::Glyph::named(expected_icon).is_some());
        assert!(seen_effort_icons.insert(expected_icon));
        assert!(
            eff_c
                .tooltip
                .as_deref()
                .is_some_and(|t| t.contains(expected_label))
        );
    }

    // Locked existing session keeps readable tooltip (including locked harness & mode) and read_only=true.
    run.select_session("s-locked-coding");
    assert!(wait_until(Duration::from_secs(2), || {
        run.current_scope()
            .is_some_and(|s| s.session_id == "s-locked-coding")
    }));
    run.refresh_controls_blocking();
    let locked_h = extract_menu(&wb, RUN_TOOLBAR_HARNESS_CMD);
    assert_eq!(locked_h.title, "");
    assert_eq!(locked_h.icon.as_deref(), Some("tekes-app-server"));
    assert!(locked_h.enabled);
    assert!(locked_h.read_only);
    assert!(
        locked_h
            .tooltip
            .as_deref()
            .is_some_and(|t| t.contains("Tekes") && t.contains("Coding") && t.contains("locked"))
    );

    // Chinese locale keeps tooltips localized in Compact mode.
    wb.set_locale(tekes_agent_apphost::AgentLocale::ZhHans);
    let locked_zh = extract_menu(&wb, RUN_TOOLBAR_HARNESS_CMD);
    assert!(
        locked_zh
            .tooltip
            .as_deref()
            .is_some_and(|t| t.contains("运行环境：Tekes · Coding") && t.contains("已锁定"))
    );

    // Switching back to Full restores text labels and removes icons.
    run.set_compact_toolbar(false);
    wb.set_locale(tekes_agent_apphost::AgentLocale::En);
    let restored_h = extract_menu(&wb, RUN_TOOLBAR_HARNESS_CMD);
    assert!(restored_h.icon.is_none());
    assert_eq!(restored_h.title, "Tekes");
    assert!(
        extract_menu(&wb, tekes_agent_apphost::RUN_TOOLBAR_MODEL_CMD)
            .icon
            .is_none()
    );
}

#[test]
fn effort_presets_preserve_wire_values_handle_model_switches_unknown_and_unsupported() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let state = Arc::new(Mutex::new(MockState {
        inventory_items: vec![json!({
            "sessionId": "s-effort",
            "title": "Effort Session",
            "cwd": "/tmp/proj-effort",
            "status": "idle",
            "running": false,
            "blank": false,
            "updatedAt": 1_760_000_000_000_i64
        })],
        custom_models_groups: Some(vec![
            json!({
                "id": "google",
                "name": "Google",
                "models": [{
                    "id": "gemini-helium",
                    "name": "gemini-helium",
                    "enabled": true,
                    "reasoning": {
                        "efforts": ["minimal", "low", "medium", "high", "xhigh"],
                        "defaultEffort": "medium"
                    }
                }]
            }),
            json!({
                "id": "deepseek",
                "name": "DeepSeek",
                "models": [
                    {
                        "id": "deepseek-v4-pro",
                        "name": "deepseek-v4-pro",
                        "enabled": true,
                        "reasoning": {
                            "efforts": ["low", "high", "max"],
                            "defaultEffort": "high"
                        }
                    },
                    {
                        "id": "deepseek-chat",
                        "name": "deepseek-chat",
                        "enabled": true
                    }
                ]
            }),
            json!({
                "id": "anthropic",
                "name": "Anthropic",
                "models": [{
                    "id": "claude-adaptive",
                    "name": "claude-adaptive",
                    "enabled": true,
                    "reasoning": {
                        "efforts": ["low", "medium", "high", "xhigh", "max"]
                    }
                }]
            }),
            json!({
                "id": "custom",
                "name": "Custom",
                "models": [{
                    "id": "custom-model",
                    "name": "custom-model",
                    "enabled": true,
                    "reasoning": {
                        "efforts": ["low", "turbo_v2"],
                        "defaultEffort": "low"
                    }
                }]
            }),
        ]),
        session_models_map: BTreeMap::from([(
            "s-effort".to_owned(),
            (
                "google".to_owned(),
                "gemini-helium".to_owned(),
                Some("medium".to_owned()),
            ),
        )]),
        ..Default::default()
    }));
    let (wb, run) = setup_binding(
        &rt,
        caps_for(&["models.list", "session.models", "session.selectModel"]),
        Arc::clone(&state),
    );
    run.select_session("s-effort");
    assert!(wait_until(Duration::from_secs(2), || {
        run.current_scope()
            .is_some_and(|s| s.session_id == "s-effort")
    }));
    run.refresh_controls_blocking();

    let effort_menu = |wb: &SharedAgentWorkbench| {
        let items = AgentRunContainer::build_toolbar_items(wb);
        let LocalToolbarItem::Group(group) = &items[0] else {
            panic!("expected setup group");
        };
        group.items.iter().find_map(|item| match item {
            LocalToolbarItem::Menu(m) if m.id == RUN_TOOLBAR_EFFORT_CMD => Some(m.clone()),
            _ => None,
        })
    };

    // 1. Google Gemini Helium exposes exact 5-tier wire values.
    let g_state = run.effort_toolbar_state().unwrap();
    assert_eq!(
        g_state.scale,
        tekes_agent_ui_bindings::EffortScalePreset::MinimalLowMediumHighXHigh
    );
    let g_values: Vec<String> = effort_menu(&wb)
        .unwrap()
        .entries
        .into_iter()
        .filter_map(|e| match e {
            MenuEntry::Item { value, .. } => Some(value),
            _ => None,
        })
        .collect();
    assert_eq!(g_values, vec!["minimal", "low", "medium", "high", "xhigh"]);

    // 2. Selecting "xhigh" sends exact wire value.
    assert!(AgentRunContainer::handle_toolbar_action(
        &wb,
        &LocalToolbarAction {
            id: RUN_TOOLBAR_EFFORT_CMD,
            source: ContentActionSource::Pointer,
            payload: menu_selection_payload("xhigh"),
        }
    ));
    assert!(wait_until(Duration::from_secs(2), || {
        state
            .lock()
            .unwrap()
            .select_model_calls
            .last()
            .is_some_and(|c| c["reasoningEffort"] == "xhigh")
    }));

    // 3. Switching to DeepSeek V4 drops unsupported "xhigh" and uses declared default "high" without fabricating "medium".
    let ds_key = serde_json::to_string(&["deepseek", "deepseek-v4-pro"]).unwrap();
    assert!(run.select_model_option_key(&ds_key));
    assert!(wait_until(Duration::from_secs(2), || {
        run.selected_model() == "deepseek-v4-pro"
            && run.effort_toolbar_state().is_some_and(|s| {
                s.scale == tekes_agent_ui_bindings::EffortScalePreset::LowHighMax
                    && s.active_value == "high"
            })
    }));
    let ds_values: Vec<String> = effort_menu(&wb)
        .unwrap()
        .entries
        .into_iter()
        .filter_map(|e| match e {
            MenuEntry::Item { value, .. } => Some(value),
            _ => None,
        })
        .collect();
    assert_eq!(ds_values, vec!["low", "high", "max"]);

    // 4. Switching to non-reasoning `deepseek-chat` hides Effort menu and omits `reasoningEffort`.
    let chat_key = serde_json::to_string(&["deepseek", "deepseek-chat"]).unwrap();
    assert!(run.select_model_option_key(&chat_key));
    assert!(wait_until(Duration::from_secs(2), || {
        run.selected_model() == "deepseek-chat"
            && state
                .lock()
                .unwrap()
                .select_model_calls
                .last()
                .is_some_and(|c| {
                    c["model"] == "deepseek-chat" && c.get("reasoningEffort").is_none()
                })
    }));
    assert!(effort_menu(&wb).is_none());

    // 5. Switching to Anthropic adaptive model without defaultEffort preserves "Default" without inventing a tier.
    let ant_key = serde_json::to_string(&["anthropic", "claude-adaptive"]).unwrap();
    assert!(run.select_model_option_key(&ant_key));
    assert!(wait_until(Duration::from_secs(2), || {
        run.selected_model() == "claude-adaptive"
            && run.effort_toolbar_state().is_some_and(|s| {
                !s.active_in_catalog
                    && s.active_preset == tekes_agent_ui_bindings::EffortLevelPreset::Default
            })
    }));

    // 6. Custom unknown wire effort is preserved verbatim.
    let custom_key = serde_json::to_string(&["custom", "custom-model"]).unwrap();
    assert!(run.select_model_option_key(&custom_key));
    assert!(wait_until(Duration::from_secs(2), || {
        run.selected_model() == "custom-model"
    }));
    assert!(run.select_effort_value("turbo_v2"));
    assert!(wait_until(Duration::from_secs(2), || {
        state
            .lock()
            .unwrap()
            .select_model_calls
            .last()
            .is_some_and(|c| c["model"] == "custom-model" && c["reasoningEffort"] == "turbo_v2")
    }));
    let c_state = run.effort_toolbar_state().unwrap();
    assert_eq!(c_state.active_value, "turbo_v2");
    assert_eq!(c_state.active_label, "turbo_v2");
    assert_eq!(
        c_state.active_preset,
        tekes_agent_ui_bindings::EffortLevelPreset::Custom
    );
}

#[test]
fn focus_toolbar_context_usage_progress_ring_live_refresh_and_session_isolation() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (ctrl_tx, ctrl_rx) = tokio::sync::mpsc::unbounded_channel();
    let state = Arc::new(Mutex::new(MockState {
        inventory_items: vec![
            json!({
                "sessionId": "s-ctx-a",
                "title": "Ctx A",
                "cwd": "/tmp/proj-ctx",
                "status": "idle",
                "running": false,
                "blank": false,
                "updatedAt": 1_760_000_000_000_i64
            }),
            json!({
                "sessionId": "s-ctx-b",
                "title": "Ctx B",
                "cwd": "/tmp/proj-ctx",
                "status": "idle",
                "running": false,
                "blank": false,
                "updatedAt": 1_760_000_000_000_i64
            }),
        ],
        initial_control_projections: vec![
            json!({
                "sessionId": "s-ctx-a",
                "projections": {
                    "asOfSeq": 5,
                    "values": {
                        "contextUsage": {
                            "usedTokens": 64_000,
                            "contextWindow": 256_000,
                            "basis": "reported"
                        }
                    }
                }
            }),
            json!({
                "sessionId": "s-ctx-b",
                "projections": {
                    "asOfSeq": 2,
                    "values": {
                        "tokenUsage": {
                            "uncachedInputTokens": 200_000,
                            "cacheReadTokens": 0,
                            "cacheWriteTokens": 0,
                            "outputTokens": 50_000
                        }
                    }
                }
            }),
        ],
        control_rx: Some(ctrl_rx),
        ..Default::default()
    }));
    let (wb, run) = setup_binding(
        &rt,
        caps_for(&["models.list", "session.models"]),
        Arc::clone(&state),
    );
    let find_ring = |wb: &SharedAgentWorkbench| {
        let items = AgentRunContainer::build_toolbar_items(wb);
        let LocalToolbarItem::Group(group) = &items[0] else {
            return None;
        };
        group
            .items
            .iter()
            .find(|item| item.id() == tekes_agent_apphost::RUN_TOOLBAR_CONTEXT_RING_CMD)
            .cloned()
    };

    // 1. Session A shows 64k / 256k = 25% ring in Full and Compact modes.
    run.select_session("s-ctx-a");
    assert!(wait_until(Duration::from_secs(2), || {
        find_ring(&wb).is_some()
    }));
    assert_eq!(
        find_ring(&wb),
        Some(LocalToolbarItem::progress_ring(
            tekes_agent_apphost::RUN_TOOLBAR_CONTEXT_RING_CMD,
            0.25,
            "Context: 25% (64k / 256k tokens)",
        ))
    );
    run.set_compact_toolbar(true);
    wb.set_locale(tekes_agent_apphost::AgentLocale::ZhHans);
    assert_eq!(
        find_ring(&wb),
        Some(LocalToolbarItem::progress_ring(
            tekes_agent_apphost::RUN_TOOLBAR_CONTEXT_RING_CMD,
            0.25,
            "上下文：25%（64k / 256k tokens）",
        ))
    );
    wb.set_locale(tekes_agent_apphost::AgentLocale::En);

    // 2. Live projection update refreshes the ring in real time.
    ctrl_tx
        .send(json!({
            "type": "projection",
            "generation": "g1",
            "state": {
                "sessionId": "s-ctx-a",
                "projections": {
                    "asOfSeq": 6,
                    "values": {
                        "contextUsage": {
                            "usedTokens": 128_000,
                            "contextWindow": 256_000,
                            "basis": "estimated"
                        }
                    }
                }
            }
        }))
        .unwrap();
    assert!(wait_until(Duration::from_secs(2), || {
        find_ring(&wb)
            == Some(LocalToolbarItem::progress_ring(
                tekes_agent_apphost::RUN_TOOLBAR_CONTEXT_RING_CMD,
                0.5,
                "Context: ~50% (128k / 256k tokens, estimated)",
            ))
    }));

    // 3. Switching to Session B (cumulative `tokenUsage` only) hides the ring with zero carryover.
    run.select_session("s-ctx-b");
    assert!(wait_until(Duration::from_secs(2), || {
        run.current_scope()
            .is_some_and(|s| s.session_id == "s-ctx-b")
    }));
    assert!(find_ring(&wb).is_none());

    // 4. Switching to a new thread draft hides the ring immediately.
    run.select_session("s-ctx-a");
    assert!(wait_until(Duration::from_secs(2), || {
        find_ring(&wb).is_some()
    }));
    wb.begin_new_thread_in_project("kernel-local", "/tmp/proj-ctx", false);
    assert!(find_ring(&wb).is_none());

    // 5. Explicit null/unknown projection clears the ring without resurrecting stale values.
    run.select_session("s-ctx-a");
    assert!(wait_until(Duration::from_secs(2), || {
        find_ring(&wb).is_some()
    }));
    ctrl_tx
        .send(json!({
            "type": "projection",
            "generation": "g1",
            "state": {
                "sessionId": "s-ctx-a",
                "projections": {
                    "asOfSeq": 7,
                    "values": {
                        "contextUsage": null
                    }
                }
            }
        }))
        .unwrap();
    assert!(wait_until(Duration::from_secs(2), || {
        find_ring(&wb).is_none()
    }));
}

#[test]
fn new_thread_draft_loads_endpoint_models_list_preserves_choice_and_isolates_sessions() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct DraftCatalogState {
        models_list_calls: AtomicUsize,
        models_list_response: Value,
        session_models_response: Value,
        create_calls: Mutex<Vec<Value>>,
        select_model_calls: Mutex<Vec<Value>>,
        next_created: AtomicUsize,
    }

    struct DraftCatalogConnector {
        endpoint_id: String,
        cwd: String,
        caps: EndpointCapabilities,
        state: Arc<DraftCatalogState>,
        inventory_items: Vec<Value>,
    }

    struct DraftCatalogEndpoint {
        endpoint_id: String,
        host: HostDescription,
        caps: EndpointCapabilities,
        state: Arc<DraftCatalogState>,
        inventory_items: Vec<Value>,
    }

    #[async_trait]
    impl EndpointConnector for DraftCatalogConnector {
        async fn connect(&self) -> AgentResult<Arc<dyn SessionEndpoint>> {
            Ok(Arc::new(DraftCatalogEndpoint {
                endpoint_id: self.endpoint_id.clone(),
                host: mock_host(&self.cwd),
                caps: self.caps.clone(),
                state: Arc::clone(&self.state),
                inventory_items: self.inventory_items.clone(),
            }))
        }
    }

    #[async_trait]
    impl SessionEndpoint for DraftCatalogEndpoint {
        fn identity(&self) -> &str {
            &self.endpoint_id
        }

        fn host(&self) -> &HostDescription {
            &self.host
        }

        fn capabilities(&self) -> EndpointCapabilities {
            self.caps.clone()
        }

        async fn follow(&self, target: StreamTarget) -> AgentResult<FrameStream> {
            match target {
                StreamTarget::SessionInventory => {
                    let items = self.inventory_items.clone();
                    Ok(Box::pin(
                        stream::once(async move {
                            Ok(json!({
                                "type": "baseline",
                                "generation": "g1",
                                "snapshot": { "items": items }
                            }))
                        })
                        .chain(stream::pending()),
                    ))
                }
                StreamTarget::SessionControl => Ok(Box::pin(
                    stream::once(async {
                        Ok(json!({
                            "type": "baseline",
                            "generation": "g1",
                            "snapshot": { "queues": [], "jobs": [], "projections": [] }
                        }))
                    })
                    .chain(stream::pending()),
                )),
                StreamTarget::Actionables => Ok(Box::pin(
                    stream::once(async { Ok(json!({ "type": "reset", "generation": "g1" })) })
                        .chain(stream::pending()),
                )),
                StreamTarget::SessionJournal { address, .. } => {
                    let sid = address.session_id;
                    let entries = if sid == "s-done" {
                        vec![
                            json!({
                                "event": {
                                    "seq": 0,
                                    "time": 1_760_000_000_000_f64,
                                    "type": "turn/start",
                                    "data": { "turn": 1 }
                                }
                            }),
                            json!({
                                "event": {
                                    "seq": 1,
                                    "time": 1_760_000_001_000_f64,
                                    "type": "turn/end",
                                    "data": { "turn": 1 }
                                }
                            }),
                        ]
                    } else {
                        Vec::new()
                    };
                    let through = if entries.is_empty() { -1 } else { 1 };
                    Ok(Box::pin(
                        stream::once(async move {
                            Ok(json!({
                                "type": "snapshot",
                                "snapshot": {
                                    "sessionId": sid,
                                    "generation": "g1",
                                    "throughSequence": through,
                                    "windowLimit": 50,
                                    "entries": entries,
                                    "hasMoreBefore": false
                                }
                            }))
                        })
                        .chain(stream::pending()),
                    ))
                }
                _ => Err(unsupported("unsupported stream")),
            }
        }

        async fn history_page(&self, _: HistoryRequest) -> AgentResult<HistoryPage> {
            Err(unsupported("unsupported"))
        }

        async fn respond(&self, _: &str, _: i64, _: Value) -> AgentResult<()> {
            Ok(())
        }

        async fn call(&self, method: &str, payload: Value, _: &str) -> AgentResult<Value> {
            match method {
                "models.list" => {
                    self.state.models_list_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(self.state.models_list_response.clone())
                }
                "session.models" => Ok(self.state.session_models_response.clone()),
                "session.selectModel" => {
                    self.state
                        .select_model_calls
                        .lock()
                        .unwrap()
                        .push(payload.clone());
                    Ok(json!({
                        "selected": {
                            "provider": payload["provider"],
                            "model": payload["model"]
                        }
                    }))
                }
                "session.presets.describe" => Ok(json!({
                    "format": 1,
                    "renderVersion": 1,
                    "bases": [
                        { "id": "general", "identity": "General identity", "rules": "General rules" },
                        { "id": "blank" }
                    ],
                    "kernelLayers": [{
                        "kind": "kernel",
                        "id": "coding",
                        "version": "1",
                        "title": "Coding"
                    }],
                    "limits": {
                        "maxLayers": 8,
                        "maxIdBytes": 64,
                        "maxVersionBytes": 32,
                        "maxIdentityBytes": 4096,
                        "maxDutyBytes": 4096,
                        "maxTextBytes": 16384,
                        "maxTools": 32,
                        "maxMcpServers": 16,
                        "maxMcpToolsPerServer": 64,
                        "maxSkills": 32
                    },
                    "invalidReasons": ["unknown-tool", "unknown-model"],
                    "selectableTools": ["read", "write"]
                })),
                "session.create" => {
                    self.state.create_calls.lock().unwrap().push(payload);
                    let n = self.state.next_created.fetch_add(1, Ordering::SeqCst) + 1;
                    Ok(json!({ "sessionId": format!("s-created-{n}") }))
                }
                "session.prompt" => Ok(json!({ "accepted": true })),
                _ => Ok(json!({})),
            }
        }

        async fn close(&self) {}
    }

    fn spawn_ep(
        rt: &tokio::runtime::Runtime,
        endpoint_id: &str,
        caps: EndpointCapabilities,
        state: Arc<DraftCatalogState>,
        inventory_items: Vec<Value>,
    ) -> (SharedAgentWorkbench, Arc<RunWorkbenchBinding>) {
        let handle = rt.handle().clone();
        let conn: Arc<dyn EndpointConnector> = Arc::new(DraftCatalogConnector {
            endpoint_id: endpoint_id.to_owned(),
            cwd: "/tmp/proj-draft".to_owned(),
            caps,
            state,
            inventory_items,
        });
        let session_rt = {
            let _g = handle.enter();
            Arc::new(SessionRuntime::spawn(endpoint_id, conn))
        };
        rt.block_on(session_rt.wait_ready(Duration::from_secs(3)))
            .unwrap();
        let ctrl = {
            let _g = handle.enter();
            Arc::new(RunController::new(Arc::clone(&session_rt)).unwrap())
        };
        let run = {
            let _g = handle.enter();
            RunWorkbenchBinding::new(endpoint_id, session_rt, ctrl, handle, Arc::new(NoopWake))
        };
        let wb = SharedAgentWorkbench::new();
        wb.attach_run_binding(Arc::clone(&run));
        (wb, run)
    }

    fn find_model_item(wb: &SharedAgentWorkbench) -> Option<LocalToolbarItem> {
        let items = AgentRunContainer::build_toolbar_items(wb);
        let LocalToolbarItem::Group(group) = &items[0] else {
            return None;
        };
        group
            .items
            .iter()
            .find(|item| {
                item.id() == tekes_agent_apphost::RUN_TOOLBAR_MODEL_CMD
                    || item.id() == tekes_agent_apphost::RUN_TOOLBAR_MODEL_STATUS_CMD
            })
            .cloned()
    }

    let rt = tokio::runtime::Runtime::new().unwrap();
    let state_a = Arc::new(DraftCatalogState {
        models_list_calls: AtomicUsize::new(0),
        models_list_response: json!({
            "current": { "provider": "openai-local", "model": "gpt-5" },
            "groups": [{
                "id": "openai-local",
                "name": "OpenAI Local",
                "models": [
                    { "id": "gpt-5", "name": "gpt-5", "enabled": true },
                    { "id": "Luna", "name": "Luna", "enabled": true }
                ]
            }]
        }),
        session_models_response: json!({
            "current": { "provider": "session-only-p", "model": "session-only-model" },
            "groups": [{
                "id": "session-only-p",
                "name": "Session Only",
                "models": [
                    { "id": "session-only-model", "name": "session-only-model", "enabled": true }
                ]
            }]
        }),
        create_calls: Mutex::new(Vec::new()),
        select_model_calls: Mutex::new(Vec::new()),
        next_created: AtomicUsize::new(0),
    });
    let (wb_a, run_a) = spawn_ep(
        &rt,
        "kernel-a",
        caps_for(&[
            "models.list",
            "session.models",
            "session.selectModel",
            "session.create",
            "session.prompt",
            "session.presets.describe",
        ]),
        Arc::clone(&state_a),
        vec![
            json!({
                "sessionId": "s-empty",
                "title": "Empty",
                "cwd": "/tmp/proj-draft",
                "status": "idle",
                "running": false,
                "blank": true,
                "updatedAt": 1_760_000_000_000_i64
            }),
            json!({
                "sessionId": "s-done",
                "title": "Done",
                "cwd": "/tmp/proj-draft",
                "status": "idle",
                "running": false,
                "blank": false,
                "updatedAt": 1_760_000_000_001_i64
            }),
        ],
    );
    wb_a.set_shows_session_preset_control(true);

    // 1. Existing session uses `session.models` only; `models.list` has not been fetched yet.
    run_a.open_initial_session("s-empty").unwrap();
    run_a.refresh_controls_blocking();
    assert_eq!(state_a.models_list_calls.load(Ordering::SeqCst), 0);
    assert_eq!(run_a.selected_model(), "session-only-model");

    // 2. Entering New thread automatically fetches endpoint `models.list` without manual refresh,
    //    populating the provider submenu with `gpt-5` checked and never copying `s-empty`'s catalog.
    wb_a.begin_new_thread_in_project("kernel-a", "/tmp/proj-draft", false);
    let gpt5_key = serde_json::to_string(&["openai-local", "gpt-5"]).unwrap();
    let luna_key = serde_json::to_string(&["openai-local", "Luna"]).unwrap();
    assert!(wait_until(Duration::from_secs(2), || {
        let opts = run_a.model_options();
        opts.len() == 2
            && opts[0].model_id == "gpt-5"
            && opts[0].selected
            && opts[1].model_id == "Luna"
    }));
    assert_eq!(state_a.models_list_calls.load(Ordering::SeqCst), 1);
    let Some(LocalToolbarItem::Menu(draft_menu)) = find_model_item(&wb_a) else {
        panic!("expected interactive model menu on new thread draft");
    };
    assert_eq!(draft_menu.title, "gpt-5");
    assert_eq!(
        draft_menu.entries,
        vec![MenuEntry::submenu(
            "provider-group:0",
            "OpenAI Local",
            vec![
                MenuEntry::Item {
                    value: gpt5_key.clone(),
                    label: "gpt-5".to_owned(),
                    checked: Some(true),
                    disabled: false,
                },
                MenuEntry::Item {
                    value: luna_key.clone(),
                    label: "Luna".to_owned(),
                    checked: Some(false),
                    disabled: false,
                },
            ],
        )]
    );

    // 3. Draft model (`Luna`) and preset (`coding`) are preserved across completed session switch
    //    and return to draft, without mutating existing sessions or refetching `models.list`.
    assert!(run_a.select_model_option_key(&luna_key));
    run_a.set_draft_session_preset(Some("coding"));
    assert_eq!(run_a.selected_model(), "Luna");
    assert_eq!(
        run_a.selected_draft_session_preset_id().as_deref(),
        Some("coding")
    );
    assert!(state_a.select_model_calls.lock().unwrap().is_empty());

    run_a.select_session("s-done");
    assert!(wait_until(Duration::from_secs(2), || {
        run_a
            .current_scope()
            .is_some_and(|s| s.session_id == "s-done")
    }));
    run_a.refresh_controls_blocking();
    assert_eq!(run_a.selected_model(), "session-only-model");

    wb_a.begin_new_thread_in_project("kernel-a", "/tmp/proj-draft", false);
    assert_eq!(state_a.models_list_calls.load(Ordering::SeqCst), 1);
    assert_eq!(run_a.selected_model(), "Luna");
    assert_eq!(
        run_a.selected_draft_session_preset_id().as_deref(),
        Some("coding")
    );
    let Some(LocalToolbarItem::Menu(returned_menu)) = find_model_item(&wb_a) else {
        panic!("expected model menu after returning to draft");
    };
    assert_eq!(returned_menu.title, "Luna");
    assert_eq!(
        returned_menu.entries,
        vec![MenuEntry::submenu(
            "provider-group:0",
            "OpenAI Local",
            vec![
                MenuEntry::Item {
                    value: gpt5_key,
                    label: "gpt-5".to_owned(),
                    checked: Some(false),
                    disabled: false,
                },
                MenuEntry::Item {
                    value: luna_key,
                    label: "Luna".to_owned(),
                    checked: Some(true),
                    disabled: false,
                },
            ],
        )]
    );

    // 4. Submitting the draft sends `openai-local` / `Luna` only to the newly created session.
    let dest = run_a.current_destination().unwrap();
    let mut draft = run_a.draft_snapshot();
    draft.text = "hello from draft".to_owned();
    run_a.apply_draft_snapshot(&dest, draft);
    run_a.submit_destination(&dest);
    assert!(wait_until(Duration::from_secs(2), || {
        state_a
            .select_model_calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| c["sessionId"] == "s-created-1")
    }));
    let calls = state_a.select_model_calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["sessionId"], "s-created-1");
    assert_eq!(calls[0]["provider"], "openai-local");
    assert_eq!(calls[0]["model"], "Luna");

    // 5. Wrong-endpoint draft request is ignored; separate endpoint returning empty `models.list`
    //    honestly renders "No models" without fabricating models or borrowing `kernel-a`'s catalog.
    run_a.begin_new_thread_draft(DraftProjectTarget {
        endpoint_id: "kernel-b".into(),
        workspace_id: "ws-b".into(),
        cwd: "/tmp/proj-draft".into(),
        label: "proj-draft".into(),
        is_remote: false,
    });
    assert_eq!(state_a.models_list_calls.load(Ordering::SeqCst), 1);

    let state_b = Arc::new(DraftCatalogState {
        models_list_calls: AtomicUsize::new(0),
        models_list_response: json!({ "groups": [] }),
        session_models_response: json!({ "groups": [] }),
        create_calls: Mutex::new(Vec::new()),
        select_model_calls: Mutex::new(Vec::new()),
        next_created: AtomicUsize::new(0),
    });
    let (wb_b, run_b) = spawn_ep(
        &rt,
        "kernel-b",
        caps_for(&["models.list"]),
        Arc::clone(&state_b),
        Vec::new(),
    );
    wb_b.begin_new_thread_in_project("kernel-b", "/tmp/proj-draft", false);
    assert!(wait_until(Duration::from_secs(2), || {
        state_b.models_list_calls.load(Ordering::SeqCst) == 1
    }));
    std::thread::sleep(Duration::from_millis(50));
    assert!(run_b.model_options().is_empty());
    match find_model_item(&wb_b) {
        Some(LocalToolbarItem::Button(status)) => {
            assert_eq!(status.id, tekes_agent_apphost::RUN_TOOLBAR_MODEL_STATUS_CMD);
            assert!(!status.enabled);
            assert_eq!(status.title, "No models");
        }
        other => panic!("expected No models status button for empty catalog, got {other:?}"),
    }
    wb_a.begin_new_thread_in_project("kernel-a", "/tmp/proj-draft", false);
    assert_eq!(run_a.model_options().len(), 2);
    assert_eq!(state_a.models_list_calls.load(Ordering::SeqCst), 1);
}
