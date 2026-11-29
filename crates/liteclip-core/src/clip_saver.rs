use crate::audio_capture::{AudioCapture, VoiceTrackRecorder};
use crate::config::{Config, replace_file};
use crate::encoders::Encoder;
use crate::ffmpeg::{Ffmpeg, MediaInfo};
use crate::library::Library;
use crate::video_capture::{VideoSegment, VideoSnapshot};
use crate::win32;
use anyhow::{Context, Result, anyhow};
use chrono::Local;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use uuid::Uuid;

struct AudioSrc {
    title: String,
    path: PathBuf,
}

pub struct ClipSaver;

impl ClipSaver {
    /// Saves a buffered `VideoSnapshot` + audio tracks into an MP4 clip, registers it in `Library`,
    /// and enforces the storage cap.
    #[allow(clippy::too_many_arguments)]
    pub fn save(
        cfg: &Config,
        ffmpeg_exe: &Path,
        enc: Option<&Encoder>,
        snap: &VideoSnapshot,
        game: Option<&AudioCapture>,
        discord: Option<&AudioCapture>,
        voice_tracks: Option<&VoiceTrackRecorder>,
        mic: Option<&AudioCapture>,
        hd: bool,
    ) -> Result<PathBuf> {
        let lib = Library::new();
        Self::save_with_library(
            cfg,
            ffmpeg_exe,
            enc,
            snap,
            game,
            discord,
            voice_tracks,
            mic,
            hd,
            &lib,
        )
    }

    /// Same as `save`, using a caller-owned `Library` instance (so the UI receives updates & tests stay hermetic).
    #[allow(clippy::too_many_arguments)]
    pub fn save_with_library(
        cfg: &Config,
        ffmpeg_exe: &Path,
        enc: Option<&Encoder>,
        snap: &VideoSnapshot,
        game: Option<&AudioCapture>,
        discord: Option<&AudioCapture>,
        voice_tracks: Option<&VoiceTrackRecorder>,
        mic: Option<&AudioCapture>,
        hd: bool,
        library: &Library,
    ) -> Result<PathBuf> {
        let tmp = std::env::temp_dir()
            .join("LiteClip")
            .join(Uuid::new_v4().simple().to_string());
        fs::create_dir_all(&tmp)?;
        let res = Self::save_inner(
            cfg,
            ffmpeg_exe,
            enc,
            snap,
            game,
            discord,
            voice_tracks,
            mic,
            hd,
            library,
            &tmp,
        );
        let _ = fs::remove_dir_all(&tmp);
        res
    }

