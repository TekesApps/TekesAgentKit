//! Integration tests for Batch 5 (#25) AgentKit hooks:
//! 1. `SharedAgentWorkbench::replace_active_run_binding` cleanly swaps endpoints & unregisters prior endpoint from Sidebar.
//! 2. `TranscriptSurface::set_default_expand_thinking` & `SharedAgentWorkbench::set_expand_thinking_default` control default reasoning disclosure expansion.
//! 3. `WorkspaceChangesSurface::set_diff_context_lines` & `SharedAgentWorkbench::set_diff_context_lines` trim/expand unified diff context lines.
//! 4. `RunWorkbenchBinding` disambiguates duplicate model IDs across multiple providers and selects exact `(provider, model)`.

use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;
use tekes_agent_apphost::{AgentRunContainer, SharedAgentWorkbench, WorkspaceChangesContainer};
use tekes_agent_components_ui::{
    CHANGES_DIFF_RICH_ID, ChangeRowModel, ChangesViewModel, ResponsiveWidthMode, TranscriptSurface,
    WorkspaceChangesSurface,
};
use tekes_agent_contract::{
    EndpointCapabilities, EndpointConnector, FrameStream, HistoryPage, HistoryRequest,
    HostDescription, Result as AgentResult, SessionAddress, SessionEndpoint, StreamTarget,
    unsupported,
};
use tekes_agent_presentation::RunController;
use tekes_agent_session::SessionRuntime;
use tekes_agent_ui_bindings::{
    DeterministicWorkspaceEndpoint, RunWorkbenchBinding, SidebarWorkbenchBinding, UiWakeNotifier,
    WorkspaceBinding,
};
use tekes_ui_app_host::{AppWindow, OthersOptions, PresentationOptions};
use tekes_ui_controls::composition::{ContentHost, RichContent};
use tekes_ui_render::Renderer;
use tekes_ui_tokens::Theme;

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
            "session.selectModel"
        ],
        "cwd": cwd,
        "home": cwd,
        "attachedSessions": 0,
        "canOpenPath": false
    }))
    .unwrap()
}

fn mock_capabilities(methods: &[&str]) -> EndpointCapabilities {
    let mut caps = EndpointCapabilities::default();
    for m in methods {
        caps.methods.insert((*m).to_owned());
    }
    caps
}

struct SettingsMockConnector {
    endpoint_id: String,
    cwd: String,
    session_id: String,
    entries: Vec<Value>,
    selected_models: Arc<Mutex<Vec<(String, String)>>>,
}

#[async_trait]
impl EndpointConnector for SettingsMockConnector {
    async fn connect(&self) -> AgentResult<Arc<dyn SessionEndpoint>> {
        Ok(Arc::new(SettingsMockEndpoint {
            endpoint_id: self.endpoint_id.clone(),
            host: mock_host(&self.cwd),
            caps: mock_capabilities(&[
                "session.prompt",
                "models.list",
                "session.models",
                "session.selectModel",
            ]),
            cwd: self.cwd.clone(),
            session_id: self.session_id.clone(),
            entries: self.entries.clone(),
            selected_models: Arc::clone(&self.selected_models),
        }))
    }
}

struct SettingsMockEndpoint {
    endpoint_id: String,
    host: HostDescription,
    caps: EndpointCapabilities,
    cwd: String,
    session_id: String,
    entries: Vec<Value>,
    selected_models: Arc<Mutex<Vec<(String, String)>>>,
}

