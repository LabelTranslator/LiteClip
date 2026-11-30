use crate::clip_saver::reserve_name;
use crate::clock;
use crate::config::Config;
use crate::encoders::Encoder;
use crate::ffmpeg::{Ffmpeg, MediaInfo};
use crate::library::{ClipInfo, Library, TrackMix, editable_track_indices_for_media};
use anyhow::{Context, Result, anyhow};
use reqwest::blocking::Client;
use reqwest::blocking::multipart::{Form, Part};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct ShareLink {
    pub url: String,
    pub expires: i64, // unix ms, 0 = never
}

pub fn share_dir() -> PathBuf {
    Config::local_dir().join("share")
}

/// Removes temporary Discord / share files older than 3 days.
pub fn clean_old() {
    let dir = share_dir();
    let Ok(rd) = fs::read_dir(&dir) else { return };
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(3 * 24 * 3600))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    for entry in rd.flatten() {
        let p = entry.path();
        if let Ok(meta) = entry.metadata()
            && let Ok(mtime) = meta.modified()
            && mtime < cutoff
        {
            if meta.is_dir() {
                let _ = fs::remove_dir_all(&p);
            } else {
                let _ = fs::remove_file(&p);
            }
        }
    }
}

fn cpu_h264_args(kbps: i32, cap_60: bool) -> Vec<String> {
    let mut v = vec![
        "-c:v".to_string(),
        "libx264".into(),
        "-preset".into(),
        "veryfast".into(),
        "-b:v".into(),
        format!("{kbps}k"),
        "-maxrate".into(),
        format!("{}k", kbps * 3 / 2),
        "-bufsize".into(),
        format!("{}k", kbps * 2),
        "-pix_fmt".into(),
        "yuv420p".into(),
    ];
    if cap_60 {
        v.extend(["-fpsmax".into(), "60".into()]);
    }
    v
}

/// Public GPU-with-CPU-fallback file re-encoder (also used by Medal import compression).
#[allow(clippy::too_many_arguments)]
pub fn encode(
    ffmpeg_exe: &Path,
    enc: Option<&Encoder>,
    input_opts: &[String],
    input: &Path,
    height: i32,
    video_args: Option<&[String]>,
    other_args: &[String],
    output: &Path,
    duration: f64,
    progress: &dyn Fn(f64),
    cancel: Option<&AtomicBool>,
) -> Result<()> {
    encode_graph(
        ffmpeg_exe,
        enc,
        input_opts,
        input,
        height,
        video_args,
        None,
        &[],
        &[],
        other_args,
        output,
        duration,
        progress,
        cancel,
    )
}

#[allow(clippy::too_many_arguments)]
fn encode_graph(
    ffmpeg_exe: &Path,
    enc: Option<&Encoder>,
    input_opts: &[String],
    input: &Path,
    height: i32,
    video_args: Option<&[String]>,
    cpu_video_args: Option<&[String]>,
    audio_graph: &[String],
    audio_maps: &[String],
    other_args: &[String],
    output: &Path,
    duration: f64,
    progress: &dyn Fn(f64),
    cancel: Option<&AtomicBool>,
) -> Result<()> {
    let mut attempts: Vec<(bool, bool)> = Vec::new();
    if enc.is_some() && video_args.is_some_and(|v| !v.is_empty()) {
        attempts.push((true, false));
        attempts.push((false, false));
    }
    attempts.push((false, true));

    let default_cpu: Vec<String> = vec![
        "-c:v".into(),
        "libx264".into(),
        "-preset".into(),
        "veryfast".into(),
        "-crf".into(),
        "21".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
    ];
    let cpu_args = cpu_video_args.unwrap_or(&default_cpu);
    let has_graph = !audio_graph.is_empty();
    let mut last_err = String::new();

    for (gpu, cpu) in attempts {
        let vf: Option<String> = if cpu || enc.is_none() {
            if height > 0 {
                Some(format!("scale=w=-2:h='min({height},ih)',format=yuv420p"))
            } else {
                Some("format=yuv420p".into())
            }
        } else {
            enc.unwrap().video_filter(gpu, height)
        };

        let mut args = vec![
            "-hide_banner".to_string(),
            "-loglevel".into(),
            "error".into(),
            "-y".into(),
        ];
        if !cpu && let Some(e) = enc {
            args.extend(e.decode_args(gpu));
        }
        args.extend(input_opts.iter().cloned());
        args.extend(["-i".into(), input.to_string_lossy().into_owned()]);

        if has_graph {
            let mut graph: Vec<String> = Vec::new();
            let v_map = if let Some(ref f) = vf {
                graph.push(format!("[0:v:0]{f}[vout]"));
                "[vout]"
            } else {
                "0:v:0"
            };
            graph.extend(audio_graph.iter().cloned());
            args.extend(["-filter_complex".into(), graph.join(";")]);
            args.extend(["-map".into(), v_map.into()]);
            args.extend(audio_maps.iter().cloned());
        } else {
            if let Some(ref f) = vf {
                args.extend(["-vf".into(), f.clone()]);
            }
            if !audio_maps.is_empty() {
                args.extend(["-map".into(), "0:v:0".into()]);
                args.extend(audio_maps.iter().cloned());
            }
        }

        if cpu {
            args.extend(cpu_args.iter().cloned());
        } else if let Some(va) = video_args {
            args.extend(va.iter().cloned());
        }
        args.extend(other_args.iter().cloned());
        args.extend([
            "-movflags".into(),
            "+faststart".into(),
            output.to_string_lossy().into_owned(),
        ]);

        let dur_opt = (duration > 0.0).then_some(duration);
        match Ffmpeg::run_cancellable(ffmpeg_exe, &args, dur_opt, Some(progress), cancel) {
            Ok((0, _)) if fs::metadata(output).is_ok_and(|m| m.len() > 0) => return Ok(()),
            Ok((_, err)) => {
                last_err = Ffmpeg::last_line(&err);
                tracing::warn!("encode failed ({last_err})");
            }
            Err(e) => {
                if e.to_string() == "cancelled" {
                    return Err(e);
                }
                last_err = e.to_string();
            }
        }
    }
    Err(anyhow!(last_err))
}

