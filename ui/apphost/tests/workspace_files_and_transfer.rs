//! Integration tests for Batch 7 (#12 / TekesAgentKit#61 & #89):
//! 1. On-demand parent/child directory navigation, hidden-file toggle, deep/same-name search,
//!    and distinct Empty / PermissionDenied / Truncated / Disconnected + Retry states.
//! 2. Same-path two-Host isolation (`connection_id` + `workspace_id` fencing).
//! 3. `SubprocessWorkspaceServiceEndpoint` & `UnavailableWorkspaceServiceEndpoint` contracts.
//! 4. `WorkspaceFilesContainer` & `ArtifactViewerContainer` preview truncation + transfer actions.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tekes_agent_apphost::{
    AgentLocale, ArtifactViewerContainer, SharedAgentWorkbench, WorkspaceFilesContainer,
};
use tekes_agent_components_ui::{
    ARTIFACT_BODY_SLOT_ID, ARTIFACT_HEADER_ID, ARTIFACT_TRANSFER_BAR_ID,
    ARTIFACT_TRANSFER_PRIMARY_BTN_ID, FILES_EMPTY_STATE_ID, FILES_FOOTER_TEXT_ID, FILES_HEADER_ID,
    FILES_HIDDEN_BTN_ID, FILES_PARENT_BTN_ID, FILES_SEARCH_ID, FILES_STATUS_RETRY_BTN_ID,
    FILES_STATUS_STACK_ID, FILES_STATUS_TEXT_ID, FILES_TREE_ID,
};
use tekes_agent_contract::{SessionAddress, WorkspaceServiceEndpoint};
use tekes_agent_presentation::RunController;
use tekes_agent_session::SessionRuntime;
use tekes_agent_ui_bindings::{
    FileTransferProcessManager, FixtureSessionEndpoint, HTTPWorkspaceServiceEndpoint,
    ManagedFileTransferProvider, ManagedTransferTarget, NoopWakeNotifier,
    ReadOnlyFsWorkspaceEndpoint, RunWorkbenchBinding, SubprocessWorkspaceServiceEndpoint,
    UnavailableWorkspaceServiceEndpoint, WorkspaceBinding, WorkspaceFilesStatus, sha256_prefixed,
};
use tekes_ui_controls::composition::{
    Button, ComponentId, ContentHost, EmptyStateContent, SearchFieldContent, TextContent,
    TreeContent,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

struct MockWseHostState {
    host_label: String,
    same_file_content: String,
    fail_permission_dir: bool,
    truncate_dir: bool,
    shutdown: bool,
}

async fn spawn_mock_http_wse(
    host_label: &str,
    same_file_content: &str,
) -> (String, Arc<Mutex<MockWseHostState>>) {
    let state = Arc::new(Mutex::new(MockWseHostState {
        host_label: host_label.to_owned(),
        same_file_content: same_file_content.to_owned(),
        fail_permission_dir: true,
        truncate_dir: true,
        shutdown: false,
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let st = Arc::clone(&state);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            if st.lock().unwrap().shutdown {
                drop(socket);
                continue;
            }
            let st_conn = Arc::clone(&st);
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let header_end;
                let content_len;
                loop {
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = pos + 4;
                        let hdr_str = String::from_utf8_lossy(&raw[..pos]);
                        content_len = hdr_str
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        break;
                    }
                }
                while raw.len() < header_end + content_len {
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                }

                let body: Value =
                    serde_json::from_slice(&raw[header_end..header_end + content_len])
                        .unwrap_or(Value::Null);
                let rpc_id = body["rpcId"].as_str().unwrap_or("").to_owned();
                let method = body["method"].as_str().unwrap_or("");
                let payload = &body["payload"];
                let ws_id = payload["workspaceId"].as_str().unwrap_or("").to_owned();

                let result_env = {
                    let g = st_conn.lock().unwrap();
                    match method {
                        "tekesWorkspace.capabilities" => json!({
                            "ok": true,
                            "value": {
                                "version": 1,
                                "methods": ["capabilities", "filesList", "filesSearch", "filesRead"],
                                "mutations": false,
                                "allowedGitOperations": [],
                                "turnChanges": false,
                            }
                        }),
                        "tekesWorkspace.filesList" => {
                            let path = payload["path"].as_str().unwrap_or("");
                            if path == "locked" && g.fail_permission_dir {
                                json!({
                                    "ok": false,
                                    "error": { "code": "permission-denied", "message": "Access denied to locked/" }
                                })
                            } else if path == "nested" {
                                json!({
                                    "ok": true,
                                    "value": {
                                        "workspaceId": ws_id,
                                        "path": "nested",
                                        "entries": [
                                            {"name": "same.txt", "path": "nested/same.txt", "kind": "file", "hidden": false},
                                            {"name": ".secret", "path": "nested/.secret", "kind": "file", "hidden": true}
                                        ],
                                        "truncated": g.truncate_dir,
                                    }
                                })
                            } else {
                                json!({
                                    "ok": true,
                                    "value": {
                                        "workspaceId": ws_id,
                                        "path": path,
                                        "entries": [
                                            {"name": "nested", "path": "nested", "kind": "directory", "hidden": false},
                                            {"name": "locked", "path": "locked", "kind": "directory", "hidden": false},
                                            {"name": "same.txt", "path": "same.txt", "kind": "file", "hidden": false},
                                            {"name": ".env", "path": ".env", "kind": "file", "hidden": true}
                                        ],
                                        "truncated": false,
                                    }
                                })
                            }
                        }
                        "tekesWorkspace.filesSearch" => {
                            let q = payload["query"].as_str().unwrap_or("");
                            if q == "same.txt" {
                                json!({
                                    "ok": true,
                                    "value": {
                                        "workspaceId": ws_id,
                                        "path": "",
                                        "entries": [
                                            {"name": "same.txt", "path": "dir-a/same.txt", "kind": "file", "hidden": false},
                                            {"name": "same.txt", "path": "dir-b/same.txt", "kind": "file", "hidden": false}
                                        ],
                                        "truncated": false,
                                    }
                                })
                            } else {
                                json!({
                                    "ok": true,
                                    "value": {
                                        "workspaceId": ws_id,
                                        "path": "",
                                        "entries": [],
                                        "truncated": false,
                                    }
                                })
                            }
                        }
                        "tekesWorkspace.filesRead" => {
                            let path = payload["path"].as_str().unwrap_or("");
                            if path == "big.bin" {
                                let preview = format!("HEAD_FROM_{}", g.host_label);
                                let b64 = encode_base64(preview.as_bytes());
                                json!({
                                    "ok": true,
                                    "value": {
                                        "workspaceId": ws_id,
                                        "path": path,
                                        "encoding": "base64",
                                        "content": b64,
                                        "size": 2_000_000u64,
                                        "truncated": true,
                                        "revision": null,
                                    }
                                })
                            } else {
                                let text = format!("{}:{path}", g.same_file_content);
                                let b64 = encode_base64(text.as_bytes());
                                json!({
                                    "ok": true,
                                    "value": {
                                        "workspaceId": ws_id,
                                        "path": path,
                                        "encoding": "base64",
                                        "content": b64,
                                        "size": text.len() as u64,
                                        "truncated": false,
                                        "revision": sha256_prefixed(text.as_bytes()),
                                    }
                                })
                            }
                        }
                        _ => json!({
                            "ok": false,
                            "error": { "code": "unsupported", "message": "unsupported" }
                        }),
                    }
                };

                let reply_str = json!({
                    "type": "server-response",
                    "rpcId": rpc_id,
                    "result": result_env,
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                    reply_str.len(),
                    reply_str
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            });
        }
    });
    (format!("http://{addr}/"), state)
}

