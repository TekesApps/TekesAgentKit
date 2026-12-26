//! Tests for #16: switching real projects per session, empty local workspaces,
//! Composer pre-submit NewThread project picker, draft retargeting, and session.create cwd.

use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tekes_agent_apphost::{
    AgentRunContainer, ArtifactViewerContainer, SessionSidebarContainer, SharedAgentWorkbench,
    WorkspaceFilesContainer,
};
use tekes_agent_components_ui::{
    ARTIFACT_CODE_EDITOR_ID, ARTIFACT_HEADER_ID, COMPOSER_DRAFT_PROJECT_MENU_ID,
    COMPOSER_DRAFT_PROJECT_ROW_ID, COMPOSER_EDITOR_ID, FILES_HEADER_ID, FILES_TREE_ID,
    ResponsiveWidthMode, SIDEBAR_OPEN_PROJECT_BTN_ID, SidebarIntent, SidebarSurface,
    SidebarViewModel,
};
use tekes_agent_contract::{
    EndpointCapabilities, EndpointConnector, FrameStream, HistoryPage, HistoryRequest,
    HostDescription, Result as AgentResult, SessionAddress, SessionEndpoint, StreamTarget,
    WorkspaceServiceEndpoint, unsupported,
};
use tekes_agent_presentation::{ComposerDestination, RunController, SidebarGroupKey};
use tekes_agent_session::SessionRuntime;
use tekes_agent_ui_bindings::{
    ReadOnlyFsWorkspaceEndpoint, RunWorkbenchBinding, SidebarWorkbenchBinding, UiWakeNotifier,
    WorkspaceBinding,
};
use tekes_ui_controls::composition::{
    AccessibilityAction, ContentHost, MenuContent, TextContent, TextFieldContent, TreeContent,
};
use tokio::sync::broadcast;

struct TestSessionState {
    sessions: BTreeMap<String, (String, String)>, // sid -> (title, cwd)
    creates: Vec<Value>,
    next_id: u64,
    inventory_tx: broadcast::Sender<Value>,
}

struct ProjectSwitchEndpoint {
    id: String,
    host: HostDescription,
    state: Arc<Mutex<TestSessionState>>,
    approvals: std::sync::mpsc::Sender<Value>,
    approval_policy: Value,
    approval_reply: Mutex<Option<tokio::sync::oneshot::Receiver<AgentResult<Value>>>>,
}

struct ProjectSwitchConnector(Arc<ProjectSwitchEndpoint>);

#[async_trait]
impl EndpointConnector for ProjectSwitchConnector {
    async fn connect(&self) -> AgentResult<Arc<dyn SessionEndpoint>> {
        Ok(Arc::clone(&self.0) as Arc<dyn SessionEndpoint>)
    }
}

#[async_trait]
impl SessionEndpoint for ProjectSwitchEndpoint {
    fn identity(&self) -> &str {
        &self.id
    }

    fn host(&self) -> &HostDescription {
        &self.host
    }

