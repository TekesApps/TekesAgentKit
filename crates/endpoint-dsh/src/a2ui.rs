//! Minimal DSH A2UI 1.0 ManagedLocal plugin deployment, per-session grant control,
//! and verified external-preset selection.
//!
//! Host integration:
//! - ManagedLocal ([`SUPPORTED_DSH_VERSIONS`]): call [`prepare_bundled_deployment`] with a private
//!   host-owned state directory, then pass [`ManagedDeployment::patch_path`] via `--patch`
//!   when launching the isolated DSH profile.
//! - Toggle authorization per authoritative session ID with [`ManagedDeployment::set_grant`],
//!   or hold a [`SessionGrantHandle`] from [`ManagedDeployment::authorize_session`] for
//!   RAII revocation on drop. Dropping the last [`ManagedDeployment`] clone revokes all
//!   active grants written by that deployment.
//! - External / remote DSH: leave remote config untouched; only call
//!   [`select_external_preset_for_create`] when the host holds a verified preset record.

use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fmt,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use tekes_agent_contract::Error as ContractError;
use uuid::Uuid;

pub const PLUGIN_NAME: &str = "tekes-agentkit-dsh-a2ui";
pub const PATCH_ENTRY_ID: &str = "tekes-agentkit-dsh-a2ui";
pub const SECTION_NAME: &str = "tekes-agentkit:a2ui";
pub const DEFAULT_SECTION_ORDER: i32 = 9950;
pub const GRANT_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_MAX_INSTRUCTION_BYTES: usize = 32 * 1024;
pub const MAX_INSTRUCTION_BYTES_CEILING: usize = 64 * 1024;
pub const STANDARD_PRESET_ID: &str = "standard";
pub const MINIMAL_PRESET_ID: &str = "minimal";
pub const SUPPORTED_DSH_VERSIONS: &[&str] = &[
    super::DSH_022,
    super::DSH_030_RC4,
    super::DSH_030_RC5,
    super::DSH_040_ALPHA1,
];

const BUNDLED_PACKAGE_JSON: &str = include_str!("../../../integrations/dsh-a2ui/package.json");
const BUNDLED_GRANTS_MJS: &str = include_str!("../../../integrations/dsh-a2ui/grants.mjs");
const BUNDLED_INDEX_MJS: &str = include_str!("../../../integrations/dsh-a2ui/index.mjs");
const BUNDLED_CORDIS_PATCH: &str = include_str!("../../../integrations/dsh-a2ui/cordis.patch.yml");

const MAX_ID_BYTES: usize = 256;
const MAX_SAFE_JS_INTEGER: u64 = 9_007_199_254_740_991;
const PLUGIN_DIRNAME: &str = "plugin";
const GRANTS_DIRNAME: &str = "grants";
const PATCH_FILENAME: &str = "a2ui.patch.yml";
const GRANT_FILE_PREFIX: &str = "grant-";
const GRANT_FILE_SUFFIX: &str = ".json";

/// Errors returned by DSH A2UI deployment, grant management, or preset selection.
#[derive(Debug)]
pub enum DshA2uiError {
    InvalidConfig(String),
    InvalidGrant(String),
    CompletePresetRejected(String),
    ExternalPresetInvalid(String),
    PresetConflict {
        requested: String,
        required: String,
    },
    Io {
        operation: &'static str,
        message: String,
    },
}

impl fmt::Display for DshA2uiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid DSH A2UI configuration: {msg}"),
            Self::InvalidGrant(msg) => write!(f, "invalid DSH A2UI grant: {msg}"),
            Self::CompletePresetRejected(preset_id) => {
                write!(
                    f,
                    "DSH preset \"{preset_id}\" uses a complete system prompt and cannot mount A2UI"
                )
            }
            Self::ExternalPresetInvalid(msg) => {
                write!(f, "invalid verified external DSH preset: {msg}")
            }
            Self::PresetConflict {
                requested,
                required,
            } => write!(
                f,
                "requested agentPreset \"{requested}\" conflicts with verified A2UI preset \"{required}\""
            ),
            Self::Io { operation, message } => {
                write!(f, "DSH A2UI {operation} failed: {message}")
            }
        }
    }
}

impl std::error::Error for DshA2uiError {}

