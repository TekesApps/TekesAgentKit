//! Subprocess (`tekes-workspace-service`) and honest-unavailable `WorkspaceServiceEndpoint`
//! implementations shared by desktop hosts.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tekes_agent_contract::{
    Error, Result, WorkspaceMethod, WorkspaceServiceCapabilities, WorkspaceServiceEndpoint,
    require, validate_workspace_request, validate_workspace_response,
};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_GIT_ROOTS_CACHE_TTL: Duration = Duration::from_secs(30);
const MAX_DEFAULT_REQUEST_BYTES: usize = 1024 * 1024;
const MAX_WRITE_REQUEST_BYTES: usize = 8 * 1024 * 1024;
const MAX_CONTROL_OUTPUT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_COMPLETE_FILE_STDOUT_BYTES: u64 = 128 * 1024 * 1024;
const MAX_STDERR_BYTES: usize = 64 * 1024;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ServeMode {
    Persistent,
    OneShotFallback,
}

struct PersistentAuthorityState {
    canonical_root: PathBuf,
    state_root: PathBuf,
    file_path: PathBuf,
    git_roots: Vec<PathBuf>,
    discovered_at: Instant,
    invalidated: bool,
}

struct ServeWorker {
    child: Child,
    pid: Option<u32>,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    stderr_buf: Arc<Mutex<Vec<u8>>>,
    stderr_task: tokio::task::JoinHandle<()>,
    served_responses: u64,
}

impl Drop for ServeWorker {
    fn drop(&mut self) {
        self.stderr_task.abort();
        if let Some(pid) = self.pid {
            kill_process_group(pid);
        }
        let _ = self.child.start_kill();
    }
}

struct SessionCoordinator {
    executable: PathBuf,
    registered_root: PathBuf,
    authority_file: Option<PathBuf>,
    authority_policy: Option<SubprocessAuthorityPolicy>,
    timeout: Duration,
    git_roots_cache_ttl: Duration,
    serve_mode: Mutex<ServeMode>,
    authority_state: Mutex<Option<PersistentAuthorityState>>,
    worker: tokio::sync::Mutex<Option<ServeWorker>>,
}

impl std::fmt::Debug for SessionCoordinator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionCoordinator")
            .field("executable", &self.executable)
            .field("registered_root", &self.registered_root)
            .field("authority_file", &self.authority_file)
            .field("authority_policy", &self.authority_policy)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl Drop for SessionCoordinator {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.worker.try_lock() {
            drop(guard.take());
        }
        if let Ok(mut auth) = self.authority_state.lock()
            && let Some(state) = auth.take()
        {
            let _ = std::fs::remove_file(&state.file_path);
        }
    }
}

