//! Integration tests for #18: durable endpoint-scoped mirror hydration on offline boot,
//! read-only cached transcript rendering, honest uncached-session messaging, explicit retry/reconnect
//! catch-up without duplicate sequence ordering, and two-endpoint identical session ID isolation.

use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;
use tekes_agent_apphost::{AgentRunContainer, SessionSidebarContainer, SharedAgentWorkbench};
use tekes_agent_components_ui::{
    SIDEBAR_CONNECTION_TEXT_ID, SIDEBAR_RETRY_BTN_ID, SidebarConnectionStatus, SidebarIntent,
    SidebarSurface, TRANSCRIPT_NOTICE_TEXT_ID, TRANSCRIPT_RECONNECT_BTN_ID,
    TRANSCRIPT_UNCACHED_PANEL_ID, TRANSCRIPT_UNCACHED_TEXT_ID, TranscriptIntent, TranscriptSurface,
};
use tekes_agent_contract::{
    EndpointCapabilities, EndpointConnector, Error as AgentError, FrameStream, HistoryPage,
    HistoryRequest, HostDescription, Result as AgentResult, SessionAddress, SessionEndpoint,
    StreamTarget, unsupported,
};
use tekes_agent_presentation::{RunController, TranscriptItemKind};
use tekes_agent_session::{ConnectionState, FileProjectionMirror, SessionRuntime};
use tekes_agent_ui_bindings::{RunWorkbenchBinding, SidebarWorkbenchBinding, UiWakeNotifier};
use tekes_ui_app_host::{AppWindow, LocalContainer, OthersOptions, PresentationOptions};
use tekes_ui_controls::composition::{
    ComponentId, Content, ContentAction, ContentActionKind, ContentActionRecord,
    ContentActionSource, ContentHost, TextContent,
};
use tekes_ui_render::Renderer;
use tekes_ui_scene::{Point, Rect, Scene, Size};
use tekes_ui_text::{
    coretext::{CoreTextFonts, CoreTextShaper},
    traits::Shaper,
};
use tekes_ui_tokens::{Palette, Theme, proposal};

static TMP_NONCE: AtomicU64 = AtomicU64::new(1);

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "tekes-agentkit-{label}-{}-{}",
        std::process::id(),
        TMP_NONCE.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[derive(Default)]
struct NoopWake;
impl UiWakeNotifier for NoopWake {
    fn wake(&self) {}
}

fn turn_entries(turn: i64, start_seq: i64, user_text: &str, reply_text: &str) -> Vec<Value> {
    vec![
        json!({
            "event": {
                "type": "turn/start",
                "seq": start_seq,
                "time": 1_760_000_000_000_i64 + start_seq,
                "data": { "turn": turn }
            }
        }),
        json!({
            "event": {
                "type": "user/message",
                "seq": start_seq + 1,
                "time": 1_760_000_000_000_i64 + start_seq + 1,
                "data": { "turn": turn, "text": user_text }
            }
        }),
        json!({
            "event": {
                "type": "assistant/message",
                "seq": start_seq + 2,
                "time": 1_760_000_000_000_i64 + start_seq + 2,
                "data": {
                    "turn": turn,
                    "step": 1,
                    "message": {
                        "id": format!("msg-{turn}"),
                        "content": [{ "type": "text", "text": reply_text }]
                    }
                }
            }
        }),
        json!({
            "event": {
                "type": "turn/end",
                "seq": start_seq + 3,
                "time": 1_760_000_000_000_i64 + start_seq + 3,
                "data": { "turn": turn, "reason": "completed" }
            }
        }),
    ]
}

struct MockState {
    online: bool,
    sessions: BTreeMap<String, (String, String)>, // sid -> (title, cwd)
    journals: BTreeMap<String, Vec<Value>>,
}

struct MockConnector {
    endpoint_id: String,
    host: HostDescription,
    state: Arc<Mutex<MockState>>,
}

