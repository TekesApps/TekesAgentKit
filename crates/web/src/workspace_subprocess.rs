//! Subprocess (`tekes-workspace-service`) and honest-unavailable `WorkspaceServiceEndpoint`
//! implementations shared by desktop hosts.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tekes_agent_contract::{
    Error, Result, WorkspaceMethod, WorkspaceServiceCapabilities, WorkspaceServiceEndpoint,
    require, validate_workspace_request, validate_workspace_response,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CONTROL_OUTPUT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_COMPLETE_FILE_STDOUT_BYTES: u64 = 128 * 1024 * 1024;
const MAX_STDERR_BYTES: u64 = 64 * 1024;

#[derive(Deserialize)]
struct HelperError {
    code: String,
    message: String,
}

#[derive(Deserialize)]
struct HelperEnvelope {
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<HelperError>,
}

/// Host-owned authority policy opt-in for local `tekes-workspace-service` mutations and
/// durable `turnChanges` queries. Defaults to disabled when omitted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubprocessAuthorityPolicy {
    pub state_root: PathBuf,
    pub allow_file_writes: bool,
    pub allowed_operations: Vec<String>,
}

/// Statically authorized local `WorkspaceServiceEndpoint` invoking `tekes-workspace-service`
/// as an isolated per-request subprocess confined to `registered_root`.
#[derive(Clone, Debug)]
pub struct SubprocessWorkspaceServiceEndpoint {
    connection_id: String,
    executable: PathBuf,
    registered_root: PathBuf,
    authority_file: Option<PathBuf>,
    authority_policy: Option<SubprocessAuthorityPolicy>,
    timeout: Duration,
}

