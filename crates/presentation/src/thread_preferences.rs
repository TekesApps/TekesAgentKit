//! AgentKit-owned durable client preferences, independent of Harness databases.
//! One service owns a file lock; hosts supply only a private path and identity scope.
use crate::{SidebarPreferenceChange, SidebarPreferencesSnapshot};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};
use tekes_agent_contract::*;
use tokio::sync::watch;

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PinIdentity {
    endpoint: String,
    session_id: String,
}
#[derive(Clone, Serialize, Deserialize)]
struct Scope {
    pins: BTreeSet<PinIdentity>,
    #[serde(default, rename = "applicationArchived")]
    application_archived: BTreeSet<PinIdentity>,
    #[serde(
        default = "initial_archive_revision",
        rename = "applicationArchiveRevision"
    )]
    application_archive_revision: u64,
    #[serde(default)]
    sidebar: SidebarPreferencesSnapshot,
    receipts: BTreeMap<String, ThreadActionRequest>,
}
fn initial_archive_revision() -> u64 {
    1
}
impl Default for Scope {
    fn default() -> Self {
        Self {
            pins: BTreeSet::new(),
            application_archived: BTreeSet::new(),
            application_archive_revision: 1,
            sidebar: Default::default(),
            receipts: BTreeMap::new(),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplicationArchiveSnapshot {
    pub revision: u64,
    pub session_ids: BTreeSet<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessArchivedHint {
    pub endpoint_id: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default)]
    pub updated_at_ms: i64,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchivedHintsDocument {
    version: u32,
    #[serde(default)]
    scopes: BTreeMap<String, Vec<HarnessArchivedHint>>,
}
#[derive(Clone, Default)]
struct ArchivedHintsState {
    doc: ArchivedHintsDocument,
    load_error: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Document {
    version: u32,
    scopes: BTreeMap<String, Scope>,
}
pub struct ThreadPreferences {
    path: PathBuf,
    archived_hints_path: PathBuf,
    scope: String,
    state: Mutex<Document>,
    archived_hints: Mutex<ArchivedHintsState>,
    changes: watch::Sender<u64>,
    _lock: File,
}
fn parse_archived_hints(bytes: &[u8]) -> std::result::Result<ArchivedHintsDocument, String> {
    let mut doc: ArchivedHintsDocument = serde_json::from_slice(bytes)
        .map_err(|err| format!("failed to parse archived hints sidecar: {err}"))?;
    if doc.version != 1 {
        return Err(format!(
            "unsupported archived hints version: {}",
            doc.version
        ));
    }
    for entries in doc.scopes.values_mut() {
        for entry in entries {
            if entry.endpoint_id.is_empty() || entry.session_id.is_empty() {
                return Err("invalid archived hint identity".to_string());
            }
            entry.title = non_empty_opt(entry.title.take());
            entry.cwd = non_empty_opt(entry.cwd.take());
            entry.folder = non_empty_opt(entry.folder.take());
        }
    }
    Ok(doc)
}
fn archived_hints_path_for(path: &Path) -> PathBuf {
    path.with_extension("archived-hints.json")
}
fn non_empty_opt(value: Option<String>) -> Option<String> {
    value.filter(|s| !s.trim().is_empty())
}
fn write_private_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp).map_err(io_error)?;
        file.write_all(bytes).map_err(io_error)?;
        file.sync_all().map_err(io_error)?;
        fs::rename(&temp, path).map_err(io_error)?;
        // Rename is the commit point. Keep memory aligned even if directory sync is unsupported.
        if let Ok(parent) = File::open(path.parent().expect("parent")) {
            let _ = parent.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}
fn io_error(error: std::io::Error) -> Error {
    Error::Transport(format!("thread preferences: {error}"))
}
impl ThreadPreferences {
    pub fn open(path: impl AsRef<Path>, scope: &str) -> Result<Self> {
        require(!scope.is_empty(), "thread preference scope is required")?;
        let path = path.as_ref().to_path_buf();
        require(
            path.is_absolute(),
            "thread preference path must be absolute",
        )?;
        let parent = path
            .parent()
            .ok_or_else(|| unsupported("preference directory"))?;
        fs::create_dir_all(parent).map_err(io_error)?;
        let lock_path = path.with_extension("lock");
        let mut options = OpenOptions::new();
        options.create(true).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let lock = options.open(lock_path).map_err(io_error)?;
        lock.try_lock().map_err(|e| {
            Error::Transport(format!("thread preference store already in use: {e}"))
        })?;
        let mut document: Document = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Document {
                version: 5,
                scopes: BTreeMap::new(),
            },
            Err(e) => return Err(io_error(e)),
        };
        require(
            matches!(document.version, 1..=5),
            "unsupported thread preference version",
        )?;
        for value in document.scopes.values() {
            require(
                value.sidebar.revision > 0,
                "invalid Sidebar preference revision",
            )?;
            value.sidebar.preferences.validate()?;
            require(
                value.application_archive_revision > 0,
                "invalid application archive revision",
            )?;
            for identity in value.pins.iter().chain(&value.application_archived) {
                require(
                    !identity.endpoint.is_empty() && !identity.session_id.is_empty(),
                    "invalid thread preference identity",
                )?;
            }
        }
        let migrate = document.version != 5;
        let had_application_archive = document.version == 5;
        document.version = 5;
        for scope in document.scopes.values_mut() {
            scope.receipts.retain(|_, r| {
                matches!(r.action_id.as_str(), "pin" | "unpin")
                    || had_application_archive
                        && matches!(r.action_id.as_str(), "archive" | "unarchive")
            });
        }
        let hints_path = archived_hints_path_for(&path);
        let archived_hints = match fs::read(&hints_path) {
            Ok(bytes) => match parse_archived_hints(&bytes) {
                Ok(doc) => ArchivedHintsState {
                    doc,
                    load_error: None,
                },
                Err(reason) => ArchivedHintsState {
                    doc: ArchivedHintsDocument {
                        version: 1,
                        scopes: BTreeMap::new(),
                    },
                    load_error: Some(format!("{}: {reason}", hints_path.display())),
                },
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => ArchivedHintsState {
                doc: ArchivedHintsDocument {
                    version: 1,
                    scopes: BTreeMap::new(),
                },
                load_error: None,
            },
            Err(e) => ArchivedHintsState {
                doc: ArchivedHintsDocument {
                    version: 1,
                    scopes: BTreeMap::new(),
                },
                load_error: Some(format!(
                    "{}: failed to read archived hints sidecar: {e}",
                    hints_path.display()
                )),
            },
        };
        let store = Self {
            path,
            archived_hints_path: hints_path,
            scope: scope.into(),
            state: Mutex::new(document),
            archived_hints: Mutex::new(archived_hints),
            changes: watch::channel(0).0,
            _lock: lock,
        };
        if migrate {
            store.commit(&store.state.lock().expect("preferences lock"))?;
        }
        Ok(store)
    }
    pub fn sidebar_preferences(&self) -> SidebarPreferencesSnapshot {
        self.state
            .lock()
            .expect("preferences lock")
            .scopes
            .get(&self.scope)
            .map(|scope| scope.sidebar.clone())
            .unwrap_or_default()
    }
    /// Compare the original durable revision under the same store lock. A stale
    /// callback (including ABA) never overwrites newer layout preferences.
    pub fn set_sidebar_preferences(&self, change: &SidebarPreferenceChange) -> Result<()> {
        let mut state = self.state.lock().expect("preferences lock");
        let current = state
            .scopes
            .get(&self.scope)
            .map(|scope| scope.sidebar.clone())
            .unwrap_or_default();
        require(
            change.expected == current,
            "stale Sidebar preference callback",
        )?;
        let normalized = change.value.reconcile_with_expected(&current.preferences)?;
        if normalized == current.preferences {
            return Ok(());
        }
        let revision = current
            .revision
            .checked_add(1)
            .ok_or_else(|| unsupported("Sidebar preference revision exhausted"))?;
        let mut next = state.clone();
        next.scopes.entry(self.scope.clone()).or_default().sidebar = SidebarPreferencesSnapshot {
            revision,
            preferences: normalized,
        };
        self.commit(&next)?;
        *state = next;
        self.changes
            .send_modify(|revision| *revision = revision.wrapping_add(1));
        Ok(())
    }
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
    pub fn pins(&self) -> Vec<ThreadActionNavigation> {
        self.state
            .lock()
            .expect("preferences lock")
            .scopes
            .get(&self.scope)
            .map(|s| {
                s.pins
                    .iter()
                    .map(|p| ThreadActionNavigation {
                        endpoint: p.endpoint.clone(),
                        session_id: p.session_id.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
    /// One atomic organization snapshot; no Harness title, history or execution data is stored.
    pub fn application_archive_snapshot(&self, endpoint: &str) -> ApplicationArchiveSnapshot {
        let state = self.state.lock().expect("preferences lock");
        let scope = state.scopes.get(&self.scope);
        ApplicationArchiveSnapshot {
            revision: scope.map(|s| s.application_archive_revision).unwrap_or(1),
            session_ids: scope
                .into_iter()
                .flat_map(|s| &s.application_archived)
                .filter(|identity| identity.endpoint == endpoint)
                .map(|identity| identity.session_id.clone())
                .collect(),
        }
    }
    pub fn application_archive_state(
        &self,
        endpoint: &str,
        session: &str,
    ) -> Option<ApplicationArchiveState> {
        Some(ApplicationArchiveState {
            archived: self
                .application_archive_snapshot(endpoint)
                .session_ids
                .contains(session),
        })
    }
    /// Reconcile an acknowledged local action before checking today's menu state.
    pub fn replay(
        &self,
        endpoint: &str,
        request: &ThreadActionRequest,
        rpc_id: &str,
    ) -> Result<bool> {
        let state = self.state.lock().expect("preferences lock");
        Self::replayed(state.scopes.get(&self.scope), endpoint, request, rpc_id)
    }
    fn replayed(
        scope: Option<&Scope>,
        endpoint: &str,
        request: &ThreadActionRequest,
        rpc_id: &str,
    ) -> Result<bool> {
        let key = serde_json::to_string(&(endpoint, rpc_id))?;
        if let Some(old) = scope.and_then(|s| s.receipts.get(&key)) {
            require(
                old == request,
                "thread action RPC identity reused with different payload",
            )?;
            return Ok(true);
        }
        Ok(false)
    }
    /// Lightweight lookup hints for Harness-archived sessions whose inventories
    /// omit archived items across restarts. Never trusted without endpoint verification
    /// Non-empty when opening the sibling `thread-preferences.archived-hints.json` failed
    /// (truncated JSON, unknown schema version, etc.). The valid v5 store stays usable and
    /// the original sidecar file is preserved untouched until repaired.
    pub fn archived_hints_diagnostic(&self) -> Option<String> {
        self.archived_hints
            .lock()
            .expect("archived hints lock")
            .load_error
            .clone()
    }
    /// Local identity hints (used solely to re-query authoritative Harness search on startup)
    /// when the endpoint supports `thread.search`. Stored in a sibling file so v5
    /// `thread-preferences.json` stays free of Harness metadata.
    pub fn harness_archived_hints(&self, endpoint_id: &str) -> Vec<HarnessArchivedHint> {
        self.archived_hints
            .lock()
            .expect("archived hints lock")
            .doc
            .scopes
            .get(&self.scope)
            .map(|entries| {
                entries
                    .iter()
                    .filter(|entry| entry.endpoint_id == endpoint_id)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
    fn normalize_archived_hint(mut hint: HarnessArchivedHint) -> Result<HarnessArchivedHint> {
        require(
            !hint.endpoint_id.is_empty() && !hint.session_id.is_empty(),
            "archived hint identity is required",
        )?;
        hint.title = non_empty_opt(hint.title);
        hint.cwd = non_empty_opt(hint.cwd);
        hint.folder = non_empty_opt(hint.folder);
        Ok(hint)
    }
    pub fn record_harness_archived_hint(&self, hint: HarnessArchivedHint) -> Result<()> {
        self.record_harness_archived_hints(vec![hint])
    }
    pub fn record_harness_archived_hints(&self, hints: Vec<HarnessArchivedHint>) -> Result<()> {
        if hints.is_empty() {
            return Ok(());
        }
        let raw: Vec<HarnessArchivedHint> = hints
            .into_iter()
            .map(Self::normalize_archived_hint)
            .collect::<Result<_>>()?;
        let mut deduped: Vec<HarnessArchivedHint> = Vec::with_capacity(raw.len());
        let mut dedup_idx: HashMap<(String, String), usize> = HashMap::with_capacity(raw.len());
        for hint in raw {
            let key = (hint.endpoint_id.clone(), hint.session_id.clone());
            if let Some(&pos) = dedup_idx.get(&key) {
                deduped[pos] = hint;
            } else {
                dedup_idx.insert(key, deduped.len());
                deduped.push(hint);
            }
        }
        let mut guard = self.archived_hints.lock().expect("archived hints lock");
        if let Some(reason) = &guard.load_error {
            return Err(Error::Protocol(format!(
                "archived hints sidecar preserved unmodified after load error: {reason}"
            )));
        }
        let existing_by_key: HashMap<(&str, &str), &HarnessArchivedHint> = guard
            .doc
            .scopes
            .get(&self.scope)
            .map(|entries| {
                entries
                    .iter()
                    .map(|e| ((e.endpoint_id.as_str(), e.session_id.as_str()), e))
                    .collect()
            })
            .unwrap_or_default();
        let all_unchanged = !existing_by_key.is_empty()
            && deduped.iter().all(|hint| {
                existing_by_key
                    .get(&(hint.endpoint_id.as_str(), hint.session_id.as_str()))
                    .copied()
                    == Some(hint)
            });
        if all_unchanged {
            return Ok(());
        }
        let mut next = guard.doc.clone();
        next.version = 1;
        let entries = next.scopes.entry(self.scope.clone()).or_default();
        let mut entry_positions: HashMap<(String, String), usize> = entries
            .iter()
            .enumerate()
            .map(|(i, e)| ((e.endpoint_id.clone(), e.session_id.clone()), i))
            .collect();
        for hint in deduped {
            let key = (hint.endpoint_id.clone(), hint.session_id.clone());
            if let Some(&pos) = entry_positions.get(&key) {
                entries[pos] = hint;
            } else {
                entry_positions.insert(key, entries.len());
                entries.push(hint);
            }
        }
        write_private_bytes_atomic(&self.archived_hints_path, &serde_json::to_vec(&next)?)?;
        guard.doc = next;
        Ok(())
    }
    pub fn remove_harness_archived_hint(&self, endpoint_id: &str, session_id: &str) -> Result<()> {
        let mut guard = self.archived_hints.lock().expect("archived hints lock");
        if let Some(reason) = &guard.load_error {
            return Err(Error::Protocol(format!(
                "archived hints sidecar preserved unmodified after load error: {reason}"
            )));
        }
        let has_entry = guard.doc.scopes.get(&self.scope).is_some_and(|entries| {
            entries
                .iter()
                .any(|e| e.endpoint_id == endpoint_id && e.session_id == session_id)
        });
        if !has_entry {
            return Ok(());
        }
        let mut next = guard.doc.clone();
        next.version = 1;
        if let Some(entries) = next.scopes.get_mut(&self.scope) {
            entries.retain(|e| !(e.endpoint_id == endpoint_id && e.session_id == session_id));
            if entries.is_empty() {
                next.scopes.remove(&self.scope);
            }
        }
        write_private_bytes_atomic(&self.archived_hints_path, &serde_json::to_vec(&next)?)?;
        guard.doc = next;
        Ok(())
    }
    fn commit(&self, document: &Document) -> Result<()> {
        write_private_bytes_atomic(&self.path, &serde_json::to_vec(document)?)
    }
}
#[async_trait]
impl ThreadActionHost for ThreadPreferences {
    fn methods(&self) -> BTreeSet<String> {
        BTreeSet::from(["thread.setPinned".into(), "thread.setArchived".into()])
    }
    fn pin_state(&self, endpoint: &str, session: &str) -> Option<ThreadPinState> {
        let pins = self.pins();
        let index = pins
            .iter()
            .position(|p| p.endpoint == endpoint && p.session_id == session);
        Some(ThreadPinState {
            pinned: index.is_some(),
        })
    }
    async fn perform(
        &self,
        endpoint: &str,
        request: &ThreadActionRequest,
        rpc_id: &str,
    ) -> Result<ThreadActionOutcome> {
        require(!rpc_id.is_empty(), "thread action RPC identity required")?;
        let mut state = self.state.lock().expect("preferences lock");
        if Self::replayed(state.scopes.get(&self.scope), endpoint, request, rpc_id)? {
            return Ok(ThreadActionOutcome::default());
        }
        require(
            !endpoint.is_empty() && !request.session_id.is_empty(),
            "local thread identity is required",
        )?;
        let mut next = state.clone();
        let scope = next.scopes.entry(self.scope.clone()).or_default();
        let identity = PinIdentity {
            endpoint: endpoint.into(),
            session_id: request.session_id.clone(),
        };
        match request.action_id.as_str() {
            "pin" => {
                scope.pins.insert(identity);
            }
            "unpin" => {
                scope.pins.remove(&identity);
            }
            "archive" | "unarchive" => {
                let changed = if request.action_id == "archive" {
                    scope.application_archived.insert(identity)
                } else {
                    scope.application_archived.remove(&identity)
                };
                if changed {
                    scope.application_archive_revision = scope
                        .application_archive_revision
                        .checked_add(1)
                        .ok_or_else(|| {
                            Error::Protocol("application archive revision exhausted".into())
                        })?;
                }
            }
            _ => return Err(unsupported("unknown local thread action")),
        }
        scope
            .receipts
            .insert(serde_json::to_string(&(endpoint, rpc_id))?, request.clone());
        self.commit(&next)?;
        *state = next;
        self.changes
            .send_modify(|revision| *revision = revision.wrapping_add(1));
        Ok(ThreadActionOutcome::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SidebarGroupBy;
    fn path() -> PathBuf {
        std::env::temp_dir()
            .join(format!("agentkit-pin-test-{}", uuid::Uuid::new_v4()))
            .join("preferences.json")
    }
    fn request(session: &str, action: &str) -> ThreadActionRequest {
        ThreadActionRequest {
            session_id: session.into(),
            action_id: action.into(),
            title: None,
        }
    }
    #[tokio::test]
    async fn durable_relations_scopes_identity_replay_and_notifications() {
        let path = path();
        {
            let store = ThreadPreferences::open(&path, "alice/workspace").unwrap();
            assert!(ThreadPreferences::open(&path, "other").is_err());
            let mut changes = store.subscribe();
            store
                .perform("kernel", &request("same", "pin"), "1")
                .await
                .unwrap();
            changes.changed().await.unwrap();
            store
                .perform("pi", &request("same", "pin"), "2")
                .await
                .unwrap();
            store
                .perform("pi", &request("same", "pin"), "2")
                .await
                .unwrap();
            assert!(store.pin_state("pi", "same").unwrap().pinned);
            assert!(
                store
                    .perform("pi", &request("same", "movePinUp"), "3")
                    .await
                    .is_err()
            );
            assert!(
                store
                    .perform("pi", &request("different", "pin"), "2")
                    .await
                    .is_err()
            );
        }
        {
            let store = ThreadPreferences::open(&path, "alice/workspace").unwrap();
            assert_eq!(
                store
                    .pins()
                    .iter()
                    .map(|p| p.endpoint.as_str())
                    .collect::<Vec<_>>(),
                ["kernel", "pi"]
            );
            assert!(store.replay("pi", &request("same", "pin"), "2").unwrap());
            store
                .perform("kernel", &request("same", "unpin"), "4")
                .await
                .unwrap();
        }
        {
            let store = ThreadPreferences::open(&path, "bob/workspace").unwrap();
            assert!(store.pins().is_empty());
            store
                .perform("dsh", &request("new", "pin"), "1")
                .await
                .unwrap();
        }
        {
            let store = ThreadPreferences::open(&path, "alice/workspace").unwrap();
            assert_eq!(store.pins().len(), 1);
            assert_eq!(store.pins()[0].endpoint, "pi");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
        }
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn legacy_order_migrates_to_relations_without_losing_pins() {
        let path = path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, br#"{"version":1,"scopes":{"s":{"pins":[{"endpoint":"z","sessionId":"same"},{"endpoint":"a","sessionId":"same"}],"receipts":{"old":{"sessionId":"same","actionId":"movePinUp"}}}}}"#).unwrap();
        let store = ThreadPreferences::open(&path, "s").unwrap();
        assert!(store.pin_state("z", "same").unwrap().pinned);
        assert!(store.pin_state("a", "same").unwrap().pinned);
        let value: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["version"], 5);
        assert_eq!(value["scopes"]["s"]["receipts"], serde_json::json!({}));
        assert!(
            value["scopes"]["s"]["pins"]
                .as_array()
                .unwrap()
                .iter()
                .all(|p| p.get("order").is_none())
        );
        drop(store);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[tokio::test]
    async fn write_failure_does_not_publish_memory_or_receipt_and_corruption_is_not_reset() {
        let path = path();
        let store = ThreadPreferences::open(&path, "scope").unwrap();
        fs::create_dir(&path).unwrap(); // force rename to fail
        assert!(store.perform("k", &request("s", "pin"), "1").await.is_err());
        assert!(store.pins().is_empty());
        assert!(!store.replay("k", &request("s", "pin"), "1").unwrap());
        let archive_before = store.application_archive_snapshot("k");
        assert!(
            store
                .perform("k", &request("s", "archive"), "archive-failed")
                .await
                .is_err()
        );
        assert!(
            store
                .application_archive_snapshot("k")
                .session_ids
                .is_empty()
        );
        assert_eq!(
            store.application_archive_snapshot("k").revision,
            archive_before.revision
        );
        assert!(
            !store
                .replay("k", &request("s", "archive"), "archive-failed")
                .unwrap()
        );
        fs::remove_dir(&path).unwrap();
        drop(store);
        fs::write(&path, b"broken").unwrap();
        assert!(ThreadPreferences::open(&path, "scope").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"broken");
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn sidebar_preferences_migrate_persist_and_reject_stale_aba_without_changing_pin_membership() {
        use crate::SidebarSort;
        let path = path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, br#"{"version":2,"scopes":{"s":{"pins":[{"endpoint":"pi","sessionId":"a"}],"receipts":{}}}}"#).unwrap();
        let last;
        {
            let store = ThreadPreferences::open(&path, "s").unwrap();
            let original = store.sidebar_preferences();
            let mut value = original.preferences.clone();
            value.sort = SidebarSort::TitleDescending;
            value.pin_order = vec![SessionAddress {
                endpoint_id: "pi".into(),
                session_id: "a".into(),
            }];
            value.pinned_expanded = false;
            store
                .set_sidebar_preferences(&SidebarPreferenceChange {
                    expected: original.clone(),
                    value,
                })
                .unwrap();
            let changed = store.sidebar_preferences();
            assert_eq!(changed.revision, original.revision + 1);
            store
                .set_sidebar_preferences(&SidebarPreferenceChange {
                    expected: changed,
                    value: original.preferences.clone(),
                })
                .unwrap();
            assert!(
                store
                    .set_sidebar_preferences(&SidebarPreferenceChange {
                        expected: original,
                        value: crate::SidebarPreferences {
                            pinned_expanded: false,
                            ..Default::default()
                        }
                    })
                    .is_err()
            );
            assert_eq!(store.pins().len(), 1);
            let expected = store.sidebar_preferences();
            let folder_key = crate::SidebarFolderKey {
                endpoint_id: "pi".into(),
                identity: crate::SidebarFolderIdentity::Id("original-folder".into()),
            };
            let mut value = crate::SidebarPreferences {
                sort: SidebarSort::TitleDescending,
                pin_order: vec![SessionAddress {
                    endpoint_id: "pi".into(),
                    session_id: "a".into(),
                }],
                pinned_expanded: false,
                ..Default::default()
            };
            value.set_group_by(crate::SidebarGroupBy::Folder);
            value.set_group_collapsed(crate::SidebarGroupKey::Folder(folder_key), true);
            store
                .set_sidebar_preferences(&SidebarPreferenceChange { expected, value })
                .unwrap();
            last = store.sidebar_preferences();
        }
        {
            let store = ThreadPreferences::open(&path, "s").unwrap();
            assert_eq!(store.sidebar_preferences(), last);
            assert_eq!(store.pins().len(), 1);
        }
        {
            let store = ThreadPreferences::open(&path, "other-account").unwrap();
            assert_eq!(
                store.sidebar_preferences(),
                SidebarPreferencesSnapshot::default()
            );
            assert!(store.pins().is_empty());
        }
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn format_three_migration_keeps_existing_sort_order_and_defaults_folder_state() {
        let path = path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, br#"{"version":3,"scopes":{"s":{"pins":[],"receipts":{},"sidebar":{"revision":7,"preferences":{"sort":"titleAscending","pinOrder":[],"pinnedExpanded":false}}}}}"#).unwrap();
        let store = ThreadPreferences::open(&path, "s").unwrap();
        let value = store.sidebar_preferences();
        assert_eq!(value.revision, 7);
        assert_eq!(value.preferences.sort, crate::SidebarSort::TitleAscending);
        assert!(!value.preferences.pinned_expanded);
        assert_eq!(value.preferences.group_by, crate::SidebarGroupBy::None);
        assert!(!value.preferences.group_by_folder);
        assert!(value.preferences.collapsed_folders.is_empty());
        assert!(value.preferences.collapsed_groups.is_empty());
        let document: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(document["version"], 5);
        drop(store);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn format_five_additive_fields_preserve_existing_v5_and_reopen_in_legacy_v5() {
        use crate::{SidebarGroupBy, SidebarGroupKey, SidebarTimeBucket};
        let path = path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original_v5 = br#"{"version":5,"scopes":{"s":{"pins":[{"endpoint":"kernel","sessionId":"keep-pin"}],"applicationArchived":[{"endpoint":"pi","sessionId":"keep-arch"}],"applicationArchiveRevision":2,"receipts":{},"sidebar":{"revision":3,"preferences":{"groupByFolder":true,"collapsedFolders":[{"endpointId":"pi","identity":{"kind":"path","value":"/work"}}],"sort":"recentActivity","pinOrder":[{"endpoint_id":"kernel","session_id":"keep-pin"}],"pinnedExpanded":true}}}}}"#;
        fs::write(&path, original_v5).unwrap();
        {
            let store = ThreadPreferences::open(&path, "s").unwrap();
            let snap = store.sidebar_preferences();
            assert_eq!(snap.preferences.group_by, SidebarGroupBy::Folder);
            assert!(snap.preferences.group_by_folder);
            assert!(store.pin_state("kernel", "keep-pin").unwrap().pinned);
            assert!(
                store
                    .application_archive_state("pi", "keep-arch")
                    .unwrap()
                    .archived
            );
            let folder_key = crate::SidebarFolderKey {
                endpoint_id: "pi".into(),
                identity: crate::SidebarFolderIdentity::Path("/work".into()),
            };
            assert!(
                snap.preferences
                    .is_group_collapsed(&SidebarGroupKey::Folder(folder_key.clone()))
            );
            // Unchanged v5 stays untouched on open.
            assert_eq!(fs::read(&path).unwrap(), original_v5);

            // Persist additive v5 groupBy / collapsedGroups / showArchived without bumping version.
            let mut next = snap.preferences.clone();
            next.set_group_by(SidebarGroupBy::Time);
            next.set_group_collapsed(SidebarGroupKey::Time(SidebarTimeBucket::Yesterday), true);
            next.show_archived = true;
            store
                .set_sidebar_preferences(&SidebarPreferenceChange {
                    expected: snap,
                    value: next,
                })
                .unwrap();
            // Simultaneous contradictory group_by vs group_by_folder mutation is rejected.
            let snap_time = store.sidebar_preferences();
            let mut conflicting = snap_time.preferences.clone();
            conflicting.group_by = SidebarGroupBy::Activity;
            conflicting.group_by_folder = true;
            assert!(
                store
                    .set_sidebar_preferences(&SidebarPreferenceChange {
                        expected: snap_time.clone(),
                        value: conflicting,
                    })
                    .is_err()
            );
            assert_eq!(store.sidebar_preferences(), snap_time);
        }
        {
            let document: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(document["version"], 5);
            let reopened = ThreadPreferences::open(&path, "s").unwrap();
            let snap = reopened.sidebar_preferences();
            assert_eq!(snap.preferences.group_by, SidebarGroupBy::Time);
            assert!(!snap.preferences.group_by_folder);
            assert!(snap.preferences.show_archived);
            assert!(
                snap.preferences
                    .is_group_collapsed(&SidebarGroupKey::Time(SidebarTimeBucket::Yesterday))
            );
            assert_eq!(snap.preferences.collapsed_folders.len(), 1);
            assert!(reopened.pin_state("kernel", "keep-pin").unwrap().pinned);
            assert!(
                reopened
                    .application_archive_state("pi", "keep-arch")
                    .unwrap()
                    .archived
            );
        }
        // Simulate legacy v5 consumer stripping unknown SidebarPreferences fields.
        let mut legacy_doc: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let prefs_obj = legacy_doc["scopes"]["s"]["sidebar"]["preferences"]
            .as_object_mut()
            .unwrap();
        prefs_obj.remove("groupBy");
        prefs_obj.remove("collapsedGroups");
        prefs_obj.remove("showArchived");
        fs::write(&path, serde_json::to_vec(&legacy_doc).unwrap()).unwrap();
        {
            let store = ThreadPreferences::open(&path, "s").unwrap();
            let snap = store.sidebar_preferences();
            // Graceful fallback when non-folder groupBy was stripped: flat None, legacy fields kept.
            assert_eq!(snap.preferences.group_by, SidebarGroupBy::None);
            assert!(!snap.preferences.group_by_folder);
            assert_eq!(snap.preferences.collapsed_folders.len(), 1);
            assert!(store.pin_state("kernel", "keep-pin").unwrap().pinned);
            assert!(
                store
                    .application_archive_state("pi", "keep-arch")
                    .unwrap()
                    .archived
            );
        }
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn sidebar_write_failure_and_duplicate_order_do_not_publish_preferences() {
        let path = path();
        let store = ThreadPreferences::open(&path, "s").unwrap();
        let original = store.sidebar_preferences();
        let changes = store.subscribe();
        let mut value = original.preferences.clone();
        value.pinned_expanded = false;
        fs::create_dir(&path).unwrap();
        assert!(
            store
                .set_sidebar_preferences(&SidebarPreferenceChange {
                    expected: original.clone(),
                    value
                })
                .is_err()
        );
        assert_eq!(store.sidebar_preferences(), original);
        assert!(!changes.has_changed().unwrap());
        fs::remove_dir(&path).unwrap();
        let mut invalid = original.preferences.clone();
        let id = SessionAddress {
            endpoint_id: "p".into(),
            session_id: "a".into(),
        };
        invalid.pin_order = vec![id.clone(), id];
        assert!(
            store
                .set_sidebar_preferences(&SidebarPreferenceChange {
                    expected: original.clone(),
                    value: invalid
                })
                .is_err()
        );
        assert_eq!(store.sidebar_preferences(), original);
        drop(store);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[tokio::test]
    async fn application_archive_is_durable_scoped_and_replay_does_not_undo_later_restore() {
        let path = path();
        {
            let store = ThreadPreferences::open(&path, "account/project").unwrap();
            let mut changes = store.subscribe();
            let initial = store.application_archive_snapshot("native");
            assert!(initial.session_ids.is_empty());
            assert!(
                !store
                    .perform("native", &request("same", "archive"), "archive-1")
                    .await
                    .unwrap()
                    .clear_selection
            );
            changes.changed().await.unwrap();
            assert!(
                store
                    .application_archive_snapshot("native")
                    .session_ids
                    .contains("same")
            );
            assert!(
                !store
                    .application_archive_snapshot("pi")
                    .session_ids
                    .contains("same")
            );
            assert_eq!(
                store.application_archive_snapshot("native").revision,
                initial.revision + 1
            );
            store
                .perform("pi", &request("same", "archive"), "archive-1")
                .await
                .unwrap();
            store
                .perform("native", &request("same", "unarchive"), "restore-1")
                .await
                .unwrap();
            let restored = store.application_archive_snapshot("native");
            store
                .perform("native", &request("same", "archive"), "archive-1")
                .await
                .unwrap();
            assert!(
                !store
                    .application_archive_state("native", "same")
                    .unwrap()
                    .archived,
                "replay is not a new archive after restore"
            );
            assert_eq!(
                store.application_archive_snapshot("native").revision,
                restored.revision
            );
            assert!(
                store
                    .perform("native", &request("other", "archive"), "archive-1")
                    .await
                    .is_err()
            );
        }
        {
            let reopened = ThreadPreferences::open(&path, "account/project").unwrap();
            assert!(
                reopened
                    .application_archive_state("pi", "same")
                    .unwrap()
                    .archived
            );
            assert!(
                !reopened
                    .application_archive_state("native", "same")
                    .unwrap()
                    .archived
            );
            assert!(
                reopened
                    .replay("pi", &request("same", "archive"), "archive-1")
                    .unwrap()
            );
            let document: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(document["version"], 5);
            assert!(document["scopes"]["account/project"].get("title").is_none());
        }
        {
            let other = ThreadPreferences::open(&path, "other-account/project").unwrap();
            assert!(
                other
                    .application_archive_snapshot("pi")
                    .session_ids
                    .is_empty()
            );
        }
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn version_four_preferences_migrate_with_empty_application_archive() {
        let path = path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path,br#"{"version":4,"scopes":{"s":{"pins":[{"endpoint":"native","sessionId":"keep"}],"receipts":{}}}}"#).unwrap();
        let store = ThreadPreferences::open(&path, "s").unwrap();
        assert!(store.pin_state("native", "keep").unwrap().pinned);
        assert!(
            store
                .application_archive_snapshot("native")
                .session_ids
                .is_empty()
        );
        drop(store);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn direct_set_sidebar_preferences_keeps_v5_collapsed_folders_and_groups_synchronized() {
        use crate::{SidebarFolderIdentity, SidebarFolderKey, SidebarGroupKey};
        let path = path();
        let folder = SidebarFolderKey {
            endpoint_id: "kernel".into(),
            identity: SidebarFolderIdentity::Path("/repo/alpha".into()),
        };
        let group = SidebarGroupKey::Folder(folder.clone());
        {
            let store = ThreadPreferences::open(&path, "s").unwrap();
            // 1. Direct caller mutates only collapsed_groups to collapse folder.
            let expected = store.sidebar_preferences();
            let mut next = expected.preferences.clone();
            next.collapsed_groups.push(group.clone());
            store
                .set_sidebar_preferences(&SidebarPreferenceChange {
                    expected,
                    value: next,
                })
                .unwrap();

            let snap = store.sidebar_preferences();
            assert_eq!(snap.preferences.collapsed_folders, vec![folder.clone()]);
            assert_eq!(snap.preferences.collapsed_groups, vec![group.clone()]);
            let doc: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(doc["version"], 5);
            let serialized_prefs = &doc["scopes"]["s"]["sidebar"]["preferences"];
            assert_eq!(
                serialized_prefs["collapsedFolders"]
                    .as_array()
                    .unwrap()
                    .len(),
                1
            );
            assert_eq!(
                serialized_prefs["collapsedGroups"]
                    .as_array()
                    .unwrap()
                    .len(),
                1
            );

            // 2. Direct caller mutates only collapsed_groups to expand folder (collapsed_folders stays stale).
            let mut expanded = snap.preferences.clone();
            expanded.collapsed_groups.retain(|g| g != &group);
            store
                .set_sidebar_preferences(&SidebarPreferenceChange {
                    expected: snap.clone(),
                    value: expanded,
                })
                .unwrap();

            let snap2 = store.sidebar_preferences();
            assert!(snap2.preferences.collapsed_folders.is_empty());
            assert!(snap2.preferences.collapsed_groups.is_empty());
            let doc2: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            let serialized_prefs2 = &doc2["scopes"]["s"]["sidebar"]["preferences"];
            assert_eq!(serialized_prefs2["collapsedFolders"], serde_json::json!([]));
            assert_eq!(serialized_prefs2["collapsedGroups"], serde_json::json!([]));

            // 3. Direct caller mutates only legacy collapsed_folders to collapse & expand.
            let mut legacy_collapsed = snap2.preferences.clone();
            legacy_collapsed.collapsed_folders.push(folder.clone());
            store
                .set_sidebar_preferences(&SidebarPreferenceChange {
                    expected: snap2.clone(),
                    value: legacy_collapsed,
                })
                .unwrap();
            let snap3 = store.sidebar_preferences();
            assert_eq!(snap3.preferences.collapsed_folders, vec![folder.clone()]);
            assert_eq!(snap3.preferences.collapsed_groups, vec![group.clone()]);

            // 4. Conflicting simultaneous mutation to both fields is rejected without altering disk.
            let mut conflicting = snap3.preferences.clone();
            conflicting.collapsed_folders.clear();
            conflicting.collapsed_groups.push(SidebarGroupKey::Archived);
            let folder2 = SidebarFolderKey {
                endpoint_id: "kernel".into(),
                identity: SidebarFolderIdentity::Path("/repo/beta".into()),
            };
            conflicting
                .collapsed_groups
                .push(SidebarGroupKey::Folder(folder2));
            assert!(
                store
                    .set_sidebar_preferences(&SidebarPreferenceChange {
                        expected: snap3.clone(),
                        value: conflicting,
                    })
                    .is_err()
            );
            assert_eq!(store.sidebar_preferences(), snap3);
        }
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn harness_archived_hints_are_scoped_isolated_and_kept_out_of_v5_preferences() {
        let path = path();
        {
            let store = ThreadPreferences::open(&path, "scope-a").unwrap();
            store
                .record_harness_archived_hint(HarnessArchivedHint {
                    endpoint_id: "ep-1".into(),
                    session_id: "shared-id".into(),
                    title: Some("Alpha Archived".into()),
                    cwd: Some("/work/a".into()),
                    folder: Some("/work/a".into()),
                    updated_at_ms: 1_700_000_000_000,
                })
                .unwrap();
            store
                .record_harness_archived_hint(HarnessArchivedHint {
                    endpoint_id: "ep-2".into(),
                    session_id: "shared-id".into(),
                    title: Some("Beta Archived".into()),
                    cwd: Some("/work/b".into()),
                    folder: Some("/work/b".into()),
                    updated_at_ms: 1_700_000_000_100,
                })
                .unwrap();
            assert_eq!(store.harness_archived_hints("ep-1").len(), 1);
            assert_eq!(
                store.harness_archived_hints("ep-1")[0].title.as_deref(),
                Some("Alpha Archived")
            );
            assert_eq!(
                store.harness_archived_hints("ep-2")[0].title.as_deref(),
                Some("Beta Archived")
            );
            // v5 preferences file was not created/polluted with Harness titles.
            assert!(!path.exists());
        }
        {
            let reopened = ThreadPreferences::open(&path, "scope-a").unwrap();
            assert_eq!(reopened.harness_archived_hints("ep-1").len(), 1);
            reopened
                .remove_harness_archived_hint("ep-1", "shared-id")
                .unwrap();
            assert!(reopened.harness_archived_hints("ep-1").is_empty());
            assert_eq!(reopened.harness_archived_hints("ep-2").len(), 1);
        }
        {
            let other = ThreadPreferences::open(&path, "scope-b").unwrap();
            assert!(other.harness_archived_hints("ep-2").is_empty());
        }
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[tokio::test]
    async fn corrupt_or_unknown_version_archived_hints_sidecar_is_isolated_from_v5_store() {
        for (label, raw_bytes) in [
            ("truncated", br#"{"version":1,"scopes":{"s":"#.as_slice()),
            (
                "unknown-version",
                br#"{"version":99,"future":{"enabled":true},"scopes":{}}"#.as_slice(),
            ),
        ] {
            let path = path();
            let sidecar_path = path.with_extension("archived-hints.json");
            {
                let store = ThreadPreferences::open(&path, "scope-a").unwrap();
                store
                    .perform(
                        "kernel",
                        &request("session-1", "pin"),
                        "rpc-pin-before-corrupt",
                    )
                    .await
                    .unwrap();
                let snap = store.sidebar_preferences();
                let mut prefs = snap.preferences.clone();
                prefs.group_by_folder = false;
                store
                    .set_sidebar_preferences(&SidebarPreferenceChange {
                        expected: snap,
                        value: prefs,
                    })
                    .unwrap();
            }
            fs::write(&sidecar_path, raw_bytes).unwrap();
            {
                let store = ThreadPreferences::open(&path, "scope-a").unwrap();
                assert!(
                    store.archived_hints_diagnostic().is_some(),
                    "{label}: expected archived hints diagnostic"
                );
                assert!(store.harness_archived_hints("kernel").is_empty());
                assert_eq!(store.pins().len(), 1);
                assert_eq!(
                    store.sidebar_preferences().preferences.group_by,
                    SidebarGroupBy::None
                );
                // Valid v5 mutations continue to work cleanly.
                store
                    .perform(
                        "kernel",
                        &request("session-2", "pin"),
                        "rpc-pin-while-sidecar-corrupt",
                    )
                    .await
                    .unwrap();
                // Sidecar writes refuse to overwrite the unrecognized/corrupt bytes on disk.
                assert!(
                    store
                        .record_harness_archived_hint(HarnessArchivedHint {
                            endpoint_id: "kernel".into(),
                            session_id: "s-3".into(),
                            title: Some("Do Not Overwrite".into()),
                            cwd: None,
                            folder: None,
                            updated_at_ms: 1,
                        })
                        .is_err()
                );
                assert_eq!(fs::read(&sidecar_path).unwrap(), raw_bytes);
            }
            let reopened = ThreadPreferences::open(&path, "scope-a").unwrap();
            assert_eq!(reopened.pins().len(), 2);
            assert_eq!(fs::read(&sidecar_path).unwrap(), raw_bytes);
            fs::remove_dir_all(path.parent().unwrap()).unwrap();
        }
    }
    #[test]
    fn sidebar_preferences_normalize_single_sided_group_by_and_group_by_folder_mutations() {
        let path = path();
        {
            let store = ThreadPreferences::open(&path, "scope").unwrap();
            // 1. Mutate only legacy group_by_folder = false -> normalizes group_by = None.
            let snap0 = store.sidebar_preferences();
            assert_eq!(snap0.preferences.group_by, SidebarGroupBy::Folder);
            assert!(snap0.preferences.group_by_folder);
            let mut prefs1 = snap0.preferences.clone();
            prefs1.group_by_folder = false;
            store
                .set_sidebar_preferences(&SidebarPreferenceChange {
                    expected: snap0,
                    value: prefs1,
                })
                .unwrap();
            let snap1 = store.sidebar_preferences();
            assert_eq!(snap1.preferences.group_by, SidebarGroupBy::None);
            assert!(!snap1.preferences.group_by_folder);

            // 2. Mutate only legacy group_by_folder = true -> normalizes group_by = Folder.
            let mut prefs2 = snap1.preferences.clone();
            prefs2.group_by_folder = true;
            store
                .set_sidebar_preferences(&SidebarPreferenceChange {
                    expected: snap1,
                    value: prefs2,
                })
                .unwrap();
            let snap2 = store.sidebar_preferences();
            assert_eq!(snap2.preferences.group_by, SidebarGroupBy::Folder);
            assert!(snap2.preferences.group_by_folder);

            // 3. Mutate only group_by = Activity -> normalizes group_by_folder = false.
            let mut prefs3 = snap2.preferences.clone();
            prefs3.group_by = SidebarGroupBy::Activity;
            store
                .set_sidebar_preferences(&SidebarPreferenceChange {
                    expected: snap2,
                    value: prefs3,
                })
                .unwrap();
            let snap3 = store.sidebar_preferences();
            assert_eq!(snap3.preferences.group_by, SidebarGroupBy::Activity);
            assert!(!snap3.preferences.group_by_folder);

            // 4. Conflicting simultaneous mutations to both fields are rejected without altering disk.
            let mut conflicting = snap3.preferences.clone();
            conflicting.group_by = SidebarGroupBy::Time;
            conflicting.group_by_folder = true;
            assert!(
                store
                    .set_sidebar_preferences(&SidebarPreferenceChange {
                        expected: snap3.clone(),
                        value: conflicting,
                    })
                    .is_err()
            );
            assert_eq!(store.sidebar_preferences(), snap3);
        }
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
