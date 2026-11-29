use crate::clock;
use crate::config::{Config, replace_file};
use crate::win32;
use anyhow::{Context, Result, anyhow};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

/// Windows creation flag to hide console windows when spawning FFmpeg.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Permanent GitHub Release archive hosting the prebuilt Windows FFmpeg 8.1.1 binary.
pub const FFMPEG_ZIP_URL: &str =
    "https://github.com/LabelTranslator/LiteClip/releases/download/ffmpeg-8.1.1/ffmpeg-8.1.1-win64.zip";
pub const FFMPEG_ZIP_SHA256: &str =
    "2c680983b8dab11ba75738a02955b385267b2f61fef4105223154ee4b2593299";
pub const FFMPEG_ZIP_BYTES: u64 = 87_024_629;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MediaInfo {
    pub duration: f64,
    pub width: i32,
    pub height: i32,
    pub codec: String,
    pub audio: Vec<String>,
    #[serde(default)]
    pub fps: f64,
}

pub struct Ffmpeg;

impl Ffmpeg {
    /// Default location where LiteClip stores its bundled `ffmpeg.exe`.
    pub fn bundled_path() -> PathBuf {
        let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
        Config::local_dir().join("ffmpeg").join(name)
    }

    /// Finds FFmpeg: explicit `cfg.ffmpeg_path`, then `%LOCALAPPDATA%\LiteClip\ffmpeg\ffmpeg.exe`,
    /// then next to current exe, then `PATH`.
    pub fn find(cfg: &Config) -> Option<PathBuf> {
        let exe_name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };

        if !cfg.ffmpeg_path.is_empty() && !cfg.ffmpeg_path.eq_ignore_ascii_case("auto") {
            let p = PathBuf::from(&cfg.ffmpeg_path);
            if p.is_file() {
                return Some(p.canonicalize().unwrap_or(p));
            }
        }

        let bundled = Self::bundled_path();
        if bundled.is_file() {
            return Some(bundled);
        }

        if let Ok(cur_exe) = std::env::current_exe()
            && let Some(dir) = cur_exe.parent()
        {
            let sibling = dir.join(exe_name);
            if sibling.is_file() {
                return Some(sibling);
            }
        }

        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let candidate = dir.join(exe_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }

