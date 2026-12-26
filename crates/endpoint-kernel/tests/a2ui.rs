use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tekes_agent_contract::a2ui::{
    KERNEL_A2UI_LAYER_ID, KERNEL_MAX_TEXT_BYTES, kernel_layer_version,
};
use tekes_agent_contract::{
    CreateSessionRequest, EndpointCapabilities, Error, FrameStream, HistoryPage, HistoryRequest,
    HostDescription, Product, Result, SessionEndpoint, SessionPreset, SessionPresetDefaults,
    SessionPresetLayer, SessionPresetResolution, StreamTarget,
};
use tekes_agent_endpoint_kernel::KernelConnector;
use tekes_agent_endpoint_kernel::a2ui::{
    KernelA2uiPreflightError, preflight_session_create, prepare_preflight, verify_resolution,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use tokio_tungstenite::{accept_async, tungstenite::Message};

fn ready_host() -> Value {
    json!({
        "type": "ready",
        "generation": "g",
        "host": {
            "protocolVersion": 4,
            "product": { "name": "TekesKernel", "version": "test" },
            "capabilities": [
                "session-inventory-sync",
                "session-control-sync",
                "actionable-sync",
                "session-journal"
            ],
            "cwd": "/work",
            "home": "/home",
            "attachedSessions": 0,
            "canOpenPath": false
        }
    })
}

#[derive(Clone, Debug)]
struct RecordedCall {
    path: String,
    rpc_id: String,
    payload: Value,
}

enum MockReply {
    Ok(Value),
    RemoteErr {
        code: &'static str,
        message: &'static str,
    },
}

async fn read_http_request(socket: &mut tokio::net::TcpStream) -> RecordedCall {
    let mut bytes = Vec::new();
    let header_end = loop {
        let mut byte = [0u8];
        socket.read_exact(&mut byte).await.unwrap();
        bytes.push(byte[0]);
        if bytes.ends_with(b"\r\n\r\n") {
            break bytes.len();
        }
    };
    let headers = String::from_utf8(bytes.clone()).unwrap();
    let path = headers
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .to_owned();
    let content_len: usize = headers
        .lines()
        .find_map(|line| {
            line.to_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse().unwrap())
        })
        .unwrap();
    bytes.resize(header_end + content_len, 0);
    socket.read_exact(&mut bytes[header_end..]).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes[header_end..]).unwrap();
    RecordedCall {
        path,
        rpc_id: body["rpcId"].as_str().unwrap().to_owned(),
        payload: body["payload"].clone(),
    }
}