impl SubprocessWorkspaceServiceEndpoint {
    pub fn new(
        connection_id: impl Into<String>,
        executable: impl Into<PathBuf>,
        registered_root: impl Into<PathBuf>,
        authority_file: Option<PathBuf>,
    ) -> Self {
        Self {
            connection_id: connection_id.into(),
            executable: executable.into(),
            registered_root: registered_root.into(),
            authority_file,
            authority_policy: None,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    pub fn with_authority_policy(mut self, policy: SubprocessAuthorityPolicy) -> Self {
        self.authority_policy = Some(policy);
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn registered_root(&self) -> &Path {
        &self.registered_root
    }

    fn capabilities_value(&self) -> Result<Value> {
        let mut methods = vec![
            "capabilities".to_owned(),
            "filesList".to_owned(),
            "filesSearch".to_owned(),
            "filesRead".to_owned(),
            "gitRepository".to_owned(),
            "gitStatus".to_owned(),
            "gitDiff".to_owned(),
            "gitBranches".to_owned(),
            "gitLog".to_owned(),
            "gitChangesNavigator".to_owned(),
        ];
        let (mutations, allowed_git_operations, turn_changes) = if self.authority_file.is_some() {
            methods.extend([
                "filesWrite".to_owned(),
                "gitChangeBranch".to_owned(),
                "gitCommit".to_owned(),
                "turnChanges".to_owned(),
            ]);
            (
                true,
                vec![
                    "branch.create".to_owned(),
                    "branch.switch".to_owned(),
                    "commit".to_owned(),
                ],
                true,
            )
        } else if let Some(policy) = &self.authority_policy {
            let has_branch = policy
                .allowed_operations
                .iter()
                .any(|op| op == "branch.create" || op == "branch.switch");
            let has_commit = policy.allowed_operations.iter().any(|op| op == "commit");
            let has_push = policy.allowed_operations.iter().any(|op| op == "push");
            if policy.allow_file_writes {
                methods.push("filesWrite".to_owned());
            }
            if has_branch {
                methods.push("gitChangeBranch".to_owned());
            }
            if has_commit {
                methods.push("gitCommit".to_owned());
            }
            if has_push {
                methods.push("gitPush".to_owned());
            }
            methods.push("turnChanges".to_owned());
            let mut_enabled = policy.allow_file_writes || has_branch || has_commit || has_push;
            (mut_enabled, policy.allowed_operations.clone(), true)
        } else {
            (false, Vec::new(), false)
        };
        Ok(serde_json::to_value(WorkspaceServiceCapabilities {
            version: 1,
            methods,
            mutations,
            allowed_git_operations: Some(allowed_git_operations),
            turn_changes,
        })?)
    }
}

struct EphemeralAuthorityGuard {
    path: PathBuf,
}

impl Drop for EphemeralAuthorityGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Discovers Git roots confined within canonical `registered_root`, inspecting `.` and up to
/// 512 non-hidden direct child directories to match `tekes-workspace-service` discovery rules.
pub(crate) fn discover_confined_git_roots(registered_root: &Path) -> std::io::Result<Vec<PathBuf>> {
    let canonical_root = registered_root.canonicalize()?;
    let mut roots = Vec::new();
    let has_git_marker = |dir: &Path| -> std::io::Result<bool> {
        match std::fs::symlink_metadata(dir.join(".git")) {
            Ok(_) => Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(err),
        }
    };
    let resolve_confined = |dir: &Path| -> Option<PathBuf> {
        let cand = dir.canonicalize().ok()?;
        cand.starts_with(&canonical_root).then_some(cand)
    };
    if has_git_marker(&canonical_root)?
        && let Some(cand) = resolve_confined(&canonical_root)
    {
        roots.push(cand);
    }
    let mut visited = 0usize;
    for entry in std::fs::read_dir(&canonical_root)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        if entry.file_type()?.is_dir() {
            visited += 1;
            if visited > 512 {
                break;
            }
            let child_path = entry.path();
            if has_git_marker(&child_path)?
                && let Some(cand) = resolve_confined(&child_path)
                && !roots.contains(&cand)
            {
                roots.push(cand);
            }
        }
    }
    roots.sort();
    Ok(roots)
}

fn write_ephemeral_authority_file(
    policy: &SubprocessAuthorityPolicy,
    registered_root: &Path,
) -> Result<EphemeralAuthorityGuard> {
    let canonical_root = registered_root
        .canonicalize()
        .map_err(|err| Error::Transport(format!("failed to canonicalize workspace root: {err}")))?;
    let state_root = if policy.state_root.is_absolute() {
        policy.state_root.clone()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| canonical_root.clone())
            .join(&policy.state_root)
    };
    std::fs::create_dir_all(&state_root)
        .map_err(|err| Error::Transport(format!("failed to create authority state root: {err}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&state_root, std::fs::Permissions::from_mode(0o700));
    }
    let authorities_dir = state_root.join("authorities");
    let mut dir_builder = std::fs::DirBuilder::new();
    dir_builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir_builder.mode(0o700);
    }
    dir_builder
        .create(&authorities_dir)
        .map_err(|err| Error::Transport(format!("failed to create authorities dir: {err}")))?;

    let git_roots = discover_confined_git_roots(&canonical_root)
        .map_err(|err| Error::Transport(format!("failed to discover git roots: {err}")))?;
    let payload = json!({
        "stateRoot": state_root,
        "allowFileWrites": policy.allow_file_writes,
        "workspaceRoots": [canonical_root],
        "allowedOperations": policy.allowed_operations,
        "allowedRepositoryRoots": git_roots,
    });
    let encoded = serde_json::to_vec(&payload)?;
    let path = authorities_dir.join(format!("auth-{}.json", uuid::Uuid::new_v4().simple()));
    let mut opts = std::fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&path)
        .map_err(|err| Error::Transport(format!("failed to create authority file: {err}")))?;
    file.write_all(&encoded)
        .and_then(|()| file.flush())
        .map_err(|err| Error::Transport(format!("failed to write authority file: {err}")))?;
    Ok(EphemeralAuthorityGuard { path })
}

async fn read_bounded(reader: impl AsyncRead + Unpin, maximum: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(maximum + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|err| Error::Transport(format!("workspace helper stream failed: {err}")))?;
    if bytes.len() as u64 > maximum {
        return Err(Error::Remote(json!({
            "code": "output-limit",
            "message": "Workspace service output exceeded limit"
        })));
    }
    Ok(bytes)
}

impl SubprocessWorkspaceServiceEndpoint {
    async fn invoke_helper(
        &self,
        method: WorkspaceMethod,
        payload: &Value,
        authority_override: Option<&Path>,
    ) -> Result<Value> {
        let complete_file =
            method == WorkspaceMethod::FilesRead && payload["maxBytes"].as_u64() == Some(0);
        let input = serde_json::to_vec(&json!({
            "method": method.name(),
            "request": payload,
        }))?;

        let mut cmd = Command::new(&self.executable);
        cmd.arg("--root").arg(&self.registered_root);
        if let Some(auth_file) = authority_override.or(self.authority_file.as_deref()) {
            cmd.arg("--authority-file").arg(auth_file);
        }
        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|err| {
                Error::Transport(format!(
                    "failed to launch workspace helper {}: {err}",
                    self.executable.display()
                ))
            })?;

        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::Transport("missing helper stdin pipe".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Transport("missing helper stdout pipe".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| Error::Transport("missing helper stderr pipe".into()))?;

        let stdout_cap = if complete_file {
            MAX_COMPLETE_FILE_STDOUT_BYTES
        } else {
            MAX_CONTROL_OUTPUT_BYTES
        };

        let outcome = tokio::time::timeout(self.timeout, async {
            tokio::try_join!(
                async move {
                    stdin.write_all(&input).await.map_err(|err| {
                        Error::Transport(format!("helper stdin write failed: {err}"))
                    })?;
                    stdin.shutdown().await.map_err(|err| {
                        Error::Transport(format!("helper stdin close failed: {err}"))
                    })?;
                    drop(stdin);
                    Ok::<_, Error>(())
                },
                read_bounded(stdout, stdout_cap),
                read_bounded(stderr, MAX_STDERR_BYTES),
                async {
                    child
                        .wait()
                        .await
                        .map_err(|err| Error::Transport(format!("helper wait failed: {err}")))
                },
            )
        })
        .await;

        let (_, stdout_bytes, stderr_bytes, exit) = match outcome {
            Ok(Ok(parts)) => parts,
            Ok(Err(err)) => return Err(err),
            Err(_) => return Err(Error::Timeout),
        };

        if !exit.success() {
            let stderr_text = String::from_utf8_lossy(&stderr_bytes);
            return Err(Error::Remote(json!({
                "code": "process-failed",
                "message": format!("Workspace helper exited {exit}: {}", stderr_text.trim()),
            })));
        }

        let envelope: HelperEnvelope = serde_json::from_slice(&stdout_bytes).map_err(|err| {
            Error::Protocol(format!("invalid workspace helper JSON response: {err}"))
        })?;
        if let Some(error) = envelope.error {
            return Err(Error::Remote(json!({
                "code": error.code,
                "message": error.message,
            })));
        }
        let value = envelope
            .result
            .ok_or_else(|| Error::Protocol("workspace helper returned empty response".into()))?;
        validate_workspace_response(method, payload, &value)?;
        Ok(value)
    }
}

#[async_trait]
impl WorkspaceServiceEndpoint for SubprocessWorkspaceServiceEndpoint {
    fn connection_id(&self) -> &str {
        &self.connection_id
    }