impl From<DshA2uiError> for ContractError {
    fn from(error: DshA2uiError) -> Self {
        match &error {
            DshA2uiError::CompletePresetRejected(_) => Self::Unsupported(error.to_string()),
            DshA2uiError::InvalidConfig(_)
            | DshA2uiError::InvalidGrant(_)
            | DshA2uiError::ExternalPresetInvalid(_)
            | DshA2uiError::PresetConflict { .. }
            | DshA2uiError::Io { .. } => Self::Protocol(error.to_string()),
        }
    }
}

pub type A2uiResult<T> = std::result::Result<T, DshA2uiError>;

/// Returns `true` when `version` matches a DSH runtime supported by this plugin.
#[must_use]
pub fn supports_dsh_version(version: &str) -> bool {
    SUPPORTED_DSH_VERSIONS.contains(&version)
}

/// Computes lowercase hexadecimal SHA-256 using `sha2::Sha256`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Derives the per-session grant filename (`grant-<sha256(session_id)>.json`).
pub fn grant_filename_for_session(session_id: &str) -> A2uiResult<String> {
    validate_bounded_non_empty(session_id, "session_id", MAX_ID_BYTES)?;
    Ok(format!(
        "{GRANT_FILE_PREFIX}{}{GRANT_FILE_SUFFIX}",
        sha256_hex(session_id.as_bytes())
    ))
}

#[derive(Debug)]
struct ManagedDeploymentInner {
    deployment_id: String,
    deployment_dir: PathBuf,
    grants_dir: PathBuf,
    patch_path: PathBuf,
    state: Mutex<BTreeMap<String, String>>,
}

impl Drop for ManagedDeploymentInner {
    fn drop(&mut self) {
        let _ = revoke_all_locked(&self.grants_dir);
    }
}

/// Self-contained ManagedLocal DSH `--patch` overlay and private per-session grant store.
///
/// Dropping the last clone revokes all grant files inside `grants_dir`.
#[derive(Clone, Debug)]
pub struct ManagedDeployment {
    inner: Arc<ManagedDeploymentInner>,
}

/// RAII handle for one session grant; dropping it revokes only if its `grant_id` still matches.
#[derive(Debug)]
pub struct SessionGrantHandle {
    inner: Arc<ManagedDeploymentInner>,
    session_id: String,
    grant_id: String,
    grant_path: PathBuf,
    revoked: bool,
}

impl SessionGrantHandle {
    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    #[must_use]
    pub fn grant_id(&self) -> &str {
        &self.grant_id
    }

    #[must_use]
    pub fn grant_path(&self) -> &Path {
        &self.grant_path
    }

    /// Conditionally revokes this grant on disk. Idempotent if already removed or replaced.
    pub fn revoke(mut self) -> A2uiResult<()> {
        let result = revoke_matching_grant(
            &self.inner,
            &self.session_id,
            &self.grant_path,
            &self.grant_id,
        );
        self.revoked = true;
        result
    }
}