#[async_trait]
impl SessionEndpoint for SettingsMockEndpoint {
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
                let sid = self.session_id.clone();
                let cwd = self.cwd.clone();
                Ok(Box::pin(
                    stream::once(async move {
                        Ok(json!({
                            "type": "baseline",
                            "generation": "g1",
                            "snapshot": {
                                "items": [{
                                    "sessionId": sid,
                                    "title": format!("Session {sid}"),
                                    "cwd": cwd,
                                    "status": "idle",
                                    "running": false,
                                    "blank": false,
                                    "updatedAt": 1_760_000_000_000_i64
                                }]
                            }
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
                let through = self
                    .entries
                    .last()
                    .and_then(|e| e.pointer("/event/seq"))
                    .and_then(Value::as_i64)
                    .unwrap_or(-1);
                let frame = json!({
                    "type": "snapshot",
                    "snapshot": {
                        "sessionId": address.session_id,
                        "generation": "g1",
                        "historyRevision": "rev-1",
                        "throughSequence": through,
                        "windowLimit": 200,
                        "entries": self.entries,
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
            "session.models" | "models.list" => Ok(json!({
                "selected": { "provider": "provider-a", "model": "gpt-5", "reasoningEffort": "high" },
                "providers": [
                    {
                        "id": "provider-a",
                        "name": "Provider A",
                        "models": [
                            { "id": "gpt-5", "name": "gpt-5", "reasoning": { "efforts": ["low", "medium", "high"], "defaultEffort": "medium" } }
                        ]
                    },
                    {
                        "id": "provider-b",
                        "name": "Provider B",
                        "models": [
                            { "id": "gpt-5", "name": "gpt-5" }
                        ]
                    }
                ]
            })),
            "session.selectModel" => {
                let p = payload["provider"].as_str().unwrap_or("").to_owned();
                let m = payload["model"].as_str().unwrap_or("").to_owned();
                if p == "provider-b" {
                    assert!(payload.get("reasoningEffort").is_none());
                }
                self.selected_models.lock().unwrap().push((p, m));
                Ok(json!({ "ok": true }))
            }
            _ => Ok(json!({ "ok": true })),
        }
    }

    async fn close(&self) {}
}

#[test]
fn replace_active_run_binding_swaps_endpoint_and_unregisters_previous() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let handle = rt.handle().clone();
    let wake: Arc<dyn UiWakeNotifier> = Arc::new(NoopWake);

    let wb = SharedAgentWorkbench::new();
    let sidebar = {
        let _g = handle.enter();
        SidebarWorkbenchBinding::new(handle.clone(), Arc::clone(&wake), None)
    };
    wb.attach_sidebar_binding(Arc::clone(&sidebar));

    let make_run = |ep_id: &str, sid: &str| {
        let conn: Arc<dyn EndpointConnector> = Arc::new(SettingsMockConnector {
            endpoint_id: ep_id.to_owned(),
            cwd: "/tmp/proj-a".to_owned(),
            session_id: sid.to_owned(),
            entries: Vec::new(),
            selected_models: Arc::new(Mutex::new(Vec::new())),
        });
        let session_rt = {
            let _g = handle.enter();
            Arc::new(SessionRuntime::spawn(ep_id, conn))
        };
        rt.block_on(session_rt.wait_ready(Duration::from_secs(3)))
            .unwrap();
        let ctrl = {
            let _g = handle.enter();
            Arc::new(RunController::new(Arc::clone(&session_rt)).unwrap())
        };
        let run = {
            let _g = handle.enter();
            RunWorkbenchBinding::new(ep_id, session_rt, ctrl, handle.clone(), Arc::clone(&wake))
        };
        run.open_initial_session(sid).unwrap();
        run
    };

    let run1 = make_run("ep-one", "sess-1");
    wb.attach_run_binding(Arc::clone(&run1));
    assert_eq!(sidebar.endpoint_count(), 1);
    assert_eq!(
        wb.active_session(),
        Some(SessionAddress {
            endpoint_id: "ep-one".to_owned(),
            session_id: "sess-1".to_owned(),
        })
    );

    let run2 = make_run("ep-two", "sess-2");
    wb.replace_active_run_binding(Some("ep-one"), Arc::clone(&run2));
    assert_eq!(sidebar.endpoint_count(), 1);
    assert_eq!(wb.run_bindings().len(), 1);
    assert_eq!(
        wb.run_binding().map(|r| r.endpoint_id()),
        Some("ep-two".to_owned())
    );
    assert_eq!(
        wb.active_session(),
        Some(SessionAddress {
            endpoint_id: "ep-two".to_owned(),
            session_id: "sess-2".to_owned(),
        })
    );

    wb.attach_run_binding(run1);
    wb.activate_project("ep-one", "/tmp/optional-project", false)
        .unwrap();
    wb.register_open_project("ep-two", "/tmp/old-default", false);
    assert_eq!(sidebar.endpoint_count(), 2);
    wb.replace_all_run_bindings(run2.clone());
    assert_eq!(sidebar.endpoint_count(), 1);
    assert!(wb.run_binding_for("ep-one").is_none());
    assert_eq!(wb.run_binding().unwrap().endpoint_id(), "ep-two");
    assert!(wb.active_project().is_none());
    assert!(wb.active_workspace_id().is_none());
    assert!(
        wb.known_projects()
            .iter()
            .all(|p| p.endpoint_id == "ep-two")
    );
    assert!(sidebar.registered_workspaces("ep-one").is_empty());
    assert_eq!(sidebar.registered_workspaces("ep-two").len(), 1);
    let project = wb
        .activate_project("ep-two", "/tmp/old-default", false)
        .unwrap();
    wb.replace_all_run_bindings(run2);
    assert_eq!(wb.active_project(), Some(project));
}

#[test]
fn duplicate_model_ids_across_providers_select_exact_provider_and_model() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let handle = rt.handle().clone();
    let wake: Arc<dyn UiWakeNotifier> = Arc::new(NoopWake);
    let calls = Arc::new(Mutex::new(Vec::new()));

    let conn: Arc<dyn EndpointConnector> = Arc::new(SettingsMockConnector {
        endpoint_id: "ep-models".to_owned(),
        cwd: "/tmp/proj-models".to_owned(),
        session_id: "sess-m".to_owned(),
        entries: Vec::new(),
        selected_models: Arc::clone(&calls),
    });
    let session_rt = {
        let _g = handle.enter();
        Arc::new(SessionRuntime::spawn("ep-models", conn))
    };
    rt.block_on(session_rt.wait_ready(Duration::from_secs(3)))
        .unwrap();
    let ctrl = {
        let _g = handle.enter();
        Arc::new(RunController::new(Arc::clone(&session_rt)).unwrap())
    };
    let run = {
        let _g = handle.enter();
        RunWorkbenchBinding::new(
            "ep-models",
            session_rt,
            ctrl,
            handle.clone(),
            Arc::clone(&wake),
        )
    };
    run.set_draft_model_default(Some("provider-b".into()), "gpt-5".into());
    run.refresh_controls_blocking();
    assert_eq!(run.selected_provider().as_deref(), Some("provider-b"));
    assert_eq!(run.selected_effort(), "Default");
    assert!(
        calls.lock().unwrap().is_empty(),
        "draft initialization changed a live session"
    );
    assert!(run.select_provider_and_model(Some("provider-a"), "gpt-5"));
    run.refresh_controls_blocking();
    assert_eq!(run.selected_provider().as_deref(), Some("provider-a"));
    assert_eq!(run.selected_effort(), "High");
    run.open_initial_session("sess-m").unwrap();
    run.refresh_controls_blocking();

    let models = run.available_models();
    assert_eq!(
        models,
        vec![
            "gpt-5 · provider-a".to_owned(),
            "gpt-5 · provider-b".to_owned()
        ]
    );
    assert_eq!(run.selected_provider().as_deref(), Some("provider-a"));
    assert_eq!(run.selected_model(), "gpt-5 · provider-a");

    assert!(run.select_provider_and_model(Some("provider-b"), "gpt-5"));
    assert_eq!(run.selected_provider().as_deref(), Some("provider-b"));
    assert_eq!(run.selected_model(), "gpt-5 · provider-b");

    rt.block_on(async {
        tokio::time::sleep(Duration::from_millis(80)).await;
    });
    let recorded = calls.lock().unwrap().clone();
    assert!(
        recorded
            .iter()
            .any(|(p, m)| p == "provider-b" && m == "gpt-5"),
        "expected session.selectModel for provider-b/gpt-5, got {recorded:?}"
    );
}

#[test]
fn host_poll_and_expand_thinking_and_diff_context_take_effect_live() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let handle = rt.handle().clone();
    let wake: Arc<dyn UiWakeNotifier> = Arc::new(NoopWake);

    let entries = vec![
        json!({
            "event": { "type": "turn/start", "seq": 0, "time": 1_760_000_000_000_i64, "data": { "turn": 1 } }
        }),
        json!({
            "event": { "type": "user/message", "seq": 1, "time": 1_760_000_000_001_i64, "data": { "turn": 1, "text": "Analyze" } }
        }),
        json!({
            "event": {
                "type": "assistant/message",
                "seq": 2,
                "time": 1_760_000_000_002_i64,
                "data": {
                    "turn": 1,
                    "step": 1,
                    "message": {
                        "id": "m1",
                        "content": [
                            { "type": "reasoning", "text": "Step-by-step reasoning detail" },
                            { "type": "text", "text": "Done." }
                        ]
                    }
                }
            }
        }),
        json!({
            "event": { "type": "turn/end", "seq": 3, "time": 1_760_000_000_003_i64, "data": { "turn": 1, "reason": "completed" } }
        }),
    ];

    let conn: Arc<dyn EndpointConnector> = Arc::new(SettingsMockConnector {
        endpoint_id: "ep-prefs".to_owned(),
        cwd: "/tmp/proj-prefs".to_owned(),
        session_id: "sess-prefs".to_owned(),
        entries,
        selected_models: Arc::new(Mutex::new(Vec::new())),
    });
    let session_rt = {
        let _g = handle.enter();
        Arc::new(SessionRuntime::spawn("ep-prefs", conn))
    };
    rt.block_on(session_rt.wait_ready(Duration::from_secs(3)))
        .unwrap();
    let ctrl = {
        let _g = handle.enter();
        Arc::new(RunController::new(Arc::clone(&session_rt)).unwrap())
    };
    let run = {
        let _g = handle.enter();
        RunWorkbenchBinding::new(
            "ep-prefs",
            session_rt,
            ctrl,
            handle.clone(),
            Arc::clone(&wake),
        )
    };
    run.open_initial_session("sess-prefs").unwrap();

    // 1. Direct TranscriptSurface verification for default_expand_thinking.
    let mut tx_surface = TranscriptSurface::new();
    let mut tx_host = ContentHost::new(TranscriptSurface::build_content()).unwrap();
    let run_snap = run.run_snapshot();
    tx_surface.sync(&mut tx_host, &run_snap, &[], ResponsiveWidthMode::Expanded);
    let turn_key = tx_surface.mounted_turn_keys().first().cloned().unwrap();
    assert!(!tx_surface.is_turn_activity_expanded(&turn_key));

    tx_surface.set_default_expand_thinking(true);
    tx_surface.sync(&mut tx_host, &run_snap, &[], ResponsiveWidthMode::Expanded);
    assert!(tx_surface.is_turn_activity_expanded(&turn_key));

    // 2. Direct WorkspaceChangesSurface verification for diff_context_lines.
    let mut ch_surface = WorkspaceChangesSurface::new();
    let mut ch_host = ContentHost::new(WorkspaceChangesSurface::build_content()).unwrap();
    let model = ChangesViewModel {
        workspace_id: "ws-prefs".to_owned(),
        branch: "main".to_owned(),
        git_revision: "abc123".to_owned(),
        mode_index: 0,
        files: vec![ChangeRowModel {
            path: "src/lib.rs".to_owned(),
            label: "src/lib.rs (+1 -1)".to_owned(),
        }],
        selected_path: Some("src/lib.rs".to_owned()),
        diff_revision: "rev1".to_owned(),
        diff_text: "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,9 +1,9 @@
 c1
 c2
 c3
-old
+new
 c4
 c5
 c6
"
        .to_owned(),
        can_commit: false,
        commit_status: None,
    };
    ch_surface.set_diff_context_lines(0);
    ch_surface.sync(&mut ch_host, &model, ResponsiveWidthMode::Expanded);
    let v_zero = ch_host
        .get(CHANGES_DIFF_RICH_ID)
        .and_then(|c| c.component::<RichContent>())
        .map(|r| r.version());
    ch_surface.set_diff_context_lines(3);
    ch_surface.sync(&mut ch_host, &model, ResponsiveWidthMode::Expanded);
    let v_three = ch_host
        .get(CHANGES_DIFF_RICH_ID)
        .and_then(|c| c.component::<RichContent>())
        .map(|r| r.version());
    assert!(v_zero.is_some() && v_three.is_some());
    assert_ne!(
        v_three, v_zero,
        "changing diff_context_lines must update RichContent version"
    );

    // 3. AppWindow + SharedAgentWorkbench host_poll_hook integration.
    let wb = SharedAgentWorkbench::new();
    let poll_hits = Arc::new(AtomicU64::new(0));
    let poll_hits_hook = Arc::clone(&poll_hits);
    wb.set_host_poll_hook(move |workbench| {
        poll_hits_hook.fetch_add(1, Ordering::Relaxed);
        workbench.set_expand_thinking_default(true);
        workbench.set_diff_context_lines(0);
    });
    wb.attach_run_binding(Arc::clone(&run));
    let ws_ep = Arc::new(DeterministicWorkspaceEndpoint::new("ws-prefs"));
    let ws = {
        let _g = handle.enter();
        WorkspaceBinding::new("ws-prefs", ws_ep, handle.clone(), Arc::clone(&wake))
    };
    ws.refresh_all_blocking().unwrap();
    wb.attach_workspace_binding(Arc::clone(&ws));

    let run_container = AgentRunContainer::build("agent-run", wb.clone()).unwrap();
    let changes_container =
        WorkspaceChangesContainer::build("workspace-changes", wb.clone()).unwrap();
    let app = AppWindow::from_containers(
        vec![run_container.into(), changes_container.into()],
        PresentationOptions::new("agent-run")
            .others(OthersOptions::new(vec!["workspace-changes".to_owned()])),
    )
    .unwrap()
    .theme(Theme::LIGHT);
    let (_menus, mut hosted) = app.into_window_handler().unwrap();
    let mut gpu = Renderer::new_headless().unwrap();
    let _rgba = hosted
        .render_headless_rgba8(&mut gpu, (960, 640), 1)
        .unwrap();
    assert!(poll_hits.load(Ordering::Relaxed) >= 1);
    assert!(wb.expand_thinking_default());
    assert_eq!(wb.diff_context_lines(), 0);
}
