use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tekes_agent_contract::*;
use tekes_agent_presentation::{
    ComposerDestination, RunController, RunScope, SidebarGroupBy, SidebarPreferences,
    ThreadPreferences,
};
use tekes_agent_session::{MemoryProjectionStore, SessionRuntime};
use tekes_agent_ui_bindings::{
    ComposerQuoteRequest, NoopWakeNotifier, RunWorkbenchBinding, SidebarWorkbenchBinding,
    UiWakeNotifier,
};
use tokio::sync::{Notify, mpsc};

#[derive(Clone)]
struct BlockerTestEndpoint {
    inner: Arc<Mutex<EndpointState>>,
    model_gate_a: Arc<Notify>,
    approval_gate_a: Arc<Notify>,
    connect_count: Arc<AtomicUsize>,
    block_reconnect: Arc<AtomicBool>,
    reconnecting: Arc<Notify>,
    reconnect_permit: Arc<Notify>,
    hold_inventory_conn2: Arc<AtomicBool>,
    inventory_follow_entered: Arc<Notify>,
    inventory_follow_release: Arc<Notify>,
    hold_journal_b: Arc<AtomicBool>,
    journal_b_entered: Arc<Notify>,
    journal_b_release: Arc<Notify>,
    cancel_disconnect_before_reply: Arc<AtomicBool>,
    cancel_entered: Arc<Notify>,
    hold_cancel: Arc<AtomicBool>,
    cancel_gate_entered: Arc<Notify>,
    cancel_release: Arc<Notify>,
    park_reject_cancel: Arc<AtomicBool>,
    park_reject_entered: Arc<Notify>,
    park_reject_release: Arc<Notify>,
    park_archive: Arc<AtomicBool>,
    park_archive_entered: Arc<Notify>,
    park_archive_release: Arc<Notify>,
    defer_archive_mutation: Arc<AtomicBool>,
    supports_recovery: Arc<AtomicBool>,
}

struct RenameGate {
    commit_done: Arc<Notify>,
    receipt_release: Arc<Notify>,
    receipt_returned: Arc<Notify>,
    hold_receipt: bool,
    forced_outcome: std::result::Result<(), String>,
}

impl RenameGate {
    fn held(forced_outcome: std::result::Result<(), String>) -> Arc<Self> {
        Arc::new(Self {
            commit_done: Arc::new(Notify::new()),
            receipt_release: Arc::new(Notify::new()),
            receipt_returned: Arc::new(Notify::new()),
            hold_receipt: true,
            forced_outcome,
        })
    }

    fn pass_through() -> Arc<Self> {
        Arc::new(Self {
            commit_done: Arc::new(Notify::new()),
            receipt_release: Arc::new(Notify::new()),
            receipt_returned: Arc::new(Notify::new()),
            hold_receipt: false,
            forced_outcome: Ok(()),
        })
    }
}

struct EndpointState {
    identity: String,
    rpcs: Vec<(String, Value)>,
    journal_txs: BTreeMap<String, mpsc::UnboundedSender<Result<Value>>>,
    journal_txs_by_conn: BTreeMap<(usize, String), mpsc::UnboundedSender<Result<Value>>>,
    journal_entries: BTreeMap<String, Vec<Value>>,
    journal_opens: Vec<(usize, String)>,
    journal_closes: Vec<(usize, String)>,
    inventory_tx: Option<mpsc::UnboundedSender<Result<Value>>>,
    running: BTreeMap<String, bool>,
    custom_items: Option<Vec<Value>>,
    control_projections: Vec<Value>,
    archived_ids: Vec<String>,
    archived_titles: BTreeMap<String, String>,
    supports_thread_search: bool,
    thread_search_max_limit: usize,
    thread_search_stale_once: bool,
    thread_search_cyclic_cursor: bool,
    thread_search_page2_gate: Option<Arc<RenameGate>>,
    use_workspace_stream: bool,
    rename_seq: i64,
    reject_rename: bool,
    rename_gates: BTreeMap<String, Arc<RenameGate>>,
    rename_commits: Vec<(String, i64)>,
    rename_receipts: Vec<(String, std::result::Result<i64, String>)>,
    reject_archive: bool,
    reject_unarchive: bool,
    reject_cancel: bool,
    transport_error_cancel: bool,
    reject_queue_update: bool,
    model_delay_a: bool,
    approval_delay_a: bool,
    controls_changed_b: bool,
    closed: Vec<String>,
}

impl BlockerTestEndpoint {
    fn new() -> Self {
        let mut running = BTreeMap::new();
        running.insert("a".to_owned(), false);
        running.insert("b".to_owned(), false);
        running.insert("c".to_owned(), false);
        let mut journal_entries = BTreeMap::new();
        journal_entries.insert(
            "a".to_owned(),
            vec![json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "init-a"}}})],
        );
        journal_entries.insert(
            "b".to_owned(),
            vec![json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "init-b"}}})],
        );
        journal_entries.insert(
            "c".to_owned(),
            vec![json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "init-c"}}})],
        );
        Self {
            inner: Arc::new(Mutex::new(EndpointState {
                identity: "blocker-test".to_owned(),
                rpcs: Vec::new(),
                journal_txs: BTreeMap::new(),
                journal_txs_by_conn: BTreeMap::new(),
                journal_entries,
                journal_opens: Vec::new(),
                journal_closes: Vec::new(),
                inventory_tx: None,
                running,
                custom_items: None,
                control_projections: Vec::new(),
                archived_ids: Vec::new(),
                archived_titles: BTreeMap::new(),
                supports_thread_search: false,
                thread_search_max_limit: 50,
                thread_search_stale_once: false,
                thread_search_cyclic_cursor: false,
                thread_search_page2_gate: None,
                use_workspace_stream: false,
                rename_seq: 10,
                reject_rename: false,
                rename_gates: BTreeMap::new(),
                rename_commits: Vec::new(),
                rename_receipts: Vec::new(),
                reject_archive: false,
                reject_unarchive: false,
                reject_cancel: false,
                transport_error_cancel: false,
                reject_queue_update: false,
                model_delay_a: false,
                approval_delay_a: false,
                controls_changed_b: false,
                closed: Vec::new(),
            })),
            model_gate_a: Arc::new(Notify::new()),
            approval_gate_a: Arc::new(Notify::new()),
            connect_count: Arc::new(AtomicUsize::new(0)),
            block_reconnect: Arc::new(AtomicBool::new(false)),
            reconnecting: Arc::new(Notify::new()),
            reconnect_permit: Arc::new(Notify::new()),
            hold_inventory_conn2: Arc::new(AtomicBool::new(false)),
            inventory_follow_entered: Arc::new(Notify::new()),
            inventory_follow_release: Arc::new(Notify::new()),
            hold_journal_b: Arc::new(AtomicBool::new(false)),
            journal_b_entered: Arc::new(Notify::new()),
            journal_b_release: Arc::new(Notify::new()),
            cancel_disconnect_before_reply: Arc::new(AtomicBool::new(false)),
            cancel_entered: Arc::new(Notify::new()),
            hold_cancel: Arc::new(AtomicBool::new(false)),
            cancel_gate_entered: Arc::new(Notify::new()),
            cancel_release: Arc::new(Notify::new()),
            park_reject_cancel: Arc::new(AtomicBool::new(false)),
            park_reject_entered: Arc::new(Notify::new()),
            park_reject_release: Arc::new(Notify::new()),
            park_archive: Arc::new(AtomicBool::new(false)),
            park_archive_entered: Arc::new(Notify::new()),
            park_archive_release: Arc::new(Notify::new()),
            defer_archive_mutation: Arc::new(AtomicBool::new(false)),
            supports_recovery: Arc::new(AtomicBool::new(false)),
        }
    }

    fn rpcs(&self) -> Vec<(String, Value)> {
        self.inner.lock().unwrap().rpcs.clone()
    }

    fn drop_connection(&self) {
        self.block_reconnect.store(true, Ordering::Release);
        let tx = self.inner.lock().unwrap().inventory_tx.take();
        if let Some(tx) = tx {
            let _ = tx.send(Err(Error::Disconnected));
        }
    }

    fn unblock_reconnect(&self) {
        self.block_reconnect.store(false, Ordering::Release);
        self.reconnect_permit.notify_waiters();
    }

    fn journal_opens(&self) -> Vec<(usize, String)> {
        self.inner.lock().unwrap().journal_opens.clone()
    }

    fn journal_closes(&self) -> Vec<(usize, String)> {
        self.inner.lock().unwrap().journal_closes.clone()
    }
}

struct TestSessionEndpoint {
    identity: String,
    conn: usize,
    host: HostDescription,
    source: BlockerTestEndpoint,
}

#[async_trait]
impl EndpointConnector for BlockerTestEndpoint {
    async fn connect(&self) -> Result<Arc<dyn SessionEndpoint>> {
        let conn = self.connect_count.fetch_add(1, Ordering::SeqCst) + 1;
        if conn > 1 && self.block_reconnect.load(Ordering::Acquire) {
            self.reconnecting.notify_waiters();
            while self.block_reconnect.load(Ordering::Acquire) {
                self.reconnect_permit.notified().await;
            }
        }
        let mut caps = vec![
            "session-journal",
            "actionable-sync",
            "session-control-sync",
            "session-inventory-sync",
        ];
        let identity = {
            let guard = self.inner.lock().unwrap();
            if guard.use_workspace_stream {
                caps.push("workspace-sync");
            }
            guard.identity.clone()
        };
        Ok(Arc::new(TestSessionEndpoint {
            identity,
            conn,
            host: serde_json::from_value(json!({
                "protocolVersion": 4,
                "product": {"name": "Kernel", "version": "0.9.23"},
                "capabilities": caps,
                "cwd": "/fixture",
                "home": "/fixture",
                "attachedSessions": 0,
                "canOpenPath": false
            }))
            .unwrap(),
            source: self.clone(),
        }))
    }
}

#[async_trait]
impl SessionEndpoint for TestSessionEndpoint {
    fn identity(&self) -> &str {
        &self.identity
    }
    fn host(&self) -> &HostDescription {
        &self.host
    }
    fn supports_recovery(&self) -> bool {
        self.source.supports_recovery.load(Ordering::Acquire)
    }
    fn capabilities(&self) -> EndpointCapabilities {
        let mut methods = vec![
            "session.prompt",
            "session.cancel",
            "session.updateQueue",
            "session.rename",
            "session.archive",
            "session.unarchive",
            "sessions.recover",
            "session.models",
            "session.selectModel",
            "approvals.policy",
            "approvals.mode",
            "approvals.select",
        ];
        if self.source.inner.lock().unwrap().supports_thread_search {
            methods.push("thread.search");
        }
        EndpointCapabilities::methods(&methods)
    }
    async fn follow(&self, target: StreamTarget) -> Result<FrameStream> {
        match target {
            StreamTarget::SessionInventory => {
                if self.conn == 2 && self.source.hold_inventory_conn2.load(Ordering::Acquire) {
                    self.source.inventory_follow_entered.notify_waiters();
                    self.source.inventory_follow_release.notified().await;
                }
                let (tx, rx) = mpsc::unbounded_channel();
                let mut guard = self.source.inner.lock().unwrap();
                let items = guard.custom_items.clone().unwrap_or_else(|| {
                    vec![
                        json!({"sessionId": "a", "running": guard.running["a"], "blank": false, "updatedAt": 10}),
                        json!({"sessionId": "b", "running": guard.running["b"], "blank": false, "updatedAt": 20}),
                        json!({"sessionId": "c", "running": guard.running["c"], "blank": false, "updatedAt": 30}),
                    ]
                });
                guard.inventory_tx = Some(tx);
                let baseline =
                    json!({"type": "baseline", "generation": "g", "snapshot": {"items": items}});
                let tail = stream::unfold(rx, |mut rx| async move {
                    rx.recv().await.map(|item| (item, rx))
                });
                Ok(Box::pin(stream::once(async { Ok(baseline) }).chain(tail)))
            }
            StreamTarget::WorkspaceInventory => {
                let guard = self.source.inner.lock().unwrap();
                let baseline = json!({
                    "type": "baseline",
                    "generation": "g",
                    "snapshot": {
                        "items": [],
                        "archivedSessionIds": guard.archived_ids.clone(),
                        "pinnedSessionIds": []
                    }
                });
                Ok(Box::pin(
                    stream::once(async { Ok(baseline) }).chain(stream::pending()),
                ))
            }
            StreamTarget::SessionControl => {
                let projections = self
                    .source
                    .inner
                    .lock()
                    .unwrap()
                    .control_projections
                    .clone();
                let baseline = json!({"type": "baseline", "generation": "g", "snapshot": {"queues": [], "jobs": [], "projections": projections}});
                Ok(Box::pin(
                    stream::once(async { Ok(baseline) }).chain(stream::pending()),
                ))
            }
            StreamTarget::Actionables => {
                let reset = json!({"type": "reset", "generation": "g"});
                Ok(Box::pin(
                    stream::once(async { Ok(reset) }).chain(stream::pending()),
                ))
            }
            StreamTarget::SessionJournal { address, .. } => {
                if address.session_id == "b" && self.source.hold_journal_b.load(Ordering::Acquire) {
                    self.source.journal_b_entered.notify_waiters();
                    self.source.journal_b_release.notified().await;
                }
                struct JournalDrop {
                    conn: usize,
                    sid: String,
                    inner: Arc<Mutex<EndpointState>>,
                }
                impl Drop for JournalDrop {
                    fn drop(&mut self) {
                        self.inner
                            .lock()
                            .unwrap()
                            .journal_closes
                            .push((self.conn, self.sid.clone()));
                    }
                }
                let sid = address.session_id.clone();
                let (tx, rx) = mpsc::unbounded_channel();
                let entries = {
                    let mut guard = self.source.inner.lock().unwrap();
                    guard.journal_opens.push((self.conn, sid.clone()));
                    guard.journal_txs.insert(sid.clone(), tx.clone());
                    guard
                        .journal_txs_by_conn
                        .insert((self.conn, sid.clone()), tx);
                    guard.journal_entries.get(&sid).cloned().unwrap_or_default()
                };
                let through = entries
                    .last()
                    .and_then(|e| e["event"]["seq"].as_i64())
                    .unwrap_or(0);
                let snap = json!({
                    "type": "snapshot",
                    "snapshot": {
                        "sessionId": sid,
                        "generation": "g",
                        "throughSequence": through,
                        "windowLimit": 50,
                        "entries": entries,
                        "hasMoreBefore": false
                    }
                });
                let guard = JournalDrop {
                    conn: self.conn,
                    sid: address.session_id.clone(),
                    inner: Arc::clone(&self.source.inner),
                };
                let tail = stream::unfold((rx, guard), |(mut rx, guard)| async move {
                    rx.recv().await.map(|item| (item, (rx, guard)))
                });
                Ok(Box::pin(stream::once(async { Ok(snap) }).chain(tail)))
            }
            _ => Err(unsupported("unsupported stream")),
        }
    }
    async fn history_page(&self, _: HistoryRequest) -> Result<HistoryPage> {
        Err(unsupported("unsupported history"))
    }
    async fn respond(&self, _: &str, _: i64, _: Value) -> Result<()> {
        Ok(())
    }
    async fn call(&self, method: &str, payload: Value, _rpc_id: &str) -> Result<Value> {
        self.source
            .inner
            .lock()
            .unwrap()
            .rpcs
            .push((method.to_owned(), payload.clone()));
        match method {
            "session.models" => {
                let sid = payload["sessionId"].as_str().unwrap_or("");
                if sid == "a" && self.source.inner.lock().unwrap().model_delay_a {
                    self.source.model_gate_a.notified().await;
                }
                let selected = if sid == "a"
                    || (sid == "b" && self.source.inner.lock().unwrap().controls_changed_b)
                {
                    "model-a"
                } else {
                    "model-b"
                };
                Ok(json!({
                    "groups": [{
                        "id": "mock",
                        "models": [
                            {"id": "model-a", "name": "model-a", "reasoning": {"efforts": ["low", "medium", "high"], "defaultEffort": "medium"}},
                            {"id": "model-b", "name": "model-b", "reasoning": {"efforts": ["low", "medium", "high"], "defaultEffort": "high"}}
                        ]
                    }],
                    "current": {"provider": "mock", "model": selected, "reasoningEffort": if sid == "a" { "medium" } else { "high" }}
                }))
            }
            "approvals.policy" => Ok(json!({
                "threadLevel": [
                    {"value": "workspace-write", "title": "Workspace Write"},
                    {"value": "read-only", "title": "Read Only"},
                    {"value": "danger-full-access", "title": "Full Access"}
                ],
                "serverLevel": {"currentValue": "workspace-write", "options": []}
            })),
            "approvals.mode" => {
                let sid = payload["sessionId"].as_str().unwrap_or("");
                if sid == "a" && self.source.inner.lock().unwrap().approval_delay_a {
                    self.source.approval_gate_a.notified().await;
                }
                let mode = if sid == "a"
                    || (sid == "b" && self.source.inner.lock().unwrap().controls_changed_b)
                {
                    "danger-full-access"
                } else {
                    "read-only"
                };
                Ok(json!({ "mode": mode }))
            }
            "session.cancel" => {
                if self.source.park_reject_cancel.swap(false, Ordering::AcqRel) {
                    let release = self.source.park_reject_release.notified();
                    tokio::pin!(release);
                    release.as_mut().enable();
                    self.source.park_reject_entered.notify_one();
                    release.await;
                    return Err(Error::Remote("cancel rejected".into()));
                }
                if self.source.hold_cancel.swap(false, Ordering::AcqRel) {
                    let release = self.source.cancel_release.notified();
                    tokio::pin!(release);
                    release.as_mut().enable();
                    self.source.cancel_gate_entered.notify_one();
                    release.await;
                }
                if self
                    .source
                    .cancel_disconnect_before_reply
                    .swap(false, Ordering::AcqRel)
                {
                    self.source.cancel_entered.notify_one();
                    self.source.drop_connection();
                    return Err(Error::Disconnected);
                }
                if self.source.inner.lock().unwrap().transport_error_cancel {
                    return Err(Error::Transport("receipt socket closed".into()));
                }
                if self.source.inner.lock().unwrap().reject_cancel {
                    return Err(Error::Remote("cancel rejected".into()));
                }
                Ok(json!({ "cancelled": true }))
            }
            "session.updateQueue" => {
                if self.source.inner.lock().unwrap().reject_queue_update {
                    return Err(Error::Remote("queue-item-not-found".into()));
                }
                Ok(json!({ "ok": true }))
            }
            "session.rename" => {
                let sid = payload["sessionId"].as_str().unwrap_or("").to_owned();
                let title = payload["title"].as_str().unwrap_or("").to_owned();
                let gate = self
                    .source
                    .inner
                    .lock()
                    .unwrap()
                    .rename_gates
                    .remove(&title);
                let (outcome, reply_value) = if let Some(gate_ref) = &gate
                    && let Err(err) = &gate_ref.forced_outcome
                {
                    (Err(err.clone()), None)
                } else {
                    let mut guard = self.source.inner.lock().unwrap();
                    if guard.reject_rename {
                        (Err("rename rejected".to_owned()), None)
                    } else if title.len() > 256 {
                        (Err("title-invalid: too long".to_owned()), None)
                    } else {
                        guard.rename_seq += 1;
                        let seq = guard.rename_seq;
                        if let Some(items) = guard.custom_items.as_mut()
                            && let Some(item) =
                                items.iter_mut().find(|item| item["sessionId"] == sid)
                        {
                            item["projections"] = json!({
                                "asOfSeq": seq,
                                "values": { "title": title }
                            });
                        }
                        if let Some(tx) = guard.inventory_tx.clone() {
                            let updated = guard
                                .custom_items
                                .as_ref()
                                .and_then(|items| {
                                    items.iter().find(|item| item["sessionId"] == sid).cloned()
                                })
                                .unwrap_or_else(|| {
                                    json!({
                                        "sessionId": sid,
                                        "running": guard.running.get(&sid).copied().unwrap_or(false),
                                        "blank": false,
                                        "updatedAt": 20,
                                        "projections": {
                                            "asOfSeq": seq,
                                            "values": { "title": title }
                                        }
                                    })
                                });
                            let _ = tx.send(Ok(json!({
                                "type": "upsert",
                                "generation": "g",
                                "session": updated
                            })));
                        }
                        guard.rename_commits.push((title.clone(), seq));
                        (Ok(seq), Some(json!({ "seq": seq, "title": title })))
                    }
                };
                if let Some(gate) = gate {
                    if gate.hold_receipt {
                        let wait = gate.receipt_release.notified();
                        tokio::pin!(wait);
                        wait.as_mut().enable();
                        gate.commit_done.notify_waiters();
                        wait.await;
                    } else {
                        gate.commit_done.notify_waiters();
                    }
                    self.source
                        .inner
                        .lock()
                        .unwrap()
                        .rename_receipts
                        .push((title, outcome.clone()));
                    gate.receipt_returned.notify_waiters();
                } else {
                    self.source
                        .inner
                        .lock()
                        .unwrap()
                        .rename_receipts
                        .push((title, outcome.clone()));
                }
                match outcome {
                    Ok(_) => Ok(reply_value.expect("ok rename reply")),
                    Err(err) => Err(Error::Remote(err.into())),
                }
            }
            "session.archive" => {
                let sid = payload["sessionId"].as_str().unwrap_or("").to_owned();
                let deferred = self.source.defer_archive_mutation.load(Ordering::Acquire);
                let reject_archive = {
                    let mut guard = self.source.inner.lock().unwrap();
                    if !deferred && !guard.reject_archive {
                        let captured_title = guard
                            .custom_items
                            .as_ref()
                            .and_then(|items| items.iter().find(|item| item["sessionId"] == sid))
                            .and_then(|item| {
                                item["projections"]["values"]["title"]
                                    .as_str()
                                    .or_else(|| item["title"].as_str())
                                    .map(str::to_owned)
                            });
                        if let Some(title) = captured_title {
                            guard.archived_titles.insert(sid.clone(), title);
                        }
                        if let Some(items) = guard.custom_items.as_mut() {
                            items.retain(|item| item["sessionId"] != sid);
                        }
                        if !guard.archived_ids.iter().any(|id| id == &sid) {
                            guard.archived_ids.push(sid.clone());
                        }
                        if guard.supports_thread_search
                            && let Some(tx) = guard.inventory_tx.clone()
                        {
                            let _ = tx.send(Ok(json!({
                                "type": "remove",
                                "generation": "g",
                                "sessionId": sid
                            })));
                        }
                    }
                    guard.reject_archive
                };
                if self.source.park_archive.swap(false, Ordering::AcqRel) {
                    let release = self.source.park_archive_release.notified();
                    tokio::pin!(release);
                    release.as_mut().enable();
                    self.source.park_archive_entered.notify_one();
                    release.await;
                }
                if reject_archive {
                    return Err(Error::Remote("archive rejected".into()));
                }
                let archived_ids = self.source.inner.lock().unwrap().archived_ids.clone();
                Ok(json!({ "archivedSessionIds": archived_ids }))
            }
            "sessions.recover" => Ok(json!({ "recoveredSessionIds": payload["sessionIds"] })),
            "session.unarchive" => {
                let sid = payload["sessionId"].as_str().unwrap_or("").to_owned();
                let mut guard = self.source.inner.lock().unwrap();
                if guard.reject_unarchive || !guard.archived_ids.iter().any(|id| id == &sid) {
                    return Err(Error::Remote(format!("session-not-found: {sid}").into()));
                }
                guard.archived_ids.retain(|id| id != &sid);
                let restored_title = guard.archived_titles.remove(&sid);
                let restored_item = {
                    let mut obj = json!({"sessionId": sid, "running": false, "blank": false, "updatedAt": 25});
                    if let Some(title) = restored_title {
                        obj["title"] = Value::String(title);
                    }
                    obj
                };
                if let Some(items) = guard.custom_items.as_mut()
                    && !items.iter().any(|item| item["sessionId"] == sid)
                {
                    items.push(restored_item.clone());
                }
                if guard.supports_thread_search
                    && let Some(tx) = guard.inventory_tx.clone()
                {
                    let _ = tx.send(Ok(json!({
                        "type": "upsert",
                        "generation": "g",
                        "session": restored_item
                    })));
                }
                Ok(json!({ "sessionId": sid }))
            }
            "thread.search" => {
                let query = payload["query"].as_str().unwrap_or("").trim().to_owned();
                if query.is_empty() {
                    return Err(Error::Remote("invalid-query".into()));
                }
                let visibility = payload["visibility"]
                    .as_str()
                    .unwrap_or("active")
                    .to_owned();
                let session_filter = payload
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let after = payload
                    .get("after")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<usize>().ok());
                let page2_gate = if after.is_some() {
                    let guard = self.source.inner.lock().unwrap();
                    if !guard.supports_thread_search {
                        return Err(unsupported("thread.search"));
                    }
                    guard.thread_search_page2_gate.clone()
                } else {
                    None
                };
                if let Some(gate) = page2_gate {
                    gate.commit_done.notify_one();
                    if gate.hold_receipt {
                        gate.receipt_release.notified().await;
                    }
                    gate.receipt_returned.notify_one();
                }

                let mut guard = self.source.inner.lock().unwrap();
                if !guard.supports_thread_search {
                    return Err(unsupported("thread.search"));
                }
                if after.is_some() && guard.thread_search_stale_once {
                    guard.thread_search_stale_once = false;
                    return Err(Error::Remote(
                        "search cursor catalog snapshot is stale".into(),
                    ));
                }
                let query_lower = query.to_lowercase();
                let requested_limit = payload
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(50)
                    .clamp(1, 50) as usize;
                let page_limit = requested_limit.min(guard.thread_search_max_limit.max(1));
                let mut scoped_archived_count = 0usize;
                let mut all_results = Vec::new();
                if matches!(visibility.as_str(), "archived" | "all") {
                    for sid in &guard.archived_ids {
                        if session_filter
                            .as_deref()
                            .is_some_and(|filter| filter != sid)
                        {
                            continue;
                        }
                        scoped_archived_count += 1;
                        let Some(title) = guard.archived_titles.get(sid) else {
                            continue;
                        };
                        if title.to_lowercase().contains(&query_lower) {
                            let exact = title.eq_ignore_ascii_case(&query);
                            all_results.push(json!({
                                "session_id": sid,
                                "title": title,
                                "updated_at": "2026-12-01T01:00:00.000Z",
                                "archived": true,
                                "as_of_seq": 2,
                                "score": if exact { 3000 } else { 2000 },
                                "match_class": if exact { "exact" } else { "prefix" }
                            }));
                        }
                    }
                }
                let start = after.unwrap_or(0).min(all_results.len());
                let end = (start + page_limit).min(all_results.len());
                let (reached_end, next_cursor) =
                    if guard.thread_search_cyclic_cursor && after == Some(100) {
                        (false, Some("50".to_owned()))
                    } else {
                        let reached_end = end >= all_results.len();
                        let next = (!reached_end).then(|| end.to_string());
                        (reached_end, next)
                    };
                let page_results = all_results[start..end].to_vec();
                let catalog_digest = if scoped_archived_count == 0 {
                    "sha256-4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945"
                        .to_owned()
                } else {
                    format!("sha256-nonempty-{scoped_archived_count}")
                };
                let mut response = json!({
                    "format": 1,
                    "catalogDigest": catalog_digest,
                    "reachedEnd": reached_end,
                    "results": page_results
                });
                if let Some(cursor) = next_cursor {
                    response["nextCursor"] = Value::String(cursor);
                }
                Ok(response)
            }
            "session.selectModel" | "approvals.select" => Ok(json!({ "ok": true })),
            "session.prompt" => Ok(json!({ "accepted": true })),
            _ => Ok(json!({})),
        }
    }
    async fn close(&self) {
        self.source
            .inner
            .lock()
            .unwrap()
            .closed
            .push("closed".into());
    }
}