#[test]
fn files_navigation_hidden_search_errors_and_same_path_two_host_isolation() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url_a, state_a) = rt.block_on(spawn_mock_http_wse("host-a", "FROM_HOST_A"));
    let (url_b, _state_b) = rt.block_on(spawn_mock_http_wse("host-b", "FROM_HOST_B"));

    let ep_a: Arc<dyn WorkspaceServiceEndpoint> =
        Arc::new(HTTPWorkspaceServiceEndpoint::new("conn-host-a", &url_a, None).unwrap());
    let ep_b: Arc<dyn WorkspaceServiceEndpoint> =
        Arc::new(HTTPWorkspaceServiceEndpoint::new("conn-host-b", &url_b, None).unwrap());

    let wake = Arc::new(NoopWakeNotifier);
    let ws_a = WorkspaceBinding::new("shared-ws", ep_a, rt.handle().clone(), wake.clone());
    let ws_b = WorkspaceBinding::new("shared-ws", ep_b, rt.handle().clone(), wake.clone());

    ws_a.refresh_all_blocking().unwrap();
    ws_b.refresh_all_blocking().unwrap();

    // Same workspaceId + same relative path on two Hosts never share file contents.
    let art_a = ws_a.load_artifact_blocking("same.txt");
    let art_b = ws_b.load_artifact_blocking("same.txt");
    assert_ne!(art_a.content, art_b.content);
    let format_art = format!("{:?}|{:?}", art_a.content, art_b.content);
    assert!(format_art.contains("FROM_HOST_A:same.txt"));
    assert!(format_art.contains("FROM_HOST_B:same.txt"));

    // Hidden files hidden by default, revealed when toggled.
    assert!(
        !ws_a.visible_tree_items().iter().any(|i| i.name == ".env"),
        "hidden .env excluded by default"
    );
    ws_a.toggle_show_hidden();
    assert!(ws_a.visible_tree_items().iter().any(|i| i.name == ".env"));

    // Navigate into child dir -> Truncated flag surfaced, parent navigation restores root.
    ws_a.navigate_to_dir("nested").unwrap();
    assert_eq!(ws_a.current_dir(), "nested");
    assert!(matches!(
        ws_a.files_status(),
        WorkspaceFilesStatus::Ready {
            truncated: true,
            is_search: false,
            ..
        }
    ));
    ws_a.go_to_parent_dir().unwrap();
    assert_eq!(ws_a.current_dir(), "");

    // Search distinguishes same-name paths and empty result state.
    ws_a.set_file_search_query("same.txt".into());
    let hits: Vec<String> = ws_a
        .visible_tree_items()
        .into_iter()
        .map(|i| i.path)
        .collect();
    assert_eq!(hits, vec!["dir-a/same.txt", "dir-b/same.txt"]);
    ws_a.set_file_search_query("no-match-xyz".into());
    assert_eq!(
        ws_a.files_status(),
        WorkspaceFilesStatus::Empty { is_search: true }
    );
    ws_a.set_file_search_query(String::new());

    // PermissionDenied vs Disconnected vs UI Retry.
    let err_perm = ws_a.navigate_to_dir("locked").unwrap_err();
    let _ = err_perm;
    assert!(matches!(
        ws_a.files_status(),
        WorkspaceFilesStatus::PermissionDenied(_)
    ));

    // Retry when Host stops -> Disconnected.
    state_a.lock().unwrap().shutdown = true;
    let _ = ws_a.refresh_all_blocking();
    assert!(matches!(
        ws_a.files_status(),
        WorkspaceFilesStatus::Disconnected(_)
    ));
}

