//! Integration tests for Batch 6 (#26):
//! 1. Structured session preset catalog (`session.presets.describe`), identityProfile sugar vs structured `preset`,
//!    and `SessionPresetDefaults` vs `user_chose_model_controls` precedence.
//! 2. Unavailable, Failed, Stale catalog states, disappeared preset recovery notice, and `preset-invalid` refusal.
//! 3. Read-only locked session preset resolution for existing sessions & draft/toolbar isolation.
//! 4. `session.selectModel` success reconciliation, backend rejection rollback, error display, and target isolation.
//! 5. Legacy 4-item toolbar preserved when `shows_session_preset_control` is disabled.

use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tekes_agent_apphost::{
    AgentRunContainer, RUN_TOOLBAR_EFFORT_CMD, RUN_TOOLBAR_SESSION_PRESET_CMD,
    RUN_TOOLBAR_SETUP_GROUP_ID, SharedAgentWorkbench,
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

    let extract_preset_item = |wb: &SharedAgentWorkbench| {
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
        match group.items.last() {
            Some(LocalToolbarItem::Menu(m)) => {
                assert_eq!(m.id, RUN_TOOLBAR_SESSION_PRESET_CMD);
                assert!(m.icon.is_none());
                assert!(!m.dropdown_indicator);
                m.clone()
            }
            other => panic!("expected preset menu at end of setup group, got {other:?}"),
        }
    };

    run.open_initial_session("s-coding").unwrap();
    let m1 = extract_preset_item(&wb);
    assert_eq!(m1.title, "Coding");
    assert!(!m1.enabled);
    assert!(m1.entries.is_empty());

    // Toolbar edits on an existing session must not alter draft selection.
    assert!(AgentRunContainer::handle_toolbar_action(
        &wb,
        &LocalToolbarAction {
            id: RUN_TOOLBAR_SESSION_PRESET_CMD,
            source: ContentActionSource::Pointer,
            payload: menu_selection_payload("preset:id:host:reviewer"),
        }
    ));
    assert_eq!(run.selected_draft_session_preset_id(), None);

    run.open_initial_session("s-reviewer").unwrap();
    assert_eq!(extract_preset_item(&wb).title, "Read-Only Reviewer");

    run.open_initial_session("s-inline").unwrap();
    assert_eq!(extract_preset_item(&wb).title, "Security Auditor");

    // Returning to a new-thread draft must not inherit the locked session preset.
    run.begin_new_thread_draft(DraftProjectTarget {
        endpoint_id: "kernel-local".to_owned(),
        workspace_id: "ws-1".to_owned(),
        cwd: "/tmp/proj-26".to_owned(),
        label: "proj-26".to_owned(),
        is_remote: false,
    });
    let draft_menu = extract_preset_item(&wb);
    assert_eq!(draft_menu.title, "Auto");
    assert!(draft_menu.entries.iter().any(|e| matches!(
        e,
        MenuEntry::Item {
            disabled: false,
            ..
        }
    )));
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
    let (wb, run) = setup_binding(
        &rt,
        caps_for(&["models.list", "session.presets.describe"]),
        Arc::new(Mutex::new(MockState::default())),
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
        assert_eq!(
            group.items.last().unwrap().id(),
            RUN_TOOLBAR_SESSION_PRESET_CMD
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
    assert!(menu.icon.is_none());
    assert!(!menu.dropdown_indicator);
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
        (RUN_TOOLBAR_SESSION_PRESET_CMD, "preset:auto".to_owned()),
    ] {
        let stale = LocalToolbarAction {
            id,
            source: ContentActionSource::Programmatic,
            payload: menu_selection_payload(&value),
        };
        assert!(AgentRunContainer::handle_toolbar_action(&wb, &stale));
    }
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
    let model_entries: Vec<(String, String)> = model_menu
        .entries
        .iter()
        .filter_map(|e| match e {
            MenuEntry::Item { value, label, .. } => Some((value.clone(), label.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(model_entries.len(), 2);
    assert_eq!(model_entries[0].1, "shared-model · provider-a");
    assert_eq!(model_entries[1].1, "shared-model · provider-b");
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
    assert!(!harness.enabled);
    assert!(!harness.dropdown_indicator);
    assert!(harness.icon.is_none());
    assert!(harness.entries.is_empty());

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

    // 1. Draft: all 5 items interactive, text-only (no icon, no dropdown indicator), Auto preset checked.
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
    assert_eq!(draft_group.items.len(), 5);
    for item in &draft_group.items {
        let LocalToolbarItem::Menu(m) = item else {
            panic!("expected menu item in draft 5-item group, got {item:?}");
        };
        assert!(m.icon.is_none());
        assert!(!m.dropdown_indicator);
        assert!(m.enabled);
        assert!(m.entries.iter().any(|e| matches!(
            e,
            MenuEntry::Item {
                checked: Some(true),
                disabled: false,
                ..
            }
        )));
    }

    // 2. Idle existing session: wait until journal resolves to Idle and approvals load;
    //    Harness & Mode locked (.enabled(false), empty entries);
    //    Approval, Model & Effort remain interactive with checkmarks.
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
    assert_eq!(idle_group.items.len(), 5);
    for (idx, expected_enabled) in [(0, false), (1, true), (2, true), (3, true), (4, false)] {
        let LocalToolbarItem::Menu(m) = &idle_group.items[idx] else {
            panic!("expected menu item at index {idx}");
        };
        assert!(m.icon.is_none());
        assert!(!m.dropdown_indicator);
        assert_eq!(
            m.enabled, expected_enabled,
            "unexpected enabled at index {idx}"
        );
        if expected_enabled {
            assert!(!m.entries.is_empty());
        } else {
            assert!(m.entries.is_empty());
        }
    }

    // 3. Running existing session: all 5 items locked (.enabled(false), empty entries),
    //    and handle_toolbar_action ignores mutations.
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
    assert_eq!(running_group.items.len(), 5);
    for item in &running_group.items {
        let LocalToolbarItem::Menu(m) = item else {
            panic!("expected menu item");
        };
        assert!(m.icon.is_none());
        assert!(!m.dropdown_indicator);
        assert!(!m.enabled);
        assert!(m.entries.is_empty());
    }
    let before_model = run.selected_model();
    let before_effort = run.selected_effort();
    for (cmd, val) in [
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
    assert_eq!(run.selected_model(), before_model);
    assert_eq!(run.selected_effort(), before_effort);
}