fn setup_binding(
    endpoint: &BlockerTestEndpoint,
) -> (
    tokio::runtime::Runtime,
    Arc<SessionRuntime>,
    Arc<RunWorkbenchBinding>,
) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let handle = rt.handle().clone();
    let runtime = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            "blocker-test",
            Arc::new(endpoint.clone()),
        ));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        runtime
    });
    let controller =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
    let wake: Arc<dyn UiWakeNotifier> = Arc::new(NoopWakeNotifier);
    let binding = RunWorkbenchBinding::new(
        "blocker-test",
        Arc::clone(&runtime),
        controller,
        handle,
        wake,
    );
    (rt, runtime, binding)
}

#[derive(Default)]
struct CountingWake {
    count: AtomicUsize,
    notify: Notify,
    events: Mutex<Vec<Option<tokio::task::Id>>>,
}

impl CountingWake {
    fn count(&self) -> usize {
        self.count.load(Ordering::Acquire)
    }

    fn wait_at_least(&self, target: usize) {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while self.count() < target {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for wake count {target}, got {}",
                self.count()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    async fn wait_at_least_async(&self, target: usize) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.count() < target {
                let notified = self.notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.count() >= target {
                    return;
                }
                notified.await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "timed out waiting for wake count {target}, got {}",
                self.count()
            )
        });
    }

    async fn wait_condition_async(&self, label: &str, pred: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !pred() {
                let notified = self.notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if pred() {
                    return;
                }
                notified.await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {label}"));
    }

    fn find_new_task_id(&self, known_tasks: &[tokio::task::Id]) -> Option<tokio::task::Id> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .flatten()
            .copied()
            .find(|id| !known_tasks.contains(id))
    }

    async fn wait_first_task_id_async(&self, label: &str) -> tokio::task::Id {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = self.notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if let Some(id) = self.find_new_task_id(&[]) {
                    return id;
                }
                notified.await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {label}"))
    }

    async fn wait_for_new_task_wake_async(
        &self,
        label: &str,
        known_tasks: &mut Vec<tokio::task::Id>,
    ) -> tokio::task::Id {
        let id = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = self.notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if let Some(id) = self.find_new_task_id(known_tasks) {
                    return id;
                }
                notified.await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {label}"));
        known_tasks.push(id);
        id
    }
}

impl UiWakeNotifier for CountingWake {
    fn wake(&self) {
        self.events.lock().unwrap().push(tokio::task::try_id());
        self.count.fetch_add(1, Ordering::AcqRel);
        self.notify.notify_waiters();
    }
}

fn wait_until(name: &str, pred: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !pred() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {name}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn setup_binding_with_wake(
    endpoint: &BlockerTestEndpoint,
) -> (
    tokio::runtime::Runtime,
    Arc<SessionRuntime>,
    Arc<RunWorkbenchBinding>,
    Arc<CountingWake>,
) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let handle = rt.handle().clone();
    let runtime = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            "blocker-test",
            Arc::new(endpoint.clone()),
        ));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        runtime
    });
    let controller =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
    let wake = Arc::new(CountingWake::default());
    let binding = RunWorkbenchBinding::new(
        "blocker-test",
        Arc::clone(&runtime),
        controller,
        handle,
        wake.clone(),
    );
    (rt, runtime, binding, wake)
}

async fn wait_store(runtime: &SessionRuntime, pred: impl Fn(&MemoryProjectionStore) -> bool) {
    let mut sub = runtime.subscribe();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if runtime.inspect(&pred) {
                return;
            }
            sub.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
}

