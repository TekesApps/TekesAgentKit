//! Integration tests for #19 (`TekesAgentKit#42`): active sidebar body search,
//! hit snippets with project/endpoint context, rapid query debounce/cancellation,
//! pagination (`Show more` & remote `hasMore`), failure retry vs stale-key fencing,
//! local-only scope notice when an endpoint lacks `session.search`, and archived search.

use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tekes_agent_apphost::SharedAgentWorkbench;
use tekes_agent_components_ui::{
    ResponsiveWidthMode, SIDEBAR_LOAD_MORE_BTN_ID, SIDEBAR_ROW_DECOR_BASE, SIDEBAR_SEARCH_ID,
    SIDEBAR_SEARCH_RETRY_BTN_ID, SIDEBAR_SEARCH_STATUS_TEXT_ID, SIDEBAR_SEARCH_TOGGLE_BTN_ID,
    SidebarIntent, SidebarSearchRetryTargetModel, SidebarSearchStatusModel, SidebarSurface,
    SidebarViewModel,
};
use tekes_agent_contract::{
    EndpointCapabilities, EndpointConnector, Error as AgentError, FrameStream, HistoryPage,
    HistoryRequest, HostDescription, Result as AgentResult, SessionAddress, SessionEndpoint,
    StreamTarget, unsupported,
};
use tekes_agent_presentation::RunController;
use tekes_agent_session::SessionRuntime;
use tekes_agent_ui_bindings::{RunWorkbenchBinding, SidebarWorkbenchBinding, UiWakeNotifier};
use tekes_ui_controls::{
    ButtonTextAlign, ButtonTextRenderer, TextSurfaceHost, TextSurfaceTextRenderer,
    composition::{
        AccessibilityAction, ComponentId, ContentAction, ContentActionKind, ContentActionRecord,
        ContentActionSource, ContentEvent, ContentHost, PointerButton, PointerEvent,
        PointerModifiers, PointerPhase, SearchFieldContent, TextContent,
    },
};
use tekes_ui_scene::{Point, Rect, Scene, Size};
use tekes_ui_text::{
    Paragraph, ShapeOptions, TextStyle,
    coretext::{CoreTextFonts, CoreTextShaper},
    traits::Shaper,
};
use tekes_ui_tokens::{Palette, Rgba, Theme, proposal};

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

impl TextSurfaceTextRenderer for TestTextBackend {
    fn push_visible(&mut self, _: &mut Scene, _: &Paragraph, _: Point, _: Rgba, _: Rect) {}
}

impl TextSurfaceHost for TestTextBackend {
    fn shape_surface(
        &mut self,
        text: &str,
        role: proposal::TextRole,
        width: Option<f32>,
    ) -> std::rc::Rc<Paragraph> {
        std::rc::Rc::new(self.0.shape(
            text,
            &TextStyle::system(role.style().size),
            &ShapeOptions {
                width: width.map(f64::from),
                line_spacing: 0.0,
            },
        ))
    }
}

impl ButtonTextRenderer for TestTextBackend {
    fn measure(&mut self, text: &str, role: proposal::TextRole, width: f32) -> Size {
        let p = self.shape_surface(text, role, Some(width));
        Size::new(p.width as f32, p.height as f32)
    }

    fn draw(
        &mut self,
        _: &mut Scene,
        _: &str,
        _: proposal::TextRole,
        _: Rect,
        _: ButtonTextAlign,
        _: Rgba,
    ) {
    }

    fn text_surface_host(&mut self) -> Option<&mut dyn TextSurfaceHost> {
        Some(self)
    }

    fn icon_renderer(&mut self) -> Option<&mut dyn tekes_ui_controls::layout_view::IconRenderer> {
        Some(self)
    }
}

impl tekes_ui_controls::layout_view::IconRenderer for TestTextBackend {
    fn draw_icon(&mut self, _: &mut Scene, _: &str, _: Rect, _: Rgba) {}

    fn prepare_icon(
        &mut self,
        _: &str,
        _: f32,
        _: f32,
        _: Rgba,
    ) -> std::result::Result<
        tekes_ui_controls::composition::IconImage,
        tekes_ui_controls::composition::IconRenderError,
    > {
        Ok(tekes_ui_controls::composition::IconImage::new(
            tekes_ui_scene::ImageId(1),
            std::rc::Rc::new(()),
        ))
    }
}

