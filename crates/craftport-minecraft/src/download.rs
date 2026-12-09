// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

//! File downloads.
//!
//! Everything the launcher fetches goes through this module: game files,
//! libraries, resources and modpacks. Downloads stream to a `.part` file next to
//! the destination, are verified while streaming, and only become visible under
//! their final name once the checksum matched. A failed or interrupted download
//! therefore never leaves a truncated file behind, which is what makes the
//! "verify an existing file and skip it" fast path safe.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use craftport_common::hash::{HashAlgorithm, hash_file};
use reqwest::StatusCode;
use sha1::{Digest, Sha1};
use tokio::{
    io::AsyncWriteExt,
    sync::{Semaphore, mpsc::UnboundedSender},
    task::JoinSet,
};
use tracing::{debug, error, warn};

use crate::{MinecraftError, Result, mirror::DownloadSource};

/// Files at or above this size (or with unknown size 0) use the HTTP/1.1 bulk client.
const BULK_CLIENT_THRESHOLD: u64 = 1024 * 1024; // 1 MiB

/// How often a single file download is attempted.
const MAX_RETRIES: usize = 3;

/// Base delay for the linear backoff between attempts.
const RETRY_BASE_DELAY: Duration = Duration::from_millis(300);

/// Suffix of the in-progress download file.
const PART_SUFFIX: &str = ".part";

/// Removes a partially downloaded file when the download future is dropped
/// (for example when the user cancels a task) unless it was disarmed after a
/// successful download.
struct PartGuard(Option<PathBuf>);

impl PartGuard {
    fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for PartGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadTask {
    /// Label name used for logging.
    pub name: String,
    pub url: String,
    /// The fully assembled complete local save path.
    pub destination: PathBuf,
    pub sha1: String,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadProgress {
    pub completed_files: usize,
    pub total_files: usize,
    pub completed_bytes: u64,
    pub total_bytes: u64,
}

/// Path of the in-progress file for `destination`.
fn part_path(destination: &Path) -> PathBuf {
    let mut name = destination.as_os_str().to_os_string();
    name.push(PART_SUFFIX);
    PathBuf::from(name)
}

/// Whether retrying a failed attempt could still succeed.
///
/// Client errors other than timeouts and rate limits are permanent: downloading
/// a file the author has blocked will fail identically every time.
fn is_permanent(err: &MinecraftError) -> bool {
    match err {
        MinecraftError::Http(inner) => matches!(
            inner.status(),
            Some(StatusCode::BAD_REQUEST)
                | Some(StatusCode::UNAUTHORIZED)
                | Some(StatusCode::FORBIDDEN)
                | Some(StatusCode::NOT_FOUND)
                | Some(StatusCode::GONE)
        ),
        _ => false,
    }
}

/// Verify an already present file, so an interrupted previous run does not
/// re-download what is already there.
async fn existing_file_is_valid(task: &DownloadTask) -> bool {
    if !task.destination.exists() {
        return false;
    }

    if task.sha1.is_empty() {
        debug!(
            "File for '{}' already exists at {}",
            task.name,
            task.destination.display()
        );
        return true;
    }

    match hash_file(HashAlgorithm::Sha1, &task.destination).await {
        Ok(actual) if actual.eq_ignore_ascii_case(&task.sha1) => {
            debug!(
                "Verified existing file for '{}' at {}",
                task.name,
                task.destination.display()
            );
            true
        }
        Ok(_) => {
            warn!(
                "Existing file at {} failed SHA-1 verification, re-downloading",
                task.destination.display()
            );
            false
        }
        Err(err) => {
            warn!(
                "Failed to hash existing file at {}: {err}, re-downloading",
                task.destination.display()
            );
            false
        }
    }
}

/// Stream `url` into the `.part` file, verifying the checksum as data arrives.
async fn download_to_part<F>(
    client: &reqwest::Client,
    url: &str,
    task: &DownloadTask,
    on_progress: &mut F,
) -> Result<()>
where
    F: FnMut(u64, u64),
{
    let part = part_path(&task.destination);

    if let Some(parent) = part.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|source| MinecraftError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
    }

    let mut response = client.get(url).send().await?.error_for_status()?;
    let total = response.content_length().unwrap_or(task.size);

    let mut file = tokio::fs::File::create(&part)
        .await
        .map_err(|source| MinecraftError::Io {
            path: part.clone(),
            source,
        })?;

    let mut part_guard = PartGuard::new(part.clone());

    let mut hasher = (!task.sha1.is_empty()).then(Sha1::new);
    let mut downloaded: u64 = 0;

    on_progress(0, total);

    loop {
        let chunk = response.chunk().await?;

        let Some(chunk) = chunk else {
            break;
        };

        file.write_all(&chunk)
            .await
            .map_err(|source| MinecraftError::Io {
                path: part.clone(),
                source,
            })?;

        if let Some(hasher) = hasher.as_mut() {
            hasher.update(&chunk);
        }

        downloaded = downloaded.saturating_add(chunk.len() as u64);
        on_progress(downloaded, total.max(downloaded));
    }

    file.flush().await.map_err(|source| MinecraftError::Io {
        path: part.clone(),
        source,
    })?;
    drop(file);

    if let Some(hasher) = hasher {
        let actual = hex::encode(hasher.finalize());

        if !actual.eq_ignore_ascii_case(&task.sha1) {
            return Err(MinecraftError::HashMismatch {
                target: task.name.clone(),
                expected: task.sha1.clone(),
                actual,
            });
        }
    }

    part_guard.disarm();
    Ok(())
}

/// Move a verified `.part` file to its final destination.
async fn commit_part(task: &DownloadTask) -> Result<()> {
    let part = part_path(&task.destination);

    if let Some(parent) = task.destination.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|source| MinecraftError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
    }

