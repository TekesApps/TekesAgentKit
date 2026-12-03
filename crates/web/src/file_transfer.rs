//! Isolated per-request child-process file transfer worker and parent manager.
//!
//! Security & resource invariants:
//! - Every acquisition spawns one fresh `tekes-file-transfer` child process.
//! - Control request (including any transient HTTP authorization headers) is passed over a private
//!   stdin pipe; credentials never appear in argv, child environment, cache paths, or receipts.
//! - HTTP sources execute `/api/tekesWorkspace.fileTransfer/prepare`, stream `/read` directly to a
//!   `.partial` file while computing SHA-256 and enforcing `maximum_bytes`, verify size and digest,
//!   atomically publish the cache file, and always call `/release`.
//! - Cancellation kills the child process and removes its partial job directory.
//! - `release(&file_path)` removes only the exact job directory recorded by the manager.

use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::Semaphore;

const MAX_WORKER_STDIN_BYTES: usize = 32 * 1024;
const MAX_WORKER_STDOUT_BYTES: u64 = 32 * 1024;
const MAX_WORKER_STDERR_BYTES: u64 = 64 * 1024;
const DEFAULT_CONCURRENT_TRANSFERS: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum FileTransferSource {
    /// External/remote HTTP `WorkspaceServiceEndpoint` (`/api/tekesWorkspace.fileTransfer/*`).
    HttpWorkspaceFile {
        base_url: String,
        #[serde(default)]
        headers: Vec<(String, String)>,
        workspace_id: String,
        path: String,
    },
    /// Native `TekesKernel` supervisor file-lease endpoint (`/api/tekesWorkspace.fileTransfer/*`).
    HttpSessionFile {
        base_url: String,
        #[serde(default)]
        headers: Vec<(String, String)>,
        session_id: String,
        path: String,
    },
    /// Local host fallback when only `tekes-workspace-service` (`filesRead maxBytes:0`) is present.
    LocalWorkspaceSubprocess {
        helper_executable: PathBuf,
        registered_root: PathBuf,
        workspace_id: String,
        path: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileTransferRequest {
    pub source: FileTransferSource,
    pub cache_root: PathBuf,
    pub maximum_bytes: u64,
    #[serde(default)]
    pub prefer_local: bool,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileTransferReceipt {
    pub job_id: String,
    pub file_path: PathBuf,
    pub size: u64,
    pub revision: String,
    pub child_pid: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileTransferError {
    Cancelled,
    SizeMismatch(String),
    HashMismatch(String),
    TooLarge(String),
    PermissionDenied(String),
    Disconnected(String),
    Protocol(String),
    Io(String),
    ChildFailed(String),
}

impl std::fmt::Display for FileTransferError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("File transfer cancelled"),
            Self::SizeMismatch(msg)
            | Self::HashMismatch(msg)
            | Self::TooLarge(msg)
            | Self::PermissionDenied(msg)
            | Self::Disconnected(msg)
            | Self::Protocol(msg)
            | Self::Io(msg)
            | Self::ChildFailed(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for FileTransferError {}

impl FileTransferError {
    pub fn from_code(code: &str, message: String) -> Self {
        match code {
            "cancelled" => Self::Cancelled,
            "size-mismatch" => Self::SizeMismatch(message),
            "hash-mismatch" => Self::HashMismatch(message),
            "too-large" | "file-too-large" => Self::TooLarge(message),
            "permission-denied" | "forbidden" | "unauthorized" => Self::PermissionDenied(message),
            "disconnected" | "network" | "timeout" => Self::Disconnected(message),
            "protocol" | "invalid-request" | "invalid-response" => Self::Protocol(message),
            "io" => Self::Io(message),
            _ => Self::ChildFailed(message),
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::SizeMismatch(_) => "size-mismatch",
            Self::HashMismatch(_) => "hash-mismatch",
            Self::TooLarge(_) => "too-large",
            Self::PermissionDenied(_) => "permission-denied",
            Self::Disconnected(_) => "disconnected",
            Self::Protocol(_) => "protocol",
            Self::Io(_) => "io",
            Self::ChildFailed(_) => "child-failed",
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkerRequestEnvelope {
    job_id: String,
    request: FileTransferRequest,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkerResultEnvelope {
    ok: bool,
    #[serde(default)]
    receipt: Option<FileTransferReceipt>,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrepareDescriptor {
    lease: String,
    size: u64,
    revision: String,
}

fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn create_private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

fn build_http_client(
    raw_headers: &[(String, String)],
    timeout: Duration,
) -> std::result::Result<(reqwest::Client, HeaderMap), (String, String)> {
    let mut headers = HeaderMap::new();
    for (name, val) in raw_headers {
        let hname = HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
            (
                "protocol".to_owned(),
                format!("invalid HTTP header name `{name}`"),
            )
        })?;
        let mut hval = HeaderValue::from_str(val).map_err(|_| {
            (
                "protocol".to_owned(),
                format!("invalid HTTP header value for `{name}`"),
            )
        })?;
        hval.set_sensitive(true);
        headers.insert(hname, hval);
    }
    let client = reqwest::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|e| ("io".to_owned(), format!("HTTP client init failed: {e}")))?;
    Ok((client, headers))
}

fn normalize_revision(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("sha256-"))
        .unwrap_or(trimmed)
}

async fn execute_http_transfer(
    base_url: &str,
    raw_headers: &[(String, String)],
    prepare_body: Value,
    partial_path: &Path,
    final_path: &Path,
    maximum_bytes: u64,
    timeout: Duration,
) -> std::result::Result<(u64, String), (String, String)> {
    let mut parsed_base = reqwest::Url::parse(base_url).map_err(|e| {
        (
            "protocol".to_owned(),
            format!("invalid base URL `{base_url}`: {e}"),
        )
    })?;
    if !parsed_base.path().ends_with('/') {
        parsed_base.set_path(&format!("{}/", parsed_base.path()));
    }
    let (client, auth_headers) = build_http_client(raw_headers, timeout)?;

    let prepare_url = parsed_base
        .join("api/tekesWorkspace.fileTransfer/prepare")
        .map_err(|e| ("protocol".to_owned(), format!("invalid prepare URL: {e}")))?;
    let prep_resp = client
        .post(prepare_url)
        .headers(auth_headers.clone())
        .json(&prepare_body)
        .send()
        .await
        .map_err(|e| {
            (
                "disconnected".to_owned(),
                format!("file transfer prepare failed: {e}"),
            )
        })?;

    let prep_status = prep_resp.status();
    if !prep_status.is_success() {
        let code = if prep_status.as_u16() == 401 || prep_status.as_u16() == 403 {
            "permission-denied"
        } else if prep_status.is_server_error() {
            "disconnected"
        } else {
            "protocol"
        };
        let body_snippet = prep_resp.text().await.unwrap_or_default();
        return Err((
            code.to_owned(),
            format!(
                "prepare returned HTTP {}: {body_snippet}",
                prep_status.as_u16()
            ),
        ));
    }

    let descriptor: PrepareDescriptor = prep_resp.json().await.map_err(|e| {
        (
            "protocol".to_owned(),
            format!("invalid prepare JSON descriptor: {e}"),
        )
    })?;
    if descriptor.lease.trim().is_empty() {
        return Err((
            "protocol".to_owned(),
            "missing file transfer lease in prepare response".to_owned(),
        ));
    }
    if descriptor.size > maximum_bytes {
        let _ = send_release(&parsed_base, &client, &auth_headers, &descriptor.lease).await;
        return Err((
            "too-large".to_owned(),
            format!(
                "file size {} exceeds configured limit {}",
                descriptor.size, maximum_bytes
            ),
        ));
    }

    let transfer_res = async {
        let read_url = parsed_base
            .join("api/tekesWorkspace.fileTransfer/read")
            .map_err(|e| ("protocol".to_owned(), format!("invalid read URL: {e}")))?;
        let resp = client
            .get(read_url)
            .headers(auth_headers.clone())
            .header("X-Tekes-File-Lease", &descriptor.lease)
            .send()
            .await
            .map_err(|e| {
                (
                    "disconnected".to_owned(),
                    format!("file transfer read failed: {e}"),
                )
            })?;
        let status = resp.status();
        if !status.is_success() {
            let code = if status.as_u16() == 401 || status.as_u16() == 403 {
                "permission-denied"
            } else if status.is_server_error() {
                "disconnected"
            } else {
                "protocol"
            };
            return Err((
                code.to_owned(),
                format!("read returned HTTP {}", status.as_u16()),
            ));
        }

        let mut file = create_private_file(partial_path)
            .map_err(|e| ("io".to_owned(), format!("create partial cache failed: {e}")))?;
        let mut hasher = Sha256::new();
        let mut written: u64 = 0;
        let mut stream = resp.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.map_err(|e| {
                (
                    "disconnected".to_owned(),
                    format!("file transfer stream interrupted: {e}"),
                )
            })?;
            written = written.saturating_add(chunk.len() as u64);
            if written > maximum_bytes || written > descriptor.size {
                return Err((
                    "size-mismatch".to_owned(),
                    format!(
                        "received more bytes ({written}) than declared size ({})",
                        descriptor.size
                    ),
                ));
            }
            file.write_all(&chunk)
                .map_err(|e| ("io".to_owned(), format!("write partial cache failed: {e}")))?;
            hasher.update(&chunk);
        }
        file.sync_all()
            .map_err(|e| ("io".to_owned(), format!("fsync partial cache failed: {e}")))?;
        drop(file);

        if written != descriptor.size {
            return Err((
                "size-mismatch".to_owned(),
                format!(
                    "expected {} bytes, received {} bytes",
                    descriptor.size, written
                ),
            ));
        }

        let actual_hex = format!("{:x}", hasher.finalize());
        let expected_hex = normalize_revision(&descriptor.revision);
        if !expected_hex.is_empty() && actual_hex != expected_hex {
            return Err((
                "hash-mismatch".to_owned(),
                format!("SHA-256 mismatch: expected {expected_hex}, got {actual_hex}"),
            ));
        }

        std::fs::rename(partial_path, final_path)
            .map_err(|e| ("io".to_owned(), format!("atomic cache rename failed: {e}")))?;
        Ok((written, actual_hex))
    }
    .await;

    let _ = send_release(&parsed_base, &client, &auth_headers, &descriptor.lease).await;
    if transfer_res.is_err() {
        let _ = std::fs::remove_file(partial_path);
    }
    transfer_res
}

async fn send_release(
    base_url: &reqwest::Url,
    client: &reqwest::Client,
    auth_headers: &HeaderMap,
    lease: &str,
) -> std::result::Result<(), ()> {
    let Ok(url) = base_url.join("api/tekesWorkspace.fileTransfer/release") else {
        return Err(());
    };
    let _ = client
        .post(url)
        .headers(auth_headers.clone())
        .header("X-Tekes-File-Lease", lease)
        .send()
        .await;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn execute_local_subprocess_transfer(
    helper_executable: &Path,
    registered_root: &Path,
    workspace_id: &str,
    path: &str,
    partial_path: &Path,
    final_path: &Path,
    maximum_bytes: u64,
    timeout: Duration,
) -> std::result::Result<(u64, String), (String, String)> {
    let wse = crate::SubprocessWorkspaceServiceEndpoint::new(
        "file-transfer-local",
        helper_executable.to_path_buf(),
        registered_root.to_path_buf(),
        None,
    )
    .with_timeout(timeout);
    use tekes_agent_contract::{WorkspaceMethod, WorkspaceServiceEndpoint};
    let value = wse
        .call(
            WorkspaceMethod::FilesRead,
            json!({
                "workspaceId": workspace_id,
                "path": path,
                "maxBytes": 0,
            }),
            "transfer-local-read",
        )
        .await
        .map_err(|err| {
            let code = match &err {
                tekes_agent_contract::Error::Remote(v) => {
                    v["code"].as_str().unwrap_or("child-failed").to_owned()
                }
                tekes_agent_contract::Error::Transport(_) => "disconnected".to_owned(),
                _ => "protocol".to_owned(),
            };
            (code, err.to_string())
        })?;

    let size = value["size"].as_u64().ok_or_else(|| {
        (
            "protocol".to_owned(),
            "missing size in filesRead response".to_owned(),
        )
    })?;
    if size > maximum_bytes {
        return Err((
            "too-large".to_owned(),
            format!("file size {size} exceeds limit {maximum_bytes}"),
        ));
    }
    let content_b64 = value["content"]
        .as_str()
        .ok_or_else(|| ("protocol".to_owned(), "missing base64 content".to_owned()))?;
    let bytes = STANDARD
        .decode(content_b64)
        .map_err(|e| ("protocol".to_owned(), format!("invalid base64: {e}")))?;
    if bytes.len() as u64 != size {
        return Err((
            "size-mismatch".to_owned(),
            format!("declared size {size}, decoded {}", bytes.len()),
        ));
    }
    let actual_hex = format!("{:x}", Sha256::digest(&bytes));
    if let Some(expected_rev) = value["revision"].as_str() {
        let expected = normalize_revision(expected_rev);
        if !expected.is_empty() && expected != actual_hex {
            return Err((
                "hash-mismatch".to_owned(),
                format!("SHA-256 mismatch: expected {expected}, got {actual_hex}"),
            ));
        }
    }

    let mut file = create_private_file(partial_path)
        .map_err(|e| ("io".to_owned(), format!("create partial cache failed: {e}")))?;
    file.write_all(&bytes)
        .map_err(|e| ("io".to_owned(), format!("write partial cache failed: {e}")))?;
    file.sync_all()
        .map_err(|e| ("io".to_owned(), format!("fsync partial cache failed: {e}")))?;
    drop(file);
    std::fs::rename(partial_path, final_path)
        .map_err(|e| ("io".to_owned(), format!("rename cache failed: {e}")))?;
    Ok((size, actual_hex))
}

/// Entrypoint run by the `tekes-file-transfer` child binary.
pub fn run_file_transfer_worker_stdio() -> std::process::ExitCode {
    let mut input = Vec::new();
    let result: WorkerResultEnvelope = match std::io::stdin()
        .take(MAX_WORKER_STDIN_BYTES as u64 + 1)
        .read_to_end(&mut input)
    {
        Err(err) => WorkerResultEnvelope {
            ok: false,
            receipt: None,
            code: Some("io".to_owned()),
            message: Some(format!("failed reading stdin: {err}")),
        },
        Ok(_) if input.len() > MAX_WORKER_STDIN_BYTES => WorkerResultEnvelope {
            ok: false,
            receipt: None,
            code: Some("invalid-request".to_owned()),
            message: Some("transfer request exceeded maximum size".to_owned()),
        },
        Ok(_) => match serde_json::from_slice::<WorkerRequestEnvelope>(&input) {
            Err(err) => WorkerResultEnvelope {
                ok: false,
                receipt: None,
                code: Some("invalid-request".to_owned()),
                message: Some(format!("invalid transfer request JSON: {err}")),
            },
            Ok(env) => {
                let job_dir = env.request.cache_root.join(&env.job_id);
                if let Err(err) = ensure_private_dir(&job_dir) {
                    WorkerResultEnvelope {
                        ok: false,
                        receipt: None,
                        code: Some("io".to_owned()),
                        message: Some(format!("cannot prepare job cache dir: {err}")),
                    }
                } else {
                    let partial_path = job_dir.join("payload.partial");
                    let final_path = job_dir.join("payload.bin");
                    let timeout =
                        Duration::from_secs(env.request.timeout_secs.unwrap_or(120).clamp(5, 600));
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build();
                    match rt {
                        Err(err) => WorkerResultEnvelope {
                            ok: false,
                            receipt: None,
                            code: Some("io".to_owned()),
                            message: Some(format!("runtime init failed: {err}")),
                        },
                        Ok(rt) => {
                            let res = rt.block_on(async {
                                match &env.request.source {
                                    FileTransferSource::HttpWorkspaceFile {
                                        base_url,
                                        headers,
                                        workspace_id,
                                        path,
                                    } => {
                                        execute_http_transfer(
                                            base_url,
                                            headers,
                                            json!({
                                                "workspaceId": workspace_id,
                                                "path": path,
                                                "maximumBytes": env.request.maximum_bytes,
                                                "preferLocal": env.request.prefer_local,
                                            }),
                                            &partial_path,
                                            &final_path,
                                            env.request.maximum_bytes,
                                            timeout,
                                        )
                                        .await
                                    }
                                    FileTransferSource::HttpSessionFile {
                                        base_url,
                                        headers,
                                        session_id,
                                        path,
                                    } => {
                                        execute_http_transfer(
                                            base_url,
                                            headers,
                                            json!({
                                                "sessionId": session_id,
                                                "path": path,
                                                "maximumBytes": env.request.maximum_bytes,
                                                "preferLocal": env.request.prefer_local,
                                            }),
                                            &partial_path,
                                            &final_path,
                                            env.request.maximum_bytes,
                                            timeout,
                                        )
                                        .await
                                    }
                                    FileTransferSource::LocalWorkspaceSubprocess {
                                        helper_executable,
                                        registered_root,
                                        workspace_id,
                                        path,
                                    } => {
                                        execute_local_subprocess_transfer(
                                            helper_executable,
                                            registered_root,
                                            workspace_id,
                                            path,
                                            &partial_path,
                                            &final_path,
                                            env.request.maximum_bytes,
                                            timeout,
                                        )
                                        .await
                                    }
                                }
                            });
                            match res {
                                Ok((size, revision)) => WorkerResultEnvelope {
                                    ok: true,
                                    receipt: Some(FileTransferReceipt {
                                        job_id: env.job_id,
                                        file_path: final_path,
                                        size,
                                        revision,
                                        child_pid: std::process::id(),
                                    }),
                                    code: None,
                                    message: None,
                                },
                                Err((code, message)) => WorkerResultEnvelope {
                                    ok: false,
                                    receipt: None,
                                    code: Some(code),
                                    message: Some(message),
                                },
                            }
                        }
                    }
                }
            }
        },
    };

    let ok = result.ok;
    let out = serde_json::to_vec(&result).expect("serializable transfer result");
    let _ = std::io::stdout().write_all(&out);
    let _ = std::io::stdout().flush();
    if ok {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::from(1)
    }
}

struct ActiveTransferControl {
    child_pid: Option<u32>,
    cancel_tx: Option<tokio::sync::oneshot::Sender<()>>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
    job_dir: PathBuf,
}

/// Parent-side manager spawning one `tekes-file-transfer` child per acquisition, bounding
/// concurrency, tracking child PIDs for cancellation, and owning job-dir cache cleanup.
#[derive(Clone)]
pub struct FileTransferProcessManager {
    executable: PathBuf,
    semaphore: Arc<Semaphore>,
    active: Arc<Mutex<HashMap<String, ActiveTransferControl>>>,
    recorded_receipts: Arc<Mutex<HashMap<PathBuf, PathBuf>>>,
}

impl std::fmt::Debug for FileTransferProcessManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileTransferProcessManager")
            .field("executable", &self.executable)
            .finish_non_exhaustive()
    }
}

impl FileTransferProcessManager {
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        Self::with_concurrency(executable, DEFAULT_CONCURRENT_TRANSFERS)
    }

    pub fn with_concurrency(executable: impl Into<PathBuf>, max_concurrent: usize) -> Self {
        Self {
            executable: executable.into(),
            semaphore: Arc::new(Semaphore::new(max_concurrent.max(1))),
            active: Arc::new(Mutex::new(HashMap::new())),
            recorded_receipts: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    /// Cleans orphaned partial job directories in `cache_root` created by previous crashed runs.
    pub fn cleanup_orphans(cache_root: &Path) -> std::io::Result<usize> {
        let Ok(entries) = std::fs::read_dir(cache_root) else {
            return Ok(0);
        };
        let mut cleaned = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir()
                && path.join("payload.partial").exists()
                && std::fs::remove_dir_all(&path).is_ok()
            {
                cleaned += 1;
            }
        }
        Ok(cleaned)
    }

    /// Acquires the requested file via a fresh child process and returns its receipt.
    pub async fn acquire(
        &self,
        request: FileTransferRequest,
    ) -> std::result::Result<FileTransferReceipt, FileTransferError> {
        let transfer_id = uuid::Uuid::new_v4().to_string();
        self.acquire_with_id(&transfer_id, request).await
    }

    pub async fn acquire_with_id(
        &self,
        transfer_id: &str,
        request: FileTransferRequest,
    ) -> std::result::Result<FileTransferReceipt, FileTransferError> {
        ensure_private_dir(&request.cache_root).map_err(|e| {
            FileTransferError::Io(format!("prepare transfer cache root failed: {e}"))
        })?;

        let job_id = format!("job-{}", uuid::Uuid::new_v4().simple());
        let job_dir = request.cache_root.join(&job_id);
        let cancelled_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (cancel_tx, mut cancel_rx) = tokio::sync::oneshot::channel();
        {
            let mut active = self.active.lock().expect("transfer active lock");
            active.insert(
                transfer_id.to_owned(),
                ActiveTransferControl {
                    child_pid: None,
                    cancel_tx: Some(cancel_tx),
                    cancelled: Arc::clone(&cancelled_flag),
                    job_dir: job_dir.clone(),
                },
            );
        }

        struct ActiveCleanup<'a> {
            manager: &'a FileTransferProcessManager,
            transfer_id: &'a str,
        }
        impl Drop for ActiveCleanup<'_> {
            fn drop(&mut self) {
                self.manager
                    .active
                    .lock()
                    .expect("transfer active lock")
                    .remove(self.transfer_id);
            }
        }
        let _cleanup = ActiveCleanup {
            manager: self,
            transfer_id,
        };

        let permit = tokio::select! {
            _ = &mut cancel_rx => {
                let _ = std::fs::remove_dir_all(&job_dir);
                return Err(FileTransferError::Cancelled);
            }
            p = self.semaphore.clone().acquire_owned() => {
                p.map_err(|_| FileTransferError::ChildFailed("transfer semaphore closed".into()))?
            }
        };

        if cancelled_flag.load(std::sync::atomic::Ordering::Acquire) {
            drop(permit);
            let _ = std::fs::remove_dir_all(&job_dir);
            return Err(FileTransferError::Cancelled);
        }

        let input_bytes = serde_json::to_vec(&WorkerRequestEnvelope { job_id, request })
            .map_err(|e| FileTransferError::Protocol(format!("serialize transfer request: {e}")))?;

        let mut cmd = Command::new(&self.executable);
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                FileTransferError::ChildFailed(format!(
                    "failed spawning transfer helper {}: {e}",
                    self.executable.display()
                ))
            })?;

        let pid = child.id();
        {
            let mut active = self.active.lock().expect("transfer active lock");
            if let Some(ctrl) = active.get_mut(transfer_id) {
                ctrl.child_pid = pid;
            }
        }
        if cancelled_flag.load(std::sync::atomic::Ordering::Acquire) {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let _ = std::fs::remove_dir_all(&job_dir);
            return Err(FileTransferError::Cancelled);
        }

        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| FileTransferError::Io("missing worker stdin".into()))?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| FileTransferError::Io("missing worker stdout".into()))?;
        let mut stderr = child
            .stderr
            .take()
            .ok_or_else(|| FileTransferError::Io("missing worker stderr".into()))?;

        let io_fut =
            async {
                let write_stdin = async move {
                    stdin
                        .write_all(&input_bytes)
                        .await
                        .map_err(|e| FileTransferError::Io(format!("worker stdin write: {e}")))?;
                    stdin.shutdown().await.map_err(|e| {
                        FileTransferError::Io(format!("worker stdin shutdown: {e}"))
                    })?;
                    drop(stdin);
                    Ok::<_, FileTransferError>(())
                };

                let mut stdout_buf = Vec::new();
                let mut stderr_buf = Vec::new();
                let (_, _, _, status) = tokio::try_join!(
                    write_stdin,
                    async {
                        (&mut stdout)
                            .take(MAX_WORKER_STDOUT_BYTES + 1)
                            .read_to_end(&mut stdout_buf)
                            .await
                            .map_err(|e| FileTransferError::Io(format!("worker stdout read: {e}")))
                    },
                    async {
                        (&mut stderr)
                            .take(MAX_WORKER_STDERR_BYTES + 1)
                            .read_to_end(&mut stderr_buf)
                            .await
                            .map_err(|e| FileTransferError::Io(format!("worker stderr read: {e}")))
                    },
                    async {
                        child.wait().await.map_err(|e| {
                            FileTransferError::ChildFailed(format!("worker wait: {e}"))
                        })
                    }
                )?;
                Ok::<_, FileTransferError>((stdout_buf, stderr_buf, status))
            };

        let result = tokio::select! {
            _ = &mut cancel_rx => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                let _ = std::fs::remove_dir_all(&job_dir);
                drop(permit);
                return Err(FileTransferError::Cancelled);
            }
            res = io_fut => res,
        };
        drop(permit);

        if cancelled_flag.load(std::sync::atomic::Ordering::Acquire) {
            let _ = std::fs::remove_dir_all(&job_dir);
            return Err(FileTransferError::Cancelled);
        }

        let (stdout_buf, stderr_buf, status) = match result {
            Ok(v) => v,
            Err(err) => {
                let _ = std::fs::remove_dir_all(&job_dir);
                return Err(err);
            }
        };

        if let Ok(env) = serde_json::from_slice::<WorkerResultEnvelope>(&stdout_buf) {
            if env.ok
                && let Some(receipt) = env.receipt
            {
                self.recorded_receipts
                    .lock()
                    .expect("transfer receipts lock")
                    .insert(receipt.file_path.clone(), job_dir);
                return Ok(receipt);
            }
            let _ = std::fs::remove_dir_all(&job_dir);
            return Err(FileTransferError::from_code(
                env.code.as_deref().unwrap_or("child-failed"),
                env.message
                    .unwrap_or_else(|| format!("transfer failed ({status})")),
            ));
        }

        let _ = std::fs::remove_dir_all(&job_dir);
        let stderr_text = String::from_utf8_lossy(&stderr_buf);
        Err(FileTransferError::ChildFailed(format!(
            "transfer worker failed ({status}): {}",
            stderr_text.trim()
        )))
    }

    /// Cancels an active acquisition, terminates its child process, and cleans its job directory.
    pub fn cancel(&self, transfer_id: &str) -> bool {
        let mut active = self.active.lock().expect("transfer active lock");
        let Some(ctrl) = active.get_mut(transfer_id) else {
            return false;
        };
        ctrl.cancelled
            .store(true, std::sync::atomic::Ordering::Release);
        if let Some(tx) = ctrl.cancel_tx.take() {
            let _ = tx.send(());
        }
        if let Some(pid) = ctrl.child_pid {
            #[cfg(unix)]
            {
                // Terminate the process group synchronously with zero `unsafe`.
                let _ = std::process::Command::new("/bin/kill")
                    .arg("-KILL")
                    .arg(format!("-{pid}"))
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
        let _ = std::fs::remove_dir_all(&ctrl.job_dir);
        true
    }

    /// Releases only a cache file previously issued by this manager. Unknown or duplicate paths are
    /// safely ignored and never derive arbitrary filesystem deletion targets.
    pub fn release(&self, file_path: &Path) -> bool {
        let job_dir = self
            .recorded_receipts
            .lock()
            .expect("transfer receipts lock")
            .remove(file_path);
        let Some(dir) = job_dir else {
            return false;
        };
        let _ = std::fs::remove_dir_all(&dir);
        true
    }
}