#[derive(Clone)]
struct SearchSessionSeed {
    id: String,
    title: String,
    workspace_id: String,
    cwd: String,
    body_text: String,
    updated_at_ms: i64,
    archived: bool,
}

struct SearchMockState {
    sessions: Vec<SearchSessionSeed>,
    workspaces: Vec<(String, String, String)>, // (ws_id, title, path)
    fail_search_calls: usize,
    search_has_more: bool,
    recorded_session_queries: Vec<String>,
    recorded_archived_queries: Vec<String>,
}

struct SearchMockConnector {
    endpoint_id: String,
    supports_session_search: bool,
    supports_thread_search: bool,
    state: Arc<Mutex<SearchMockState>>,
    search_calls: Arc<AtomicUsize>,
}

#[async_trait]
impl EndpointConnector for SearchMockConnector {
    async fn connect(&self) -> AgentResult<Arc<dyn SessionEndpoint>> {
        let host: HostDescription = serde_json::from_value(json!({
            "protocolVersion": 4,
            "product": { "name": "sidebar-search-test", "version": "1" },
            "capabilities": [
                "session-journal",
                "session-inventory-sync",
                "workspace-sync",
                "session-control-sync",
                "actionable-sync"
            ],
            "cwd": "/work/alpha",
            "home": "/home",
            "attachedSessions": 0,
            "canOpenPath": false
        }))?;
        Ok(Arc::new(SearchMockEndpoint {
            endpoint_id: self.endpoint_id.clone(),
            supports_session_search: self.supports_session_search,
            supports_thread_search: self.supports_thread_search,
            host,
            state: Arc::clone(&self.state),
            search_calls: Arc::clone(&self.search_calls),
        }))
    }
}

struct SearchMockEndpoint {
    endpoint_id: String,
    supports_session_search: bool,
    supports_thread_search: bool,
    host: HostDescription,
    state: Arc<Mutex<SearchMockState>>,
    search_calls: Arc<AtomicUsize>,
}

#[async_trait]
impl SessionEndpoint for SearchMockEndpoint {
    fn identity(&self) -> &str {
        &self.endpoint_id
    }

    fn host(&self) -> &HostDescription {
        &self.host
    }

    fn capabilities(&self) -> EndpointCapabilities {
        let mut methods = vec!["session.prompt", "session.open", "workspace.list"];
        if self.supports_session_search {
            methods.push("session.search");
        }
        if self.supports_thread_search {
            methods.push("thread.search");
        }
        EndpointCapabilities::methods(&methods)
    }

    async fn follow(&self, target: StreamTarget) -> AgentResult<FrameStream> {
        let state = self.state.lock().unwrap();
        let value = match target {
            StreamTarget::SessionInventory => {
                let items: Vec<Value> = state
                    .sessions
                    .iter()
                    .filter(|s| !s.archived)
                    .map(|s| {
                        json!({
                            "sessionId": s.id,
                            "title": s.title,
                            "workspaceId": s.workspace_id,
                            "cwd": s.cwd,
                            "running": false,
                            "blank": false,
                            "updatedAt": s.updated_at_ms,
                            "projections": { "asOfSeq": 0, "values": {} }
                        })
                    })
                    .collect();
                let archived_ids: Vec<String> = state
                    .sessions
                    .iter()
                    .filter(|s| s.archived)
                    .map(|s| s.id.clone())
                    .collect();
                json!({
                    "type": "baseline",
                    "generation": "g1",
                    "snapshot": {
                        "items": items,
                        "archivedSessionIds": archived_ids,
                    }
                })
            }
            StreamTarget::WorkspaceInventory => {
                let workspaces: Vec<Value> = state
                    .workspaces
                    .iter()
                    .map(|(id, title, path)| {
                        json!({
                            "workspaceId": id,
                            "title": title,
                            "path": path,
                        })
                    })
                    .collect();
                let archived_ids: Vec<String> = state
                    .sessions
                    .iter()
                    .filter(|s| s.archived)
                    .map(|s| s.id.clone())
                    .collect();
                json!({
                    "type": "baseline",
                    "generation": "g1",
                    "snapshot": {
                        "items": workspaces,
                        "archivedSessionIds": archived_ids,
                        "pinnedSessionIds": [],
                    }
                })
            }
            StreamTarget::SessionControl => json!({
                "type": "baseline",
                "generation": "g1",
                "snapshot": { "queues": [], "jobs": [], "projections": [] }
            }),
            StreamTarget::Actionables => json!({
                "type": "reset",
                "generation": "g1"
            }),
            StreamTarget::SessionJournal { address, .. } => {
                let body = state
                    .sessions
                    .iter()
                    .find(|s| s.id == address.session_id)
                    .map(|s| s.body_text.clone())
                    .unwrap_or_default();
                json!({
                    "type": "snapshot",
                    "snapshot": {
                        "sessionId": address.session_id,
                        "generation": "g1",
                        "throughSequence": 0,
                        "windowLimit": 50,
                        "entries": [{
                            "event": {
                                "type": "assistant/message",
                                "seq": 0,
                                "time": 1_760_000_000_000.0,
                                "data": {
                                    "turn": 1,
                                    "step": 1,
                                    "message": {
                                        "id": "m-0",
                                        "content": [{ "type": "text", "text": body }]
                                    }
                                }
                            }
                        }],
                        "hasMoreBefore": false
                    }
                })
            }
            StreamTarget::SessionConversation { .. } => {
                return Err(unsupported("unused stream"));
            }
        };
        Ok(Box::pin(
            stream::once(async { Ok(value) }).chain(stream::pending()),
        ))
    }