impl Drop for SessionGrantHandle {
    fn drop(&mut self) {
        if !self.revoked {
            let _ = revoke_matching_grant(
                &self.inner,
                &self.session_id,
                &self.grant_path,
                &self.grant_id,
            );
            self.revoked = true;
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GrantFileRecord<'a> {
    schema_version: u32,
    deployment_id: &'a str,
    agent_id: &'a str,
    grant_id: &'a str,
    capability_generation: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_preset: Option<&'a str>,
    instruction: &'a str,
    instruction_sha256: &'a str,
    issued_at_ms: u64,
}

/// Materializes the bundled `integrations/dsh-a2ui` plugin and an `a2ui.patch.yml` overlay
/// into a private directory (`0700` dirs, `0600` files on Unix) under `state_dir`.
pub fn prepare_bundled_deployment(state_dir: &Path) -> A2uiResult<ManagedDeployment> {
    if !state_dir.is_absolute() || state_dir.parent().is_none() {
        return Err(DshA2uiError::InvalidConfig(
            "state_dir must be an absolute non-root path".into(),
        ));
    }

    let deployment_id = Uuid::new_v4().to_string();
    ensure_private_dir(state_dir)?;
    let deployment_dir = state_dir.join(format!("deployment-{deployment_id}"));
    ensure_private_dir(&deployment_dir)?;
    let plugin_dir = deployment_dir.join(PLUGIN_DIRNAME);
    ensure_private_dir(&plugin_dir)?;
    let grants_dir = deployment_dir.join(GRANTS_DIRNAME);
    ensure_private_dir(&grants_dir)?;

    let canonical_deployment_dir = fs::canonicalize(&deployment_dir)
        .map_err(|err| io_err("canonicalize deployment_dir", err))?;
    let canonical_plugin_dir =
        fs::canonicalize(&plugin_dir).map_err(|err| io_err("canonicalize plugin_dir", err))?;
    let canonical_grants_dir =
        fs::canonicalize(&grants_dir).map_err(|err| io_err("canonicalize grants_dir", err))?;

    write_file_atomic_private(
        &canonical_plugin_dir,
        &canonical_plugin_dir.join("package.json"),
        BUNDLED_PACKAGE_JSON.as_bytes(),
    )?;
    write_file_atomic_private(
        &canonical_plugin_dir,
        &canonical_plugin_dir.join("grants.mjs"),
        BUNDLED_GRANTS_MJS.as_bytes(),
    )?;
    write_file_atomic_private(
        &canonical_plugin_dir,
        &canonical_plugin_dir.join("index.mjs"),
        BUNDLED_INDEX_MJS.as_bytes(),
    )?;
    write_file_atomic_private(
        &canonical_plugin_dir,
        &canonical_plugin_dir.join("cordis.patch.yml"),
        BUNDLED_CORDIS_PATCH.as_bytes(),
    )?;

    let plugin_entry = canonical_plugin_dir.join("index.mjs");
    let patch_path = canonical_deployment_dir.join(PATCH_FILENAME);
    let patch_yaml = render_patch_yaml(&plugin_entry, &canonical_grants_dir, &deployment_id)?;
    write_file_atomic_private(
        &canonical_deployment_dir,
        &patch_path,
        patch_yaml.as_bytes(),
    )?;

    Ok(ManagedDeployment {
        inner: Arc::new(ManagedDeploymentInner {
            deployment_id,
            deployment_dir: canonical_deployment_dir,
            grants_dir: canonical_grants_dir,
            patch_path,
            state: Mutex::new(BTreeMap::new()),
        }),
    })
}

impl ManagedDeployment {
    #[must_use]
    pub fn deployment_id(&self) -> &str {
        &self.inner.deployment_id
    }

    #[must_use]
    pub fn patch_path(&self) -> &Path {
        &self.inner.patch_path
    }

    #[must_use]
    pub fn cli_patch_args(&self) -> [OsString; 2] {
        [
            OsString::from("--patch"),
            self.inner.patch_path.as_os_str().to_os_string(),
        ]
    }

    #[must_use]
    pub fn grants_dir(&self) -> &Path {
        &self.inner.grants_dir
    }

    /// Enables or revokes A2UI prompt injection for one authoritative DSH session ID.
    ///
    /// `endpoint_id` is validated in memory and intentionally not written to disk.
    /// When `enabled` is `false`, any active grant for `session_id` is removed atomically.
    pub fn set_grant(
        &self,
        session_id: &str,
        endpoint_id: &str,
        prompt: &str,
        enabled: bool,
    ) -> A2uiResult<()> {
        validate_bounded_non_empty(session_id, "session_id", MAX_ID_BYTES)?;
        validate_bounded_non_empty(endpoint_id, "endpoint_id", MAX_ID_BYTES)?;

        if !enabled {
            let grant_path = self
                .inner
                .grants_dir
                .join(grant_filename_for_session(session_id)?);
            let mut active = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let expected = active.remove(session_id);
            remove_grant_file(&grant_path, &self.inner.deployment_id, expected.as_deref())?;
            return Ok(());
        }

        let _ = self.write_grant(session_id, prompt, None)?;
        Ok(())
    }

    /// Authorizes one session and returns an RAII [`SessionGrantHandle`] that revokes on drop.
    ///
    /// Rejects the built-in `minimal` preset directly by registered preset ID without parsing YAML.
    pub fn authorize_session(
        &self,
        session_id: &str,
        endpoint_id: &str,
        prompt: &str,
        agent_preset: Option<&str>,
    ) -> A2uiResult<SessionGrantHandle> {
        validate_bounded_non_empty(session_id, "session_id", MAX_ID_BYTES)?;
        validate_bounded_non_empty(endpoint_id, "endpoint_id", MAX_ID_BYTES)?;

        let expected_preset = match agent_preset {
            Some(MINIMAL_PRESET_ID) => {
                return Err(DshA2uiError::CompletePresetRejected(
                    MINIMAL_PRESET_ID.to_owned(),
                ));
            }
            Some("") => {
                return Err(DshA2uiError::InvalidGrant(
                    "agent_preset must not be empty when provided".into(),
                ));
            }
            other => other,
        };

        let (grant_id, grant_path) = self.write_grant(session_id, prompt, expected_preset)?;
        Ok(SessionGrantHandle {
            inner: Arc::clone(&self.inner),
            session_id: session_id.to_owned(),
            grant_id,
            grant_path,
            revoked: false,
        })
    }

    /// Removes all `grant-*.json` files inside this deployment's `grants_dir`.
    pub fn revoke_all(&self) -> A2uiResult<usize> {
        let mut active = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        active.clear();
        revoke_all_locked(&self.inner.grants_dir)
    }

    /// Revokes all active grants and removes this deployment directory.
    pub fn cleanup(&self) -> A2uiResult<()> {
        let mut active = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        active.clear();
        let _ = revoke_all_locked(&self.inner.grants_dir);
        match fs::remove_dir_all(&self.inner.deployment_dir) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(io_err("remove deployment_dir", err)),
        }
    }

    fn write_grant(
        &self,
        session_id: &str,
        prompt: &str,
        expected_preset: Option<&str>,
    ) -> A2uiResult<(String, PathBuf)> {
        if prompt.is_empty() || prompt.contains('\0') {
            return Err(DshA2uiError::InvalidGrant(
                "prompt must be non-empty and free of NUL bytes".into(),
            ));
        }
        if prompt.len() > DEFAULT_MAX_INSTRUCTION_BYTES {
            return Err(DshA2uiError::InvalidGrant(format!(
                "prompt exceeds {DEFAULT_MAX_INSTRUCTION_BYTES} UTF-8 bytes"
            )));
        }

        let issued_at_ms = current_epoch_ms()?;
        if issued_at_ms > MAX_SAFE_JS_INTEGER {
            return Err(DshA2uiError::InvalidGrant(
                "system clock exceeds JavaScript safe integer range".into(),
            ));
        }

        let grant_id = Uuid::new_v4().to_string();
        let instruction_sha256 = sha256_hex(prompt.as_bytes());
        let grant_path = self
            .inner
            .grants_dir
            .join(grant_filename_for_session(session_id)?);

        let record = GrantFileRecord {
            schema_version: GRANT_SCHEMA_VERSION,
            deployment_id: &self.inner.deployment_id,
            agent_id: session_id,
            grant_id: &grant_id,
            capability_generation: &grant_id,
            expected_preset,
            instruction: prompt,
            instruction_sha256: &instruction_sha256,
            issued_at_ms,
        };
        let encoded = serde_json::to_vec(&record)
            .map_err(|err| DshA2uiError::InvalidGrant(format!("encode grant JSON: {err}")))?;

        let mut active = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        write_file_atomic_private(&self.inner.grants_dir, &grant_path, &encoded)?;
        active.insert(session_id.to_owned(), grant_id.clone());

        Ok((grant_id, grant_path))
    }
}

/// Host-verified dedicated preset record for an external DSH endpoint.
///
/// Bare preset names are never accepted: callers must supply a verified lowercase SHA-256 digest
/// and the catalog IDs attested for that preset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedExternalPreset {
    pub preset_id: String,
    pub verified_digest_sha256: String,
    pub supported_catalog_ids: Vec<String>,
}

