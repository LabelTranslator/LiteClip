use crate::config::Config;
use crate::ffmpeg::{CREATE_NO_WINDOW, Ffmpeg};
use crate::win32;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

/// A GPU video encoder configuration: NVIDIA NVENC, AMD AMF, or Intel Quick Sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoder {
    pub key: String, // "nvenc" | "amf" | "qsv"
    pub zero_copy: bool,
    pub h264: bool,
}

impl Encoder {
    pub fn new(key: impl Into<String>, zero_copy: bool, h264: bool) -> Self {
        Self {
            key: key.into(),
            zero_copy,
            h264,
        }
    }

    pub fn id(&self) -> String {
        format!(
            "{}{}{}",
            self.key,
            if self.h264 { "-h264" } else { "" },
            if self.zero_copy { "" } else { "-ram" }
        )
    }

    pub fn vendor(&self) -> &'static str {
        match self.key.as_str() {
            "nvenc" => "NVIDIA",
            "amf" => "AMD",
            _ => "Intel",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        let mut s = id.trim().to_ascii_lowercase();
        let ram = if let Some(stripped) = s.strip_suffix("-ram") {
            s = stripped.to_string();
            true
        } else {
            false
        };
        let h264 = if let Some(stripped) = s.strip_suffix("-h264") {
            s = stripped.to_string();
            true
        } else {
            false
        };
        if !matches!(s.as_str(), "nvenc" | "amf" | "qsv") {
            return None;
        }
        Some(Self::new(s, !ram, h264))
    }

    /// Desktop capture filter graph (`ddagrab`) for live recording.
    pub fn capture_filter(&self, cfg: &Config) -> String {
        let fps = cfg.record_fps();
        let grab = fps.max(Config::match_monitor(win32::refresh_rate_for(cfg.monitor)));
        let base = format!("ddagrab=output_idx={}:framerate={},fps={}", cfg.monitor, grab, fps);
        if !self.zero_copy {
            return format!(
                "{base},hwdownload,format=bgra{}",
                if self.key == "nvenc" { "" } else { ",format=nv12" }
            );
        }
        if self.key == "qsv" {
            return format!("{base},hwmap=derive_device=qsv,format=qsv,vpp_qsv=format=nv12");
        }
        base
    }

    /// Live buffer encode flags (1s forced IDR keyframes, no B-frames, low delay).
    pub fn live_args(&self, cfg: &Config) -> Vec<String> {
        let fps = cfg.record_fps();
        let codec = if self.h264 { "h264" } else { "hevc" };
        let max_mbps = (40 * fps / 60).min(80).max(20);
        let q = cfg.quality.to_string();
        let fps_s = fps.to_string();

        match self.key.as_str() {
            "nvenc" => vec![
                "-c:v".into(),
                format!("{codec}_nvenc"),
                "-preset".into(),
                "p4".into(),
                "-tune".into(),
                "hq".into(),
                "-rc".into(),
                "vbr".into(),
                "-cq".into(),
                q,
                "-b:v".into(),
                "0".into(),
                "-maxrate".into(),
                format!("{max_mbps}M"),
                "-bufsize".into(),
                format!("{}M", 2 * max_mbps),
                "-g".into(),
                fps_s,
                "-bf".into(),
                "0".into(),
                "-delay".into(),
                "0".into(),
                "-forced-idr".into(),
                "1".into(),
            ],
            "amf" => {
                let mut v = vec![
                    "-c:v".into(),
                    format!("{codec}_amf"),
                    "-usage".into(),
                    "lowlatency".into(),
                    "-quality".into(),
                    "balanced".into(),
                    "-rc".into(),
                    "cqp".into(),
                    "-qp_i".into(),
                    q,
                    "-qp_p".into(),
                    (cfg.quality + 2).to_string(),
                ];
                if !self.h264 {
                    v.extend([
                        "-header_insertion_mode".into(),
                        "idr".into(),
                        "-gops_per_idr".into(),
                        "1".into(),
                    ]);
                }
                v.extend([
                    "-async_depth".into(),
                    "1".into(),
                    "-forced_idr".into(),
                    "1".into(),
                    "-vbaq".into(),
                    "0".into(),
                    "-g".into(),
                    fps_s,
                    "-bf".into(),
                    "0".into(),
                ]);
                v
            }
            _ => {
                let mut v = vec![
                    "-c:v".into(),
                    format!("{codec}_qsv"),
                    "-preset".into(),
                    "veryfast".into(),
                    "-global_quality".into(),
                    q,
                ];
                if self.h264 {
                    v.extend(["-look_ahead".into(), "0".into()]);
                }
                v.extend([
                    "-async_depth".into(),
                    "1".into(),
                    "-idr_interval".into(),
                    "0".into(),
                    "-forced_idr".into(),
                    "1".into(),
                    "-g".into(),
                    fps_s,
                    "-bf".into(),
                    "0".into(),
                ]);
                v
            }
        }
    }