fn is_unity(v: f64) -> bool {
    (v - 1.0).abs() < 0.005
}

fn is_all_default(mix: &[TrackMix]) -> bool {
    mix.iter().all(|m| !m.muted && is_unity(m.volume))
}

fn resolve_mix(media: &MediaInfo, info: Option<&ClipInfo>) -> (Vec<TrackMix>, Option<usize>) {
    let (editable, mix_index) = editable_track_indices_for_media(media);
    let saved_mix = info.and_then(|i| i.mix.as_ref()).filter(|m| !m.is_empty());
    let legacy = info.map_or(0, |i| i.audio);
    let use_legacy = saved_mix.is_none()
        && legacy > 0
        && (legacy as usize) < media.audio.len()
        && editable.contains(&(legacy as usize));

    let mut result = Vec::with_capacity(editable.len());
    for idx in editable {
        let mut m = TrackMix {
            track: idx as i32,
            muted: false,
            volume: 1.0,
        };
        if let Some(list) = saved_mix {
            if let Some(saved) = list.iter().find(|x| x.track == idx as i32) {
                m.muted = saved.muted;
                m.volume = saved.volume.clamp(0.0, 2.0);
            }
        } else if use_legacy {
            m.muted = idx as i32 != legacy;
        }
        result.push(m);
    }
    (result, mix_index)
}

struct SingleAudioPlan {
    graph: Vec<String>,
    maps: Vec<String>,
    codec_args: Vec<String>,
    is_default_track0: bool,
    direct_track: Option<usize>,
    muted_all: bool,
}

