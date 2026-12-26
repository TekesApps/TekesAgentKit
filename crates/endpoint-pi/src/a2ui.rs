//! Opt-in Pi 1.5+ A2UI system-prompt section injection via explicit `-e` extension.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};
use tekes_agent_contract::{Error, Result, require};

pub const SECTION_NAME: &str = "tekes_a2ui";
pub const MIN_PI_VERSION: &str = "1.5.0";
pub const MAX_PROMPT_BYTES: usize = 64 * 1024;

const PROTOCOL_VERSION: u32 = 1;
const EXTENSION_FILE_NAME: &str = "agentkit-a2ui.mjs";
const RUNTIME_DIR_NAME: &str = "a2ui-runtime";
const EXTENSION_SOURCE: &str = include_str!("../../../integrations/pi-a2ui/index.mjs");
const RESERVED_ENV_PREFIX: &str = "AGENTKIT_A2UI_";
const MAX_NOTICE_BYTES: usize = 16 * 1024;
const SECTION_CLOSE_TAG: &str = "</tekes_a2ui>";

pub(crate) const BINDING_FILE_ENV: &str = "AGENTKIT_A2UI_BINDING_FILE";
pub(crate) const TOKEN_ENV: &str = "AGENTKIT_A2UI_TOKEN";
pub(crate) const NOTICE_PREFIX: &str = "agentkit-a2ui/v1:";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2uiObservation {
    pub status: String,
    pub reason: Option<String>,
    pub phase: String,
    pub native_session_id: Option<String>,
    pub generation: Option<String>,
    pub prompt_sha256: Option<String>,
}

#[derive(Clone)]
pub(crate) struct ConfiguredA2ui {
    prompt: String,
    prompt_sha256: String,
}

impl ConfiguredA2ui {
    pub(crate) fn new(config: &crate::PiConfiguration, prompt: &str) -> Result<Self> {
        validate_prompt(prompt).map_err(Error::Protocol)?;
        validate_configuration_conflicts(config).map_err(Error::Protocol)?;
        Ok(Self {
            prompt: prompt.to_owned(),
            prompt_sha256: sha256_hex(prompt),
        })
    }
}

#[derive(Clone)]
pub(crate) struct A2uiLaunch {
    pub(crate) extension_path: PathBuf,
    pub(crate) binding_file: PathBuf,
}

struct SessionRecord {
    session_id: String,
    session_file: PathBuf,
    generation: String,
    native_session_id: Option<String>,
    binding_file: PathBuf,
    revoked: bool,
    last_observation: Option<A2uiObservation>,
}

impl SessionRecord {
    fn binding_payload(&self, configured: Option<&ConfiguredA2ui>) -> Value {
        if let Some(configured) = configured
            && !self.revoked
        {
            json!({
                "version": PROTOCOL_VERSION,
                "section": SECTION_NAME,
                "enabled": true,
                "revoked": false,
                "generation": self.generation,
                "sessionId": self.session_id,
                "sessionFile": self.session_file.to_string_lossy(),
                "nativeSessionId": self.native_session_id,
                "prompt": configured.prompt,
                "promptSha256": configured.prompt_sha256,
            })
        } else {
            json!({
                "version": PROTOCOL_VERSION,
                "section": SECTION_NAME,
                "enabled": false,
                "revoked": true,
                "generation": self.generation,
                "sessionId": self.session_id,
                "sessionFile": self.session_file.to_string_lossy(),
                "nativeSessionId": self.native_session_id,
            })
        }
    }
}

struct ControllerState {
    configured: Option<ConfiguredA2ui>,
    runtime_compatible: Option<bool>,
    grants: BTreeSet<String>,
    blocked_sessions: BTreeSet<String>,
    sessions: BTreeMap<String, SessionRecord>,
}

pub(crate) struct A2uiController {
    extension_path: Option<PathBuf>,
    runtime_dir: Option<PathBuf>,
    state: Mutex<ControllerState>,
}

impl Drop for A2uiController {
    fn drop(&mut self) {
        if let Some(runtime_dir) = &self.runtime_dir
            && runtime_dir.exists()
        {
            let _ = std::fs::remove_dir_all(runtime_dir);
        }
    }
}

