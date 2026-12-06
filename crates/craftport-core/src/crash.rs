// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::{
    fmt, fs,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::ExitStatus,
    time::{Duration, SystemTime},
};

use craftport_common::platform::{Libc, is_flatpak};
use zip::ZipWriter;

use crate::{CoreError, ModLoader, mods::list_mods};
use crate::{Result, system::memory_info};
use std::fmt::Write as _;

const MAX_LOG_BYTES: u64 = 20 * 1024 * 1024; // 20 MiB
const HINT_TAIL_BYTES: u64 = 64 * 1024; // 64 KiB

fn add_file_to_zip(
    zip: &mut zip::ZipWriter<fs::File>,
    entry_name: &str,
    src_path: &Path,
    options: zip::write::SimpleFileOptions,
) -> Result<()> {
    let mut src = fs::File::open(src_path).map_err(|source| CoreError::Io {
        path: src_path.to_path_buf(),
        source,
    })?;

    let len = src
        .metadata()
        .map_err(|source| CoreError::Io {
            path: src_path.to_path_buf(),
            source,
        })?
        .len();

    zip.start_file(entry_name, options)
        .map_err(|source| CoreError::Zip {
            path: src_path.to_path_buf(),
            source,
        })?;

    if len > MAX_LOG_BYTES {
        src.seek(io::SeekFrom::Start(len - MAX_LOG_BYTES))
            .map_err(|source| CoreError::Io {
                path: src_path.to_path_buf(),
                source,
            })?;
        zip.write_all(b"[Truncated: showing last 20 MiB]\n")
            .map_err(|source| CoreError::Io {
                path: src_path.to_path_buf(),
                source,
            })?;
    }

    io::copy(&mut src, zip).map_err(|source| CoreError::Io {
        path: src_path.to_path_buf(),
        source,
    })?;

    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    /// Process exited normally with a non-zero exit code (e.g., 1, 143).
    Code(i32),
    /// Process was terminated by an OS signal (e.g., 9 = SIGKILL, 11 = SIGSEGV).
    Signal(i32),
    /// Abnormal exit with neither exit code nor signal available.
    Unknown,
}

impl ExitReason {
    /// Returns `None` if the process exited cleanly (`status.success()`).
    pub fn from_status(status: ExitStatus) -> Option<Self> {
        if status.success() {
            return None;
        }

        if let Some(code) = status.code() {
            return Some(Self::Code(code));
        }

        #[cfg(unix)]
        if let Some(signal) = status.signal() {
            return Some(Self::Signal(signal));
        }

        Some(Self::Unknown)
    }

    pub fn signal_name(signal: i32) -> Option<&'static str> {
        match signal {
            2 => Some("SIGINT"),
            4 => Some("SIGILL"),
            6 => Some("SIGABRT"),
            7 => Some("SIGBUS"),
            8 => Some("SIGFPE"),
            9 => Some("SIGKILL"),
            11 => Some("SIGSEGV"),
            13 => Some("SIGPIPE"),
            15 => Some("SIGTERM"),
            _ => None,
        }
    }

    /// `SIGKILL` (9) on Linux is commonly caused by the OOM killer or `kill -9`.
    pub fn is_sigkill(self) -> bool {
        matches!(self, Self::Signal(9))
    }
}

