use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tekes_agent_web::{
    FileTransferError, FileTransferProcessManager, FileTransferRequest, FileTransferSource,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct ServerState {
    expected_auth: String,
    payload: Vec<u8>,
    advertised_size: u64,
    advertised_revision: String,
    delay_first_chunk_ms: u64,
    prepare_calls: usize,
    read_calls: usize,
    release_calls: usize,
    active_leases: HashMap<String, Vec<u8>>,
}

async fn spawn_transfer_server(
    expected_auth: &str,
    payload: Vec<u8>,
    advertised_size: u64,
    advertised_revision: String,
    delay_first_chunk_ms: u64,
) -> (String, Arc<Mutex<ServerState>>) {
    let state = Arc::new(Mutex::new(ServerState {
        expected_auth: expected_auth.to_owned(),
        payload,
        advertised_size,
        advertised_revision,
        delay_first_chunk_ms,
        prepare_calls: 0,
        read_calls: 0,
        release_calls: 0,
        active_leases: HashMap::new(),
    }));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let st = Arc::clone(&state);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let st_conn = Arc::clone(&st);
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let header_end;
                let content_len;
                loop {
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = pos + 4;
                        let hdr_str = String::from_utf8_lossy(&raw[..pos]);
                        content_len = hdr_str
                            .lines()
                            .find_map(|l| {
                                let low = l.to_ascii_lowercase();
                                low.strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        break;
                    }
                }
                while raw.len() < header_end + content_len {
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                }

                let hdr_text = String::from_utf8_lossy(&raw[..header_end]);
                let mut lines = hdr_text.lines();
                let req_line = lines.next().unwrap_or("");
                let mut parts = req_line.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("");

                let mut headers_map = HashMap::new();
                for line in lines {
                    if let Some((k, v)) = line.split_once(':') {
                        headers_map.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
                    }
                }

                let expected_auth = st_conn.lock().unwrap().expected_auth.clone();
                if headers_map.get("authorization").map(String::as_str)
                    != Some(expected_auth.as_str())
                {
                    let _ = socket
                        .write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                        .await;
                    return;
                }

                if method == "POST" && path == "/api/tekesWorkspace.fileTransfer/prepare" {
                    let lease = format!("lease-{:037}", st_conn.lock().unwrap().prepare_calls + 1);
                    let (body_json, payload_copy) = {
                        let mut g = st_conn.lock().unwrap();
                        g.prepare_calls += 1;
                        let p = g.payload.clone();
                        g.active_leases.insert(lease.clone(), p.clone());
                        (
                            serde_json::json!({
                                "version": 1,
                                "lease": lease,
                                "size": g.advertised_size,
                                "revision": g.advertised_revision,
                            })
                            .to_string(),
                            p,
                        )
                    };
                    let _ = payload_copy;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        body_json.len(),
                        body_json
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                } else if method == "GET" && path == "/api/tekesWorkspace.fileTransfer/read" {
                    let lease = headers_map
                        .get("x-tekes-file-lease")
                        .cloned()
                        .unwrap_or_default();
                    let (data_opt, delay_ms) = {
                        let mut g = st_conn.lock().unwrap();
                        g.read_calls += 1;
                        (g.active_leases.get(&lease).cloned(), g.delay_first_chunk_ms)
                    };
                    if let Some(data) = data_opt {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
                            data.len()
                        );
                        if socket.write_all(hdr.as_bytes()).await.is_err() {
                            return;
                        }
                        if delay_ms > 0 {
                            let half = data.len() / 2;
                            let _ = socket.write_all(&data[..half]).await;
                            let _ = socket.flush().await;
                            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                            let _ = socket.write_all(&data[half..]).await;
                        } else {
                            let _ = socket.write_all(&data).await;
                        }
                    } else {
                        let _ = socket
                            .write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                            .await;
                    }
                } else if method == "POST" && path == "/api/tekesWorkspace.fileTransfer/release" {
                    let lease = headers_map
                        .get("x-tekes-file-lease")
                        .cloned()
                        .unwrap_or_default();
                    {
                        let mut g = st_conn.lock().unwrap();
                        g.release_calls += 1;
                        g.active_leases.remove(&lease);
                    }
                    let _ = socket
                        .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                        .await;
                } else {
                    let _ = socket
                        .write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                        .await;
                }
            });
        }
    });

    (format!("http://{addr}/"), state)
}