    async fn history_page(&self, _: HistoryRequest) -> AgentResult<HistoryPage> {
        Err(unsupported("unused"))
    }

    async fn respond(&self, _: &str, _: i64, _: Value) -> AgentResult<()> {
        Ok(())
    }

    async fn call(&self, method: &str, payload: Value, _rpc_id: &str) -> AgentResult<Value> {
        match method {
            "session.search" => {
                if !self.supports_session_search {
                    return Err(unsupported("session.search unsupported"));
                }
                self.search_calls.fetch_add(1, Ordering::SeqCst);
                let query = payload["query"].as_str().unwrap_or("").trim().to_owned();
                let mut state = self.state.lock().unwrap();
                state.recorded_session_queries.push(query.clone());
                if state.fail_search_calls > 0 {
                    state.fail_search_calls -= 1;
                    return Err(AgentError::Transport("transient search timeout".into()));
                }
                let q_lower = query.to_lowercase();
                let mut items = Vec::new();
                for s in &state.sessions {
                    let body_lower = s.body_text.to_lowercase();
                    if let Some(pos) = body_lower.find(&q_lower) {
                        let start = pos.saturating_sub(18);
                        let end = (pos + q_lower.len() + 18).min(s.body_text.len());
                        let snippet = format!("…{}…", &s.body_text[start..end]);
                        items.push(json!({
                            "sessionId": s.id,
                            "snippet": snippet,
                        }));
                    } else if s.title.to_lowercase().contains(&q_lower) {
                        items.push(json!({
                            "sessionId": s.id,
                            "snippet": s.title,
                        }));
                    }
                }
                Ok(json!({
                    "items": items,
                    "hasMore": state.search_has_more,
                }))
            }
            "thread.search" => {
                if !self.supports_thread_search {
                    return Err(unsupported("thread.search unsupported"));
                }
                let query = payload["query"].as_str().unwrap_or("").trim().to_owned();
                let mut state = self.state.lock().unwrap();
                state.recorded_archived_queries.push(query.clone());
                let q_lower = query.to_lowercase();
                let results: Vec<Value> = state
                    .sessions
                    .iter()
                    .filter(|s| {
                        s.archived
                            && (s.title.to_lowercase().contains(&q_lower)
                                || s.body_text.to_lowercase().contains(&q_lower))
                    })
                    .map(|s| {
                        json!({
                            "session_id": s.id,
                            "title": s.title,
                            "updated_at": "2026-12-01T10:00:00Z",
                            "archived": true,
                        })
                    })
                    .collect();
                Ok(json!({
                    "results": results,
                    "reachedEnd": true,
                }))
            }
            "session.open" => {
                let sid = payload["sessionId"].as_str().unwrap_or("").to_owned();
                Ok(json!({ "sessionId": sid }))
            }
            _ => Err(unsupported("unused mock rpc")),
        }
    }