/// Output of [`select_external_preset_for_create`].
#[derive(Clone, Debug, PartialEq)]
pub struct ExternalCreateAdaptation {
    pub create_payload: Value,
    pub selected_preset: Option<String>,
    pub a2ui_enabled: bool,
}

/// Pure adapter selecting a host-verified dedicated preset on external `session/create`.
///
/// Returns `create_payload` unchanged with `a2ui_enabled: false` when `preset` is `None`.
/// Rejects `minimal`, malformed digests, empty catalogs, and conflicting explicit `agentPreset` values.
pub fn select_external_preset_for_create(
    create_payload: &Value,
    preset: Option<&VerifiedExternalPreset>,
) -> A2uiResult<ExternalCreateAdaptation> {
    let source = create_payload.as_object().ok_or_else(|| {
        DshA2uiError::InvalidGrant("session/create payload must be a JSON object".into())
    })?;

    let Some(verified) = preset else {
        return Ok(ExternalCreateAdaptation {
            create_payload: create_payload.clone(),
            selected_preset: None,
            a2ui_enabled: false,
        });
    };

    if verified.preset_id.is_empty() || verified.preset_id.chars().any(char::is_whitespace) {
        return Err(DshA2uiError::ExternalPresetInvalid(
            "preset_id must be non-empty and contain no whitespace".into(),
        ));
    }
    if verified.preset_id == MINIMAL_PRESET_ID {
        return Err(DshA2uiError::CompletePresetRejected(
            verified.preset_id.clone(),
        ));
    }
    if !is_lowercase_sha256_hex(&verified.verified_digest_sha256) {
        return Err(DshA2uiError::ExternalPresetInvalid(
            "verified_digest_sha256 must be 64 lowercase hexadecimal characters".into(),
        ));
    }
    if verified.supported_catalog_ids.is_empty()
        || verified
            .supported_catalog_ids
            .iter()
            .any(|id| id.is_empty())
    {
        return Err(DshA2uiError::ExternalPresetInvalid(
            "supported_catalog_ids must be non-empty with non-empty entries".into(),
        ));
    }

    let mut updated: Map<String, Value> = source.clone();
    match updated.get("agentPreset") {
        None | Some(Value::Null) => {
            updated.insert(
                "agentPreset".into(),
                Value::String(verified.preset_id.clone()),
            );
        }
        Some(Value::String(existing)) if existing == &verified.preset_id => {}
        Some(Value::String(existing)) => {
            return Err(DshA2uiError::PresetConflict {
                requested: existing.clone(),
                required: verified.preset_id.clone(),
            });
        }
        Some(_) => {
            return Err(DshA2uiError::ExternalPresetInvalid(
                "existing agentPreset field must be a string or null".into(),
            ));
        }
    }

    Ok(ExternalCreateAdaptation {
        create_payload: Value::Object(updated),
        selected_preset: Some(verified.preset_id.clone()),
        a2ui_enabled: true,
    })
}

