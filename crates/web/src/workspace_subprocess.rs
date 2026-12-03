//! Subprocess (`tekes-workspace-service`) and honest-unavailable `WorkspaceServiceEndpoint`
//! implementations shared by desktop hosts.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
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

/// Statically authorized local `WorkspaceServiceEndpoint` invoking `tekes-workspace-service`
/// as an isolated per-request subprocess confined to `registered_root`.
#[derive(Clone, Debug)]
pub struct SubprocessWorkspaceServiceEndpoint {
    connection_id: String,
    executable: PathBuf,
    registered_root: PathBuf,
    authority_file: Option<PathBuf>,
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
            timeout: DEFAULT_TIMEOUT,
        }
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
        let mutations = self.authority_file.is_some();
        if mutations {
            methods.extend([
                "filesWrite".to_owned(),
                "gitChangeBranch".to_owned(),
                "gitCommit".to_owned(),
                "turnChanges".to_owned(),
            ]);
        }
        Ok(serde_json::to_value(WorkspaceServiceCapabilities {
            version: 1,
            methods,
            mutations,
            allowed_git_operations: Some(if mutations {
                vec!["branch".to_owned(), "commit".to_owned()]
            } else {
                Vec::new()
            }),
            turn_changes: mutations,
        })?)
    }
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

        let complete_file =
            method == WorkspaceMethod::FilesRead && payload["maxBytes"].as_u64() == Some(0);
        let input = serde_json::to_vec(&json!({
            "method": method.name(),
            "request": payload,
        }))?;

        let mut cmd = Command::new(&self.executable);
        cmd.arg("--root").arg(&self.registered_root);
        if let Some(auth_file) = &self.authority_file {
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
        validate_workspace_response(method, &payload, &value)?;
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