    /// Hardware decode arguments for file transcoding (`gpu = false` returns empty).
    pub fn decode_args(&self, gpu: bool) -> Vec<String> {
        if !gpu {
            return Vec::new();
        }
        if self.key == "nvenc" {
            vec![
                "-hwaccel".into(),
                "cuda".into(),
                "-hwaccel_output_format".into(),
                "cuda".into(),
            ]
        } else {
            vec!["-hwaccel".into(), "d3d11va".into()]
        }
    }

    /// Video filter for re-encoding: optional downscale to `height` (never upscales).
    pub fn video_filter(&self, gpu: bool, height: i32) -> Option<String> {
        if gpu && self.key == "nvenc" {
            if height > 0 {
                Some(format!("scale_cuda=w=-2:h='min({height},ih)'"))
            } else {
                None
            }
        } else if height > 0 {
            Some(format!("scale=w=-2:h='min({height},ih)',format=nv12"))
        } else {
            Some("format=nv12".to_string())
        }
    }

    /// Fixed-quality clip encode arguments (HEVC, or H.264 on GPUs without HEVC).
    pub fn hevc_args(&self, q: i32, fast: bool) -> Vec<String> {
        let codec = if self.h264 { "h264" } else { "hevc" };
        let q_s = q.to_string();
        let mut v = match self.key.as_str() {
            "nvenc" => vec![
                "-c:v".into(),
                format!("{codec}_nvenc"),
                "-preset".into(),
                if fast { "p3" } else { "p5" }.into(),
                "-tune".into(),
                "hq".into(),
                "-rc".into(),
                "vbr".into(),
                "-cq".into(),
                q_s,
                "-b:v".into(),
                "0".into(),
                "-maxrate".into(),
                "40M".into(),
                "-bufsize".into(),
                "80M".into(),
            ],
            "amf" => vec![
                "-c:v".into(),
                format!("{codec}_amf"),
                "-usage".into(),
                "transcoding".into(),
                "-quality".into(),
                if fast { "balanced" } else { "quality" }.into(),
                "-rc".into(),
                "cqp".into(),
                "-qp_i".into(),
                q_s,
                "-qp_p".into(),
                (q + 2).to_string(),
                "-vbaq".into(),
                "0".into(),
            ],
            _ => vec![
                "-c:v".into(),
                format!("{codec}_qsv"),
                "-preset".into(),
                if fast { "faster" } else { "medium" }.into(),
                "-global_quality".into(),
                q_s,
            ],
        };
        if !self.h264 {
            v.extend(["-tag:v".into(), "hvc1".into()]);
        }
        v
    }

    /// Target-bitrate H.264 arguments (universally playable: Discord, browsers, phones).
    pub fn h264_args(&self, kbps: i32) -> Vec<String> {
        let mut v = match self.key.as_str() {
            "nvenc" => vec![
                "-c:v".into(),
                "h264_nvenc".into(),
                "-preset".into(),
                "p6".into(),
                "-tune".into(),
                "hq".into(),
                "-rc".into(),
                "vbr".into(),
                "-multipass".into(),
                "fullres".into(),
            ],
            "amf" => vec![
                "-c:v".into(),
                "h264_amf".into(),
                "-usage".into(),
                "transcoding".into(),
                "-quality".into(),
                "quality".into(),
                "-rc".into(),
                "vbr_peak".into(),
            ],
            _ => vec![
                "-c:v".into(),
                "h264_qsv".into(),
                "-preset".into(),
                "medium".into(),
            ],
        };
        v.extend([
            "-b:v".into(),
            format!("{kbps}k"),
            "-maxrate".into(),
            format!("{}k", kbps * 3 / 2),
            "-bufsize".into(),
            format!("{}k", kbps * 2),
        ]);
        v
    }
}

fn cache_path() -> PathBuf {
    Config::local_dir().join("encoder.txt")
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack
        .to_ascii_lowercase()
        .contains(&needle.to_ascii_lowercase())
}

/// Transient Windows Desktop Duplication errors (locked screen, UAC, fullscreen flip, Alt-Tab,
/// G-Sync/MPO switch, monitor sleep). These are NOT GPU encoder failures.
pub fn is_transient_dda_error(err: &str) -> bool {
    if err.is_empty() {
        return false;
    }
    const PATTERNS: &[&str] = &[
        "Desktop duplication access denied",
        "Operation not permitted",
        "AcquireNextFrame failed",
        "DDA ReleaseFrame failed",
        "Output parameters changed",
        "Nothing was written into output file",
        "Failed to create output duplication",
        "DuplicateOutput",
    ];
    PATTERNS.iter().any(|p| contains_ci(err, p))
}

pub fn is_locked_error(err: &str) -> bool {
    if err.is_empty() {
        return false;
    }
    contains_ci(err, "Desktop duplication access denied")
        || contains_ci(err, "Operation not permitted")
}