fn sha256_hex(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

pub(crate) fn is_reserved_env_key(key: &str) -> bool {
    key.starts_with(RESERVED_ENV_PREFIX)
}

pub fn validate_prompt(prompt: &str) -> std::result::Result<(), String> {
    if prompt.trim().is_empty() {
        return Err("A2UI prompt must not be empty".into());
    }
    if prompt.len() > MAX_PROMPT_BYTES {
        return Err(format!("A2UI prompt exceeds {MAX_PROMPT_BYTES} byte limit"));
    }
    if prompt.as_bytes().contains(&0) {
        return Err("A2UI prompt must not contain NUL bytes".into());
    }
    if prompt.to_ascii_lowercase().contains(SECTION_CLOSE_TAG) {
        return Err("A2UI prompt must not contain closing tekes_a2ui tag".into());
    }
    Ok(())
}

pub fn version_supports_sections(version: &str) -> bool {
    let mut parts = version.trim().split('.');
    let (Some(major), Some(minor), Some(patch), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let parse_component = |segment: &str| {
        if segment.is_empty() || !segment.bytes().all(|byte| byte.is_ascii_digit()) {
            None
        } else {
            segment.parse::<u64>().ok()
        }
    };
    let (Some(major), Some(minor), Some(_patch)) = (
        parse_component(major),
        parse_component(minor),
        parse_component(patch),
    ) else {
        return false;
    };
    (major, minor) >= (1, 5)
}

fn validate_configuration_conflicts(
    config: &crate::PiConfiguration,
) -> std::result::Result<(), String> {
    for arg in &config.arguments {
        if arg == "--append-system-prompt" || arg.starts_with("--append-system-prompt=") {
            return Err(
                "Pi A2UI section injection cannot be combined with --append-system-prompt".into(),
            );
        }
        if arg == "--no-session" {
            return Err("Pi A2UI section injection cannot be combined with --no-session".into());
        }
    }
    if config
        .extensions
        .iter()
        .any(|path| path.file_name().and_then(|name| name.to_str()) == Some(EXTENSION_FILE_NAME))
    {
        return Err(format!(
            "Pi extensions must not duplicate managed {EXTENSION_FILE_NAME}"
        ));
    }
    if !config
        .supported_versions
        .iter()
        .any(|version| version_supports_sections(version))
    {
        return Err(format!(
            "Pi supported_versions must include a version >= {MIN_PI_VERSION} for A2UI sections"
        ));
    }
    Ok(())
}

fn write_binding_file_sync(path: &Path, payload: &Value) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::Protocol("Pi A2UI binding path missing parent".into()))?;
    std::fs::create_dir_all(parent).map_err(crate::io_error)?;
    let temporary = parent.join(format!(".a2ui-{}.tmp", uuid::Uuid::new_v4()));
    let bytes = serde_json::to_vec(payload)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let write_result = (|| -> std::io::Result<()> {
        let mut file = options.open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temporary);
        return Err(crate::io_error(error));
    }
    Ok(())
}

fn binding_file_name(session_id: &str) -> String {
    format!("{}.json", sha256_hex(session_id))
}

fn is_foreground_session(row: &crate::Row) -> bool {
    !row.archived && !row.ephemeral && row.parent.is_none() && row.subagent_parent.is_none()
}

pub(crate) fn parse_notice(event: &Value, token: &str) -> Option<A2uiObservation> {
    if token.is_empty() || event["type"] != "extension_ui_request" || event["method"] != "notify" {
        return None;
    }
    let text = event["message"].as_str()?.strip_prefix(NOTICE_PREFIX)?;
    if text.len() > MAX_NOTICE_BYTES {
        return None;
    }
    let value: Value = serde_json::from_str(text).ok()?;
    if value["token"].as_str() != Some(token) {
        return None;
    }
    let status = value["status"].as_str()?.to_owned();
    let phase = value["phase"].as_str()?.to_owned();
    if status.is_empty() || phase.is_empty() {
        return None;
    }
    let optional_string = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    Some(A2uiObservation {
        status,
        reason: optional_string("reason"),
        phase,
        native_session_id: optional_string("nativeSessionId"),
        generation: optional_string("generation"),
        prompt_sha256: optional_string("promptSha256"),
    })
}