    fn capabilities(&self) -> EndpointCapabilities {
        let mut caps = EndpointCapabilities::default();
        caps.methods.extend([
            "session.create".to_owned(),
            "session.prompt".to_owned(),
            "session.selectModel".to_owned(),
            "approvals.select".to_owned(),
            "approvals.policy".to_owned(),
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
                let sid = address.session_id;
                let snap = json!({
                    "type": "snapshot",
                    "snapshot": {
                        "sessionId": sid,
                        "generation": "g1",
                        "throughSequence": 0,
                        "windowLimit": 200,
                        "entries": [],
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
            "session.create" => {
                let mut guard = self.state.lock().unwrap();
                guard.next_id += 1;
                let sid = payload
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("sess-created-{}", guard.next_id));
                let cwd = payload
                    .get("execution")
                    .and_then(|e| e.get("cwd"))
                    .and_then(Value::as_str)
                    .or_else(|| payload.get("cwd").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_owned();
                guard.creates.push(payload);
                guard
                    .sessions
                    .insert(sid.clone(), ("Created Session".to_owned(), cwd.clone()));
                let items: Vec<Value> = guard
                    .sessions
                    .iter()
                    .map(|(id, (title, c))| {
                        json!({
                            "sessionId": id,
                            "title": title,
                            "cwd": c,
                            "status": "idle",
                            "running": false,
                            "blank": false,
                            "updatedAt": 1_760_000_001_000_i64
                        })
                    })
                    .collect();
                let _ = guard.inventory_tx.send(json!({
                    "type": "baseline",
                    "generation": format!("g-{}", guard.next_id + 1),
                    "snapshot": { "items": items }
                }));
                Ok(json!({ "sessionId": sid }))
            }
            "session.prompt" => Ok(json!({ "accepted": true })),
            "session.selectModel" => Ok(json!({ "ok": true })),
            "approvals.policy" => Ok(self.approval_policy.clone()),
            "approvals.select" => {
                let reply = self.approval_reply.lock().unwrap().take();
                self.approvals.send(payload).unwrap();
                if let Some(reply) = reply {
                    return reply.await.unwrap();
                }
                Ok(json!({ "ok": true }))
            }
            "models.list" | "approvals.get" => Err(unsupported("optional")),
            _ => Err(unsupported(method)),
        }
    }

    async fn close(&self) {}
}

fn project_endpoint(
    canon_a: &str,
    canon_b: &str,
    tmp_root: &std::path::Path,
) -> (Arc<ProjectSwitchEndpoint>, std::sync::mpsc::Receiver<Value>) {
    let (inventory_tx, _) = broadcast::channel(16);
    let mut initial_sessions = BTreeMap::new();
    initial_sessions.insert(
        "sess-a".to_owned(),
        ("Session A".to_owned(), canon_a.to_owned()),
    );
    initial_sessions.insert(
        "sess-b".to_owned(),
        ("Session B".to_owned(), canon_b.to_owned()),
    );
    let state = Arc::new(Mutex::new(TestSessionState {
        sessions: initial_sessions,
        creates: Vec::new(),
        next_id: 0,
        inventory_tx,
    }));
    let (approvals, receiver) = std::sync::mpsc::channel();
    let endpoint = Arc::new(ProjectSwitchEndpoint {
        id: "kernel-main".to_owned(),
        host: serde_json::from_value(json!({
            "protocolVersion": 4,
            "product": { "name": "Kernel", "version": "0.9.24" },
            "capabilities": [
                "session-journal",
                "actionable-sync",
                "session-control-sync",
                "session-inventory-sync"
            ],
            "cwd": canon_a,
            "home": tmp_root.to_string_lossy(),
            "attachedSessions": 0,
            "canOpenPath": true
        }))
        .unwrap(),
        state,
        approvals,
        approval_reply: Mutex::new(None),
        approval_policy: json!({"threadLevel": [
            {"value": "workspace-write", "title": "Workspace Write"},
            {"value": "read-only", "title": "Full Access"},
            {"value": "danger-full-access", "title": "Unrestricted"}
        ]}),
    });

    (endpoint, receiver)
}

fn approval_workbench(
    endpoint: Arc<ProjectSwitchEndpoint>,
) -> (
    tokio::runtime::Runtime,
    SharedAgentWorkbench,
    Arc<RunWorkbenchBinding>,
) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let wb = SharedAgentWorkbench::new();
    let run = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            "kernel-main",
            Arc::new(ProjectSwitchConnector(endpoint)),
        ));
        runtime.wait_ready(Duration::from_secs(5)).await.unwrap();
        let controller = Arc::new(RunController::new(Arc::clone(&runtime)).unwrap());
        RunWorkbenchBinding::new(
            "kernel-main",
            runtime,
            controller,
            rt.handle().clone(),
            wb.wake_hub(),
        )
    });
    wb.attach_run_binding(Arc::clone(&run));
    (rt, wb, run)
}