    #[allow(clippy::too_many_arguments)]
    fn save_inner(
        cfg: &Config,
        ffmpeg_exe: &Path,
        enc: Option<&Encoder>,
        snap: &VideoSnapshot,
        game: Option<&AudioCapture>,
        discord: Option<&AudioCapture>,
        voice_tracks: Option<&VoiceTrackRecorder>,
        mic: Option<&AudioCapture>,
        hd: bool,
        library: &Library,
        tmp: &Path,
    ) -> Result<PathBuf> {
        // 1. Write each video session segment to temp .ts files.
        let mut valid_segs: Vec<VideoSegment> = Vec::new();
        let mut seg_paths: Vec<PathBuf> = Vec::new();
        let mut seg_infos: Vec<MediaInfo> = Vec::new();
        for (i, seg) in snap.segments.iter().enumerate() {
            if seg.parts.is_empty() {
                continue;
            }
            let path = tmp.join(format!("seg{i}.ts"));
            {
                let mut f = File::create(&path)?;
                f.write_all(&seg.pat)?;
                f.write_all(&seg.pmt)?;
                for part in &seg.parts {
                    f.write_all(part)?;
                }
            }
            if snap.segments.len() > 1 {
                let mi = Ffmpeg::probe(ffmpeg_exe, &path);
                if mi.duration <= 0.0 || mi.width <= 0 || mi.height <= 0 {
                    continue;
                }
                seg_infos.push(mi);
            }
            valid_segs.push(seg.clone());
            seg_paths.push(path);
        }
        if valid_segs.is_empty() {
            return Err(anyhow!("No complete video frames in buffer."));
        }

        // 2. Extract ALL audio sources immediately before FFmpeg runs.
        let mut srcs: Vec<AudioSrc> = Vec::new();

        if let Some(g) = game
            && let Some((pcm, rate, ch)) = g.extract_segments(&valid_segs)
            && !pcm.is_empty()
        {
            let p = tmp.join("game.wav");
            write_pcm_wav(&pcm, rate, ch, &p)?;
            srcs.push(AudioSrc {
                title: "Game".into(),
                path: p,
            });
        }

        if let Some(vt) = voice_tracks {
            for (idx, (title, pcm, rate, ch)) in
                vt.extract_active_tracks(&valid_segs).into_iter().enumerate()
            {
                let p = tmp.join(format!("voice_{idx}.wav"));
                write_pcm_wav(&pcm, rate, ch, &p)?;
                srcs.push(AudioSrc { title, path: p });
            }
        }

        if let Some(d) = discord
            && let Some((pcm, rate, ch)) = d.extract_segments(&valid_segs)
            && !pcm.is_empty()
        {
            let p = tmp.join("discord.wav");
            write_pcm_wav(&pcm, rate, ch, &p)?;
            srcs.push(AudioSrc {
                title: "Discord".into(),
                path: p,
            });
        }

        if let Some(m) = mic
            && let Some((pcm, rate, ch)) = m.extract_segments(&valid_segs)
            && !pcm.is_empty()
        {
            let p = tmp.join("mic.wav");
            write_pcm_wav(&pcm, rate, ch, &p)?;
            srcs.push(AudioSrc {
                title: "Mic".into(),
                path: p,
            });
        }

        // 3. Determine how to combine video segments (exact v1.0.9 logic).
        let mut use_concat_demux = false;
        let mut mixed_res = false;
        let mut concat_list: Option<PathBuf> = None;
        let mut target_w = 1280i32;
        let mut target_h = 720i32;
        let mut is_hevc = enc.is_none_or(|e| !e.h264);

        if valid_segs.len() > 1 {
            let last = seg_infos.last().unwrap();
            is_hevc = last.codec.eq_ignore_ascii_case("hevc");
            let same = seg_infos[..seg_infos.len() - 1].iter().all(|mi| {
                mi.width == last.width
                    && mi.height == last.height
                    && mi.codec.eq_ignore_ascii_case(&last.codec)
            });
            if same {
                use_concat_demux = true;
                let list_path = tmp.join("list.txt");
                let mut content = String::new();
                for sp in &seg_paths {
                    let fname = sp.file_name().unwrap().to_string_lossy();
                    content.push_str(&format!("file '{fname}'\n"));
                }
                fs::write(&list_path, content)?;
                concat_list = Some(list_path);
            } else {
                mixed_res = true;
                if hd {
                    target_w = (last.width / 2) * 2;
                    target_h = (last.height / 2) * 2;
                } else {
                    target_h = (720.min(last.height) / 2) * 2;
                    target_w = if last.height > 0 {
                        (((last.width as f64) * (target_h as f64) / (last.height as f64) / 2.0)
                            .round() as i32)
                            * 2
                    } else {
                        1280
                    };
                    if target_w < 2 {
                        target_w = 1280;
                    }
                }
            }
        }

        // 4. Reserve final output path + encode atomically to hidden temp file.
        fs::create_dir_all(&cfg.clips_folder)?;
        let disp_h = if hd {
            win32::display_height_for(cfg.monitor)
        } else {
            720
        };
        let res_tag = if hd {
            if disp_h > 0 {
                format!("{disp_h}p")
            } else {
                "Full".into()
            }
        } else {
            "720p".into()
        };
        let stamp = Local::now().format("%Y-%m-%d %H-%M-%S").to_string();
        let out_path = reserve_name(&cfg.clips_folder, &format!("Clip {stamp} {res_tag}"))?;
        let tmp_out = cfg.clips_folder.join(format!(
            ".saving-{}.mp4",
            &Uuid::new_v4().simple().to_string()[..8]
        ));

        let copy_video = hd && !mixed_res;
        let mut attempts: Vec<(bool, bool)> = Vec::new(); // (gpu_decode, cpu_encode)
        if copy_video {
            attempts.push((false, false));
        } else {
            if enc.is_some() {
                // NEVER use CUDA decode with concat demuxer or mixed-res filtergraph.
                if !use_concat_demux && !mixed_res {
                    attempts.push((true, false));
                }
                attempts.push((false, false));
            }
            attempts.push((false, true));
        }

        let mut last_err = String::new();
        let mut ok = false;
        for (gpu_decode, cpu_encode) in attempts {
            let args = build_save_args(
                cfg,
                enc,
                &seg_paths,
                use_concat_demux,
                concat_list.as_deref(),
                mixed_res,
                target_w,
                target_h,
                &srcs,
                hd,
                copy_video,
                is_hevc,
                gpu_decode,
                cpu_encode,
                &tmp_out,
            );
            match Ffmpeg::run(ffmpeg_exe, &args, None, None) {
                Ok((0, _)) if fs::metadata(&tmp_out).is_ok_and(|m| m.len() > 0) => {
                    ok = true;
                    break;
                }
                Ok((_, err)) => {
                    last_err = Ffmpeg::last_line(&err);
                    tracing::warn!("clip save attempt failed ({last_err})");
                }
                Err(e) => {
                    last_err = e.to_string();
                    tracing::warn!("clip save spawn failed: {e}");
                }
            }
        }

        if !ok {
            let _ = fs::remove_file(&tmp_out);
            let _ = fs::remove_file(&out_path);
            return Err(anyhow!(last_err));
        }

        if let Err(e) = replace_file(&tmp_out, &out_path) {
            let _ = fs::remove_file(&tmp_out);
            let _ = fs::remove_file(&out_path);
            return Err(e).context("replace clip file");
        }

        library.added(cfg, &out_path, "recorded", None, 0, false);
        let keep_name = out_path.file_name().map(|s| s.to_string_lossy().into_owned());
        library.enforce_cap(cfg, keep_name.as_deref());
        Ok(out_path)
    }
}