#[test]
fn localized_files_follow_bound_project_directory_search_and_unresolved_switch() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, _state) = rt.block_on(spawn_mock_http_wse("host-a", "FROM_HOST_A"));
    let endpoint = HTTPWorkspaceServiceEndpoint::new("conn-host-a", &url, None).unwrap();
    let ws = WorkspaceBinding::new(
        "opaque-id",
        Arc::new(endpoint),
        rt.handle().clone(),
        Arc::new(NoopWakeNotifier),
    );
    let workbench = SharedAgentWorkbench::new();
    workbench.set_locale(AgentLocale::ZhHans);
    workbench
        .activate_project("host-a", "/private/项目甲", true)
        .unwrap();
    workbench.attach_workspace_binding(Arc::clone(&ws));

    fn text(host: &ContentHost, id: ComponentId) -> &str {
        host.get(id)
            .unwrap()
            .component::<TextContent>()
            .unwrap()
            .text()
    }
    let inspect = |check: &mut dyn FnMut(&mut ContentHost)| {
        let mut files = WorkspaceFilesContainer::build("files", workbench.clone()).unwrap();
        files.with_host(check);
    };
    inspect(&mut |h| {
        assert_eq!(text(h, FILES_HEADER_ID), "项目甲");
        assert_eq!(text(h, FILES_STATUS_TEXT_ID), "正在加载工作区文件…");
    });
    ws.navigate_to_dir("nested").unwrap();
    ws.toggle_show_hidden();
    inspect(&mut |h| {
        assert_eq!(text(h, FILES_HEADER_ID), "nested");
        let parent = h
            .get(FILES_PARENT_BTN_ID)
            .unwrap()
            .component::<Button>()
            .unwrap();
        assert_eq!(parent.accessible_name(), "返回上一级目录");
        assert!(!parent.is_disabled());
        let hidden = h
            .get(FILES_HIDDEN_BTN_ID)
            .unwrap()
            .component::<Button>()
            .unwrap();
        assert!(hidden.is_selected());
        assert_eq!(hidden.accessible_name(), "不显示隐藏文件");
        assert_eq!(text(h, FILES_FOOTER_TEXT_ID), "仅显示此目录中的部分文件");
    });
    ws.go_to_parent_dir().unwrap();
    ws.set_file_search_query("no-match".into());
    inspect(&mut |h| {
        assert_eq!(text(h, FILES_HEADER_ID), "项目甲");
        assert_eq!(
            h.get(FILES_SEARCH_ID)
                .unwrap()
                .component::<SearchFieldContent>()
                .unwrap()
                .query(),
            "no-match"
        );
        let empty = h
            .get(FILES_EMPTY_STATE_ID)
            .unwrap()
            .component::<EmptyStateContent>()
            .unwrap();
        assert_eq!(empty.model().title, "没有匹配的文件");
    });
    ws.navigate_to_dir("locked").unwrap_err();
    inspect(&mut |h| {
        assert!(text(h, FILES_STATUS_TEXT_ID).starts_with("无权访问："));
        assert_eq!(
            h.get(FILES_STATUS_RETRY_BTN_ID)
                .unwrap()
                .component::<Button>()
                .unwrap()
                .label(),
            "重试"
        );
    });
    ws.navigate_to_dir("nested").unwrap();
    workbench
        .activate_project("host-b", "/private/项目乙", true)
        .unwrap();
    inspect(&mut |h| {
        assert_eq!(text(h, FILES_HEADER_ID), "工作区");
        assert_eq!(text(h, FILES_STATUS_TEXT_ID), "工作区不可用");
        assert!(h.get(FILES_TREE_ID).is_none());
        assert!(h.get(FILES_STATUS_RETRY_BTN_ID).is_none());
    });
}