#[test]
fn draft_permissions_do_not_follow_the_previous_project() {
    let target = |name: &str| tekes_agent_ui_bindings::DraftProjectTarget {
        endpoint_id: "kernel-main".into(),
        workspace_id: format!("ws-{name}"),
        cwd: format!("/{name}"),
        label: name.into(),
        is_remote: false,
    };
    for (prior, saved, expected) in [
        ("danger-full-access", None, Some("workspace-write")),
        ("danger-full-access", Some("read-only"), Some("read-only")),
        ("allow-tools", None, None),
    ] {
        let (mut endpoint, approvals) = project_endpoint("/a", "/b", std::path::Path::new("/"));
        if prior == "allow-tools" {
            Arc::get_mut(&mut endpoint).unwrap().approval_policy = json!({"threadLevel": [
                {"value":"allow-tools"}, {"value":"ask-tools"}, {"value":"deny-tools"}
            ]});
        }
        let (_rt, wb, run) = approval_workbench(endpoint);
        run.begin_new_thread_draft(target("a"));
        run.refresh_controls_blocking();
        wb.set_full_access_confirmation(|| true);
        wb.request_approval_mode(prior);
        assert_eq!(run.selected_approval_value().as_deref(), Some(prior));
        if let Some(mode) = saved {
            run.set_project_approval_mode("/b", mode);
        }
        run.begin_new_thread_draft(target("b"));
        assert_eq!(run.selected_approval_value().as_deref(), expected);
        run.refresh_controls_blocking();
        assert_eq!(run.selected_approval_value().as_deref(), expected);
        assert_eq!(run.project_approval_mode("/a").as_deref(), Some(prior));
        assert_eq!(run.project_approval_mode("/b").as_deref(), saved);
        let Some(expected) = expected else { continue };
        let dest = run.current_destination().unwrap();
        run.set_draft_text(&dest, "Draft B".into());
        run.submit_destination(&dest);
        let call = approvals.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            call,
            json!({"sessionId": run.active_session_address().unwrap().session_id, "mode": expected})
        );
    }
}