#[allow(clippy::too_many_arguments)]
fn build_save_args(
    cfg: &Config,
    enc: Option<&Encoder>,
    seg_paths: &[PathBuf],
    use_concat_demux: bool,
    concat_list: Option<&Path>,
    mixed_res: bool,
    target_w: i32,
    target_h: i32,
    srcs: &[AudioSrc],
    hd: bool,
    copy_video: bool,
    is_hevc: bool,
    gpu_decode: bool,
    cpu_encode: bool,
    out_path: &Path,
) -> Vec<String> {
    let mut a = vec![
        "-hide_banner".to_string(),
        "-loglevel".into(),
        "error".into(),
        "-y".into(),
    ];

    let first_audio_idx: usize;
    if use_concat_demux {
        a.extend([
            "-f".into(),
            "concat".into(),
            "-safe".into(),
            "0".into(),
            "-i".into(),
            concat_list.unwrap().to_string_lossy().into_owned(),
        ]);
        first_audio_idx = 1;
    } else if mixed_res {
        for sp in seg_paths {
            a.extend(["-i".into(), sp.to_string_lossy().into_owned()]);
        }
        first_audio_idx = seg_paths.len();
    } else {
        if !copy_video && gpu_decode && let Some(e) = enc {
            a.extend(e.decode_args(true));
        }
        a.extend(["-i".into(), seg_paths[0].to_string_lossy().into_owned()]);
        first_audio_idx = 1;
    }

    for s in srcs {
        a.extend(["-i".into(), s.path.to_string_lossy().into_owned()]);
    }

    let mut graph: Vec<String> = Vec::new();
    let mut maps: Vec<String> = Vec::new();
    let mut titles: Vec<String> = Vec::new();
    let mut v_map = "0:v".to_string();

    if mixed_res {
        let mut vins = String::new();
        for i in 0..seg_paths.len() {
            let fmt = if cpu_encode || enc.is_none() {
                "yuv420p"
            } else {
                "nv12"
            };
            graph.push(format!(
                "[{i}:v]scale={target_w}:{target_h}:force_original_aspect_ratio=decrease,pad={target_w}:{target_h}:(ow-iw)/2:(oh-ih)/2,setsar=1,format={fmt}[vs{i}]"
            ));
            vins.push_str(&format!("[vs{i}]"));
        }
        graph.push(format!("{vins}concat=n={}:v=1:a=0[v]", seg_paths.len()));
        v_map = "[v]".into();
    } else if !copy_video {
        let vf = if cpu_encode || enc.is_none() {
            "scale=w=-2:h='min(720,ih)',format=yuv420p".to_string()
        } else {
            enc.unwrap()
                .video_filter(gpu_decode, 720)
                .unwrap_or_else(|| "scale=w=-2:h='min(720,ih)',format=nv12".into())
        };
        graph.push(format!("[0:v]{vf}[v]"));
        v_map = "[v]".into();
    }

    const NORM: &str = "aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo";
    if srcs.len() >= 2 {
        let mut mix_ins = String::new();
        for i in 0..srcs.len() {
            let in_idx = first_audio_idx + i;
            graph.push(format!("[{in_idx}:a]{NORM},asplit=2[s{i}a][s{i}b]"));
            mix_ins.push_str(&format!("[s{i}a]"));
        }
        graph.push(format!(
            "{mix_ins}amix=inputs={}:duration=first:normalize=0,alimiter=limit=0.98:attack=5:release=50[mix]",
            srcs.len()
        ));
        let mix_title = if srcs.len() == 2 && srcs[0].title == "Game" && srcs[1].title == "Mic" {
            "Game + Mic"
        } else {
            "All audio"
        };
        maps.push("[mix]".into());
        titles.push(mix_title.into());
        for (i, s) in srcs.iter().enumerate() {
            maps.push(format!("[s{i}b]"));
            titles.push(s.title.clone());
        }
    } else if srcs.len() == 1 {
        maps.push(format!("{first_audio_idx}:a"));
        titles.push(srcs[0].title.clone());
    }

    if !graph.is_empty() {
        a.extend(["-filter_complex".into(), graph.join(";")]);
    }
    a.extend(["-map".into(), v_map]);
    for m in &maps {
        a.extend(["-map".into(), m.clone()]);
    }

    if copy_video {
        a.extend(["-c:v".into(), "copy".into()]);
        if is_hevc {
            a.extend(["-tag:v".into(), "hvc1".into()]);
        }
    } else if cpu_encode || enc.is_none() {
        a.extend([
            "-c:v".into(),
            "libx264".into(),
            "-preset".into(),
            "veryfast".into(),
            "-crf".into(),
            "23".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
        ]);
    } else {
        a.extend(
            enc.unwrap()
                .hevc_args(if hd { cfg.quality } else { cfg.quality_720 }, true),
        );
    }

    if !maps.is_empty() {
        a.extend([
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            "160k".into(),
            "-ac".into(),
            "2".into(),
            "-ar".into(),
            "48000".into(),
        ]);
    }

    for (i, title) in titles.iter().enumerate() {
        a.extend([
            format!("-metadata:s:a:{i}"),
            format!("title={title}"),
            format!("-disposition:a:{i}"),
            if i == 0 { "default".into() } else { "0".into() },
        ]);
    }

    a.extend([
        "-movflags".into(),
        "+faststart".into(),
        out_path.to_string_lossy().into_owned(),
    ]);
    a
}

