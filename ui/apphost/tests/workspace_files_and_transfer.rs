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
use tekes_agent_apphost::{ArtifactViewerContainer, SharedAgentWorkbench, WorkspaceFilesContainer};
use tekes_agent_components_ui::{
    ARTIFACT_BODY_SLOT_ID, ARTIFACT_HEADER_ID, ARTIFACT_TRANSFER_BAR_ID,
    ARTIFACT_TRANSFER_PRIMARY_BTN_ID, FILES_HEADER_ID, FILES_HIDDEN_BTN_ID, FILES_PARENT_BTN_ID,
    FILES_STATUS_PANEL_ID, FILES_STATUS_RETRY_BTN_ID, FILES_TREE_ID,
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
use tekes_ui_controls::composition::{Button, TextContent, TreeContent};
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
    workbench.register_open_project("fixture", "/tmp/ws-main", false);
    workbench.activate_project("fixture", "/tmp/ws-main", false);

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
        assert!(h.get(FILES_STATUS_PANEL_ID).is_some());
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
        assert_eq!(header.text(), "ws-local");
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