/// Statically authorized local `WorkspaceServiceEndpoint` invoking `tekes-workspace-service`
/// via a persistent `--serve` NDJSON session (with automatic one-shot fallback when `--serve`
/// is unsupported), confined to `registered_root`.
#[derive(Clone, Debug)]
pub struct SubprocessWorkspaceServiceEndpoint {
    connection_id: String,
    coordinator: Arc<SessionCoordinator>,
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
            coordinator: Arc::new(SessionCoordinator {
                executable: executable.into(),
                registered_root: registered_root.into(),
                authority_file,
                authority_policy: None,
                timeout: DEFAULT_TIMEOUT,
                git_roots_cache_ttl: DEFAULT_GIT_ROOTS_CACHE_TTL,
                serve_mode: Mutex::new(ServeMode::Persistent),
                authority_state: Mutex::new(None),
                worker: tokio::sync::Mutex::new(None),
            }),
        }
    }

    pub fn with_authority_policy(mut self, policy: SubprocessAuthorityPolicy) -> Self {
        self.coordinator = Arc::new(SessionCoordinator {
            executable: self.coordinator.executable.clone(),
            registered_root: self.coordinator.registered_root.clone(),
            authority_file: self.coordinator.authority_file.clone(),
            authority_policy: Some(policy),
            timeout: self.coordinator.timeout,
            git_roots_cache_ttl: self.coordinator.git_roots_cache_ttl,
            serve_mode: Mutex::new(ServeMode::Persistent),
            authority_state: Mutex::new(None),
            worker: tokio::sync::Mutex::new(None),
        });
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.coordinator = Arc::new(SessionCoordinator {
            executable: self.coordinator.executable.clone(),
            registered_root: self.coordinator.registered_root.clone(),
            authority_file: self.coordinator.authority_file.clone(),
            authority_policy: self.coordinator.authority_policy.clone(),
            timeout,
            git_roots_cache_ttl: self.coordinator.git_roots_cache_ttl,
            serve_mode: Mutex::new(ServeMode::Persistent),
            authority_state: Mutex::new(None),
            worker: tokio::sync::Mutex::new(None),
        });
        self
    }

    #[cfg(test)]
    fn with_git_roots_cache_ttl(mut self, ttl: Duration) -> Self {
        self.coordinator = Arc::new(SessionCoordinator {
            executable: self.coordinator.executable.clone(),
            registered_root: self.coordinator.registered_root.clone(),
            authority_file: self.coordinator.authority_file.clone(),
            authority_policy: self.coordinator.authority_policy.clone(),
            timeout: self.coordinator.timeout,
            git_roots_cache_ttl: ttl,
            serve_mode: Mutex::new(ServeMode::Persistent),
            authority_state: Mutex::new(None),
            worker: tokio::sync::Mutex::new(None),
        });
        self
    }

    /// Explicitly marks the cached confined Git roots stale so the next authority-backed call
    /// refreshes discovery and rotates the worker authority if roots changed.
    pub fn invalidate_git_roots_cache(&self) {
        self.coordinator.invalidate_git_roots_cache();
    }

    pub fn executable(&self) -> &Path {
        &self.coordinator.executable
    }

    pub fn registered_root(&self) -> &Path {
        &self.coordinator.registered_root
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
        let (mutations, allowed_git_operations, turn_changes) =
            if self.coordinator.authority_file.is_some() {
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
            } else if let Some(policy) = &self.coordinator.authority_policy {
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

fn kill_process_group(pid: u32) {
    #[cfg(unix)]
    {
        // Terminate the process group synchronously without `unsafe`.
        let _ = std::process::Command::new("/bin/kill")
            .arg("-KILL")
            .arg(format!("-{pid}"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(unix))]
    let _ = pid;
}

struct KillGroupOnDrop {
    pid: Option<u32>,
    armed: bool,
}

impl KillGroupOnDrop {
    fn new(pid: Option<u32>) -> Self {
        Self { pid, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for KillGroupOnDrop {
    fn drop(&mut self) {
        if self.armed
            && let Some(pid) = self.pid
        {
            kill_process_group(pid);
        }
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

fn prepare_authority_dirs(
    policy: &SubprocessAuthorityPolicy,
    registered_root: &Path,
) -> Result<(PathBuf, PathBuf, PathBuf)> {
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
    Ok((canonical_root, state_root, authorities_dir))
}

fn write_authority_payload(
    path: &Path,
    state_root: &Path,
    canonical_root: &Path,
    policy: &SubprocessAuthorityPolicy,
    git_roots: &[PathBuf],
    create_new: bool,
) -> Result<()> {
    let payload = json!({
        "stateRoot": state_root,
        "allowFileWrites": policy.allow_file_writes,
        "workspaceRoots": [canonical_root],
        "allowedOperations": policy.allowed_operations,
        "allowedRepositoryRoots": git_roots,
    });
    let encoded = serde_json::to_vec(&payload)?;
    if create_new {
        let mut opts = std::fs::OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(path)
            .map_err(|err| Error::Transport(format!("failed to create authority file: {err}")))?;
        file.write_all(&encoded)
            .and_then(|()| file.flush())
            .map_err(|err| Error::Transport(format!("failed to write authority file: {err}")))?;
    } else {
        let tmp_path = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4().simple()));
        let mut opts = std::fs::OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path).map_err(|err| {
            Error::Transport(format!("failed to create authority temp file: {err}"))
        })?;
        if let Err(err) = file.write_all(&encoded).and_then(|()| file.flush()) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(Error::Transport(format!(
                "failed to write authority file: {err}"
            )));
        }
        drop(file);
        if let Err(err) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(Error::Transport(format!(
                "failed to replace authority file: {err}"
            )));
        }
    }
    Ok(())
}

fn prepare_request(method: WorkspaceMethod, payload: &Value) -> Result<(Vec<u8>, bool, u64)> {
    let complete_file =
        method == WorkspaceMethod::FilesRead && payload["maxBytes"].as_u64() == Some(0);
    let input = serde_json::to_vec(&json!({
        "method": method.name(),
        "request": payload,
    }))?;
    let request_cap = if method == WorkspaceMethod::FilesWrite {
        MAX_WRITE_REQUEST_BYTES
    } else {
        MAX_DEFAULT_REQUEST_BYTES
    };
    if input.len() > request_cap {
        return Err(Error::Remote(json!({
            "code": "invalid-request",
            "message": "Request too large",
        })));
    }
    let stdout_cap = if complete_file {
        MAX_COMPLETE_FILE_STDOUT_BYTES
    } else {
        MAX_CONTROL_OUTPUT_BYTES
    };
    Ok((input, complete_file, stdout_cap))
}

fn decode_helper_envelope(method: WorkspaceMethod, payload: &Value, bytes: &[u8]) -> Result<Value> {
    let envelope: HelperEnvelope = serde_json::from_slice(bytes)
        .map_err(|err| Error::Protocol(format!("invalid workspace helper JSON response: {err}")))?;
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

enum ReadLineFailure {
    Eof,
    OutputLimit,
    Io(std::io::Error),
}

async fn read_line_bounded<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    maximum: u64,
) -> std::result::Result<Vec<u8>, ReadLineFailure> {
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf().await.map_err(ReadLineFailure::Io)?;
        if available.is_empty() {
            return Err(ReadLineFailure::Eof);
        }
        let (done, take) = match available.iter().position(|&b| b == b'\n') {
            Some(pos) => (true, pos + 1),
            None => (false, available.len()),
        };
        if (line.len() + take) as u64 > maximum + 1 {
            return Err(ReadLineFailure::OutputLimit);
        }
        line.extend_from_slice(&available[..take]);
        reader.consume(take);
        if done {
            break;
        }
    }
    if line.last() == Some(&b'\n') {
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
    }
    if line.len() as u64 > maximum {
        return Err(ReadLineFailure::OutputLimit);
    }
    Ok(line)
}

fn is_serve_unsupported(status: Option<std::process::ExitStatus>, stderr: &[u8]) -> bool {
    let code = status.and_then(|s| s.code());
    if matches!(code, Some(64 | 2)) {
        return true;
    }
    let lower = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    code.is_some_and(|c| c != 0)
        && (lower.contains("--serve")
            || lower.contains("usage:")
            || lower.contains("unknown option")
            || lower.contains("unrecognized option")
            || lower.contains("unexpected argument"))
}

fn is_git_mutation(method: WorkspaceMethod) -> bool {
    matches!(
        method,
        WorkspaceMethod::GitCommit | WorkspaceMethod::GitChangeBranch | WorkspaceMethod::GitPush
    )
}

fn is_git_or_authority_method(method: WorkspaceMethod) -> bool {
    matches!(
        method,
        WorkspaceMethod::GitRepository
            | WorkspaceMethod::GitStatus
            | WorkspaceMethod::GitDiff
            | WorkspaceMethod::GitBranches
            | WorkspaceMethod::GitLog
            | WorkspaceMethod::GitChangesNavigator
            | WorkspaceMethod::GitChangeBranch
            | WorkspaceMethod::GitCommit
            | WorkspaceMethod::GitPush
            | WorkspaceMethod::TurnChanges
    )
}

impl SessionCoordinator {
    fn invalidate_git_roots_cache(&self) {
        if let Ok(mut guard) = self.authority_state.lock()
            && let Some(state) = guard.as_mut()
        {
            state.invalidated = true;
        }
    }

    fn ensure_authority_file(&self, refresh_if_needed: bool) -> Result<(Option<PathBuf>, bool)> {
        if let Some(explicit) = &self.authority_file {
            return Ok((Some(explicit.clone()), false));
        }
        let Some(policy) = &self.authority_policy else {
            return Ok((None, false));
        };

        let mut guard = self
            .authority_state
            .lock()
            .expect("authority state mutex poisoned");
        if let Some(state) = guard.as_mut() {
            let needs_refresh = refresh_if_needed
                && (state.invalidated || state.discovered_at.elapsed() >= self.git_roots_cache_ttl);
            if needs_refresh {
                let new_roots =
                    discover_confined_git_roots(&state.canonical_root).map_err(|err| {
                        Error::Transport(format!("failed to discover git roots: {err}"))
                    })?;
                state.discovered_at = Instant::now();
                state.invalidated = false;
                if new_roots != state.git_roots {
                    write_authority_payload(
                        &state.file_path,
                        &state.state_root,
                        &state.canonical_root,
                        policy,
                        &new_roots,
                        false,
                    )?;
                    state.git_roots = new_roots;
                    return Ok((Some(state.file_path.clone()), true));
                }
            }
            return Ok((Some(state.file_path.clone()), false));
        }

        let (canonical_root, state_root, authorities_dir) =
            prepare_authority_dirs(policy, &self.registered_root)?;
        let git_roots = discover_confined_git_roots(&canonical_root)
            .map_err(|err| Error::Transport(format!("failed to discover git roots: {err}")))?;
        let path = authorities_dir.join(format!("auth-{}.json", uuid::Uuid::new_v4().simple()));
        write_authority_payload(
            &path,
            &state_root,
            &canonical_root,
            policy,
            &git_roots,
            true,
        )?;
        *guard = Some(PersistentAuthorityState {
            canonical_root,
            state_root,
            file_path: path.clone(),
            git_roots,
            discovered_at: Instant::now(),
            invalidated: false,
        });
        Ok((Some(path), false))
    }

    fn spawn_serve_worker(&self, authority_path: Option<&Path>) -> Result<ServeWorker> {
        let mut cmd = Command::new(&self.executable);
        cmd.arg("--root").arg(&self.registered_root);
        if let Some(auth_file) = authority_path {
            cmd.arg("--authority-file").arg(auth_file);
        }
        cmd.arg("--serve");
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

        let pid = child.id();
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::Transport("missing helper stdin pipe".into()))?;
        let stdout = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| Error::Transport("missing helper stdout pipe".into()))?,
        );
        let mut stderr = child
            .stderr
            .take()
            .ok_or_else(|| Error::Transport("missing helper stderr pipe".into()))?;
        let stderr_buf = Arc::new(Mutex::new(Vec::new()));
        let stderr_capture = Arc::clone(&stderr_buf);
        let stderr_task = tokio::spawn(async move {
            let mut chunk = [0_u8; 4096];
            loop {
                match stderr.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Ok(mut buf) = stderr_capture.lock() {
                            let remaining = MAX_STDERR_BYTES.saturating_sub(buf.len());
                            if remaining > 0 {
                                let take = n.min(remaining);
                                buf.extend_from_slice(&chunk[..take]);
                            }
                        }
                    }
                }
            }
        });

        Ok(ServeWorker {
            child,
            pid,
            stdin: Some(stdin),
            stdout,
            stderr_buf,
            stderr_task,
            served_responses: 0,
        })
    }

    async fn retire_worker(mut worker: ServeWorker) -> (Option<std::process::ExitStatus>, Vec<u8>) {
        drop(worker.stdin.take());
        let status =
            match tokio::time::timeout(Duration::from_millis(200), worker.child.wait()).await {
                Ok(Ok(status)) => Some(status),
                _ => {
                    if let Some(pid) = worker.pid {
                        kill_process_group(pid);
                    }
                    let _ = worker.child.kill().await;
                    worker.child.wait().await.ok()
                }
            };
        let _ = tokio::time::timeout(Duration::from_millis(50), &mut worker.stderr_task).await;
        worker.stderr_task.abort();
        let stderr = worker
            .stderr_buf
            .lock()
            .map(|b| b.clone())
            .unwrap_or_default();
        (status, stderr)
    }

    async fn call_persistent(
        &self,
        method: WorkspaceMethod,
        payload: &Value,
        authority_path: Option<&Path>,
        authority_rotated: bool,
    ) -> std::result::Result<Value, PersistentAttemptFailure> {
        let (mut input, _complete_file, stdout_cap) =
            prepare_request(method, payload).map_err(PersistentAttemptFailure::Fatal)?;
        input.push(b'\n');

        let mut guard = self.worker.lock().await;
        if authority_rotated && let Some(old) = guard.take() {
            Self::retire_worker(old).await;
        }
        if let Some(existing) = guard.as_mut()
            && matches!(existing.child.try_wait(), Ok(Some(_)))
            && let Some(dead) = guard.take()
        {
            Self::retire_worker(dead).await;
        }

        let mut worker = match guard.take() {
            Some(worker) => worker,
            None => self
                .spawn_serve_worker(authority_path)
                .map_err(PersistentAttemptFailure::Fatal)?,
        };

        let mut group_guard = KillGroupOnDrop::new(worker.pid);
        let outcome = tokio::time::timeout(self.timeout, async {
            let stdin = worker.stdin.as_mut().expect("active worker stdin");
            if let Err(err) = stdin.write_all(&input).await {
                return Err(ServeIoError::Write(err));
            }
            if let Err(err) = stdin.flush().await {
                return Err(ServeIoError::Write(err));
            }
            read_line_bounded(&mut worker.stdout, stdout_cap)
                .await
                .map_err(ServeIoError::Read)
        })
        .await;

        match outcome {
            Ok(Ok(line)) => {
                group_guard.disarm();
                match decode_helper_envelope(method, payload, &line) {
                    Ok(value) => {
                        worker.served_responses = worker.served_responses.saturating_add(1);
                        *guard = Some(worker);
                        Ok(value)
                    }
                    Err(err) => {
                        let was_first = worker.served_responses == 0;
                        let (status, stderr) = Self::retire_worker(worker).await;
                        if was_first && is_serve_unsupported(status, &stderr) {
                            return Err(PersistentAttemptFailure::UnsupportedServe);
                        }
                        Err(PersistentAttemptFailure::Fatal(err))
                    }
                }
            }
            Ok(Err(ServeIoError::Read(ReadLineFailure::OutputLimit))) => {
                group_guard.disarm();
                Self::retire_worker(worker).await;
                Err(PersistentAttemptFailure::Fatal(Error::Remote(json!({
                    "code": "output-limit",
                    "message": "Workspace service output exceeded limit"
                }))))
            }
            Ok(Err(err)) => {
                group_guard.disarm();
                let was_first = worker.served_responses == 0;
                let (status, stderr) = Self::retire_worker(worker).await;
                if was_first && is_serve_unsupported(status, &stderr) {
                    return Err(PersistentAttemptFailure::UnsupportedServe);
                }
                let message = match err {
                    ServeIoError::Write(ref io) => format!("helper stdin write failed: {io}"),
                    ServeIoError::Read(ReadLineFailure::Io(ref io)) => {
                        format!("workspace helper stream failed: {io}")
                    }
                    ServeIoError::Read(ReadLineFailure::Eof) => {
                        let stderr_text = String::from_utf8_lossy(&stderr);
                        let trimmed = stderr_text.trim();
                        match status {
                            Some(exit) if trimmed.is_empty() => {
                                format!("Workspace helper exited {exit}")
                            }
                            Some(exit) => format!("Workspace helper exited {exit}: {trimmed}"),
                            None if trimmed.is_empty() => {
                                "Workspace helper exited unexpectedly".to_owned()
                            }
                            None => format!("Workspace helper exited unexpectedly: {trimmed}"),
                        }
                    }
                    ServeIoError::Read(ReadLineFailure::OutputLimit) => unreachable!(),
                };
                if matches!(err, ServeIoError::Read(ReadLineFailure::Eof)) {
                    Err(PersistentAttemptFailure::Fatal(Error::Remote(json!({
                        "code": "process-failed",
                        "message": message,
                    }))))
                } else {
                    Err(PersistentAttemptFailure::Fatal(Error::Transport(message)))
                }
            }
            Err(_) => {
                group_guard.disarm();
                Self::retire_worker(worker).await;
                Err(PersistentAttemptFailure::Fatal(Error::Timeout))
            }
        }
    }

    async fn invoke_oneshot(
        &self,
        method: WorkspaceMethod,
        payload: &Value,
        authority_override: Option<&Path>,
    ) -> Result<Value> {
        let (input, _complete_file, stdout_cap) = prepare_request(method, payload)?;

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

        let mut group_guard = KillGroupOnDrop::new(child.id());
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
                read_bounded(stderr, MAX_STDERR_BYTES as u64),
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
            Ok(Ok(parts)) => {
                group_guard.disarm();
                parts
            }
            Ok(Err(err)) => {
                drop(group_guard);
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err(err);
            }
            Err(_) => {
                drop(group_guard);
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err(Error::Timeout);
            }
        };

        if !exit.success() {
            let stderr_text = String::from_utf8_lossy(&stderr_bytes);
            return Err(Error::Remote(json!({
                "code": "process-failed",
                "message": format!("Workspace helper exited {exit}: {}", stderr_text.trim()),
            })));
        }

        decode_helper_envelope(method, payload, &stdout_bytes)
    }

    async fn call_helper(&self, method: WorkspaceMethod, payload: &Value) -> Result<Value> {
        let needs_authority = method.is_mutation() || method == WorkspaceMethod::TurnChanges;
        let (authority_path, authority_rotated) = self.ensure_authority_file(needs_authority)?;
        let mode = *self.serve_mode.lock().expect("serve mode mutex poisoned");
        let result = match mode {
            ServeMode::Persistent => {
                match self
                    .call_persistent(
                        method,
                        payload,
                        authority_path.as_deref(),
                        authority_rotated,
                    )
                    .await
                {
                    Ok(value) => Ok(value),
                    Err(PersistentAttemptFailure::UnsupportedServe) => {
                        *self.serve_mode.lock().expect("serve mode mutex poisoned") =
                            ServeMode::OneShotFallback;
                        let oneshot_authority = if needs_authority {
                            authority_path.as_deref()
                        } else {
                            self.authority_file.as_deref()
                        };
                        self.invoke_oneshot(method, payload, oneshot_authority)
                            .await
                    }
                    Err(PersistentAttemptFailure::Fatal(err)) => Err(err),
                }
            }
            ServeMode::OneShotFallback => {
                let oneshot_authority = if needs_authority {
                    authority_path.as_deref()
                } else {
                    self.authority_file.as_deref()
                };
                self.invoke_oneshot(method, payload, oneshot_authority)
                    .await
            }
        };

        if is_git_mutation(method) || (result.is_err() && is_git_or_authority_method(method)) {
            self.invalidate_git_roots_cache();
        }
        result
    }
}

