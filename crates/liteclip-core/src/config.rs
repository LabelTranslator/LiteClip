use crate::win32;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const MAX_HOTKEYS: usize = 6;

/// A clip hotkey: which key, how many seconds it saves, and full resolution or 720p.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipKey {
    pub key: String,
    pub seconds: i32,
    pub full: bool,
}

impl ClipKey {
    pub fn new(key: impl Into<String>, seconds: i32, full: bool) -> Self {
        Self {
            key: key.into(),
            seconds,
            full,
        }
    }
}

impl fmt::Display for ClipKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {}s {}",
            self.key,
            self.seconds,
            if self.full { "full" } else { "720p" }
        )
    }
}

/// Normalizes a legacy SquadSync room code (lowercase ASCII alphanumerics, `-`, `_`).
pub fn normalize_squad_code(s: &str) -> String {
    s.trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-' || *c == '_')
        .collect()
}

/// Parses `"F8 30s 720p, Shift+F8 30s full"` into a list of up to `MAX_HOTKEYS` `ClipKey`s.
pub fn parse_hotkeys(v: &str) -> Vec<ClipKey> {
    let mut list = Vec::new();
    for item in v.split(',') {
        let parts: Vec<&str> = item.split_whitespace().collect();
        if parts.is_empty() || list.len() >= MAX_HOTKEYS {
            continue;
        }
        let mut k = ClipKey::new(parts[0], 30, false);
        for &part in &parts[1..] {
            let x = part.to_ascii_lowercase();
            if x == "full" || x == "1080p" {
                k.full = true;
            } else if x == "720p" {
                k.full = false;
            } else if let Ok(n) = x.trim_end_matches('s').parse::<i32>() {
                k.seconds = n.clamp(5, 300);
            }
        }
        list.push(k);
    }
    list
}

