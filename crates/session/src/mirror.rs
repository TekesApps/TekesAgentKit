use crate::{ConnectionState, MemoryProjectionStore, SessionProjection, VersionedValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use tekes_agent_contract::{
    Error, HistoryEntry, HostDescription, NativeConversationSnapshot, NativeMessageReadingIdentity,
    Result, require,
};

const MIRROR_FORMAT_VERSION: u32 = 1;
static TMP_NONCE: AtomicU64 = AtomicU64::new(1);

pub trait ProjectionMirror: Send + Sync {
    fn load(&self, endpoint_id: &str) -> Result<Option<MemoryProjectionStore>>;
    fn save(&self, store: &MemoryProjectionStore) -> Result<()>;
}

#[derive(Clone, Debug)]
pub struct FileProjectionMirror {
    root: PathBuf,
}

impl FileProjectionMirror {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn mirror_path(&self, endpoint_id: &str) -> PathBuf {
        let mut slug = String::new();
        for ch in endpoint_id.chars() {
            if ch.is_ascii_alphanumeric() {
                slug.push(ch.to_ascii_lowercase());
            } else if !slug.ends_with('-') {
                slug.push('-');
            }
            if slug.len() >= 32 {
                break;
            }
        }
        let slug = slug.trim_matches('-');
        let slug = if slug.is_empty() { "endpoint" } else { slug };
        let hash = fnv1a_64(endpoint_id.as_bytes());
        self.root.join(format!("{slug}-{hash:016x}.json"))
    }
}

impl ProjectionMirror for FileProjectionMirror {
    fn load(&self, endpoint_id: &str) -> Result<Option<MemoryProjectionStore>> {
        let path = self.mirror_path(endpoint_id);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(Error::Protocol(format!(
                    "read projection mirror {}: {err}",
                    path.display()
                )));
            }
        };
        let envelope: MirrorEnvelope = serde_json::from_slice(&bytes).map_err(|err| {
            Error::Protocol(format!("parse projection mirror {}: {err}", path.display()))
        })?;
        require(
            envelope.version == MIRROR_FORMAT_VERSION,
            "unsupported projection mirror version",
        )?;
        require(
            envelope.endpoint_id == endpoint_id,
            "projection mirror endpoint mismatch",
        )?;

        let mut store = MemoryProjectionStore::new(endpoint_id);
        store.connection = ConnectionState::Connecting;
        store.host = envelope.host;
        store.workspaces = envelope.workspaces;
        store.archived_session_ids = envelope.archived_session_ids;
        store.pinned_session_ids = envelope.pinned_session_ids;
        store.inventory_ready = false;
        store.workspace_ready = false;
        store.control_ready = false;
        store.actionables_ready = false;

        for (session_id, mirrored) in envelope.sessions {
            store
                .sessions
                .insert(session_id, mirrored.into_projection());
        }
        Ok(Some(store))
    }

    fn save(&self, store: &MemoryProjectionStore) -> Result<()> {
        ensure_private_dir(&self.root)?;
        let path = self.mirror_path(&store.endpoint_id);
        let envelope = MirrorEnvelope::from_store(store);
        let bytes = serde_json::to_vec(&envelope)?;
        write_atomic_private(&path, &bytes)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MirrorEnvelope {
    version: u32,
    endpoint_id: String,
    saved_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host: Option<HostDescription>,
    #[serde(default)]
    workspaces: Vec<Value>,
    #[serde(default)]
    archived_session_ids: Vec<String>,
    #[serde(default)]
    pinned_session_ids: Vec<String>,
    #[serde(default)]
    sessions: BTreeMap<String, MirroredSession>,
}

impl MirrorEnvelope {
    fn from_store(store: &MemoryProjectionStore) -> Self {
        let saved_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let sessions = store
            .sessions
            .iter()
            .map(|(id, session)| (id.clone(), MirroredSession::from_projection(session)))
            .collect();
        Self {
            version: MIRROR_FORMAT_VERSION,
            endpoint_id: store.endpoint_id.clone(),
            saved_at_ms,
            host: store.host.clone(),
            workspaces: store.workspaces.clone(),
            archived_session_ids: store.archived_session_ids.clone(),
            pinned_session_ids: store.pinned_session_ids.clone(),
            sessions,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MirroredSession {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    summary: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native_conversation: Option<NativeConversationSnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    native_reading_identities: Vec<NativeMessageReadingIdentity>,
    #[serde(default)]
    entries: BTreeMap<i64, HistoryEntry>,
    #[serde(default)]
    projections: BTreeMap<String, VersionedValue>,
    tail_sequence: i64,
    history_through_sequence: i64,
    history_base_sequence: i64,
    has_more_before: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    history_revision: Option<String>,
}

impl MirroredSession {
    fn from_projection(session: &SessionProjection) -> Self {
        let summary = session.summary.clone().map(|mut val| {
            if val.get("running").and_then(Value::as_bool) == Some(true)
                && let Some(obj) = val.as_object_mut()
            {
                obj.insert("running".into(), Value::Bool(false));
            }
            val
        });
        let native_conversation = session.native_conversation.clone().map(|mut conv| {
            conv.is_streaming = false;
            conv
        });
        Self {
            summary,
            native_conversation,
            native_reading_identities: session.native_reading_identities.clone(),
            entries: session.entries.clone(),
            projections: session.projections.clone(),
            tail_sequence: session.tail_sequence,
            history_through_sequence: session.history_through_sequence,
            history_base_sequence: session.history_base_sequence,
            has_more_before: session.has_more_before,
            history_revision: session.history_revision.clone(),
        }
    }

    fn into_projection(self) -> SessionProjection {
        let summary = self.summary.map(|mut val| {
            if val.get("running").and_then(Value::as_bool) == Some(true)
                && let Some(obj) = val.as_object_mut()
            {
                obj.insert("running".into(), Value::Bool(false));
            }
            val
        });
        let native_conversation = self.native_conversation.map(|mut conv| {
            conv.is_streaming = false;
            conv
        });
        SessionProjection {
            summary,
            native_conversation,
            native_reading_identities: self.native_reading_identities,
            native_events: VecDeque::new(),
            native_assistant: None,
            agent_error: None,
            entries: self.entries,
            previews: BTreeMap::new(),
            projections: self.projections,
            queue: Vec::new(),
            jobs: Vec::new(),
            tail_sequence: self.tail_sequence,
            history_through_sequence: self.history_through_sequence,
            history_base_sequence: self.history_base_sequence,
            has_more_before: self.has_more_before,
            history_revision: self.history_revision,
            journal_ready: false,
            run_open: false,
            journal_error: None,
        }
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn ensure_private_dir(path: &Path) -> Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .map_err(|err| Error::Protocol(format!("create mirror dir {}: {err}", path.display())))
}

fn write_atomic_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let nonce = TMP_NONCE.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("mirror.json");
    let tmp = path.with_file_name(format!("{file_name}.tmp.{}.{nonce}", std::process::id()));
    let mut opts = OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let write_res = (|| -> std::io::Result<()> {
        let mut file = opts.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(Error::Protocol(format!(
            "write projection mirror {}: {err}",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LivePreview, SessionRuntime};
    use async_trait::async_trait;
    use futures_util::stream;
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tekes_agent_contract::{
        EndpointCapabilities, EndpointConnector, FrameStream, HistoryPage, HistoryRequest,
        SessionEndpoint, SessionEvent, StreamTarget, unsupported,
    };

    fn entry(seq: i64, kind: &str, data: Value) -> HistoryEntry {
        HistoryEntry {
            event: SessionEvent {
                seq,
                time: (1000 + seq) as f64,
                kind: kind.into(),
                data,
                ignorable: None,
                metadata: BTreeMap::new(),
            },
            view: None,
            is_model_only: None,
        }
    }

    fn make_session(id: &str, entries: Vec<HistoryEntry>, running: bool) -> SessionProjection {
        let mut s = SessionProjection {
            summary: Some(json!({
                "id": id,
                "title": format!("Title {id}"),
                "status": "idle",
                "running": running,
                "cwd": "/tmp/proj",
                "updatedAt": 1234.0,
            })),
            run_open: running,
            ..Default::default()
        };
        if !entries.is_empty() {
            s.history_base_sequence = entries.first().map(|e| e.event.seq).unwrap_or(-1);
            s.tail_sequence = entries.last().map(|e| e.event.seq).unwrap_or(-1);
            s.history_through_sequence = s.tail_sequence;
            s.history_revision = Some(format!("rev-{id}"));
            s.journal_ready = true;
            for e in entries {
                s.entries.insert(e.event.seq, e);
            }
        }
        s.previews.insert(
            "draft".into(),
            LivePreview {
                text: "transient live delta".into(),
                ..Default::default()
            },
        );
        s.queue.push(json!({"id": "q1"}));
        s
    }

    #[test]
    fn mirror_save_and_load_preserves_cached_vs_uncached_and_strips_live_state() {
        let tmp = tempfile_dir("mirror-save-load");
        let mirror = FileProjectionMirror::new(&tmp);

        let mut store = MemoryProjectionStore::new("kernel-ep1");
        store.inventory_ready = true;
        store.connection = ConnectionState::Ready;
        store.sessions.insert(
            "synced-1".into(),
            make_session(
                "synced-1",
                vec![
                    entry(0, "turn/start", json!({"turn": 1})),
                    entry(
                        1,
                        "user/message",
                        json!({"text": "hello cached", "turn": 1}),
                    ),
                    entry(
                        2,
                        "assistant/message",
                        json!({"turn": 1, "message": {"id": "a1", "content": [{"type": "text", "text": "hi cached"}]}}),
                    ),
                    entry(3, "turn/end", json!({"turn": 1, "reason": "completed"})),
                ],
                true,
            ),
        );
        store.sessions.insert(
            "uncached-2".into(),
            make_session("uncached-2", Vec::new(), true),
        );
        mirror.save(&store).expect("save mirror");

        let hydrated = mirror
            .load("kernel-ep1")
            .expect("load ok")
            .expect("mirror exists");
        assert_eq!(hydrated.connection, ConnectionState::Connecting);
        assert!(!hydrated.inventory_ready);

        let s1 = hydrated.sessions.get("synced-1").expect("synced present");
        assert!(s1.has_cached_history());
        assert!(!s1.journal_ready);
        assert!(!s1.run_open);
        assert!(s1.previews.is_empty());
        assert!(s1.queue.is_empty());
        assert_eq!(s1.summary.as_ref().unwrap()["running"], json!(false));
        assert_eq!(s1.entries.len(), 4);

        let s2 = hydrated
            .sessions
            .get("uncached-2")
            .expect("uncached present");
        assert!(!s2.has_cached_history());
        assert!(!s2.journal_ready);
        assert_eq!(s2.summary.as_ref().unwrap()["running"], json!(false));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn mirror_isolates_identical_session_ids_across_endpoints_and_handles_corrupt_files() {
        let tmp = tempfile_dir("mirror-isolation");
        let mirror = FileProjectionMirror::new(&tmp);

        let mut store_a = MemoryProjectionStore::new("ep-alpha");
        store_a.sessions.insert(
            "shared-id".into(),
            make_session(
                "shared-id",
                vec![entry(0, "user/message", json!({"text": "alpha"}))],
                false,
            ),
        );
        mirror.save(&store_a).unwrap();

        let mut store_b = MemoryProjectionStore::new("ep-beta");
        store_b.sessions.insert(
            "shared-id".into(),
            make_session(
                "shared-id",
                vec![entry(0, "user/message", json!({"text": "beta"}))],
                false,
            ),
        );
        mirror.save(&store_b).unwrap();

        let loaded_a = mirror.load("ep-alpha").unwrap().unwrap();
        let loaded_b = mirror.load("ep-beta").unwrap().unwrap();
        assert_eq!(
            loaded_a.sessions["shared-id"].entries[&0].event.data["text"],
            json!("alpha")
        );
        assert_eq!(
            loaded_b.sessions["shared-id"].entries[&0].event.data["text"],
            json!("beta")
        );

        // Mismatched endpoint file content fails validation cleanly.
        let path_a = mirror.mirror_path("ep-alpha");
        let raw = fs::read(&path_a).unwrap();
        fs::write(mirror.mirror_path("ep-gamma"), &raw).unwrap();
        assert!(mirror.load("ep-gamma").is_err());

        // Corrupt JSON fails cleanly.
        fs::write(&path_a, b"{not valid json").unwrap();
        assert!(mirror.load("ep-alpha").is_err());

        let _ = fs::remove_dir_all(&tmp);
    }

    struct ToggleConnector {
        endpoint_id: String,
        online: Arc<Mutex<bool>>,
        entries: Arc<Mutex<Vec<HistoryEntry>>>,
    }

    #[async_trait]
    impl EndpointConnector for ToggleConnector {
        async fn connect(&self) -> Result<Arc<dyn SessionEndpoint>> {
            if !*self.online.lock().unwrap() {
                return Err(Error::Transport("endpoint offline".into()));
            }
            Ok(Arc::new(ToggleEndpoint {
                endpoint_id: self.endpoint_id.clone(),
                entries: self.entries.lock().unwrap().clone(),
            }))
        }
    }

    struct ToggleEndpoint {
        endpoint_id: String,
        entries: Vec<HistoryEntry>,
    }

    #[async_trait]
    impl SessionEndpoint for ToggleEndpoint {
        fn identity(&self) -> &str {
            &self.endpoint_id
        }
        fn host(&self) -> &HostDescription {
            static HOST: std::sync::OnceLock<HostDescription> = std::sync::OnceLock::new();
            HOST.get_or_init(|| {
                serde_json::from_value(json!({
                    "protocolVersion": 4,
                    "product": { "name": "test", "version": "1" },
                    "capabilities": [
                        "session-journal",
                        "actionable-sync",
                        "session-control-sync",
                        "session-inventory-sync"
                    ],
                    "cwd": "/tmp/proj",
                    "home": "/tmp/proj",
                    "attachedSessions": 0,
                    "canOpenPath": false
                }))
                .unwrap()
            })
        }
        fn capabilities(&self) -> EndpointCapabilities {
            EndpointCapabilities::default()
        }
        async fn follow(&self, target: StreamTarget) -> Result<FrameStream> {
            match target {
                StreamTarget::SessionInventory => Ok(Box::pin(stream::iter(vec![Ok(json!({
                    "type": "baseline",
                    "generation": "g1",
                    "snapshot": {
                        "items": [{
                            "sessionId": "s1",
                            "title": "Mirror Session",
                            "status": "idle",
                            "running": false,
                            "blank": false,
                            "updatedAt": 2000.0
                        }]
                    }
                }))]))
                .boxed_forever()),
                StreamTarget::SessionControl => Ok(Box::pin(stream::iter(vec![Ok(json!({
                    "type": "baseline",
                    "generation": "g1",
                    "snapshot": {"queues": [], "jobs": [], "projections": []}
                }))]))
                .boxed_forever()),
                StreamTarget::Actionables => Ok(Box::pin(stream::iter(vec![Ok(json!({
                    "type": "reset",
                    "generation": "g1"
                }))]))
                .boxed_forever()),
                StreamTarget::SessionJournal { address, .. } => {
                    let through = self.entries.last().map(|e| e.event.seq).unwrap_or(-1);
                    let frame = json!({
                        "type": "snapshot",
                        "snapshot": {
                            "generation": "j1",
                            "sessionId": address.session_id,
                            "throughSequence": through,
                            "windowLimit": 200,
                            "hasMoreBefore": false,
                            "historyRevision": "rev-s1",
                            "entries": self.entries,
                        }
                    });
                    Ok(Box::pin(stream::iter(vec![Ok(frame)])).boxed_forever())
                }
                _ => Err(unsupported("unsupported stream")),
            }
        }
        async fn history_page(&self, request: HistoryRequest) -> Result<HistoryPage> {
            Ok(HistoryPage {
                session_id: request.session_id,
                through_sequence: 0,
                entries: Vec::new(),
                has_more_before: false,
            })
        }
        async fn call(&self, _method: &str, _payload: Value, _rpc_id: &str) -> Result<Value> {
            Err(unsupported("unused"))
        }
        async fn respond(&self, _id: &str, _revision: i64, _outcome: Value) -> Result<()> {
            Err(unsupported("unused"))
        }
        async fn close(&self) {}
    }

    trait StreamExtForever {
        fn boxed_forever(self) -> FrameStream;
    }

    impl<S> StreamExtForever for S
    where
        S: futures_util::Stream<Item = Result<Value>> + Send + 'static,
    {
        fn boxed_forever(self) -> FrameStream {
            Box::pin(futures_util::stream::StreamExt::chain(
                self,
                futures_util::stream::pending(),
            ))
        }
    }

    #[tokio::test]
    async fn offline_mirror_boot_preserves_file_and_reconnect_catches_up_without_duplicates() {
        let tmp = tempfile_dir("mirror-reconnect");
        let mirror = Arc::new(FileProjectionMirror::new(&tmp));

        let initial_entries = vec![
            entry(0, "turn/start", json!({"turn": 1})),
            entry(1, "user/message", json!({"turn": 1, "text": "one"})),
            entry(
                2,
                "assistant/message",
                json!({"turn": 1, "message": {"id": "a1", "content": [{"type": "text", "text": "r1"}]}}),
            ),
            entry(3, "turn/end", json!({"turn": 1, "reason": "completed"})),
        ];
        let mut seed_store = MemoryProjectionStore::new("ep-mirror");
        seed_store.inventory_ready = true;
        seed_store.sessions.insert(
            "s1".into(),
            make_session("s1", initial_entries.clone(), false),
        );
        mirror.save(&seed_store).unwrap();

        let online = Arc::new(Mutex::new(false));
        let server_entries = Arc::new(Mutex::new({
            let mut v = initial_entries;
            v.push(entry(4, "turn/start", json!({"turn": 2})));
            v.push(entry(5, "user/message", json!({"turn": 2, "text": "two"})));
            v
        }));
        let connector = Arc::new(ToggleConnector {
            endpoint_id: "ep-mirror".into(),
            online: Arc::clone(&online),
            entries: Arc::clone(&server_entries),
        });

        let rt = Arc::new(SessionRuntime::spawn_with_mirror(
            "ep-mirror",
            connector,
            Some(mirror.clone()),
        ));
        let hydrated = rt.inspect(|s| {
            (
                s.connection.clone(),
                s.sessions.get("s1").map(|p| p.entries.len()),
            )
        });
        assert_eq!(hydrated.0, ConnectionState::Connecting);
        assert_eq!(hydrated.1, Some(4));

        // Flushing offline must NOT overwrite the valid saved mirror.
        rt.flush_mirror().unwrap();
        let disk_before = mirror.load("ep-mirror").unwrap().unwrap();
        assert_eq!(disk_before.sessions["s1"].entries.len(), 4);

        // Bring endpoint back online and reconnect + open session.
        *online.lock().unwrap() = true;
        rt.reconnect().await.expect("reconnect ready");
        let _lease = rt.acquire_history("s1").await.expect("acquire s1");
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut sub = rt.subscribe();
            loop {
                if rt.inspect(|s| {
                    s.sessions
                        .get("s1")
                        .is_some_and(|p| p.journal_ready && p.entries.len() == 6)
                }) {
                    break;
                }
                let _ = sub.changed().await;
            }
        })
        .await
        .expect("timed out waiting for catchup entries 0..=5");

        let seqs: Vec<i64> = rt.inspect(|s| s.sessions["s1"].entries.keys().copied().collect());
        assert_eq!(seqs, vec![0, 1, 2, 3, 4, 5]);

        rt.stop().await.unwrap();
        let disk_after = mirror.load("ep-mirror").unwrap().unwrap();
        assert_eq!(disk_after.sessions["s1"].entries.len(), 6);

        let _ = fs::remove_dir_all(&tmp);
    }

    fn tempfile_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tekes-agentkit-{prefix}-{}-{}",
            std::process::id(),
            TMP_NONCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }
}