    async fn call(&self, method: WorkspaceMethod, payload: Value, rpc_id: &str) -> Result<Value> {
        validate_workspace_request(method, &payload)?;
        require(
            !rpc_id.is_empty() && rpc_id.len() <= 4096,
            "invalid workspace RPC identity",
        )?;
        if method == WorkspaceMethod::Capabilities {
            let caps = self.capabilities_value()?;
            validate_workspace_response(method, &payload, &caps)?;
            return Ok(caps);
        }

        let needs_authority = method.is_mutation() || method == WorkspaceMethod::TurnChanges;
        let _ephemeral_guard = if needs_authority
            && self.authority_file.is_none()
            && let Some(policy) = &self.authority_policy
        {
            Some(write_ephemeral_authority_file(
                policy,
                &self.registered_root,
            )?)
        } else {
            None
        };
        let authority_override = _ephemeral_guard.as_ref().map(|g| g.path.as_path());

        let value = self
            .invoke_helper(method, &payload, authority_override)
            .await?;

        // Worker records durable turn edits keyed by `workspaceId = session_id` under
        // `<kernel_data_root>/workspace-service`. Retry once with that key when an external
        // UI workspaceId yields `unobserved`.
        if method == WorkspaceMethod::TurnChanges
            && value["state"] == "unobserved"
            && let Some(session_id) = payload["sessionId"].as_str()
            && payload["workspaceId"].as_str() != Some(session_id)
        {
            let mut retry_payload = payload.clone();
            retry_payload["workspaceId"] = Value::String(session_id.to_owned());
            return self
                .invoke_helper(method, &retry_payload, authority_override)
                .await;
        }

        Ok(value)
    }
}

/// Honest `WorkspaceServiceEndpoint` used when the configured project or Host cannot serve
/// workspace files (missing path, unconfigured harness, offline/disconnected host).
/// Never fabricates demo files or falls back to local disk on remote failures.
#[derive(Clone, Debug)]
pub struct UnavailableWorkspaceServiceEndpoint {
    connection_id: String,
    code: String,
    message: String,
}

impl UnavailableWorkspaceServiceEndpoint {
    pub fn new(
        connection_id: impl Into<String>,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            connection_id: connection_id.into(),
            code: code.into(),
            message: message.into(),
        }
    }
}