enum ServeIoError {
    Write(std::io::Error),
    Read(ReadLineFailure),
}

enum PersistentAttemptFailure {
    UnsupportedServe,
    Fatal(Error),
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

        let value = self.coordinator.call_helper(method, &payload).await?;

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
            return self.coordinator.call_helper(method, &retry_payload).await;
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
    use std::os::unix::fs::PermissionsExt;

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let unique = uuid::Uuid::new_v4().simple().to_string();
            let path = std::env::temp_dir().join(format!("{prefix}-{unique}"));
            std::fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn write_executable_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn is_process_alive(pid: i32) -> bool {
        std::process::Command::new("/bin/kill")
            .arg("-0")
            .arg(pid.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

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
        let dir = TempDirGuard::new("tekes-git-roots");
        std::fs::create_dir_all(dir.path.join(".git")).unwrap();
        std::fs::create_dir_all(dir.path.join("sub-repo").join(".git")).unwrap();
        std::fs::create_dir_all(dir.path.join(".hidden-repo").join(".git")).unwrap();
        std::fs::create_dir_all(dir.path.join("plain-dir")).unwrap();

        let found = discover_confined_git_roots(&dir.path).unwrap();
        let canonical_dir = dir.path.canonicalize().unwrap();
        assert_eq!(
            found,
            vec![canonical_dir.clone(), canonical_dir.join("sub-repo")]
        );
    }

    #[tokio::test]
    async fn persistent_serve_reuses_single_spawn_across_multiple_rpcs() {
        let tmp = TempDirGuard::new("tekes-wse-reuse");
        let spawn_log = tmp.path.join("spawns.log");
        let helper = write_executable_script(
            &tmp.path,
            "mock-serve.py",
            &format!(
                r#"#!/usr/bin/env python3
import json, sys
if "--serve" not in sys.argv:
    sys.stderr.write("expected --serve\n")
    sys.exit(64)
with open({spawn_log:?}, "a") as f:
    f.write("spawn\n")
for raw in sys.stdin:
    req = json.loads(raw)
    m = req["method"]
    p = req["request"]
    if m == "filesList":
        out = {{"result": {{"workspaceId": p["workspaceId"], "path": p.get("path", ""), "entries": [], "truncated": False}}}}
    elif m == "gitStatus":
        out = {{"result": {{"repositoryRoot": "/tmp", "dirty": False}}}}
    else:
        out = {{"result": {{"sessionId": p["sessionId"], "turnId": p["turnId"], "state": "observed"}}}}
    sys.stdout.write(json.dumps(out) + "\n")
    sys.stdout.flush()
"#,
                spawn_log = spawn_log.to_string_lossy().as_ref()
            ),
        );

        let endpoint = SubprocessWorkspaceServiceEndpoint::new("reuse", &helper, &tmp.path, None);
        for idx in 0..4 {
            let res = endpoint
                .call(
                    WorkspaceMethod::FilesList,
                    json!({"workspaceId": "w1", "path": ""}),
                    &format!("list-{idx}"),
                )
                .await
                .unwrap();
            assert_eq!(res["workspaceId"], "w1");
        }
        let git = endpoint
            .call(
                WorkspaceMethod::GitStatus,
                json!({"workspaceId": "w1", "repositoryPath": "."}),
                "git-1",
            )
            .await
            .unwrap();
        assert_eq!(git["dirty"], false);

        let spawns = std::fs::read_to_string(&spawn_log).unwrap();
        assert_eq!(spawns.lines().count(), 1);
    }

    #[tokio::test]
    async fn persistent_serve_auto_respawns_on_unexpected_eof_and_idle_exit() {
        let tmp = TempDirGuard::new("tekes-wse-respawn");
        let spawn_log = tmp.path.join("spawns.log");
        let pid_file = tmp.path.join("worker.pid");
        let helper = write_executable_script(
            &tmp.path,
            "mock-crash.py",
            &format!(
                r#"#!/usr/bin/env python3
import json, os, sys
if "--serve" not in sys.argv:
    sys.exit(64)
with open({spawn_log:?}, "a") as f:
    f.write("spawn\n")
with open({spawn_log:?}, "r") as f:
    spawn_num = len(f.readlines())
with open({pid_file:?}, "w") as f:
    f.write(str(os.getpid()))
call_num = 0
for raw in sys.stdin:
    call_num += 1
    req = json.loads(raw)
    p = req["request"]
    if spawn_num == 1 and call_num == 2:
        sys.stderr.write("simulated crash\n")
        sys.stderr.flush()
        sys.exit(1)
    out = {{"result": {{"workspaceId": p["workspaceId"], "path": str(spawn_num), "entries": [], "truncated": False}}}}
    sys.stdout.write(json.dumps(out) + "\n")
    sys.stdout.flush()
"#,
                spawn_log = spawn_log.to_string_lossy().as_ref(),
                pid_file = pid_file.to_string_lossy().as_ref(),
            ),
        );

        let endpoint = SubprocessWorkspaceServiceEndpoint::new("respawn", &helper, &tmp.path, None);
        let first = endpoint
            .call(
                WorkspaceMethod::FilesList,
                json!({"workspaceId": "w", "path": ""}),
                "c1",
            )
            .await
            .unwrap();
        assert_eq!(first["path"], "1");

        // Second call crashes mid-request -> returns process-failed error.
        let err = endpoint
            .call(
                WorkspaceMethod::FilesList,
                json!({"workspaceId": "w", "path": ""}),
                "c2",
            )
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Remote(v) if v["code"] == "process-failed"));