#[test]
fn blocker1_stale_epoch_and_failed_cancel_record_session_scoped_error() {
    let endpoint = BlockerTestEndpoint::new();
    let (rt, runtime, binding) = setup_binding(&endpoint);
    binding.open_initial_session("a").unwrap();

    // Start running turn on A so can_cancel becomes true.
    let tx_a = endpoint.inner.lock().unwrap().journal_txs["a"].clone();
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {
            "event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}
        }
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions.get("a").is_some_and(|sess| sess.run_open)
    }));

    let scope_a = RunScope::main("blocker-test", "a");
    let current_epoch = runtime.inspect(|s| s.connection_epoch);
    // Cancel at stale epoch must NOT emit session.cancel and must record error on session A.
    binding.cancel_scope_at_epoch(current_epoch + 99, &scope_a);
    for _ in 0..40 {
        if binding.session_error("a").is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(binding.session_error("a").is_some());
    assert_eq!(binding.session_error("b"), None);
    assert!(
        !endpoint.rpcs().iter().any(|(m, _)| m == "session.cancel"),
        "stale epoch cancel must never call session.cancel"
    );

    // Endpoint failure on live cancel at current epoch must also surface on session A only.
    binding.clear_session_error("a");
    endpoint.inner.lock().unwrap().reject_cancel = true;
    binding.cancel_scope_at_epoch(current_epoch, &scope_a);
    for _ in 0..40 {
        if binding.session_error("a").is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let err_a = binding.session_error("a").unwrap();
    assert!(
        err_a.contains("cancel rejected"),
        "unexpected err_a: {err_a}"
    );
    assert_eq!(binding.session_error("b"), None);
    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn blocker2_background_draft_and_delayed_model_approval_isolation() {
    let endpoint = BlockerTestEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.model_delay_a = true;
        guard.approval_delay_a = true;
    }
    let (rt, runtime, binding) = setup_binding(&endpoint);
    binding.open_initial_session("a").unwrap();

    let dest_a = ComposerDestination::run(RunScope::main("blocker-test", "a"));
    let dest_b = ComposerDestination::run(RunScope::main("blocker-test", "b"));
    binding.set_draft_text(&dest_a, "draft-alpha".into());
    binding.set_draft_text(&dest_b, "draft-beta".into());

    // Part A: Select B, attach + quote onto background A -> neither side's text is overwritten.
    binding.select_session("b");
    binding.attach_file_path(Some(dest_a.clone()), "/tmp/bg.rs".into());
    binding.apply_quote(ComposerQuoteRequest {
        destination: Some(dest_a.clone()),
        reference: ArtifactSelectionReference {
            document_id: "doc-1".into(),
            artifact_id: "art-1".into(),
            artifact_type: "file".into(),
            field_path: vec!["src".into()],
            revision: "r1".into(),
            digest: "d1".into(),
            range: Utf16SelectionRange {
                location: 0,
                length: 4,
            },
            quote: "code".into(),
            context_before: String::new(),
            context_after: String::new(),
        },
        comment: "note".into(),
    });
    assert_eq!(binding.controller().snapshot().draft.text, "draft-beta");
    binding.select_session("a");
    let snap_a = binding.run_snapshot();
    assert_eq!(snap_a.draft.text, "draft-alpha");
    assert_eq!(snap_a.draft.artifacts.len(), 1);
    assert_eq!(snap_a.draft.annotations.len(), 1);

    // Part B: Trigger A's delayed controls while selected, then immediately switch to B.
    binding.refresh_controls();
    std::thread::sleep(Duration::from_millis(20));
    binding.select_session("b");

    // Wait for B's immediate controls (model-b + Read Only) to load.
    for _ in 0..80 {
        if binding.selected_model() == "model-b" && binding.selected_preset() == "Read Only" {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(binding.selected_model(), "model-b");
    assert_eq!(binding.selected_preset(), "Read Only");

    // Release A's delayed model-a and danger-full-access responses while B remains selected.
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.model_delay_a = false;
        guard.approval_delay_a = false;
    }
    endpoint.model_gate_a.notify_waiters();
    endpoint.approval_gate_a.notify_waiters();
    std::thread::sleep(Duration::from_millis(40));

    // B's active UI controls and submission settings MUST stay model-b and read-only.
    assert_eq!(binding.selected_model(), "model-b");
    assert_eq!(binding.selected_preset(), "Read Only");
    // Force a real mismatch at submit. Matching live settings skip redundant writes.
    endpoint.inner.lock().unwrap().controls_changed_b = true;
    binding.submit_destination(&dest_b);
    for _ in 0..80 {
        if endpoint
            .rpcs()
            .iter()
            .any(|(m, p)| m == "session.prompt" && p["sessionId"] == "b")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let rpcs = endpoint.rpcs();
    assert!(
        rpcs.iter()
            .any(|(m, p)| m == "session.prompt" && p["sessionId"] == "b")
    );
    assert!(rpcs.iter().any(|(m, p)| {
        m == "session.selectModel" && p["sessionId"] == "b" && p["model"] == "model-b"
    }));
    assert!(rpcs.iter().any(|(m, p)| {
        m == "approvals.select" && p["sessionId"] == "b" && p["mode"] == "read-only"
    }));
    assert!(!rpcs.iter().any(|(m, p)| {
        (m == "session.selectModel" || m == "approvals.select")
            && p["sessionId"] == "b"
            && (p["model"] == "model-a" || p["mode"] == "danger-full-access")
    }));

    // Part C: Start A running while selected, switch to B (deferred close keeps A streaming until settled),
    // verify A does not bleed into B, and switching back to A shows 1 complete turn.
    binding.select_session("a");
    for _ in 0..40 {
        if runtime.inspect(|s| s.sessions.get("a").is_some_and(|sess| sess.journal_ready)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let tx_a = endpoint.inner.lock().unwrap().journal_txs["a"].clone();
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {
            "event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}
        }
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions.get("a").is_some_and(|sess| sess.run_open)
    }));

    binding.select_session("b");
    let assistant_ev = json!({"event": {"type": "assistant/message", "seq": 2, "time": 3, "data": {"turn": 1, "step": 1, "sessionFinal": true, "message": {"id": "ma-1", "content": [{"type": "text", "text": "alpha-only-reply"}]}}}});
    let end_ev = json!({"event": {"type": "turn/end", "seq": 3, "time": 4, "data": {"turn": 1, "reason": "completed"}}});
    {
        let mut guard = endpoint.inner.lock().unwrap();
        let entries = guard.journal_entries.get_mut("a").unwrap();
        entries.push(
            json!({"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}),
        );
        entries.push(assistant_ev.clone());
        entries.push(end_ev.clone());
    }
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": assistant_ev
    })))
    .unwrap();
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": end_ev
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions
            .get("a")
            .is_some_and(|sess| !sess.run_open && !sess.journal_ready)
    }));
    assert!(
        !binding
            .run_snapshot()
            .transcript
            .items
            .iter()
            .any(|item| item.text.contains("alpha-only-reply")),
        "background A text must never bleed into selected B"
    );

    binding.select_session("a");
    for _ in 0..60 {
        if binding
            .run_snapshot()
            .transcript
            .items
            .iter()
            .any(|item| item.text.contains("alpha-only-reply"))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        binding
            .run_snapshot()
            .transcript
            .items
            .iter()
            .filter(|item| item.text.contains("alpha-only-reply"))
            .count(),
        1
    );
    assert_eq!(binding.selected_model(), "model-a");
    assert_eq!(binding.selected_preset(), "Full Access");
    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn blocker3_dropping_binding_releases_visited_session_journals_on_shared_runtime() {
    let endpoint = BlockerTestEndpoint::new();
    let (rt, runtime, binding) = setup_binding(&endpoint);

    binding.open_initial_session("a").unwrap();
    assert!(runtime.inspect(|s| s.sessions["a"].journal_ready));

    binding.select_session("b");
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions.get("b").is_some_and(|sess| sess.journal_ready)
            && !s.sessions.get("a").is_some_and(|sess| sess.journal_ready)
    }));

    // Drop binding outside Tokio task while shared SessionRuntime remains alive -> B journal must close.
    drop(binding);
    rt.block_on(wait_store(&runtime, |s| {
        !s.sessions.get("b").is_some_and(|sess| sess.journal_ready)
            && !s.sessions.get("a").is_some_and(|sess| sess.journal_ready)
    }));

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn disconnected_switch_a_to_b_auto_loads_b_history_and_deltas_on_reconnect() {
    let endpoint = BlockerTestEndpoint::new();
    let (rt, runtime, binding) = setup_binding(&endpoint);
    binding.open_initial_session("a").unwrap();
    assert!(runtime.inspect(|s| s.sessions["a"].journal_ready));

    // Drop connection and wait for reconnect barrier.
    endpoint.drop_connection();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection != tekes_agent_session::ConnectionState::Ready
    }));
    rt.block_on(endpoint.reconnecting.notified());

    // Switch A -> B while disconnected; allow the spawned lease release to reach the disconnected
    // runtime before unblocking reconnect, and never call select_session("b") again.
    binding.select_session("b");
    assert_eq!(
        binding.current_scope().map(|s| s.session_id),
        Some("b".to_owned())
    );
    assert!(!runtime.inspect(|s| s.sessions.get("b").is_some_and(|sess| sess.journal_ready)));
    std::thread::sleep(Duration::from_millis(25));

    let epoch_before = runtime.inspect(|s| s.connection_epoch);
    let rpcs_before = endpoint.rpcs().len();
    endpoint.unblock_reconnect();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch_before
            && s.sessions.get("b").is_some_and(|sess| sess.journal_ready)
    }));

    // Wait for B's snapshot to populate in binding WITHOUT another click/select_session.
    for _ in 0..50 {
        if binding
            .run_snapshot()
            .transcript
            .items
            .iter()
            .any(|item| item.text.contains("init-b"))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        binding
            .run_snapshot()
            .transcript
            .items
            .iter()
            .any(|item| item.text.contains("init-b")),
        "B real history must load automatically after reconnect"
    );

    // Stream live delta onto B and verify it arrives cleanly on conn 2.
    let tx_b = endpoint.inner.lock().unwrap().journal_txs["b"].clone();
    tx_b.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "b",
        "entry": {
            "event": {
                "type": "assistant/message",
                "seq": 1,
                "time": 2,
                "data": {
                    "turn": 1,
                    "step": 1,
                    "sessionFinal": true,
                    "message": {"id": "mb-1", "content": [{"type": "text", "text": "live-after-reconnect-b"}]}
                }
            }
        }
    })))
    .unwrap();
    for _ in 0..50 {
        if binding
            .run_snapshot()
            .transcript
            .items
            .iter()
            .any(|item| item.text.contains("live-after-reconnect-b"))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        binding
            .run_snapshot()
            .transcript
            .items
            .iter()
            .any(|item| item.text.contains("live-after-reconnect-b"))
    );

    // Idle A must NOT be reopened on conn 2; no prompt or cancel RPC re-sent.
    let opens = endpoint.journal_opens();
    assert!(opens.contains(&(2, "b".to_owned())));
    assert!(!opens.contains(&(2, "a".to_owned())));
    let closes = endpoint.journal_closes();
    assert!(closes.contains(&(1, "a".to_owned())));
    assert!(
        !endpoint.rpcs()[rpcs_before..]
            .iter()
            .any(|(m, _)| m == "session.prompt" || m == "session.cancel")
    );

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn disconnected_switch_a_to_b_to_c_retains_only_c_subscription_on_reconnect() {
    let endpoint = BlockerTestEndpoint::new();
    let (rt, runtime, binding) = setup_binding(&endpoint);
    binding.open_initial_session("a").unwrap();

    endpoint.drop_connection();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection != tekes_agent_session::ConnectionState::Ready
    }));
    rt.block_on(endpoint.reconnecting.notified());

    binding.select_session("b");
    binding.select_session("c");
    std::thread::sleep(Duration::from_millis(25));

    let epoch_before = runtime.inspect(|s| s.connection_epoch);
    endpoint.unblock_reconnect();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch_before
            && s.sessions.get("c").is_some_and(|sess| sess.journal_ready)
    }));

    std::thread::sleep(Duration::from_millis(40));
    let conn2_opens: Vec<String> = endpoint
        .journal_opens()
        .into_iter()
        .filter(|(conn, _)| *conn == 2)
        .map(|(_, sid)| sid)
        .collect();
    assert_eq!(conn2_opens, vec!["c".to_owned()]);
    assert!(!runtime.inspect(|s| s.sessions["a"].journal_ready));
    assert!(!runtime.inspect(|s| s.sessions["b"].journal_ready));
    assert!(runtime.inspect(|s| s.sessions["c"].journal_ready));
    for _ in 0..50 {
        if binding
            .run_snapshot()
            .transcript
            .items
            .iter()
            .any(|item| item.text.contains("init-c"))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        binding
            .run_snapshot()
            .transcript
            .items
            .iter()
            .any(|item| item.text.contains("init-c"))
    );

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn dropping_binding_while_disconnected_does_not_open_history_and_preserves_other_observer() {
    let endpoint = BlockerTestEndpoint::new();
    let (rt, runtime, binding) = setup_binding(&endpoint);
    binding.open_initial_session("a").unwrap();
    let other_lease_b = rt.block_on(runtime.acquire_history("b")).unwrap();
    assert!(runtime.inspect(|s| s.sessions["b"].journal_ready));

    endpoint.drop_connection();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection != tekes_agent_session::ConnectionState::Ready
    }));
    rt.block_on(endpoint.reconnecting.notified());

    binding.select_session("c");
    drop(binding);
    std::thread::sleep(Duration::from_millis(25));

    let epoch_before = runtime.inspect(|s| s.connection_epoch);
    endpoint.unblock_reconnect();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch_before
            && s.sessions.get("b").is_some_and(|sess| sess.journal_ready)
    }));
    std::thread::sleep(Duration::from_millis(40));

    let conn2_opens: Vec<String> = endpoint
        .journal_opens()
        .into_iter()
        .filter(|(conn, _)| *conn == 2)
        .map(|(_, sid)| sid)
        .collect();
    assert_eq!(conn2_opens, vec!["b".to_owned()]);
    assert!(!runtime.inspect(|s| s.sessions["c"].journal_ready));
    assert!(!runtime.inspect(|s| s.sessions["a"].journal_ready));
    assert!(runtime.inspect(|s| s.sessions["b"].journal_ready));

    rt.block_on(other_lease_b.release()).unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        !s.sessions.get("b").is_some_and(|sess| sess.journal_ready)
    }));
    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn open_initial_session_disconnected_fresh_binding_preserves_empty_selection_and_opens_nothing() {
    let endpoint = BlockerTestEndpoint::new();
    let (rt, runtime, binding) = setup_binding(&endpoint);

    endpoint.drop_connection();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection != tekes_agent_session::ConnectionState::Ready
    }));
    rt.block_on(endpoint.reconnecting.notified());

    let err = binding
        .open_initial_session("b")
        .expect_err("initial open during disconnect must fail");
    assert!(matches!(err, Error::Disconnected));
    assert!(binding.current_scope().is_none());

    let epoch_before = runtime.inspect(|s| s.connection_epoch);
    endpoint.unblock_reconnect();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch_before
    }));
    std::thread::sleep(Duration::from_millis(50));

    let conn2_opens: Vec<_> = endpoint
        .journal_opens()
        .into_iter()
        .filter(|(conn, _)| *conn == 2)
        .collect();
    assert!(
        conn2_opens.is_empty(),
        "unexpected conn2 opens: {conn2_opens:?}"
    );
    assert!(!runtime.inspect(|s| s.sessions["b"].journal_ready));
    assert!(binding.current_scope().is_none());
    assert!(
        !binding
            .run_snapshot()
            .transcript
            .items
            .iter()
            .any(|item| item.text.contains("init-b"))
    );

    // Once reconnected, opening B succeeds with selection and lease consistent.
    binding.open_initial_session("b").unwrap();
    assert_eq!(
        binding.current_scope().map(|s| s.session_id),
        Some("b".to_owned())
    );
    assert!(runtime.inspect(|s| s.sessions["b"].journal_ready));
    assert!(
        binding
            .run_snapshot()
            .transcript
            .items
            .iter()
            .any(|item| item.text.contains("init-b"))
    );
    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn open_initial_session_disconnected_with_previous_selection_preserves_a_and_never_opens_b() {
    let endpoint = BlockerTestEndpoint::new();
    let (rt, runtime, binding) = setup_binding(&endpoint);
    binding.open_initial_session("a").unwrap();
    assert!(runtime.inspect(|s| s.sessions["a"].journal_ready));

    endpoint.drop_connection();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection != tekes_agent_session::ConnectionState::Ready
    }));
    rt.block_on(endpoint.reconnecting.notified());

    let err = binding
        .open_initial_session("b")
        .expect_err("initial open during disconnect must fail");
    assert!(matches!(err, Error::Disconnected));
    assert_eq!(
        binding.current_scope().map(|s| s.session_id),
        Some("a".to_owned())
    );

    let epoch_before = runtime.inspect(|s| s.connection_epoch);
    endpoint.unblock_reconnect();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch_before
            && s.sessions.get("a").is_some_and(|sess| sess.journal_ready)
    }));
    std::thread::sleep(Duration::from_millis(50));

    let conn2_opens: Vec<String> = endpoint
        .journal_opens()
        .into_iter()
        .filter(|(conn, _)| *conn == 2)
        .map(|(_, sid)| sid)
        .collect();
    assert_eq!(conn2_opens, vec!["a".to_owned()]);
    assert!(runtime.inspect(|s| s.sessions["a"].journal_ready));
    assert!(!runtime.inspect(|s| s.sessions["b"].journal_ready));
    assert_eq!(
        binding.current_scope().map(|s| s.session_id),
        Some("a".to_owned())
    );
    assert!(
        binding
            .run_snapshot()
            .transcript
            .items
            .iter()
            .any(|item| item.text.contains("init-a"))
    );
    assert!(
        !binding
            .run_snapshot()
            .transcript
            .items
            .iter()
            .any(|item| item.text.contains("init-b"))
    );
    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn switching_from_running_a_to_b_during_reconnect_handshake_keeps_a_until_turn_end_and_shows_only_b()
 {
    let endpoint = BlockerTestEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.running.insert("a".to_owned(), true);
        guard.journal_entries.insert(
            "a".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "init-a"}}}),
                json!({"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}),
            ],
        );
    }
    let (rt, runtime, binding) = setup_binding(&endpoint);
    binding.open_initial_session("a").unwrap();
    assert!(runtime.inspect(|s| s.sessions["a"].journal_ready && s.sessions["a"].run_open));

    endpoint.hold_inventory_conn2.store(true, Ordering::Release);
    endpoint.drop_connection();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection != tekes_agent_session::ConnectionState::Ready
    }));
    rt.block_on(endpoint.reconnecting.notified());
    endpoint.unblock_reconnect();
    rt.block_on(endpoint.inventory_follow_entered.notified());

    binding.select_session("b");
    assert_eq!(
        binding.current_scope().map(|s| s.session_id),
        Some("b".to_owned())
    );
    std::thread::sleep(Duration::from_millis(25));

    endpoint.inventory_follow_release.notify_one();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.sessions.get("b").is_some_and(|sess| sess.journal_ready)
    }));

    for _ in 0..50 {
        if binding
            .run_snapshot()
            .transcript
            .items
            .iter()
            .any(|item| item.text.contains("init-b"))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let snap = binding.run_snapshot();
    assert!(
        snap.transcript
            .items
            .iter()
            .any(|item| item.text.contains("init-b"))
    );
    assert!(
        !snap
            .transcript
            .items
            .iter()
            .any(|item| item.text.contains("init-a"))
    );

    assert!(endpoint.journal_opens().contains(&(2, "a".to_owned())));
    std::thread::sleep(Duration::from_millis(50));
    assert!(
        !endpoint.journal_closes().contains(&(2, "a".to_owned())),
        "A journal closed prematurely on conn 2: {:?}",
        endpoint.journal_closes()
    );
    assert!(runtime.inspect(|s| s.sessions["a"].journal_ready && s.sessions["a"].run_open));

    let tx_a = endpoint.inner.lock().unwrap().journal_txs_by_conn[&(2, "a".to_owned())].clone();
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {
            "event": {
                "type": "turn/end",
                "seq": 2,
                "time": 4,
                "data": {"turn": 1, "reason": "completed"}
            }
        }
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        !s.sessions["a"].journal_ready && !s.sessions["a"].run_open
    }));
    for _ in 0..50 {
        if endpoint.journal_closes().contains(&(2, "a".to_owned())) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(endpoint.journal_closes().contains(&(2, "a".to_owned())));
    assert_eq!(
        binding.current_scope().map(|s| s.session_id),
        Some("b".to_owned())
    );
    assert!(runtime.inspect(|s| s.sessions["b"].journal_ready));
    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn overlapping_open_initial_session_b_and_select_session_c_keeps_selection_history_and_lease_on_c_across_reconnect()
 {
    let endpoint = BlockerTestEndpoint::new();
    let (rt, runtime, binding) = setup_binding(&endpoint);
    binding.open_initial_session("a").unwrap();
    assert!(runtime.inspect(|s| s.sessions["a"].journal_ready));

    endpoint.hold_journal_b.store(true, Ordering::Release);
    std::thread::scope(|scope| {
        let binding_b = &binding;
        let opener = scope.spawn(move || binding_b.open_initial_session("b"));
        rt.block_on(endpoint.journal_b_entered.notified());

        let rx = binding.controller().subscribe();
        let watch_guard = rx.borrow();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let binding_c = &binding;
        let selector = scope.spawn(move || {
            started_tx.send(()).unwrap();
            binding_c.select_session("c");
        });
        started_rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(30));

        endpoint.journal_b_release.notify_one();
        std::thread::sleep(Duration::from_millis(30));
        assert!(!opener.is_finished() && !selector.is_finished());
        assert!(
            !runtime.inspect(|s| s.sessions.get("c").is_some_and(|sess| sess.journal_ready)),
            "C must not acquire history before selection publication completes"
        );
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let binding_getter = &binding;
        scope.spawn(move || {
            let _ = binding_getter.session_error("a");
            let _ = binding_getter.error_for_session(Some("a"));
            let _ = binding_getter.last_error();
            let _ = binding_getter.endpoint_id();
            let _ = binding_getter.sidebar_rows();
            let _ = done_tx.send(());
        });
        done_rx
            .recv_timeout(Duration::from_millis(300))
            .expect("public getters must not deadlock while watch guard held");
        drop(watch_guard);

        let b_res = opener.join().unwrap();
        selector.join().unwrap();
        assert!(matches!(b_res, Err(Error::Disconnected)));
        assert!(
            endpoint.journal_closes().contains(&(1, "b".to_owned())),
            "stale B journal must already be closed once opener returns Err(Disconnected)"
        );
    });

    rt.block_on(wait_store(&runtime, |s| {
        s.sessions.get("c").is_some_and(|sess| sess.journal_ready)
            && !s.sessions.get("b").is_some_and(|sess| sess.journal_ready)
            && !s.sessions.get("a").is_some_and(|sess| sess.journal_ready)
    }));
    for _ in 0..50 {
        if binding
            .run_snapshot()
            .transcript
            .items
            .iter()
            .any(|item| item.text.contains("init-c"))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        binding.current_scope().map(|s| s.session_id),
        Some("c".to_owned())
    );
    let snap = binding.run_snapshot();
    assert!(
        snap.transcript
            .items
            .iter()
            .any(|item| item.text.contains("init-c"))
    );
    assert!(
        !snap
            .transcript
            .items
            .iter()
            .any(|item| item.text.contains("init-b"))
    );

    // Reconnect and confirm C remains selected, open, and visible.
    let epoch_before = runtime.inspect(|s| s.connection_epoch);
    endpoint.drop_connection();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection != tekes_agent_session::ConnectionState::Ready
    }));
    rt.block_on(endpoint.reconnecting.notified());
    endpoint.unblock_reconnect();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch_before
            && s.sessions.get("c").is_some_and(|sess| sess.journal_ready)
    }));
    std::thread::sleep(Duration::from_millis(40));
    let conn2_opens: Vec<String> = endpoint
        .journal_opens()
        .into_iter()
        .filter(|(conn, _)| *conn == 2)
        .map(|(_, sid)| sid)
        .collect();
    assert_eq!(conn2_opens, vec!["c".to_owned()]);
    assert_eq!(
        binding.current_scope().map(|s| s.session_id),
        Some("c".to_owned())
    );
    assert!(
        binding
            .run_snapshot()
            .transcript
            .items
            .iter()
            .any(|item| item.text.contains("init-c"))
    );
    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn interrupted_stop_receipt_reconciles_on_same_turn_aborted_and_preserves_rejections_other_turns_and_other_sessions()
 {
    // 1. Interrupted cancel receipt on Turn 1 clears when reconnect replays Turn 1 aborted,
    // without resending cancel or clearing B's error.
    let endpoint = BlockerTestEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.running.insert("a".to_owned(), true);
        guard.journal_entries.insert(
            "a".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "init-a"}}}),
                json!({"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}),
            ],
        );
    }
    let (rt, runtime, binding) = setup_binding(&endpoint);
    binding.open_initial_session("a").unwrap();

    // Seed an independent error on session B via real rejection.
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.running.insert("b".to_owned(), true);
        guard.journal_entries.insert(
            "b".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "init-b"}}}),
                json!({"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}),
            ],
        );
        guard.reject_cancel = true;
    }
    binding.select_session("b");
    rt.block_on(wait_store(&runtime, |s| s.sessions["b"].journal_ready));
    binding.cancel_scope(&RunScope::main("blocker-test", "b"));
    for _ in 0..50 {
        if binding.error_for_session(Some("b")).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(binding.error_for_session(Some("b")).is_some());

    // Switch back to A and trigger Stop whose receipt is cut by disconnect.
    binding.select_session("a");
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].journal_ready));
    endpoint.inner.lock().unwrap().reject_cancel = false;
    endpoint
        .cancel_disconnect_before_reply
        .store(true, Ordering::Release);
    // Prepare authoritative Turn 1 aborted snapshot for conn 2 reconnect.
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.running.insert("a".to_owned(), false);
        guard.journal_entries.insert(
            "a".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "init-a"}}}),
                json!({"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}),
                json!({"event": {"type": "turn/end", "seq": 2, "time": 3, "data": {"turn": 1, "reason": "aborted"}}}),
            ],
        );
    }

    let epoch1 = runtime.inspect(|s| s.connection_epoch);
    binding.cancel_scope_at_epoch(epoch1, &RunScope::main("blocker-test", "a"));
    for _ in 0..100 {
        if binding.error_for_session(Some("a")).is_some()
            && runtime.inspect(|s| s.connection != tekes_agent_session::ConnectionState::Ready)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        binding
            .error_for_session(Some("a"))
            .as_deref()
            .is_some_and(|e| e.contains("Cancel failed"))
    );

    endpoint.unblock_reconnect();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch1
            && s.sessions["a"].journal_ready
    }));
    for _ in 0..50 {
        if binding.error_for_session(Some("a")).is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(binding.error_for_session(Some("a")), None);
    assert!(
        binding.error_for_session(Some("b")).is_some(),
        "reconciling A must not clear B's independent error"
    );
    let a_cancel_rpcs = endpoint
        .rpcs()
        .into_iter()
        .filter(|(m, p)| m == "session.cancel" && p["sessionId"] == "a")
        .count();
    assert_eq!(
        a_cancel_rpcs, 1,
        "must not resend session.cancel on reconnect"
    );

    // 2. If Turn 1 completes normally (not aborted), error stays visible even if Turn 2 later aborts.
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.running.insert("a".to_owned(), true);
        guard.journal_entries.insert(
            "a".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 10, "time": 10, "data": {"text": "t1"}}}),
                json!({"event": {"type": "turn/start", "seq": 11, "time": 11, "data": {"turn": 1}}}),
            ],
        );
    }
    let epoch2 = runtime.inspect(|s| s.connection_epoch);
    endpoint.drop_connection();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection != tekes_agent_session::ConnectionState::Ready
    }));
    endpoint.unblock_reconnect();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch2
            && s.sessions["a"].journal_ready
    }));
    endpoint
        .cancel_disconnect_before_reply
        .store(true, Ordering::Release);
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.running.insert("a".to_owned(), false);
        guard.journal_entries.insert(
            "a".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 10, "time": 10, "data": {"text": "t1"}}}),
                json!({"event": {"type": "turn/start", "seq": 11, "time": 11, "data": {"turn": 1}}}),
                json!({"event": {"type": "turn/end", "seq": 12, "time": 12, "data": {"turn": 1, "reason": "completed"}}}),
                json!({"event": {"type": "turn/start", "seq": 13, "time": 13, "data": {"turn": 2}}}),
                json!({"event": {"type": "turn/end", "seq": 14, "time": 14, "data": {"turn": 2, "reason": "aborted"}}}),
            ],
        );
    }
    let epoch3 = runtime.inspect(|s| s.connection_epoch);
    binding.cancel_scope_at_epoch(epoch3, &RunScope::main("blocker-test", "a"));
    for _ in 0..100 {
        if binding.error_for_session(Some("a")).is_some()
            && runtime.inspect(|s| s.connection != tekes_agent_session::ConnectionState::Ready)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    endpoint.unblock_reconnect();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch3
            && s.sessions["a"].journal_ready
    }));
    std::thread::sleep(Duration::from_millis(40));
    assert!(
        binding
            .error_for_session(Some("a"))
            .as_deref()
            .is_some_and(|e| e.contains("Cancel failed")),
        "completed Turn 1 error must remain visible even when Turn 2 aborted"
    );

    // 3. Explicit Remote rejection must NOT be cleared by an aborted turn/end on the same turn.
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.reject_cancel = true;
        guard.running.insert("a".to_owned(), true);
        guard.journal_entries.insert(
            "a".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 20, "time": 20, "data": {"text": "t3"}}}),
                json!({"event": {"type": "turn/start", "seq": 21, "time": 21, "data": {"turn": 3}}}),
            ],
        );
    }
    binding.clear_session_error("a");
    let epoch4 = runtime.inspect(|s| s.connection_epoch);
    endpoint.drop_connection();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection != tekes_agent_session::ConnectionState::Ready
    }));
    endpoint.unblock_reconnect();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch4
            && s.sessions["a"].journal_ready
    }));
    let epoch5 = runtime.inspect(|s| s.connection_epoch);
    binding.cancel_scope_at_epoch(epoch5, &RunScope::main("blocker-test", "a"));
    for _ in 0..50 {
        if binding.error_for_session(Some("a")).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let tx_a = endpoint.inner.lock().unwrap().journal_txs["a"].clone();
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {
            "event": {"type": "turn/end", "seq": 22, "time": 22, "data": {"turn": 3, "reason": "aborted"}}
        }
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    std::thread::sleep(Duration::from_millis(40));
    assert!(
        binding
            .error_for_session(Some("a"))
            .as_deref()
            .is_some_and(|e| e.contains("cancel rejected")),
        "explicit remote rejection must stay visible"
    );
    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn public_getters_return_while_watch_borrow_held_and_select_session_pending() {
    let endpoint = BlockerTestEndpoint::new();
    let (rt, runtime, binding) = setup_binding(&endpoint);
    binding.open_initial_session("a").unwrap();
    assert!(runtime.inspect(|s| s.sessions["a"].journal_ready));

    let rx = binding.controller().subscribe();
    std::thread::scope(|scope| {
        let held = rx.borrow();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let binding_c = &binding;
        let selector = scope.spawn(move || {
            started_tx.send(()).unwrap();
            binding_c.select_session("c");
        });
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        std::thread::sleep(Duration::from_millis(40));
        assert!(
            !selector.is_finished(),
            "select_session must wait on watch borrow rather than blocking other callers on ui lock"
        );
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let binding_getter = &binding;
        scope.spawn(move || {
            let err = binding_getter.session_error("a");
            let efs = binding_getter.error_for_session(Some("a"));
            let last = binding_getter.last_error();
            let ep = binding_getter.endpoint_id();
            let rows = binding_getter.sidebar_rows();
            done_tx.send((err, efs, last, ep, rows.len())).unwrap();
        });
        let (err, efs, last, ep, row_count) = done_rx
            .recv_timeout(Duration::from_millis(300))
            .expect("public getters must return immediately while watch guard is held");
        assert_eq!(err, None);
        assert_eq!(efs, None);
        assert_eq!(last, None);
        assert_eq!(ep, "blocker-test");
        assert_eq!(row_count, 3);
        drop(held);
        selector.join().unwrap();
    });

    rt.block_on(wait_store(&runtime, |s| {
        s.sessions.get("c").is_some_and(|sess| sess.journal_ready)
            && !s.sessions.get("a").is_some_and(|sess| sess.journal_ready)
    }));
    assert_eq!(
        binding.current_scope().map(|s| s.session_id),
        Some("c".to_owned())
    );
    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn stale_stop_reply_and_disconnect_reconcile_preserve_next_turn_cancel_rejection_queue_edit_failure_and_other_session_errors()
 {
    let endpoint = BlockerTestEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.running.insert("a".to_owned(), true);
        guard.journal_entries.insert(
            "a".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "t1"}}}),
                json!({"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}),
            ],
        );
        guard.running.insert("b".to_owned(), true);
        guard.journal_entries.insert(
            "b".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "init-b"}}}),
                json!({"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}),
            ],
        );
    }
    let (rt, runtime, binding) = setup_binding(&endpoint);

    // Record an independent error on B that must remain untouched.
    endpoint.inner.lock().unwrap().reject_cancel = true;
    binding.open_initial_session("b").unwrap();
    binding.cancel_scope(&RunScope::main("blocker-test", "b"));
    for _ in 0..50 {
        if binding.error_for_session(Some("b")).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(binding.error_for_session(Some("b")).is_some());
    endpoint.inner.lock().unwrap().reject_cancel = false;

    // Select A on Turn 1 and issue Stop while holding session.cancel HTTP reply.
    binding.select_session("a");
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].journal_ready));
    endpoint.hold_cancel.store(true, Ordering::Release);
    binding.cancel_scope(&RunScope::main("blocker-test", "a"));
    rt.block_on(endpoint.cancel_gate_entered.notified());

    // Turn 1 aborts and Turn 2 starts on A while Turn 1's Stop HTTP reply is still held.
    let tx_a = endpoint.inner.lock().unwrap().journal_txs["a"].clone();
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/end", "seq": 2, "time": 3, "data": {"turn": 1, "reason": "aborted"}}}
    })))
    .unwrap();
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/start", "seq": 4, "time": 4, "data": {"turn": 2}}}
    })))
    .unwrap();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.journal_entries.insert(
            "a".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "t1"}}}),
                json!({"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}),
                json!({"event": {"type": "turn/end", "seq": 2, "time": 3, "data": {"turn": 1, "reason": "aborted"}}}),
                json!({"event": {"type": "turn/start", "seq": 4, "time": 4, "data": {"turn": 2}}}),
            ],
        );
    }
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions["a"]
            .entries
            .values()
            .any(|e| e.event.kind == "turn/start" && e.event.seq == 4)
    }));

    // Scenario A: Turn 2 queue edit failure must survive late Turn 1 Stop Ok reply.
    endpoint.inner.lock().unwrap().reject_queue_update = true;
    let epoch = runtime.inspect(|s| s.connection_epoch);
    let q_res = binding.edit_queued_prompt_at_epoch_blocking(epoch, "a", "input:0", "new".into());
    assert!(q_res.is_err());
    let queue_err = binding.error_for_session(Some("a")).unwrap();
    assert!(queue_err.contains("queue-item-not-found"));

    endpoint.cancel_release.notify_one();
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(
        binding.error_for_session(Some("a")).as_deref(),
        Some(queue_err.as_str())
    );
    assert!(binding.error_for_session(Some("b")).is_some());

    // Scenario B: Turn 1 Stop held -> Turn 2 queue edit failure -> disconnect + aborted replay -> Turn 1 Ok must all preserve queue edit failure.
    binding.clear_session_error("a");
    let epoch2 = runtime.inspect(|s| s.connection_epoch);
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.running.insert("a".to_owned(), true);
        guard.journal_entries.insert(
            "a".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 10, "time": 10, "data": {"text": "t3"}}}),
                json!({"event": {"type": "turn/start", "seq": 11, "time": 11, "data": {"turn": 3}}}),
            ],
        );
    }
    endpoint.drop_connection();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection != tekes_agent_session::ConnectionState::Ready
    }));
    endpoint.unblock_reconnect();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch2
            && s.sessions["a"].journal_ready
    }));

    endpoint.hold_cancel.store(true, Ordering::Release);
    binding.cancel_scope(&RunScope::main("blocker-test", "a"));
    rt.block_on(endpoint.cancel_gate_entered.notified());

    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.journal_entries.insert(
            "a".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 10, "time": 10, "data": {"text": "t3"}}}),
                json!({"event": {"type": "turn/start", "seq": 11, "time": 11, "data": {"turn": 3}}}),
                json!({"event": {"type": "turn/end", "seq": 12, "time": 12, "data": {"turn": 3, "reason": "aborted"}}}),
                json!({"event": {"type": "turn/start", "seq": 13, "time": 13, "data": {"turn": 4}}}),
            ],
        );
    }
    let epoch3 = runtime.inspect(|s| s.connection_epoch);
    let q_res2 =
        binding.edit_queued_prompt_at_epoch_blocking(epoch3, "a", "input:10", "new2".into());
    assert!(q_res2.is_err());

    endpoint.drop_connection();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection != tekes_agent_session::ConnectionState::Ready
    }));
    endpoint.unblock_reconnect();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch3
            && s.sessions["a"].journal_ready
    }));
    endpoint.cancel_release.notify_one();
    std::thread::sleep(Duration::from_millis(40));
    assert!(
        binding
            .error_for_session(Some("a"))
            .as_deref()
            .is_some_and(|e| e.contains("queue-item-not-found")),
        "disconnect + stale Stop receipt must preserve queue edit error"
    );

    // Scenario C: Turn 3 delayed Stop -> Turn 4 cancel rejection -> Turn 3 Stop resolves / disconnects -> Turn 4 cancel rejection stays.
    binding.clear_session_error("a");
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.running.insert("a".to_owned(), true);
        guard.journal_entries.insert(
            "a".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 20, "time": 20, "data": {"text": "t5"}}}),
                json!({"event": {"type": "turn/start", "seq": 21, "time": 21, "data": {"turn": 5}}}),
            ],
        );
    }
    let epoch4 = runtime.inspect(|s| s.connection_epoch);
    endpoint.drop_connection();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection != tekes_agent_session::ConnectionState::Ready
    }));
    endpoint.unblock_reconnect();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch4
            && s.sessions["a"].journal_ready
    }));

    endpoint.hold_cancel.store(true, Ordering::Release);
    binding.cancel_scope(&RunScope::main("blocker-test", "a"));
    rt.block_on(endpoint.cancel_gate_entered.notified());

    let tx_a2 = endpoint.inner.lock().unwrap().journal_txs["a"].clone();
    tx_a2
        .send(Ok(json!({
            "type": "event",
            "generation": "g",
            "sessionId": "a",
            "entry": {"event": {"type": "turn/end", "seq": 22, "time": 22, "data": {"turn": 5, "reason": "aborted"}}}
        })))
        .unwrap();
    tx_a2
        .send(Ok(json!({
            "type": "event",
            "generation": "g",
            "sessionId": "a",
            "entry": {"event": {"type": "turn/start", "seq": 23, "time": 23, "data": {"turn": 6}}}
        })))
        .unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions["a"]
            .entries
            .values()
            .any(|e| e.event.kind == "turn/start" && e.event.seq == 23)
    }));

    endpoint.inner.lock().unwrap().reject_cancel = true;
    binding.cancel_scope(&RunScope::main("blocker-test", "a"));
    for _ in 0..50 {
        if binding.error_for_session(Some("a")).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        binding
            .error_for_session(Some("a"))
            .as_deref()
            .is_some_and(|e| e.contains("cancel rejected"))
    );

    endpoint.cancel_release.notify_one();
    std::thread::sleep(Duration::from_millis(40));
    let rev_before = binding.ui_revision();
    let read_a = binding.session_error("a");
    let read_a2 = binding.error_for_session(Some("a"));
    assert_eq!(read_a, read_a2);
    assert!(
        read_a
            .as_deref()
            .is_some_and(|e| e.contains("cancel rejected"))
    );
    assert_eq!(
        binding.ui_revision(),
        rev_before,
        "read-only error getters must not bump ui_revision"
    );
    assert!(binding.error_for_session(Some("b")).is_some());

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn stale_epoch_stop_clears_on_same_turn_retry_and_persists_without_retry() {
    let endpoint = BlockerTestEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.running.insert("a".to_owned(), true);
        guard.journal_entries.insert(
            "a".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "t1"}}}),
                json!({"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}),
            ],
        );
    }
    let (rt, runtime, binding) = setup_binding(&endpoint);
    binding.open_initial_session("a").unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions["a"].journal_ready && s.sessions["a"].run_open
    }));

    // Reconnect on the same running turn and click Stop with the stale pre-reconnect epoch.
    let old_epoch = runtime.inspect(|s| s.connection_epoch);
    endpoint.drop_connection();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection != tekes_agent_session::ConnectionState::Ready
    }));
    endpoint.unblock_reconnect();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > old_epoch
            && s.sessions["a"].journal_ready
    }));
    let new_epoch = runtime.inspect(|s| s.connection_epoch);
    let scope_a = RunScope::main("blocker-test", "a");

    binding.cancel_scope_at_epoch(old_epoch, &scope_a);
    for _ in 0..50 {
        if binding.error_for_session(Some("a")).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let stale_err = binding
        .error_for_session(Some("a"))
        .expect("stale-epoch click must record local disconnect error");
    assert!(stale_err.contains("disconnected"));
    assert_eq!(
        endpoint
            .rpcs()
            .iter()
            .filter(|(m, _)| m == "session.cancel")
            .count(),
        0
    );

    // Retry on the same active turn with new_epoch -> clears the stale-epoch error on A.
    binding.cancel_scope_at_epoch(new_epoch, &scope_a);
    for _ in 0..50 {
        if binding.error_for_session(Some("a")).is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let rev = binding.ui_revision();
    assert_eq!(binding.error_for_session(Some("a")), None);
    assert_eq!(binding.error_for_session(Some("b")), None);
    assert_eq!(
        binding.ui_revision(),
        rev,
        "read-only getter must not bump revision"
    );
    assert_eq!(
        endpoint
            .rpcs()
            .iter()
            .filter(|(m, _)| m == "session.cancel")
            .count(),
        1
    );

    // Control: stale-epoch click on Turn 2 with NO retry, turn completes naturally -> error stays.
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.running.insert("a".to_owned(), true);
        guard.journal_entries.insert(
            "a".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "t1"}}}),
                json!({"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}),
                json!({"event": {"type": "turn/end", "seq": 2, "time": 3, "data": {"turn": 1, "reason": "aborted"}}}),
                json!({"event": {"type": "turn/start", "seq": 3, "time": 4, "data": {"turn": 2}}}),
            ],
        );
    }
    endpoint.drop_connection();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection != tekes_agent_session::ConnectionState::Ready
    }));
    endpoint.unblock_reconnect();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > new_epoch
            && s.sessions["a"].journal_ready
            && s.sessions["a"].run_open
    }));
    binding.cancel_scope_at_epoch(new_epoch, &scope_a);
    for _ in 0..50 {
        if binding.error_for_session(Some("a")).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let stale_err2 = binding.error_for_session(Some("a")).unwrap();
    let tx_a = endpoint.inner.lock().unwrap().journal_txs["a"].clone();
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/end", "seq": 4, "time": 5, "data": {"turn": 2, "reason": "completed"}}}
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(binding.error_for_session(Some("a")), Some(stale_err2));
    assert_eq!(
        endpoint
            .rpcs()
            .iter()
            .filter(|(m, _)| m == "session.cancel")
            .count(),
        1
    );

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn same_turn_second_stop_http_loss_after_aborted_clears_previous_rejection_while_isolating_newer_and_no_retry_controls()
 {
    let endpoint = BlockerTestEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.running.insert("a".to_owned(), true);
        guard.journal_entries.insert(
            "a".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "t1"}}}),
                json!({"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}),
            ],
        );
        guard.running.insert("b".to_owned(), true);
        guard.journal_entries.insert(
            "b".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "tb"}}}),
                json!({"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}),
            ],
        );
    }
    let (rt, runtime, binding) = setup_binding(&endpoint);
    binding.open_initial_session("b").unwrap();
    endpoint.inner.lock().unwrap().reject_cancel = true;
    binding.cancel_scope(&RunScope::main("blocker-test", "b"));
    for _ in 0..50 {
        if binding.error_for_session(Some("b")).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(binding.error_for_session(Some("b")).is_some());

    // 1. Immediate ConfirmedAborted path: 1st Stop rejected -> turn/end aborted -> 2nd Stop HTTP-only transport loss -> A clears.
    binding.select_session("a");
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions["a"].journal_ready && s.sessions["a"].run_open
    }));
    let scope_a = RunScope::main("blocker-test", "a");
    let epoch = runtime.inspect(|s| s.connection_epoch);
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    for _ in 0..50 {
        if binding.error_for_session(Some("a")).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        binding
            .error_for_session(Some("a"))
            .as_deref()
            .is_some_and(|e| e.contains("cancel rejected"))
    );

    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.reject_cancel = false;
        guard.transport_error_cancel = true;
    }
    endpoint.hold_cancel.store(true, Ordering::Release);
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    rt.block_on(endpoint.cancel_gate_entered.notified());

    let tx_a = endpoint.inner.lock().unwrap().journal_txs["a"].clone();
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/end", "seq": 2, "time": 3, "data": {"turn": 1, "reason": "aborted"}}}
    })))
    .unwrap();
    endpoint
        .inner
        .lock()
        .unwrap()
        .running
        .insert("a".to_owned(), false);
    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    endpoint.cancel_release.notify_one();
    for _ in 0..50 {
        if binding.error_for_session(Some("a")).is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(binding.error_for_session(Some("a")), None);
    assert!(binding.error_for_session(Some("b")).is_some());

    // 2. Deferred Pending -> ConfirmedAborted path: 2nd Stop drops HTTP receipt BEFORE turn/end(aborted) arrives.
    endpoint
        .inner
        .lock()
        .unwrap()
        .running
        .insert("a".to_owned(), true);
    let tx_a2 = endpoint.inner.lock().unwrap().journal_txs["a"].clone();
    tx_a2
        .send(Ok(json!({
            "type": "event",
            "generation": "g",
            "sessionId": "a",
            "entry": {"event": {"type": "turn/start", "seq": 3, "time": 4, "data": {"turn": 2}}}
        })))
        .unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].run_open));
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.reject_cancel = true;
        guard.transport_error_cancel = false;
    }
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    for _ in 0..50 {
        if binding.error_for_session(Some("a")).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.reject_cancel = false;
        guard.transport_error_cancel = true;
    }
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    for _ in 0..50 {
        if binding
            .error_for_session(Some("a"))
            .as_deref()
            .is_some_and(|e| e.contains("receipt socket closed"))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    tx_a2
        .send(Ok(json!({
            "type": "event",
            "generation": "g",
            "sessionId": "a",
            "entry": {"event": {"type": "turn/end", "seq": 4, "time": 5, "data": {"turn": 2, "reason": "aborted"}}}
        })))
        .unwrap();
    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    for _ in 0..50 {
        if binding.error_for_session(Some("a")).is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(binding.error_for_session(Some("a")), None);

    // 3. Control: Single explicit rejection without retry stays visible even when turn later aborts.
    tx_a2
        .send(Ok(json!({
            "type": "event",
            "generation": "g",
            "sessionId": "a",
            "entry": {"event": {"type": "turn/start", "seq": 5, "time": 6, "data": {"turn": 3}}}
        })))
        .unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].run_open));
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.reject_cancel = true;
        guard.transport_error_cancel = false;
    }
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    for _ in 0..50 {
        if binding.error_for_session(Some("a")).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    tx_a2
        .send(Ok(json!({
            "type": "event",
            "generation": "g",
            "sessionId": "a",
            "entry": {"event": {"type": "turn/end", "seq": 6, "time": 7, "data": {"turn": 3, "reason": "aborted"}}}
        })))
        .unwrap();
    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    std::thread::sleep(Duration::from_millis(40));
    assert!(
        binding
            .error_for_session(Some("a"))
            .as_deref()
            .is_some_and(|e| e.contains("cancel rejected"))
    );

    // 4. Newer queue-edit error stays preserved when 2nd Stop hits HTTP-only transport loss + ConfirmedAborted.
    binding.clear_session_error("a");
    tx_a2
        .send(Ok(json!({
            "type": "event",
            "generation": "g",
            "sessionId": "a",
            "entry": {"event": {"type": "turn/start", "seq": 7, "time": 8, "data": {"turn": 4}}}
        })))
        .unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].run_open));
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.reject_cancel = false;
        guard.transport_error_cancel = true;
        guard.reject_queue_update = true;
    }
    endpoint.hold_cancel.store(true, Ordering::Release);
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    rt.block_on(endpoint.cancel_gate_entered.notified());
    let q_res = binding.edit_queued_prompt_at_epoch_blocking(epoch, "a", "input:0", "new".into());
    assert!(q_res.is_err());
    tx_a2
        .send(Ok(json!({
            "type": "event",
            "generation": "g",
            "sessionId": "a",
            "entry": {"event": {"type": "turn/end", "seq": 8, "time": 9, "data": {"turn": 4, "reason": "aborted"}}}
        })))
        .unwrap();
    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    endpoint.cancel_release.notify_one();
    std::thread::sleep(Duration::from_millis(40));
    assert!(
        binding
            .error_for_session(Some("a"))
            .as_deref()
            .is_some_and(|e| e.contains("queue-item-not-found")),
        "newer queue-edit failure must remain after HTTP-only Stop loss on ConfirmedAborted"
    );
    assert!(binding.error_for_session(Some("b")).is_some());

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn overlapping_same_turn_stop_late_rejection_is_superseded_while_later_turns_and_single_rejections_preserve_errors()
 {
    let endpoint = BlockerTestEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.running.insert("a".to_owned(), true);
        guard.journal_entries.insert(
            "a".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "t1"}}}),
                json!({"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}),
            ],
        );
        guard.running.insert("b".to_owned(), true);
        guard.journal_entries.insert(
            "b".to_owned(),
            vec![
                json!({"event": {"type": "user/message", "seq": 0, "time": 1, "data": {"text": "tb"}}}),
                json!({"event": {"type": "turn/start", "seq": 1, "time": 2, "data": {"turn": 1}}}),
            ],
        );
    }
    let (rt, runtime, binding, wake) = setup_binding_with_wake(&endpoint);
    binding.open_initial_session("b").unwrap();
    endpoint.inner.lock().unwrap().reject_cancel = true;
    binding.cancel_scope(&RunScope::main("blocker-test", "b"));
    wait_until("B cancel rejection visible", || {
        binding.error_for_session(Some("b")).is_some()
    });
    let b_err = binding.error_for_session(Some("b"));
    assert!(b_err.is_some());
    endpoint.inner.lock().unwrap().reject_cancel = false;

    binding.select_session("a");
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions["a"].journal_ready && s.sessions["a"].run_open
    }));
    wait_until("session A controls settled", || {
        binding.selected_model() == "model-a" && binding.selected_preset() == "Full Access"
    });
    std::thread::sleep(Duration::from_millis(20));
    let scope_a = RunScope::main("blocker-test", "a");
    let epoch = runtime.inspect(|s| s.connection_epoch);

    // 1. Overlapping same-turn Stop #1 parked rejection + Stop #2 Ok(()) -> late Stop #1 rejection suppressed.
    endpoint.park_reject_cancel.store(true, Ordering::Release);
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    rt.block_on(endpoint.park_reject_entered.notified());
    assert_eq!(binding.error_for_session(Some("a")), None);

    let w_stop2 = wake.count();
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    wake.wait_at_least(w_stop2 + 1);
    assert_eq!(
        endpoint
            .rpcs()
            .iter()
            .filter(|(m, p)| m == "session.cancel" && p["sessionId"] == "a")
            .count(),
        2
    );
    let tx_a = endpoint.inner.lock().unwrap().journal_txs["a"].clone();
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/end", "seq": 2, "time": 3, "data": {"turn": 1, "reason": "aborted"}}}
    })))
    .unwrap();
    endpoint
        .inner
        .lock()
        .unwrap()
        .running
        .insert("a".to_owned(), false);
    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    let w_stop1 = wake.count();
    endpoint.park_reject_release.notify_one();
    wake.wait_at_least(w_stop1 + 1);
    let rev = binding.ui_revision();
    assert_eq!(binding.session_error("a"), None);
    assert_eq!(binding.error_for_session(Some("a")), None);
    assert_eq!(binding.ui_revision(), rev);
    assert_eq!(binding.error_for_session(Some("b")), b_err);

    // 2. Overlapping Stop #1 parked rejection + Stop #2 HTTP loss with immediate ConfirmedAborted.
    endpoint
        .inner
        .lock()
        .unwrap()
        .running
        .insert("a".to_owned(), true);
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/start", "seq": 3, "time": 4, "data": {"turn": 2}}}
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].run_open));
    endpoint.park_reject_cancel.store(true, Ordering::Release);
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    rt.block_on(endpoint.park_reject_entered.notified());

    endpoint.inner.lock().unwrap().transport_error_cancel = true;
    endpoint.hold_cancel.store(true, Ordering::Release);
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    rt.block_on(endpoint.cancel_gate_entered.notified());
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/end", "seq": 4, "time": 5, "data": {"turn": 2, "reason": "aborted"}}}
    })))
    .unwrap();
    endpoint
        .inner
        .lock()
        .unwrap()
        .running
        .insert("a".to_owned(), false);
    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    let w2 = wake.count();
    endpoint.cancel_release.notify_one();
    wake.wait_at_least(w2 + 1);
    let w1 = wake.count();
    endpoint.park_reject_release.notify_one();
    wake.wait_at_least(w1 + 1);
    assert_eq!(binding.session_error("a"), None);
    assert_eq!(binding.error_for_session(Some("a")), None);

    // 3. Overlapping Stop #1 parked rejection + Stop #2 HTTP loss Pending -> deferred reconcile_uncertain_cancels.
    endpoint
        .inner
        .lock()
        .unwrap()
        .running
        .insert("a".to_owned(), true);
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/start", "seq": 5, "time": 6, "data": {"turn": 3}}}
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].run_open));
    endpoint.park_reject_cancel.store(true, Ordering::Release);
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    rt.block_on(endpoint.park_reject_entered.notified());

    binding.cancel_scope_at_epoch(epoch, &scope_a);
    wait_until("Pending transport error recorded", || {
        binding
            .error_for_session(Some("a"))
            .as_deref()
            .is_some_and(|e| e.contains("receipt socket closed"))
    });
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/end", "seq": 6, "time": 7, "data": {"turn": 3, "reason": "aborted"}}}
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    wait_until("deferred reconcile cleared A error", || {
        binding.error_for_session(Some("a")).is_none()
    });
    let w3_rej = wake.count();
    endpoint.park_reject_release.notify_one();
    wake.wait_at_least(w3_rej + 1);
    assert_eq!(binding.session_error("a"), None);
    assert_eq!(binding.error_for_session(Some("a")), None);

    // 4. Turn 4 succeeds via overlapping Stops -> Turn 5 Stop #3 rejects -> Turn 5 rejection preserved even after Turn 4 Stop #1 releases.
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/start", "seq": 7, "time": 8, "data": {"turn": 4}}}
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].run_open));
    endpoint.inner.lock().unwrap().transport_error_cancel = false;
    endpoint.park_reject_cancel.store(true, Ordering::Release);
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    rt.block_on(endpoint.park_reject_entered.notified());
    let w4_ok = wake.count();
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    wake.wait_at_least(w4_ok + 1);
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/end", "seq": 8, "time": 9, "data": {"turn": 4, "reason": "aborted"}}}
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/start", "seq": 9, "time": 10, "data": {"turn": 5}}}
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].run_open));
    endpoint.inner.lock().unwrap().reject_cancel = true;
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    wait_until("Turn 5 Stop #3 rejection visible", || {
        binding
            .error_for_session(Some("a"))
            .as_deref()
            .is_some_and(|e| e.contains("cancel rejected"))
    });
    let w4_rej = wake.count();
    endpoint.park_reject_release.notify_one();
    wake.wait_at_least(w4_rej + 1);
    assert!(
        binding
            .error_for_session(Some("a"))
            .as_deref()
            .is_some_and(|e| e.contains("cancel rejected"))
    );
    assert_eq!(binding.error_for_session(Some("b")), b_err);

    // 5. Adjacent-order ("between") permutation: Click 1 -> Click 2 -> Recv 1 rejects -> Recv 2 succeeds Ok(()) AND HTTP loss ConfirmedAborted.
    binding.clear_session_error("a");
    endpoint.inner.lock().unwrap().reject_cancel = false;
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/end", "seq": 10, "time": 11, "data": {"turn": 5, "reason": "aborted"}}}
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/start", "seq": 11, "time": 12, "data": {"turn": 6}}}
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].run_open));

    endpoint.park_reject_cancel.store(true, Ordering::Release);
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    rt.block_on(endpoint.park_reject_entered.notified());

    endpoint.hold_cancel.store(true, Ordering::Release);
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    rt.block_on(endpoint.cancel_gate_entered.notified());

    endpoint.park_reject_release.notify_one();
    wait_until("between Recv 1 rejection visible", || {
        binding
            .session_error("a")
            .as_deref()
            .is_some_and(|e| e.contains("cancel rejected"))
            && binding
                .error_for_session(Some("a"))
                .as_deref()
                .is_some_and(|e| e.contains("cancel rejected"))
    });

    endpoint.cancel_release.notify_one();
    wait_until("between Recv 2 clears error", || {
        binding.session_error("a").is_none() && binding.error_for_session(Some("a")).is_none()
    });
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/end", "seq": 12, "time": 13, "data": {"turn": 6, "reason": "aborted"}}}
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    assert_eq!(binding.session_error("a"), None);
    assert_eq!(binding.error_for_session(Some("a")), None);
    assert_eq!(binding.error_for_session(Some("b")), b_err);

    // 5b. "between" order when Stop #2 loses HTTP receipt after turn/end(aborted) is already visible (ConfirmedAborted).
    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/start", "seq": 13, "time": 14, "data": {"turn": 7}}}
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].run_open));
    endpoint.park_reject_cancel.store(true, Ordering::Release);
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    rt.block_on(endpoint.park_reject_entered.notified());

    endpoint.inner.lock().unwrap().transport_error_cancel = true;
    endpoint.hold_cancel.store(true, Ordering::Release);
    binding.cancel_scope_at_epoch(epoch, &scope_a);
    rt.block_on(endpoint.cancel_gate_entered.notified());

    endpoint.park_reject_release.notify_one();
    wait_until("between HTTP-loss Recv 1 rejection visible", || {
        binding
            .error_for_session(Some("a"))
            .as_deref()
            .is_some_and(|e| e.contains("cancel rejected"))
    });

    tx_a.send(Ok(json!({
        "type": "event",
        "generation": "g",
        "sessionId": "a",
        "entry": {"event": {"type": "turn/end", "seq": 14, "time": 15, "data": {"turn": 7, "reason": "aborted"}}}
    })))
    .unwrap();
    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    endpoint.cancel_release.notify_one();
    wait_until("between HTTP-loss ConfirmedAborted clears error", || {
        binding.session_error("a").is_none() && binding.error_for_session(Some("a")).is_none()
    });
    assert_eq!(binding.error_for_session(Some("b")), b_err);

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn sidebar_title_uses_canonical_projections_and_replaces_or_reverts_local_rename() {
    let endpoint = BlockerTestEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.custom_items = Some(vec![
            json!({
                "sessionId": "a",
                "running": false,
                "blank": false,
                "updatedAt": 10,
                "title": "Legacy A"
            }),
            json!({
                "sessionId": "b",
                "running": false,
                "blank": false,
                "updatedAt": 20,
                "projections": {"asOfSeq": 10, "values": {"title": "Acceptance B"}}
            }),
            json!({
                "sessionId": "c",
                "running": false,
                "blank": false,
                "updatedAt": 30,
                "title": "Stale Legacy C",
                "name": "Stale Name C"
            }),
            json!({
                "sessionId": "d",
                "running": false,
                "blank": false,
                "updatedAt": 40
            }),
        ]);
        guard.control_projections = vec![json!({
            "sessionId": "c",
            "projections": {"asOfSeq": 5, "values": {"title": null}}
        })];
    }

    let rt = tokio::runtime::Runtime::new().unwrap();
    let runtime = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            "blocker-test",
            Arc::new(endpoint.clone()),
        ));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        runtime
    });
    let controller =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
    let wake = Arc::new(CountingWake::default());
    let binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "blocker-test",
            Arc::clone(&runtime),
            controller,
            rt.handle().clone(),
            wake.clone(),
        )
    };
    binding.open_initial_session("a").unwrap();

    let rows = binding.sidebar_rows();
    let title_for = |id: &str| {
        binding
            .sidebar_rows()
            .into_iter()
            .find(|r| r.session_id == id)
            .map(|r| r.title)
    };
    assert_eq!(title_for("a").as_deref(), Some("Legacy A"));
    assert_eq!(title_for("b").as_deref(), Some("Acceptance B"));
    assert_eq!(title_for("c").as_deref(), Some("New conversation"));
    assert_eq!(title_for("d").as_deref(), Some("New conversation"));
    assert_eq!(rows.len(), 4);

    binding.set_search_query("Acceptance B".to_owned());
    let hits = binding.sidebar_rows();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].session_id, "b");
    binding.set_search_query(String::new());

    binding.rename_session("b", "B via binding".to_owned());
    wait_until("local rename RPC sent", || {
        endpoint.rpcs().iter().any(|(m, p)| {
            m == "session.rename" && p["sessionId"] == "b" && p["title"] == "B via binding"
        })
    });
    rt.block_on(runtime.rename("b", "B authoritative newer title", "ext-rename"))
        .unwrap();
    rt.block_on(runtime.reconnect()).unwrap();
    wait_until("reconnected title matches newer authority", || {
        title_for("b").as_deref() == Some("B authoritative newer title")
    });

    // Rejected rename must report session error and revert back to the authoritative title.
    endpoint.inner.lock().unwrap().reject_rename = true;
    binding.rename_session("b", "Rejected B Title".to_owned());
    wait_until("rejected rename records session error and reverts", || {
        binding
            .session_error("b")
            .as_deref()
            .is_some_and(|e| e.contains("Rename failed"))
            && title_for("b").as_deref() == Some("B authoritative newer title")
    });
    assert_eq!(binding.session_error("a"), None);

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn sidebar_archive_and_unarchive_preserve_authoritative_state_and_route_explicitly() {
    let endpoint = BlockerTestEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.use_workspace_stream = true;
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "running": false, "blank": false, "updatedAt": 10}),
            json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 20, "projections": {"asOfSeq": 1, "values": {"title": "Restorable B"}}}),
        ]);
    }

    let rt = tokio::runtime::Runtime::new().unwrap();
    let runtime = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn(
            "blocker-test",
            Arc::new(endpoint.clone()),
        ));
        runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
        runtime
    });
    let controller =
        rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
    let binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "blocker-test",
            Arc::clone(&runtime),
            controller,
            rt.handle().clone(),
            Arc::new(NoopWakeNotifier),
        )
    };
    binding.open_initial_session("a").unwrap();

    // 1. Archive B -> reconnect removes B from active inventory.
    binding.archive_session("b");
    wait_until("first archive RPC finished", || {
        endpoint
            .rpcs()
            .iter()
            .any(|(m, p)| m == "session.archive" && p["sessionId"] == "b")
    });
    rt.block_on(runtime.reconnect()).unwrap();
    assert!(
        !binding
            .sidebar_rows()
            .into_iter()
            .any(|r| r.session_id == "b")
    );

    // 2. Independent external unarchive + reconnect -> B returns as active (archived == false).
    rt.block_on(runtime.unarchive("b", "ext-restore")).unwrap();
    rt.block_on(runtime.reconnect()).unwrap();
    let b_row = binding
        .sidebar_rows()
        .into_iter()
        .find(|r| r.session_id == "b")
        .expect("restored B visible");
    assert!(!b_row.archived);

    // 3. Second archive_session MUST send session.archive (never session.unarchive).
    let prev_rpc_len = endpoint.rpcs().len();
    binding.archive_session("b");
    wait_until("second archive RPC sent", || {
        endpoint.rpcs()[prev_rpc_len..]
            .iter()
            .any(|(m, p)| m == "session.archive" && p["sessionId"] == "b")
    });
    assert!(
        !endpoint.rpcs()[prev_rpc_len..]
            .iter()
            .any(|(m, _)| m == "session.unarchive")
    );
    rt.block_on(runtime.reconnect()).unwrap();

    // 4. Restore again, then verify unarchive_session failure reports error and preserves active state,
    // and archive_session failure reports error and reverts optimistic archive state.
    rt.block_on(runtime.unarchive("b", "ext-restore-2"))
        .unwrap();
    rt.block_on(runtime.reconnect()).unwrap();
    binding.unarchive_session("b");
    wait_until("unarchive on active B surfaces session error", || {
        binding
            .session_error("b")
            .as_deref()
            .is_some_and(|e| e.contains("Unarchive failed"))
    });
    assert_eq!(binding.session_error("a"), None);

    endpoint.inner.lock().unwrap().reject_archive = true;
    binding.archive_session("b");
    wait_until(
        "rejected archive surfaces error and keeps B unarchived",
        || {
            binding
                .session_error("b")
                .as_deref()
                .is_some_and(|e| e.contains("Archive failed"))
                && binding
                    .sidebar_rows()
                    .into_iter()
                    .find(|r| r.session_id == "b")
                    .is_some_and(|r| !r.archived)
        },
    );

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn rename_receipt_ordering_drops_stale_rejection_and_preserves_latest_error() {
    let endpoint = BlockerTestEndpoint::new();
    let stale_invalid_title = "X".repeat(257);
    let latest_invalid_title = "Y".repeat(257);
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "running": false, "blank": false, "updatedAt": 10, "projections": {"asOfSeq": 1, "values": {"title": "Acceptance A"}}}),
            json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 20, "projections": {"asOfSeq": 10, "values": {"title": "Acceptance B"}}}),
        ]);
    }
    let old_invalid_gate = RenameGate::held(Err("title-invalid".to_owned()));
    let newer_valid_gate_1 = RenameGate::pass_through();
    let old_valid_gate = RenameGate::held(Ok(()));
    let newer_valid_gate_2 = RenameGate::pass_through();
    let before_new_rejection_gate = RenameGate::held(Ok(()));
    let new_rejection_gate = RenameGate::held(Ok(()));
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard
            .rename_gates
            .insert(stale_invalid_title.clone(), Arc::clone(&old_invalid_gate));
        guard.rename_gates.insert(
            "After invalid newer title".to_owned(),
            Arc::clone(&newer_valid_gate_1),
        );
        guard.rename_gates.insert(
            "Earlier valid title".to_owned(),
            Arc::clone(&old_valid_gate),
        );
        guard.rename_gates.insert(
            "After valid newer title".to_owned(),
            Arc::clone(&newer_valid_gate_2),
        );
        guard.rename_gates.insert(
            "Earlier before rejected correction".to_owned(),
            Arc::clone(&before_new_rejection_gate),
        );
        guard.rename_gates.insert(
            latest_invalid_title.clone(),
            Arc::clone(&new_rejection_gate),
        );
    }

    let (rt, runtime, binding, wake) = setup_binding_with_wake(&endpoint);
    binding.open_initial_session("a").unwrap();

    let with_timeout =
        |label: &str, fut: std::pin::Pin<Box<dyn std::future::Future<Output = ()>>>| {
            rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(5), fut)
                    .await
                    .unwrap_or_else(|_| panic!("timed out waiting for {label}"));
            });
        };
    let wait_auth_title = |expected_title: &str, expected_seq: i64| {
        rt.block_on(wait_store(&runtime, |store| {
            store.sessions.get("b").is_some_and(|session| {
                let summary_ok = session.summary.as_ref().is_some_and(|summary| {
                    summary["projections"]["asOfSeq"].as_i64() == Some(expected_seq)
                        && summary["projections"]["values"]["title"].as_str()
                            == Some(expected_title)
                });
                let field_ok = session.projections.get("title").is_none_or(|field| {
                    field.sequence == expected_seq && field.value.as_str() == Some(expected_title)
                });
                summary_ok && field_ok
            })
        }));
    };
    let b_row_title = || {
        binding
            .sidebar_rows()
            .into_iter()
            .find(|r| r.session_id == "b")
            .expect("session b row")
            .title
    };

    rt.block_on(wait_store(&runtime, |store| {
        store.sessions.get("a").is_some_and(|s| s.journal_ready) && store.sessions.contains_key("b")
    }));
    let watcher_task_id = rt.block_on(wake.wait_first_task_id_async("binding watcher wake"));
    let mut known_wake_tasks = vec![watcher_task_id];
    wait_auth_title("Acceptance B", 10);
    assert_eq!(b_row_title(), "Acceptance B");

    // Case 1: old invalid held (receipt not returned yet) -> newer valid commits seq 11 & completes ->
    // delayed old rejection is released -> must NOT show Rename failed and must preserve newer title.
    let c1 = Box::pin(old_invalid_gate.commit_done.notified());
    binding.rename_session("b", stale_invalid_title.clone());
    with_timeout("old invalid request entry", c1);

    let r1_new = Box::pin(newer_valid_gate_1.receipt_returned.notified());
    binding.rename_session("b", "After invalid newer title".to_owned());
    with_timeout("case 1 newer valid receipt", r1_new);
    wait_auth_title("After invalid newer title", 11);
    rt.block_on(wake.wait_for_new_task_wake_async(
        "case 1 newer valid rename completion",
        &mut known_wake_tasks,
    ));
    rt.block_on(
        wake.wait_condition_async("case 1 newer valid title settled", || {
            b_row_title() == "After invalid newer title" && binding.session_error("b").is_none()
        }),
    );
    assert_eq!(b_row_title(), "After invalid newer title");
    assert_eq!(binding.session_error("b"), None);

    let r1 = Box::pin(old_invalid_gate.receipt_returned.notified());
    old_invalid_gate.receipt_release.notify_one();
    with_timeout("old invalid receipt release", r1);
    rt.block_on(wake.wait_for_new_task_wake_async(
        "case 1 stale invalid rename completion",
        &mut known_wake_tasks,
    ));
    assert_eq!(binding.session_error("b"), None);
    assert_eq!(binding.session_error("a"), None);
    assert_eq!(binding.current_scope().unwrap().session_id, "a");
    wait_auth_title("After invalid newer title", 11);
    assert_eq!(b_row_title(), "After invalid newer title");
    binding.set_search_query("After invalid newer title".to_owned());
    assert!(
        binding
            .sidebar_rows()
            .into_iter()
            .any(|r| r.session_id == "b" && r.title == "After invalid newer title")
    );
    binding.set_search_query(String::new());

    // Case 2: old valid commits seq 12 & publishes inventory (receipt held) ->
    // newer valid commits seq 13, publishes inventory, & completes ->
    // delayed old Ok(12) receipt is released -> authoritative seq 13 title & clean errors remain.
    let c2 = Box::pin(old_valid_gate.commit_done.notified());
    binding.rename_session("b", "Earlier valid title".to_owned());
    with_timeout("old valid commit seq 12", c2);
    wait_auth_title("Earlier valid title", 12);

    let r2_new = Box::pin(newer_valid_gate_2.receipt_returned.notified());
    binding.rename_session("b", "After valid newer title".to_owned());
    with_timeout("case 2 newer valid receipt", r2_new);
    wait_auth_title("After valid newer title", 13);
    rt.block_on(wake.wait_for_new_task_wake_async(
        "case 2 newer valid rename completion",
        &mut known_wake_tasks,
    ));
    rt.block_on(
        wake.wait_condition_async("case 2 newer valid title settled", || {
            b_row_title() == "After valid newer title" && binding.session_error("b").is_none()
        }),
    );
    assert_eq!(b_row_title(), "After valid newer title");
    assert_eq!(binding.session_error("b"), None);

    let r2 = Box::pin(old_valid_gate.receipt_returned.notified());
    old_valid_gate.receipt_release.notify_one();
    with_timeout("old valid Ok(12) receipt release", r2);
    rt.block_on(wake.wait_for_new_task_wake_async(
        "case 2 stale valid Ok(12) rename completion",
        &mut known_wake_tasks,
    ));
    assert_eq!(binding.session_error("b"), None);
    assert_eq!(binding.session_error("a"), None);
    wait_auth_title("After valid newer title", 13);
    assert_eq!(b_row_title(), "After valid newer title");

    // Case 3: earlier valid commits seq 14 & publishes inventory (Ok(14) receipt held) ->
    // latest invalid fails validation (failure receipt held and released on demand; concrete error observed) ->
    // delayed old Ok(14) receipt is released -> latest error on session b is preserved, session a clean.
    let c3 = Box::pin(before_new_rejection_gate.commit_done.notified());
    binding.rename_session("b", "Earlier before rejected correction".to_owned());
    with_timeout("earlier valid commit seq 14", c3);
    wait_auth_title("Earlier before rejected correction", 14);

    let c3_rej = Box::pin(new_rejection_gate.commit_done.notified());
    binding.rename_session("b", latest_invalid_title.clone());
    with_timeout("latest invalid request entry", c3_rej);

    let r3_rej = Box::pin(new_rejection_gate.receipt_returned.notified());
    new_rejection_gate.receipt_release.notify_one();
    with_timeout("latest invalid failure receipt release", r3_rej);
    rt.block_on(
        wake.wait_condition_async("case 3 concrete latest rejection on session b", || {
            binding.session_error("b").as_deref().is_some_and(|e| {
                e.contains("Rename failed") && e.contains("title-invalid: too long")
            })
        }),
    );
    rt.block_on(wake.wait_for_new_task_wake_async(
        "case 3 latest invalid rename completion",
        &mut known_wake_tasks,
    ));
    let latest_err = binding.session_error("b");
    assert!(
        latest_err
            .as_deref()
            .is_some_and(|e| e.contains("Rename failed") && e.contains("title-invalid: too long"))
    );

    let r3 = Box::pin(before_new_rejection_gate.receipt_returned.notified());
    before_new_rejection_gate.receipt_release.notify_one();
    with_timeout("earlier valid Ok(14) receipt release", r3);
    rt.block_on(wake.wait_for_new_task_wake_async(
        "case 3 stale valid Ok(14) rename completion",
        &mut known_wake_tasks,
    ));
    assert_eq!(binding.session_error("b"), latest_err);
    assert_eq!(binding.session_error("a"), None);
    assert_eq!(binding.current_scope().unwrap().session_id, "a");
    wait_auth_title("Earlier before rejected correction", 14);
    assert_eq!(b_row_title(), "Earlier before rejected correction");

    {
        let guard = endpoint.inner.lock().unwrap();
        assert_eq!(
            guard.rename_commits,
            vec![
                ("After invalid newer title".to_owned(), 11),
                ("Earlier valid title".to_owned(), 12),
                ("After valid newer title".to_owned(), 13),
                ("Earlier before rejected correction".to_owned(), 14),
            ]
        );
        assert_eq!(
            guard.rename_receipts,
            vec![
                ("After invalid newer title".to_owned(), Ok(11)),
                (stale_invalid_title, Err("title-invalid".to_owned())),
                ("After valid newer title".to_owned(), Ok(13)),
                ("Earlier valid title".to_owned(), Ok(12)),
                (
                    latest_invalid_title,
                    Err("title-invalid: too long".to_owned())
                ),
                ("Earlier before rejected correction".to_owned(), Ok(14)),
            ]
        );
    }

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn rename_case3_unrelated_wake_before_b_rejection_does_not_race_barrier() {
    let endpoint = BlockerTestEndpoint::new();
    let latest_invalid_title = "Y".repeat(257);
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "running": false, "blank": false, "updatedAt": 10, "projections": {"asOfSeq": 1, "values": {"title": "Acceptance A"}}}),
            json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 20, "projections": {"asOfSeq": 10, "values": {"title": "Acceptance B"}}}),
        ]);
    }
    let before_new_rejection_gate = RenameGate::held(Ok(()));
    let new_rejection_gate = RenameGate::held(Ok(()));
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.rename_gates.insert(
            "Earlier before rejected correction".to_owned(),
            Arc::clone(&before_new_rejection_gate),
        );
        guard.rename_gates.insert(
            latest_invalid_title.clone(),
            Arc::clone(&new_rejection_gate),
        );
    }

    let (rt, runtime, binding, wake) = setup_binding_with_wake(&endpoint);
    binding.open_initial_session("a").unwrap();

    let with_timeout =
        |label: &str, fut: std::pin::Pin<Box<dyn std::future::Future<Output = ()>>>| {
            rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(5), fut)
                    .await
                    .unwrap_or_else(|_| panic!("timed out waiting for {label}"));
            });
        };
    let wait_auth_title = |sid: &str, expected_title: &str, expected_seq: i64| {
        rt.block_on(wait_store(&runtime, |store| {
            store.sessions.get(sid).is_some_and(|session| {
                let summary_ok = session.summary.as_ref().is_some_and(|summary| {
                    summary["projections"]["asOfSeq"].as_i64() == Some(expected_seq)
                        && summary["projections"]["values"]["title"].as_str()
                            == Some(expected_title)
                });
                let field_ok = session.projections.get("title").is_none_or(|field| {
                    field.sequence == expected_seq && field.value.as_str() == Some(expected_title)
                });
                summary_ok && field_ok
            })
        }));
    };
    let b_row_title = || {
        binding
            .sidebar_rows()
            .into_iter()
            .find(|r| r.session_id == "b")
            .expect("session b row")
            .title
    };

    rt.block_on(wait_store(&runtime, |store| {
        store.sessions.get("a").is_some_and(|s| s.journal_ready) && store.sessions.contains_key("b")
    }));
    let watcher_task_id = rt.block_on(wake.wait_first_task_id_async("binding watcher wake"));
    let mut known_wake_tasks = vec![watcher_task_id];
    wait_auth_title("b", "Acceptance B", 10);

    // 1. Earlier valid rename commits seq 11 & holds Ok(11) receipt; latest invalid enters gate.
    let c_old = Box::pin(before_new_rejection_gate.commit_done.notified());
    binding.rename_session("b", "Earlier before rejected correction".to_owned());
    with_timeout("earlier valid commit seq 11", c_old);
    wait_auth_title("b", "Earlier before rejected correction", 11);

    let c_rej = Box::pin(new_rejection_gate.commit_done.notified());
    binding.rename_session("b", latest_invalid_title.clone());
    with_timeout("latest invalid request entry", c_rej);

    // 2. Deterministically inject unrelated watcher & sync wakes BEFORE releasing the B rejection:
    //    this reproduces the exact ordering in diagnostic-066.log where wake count already advances
    //    while binding.session_error("b") is still None.
    let w_before_unrelated = wake.count();
    {
        let tx = endpoint
            .inner
            .lock()
            .unwrap()
            .inventory_tx
            .clone()
            .expect("inventory tx");
        tx.send(Ok(json!({
            "type": "upsert",
            "generation": "g",
            "session": {
                "sessionId": "a",
                "running": false,
                "blank": false,
                "updatedAt": 11,
                "projections": {"asOfSeq": 2, "values": {"title": "Acceptance A"}}
            }
        })))
        .unwrap();
    }
    wait_auth_title("a", "Acceptance A", 2);
    binding.toggle_pin("a");
    binding.toggle_pin("a");
    rt.block_on(wake.wait_at_least_async(w_before_unrelated + 3));
    assert_eq!(binding.session_error("b"), None);
    assert_eq!(
        wake.find_new_task_id(&known_wake_tasks),
        None,
        "unrelated watcher and sync wakes must not satisfy rename completion barrier"
    );

    // 3. Now release B's rejection receipt and wait on the concrete error + task completion barrier.
    let r_rej = Box::pin(new_rejection_gate.receipt_returned.notified());
    new_rejection_gate.receipt_release.notify_one();
    with_timeout("latest invalid failure receipt release", r_rej);
    rt.block_on(wake.wait_condition_async(
        "concrete B rejection published after earlier unrelated wakes",
        || {
            binding.session_error("b").as_deref().is_some_and(|e| {
                e.contains("Rename failed") && e.contains("title-invalid: too long")
            })
        },
    ));
    rt.block_on(wake.wait_for_new_task_wake_async(
        "latest invalid rename task completion",
        &mut known_wake_tasks,
    ));
    let latest_err = binding.session_error("b");
    assert!(
        latest_err
            .as_deref()
            .is_some_and(|e| e.contains("Rename failed") && e.contains("title-invalid: too long"))
    );
    assert!(wake.count() > w_before_unrelated + 3);
    assert_eq!(binding.session_error("a"), None);

    // 4. Inject another unrelated watcher wake while stale Ok(11) is still held to prove the
    //    no-change stale-receipt barrier also ignores unrelated wakes until Ok(11)'s task finishes.
    let w_before_old_rel_unrelated = wake.count();
    {
        let tx = endpoint
            .inner
            .lock()
            .unwrap()
            .inventory_tx
            .clone()
            .expect("inventory tx");
        tx.send(Ok(json!({
            "type": "upsert",
            "generation": "g",
            "session": {
                "sessionId": "a",
                "running": false,
                "blank": false,
                "updatedAt": 12,
                "projections": {"asOfSeq": 3, "values": {"title": "Acceptance A"}}
            }
        })))
        .unwrap();
    }
    wait_auth_title("a", "Acceptance A", 3);
    rt.block_on(wake.wait_at_least_async(w_before_old_rel_unrelated + 1));
    assert_eq!(
        wake.find_new_task_id(&known_wake_tasks),
        None,
        "unrelated watcher wake must not satisfy stale Ok receipt barrier"
    );

    let r_old = Box::pin(before_new_rejection_gate.receipt_returned.notified());
    before_new_rejection_gate.receipt_release.notify_one();
    with_timeout("earlier valid Ok(11) receipt release", r_old);
    rt.block_on(wake.wait_for_new_task_wake_async(
        "stale valid Ok(11) rename task completion",
        &mut known_wake_tasks,
    ));

    assert_eq!(binding.session_error("b"), latest_err);
    assert_eq!(binding.session_error("a"), None);
    assert_eq!(binding.current_scope().unwrap().session_id, "a");
    wait_auth_title("b", "Earlier before rejected correction", 11);
    assert_eq!(b_row_title(), "Earlier before rejected correction");

    {
        let guard = endpoint.inner.lock().unwrap();
        assert_eq!(
            guard.rename_commits,
            vec![("Earlier before rejected correction".to_owned(), 11)]
        );
        assert_eq!(
            guard.rename_receipts,
            vec![
                (
                    latest_invalid_title,
                    Err("title-invalid: too long".to_owned())
                ),
                ("Earlier before rejected correction".to_owned(), Ok(11)),
            ]
        );
    }

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn archive_in_flight_reconnect_and_ws_drop_preserve_selected_running_subscription() {
    let endpoint = BlockerTestEndpoint::new();
    endpoint.supports_recovery.store(true, Ordering::Release);
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.use_workspace_stream = true;
        guard.running.insert("a".to_owned(), true);
        guard.reject_archive = true;
        guard.journal_entries.insert(
            "a".to_owned(),
            vec![
                json!({"event": {"type": "turn/start", "seq": 0, "time": 1, "data": {"turn": 1}}}),
            ],
        );
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "running": true, "blank": false, "updatedAt": 10, "projections": {"asOfSeq": 1, "values": {"title": "Running A"}}}),
            json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 20, "projections": {"asOfSeq": 1, "values": {"title": "Idle B"}}}),
        ]);
    }
    let (rt, runtime, binding) = setup_binding(&endpoint);
    binding.open_initial_session("a").unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions["a"].journal_ready && s.sessions["a"].run_open
    }));

    // 1. Explicit reconnect while archive_session("a") is in-flight preserves lease & recovery and does not replay archive.
    let epoch_before_1 = runtime.inspect(|s| s.connection_epoch);
    endpoint.park_archive.store(true, Ordering::Release);
    let entered_1 = endpoint.park_archive_entered.notified();
    binding.archive_session("a");
    rt.block_on(entered_1);
    rt.block_on(runtime.reconnect()).unwrap();
    endpoint.park_archive_release.notify_one();

    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch_before_1
            && endpoint.connect_count.load(Ordering::Acquire) >= 2
            && s.sessions["a"].journal_ready
            && s.sessions["a"].run_open
    }));
    let archive_rpcs_1 = endpoint
        .rpcs()
        .iter()
        .filter(|(m, p)| m == "session.archive" && p["sessionId"] == "a")
        .count();
    assert_eq!(archive_rpcs_1, 1);
    assert_eq!(
        endpoint
            .rpcs()
            .iter()
            .rfind(|(m, _)| m == "sessions.recover")
            .map(|(_, p)| p.clone()),
        Some(json!({ "sessionIds": ["a"] }))
    );

    // 2. Transport / WS drop while archive_session("a") is in-flight also restores lease, recovery, and delivers final answer without B->A switch.
    let epoch_before_2 = runtime.inspect(|s| s.connection_epoch);
    endpoint.park_archive.store(true, Ordering::Release);
    let entered_2 = endpoint.park_archive_entered.notified();
    binding.archive_session("a");
    rt.block_on(entered_2);
    endpoint.drop_connection();
    endpoint.unblock_reconnect();

    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch_before_2
            && endpoint.connect_count.load(Ordering::Acquire) >= 3
            && s.sessions["a"].journal_ready
            && s.sessions["a"].run_open
    }));
    endpoint.park_archive_release.notify_one();
    let archive_rpcs_2 = endpoint
        .rpcs()
        .iter()
        .filter(|(m, p)| m == "session.archive" && p["sessionId"] == "a")
        .count();
    assert_eq!(archive_rpcs_2, 2);
    assert_eq!(
        endpoint
            .rpcs()
            .iter()
            .rfind(|(m, _)| m == "sessions.recover")
            .map(|(_, p)| p.clone()),
        Some(json!({ "sessionIds": ["a"] }))
    );

    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.running.insert("a".to_owned(), false);
        let tx_a = guard.journal_txs_by_conn[&(3, "a".to_owned())].clone();
        tx_a.send(Ok(json!({
            "type": "event",
            "generation": "g",
            "sessionId": "a",
            "entry": {"event": {"type": "assistant/message", "seq": 1, "time": 2, "data": {"turn": 1, "step": 1, "sessionFinal": true, "message": {"id": "ma-1", "content": [{"type": "text", "text": "final answer"}]}}}}
        })))
        .unwrap();
        tx_a.send(Ok(json!({
            "type": "event",
            "generation": "g",
            "sessionId": "a",
            "entry": {"event": {"type": "turn/end", "seq": 2, "time": 3, "data": {"turn": 1, "reason": "completed"}}}
        })))
        .unwrap();
    }

    rt.block_on(wait_store(&runtime, |s| !s.sessions["a"].run_open));
    wait_until(
        "RunWorkbenchBinding automatically receives final answer on A",
        || {
            let snap = binding.run_snapshot();
            binding.current_scope().is_some_and(|s| s.session_id == "a")
                && !snap.run.as_ref().is_some_and(|r| r.can_cancel)
                && snap
                    .transcript
                    .items
                    .iter()
                    .any(|item| item.text.contains("final answer"))
        },
    );
    assert!(
        binding
            .sidebar_rows()
            .into_iter()
            .find(|r| r.session_id == "a")
            .is_some_and(|r| !r.archived)
    );

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn archive_success_receipt_lost_across_ws_drop_releases_lease_clears_error_and_never_reopens() {
    let endpoint = BlockerTestEndpoint::new();
    endpoint.supports_recovery.store(true, Ordering::Release);
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.use_workspace_stream = true;
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "running": false, "blank": false, "updatedAt": 10, "projections": {"asOfSeq": 1, "values": {"title": "Idle A"}}}),
            json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 20, "projections": {"asOfSeq": 1, "values": {"title": "Idle B"}}}),
        ]);
    }
    let (rt, runtime, binding) = setup_binding(&endpoint);
    binding.open_initial_session("a").unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].journal_ready));

    endpoint.park_archive.store(true, Ordering::Release);
    let entered = endpoint.park_archive_entered.notified();
    binding.archive_session("a");
    rt.block_on(entered);
    assert!(
        endpoint
            .inner
            .lock()
            .unwrap()
            .archived_ids
            .contains(&"a".to_owned())
    );

    let epoch_before = runtime.inspect(|s| s.connection_epoch);
    endpoint.drop_connection();
    endpoint.unblock_reconnect();

    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch_before
            && endpoint.connect_count.load(Ordering::Acquire) >= 2
    }));
    endpoint.park_archive_release.notify_one();

    wait_until("uncertain archive error cleared and A removed", || {
        binding.session_error("a").is_none()
            && binding.error_for_session(Some("a")).is_none()
            && !binding
                .sidebar_rows()
                .into_iter()
                .any(|r| r.session_id == "a")
    });

    rt.block_on(runtime.reconnect()).unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready && s.connection_epoch >= 3
    }));

    let late_opens: Vec<_> = endpoint
        .journal_opens()
        .into_iter()
        .filter(|(c, _)| *c >= 2)
        .collect();
    assert!(
        late_opens.is_empty(),
        "unexpected late journal opens: {late_opens:?}"
    );
    let recover_rpcs: Vec<_> = endpoint
        .rpcs()
        .into_iter()
        .filter(|(m, _)| m == "sessions.recover")
        .collect();
    assert!(
        recover_rpcs.is_empty(),
        "unexpected sessions.recover: {recover_rpcs:?}"
    );
    assert_eq!(
        endpoint
            .rpcs()
            .iter()
            .filter(|(m, p)| m == "session.archive" && p["sessionId"] == "a")
            .count(),
        1
    );
    assert_eq!(binding.session_error("a"), None);

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn archive_committed_after_reconnect_ready_clears_error_releases_lease_and_never_reopens() {
    let endpoint = BlockerTestEndpoint::new();
    endpoint.supports_recovery.store(true, Ordering::Release);
    endpoint
        .defer_archive_mutation
        .store(true, Ordering::Release);
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.use_workspace_stream = true;
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "running": false, "blank": false, "updatedAt": 10, "projections": {"asOfSeq": 1, "values": {"title": "Idle A"}}}),
            json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 20, "projections": {"asOfSeq": 1, "values": {"title": "Idle B"}}}),
        ]);
    }
    let (rt, runtime, binding) = setup_binding(&endpoint);
    binding.open_initial_session("a").unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].journal_ready));

    endpoint.park_archive.store(true, Ordering::Release);
    let entered = endpoint.park_archive_entered.notified();
    binding.archive_session("a");
    rt.block_on(entered);
    assert!(endpoint.inner.lock().unwrap().archived_ids.is_empty());

    let epoch_before = runtime.inspect(|s| s.connection_epoch);
    endpoint.drop_connection();
    endpoint.unblock_reconnect();

    // Conn 2 becomes Ready while Kernel still holds A active, so A legitimately opens and recovers on conn 2.
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch_before
            && endpoint.connect_count.load(Ordering::Acquire) >= 2
            && s.sessions["a"].journal_ready
    }));
    wait_until("transient archive error published on conn 2", || {
        binding.session_error("a").is_some()
    });

    // Now the in-flight archive request commits and Kernel emits inventory remove(a) on conn 2.
    {
        let mut guard = endpoint.inner.lock().unwrap();
        if let Some(items) = guard.custom_items.as_mut() {
            items.retain(|item| item["sessionId"] != "a");
        }
        guard.archived_ids.push("a".to_owned());
        guard
            .inventory_tx
            .as_ref()
            .unwrap()
            .send(Ok(json!({
                "type": "remove",
                "generation": "g",
                "sessionId": "a"
            })))
            .unwrap();
    }
    endpoint.park_archive_release.notify_one();

    wait_until(
        "late archive confirmation clears error and retires journal without switch",
        || {
            binding.session_error("a").is_none()
                && binding.error_for_session(Some("a")).is_none()
                && !binding
                    .sidebar_rows()
                    .into_iter()
                    .any(|r| r.session_id == "a")
                && runtime.inspect(|s| {
                    !s.sessions["a"].journal_ready && s.sessions["a"].journal_error.is_none()
                })
        },
    );

    // Next reconnect must NOT reopen A or produce stream-open-failed.
    let conn2_rpcs_len = endpoint.rpcs().len();
    rt.block_on(runtime.reconnect()).unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready && s.connection_epoch >= 3
    }));

    let conn3_opens: Vec<_> = endpoint
        .journal_opens()
        .into_iter()
        .filter(|(c, _)| *c >= 3)
        .collect();
    assert!(
        conn3_opens.is_empty(),
        "unexpected conn3 journal opens: {conn3_opens:?}"
    );
    let conn3_recover_rpcs: Vec<_> = endpoint
        .rpcs()
        .into_iter()
        .skip(conn2_rpcs_len)
        .filter(|(m, _)| m == "sessions.recover")
        .collect();
    assert!(
        conn3_recover_rpcs.is_empty(),
        "unexpected conn3 sessions.recover: {conn3_recover_rpcs:?}"
    );
    assert_eq!(
        endpoint
            .rpcs()
            .iter()
            .filter(|(m, p)| m == "session.archive" && p["sessionId"] == "a")
            .count(),
        1
    );
    assert_eq!(binding.session_error("a"), None);

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn archive_committed_offline_after_second_outage_retires_before_conn3_open_and_clears_error() {
    let endpoint = BlockerTestEndpoint::new();
    endpoint.supports_recovery.store(true, Ordering::Release);
    endpoint
        .defer_archive_mutation
        .store(true, Ordering::Release);
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.use_workspace_stream = true;
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "running": false, "blank": false, "updatedAt": 10, "projections": {"asOfSeq": 1, "values": {"title": "Idle A"}}}),
            json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 20, "projections": {"asOfSeq": 1, "values": {"title": "Idle B"}}}),
        ]);
    }
    let (rt, runtime, binding) = setup_binding(&endpoint);
    binding.open_initial_session("a").unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].journal_ready));

    endpoint.park_archive.store(true, Ordering::Release);
    let entered = endpoint.park_archive_entered.notified();
    binding.archive_session("a");
    rt.block_on(entered);
    assert!(endpoint.inner.lock().unwrap().archived_ids.is_empty());

    // Outage 1: drop conn 1 before Kernel receives/commits session.archive(a).
    let epoch_before = runtime.inspect(|s| s.connection_epoch);
    endpoint.drop_connection();
    endpoint.unblock_reconnect();

    // Conn 2 becomes Ready while A is still active, so conn 2 opens & recovers A.
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch_before
            && endpoint.connect_count.load(Ordering::Acquire) >= 2
            && s.sessions["a"].journal_ready
    }));
    let conn2_a_opens: Vec<_> = endpoint
        .journal_opens()
        .into_iter()
        .filter(|(c, id)| *c == 2 && id == "a")
        .collect();
    assert_eq!(conn2_a_opens.len(), 1);
    wait_until("transient archive error published on conn 2", || {
        binding.session_error("a").is_some()
    });

    // Outage 2: drop conn 2 and hold reconnect while archive commits offline on Kernel.
    let epoch_before_outage2 = runtime.inspect(|s| s.connection_epoch);
    let rpcs_before_conn3 = endpoint.rpcs().len();
    endpoint.drop_connection();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection != tekes_agent_session::ConnectionState::Ready
    }));
    {
        let mut guard = endpoint.inner.lock().unwrap();
        if let Some(items) = guard.custom_items.as_mut() {
            items.retain(|item| item["sessionId"] != "a");
        }
        guard.archived_ids.push("a".to_owned());
    }
    endpoint.park_archive_release.notify_one();
    endpoint.unblock_reconnect();

    // Conn 3 becomes Ready: A disappears cleanly via baseline with ZERO opens/recover on conn 3.
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch_before_outage2
            && endpoint.connect_count.load(Ordering::Acquire) >= 3
    }));
    wait_until(
        "offline archive confirmation clears error and retires journal without conn3 open",
        || {
            binding.session_error("a").is_none()
                && binding.error_for_session(Some("a")).is_none()
                && !binding
                    .sidebar_rows()
                    .into_iter()
                    .any(|r| r.session_id == "a")
                && runtime.inspect(|s| {
                    !s.sessions["a"].journal_ready && s.sessions["a"].journal_error.is_none()
                })
        },
    );

    // Conn 4 explicit reconnect also never opens or recovers A.
    let epoch_before_conn4 = runtime.inspect(|s| s.connection_epoch);
    rt.block_on(runtime.reconnect()).unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch_before_conn4
            && endpoint.connect_count.load(Ordering::Acquire) >= 4
    }));

    let post_conn2_opens: Vec<_> = endpoint
        .journal_opens()
        .into_iter()
        .filter(|(c, id)| *c >= 3 && id == "a")
        .collect();
    assert!(
        post_conn2_opens.is_empty(),
        "unexpected post-archive conn3/conn4 journal opens for A: {post_conn2_opens:?}"
    );
    let post_conn2_recover_rpcs: Vec<_> = endpoint
        .rpcs()
        .into_iter()
        .skip(rpcs_before_conn3)
        .filter(|(m, _)| m == "sessions.recover")
        .collect();
    assert!(
        post_conn2_recover_rpcs.is_empty(),
        "unexpected post-archive sessions.recover: {post_conn2_recover_rpcs:?}"
    );
    assert_eq!(
        endpoint
            .rpcs()
            .iter()
            .filter(|(m, p)| m == "session.archive" && p["sessionId"] == "a")
            .count(),
        1
    );
    assert_eq!(binding.session_error("a"), None);

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn archive_committed_offline_after_reselecting_a_on_conn2_retires_before_conn3_open_and_clears_errors()
 {
    let endpoint = BlockerTestEndpoint::new();
    endpoint.supports_recovery.store(true, Ordering::Release);
    endpoint
        .defer_archive_mutation
        .store(true, Ordering::Release);
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.use_workspace_stream = true;
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "running": false, "blank": false, "updatedAt": 10, "projections": {"asOfSeq": 1, "values": {"title": "Idle A"}}}),
            json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 20, "projections": {"asOfSeq": 1, "values": {"title": "Idle B"}}}),
        ]);
    }
    let (rt, runtime, binding) = setup_binding(&endpoint);
    binding.open_initial_session("a").unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].journal_ready));

    endpoint.park_archive.store(true, Ordering::Release);
    let entered = endpoint.park_archive_entered.notified();
    binding.archive_session("a");
    rt.block_on(entered);
    assert!(endpoint.inner.lock().unwrap().archived_ids.is_empty());

    // Outage 1: drop conn 1 before Kernel receives/commits session.archive(a).
    let epoch_before = runtime.inspect(|s| s.connection_epoch);
    endpoint.drop_connection();
    endpoint.unblock_reconnect();

    // Conn 2 becomes Ready while A is still active, so conn 2 opens & recovers A.
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch_before
            && endpoint.connect_count.load(Ordering::Acquire) >= 2
            && s.sessions["a"].journal_ready
    }));

    // On conn 2, user temporarily switches to B (idle close releases A), then reselects A (no new archive RPC).
    binding.select_session("b");
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions.get("b").is_some_and(|p| p.journal_ready) && !s.sessions["a"].journal_ready
    }));
    binding.select_session("a");
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions["a"].journal_ready && !s.sessions["b"].journal_ready
    }));
    let conn2_a_opens: Vec<_> = endpoint
        .journal_opens()
        .into_iter()
        .filter(|(c, id)| *c == 2 && id == "a")
        .collect();
    assert_eq!(conn2_a_opens.len(), 2);

    // Outage 2: drop conn 2 and hold reconnect while archive commits offline on Kernel.
    let epoch_before_outage2 = runtime.inspect(|s| s.connection_epoch);
    let rpcs_before_conn3 = endpoint.rpcs().len();
    endpoint.drop_connection();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection != tekes_agent_session::ConnectionState::Ready
    }));
    {
        let mut guard = endpoint.inner.lock().unwrap();
        if let Some(items) = guard.custom_items.as_mut() {
            items.retain(|item| item["sessionId"] != "a");
        }
        guard.archived_ids.push("a".to_owned());
    }
    endpoint.park_archive_release.notify_one();
    endpoint.unblock_reconnect();

    // Conn 3 becomes Ready: A disappears cleanly via baseline with ZERO opens/recover on conn 3.
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch_before_outage2
            && endpoint.connect_count.load(Ordering::Acquire) >= 3
    }));
    wait_until(
        "offline archive after conn2 reselection clears errors without conn3 open",
        || {
            binding.session_error("a").is_none()
                && binding.error_for_session(Some("a")).is_none()
                && !binding
                    .sidebar_rows()
                    .into_iter()
                    .any(|r| r.session_id == "a")
                && runtime.inspect(|s| {
                    !s.sessions["a"].journal_ready && s.sessions["a"].journal_error.is_none()
                })
        },
    );

    // Conn 4 explicit reconnect also never opens/recovers A or retains journal_error.
    let epoch_before_conn4 = runtime.inspect(|s| s.connection_epoch);
    rt.block_on(runtime.reconnect()).unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch_before_conn4
            && endpoint.connect_count.load(Ordering::Acquire) >= 4
    }));

    let post_conn2_opens: Vec<_> = endpoint
        .journal_opens()
        .into_iter()
        .filter(|(c, id)| *c >= 3 && id == "a")
        .collect();
    assert!(
        post_conn2_opens.is_empty(),
        "unexpected post-archive conn3/conn4 journal opens for A: {post_conn2_opens:?}"
    );
    let post_conn2_recover_rpcs: Vec<_> = endpoint
        .rpcs()
        .into_iter()
        .skip(rpcs_before_conn3)
        .filter(|(m, _)| m == "sessions.recover")
        .collect();
    assert!(
        post_conn2_recover_rpcs.is_empty(),
        "unexpected post-archive sessions.recover: {post_conn2_recover_rpcs:?}"
    );
    assert_eq!(
        endpoint
            .rpcs()
            .iter()
            .filter(|(m, p)| m == "session.archive" && p["sessionId"] == "a")
            .count(),
        1
    );
    assert_eq!(binding.session_error("a"), None);
    assert!(runtime.inspect(|s| s.sessions["a"].journal_error.is_none()));

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn archive_in_flight_reselection_before_first_disconnect_retires_before_conn2_open_and_clears_errors()
 {
    let endpoint = BlockerTestEndpoint::new();
    endpoint.supports_recovery.store(true, Ordering::Release);
    endpoint
        .defer_archive_mutation
        .store(true, Ordering::Release);
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.use_workspace_stream = true;
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "running": false, "blank": false, "updatedAt": 10, "projections": {"asOfSeq": 1, "values": {"title": "Idle A"}}}),
            json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 20, "projections": {"asOfSeq": 1, "values": {"title": "Idle B"}}}),
        ]);
    }
    let (rt, runtime, binding) = setup_binding(&endpoint);
    binding.open_initial_session("a").unwrap();
    rt.block_on(wait_store(&runtime, |s| s.sessions["a"].journal_ready));

    endpoint.park_archive.store(true, Ordering::Release);
    let entered = endpoint.park_archive_entered.notified();
    binding.archive_session("a");
    rt.block_on(entered);
    assert!(endpoint.inner.lock().unwrap().archived_ids.is_empty());

    // Still on conn 1: switch A -> B -> A while archive RPC remains in flight.
    binding.select_session("b");
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions.get("b").is_some_and(|p| p.journal_ready) && !s.sessions["a"].journal_ready
    }));
    binding.select_session("a");
    rt.block_on(wait_store(&runtime, |s| {
        s.sessions["a"].journal_ready && !s.sessions["b"].journal_ready
    }));
    let conn1_a_opens: Vec<_> = endpoint
        .journal_opens()
        .into_iter()
        .filter(|(c, id)| *c == 1 && id == "a")
        .collect();
    assert_eq!(conn1_a_opens.len(), 2);

    // Outage 1: drop conn 1, commit archive offline before conn 2 connects.
    let epoch_before = runtime.inspect(|s| s.connection_epoch);
    let rpcs_before_conn2 = endpoint.rpcs().len();
    endpoint.drop_connection();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection != tekes_agent_session::ConnectionState::Ready
    }));
    {
        let mut guard = endpoint.inner.lock().unwrap();
        if let Some(items) = guard.custom_items.as_mut() {
            items.retain(|item| item["sessionId"] != "a");
        }
        guard.archived_ids.push("a".to_owned());
    }
    endpoint.park_archive_release.notify_one();
    endpoint.unblock_reconnect();

    // Conn 2 becomes Ready: A retires from conn 2 baseline with ZERO conn 2 open/recover.
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch_before
            && endpoint.connect_count.load(Ordering::Acquire) >= 2
    }));
    wait_until(
        "offline archive after conn1 reselection clears errors without conn2 open",
        || {
            binding.session_error("a").is_none()
                && binding.error_for_session(Some("a")).is_none()
                && !binding
                    .sidebar_rows()
                    .into_iter()
                    .any(|r| r.session_id == "a")
                && runtime.inspect(|s| {
                    !s.sessions["a"].journal_ready && s.sessions["a"].journal_error.is_none()
                })
        },
    );

    // Conn 3 explicit reconnect also never opens/recovers A or retains journal_error.
    let epoch_before_conn3 = runtime.inspect(|s| s.connection_epoch);
    rt.block_on(runtime.reconnect()).unwrap();
    rt.block_on(wait_store(&runtime, |s| {
        s.connection == tekes_agent_session::ConnectionState::Ready
            && s.connection_epoch > epoch_before_conn3
            && endpoint.connect_count.load(Ordering::Acquire) >= 3
    }));

    let post_conn1_opens: Vec<_> = endpoint
        .journal_opens()
        .into_iter()
        .filter(|(c, id)| *c >= 2 && id == "a")
        .collect();
    assert!(
        post_conn1_opens.is_empty(),
        "unexpected post-archive conn2/conn3 journal opens for A: {post_conn1_opens:?}"
    );
    let post_conn1_recover_rpcs: Vec<_> = endpoint
        .rpcs()
        .into_iter()
        .skip(rpcs_before_conn2)
        .filter(|(m, _)| m == "sessions.recover")
        .collect();
    assert!(
        post_conn1_recover_rpcs.is_empty(),
        "unexpected post-archive sessions.recover: {post_conn1_recover_rpcs:?}"
    );
    assert_eq!(
        endpoint
            .rpcs()
            .iter()
            .filter(|(m, p)| m == "session.archive" && p["sessionId"] == "a")
            .count(),
        1
    );
    assert_eq!(binding.session_error("a"), None);
    assert!(runtime.inspect(|s| s.sessions["a"].journal_error.is_none()));

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn pending_rename_matches_across_grouped_and_flat_sidebar_views_with_nested_authoritative_title() {
    let endpoint = BlockerTestEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "running": false, "blank": false, "updatedAt": 10, "projections": {"asOfSeq": 1, "values": {"title": "Baseline nested title"}}}),
            json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 20, "projections": {"asOfSeq": 1, "values": {"title": "Other thread"}}}),
        ]);
    }
    let reject_gate = RenameGate::held(Err("title-invalid".to_owned()));
    let stale_gate = RenameGate::held(Ok(()));
    let newer_valid_gate = RenameGate::pass_through();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.rename_gates.insert(
            "Rejected pending title".to_owned(),
            Arc::clone(&reject_gate),
        );
        guard
            .rename_gates
            .insert("Stale pending title".to_owned(), Arc::clone(&stale_gate));
        guard.rename_gates.insert(
            "Final nested title".to_owned(),
            Arc::clone(&newer_valid_gate),
        );
    }

    let (rt, runtime, binding, wake) = setup_binding_with_wake(&endpoint);
    let with_timeout =
        |label: &str, fut: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + '_>>| {
            rt.block_on(async move {
                tokio::time::timeout(Duration::from_secs(5), fut)
                    .await
                    .unwrap_or_else(|_| panic!("timed out waiting for {label}"));
            });
        };
    let sidebar = {
        let _guard = rt.enter();
        SidebarWorkbenchBinding::new(rt.handle().clone(), Arc::new(NoopWakeNotifier), None)
    };
    sidebar.register_run_binding(Arc::clone(&binding));

    let watcher_task_id = rt.block_on(wake.wait_first_task_id_async("binding watcher wake"));
    let mut known_wake_tasks = vec![watcher_task_id];

    let grouped_title = |group_by: SidebarGroupBy| -> Option<String> {
        sidebar.set_group_by(group_by);
        sidebar
            .projection()
            .groups
            .iter()
            .flat_map(|g| g.items.iter())
            .find(|item| item.address.session_id == "a")
            .map(|item| item.title.clone())
    };
    let flat_row_title = || -> Option<String> {
        binding
            .sidebar_rows()
            .into_iter()
            .find(|r| r.session_id == "a")
            .map(|r| r.title)
    };

    assert_eq!(flat_row_title().as_deref(), Some("Baseline nested title"));
    assert_eq!(
        grouped_title(SidebarGroupBy::Folder).as_deref(),
        Some("Baseline nested title")
    );
    assert_eq!(
        grouped_title(SidebarGroupBy::None).as_deref(),
        Some("Baseline nested title")
    );

    // 1. In-flight rename held behind barrier appears immediately in flat AND grouped views.
    let c1 = Box::pin(reject_gate.commit_done.notified());
    binding.rename_session("a", "Rejected pending title".to_owned());
    with_timeout("reject gate entry", c1);
    assert_eq!(flat_row_title().as_deref(), Some("Rejected pending title"));
    assert_eq!(
        grouped_title(SidebarGroupBy::Folder).as_deref(),
        Some("Rejected pending title")
    );
    assert_eq!(
        grouped_title(SidebarGroupBy::None).as_deref(),
        Some("Rejected pending title")
    );

    // 2. Rejection reverts both flat and grouped views to authoritative nested title.
    let r1 = Box::pin(reject_gate.receipt_returned.notified());
    reject_gate.receipt_release.notify_one();
    with_timeout("reject gate receipt return", r1);
    rt.block_on(
        wake.wait_for_new_task_wake_async("rejected rename completion", &mut known_wake_tasks),
    );
    rt.block_on(
        wake.wait_condition_async("rejected rename reverts in flat & grouped", || {
            binding.session_error("a").is_some()
                && flat_row_title().as_deref() == Some("Baseline nested title")
                && grouped_title(SidebarGroupBy::Folder).as_deref() == Some("Baseline nested title")
                && grouped_title(SidebarGroupBy::None).as_deref() == Some("Baseline nested title")
        }),
    );

    // 3. Held older rename vs newer confirmed rename: both views show newer title and ignore late stale receipt.
    let c2 = Box::pin(stale_gate.commit_done.notified());
    binding.rename_session("a", "Stale pending title".to_owned());
    with_timeout("stale rename commit", c2);
    assert_eq!(
        grouped_title(SidebarGroupBy::Folder).as_deref(),
        Some("Stale pending title")
    );

    let r2_new = Box::pin(newer_valid_gate.receipt_returned.notified());
    binding.rename_session("a", "Final nested title".to_owned());
    with_timeout("newer valid rename receipt return", r2_new);
    rt.block_on(
        wake.wait_for_new_task_wake_async("newer rename completion", &mut known_wake_tasks),
    );
    rt.block_on(
        wake.wait_condition_async("newer rename settles in flat & grouped", || {
            flat_row_title().as_deref() == Some("Final nested title")
                && grouped_title(SidebarGroupBy::Folder).as_deref() == Some("Final nested title")
                && grouped_title(SidebarGroupBy::None).as_deref() == Some("Final nested title")
                && binding.session_error("a").is_none()
        }),
    );
    let commits_before_stale = endpoint.inner.lock().unwrap().rename_commits.len();
    let r2_stale = Box::pin(stale_gate.receipt_returned.notified());
    stale_gate.receipt_release.notify_one();
    with_timeout("stale Ok receipt return", r2_stale);
    rt.block_on(
        wake.wait_for_new_task_wake_async("stale Ok rename completion", &mut known_wake_tasks),
    );
    assert_eq!(flat_row_title().as_deref(), Some("Final nested title"));
    assert_eq!(
        grouped_title(SidebarGroupBy::Folder).as_deref(),
        Some("Final nested title")
    );
    assert_eq!(
        grouped_title(SidebarGroupBy::None).as_deref(),
        Some("Final nested title")
    );
    assert_eq!(binding.session_error("a"), None);
    assert!(endpoint.inner.lock().unwrap().rename_commits.len() >= commits_before_stale);
    let _ = SidebarPreferences::default();
    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn native_style_archived_sessions_appear_in_sidebar_persist_across_reopen_reconnect_and_unarchive()
{
    let temp_dir =
        std::env::temp_dir().join(format!("agentkit-native-archive-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_dir).unwrap();
    let prefs_path = temp_dir.join("thread-preferences.json");

    let endpoint = BlockerTestEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.supports_thread_search = true;
        guard.use_workspace_stream = false;
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "cwd": "/work/alpha", "running": false, "blank": false, "updatedAt": 100, "projections": {"asOfSeq": 2, "values": {"title": "Alpha Secret"}}}),
            json!({"sessionId": "b", "cwd": "/work/beta", "running": false, "blank": false, "updatedAt": 200, "projections": {"asOfSeq": 2, "values": {"title": "Beta Stay"}}}),
        ]);
    }
    let addr_a = SessionAddress {
        endpoint_id: "blocker-test".to_owned(),
        session_id: "a".to_owned(),
    };

    // Session lifetime 1: archive A while staying on B, confirm in Archived, survive reconnect.
    {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let runtime = rt.block_on(async {
            let runtime = Arc::new(SessionRuntime::spawn(
                "blocker-test",
                Arc::new(endpoint.clone()),
            ));
            runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
            runtime
        });
        let controller =
            rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
        let prefs = Arc::new(ThreadPreferences::open(&prefs_path, "test-scope").unwrap());
        let wake: Arc<dyn UiWakeNotifier> = Arc::new(NoopWakeNotifier);
        let binding = {
            let _guard = rt.enter();
            RunWorkbenchBinding::new(
                "blocker-test",
                Arc::clone(&runtime),
                controller,
                rt.handle().clone(),
                Arc::clone(&wake),
            )
        };
        let sidebar = {
            let _guard = rt.enter();
            SidebarWorkbenchBinding::new(rt.handle().clone(), wake, Some(Arc::clone(&prefs)))
        };
        sidebar.register_run_binding(Arc::clone(&binding));
        binding.open_initial_session("b").unwrap();
        sidebar.set_show_archived(true);

        sidebar.archive_session(&addr_a);
        wait_until("A archived and visible in Archived group", || {
            let rpc_done = endpoint
                .rpcs()
                .iter()
                .any(|(m, p)| m == "session.archive" && p["sessionId"] == "a")
                && !binding.has_pending_archive_op("a");
            let proj = sidebar.projection();
            let in_active = proj
                .groups
                .iter()
                .flat_map(|g| &g.items)
                .any(|i| i.address == addr_a);
            let in_archived = proj.archived.as_ref().is_some_and(|g| {
                g.items
                    .iter()
                    .any(|i| i.address == addr_a && i.title == "Alpha Secret")
            });
            rpc_done && !in_active && in_archived
        });
        assert_eq!(
            binding
                .active_session_address()
                .map(|a| a.session_id)
                .as_deref(),
            Some("b")
        );
        assert!(
            endpoint
                .journal_opens()
                .into_iter()
                .all(|(_, sid)| sid != "a"),
            "displaying archived A must not open its journal"
        );

        let search_rpcs_before = endpoint
            .rpcs()
            .iter()
            .filter(|(m, _)| m == "thread.search")
            .count();
        rt.block_on(runtime.reconnect()).unwrap();
        wait_until("A verified via thread.search after reconnect", || {
            let search_rpcs_now = endpoint
                .rpcs()
                .iter()
                .filter(|(m, _)| m == "thread.search")
                .count();
            let proj = sidebar.projection();
            search_rpcs_now > search_rpcs_before
                && proj.archived.as_ref().is_some_and(|g| {
                    g.items
                        .iter()
                        .any(|i| i.address == addr_a && i.title == "Alpha Secret")
                })
        });
        assert!(
            endpoint
                .journal_opens()
                .into_iter()
                .all(|(_, sid)| sid != "a")
        );
        rt.block_on(runtime.stop()).unwrap();
    }

    // Session lifetime 2: fresh reopen with same ThreadPreferences discovers A in Archived and unarchives it.
    {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let runtime = rt.block_on(async {
            let runtime = Arc::new(SessionRuntime::spawn(
                "blocker-test",
                Arc::new(endpoint.clone()),
            ));
            runtime.wait_ready(Duration::from_secs(2)).await.unwrap();
            runtime
        });
        let controller =
            rt.block_on(async { Arc::new(RunController::new(Arc::clone(&runtime)).unwrap()) });
        let prefs = Arc::new(ThreadPreferences::open(&prefs_path, "test-scope").unwrap());
        let wake: Arc<dyn UiWakeNotifier> = Arc::new(NoopWakeNotifier);
        let binding = {
            let _guard = rt.enter();
            RunWorkbenchBinding::new(
                "blocker-test",
                Arc::clone(&runtime),
                controller,
                rt.handle().clone(),
                Arc::clone(&wake),
            )
        };
        let sidebar = {
            let _guard = rt.enter();
            SidebarWorkbenchBinding::new(rt.handle().clone(), wake, Some(Arc::clone(&prefs)))
        };
        sidebar.register_run_binding(Arc::clone(&binding));
        binding.open_initial_session("b").unwrap();

        wait_until("A appears in Archived after fresh reopen", || {
            let proj = sidebar.projection();
            proj.show_archived
                && proj.archived.as_ref().is_some_and(|g| {
                    g.items
                        .iter()
                        .any(|i| i.address == addr_a && i.title == "Alpha Secret")
                })
        });
        assert!(
            endpoint
                .journal_opens()
                .into_iter()
                .all(|(_, sid)| sid != "a"),
            "fresh reopen discovering archived A must not open its journal"
        );

        sidebar.unarchive_session(&addr_a);
        wait_until("A restored to active groups after unarchive", || {
            let rpc_done = endpoint
                .rpcs()
                .iter()
                .any(|(m, p)| m == "session.unarchive" && p["sessionId"] == "a")
                && !binding.has_pending_archive_op("a");
            let proj = sidebar.projection();
            let in_active = proj
                .groups
                .iter()
                .flat_map(|g| &g.items)
                .any(|i| i.address == addr_a && i.title == "Alpha Secret");
            let in_archived = proj
                .archived
                .as_ref()
                .is_some_and(|g| g.items.iter().any(|i| i.address == addr_a));
            rpc_done && in_active && !in_archived
        });
        assert_eq!(
            binding
                .active_session_address()
                .map(|a| a.session_id)
                .as_deref(),
            Some("b")
        );
        assert_eq!(binding.session_error("a"), None);
        assert_eq!(binding.session_error("b"), None);
        assert_eq!(
            endpoint
                .rpcs()
                .iter()
                .filter(|(m, p)| m == "session.archive" && p["sessionId"] == "a")
                .count(),
            1
        );
        assert_eq!(
            endpoint
                .rpcs()
                .iter()
                .filter(|(m, p)| m == "session.unarchive" && p["sessionId"] == "a")
                .count(),
            1
        );
        rt.block_on(runtime.stop()).unwrap();
    }

    std::fs::remove_dir_all(&temp_dir).unwrap();
}