#[async_trait]
impl WorkspaceServiceEndpoint for UnavailableWorkspaceServiceEndpoint {
    fn connection_id(&self) -> &str {
        &self.connection_id
    }

    async fn call(&self, method: WorkspaceMethod, payload: Value, rpc_id: &str) -> Result<Value> {
        validate_workspace_request(method, &payload)?;
        require(
            !rpc_id.is_empty() && rpc_id.len() <= 4096,
            "invalid workspace RPC identity",
        )?;
        if matches!(self.code.as_str(), "disconnected" | "offline") {
            return Err(Error::Transport(self.message.clone()));
        }
        Err(Error::Remote(json!({
            "code": self.code,
            "message": self.message,
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn read_only_default_has_no_mutations_and_policy_enables_allowed_ops() {
        let ro = SubprocessWorkspaceServiceEndpoint::new(
            "local-ro",
            "/nonexistent/tekes-workspace-service",
            "/tmp",
            None,
        );
        let ro_caps: WorkspaceServiceCapabilities = serde_json::from_value(
            ro.call(WorkspaceMethod::Capabilities, json!({}), "caps-ro")
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(!ro_caps.mutations);
        assert!(!ro_caps.turn_changes);
        assert_eq!(ro_caps.allowed_git_operations, Some(Vec::new()));
        assert!(ro_caps.supports(WorkspaceMethod::GitStatus));
        assert!(ro_caps.supports(WorkspaceMethod::GitChangesNavigator));
        assert!(!ro_caps.supports(WorkspaceMethod::GitCommit));
        assert!(!ro_caps.supports(WorkspaceMethod::GitChangeBranch));

        let rw = SubprocessWorkspaceServiceEndpoint::new(
            "local-rw",
            "/nonexistent/tekes-workspace-service",
            "/tmp",
            None,
        )
        .with_authority_policy(SubprocessAuthorityPolicy {
            state_root: PathBuf::from("/tmp/wse-state"),
            allow_file_writes: false,
            allowed_operations: vec![
                "branch.create".into(),
                "branch.switch".into(),
                "commit".into(),
            ],
        });
        let rw_caps: WorkspaceServiceCapabilities = serde_json::from_value(
            rw.call(WorkspaceMethod::Capabilities, json!({}), "caps-rw")
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(rw_caps.mutations);
        assert!(rw_caps.turn_changes);
        assert!(rw_caps.supports(WorkspaceMethod::GitCommit));
        assert!(rw_caps.supports(WorkspaceMethod::GitChangeBranch));
        assert!(rw_caps.supports(WorkspaceMethod::TurnChanges));
        assert!(!rw_caps.supports(WorkspaceMethod::FilesWrite));
    }

    #[test]
    fn discover_confined_git_roots_finds_root_and_non_hidden_children() {
        let unique = uuid::Uuid::new_v4().simple().to_string();
        let dir = std::env::temp_dir().join(format!("tekes-git-roots-{unique}"));
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::create_dir_all(dir.join("sub-repo").join(".git")).unwrap();
        std::fs::create_dir_all(dir.join(".hidden-repo").join(".git")).unwrap();
        std::fs::create_dir_all(dir.join("plain-dir")).unwrap();

        let found = discover_confined_git_roots(&dir).unwrap();
        let canonical_dir = dir.canonicalize().unwrap();
        assert_eq!(
            found,
            vec![canonical_dir.clone(), canonical_dir.join("sub-repo")]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