    async fn close(&self) {}
}

fn collect_row_texts(host: &ContentHost) -> Vec<String> {
    let mut out = Vec::new();
    for id in SIDEBAR_ROW_DECOR_BASE..SIDEBAR_ROW_DECOR_BASE + 512 {
        if let Some(txt) = host
            .get(ComponentId(id))
            .and_then(|c| c.component::<TextContent>())
        {
            out.push(txt.text().to_owned());
        }
    }
    out
}

fn render_sidebar(
    host: &mut ContentHost,
    surface: &mut SidebarSurface,
    text: &mut TestTextBackend,
    sidebar_binding: &SidebarWorkbenchBinding,
    selected_session: Option<SessionAddress>,
) {
    let status = sidebar_binding
        .search_status()
        .map(|s| SidebarSearchStatusModel {
            query: s.query,
            searching: s.searching,
            has_more_remote: s.has_more_remote,
            retryable_failures: s
                .retryable_failures
                .into_iter()
                .map(|t| SidebarSearchRetryTargetModel {
                    endpoint_id: t.endpoint_id,
                    endpoint_label: t.endpoint_label,
                    message: t.message,
                    key: t.key,
                })
                .collect(),
            local_only_endpoints: s.local_only_endpoints,
            body_search_endpoints: s.body_search_endpoints,
            body_hit_count: s.body_hit_count,
        });
    surface.sync_search_status(host, status.as_ref());
    let vm = SidebarViewModel {
        projection: sidebar_binding.projection(),
        selected_session,
        show_endpoint_badges: sidebar_binding.endpoint_count() > 1,
    };
    surface.sync(host, &vm, ResponsiveWidthMode::Expanded);
    render_host(host, text);
}