#[test]
fn files_and_artifact_containers_surface_status_and_transfer_bar() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let wake = Arc::new(NoopWakeNotifier);
    let sep = FixtureSessionEndpoint::with_timing(
        std::time::Duration::ZERO,
        std::time::Duration::from_millis(5),
    );
    let (session_rt, ctrl) = rt.block_on(async {
        let session_rt = Arc::new(SessionRuntime::spawn("fixture", Arc::new(sep)));
        session_rt
            .wait_ready(std::time::Duration::from_secs(5))
            .await
            .unwrap();
        let ctrl = Arc::new(RunController::new(Arc::clone(&session_rt)).unwrap());
        (session_rt, ctrl)
    });
    let run = {
        let _g = rt.handle().enter();
        RunWorkbenchBinding::new(
            "fixture",
            session_rt,
            ctrl,
            rt.handle().clone(),
            wake.clone(),
        )
    };
    let workbench = SharedAgentWorkbench::new();
    workbench.attach_run_binding(run);
    workbench.register_open_project("fixture", "/tmp/Current project", false);
    workbench.activate_project("fixture", "/tmp/Current project", false);

    // Mount UnavailableWorkspaceServiceEndpoint -> Files Container shows honest error + Retry.
    let unavail: Arc<dyn WorkspaceServiceEndpoint> = Arc::new(
        UnavailableWorkspaceServiceEndpoint::new("unavail-conn", "disconnected", "Offline host"),
    );
    let ws_unavail = WorkspaceBinding::new("ws-main", unavail, rt.handle().clone(), wake.clone());
    let _ = ws_unavail.refresh_all_blocking();
    workbench.attach_workspace_binding(ws_unavail);

    let mut files = WorkspaceFilesContainer::build("files", workbench.clone()).unwrap();
    files.with_host(&mut |h| {
        assert!(h.get(FILES_PARENT_BTN_ID).is_some());
        assert!(h.get(FILES_HIDDEN_BTN_ID).is_some());
        assert!(h.get(FILES_STATUS_STACK_ID).is_some());
        assert!(h.get(FILES_STATUS_RETRY_BTN_ID).is_some());
    });

    // Attach local FS endpoint + FileTransferProvider, open large/truncated file -> Artifact shows transfer bar.
    let uniq = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tmp = std::env::temp_dir().join(format!("tekes-apphost-ft-{uniq}"));
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(tmp.join("huge.txt"), vec![b'A'; 400_000]).unwrap();
    let local_wse: Arc<dyn WorkspaceServiceEndpoint> =
        Arc::new(ReadOnlyFsWorkspaceEndpoint::open("ws-local", &tmp).unwrap());
    let ws_local = WorkspaceBinding::new("ws-local", local_wse, rt.handle().clone(), wake);
    let ft_mgr = Arc::new(FileTransferProcessManager::new(PathBuf::from(
        "/nonexistent/tekes-file-transfer",
    )));
    ws_local.set_file_transfer_provider(Arc::new(ManagedFileTransferProvider::new(
        ft_mgr,
        tmp.join("cache"),
        ManagedTransferTarget::HttpWorkspace {
            base_url: "http://127.0.0.1:1/".to_owned(),
            headers: Vec::new(),
        },
    )));
    ws_local.refresh_all_blocking().unwrap();
    ws_local.select_file(Some("huge.txt".to_owned()));
    workbench.attach_workspace_binding(Arc::clone(&ws_local));

    let mut files_ok = WorkspaceFilesContainer::build("files-ok", workbench.clone()).unwrap();
    files_ok.with_host(&mut |h| {
        let header = h
            .get(FILES_HEADER_ID)
            .unwrap()
            .component::<TextContent>()
            .unwrap();
        assert_eq!(workbench.active_workspace_id().as_deref(), Some("ws-local"));
        assert_eq!(header.text(), "Current project");
        let hidden_btn = h
            .get(FILES_HIDDEN_BTN_ID)
            .unwrap()
            .component::<Button>()
            .unwrap();
        assert!(!hidden_btn.is_disabled());
        assert!(
            h.get(FILES_TREE_ID)
                .unwrap()
                .component::<TreeContent>()
                .is_some()
        );
    });

    ws_local.load_artifact_blocking("huge.txt");
    let mut viewer = ArtifactViewerContainer::build("viewer", workbench, None).unwrap();
    viewer.with_host(&mut |h| {
        let hdr = h
            .get(ARTIFACT_HEADER_ID)
            .unwrap()
            .component::<TextContent>()
            .unwrap();
        assert!(hdr.text().contains("huge.txt"));
        assert!(h.get(ARTIFACT_BODY_SLOT_ID).is_some());
        assert!(h.get(ARTIFACT_TRANSFER_BAR_ID).is_some());
        assert!(h.get(ARTIFACT_TRANSFER_PRIMARY_BTN_ID).is_some());
    });

    // SubprocessWorkspaceServiceEndpoint returns clean Transport error when helper missing.
    let sub_missing =
        SubprocessWorkspaceServiceEndpoint::new("sub-conn", tmp.join("missing-helper"), &tmp, None);
    let err = rt
        .block_on(sub_missing.call(
            tekes_agent_contract::WorkspaceMethod::FilesList,
            json!({"workspaceId": "w", "path": ""}),
            "rpc-1",
        ))
        .unwrap_err();
    assert!(matches!(err, tekes_agent_contract::Error::Transport(_)));

    let _: Option<HashMap<String, String>> = None;
    let _: SessionAddress = SessionAddress {
        endpoint_id: "e".into(),
        session_id: "s".into(),
    };
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn p23_183_files_single_click_nested_after_hidden_toggle() {
    use tekes_ui_controls::composition::ContentEvent;
    use tekes_ui_scene::{Point, Rect, Scene, Size};
    use tekes_ui_text::{
        coretext::{CoreTextFonts, CoreTextShaper},
        traits::Shaper,
    };
    use tekes_ui_tokens::{Palette, Theme, proposal};

    struct TestText(CoreTextShaper, f32);
    impl tekes_ui_controls::TextSurfaceTextRenderer for TestText {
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
    impl tekes_ui_controls::TextSurfaceHost for TestText {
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
    impl tekes_ui_controls::layout_view::IconRenderer for TestText {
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
    impl tekes_ui_controls::ButtonTextRenderer for TestText {
        fn backing_scale(&self) -> f32 {
            self.1
        }
        fn text_surface_host(&mut self) -> Option<&mut dyn tekes_ui_controls::TextSurfaceHost> {
            Some(self)
        }
        fn icon_renderer(
            &mut self,
        ) -> Option<&mut dyn tekes_ui_controls::layout_view::IconRenderer> {
            Some(self)
        }
        fn measure(&mut self, text: &str, role: proposal::TextRole, width: f32) -> Size {
            let p =
                tekes_ui_controls::TextSurfaceHost::shape_surface(self, text, role, Some(width));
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

    let rt = tokio::runtime::Runtime::new().unwrap();
    let wake = Arc::new(NoopWakeNotifier);
    let uniq = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tmp = std::env::temp_dir().join(format!("tekes-p23-183-{uniq}"));
    std::fs::create_dir_all(tmp.join("dir-1")).unwrap();
    std::fs::create_dir_all(tmp.join("dir-2")).unwrap();
    std::fs::create_dir_all(tmp.join("nested")).unwrap();
    std::fs::write(tmp.join("dir-1/dup.txt"), "one").unwrap();
    std::fs::write(tmp.join("dir-2/dup.txt"), "two").unwrap();
    std::fs::write(tmp.join("nested/deep.txt"), "deep").unwrap();
    std::fs::write(tmp.join("large.txt"), "large").unwrap();
    std::fs::write(tmp.join("same.txt"), "same").unwrap();
    std::fs::write(tmp.join(".hidden_secret"), "secret").unwrap();

    let wse: Arc<dyn WorkspaceServiceEndpoint> =
        Arc::new(ReadOnlyFsWorkspaceEndpoint::open("ws-a", &tmp).unwrap());
    let ws = WorkspaceBinding::new("ws-a", wse, rt.handle().clone(), wake);
    ws.refresh_all_blocking().unwrap();
    let workbench = SharedAgentWorkbench::new();
    workbench.set_locale(AgentLocale::En);
    workbench.register_open_project("local-wse:ws-a", &tmp.to_string_lossy(), false);
    workbench.activate_project("local-wse:ws-a", &tmp.to_string_lossy(), false);
    workbench.attach_workspace_binding(Arc::clone(&ws));

    let mut text = TestText(CoreTextShaper::new(CoreTextFonts::new()), 2.0);
    let bounds = Rect::new(1000.19, 58.0, 423.81, 846.0);
    let mut surface = tekes_agent_components_ui::WorkspaceFilesSurface::localized(AgentLocale::En);
    let mut host = ContentHost::with_actions(surface.content()).unwrap();
    host.set_window_active(true);
    let sync_view = |s: &mut tekes_agent_components_ui::WorkspaceFilesSurface,
                     h: &mut ContentHost,
                     ws: &WorkspaceBinding| {
        let items: Vec<tekes_agent_components_ui::FileTreeRowModel> = ws
            .visible_tree_items()
            .into_iter()
            .map(|i| tekes_agent_components_ui::FileTreeRowModel {
                path: i.path,
                parent_path: i.parent_path,
                name: i.name,
                is_dir: i.is_dir,
            })
            .collect();
        let status = match ws.files_status() {
            WorkspaceFilesStatus::Loading => tekes_agent_components_ui::FilesStatusKind::Loading,
            WorkspaceFilesStatus::Ready {
                truncated,
                is_search,
                total_entries,
            } => tekes_agent_components_ui::FilesStatusKind::Ready {
                truncated,
                is_search,
                total_entries,
            },
            WorkspaceFilesStatus::Empty { is_search } => {
                tekes_agent_components_ui::FilesStatusKind::Empty { is_search }
            }
            WorkspaceFilesStatus::PermissionDenied(m) => {
                tekes_agent_components_ui::FilesStatusKind::PermissionDenied(m)
            }
            WorkspaceFilesStatus::Disconnected(m) => {
                tekes_agent_components_ui::FilesStatusKind::Disconnected(m)
            }
            WorkspaceFilesStatus::Error(m) => tekes_agent_components_ui::FilesStatusKind::Error(m),
        };
        let cur_dir = ws.current_dir();
        let sel = ws.selected_file();
        let cid = ws.connection_id();
        let wid = ws.workspace_id();
        let vm = tekes_agent_components_ui::FilesViewModel {
            connection_id: &cid,
            workspace_id: &wid,
            current_dir: &cur_dir,
            show_hidden: ws.show_hidden(),
            is_searching: !ws.file_search_query().trim().is_empty(),
            status: &status,
            items: &items,
            selected_path: sel.as_deref(),
        };
        s.sync_project(
            h,
            Some("proj-a"),
            Some((&vm, &ws.file_search_query())),
            tekes_agent_components_ui::ResponsiveWidthMode::Expanded,
        );
    };

    // Exact sequence matching verify-workspace-files.py on a single persistent ContentHost.
    sync_view(&mut surface, &mut host, &ws);
    tekes_agent_components_ui::WorkspaceFilesSurface::bind_context_menu(&mut host);
    host.render(
        &mut Scene::new(),
        &mut text,
        bounds,
        bounds,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();

    use tekes_ui_controls::composition::Component;
    // Select `dir-1` via real pointer click + adapter state update, then toggle hidden files
    // to confirm TreeContent stays mounted and preserves selection.
    let pre_parts = host
        .get(FILES_TREE_ID)
        .unwrap()
        .component::<TreeContent>()
        .unwrap()
        .semantic_parts();
    let dir1 = pre_parts
        .iter()
        .find(|p| p.semantics.name == "dir-1")
        .expect("dir-1 row");
    let _ = host
        .event_with_text(&ContentEvent::PointerDown(dir1.frame.center()), &mut text)
        .unwrap();
    let _ = host
        .event_with_text(&ContentEvent::PointerUp(dir1.frame.center()), &mut text)
        .unwrap();
    let _ = host.drain_action_records();
    ws.select_file(Some("dir-1".to_owned()));
    sync_view(&mut surface, &mut host, &ws);
    host.render(
        &mut Scene::new(),
        &mut text,
        bounds,
        bounds,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    let selected_before_toggle = host
        .get(FILES_TREE_ID)
        .unwrap()
        .component::<TreeContent>()
        .unwrap()
        .selected_key();
    assert!(selected_before_toggle.is_some());

    // Click Show hidden
    let p_show = host.get(FILES_HIDDEN_BTN_ID).unwrap().frame().center();
    let _ = host.event_with_text(&ContentEvent::PointerDown(p_show), &mut text);
    let _ = host.event_with_text(&ContentEvent::PointerUp(p_show), &mut text);
    let _ = host.drain_action_records();
    ws.toggle_show_hidden();
    sync_view(&mut surface, &mut host, &ws);
    host.render(
        &mut Scene::new(),
        &mut text,
        bounds,
        bounds,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();

    // Click Hide hidden
    let p_hide = host.get(FILES_HIDDEN_BTN_ID).unwrap().frame().center();
    let _ = host.event_with_text(&ContentEvent::PointerDown(p_hide), &mut text);
    let _ = host.event_with_text(&ContentEvent::PointerUp(p_hide), &mut text);
    let _ = host.drain_action_records();
    ws.toggle_show_hidden();
    sync_view(&mut surface, &mut host, &ws);
    host.render(
        &mut Scene::new(),
        &mut text,
        bounds,
        bounds,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    assert_eq!(
        host.get(FILES_TREE_ID)
            .unwrap()
            .component::<TreeContent>()
            .unwrap()
            .selected_key(),
        selected_before_toggle,
        "hidden-file toggle must keep TreeContent mounted and preserve selection"
    );

    // Click `nested` row (unselected directory -> NavigateDir("nested"))
    let tree_parts = host
        .get(FILES_TREE_ID)
        .unwrap()
        .component::<TreeContent>()
        .unwrap()
        .semantic_parts();
    let nested = tree_parts
        .iter()
        .find(|p| p.semantics.name == "nested")
        .expect("nested row");
    let nested_pt = nested.frame.center();
    let d_nested = host
        .event_with_text(&ContentEvent::PointerDown(nested_pt), &mut text)
        .unwrap();
    let u_nested = host
        .event_with_text(&ContentEvent::PointerUp(nested_pt), &mut text)
        .unwrap();
    let recs = host.drain_action_records();
    let intents = surface.handle_actions(&mut host, None, &recs);
    assert!(
        d_nested.consumed && u_nested.activated,
        "nested down={d_nested:?} up={u_nested:?}"
    );
    assert!(
        intents.iter().any(
            |i| matches!(i, tekes_agent_components_ui::FilesIntent::NavigateDir(p) if p == "nested")
        ),
        "expected NavigateDir(nested), got {intents:?}"
    );

    // Re-click already-selected `nested` row -> still emits NavigateDir("nested")
    ws.select_file(Some("nested".to_owned()));
    sync_view(&mut surface, &mut host, &ws);
    host.render(
        &mut Scene::new(),
        &mut text,
        bounds,
        bounds,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    let tree_parts_sel = host
        .get(FILES_TREE_ID)
        .unwrap()
        .component::<TreeContent>()
        .unwrap()
        .semantic_parts();
    let nested_sel = tree_parts_sel
        .iter()
        .find(|p| p.semantics.name == "nested")
        .expect("selected nested row");
    let d_sel = host
        .event_with_text(
            &ContentEvent::PointerDown(nested_sel.frame.center()),
            &mut text,
        )
        .unwrap();
    let u_sel = host
        .event_with_text(
            &ContentEvent::PointerUp(nested_sel.frame.center()),
            &mut text,
        )
        .unwrap();
    let recs_sel = host.drain_action_records();
    let intents_sel = surface.handle_actions(&mut host, Some("nested"), &recs_sel);
    assert!(
        d_sel.consumed && u_sel.activated,
        "reclick down={d_sel:?} up={u_sel:?}"
    );
    assert!(
        intents_sel.iter().any(
            |i| matches!(i, tekes_agent_components_ui::FilesIntent::NavigateDir(p) if p == "nested")
        ),
        "expected NavigateDir(nested) on already-selected dir, got {intents_sel:?}"
    );

    // Enter `nested`, verify `deep.txt` click emits OpenFile("nested/deep.txt")
    ws.navigate_to_dir("nested").unwrap();
    sync_view(&mut surface, &mut host, &ws);
    host.render(
        &mut Scene::new(),
        &mut text,
        bounds,
        bounds,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    let deep_parts = host
        .get(FILES_TREE_ID)
        .unwrap()
        .component::<TreeContent>()
        .unwrap()
        .semantic_parts();
    let deep = deep_parts
        .iter()
        .find(|p| p.semantics.name == "deep.txt")
        .expect("deep.txt row");
    let d_deep = host
        .event_with_text(&ContentEvent::PointerDown(deep.frame.center()), &mut text)
        .unwrap();
    let u_deep = host
        .event_with_text(&ContentEvent::PointerUp(deep.frame.center()), &mut text)
        .unwrap();
    let recs_deep = host.drain_action_records();
    let intents_deep = surface.handle_actions(&mut host, None, &recs_deep);
    assert!(d_deep.consumed && u_deep.activated);
    assert!(
        intents_deep.iter().any(|i| matches!(i, tekes_agent_components_ui::FilesIntent::OpenFile(p) if p == "nested/deep.txt")),
        "expected OpenFile(nested/deep.txt), got {intents_deep:?}"
    );

    // Parent directory button -> GoToParentDir
    let parent_pt = host.get(FILES_PARENT_BTN_ID).unwrap().frame().center();
    let _ = host
        .event_with_text(&ContentEvent::PointerDown(parent_pt), &mut text)
        .unwrap();
    let _ = host
        .event_with_text(&ContentEvent::PointerUp(parent_pt), &mut text)
        .unwrap();
    let parent_recs = host.drain_action_records();
    let parent_intents = surface.handle_actions(&mut host, None, &parent_recs);
    assert!(parent_intents.contains(&tekes_agent_components_ui::FilesIntent::GoToParentDir));
    ws.go_to_parent_dir().unwrap();

    // Same-name search (`dup.txt`) distinguishes dir-1/dup.txt and dir-2/dup.txt
    ws.set_file_search_query("dup.txt".to_owned());
    sync_view(&mut surface, &mut host, &ws);
    host.render(
        &mut Scene::new(),
        &mut text,
        bounds,
        bounds,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    let dup_parts = host
        .get(FILES_TREE_ID)
        .unwrap()
        .component::<TreeContent>()
        .unwrap()
        .semantic_parts();
    assert!(
        dup_parts
            .iter()
            .any(|p| p.semantics.name == "dir-1/dup.txt")
    );
    let dup2 = dup_parts
        .iter()
        .find(|p| p.semantics.name == "dir-2/dup.txt")
        .expect("dir-2/dup.txt row");
    let _ = host
        .event_with_text(&ContentEvent::PointerDown(dup2.frame.center()), &mut text)
        .unwrap();
    let _ = host
        .event_with_text(&ContentEvent::PointerUp(dup2.frame.center()), &mut text)
        .unwrap();
    let dup_recs = host.drain_action_records();
    let dup_intents = surface.handle_actions(&mut host, None, &dup_recs);
    assert!(
        dup_intents.iter().any(|i| matches!(i, tekes_agent_components_ui::FilesIntent::OpenFile(p) if p == "dir-2/dup.txt")),
        "expected OpenFile(dir-2/dup.txt), got {dup_intents:?}"
    );

    // Overflowing directory (30 entries) at scale=2.0 still accepts single click on row 3 & after scroll
    for i in 0..30 {
        std::fs::write(tmp.join(format!("extra-{i:02}.txt")), "x").unwrap();
    }
    ws.set_file_search_query(String::new());
    ws.refresh_all_blocking().unwrap();
    sync_view(&mut surface, &mut host, &ws);
    let compact_bounds = Rect::new(1000.19, 58.0, 423.81, 320.0);
    host.render(
        &mut Scene::new(),
        &mut text,
        compact_bounds,
        compact_bounds,
        Palette::from(Theme::LIGHT),
    )
    .unwrap();
    let ov_parts = host
        .get(FILES_TREE_ID)
        .unwrap()
        .component::<TreeContent>()
        .unwrap()
        .semantic_parts();
    let ov_nested = ov_parts
        .iter()
        .find(|p| p.semantics.name == "nested")
        .expect("overflow nested row");
    let d_ov = host
        .event_with_text(
            &ContentEvent::PointerDown(ov_nested.frame.center()),
            &mut text,
        )
        .unwrap();
    let u_ov = host
        .event_with_text(
            &ContentEvent::PointerUp(ov_nested.frame.center()),
            &mut text,
        )
        .unwrap();
    let ov_recs = host.drain_action_records();
    let ov_intents = surface.handle_actions(&mut host, None, &ov_recs);
    assert!(d_ov.consumed && u_ov.activated);
    assert!(
        ov_intents.iter().any(
            |i| matches!(i, tekes_agent_components_ui::FilesIntent::NavigateDir(p) if p == "nested")
        ),
        "overflow click expected NavigateDir(nested), got {ov_intents:?}"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