/// True if this encoder is already zero-copy HEVC on the currently active primary display GPU.
pub fn is_primary_zero_copy_hevc(e: &Encoder) -> bool {
    if !e.zero_copy || e.h264 {
        return false;
    }
    let (vendors, _) = win32::enum_gpu_vendors();
    vendors.first().is_some_and(|v| v == &e.key)
}

/// Returns the forced or last cached encoder without running any probe.
pub fn cached(cfg: &Config) -> Option<Encoder> {
    if let Some(forced) = Encoder::parse(&cfg.encoder) {
        return Some(forced);
    }
    let text = fs::read_to_string(cache_path()).ok()?;
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() == 2 {
        Encoder::parse(lines[1])
    } else {
        None
    }
}

/// Finds a GPU encoder suitable for file re-encoding (trim, Discord, Squad upload) without touching the screen.
pub fn for_files(exe: &Path, cfg: &Config) -> Option<Encoder> {
    if let Some(e) = cached(cfg) {
        return Some(e);
    }
    let (vendors, _) = win32::enum_gpu_vendors();
    for h264 in [false, true] {
        let codec = if h264 { "h264_" } else { "hevc_" };
        for v in &vendors {
            let args: Vec<String> = vec![
                "-hide_banner".into(),
                "-loglevel".into(),
                "error".into(),
                "-f".into(),
                "lavfi".into(),
                "-i".into(),
                "color=c=black:s=640x360:r=30,format=nv12".into(),
                "-frames:v".into(),
                "3".into(),
                "-c:v".into(),
                format!("{codec}{v}"),
                "-f".into(),
                "null".into(),
                "-".into(),
            ];
            if let Ok((0, _)) = Ffmpeg::run(exe, &args, None, None) {
                return Some(Encoder::new(v.clone(), true, h264));
            }
        }
    }
    None
}

/// Picks the best GPU encoder for live desktop capture, caching the result in `encoder.txt`.
/// Returns `(encoder, waiting_for_screen)`.
pub fn pick(exe: &Path, cfg: &Config, retest: bool) -> (Option<Encoder>, bool) {
    if let Some(forced) = Encoder::parse(&cfg.encoder) {
        return (Some(forced), false);
    }

    let (vendors, gpu_sig) = win32::enum_gpu_vendors();
    let signature = format!("v2|{gpu_sig}");
    if !retest
        && let Ok(text) = fs::read_to_string(cache_path())
    {
        let lines: Vec<&str> = text.lines().collect();
        if lines.len() == 2
            && lines[0] == signature
            && let Some(enc) = Encoder::parse(lines[1])
        {
            return (Some(enc), false);
        }
    }

    let mut candidates = Vec::new();
    for h264 in [false, true] {
        for zero_copy in [true, false] {
            for v in &vendors {
                candidates.push(Encoder::new(v.clone(), zero_copy, h264));
            }
        }
    }

    for enc in candidates {
        let (res, why) = test_live_encoder(exe, cfg, &enc);
        if res > 0 {
            tracing::info!("Encoder test: {} works (GPUs: {})", enc.id(), signature);
            let cp = cache_path();
            if let Some(parent) = cp.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(&cp, format!("{signature}\n{}\n", enc.id()));
            return (Some(enc), false);
        }
        tracing::warn!("Encoder test: {} failed: {}", enc.id(), why);
        if res < 0 {
            return (None, true);
        }
    }
    (None, false)
}

/// Returns `(1 = works | 0 = encoder unsupported | -1 = transient screen/DXGI issue, reason)`.
fn test_live_encoder(exe: &Path, cfg: &Config, enc: &Encoder) -> (i32, String) {
    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".into(),
        "error".into(),
        "-nostdin".into(),
        "-f".into(),
        "lavfi".into(),
        "-i".into(),
        enc.capture_filter(cfg),
        "-frames:v".into(),
        "20".into(),
    ];
    args.extend(enc.live_args(cfg));
    args.extend(["-f".into(), "null".into(), "-".into()]);

    let mut cmd = Command::new(exe);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let Ok(mut child) = cmd.spawn() else {
        return (0, "failed to spawn ffmpeg".into());
    };
    win32::kill_with_me(&child);

    let stderr_pipe = child.stderr.take();
    let err_handle = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut pipe) = stderr_pipe {
            let _ = pipe.read_to_string(&mut s);
        }
        s
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if start.elapsed() >= Duration::from_secs(10) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => break None,
        }
    };
    let full_err = err_handle.join().unwrap_or_default();
    let Some(status) = status else {
        return (-1, "timed out".into());
    };
    let why = Ffmpeg::last_line(&full_err);
    if status.success() {
        (1, why)
    } else if is_transient_dda_error(&full_err) {
        (-1, why)
    } else {
        (0, why)
    }
}