    tokio::fs::rename(&part, &task.destination)
        .await
        .map_err(|source| MinecraftError::Io {
            path: task.destination.clone(),
            source,
        })
}

async fn discard_part(task: &DownloadTask) {
    let part = part_path(&task.destination);
    let _ = tokio::fs::remove_file(&part).await;
}

/// Download a single file, verifying its checksum before it is committed.
pub async fn download_and_verify_file(
    client: &reqwest::Client,
    task: &DownloadTask,
    download_source: DownloadSource,
) -> Result<()> {
    if existing_file_is_valid(task).await {
        return Ok(());
    }

    let url = download_source.rewrite_url(&task.url);
    let mut last_error = None;

    for attempt in 1..=MAX_RETRIES {
        let mut ignore = |_: u64, _: u64| {};

        match download_to_part(client, &url, task, &mut ignore).await {
            Ok(()) => {
                // A checksum mismatch is retried as well: the body may have been
                // corrupted in transit.
                return commit_part(task).await;
            }
            Err(err) => {
                warn!(
                    "Download attempt {attempt}/{MAX_RETRIES} failed for '{}': {err}",
                    task.name
                );

                let permanent = is_permanent(&err);
                last_error = Some(err);

                if permanent {
                    break;
                }

                if attempt < MAX_RETRIES {
                    tokio::time::sleep(RETRY_BASE_DELAY * attempt as u32).await;
                }
            }
        }
    }

    discard_part(task).await;

    error!("Failed to download {}", url);

    Err(last_error.unwrap_or_else(|| MinecraftError::Io {
        path: task.destination.clone(),
        source: std::io::Error::other("Max retries exceeded without error"),
    }))
}