fn validate_bounded_non_empty(value: &str, field: &str, max_bytes: usize) -> A2uiResult<()> {
    if value.is_empty() || value.len() > max_bytes || value.contains('\0') {
        return Err(DshA2uiError::InvalidGrant(format!(
            "{field} must be non-empty, free of NUL bytes, and within {max_bytes} bytes"
        )));
    }
    Ok(())
}

fn ensure_private_dir(path: &Path) -> A2uiResult<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(DshA2uiError::InvalidConfig(format!(
                    "expected non-symlink directory at {}",
                    path.display()
                )));
            }
            set_private_dir_mode(path)?;
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            create_private_dir_all(path)?;
            set_private_dir_mode(path)?;
            Ok(())
        }
        Err(err) => Err(io_err("stat directory", err)),
    }
}

fn create_private_dir_all(path: &Path) -> A2uiResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
            .map_err(|err| io_err("create private directory", err))
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(path).map_err(|err| io_err("create directory", err))
    }
}

fn set_private_dir_mode(path: &Path) -> A2uiResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .map_err(|err| io_err("chmod private directory", err))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

fn render_patch_yaml(
    plugin_entry: &Path,
    grants_dir: &Path,
    deployment_id: &str,
) -> A2uiResult<String> {
    let plugin_str = plugin_entry
        .to_str()
        .ok_or_else(|| DshA2uiError::InvalidConfig("plugin_entry must be valid UTF-8".into()))?;
    let grants_str = grants_dir
        .to_str()
        .ok_or_else(|| DshA2uiError::InvalidConfig("grants_dir must be valid UTF-8".into()))?;

    let plugin_json = serde_json::to_string(plugin_str)
        .map_err(|err| DshA2uiError::InvalidConfig(format!("quote plugin_entry: {err}")))?;
    let grants_json = serde_json::to_string(grants_str)
        .map_err(|err| DshA2uiError::InvalidConfig(format!("quote grants_dir: {err}")))?;
    let deployment_json = serde_json::to_string(deployment_id)
        .map_err(|err| DshA2uiError::InvalidConfig(format!("quote deployment_id: {err}")))?;
    let section_json = serde_json::to_string(SECTION_NAME)
        .map_err(|err| DshA2uiError::InvalidConfig(format!("quote section_name: {err}")))?;

    Ok(format!(
        "- insert:\n    - id: \"{PATCH_ENTRY_ID}\"\n      name: {plugin_json}\n      config:\n        grantsDir: {grants_json}\n        deploymentId: {deployment_json}\n        sectionName: {section_json}\n        sectionOrder: {DEFAULT_SECTION_ORDER}\n        maxInstructionBytes: {DEFAULT_MAX_INSTRUCTION_BYTES}\n"
    ))
}