async fn write_rpc_reply(socket: &mut tokio::net::TcpStream, rpc_id: &str, reply: MockReply) {
    let (status, body) = match reply {
        MockReply::Ok(value) => (
            "200 OK",
            json!({
                "type": "server-response",
                "rpcId": rpc_id,
                "result": { "ok": true, "value": value }
            }),
        ),
        MockReply::RemoteErr { code, message } => (
            "400 Bad Request",
            json!({
                "type": "server-response",
                "rpcId": rpc_id,
                "result": {
                    "ok": false,
                    "error": { "code": code, "message": message, "details": {} }
                }
            }),
        ),
    };
    let text = body.to_string();
    socket
        .write_all(
            format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
}

async fn spawn_mock_kernel(
    reply: MockReply,
) -> (
    String,
    Arc<Mutex<Vec<RecordedCall>>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let recorded_ref = Arc::clone(&recorded);
    let task = tokio::spawn(async move {
        let (ws_socket, _) = listener.accept().await.unwrap();
        let ws_task = tokio::spawn(async move {
            let mut ws = accept_async(ws_socket).await.unwrap();
            ws.send(Message::Text(ready_host().to_string().into()))
                .await
                .unwrap();
            let _ = ws.next().await;
        });
        let (mut socket, _) = listener.accept().await.unwrap();
        let call = read_http_request(&mut socket).await;
        let rpc_id = call.rpc_id.clone();
        recorded_ref.lock().unwrap().push(call);
        write_rpc_reply(&mut socket, &rpc_id, reply).await;
        ws_task.await.unwrap();
    });
    (url, recorded, task)
}

fn base_req() -> CreateSessionRequest {
    CreateSessionRequest {
        project_folders: Vec::new(),
        cwd: Some("/project".to_owned()),
        workspace_id: Some("ws-1".to_owned()),
        session_id: None,
        agent_preset: None,
        identity_profile: None,
        preset: None,
        execution: Some(json!({
            "cwd": "/project",
            "read_roots": ["/project"],
            "writable_roots": ["/project"],
            "toolchain_roots": [],
            "network": false,
            "allowed_tools": ["read", "write"],
            "mcp": []
        })),
    }
}

fn resolution_value(prompt: &str, layers: Value, defaults: Option<Value>) -> Value {
    let mut value = json!({
        "base": "general",
        "layers": layers,
        "presetText": format!("base instructions\n{prompt}"),
        "digest": "sha256:resolved-digest"
    });
    if let Some(d) = defaults {
        value["defaults"] = d;
    }
    value
}

#[tokio::test]
async fn preflight_resolves_coding_without_calling_create() {
    let prompt = "A2UI 1.0 coding instructions";
    let version = kernel_layer_version(prompt);
    let (url, recorded, task) = spawn_mock_kernel(MockReply::Ok(resolution_value(
        prompt,
        json!([
            { "kind": "kernel", "id": "coding", "version": "1" },
            { "kind": "inline", "id": KERNEL_A2UI_LAYER_ID, "version": version }
        ]),
        None,
    )))
    .await;

    let endpoint = KernelConnector::new("k", &url, "synthetic".to_owned())
        .unwrap()
        .with_timeout(Duration::from_secs(3))
        .connect_kernel()
        .await
        .unwrap();

    let mut req = base_req();
    req.identity_profile = Some("coding".to_owned());
    let preflight = preflight_session_create(&endpoint, &req, prompt, "resolve-1")
        .await
        .unwrap();
    assert_eq!(preflight.layer_id, KERNEL_A2UI_LAYER_ID);
    assert_eq!(preflight.layer_version, version);
    assert!(preflight.request.identity_profile.is_none());
    assert_eq!(
        preflight
            .request
            .preset
            .as_ref()
            .unwrap()
            .layers
            .as_deref()
            .unwrap()[0],
        SessionPresetLayer::Kernel {
            id: "coding".to_owned()
        }
    );
    endpoint.close().await;
    tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap();

    let calls = recorded.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, "/api/session.presets.resolve");
    assert_eq!(calls[0].rpc_id, "resolve-1");
    assert_eq!(calls[0].payload["execution"]["cwd"], json!("/project"));
    assert_eq!(calls[0].payload["preset"]["layers"][0]["id"], "coding");
    assert_eq!(
        calls[0].payload["preset"]["layers"][1]["id"],
        KERNEL_A2UI_LAYER_ID
    );
}

#[tokio::test]
async fn preflight_surfaces_remote_error_and_rejects_auto_before_network() {
    let prompt = "A2UI 1.0 instructions";
    let (url, recorded, task) = spawn_mock_kernel(MockReply::RemoteErr {
        code: "invalid-preset",
        message: "preset rejected",
    })
    .await;
    let endpoint = KernelConnector::new("k", &url, "synthetic".to_owned())
        .unwrap()
        .with_timeout(Duration::from_secs(3))
        .connect_kernel()
        .await
        .unwrap();

    let auto_err = preflight_session_create(&endpoint, &base_req(), prompt, "r-auto")
        .await
        .unwrap_err();
    assert!(matches!(auto_err, KernelA2uiPreflightError::Rejected(_)));
    assert!(recorded.lock().unwrap().is_empty());

    let mut req = base_req();
    req.identity_profile = Some("coding".to_owned());
    let remote_err = preflight_session_create(&endpoint, &req, prompt, "r-err")
        .await
        .unwrap_err();
    assert!(matches!(
        remote_err,
        KernelA2uiPreflightError::ResolveFailed(_)
    ));
    assert!(remote_err.to_string().contains("preset rejected"));
    endpoint.close().await;
    tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recorded.lock().unwrap().len(), 1);
}