#[test]
fn denied_live_approval_keeps_the_last_confirmed_mode_and_allows_retry() {
    let (endpoint, approvals) = project_endpoint("/a", "/b", std::path::Path::new("/"));
    let (_rt, wb, run) = approval_workbench(Arc::clone(&endpoint));
    run.set_default_cwd("/a");
    run.open_initial_session("sess-a").unwrap();
    run.refresh_controls_blocking();
    let dest = run.current_destination().unwrap();
    run.set_draft_text(&dest, "Keep my draft".into());
    let (saved, writes) = std::sync::mpsc::channel();
    run.set_live_approval_hook(move |cwd, mode| {
        saved.send((cwd.to_owned(), mode.to_owned())).unwrap()
    });
    wb.set_full_access_confirmation(|| true);
    let (decision, reply) = tokio::sync::oneshot::channel();
    *endpoint.approval_reply.lock().unwrap() = Some(reply);
    let baseline = run.draft_snapshot();
    wb.request_approval_mode("danger-full-access");
    assert_eq!(
        approvals.recv_timeout(Duration::from_secs(5)).unwrap()["mode"],
        "danger-full-access"
    );
    assert!(run.try_submit_destination(&dest).is_err());
    assert_eq!(run.project_approval_mode("/a"), None);
    assert!(writes.try_recv().is_err());
    decision
        .send(Err(tekes_agent_contract::Error::Remote(
            json!({"message":"Permission denied"}),
        )))
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !run
        .session_error("sess-a")
        .is_some_and(|e| e.contains("Permission denied"))
    {
        assert!(
            std::time::Instant::now() < deadline,
            "missing permission error"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        run.selected_approval_value().as_deref(),
        Some("workspace-write")
    );
    assert_eq!(run.draft_snapshot(), baseline);
    assert_eq!(run.project_approval_mode("/a"), None);
    assert!(writes.try_recv().is_err());

    let (decision, reply) = tokio::sync::oneshot::channel();
    *endpoint.approval_reply.lock().unwrap() = Some(reply);
    wb.request_approval_mode("read-only");
    assert_eq!(
        approvals.recv_timeout(Duration::from_secs(5)).unwrap()["mode"],
        "read-only"
    );
    run.select_session("sess-b");
    let other = run.draft_snapshot();
    decision.send(Ok(json!({"mode":"read-only"}))).unwrap();
    assert_eq!(
        writes.recv_timeout(Duration::from_secs(5)).unwrap(),
        ("/a".to_owned(), "read-only".to_owned())
    );
    assert_eq!(run.project_approval_mode("/b"), None);
    assert_eq!(run.draft_snapshot(), other);
    assert_eq!(run.session_error("sess-a"), None);
    assert_eq!(run.session_error("sess-b"), None);
    run.select_session("sess-a");
    assert_eq!(run.selected_approval_value().as_deref(), Some("read-only"));
}

#[test]
fn a_superseded_full_access_reply_cannot_overwrite_a_later_choice() {
    let (endpoint, approvals) = project_endpoint("/a", "/b", std::path::Path::new("/"));
    let (decision, reply) = tokio::sync::oneshot::channel();
    *endpoint.approval_reply.lock().unwrap() = Some(reply);
    let (_rt, wb, run) = approval_workbench(endpoint);
    run.set_default_cwd("/a");
    run.open_initial_session("sess-a").unwrap();
    let (saved, writes) = std::sync::mpsc::channel();
    run.set_live_approval_hook(move |_, mode| saved.send(mode.to_owned()).unwrap());
    wb.set_full_access_confirmation(|| true);
    wb.request_approval_mode("danger-full-access");
    assert_eq!(
        approvals.recv_timeout(Duration::from_secs(5)).unwrap()["mode"],
        "danger-full-access"
    );
    wb.request_approval_mode("read-only");
    decision
        .send(Ok(json!({"mode":"danger-full-access"})))
        .unwrap();
    assert_eq!(
        writes.recv_timeout(Duration::from_secs(5)).unwrap(),
        "read-only"
    );
    assert_eq!(run.selected_approval_value().as_deref(), Some("read-only"));
    assert_eq!(
        run.project_approval_mode("/a").as_deref(),
        Some("read-only")
    );
}

#[test]
fn full_access_requires_confirmation_for_the_original_session_or_draft() {
    use tekes_ui_app_host::LocalToolbarItem;
    use tekes_ui_controls::composition::MenuEntry;

    let (endpoint, approvals) = project_endpoint("/a", "/b", std::path::Path::new("/"));
    let (_rt, wb, run) = approval_workbench(endpoint);
    run.set_default_cwd("/a");
    run.open_initial_session("sess-a").unwrap();
    run.refresh_controls_blocking();
    let menus = AgentRunContainer::build_toolbar_items(&wb);
    let LocalToolbarItem::Group(group) = &menus[0] else {
        panic!("missing setup group")
    };
    let LocalToolbarItem::Menu(menu) = &group.items[1] else {
        panic!("missing approval menu")
    };
    assert!(
        menu.entries
            .iter()
            .any(|entry| matches!(entry, MenuEntry::Item { value, label, .. }
        if value == "danger-full-access" && label == "Unrestricted"))
    );

    let next_call = || approvals.recv_timeout(Duration::from_secs(5)).unwrap();
    let (saved, writes) = std::sync::mpsc::channel();
    run.set_live_approval_hook(move |cwd, mode| {
        saved.send((cwd.to_owned(), mode.to_owned())).unwrap()
    });
    let next_write = || writes.recv_timeout(Duration::from_secs(5)).unwrap();
    let before = wb.revision();
    wb.request_approval_mode("danger-full-access");
    assert_eq!(wb.revision(), before);
    assert_eq!(run.project_approval_mode("/a"), None);
    wb.set_full_access_confirmation(|| panic!("ordinary choices must be immediate"));
    wb.request_approval_mode("read-only");
    assert_eq!(
        next_call(),
        json!({"sessionId": "sess-a", "mode": "read-only"})
    );
    assert_eq!(next_write(), ("/a".to_owned(), "read-only".to_owned()));
    let revision = wb.revision();
    let draft = run.draft_snapshot();
    wb.set_full_access_confirmation(|| false);
    wb.request_approval_mode("danger-full-access");
    assert_eq!(wb.revision(), revision);
    assert_eq!(run.draft_snapshot(), draft);
    assert_eq!(
        run.project_approval_mode("/a").as_deref(),
        Some("read-only")
    );

    wb.set_full_access_confirmation({
        let run = Arc::clone(&run);
        move || {
            run.select_session("sess-b");
            true
        }
    });
    wb.request_approval_mode("danger-full-access");
    assert_eq!(run.active_session_address().unwrap().session_id, "sess-b");
    assert_eq!(wb.revision(), revision);
    assert_eq!(run.project_approval_mode("/b"), None);
    run.select_session("sess-a");
    assert_eq!(run.draft_snapshot(), draft);
    wb.set_full_access_confirmation(|| true);
    wb.request_approval_mode("danger-full-access");
    assert_eq!(
        next_call(),
        json!({"sessionId": "sess-a", "mode": "danger-full-access"})
    );
    assert_eq!(
        next_write(),
        ("/a".to_owned(), "danger-full-access".to_owned())
    );
    let revision = wb.revision();
    wb.set_full_access_confirmation(|| panic!("reselecting the mode must do nothing"));
    wb.request_approval_mode("danger-full-access");
    assert_eq!(wb.revision(), revision);

    run.begin_new_thread_draft(tekes_agent_ui_bindings::DraftProjectTarget {
        endpoint_id: "kernel-main".into(),
        workspace_id: "ws-b".into(),
        cwd: "/b".into(),
        label: "B".into(),
        is_remote: false,
    });
    run.refresh_controls_blocking();
    let dest = run.current_destination().unwrap();
    run.set_draft_text(&dest, "Draft B".into());
    let draft = run.draft_snapshot();
    wb.set_full_access_confirmation(|| false);
    wb.request_approval_mode("danger-full-access");
    assert_eq!(run.draft_snapshot(), draft);
    assert_eq!(run.project_approval_mode("/b"), None);
    wb.set_full_access_confirmation(|| true);
    wb.request_approval_mode("danger-full-access");
    assert_eq!(
        run.project_approval_mode("/b").as_deref(),
        Some("danger-full-access")
    );
    assert_eq!(run.draft_snapshot().settings["preset"], "Unrestricted");
    assert!(approvals.try_recv().is_err());
    run.submit_destination(&dest);
    let call = next_call();
    let created = run.active_session_address().unwrap();
    assert_ne!(created.session_id, "sess-a");
    assert_ne!(created.session_id, "sess-b");
    assert_eq!(
        call,
        json!({"sessionId": created.session_id, "mode": "danger-full-access"})
    );
    assert!(writes.try_recv().is_err());
}

#[test]
fn project_switch_updates_files_artifact_and_draft_target() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tmp_root =
        std::env::temp_dir().join(format!("tekes-agentkit-ps-{}-{unique}", std::process::id()));
    let dir_a = tmp_root.join("proj-a");
    let dir_b = tmp_root.join("proj-b");
    let dir_c = tmp_root.join("proj-c-empty");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    std::fs::create_dir_all(&dir_c).unwrap();
    // Same filename and exact same byte length (15 bytes) to test surface invalidation!
    std::fs::write(dir_a.join("shared.txt"), "ALPHA_CONTENT_A").unwrap();
    std::fs::write(dir_b.join("shared.txt"), "BRAVO_CONTENT_B").unwrap();
    std::fs::write(dir_b.join("only_b.rs"), "pub fn bravo() {}\n").unwrap();

    let canon_a = std::fs::canonicalize(&dir_a)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let canon_b = std::fs::canonicalize(&dir_b)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let canon_c = std::fs::canonicalize(&dir_c)
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let (endpoint, _approvals) = project_endpoint(&canon_a, &canon_b, &tmp_root);
    let state = Arc::clone(&endpoint.state);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let connector: Arc<dyn EndpointConnector> = Arc::new(ProjectSwitchConnector(endpoint));
    let (runtime, controller) = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn("kernel-main", connector));
        runtime.wait_ready(Duration::from_secs(5)).await.unwrap();
        let controller = Arc::new(RunController::new(Arc::clone(&runtime)).unwrap());
        (runtime, controller)
    });

    let workbench = SharedAgentWorkbench::new();
    let wake: Arc<dyn UiWakeNotifier> = workbench.wake_hub();
    let handle = rt.handle().clone();
    workbench.set_workspace_resolver({
        let handle = handle.clone();
        let wake = Arc::clone(&wake);
        move |_ep, cwd, _remote| {
            let ws_id = format!(
                "ws-{}",
                std::path::Path::new(cwd)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("proj")
            );
            let endpoint = ReadOnlyFsWorkspaceEndpoint::open(&ws_id, cwd)?;
            let wse: Arc<dyn WorkspaceServiceEndpoint> = Arc::new(endpoint);
            let binding = WorkspaceBinding::new(ws_id, wse, handle.clone(), Arc::clone(&wake));
            binding.refresh_all_blocking()?;
            Ok(binding)
        }
    });
    let picked_dir = canon_c.clone();
    workbench.set_local_folder_picker(move |_| Some(picked_dir.clone()));

    let sidebar_binding = {
        let _g = rt.enter();
        SidebarWorkbenchBinding::new(handle.clone(), Arc::clone(&wake), None)
    };
    workbench.attach_sidebar_binding(Arc::clone(&sidebar_binding));

    let run_binding = {
        let _g = rt.enter();
        RunWorkbenchBinding::new("kernel-main", runtime, controller, handle, wake)
    };
    run_binding.set_live_kernel_tools(true);
    run_binding.open_initial_session("sess-a").unwrap();
    workbench.attach_run_binding(Arc::clone(&run_binding));
    let active_a = workbench
        .activate_project("kernel-main", &canon_a, false)
        .unwrap();
    assert_eq!(active_a.cwd, canon_a);

    // Build Files & Artifact on Project A and inspect shared.txt -> ALPHA_CONTENT_A.
    let ws_a = workbench.workspace_binding().unwrap();
    ws_a.select_file(Some("shared.txt".to_owned()));
    ws_a.load_artifact_blocking("shared.txt");
    let mut files_a = WorkspaceFilesContainer::build("files", workbench.clone()).unwrap();
    files_a.with_host(&mut |h| {
        let header = h
            .get(FILES_HEADER_ID)
            .unwrap()
            .component::<TextContent>()
            .unwrap();
        assert_eq!(ws_a.workspace_id(), "ws-proj-a");
        assert_eq!(header.text(), "proj-a");
        let tree = h
            .get(FILES_TREE_ID)
            .unwrap()
            .component::<TreeContent>()
            .unwrap();
        assert!(tree.selected_key().is_some());
    });
    let mut art_a = ArtifactViewerContainer::build("viewer", workbench.clone(), None).unwrap();
    art_a.with_host(&mut |h| {
        let title = h
            .get(ARTIFACT_HEADER_ID)
            .unwrap()
            .component::<TextContent>()
            .unwrap();
        assert!(title.text().contains("shared.txt"));
        let editor = h
            .get(ARTIFACT_CODE_EDITOR_ID)
            .unwrap()
            .component::<TextFieldContent>()
            .unwrap();
        assert_eq!(editor.text(), "ALPHA_CONTENT_A");
    });

    // Switch to Session B -> Files, active_project, and ArtifactViewer must switch to Project B.
    workbench.select_session(SessionAddress {
        endpoint_id: "kernel-main".to_owned(),
        session_id: "sess-b".to_owned(),
    });
    assert_eq!(workbench.active_project().unwrap().cwd, canon_b);
    let ws_b = workbench.workspace_binding().unwrap();
    assert_eq!(ws_b.workspace_id(), "ws-proj-b");
    assert_eq!(ws_b.visible_tree_items().len(), 2);
    ws_b.select_file(Some("shared.txt".to_owned()));
    ws_b.load_artifact_blocking("shared.txt");

    let mut files_b = WorkspaceFilesContainer::build("files", workbench.clone()).unwrap();
    files_b.with_host(&mut |h| {
        let header = h
            .get(FILES_HEADER_ID)
            .unwrap()
            .component::<TextContent>()
            .unwrap();
        assert_eq!(header.text(), "proj-b");
        let tree = h
            .get(FILES_TREE_ID)
            .unwrap()
            .component::<TreeContent>()
            .unwrap();
        assert!(tree.selected_key().is_some());
    });
    let mut art_b = ArtifactViewerContainer::build("viewer", workbench.clone(), None).unwrap();
    art_b.with_host(&mut |h| {
        let editor = h
            .get(ARTIFACT_CODE_EDITOR_ID)
            .unwrap()
            .component::<TextFieldContent>()
            .unwrap();
        assert_eq!(editor.text(), "BRAVO_CONTENT_B");
    });

    // Open empty project C via Sidebar OpenProject Press -> empty Folder group rendered in Sidebar.
    let _sb_container = SessionSidebarContainer::build("sidebar", workbench.clone()).unwrap();
    let mut sb_host = ContentHost::new(SidebarSurface::build_content()).unwrap();
    sb_host.set_action_events(true);
    let mut sb_surface = SidebarSurface::new();
    let press = sb_host.accessibility_action(
        SIDEBAR_OPEN_PROJECT_BTN_ID,
        None,
        AccessibilityAction::Press,
    );
    assert!(press.activated);
    let records = sb_host.drain_action_records();
    let open_intents =
        sb_surface.handle_actions(&mut sb_host, workbench.active_session().as_ref(), &records);
    assert_eq!(open_intents, vec![SidebarIntent::OpenProject]);
    let session_b = run_binding.current_destination().unwrap();
    run_binding.set_draft_text(&session_b, "For session B".to_owned());
    workbench
        .select_project("kernel-main", &canon_b, false)
        .unwrap();
    assert_eq!(run_binding.current_destination().as_ref(), Some(&session_b));
    let ctx_c = workbench.open_local_project(false).unwrap();
    assert!(workbench.active_session().is_none());
    assert!(run_binding.is_new_thread_draft());
    assert_eq!(run_binding.active_draft_target().unwrap().cwd, canon_c);
    assert!(run_binding.run_snapshot().draft.text.is_empty());
    let folder_c = run_binding.current_destination().unwrap();
    run_binding.set_draft_text(&folder_c, "Keep in C".to_owned());
    workbench.select_session(SessionAddress {
        endpoint_id: "kernel-main".to_owned(),
        session_id: "sess-b".to_owned(),
    });
    assert_eq!(run_binding.run_snapshot().draft.text, "For session B");
    workbench
        .select_project("kernel-main", &canon_a, false)
        .unwrap();
    let folder_a = run_binding.current_destination().unwrap();
    run_binding.set_draft_text(&folder_a, "Keep in A".to_owned());
    workbench.open_local_project(false).unwrap();
    assert_eq!(run_binding.run_snapshot().draft.text, "Keep in C");
    workbench
        .select_project("kernel-main", &canon_a, false)
        .unwrap();
    assert_eq!(run_binding.run_snapshot().draft.text, "Keep in A");
    run_binding.set_draft_text(&folder_a, String::new());
    workbench.open_local_project(false).unwrap();
    assert_eq!(ctx_c.cwd, canon_c);

    let vm = SidebarViewModel {
        projection: sidebar_binding.projection(),
        selected_session: workbench.active_session(),
        show_endpoint_badges: false,
    };
    sb_surface.sync(&mut sb_host, &vm, ResponsiveWidthMode::Expanded);
    assert!(
        vm.projection
            .groups
            .iter()
            .any(|g| g.workspace_path.as_deref() == Some(canon_c.as_str()) && g.items.is_empty()),
        "empty opened project C must appear in folder projection: {:?}",
        vm.projection.groups
    );
    assert!(
        vm.projection
            .groups
            .iter()
            .all(|g| matches!(g.key, SidebarGroupKey::Folder(_)))
    );

    // Click `+` for active project -> NewThread draft rendered with project picker bar in Composer.
    workbench.begin_new_thread_for_active_project();
    assert!(run_binding.is_new_thread_draft());
    let dest_c = run_binding.current_destination().unwrap();
    assert!(matches!(dest_c, ComposerDestination::NewThread { .. }));
    run_binding.set_draft_text(&dest_c, "Inspect shared.txt from Project A".to_owned());

    let mut run_container = AgentRunContainer::build("run", workbench.clone()).unwrap();
    run_container.with_host(&mut |h| {
        assert!(h.get(COMPOSER_DRAFT_PROJECT_ROW_ID).is_some());
        let menu = h
            .get(COMPOSER_DRAFT_PROJECT_MENU_ID)
            .unwrap()
            .component::<MenuContent>()
            .unwrap();
        assert!(menu.trigger().label().contains("proj-c-empty"));
        let editor = h
            .get(COMPOSER_EDITOR_ID)
            .unwrap()
            .component::<TextFieldContent>()
            .unwrap();
        assert_eq!(editor.text(), "Inspect shared.txt from Project A");
    });

    // Retarget draft to Project A -> draft text & Files switch cleanly, submit creates in Project A cwd!
    workbench.retarget_draft_project("kernel-main", &active_a.workspace_id);
    assert_eq!(workbench.active_project().unwrap().cwd, canon_a);
    let dest_a = run_binding.current_destination().unwrap();
    assert_eq!(
        run_binding.run_snapshot().draft.text,
        "Inspect shared.txt from Project A"
    );

    run_binding.submit_destination(&dest_a);
    rt.block_on(async {
        for _ in 0..50 {
            if !state.lock().unwrap().creates.is_empty()
                && run_binding.active_session_address().is_some()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });

    let creates = state.lock().unwrap().creates.clone();
    assert_eq!(creates.len(), 1);
    assert_eq!(
        creates[0].get("cwd").and_then(Value::as_str),
        Some(canon_a.as_str())
    );
    assert_eq!(
        creates[0]
            .get("execution")
            .and_then(|e| e.get("cwd"))
            .and_then(Value::as_str),
        Some(canon_a.as_str())
    );
    assert!(!run_binding.is_new_thread_draft());
    let created_addr = run_binding.active_session_address().unwrap();
    assert!(!created_addr.session_id.is_empty());
    assert_ne!(created_addr.session_id, "sess-a");
    assert_ne!(created_addr.session_id, "sess-b");
    assert_eq!(
        run_binding.session_cwd(&created_addr.session_id).as_deref(),
        Some(canon_a.as_str())
    );

    let _ = std::fs::remove_dir_all(&tmp_root);
}