fn write_file_atomic_private(dir: &Path, target: &Path, contents: &[u8]) -> A2uiResult<()> {
    let temp_path = dir.join(format!(".tmp-{}.part", Uuid::new_v4()));

    let mut open_options = OpenOptions::new();
    open_options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_options.mode(0o600);
    }

    let write_result = (|| -> std::io::Result<()> {
        let mut file: File = open_options.open(&temp_path)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp_path, target)?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(io_err("atomic write", err));
    }

    Ok(())
}

fn revoke_matching_grant(
    inner: &ManagedDeploymentInner,
    session_id: &str,
    grant_path: &Path,
    expected_grant_id: &str,
) -> A2uiResult<()> {
    let mut active = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let removed = remove_grant_file(grant_path, &inner.deployment_id, Some(expected_grant_id))?;
    if removed && active.get(session_id).map(String::as_str) == Some(expected_grant_id) {
        active.remove(session_id);
    }
    Ok(())
}

fn remove_grant_file(
    grant_path: &Path,
    expected_deployment_id: &str,
    expected_grant_id: Option<&str>,
) -> A2uiResult<bool> {
    let meta = match fs::symlink_metadata(grant_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(io_err("stat grant file", err)),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Ok(false);
    }

    let raw = match fs::read(grant_path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(io_err("read grant file", err)),
    };
    let Ok(parsed) = serde_json::from_slice::<Value>(&raw) else {
        return Ok(false);
    };
    if parsed.get("deploymentId").and_then(Value::as_str) != Some(expected_deployment_id) {
        return Ok(false);
    }
    if let Some(grant_id) = expected_grant_id
        && parsed.get("grantId").and_then(Value::as_str) != Some(grant_id)
    {
        return Ok(false);
    }

    match fs::remove_file(grant_path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(io_err("remove grant file", err)),
    }
}

fn revoke_all_locked(grants_dir: &Path) -> A2uiResult<usize> {
    let entries = match fs::read_dir(grants_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(io_err("read grants_dir", err)),
    };

    let mut removed = 0usize;
    for entry in entries {
        let entry = entry.map_err(|err| io_err("iterate grants_dir", err))?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !(name_str.starts_with(GRANT_FILE_PREFIX) && name_str.ends_with(GRANT_FILE_SUFFIX)) {
            continue;
        }
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(io_err("stat grant entry", err)),
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        match fs::remove_file(&path) {
            Ok(()) => removed += 1,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(io_err("remove grant entry", err)),
        }
    }
    Ok(removed)
}

fn current_epoch_ms() -> A2uiResult<u64> {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| DshA2uiError::InvalidGrant("system clock precedes UNIX_EPOCH".into()))?;
    u64::try_from(duration.as_millis())
        .map_err(|_| DshA2uiError::InvalidGrant("system clock overflows u64 milliseconds".into()))
}