fn build_single_audio(media: &MediaInfo, info: Option<&ClipInfo>, bitrate_k: i32) -> SingleAudioPlan {
    if media.audio.is_empty() {
        return SingleAudioPlan {
            graph: Vec::new(),
            maps: Vec::new(),
            codec_args: Vec::new(),
            is_default_track0: true,
            direct_track: None,
            muted_all: false,
        };
    }

    let (mix, mix_index) = resolve_mix(media, info);
    let active: Vec<&TrackMix> = mix
        .iter()
        .filter(|m| !m.muted && m.volume > 0.005)
        .collect();

    if active.is_empty() {
        return SingleAudioPlan {
            graph: Vec::new(),
            maps: Vec::new(),
            codec_args: vec!["-an".into()],
            is_default_track0: false,
            direct_track: None,
            muted_all: true,
        };
    }

    if is_all_default(&mix)
        && let Some(mi) = mix_index
    {
        return SingleAudioPlan {
            graph: Vec::new(),
            maps: vec!["-map".into(), format!("0:a:{mi}")],
            codec_args: vec![
                "-c:a".into(),
                "aac".into(),
                "-b:a".into(),
                format!("{bitrate_k}k"),
                "-ac".into(),
                "2".into(),
            ],
            is_default_track0: mi == 0,
            direct_track: Some(mi),
            muted_all: false,
        };
    }

    if active.len() == 1 && is_unity(active[0].volume) {
        let dt = active[0].track as usize;
        return SingleAudioPlan {
            graph: Vec::new(),
            maps: vec!["-map".into(), format!("0:a:{dt}")],
            codec_args: vec![
                "-c:a".into(),
                "aac".into(),
                "-b:a".into(),
                format!("{bitrate_k}k"),
                "-ac".into(),
                "2".into(),
            ],
            is_default_track0: dt == 0,
            direct_track: Some(dt),
            muted_all: false,
        };
    }

    if active.len() == 1 {
        let tr = active[0];
        let lim = if tr.volume > 1.01 {
            ",alimiter=limit=0.98:attack=5:release=50"
        } else {
            ""
        };
        return SingleAudioPlan {
            graph: vec![format!(
                "[0:a:{}]volume={}{lim}[aout]",
                tr.track,
                Ffmpeg::num(tr.volume)
            )],
            maps: vec!["-map".into(), "[aout]".into()],
            codec_args: vec![
                "-c:a".into(),
                "aac".into(),
                "-b:a".into(),
                format!("{bitrate_k}k"),
                "-ac".into(),
                "2".into(),
                "-ar".into(),
                "48000".into(),
            ],
            is_default_track0: false,
            direct_track: None,
            muted_all: false,
        };
    }

    const NORM: &str = "aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo";
    let mut graph = Vec::new();
    let mut ins = String::new();
    for (i, tr) in active.iter().enumerate() {
        let vol = if is_unity(tr.volume) {
            String::new()
        } else {
            format!(",volume={}", Ffmpeg::num(tr.volume))
        };
        graph.push(format!("[0:a:{}]{NORM}{vol}[am{i}]", tr.track));
        ins.push_str(&format!("[am{i}]"));
    }
    let lim = if active.iter().any(|x| x.volume > 1.01) {
        ",alimiter=limit=0.98:attack=5:release=50"
    } else {
        ""
    };
    graph.push(format!(
        "{ins}amix=inputs={}:duration=first:normalize=0{lim}[aout]",
        active.len()
    ));

    SingleAudioPlan {
        graph,
        maps: vec!["-map".into(), "[aout]".into()],
        codec_args: vec![
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            format!("{bitrate_k}k"),
            "-ac".into(),
            "2".into(),
            "-ar".into(),
            "48000".into(),
        ],
        is_default_track0: false,
        direct_track: None,
        muted_all: false,
    }
}

/// Produces an H.264 copy under `cfg.discord_limit_mb` MB (default 10 MB) with the clip's audio mix & optional trim.
#[allow(clippy::too_many_arguments)]
pub fn for_discord(
    cfg: &Config,
    ffmpeg_exe: &Path,
    enc: Option<&Encoder>,
    clip_path: &Path,
    info: Option<&ClipInfo>,
    start: f64,
    end: f64,
    progress: &dyn Fn(f64),
) -> Result<PathBuf> {
    let media = Ffmpeg::probe(ffmpeg_exe, clip_path);
    let limit = (cfg.discord_limit_mb as u64) * 1_000_000;
    let trimmed = end - start >= 0.5;
    let duration = if trimmed { end - start } else { media.duration };
    let trim_opts: Vec<String> = if trimmed {
        vec![
            "-ss".into(),
            Ffmpeg::num(start),
            "-to".into(),
            Ffmpeg::num(end),
        ]
    } else {
        Vec::new()
    };

    const AUDIO_K: i32 = 96;
    let plan = build_single_audio(&media, info, AUDIO_K);
    let src_len = fs::metadata(clip_path)?.len();
    if !trimmed && media.codec == "h264" && src_len <= limit && plan.is_default_track0 {
        return Ok(clip_path.to_path_buf());
    }
    if duration <= 0.0 {
        return Err(anyhow!("Couldn't read the clip's length."));
    }

    let mut video_k = ((limit as f64 * 8.0 * 0.92 / duration / 1000.0) as i32)
        - if plan.muted_all { 0 } else { AUDIO_K };
    if video_k < 250 {
        return Err(anyhow!(
            "Too long for Discord's {} MB limit. Trim it first, or use Get link.",
            cfg.discord_limit_mb
        ));
    }
    video_k = video_k.min(12_000);

    let out_dir = share_dir().join(&Uuid::new_v4().simple().to_string()[..8]);
    fs::create_dir_all(&out_dir)?;
    let stem = clip_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "clip".into());
    let out_path = out_dir.join(format!("{stem}.mp4"));

    for _ in 0..4 {
        let h = if video_k >= 2500 {
            720
        } else if video_k >= 1200 {
            540
        } else {
            360
        };
        let maps: Vec<String> = if !plan.maps.is_empty() {
            plan.maps.clone()
        } else if plan.muted_all {
            Vec::new()
        } else {
            vec!["-map".into(), "0:a:0?".into()]
        };
        let gpu_args = enc.map(|e| {
            let mut v = e.h264_args(video_k);
            v.extend(["-fpsmax".into(), "60".into()]);
            v
        });
        let cpu_args = cpu_h264_args(video_k, true);
        encode_graph(
            ffmpeg_exe,
            enc,
            &trim_opts,
            clip_path,
            h,
            gpu_args.as_deref(),
            Some(&cpu_args),
            &plan.graph,
            &maps,
            &plan.codec_args,
            &out_path,
            duration,
            progress,
            None,
        )?;
        if fs::metadata(&out_path)?.len() <= limit {
            return Ok(out_path);
        }
        video_k = video_k * 4 / 5;
    }

    Err(anyhow!(
        "Couldn't get it under {} MB. Trim it first, or use Get link.",
        cfg.discord_limit_mb
    ))
}