#[test]
fn verify_resolution_rejects_missing_layer_text_oversize_and_clobbered_defaults() {
    let prompt = "A2UI 1.0 verify";
    let version = kernel_layer_version(prompt);
    let defaults = SessionPresetDefaults {
        provider: "configured".to_owned(),
        model: "flash".to_owned(),
        reasoning_effort: None,
    };
    let mut req = base_req();
    req.preset = Some(SessionPreset {
        layers: Some(vec![SessionPresetLayer::Kernel {
            id: "coding".to_owned(),
        }]),
        defaults: Some(defaults.clone()),
        ..SessionPreset::default()
    });
    let prepared = prepare_preflight(&req, prompt).unwrap();

    let good: SessionPresetResolution = serde_json::from_value(resolution_value(
        prompt,
        json!([
            { "kind": "kernel", "id": "coding", "version": "1" },
            { "kind": "inline", "id": KERNEL_A2UI_LAYER_ID, "version": version }
        ]),
        Some(serde_json::to_value(&defaults).unwrap()),
    ))
    .unwrap();
    verify_resolution(&req, &prepared, &good).unwrap();

    let mut missing_layer = good.clone();
    missing_layer.layers.pop();
    assert!(verify_resolution(&req, &prepared, &missing_layer).is_err());

    let mut missing_text = good.clone();
    missing_text.preset_text = "other text".to_owned();
    assert!(verify_resolution(&req, &prepared, &missing_text).is_err());

    let mut oversize = good.clone();
    oversize.preset_text = format!("{prompt}{}", "x".repeat(KERNEL_MAX_TEXT_BYTES));
    assert!(verify_resolution(&req, &prepared, &oversize).is_err());

    let mut dropped_coding = good.clone();
    dropped_coding.layers[0].id = "other".to_owned();
    assert!(verify_resolution(&req, &prepared, &dropped_coding).is_err());

    let mut clobbered_defaults = good;
    clobbered_defaults.defaults = Some(SessionPresetDefaults {
        provider: "other".to_owned(),
        model: "other".to_owned(),
        reasoning_effort: None,
    });
    assert!(verify_resolution(&req, &prepared, &clobbered_defaults).is_err());
}

struct NoResolveEndpoint {
    host: HostDescription,
}

#[async_trait]
impl SessionEndpoint for NoResolveEndpoint {
    fn identity(&self) -> &str {
        "no-resolve"
    }
    fn host(&self) -> &HostDescription {
        &self.host
    }
    fn capabilities(&self) -> EndpointCapabilities {
        EndpointCapabilities::methods(&["session.create"])
    }
    async fn follow(&self, _target: StreamTarget) -> Result<FrameStream> {
        Err(Error::Unsupported("follow".to_owned()))
    }
    async fn history_page(&self, _request: HistoryRequest) -> Result<HistoryPage> {
        Err(Error::Unsupported("history".to_owned()))
    }
    async fn respond(&self, _id: &str, _rev: i64, _outcome: Value) -> Result<()> {
        Err(Error::Unsupported("respond".to_owned()))
    }
    async fn call(&self, _method: &str, _payload: Value, _rpc_id: &str) -> Result<Value> {
        panic!("unexpected RPC call when session.presets.resolve is unsupported")
    }
    async fn close(&self) {}
}

#[tokio::test]
async fn unsupported_resolve_capability_returns_unsupported() {
    let endpoint = NoResolveEndpoint {
        host: HostDescription {
            protocol_version: 4,
            product: Product {
                name: "TekesKernel".to_owned(),
                version: "test".to_owned(),
            },
            capabilities: Default::default(),
            cwd: "/work".to_owned(),
            home: "/home".to_owned(),
            provider: None,
            model: None,
            attached_sessions: 0,
            can_open_path: false,
        },
    };
    let mut req = base_req();
    req.identity_profile = Some("general".to_owned());

    let err = preflight_session_create(&endpoint, &req, "A2UI 1.0", "r1")
        .await
        .unwrap_err();
    assert!(matches!(err, KernelA2uiPreflightError::Unsupported(_)));
}
