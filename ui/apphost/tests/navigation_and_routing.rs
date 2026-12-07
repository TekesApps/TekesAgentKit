//! Integration tests for #17: unified navigation history (Back/Forward, Restore, turn reveal,
//! stale/archived target preservation + notice, unsent draft & destination preservation) and
//! unified tool-entry routing (Files, Run/Transcript, Summary -> dynamic containers with zero
//! initial dynamic tabs, single-click activation, repeat-click dedup, and independent content).

use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tekes_agent_apphost::{
    AgentRunContainer, ArtifactViewerContainer, ChildRunContainer, SessionSidebarContainer,
    SharedAgentWorkbench, SideChatContainer, SummaryContainer, TasksQueueContainer,
    WorkspaceFilesContainer,
};
use tekes_agent_components_ui::{
    FILES_TREE_ID, ResponsiveWidthMode, SUMMARY_LIST_ID, SummaryIntent, SummarySurface,
    TranscriptIntent, TranscriptSurface, WorkspaceFilesSurface,
};
use tekes_agent_contract::{
    EndpointCapabilities, EndpointConnector, FrameStream, HistoryPage, HistoryRequest,
    HostDescription, Result as AgentResult, SessionAddress, SessionEndpoint, StreamTarget,
    WorkspaceServiceEndpoint, unsupported,
};
use tekes_agent_presentation::{ComposerDestination, RunController, RunScope};
use tekes_agent_session::SessionRuntime;
use tekes_agent_ui_bindings::{
    ArtifactOpenRequest, ChildRunOpenRequest, ReadOnlyFsWorkspaceEndpoint, RunWorkbenchBinding,
    UiWakeNotifier, WorkspaceBinding,
};
use tekes_ui_app_host::{
    AppWindow, ContainerOpenRequest, NavigationActivation, NavigationActivationKind,
    NavigationOptions, NavigationStatus, OthersOptions, PresentationOptions, navigation,
};
use tekes_ui_controls::composition::{
    Component, ContentAction, ContentActionKind, ContentActionRecord, ContentActionSource,
    ContentEvent, ContentHost, KeyedSelectableListContent, TreeContent,
};
use tekes_ui_render::Renderer;
use tekes_ui_scene::{Point, Rect, Scene};
use tekes_ui_text::{
    coretext::{CoreTextFonts, CoreTextShaper},
    traits::Shaper,
};
use tekes_ui_tokens::{Palette, Theme, proposal};
use tokio::sync::broadcast;