/// Expands `%VAR%` environment variables (Windows style) in paths like `clipsFolder`.
fn expand_env_vars(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(rel_end) = s[i + 1..].find('%')
        {
            let var_name = &s[i + 1..i + 1 + rel_end];
            if !var_name.is_empty()
                && let Ok(val) = std::env::var(var_name)
            {
                out.push_str(&val);
                i += rel_end + 2;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Atomically swaps `tmp` into `dest`, retrying briefly if antivirus or a reader holds a lock.
pub fn replace_file(tmp: &Path, dest: &Path) -> std::io::Result<()> {
    for attempt in 0..=10 {
        match fs::rename(tmp, dest) {
            Ok(()) => return Ok(()),
            Err(e) => {
                // On Windows, `fs::rename` fails with AlreadyExists / PermissionDenied when `dest` exists
                // or is briefly locked; remove + rename or retry.
                if dest.exists() {
                    let _ = fs::remove_file(dest);
                    if fs::rename(tmp, dest).is_ok() {
                        return Ok(());
                    }
                }
                if attempt >= 10 {
                    return Err(e);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
    unreachable!()
}

/// Full LiteClip configuration — 100% backward-compatible with `%APPDATA%\LiteClip\settings.txt`
/// plus Squads & Voice settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub hotkeys: Vec<ClipKey>,
    pub fps: i32,
    pub monitor: i32,
    pub mic: bool,
    pub discord: bool,
    pub squad_sync: bool,
    pub squad_code: String,
    pub squad_name: String,
    pub squad_relay: String,
    pub max_storage_gb: i32,
    pub quality: i32,
    pub quality_720: i32,
    pub discord_limit_mb: i32,
    pub video_latency_ms: i32,
    pub clips_folder: PathBuf,
    pub ffmpeg_path: String,
    pub start_with_windows: bool,
    pub link_expiry: String,
    pub encoder: String,
    pub accent: String,

    // Squads & Voice settings
    pub server_url: String,
    pub auth_token: String,
    pub username: String,
    pub voice_noise_suppression: bool,
    pub voice_echo_cancellation: bool,
    pub voice_auto_gain: bool,
    pub voice_input_gain: f32,
    pub voice_vad_threshold_db: f32,
    pub voice_push_to_talk: bool,
    pub voice_ptt_key: String,
    pub voice_input_device: String,
    pub voice_output_device: String,
    pub voice_output_volume: f32,
}

impl Default for Config {
    fn default() -> Self {
        let clips_folder = dirs::video_dir()
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join("Videos"))
            .join("LiteClip");
        Self {
            hotkeys: vec![
                ClipKey::new("F8", 30, false),
                ClipKey::new("Shift+F8", 30, true),
            ],
            fps: 60,
            monitor: 0,
            mic: true,
            discord: true,
            squad_sync: true,
            squad_code: String::new(),
            squad_name: String::new(),
            squad_relay: String::new(),
            max_storage_gb: 20,
            quality: 23,
            quality_720: 25,
            discord_limit_mb: 10,
            video_latency_ms: 0,
            clips_folder,
            ffmpeg_path: "auto".to_string(),
            start_with_windows: true,
            link_expiry: "never".to_string(),
            encoder: "auto".to_string(),
            accent: "#e5484d".to_string(),

            server_url: liteclip_protocol::DEFAULT_SERVER_URL.to_string(),
            auth_token: String::new(),
            username: String::new(),
            voice_noise_suppression: true,
            voice_echo_cancellation: true,
            voice_auto_gain: true,
            voice_input_gain: 1.0,
            voice_vad_threshold_db: -50.0,
            voice_push_to_talk: false,
            voice_ptt_key: "V".to_string(),
            voice_input_device: String::new(),
            voice_output_device: String::new(),
            voice_output_volume: 1.0,
        }
    }
}

impl Config {
    /// Roaming settings and logs directory (`%APPDATA%\LiteClip`).
    pub fn app_dir() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("LiteClip")
    }

    /// Machine-local data directory (`%LOCALAPPDATA%\LiteClip`): ffmpeg, thumbs, previews, shares.
    pub fn local_dir() -> PathBuf {
        dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("LiteClip")
    }

    /// Path to `settings.txt`.
    pub fn settings_path() -> PathBuf {
        Self::app_dir().join("settings.txt")
    }

    /// Returns true if `v` is a valid `#rrggbb` hex color.
    pub fn is_color(v: &str) -> bool {
        let b = v.as_bytes();
        b.len() == 7 && b[0] == b'#' && b[1..].iter().all(|c| c.is_ascii_hexdigit())
    }

    /// Longest clip duration across all configured hotkeys (minimum 5s).
    pub fn buffer_seconds(&self) -> i32 {
        self.hotkeys.iter().fold(5, |acc, k| acc.max(k.seconds))
    }

    /// "Match monitor": highest rate up to 144 that divides `hz` evenly
    /// (270 -> 135, 240 -> 120, 144 -> 144, 60 -> 60).
    pub fn match_monitor(hz: i32) -> i32 {
        let mut k = 1;
        while k <= hz && hz / k >= 60 {
            if hz % k == 0 && hz / k <= 144 {
                return hz / k;
            }
            k += 1;
        }
        hz.clamp(60, 120)
    }

    /// Effective recording FPS (uses `match_monitor` when `self.fps == 0`).
    pub fn record_fps(&self) -> i32 {
        if self.fps > 0 {
            self.fps
        } else {
            Self::match_monitor(win32::refresh_rate_for(self.monitor))
        }
    }

    pub fn quality_preset(&self) -> &'static str {
        if self.quality >= 26 {
            "standard"
        } else if self.quality <= 20 {
            "max"
        } else {
            "high"
        }
    }

    pub fn set_quality_preset(&mut self, preset: &str) {
        match preset {
            "standard" => {
                self.quality = 27;
                self.quality_720 = 29;
            }
            "max" => {
                self.quality = 19;
                self.quality_720 = 21;
            }
            _ => {
                self.quality = 23;
                self.quality_720 = 25;
            }
        }
    }

    /// Loads `%APPDATA%\LiteClip\settings.txt`, creating defaults on first run.
    pub fn load() -> Self {
        let path = Self::settings_path();
        if path.exists() {
            Self::load_from(&path)
        } else {
            let cfg = Self::default();
            let _ = cfg.save_to(&path);
            cfg
        }
    }

    /// Parses settings from `path` (returns defaults if missing or unreadable).
    pub fn load_from(path: &Path) -> Self {
        let mut cfg = Self::default();
        let Ok(text) = fs::read_to_string(path) else {
            return cfg;
        };

        let mut saw_hotkeys = false;
        let mut old_720: Option<String> = None;
        let mut old_1080: Option<String> = None;
        let mut old_seconds: i32 = 0;

        for raw in text.lines() {
            let line = raw.trim().trim_start_matches('\u{feff}');
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some(eq) = line.find('=') else { continue };
            let key: String = line[..eq]
                .trim()
                .chars()
                .filter(|c| *c != '_')
                .map(|c| c.to_ascii_lowercase())
                .collect();
            let v = line[eq + 1..].trim();
            let v_low = v.to_ascii_lowercase();
            let parse_bool = || v_low != "false" && v != "0";

            match key.as_str() {
                "hotkeys" => {
                    let list = parse_hotkeys(v);
                    if !list.is_empty() {
                        cfg.hotkeys = list;
                        saw_hotkeys = true;
                    }
                }
                "clipseconds" => {
                    if let Ok(n) = v.parse::<i32>() {
                        old_seconds = n.clamp(5, 300);
                    }
                }
                "hotkey720" => old_720 = Some(v.to_string()),
                "hotkey1080" => old_1080 = Some(v.to_string()),
                "fps" => {
                    if v_low == "auto" {
                        cfg.fps = 0;
                    } else if let Ok(n) = v.parse::<i32>() {
                        cfg.fps = if n == 0 { 0 } else { n.clamp(24, 144) };
                    }
                }
                "monitor" => {
                    if let Ok(n) = v.parse::<i32>() {
                        cfg.monitor = n.clamp(0, 16);
                    }
                }
                "mic" => cfg.mic = parse_bool(),
                "discord" => cfg.discord = parse_bool(),
                "squadsync" => cfg.squad_sync = parse_bool(),
                "squadcode" => cfg.squad_code = normalize_squad_code(v),
                "squadname" => cfg.squad_name = v.to_string(),
                "squadrelay" => cfg.squad_relay = v.to_string(),
                "maxstoragegb" => {
                    if let Ok(n) = v.parse::<i32>() {
                        cfg.max_storage_gb = n.clamp(1, 10_000);
                    }
                }
                "quality" => {
                    if let Ok(n) = v.parse::<i32>() {
                        cfg.quality = n.clamp(10, 40);
                    }
                }
                "quality720" => {
                    if let Ok(n) = v.parse::<i32>() {
                        cfg.quality_720 = n.clamp(10, 40);
                    }
                }
                "discordlimitmb" => {
                    if let Ok(n) = v.parse::<i32>() {
                        cfg.discord_limit_mb = n.clamp(5, 500);
                    }
                }
                "videolatencyms" => {
                    if let Ok(n) = v.parse::<i32>() {
                        cfg.video_latency_ms = n.clamp(-1000, 1000);
                    }
                }
                "clipsfolder" if !v.is_empty() => {
                    cfg.clips_folder = PathBuf::from(expand_env_vars(v));
                }
                "ffmpeg" | "ffmpegpath" if !v.is_empty() => cfg.ffmpeg_path = v.to_string(),
                "startwithwindows" => cfg.start_with_windows = parse_bool(),
                "linkexpiry" if matches!(v, "24h" | "72h" | "never") => {
                    cfg.link_expiry = v.to_string();
                }
                "encoder" if !v.is_empty() => cfg.encoder = v_low,
                "accent" if Self::is_color(v) => cfg.accent = v_low,

                // Squads & Voice keys
                "serverurl" if !v.is_empty() => {
                    // Seamlessly migrate initial local Tailscale IP to the public Cloudflare domain.
                    if v.eq_ignore_ascii_case("http://100.108.251.44:8480") {
                        cfg.server_url = liteclip_protocol::DEFAULT_SERVER_URL.to_string();
                    } else {
                        cfg.server_url = v.to_string();
                    }
                }
                "authtoken" => cfg.auth_token = v.to_string(),
                "username" => cfg.username = v.to_string(),
                "voicenoisesuppression" => cfg.voice_noise_suppression = parse_bool(),
                "voiceechocancellation" => cfg.voice_echo_cancellation = parse_bool(),
                "voiceautogain" => cfg.voice_auto_gain = parse_bool(),
                "voiceinputgain" => {
                    if let Ok(f) = v.parse::<f32>() {
                        cfg.voice_input_gain = f.clamp(0.0, 2.5);
                    }
                }
                "voicevadthresholddb" => {
                    if let Ok(f) = v.parse::<f32>() {
                        cfg.voice_vad_threshold_db = f.clamp(-90.0, 0.0);
                    }
                }
                "voicepushtotalk" => cfg.voice_push_to_talk = parse_bool(),
                "voicepttkey" if !v.is_empty() => cfg.voice_ptt_key = v.to_string(),
                "voiceinputdevice" => cfg.voice_input_device = v.to_string(),
                "voiceoutputdevice" => cfg.voice_output_device = v.to_string(),
                "voiceoutputvolume" => {
                    if let Ok(f) = v.parse::<f32>() {
                        cfg.voice_output_volume = f.clamp(0.0, 2.0);
                    }
                }
                _ => {}
            }
        }

        // Migrate pre-1.0.3 settings
        if !saw_hotkeys && (old_720.is_some() || old_1080.is_some() || old_seconds > 0) {
            let s = if old_seconds > 0 { old_seconds } else { 30 };
            let k720 = old_720.unwrap_or_else(|| "F8".into()).replace(' ', "");
            let k1080 = old_1080
                .unwrap_or_else(|| "Shift+F8".into())
                .replace(' ', "");
            cfg.hotkeys = vec![ClipKey::new(k720, s, false), ClipKey::new(k1080, s, true)];
        }

        cfg
    }

    /// Saves settings atomically to `%APPDATA%\LiteClip\settings.txt`.
    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::settings_path())
    }

    /// Saves settings atomically to `path` via `<path>.tmp` -> replace.
    pub fn save_to(&self, path: &Path) -> Result<()> {
        let mut s = String::with_capacity(1024);
        let hotkeys = self
            .hotkeys
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");

        s.push_str("# LiteClip settings. Most are easier to change in the app (Settings page).\n");
        s.push_str("# After editing this file by hand, restart LiteClip.\n");
        s.push_str(&format!(
            "# Clip hotkeys (up to {MAX_HOTKEYS}): key, seconds, 720p or full. Keys like F8, Shift+F8, Ctrl+Alt+F10:\n"
        ));
        s.push_str(&format!("hotkeys={hotkeys}\n"));
        s.push_str("# Frame rate (60, 120, or 0 = match the monitor):\n");
        s.push_str(&format!("fps={}\n", self.fps));
        s.push_str("# Which monitor to record (0 = first, 1 = second):\n");
        s.push_str(&format!("monitor={}\n", self.monitor));
        s.push_str(&format!("mic={}\n", self.mic));
        s.push_str(&format!("discord={}\n", self.discord));
        s.push_str(&format!("squadSync={}\n", self.squad_sync));
        if !self.squad_code.is_empty() {
            s.push_str(&format!("squadCode={}\n", self.squad_code));
        }
        if !self.squad_name.is_empty() {
            s.push_str(&format!("squadName={}\n", self.squad_name));
        }
        if !self.squad_relay.is_empty() {
            s.push_str(&format!("squadRelay={}\n", self.squad_relay));
        }
        s.push_str("# Oldest clips are deleted when the clips folder grows past this:\n");
        s.push_str(&format!("maxStorageGB={}\n", self.max_storage_gb));
        s.push_str("# Video quality (lower number = better quality and bigger files):\n");
        s.push_str(&format!("quality={}\n", self.quality));
        s.push_str(&format!("quality720={}\n", self.quality_720));
        s.push_str(&format!("discordLimitMB={}\n", self.discord_limit_mb));
        s.push_str("# Shift video vs audio if a clip ever looks out of sync (ms):\n");
        s.push_str(&format!("videoLatencyMs={}\n", self.video_latency_ms));
        s.push_str(&format!("clipsFolder={}\n", self.clips_folder.display()));
        s.push_str(&format!("startWithWindows={}\n", self.start_with_windows));
        s.push_str("# How long \"Get link\" links last: 24h, 72h or never:\n");
        s.push_str(&format!("linkExpiry={}\n", self.link_expiry));
        s.push_str("# Accent color of the app and tray icon (#rrggbb):\n");
        s.push_str(&format!("accent={}\n", self.accent));
        s.push_str("# GPU encoder: auto, nvenc (NVIDIA), amf (AMD), qsv (Intel); add -ram to copy frames through RAM:\n");
        s.push_str(&format!("encoder={}\n", self.encoder));
        s.push_str("# Path to ffmpeg.exe, or auto:\n");
        s.push_str(&format!("ffmpeg={}\n", self.ffmpeg_path));

        // Squads & Voice settings
        s.push_str("# Squads & Voice:\n");
        s.push_str(&format!("serverUrl={}\n", self.server_url));
        if !self.auth_token.is_empty() {
            s.push_str(&format!("authToken={}\n", self.auth_token));
        }
        if !self.username.is_empty() {
            s.push_str(&format!("username={}\n", self.username));
        }
        s.push_str(&format!(
            "voiceNoiseSuppression={}\n",
            self.voice_noise_suppression
        ));
        s.push_str(&format!(
            "voiceEchoCancellation={}\n",
            self.voice_echo_cancellation
        ));
        s.push_str(&format!("voiceAutoGain={}\n", self.voice_auto_gain));
        s.push_str(&format!("voiceInputGain={}\n", self.voice_input_gain));
        s.push_str(&format!(
            "voiceVadThresholdDb={}\n",
            self.voice_vad_threshold_db
        ));
        s.push_str(&format!("voicePushToTalk={}\n", self.voice_push_to_talk));
        s.push_str(&format!("voicePttKey={}\n", self.voice_ptt_key));
        if !self.voice_input_device.is_empty() {
            s.push_str(&format!("voiceInputDevice={}\n", self.voice_input_device));
        }
        if !self.voice_output_device.is_empty() {
            s.push_str(&format!("voiceOutputDevice={}\n", self.voice_output_device));
        }
        s.push_str(&format!("voiceOutputVolume={}\n", self.voice_output_volume));

        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| format!("create dir {}", parent.display()))?;
        }
        let tmp = PathBuf::from(format!("{}.tmp", path.display()));
        fs::write(&tmp, s).with_context(|| format!("write {}", tmp.display()))?;
        replace_file(&tmp, path).with_context(|| format!("replace {}", path.display()))?;
        Ok(())
    }
}