/// Prepares an H.264 +faststart streamable MP4 with the user's current audio mix & optional trim
/// for uploading to a LiteClip Squad server. Returns `(path, is_temp_file)`.
pub fn prepare_for_squad(
    ffmpeg_exe: &Path,
    enc: Option<&Encoder>,
    clip_path: &Path,
    info: Option<&ClipInfo>,
    start: f64,
    end: f64,
    progress: &dyn Fn(f64),
) -> Result<(PathBuf, bool)> {
    prepare_streamable(
        ffmpeg_exe,
        enc,
        clip_path,
        info,
        90 * 1000 * 1000, // fits cleanly under Cloudflare Tunnel's 100 MB request cap
        start,
        end,
        progress,
    )
}

#[allow(clippy::too_many_arguments)]
fn prepare_streamable(
    ffmpeg_exe: &Path,
    enc: Option<&Encoder>,
    clip_path: &Path,
    info: Option<&ClipInfo>,
    limit: u64,
    start: f64,
    end: f64,
    progress: &dyn Fn(f64),
) -> Result<(PathBuf, bool)> {
    let media = Ffmpeg::probe(ffmpeg_exe, clip_path);
    let trimmed = end - start >= 0.5;
    let duration = if trimmed { end - start } else { media.duration };
    let trim_opts: Vec<String> = if trimmed {
        vec![
            "-ss".into(),
            Ffmpeg::num(start),
            "-to".into(),
            Ffmpeg::num(end),
        ]
    } else {
        Vec::new()
    };

    let plan = build_single_audio(&media, info, 160);
    let src_len = fs::metadata(clip_path)?.len();
    let ready_video = !trimmed && media.codec == "h264" && src_len <= limit * 95 / 100;

    if ready_video && plan.is_default_track0 {
        return Ok((clip_path.to_path_buf(), false));
    }

    fs::create_dir_all(share_dir())?;
    let out = share_dir().join(format!(
        "upload-{}.mp4",
        &Uuid::new_v4().simple().to_string()[..8]
    ));

    if ready_video && (plan.direct_track.is_some() || plan.muted_all) {
        let mut args = vec![
            "-hide_banner".to_string(),
            "-loglevel".into(),
            "error".into(),
            "-y".into(),
            "-i".into(),
            clip_path.to_string_lossy().into_owned(),
            "-map".into(),
            "0:v:0".into(),
        ];
        if plan.muted_all {
            args.push("-an".into());
        } else if let Some(dt) = plan.direct_track {
            args.extend(["-map".into(), format!("0:a:{dt}")]);
        }
        args.extend([
            "-c".into(),
            "copy".into(),
            "-movflags".into(),
            "+faststart".into(),
            out.to_string_lossy().into_owned(),
        ]);
        let (code, err) = Ffmpeg::run(ffmpeg_exe, &args, None, None)?;
        if code != 0 {
            let _ = fs::remove_file(&out);
            return Err(anyhow!(Ffmpeg::last_line(&err)));
        }
        return Ok((out, true));
    }

    if ready_video && !plan.graph.is_empty() {
        let mut args = vec![
            "-hide_banner".to_string(),
            "-loglevel".into(),
            "error".into(),
            "-y".into(),
            "-i".into(),
            clip_path.to_string_lossy().into_owned(),
            "-filter_complex".into(),
            plan.graph.join(";"),
            "-map".into(),
            "0:v:0".into(),
        ];
        args.extend(plan.maps.iter().cloned());
        args.extend(["-c:v".into(), "copy".into()]);
        args.extend(plan.codec_args.iter().cloned());
        args.extend([
            "-movflags".into(),
            "+faststart".into(),
            out.to_string_lossy().into_owned(),
        ]);
        let dur_opt = (duration > 0.0).then_some(duration);
        let (code, err) = Ffmpeg::run(ffmpeg_exe, &args, dur_opt, Some(progress))?;
        if code != 0 {
            let _ = fs::remove_file(&out);
            return Err(anyhow!(Ffmpeg::last_line(&err)));
        }
        return Ok((out, true));
    }

    if duration <= 0.0 {
        return Err(anyhow!("Couldn't read the clip's length."));
    }
    let mut kbps = if media.height > 0 && media.height < 1000 {
        7000
    } else {
        12000
    };
    let fits = ((limit as f64 * 0.9 * 8.0 / duration / 1000.0) as i32)
        - if plan.muted_all { 0 } else { 160 };
    if fits < kbps {
        kbps = fits;
    }
    if kbps < 800 {
        return Err(anyhow!("This video is too long to upload. Trim it first."));
    }
    let maps: Vec<String> = if !plan.maps.is_empty() {
        plan.maps.clone()
    } else if plan.muted_all {
        Vec::new()
    } else {
        vec!["-map".into(), "0:a:0?".into()]
    };
    let gpu_args = enc.map(|e| e.h264_args(kbps));
    let cpu_args = cpu_h264_args(kbps, false);
    if let Err(e) = encode_graph(
        ffmpeg_exe,
        enc,
        &trim_opts,
        clip_path,
        1080,
        gpu_args.as_deref(),
        Some(&cpu_args),
        &plan.graph,
        &maps,
        &plan.codec_args,
        &out,
        duration,
        progress,
        None,
    ) {
        let _ = fs::remove_file(&out);
        return Err(e);
    }
    Ok((out, true))
}