#[derive(Default)]
struct NoopWake;
impl UiWakeNotifier for NoopWake {
    fn wake(&self) {}
}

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

    fn text_surface_host(&mut self) -> Option<&mut dyn tekes_ui_controls::TextSurfaceHost> {
        Some(self)
    }

    fn icon_renderer(&mut self) -> Option<&mut dyn tekes_ui_controls::layout_view::IconRenderer> {
        Some(self)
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

struct NavTestState {
    sessions: BTreeMap<String, (String, String, bool)>, // sid -> (title, cwd, archived)
    journals: BTreeMap<String, Vec<Value>>,
    inventory_tx: broadcast::Sender<Value>,
}

struct NavTestEndpoint {
    id: String,
    host: HostDescription,
    state: Arc<Mutex<NavTestState>>,
}

struct NavTestConnector(Arc<NavTestEndpoint>);

#[async_trait]
impl EndpointConnector for NavTestConnector {
    async fn connect(&self) -> AgentResult<Arc<dyn SessionEndpoint>> {
        Ok(Arc::clone(&self.0) as Arc<dyn SessionEndpoint>)
    }
}

#[async_trait]
impl SessionEndpoint for NavTestEndpoint {
    fn identity(&self) -> &str {
        &self.id
    }

    fn host(&self) -> &HostDescription {
        &self.host
    }

    fn capabilities(&self) -> EndpointCapabilities {
        let mut caps = EndpointCapabilities {
            supports_archive_session: true,
            ..Default::default()
        };
        caps.methods.extend([
            "session.prompt".to_owned(),
            "session.archive".to_owned(),
            "session.unarchive".to_owned(),
        ]);
        caps
    }

    async fn follow(&self, target: StreamTarget) -> AgentResult<FrameStream> {
        match target {
            StreamTarget::SessionInventory => {
                let items: Vec<Value> = self
                    .state
                    .lock()
                    .unwrap()
                    .sessions
                    .iter()
                    .map(|(sid, (title, cwd, archived))| {
                        json!({
                            "sessionId": sid,
                            "title": title,
                            "cwd": cwd,
                            "status": if *archived { "archived" } else { "idle" },
                            "running": false,
                            "blank": false,
                            "updatedAt": 1_760_000_000_000_i64
                        })
                    })
                    .collect();
                let baseline = json!({
                    "type": "baseline",
                    "generation": "g1",
                    "snapshot": { "items": items }
                });
                let rx = self.state.lock().unwrap().inventory_tx.subscribe();
                let updates = stream::unfold(rx, |mut rx| async move {
                    match rx.recv().await {
                        Ok(val) => Some((Ok(val), rx)),
                        Err(_) => None,
                    }
                });
                Ok(Box::pin(
                    stream::once(async move { Ok(baseline) }).chain(updates),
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
                let entries = self
                    .state
                    .lock()
                    .unwrap()
                    .journals
                    .get(&address.session_id)
                    .cloned()
                    .unwrap_or_default();
                let through = entries
                    .last()
                    .and_then(|e| e.pointer("/event/seq"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let snap = json!({
                    "type": "snapshot",
                    "snapshot": {
                        "sessionId": address.session_id,
                        "generation": "g1",
                        "throughSequence": through,
                        "windowLimit": 200,
                        "entries": entries,
                        "hasMoreBefore": false
                    }
                });
                Ok(Box::pin(
                    stream::once(async move { Ok(snap) }).chain(stream::pending()),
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
            "session.archive" | "session.unarchive" => {
                let archived = method == "session.archive";
                let sid = payload["sessionId"].as_str().unwrap_or_default().to_owned();
                let mut guard = self.state.lock().unwrap();
                if let Some(entry) = guard.sessions.get_mut(&sid) {
                    entry.2 = archived;
                }
                let items: Vec<Value> = guard
                    .sessions
                    .iter()
                    .map(|(id, (title, cwd, arch))| {
                        json!({
                            "sessionId": id,
                            "title": title,
                            "cwd": cwd,
                            "status": if *arch { "archived" } else { "idle" },
                            "running": false,
                            "blank": false,
                            "updatedAt": 1_760_000_001_000_i64
                        })
                    })
                    .collect();
                let _ = guard.inventory_tx.send(json!({
                    "type": "baseline",
                    "generation": "g2",
                    "snapshot": { "items": items }
                }));
                Ok(json!({ "ok": true }))
            }
            "session.prompt" => Ok(json!({ "accepted": true })),
            _ => Err(unsupported(method)),
        }
    }

    async fn close(&self) {}
}

fn layout_and_render_host(host: &mut ContentHost, width: f32, height: f32) {
    let mut text = TestTextBackend::new();
    let palette = Palette::from(Theme::LIGHT);
    let rect = Rect::new(0.0, 0.0, width, height);
    host.render(&mut Scene::new(), &mut text, rect, rect, palette)
        .unwrap();
}

fn setup_nav_runtime(
    rt_handle: &tokio::runtime::Handle,
    proj_a: &std::path::Path,
    proj_b: &std::path::Path,
    child_id: &str,
    endpoint_id: &str,
) -> (
    SharedAgentWorkbench,
    Arc<RunWorkbenchBinding>,
    Arc<SessionRuntime>,
    Arc<Mutex<NavTestState>>,
) {
    let (inventory_tx, _) = broadcast::channel(16);
    let mut sessions = BTreeMap::new();
    sessions.insert(
        "sess-a".to_owned(),
        ("Session A".to_owned(), proj_a.display().to_string(), false),
    );
    sessions.insert(
        "sess-b".to_owned(),
        ("Session B".to_owned(), proj_b.display().to_string(), false),
    );
    sessions.insert(
        "sess-c".to_owned(),
        ("Session C".to_owned(), proj_a.display().to_string(), false),
    );
    sessions.insert(
        child_id.to_owned(),
        (
            "Child Agent".to_owned(),
            proj_a.display().to_string(),
            false,
        ),
    );

    // Give sess-a 12 turns so turn-1 scrolls off-screen and reveal_turn_key has real scroll work.
    let mut a_entries = Vec::new();
    let mut seq = 1i64;
    for turn in 1..=12 {
        a_entries.push(json!({
            "event": { "type": "turn/start", "seq": seq, "time": seq, "data": { "turn": turn } }
        }));
        seq += 1;
        a_entries.push(json!({
            "event": {
                "type": "user/message",
                "seq": seq,
                "time": seq,
                "data": { "turn": turn, "text": format!("User question {turn} with extra filler text to make layout tall.") }
            }
        }));
        seq += 1;
        if turn == 1 {
            a_entries.push(json!({
                "event": {
                    "type": "tool/call",
                    "seq": seq,
                    "time": seq,
                    "data": {
                        "turn": turn,
                        "callId": "read-alpha-1",
                        "name": "read",
                        "arguments": { "path": "alpha.rs" }
                    }
                }
            }));
            seq += 1;
            a_entries.push(json!({
                "event": {
                    "type": "tool/call",
                    "seq": seq,
                    "time": seq,
                    "data": {
                        "turn": turn,
                        "callId": "subagent-1",
                        "name": "subagent",
                        "arguments": { "description": "Inspect alpha.rs" }
                    }
                }
            }));
            seq += 1;
            a_entries.push(json!({
                "event": {
                    "type": "tool/result",
                    "seq": seq,
                    "time": seq,
                    "data": {
                        "turn": turn,
                        "meta": { "kernel_outcome": "ok" },
                        "message": { "source": { "callId": "subagent-1" }, "content": [{ "type": "text", "text": child_id }] }
                    }
                }
            }));
            seq += 1;
            a_entries.push(json!({
                "event": {
                    "type": "tool/call",
                    "seq": seq,
                    "time": seq,
                    "data": {
                        "turn": turn,
                        "callId": "task-1",
                        "name": "task",
                        "arguments": { "task_name": "Verify alpha routing" }
                    }
                }
            }));
            seq += 1;
        }
        let assistant_text = if turn == 1 {
            "See [alpha.rs](doc:alpha.rs) and inspect line 1.\n\nMore details line 2.\n\nLine 3."
                .to_owned()
        } else {
            format!(
                "Assistant detailed response #{turn}\n\nParagraph A.\n\nParagraph B.\n\nParagraph C."
            )
        };
        a_entries.push(json!({
            "event": {
                "type": "assistant/message",
                "seq": seq,
                "time": seq,
                "data": {
                    "turn": turn,
                    "step": 1,
                    "message": {
                        "id": format!("a-{turn}"),
                        "content": [{ "type": "text", "text": assistant_text }]
                    }
                }
            }
        }));
        seq += 1;
        a_entries.push(json!({
            "event": { "type": "turn/end", "seq": seq, "time": seq, "data": { "turn": turn } }
        }));
        seq += 1;
    }

    let mut journals = BTreeMap::new();
    journals.insert("sess-a".to_owned(), a_entries);
    journals.insert(
        child_id.to_owned(),
        vec![
            json!({ "event": { "type": "turn/start", "seq": 1, "time": 1, "data": { "turn": 1 } } }),
            json!({ "event": { "type": "assistant/message", "seq": 2, "time": 2, "data": { "turn": 1, "step": 1, "message": { "id": "child-1", "content": [{ "type": "text", "text": "CHILD_RUN_BODY_TEXT" }] } } } }),
            json!({ "event": { "type": "turn/end", "seq": 3, "time": 3, "data": { "turn": 1 } } }),
        ],
    );

    let state = Arc::new(Mutex::new(NavTestState {
        sessions,
        journals,
        inventory_tx,
    }));
    let endpoint = Arc::new(NavTestEndpoint {
        id: endpoint_id.to_owned(),
        host: serde_json::from_value(json!({
            "protocolVersion": 4,
            "product": { "name": "Kernel", "version": "0.9.24" },
            "capabilities": [
                "session-journal",
                "actionable-sync",
                "session-control-sync",
                "session-inventory-sync"
            ],
            "cwd": proj_a.display().to_string(),
            "home": proj_a.display().to_string(),
            "attachedSessions": 0,
            "canOpenPath": true
        }))
        .unwrap(),
        state: Arc::clone(&state),
    });

    let (runtime, controller) = rt_handle.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            endpoint_id,
            Arc::new(NavTestConnector(endpoint)) as Arc<dyn EndpointConnector>,
        ));
        runtime.wait_ready(Duration::from_secs(5)).await.unwrap();
        for _ in 0..80 {
            let ready = runtime.inspect(|s| {
                s.sessions.contains_key("sess-a")
                    && s.sessions.contains_key("sess-b")
                    && s.sessions.contains_key("sess-c")
            });
            if ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let controller = Arc::new(RunController::new(Arc::clone(&runtime)).unwrap());
        (runtime, controller)
    });

    let workbench = SharedAgentWorkbench::new();
    let wake = workbench.wake_hub();
    let run = {
        let _guard = rt_handle.enter();
        RunWorkbenchBinding::new(
            endpoint_id,
            Arc::clone(&runtime),
            controller,
            rt_handle.clone(),
            wake,
        )
    };
    let pa = proj_a.display().to_string();
    let pb = proj_b.display().to_string();
    let h = rt_handle.clone();
    workbench.set_workspace_resolver(move |ep, cwd, _| {
        let ws_id = format!("{ep}:{cwd}");
        let ep_svc = Arc::new(ReadOnlyFsWorkspaceEndpoint::open(&ws_id, cwd)?)
            as Arc<dyn WorkspaceServiceEndpoint>;
        let ws = WorkspaceBinding::new(ws_id, ep_svc, h.clone(), Arc::new(NoopWake));
        let _ = ws.refresh_all_blocking();
        Ok(ws)
    });
    workbench.attach_run_binding(Arc::clone(&run));
    let _ = workbench.register_open_project(endpoint_id, &pa, false);
    let _ = workbench.register_open_project(endpoint_id, &pb, false);
    let _ = workbench.activate_project(endpoint_id, &pa, false);

    (workbench, run, runtime, state)
}

fn wait_for_journal(rt_handle: &tokio::runtime::Handle, runtime: &Arc<SessionRuntime>, sid: &str) {
    rt_handle.block_on(async {
        for _ in 0..80 {
            let ok =
                runtime.inspect(|s| s.sessions.get(sid).is_some_and(|p| !p.entries.is_empty()));
            if ok {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
}

fn make_temp_test_dir(tag: &str) -> std::path::PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "tekes-agentkit-nav-{tag}-{}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn wait_for_run_tools(
    rt_handle: &tokio::runtime::Handle,
    run: &Arc<RunWorkbenchBinding>,
    sid: &str,
) {
    let ok = rt_handle.block_on(async {
        for _ in 0..80 {
            let snap = run.run_snapshot();
            let matching = snap.selection.as_ref().is_some_and(|s| {
                matches!(&s.destination, ComposerDestination::Run { scope } if scope.session_id == sid)
            });
            if matching
                && !snap.transcript.tools.is_empty()
                && run.summary_facts_for(&snap).is_some_and(|f| !f.artifacts.is_empty())
            {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    });
    assert!(
        ok,
        "timed out waiting for `{sid}` transcript tools & summary artifacts: {:?}",
        run.run_snapshot().transcript
    );
}

#[test]
fn scoped_navigation_keeps_warm_switches_and_stale_history_in_their_own_projects() {
    let dir = make_temp_test_dir("scoped-history");
    let project_a = dir.join("a");
    let project_b = dir.join("b");
    std::fs::create_dir(&project_a).unwrap();
    std::fs::create_dir(&project_b).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (workbench, run, runtime, _) = setup_nav_runtime(
        rt.handle(),
        &project_a,
        &project_b,
        "child-session",
        "local",
    );
    let address = |id: &str| SessionAddress {
        endpoint_id: "local".into(),
        session_id: id.to_owned(),
    };
    let entry = |id: &str| navigation::Entry {
        id: format!("visit:{id}"),
        route: "agent-session".into(),
        params: json!({ "endpointId": "local", "sessionId": id }),
    };
    let ready = |scope: &str, current| NavigationStatus::Ready {
        scope: scope.into(),
        revision: 1,
        current: Some(current),
    };

    workbench.set_navigation_scope("project-a");
    workbench.select_session(address("sess-a"));
    assert!(!workbench.navigation_actions_allowed());
    workbench.update_navigation_status(&ready("project-a", entry("sess-a")));
    assert!(workbench.navigation_actions_allowed());

    // A and B share an endpoint. The queued A entry must never reach B's history store.
    workbench.select_session(address("sess-b"));
    assert!(!workbench.navigation_actions_allowed());
    workbench.set_navigation_scope("project-b");
    workbench.update_navigation_status(&ready("project-a", entry("sess-a")));
    assert!(!workbench.navigation_actions_allowed());
    assert_eq!(
        workbench.pop_navigation().unwrap().params["sessionId"],
        "sess-b"
    );
    assert!(workbench.pop_navigation().is_none());

    // An old current entry or a direct Back activation must not silently select A in B.
    assert!(
        !workbench.apply_navigation_activation(&NavigationActivation {
            kind: NavigationActivationKind::Restore,
            entry: entry("sess-a"),
        })
    );
    assert!(
        !workbench.apply_navigation_activation(&NavigationActivation {
            kind: NavigationActivationKind::Back,
            entry: entry("sess-a"),
        })
    );
    assert_eq!(run.active_session_address(), Some(address("sess-b")));
    assert!(workbench.pop_navigation().is_none());
    workbench.update_navigation_status(&ready("project-b", entry("sess-a")));
    assert!(workbench.navigation_actions_allowed());

    // Opening another project alone leaves the Run selection pointing at B. Even if AppHost
    // opened A's history successfully, sending must stay disabled until a target is selected.
    workbench.activate_project("local", project_a.to_str().unwrap(), false);
    workbench.set_navigation_scope("project-a");
    workbench.update_navigation_status(&ready("project-a", entry("sess-a")));
    assert!(!workbench.navigation_actions_allowed());
    assert!(
        workbench.apply_navigation_activation(&NavigationActivation {
            kind: NavigationActivationKind::Back,
            entry: entry("sess-a"),
        })
    );
    assert_eq!(run.active_session_address(), Some(address("sess-a")));
    assert!(workbench.navigation_actions_allowed());

    // A local harness change keeps the folder's ready scope and changes the business target.
    let (_pi_fixture, pi, pi_runtime, _) =
        setup_nav_runtime(rt.handle(), &project_a, &project_b, "child-session", "pi");
    workbench.attach_run_binding(Arc::clone(&pi));
    let pi_address = SessionAddress {
        endpoint_id: "pi".into(),
        session_id: "sess-a".into(),
    };
    workbench.select_session(pi_address.clone());
    assert!(workbench.navigation_actions_allowed());
    assert_eq!(pi.active_session_address(), Some(pi_address));
    assert!(
        !workbench.apply_navigation_activation(&NavigationActivation {
            kind: NavigationActivationKind::Back,
            entry: entry("sess-a"),
        })
    );

    // A scope can open without a workspace service. Its panels must not use the previous
    // project's resolved workspace binding after entering the new project.
    let unavailable = dir.join("unavailable-workspace");
    workbench.begin_new_thread_in_project("local", unavailable.to_str().unwrap(), false);
    workbench.set_navigation_scope("unavailable");
    workbench.update_navigation_status(&NavigationStatus::Ready {
        scope: "unavailable".into(),
        revision: 0,
        current: None,
    });
    assert!(workbench.workspace_binding().is_none());
    assert!(workbench.navigation_actions_allowed());
    assert!(run.is_new_thread_draft());

    rt.block_on(pi_runtime.stop()).unwrap();
    rt.block_on(runtime.stop()).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn discovered_remote_session_uses_its_reported_path_despite_a_local_symlink() {
    let dir = make_temp_test_dir("remote-project");
    let startup = dir.join("startup");
    let local_dir = dir.join("local");
    let reported_remote = dir.join("same-name-as-local-symlink");
    std::fs::create_dir(&startup).unwrap();
    std::fs::create_dir(&local_dir).unwrap();
    std::os::unix::fs::symlink(&local_dir, &reported_remote).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (workbench, run, runtime, _) =
        setup_nav_runtime(rt.handle(), &startup, &reported_remote, "child", "remote");
    workbench.activate_project("remote", "/configured-remote-directory", true);
    workbench.set_navigation_scope("remote-startup");
    workbench.select_session(SessionAddress {
        endpoint_id: "remote".into(),
        session_id: "sess-b".into(),
    });
    workbench.sync_background_revision();
    let project = workbench.active_project().unwrap();
    assert!(project.is_remote);
    assert_eq!(project.cwd, reported_remote.to_str().unwrap());
    workbench.set_navigation_scope("remote-session");
    workbench.update_navigation_status(&NavigationStatus::Ready {
        scope: "remote-session".into(),
        revision: 0,
        current: None,
    });
    assert_eq!(run.active_session_address().unwrap().session_id, "sess-b");
    assert!(workbench.navigation_actions_allowed());
    rt.block_on(runtime.stop()).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn history_back_forward_restores_session_draft_destination_and_turn_reveal() {
    let dir_path = make_temp_test_dir("history");
    let proj_a = dir_path.join("proj-a");
    let proj_b = dir_path.join("proj-b");
    let nav_dir = dir_path.join("nav");
    std::fs::create_dir_all(&proj_a).unwrap();
    std::fs::create_dir_all(&proj_b).unwrap();
    std::fs::write(proj_a.join("alpha.rs"), "// ALPHA_FILE_CONTENT\n").unwrap();
    std::fs::write(proj_b.join("alpha.rs"), "// BETA_WORKSPACE_ALPHA\n").unwrap();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let child_id = "b437cf34-5661-45e2-a674-113b27c92f89";
    let (wb, run, runtime, state) =
        setup_nav_runtime(rt.handle(), &proj_a, &proj_b, child_id, "local");

    let addr_a = SessionAddress {
        endpoint_id: "local".to_owned(),
        session_id: "sess-a".to_owned(),
    };
    let addr_b = SessionAddress {
        endpoint_id: "local".to_owned(),
        session_id: "sess-b".to_owned(),
    };
    let addr_c = SessionAddress {
        endpoint_id: "local".to_owned(),
        session_id: "sess-c".to_owned(),
    };

    // Seed initial session without duplicating history push, and verify initial AppWindow mounts cleanly
    // with ZERO initial dynamic tabs.
    run.open_initial_session("sess-a").unwrap();
    wait_for_journal(rt.handle(), &runtime, "sess-a");
    wait_for_run_tools(rt.handle(), &run, "sess-a");
    let initial_entry = wb.seed_initial_session(addr_a.clone());
    assert!(wb.pop_navigation().is_none());

    let factories = vec![
        ArtifactViewerContainer::factory("artifact-viewer", wb.clone(), None),
        ChildRunContainer::factory("child-run", wb.clone()),
        SideChatContainer::factory("sidechat", wb.clone()),
        TasksQueueContainer::factory("tasks-queue", wb.clone()),
    ];
    let containers = vec![
        SessionSidebarContainer::build("agent-sidebar", wb.clone())
            .unwrap()
            .into(),
        AgentRunContainer::build("agent-run", wb.clone())
            .unwrap()
            .into(),
        SummaryContainer::build_tab("agent-summary", wb.clone())
            .unwrap()
            .into(),
        WorkspaceFilesContainer::build("workspace-files", wb.clone())
            .unwrap()
            .into(),
    ];
    let others = OthersOptions::new(vec!["agent-summary".into(), "workspace-files".into()]);
    let pres = PresentationOptions::new("agent-run")
        .nav_bar("agent-sidebar")
        .navigation_toolbar("agent-sidebar")
        .others(others)
        .navigation_targets(vec!["agent-run".into()]);
    let app = AppWindow::from_containers(containers, pres)
        .unwrap()
        .navigation(
            NavigationOptions::scoped(nav_dir, "test-nav-history")
                .unwrap()
                .initial_entries(vec![initial_entry.clone()]),
        )
        .container_factories(factories)
        .unwrap();
    let (_menus, mut hosted) = app.into_window_handler().unwrap();
    if let Ok(mut gpu) = Renderer::new_headless() {
        let _ = hosted
            .render_headless_rgba8(&mut gpu, (1280, 760), 2)
            .unwrap();
    }

    // Set unsent drafts for Session A and Session B.
    let dest_a = ComposerDestination::run(RunScope::main("local", "sess-a"));
    let dest_b = ComposerDestination::run(RunScope::main("local", "sess-b"));
    run.set_draft_text(&dest_a, "UNSENT_DRAFT_A".to_owned());

    // Simulate A -> B navigation and keep full history entries.
    wb.select_session(addr_b.clone());
    let entry_b = wb.pop_navigation().expect("B navigation entry");
    run.set_draft_text(&dest_b, "UNSENT_DRAFT_B".to_owned());
    assert_eq!(wb.active_session().as_ref(), Some(&addr_b));
    assert_eq!(run.current_destination(), Some(dest_b.clone()));

    // Back activation restores A, its unsent draft "UNSENT_DRAFT_A", destination dest_a, and proj_a workspace.
    assert!(wb.apply_navigation_activation(&NavigationActivation {
        kind: NavigationActivationKind::Back,
        entry: initial_entry.clone(),
    }));
    assert_eq!(wb.active_session().as_ref(), Some(&addr_a));
    assert_eq!(run.current_destination(), Some(dest_a.clone()));
    assert_eq!(run.run_snapshot().draft.text, "UNSENT_DRAFT_A");
    assert_eq!(
        wb.active_workspace_id().as_deref(),
        wb.workspace_binding().map(|w| w.workspace_id()).as_deref()
    );

    // Forward activation restores B and its unsent draft "UNSENT_DRAFT_B".
    assert!(wb.apply_navigation_activation(&NavigationActivation {
        kind: NavigationActivationKind::Forward,
        entry: entry_b,
    }));
    assert_eq!(wb.active_session().as_ref(), Some(&addr_b));
    assert_eq!(run.current_destination(), Some(dest_b));
    assert_eq!(run.run_snapshot().draft.text, "UNSENT_DRAFT_B");

    // Cold-launch Restore MUST NOT override an already-selected active session (preserves #16 project isolation).
    assert!(wb.apply_navigation_activation(&NavigationActivation {
        kind: NavigationActivationKind::Restore,
        entry: initial_entry,
    }));
    assert_eq!(wb.active_session().as_ref(), Some(&addr_b));
    let _ = wb.pop_navigation();

    // Navigate to specific turn in A -> verify TranscriptSurface + workbench reveal completes after layout.
    let mut tx_host = ContentHost::new(TranscriptSurface::build_content()).unwrap();
    tx_host.set_action_events(true);
    tx_host.set_window_active(true);
    let mut tx_surface = TranscriptSurface::new();
    let snap_a = {
        wb.select_session(addr_a.clone());
        let _ = wb.pop_navigation();
        wait_for_run_tools(rt.handle(), &run, "sess-a");
        run.run_snapshot()
    };
    tx_surface.sync(&mut tx_host, &snap_a, &[], ResponsiveWidthMode::Expanded);
    layout_and_render_host(&mut tx_host, 820.0, 420.0);
    let turn_1_key = tx_surface.mounted_turn_keys()[0].clone();

    wb.navigate_to_turn(addr_a.clone(), turn_1_key.clone());
    let turn_entry = wb.pop_navigation().expect("turn-level entry");
    assert_eq!(turn_entry.params["turnKey"], json!(turn_1_key));
    wb.select_session(addr_b);
    let _ = wb.pop_navigation();
    assert!(wb.apply_navigation_activation(&NavigationActivation {
        kind: NavigationActivationKind::Back,
        entry: turn_entry,
    }));
    wait_for_run_tools(rt.handle(), &run, "sess-a");
    let snap_a_back = run.run_snapshot();
    tx_surface.sync(
        &mut tx_host,
        &snap_a_back,
        &[],
        ResponsiveWidthMode::Expanded,
    );
    layout_and_render_host(&mut tx_host, 820.0, 420.0);
    if let Some((addr, turn_key)) = wb.pending_turn_reveal() {
        assert_eq!(addr, addr_a);
        tx_surface
            .try_reveal_turn_key(&mut tx_host, &turn_key)
            .expect("reveal turn key should succeed");
        wb.mark_turn_revealed(&turn_key);
    } else {
        panic!("expected pending_turn_reveal");
    }
    assert_eq!(
        wb.last_revealed_turn(),
        Some((addr_a.clone(), turn_1_key.clone()))
    );
    assert_eq!(
        tx_surface.last_revealed_turn_key(),
        Some(turn_1_key.as_str())
    );

    // Visit C, return to A, archive C, then trigger Forward to C -> preserves A + draft + shows notice.
    wb.select_session(addr_c);
    let entry_c = wb.pop_navigation().expect("C navigation entry");
    wb.select_session(addr_a.clone());
    let _ = wb.pop_navigation();

    run.archive_session("sess-c");
    rt.block_on(async {
        for _ in 0..80 {
            if !run.has_session("sess-c") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    assert!(!run.has_session("sess-c"));

    // Archived target must fail cleanly without disturbing A or its draft!
    assert!(!wb.apply_navigation_activation(&NavigationActivation {
        kind: NavigationActivationKind::Forward,
        entry: entry_c,
    }));
    assert_eq!(wb.active_session().as_ref(), Some(&addr_a));
    assert_eq!(run.current_destination(), Some(dest_a));
    assert_eq!(run.run_snapshot().draft.text, "UNSENT_DRAFT_A");
    let notice = wb.navigation_notice().expect("navigation notice set");
    assert!(
        notice.contains("sess-c"),
        "expected navigation notice mentioning sess-c, got `{notice}`"
    );

    tx_surface.set_navigation_notice(Some(notice));
    tx_surface.sync(
        &mut tx_host,
        &run.run_snapshot(),
        &[],
        ResponsiveWidthMode::Expanded,
    );
    layout_and_render_host(&mut tx_host, 820.0, 420.0);
    assert_eq!(
        tx_surface.navigation_notice().map(|s| s.contains("sess-c")),
        Some(true)
    );
    drop(state);
    let _ = std::fs::remove_dir_all(&dir_path);
}

#[test]
fn unified_tool_routing_dedups_and_avoids_stale_content() {
    let dir_path = make_temp_test_dir("routing");
    let proj_a = dir_path.join("proj-a");
    let proj_b = dir_path.join("proj-b");
    std::fs::create_dir_all(&proj_a).unwrap();
    std::fs::create_dir_all(&proj_b).unwrap();
    std::fs::write(proj_a.join("alpha.rs"), "pub fn alpha() -> i32 { 111 }\n").unwrap();
    std::fs::write(proj_a.join("beta.rs"), "pub fn beta() -> i32 { 222 }\n").unwrap();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let child_id = "b437cf34-5661-45e2-a674-113b27c92f89";
    let (wb, run, runtime, _state) =
        setup_nav_runtime(rt.handle(), &proj_a, &proj_b, child_id, "local");
    run.open_initial_session("sess-a").unwrap();
    wait_for_journal(rt.handle(), &runtime, "sess-a");
    wait_for_run_tools(rt.handle(), &run, "sess-a");
    let initial_entry = wb.seed_initial_session(SessionAddress {
        endpoint_id: "local".to_owned(),
        session_id: "sess-a".to_owned(),
    });

    // 1. Files tree: single-click activates leaf file immediately (even when repeating click on selected row).
    let mut files_host = ContentHost::new(WorkspaceFilesSurface::build_content()).unwrap();
    files_host.set_action_events(true);
    let mut files_surface = WorkspaceFilesSurface::new();
    let ws = wb.workspace_binding().unwrap();
    let items: Vec<_> = ws
        .visible_tree_items()
        .into_iter()
        .map(|i| tekes_agent_components_ui::FileTreeRowModel {
            path: i.path,
            parent_path: i.parent_path,
            name: i.name,
            is_dir: i.is_dir,
        })
        .collect();
    files_surface.sync(
        &mut files_host,
        &ws.workspace_id(),
        &items,
        None,
        ResponsiveWidthMode::Expanded,
    );
    layout_and_render_host(&mut files_host, 320.0, 480.0);
    let _ = files_host.drain_action_records();

    let alpha_pt = {
        let tree = files_host
            .get(FILES_TREE_ID)
            .unwrap()
            .component::<TreeContent>()
            .unwrap();
        tree.semantic_parts()
            .into_iter()
            .find(|p| p.semantics.name == "alpha.rs")
            .expect("alpha.rs tree row")
            .frame
            .center()
    };
    for _ in 0..2 {
        let _ = files_host.event(&ContentEvent::PointerDown(alpha_pt));
        let _ = files_host.event(&ContentEvent::PointerUp(alpha_pt));
        let records = files_host.drain_action_records();
        let intents = files_surface.handle_actions(&mut files_host, None, &records);
        assert!(
            intents
                .iter()
                .any(|i| matches!(i, tekes_agent_components_ui::FilesIntent::OpenFile(p) if p == "alpha.rs")),
            "single-click on Files leaf (and repeat click) must emit OpenFile(alpha.rs): {intents:?}"
        );
    }

    // 2. Summary single-click (Artifacts/Subagents list + Task buttons).
    let snap = run.run_snapshot();
    let facts = run.summary_facts_for(&snap).expect("summary facts");
    assert!(
        facts.artifacts.iter().any(|a| a.id == "alpha.rs"),
        "read(alpha.rs) tool should populate SummaryFacts.artifacts"
    );
    let mut summary_host = ContentHost::new(SummarySurface::build_content()).unwrap();
    summary_host.set_action_events(true);
    let mut summary_surface = SummarySurface::new();
    summary_surface.sync(
        &mut summary_host,
        Some(&facts),
        &[],
        ResponsiveWidthMode::Expanded,
    );
    layout_and_render_host(&mut summary_host, 320.0, 540.0);
    let _ = summary_host.drain_action_records();
    let spt = summary_host
        .get(SUMMARY_LIST_ID)
        .unwrap()
        .component::<KeyedSelectableListContent>()
        .unwrap()
        .semantic_parts()[0]
        .frame
        .center();
    let _ = summary_host.event(&ContentEvent::PointerDown(spt));
    let _ = summary_host.event(&ContentEvent::PointerUp(spt));
    let s_records = summary_host.drain_action_records();
    let s_intents = summary_surface.handle_actions(&mut summary_host, &s_records);
    assert!(
        !s_intents.is_empty(),
        "single-click on Summary list row must emit navigation intent"
    );
    let task_btns = summary_surface.task_button_ids();
    assert_eq!(task_btns.len(), 1);
    let task_records = vec![ContentActionRecord {
        action: ContentAction {
            target: task_btns[0],
            kind: ContentActionKind::Activate,
            source: ContentActionSource::Accessibility,
        },
        mount: summary_host.get(task_btns[0]).unwrap().mount_identity(),
        payload: None,
    }];
    let task_intents = summary_surface.handle_actions(&mut summary_host, &task_records);
    assert_eq!(task_intents, vec![SummaryIntent::OpenTasksPanel]);

    // 3. Expanded Transcript tool row click routing.
    let mut tx_host = ContentHost::new(TranscriptSurface::build_content()).unwrap();
    tx_host.set_action_events(true);
    tx_host.set_window_active(true);
    let mut tx_surface = TranscriptSurface::new();
    tx_surface.sync(&mut tx_host, &snap, &[], ResponsiveWidthMode::Expanded);
    let first_turn_key = tx_surface.mounted_turn_keys()[0].clone();
    let toggle_id = tx_surface
        .activity_toggle_id_for_turn_key(&first_turn_key)
        .expect("turn 1 activity toggle");
    let toggle_mount = tx_host.get(toggle_id).unwrap().mount_identity();
    tx_surface.handle_actions(
        &mut tx_host,
        &snap,
        &[ContentActionRecord {
            action: ContentAction {
                target: toggle_id,
                kind: ContentActionKind::Activate,
                source: ContentActionSource::Accessibility,
            },
            mount: toggle_mount,
            payload: None,
        }],
    );
    let tool_btns = tx_surface.tool_action_ids_for_turn_key(&first_turn_key);
    assert_eq!(
        tool_btns.len(),
        2,
        "read(alpha.rs) + subagent should produce clickable tool rows"
    );
    let mount_0 = tx_host.get(tool_btns[0]).unwrap().mount_identity();
    let mount_1 = tx_host.get(tool_btns[1]).unwrap().mount_identity();
    let tx_intents = tx_surface.handle_actions(
        &mut tx_host,
        &snap,
        &[
            ContentActionRecord {
                action: ContentAction {
                    target: tool_btns[0],
                    kind: ContentActionKind::Activate,
                    source: ContentActionSource::Accessibility,
                },
                mount: mount_0,
                payload: None,
            },
            ContentActionRecord {
                action: ContentAction {
                    target: tool_btns[1],
                    kind: ContentActionKind::Activate,
                    source: ContentActionSource::Accessibility,
                },
                mount: mount_1,
                payload: None,
            },
        ],
    );
    assert!(matches!(
        &tx_intents[0],
        TranscriptIntent::OpenToolArtifact { path } if path == "alpha.rs"
    ));
    assert!(matches!(
        &tx_intents[1],
        TranscriptIntent::OpenToolSubagent { call_id, .. } if call_id.contains("subagent-1")
    ));

    // 4. Unified SharedAgentWorkbench routing + dedup keys.
    wb.open_artifact(ArtifactOpenRequest {
        workspace_id: ws.workspace_id(),
        path: "alpha.rs".to_owned(),
        revision: None,
        line_hint: None,
        source_scope: Some(RunScope::main("local", "sess-a")),
    });
    wb.open_artifact(ArtifactOpenRequest {
        workspace_id: ws.workspace_id(),
        path: "beta.rs".to_owned(),
        revision: None,
        line_hint: None,
        source_scope: Some(RunScope::main("local", "sess-a")),
    });

    let req1 = wb.pop_container_open_request().unwrap();
    let req2 = wb.pop_container_open_request().unwrap();
    let (dedup1, dedup2) = match (req1, req2) {
        (
            ContainerOpenRequest::OpenOrCreate {
                dedup_key: Some(k1),
                ..
            },
            ContainerOpenRequest::OpenOrCreate {
                dedup_key: Some(k2),
                ..
            },
        ) => (k1, k2),
        other => panic!("unexpected requests: {other:?}"),
    };
    assert_ne!(dedup1, dedup2);
    assert_eq!(
        wb.artifact_request_for_key(&dedup1).map(|r| r.path),
        Some("alpha.rs".to_owned())
    );
    assert_eq!(
        wb.artifact_request_for_key(&dedup2).map(|r| r.path),
        Some("beta.rs".to_owned())
    );

    // Repeat request for alpha.rs produces the exact same dedup_key so AppWindow focuses existing tab.
    wb.open_artifact(ArtifactOpenRequest {
        workspace_id: ws.workspace_id(),
        path: "alpha.rs".to_owned(),
        revision: None,
        line_hint: None,
        source_scope: None,
    });
    match wb.pop_container_open_request().unwrap() {
        ContainerOpenRequest::OpenOrCreate {
            dedup_key: Some(k), ..
        } => assert_eq!(k, dedup1),
        other => panic!("unexpected repeat request: {other:?}"),
    }

    // 5. Full AppWindow integration smoke with OpenArtifact x2 (plus repeat dedup) + ChildRun + Tasks + headless render.
    let containers = vec![
        SessionSidebarContainer::build("agent-sidebar", wb.clone())
            .unwrap()
            .into(),
        AgentRunContainer::build("agent-run", wb.clone())
            .unwrap()
            .into(),
        SummaryContainer::build_tab("agent-summary", wb.clone())
            .unwrap()
            .into(),
        WorkspaceFilesContainer::build("workspace-files", wb.clone())
            .unwrap()
            .into(),
    ];
    let pres = PresentationOptions::new("agent-run")
        .nav_bar("agent-sidebar")
        .navigation_toolbar("agent-sidebar")
        .others(OthersOptions::new(vec![
            "agent-summary".into(),
            "workspace-files".into(),
        ]))
        .navigation_targets(vec!["agent-run".into()]);
    let app = AppWindow::from_containers(containers, pres)
        .unwrap()
        .navigation(
            NavigationOptions::scoped(dir_path.join("nav2"), "test-routing")
                .unwrap()
                .initial_entries(vec![initial_entry]),
        )
        .container_factories(vec![
            ArtifactViewerContainer::factory("artifact-viewer", wb.clone(), None),
            ChildRunContainer::factory("child-run", wb.clone()),
            SideChatContainer::factory("sidechat", wb.clone()),
            TasksQueueContainer::factory("tasks-queue", wb.clone()),
        ])
        .unwrap();
    let (_menus, mut hosted) = app.into_window_handler().unwrap();
    wb.open_artifact(ArtifactOpenRequest {
        workspace_id: ws.workspace_id(),
        path: "alpha.rs".to_owned(),
        revision: None,
        line_hint: None,
        source_scope: None,
    });
    wb.open_artifact(ArtifactOpenRequest {
        workspace_id: ws.workspace_id(),
        path: "beta.rs".to_owned(),
        revision: None,
        line_hint: None,
        source_scope: None,
    });
    wb.open_child_run(ChildRunOpenRequest {
        scope: RunScope::main("local", "sess-a"),
        task_id: "subagent-1".to_owned(),
        child_session_id: child_id.to_owned(),
        title: "Inspect alpha.rs".to_owned(),
    });
    wb.open_tasks_panel();
    if let Ok(mut gpu) = Renderer::new_headless() {
        for _ in 0..4 {
            let _ = hosted
                .render_headless_rgba8(&mut gpu, (1280, 760), 2)
                .unwrap();
        }
    }
    let _ = std::fs::remove_dir_all(&dir_path);
}