    /// Downloads, SHA-256 verifies, and extracts the bundled FFmpeg binary on first launch.
    pub fn download_bundled(on_progress: &dyn Fn(&str, f32)) -> Result<PathBuf> {
        let dest = Self::bundled_path();
        if let Some(dir) = dest.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("failed to create {}", dir.display()))?;
        }
        let tmp_zip = dest.with_file_name("ffmpeg-download.zip.tmp");
        let _ = std::fs::remove_file(&tmp_zip);

        on_progress("Downloading video engine (first launch only)...", 0.01);

        let client = reqwest::blocking::Client::builder()
            .user_agent(format!("LiteClip/{}", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(600))
            .build()
            .context("failed to build HTTP client for FFmpeg download")?;

        let mut resp = client
            .get(FFMPEG_ZIP_URL)
            .send()
            .context("failed to download FFmpeg archive")?;
        if !resp.status().is_success() {
            return Err(anyhow!(
                "FFmpeg download failed with HTTP {}",
                resp.status()
            ));
        }

        let total = resp.content_length().unwrap_or(FFMPEG_ZIP_BYTES).max(1);
        let mut out_file = std::fs::File::create(&tmp_zip)
            .with_context(|| format!("failed to create {}", tmp_zip.display()))?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut downloaded = 0u64;
        let mut last_pct = 0i32;

        loop {
            let n = resp.read(&mut buf).context("interrupted downloading FFmpeg")?;
            if n == 0 {
                break;
            }
            out_file.write_all(&buf[..n])?;
            hasher.update(&buf[..n]);
            downloaded = downloaded.saturating_add(n as u64);
            let frac = (downloaded as f32 / total as f32).clamp(0.0, 1.0);
            let pct = (frac * 90.0) as i32;
            if pct > last_pct {
                last_pct = pct;
                on_progress(
                    &format!(
                        "Downloading video engine ({:.0} / {:.0} MB)...",
                        downloaded as f64 / (1024.0 * 1024.0),
                        total as f64 / (1024.0 * 1024.0),
                    ),
                    frac * 0.90,
                );
            }
        }
        out_file.flush()?;
        drop(out_file);

        let digest = hex::encode(hasher.finalize());
        if !digest.eq_ignore_ascii_case(FFMPEG_ZIP_SHA256) {
            let _ = std::fs::remove_file(&tmp_zip);
            return Err(anyhow!(
                "FFmpeg download integrity check failed (expected {FFMPEG_ZIP_SHA256}, got {digest})"
            ));
        }

        on_progress("Extracting video engine...", 0.94);
        let extract_res = extract_ffmpeg_from_zip(&tmp_zip, &dest);
        let _ = std::fs::remove_file(&tmp_zip);
        extract_res?;

        on_progress("Video engine ready!", 1.0);
        Ok(dest)
    }

    /// Runs an FFmpeg command hidden, attached to the Job Object, at below-normal priority,
    /// reading stderr on a background thread with a 120s stall watchdog.
    pub fn run(
        exe: &Path,
        args: &[String],
        duration: Option<f64>,
        on_progress: Option<&dyn Fn(f64)>,
    ) -> Result<(i32, String)> {
        Self::run_cancellable(exe, args, duration, on_progress, None)
    }

    /// Same as `run`, with an optional cancellation flag that terminates FFmpeg promptly.
    pub fn run_cancellable(
        exe: &Path,
        args: &[String],
        duration: Option<f64>,
        on_progress: Option<&dyn Fn(f64)>,
        cancel: Option<&AtomicBool>,
    ) -> Result<(i32, String)> {
        let dur = duration.unwrap_or(0.0);
        let track = on_progress.is_some() && dur > 0.0;

        let mut cmd = Command::new(exe);
        if track {
            cmd.args(["-progress", "pipe:1", "-nostats"]);
        }
        cmd.args(args);
        cmd.stdin(Stdio::null());
        cmd.stderr(Stdio::piped());
        cmd.stdout(if track { Stdio::piped() } else { Stdio::null() });
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to spawn ffmpeg at {}", exe.display()))?;
        win32::kill_with_me(&child);
        win32::set_below_normal_priority(&child);
        let pid = child.id();

        let stderr_pipe = child.stderr.take();
        let stdout_pipe = if track { child.stdout.take() } else { None };

        let last_activity = Arc::new(AtomicI64::new(clock::unix_ms_now()));
        let done = Arc::new(AtomicBool::new(false));
        let timed_out = Arc::new(AtomicBool::new(false));

        let stderr_activity = Arc::clone(&last_activity);
        let stderr_handle = std::thread::spawn(move || {
            let mut out = String::new();
            if let Some(pipe) = stderr_pipe {
                let reader = BufReader::new(pipe);
                for line in reader.lines().map_while(Result::ok) {
                    stderr_activity.store(clock::unix_ms_now(), Ordering::Relaxed);
                    out.push_str(&line);
                    out.push('\n');
                }
            }
            out
        });

        // 120s stall watchdog (also enforces cancellation promptly if FFmpeg is mid-frame).
        let wd_done = Arc::clone(&done);
        let wd_act = Arc::clone(&last_activity);
        let wd_to = Arc::clone(&timed_out);
        let wd_handle = std::thread::spawn(move || {
            const STALL_MS: i64 = 120_000;
            while !wd_done.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(200));
                if wd_done.load(Ordering::Acquire) {
                    break;
                }
                if clock::unix_ms_now() - wd_act.load(Ordering::Relaxed) >= STALL_MS {
                    wd_to.store(true, Ordering::Release);
                    win32::terminate_pid(pid);
                    break;
                }
            }
        });

        let mut cancelled = false;
        if let Some(pipe) = stdout_pipe {
            let reader = BufReader::new(pipe);
            for line in reader.lines().map_while(Result::ok) {
                last_activity.store(clock::unix_ms_now(), Ordering::Relaxed);
                if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    cancelled = true;
                    win32::terminate_pid(pid);
                    let _ = child.kill();
                    break;
                }
                if let Some(rest) = line.strip_prefix("out_time_us=")
                    && let Ok(us) = rest.trim().parse::<i64>()
                    && us > 0
                    && let Some(cb) = on_progress
                {
                    cb(((us as f64) / 1_000_000.0 / dur).clamp(0.0, 1.0));
                }
            }
        } else if let Some(cancel_flag) = cancel {
            loop {
                if cancel_flag.load(Ordering::Relaxed) {
                    cancelled = true;
                    win32::terminate_pid(pid);
                    let _ = child.kill();
                    break;
                }
                if child.try_wait()?.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        let status = child.wait()?;
        done.store(true, Ordering::Release);
        let _ = wd_handle.join();
        let stderr = stderr_handle.join().unwrap_or_default();

        if cancelled {
            return Err(anyhow::anyhow!("cancelled"));
        }
        if timed_out.load(Ordering::Acquire) {
            return Ok((-1, format!("{stderr}\nffmpeg stalled (>120s)")));
        }
        Ok((status.code().unwrap_or(-1), stderr))
    }

    /// Probes media metadata (duration, dimensions, video codec, fps, audio track titles).
    pub fn probe(exe: &Path, path: &Path) -> MediaInfo {
        let args = vec![
            "-hide_banner".to_string(),
            "-i".to_string(),
            path.to_string_lossy().into_owned(),
        ];
        match Self::run(exe, &args, None, None) {
            Ok((_, err)) => Self::parse_info(&err),
            Err(_) => MediaInfo::default(),
        }
    }

    /// Probes an arbitrary string source (local path or HTTP URL).
    pub fn probe_str(exe: &Path, source: &str) -> MediaInfo {
        let args = vec![
            "-hide_banner".to_string(),
            "-i".to_string(),
            source.to_string(),
        ];
        match Self::run(exe, &args, None, None) {
            Ok((_, err)) => Self::parse_info(&err),
            Err(_) => MediaInfo::default(),
        }
    }

    /// Parses FFmpeg's stderr banner output into `MediaInfo`.
    pub fn parse_info(stderr: &str) -> MediaInfo {
        static RE_DUR: OnceLock<Regex> = OnceLock::new();
        static RE_VID: OnceLock<Regex> = OnceLock::new();
        static RE_FPS: OnceLock<Regex> = OnceLock::new();
        static RE_STREAM: OnceLock<Regex> = OnceLock::new();
        static RE_TITLE: OnceLock<Regex> = OnceLock::new();

        let re_dur =
            RE_DUR.get_or_init(|| Regex::new(r"Duration:\s*(\d+):(\d+):(\d+(?:\.\d+)?)").unwrap());
        let re_vid = RE_VID
            .get_or_init(|| Regex::new(r"Video:\s*(\w+)[^\r\n]*?,\s*(\d{2,5})x(\d{2,5})").unwrap());
        let re_fps = RE_FPS.get_or_init(|| Regex::new(r"Video:[^\r\n]*?,\s*(\d+(?:\.\d+)?)\s*fps").unwrap());
        let re_stream = RE_STREAM.get_or_init(|| Regex::new(r"^\s*Stream #\d+:\d+").unwrap());
        let re_title =
            RE_TITLE.get_or_init(|| Regex::new(r"^\s+(?:title|name)\s*:\s*(.*)$").unwrap());

        let mut info = MediaInfo::default();
        if let Some(c) = re_dur.captures(stderr) {
            let h: f64 = c[1].parse().unwrap_or(0.0);
            let m: f64 = c[2].parse().unwrap_or(0.0);
            let s: f64 = c[3].parse().unwrap_or(0.0);
            info.duration = h * 3600.0 + m * 60.0 + s;
        }
        if let Some(c) = re_vid.captures(stderr) {
            info.codec = c[1].to_string();
            info.width = c[2].parse().unwrap_or(0);
            info.height = c[3].parse().unwrap_or(0);
        }
        if let Some(c) = re_fps.captures(stderr) {
            info.fps = c[1].parse().unwrap_or(0.0);
        }

        let mut in_audio = false;
        for raw in stderr.lines() {
            let line = raw.trim_end_matches('\r');
            if line.starts_with("Output #") {
                break;
            }
            if re_stream.is_match(line) {
                in_audio = line.contains(": Audio:");
                if in_audio {
                    info.audio.push(String::new());
                }
                continue;
            }
            if in_audio
                && let Some(c) = re_title.captures(line)
                && let Some(last) = info.audio.last_mut()
            {
                *last = c[1].trim().to_string();
            }
        }
        info
    }

    /// Returns the last non-empty line of FFmpeg error text.
    pub fn last_line(s: &str) -> String {
        s.lines()
            .map(str::trim)
            .rfind(|l| !l.is_empty())
            .unwrap_or("unknown error")
            .to_string()
    }

    /// Formats a float with up to 3 decimal places, trimming trailing zeroes (like C# `"0.###"`).
    pub fn num(v: f64) -> String {
        let s = format!("{v:.3}");
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        if trimmed == "-0" || trimmed.is_empty() {
            "0".to_string()
        } else {
            trimmed.to_string()
        }
    }
}