struct UploadHost {
    name: &'static str,
    url: &'static str,
    file_field: &'static str,
    json_reply: bool,
    max_bytes: u64,
    days_fn: fn(u64) -> f64,
    fields: Vec<(&'static str, String)>,
}

fn x0_days(size: u64) -> f64 {
    let r = 1.0 - ((size as f64) / (1024.0 * 1024.0 * 1024.0)).min(1.0);
    3.0 + 97.0 * r * r
}

fn hosts_for(expiry: &str) -> Vec<UploadHost> {
    let x0 = UploadHost {
        name: "x0.at",
        url: "https://x0.at/",
        file_field: "file",
        json_reply: false,
        max_bytes: 1024 * 1024 * 1024,
        days_fn: x0_days,
        fields: Vec::new(),
    };
    if expiry == "24h" || expiry == "72h" {
        let is_24 = expiry == "24h";
        vec![
            UploadHost {
                name: "litterbox.catbox.moe",
                url: "https://litterbox.catbox.moe/resources/internals/api.php",
                file_field: "fileToUpload",
                json_reply: false,
                max_bytes: 1000 * 1024 * 1024,
                days_fn: if is_24 { |_| 1.0 } else { |_| 3.0 },
                fields: vec![
                    ("reqtype", "fileupload".into()),
                    ("time", expiry.to_string()),
                ],
            },
            UploadHost {
                name: "qu.ax",
                url: "https://qu.ax/upload",
                file_field: "files[]",
                json_reply: true,
                max_bytes: 256 * 1024 * 1024,
                days_fn: if is_24 { |_| 1.0 } else { |_| 7.0 },
                fields: vec![("expiry", if is_24 { "1" } else { "7" }.into())],
            },
            x0,
        ]
    } else {
        vec![
            UploadHost {
                name: "qu.ax",
                url: "https://qu.ax/upload",
                file_field: "files[]",
                json_reply: true,
                max_bytes: 256 * 1024 * 1024,
                days_fn: |_| 0.0,
                fields: vec![("expiry", "-1".into())],
            },
            UploadHost {
                name: "pomf.lain.la",
                url: "https://pomf.lain.la/upload.php",
                file_field: "files[]",
                json_reply: true,
                max_bytes: 1024 * 1024 * 1024,
                days_fn: |_| 0.0,
                fields: Vec::new(),
            },
            x0,
        ]
    }
}

struct ProgressFile {
    file: File,
    total: u64,
    sent: u64,
    cb: Arc<dyn Fn(f64) + Send + Sync>,
}

impl Read for ProgressFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read(buf)?;
        if n > 0 {
            self.sent += n as u64;
            if self.total > 0 {
                (self.cb)((self.sent as f64 / self.total as f64).clamp(0.0, 1.0));
            }
        }
        Ok(n)
    }
}