#[test]
fn dual_endpoint_same_session_id_archive_and_unarchive_are_isolated_by_full_address() {
    // [fixture] Dual controlled endpoints share the same sessionId ("shared-id").
    let ep_a = BlockerTestEndpoint::new();
    ep_a.inner.lock().unwrap().identity = "ep-a".to_owned();
    ep_a.inner.lock().unwrap().supports_thread_search = true;
    ep_a.inner.lock().unwrap().custom_items = Some(vec![
        json!({"sessionId": "shared-id", "cwd": "/work/a", "running": false, "blank": false, "updatedAt": 100, "projections": {"asOfSeq": 2, "values": {"title": "Endpoint A Shared"}}}),
    ]);

    let ep_b = BlockerTestEndpoint::new();
    ep_b.inner.lock().unwrap().identity = "ep-b".to_owned();
    ep_b.inner.lock().unwrap().supports_thread_search = true;
    ep_b.inner.lock().unwrap().custom_items = Some(vec![
        json!({"sessionId": "shared-id", "cwd": "/work/b", "running": false, "blank": false, "updatedAt": 200, "projections": {"asOfSeq": 2, "values": {"title": "Endpoint B Shared"}}}),
    ]);

    let temp_dir =
        std::env::temp_dir().join(format!("agentkit-dual-archive-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_dir).unwrap();
    let prefs =
        Arc::new(ThreadPreferences::open(temp_dir.join("prefs.json"), "dual-scope").unwrap());

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (rt_a, rt_b) = rt.block_on(async {
        let a = Arc::new(SessionRuntime::spawn("ep-a", Arc::new(ep_a.clone())));
        let b = Arc::new(SessionRuntime::spawn("ep-b", Arc::new(ep_b.clone())));
        a.wait_ready(Duration::from_secs(2)).await.unwrap();
        b.wait_ready(Duration::from_secs(2)).await.unwrap();
        (a, b)
    });
    let ctrl_a = rt.block_on(async { Arc::new(RunController::new(Arc::clone(&rt_a)).unwrap()) });
    let ctrl_b = rt.block_on(async { Arc::new(RunController::new(Arc::clone(&rt_b)).unwrap()) });
    let wake: Arc<dyn UiWakeNotifier> = Arc::new(NoopWakeNotifier);
    let (bind_a, bind_b, sidebar) = {
        let _guard = rt.enter();
        (
            RunWorkbenchBinding::new(
                "ep-a",
                Arc::clone(&rt_a),
                ctrl_a,
                rt.handle().clone(),
                Arc::clone(&wake),
            ),
            RunWorkbenchBinding::new(
                "ep-b",
                Arc::clone(&rt_b),
                ctrl_b,
                rt.handle().clone(),
                Arc::clone(&wake),
            ),
            SidebarWorkbenchBinding::new(rt.handle().clone(), wake, Some(Arc::clone(&prefs))),
        )
    };
    sidebar.register_run_binding(Arc::clone(&bind_a));
    sidebar.register_run_binding(Arc::clone(&bind_b));
    sidebar.set_show_archived(true);

    let addr_a = SessionAddress {
        endpoint_id: "ep-a".to_owned(),
        session_id: "shared-id".to_owned(),
    };
    let addr_b = SessionAddress {
        endpoint_id: "ep-b".to_owned(),
        session_id: "shared-id".to_owned(),
    };

    sidebar.archive_session(&addr_a);
    wait_until("only ep-a shared-id archived", || {
        let rpc_done = ep_a
            .rpcs()
            .iter()
            .any(|(m, p)| m == "session.archive" && p["sessionId"] == "shared-id")
            && !bind_a.has_pending_archive_op("shared-id");
        let proj = sidebar.projection();
        let archived_a = proj
            .archived
            .as_ref()
            .is_some_and(|g| g.items.iter().any(|i| i.address == addr_a));
        let archived_b = proj
            .archived
            .as_ref()
            .is_some_and(|g| g.items.iter().any(|i| i.address == addr_b));
        let active_b = proj
            .groups
            .iter()
            .flat_map(|g| &g.items)
            .any(|i| i.address == addr_b);
        rpc_done && archived_a && !archived_b && active_b
    });
    assert!(
        ep_b.rpcs()
            .iter()
            .all(|(m, _)| m != "session.archive" && m != "session.unarchive")
    );

    sidebar.unarchive_session(&addr_a);
    wait_until("ep-a shared-id unarchived without touching ep-b", || {
        let rpc_done = ep_a
            .rpcs()
            .iter()
            .any(|(m, p)| m == "session.unarchive" && p["sessionId"] == "shared-id")
            && !bind_a.has_pending_archive_op("shared-id");
        let proj = sidebar.projection();
        let active_a = proj
            .groups
            .iter()
            .flat_map(|g| &g.items)
            .any(|i| i.address == addr_a);
        let active_b = proj
            .groups
            .iter()
            .flat_map(|g| &g.items)
            .any(|i| i.address == addr_b);
        let archived_empty = proj.archived.as_ref().is_none_or(|g| g.items.is_empty());
        rpc_done && active_a && active_b && archived_empty
    });
    assert_eq!(
        ep_a.rpcs()
            .iter()
            .filter(|(m, p)| m == "session.unarchive" && p["sessionId"] == "shared-id")
            .count(),
        1
    );
    assert!(
        ep_b.rpcs()
            .iter()
            .all(|(m, _)| m != "session.archive" && m != "session.unarchive")
    );

    rt.block_on(rt_a.stop()).unwrap();
    rt.block_on(rt_b.stop()).unwrap();
    // Hint persistence can finish after the binding publishes the restored row.
    // Join the fixture's workers before deleting their preferences directory.
    drop(rt);
    std::fs::remove_dir_all(&temp_dir).unwrap();
}

#[test]
fn archived_search_paginates_all_55_cursor_pages_handles_stale_cursor_and_fences_query_switch() {
    let temp_dir =
        std::env::temp_dir().join(format!("agentkit-paging-search-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_dir).unwrap();
    let prefs_path = temp_dir.join("thread-preferences.json");

    let endpoint = BlockerTestEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.supports_thread_search = true;
        guard.custom_items = Some(vec![
            json!({"sessionId": "active-b", "running": false, "blank": false, "updatedAt": 100, "projections": {"asOfSeq": 1, "values": {"title": "Active Workspace"}}}),
        ]);
        for i in 1..=55 {
            let sid = format!("arch-{i:02}");
            guard.archived_ids.push(sid.clone());
            guard
                .archived_titles
                .insert(sid, format!("PageProbe Session {i:02}"));
        }
        guard.archived_ids.push("other-01".to_owned());
        guard
            .archived_titles
            .insert("other-01".to_owned(), "SeparateQuery Entry".to_owned());
        guard.thread_search_stale_once = true;
    }

    let (rt, runtime, binding, wake) = setup_binding_with_wake(&endpoint);
    let prefs = Arc::new(ThreadPreferences::open(&prefs_path, "paging-scope").unwrap());
    let sidebar = {
        let _guard = rt.enter();
        SidebarWorkbenchBinding::new(
            rt.handle().clone(),
            Arc::new(NoopWakeNotifier),
            Some(Arc::clone(&prefs)),
        )
    };
    sidebar.register_run_binding(Arc::clone(&binding));
    binding.open_initial_session("active-b").unwrap();

    sidebar.set_show_archived(true);
    sidebar.set_search_query("PageProbe".to_owned());
    rt.block_on(wake.wait_condition_async(
        "all 55 paginated archived hits + stale cursor retry",
        || {
            let proj = sidebar.projection();
            let archived_count = proj.archived.as_ref().map_or(0, |g| {
                g.items
                    .iter()
                    .filter(|item| item.address.session_id.starts_with("arch-"))
                    .count()
            });
            let hints_count = prefs
                .harness_archived_hints("blocker-test")
                .into_iter()
                .filter(|h| h.session_id.starts_with("arch-"))
                .count();
            archived_count == 55 && hints_count == 55
        },
    ));

    let search_rpcs: Vec<Value> = endpoint
        .rpcs()
        .into_iter()
        .filter_map(|(m, p)| (m == "thread.search").then_some(p))
        .collect();
    assert!(
        search_rpcs
            .iter()
            .any(|p| p.get("after").and_then(Value::as_str) == Some("50")),
        "expected cursor follow-up page RPC: {search_rpcs:?}"
    );

    // Query switch during in-flight page 2 must fence and discard stale page 1 & page 2 results.
    let temp_dir_2 =
        std::env::temp_dir().join(format!("agentkit-paging-fence-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_dir_2).unwrap();
    let prefs_path_2 = temp_dir_2.join("thread-preferences.json");
    let endpoint_2 = BlockerTestEndpoint::new();
    let page2_gate = RenameGate::held(Ok(()));
    {
        let mut guard = endpoint_2.inner.lock().unwrap();
        guard.supports_thread_search = true;
        guard.custom_items = Some(vec![
            json!({"sessionId": "active-b", "running": false, "blank": false, "updatedAt": 100, "projections": {"asOfSeq": 1, "values": {"title": "Active Workspace"}}}),
        ]);
        for i in 1..=55 {
            let sid = format!("arch-{i:02}");
            guard.archived_ids.push(sid.clone());
            guard
                .archived_titles
                .insert(sid, format!("PageProbe Session {i:02}"));
        }
        guard.archived_ids.push("other-01".to_owned());
        guard
            .archived_titles
            .insert("other-01".to_owned(), "SeparateQuery Entry".to_owned());
        guard.thread_search_page2_gate = Some(Arc::clone(&page2_gate));
    }
    let (rt_2, runtime_2, binding_2, wake_2) = setup_binding_with_wake(&endpoint_2);
    let prefs_2 = Arc::new(ThreadPreferences::open(&prefs_path_2, "fence-scope").unwrap());
    let sidebar_2 = {
        let _guard = rt_2.enter();
        SidebarWorkbenchBinding::new(
            rt_2.handle().clone(),
            Arc::new(NoopWakeNotifier),
            Some(Arc::clone(&prefs_2)),
        )
    };
    sidebar_2.register_run_binding(Arc::clone(&binding_2));
    binding_2.open_initial_session("active-b").unwrap();

    sidebar_2.set_show_archived(true);
    let c_p2 = Box::pin(page2_gate.commit_done.notified());
    sidebar_2.set_search_query("PageProbe".to_owned());
    rt_2.block_on(async move {
        tokio::time::timeout(Duration::from_secs(5), c_p2)
            .await
            .expect("timed out waiting for PageProbe page 2 barrier");
    });

    // Switch query to SeparateQuery while PageProbe page 2 is still blocked.
    sidebar_2.set_search_query("SeparateQuery".to_owned());
    rt_2.block_on(
        wake_2.wait_condition_async("SeparateQuery settles independently", || {
            let proj = sidebar_2.projection();
            proj.archived
                .as_ref()
                .is_some_and(|g| g.items.iter().any(|i| i.address.session_id == "other-01"))
        }),
    );

    // Release delayed PageProbe page 2 and ensure NONE of its 55 stale items leak into records or hints.
    let r_p2 = Box::pin(page2_gate.receipt_returned.notified());
    page2_gate.receipt_release.notify_one();
    rt_2.block_on(async move {
        tokio::time::timeout(Duration::from_secs(5), r_p2)
            .await
            .expect("timed out releasing PageProbe page 2");
    });
    // Trigger a distinct new search so the stale task has completed its epoch/gen check and settled.
    sidebar_2.set_search_query("SeparateQuery Entry".to_owned());
    rt_2.block_on(wake_2.wait_condition_async(
        "no stale PageProbe items after release and follow-up search",
        || {
            let followup_ran = endpoint_2
                .rpcs()
                .iter()
                .any(|(m, p)| m == "thread.search" && p["query"] == "SeparateQuery Entry");
            let hints = prefs_2.harness_archived_hints("blocker-test");
            followup_ran
                && hints.iter().any(|h| h.session_id == "other-01")
                && hints.iter().all(|h| !h.session_id.starts_with("arch-"))
        },
    ));
    assert!(
        prefs_2
            .harness_archived_hints("blocker-test")
            .iter()
            .all(|h| !h.session_id.starts_with("arch-"))
    );

    rt.block_on(runtime.stop()).unwrap();
    rt_2.block_on(runtime_2.stop()).unwrap();
    std::fs::remove_dir_all(&temp_dir).unwrap();
    std::fs::remove_dir_all(&temp_dir_2).unwrap();
}

#[test]
fn untitled_archived_session_survives_cold_reopen_and_external_restore_prunes_it() {
    let temp_dir =
        std::env::temp_dir().join(format!("agentkit-untitled-reopen-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_dir).unwrap();
    let prefs_path = temp_dir.join("thread-preferences.json");

    let endpoint = BlockerTestEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.supports_thread_search = true;
        guard.custom_items = Some(vec![
            json!({"sessionId": "empty-a", "running": false, "blank": true, "updatedAt": 10}),
            json!({"sessionId": "active-b", "running": false, "blank": false, "updatedAt": 20, "projections": {"asOfSeq": 1, "values": {"title": "Active B"}}}),
        ]);
    }
    let addr_empty = SessionAddress {
        endpoint_id: "blocker-test".to_owned(),
        session_id: "empty-a".to_owned(),
    };

    // Lifetime 1: archive untitled empty-a while staying on active-b -> persisted hint has title: None.
    {
        let (rt, runtime, binding, wake) = setup_binding_with_wake(&endpoint);
        let prefs = Arc::new(ThreadPreferences::open(&prefs_path, "scope").unwrap());
        let sidebar = {
            let _guard = rt.enter();
            SidebarWorkbenchBinding::new(
                rt.handle().clone(),
                Arc::new(NoopWakeNotifier),
                Some(Arc::clone(&prefs)),
            )
        };
        sidebar.register_run_binding(Arc::clone(&binding));
        binding.open_initial_session("active-b").unwrap();
        sidebar.set_show_archived(true);
        sidebar.archive_session(&addr_empty);

        rt.block_on(
            wake.wait_condition_async("untitled empty-a archived & hint saved", || {
                let hints = prefs.harness_archived_hints("blocker-test");
                let proj = sidebar.projection();
                hints
                    .iter()
                    .any(|h| h.session_id == "empty-a" && h.title.is_none())
                    && proj.archived.as_ref().is_some_and(|g| {
                        g.items
                            .iter()
                            .any(|i| i.address == addr_empty && i.title == "New conversation")
                    })
            }),
        );
        rt.block_on(runtime.stop()).unwrap();
    }

    // Lifetime 2: cold reopen verifies untitled hint via non-empty catalogDigest & keeps it visible in Archived.
    {
        let (rt, runtime, binding, wake) = setup_binding_with_wake(&endpoint);
        let prefs = Arc::new(ThreadPreferences::open(&prefs_path, "scope").unwrap());
        let sidebar = {
            let _guard = rt.enter();
            SidebarWorkbenchBinding::new(
                rt.handle().clone(),
                Arc::new(NoopWakeNotifier),
                Some(Arc::clone(&prefs)),
            )
        };
        sidebar.register_run_binding(Arc::clone(&binding));
        binding.open_initial_session("active-b").unwrap();

        rt.block_on(wake.wait_condition_async(
            "untitled empty-a visible after cold reopen",
            || {
                let proj = sidebar.projection();
                proj.archived.as_ref().is_some_and(|g| {
                    g.items
                        .iter()
                        .any(|i| i.address == addr_empty && i.title == "New conversation")
                })
            },
        ));
        assert!(endpoint.journal_opens().iter().all(|(_, s)| s != "empty-a"));
        rt.block_on(runtime.stop()).unwrap();
    }

    // Lifetime 3: another client deleted/restored empty-a (removed from archived_ids -> empty catalogDigest) -> pruned on reopen!
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.archived_ids.retain(|id| id != "empty-a");
    }
    {
        let (rt, runtime, binding, wake) = setup_binding_with_wake(&endpoint);
        let prefs = Arc::new(ThreadPreferences::open(&prefs_path, "scope").unwrap());
        let sidebar = {
            let _guard = rt.enter();
            SidebarWorkbenchBinding::new(
                rt.handle().clone(),
                Arc::new(NoopWakeNotifier),
                Some(Arc::clone(&prefs)),
            )
        };
        sidebar.register_run_binding(Arc::clone(&binding));
        binding.open_initial_session("active-b").unwrap();

        rt.block_on(wake.wait_condition_async(
            "authoritatively absent empty-a hint pruned on reopen",
            || {
                prefs.harness_archived_hints("blocker-test").is_empty()
                    && sidebar
                        .projection()
                        .archived
                        .as_ref()
                        .is_none_or(|g| g.items.is_empty())
            },
        ));
        rt.block_on(runtime.stop()).unwrap();
    }

    std::fs::remove_dir_all(&temp_dir).unwrap();
}

#[test]
fn externally_renamed_and_rearchived_session_preserves_hint_via_catalog_digest_on_reopen() {
    let temp_dir =
        std::env::temp_dir().join(format!("agentkit-title-drift-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_dir).unwrap();
    let prefs_path = temp_dir.join("thread-preferences.json");

    let endpoint = BlockerTestEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.supports_thread_search = true;
        guard.custom_items = Some(vec![
            json!({"sessionId": "a", "running": false, "blank": false, "updatedAt": 10, "projections": {"asOfSeq": 1, "values": {"title": "Original Glacier"}}}),
            json!({"sessionId": "b", "running": false, "blank": false, "updatedAt": 20, "projections": {"asOfSeq": 1, "values": {"title": "Active B"}}}),
        ]);
    }
    let addr_a = SessionAddress {
        endpoint_id: "blocker-test".to_owned(),
        session_id: "a".to_owned(),
    };

    // Lifetime 1: App1 archives A ("Original Glacier").
    {
        let (rt, runtime, binding, wake) = setup_binding_with_wake(&endpoint);
        let prefs = Arc::new(ThreadPreferences::open(&prefs_path, "scope").unwrap());
        let sidebar = {
            let _guard = rt.enter();
            SidebarWorkbenchBinding::new(
                rt.handle().clone(),
                Arc::new(NoopWakeNotifier),
                Some(Arc::clone(&prefs)),
            )
        };
        sidebar.register_run_binding(Arc::clone(&binding));
        binding.open_initial_session("b").unwrap();
        sidebar.set_show_archived(true);
        sidebar.archive_session(&addr_a);
        rt.block_on(wake.wait_condition_async(
            "Original Glacier archived + hint persisted",
            || {
                prefs
                    .harness_archived_hints("blocker-test")
                    .iter()
                    .any(|h| h.session_id == "a" && h.title.as_deref() == Some("Original Glacier"))
            },
        ));
        rt.block_on(runtime.stop()).unwrap();
    }

    // External client restores A, renames it to "Replacement Juniper", and re-archives A on Kernel.
    {
        let mut guard = endpoint.inner.lock().unwrap();
        assert!(guard.archived_ids.iter().any(|id| id == "a"));
        guard
            .archived_titles
            .insert("a".to_owned(), "Replacement Juniper".to_owned());
    }

    // Lifetime 2: App1 reopens. Reconciling "Original Glacier" gets 0 results + non-empty catalogDigest ->
    // MUST preserve hint & Archived row under same SessionAddress!
    {
        let (rt, runtime, binding, wake) = setup_binding_with_wake(&endpoint);
        let prefs = Arc::new(ThreadPreferences::open(&prefs_path, "scope").unwrap());
        let sidebar = {
            let _guard = rt.enter();
            SidebarWorkbenchBinding::new(
                rt.handle().clone(),
                Arc::new(NoopWakeNotifier),
                Some(Arc::clone(&prefs)),
            )
        };
        sidebar.register_run_binding(Arc::clone(&binding));
        binding.open_initial_session("b").unwrap();

        rt.block_on(wake.wait_condition_async(
            "drifted archived A preserved in Archived via catalogDigest",
            || {
                let search_ran = endpoint
                    .rpcs()
                    .iter()
                    .any(|(m, p)| m == "thread.search" && p["sessionId"] == "a");
                let proj = sidebar.projection();
                search_ran
                    && proj
                        .archived
                        .as_ref()
                        .is_some_and(|g| g.items.iter().any(|i| i.address == addr_a))
                    && prefs
                        .harness_archived_hints("blocker-test")
                        .iter()
                        .any(|h| h.session_id == "a")
            },
        ));

        // Searching by new title refreshes A's title and unarchive restores A cleanly.
        sidebar.set_search_query("Replacement Juniper".to_owned());
        rt.block_on(
            wake.wait_condition_async("search refreshes A to Replacement Juniper", || {
                sidebar.projection().archived.as_ref().is_some_and(|g| {
                    g.items
                        .iter()
                        .any(|i| i.address == addr_a && i.title == "Replacement Juniper")
                })
            }),
        );
        sidebar.unarchive_session(&addr_a);
        rt.block_on(
            wake.wait_condition_async("drifted A unarchived to active inventory", || {
                sidebar
                    .projection()
                    .groups
                    .iter()
                    .flat_map(|g| &g.items)
                    .any(|i| i.address == addr_a && i.title == "Replacement Juniper")
            }),
        );
        rt.block_on(runtime.stop()).unwrap();
    }

    std::fs::remove_dir_all(&temp_dir).unwrap();
}

#[test]
fn archived_search_paginates_65_pages_3201_items_to_reached_end_with_stale_retry_and_query_fence() {
    let temp_dir =
        std::env::temp_dir().join(format!("agentkit-paging-3201-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_dir).unwrap();
    let prefs_path = temp_dir.join("thread-preferences.json");

    let endpoint = BlockerTestEndpoint::new();
    {
        let mut guard = endpoint.inner.lock().unwrap();
        guard.supports_thread_search = true;
        guard.custom_items = Some(vec![
            json!({"sessionId": "active-b", "running": false, "blank": false, "updatedAt": 100, "projections": {"asOfSeq": 1, "values": {"title": "Active Workspace"}}}),
        ]);
        for i in 1..=3201 {
            let sid = format!("arch-{i:04}");
            guard.archived_ids.push(sid.clone());
            guard
                .archived_titles
                .insert(sid, format!("CapProbe Session {i:04}"));
        }
        guard.archived_ids.push("other-01".to_owned());
        guard
            .archived_titles
            .insert("other-01".to_owned(), "SeparateQuery Entry".to_owned());
        guard.thread_search_stale_once = true;
    }

    let (rt, runtime, binding, wake) = setup_binding_with_wake(&endpoint);
    let prefs = Arc::new(ThreadPreferences::open(&prefs_path, "paging-3201-scope").unwrap());
    let sidebar = {
        let _guard = rt.enter();
        SidebarWorkbenchBinding::new(
            rt.handle().clone(),
            Arc::new(NoopWakeNotifier),
            Some(Arc::clone(&prefs)),
        )
    };
    sidebar.register_run_binding(Arc::clone(&binding));
    binding.open_initial_session("active-b").unwrap();

    sidebar.set_show_archived(true);
    sidebar.set_search_query("CapProbe".to_owned());
    rt.block_on(wake.wait_condition_async(
        "all 3201 paginated archived hits across 65 pages + stale cursor retry",
        || {
            let proj = sidebar.projection();
            let archived_count = proj.archived.as_ref().map_or(0, |g| {
                g.items
                    .iter()
                    .filter(|item| item.address.session_id.starts_with("arch-"))
                    .count()
            });
            let hints_count = prefs
                .harness_archived_hints("blocker-test")
                .into_iter()
                .filter(|h| h.session_id.starts_with("arch-"))
                .count();
            archived_count == 3201 && hints_count == 3201
        },
    ));

    let proj = sidebar.projection();
    let projected_ids: std::collections::BTreeSet<SessionAddress> = proj
        .archived
        .as_ref()
        .expect("archived group present")
        .items
        .iter()
        .map(|item| item.address.clone())
        .collect();
    let expected_ids: std::collections::BTreeSet<SessionAddress> = (1..=3201)
        .map(|i| SessionAddress {
            endpoint_id: "blocker-test".to_owned(),
            session_id: format!("arch-{i:04}"),
        })
        .collect();
    assert_eq!(projected_ids.len(), 3201);
    assert_eq!(projected_ids, expected_ids);
    assert!(projected_ids.contains(&SessionAddress {
        endpoint_id: "blocker-test".to_owned(),
        session_id: "arch-3201".to_owned(),
    }));

    let hint_ids: std::collections::BTreeSet<String> = prefs
        .harness_archived_hints("blocker-test")
        .into_iter()
        .map(|h| h.session_id)
        .collect();
    assert_eq!(hint_ids.len(), 3201);
    assert!(hint_ids.contains("arch-3201"));

    let search_rpcs: Vec<Value> = endpoint
        .rpcs()
        .into_iter()
        .filter_map(|(m, p)| (m == "thread.search" && p["query"] == "CapProbe").then_some(p))
        .collect();
    assert!(
        search_rpcs
            .iter()
            .any(|p| p.get("after").and_then(Value::as_str) == Some("3200")),
        "expected 65th page RPC after=3200, last few={:?}",
        &search_rpcs[search_rpcs.len().saturating_sub(4)..]
    );
    assert!(
        !search_rpcs
            .iter()
            .any(|p| p.get("after").and_then(Value::as_str) == Some("3201")),
        "fixed catalog must terminate cleanly once page 65 reaches reachedEnd==true"
    );

    // Query switch during in-flight 3,201-item pagination fences stale pages so old query never overwrites new query.
    let temp_dir_2 = std::env::temp_dir().join(format!(
        "agentkit-paging-3201-fence-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&temp_dir_2).unwrap();
    let prefs_path_2 = temp_dir_2.join("thread-preferences.json");
    let endpoint_2 = BlockerTestEndpoint::new();
    let page2_gate = RenameGate::held(Ok(()));
    {
        let mut guard = endpoint_2.inner.lock().unwrap();
        guard.supports_thread_search = true;
        guard.custom_items = Some(vec![
            json!({"sessionId": "active-b", "running": false, "blank": false, "updatedAt": 100, "projections": {"asOfSeq": 1, "values": {"title": "Active Workspace"}}}),
        ]);
        for i in 1..=3201 {
            let sid = format!("arch-{i:04}");
            guard.archived_ids.push(sid.clone());
            guard
                .archived_titles
                .insert(sid, format!("CapProbe Session {i:04}"));
        }
        guard.archived_ids.push("other-01".to_owned());
        guard
            .archived_titles
            .insert("other-01".to_owned(), "SeparateQuery Entry".to_owned());
        guard.thread_search_page2_gate = Some(Arc::clone(&page2_gate));
    }
    let (rt_2, runtime_2, binding_2, wake_2) = setup_binding_with_wake(&endpoint_2);
    let prefs_2 = Arc::new(ThreadPreferences::open(&prefs_path_2, "fence-3201-scope").unwrap());
    let sidebar_2 = {
        let _guard = rt_2.enter();
        SidebarWorkbenchBinding::new(
            rt_2.handle().clone(),
            Arc::new(NoopWakeNotifier),
            Some(Arc::clone(&prefs_2)),
        )
    };
    sidebar_2.register_run_binding(Arc::clone(&binding_2));
    binding_2.open_initial_session("active-b").unwrap();
    sidebar_2.set_show_archived(true);

    let c_p2 = Box::pin(page2_gate.commit_done.notified());
    sidebar_2.set_search_query("CapProbe".to_owned());
    rt_2.block_on(async move {
        tokio::time::timeout(Duration::from_secs(5), c_p2)
            .await
            .expect("timed out waiting for CapProbe page 2 barrier");
    });

    sidebar_2.set_search_query("SeparateQuery".to_owned());
    rt_2.block_on(wake_2.wait_condition_async(
        "SeparateQuery settles without CapProbe contamination",
        || {
            sidebar_2
                .projection()
                .archived
                .as_ref()
                .is_some_and(|g| g.items.iter().any(|i| i.address.session_id == "other-01"))
        },
    ));

    let r_p2 = Box::pin(page2_gate.receipt_returned.notified());
    page2_gate.receipt_release.notify_one();
    rt_2.block_on(async move {
        tokio::time::timeout(Duration::from_secs(5), r_p2)
            .await
            .expect("timed out releasing CapProbe page 2");
    });
    sidebar_2.set_search_query("SeparateQuery Entry".to_owned());
    rt_2.block_on(wake_2.wait_condition_async(
        "old 3201 query never overwrites new SeparateQuery records or hints",
        || {
            let followup_ran = endpoint_2
                .rpcs()
                .iter()
                .any(|(m, p)| m == "thread.search" && p["query"] == "SeparateQuery Entry");
            let hints = prefs_2.harness_archived_hints("blocker-test");
            followup_ran
                && hints.iter().any(|h| h.session_id == "other-01")
                && hints.iter().all(|h| !h.session_id.starts_with("arch-"))
        },
    ));

    // Cyclic server cursor must terminate cleanly instead of looping infinitely.
    let temp_dir_3 = std::env::temp_dir().join(format!(
        "agentkit-paging-cycle-guard-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&temp_dir_3).unwrap();
    let prefs_path_3 = temp_dir_3.join("thread-preferences.json");
    let endpoint_3 = BlockerTestEndpoint::new();
    {
        let mut guard = endpoint_3.inner.lock().unwrap();
        guard.supports_thread_search = true;
        guard.thread_search_cyclic_cursor = true;
        guard.custom_items = Some(vec![
            json!({"sessionId": "active-b", "running": false, "blank": false, "updatedAt": 100, "projections": {"asOfSeq": 1, "values": {"title": "Active Workspace"}}}),
        ]);
        for i in 1..=200 {
            let sid = format!("cyc-{i:03}");
            guard.archived_ids.push(sid.clone());
            guard
                .archived_titles
                .insert(sid, format!("CycleProbe Session {i:03}"));
        }
    }
    let (rt_3, runtime_3, binding_3, wake_3) = setup_binding_with_wake(&endpoint_3);
    let prefs_3 = Arc::new(ThreadPreferences::open(&prefs_path_3, "cycle-scope").unwrap());
    let sidebar_3 = {
        let _guard = rt_3.enter();
        SidebarWorkbenchBinding::new(
            rt_3.handle().clone(),
            Arc::new(NoopWakeNotifier),
            Some(Arc::clone(&prefs_3)),
        )
    };
    sidebar_3.register_run_binding(Arc::clone(&binding_3));
    binding_3.open_initial_session("active-b").unwrap();
    sidebar_3.set_show_archived(true);
    sidebar_3.set_search_query("CycleProbe".to_owned());
    rt_3.block_on(wake_3.wait_condition_async(
        "cyclic cursor guard commits unique visited pages and exits",
        || {
            let count = prefs_3
                .harness_archived_hints("blocker-test")
                .into_iter()
                .filter(|h| h.session_id.starts_with("cyc-"))
                .count();
            count == 150
        },
    ));
    let cycle_rpcs = endpoint_3
        .rpcs()
        .into_iter()
        .filter(|(m, p)| m == "thread.search" && p["query"] == "CycleProbe")
        .count();
    assert_eq!(
        cycle_rpcs, 3,
        "must stop once cursor 50 repeats rather than looping forever"
    );

    rt.block_on(runtime.stop()).unwrap();
    rt_2.block_on(runtime_2.stop()).unwrap();
    rt_3.block_on(runtime_3.stop()).unwrap();
    std::fs::remove_dir_all(&temp_dir).unwrap();
    std::fs::remove_dir_all(&temp_dir_2).unwrap();
    std::fs::remove_dir_all(&temp_dir_3).unwrap();
}