fn is_lowercase_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn io_err(operation: &'static str, err: std::io::Error) -> DshA2uiError {
    DshA2uiError::Io {
        operation,
        message: err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("tekes-dsh-a2ui-{label}-{}", Uuid::new_v4()));
            fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn bundled_deployment_writes_private_plugin_and_patch_and_revokes_on_drop() {
        let temp = TempDir::new("bundled");
        let state_dir = temp.path().join("state");
        let deployment = prepare_bundled_deployment(&state_dir).expect("prepare bundled");
        let grant_path = deployment
            .grants_dir()
            .join(grant_filename_for_session("sess-1").expect("grant filename"));

        let patch_text = fs::read_to_string(deployment.patch_path()).expect("read patch");
        assert!(patch_text.contains(PATCH_ENTRY_ID));
        assert!(patch_text.contains(SECTION_NAME));
        assert!(patch_text.contains(deployment.deployment_id()));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&state_dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                fs::metadata(deployment.grants_dir())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
            assert_eq!(
                fs::metadata(deployment.patch_path())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }

        deployment
            .set_grant("sess-1", "dsh-1", "Use <a2ui-json> with {{model}}.", true)
            .expect("enable grant");
        let record: Value =
            serde_json::from_str(&fs::read_to_string(&grant_path).expect("read grant"))
                .expect("parse grant");
        assert_eq!(record["schemaVersion"], GRANT_SCHEMA_VERSION);
        assert_eq!(record["deploymentId"], deployment.deployment_id());
        assert_eq!(record["agentId"], "sess-1");
        assert_eq!(
            record["instructionSha256"],
            sha256_hex(b"Use <a2ui-json> with {{model}}.")
        );
        assert!(record.get("endpointId").is_none());

        deployment
            .set_grant("sess-1", "dsh-1", "", false)
            .expect("disable grant");
        assert!(!grant_path.exists());

        deployment
            .set_grant("sess-drop", "dsh-1", "cleanup on drop", true)
            .expect("enable drop grant");
        let drop_path = deployment
            .grants_dir()
            .join(grant_filename_for_session("sess-drop").expect("drop grant filename"));
        assert!(drop_path.exists());
        drop(deployment);
        assert!(!drop_path.exists());
    }

    #[test]
    fn authorize_session_rejects_minimal_and_fences_stale_handle_drop() {
        let temp = TempDir::new("handle");
        let deployment =
            prepare_bundled_deployment(&temp.path().join("state")).expect("prepare bundled");

        assert!(matches!(
            deployment.authorize_session("s-min", "dsh-1", "prompt", Some(MINIMAL_PRESET_ID)),
            Err(DshA2uiError::CompletePresetRejected(ref id)) if id == MINIMAL_PRESET_ID
        ));

        let first = deployment
            .authorize_session("s-1", "dsh-1", "first", Some(STANDARD_PRESET_ID))
            .expect("first handle");
        let second = deployment
            .authorize_session("s-1", "dsh-1", "second", Some(STANDARD_PRESET_ID))
            .expect("second handle");
        assert_ne!(first.grant_id(), second.grant_id());
        drop(first);

        let on_disk: Value =
            serde_json::from_str(&fs::read_to_string(second.grant_path()).expect("read grant"))
                .expect("parse grant");
        assert_eq!(on_disk["grantId"], second.grant_id());

        second.revoke().expect("revoke second");
        assert!(
            !deployment
                .grants_dir()
                .join(grant_filename_for_session("s-1").unwrap())
                .exists()
        );
        deployment.cleanup().expect("cleanup");
    }

    #[test]
    fn external_preset_adaptation_is_explicit_and_fail_closed() {
        let payload = json!({"cwd": "/work"});
        let disabled = select_external_preset_for_create(&payload, None).expect("disabled ok");
        assert!(!disabled.a2ui_enabled);
        assert_eq!(disabled.selected_preset, None);
        assert_eq!(disabled.create_payload, payload);

        let verified = VerifiedExternalPreset {
            preset_id: "tekes-a2ui-v3".to_owned(),
            verified_digest_sha256: sha256_hex(b"verified-preset"),
            supported_catalog_ids: vec![
                "https://tekes.app/a2ui/v1_0/catalogs/basic-core-v3/catalog.json".to_owned(),
            ],
        };
        let adapted = select_external_preset_for_create(&payload, Some(&verified)).expect("adapt");
        assert!(adapted.a2ui_enabled);
        assert_eq!(adapted.selected_preset.as_deref(), Some("tekes-a2ui-v3"));
        assert_eq!(adapted.create_payload["agentPreset"], "tekes-a2ui-v3");
        assert!(payload.get("agentPreset").is_none());

        assert!(matches!(
            select_external_preset_for_create(
                &json!({"cwd": "/work", "agentPreset": "standard"}),
                Some(&verified)
            ),
            Err(DshA2uiError::PresetConflict { .. })
        ));
        assert!(matches!(
            select_external_preset_for_create(
                &payload,
                Some(&VerifiedExternalPreset {
                    preset_id: MINIMAL_PRESET_ID.to_owned(),
                    ..verified.clone()
                })
            ),
            Err(DshA2uiError::CompletePresetRejected(_))
        ));
        assert!(matches!(
            select_external_preset_for_create(
                &payload,
                Some(&VerifiedExternalPreset {
                    verified_digest_sha256: "not-a-digest".to_owned(),
                    ..verified
                })
            ),
            Err(DshA2uiError::ExternalPresetInvalid(_))
        ));
    }
}