fn short_msg(s: &str) -> String {
    let clean = s.replace(['\r', '\n'], " ");
    let trimmed = clean.trim();
    if trimmed.chars().count() > 160 {
        format!("{}...", trimmed.chars().take(160).collect::<String>())
    } else {
        trimmed.to_string()
    }
}

fn parse_pomf_url(body: &str) -> Result<Option<String>> {
    let v: serde_json::Value = match serde_json::from_str(body) {
        Ok(val) => val,
        Err(_) => return Ok(None),
    };
    if v.get("success").and_then(|s| s.as_bool()) == Some(false) {
        let desc = v
            .get("description")
            .and_then(|d| d.as_str())
            .unwrap_or("upload refused");
        return Err(anyhow!(short_msg(desc)));
    }
    let url = v
        .get("files")
        .and_then(|f| f.as_array())
        .and_then(|a| a.first())
        .and_then(|item| item.get("url"))
        .and_then(|u| u.as_str())
        .map(String::from);
    Ok(url)
}

fn upload_to_host(
    host: &UploadHost,
    file_path: &Path,
    size: u64,
    progress_cb: Arc<dyn Fn(f64) + Send + Sync>,
) -> Result<String> {
    let file = File::open(file_path)?;
    let reader = ProgressFile {
        file,
        total: size,
        sent: 0,
        cb: progress_cb,
    };
    let part = Part::reader_with_length(reader, size)
        .file_name("clip.mp4")
        .mime_str("video/mp4")?;
    let mut form = Form::new();
    for (k, v) in &host.fields {
        form = form.text(*k, v.clone());
    }
    form = form.part(host.file_field, part);

    let client = Client::builder()
        .user_agent("LiteClip/2.0.0")
        .timeout(Duration::from_secs(30 * 60))
        .build()?;
    let resp = client.post(host.url).multipart(form).send()?;
    let status = resp.status();
    let body = resp.text().unwrap_or_default();
    if !status.is_success() {
        let trimmed = body.trim();
        let is_html = trimmed.starts_with('<');
        if !trimmed.is_empty() && !is_html {
            return Err(anyhow!(short_msg(trimmed)));
        }
        return Err(anyhow!("HTTP {}", status.as_u16()));
    }
    let trimmed = body.trim();
    let url = if host.json_reply {
        parse_pomf_url(trimmed)?
    } else {
        Some(trimmed.to_string())
    };
    match url {
        Some(u) if u.starts_with("https://") && !u.contains(' ') => Ok(u),
        _ => Err(anyhow!(short_msg(trimmed))),
    }
}