        // Third call auto-respawns worker #2 and succeeds.
        let third = endpoint
            .call(
                WorkspaceMethod::FilesList,
                json!({"workspaceId": "w", "path": ""}),
                "c3",
            )
            .await
            .unwrap();
        assert_eq!(third["path"], "2");

        // Kill worker #2 externally while idle between calls, then verify call 4 respawns worker #3 seamlessly.
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let _ = std::process::Command::new("/bin/kill")
            .arg("-KILL")
            .arg(pid.to_string())
            .status();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let fourth = endpoint
            .call(
                WorkspaceMethod::FilesList,
                json!({"workspaceId": "w", "path": ""}),
                "c4",
            )
            .await
            .unwrap();
        assert_eq!(fourth["path"], "3");
        assert_eq!(
            std::fs::read_to_string(&spawn_log).unwrap().lines().count(),
            3
        );
    }

    #[tokio::test]
    async fn persistent_serve_falls_back_to_oneshot_when_serve_is_unsupported() {
        let tmp = TempDirGuard::new("tekes-wse-fallback");
        let mode_log = tmp.path.join("modes.log");
        let helper = write_executable_script(
            &tmp.path,
            "mock-legacy.py",
            &format!(
                r#"#!/usr/bin/env python3
import json, sys
if "--serve" in sys.argv:
    with open({mode_log:?}, "a") as f:
        f.write("serve-rejected\n")
    sys.stderr.write("usage: tekes-workspace-service --root REGISTERED_ROOT [--authority-file PATH]\n")
    sys.exit(64)
with open({mode_log:?}, "a") as f:
    f.write("oneshot\n")
req = json.loads(sys.stdin.read())
p = req["request"]
out = {{"result": {{"workspaceId": p["workspaceId"], "path": p.get("path", ""), "entries": [], "truncated": False}}}}
sys.stdout.write(json.dumps(out))
sys.stdout.flush()
"#,
                mode_log = mode_log.to_string_lossy().as_ref()
            ),
        );

        let endpoint = SubprocessWorkspaceServiceEndpoint::new("legacy", &helper, &tmp.path, None);
        for idx in 0..3 {
            let res = endpoint
                .call(
                    WorkspaceMethod::FilesList,
                    json!({"workspaceId": "w-legacy", "path": ""}),
                    &format!("legacy-{idx}"),
                )
                .await
                .unwrap();
            assert_eq!(res["workspaceId"], "w-legacy");
        }

        let modes: Vec<String> = std::fs::read_to_string(&mode_log)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        // Probed --serve only once, then stayed in one-shot fallback mode.
        assert_eq!(
            modes,
            vec!["serve-rejected", "oneshot", "oneshot", "oneshot"]
        );
    }

    #[tokio::test]
    async fn persistent_serve_cleans_up_process_group_and_authority_on_drop_and_timeout() {
        let tmp = TempDirGuard::new("tekes-wse-cleanup");
        let state_root = tmp.path.join("state");
        let pids_file = tmp.path.join("pids.log");
        let helper = write_executable_script(
            &tmp.path,
            "mock-slow.sh",
            &format!(
                r#"#!/bin/sh
case " $* " in
  *" --serve "*) ;;
  *) exit 64 ;;
esac
sleep 60 </dev/null >/dev/null 2>&1 &
child=$!
printf '%s %s\n' "$$" "$child" >> {pids_file:?}
while IFS= read -r line; do
  case "$line" in
    *'"hang"'*) sleep 60 ;;
  esac
  printf '{{"result":{{"workspaceId":"w","path":"ok","entries":[],"truncated":false}}}}\n'