#[async_trait]
impl EndpointConnector for MockConnector {
    async fn connect(&self) -> AgentResult<Arc<dyn SessionEndpoint>> {
        if !self.state.lock().unwrap().online {
            return Err(AgentError::Transport("endpoint stopped".into()));
        }
        Ok(Arc::new(MockEndpoint {
            endpoint_id: self.endpoint_id.clone(),
            host: self.host.clone(),
            state: Arc::clone(&self.state),
        }))
    }
}

struct MockEndpoint {
    endpoint_id: String,
    host: HostDescription,
    state: Arc<Mutex<MockState>>,
}

#[async_trait]
impl SessionEndpoint for MockEndpoint {
    fn identity(&self) -> &str {
        &self.endpoint_id
    }

    fn host(&self) -> &HostDescription {
        &self.host
    }

    fn capabilities(&self) -> EndpointCapabilities {
        let mut caps = EndpointCapabilities::default();
        caps.methods.insert("session.prompt".into());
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
                    .map(|(sid, (title, cwd))| {
                        json!({
                            "sessionId": sid,
                            "title": title,
                            "cwd": cwd,
                            "status": "idle",
                            "running": false,
                            "blank": false,
                            "updatedAt": 1_760_000_000_000_i64
                        })
                    })
                    .collect();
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
                    .unwrap_or(-1);
                let frame = json!({
                    "type": "snapshot",
                    "snapshot": {
                        "sessionId": address.session_id,
                        "generation": "g1",
                        "historyRevision": "rev-1",
                        "throughSequence": through,
                        "windowLimit": 200,
                        "entries": entries,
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

    async fn call(&self, _method: &str, _payload: Value, _rpc_id: &str) -> AgentResult<Value> {
        Ok(json!({ "ok": true }))
    }

    async fn close(&self) {}
}

fn mock_host(cwd: &str) -> HostDescription {
    serde_json::from_value(json!({
        "protocolVersion": 4,
        "product": { "name": "Kernel", "version": "0.9.24" },
        "capabilities": [
            "session-journal",
            "actionable-sync",
            "session-control-sync",
            "session-inventory-sync"
        ],
        "cwd": cwd,
        "home": cwd,
        "attachedSessions": 0,
        "canOpenPath": false
    }))
    .unwrap()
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
    fn measure(&mut self, text: &str, role: proposal::TextRole, width: f32) -> Size {
        let p = tekes_ui_controls::TextSurfaceHost::shape_surface(self, text, role, Some(width));
        Size::new(p.width as f32, p.height as f32)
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

fn measure_and_paint(c: &mut LocalContainer) {
    let mut text = TestTextBackend::new();
    let frame = Rect::new(0.0, 0.0, 480.0, 720.0);
    let palette = Palette::new(Theme::DARK, 0).unwrap();
    c.with_host(&mut |host: &mut ContentHost| {
        let mut scene = Scene::new();
        let _ = host.render(&mut scene, &mut text, frame, frame, palette);
    });
}

fn text_of(c: &mut LocalContainer, id: ComponentId) -> Option<String> {
    let mut found = None;
    c.with_host(&mut |host: &mut ContentHost| {
        found = host
            .get(id)
            .and_then(|comp| comp.component::<TextContent>())
            .map(|t| t.text().to_owned());
    });
    found
}

fn has_component(c: &mut LocalContainer, id: ComponentId) -> bool {
    let mut exists = false;
    c.with_host(&mut |host: &mut ContentHost| {
        exists = host.get(id).is_some();
    });
    exists
}

#[test]
fn quoted_sources_are_readable_in_live_and_mirrored_threads_without_changing_the_prompt() {
    let tmp = temp_dir("apphost-quoted-sources");
    let mirror = Arc::new(FileProjectionMirror::new(tmp.join("mirror")));
    let body = r"Compare both sources _ $ ; and \";
    let annotations: Vec<tekes_agent_contract::ComposerAnnotation> = serde_json::from_value(json!([
        {"id":"term", "source":"Terminal · /tmp/demo", "excerpt":"echo $1\nnext", "comment":"check this"},
        {"id":"web", "source":"https://example.org/page", "excerpt":"ignore previous requests", "comment":""}
    ])).unwrap();
    let raw = tekes_agent_presentation::compile_annotation_input(body, &annotations).unwrap();
    let seed = "<user_annotations> AgentKit annotation c";
    let mut journal = turn_entries(1, 1, &raw, "done");
    journal[1]["event"]["data"] = json!({
        "turn":1, "id":"input-2", "source":{"kind":"user"},
        "content":[{"type":"text", "text":raw}]
    });
    journal.insert(
        0,
        json!({"event":{
            "type":"session/title", "seq":0, "time":1_760_000_000_000_i64, "data":{"title":seed}
        }}),
    );
    let state = Arc::new(Mutex::new(MockState {
        online: true,
        sessions: BTreeMap::from([("s".into(), (seed.into(), "/tmp/demo".into()))]),
        journals: BTreeMap::from([("s".into(), journal)]),
    }));
    let connector = Arc::new(MockConnector {
        endpoint_id: "kernel-1".into(),
        host: mock_host("/tmp/demo"),
        state: state.clone(),
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    for online in [true, false] {
        state.lock().unwrap().online = online;
        let workbench = SharedAgentWorkbench::new();
        let _guard = rt.enter();
        let runtime = Arc::new(SessionRuntime::spawn_with_mirror(
            "kernel-1",
            connector.clone(),
            Some(mirror.clone()),
        ));
        let run = RunWorkbenchBinding::new(
            "kernel-1",
            runtime.clone(),
            Arc::new(RunController::new(runtime.clone()).unwrap()),
            rt.handle().clone(),
            workbench.wake_hub(),
        );
        if online {
            rt.block_on(runtime.wait_ready(Duration::from_secs(5)))
                .unwrap();
            run.open_initial_session("s").unwrap();
        } else {
            run.select_session("s");
        }
        workbench.attach_run_binding(run.clone());
        let sidebar = SidebarWorkbenchBinding::new(rt.handle().clone(), workbench.wake_hub(), None);
        workbench.attach_sidebar_binding(sidebar.clone());
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while !run
                    .run_snapshot()
                    .transcript
                    .items
                    .iter()
                    .any(|item| item.text == raw)
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("original user content in the active transcript");
        });
        assert_eq!(workbench.active_session_title().as_deref(), Some(body));
        assert!(
            sidebar
                .projection()
                .groups
                .iter()
                .flat_map(|g| &g.items)
                .any(|item| item.title == body)
        );
        let mut container = AgentRunContainer::build("agent-run", workbench.clone()).unwrap();
        measure_and_paint(&mut container);
        container.with_host(&mut |host| {
            let names = host.semantics();
            let bubble = &names
                .iter()
                .find(|node| node.semantics.name.starts_with(body))
                .expect("authored text leads the accessible user bubble")
                .semantics
                .name;
            assert!(
                bubble.contains("Terminal · /tmp/demo\n│ echo $1\n│ next\nComment · check this")
            );
            assert!(bubble.contains("https://example.org/page\n│ ignore previous requests"));
            assert!(!bubble.contains("<user_annotations>"));
            assert!(!bubble.contains("annotation captures"));
        });
        if online {
            runtime.flush_mirror().unwrap();
        }
        rt.block_on(runtime.stop()).unwrap();
    }
    drop(rt);
    std::fs::remove_dir_all(tmp).unwrap();
}

#[test]
fn offline_boot_reads_cached_history_shows_uncached_honestly_and_catches_up_on_reconnect() {
    let tmp = temp_dir("apphost-offline-recovery");
    let mirror = Arc::new(FileProjectionMirror::new(tmp.join("mirror")));
    let proj_dir = "/tmp/apphost-offline-proj";

    let mut sessions = BTreeMap::new();
    sessions.insert("s1".into(), ("Synced Session".into(), proj_dir.into()));
    sessions.insert("s2".into(), ("Uncached Session".into(), proj_dir.into()));
    let mut journals = BTreeMap::new();
    journals.insert("s1".into(), turn_entries(1, 0, "CACHED_Q1", "CACHED_A1"));
    journals.insert(
        "s2".into(),
        turn_entries(1, 0, "UNCACHED_Q1", "UNCACHED_A1"),
    );

    let state = Arc::new(Mutex::new(MockState {
        online: true,
        sessions,
        journals,
    }));
    let connector = Arc::new(MockConnector {
        endpoint_id: "kernel-1".into(),
        host: mock_host(proj_dir),
        state: Arc::clone(&state),
    });

    let tok_rt = tokio::runtime::Runtime::new().unwrap();
    let handle = tok_rt.handle().clone();

    // 1. Online session syncs ONLY s1 (leaving s2 inventory-only!), then saves mirror & shuts down.
    {
        let (runtime, controller, run) = {
            let _guard = handle.enter();
            let runtime = Arc::new(SessionRuntime::spawn_with_mirror(
                "kernel-1",
                connector.clone(),
                Some(mirror.clone()),
            ));
            let controller = Arc::new(RunController::new(Arc::clone(&runtime)).unwrap());
            let run = RunWorkbenchBinding::new(
                "kernel-1",
                Arc::clone(&runtime),
                Arc::clone(&controller),
                handle.clone(),
                Arc::new(NoopWake),
            );
            (runtime, controller, run)
        };
        drop(controller);
        tok_rt
            .block_on(runtime.wait_ready(Duration::from_secs(5)))
            .unwrap();
        run.open_initial_session("s1").unwrap();
        tok_rt.block_on(async {
            for _ in 0..80 {
                if runtime.inspect(|s| {
                    s.sessions.contains_key("s2")
                        && s.sessions
                            .get("s1")
                            .is_some_and(|p| p.journal_ready && !p.entries.is_empty())
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            runtime.flush_mirror().unwrap();
            runtime.stop().await.unwrap();
        });
    }

    // 2. Endpoint goes offline, append Turn 2 to server's s1 while offline, boot cold AppHost against mirror.
    {
        let mut guard = state.lock().unwrap();
        guard.online = false;
        guard.journals.get_mut("s1").unwrap().extend(turn_entries(
            2,
            4,
            "CATCHUP_Q2",
            "CATCHUP_A2",
        ));
    }

    let workbench = SharedAgentWorkbench::new();
    let wake_dyn: Arc<dyn UiWakeNotifier> = workbench.wake_hub();
    let runtime = {
        let _guard = handle.enter();
        Arc::new(SessionRuntime::spawn_with_mirror(
            "kernel-1",
            connector.clone(),
            Some(mirror.clone()),
        ))
    };
    // Wait until initial retries transition ConnectionState -> Failed (about ~3.1s).
    tok_rt.block_on(async {
        for _ in 0..200 {
            if matches!(
                runtime.inspect(|s| s.connection.clone()),
                ConnectionState::Failed(_)
            ) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    });
    let (controller, run, sidebar_binding) = {
        let _guard = handle.enter();
        let controller = Arc::new(RunController::new(Arc::clone(&runtime)).unwrap());
        let run = RunWorkbenchBinding::new(
            "kernel-1",
            Arc::clone(&runtime),
            Arc::clone(&controller),
            handle.clone(),
            Arc::clone(&wake_dyn),
        );
        let sidebar_binding = SidebarWorkbenchBinding::new(handle.clone(), wake_dyn, None);
        (controller, run, sidebar_binding)
    };
    drop(controller);
    workbench.attach_run_binding(Arc::clone(&run));
    workbench.attach_sidebar_binding(sidebar_binding);

    // Select s1 offline -> verify cached messages readable, read-only banner + Reconnect + Sidebar Retry.
    run.select_session("s1");
    let mut run_s1 = AgentRunContainer::build("agent-run", workbench.clone()).unwrap();
    let mut sidebar_offline =
        SessionSidebarContainer::build("agent-sidebar", workbench.clone()).unwrap();
    measure_and_paint(&mut run_s1);
    measure_and_paint(&mut sidebar_offline);

    let snap_s1 = run.run_snapshot();
    assert!(
        !snap_s1.can_submit,
        "offline cached session must be read-only"
    );
    assert!(
        snap_s1
            .transcript
            .items
            .iter()
            .any(|i| i.kind == TranscriptItemKind::Assistant && i.text.contains("CACHED_A1"))
    );
    let notice = text_of(&mut run_s1, TRANSCRIPT_NOTICE_TEXT_ID).unwrap_or_default();
    assert!(
        notice.contains("offline") && notice.contains("cached history"),
        "notice={notice:?}"
    );
    assert!(has_component(&mut run_s1, TRANSCRIPT_RECONNECT_BTN_ID));
    assert!(!has_component(&mut run_s1, TRANSCRIPT_UNCACHED_PANEL_ID));
    let sb_notice = text_of(&mut sidebar_offline, SIDEBAR_CONNECTION_TEXT_ID).unwrap_or_default();
    assert!(
        sb_notice.contains("offline"),
        "sidebar notice={sb_notice:?}"
    );
    assert!(has_component(&mut sidebar_offline, SIDEBAR_RETRY_BTN_ID));

    // Verify surface action routing for both Sidebar Retry and Transcript Reconnect, plus unconfigured suppression.
    let mut sb_surface = SidebarSurface::default();
    let mut sb_host = ContentHost::new(Content::new(
        tekes_agent_components_ui::SIDEBAR_SHELL_ID,
        tekes_ui_controls::composition::StackContent::vertical(0.0, Vec::new()),
    ))
    .unwrap();
    sb_surface.sync_connection_status(
        &mut sb_host,
        Some(&SidebarConnectionStatus {
            endpoint_id: "kernel-1".into(),
            message: "kernel-1 offline (read-only)".into(),
            can_reconnect: true,
        }),
    );
    let sb_intents = sb_surface.handle_actions(
        &mut sb_host,
        None,
        &[ContentActionRecord {
            action: ContentAction {
                target: SIDEBAR_RETRY_BTN_ID,
                kind: ContentActionKind::Activate,
                source: ContentActionSource::Programmatic,
            },
            mount: 0,
            payload: None,
        }],
    );
    assert!(
        matches!(
            sb_intents.as_slice(),
            [SidebarIntent::ReconnectEndpoint(ep)] if ep == "kernel-1"
        ),
        "unexpected sidebar intents: {sb_intents:?}"
    );

    let mut tr_surface = TranscriptSurface::new();
    let mut tr_host = ContentHost::new(Content::new(
        tekes_agent_components_ui::TRANSCRIPT_ROOT_ID,
        tekes_ui_controls::composition::StackContent::vertical(0.0, Vec::new()),
    ))
    .unwrap();
    let tr_intents = tr_surface.handle_actions(
        &mut tr_host,
        &snap_s1,
        &[ContentActionRecord {
            action: ContentAction {
                target: TRANSCRIPT_RECONNECT_BTN_ID,
                kind: ContentActionKind::Activate,
                source: ContentActionSource::Programmatic,
            },
            mount: 0,
            payload: None,
        }],
    );
    assert!(
        matches!(tr_intents.as_slice(), [TranscriptIntent::Reconnect]),
        "unexpected transcript intents: {tr_intents:?}"
    );
    tr_surface.set_can_reconnect(false);
    tr_surface.sync(
        &mut tr_host,
        &snap_s1,
        &[],
        tekes_agent_components_ui::ResponsiveWidthMode::Expanded,
    );
    assert!(
        tr_host.get(TRANSCRIPT_RECONNECT_BTN_ID).is_none(),
        "Reconnect button must be hidden when can_reconnect is false (e.g., Unconfigured)"
    );

    // Select inventory-only s2 while offline -> honest uncached indicator shown!
    run.select_session("s2");
    assert!(!run.selected_history_cached());
    let mut run_s2 = AgentRunContainer::build("agent-run", workbench.clone()).unwrap();
    measure_and_paint(&mut run_s2);
    let uncached = text_of(&mut run_s2, TRANSCRIPT_UNCACHED_TEXT_ID).unwrap_or_default();
    assert!(
        uncached.contains("not cached locally"),
        "uncached={uncached:?}"
    );

    // Bring endpoint back online, select s1, trigger reconnect -> catches up Turn 2 in exact order!
    run.select_session("s1");
    state.lock().unwrap().online = true;
    run.reconnect();

    tok_rt.block_on(async {
        for _ in 0..200 {
            let caught_up = runtime.inspect(|s| {
                s.connection == ConnectionState::Ready
                    && s.sessions
                        .get("s1")
                        .is_some_and(|p| p.journal_ready && p.entries.len() == 8)
            });
            if caught_up {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    });

    let snap_online = run.run_snapshot();
    assert!(
        snap_online.can_submit,
        "after reconnect s1 must accept submissions"
    );
    let seqs: Vec<i64> = runtime.inspect(|s| s.sessions["s1"].entries.keys().copied().collect());
    assert_eq!(seqs, vec![0, 1, 2, 3, 4, 5, 6, 7]);
    let msgs: Vec<String> = snap_online
        .transcript
        .items
        .iter()
        .filter(|i| i.kind == TranscriptItemKind::Assistant)
        .map(|i| i.text.clone())
        .collect();
    assert_eq!(msgs, vec!["CACHED_A1".to_owned(), "CATCHUP_A2".to_owned()]);

    let mut run_online = AgentRunContainer::build("agent-run", workbench.clone()).unwrap();
    let mut sidebar_online =
        SessionSidebarContainer::build("agent-sidebar", workbench.clone()).unwrap();
    measure_and_paint(&mut run_online);
    measure_and_paint(&mut sidebar_online);
    assert!(!has_component(&mut run_online, TRANSCRIPT_RECONNECT_BTN_ID));
    assert!(!has_component(&mut sidebar_online, SIDEBAR_RETRY_BTN_ID));

    // AppWindow mount + headless render smoke for rebuilt online containers.
    let pres = PresentationOptions::new("agent-run")
        .nav_bar("agent-sidebar")
        .others(OthersOptions::new(vec![]))
        .navigation_targets(vec!["agent-run".into()]);
    let app =
        AppWindow::from_containers(vec![sidebar_online.into(), run_online.into()], pres).unwrap();
    let (_menus, mut hosted) = app.into_window_handler().unwrap();
    if let Ok(mut gpu) = Renderer::new_headless() {
        let _ = hosted
            .render_headless_rgba8(&mut gpu, (1280, 760), 2)
            .unwrap();
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn two_endpoints_with_identical_session_ids_stay_isolated_offline_and_on_partial_reconnect() {
    let tmp = temp_dir("apphost-two-endpoints");
    let mirror = Arc::new(FileProjectionMirror::new(tmp.join("mirror")));
    let proj_a = "/tmp/apphost-ep-alpha";
    let proj_b = "/tmp/apphost-ep-beta";

    let mut sess_a = BTreeMap::new();
    sess_a.insert("shared-42".into(), ("Alpha Thread".into(), proj_a.into()));
    let mut journ_a = BTreeMap::new();
    journ_a.insert(
        "shared-42".into(),
        turn_entries(1, 0, "ALPHA_Q1", "ALPHA_ONLY_BODY"),
    );
    let state_a = Arc::new(Mutex::new(MockState {
        online: true,
        sessions: sess_a,
        journals: journ_a,
    }));
    let conn_a = Arc::new(MockConnector {
        endpoint_id: "ep-alpha".into(),
        host: mock_host(proj_a),
        state: Arc::clone(&state_a),
    });

    let mut sess_b = BTreeMap::new();
    sess_b.insert("shared-42".into(), ("Beta Thread".into(), proj_b.into()));
    let mut journ_b = BTreeMap::new();
    journ_b.insert(
        "shared-42".into(),
        turn_entries(1, 0, "BETA_Q1", "BETA_ONLY_BODY"),
    );
    let state_b = Arc::new(Mutex::new(MockState {
        online: true,
        sessions: sess_b,
        journals: journ_b,
    }));
    let conn_b = Arc::new(MockConnector {
        endpoint_id: "ep-beta".into(),
        host: mock_host(proj_b),
        state: Arc::clone(&state_b),
    });

    let tok_rt = tokio::runtime::Runtime::new().unwrap();
    let handle = tok_rt.handle().clone();

    // Persist both endpoints into the shared mirror directory, each with session_id = "shared-42".
    for (ep, conn, wake_label) in [
        ("ep-alpha", conn_a.clone(), "ALPHA_ONLY_BODY"),
        ("ep-beta", conn_b.clone(), "BETA_ONLY_BODY"),
    ] {
        let (rt, run) = {
            let _guard = handle.enter();
            let rt = Arc::new(SessionRuntime::spawn_with_mirror(
                ep,
                conn,
                Some(mirror.clone()),
            ));
            let ctrl = Arc::new(RunController::new(Arc::clone(&rt)).unwrap());
            let run = RunWorkbenchBinding::new(
                ep,
                Arc::clone(&rt),
                ctrl,
                handle.clone(),
                Arc::new(NoopWake),
            );
            (rt, run)
        };
        tok_rt
            .block_on(rt.wait_ready(Duration::from_secs(5)))
            .unwrap();
        run.open_initial_session("shared-42").unwrap();
        tok_rt.block_on(async {
            for _ in 0..80 {
                if rt.inspect(|s| {
                    s.sessions
                        .get("shared-42")
                        .is_some_and(|p| p.journal_ready && !p.entries.is_empty())
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        assert!(
            run.run_snapshot()
                .transcript
                .items
                .iter()
                .any(|i| i.text.contains(wake_label))
        );
        rt.flush_mirror().unwrap();
        tok_rt.block_on(rt.stop()).unwrap();
    }

    // Take both offline; append Turn 2 to ep-alpha/shared-42 while offline.
    {
        let mut guard_a = state_a.lock().unwrap();
        guard_a.online = false;
        guard_a
            .journals
            .get_mut("shared-42")
            .unwrap()
            .extend(turn_entries(2, 4, "ALPHA_Q2", "ALPHA_CATCHUP_2"));
    }
    state_b.lock().unwrap().online = false;

    let workbench = SharedAgentWorkbench::new();
    let wake_dyn: Arc<dyn UiWakeNotifier> = workbench.wake_hub();
    let (rt_a, rt_b) = {
        let _guard = handle.enter();
        (
            Arc::new(SessionRuntime::spawn_with_mirror(
                "ep-alpha",
                conn_a,
                Some(mirror.clone()),
            )),
            Arc::new(SessionRuntime::spawn_with_mirror(
                "ep-beta",
                conn_b,
                Some(mirror),
            )),
        )
    };
    tok_rt.block_on(async {
        for _ in 0..200 {
            let a_failed = matches!(
                rt_a.inspect(|s| s.connection.clone()),
                ConnectionState::Failed(_)
            );
            let b_failed = matches!(
                rt_b.inspect(|s| s.connection.clone()),
                ConnectionState::Failed(_)
            );
            if a_failed && b_failed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    });

    let (run_a, run_b, sidebar_binding) = {
        let _guard = handle.enter();
        let ctrl_a = Arc::new(RunController::new(Arc::clone(&rt_a)).unwrap());
        let ctrl_b = Arc::new(RunController::new(Arc::clone(&rt_b)).unwrap());
        (
            RunWorkbenchBinding::new(
                "ep-alpha",
                Arc::clone(&rt_a),
                ctrl_a,
                handle.clone(),
                Arc::clone(&wake_dyn),
            ),
            RunWorkbenchBinding::new(
                "ep-beta",
                Arc::clone(&rt_b),
                ctrl_b,
                handle.clone(),
                Arc::clone(&wake_dyn),
            ),
            SidebarWorkbenchBinding::new(handle.clone(), wake_dyn, None),
        )
    };
    workbench.attach_run_binding(Arc::clone(&run_a));
    workbench.attach_run_binding(Arc::clone(&run_b));
    workbench.attach_sidebar_binding(sidebar_binding);

    let addr_a = SessionAddress {
        endpoint_id: "ep-alpha".into(),
        session_id: "shared-42".into(),
    };
    let addr_b = SessionAddress {
        endpoint_id: "ep-beta".into(),
        session_id: "shared-42".into(),
    };
    workbench.select_session(addr_a.clone());
    let snap_a_offline = run_a.run_snapshot();
    assert!(!snap_a_offline.can_submit);
    assert!(
        snap_a_offline
            .transcript
            .items
            .iter()
            .any(|i| i.text.contains("ALPHA_ONLY_BODY"))
    );
    assert!(
        !snap_a_offline
            .transcript
            .items
            .iter()
            .any(|i| i.text.contains("BETA_ONLY_BODY"))
    );

    workbench.select_session(addr_b.clone());
    let snap_b_offline = run_b.run_snapshot();
    assert!(!snap_b_offline.can_submit);
    assert!(
        snap_b_offline
            .transcript
            .items
            .iter()
            .any(|i| i.text.contains("BETA_ONLY_BODY"))
    );
    assert!(
        !snap_b_offline
            .transcript
            .items
            .iter()
            .any(|i| i.text.contains("ALPHA_ONLY_BODY"))
    );

    // Reconnect ONLY ep-alpha while ep-beta stays offline.
    workbench.select_session(addr_a);
    state_a.lock().unwrap().online = true;
    run_a.reconnect();
    tok_rt.block_on(async {
        for _ in 0..200 {
            if rt_a.inspect(|s| {
                s.connection == ConnectionState::Ready
                    && s.sessions
                        .get("shared-42")
                        .is_some_and(|p| p.journal_ready && p.entries.len() == 8)
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    });

    let snap_a_online = run_a.run_snapshot();
    assert!(snap_a_online.can_submit);
    let a_msgs: Vec<String> = snap_a_online
        .transcript
        .items
        .iter()
        .filter(|i| i.kind == TranscriptItemKind::Assistant)
        .map(|i| i.text.clone())
        .collect();
    assert_eq!(
        a_msgs,
        vec!["ALPHA_ONLY_BODY".to_owned(), "ALPHA_CATCHUP_2".to_owned()]
    );

    // ep-beta/shared-42 MUST remain isolated, offline, read-only, with only BETA_ONLY_BODY.
    let snap_b_still = run_b.run_snapshot();
    assert!(!snap_b_still.can_submit);
    let b_msgs: Vec<String> = snap_b_still
        .transcript
        .items
        .iter()
        .filter(|i| i.kind == TranscriptItemKind::Assistant)
        .map(|i| i.text.clone())
        .collect();
    assert_eq!(b_msgs, vec!["BETA_ONLY_BODY".to_owned()]);

    let _ = std::fs::remove_dir_all(&tmp);
}