/// Uploads the clip to public hosts (`qu.ax`, `pomf.lain.la`, `litterbox.catbox.moe`, `x0.at`)
/// and returns a direct MP4 link.
#[allow(clippy::too_many_arguments)]
pub fn get_link<F>(
    ffmpeg_exe: &Path,
    enc: Option<&Encoder>,
    clip_path: &Path,
    info: Option<&ClipInfo>,
    expiry: &str,
    start: f64,
    end: f64,
    progress: F,
) -> Result<ShareLink>
where
    F: Fn(&str, f64) + Send + Sync + 'static,
{
    let progress = Arc::new(progress);
    let temporary = expiry == "24h" || expiry == "72h";
    let limit = if temporary {
        500_000_000u64
    } else {
        190_000_000u64
    };
    let prep_cb = {
        let p = Arc::clone(&progress);
        move |frac: f64| p("Preparing", frac)
    };
    let (upload_path, is_temp) = prepare_streamable(
        ffmpeg_exe,
        enc,
        clip_path,
        info,
        limit,
        start,
        end,
        &prep_cb,
    )?;

    let res = (|| {
        let size = fs::metadata(&upload_path)?.len();
        let mut errors = Vec::new();
        for host in hosts_for(expiry) {
            if size > host.max_bytes {
                continue;
            }
            let up_cb: Arc<dyn Fn(f64) + Send + Sync> = {
                let p = Arc::clone(&progress);
                Arc::new(move |frac| p("Uploading", frac))
            };
            match upload_to_host(&host, &upload_path, size, up_cb) {
                Ok(url) => {
                    let days = (host.days_fn)(size);
                    let expires = if days > 0.0 {
                        clock::unix_ms_now() + (days * 86_400_000.0) as i64
                    } else {
                        0
                    };
                    tracing::info!("uploaded to {}: {}", host.name, url);
                    return Ok(ShareLink { url, expires });
                }
                Err(e) => {
                    tracing::warn!("upload to {} failed: {}", host.name, e);
                    errors.push(format!("{}: {}", host.name, e));
                    progress("Trying another host", 0.0);
                }
            }
        }
        Err(anyhow!(
            "Couldn't upload right now. {}",
            errors.join(" ").trim()
        ))
    })();

    if is_temp {
        let _ = fs::remove_file(&upload_path);
    }
    res
}