pub async fn download_all(
    client: &reqwest::Client,
    bulk_client: &reqwest::Client,
    tasks: Vec<DownloadTask>,
    download_source: DownloadSource,
    max_concurrent: usize,
    progress_tx: Option<UnboundedSender<DownloadProgress>>,
) -> Result<()> {
    let total_files = tasks.len();
    let total_bytes: u64 = tasks.iter().map(|t| t.size).sum();

    if total_files == 0 {
        if let Some(tx) = &progress_tx {
            let _ = tx.send(DownloadProgress {
                completed_files: 0,
                total_files: 0,
                completed_bytes: 0,
                total_bytes: 0,
            });
        }

        return Ok(());
    }

    let mut tasks = tasks;
    // Prioritize large files first; don't wait for small files
    tasks.sort_unstable_by_key(|a| std::cmp::Reverse(a.size));

    let concurrency = max_concurrent.max(1);
    let semaphore = Arc::new(Semaphore::new(concurrency));
    let mut join_set = JoinSet::new();

    for task in tasks {
        let task_client = if task.size == 0 || task.size >= BULK_CLIENT_THRESHOLD {
            bulk_client.clone()
        } else {
            client.clone()
        };

        let semaphore = Arc::clone(&semaphore);

        join_set.spawn(async move {
            let _permit = semaphore
                .acquire_owned()
                .await
                .map_err(|err| MinecraftError::Io {
                    path: task.destination.clone(),
                    source: std::io::Error::other(err),
                })?;
            download_and_verify_file(&task_client, &task, download_source).await?;
            Ok::<u64, MinecraftError>(task.size)
        });
    }

    let mut completed_files = 0;
    let mut completed_bytes = 0;

    while let Some(join_res) = join_set.join_next().await {
        // Check whether the thread task has panicked / been cancelled.
        let task_result = join_res.map_err(|err| MinecraftError::Io {
            path: std::path::PathBuf::from("<download_task>"),
            source: std::io::Error::other(err),
        })?;

        // Check whether an error occurred during the download or SHA-1 verification.
        let file_size = task_result?;

        completed_files += 1;
        completed_bytes += file_size;

        if let Some(tx) = &progress_tx {
            let _ = tx.send(DownloadProgress {
                completed_files,
                total_files,
                completed_bytes,
                total_bytes,
            });
        }
    }

    Ok(())
}