impl fmt::Display for ExitReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Code(code) => write!(f, "Exit code {code}"),
            Self::Signal(sig) => match Self::signal_name(sig) {
                Some(name) => write!(f, "Terminated by signal {sig} ({name})"),
                None => write!(f, "Terminated by signal {sig}"),
            },
            Self::Unknown => write!(f, "Unknown exit status"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CrashContext {
    // Basic information of the instance
    pub instance_id: String,
    pub instance_name: String,
    pub game_version: String,
    pub mod_loader: ModLoader,
    pub mod_loader_version: Option<String>,

    pub game_dir: PathBuf,
    pub launcher_logs_dir: PathBuf,

    pub spawn_time: SystemTime,
    pub pid: Option<u32>,
    pub java_version: String,
    pub max_memory_mb: u32,

    pub exit_reason: ExitReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrashHint {
    OutOfMemory,
    MuslNativeCompat,
}

fn read_tail_lossy(path: &Path, max_bytes: u64) -> Option<String> {
    if max_bytes == 0 {
        return None;
    }

    let mut file = fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();

    if len == 0 {
        return None;
    }

    if len > max_bytes {
        file.seek(io::SeekFrom::Start(len - max_bytes)).ok()?;
    }

    let cap = usize::try_from(len.min(max_bytes)).ok()?;
    let mut buf = Vec::with_capacity(cap);
    file.take(max_bytes).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn is_musl_native_compat_error(log: &str) -> bool {
    let has_musl_relocation_error = log
        .lines()
        .any(|line| line.contains("Error relocating ") && line.contains("symbol not found"));

    log.contains("Error loading shared library ld-linux-")
        || log.contains("Error loading shared library libc.so.6")
        || has_musl_relocation_error
        // LWJGL native library load failure
        || (log.contains("java.lang.UnsatisfiedLinkError")
            && log.contains("Failed to dynamically load library:"))
        // Bundled OpenAL Soft C++ runtime failure under musl
        || (log.contains("std::system_error") && log.contains("No error information"))
}

fn is_modified_since(path: &Path, since: SystemTime) -> bool {
    fs::metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .and_then(|m| m.modified().ok())
        .is_some_and(|mtime| mtime >= since)
}

fn find_latest_file(
    dir: &Path,
    since: Option<SystemTime>,
    predicate: impl Fn(&str) -> bool,
) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;

    entries
        .filter_map(std::result::Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_str()?;

            if !predicate(name) {
                return None;
            }

            let path = entry.path();
            let meta = fs::metadata(&path).ok()?;
            if !meta.is_file() {
                return None;
            }

            let mtime = meta.modified().ok()?;
            if since.is_some_and(|s| mtime < s) {
                return None;
            }

            Some((path, mtime))
        })
        .max_by_key(|(_, mtime)| *mtime)
        .map(|(path, _)| path)
}

const MTIME_GRACE_PERIOD: Duration = Duration::from_secs(1);

impl CrashContext {
    /// Allow a 1-second grace period on file mtime to avoid false negatives
    /// from coarse-grained Linux filesystem timestamps.
    fn mtime_cutoff(&self) -> SystemTime {
        self.spawn_time
            .checked_sub(MTIME_GRACE_PERIOD)
            .unwrap_or(self.spawn_time)
    }

    fn detect_hint_with(
        exit_reason: ExitReason,
        output_log_tail: Option<&str>,
        is_musl: bool,
    ) -> Option<CrashHint> {
        if exit_reason.is_sigkill() {
            return Some(CrashHint::OutOfMemory);
        }

        if is_musl && output_log_tail.is_some_and(is_musl_native_compat_error) {
            return Some(CrashHint::MuslNativeCompat);
        }

        None
    }

    pub fn detect_hint(&self) -> Option<CrashHint> {
        let is_musl = Libc::current().is_musl() && !is_flatpak();

        if self.exit_reason.is_sigkill() {
            return Some(CrashHint::OutOfMemory);
        }

        if !is_musl {
            return None;
        }

        let output_log = self.game_dir.join("logs").join("game-output.log");
        let tail = is_modified_since(&output_log, self.mtime_cutoff())
            .then(|| read_tail_lossy(&output_log, HINT_TAIL_BYTES))
            .flatten();

        Self::detect_hint_with(self.exit_reason, tail.as_deref(), is_musl)
    }

    pub fn primary_log_path(&self) -> PathBuf {
        let since = self.mtime_cutoff();

        let logs_dir = self.game_dir.join("logs");

        let latest_log = logs_dir.join("latest.log");
        if is_modified_since(&latest_log, since) {
            return latest_log;
        }

        let output_log = logs_dir.join("game-output.log");
        if is_modified_since(&output_log, since) {
            return output_log;
        }

        if logs_dir.is_dir() {
            logs_dir
        } else {
            self.game_dir.clone()
        }
    }

    fn build_summary(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "Instance: {} ({})",
            self.instance_name, self.instance_id
        );
        let _ = writeln!(out, "Minecraft: {}", self.game_version);
        match &self.mod_loader_version {
            Some(ver) => {
                let _ = writeln!(out, "Mod Loader: {} {ver}", self.mod_loader.label());
            }
            None => {
                let _ = writeln!(out, "Mod Loader: {}", self.mod_loader.label());
            }
        }

        let _ = writeln!(out, "Java: {}", self.java_version);
        let _ = writeln!(out, "Max Memory: {} MiB", self.max_memory_mb);
        let _ = writeln!(out, "Exit Reason: {}", self.exit_reason);

        let session = std::env::var("XDG_SESSION_TYPE")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        let total_mem_mib = memory_info().total / (1024 * 1024);

        let _ = writeln!(out);
        let _ = writeln!(out, "Launcher: Craft Port {}", env!("CARGO_PKG_VERSION"));
        let _ = writeln!(
            out,
            "OS: {} ({})",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        let _ = writeln!(out, "Libc: {}", Libc::current().as_str());
        let _ = writeln!(out, "Flatpak: {}", is_flatpak());
        let _ = writeln!(out, "Session: {session}");
        let _ = writeln!(out, "System Memory: {total_mem_mib} MiB");

        let enabled_mods: Vec<String> = list_mods(&self.game_dir.join("mods"))
            .unwrap_or_default()
            .into_iter()
            .filter(|m| m.enabled)
            .map(|m| m.file_name)
            .collect();

        let _ = writeln!(out);

        if enabled_mods.is_empty() {
            let _ = writeln!(out, "Mods: None");
        } else {
            let _ = writeln!(out, "Mods ({}):", enabled_mods.len());
            for name in enabled_mods {
                let _ = writeln!(out, "- {name}");
            }
        }

        out
    }

    pub fn export_crash_bundle(&self, dest_zip: &Path) -> Result<()> {
        let file = fs::File::create(dest_zip).map_err(|source| CoreError::Io {
            path: dest_zip.to_path_buf(),
            source,
        })?;

        // Wrap in a closure to clean up the file on error
        let write_res = (|| -> Result<()> {
            let mut zip = ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);

            // summary.txt
            zip.start_file("summary.txt", options)
                .map_err(|source| CoreError::Zip {
                    path: dest_zip.to_path_buf(),
                    source,
                })?;
            zip.write_all(self.build_summary().as_bytes())
                .map_err(|source| CoreError::Io {
                    path: dest_zip.to_path_buf(),
                    source,
                })?;

            let since = self.mtime_cutoff();

            let logs_dir = self.game_dir.join("logs");

            // latest.log / debug.log
            let latest_log = logs_dir.join("latest.log");
            if is_modified_since(&latest_log, since) {
                add_file_to_zip(&mut zip, "latest.log", &latest_log, options)?;
            }

            let debug_log = logs_dir.join("debug.log");
            if is_modified_since(&debug_log, since) {
                add_file_to_zip(&mut zip, "debug.log", &debug_log, options)?;
            }

            // game-output.log
            let output_log = logs_dir.join("game-output.log");
            if fs::metadata(&output_log).is_ok_and(|m| {
                m.is_file() && m.len() > 0 && m.modified().is_ok_and(|mtime| mtime >= since)
            }) {
                add_file_to_zip(&mut zip, "game-output.log", &output_log, options)?;
            }

            // Latest crash-*.txt under crash-reports/ from this run
            if let Some(crash_report) =
                find_latest_file(&self.game_dir.join("crash-reports"), Some(since), |name| {
                    name.starts_with("crash-") && name.ends_with(".txt")
                })
                && let Some(name) = crash_report.file_name().and_then(|n| n.to_str())
            {
                add_file_to_zip(&mut zip, name, &crash_report, options)?;
            }

            // hs_err_pid*.log (match the exact PID from this run first, otherwise fall back to the most recent file)

            let hs_err = self
                .pid
                .map(|pid| self.game_dir.join(format!("hs_err_pid{pid}.log")))
                .filter(|path| path.is_file())
                .or_else(|| {
                    find_latest_file(&self.game_dir, Some(since), |name| {
                        name.starts_with("hs_err_pid") && name.ends_with(".log")
                    })
                });

            if let Some(hs_err) = hs_err
                && let Some(name) = hs_err.file_name().and_then(|n| n.to_str())
            {
                add_file_to_zip(&mut zip, name, &hs_err, options)?;
            }

            // Latest launcher log (craft-port.*.log)
            if let Some(launcher_log) = find_latest_file(&self.launcher_logs_dir, None, |name| {
                name.starts_with("craft-port.") && name.ends_with(".log")
            }) {
                add_file_to_zip(&mut zip, "launcher.log", &launcher_log, options)?;
            }

            zip.finish().map_err(|source| CoreError::Zip {
                path: dest_zip.to_path_buf(),
                source,
            })?;

            Ok(())
        })();

        if write_res.is_err() {
            let _ = fs::remove_file(dest_zip);
        }

        write_res
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craftport_common::fs::TempDirGuard;
    use std::collections::BTreeMap;
    use std::io::Read;
    use std::time::UNIX_EPOCH;
    use zip::ZipArchive;

    fn write_file_with_mtime(path: &Path, content: &[u8], mtime: SystemTime) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("failed to create parent directory");
        }
        let mut file = fs::File::create(path).expect("failed to create test file");
        file.write_all(content).expect("failed to write test file");
        file.set_modified(mtime).expect("failed to set file mtime");
    }

    fn mock_context(
        game_dir: PathBuf,
        launcher_logs_dir: PathBuf,
        spawn_time: SystemTime,
    ) -> CrashContext {
        CrashContext {
            instance_id: "fabric-1-21".to_string(),
            instance_name: "Fabric 1.21".to_string(),
            game_version: "1.21.1".to_string(),
            mod_loader: ModLoader::Fabric,
            mod_loader_version: Some("0.16.5".to_string()),
            game_dir,
            launcher_logs_dir,
            spawn_time,
            pid: Some(4242),
            java_version: "21.0.4".to_string(),
            max_memory_mb: 4096,
            exit_reason: ExitReason::Code(1),
        }
    }

    fn read_zip_entries(zip_path: &Path) -> BTreeMap<String, Vec<u8>> {
        let file = fs::File::open(zip_path).expect("failed to open exported zip");
        let mut archive = ZipArchive::new(file).expect("exported file should be a valid zip");
        let mut entries = BTreeMap::new();
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).expect("failed to read zip entry");
            let mut buf = Vec::new();
            entry
                .read_to_end(&mut buf)
                .expect("failed to decompress zip entry");
            entries.insert(entry.name().to_string(), buf);
        }
        entries
    }

    #[cfg(unix)]
    #[test]
    fn test_exit_reason_from_status() {
        let ok_status = ExitStatus::from_raw(0);
        assert_eq!(ExitReason::from_status(ok_status), None);

        let code_1 = ExitStatus::from_raw(1 << 8);
        assert_eq!(ExitReason::from_status(code_1), Some(ExitReason::Code(1)));

        let code_143 = ExitStatus::from_raw(143 << 8);
        assert_eq!(
            ExitReason::from_status(code_143),
            Some(ExitReason::Code(143))
        );

        let sigkill = ExitStatus::from_raw(9);
        assert_eq!(
            ExitReason::from_status(sigkill),
            Some(ExitReason::Signal(9))
        );

        let sigsegv = ExitStatus::from_raw(11);
        assert_eq!(
            ExitReason::from_status(sigsegv),
            Some(ExitReason::Signal(11))
        );
    }

    #[test]
    fn test_exit_reason_signal_name_is_sigkill_and_display() {
        let known_signals = [
            (2, "SIGINT"),
            (4, "SIGILL"),
            (6, "SIGABRT"),
            (7, "SIGBUS"),
            (8, "SIGFPE"),
            (9, "SIGKILL"),
            (11, "SIGSEGV"),
            (13, "SIGPIPE"),
            (15, "SIGTERM"),
        ];

        for (sig, expected_name) in known_signals {
            assert_eq!(ExitReason::signal_name(sig), Some(expected_name));
            assert_eq!(
                ExitReason::Signal(sig).to_string(),
                format!("Terminated by signal {sig} ({expected_name})")
            );
        }

        assert_eq!(ExitReason::signal_name(99), None);
        assert_eq!(
            ExitReason::Signal(99).to_string(),
            "Terminated by signal 99"
        );
        assert_eq!(ExitReason::Code(255).to_string(), "Exit code 255");
        assert_eq!(ExitReason::Unknown.to_string(), "Unknown exit status");

        assert!(ExitReason::Signal(9).is_sigkill());
        assert!(!ExitReason::Code(9).is_sigkill());
        assert!(!ExitReason::Signal(11).is_sigkill());
        assert!(!ExitReason::Unknown.is_sigkill());
    }

    #[test]
    fn test_mtime_cutoff_grace_period() {
        let spawn = UNIX_EPOCH + Duration::from_secs(100);
        let ctx = mock_context(PathBuf::from("/game"), PathBuf::from("/logs"), spawn);
        assert_eq!(ctx.mtime_cutoff(), UNIX_EPOCH + Duration::from_secs(99));

        let expected_epoch_cutoff = UNIX_EPOCH
            .checked_sub(MTIME_GRACE_PERIOD)
            .unwrap_or(UNIX_EPOCH);
        let epoch_ctx = mock_context(PathBuf::from("/game"), PathBuf::from("/logs"), UNIX_EPOCH);
        assert_eq!(epoch_ctx.mtime_cutoff(), expected_epoch_cutoff);
    }

    #[test]
    fn test_primary_log_path_priority_and_fallbacks() {
        let temp =
            TempDirGuard::create_in_temp("craftport-crash-primary-log").expect("create temp dir");
        let game_dir = temp.path().join("game");
        let launcher_logs_dir = temp.path().join("launcher-logs");
        fs::create_dir_all(&game_dir).expect("create game dir");

        let spawn_time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let ctx = mock_context(game_dir.clone(), launcher_logs_dir, spawn_time);

        // 1. Neither logs dir nor log files exist -> fall back to game_dir
        assert_eq!(ctx.primary_log_path(), game_dir);

        // 2. logs dir exists, but logs are stale -> fall back to logs dir
        let logs_dir = game_dir.join("logs");
        let latest_log = logs_dir.join("latest.log");
        let output_log = logs_dir.join("game-output.log");
        let stale_time = spawn_time - Duration::from_secs(10);
        write_file_with_mtime(&latest_log, b"old latest", stale_time);
        write_file_with_mtime(&output_log, b"old output", stale_time);
        assert_eq!(ctx.primary_log_path(), logs_dir);

        // 3. Only game-output.log is within the 1s grace period -> returns game-output.log
        let grace_time = spawn_time - Duration::from_millis(500);
        write_file_with_mtime(&output_log, b"fresh output", grace_time);
        assert_eq!(ctx.primary_log_path(), output_log);

        // 4. Both latest.log and game-output.log are fresh -> prefers latest.log
        write_file_with_mtime(
            &latest_log,
            b"fresh latest",
            spawn_time + Duration::from_secs(1),
        );
        assert_eq!(ctx.primary_log_path(), latest_log);
    }

    #[test]
    fn test_build_summary_with_and_without_mods() {
        let temp =
            TempDirGuard::create_in_temp("craftport-crash-summary").expect("create temp dir");
        let game_dir = temp.path().join("game");
        let launcher_logs_dir = temp.path().join("launcher-logs");
        let spawn_time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);

        // Without mods and without mod_loader_version
        let mut ctx = mock_context(game_dir.clone(), launcher_logs_dir, spawn_time);
        ctx.mod_loader = ModLoader::Vanilla;
        ctx.mod_loader_version = None;
        ctx.exit_reason = ExitReason::Signal(9);

        let summary_no_mods = ctx.build_summary();
        assert!(summary_no_mods.contains("Instance: Fabric 1.21 (fabric-1-21)\n"));
        assert!(summary_no_mods.contains("Minecraft: 1.21.1\n"));
        assert!(summary_no_mods.contains("Mod Loader: Vanilla\n"));
        assert!(summary_no_mods.contains("Java: 21.0.4\n"));
        assert!(summary_no_mods.contains("Max Memory: 4096 MiB\n"));
        assert!(summary_no_mods.contains("Exit Reason: Terminated by signal 9 (SIGKILL)\n"));
        assert!(summary_no_mods.contains(&format!(
            "Launcher: Craft Port {}\n",
            env!("CARGO_PKG_VERSION")
        )));
        assert!(summary_no_mods.contains("OS: "));
        assert!(summary_no_mods.contains(&format!("Libc: {}\n", Libc::current().as_str())));
        assert!(summary_no_mods.contains("Flatpak: "));
        assert!(summary_no_mods.contains("Session: "));
        assert!(summary_no_mods.contains("System Memory: "));
        assert!(summary_no_mods.contains("Mods: None\n"));

        // With enabled and disabled mods plus mod_loader_version
        ctx.mod_loader = ModLoader::Fabric;
        ctx.mod_loader_version = Some("0.16.5".to_string());
        let mods_dir = game_dir.join("mods");
        write_file_with_mtime(&mods_dir.join("sodium.jar"), b"jar", spawn_time);
        write_file_with_mtime(&mods_dir.join("lithium.jar"), b"jar", spawn_time);
        write_file_with_mtime(&mods_dir.join("disabled.jar.disabled"), b"jar", spawn_time);

        let summary_with_mods = ctx.build_summary();
        assert!(summary_with_mods.contains("Mod Loader: Fabric 0.16.5\n"));
        assert!(summary_with_mods.contains("Mods (2):\n"));
        assert!(summary_with_mods.contains("- sodium.jar\n"));
        assert!(summary_with_mods.contains("- lithium.jar\n"));
        assert!(!summary_with_mods.contains("disabled.jar.disabled"));
    }

    #[test]
    fn test_export_crash_bundle_collects_fresh_files_and_filters_stale() {
        let temp = TempDirGuard::create_in_temp("craftport-crash-export").expect("create temp dir");
        let game_dir = temp.path().join("game");
        let launcher_logs_dir = temp.path().join("launcher-logs");
        let spawn_time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let stale_time = spawn_time - Duration::from_secs(10);
        let fresh_1 = spawn_time + Duration::from_secs(1);
        let fresh_2 = spawn_time + Duration::from_secs(2);

        // Fresh logs
        let logs_dir = game_dir.join("logs");
        write_file_with_mtime(&logs_dir.join("latest.log"), b"latest content", fresh_1);
        write_file_with_mtime(&logs_dir.join("debug.log"), b"debug content", fresh_1);
        write_file_with_mtime(
            &logs_dir.join("game-output.log"),
            b"stdout/stderr output",
            fresh_1,
        );

        // Crash reports: one stale, two fresh, one unrelated file
        let crash_dir = game_dir.join("crash-reports");
        write_file_with_mtime(&crash_dir.join("crash-old.txt"), b"stale crash", stale_time);
        write_file_with_mtime(
            &crash_dir.join("crash-earlier.txt"),
            b"earlier crash",
            fresh_1,
        );
        write_file_with_mtime(
            &crash_dir.join("crash-latest.txt"),
            b"actual crash report",
            fresh_2,
        );
        write_file_with_mtime(&crash_dir.join("notes.txt"), b"not a crash", fresh_2);

        // hs_err: exact PID match should win over a newer unrelated PID file
        write_file_with_mtime(
            &game_dir.join("hs_err_pid4242.log"),
            b"exact pid hs_err",
            fresh_1,
        );
        write_file_with_mtime(
            &game_dir.join("hs_err_pid9999.log"),
            b"other pid hs_err",
            fresh_2,
        );

        // Launcher logs: picks latest craft-port.*.log regardless of spawn_time
        write_file_with_mtime(
            &launcher_logs_dir.join("craft-port.2026-01-01.log"),
            b"older launcher log",
            stale_time,
        );
        write_file_with_mtime(
            &launcher_logs_dir.join("craft-port.2026-01-02.log"),
            b"latest launcher log",
            fresh_1,
        );
        write_file_with_mtime(
            &launcher_logs_dir.join("other.log"),
            b"ignored log",
            fresh_2,
        );

        let ctx = mock_context(game_dir, launcher_logs_dir, spawn_time);
        let dest_zip = temp.path().join("bundle.zip");
        ctx.export_crash_bundle(&dest_zip)
            .expect("export_crash_bundle should succeed");

        let entries = read_zip_entries(&dest_zip);
        assert!(entries.contains_key("summary.txt"));
        assert_eq!(
            entries.get("latest.log").map(Vec::as_slice),
            Some(b"latest content".as_slice())
        );
        assert_eq!(
            entries.get("debug.log").map(Vec::as_slice),
            Some(b"debug content".as_slice())
        );
        assert_eq!(
            entries.get("game-output.log").map(Vec::as_slice),
            Some(b"stdout/stderr output".as_slice())
        );
        assert_eq!(
            entries.get("crash-latest.txt").map(Vec::as_slice),
            Some(b"actual crash report".as_slice())
        );
        assert!(!entries.contains_key("crash-old.txt"));
        assert!(!entries.contains_key("crash-earlier.txt"));
        assert!(!entries.contains_key("notes.txt"));
        assert_eq!(
            entries.get("hs_err_pid4242.log").map(Vec::as_slice),
            Some(b"exact pid hs_err".as_slice())
        );
        assert!(!entries.contains_key("hs_err_pid9999.log"));
        assert_eq!(
            entries.get("launcher.log").map(Vec::as_slice),
            Some(b"latest launcher log".as_slice())
        );
    }

    #[test]
    fn test_export_crash_bundle_skips_stale_or_empty_logs_and_falls_back_hs_err() {
        let temp = TempDirGuard::create_in_temp("craftport-crash-export-fallback")
            .expect("create temp dir");
        let game_dir = temp.path().join("game");
        let launcher_logs_dir = temp.path().join("launcher-logs");
        let spawn_time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let stale_time = spawn_time - Duration::from_secs(10);
        let fresh_1 = spawn_time + Duration::from_secs(1);
        let fresh_2 = spawn_time + Duration::from_secs(2);

        let logs_dir = game_dir.join("logs");
        write_file_with_mtime(&logs_dir.join("latest.log"), b"stale latest", stale_time);
        write_file_with_mtime(&logs_dir.join("debug.log"), b"stale debug", stale_time);
        // Empty fresh game-output.log should be excluded
        write_file_with_mtime(&logs_dir.join("game-output.log"), b"", fresh_1);

        // No hs_err_pid4242.log -> should fall back to latest fresh hs_err_pid*.log
        write_file_with_mtime(
            &game_dir.join("hs_err_pid1111.log"),
            b"stale hs_err",
            stale_time,
        );
        write_file_with_mtime(
            &game_dir.join("hs_err_pid2222.log"),
            b"earlier fresh",
            fresh_1,
        );
        write_file_with_mtime(
            &game_dir.join("hs_err_pid3333.log"),
            b"latest fresh",
            fresh_2,
        );

        let ctx = mock_context(game_dir, launcher_logs_dir, spawn_time);
        let dest_zip = temp.path().join("fallback.zip");
        ctx.export_crash_bundle(&dest_zip)
            .expect("export_crash_bundle should succeed");

        let entries = read_zip_entries(&dest_zip);
        assert_eq!(entries.len(), 2);
        assert!(entries.contains_key("summary.txt"));
        assert_eq!(
            entries.get("hs_err_pid3333.log").map(Vec::as_slice),
            Some(b"latest fresh".as_slice())
        );

        // Stale non-empty game-output.log should also be excluded
        write_file_with_mtime(&logs_dir.join("game-output.log"), b"old output", stale_time);
        let dest_zip_2 = temp.path().join("stale-output.zip");
        ctx.export_crash_bundle(&dest_zip_2)
            .expect("export_crash_bundle should succeed");
        let entries_2 = read_zip_entries(&dest_zip_2);
        assert!(!entries_2.contains_key("game-output.log"));
    }

    #[test]
    fn test_export_crash_bundle_truncates_large_log() {
        let temp =
            TempDirGuard::create_in_temp("craftport-crash-truncate").expect("create temp dir");
        let game_dir = temp.path().join("game");
        let launcher_logs_dir = temp.path().join("launcher-logs");
        let spawn_time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let fresh = spawn_time + Duration::from_secs(1);

        let latest_log = game_dir.join("logs").join("latest.log");
        fs::create_dir_all(latest_log.parent().expect("has parent")).expect("create logs dir");

        let extra_prefix = vec![b'A'; 128];
        let marker = b"END_OF_LOG_12345";
        let middle_chunk = vec![b'B'; 64 * 1024];
        let total_middle = (MAX_LOG_BYTES as usize) - marker.len();

        {
            let mut f = fs::File::create(&latest_log).expect("create large log");
            f.write_all(&extra_prefix).expect("write prefix");
            let mut remaining = total_middle;
            while remaining > 0 {
                let n = remaining.min(middle_chunk.len());
                f.write_all(&middle_chunk[..n]).expect("write middle");
                remaining -= n;
            }
            f.write_all(marker).expect("write tail marker");
            f.set_modified(fresh).expect("set mtime");
        }

        let ctx = mock_context(game_dir, launcher_logs_dir, spawn_time);
        let dest_zip = temp.path().join("truncated.zip");
        ctx.export_crash_bundle(&dest_zip)
            .expect("export_crash_bundle should succeed for oversized log");

        let entries = read_zip_entries(&dest_zip);
        let content = entries
            .get("latest.log")
            .expect("latest.log should be included");

        let header = b"[Truncated: showing last 20 MiB]\n";
        assert!(content.starts_with(header));
        assert_eq!(content.len(), header.len() + MAX_LOG_BYTES as usize);
        assert!(!content[header.len()..].contains(&b'A'));
        assert!(content.ends_with(marker));
    }

    #[test]
    fn test_export_crash_bundle_invalid_destination_returns_io_error() {
        let temp = TempDirGuard::create_in_temp("craftport-crash-err").expect("create temp dir");
        let game_dir = temp.path().join("game");
        let launcher_logs_dir = temp.path().join("launcher-logs");
        let spawn_time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let ctx = mock_context(game_dir, launcher_logs_dir, spawn_time);

        // Passing an existing directory path as dest_zip must fail with CoreError::Io
        let err = ctx
            .export_crash_bundle(temp.path())
            .expect_err("directory destination should fail");
        assert!(matches!(err, CoreError::Io { path, .. } if path == temp.path()));
    }

    #[test]
    fn test_read_tail_lossy() {
        let temp = TempDirGuard::create_in_temp("craftport-crash-tail").expect("create temp dir");

        // 1. Missing file returns None
        assert_eq!(read_tail_lossy(&temp.path().join("missing.log"), 64), None);

        // 2. Empty file returns None
        let empty = temp.path().join("empty.log");
        fs::write(&empty, b"").expect("write empty file");
        assert_eq!(read_tail_lossy(&empty, 64), None);

        // 3. max_bytes == 0 returns None even for non-empty file
        let small = temp.path().join("small.log");
        fs::write(&small, b"hello world").expect("write small file");
        assert_eq!(read_tail_lossy(&small, 0), None);

        // 4. File smaller than or equal to max_bytes returns full contents
        assert_eq!(read_tail_lossy(&small, 64).as_deref(), Some("hello world"));
        assert_eq!(read_tail_lossy(&small, 11).as_deref(), Some("hello world"));

        // 5. File larger than max_bytes returns only the last max_bytes
        assert_eq!(read_tail_lossy(&small, 5).as_deref(), Some("world"));

        // 6. Truncating in the middle of a multi-byte UTF-8 character decodes lossily
        let utf8_path = temp.path().join("utf8.log");
        // "abc" (3 bytes) + "中" (3 bytes: E4 B8 AD) + "ok" (2 bytes) = 8 bytes
        fs::write(&utf8_path, "abc中ok".as_bytes()).expect("write utf8 file");
        // Last 4 bytes = [B8, AD, b'o', b'k'] -> replacement chars followed by "ok"
        let tail = read_tail_lossy(&utf8_path, 4).expect("should read lossy tail");
        assert!(tail.ends_with("ok"));
        assert!(tail.contains('\u{FFFD}'));
    }

    #[test]
    fn test_is_musl_native_compat_error() {
        // Positive cases
        assert!(is_musl_native_compat_error(
            "Error loading shared library ld-linux-x86-64.so.2: No such file or directory"
        ));
        assert!(is_musl_native_compat_error(
            "Error loading shared library libc.so.6: No such file or directory (needed by libglfw.so)"
        ));
        assert!(is_musl_native_compat_error(
            "Error relocating /tmp/libglfw.so: __printf_chk: symbol not found"
        ));
        assert!(is_musl_native_compat_error(
            "Failed to dynamically load library: /tmp/libopenal.so\njava.lang.UnsatisfiedLinkError: dlopen failed"
        ));
        assert!(is_musl_native_compat_error(
            "terminate called after throwing an instance of 'std::system_error'\n  what():  No error information"
        ));

        // Negative cases
        assert!(!is_musl_native_compat_error(""));
        assert!(!is_musl_native_compat_error(
            "[main/ERROR]: java.lang.NullPointerException"
        ));
        // "Error relocating " and "symbol not found" on different lines must not match
        assert!(!is_musl_native_compat_error(
            "Error relocating something\nunrelated line: symbol not found"
        ));
        // Only one half of paired patterns must not match
        assert!(!is_musl_native_compat_error(
            "java.lang.UnsatisfiedLinkError: no foo in java.library.path"
        ));
        assert!(!is_musl_native_compat_error(
            "Failed to dynamically load library: /tmp/libfoo.so"
        ));
        assert!(!is_musl_native_compat_error(
            "terminate called after throwing an instance of 'std::system_error'"
        ));
        assert!(!is_musl_native_compat_error("No error information"));
    }

    #[test]
    fn test_detect_hint_with() {
        let musl_err = Some("Error loading shared library libc.so.6: No such file or directory");

        // SIGKILL takes precedence over musl native compat error
        assert_eq!(
            CrashContext::detect_hint_with(ExitReason::Signal(9), musl_err, true),
            Some(CrashHint::OutOfMemory)
        );
        assert_eq!(
            CrashContext::detect_hint_with(ExitReason::Signal(9), None, false),
            Some(CrashHint::OutOfMemory)
        );

        // musl + non-SIGKILL + compat error -> MuslNativeCompat
        assert_eq!(
            CrashContext::detect_hint_with(ExitReason::Code(1), musl_err, true),
            Some(CrashHint::MuslNativeCompat)
        );
        assert_eq!(
            CrashContext::detect_hint_with(ExitReason::Signal(6), musl_err, true),
            Some(CrashHint::MuslNativeCompat)
        );

        // Non-musl suppresses MuslNativeCompat even if log matches
        assert_eq!(
            CrashContext::detect_hint_with(ExitReason::Code(1), musl_err, false),
            None
        );

        // musl with normal or missing log -> None
        assert_eq!(
            CrashContext::detect_hint_with(ExitReason::Code(1), Some("normal crash"), true),
            None
        );
        assert_eq!(
            CrashContext::detect_hint_with(ExitReason::Code(1), None, true),
            None
        );
    }

    #[test]
    fn test_detect_hint_end_to_end() {
        let temp = TempDirGuard::create_in_temp("craftport-crash-hint").expect("create temp dir");
        let game_dir = temp.path().join("game");
        let launcher_logs_dir = temp.path().join("launcher-logs");
        let spawn_time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let stale_time = spawn_time - Duration::from_secs(10);
        let fresh_time = spawn_time + Duration::from_secs(1);

        // 1. SIGKILL always returns OutOfMemory regardless of libc or logs
        let mut sigkill_ctx = mock_context(game_dir.clone(), launcher_logs_dir.clone(), spawn_time);
        sigkill_ctx.exit_reason = ExitReason::Signal(9);
        assert_eq!(sigkill_ctx.detect_hint(), Some(CrashHint::OutOfMemory));

        // 2. Stale game-output.log with musl error is ignored
        let output_log = game_dir.join("logs").join("game-output.log");
        write_file_with_mtime(
            &output_log,
            b"Error loading shared library libc.so.6: No such file or directory\n",
            stale_time,
        );
        let ctx = mock_context(game_dir, launcher_logs_dir, spawn_time);
        assert_eq!(ctx.detect_hint(), None);

        // 3. Fresh game-output.log with musl error returns MuslNativeCompat iff musl & non-Flatpak
        write_file_with_mtime(
            &output_log,
            b"Error loading shared library libc.so.6: No such file or directory\n",
            fresh_time,
        );
        let expected = if Libc::current().is_musl() && !is_flatpak() {
            Some(CrashHint::MuslNativeCompat)
        } else {
            None
        };
        assert_eq!(ctx.detect_hint(), expected);
    }
}