/// Trims a clip to `[start, end]` seconds, preserving all separate audio tracks and rebuilding
/// Track 0's default mix according to the user's current mute/volume settings.
#[allow(clippy::too_many_arguments)]
pub fn trim(
    cfg: &Config,
    ffmpeg_exe: &Path,
    enc: Option<&Encoder>,
    library: &Library,
    id: &str,
    start: f64,
    end: f64,
    replace: bool,
    progress: &dyn Fn(f64),
) -> Result<String> {
    if end - start < 0.5 {
        return Err(anyhow!("Pick at least half a second."));
    }
    let clip_path = Library::path_of(cfg, id)?;
    let info = library.info(cfg, id)?;
    let media = Ffmpeg::probe(ffmpeg_exe, &clip_path);
    let tmp = cfg.clips_folder.join(format!(
        ".trim-{}.mp4",
        &Uuid::new_v4().simple().to_string()[..8]
    ));

    let res = (|| -> Result<String> {
        let mut a_graph: Vec<String> = Vec::new();
        let mut a_maps: Vec<String> = Vec::new();
        let mut meta: Vec<String> = Vec::new();

        let (mix, mix_index) = resolve_mix(&media, Some(&info));
        let custom_mix = mix_index.is_some() && mix.len() >= 2 && !is_all_default(&mix);

        if custom_mix {
            let mi = mix_index.unwrap();
            const NORM: &str = "aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo";
            let active: Vec<&TrackMix> = mix
                .iter()
                .filter(|m| !m.muted && m.volume > 0.005)
                .collect();
            let mut split_map: HashMap<i32, String> = HashMap::new();

            if active.is_empty() {
                a_graph.push(format!("[0:a:{mi}]volume=0[mix]"));
            } else if active.len() == 1 {
                let only = active[0];
                a_graph.push(format!("[0:a:{}]{NORM},asplit=2[a0][k0]", only.track));
                if is_unity(only.volume) {
                    a_graph.push("[a0]anull[mix]".into());
                } else {
                    let lim = if only.volume > 1.01 {
                        ",alimiter=limit=0.98:attack=5:release=50"
                    } else {
                        ""
                    };
                    a_graph.push(format!(
                        "[a0]volume={}{lim}[mix]",
                        Ffmpeg::num(only.volume)
                    ));
                }
                split_map.insert(only.track, "[k0]".into());
            } else {
                let mut ins = String::new();
                for (i, tr) in active.iter().enumerate() {
                    a_graph.push(format!("[0:a:{}]{NORM},asplit=2[a{i}][k{i}]", tr.track));
                    split_map.insert(tr.track, format!("[k{i}]"));
                    if is_unity(tr.volume) {
                        ins.push_str(&format!("[a{i}]"));
                    } else {
                        a_graph.push(format!(
                            "[a{i}]volume={}[av{i}]",
                            Ffmpeg::num(tr.volume)
                        ));
                        ins.push_str(&format!("[av{i}]"));
                    }
                }
                let lim = if active.iter().any(|x| x.volume > 1.01) {
                    ",alimiter=limit=0.98:attack=5:release=50"
                } else {
                    ""
                };
                a_graph.push(format!(
                    "{ins}amix=inputs={}:duration=first:normalize=0{lim}[mix]",
                    active.len()
                ));
            }

            a_maps.extend(["-map".into(), "[mix]".into()]);
            let mix_title = media
                .audio
                .get(mi)
                .filter(|t| !t.is_empty())
                .map(String::as_str)
                .unwrap_or("All audio");
            meta.extend([
                "-metadata:s:a:0".into(),
                format!("title={mix_title}"),
                "-disposition:a:0".into(),
                "default".into(),
            ]);

            for (j, tr) in mix.iter().enumerate() {
                let orig = tr.track;
                let src = split_map
                    .get(&orig)
                    .cloned()
                    .unwrap_or_else(|| format!("0:a:{orig}"));
                a_maps.extend(["-map".into(), src]);
                let out_idx = j + 1;
                if let Some(t) = media.audio.get(orig as usize)
                    && !t.is_empty()
                {
                    meta.extend([format!("-metadata:s:a:{out_idx}"), format!("title={t}")]);
                }
                meta.extend([format!("-disposition:a:{out_idx}"), "0".into()]);
            }
        } else {
            a_maps.extend(["-map".into(), "0:a?".into()]);
            for (k, title) in media.audio.iter().enumerate() {
                if !title.is_empty() {
                    meta.extend([format!("-metadata:s:a:{k}"), format!("title={title}")]);
                }
                meta.extend([
                    format!("-disposition:a:{k}"),
                    if k == 0 { "default".into() } else { "0".into() },
                ]);
            }
        }

        let mut other_args: Vec<String> = Vec::new();
        if !media.audio.is_empty() {
            other_args.extend([
                "-c:a".into(),
                "aac".into(),
                "-b:a".into(),
                "160k".into(),
                "-ac".into(),
                "2".into(),
                "-ar".into(),
                "48000".into(),
            ]);
            other_args.extend(meta);
        }

        let gpu_args = enc.map(|e| e.hevc_args(cfg.quality, false));
        let cpu_args: Vec<String> = vec![
            "-c:v".into(),
            "libx264".into(),
            "-preset".into(),
            "fast".into(),
            "-crf".into(),
            "20".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
        ];
        let trim_opts = vec![
            "-ss".into(),
            Ffmpeg::num(start),
            "-to".into(),
            Ffmpeg::num(end),
        ];

        encode_graph(
            ffmpeg_exe,
            enc,
            &trim_opts,
            &clip_path,
            0,
            gpu_args.as_deref(),
            Some(&cpu_args),
            &a_graph,
            &a_maps,
            &other_args,
            &tmp,
            end - start,
            progress,
            None,
        )?;

        if replace {
            let backup = cfg.clips_folder.join(format!(
                ".trim-original-{}.mp4",
                &Uuid::new_v4().simple().to_string()[..8]
            ));
            for attempt in 0..=50 {
                match fs::rename(&clip_path, &backup) {
                    Ok(()) => break,
                    Err(e) => {
                        if attempt >= 50 {
                            return Err(e).context("Couldn't replace original clip (file still in use)");
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            }
            if let Err(e) = fs::rename(&tmp, &clip_path) {
                let _ = fs::rename(&backup, &clip_path);
                return Err(e).context("Couldn't move trimmed clip into place");
            }
            if let Err(e) = trash::delete(&backup) {
                tracing::warn!("trim: original kept as {} ({})", backup.display(), e);
            }
            let _ = library.clear_link(cfg, id);
            let _ = library.refresh_clip_sync(cfg, ffmpeg_exe, id);
            return Ok(id.to_string());
        }

        let mut base = clip_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Clip".into());
        if base.chars().count() > 140 {
            base = base.chars().take(140).collect();
        }
        let dest = reserve_name(&cfg.clips_folder, &format!("{base} (trimmed)"))?;
        let _ = fs::remove_file(&dest);
        fs::rename(&tmp, &dest)?;
        library.added(cfg, &dest, &info.source, info.game.clone(), 0, false);
        let new_name = dest
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if let Some(ref mix_list) = info.mix
            && !mix_list.is_empty()
        {
            let _ = library.set_audio_mix(cfg, &new_name, mix_list.clone());
        } else if info.audio != 0 {
            let _ = library.set_audio(cfg, &new_name, info.audio);
        }
        let _ = library.refresh_clip_sync(cfg, ffmpeg_exe, &new_name);
        Ok(new_name)
    })();

    if tmp.exists() {
        let _ = fs::remove_file(&tmp);
    }
    res
}
