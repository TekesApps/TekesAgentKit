use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tekes_agent_contract::*;
use tekes_agent_presentation::RunController;
use tekes_agent_session::SessionRuntime;
use tekes_agent_ui_bindings::{DraftProjectTarget, NoopWakeNotifier, RunWorkbenchBinding};

struct CaptureEndpoint {
    host: HostDescription,
    creates: Arc<Mutex<Vec<Value>>>,
}

struct CaptureConnector {
    host: HostDescription,
    creates: Arc<Mutex<Vec<Value>>>,
}

#[async_trait]
impl EndpointConnector for CaptureConnector {
    async fn connect(&self) -> tekes_agent_contract::Result<Arc<dyn SessionEndpoint>> {
        Ok(Arc::new(CaptureEndpoint {
            host: self.host.clone(),
            creates: Arc::clone(&self.creates),
        }))
    }
}

#[async_trait]
impl SessionEndpoint for CaptureEndpoint {
    fn identity(&self) -> &str {
        "kernel-live-tools"
    }

    fn host(&self) -> &HostDescription {
        &self.host
    }

    fn capabilities(&self) -> EndpointCapabilities {
        EndpointCapabilities::methods(&[
            "session.create",
            "session.prompt",
            "session.open",
            "workspace.list",
        ])
    }

    async fn follow(&self, target: StreamTarget) -> tekes_agent_contract::Result<FrameStream> {
        let frame = match target {
            StreamTarget::SessionInventory => json!({
                "type": "baseline",
                "generation": "g1",
                "snapshot": { "items": [] }
            }),
            StreamTarget::WorkspaceInventory => json!({
                "type": "baseline",
                "generation": "g1",
                "snapshot": { "items": [], "archivedSessionIds": [], "pinnedSessionIds": [] }
            }),
            StreamTarget::SessionControl => json!({
                "type": "baseline",
                "generation": "g1",
                "snapshot": { "queues": [], "jobs": [], "projections": [] }
            }),
            StreamTarget::Actionables => json!({ "type": "reset", "generation": "g1" }),
            StreamTarget::SessionJournal { address, .. } => json!({
                "type": "snapshot",
                "snapshot": {
                    "sessionId": address.session_id,
                    "generation": "g1",
                    "throughSequence": 0,
                    "windowLimit": 50,
                    "entries": [],
                    "hasMoreBefore": false
                }
            }),
            StreamTarget::SessionConversation { .. } => {
                return Err(tekes_agent_contract::Error::Unsupported("unused".into()));
            }
        };
        Ok(Box::pin(
            stream::once(async { Ok(frame) }).chain(stream::pending()),
        ))
    }

    async fn history_page(&self, _: HistoryRequest) -> tekes_agent_contract::Result<HistoryPage> {
        Err(tekes_agent_contract::Error::Unsupported("unused".into()))
    }

    async fn respond(&self, _: &str, _: i64, _: Value) -> tekes_agent_contract::Result<()> {
        Ok(())
    }

    async fn call(
        &self,
        method: &str,
        payload: Value,
        _: &str,
    ) -> tekes_agent_contract::Result<Value> {
        match method {
            "session.create" => {
                self.creates.lock().expect("creates").push(payload.clone());
                let sid = payload["sessionId"]
                    .as_str()
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| "live-tools-sid".to_owned());
                Ok(json!({ "sessionId": sid, "created": true }))
            }
            "session.open" => Ok(json!({ "sessionId": payload["sessionId"] })),
            "session.prompt" => Ok(json!({ "accepted": true })),
            _ => Err(tekes_agent_contract::Error::Unsupported(format!(
                "unused {method}"
            ))),
        }
    }

    async fn close(&self) {}
}

#[test]
fn live_kernel_tools_submit_scopes_execution_writable_roots_to_selected_second_folder_only() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime");
    let handle = rt.handle().clone();
    let creates = Arc::new(Mutex::new(Vec::<Value>::new()));
    let host: HostDescription = serde_json::from_value(json!({
        "protocolVersion": 4,
        "product": { "name": "p12-live-tools-synth", "version": "1" },
        "capabilities": [
            "session-journal",
            "session-inventory-sync",
            "workspace-sync",
            "session-control-sync",
            "actionable-sync"
        ],
        "cwd": "/tmp/p12-live-tools-test/alpha-primary",
        "home": "/home",
        "attachedSessions": 0,
        "canOpenPath": false
    }))
    .expect("host description");
    let connector: Arc<dyn EndpointConnector> = Arc::new(CaptureConnector {
        host,
        creates: Arc::clone(&creates),
    });
    let runtime = {
        let _g = rt.enter();
        Arc::new(SessionRuntime::spawn("kernel-live-tools", connector))
    };
    let (controller, run) = {
        let _g = rt.enter();
        let controller = Arc::new(RunController::new(Arc::clone(&runtime)).expect("controller"));
        let wake = Arc::new(NoopWakeNotifier);
        let run = RunWorkbenchBinding::new(
            "kernel-live-tools",
            runtime,
            Arc::clone(&controller),
            handle,
            wake,
        );
        (controller, run)
    };
    let _keep_controller = controller;
    let wait_ready = Instant::now() + Duration::from_secs(5);
    while Instant::now() < wait_ready {
        if matches!(
            run.connection_state(),
            tekes_agent_session::ConnectionState::Ready
        ) {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    run.set_live_kernel_tools(true);

    let alpha_primary = "/tmp/p12-live-tools-test/alpha-primary".to_owned();
    let alpha_sub = "/tmp/p12-live-tools-test/alpha-sub".to_owned();
    let folders = vec![alpha_primary.clone(), alpha_sub.clone()];

    run.begin_new_thread_draft(DraftProjectTarget {
        endpoint_id: "kernel-live-tools".to_owned(),
        workspace_id: "ws-alpha-sub".to_owned(),
        cwd: alpha_sub.clone(),
        label: "alpha-sub".to_owned(),
        is_remote: false,
    });
    run.set_active_draft_project_folders(folders.clone());

    let destination = run.current_destination().expect("draft destination");
    run.set_draft_text(&destination, "Verify live kernel tools roots".to_owned());
    run.submit_destination(&destination);

    let deadline = Instant::now() + Duration::from_secs(5);
    let payload = loop {
        if let Some(p) = creates.lock().expect("creates").first().cloned() {
            break p;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for session.create RPC payload"
        );
        std::thread::sleep(Duration::from_millis(15));
    };

    assert_eq!(payload["cwd"].as_str(), Some(alpha_sub.as_str()));
    assert_eq!(
        payload["projectFolders"],
        json!([alpha_primary, alpha_sub]),
        "projectFolders must carry both ordered project folders"
    );
    let execution = payload
        .get("execution")
        .expect("set_live_kernel_tools(true) must populate execution object");
    assert_eq!(
        execution["cwd"].as_str(),
        Some(alpha_sub.as_str()),
        "execution.cwd must match selected second folder"
    );
    assert_eq!(
        execution["read_roots"],
        json!([alpha_sub]),
        "execution.read_roots must stay scoped to alpha-sub only"
    );
    assert_eq!(
        execution["writable_roots"],
        json!([alpha_sub]),
        "execution.writable_roots must stay scoped to alpha-sub only (never expanded to primary)"
    );
}
