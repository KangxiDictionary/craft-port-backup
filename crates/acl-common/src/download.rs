// SPDX-FileCopyrightText: 2026 The Adwaita Craft Launcher Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::{Path, PathBuf};

use sha1::{Digest, Sha1};
use sha2::Sha256;
use thiserror::Error;
use tokio::io::AsyncWriteExt;

pub trait ProgressReporter: Send + Sync {
    fn report(&self, done: u64, total: u64);
}

#[derive(Debug, Error)]
pub enum DownloadError {
    #[error("HTTP request failed for '{url}': {source}")]
    Http {
        url: String,
        #[source]
        source: reqwest::Error,
    },

    #[error("I/O error at path '{path}': {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("Checksum mismatch for '{path}': expected {expected}, got {actual}")]
    ChecksumMismatch {
        path: PathBuf,
        expected: String,
        actual: String,
    },
}

pub type Result<T> = std::result::Result<T, DownloadError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checksum {
    Sha1(String),
    Sha256(String),
}

fn part_path(dest: &Path) -> PathBuf {
    let mut path = dest.as_os_str().to_os_string();
    path.push(".part");
    PathBuf::from(path)
}

/// Downloads a single or large file. Avoid using this for batch-downloading many small files.
pub async fn download_file(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    expected_size: Option<u64>,
    checksum: Option<Checksum>,
    reporter: Option<&dyn ProgressReporter>,
) -> Result<()> {
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|source| DownloadError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
    }

    let tmp = part_path(dest);

    if let Err(err) = download_to_part(client, url, &tmp, expected_size, checksum, reporter).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(err);
    }

    tokio::fs::rename(&tmp, dest)
        .await
        .map_err(|source| DownloadError::Io {
            path: dest.to_path_buf(),
            source,
        })?;

    Ok(())
}