fn render_host(host: &mut ContentHost, text: &mut TestTextBackend) {
    let rect = Rect::new(0.0, 0.0, 320.0, 720.0);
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
fn sidebar_search_publishes_only_committed_input() {
    let mut host = ContentHost::new(SidebarSurface::build_content()).unwrap();
    host.set_window_active(true);
    host.set_action_events(true);
    let mut surface = SidebarSurface::new();
    let mut text = TestTextBackend::new();
    render_host(&mut host, &mut text);
    host.accessibility_action(
        SIDEBAR_SEARCH_TOGGLE_BTN_ID,
        None,
        AccessibilityAction::Press,
    );
    let records = host.drain_action_records();
    surface.handle_actions(&mut host, None, &records);
    render_host(&mut host, &mut text);
    host.focus(Some(SIDEBAR_SEARCH_ID), true);

    let mut edit = |host: &mut ContentHost, event: ContentEvent, expected: Option<&str>| {
        assert!(host.event(&event).consumed);
        let records = host.drain_action_records();
        let intents = surface.handle_actions(host, None, &records);
        if let Some(query) = expected {
            assert_eq!(intents, [SidebarIntent::SearchChanged(query.into())]);
        } else {
            assert!(intents.is_empty(), "{event:?}: {intents:?}");
        }
        assert!(surface.handle_actions(host, None, &[]).is_empty());
    };
    let commit = |text: &str| ContentEvent::Commit {
        text: text.into(),
        replacement: None,
    };
    let preedit = |text: &str| {
        let end = text.encode_utf16().count();
        ContentEvent::Preedit {
            text: text.into(),
            selection: end..end,
            clauses: Vec::new(),
            replacement: None,
        }
    };

    edit(&mut host, commit("A😀B"), Some("A😀B"));
    render_host(&mut host, &mut text);
    assert!(
        host.accessibility_action(
            SIDEBAR_SEARCH_ID,
            None,
            AccessibilityAction::SetSelection(1..3)
        )
        .consumed
    );
    edit(&mut host, preedit("ni"), None);
    edit(&mut host, preedit("nihao"), None);
    edit(&mut host, preedit(""), None);
    let field = host
        .get(SIDEBAR_SEARCH_ID)
        .unwrap()
        .component::<SearchFieldContent>()
        .unwrap();
    assert_eq!(field.query(), "A😀B");
    assert_eq!(field.input().selection(), 1..3);
    assert_eq!(field.input().marked(), None);

    edit(&mut host, preedit("nihao"), None);
    edit(&mut host, commit("你好"), Some("A你好B"));
    edit(&mut host, commit("!"), Some("A你好!B"));
    edit(&mut host, preedit("x"), None);
    edit(&mut host, ContentEvent::Unmark, Some("A你好!xB"));
    edit(
        &mut host,
        ContentEvent::Commit {
            text: String::new(),
            replacement: Some(0..6),
        },
        Some(""),
    );
}

async fn wait_runtime_ready(runtime: &SessionRuntime) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if runtime.inspect(|s| {
                s.connection == tekes_agent_session::ConnectionState::Ready && s.ready()
            }) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("runtime ready timeout");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn body_search_snippets_pagination_retry_local_scope_and_archived_flow() {
    let rt = tokio::runtime::Handle::current();
    let wake: Arc<dyn UiWakeNotifier> = Arc::new(NoopWake);

    let alpha_state = Arc::new(Mutex::new(SearchMockState {
        workspaces: vec![
            ("ws-a".into(), "Project Alpha".into(), "/work/alpha".into()),
            ("ws-b".into(), "Project Beta".into(), "/work/beta".into()),
        ],
        sessions: vec![
            SearchSessionSeed {
                id: "s-alpha-1".into(),
                title: "Shared Incident Review".into(),
                workspace_id: "ws-a".into(),
                cwd: "/work/alpha".into(),
                body_text: "Discussed cobalt-prism-404 and shared-page-token in log".into(),
                updated_at_ms: 1_760_000_500_000,
                archived: false,
            },
            SearchSessionSeed {
                id: "s-beta-1".into(),
                title: "Shared Incident Review".into(),
                workspace_id: "ws-b".into(),
                cwd: "/work/beta".into(),
                body_text: "Root cause amber-zephyr-719 and shared-page-token verified".into(),
                updated_at_ms: 1_760_000_400_000,
                archived: false,
            },
            SearchSessionSeed {
                id: "s-alpha-2".into(),
                title: "Third Hit Thread".into(),
                workspace_id: "ws-a".into(),
                cwd: "/work/alpha".into(),
                body_text: "Another hit for shared-page-token during rollout".into(),
                updated_at_ms: 1_760_000_300_000,
                archived: false,
            },
            SearchSessionSeed {
                id: "s-arch-1".into(),
                title: "Archived Incident 888".into(),
                workspace_id: "ws-a".into(),
                cwd: "/work/alpha".into(),
                body_text: "Historical archived-needle-888 resolution".into(),
                updated_at_ms: 1_760_000_200_000,
                archived: true,
            },
        ],
        fail_search_calls: 0,
        search_has_more: false,
        recorded_session_queries: Vec::new(),
        recorded_archived_queries: Vec::new(),
    }));
    let alpha_calls = Arc::new(AtomicUsize::new(0));
    let alpha_runtime = Arc::new(SessionRuntime::spawn(
        "ep-kernel",
        Arc::new(SearchMockConnector {
            endpoint_id: "ep-kernel".into(),
            supports_session_search: true,
            supports_thread_search: true,
            state: Arc::clone(&alpha_state),
            search_calls: Arc::clone(&alpha_calls),
        }),
    ));
    let alpha_ctrl = Arc::new(RunController::new(Arc::clone(&alpha_runtime)).unwrap());
    let alpha_run = RunWorkbenchBinding::new(
        "ep-kernel",
        Arc::clone(&alpha_runtime),
        alpha_ctrl,
        rt.clone(),
        Arc::clone(&wake),
    );
    alpha_run.select_session("s-alpha-1");

    let remote_state = Arc::new(Mutex::new(SearchMockState {
        workspaces: vec![("ws-r".into(), "Remote Repo".into(), "/remote/repo".into())],
        sessions: vec![SearchSessionSeed {
            id: "s-remote-1".into(),
            title: "Shared Incident Review".into(),
            workspace_id: "ws-r".into(),
            cwd: "/remote/repo".into(),
            body_text: "Contains remote-flaky-needle-99 diagnostic".into(),
            updated_at_ms: 1_760_000_450_000,
            archived: false,
        }],
        fail_search_calls: 0,
        search_has_more: true,
        recorded_session_queries: Vec::new(),
        recorded_archived_queries: Vec::new(),
    }));
    let remote_calls = Arc::new(AtomicUsize::new(0));
    let remote_runtime = Arc::new(SessionRuntime::spawn(
        "ep-remote",
        Arc::new(SearchMockConnector {
            endpoint_id: "ep-remote".into(),
            supports_session_search: true,
            supports_thread_search: false,
            state: Arc::clone(&remote_state),
            search_calls: Arc::clone(&remote_calls),
        }),
    ));
    let remote_ctrl = Arc::new(RunController::new(Arc::clone(&remote_runtime)).unwrap());
    let remote_run = RunWorkbenchBinding::new(
        "ep-remote",
        Arc::clone(&remote_runtime),
        remote_ctrl,
        rt.clone(),
        Arc::clone(&wake),
    );

    let legacy_state = Arc::new(Mutex::new(SearchMockState {
        workspaces: vec![("ws-l".into(), "Legacy Project".into(), "/legacy/app".into())],
        sessions: vec![SearchSessionSeed {
            id: "s-legacy-1".into(),
            title: "Legacy Title Match".into(),
            workspace_id: "ws-l".into(),
            cwd: "/legacy/app".into(),
            body_text: "Body text never searched remotely".into(),
            updated_at_ms: 1_760_000_350_000,
            archived: false,
        }],
        fail_search_calls: 0,
        search_has_more: false,
        recorded_session_queries: Vec::new(),
        recorded_archived_queries: Vec::new(),
    }));
    let legacy_calls = Arc::new(AtomicUsize::new(0));
    let legacy_runtime = Arc::new(SessionRuntime::spawn(
        "ep-legacy",
        Arc::new(SearchMockConnector {
            endpoint_id: "ep-legacy".into(),
            supports_session_search: false,
            supports_thread_search: false,
            state: Arc::clone(&legacy_state),
            search_calls: Arc::clone(&legacy_calls),
        }),
    ));
    let legacy_ctrl = Arc::new(RunController::new(Arc::clone(&legacy_runtime)).unwrap());
    let legacy_run = RunWorkbenchBinding::new(
        "ep-legacy",
        Arc::clone(&legacy_runtime),
        legacy_ctrl,
        rt.clone(),
        Arc::clone(&wake),
    );

    wait_runtime_ready(&alpha_runtime).await;
    wait_runtime_ready(&remote_runtime).await;
    wait_runtime_ready(&legacy_runtime).await;

    let workbench = SharedAgentWorkbench::new();
    let sidebar_binding = SidebarWorkbenchBinding::new(rt.clone(), Arc::clone(&wake), None);
    workbench.attach_sidebar_binding(Arc::clone(&sidebar_binding));
    workbench.attach_run_binding(Arc::clone(&alpha_run));
    workbench.attach_run_binding(Arc::clone(&remote_run));
    workbench.attach_run_binding(Arc::clone(&legacy_run));
    sidebar_binding.register_endpoint_run("Native Kernel", "native", Arc::clone(&alpha_run));
    sidebar_binding.register_endpoint_run("Flaky Remote", "dsh", Arc::clone(&remote_run));
    sidebar_binding.register_endpoint_run("Legacy Local", "pi", Arc::clone(&legacy_run));

    let mut host = ContentHost::new(SidebarSurface::build_content()).unwrap();
    host.set_window_active(true);
    host.set_action_events(true);
    let mut surface = SidebarSurface::new();
    let mut text = TestTextBackend::new();

    // 1. Rapid edits inside 250ms debounce: first "cobalt-prism-404", quickly superseded by "amber-zephyr-719".
    sidebar_binding.set_search_query("cobalt-prism-404".into());
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    sidebar_binding.set_search_query("amber-zephyr-719".into());

    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if let Some(status) = sidebar_binding.search_status()
                && !status.searching
                && status.query == "amber-zephyr-719"
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    // Debounce cancelled "cobalt-prism-404", so only "amber-zephyr-719" hit the backend.
    assert_eq!(
        alpha_state.lock().unwrap().recorded_session_queries,
        vec!["amber-zephyr-719".to_owned()]
    );
    let proj = sidebar_binding.projection();
    assert_eq!(proj.groups.len(), 1);
    assert_eq!(proj.groups[0].label, "Project Beta");
    assert_eq!(proj.groups[0].items.len(), 1);
    assert_eq!(proj.groups[0].items[0].address.session_id, "s-beta-1");
    assert!(
        proj.groups[0].items[0]
            .search_snippet
            .as_deref()
            .unwrap_or("")
            .contains("amber-zephyr-719")
    );

    render_sidebar(
        &mut host,
        &mut surface,
        &mut text,
        &sidebar_binding,
        workbench.active_session(),
    );
    let texts = collect_row_texts(&host);
    assert!(
        texts
            .iter()
            .any(|t| t.contains("Project Beta · Native Kernel")),
        "missing metadata line in row texts: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("amber-zephyr-719")),
        "missing snippet line in row texts: {texts:?}"
    );

    // Click rendered hit row -> jumps active session to s-beta-1.
    let list_id = surface.group_list_ids()[0];
    let hit_frame = host.get(list_id).unwrap().frame();
    let click_point = Point::new(hit_frame.origin.x + 20.0, hit_frame.origin.y + 12.0);
    let _ = host.event_with_text(
        &ContentEvent::Pointer(PointerEvent {
            position: click_point,
            phase: PointerPhase::Down,
            button: Some(PointerButton::Primary),
            modifiers: PointerModifiers::default(),
            click_count: 1,
        }),
        &mut text,
    );
    let _ = host
        .event_with_text(
            &ContentEvent::Pointer(PointerEvent {
                position: click_point,
                phase: PointerPhase::Up,
                button: Some(PointerButton::Primary),
                modifiers: PointerModifiers::default(),
                click_count: 1,
            }),
            &mut text,
        )
        .unwrap();
    let actions = host.drain_action_records();
    for intent in surface.handle_actions(&mut host, workbench.active_session().as_ref(), &actions) {
        if let SidebarIntent::SelectSession(addr) = intent {
            workbench.select_session(addr);
        }
    }
    assert_eq!(
        workbench.active_session(),
        Some(SessionAddress {
            endpoint_id: "ep-kernel".into(),
            session_id: "s-beta-1".into(),
        })
    );

    // 2. Pagination: set page_size = 2 across 3 active matches for "shared-page-token".
    sidebar_binding.set_page_size(2);
    sidebar_binding.set_search_query("shared-page-token".into());
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if let Some(status) = sidebar_binding.search_status()
                && !status.searching
                && status.body_hit_count == 3
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let paged = sidebar_binding.projection();
    assert_eq!(paged.total_active_count, 3);
    assert_eq!(paged.visible_active_count, 2);
    assert!(paged.has_more_items);
    render_sidebar(
        &mut host,
        &mut surface,
        &mut text,
        &sidebar_binding,
        workbench.active_session(),
    );
    let load_more_mount = host
        .get(SIDEBAR_LOAD_MORE_BTN_ID)
        .expect("Show more button mounted")
        .mount_identity();
    let load_more_intents = surface.handle_actions(
        &mut host,
        workbench.active_session().as_ref(),
        &[ContentActionRecord {
            action: ContentAction {
                target: SIDEBAR_LOAD_MORE_BTN_ID,
                kind: ContentActionKind::Activate,
                source: ContentActionSource::Pointer,
            },
            mount: load_more_mount,
            payload: None,
        }],
    );
    for intent in load_more_intents {
        if let SidebarIntent::LoadMore = intent {
            sidebar_binding.load_more();
        }
    }
    assert_eq!(sidebar_binding.projection().visible_active_count, 3);
    assert!(!sidebar_binding.projection().has_more_items);
    assert_eq!(workbench.active_session().unwrap().session_id, "s-beta-1");

    // 3. Failure + retry + remote hasMore + local-only unsupported scope note.
    remote_state.lock().unwrap().fail_search_calls = 1;
    sidebar_binding.set_search_query("remote-flaky-needle-99".into());
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if let Some(status) = sidebar_binding.search_status()
                && !status.searching
                && !status.retryable_failures.is_empty()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let failed_status = sidebar_binding.search_status().unwrap();
    assert_eq!(failed_status.retryable_failures.len(), 1);
    assert_eq!(failed_status.retryable_failures[0].endpoint_id, "ep-remote");
    assert_eq!(
        failed_status.local_only_endpoints,
        vec!["Legacy Local".to_owned()]
    );
    render_sidebar(
        &mut host,
        &mut surface,
        &mut text,
        &sidebar_binding,
        workbench.active_session(),
    );
    let retry_mount = host
        .get(SIDEBAR_SEARCH_RETRY_BTN_ID)
        .expect("Retry search button mounted")
        .mount_identity();
    let status_text = host
        .get(SIDEBAR_SEARCH_STATUS_TEXT_ID)
        .and_then(|c| c.component::<TextContent>())
        .map(|t| t.text().to_owned())
        .unwrap_or_default();
    assert!(status_text.contains("Flaky Remote search failed"));
    assert!(status_text.contains("Legacy Local"));

    // Stale retry key must be rejected.
    let mut stale_key = failed_status.retryable_failures[0].key.clone();
    stale_key.generation += 99;
    assert!(!sidebar_binding.retry_search("ep-remote", &stale_key));

    // Real retry button recovers remote hit and surfaces hasMore notice.
    let retry_intents = surface.handle_actions(
        &mut host,
        workbench.active_session().as_ref(),
        &[ContentActionRecord {
            action: ContentAction {
                target: SIDEBAR_SEARCH_RETRY_BTN_ID,
                kind: ContentActionKind::Activate,
                source: ContentActionSource::Pointer,
            },
            mount: retry_mount,
            payload: None,
        }],
    );
    for intent in retry_intents {
        if let SidebarIntent::RetrySearch(targets) = intent {
            for (ep, key) in targets {
                assert!(sidebar_binding.retry_search(&ep, &key));
            }
        }
    }
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if let Some(status) = sidebar_binding.search_status()
                && !status.searching
                && status.retryable_failures.is_empty()
                && status.body_hit_count == 1
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let recovered = sidebar_binding.projection();
    assert_eq!(recovered.groups.len(), 1);
    assert_eq!(
        recovered.groups[0].items[0].address.endpoint_id,
        "ep-remote"
    );
    assert_eq!(
        recovered.groups[0].items[0].address.session_id,
        "s-remote-1"
    );
    render_sidebar(
        &mut host,
        &mut surface,
        &mut text,
        &sidebar_binding,
        workbench.active_session(),
    );
    assert!(host.get(SIDEBAR_SEARCH_RETRY_BTN_ID).is_none());
    let has_more_status = host
        .get(SIDEBAR_SEARCH_STATUS_TEXT_ID)
        .and_then(|c| c.component::<TextContent>())
        .map(|t| t.text().to_owned())
        .unwrap_or_default();
    assert!(has_more_status.contains("More matches are available. Refine your search."));
    assert_eq!(legacy_calls.load(Ordering::SeqCst), 0);

    // Unsupported endpoint keeps local title filter with explicit local-only scope notice.
    remote_state.lock().unwrap().search_has_more = false;
    sidebar_binding.set_search_query("Legacy Title".into());
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if let Some(status) = sidebar_binding.search_status()
                && !status.searching
                && status.query == "Legacy Title"
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let legacy_proj = sidebar_binding.projection();
    assert_eq!(legacy_proj.groups.len(), 1);
    assert_eq!(
        legacy_proj.groups[0].items[0].address.session_id,
        "s-legacy-1"
    );
    assert_eq!(legacy_proj.groups[0].items[0].search_snippet, None);
    render_sidebar(
        &mut host,
        &mut surface,
        &mut text,
        &sidebar_binding,
        workbench.active_session(),
    );
    assert!(host.get(SIDEBAR_SEARCH_RETRY_BTN_ID).is_none());

    // 4. Archived search via show_archived + thread.search & session.search.
    sidebar_binding.set_show_archived(true);
    sidebar_binding.set_search_query("archived-needle-888".into());
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if let Some(status) = sidebar_binding.search_status()
                && !status.searching
                && status.query == "archived-needle-888"
                && !alpha_state
                    .lock()
                    .unwrap()
                    .recorded_archived_queries
                    .is_empty()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let arch_proj = sidebar_binding.projection();
    assert!(arch_proj.groups.is_empty());
    let arch_group = arch_proj.archived.expect("archived group visible");
    assert_eq!(arch_group.items.len(), 1);
    assert_eq!(arch_group.items[0].address.session_id, "s-arch-1");
    assert!(
        arch_group.items[0]
            .search_snippet
            .as_deref()
            .unwrap_or("")
            .contains("archived-needle-888")
    );
}