done
"#,
                pids_file = pids_file.to_string_lossy().as_ref()
            ),
        );

        let endpoint = SubprocessWorkspaceServiceEndpoint::new("cleanup", &helper, &tmp.path, None)
            .with_authority_policy(SubprocessAuthorityPolicy {
                state_root: state_root.clone(),
                allow_file_writes: false,
                allowed_operations: vec!["commit".into()],
            })
            .with_timeout(Duration::from_secs(4));

        // 0. Warmup call ensures worker #1 has started and recorded both PIDs before hang call.
        let warm = endpoint
            .call(
                WorkspaceMethod::FilesList,
                json!({"workspaceId": "w", "path": "warm"}),
                "warm-0",
            )
            .await
            .unwrap();
        assert_eq!(warm["path"], "ok");

        // 1. Timeout kills worker and its process-group descendant, then next call recovers.
        let err = endpoint
            .call(
                WorkspaceMethod::FilesList,
                json!({"workspaceId": "w", "path": "hang"}),
                "hang-1",
            )
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Timeout));

        let first_pids: Vec<i32> = std::fs::read_to_string(&pids_file)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .map(|s| s.parse().unwrap())
            .collect();
        tokio::time::sleep(Duration::from_millis(50)).await;
        for pid in first_pids {
            assert!(
                !is_process_alive(pid),
                "timed-out process {pid} should be terminated"
            );
        }

        // 2. Normal call respawns, creates/uses persistent authority file; dropping endpoint cleans both up.
        let ok = endpoint
            .call(
                WorkspaceMethod::FilesList,
                json!({"workspaceId": "w", "path": "ok"}),
                "ok-2",
            )
            .await
            .unwrap();
        assert_eq!(ok["path"], "ok");

        let authorities_dir = state_root.join("authorities");
        let auth_files: Vec<_> = std::fs::read_dir(&authorities_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(auth_files.len(), 1);
        let auth_path = auth_files[0].path();
        assert!(auth_path.exists());

        let second_pids: Vec<i32> = std::fs::read_to_string(&pids_file)
            .unwrap()
            .lines()
            .nth(1)
            .unwrap()
            .split_whitespace()
            .map(|s| s.parse().unwrap())
            .collect();

        drop(endpoint);
        tokio::time::sleep(Duration::from_millis(50)).await;
        for pid in second_pids {
            assert!(
                !is_process_alive(pid),
                "dropped process {pid} should be terminated"
            );
        }
        assert!(
            !auth_path.exists(),
            "persistent authority file should be removed on endpoint drop"
        );
    }

    #[tokio::test]
    async fn persistent_authority_and_git_roots_cache_reuse_and_invalidate() {
        let tmp = TempDirGuard::new("tekes-wse-auth-cache");
        let workspace = tmp.path.join("ws");
        let state_root = tmp.path.join("state");
        std::fs::create_dir_all(workspace.join(".git")).unwrap();

        let auth_log = tmp.path.join("auth-observations.log");
        let helper = write_executable_script(
            &tmp.path,
            "mock-auth.py",
            &format!(
                r#"#!/usr/bin/env python3
import json, sys
if "--serve" not in sys.argv:
    sys.exit(64)
auth_idx = sys.argv.index("--authority-file") + 1
auth_path = sys.argv[auth_idx]
with open(auth_path, "r") as f:
    startup_auth = json.load(f)
with open({auth_log:?}, "a") as f:
    f.write(json.dumps({{"path": auth_path, "roots": startup_auth["allowedRepositoryRoots"]}}) + "\n")
for raw in sys.stdin:
    req = json.loads(raw)
    m = req["method"]
    p = req["request"]
    if m == "turnChanges":
        out = {{"result": {{
            "sessionId": p["sessionId"],
            "turnId": p["turnId"],
            "metric": "lines",
            "coverage": "full",
            "state": "observed",
            "files": [],
            "fileCount": 0,
            "additions": 0,
            "deletions": 0,
            "revision": 1,
        }}}}
    elif m == "gitCommit":
        out = {{"result": {{"committed": True}}}}
    else:
        out = {{"result": {{"repositoryRoot": "/tmp", "dirty": False}}}}
    sys.stdout.write(json.dumps(out) + "\n")
    sys.stdout.flush()
"#,
                auth_log = auth_log.to_string_lossy().as_ref(),
            ),
        );

        let endpoint =
            SubprocessWorkspaceServiceEndpoint::new("auth-cache", &helper, &workspace, None)
                .with_authority_policy(SubprocessAuthorityPolicy {
                    state_root: state_root.clone(),
                    allow_file_writes: false,
                    allowed_operations: vec!["commit".into()],
                })
                .with_git_roots_cache_ttl(Duration::from_secs(60));

        // Repeated turnChanges reuse the exact same worker & single authority file.
        for idx in 0..3 {
            let res = endpoint
                .call(
                    WorkspaceMethod::TurnChanges,
                    json!({"workspaceId": "w1", "sessionId": "w1", "turnId": format!("t{idx}")}),
                    &format!("tc-{idx}"),
                )
                .await
                .unwrap();
            assert_eq!(res["state"], "observed");
        }
        assert_eq!(
            std::fs::read_to_string(&auth_log).unwrap().lines().count(),
            1
        );

        // Add a second nested git root; while cache is valid, worker is still reused.
        std::fs::create_dir_all(workspace.join("nested").join(".git")).unwrap();
        endpoint
            .call(
                WorkspaceMethod::TurnChanges,
                json!({"workspaceId": "w1", "sessionId": "w1", "turnId": "t3"}),
                "tc-3",
            )
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&auth_log).unwrap().lines().count(),
            1
        );

        // A git mutation invalidates the cache, so the next authority call discovers the new
        // root, updates the same persistent authority file, and respawns the worker to load it.
        endpoint
            .call(
                WorkspaceMethod::GitCommit,
                json!({"workspaceId": "w1", "repositoryPath": ".", "message": "msg", "paths": ["a.txt"]}),
                "commit-1",
            )
            .await
            .unwrap();
        // Still 1 spawn because roots hadn't been refreshed yet until after commit marked invalidated.
        endpoint
            .call(
                WorkspaceMethod::TurnChanges,
                json!({"workspaceId": "w1", "sessionId": "w1", "turnId": "t4"}),
                "tc-4",
            )
            .await
            .unwrap();

        let observations: Vec<Value> = std::fs::read_to_string(&auth_log)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(observations.len(), 2);
        assert_eq!(observations[0]["path"], observations[1]["path"]);
        assert_eq!(observations[0]["roots"].as_array().unwrap().len(), 1);
        assert_eq!(observations[1]["roots"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn persistent_serve_enforces_request_and_response_size_caps() {
        let tmp = TempDirGuard::new("tekes-wse-caps");
        let helper = write_executable_script(
            &tmp.path,
            "mock-caps.py",
            r#"#!/usr/bin/env python3
import json, sys
if "--serve" not in sys.argv:
    sys.exit(64)
for raw in sys.stdin:
    req = json.loads(raw)
    m = req["method"]
    p = req["request"]
    if m == "filesWrite":
        out = {"result": {"workspaceId": p["workspaceId"], "path": p["path"], "revision": "r1", "size": 0}}
    elif p.get("path") == "oversized":
        out = {"result": {"workspaceId": p["workspaceId"], "path": "oversized", "entries": [{"name": "x" * (9 * 1024 * 1024)}], "truncated": False}}
    else:
        out = {"result": {"workspaceId": p["workspaceId"], "path": p.get("path", ""), "entries": [], "truncated": False}}
    sys.stdout.write(json.dumps(out) + "\n")
    sys.stdout.flush()
"#,
        );

        let endpoint = SubprocessWorkspaceServiceEndpoint::new("caps", &helper, &tmp.path, None);

        // Non-filesWrite > 1 MiB is rejected with invalid-request.
        let big_path = "a".repeat(MAX_DEFAULT_REQUEST_BYTES + 1024);
        let err = endpoint
            .call(
                WorkspaceMethod::FilesList,
                json!({"workspaceId": "w", "path": big_path}),
                "big-list",
            )
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Remote(v) if v["code"] == "invalid-request"));

        // filesWrite between 1 MiB and 8 MiB succeeds.
        let medium_content = "A".repeat(2 * 1024 * 1024);
        let write_ok = endpoint
            .call(
                WorkspaceMethod::FilesWrite,
                json!({"workspaceId": "w", "path": "big.bin", "content": medium_content, "expectedRevision": "r0"}),
                "med-write",
            )
            .await
            .unwrap();
        assert_eq!(write_ok["revision"], "r1");

        // filesWrite > 8 MiB is rejected with invalid-request.
        let huge_content = "A".repeat(MAX_WRITE_REQUEST_BYTES + 1024);
        let err = endpoint
            .call(
                WorkspaceMethod::FilesWrite,
                json!({"workspaceId": "w", "path": "huge.bin", "content": huge_content, "expectedRevision": "r0"}),
                "huge-write",
            )
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Remote(v) if v["code"] == "invalid-request"));

        // Control response > 8 MiB is rejected with output-limit and recovers on next call.
        let err = endpoint
            .call(
                WorkspaceMethod::FilesList,
                json!({"workspaceId": "w", "path": "oversized"}),
                "over-out",
            )
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Remote(v) if v["code"] == "output-limit"));

        let recovered = endpoint
            .call(
                WorkspaceMethod::FilesList,
                json!({"workspaceId": "w", "path": "ok"}),
                "recover-out",
            )
            .await
            .unwrap();
        assert_eq!(recovered["path"], "ok");
    }
}