async fn download_to_part(
    client: &reqwest::Client,
    url: &str,
    tmp: &Path,
    expected_size: Option<u64>,
    checksum: Option<Checksum>,
    reporter: Option<&dyn ProgressReporter>,
) -> Result<()> {
    let mut resp = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|source| DownloadError::Http {
            url: url.to_string(),
            source,
        })?;

    let total = resp.content_length().or(expected_size).unwrap_or(0);
    let mut downloaded: u64 = 0;

    let mut file = tokio::fs::File::create(tmp)
        .await
        .map_err(|source| DownloadError::Io {
            path: tmp.to_path_buf(),
            source,
        })?;

    let mut sha1_hasher = matches!(checksum, Some(Checksum::Sha1(_))).then(Sha1::new);
    let mut sha256_hasher = matches!(checksum, Some(Checksum::Sha256(_))).then(Sha256::new);

    if let Some(r) = reporter {
        r.report(0, total);
    }

    while let Some(chunk) = resp.chunk().await.map_err(|source| DownloadError::Http {
        url: url.to_string(),
        source,
    })? {
        file.write_all(&chunk)
            .await
            .map_err(|source| DownloadError::Io {
                path: tmp.to_path_buf(),
                source,
            })?;

        if let Some(h) = &mut sha1_hasher {
            h.update(&chunk);
        }
        if let Some(h) = &mut sha256_hasher {
            h.update(&chunk);
        }

        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if let Some(r) = reporter {
            r.report(downloaded, total.max(downloaded));
        }
    }

    // Ensure all pending async writes in Tokio's blocking pool finish before renaming.
    file.flush().await.map_err(|source| DownloadError::Io {
        path: tmp.to_path_buf(),
        source,
    })?;

    match checksum {
        Some(Checksum::Sha1(expected)) => {
            if let Some(h) = sha1_hasher {
                let actual = hex::encode(h.finalize());
                if !actual.eq_ignore_ascii_case(expected.trim()) {
                    return Err(DownloadError::ChecksumMismatch {
                        path: tmp.to_path_buf(),
                        expected,
                        actual,
                    });
                }
            }
        }
        Some(Checksum::Sha256(expected)) => {
            if let Some(h) = sha256_hasher {
                let actual = hex::encode(h.finalize());
                if !actual.eq_ignore_ascii_case(expected.trim()) {
                    return Err(DownloadError::ChecksumMismatch {
                        path: tmp.to_path_buf(),
                        expected,
                        actual,
                    });
                }
            }
        }
        None => {}
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::TempDirGuard;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct RecordingReporter {
        events: Mutex<Vec<(u64, u64)>>,
    }

    impl RecordingReporter {
        fn new() -> Self {
            Self {
                events: Mutex::new(Vec::new()),
            }
        }

        fn snapshot(&self) -> Vec<(u64, u64)> {
            self.events.lock().expect("reporter mutex poisoned").clone()
        }
    }

    impl ProgressReporter for RecordingReporter {
        fn report(&self, done: u64, total: u64) {
            self.events
                .lock()
                .expect("reporter mutex poisoned")
                .push((done, total));
        }
    }

    async fn spawn_mock_server(status_line: &'static str, body: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("failed to bind local mock listener");
        let addr = listener.local_addr().expect("failed to read local addr");

        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0_u8; 1024];
                let mut req = Vec::new();
                while let Ok(n) = stream.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&buf[..n]);
                    if req.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }

                let header = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes()).await;
                let _ = stream.write_all(&body).await;
                let _ = stream.shutdown().await;
            }
        });

        format!("http://{addr}/file.bin")
    }

    fn test_client() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("failed to build test reqwest client")
    }

    #[test]
    fn test_part_path_preserves_existing_extension() {
        assert_eq!(
            part_path(Path::new("/tmp/runtime.tar.gz")),
            PathBuf::from("/tmp/runtime.tar.gz.part")
        );
        assert_eq!(
            part_path(Path::new("/tmp/file")),
            PathBuf::from("/tmp/file.part")
        );
    }

    #[test]
    fn test_download_error_display() {
        let io_err = DownloadError::Io {
            path: PathBuf::from("/tmp/test.bin"),
            source: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied"),
        };
        assert_eq!(
            io_err.to_string(),
            "I/O error at path '/tmp/test.bin': denied"
        );

        let mismatch = DownloadError::ChecksumMismatch {
            path: PathBuf::from("/tmp/test.bin"),
            expected: "aaa".to_string(),
            actual: "bbb".to_string(),
        };
        assert_eq!(
            mismatch.to_string(),
            "Checksum mismatch for '/tmp/test.bin': expected aaa, got bbb"
        );
    }

    #[tokio::test]
    async fn test_download_file_success_and_progress() {
        let payload = b"hello acl common downloader".to_vec();
        let url = spawn_mock_server("200 OK", payload.clone()).await;

        let temp = TempDirGuard::create_in_temp("dl_ok").expect("failed to create temp dir");
        let dest = temp.path().join("nested").join("output.tar.gz");
        let reporter = RecordingReporter::new();

        download_file(&test_client(), &url, &dest, None, None, Some(&reporter))
            .await
            .expect("download should succeed");

        assert_eq!(
            std::fs::read(&dest).expect("failed to read downloaded file"),
            payload
        );
        assert!(!part_path(&dest).exists());

        let events = reporter.snapshot();
        assert!(events.len() >= 2);
        assert_eq!(events.first().copied(), Some((0, payload.len() as u64)));
        assert_eq!(
            events.last().copied(),
            Some((payload.len() as u64, payload.len() as u64))
        );
    }

    #[tokio::test]
    async fn test_download_file_checksum_sha1_and_sha256_valid() {
        let payload = b"checksum verified payload".to_vec();
        let expected_sha1 = crate::hash::sha1_hex(&payload);
        let expected_sha256 = crate::hash::sha256_hex(&payload);
        let temp = TempDirGuard::create_in_temp("dl_checksum_ok").expect("failed to create temp");

        // SHA-1 with uppercase and surrounding whitespace should still match.
        let url1 = spawn_mock_server("200 OK", payload.clone()).await;
        let dest1 = temp.path().join("sha1.bin");
        download_file(
            &test_client(),
            &url1,
            &dest1,
            Some(payload.len() as u64),
            Some(Checksum::Sha1(format!(
                "  {}  ",
                expected_sha1.to_uppercase()
            ))),
            None,
        )
        .await
        .expect("sha1 download should succeed");
        assert_eq!(std::fs::read(&dest1).expect("read sha1"), payload);

        // SHA-256 verification.
        let url2 = spawn_mock_server("200 OK", payload.clone()).await;
        let dest2 = temp.path().join("sha256.bin");
        download_file(
            &test_client(),
            &url2,
            &dest2,
            Some(payload.len() as u64),
            Some(Checksum::Sha256(expected_sha256)),
            None,
        )
        .await
        .expect("sha256 download should succeed");
        assert_eq!(std::fs::read(&dest2).expect("read sha256"), payload);
    }

    #[tokio::test]
    async fn test_download_file_checksum_mismatch_cleans_up_part() {
        let payload = b"corrupted payload".to_vec();
        let temp = TempDirGuard::create_in_temp("dl_checksum_bad").expect("failed to create temp");

        // SHA-1 mismatch.
        let url1 = spawn_mock_server("200 OK", payload.clone()).await;
        let dest1 = temp.path().join("bad_sha1.bin");
        let err1 = download_file(
            &test_client(),
            &url1,
            &dest1,
            None,
            Some(Checksum::Sha1(
                "0000000000000000000000000000000000000000".to_string(),
            )),
            None,
        )
        .await
        .expect_err("sha1 mismatch should fail");
        assert!(matches!(err1, DownloadError::ChecksumMismatch { .. }));
        assert!(!dest1.exists());
        assert!(!part_path(&dest1).exists());

        // SHA-256 mismatch.
        let url2 = spawn_mock_server("200 OK", payload).await;
        let dest2 = temp.path().join("bad_sha256.bin");
        let err2 = download_file(
            &test_client(),
            &url2,
            &dest2,
            None,
            Some(Checksum::Sha256("deadbeef".to_string())),
            None,
        )
        .await
        .expect_err("sha256 mismatch should fail");
        assert!(matches!(err2, DownloadError::ChecksumMismatch { .. }));
        assert!(!dest2.exists());
        assert!(!part_path(&dest2).exists());
    }

    #[tokio::test]
    async fn test_download_file_http_error_cleans_up() {
        let url = spawn_mock_server("404 Not Found", b"not found".to_vec()).await;
        let temp = TempDirGuard::create_in_temp("dl_404").expect("failed to create temp dir");
        let dest = temp.path().join("missing.bin");

        let err = download_file(&test_client(), &url, &dest, None, None, None)
            .await
            .expect_err("404 response should fail");

        assert!(matches!(err, DownloadError::Http { .. }));
        assert!(!dest.exists());
        assert!(!part_path(&dest).exists());
    }
}
