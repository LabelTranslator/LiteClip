use crate::clock;
use crate::config::Config;
use crate::win32;
use anyhow::{Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

/// Windows creation flag to hide console windows when spawning FFmpeg.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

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