#[tokio::test]
async fn child_transfer_verifies_large_bytes_hash_cancel_retry_and_release() {
    let tmp = std::env::temp_dir().join(format!("tekes-ft-test-{}", uuid::Uuid::new_v4()));
    let cache_root = tmp.join("cache");
    std::fs::create_dir_all(&cache_root).unwrap();

    // 1.5 MiB deterministic payload
    let payload: Vec<u8> = (0..1_572_864u32).map(|i| (i % 251) as u8).collect();
    let expected_rev = format!("{:x}", Sha256::digest(&payload));
    let secret = "Bearer transfer-secret-abc";
    let (base_url, state) = spawn_transfer_server(
        secret,
        payload.clone(),
        payload.len() as u64,
        expected_rev.clone(),
        0,
    )
    .await;

    let manager = FileTransferProcessManager::new(env!("CARGO_BIN_EXE_tekes-file-transfer"));

    let receipt = manager
        .acquire(FileTransferRequest {
            source: FileTransferSource::HttpWorkspaceFile {
                base_url: base_url.clone(),
                headers: vec![("Authorization".to_owned(), secret.to_owned())],
                workspace_id: "ws-1".to_owned(),
                path: "big.bin".to_owned(),
            },
            cache_root: cache_root.clone(),
            maximum_bytes: 10 * 1024 * 1024,
            prefer_local: false,
            timeout_secs: Some(30),
        })
        .await
        .expect("complete transfer succeeds");

    assert_ne!(receipt.child_pid, std::process::id());
    assert_eq!(receipt.size, payload.len() as u64);
    assert_eq!(receipt.revision, expected_rev);
    assert_eq!(std::fs::read(&receipt.file_path).unwrap(), payload);
    assert_eq!(state.lock().unwrap().release_calls, 1);

    // Release removes only parent-recorded job dir; second release returns false safely.
    let unrelated = tmp.join("keep.txt");
    std::fs::write(&unrelated, b"keep-me").unwrap();
    assert!(!manager.release(&unrelated));
    assert!(unrelated.exists());
    assert!(manager.release(&receipt.file_path));
    assert!(!manager.release(&receipt.file_path));
    assert!(!receipt.file_path.exists());

    // Hash mismatch must reject, clean partial cache, and still call /release.
    let (bad_url, bad_state) = spawn_transfer_server(
        secret,
        payload.clone(),
        payload.len() as u64,
        "0".repeat(64),
        0,
    )
    .await;
    let err = manager
        .acquire(FileTransferRequest {
            source: FileTransferSource::HttpWorkspaceFile {
                base_url: bad_url,
                headers: vec![("Authorization".to_owned(), secret.to_owned())],
                workspace_id: "ws-1".to_owned(),
                path: "big.bin".to_owned(),
            },
            cache_root: cache_root.clone(),
            maximum_bytes: 10 * 1024 * 1024,
            prefer_local: false,
            timeout_secs: Some(30),
        })
        .await
        .unwrap_err();
    assert!(matches!(err, FileTransferError::HashMismatch(_)));
    assert_eq!(bad_state.lock().unwrap().release_calls, 1);

    // Slow stream cancellation kills child & deletes partial dir, then retry spawns a fresh child.
    let (slow_url, slow_state) = spawn_transfer_server(
        secret,
        payload.clone(),
        payload.len() as u64,
        expected_rev.clone(),
        1500,
    )
    .await;
    let mgr_cancel = manager.clone();
    let slow_req = FileTransferRequest {
        source: FileTransferSource::HttpSessionFile {
            base_url: slow_url,
            headers: vec![("Authorization".to_owned(), secret.to_owned())],
            session_id: "sess-1".to_owned(),
            path: "slow.bin".to_owned(),
        },
        cache_root: cache_root.clone(),
        maximum_bytes: 10 * 1024 * 1024,
        prefer_local: false,
        timeout_secs: Some(30),
    };
    let transfer_id = "cancel-me-1";
    let fut = tokio::spawn({
        let mgr = mgr_cancel.clone();
        let req = slow_req.clone();
        async move { mgr.acquire_with_id(transfer_id, req).await }
    });
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(manager.cancel(transfer_id));
    let cancel_err = fut.await.unwrap().unwrap_err();
    assert_eq!(cancel_err, FileTransferError::Cancelled);

    // Retry without delay succeeds with a fresh PID
    slow_state.lock().unwrap().delay_first_chunk_ms = 0;
    let retry_receipt = manager
        .acquire_with_id("retry-1", slow_req)
        .await
        .expect("retry succeeds");
    assert_eq!(retry_receipt.size, payload.len() as u64);
    assert_eq!(std::fs::read(&retry_receipt.file_path).unwrap(), payload);
    assert_ne!(retry_receipt.child_pid, receipt.child_pid);

    let _: PathBuf = cache_root;
    let _ = std::fs::remove_dir_all(&tmp);
}