/// Download a single file while reporting byte progress.
///
/// Like [`download_and_verify_file`], the destination only appears once the
/// content is complete and verified.
pub async fn download_file_with_progress<F>(
    client: &reqwest::Client,
    task: &DownloadTask,
    download_source: DownloadSource,
    mut on_progress: F,
) -> Result<()>
where
    F: FnMut(u64, u64), // (downloaded_bytes, total_bytes)
{
    let url = download_source.rewrite_url(&task.url);

    let result = download_to_part(client, &url, task, &mut on_progress).await;

    match result {
        Ok(()) => commit_part(task).await,
        Err(err) => {
            discard_part(task).await;
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craftport_common::fs::TempDirGuard;

    #[test]
    fn test_part_guard_removes_partial_file() {
        let temp = TempDirGuard::create_in_temp("part_guard_remove")
            .expect("failed to create temp test dir");
        let part = temp.path().join("file.jar.part");
        std::fs::write(&part, b"partial").expect("failed to write part file");

        drop(PartGuard::new(part.clone()));

        assert!(!part.exists());
    }

    #[test]
    fn test_part_guard_keeps_disarmed_file() {
        let temp = TempDirGuard::create_in_temp("part_guard_disarm")
            .expect("failed to create temp test dir");
        let part = temp.path().join("file.jar.part");
        std::fs::write(&part, b"complete").expect("failed to write part file");

        let mut guard = PartGuard::new(part.clone());
        guard.disarm();
        drop(guard);

        assert!(part.exists());
    }
    use sha1::{Digest, Sha1};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn calculate_sha1(bytes: &[u8]) -> String {
        let mut hasher = Sha1::new();
        hasher.update(bytes);
        hex::encode(hasher.finalize())
    }

    fn test_client() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("failed to create test client")
    }

    async fn spawn_mock_server(payload: Vec<u8>) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("failed to bind mock server");
        let local_addr = listener.local_addr().expect("failed to get local addr");

        let handle = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let payload = payload.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf).await;
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = stream.write_all(header.as_bytes()).await;
                    let _ = stream.write_all(&payload).await;
                    let _ = stream.flush().await;
                });
            }
        });

        (format!("http://{local_addr}"), handle)
    }

    async fn spawn_failing_mock_server(
        failures_before_success: usize,
        payload: Vec<u8>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("failed to bind mock server");
        let local_addr = listener.local_addr().expect("failed to get local addr");
        let req_count = Arc::new(AtomicUsize::new(0));

        let handle = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let count = req_count.fetch_add(1, Ordering::SeqCst);
                let payload = payload.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf).await;
                    if count < failures_before_success {
                        let header = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(header.as_bytes()).await;
                    } else {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload.len()
                        );
                        let _ = stream.write_all(header.as_bytes()).await;
                        let _ = stream.write_all(&payload).await;
                    }
                    let _ = stream.flush().await;
                });
            }
        });

        (format!("http://{local_addr}"), handle)
    }

    async fn spawn_status_mock_server(
        status: &'static str,
        hits: Arc<AtomicUsize>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("failed to bind mock server");
        let local_addr = listener.local_addr().expect("failed to get local addr");

        let handle = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                hits.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let header =
                    format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = stream.write_all(header.as_bytes()).await;
                let _ = stream.flush().await;
            }
        });

        (format!("http://{local_addr}"), handle)
    }

    #[tokio::test]
    async fn test_download_does_not_retry_permanent_failures() {
        let temp = TempDirGuard::create_in_temp("permanent_failure").expect("temp dir");
        let dest = temp.path().join("blocked.jar");
        let hits = Arc::new(AtomicUsize::new(0));
        let (server_url, server_handle) =
            spawn_status_mock_server("404 Not Found", Arc::clone(&hits)).await;

        let task = DownloadTask {
            name: "blocked.jar".to_string(),
            url: format!("{server_url}/blocked.jar"),
            destination: dest.clone(),
            sha1: "0".repeat(40),
            size: 16,
        };

        let result =
            download_and_verify_file(&test_client(), &task, DownloadSource::Official).await;

        assert!(matches!(result, Err(MinecraftError::Http(_))));
        // A permanent client error must not be retried.
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(!dest.exists());
        assert!(!part_path(&dest).exists());

        server_handle.abort();
    }

    #[tokio::test]
    async fn test_download_commits_atomically_and_leaves_no_part_file() {
        let temp = TempDirGuard::create_in_temp("atomic_commit").expect("temp dir");
        let dest = temp.path().join("mods").join("fast.jar");
        let payload = b"verified payload".to_vec();
        let (server_url, server_handle) = spawn_mock_server(payload.clone()).await;

        let task = DownloadTask {
            name: "fast.jar".to_string(),
            url: format!("{server_url}/fast.jar"),
            destination: dest.clone(),
            sha1: calculate_sha1(&payload),
            size: payload.len() as u64,
        };

        download_and_verify_file(&test_client(), &task, DownloadSource::Official)
            .await
            .expect("download succeeds");

        assert_eq!(std::fs::read(&dest).expect("read destination"), payload);
        assert!(!part_path(&dest).exists());

        server_handle.abort();
    }

    #[tokio::test]
    async fn test_download_all_empty_tasks() {
        let client = reqwest::Client::new();
        let bulk_client = reqwest::Client::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

        let result = download_all(
            &client,
            &bulk_client,
            Vec::new(),
            DownloadSource::Official,
            4,
            Some(tx),
        )
        .await;
        assert!(result.is_ok());

        let progress = rx.recv().await.expect("should receive initial progress");
        assert_eq!(
            progress,
            DownloadProgress {
                completed_files: 0,
                total_files: 0,
                completed_bytes: 0,
                total_bytes: 0,
            }
        );
    }

    #[tokio::test]
    async fn test_download_and_verify_file_reuse_existing() {
        let temp =
            TempDirGuard::create_in_temp("reuse_existing").expect("failed to create temp test dir");
        let dest = temp.path().join("existing.txt");
        let content = b"reused local content";
        std::fs::write(&dest, content).expect("failed to write test file");

        let sha1 = calculate_sha1(content);
        let task = DownloadTask {
            name: "existing.txt".to_string(),
            url: "http://127.0.0.1:9/unused".to_string(),
            destination: dest,
            sha1,
            size: content.len() as u64,
        };

        let client = reqwest::Client::new();
        let result = download_and_verify_file(&client, &task, DownloadSource::Official).await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_download_and_verify_file_network_success() {
        let temp = TempDirGuard::create_in_temp("network_success")
            .expect("failed to create temp test dir");
        let dest = temp.path().join("sub").join("downloaded.bin");
        let payload = b"downloadable content for minecraft".to_vec();
        let sha1 = calculate_sha1(&payload);

        let (server_url, server_handle) = spawn_mock_server(payload.clone()).await;

        let task = DownloadTask {
            name: "downloaded.bin".to_string(),
            url: format!("{server_url}/downloaded.bin"),
            destination: dest.clone(),
            sha1,
            size: payload.len() as u64,
        };

        let client = test_client();
        let result = download_and_verify_file(&client, &task, DownloadSource::Official).await;
        assert!(result.is_ok());

        assert!(dest.exists());
        let read_bytes = std::fs::read(&dest).expect("failed to read downloaded file");
        assert_eq!(read_bytes, payload);

        server_handle.abort();
    }

    #[tokio::test]
    async fn test_download_and_verify_file_hash_mismatch() {
        let temp =
            TempDirGuard::create_in_temp("hash_mismatch").expect("failed to create temp test dir");
        let dest = temp.path().join("corrupted.bin");
        let payload = b"actual server content".to_vec();

        let (server_url, server_handle) = spawn_mock_server(payload.clone()).await;

        let task = DownloadTask {
            name: "corrupted.bin".to_string(),
            url: format!("{server_url}/corrupted.bin"),
            destination: dest.clone(),
            sha1: "0000000000000000000000000000000000000000".to_string(),
            size: payload.len() as u64,
        };

        let client = test_client();
        let result = download_and_verify_file(&client, &task, DownloadSource::Official).await;
        match result {
            Err(MinecraftError::HashMismatch {
                target, expected, ..
            }) => {
                assert_eq!(target, "corrupted.bin");
                assert_eq!(expected, "0000000000000000000000000000000000000000");
            }
            other => panic!("expected HashMismatch error, got {other:?}"),
        }

        assert!(!dest.exists());
        server_handle.abort();
    }

    #[tokio::test]
    async fn test_download_all_multiple_files_and_progress() {
        let temp =
            TempDirGuard::create_in_temp("download_all").expect("failed to create temp test dir");
        let payload = b"shared payload".to_vec();
        let sha1 = calculate_sha1(&payload);

        let (server_url, server_handle) = spawn_mock_server(payload.clone()).await;
        let client = test_client();
        let bulk_client = test_client();

        let tasks = vec![
            DownloadTask {
                name: "file1.bin".to_string(),
                url: format!("{server_url}/file1.bin"),
                destination: temp.path().join("file1.bin"),
                sha1: sha1.clone(),
                size: payload.len() as u64,
            },
            DownloadTask {
                name: "file2.bin".to_string(),
                url: format!("{server_url}/file2.bin"),
                destination: temp.path().join("file2.bin"),
                sha1: sha1.clone(),
                size: payload.len() as u64,
            },
            DownloadTask {
                name: "file3.bin".to_string(),
                url: format!("{server_url}/file3.bin"),
                destination: temp.path().join("file3.bin"),
                sha1,
                size: payload.len() as u64,
            },
        ];

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let res = download_all(
            &client,
            &bulk_client,
            tasks,
            DownloadSource::Official,
            2,
            Some(tx),
        )
        .await;
        assert!(res.is_ok());

        let mut final_progress = None;
        while let Ok(progress) = rx.try_recv() {
            final_progress = Some(progress);
        }

        let progress = final_progress.expect("should have received progress");
        assert_eq!(progress.completed_files, 3);
        assert_eq!(progress.total_files, 3);
        assert_eq!(progress.completed_bytes, (payload.len() * 3) as u64);
        assert_eq!(progress.total_bytes, (payload.len() * 3) as u64);

        assert!(temp.path().join("file1.bin").exists());
        assert!(temp.path().join("file2.bin").exists());
        assert!(temp.path().join("file3.bin").exists());

        server_handle.abort();
    }

    #[tokio::test]
    async fn test_download_and_verify_file_retry_success() {
        let temp =
            TempDirGuard::create_in_temp("retry_success").expect("failed to create temp test dir");
        let dest = temp.path().join("retry.bin");
        let payload = b"retry payload content".to_vec();
        let sha1 = calculate_sha1(&payload);

        let (server_url, server_handle) = spawn_failing_mock_server(1, payload.clone()).await;
        let client = test_client();

        let task = DownloadTask {
            name: "retry.bin".to_string(),
            url: format!("{server_url}/retry.bin"),
            destination: dest.clone(),
            sha1,
            size: payload.len() as u64,
        };

        let result = download_and_verify_file(&client, &task, DownloadSource::Official).await;
        assert!(result.is_ok());

        assert!(dest.exists());
        let read_bytes = std::fs::read(&dest).expect("failed to read downloaded file");
        assert_eq!(read_bytes, payload);

        server_handle.abort();
    }

    #[tokio::test]
    async fn test_download_and_verify_file_retry_exhausted() {
        let temp = TempDirGuard::create_in_temp("retry_exhausted")
            .expect("failed to create temp test dir");
        let dest = temp.path().join("exhausted.bin");
        let payload = b"unreachable content".to_vec();
        let sha1 = calculate_sha1(&payload);

        // Fail 5 times (exceeding MAX_RETRIES = 3)
        let (server_url, server_handle) = spawn_failing_mock_server(5, payload).await;
        let client = test_client();

        let task = DownloadTask {
            name: "exhausted.bin".to_string(),
            url: format!("{server_url}/exhausted.bin"),
            destination: dest.clone(),
            sha1,
            size: 10,
        };

        let result = download_and_verify_file(&client, &task, DownloadSource::Official).await;
        assert!(result.is_err());
        assert!(!dest.exists());

        server_handle.abort();
    }

    #[tokio::test]
    async fn test_download_file_with_progress_success_and_sha1_failure() {
        let temp = TempDirGuard::create_in_temp("progress_download")
            .expect("failed to create temp test dir");
        let payload = vec![b'a'; 32 * 1024];
        let sha1 = calculate_sha1(&payload);

        let (server_url, server_handle) = spawn_mock_server(payload.clone()).await;
        let client = test_client();

        let dest = temp.path().join("nested/dir/mod.jar");
        let task = DownloadTask {
            name: "mod.jar".to_string(),
            url: format!("{server_url}/mod.jar"),
            destination: dest.clone(),
            sha1,
            size: payload.len() as u64,
        };

        let mut progress_events = Vec::new();
        let res =
            download_file_with_progress(&client, &task, DownloadSource::Official, |done, total| {
                progress_events.push((done, total));
            })
            .await;
        assert!(res.is_ok());
        assert!(dest.exists());
        assert_eq!(std::fs::read(&dest).expect("read downloaded mod"), payload);
        assert_eq!(
            progress_events.first().copied(),
            Some((0, payload.len() as u64))
        );
        assert_eq!(
            progress_events.last().copied(),
            Some((payload.len() as u64, payload.len() as u64))
        );

        let bad_dest = temp.path().join("bad.jar");
        let bad_task = DownloadTask {
            name: "bad.jar".to_string(),
            url: format!("{server_url}/bad.jar"),
            destination: bad_dest.clone(),
            sha1: "0000000000000000000000000000000000000000".to_string(),
            size: payload.len() as u64,
        };
        let bad_res =
            download_file_with_progress(&client, &bad_task, DownloadSource::Official, |_, _| {})
                .await;
        assert!(matches!(bad_res, Err(MinecraftError::HashMismatch { .. })));
        assert!(!bad_dest.exists());

        server_handle.abort();
    }

    async fn spawn_recording_mock_server(
        payload: Vec<u8>,
    ) -> (
        String,
        Arc<std::sync::Mutex<Vec<(String, String)>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("failed to bind recording mock server");
        let local_addr = listener.local_addr().expect("failed to get local addr");
        let recorded = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded_bg = Arc::clone(&recorded);

        let handle = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let payload = payload.clone();
                let recorded = Arc::clone(&recorded_bg);
                tokio::spawn(async move {
                    let mut req_buf = Vec::new();
                    let mut tmp = [0u8; 1024];
                    while !req_buf.windows(4).any(|w| w == b"\r\n\r\n") && req_buf.len() < 8192 {
                        let Ok(n) = stream.read(&mut tmp).await else {
                            break;
                        };
                        if n == 0 {
                            break;
                        }
                        req_buf.extend_from_slice(&tmp[..n]);
                    }

                    let req_text = String::from_utf8_lossy(&req_buf);
                    let path = req_text
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("")
                        .to_string();
                    let user_agent = req_text
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            if name.eq_ignore_ascii_case("user-agent") {
                                Some(value.trim().to_string())
                            } else {
                                None
                            }
                        })
                        .unwrap_or_default();

                    recorded
                        .lock()
                        .expect("recording mutex poisoned")
                        .push((path, user_agent));

                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = stream.write_all(header.as_bytes()).await;
                    let _ = stream.write_all(&payload).await;
                    let _ = stream.flush().await;
                });
            }
        });

        (format!("http://{local_addr}"), recorded, handle)
    }

    #[tokio::test]
    async fn test_download_all_routes_by_size_threshold() {
        let temp =
            TempDirGuard::create_in_temp("route_by_size").expect("failed to create temp test dir");
        let payload = b"routing payload".to_vec();
        let sha1 = calculate_sha1(&payload);

        let (server_url, recorded, server_handle) =
            spawn_recording_mock_server(payload.clone()).await;

        let small_client = reqwest::Client::builder()
            .no_proxy()
            .user_agent("small-client")
            .build()
            .expect("failed to build small client");
        let bulk_client = reqwest::Client::builder()
            .no_proxy()
            .user_agent("bulk-client")
            .build()
            .expect("failed to build bulk client");

        let cases = [
            ("unknown_zero.bin", 0u64, "bulk-client"),
            ("tiny.bin", 1u64, "small-client"),
            ("just_below.bin", BULK_CLIENT_THRESHOLD - 1, "small-client"),
            ("at_threshold.bin", BULK_CLIENT_THRESHOLD, "bulk-client"),
            (
                "above_threshold.bin",
                BULK_CLIENT_THRESHOLD + 512,
                "bulk-client",
            ),
        ];

        let tasks: Vec<DownloadTask> = cases
            .iter()
            .map(|(name, size, _)| DownloadTask {
                name: (*name).to_string(),
                url: format!("{server_url}/{name}"),
                destination: temp.path().join(name),
                sha1: sha1.clone(),
                size: *size,
            })
            .collect();

        let res = download_all(
            &small_client,
            &bulk_client,
            tasks,
            DownloadSource::Official,
            4,
            None,
        )
        .await;
        assert!(res.is_ok());

        let requests = recorded.lock().expect("recording mutex poisoned").clone();
        assert_eq!(requests.len(), cases.len());

        for (name, _, expected_ua) in cases {
            let expected_path = format!("/{name}");
            let matched = requests
                .iter()
                .find(|(path, _)| path == &expected_path)
                .unwrap_or_else(|| panic!("missing recorded request for {expected_path}"));
            assert_eq!(
                matched.1, expected_ua,
                "unexpected client used for {expected_path}"
            );
            assert_eq!(
                std::fs::read(temp.path().join(name)).expect("failed to read downloaded file"),
                payload
            );
        }

        server_handle.abort();
    }

    #[tokio::test]
    async fn test_download_all_prioritizes_larger_files_first() {
        let temp =
            TempDirGuard::create_in_temp("priority_order").expect("failed to create temp test dir");
        let payload = b"ordered payload".to_vec();
        let sha1 = calculate_sha1(&payload);

        let (server_url, recorded, server_handle) =
            spawn_recording_mock_server(payload.clone()).await;

        let client = test_client();
        let bulk_client = test_client();

        let tasks = vec![
            DownloadTask {
                name: "small.bin".to_string(),
                url: format!("{server_url}/small.bin"),
                destination: temp.path().join("small.bin"),
                sha1: sha1.clone(),
                size: 128,
            },
            DownloadTask {
                name: "largest.bin".to_string(),
                url: format!("{server_url}/largest.bin"),
                destination: temp.path().join("largest.bin"),
                sha1: sha1.clone(),
                size: 5 * 1024 * 1024,
            },
            DownloadTask {
                name: "zero.bin".to_string(),
                url: format!("{server_url}/zero.bin"),
                destination: temp.path().join("zero.bin"),
                sha1: sha1.clone(),
                size: 0,
            },
            DownloadTask {
                name: "medium.bin".to_string(),
                url: format!("{server_url}/medium.bin"),
                destination: temp.path().join("medium.bin"),
                sha1,
                size: 64 * 1024,
            },
        ];

        let res = download_all(
            &client,
            &bulk_client,
            tasks,
            DownloadSource::Official,
            1,
            None,
        )
        .await;
        assert!(res.is_ok());

        let paths: Vec<String> = recorded
            .lock()
            .expect("recording mutex poisoned")
            .iter()
            .map(|(path, _)| path.clone())
            .collect();
        assert_eq!(
            paths,
            vec!["/largest.bin", "/medium.bin", "/small.bin", "/zero.bin"]
        );

        server_handle.abort();
    }
}