impl A2uiController {
    pub(crate) async fn initialize(
        data_root: PathBuf,
        configured: Option<ConfiguredA2ui>,
    ) -> Result<Self> {
        let (extension_path, runtime_dir) = if configured.is_some() {
            let ext_path = data_root.join(EXTENSION_FILE_NAME);
            tokio::fs::write(&ext_path, EXTENSION_SOURCE)
                .await
                .map_err(crate::io_error)?;
            let run_dir = data_root
                .join(RUNTIME_DIR_NAME)
                .join(uuid::Uuid::new_v4().to_string());
            (Some(ext_path), Some(run_dir))
        } else {
            // Disabled mode must never write to or remove files in data_root.
            (None, None)
        };
        Ok(Self {
            extension_path,
            runtime_dir,
            state: Mutex::new(ControllerState {
                configured,
                runtime_compatible: None,
                grants: BTreeSet::new(),
                blocked_sessions: BTreeSet::new(),
                sessions: BTreeMap::new(),
            }),
        })
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, ControllerState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn record_runtime_version(&self, version: &str) {
        let compatible = version_supports_sections(version);
        let mut state = self.lock_state();
        state.runtime_compatible = Some(compatible);
        if !compatible && state.configured.is_some() {
            state.grants.clear();
            for record in state.sessions.values_mut() {
                if !record.revoked {
                    record.revoked = true;
                    let _ = write_binding_file_sync(
                        &record.binding_file,
                        &record.binding_payload(None),
                    );
                }
            }
        }
    }

    pub(crate) fn grant(&self, session_id: &str, enabled: bool) -> bool {
        if session_id.is_empty() || session_id.contains('\0') {
            return false;
        }
        let mut state = self.lock_state();
        if state.configured.is_none() {
            return false;
        }
        if !enabled {
            let had_grant = state.grants.remove(session_id);
            if let Some(record) = state.sessions.get_mut(session_id) {
                if record.revoked {
                    return had_grant;
                }
                record.revoked = true;
                return write_binding_file_sync(
                    &record.binding_file,
                    &record.binding_payload(None),
                )
                .is_ok();
            }
            return had_grant;
        }
        if state.runtime_compatible == Some(false) || state.blocked_sessions.contains(session_id) {
            return false;
        }
        let configured = state.configured.clone();
        let ok = if let Some(record) = state.sessions.get_mut(session_id) {
            if !record.revoked {
                true
            } else {
                let previous_generation = record.generation.clone();
                let previous_observation = record.last_observation.clone();
                record.generation = uuid::Uuid::new_v4().to_string();
                record.revoked = false;
                record.last_observation = None;
                let payload = record.binding_payload(configured.as_ref());
                if write_binding_file_sync(&record.binding_file, &payload).is_ok() {
                    true
                } else {
                    record.generation = previous_generation;
                    record.revoked = true;
                    record.last_observation = previous_observation;
                    false
                }
            }
        } else {
            true
        };
        if ok {
            state.grants.insert(session_id.to_owned());
        }
        ok
    }

    pub(crate) fn block_session(&self, session_id: &str) {
        let mut state = self.lock_state();
        if state.configured.is_some() {
            state.grants.remove(session_id);
            state.blocked_sessions.insert(session_id.to_owned());
        }
    }

    pub(crate) fn revoke_and_block(&self, session_id: &str) -> Result<()> {
        let mut state = self.lock_state();
        if state.configured.is_none() {
            return Ok(());
        }
        state.grants.remove(session_id);
        state.blocked_sessions.insert(session_id.to_owned());
        if let Some(record) = state.sessions.get_mut(session_id)
            && !record.revoked
        {
            record.revoked = true;
            write_binding_file_sync(&record.binding_file, &record.binding_payload(None))?;
        }
        Ok(())
    }

    pub(crate) fn launch_for_session(&self, row: &crate::Row) -> Result<Option<A2uiLaunch>> {
        if !is_foreground_session(row) {
            return Ok(None);
        }
        let (Some(extension_path), Some(runtime_dir)) = (&self.extension_path, &self.runtime_dir)
        else {
            return Ok(None);
        };
        let mut state = self.lock_state();
        let Some(configured) = state.configured.clone() else {
            return Ok(None);
        };
        if state.runtime_compatible == Some(false)
            || state.blocked_sessions.contains(&row.id)
            || !state.grants.contains(&row.id)
        {
            return Ok(None);
        }
        let binding_file = runtime_dir.join(binding_file_name(&row.id));
        if let Some(record) = state.sessions.get_mut(&row.id) {
            if record.revoked || record.session_file != row.file {
                return Ok(None);
            }
            if record.native_session_id.is_none()
                && let Some(native_id) = &row.native_session_id
            {
                record.native_session_id = Some(native_id.clone());
                let payload = record.binding_payload(Some(&configured));
                write_binding_file_sync(&record.binding_file, &payload)?;
            }
            return Ok(Some(A2uiLaunch {
                extension_path: extension_path.clone(),
                binding_file: record.binding_file.clone(),
            }));
        }
        let record = SessionRecord {
            session_id: row.id.clone(),
            session_file: row.file.clone(),
            generation: uuid::Uuid::new_v4().to_string(),
            native_session_id: row.native_session_id.clone(),
            binding_file: binding_file.clone(),
            revoked: false,
            last_observation: None,
        };
        write_binding_file_sync(&binding_file, &record.binding_payload(Some(&configured)))?;
        state.sessions.insert(row.id.clone(), record);
        Ok(Some(A2uiLaunch {
            extension_path: extension_path.clone(),
            binding_file,
        }))
    }

    pub(crate) fn lock_native_session_id(
        &self,
        session_id: &str,
        session_file: &Path,
        native_session_id: &str,
    ) -> Result<()> {
        require(!native_session_id.is_empty(), "empty native session id")?;
        let mut state = self.lock_state();
        let Some(configured) = state.configured.clone() else {
            return Ok(());
        };
        let Some(record) = state.sessions.get_mut(session_id) else {
            return Ok(());
        };
        if record.revoked {
            return Ok(());
        }
        require(
            record.session_file == session_file,
            "Pi A2UI session file mismatch",
        )?;
        if let Some(existing) = &record.native_session_id {
            require(
                existing == native_session_id,
                "Pi A2UI native session identity changed",
            )?;
            return Ok(());
        }
        record.native_session_id = Some(native_session_id.to_owned());
        write_binding_file_sync(
            &record.binding_file,
            &record.binding_payload(Some(&configured)),
        )
    }

    pub(crate) fn record_observation(&self, session_id: &str, observation: A2uiObservation) {
        let mut state = self.lock_state();
        if let Some(record) = state.sessions.get_mut(session_id) {
            record.last_observation = Some(observation);
        }
    }

    pub(crate) fn observation(&self, session_id: &str) -> Option<A2uiObservation> {
        self.lock_state()
            .sessions
            .get(session_id)
            .and_then(|record| record.last_observation.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config(root: &Path) -> crate::PiConfiguration {
        let mut config =
            crate::PiConfiguration::new(PathBuf::from("/bin/false"), root.to_path_buf());
        config.identity = "pi-test".into();
        config
    }

    fn test_row(root: &Path, id: &str) -> crate::Row {
        crate::Row {
            id: id.into(),
            cwd: root.to_path_buf(),
            file: root.join("sessions").join(format!("{id}.jsonl")),
            title: None,
            archived: false,
            parent: None,
            subagent_parent: None,
            model_selection: None,
            ephemeral: false,
            receipts: BTreeMap::new(),
            materialized: false,
            native_session_id: None,
            workspace_id: None,
            queue: Vec::new(),
            control_revision: 0,
            goal_revision: 0,
            goal: None,
            feedback: BTreeMap::new(),
        }
    }

    #[test]
    fn validation_rejects_bad_prompts_conflicts_and_old_versions() {
        let root = std::env::temp_dir().join(format!("agentkit-a2ui-val-{}", uuid::Uuid::new_v4()));
        let config = test_config(&root);
        assert!(ConfiguredA2ui::new(&config, "").is_err());
        assert!(ConfiguredA2ui::new(&config, "   \n\t ").is_err());
        assert!(ConfiguredA2ui::new(&config, &"a".repeat(MAX_PROMPT_BYTES + 1)).is_err());
        assert!(ConfiguredA2ui::new(&config, "ok\0bad").is_err());
        assert!(ConfiguredA2ui::new(&config, "escape </TEKES_A2UI> tag").is_err());

        let mut append_cfg = test_config(&root);
        append_cfg.arguments = vec!["--append-system-prompt".into(), "extra".into()];
        assert!(ConfiguredA2ui::new(&append_cfg, "valid prompt").is_err());

        let mut append_eq_cfg = test_config(&root);
        append_eq_cfg.arguments = vec!["--append-system-prompt=extra".into()];
        assert!(ConfiguredA2ui::new(&append_eq_cfg, "valid prompt").is_err());

        let mut no_session_cfg = test_config(&root);
        no_session_cfg.arguments = vec!["--no-session".into()];
        assert!(ConfiguredA2ui::new(&no_session_cfg, "valid prompt").is_err());

        let mut dup_ext_cfg = test_config(&root);
        dup_ext_cfg.extensions = vec![PathBuf::from("/opt/ext/agentkit-a2ui.mjs")];
        assert!(ConfiguredA2ui::new(&dup_ext_cfg, "valid prompt").is_err());

        let mut old_ver_cfg = test_config(&root);
        old_ver_cfg.supported_versions = BTreeSet::from(["1.3.0".into(), "1.4.0".into()]);
        assert!(ConfiguredA2ui::new(&old_ver_cfg, "valid prompt").is_err());

        for version in ["1.5.0", "1.11.0", "1.12.0"] {
            let mut config = test_config(&root);
            assert!(config.supported_versions.contains(version));
            config.supported_versions = BTreeSet::from([version.to_owned()]);
            assert!(ConfiguredA2ui::new(&config, "valid prompt").is_ok());
        }

        assert!(!version_supports_sections("1.3.0"));
        assert!(!version_supports_sections("1.4.0"));
        assert!(!version_supports_sections("1.5.0-beta.1"));
        assert!(!version_supports_sections("1.12.0-rc.1"));
        assert!(!version_supports_sections("1.5"));
        assert!(version_supports_sections("1.5.0"));
        assert!(version_supports_sections("1.5.1"));
        assert!(version_supports_sections("2.0.0"));
    }

    #[tokio::test]
    async fn disabled_connector_does_not_write_or_remove_existing_a2ui_files() {
        let root = std::env::temp_dir().join(format!("agentkit-a2ui-off-{}", uuid::Uuid::new_v4()));
        tokio::fs::create_dir_all(root.join(RUNTIME_DIR_NAME))
            .await
            .unwrap();
        let sentinel = root.join(RUNTIME_DIR_NAME).join("keep.txt");
        let stale_ext = root.join(EXTENSION_FILE_NAME);
        tokio::fs::write(&sentinel, b"existing").await.unwrap();
        tokio::fs::write(&stale_ext, b"stale").await.unwrap();

        let connector = crate::PiConnector::new(test_config(&root)).await.unwrap();
        let grant = connector.a2ui_grant();
        assert!(!grant("session-1", true));
        assert!(!grant("session-1", false));
        let row = test_row(&connector.context.config.data_root, "session-1");
        assert!(
            connector
                .context
                .a2ui
                .launch_for_session(&row)
                .unwrap()
                .is_none()
        );
        drop(grant);
        drop(connector);

        assert_eq!(tokio::fs::read(&sentinel).await.unwrap(), b"existing");
        assert_eq!(tokio::fs::read(&stale_ext).await.unwrap(), b"stale");
        tokio::fs::remove_dir_all(&root).await.unwrap();
    }

    #[tokio::test]
    async fn new_with_a2ui_requires_explicit_sync_grant_and_isolates_sessions() {
        let root = std::env::temp_dir().join(format!("agentkit-a2ui-on-{}", uuid::Uuid::new_v4()));
        let mut config = test_config(&root);
        config
            .environment
            .insert("AGENTKIT_A2UI_BINDING_FILE".into(), "/forged/path".into());

        // Validation error fails before creating data_root.
        assert!(
            crate::PiConnector::new_with_a2ui(config.clone(), "   ")
                .await
                .is_err()
        );
        assert!(!root.exists());

        let connector = crate::PiConnector::new_with_a2ui(config, "A2UI section prompt")
            .await
            .unwrap();
        let data_root = connector.context.config.data_root.clone();
        assert!(data_root.join(EXTENSION_FILE_NAME).is_file());
        assert!(
            !connector
                .context
                .config
                .environment
                .contains_key("AGENTKIT_A2UI_BINDING_FILE")
        );

        let grant = connector.a2ui_grant();
        let grant_clone = grant.clone();

        let id = uuid::Uuid::new_v4().to_string();
        let row = test_row(&data_root, &id);

        // No automatic injection without explicit grant.
        assert!(
            connector
                .context
                .a2ui
                .launch_for_session(&row)
                .unwrap()
                .is_none()
        );

        // Explicit sync grant succeeds and writes binding file on launch.
        assert!(grant(&id, true));
        let launch = connector
            .context
            .a2ui
            .launch_for_session(&row)
            .unwrap()
            .unwrap();
        let raw_before: Value =
            serde_json::from_slice(&tokio::fs::read(&launch.binding_file).await.unwrap()).unwrap();
        assert_eq!(raw_before["enabled"], true);
        assert_eq!(raw_before["nativeSessionId"], Value::Null);
        assert_eq!(raw_before["prompt"], "A2UI section prompt");

        // Native session identity locks once and rejects changes.
        connector
            .context
            .a2ui
            .lock_native_session_id(&id, &row.file, "native-1")
            .unwrap();
        assert!(
            connector
                .context
                .a2ui
                .lock_native_session_id(&id, &row.file, "native-other")
                .is_err()
        );

        // Non-foreground sessions never launch with A2UI even if granted.
        let mut child = test_row(&data_root, &uuid::Uuid::new_v4().to_string());
        child.subagent_parent = Some(id.clone());
        assert!(grant_clone(&child.id, true));
        assert!(
            connector
                .context
                .a2ui
                .launch_for_session(&child)
                .unwrap()
                .is_none()
        );

        let mut fork = test_row(&data_root, &uuid::Uuid::new_v4().to_string());
        fork.parent = Some(id.clone());
        assert!(grant_clone(&fork.id, true));
        assert!(
            connector
                .context
                .a2ui
                .launch_for_session(&fork)
                .unwrap()
                .is_none()
        );

        // Blocked sessions reject future grants.
        let blocked = uuid::Uuid::new_v4().to_string();
        connector.context.a2ui.block_session(&blocked);
        assert!(!grant_clone(&blocked, true));

        // Revoking via cloned closure atomically removes prompt text.
        assert!(grant_clone(&id, false));
        assert!(!grant(&id, false));
        let raw_after: Value =
            serde_json::from_slice(&tokio::fs::read(&launch.binding_file).await.unwrap()).unwrap();
        assert_eq!(raw_after["enabled"], false);
        assert_eq!(raw_after["revoked"], true);
        assert!(raw_after.get("prompt").is_none());
        assert!(
            connector
                .context
                .a2ui
                .launch_for_session(&row)
                .unwrap()
                .is_none()
        );

        // Re-grant after revoke rotates generation cleanly.
        let prev_gen = raw_after["generation"].as_str().unwrap().to_owned();
        assert!(grant(&id, true));
        let raw_regranted: Value =
            serde_json::from_slice(&tokio::fs::read(&launch.binding_file).await.unwrap()).unwrap();
        assert_eq!(raw_regranted["enabled"], true);
        assert_ne!(
            raw_regranted["generation"].as_str(),
            Some(prev_gen.as_str())
        );

        for version in ["1.11.0", "1.12.0"] {
            connector.context.a2ui.record_runtime_version(version);
            assert!(
                connector
                    .context
                    .a2ui
                    .launch_for_session(&row)
                    .unwrap()
                    .is_some()
            );
        }

        // Incompatible runtime revokes active grants and rejects new ones.
        connector.context.a2ui.record_runtime_version("1.4.0");
        assert!(!grant(&id, true));
        let raw_incompat: Value =
            serde_json::from_slice(&tokio::fs::read(&launch.binding_file).await.unwrap()).unwrap();
        assert_eq!(raw_incompat["revoked"], true);
        assert!(raw_incompat.get("prompt").is_none());

        drop(grant);
        drop(grant_clone);
        drop(connector);
        tokio::fs::remove_dir_all(&data_root).await.unwrap();
    }

    #[test]
    fn parse_notice_authenticates_token_and_omits_secrets() {
        let valid = json!({
            "type": "extension_ui_request",
            "method": "notify",
            "message": format!(
                "{NOTICE_PREFIX}{}",
                json!({
                    "token": "tok-1",
                    "status": "verified",
                    "reason": Value::Null,
                    "phase": "agent_start",
                    "nativeSessionId": "ns-1",
                    "generation": "gen-1",
                    "promptSha256": sha256_hex("p"),
                })
            )
        });
        let obs = parse_notice(&valid, "tok-1").unwrap();
        assert_eq!(obs.status, "verified");
        assert_eq!(obs.phase, "agent_start");
        assert_eq!(obs.native_session_id.as_deref(), Some("ns-1"));
        assert!(parse_notice(&valid, "wrong").is_none());
        assert!(parse_notice(&json!({"type": "message_end"}), "tok-1").is_none());
    }
}