/// Extracts `ffmpeg.exe` (or `ffmpeg` on non-Windows) from a release archive atomically into `dest_exe`.
pub(crate) fn extract_ffmpeg_from_zip(zip_path: &Path, dest_exe: &Path) -> Result<()> {
    let file = std::fs::File::open(zip_path)
        .with_context(|| format!("failed to open archive {}", zip_path.display()))?;
    let mut archive = zip::ZipArchive::new(file).context("invalid FFmpeg zip archive")?;

    let target_name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let mut found_idx = None;
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().replace('\\', "/");
        let file_part = name.rsplit('/').next().unwrap_or(&name);
        if file_part.eq_ignore_ascii_case(target_name) {
            found_idx = Some(i);
            break;
        }
    }

    let idx = found_idx.ok_or_else(|| anyhow!("{target_name} not found inside archive"))?;
    let mut entry = archive.by_index(idx)?;

    if let Some(dir) = dest_exe.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp_exe = dest_exe.with_file_name(format!("{target_name}.tmp"));
    let _ = std::fs::remove_file(&tmp_exe);

    {
        let mut out = std::fs::File::create(&tmp_exe)
            .with_context(|| format!("failed to create {}", tmp_exe.display()))?;
        std::io::copy(&mut entry, &mut out)?;
        out.flush()?;
    }

    replace_file(&tmp_exe, dest_exe)
        .with_context(|| format!("failed to place {}", dest_exe.display()))?;
    Ok(())
}