/// Atomically creates an empty placeholder `<base>.mp4` (or `<base> (2).mp4`, ...) so concurrent saves never collide.
pub fn reserve_name(dir: &Path, base_name: &str) -> Result<PathBuf> {
    fs::create_dir_all(dir)?;
    for i in 1..=1000u32 {
        let fname = if i == 1 {
            format!("{base_name}.mp4")
        } else {
            format!("{base_name} ({i}).mp4")
        };
        let p = dir.join(fname);
        match OpenOptions::new().write(true).create_new(true).open(&p) {
            Ok(_) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(anyhow!("Couldn't reserve unique clip filename for {base_name}"))
}

/// Writes 16-bit interleaved PCM samples to a standard RIFF/WAVE file.
pub fn write_pcm_wav(pcm: &[i16], rate: u32, channels: u16, path: &Path) -> Result<()> {
    let data_len = (pcm.len() * 2) as u32;
    let mut f = File::create(path)?;
    f.write_all(b"RIFF")?;
    f.write_all(&(36u32 + data_len).to_le_bytes())?;
    f.write_all(b"WAVE")?;
    f.write_all(b"fmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&channels.to_le_bytes())?;
    f.write_all(&rate.to_le_bytes())?;
    f.write_all(&(rate * (channels as u32) * 2).to_le_bytes())?;
    f.write_all(&(channels * 2).to_le_bytes())?;
    f.write_all(&16u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data_len.to_le_bytes())?;
    let mut bytes = Vec::with_capacity(pcm.len() * 2);
    for &s in pcm {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    f.write_all(&bytes)?;
    Ok(())
}
