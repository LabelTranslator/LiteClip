use crate::ffmpeg::{CREATE_NO_WINDOW, Ffmpeg};
use crate::win32;
use anyhow::{Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use parking_lot::{Condvar, Mutex, RwLock};
use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[derive(Debug, Clone)]
pub enum PlayerSource {
    LocalFile(PathBuf),
    RemoteUrl(String),
}

impl PlayerSource {
    fn as_ffmpeg_input(&self) -> String {
        match self {
            PlayerSource::LocalFile(p) => p.to_string_lossy().into_owned(),
            PlayerSource::RemoteUrl(u) => u.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TrackMixState {
    pub track_index: usize,
    pub stem_path: Option<PathBuf>,
    pub muted: bool,
    pub volume: f32,
}

#[derive(Debug, Clone)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub pts_sec: f64,
}

struct LiveTrack {
    track_index: usize,
    muted: AtomicBool,
    volume_bits: AtomicU32,
    /// Interleaved stereo `i16` samples decoded at the audio output sample rate (for local clips <= 5 min).
    pcm: RwLock<Vec<i16>>,
}

impl LiveTrack {
    fn new(t: &TrackMixState) -> Self {
        Self {
            track_index: t.track_index,
            muted: AtomicBool::new(t.muted),
            volume_bits: AtomicU32::new(t.volume.clamp(0.0, 2.0).to_bits()),
            pcm: RwLock::new(Vec::new()),
        }
    }

    fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Relaxed))
    }
}

struct StreamRing {
    /// Bounded stereo `i16` ring for remote streams or very long files.
    buf: VecDeque<i16>,
    /// Start frame index of `buf[0]`.
    base_frame: usize,
}

struct SharedState {
    generation: AtomicU64,
    playing: AtomicBool,
    duration_bits: AtomicU64,
    position_bits: AtomicU64,
    master_volume_bits: AtomicU32,
    audio_sample_rate: AtomicU32,
    audio_device_active: AtomicBool,
    /// Current playback frame index (in `audio_sample_rate` frames), kept in sync with `position_bits`.
    audio_frame_cursor: AtomicUsize,

    tracks: RwLock<Vec<Arc<LiveTrack>>>,
    stream_ring: Mutex<Option<StreamRing>>,
    latest_frame: Mutex<Option<Arc<VideoFrame>>>,

    video_pid: AtomicU32,
    audio_pids: Mutex<Vec<u32>>,

    source: Mutex<Option<PlayerSource>>,
    ffmpeg_exe: Mutex<Option<PathBuf>>,
    video_dims: Mutex<(u32, u32, f64)>, // (out_w, out_h, target_fps)
    streaming_audio: AtomicBool,

    wake_lock: Mutex<()>,
    wake_cv: Condvar,
}

impl SharedState {
    fn new() -> Self {
        Self {
            generation: AtomicU64::new(0),
            playing: AtomicBool::new(false),
            duration_bits: AtomicU64::new(0.0f64.to_bits()),
            position_bits: AtomicU64::new(0.0f64.to_bits()),
            master_volume_bits: AtomicU32::new(1.0f32.to_bits()),
            audio_sample_rate: AtomicU32::new(48_000),
            audio_device_active: AtomicBool::new(false),
            audio_frame_cursor: AtomicUsize::new(0),
            tracks: RwLock::new(Vec::new()),
            stream_ring: Mutex::new(None),
            latest_frame: Mutex::new(None),
            video_pid: AtomicU32::new(0),
            audio_pids: Mutex::new(Vec::new()),
            source: Mutex::new(None),
            ffmpeg_exe: Mutex::new(None),
            video_dims: Mutex::new((1280, 720, 30.0)),
            streaming_audio: AtomicBool::new(false),
            wake_lock: Mutex::new(()),
            wake_cv: Condvar::new(),
        }
    }

    fn position(&self) -> f64 {
        f64::from_bits(self.position_bits.load(Ordering::Relaxed))
    }

    fn set_position(&self, secs: f64) {
        let dur = self.duration();
        let clamped = if dur > 0.0 {
            secs.clamp(0.0, dur)
        } else {
            secs.max(0.0)
        };
        self.position_bits.store(clamped.to_bits(), Ordering::Relaxed);
        let rate = self.audio_sample_rate.load(Ordering::Relaxed).max(1) as f64;
        self.audio_frame_cursor
            .store((clamped * rate) as usize, Ordering::Relaxed);
    }

    fn duration(&self) -> f64 {
        f64::from_bits(self.duration_bits.load(Ordering::Relaxed))
    }

    fn master_volume(&self) -> f32 {
        f32::from_bits(self.master_volume_bits.load(Ordering::Relaxed))
    }

    fn kill_video_pid(&self) {
        let pid = self.video_pid.swap(0, Ordering::AcqRel);
        if pid != 0 {
            win32::terminate_pid(pid);
        }
    }

    fn kill_audio_pids(&self) {
        let pids: Vec<u32> = self.audio_pids.lock().drain(..).collect();
        for pid in pids {
            win32::terminate_pid(pid);
        }
    }

    fn notify_all(&self) {
        let _g = self.wake_lock.lock();
        self.wake_cv.notify_all();
    }

    fn wait_briefly(&self, dur: Duration) {
        let mut g = self.wake_lock.lock();
        let _ = self.wake_cv.wait_for(&mut g, dur);
    }

    fn mix_next_stereo_frame(&self) -> (f32, f32) {
        let master = self.master_volume();
        if !self.playing.load(Ordering::Relaxed) {
            return (0.0, 0.0);
        }
        let dur = self.duration();
        let rate = self.audio_sample_rate.load(Ordering::Relaxed).max(1) as f64;
        let frame_idx = self.audio_frame_cursor.fetch_add(1, Ordering::Relaxed);
        let pos_sec = frame_idx as f64 / rate;
        if dur > 0.0 && pos_sec >= dur {
            self.playing.store(false, Ordering::Relaxed);
            self.position_bits.store(dur.to_bits(), Ordering::Relaxed);
            return (0.0, 0.0);
        }
        self.position_bits.store(pos_sec.to_bits(), Ordering::Relaxed);

        let (mut l, mut r) = (0.0f32, 0.0f32);
        if self.streaming_audio.load(Ordering::Relaxed) {
            let mut guard = self.stream_ring.lock();
            if let Some(ref mut ring) = *guard {
                if frame_idx >= ring.base_frame {
                    let drop_frames = frame_idx - ring.base_frame;
                    if drop_frames > 0 {
                        let drop_samples = (drop_frames * 2).min(ring.buf.len());
                        ring.buf.drain(..drop_samples);
                        ring.base_frame += drop_samples / 2;
                    }
                    if ring.buf.len() >= 2 {
                        l = ring.buf.pop_front().unwrap() as f32 / 32768.0;
                        r = ring.buf.pop_front().unwrap() as f32 / 32768.0;
                        ring.base_frame += 1;
                    }
                }
            }
        } else {
            let tracks = self.tracks.read();
            let sample_off = frame_idx * 2;
            for tr in tracks.iter() {
                if tr.muted.load(Ordering::Relaxed) {
                    continue;
                }
                let vol = tr.volume();
                if vol <= 0.001 {
                    continue;
                }
                let pcm = tr.pcm.read();
                if sample_off + 1 < pcm.len() {
                    l += (pcm[sample_off] as f32 / 32768.0) * vol;
                    r += (pcm[sample_off + 1] as f32 / 32768.0) * vol;
                }
            }
        }

        // Gentle soft-limiter when boosted tracks sum above 0.98.
        let limit = |x: f32| -> f32 {
            let v = x * master;
            if v.abs() > 0.98 { v.tanh() * 0.98 } else { v }
        };
        (limit(l), limit(r))
    }
}

/// Native lightweight video + live multi-track audio player powered by FFmpeg + `cpal`.
/// Changing track mutes/volumes updates live playback immediately with zero re-encoding.
pub struct ClipPlayer {
    shared: Arc<SharedState>,
}

impl Default for ClipPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipPlayer {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(SharedState::new()),
        }
    }

    /// Opens a local clip or remote Squad stream URL for playback with optional per-track mixing.
    pub fn open(
        &self,
        ffmpeg_exe: PathBuf,
        source: PlayerSource,
        tracks: Vec<TrackMixState>,
    ) -> Result<()> {
        self.close();

        let gen_id = self.shared.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let input_str = source.as_ffmpeg_input();
        let media = Ffmpeg::probe_str(&ffmpeg_exe, &input_str);

        let (out_w, out_h) = if media.width > 0 && media.height > 0 {
            let w = media.width.min(1280);
            let h = ((media.height as f64) * (w as f64) / (media.width as f64)).round() as i32;
            (((w / 2) * 2).max(2) as u32, ((h / 2) * 2).max(2) as u32)
        } else {
            (1280, 720)
        };
        let target_fps = if media.fps > 60.0 {
            60.0
        } else if media.fps >= 1.0 {
            media.fps
        } else {
            30.0
        };

        self.shared
            .duration_bits
            .store(media.duration.max(0.0).to_bits(), Ordering::Relaxed);
        *self.shared.source.lock() = Some(source.clone());
        *self.shared.ffmpeg_exe.lock() = Some(ffmpeg_exe.clone());
        *self.shared.video_dims.lock() = (out_w, out_h, target_fps);
        self.shared.set_position(0.0);

        // Start audio output host thread (keeps `!Send` `cpal::Stream` on its own thread).
        let out_rate = start_audio_host(Arc::clone(&self.shared), gen_id);
        self.shared
            .audio_sample_rate
            .store(out_rate, Ordering::Relaxed);

        let is_local_short =
            matches!(source, PlayerSource::LocalFile(_)) && media.duration <= 300.0;
        let has_audio = !media.audio.is_empty() || !tracks.is_empty();

        if has_audio && is_local_short {
            self.shared.streaming_audio.store(false, Ordering::Relaxed);
            *self.shared.stream_ring.lock() = None;

            let live_tracks: Vec<Arc<LiveTrack>> = if !tracks.is_empty() {
                tracks.iter().map(|t| Arc::new(LiveTrack::new(t))).collect()
            } else {
                vec![Arc::new(LiveTrack::new(&TrackMixState {
                    track_index: 0,
                    stem_path: None,
                    muted: false,
                    volume: 1.0,
                }))]
            };
            *self.shared.tracks.write() = live_tracks.clone();

            for (i, live) in live_tracks.into_iter().enumerate() {
                let stem_path = tracks.get(i).and_then(|t| t.stem_path.clone());
                let src_in = stem_path
                    .as_ref()
                    .filter(|p| p.is_file())
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| input_str.clone());
                let use_stem = stem_path.as_ref().is_some_and(|p| p.is_file());
                let ff = ffmpeg_exe.clone();
                let sh = Arc::clone(&self.shared);
                std::thread::Builder::new()
                    .name(format!("liteclip-audio-dec-{i}"))
                    .spawn(move || {
                        decode_full_track(
                            sh,
                            gen_id,
                            &ff,
                            &src_in,
                            if use_stem { None } else { Some(live.track_index) },
                            out_rate,
                            live,
                        );
                    })
                    .ok();
            }
        } else if has_audio {
            self.shared.streaming_audio.store(true, Ordering::Relaxed);
            *self.shared.tracks.write() = Vec::new();
            spawn_streaming_audio(Arc::clone(&self.shared), gen_id, 0.0);
        } else {
            self.shared.streaming_audio.store(false, Ordering::Relaxed);
            *self.shared.tracks.write() = Vec::new();
            *self.shared.stream_ring.lock() = None;
        }

        // Spawn video decoder starting at 0.0s (decodes first preview frame immediately).
        spawn_video_decoder(Arc::clone(&self.shared), gen_id, 0.0);
        Ok(())
    }

    pub fn play(&self) {
        let dur = self.shared.duration();
        if dur > 0.0 && self.shared.position() >= dur - 0.05 {
            self.seek(0.0);
        }
        self.shared.playing.store(true, Ordering::Release);
        self.shared.notify_all();
    }

    pub fn pause(&self) {
        self.shared.playing.store(false, Ordering::Release);
        self.shared.notify_all();
    }

    pub fn toggle_play(&self) {
        if self.is_playing() {
            self.pause();
        } else {
            self.play();
        }
    }

    pub fn seek(&self, secs: f64) {
        let dur = self.shared.duration();
        let target = if dur > 0.0 {
            secs.clamp(0.0, dur)
        } else {
            secs.max(0.0)
        };
        self.shared.set_position(target);

        // Restart only the video decoder (and streaming audio decoder if remote/long)
        // WITHOUT tearing down already-decoded local multi-track stems or the cpal stream!
        let cur_gen = self.shared.generation.load(Ordering::Acquire);
        if cur_gen == 0 {
            return;
        }
        self.shared.kill_video_pid();
        if self.shared.streaming_audio.load(Ordering::Relaxed) {
            self.shared.kill_audio_pids();
            spawn_streaming_audio(Arc::clone(&self.shared), cur_gen, target);
        }
        spawn_video_decoder(Arc::clone(&self.shared), cur_gen, target);
        self.shared.notify_all();
    }

    pub fn set_master_volume(&self, vol: f32) {
        self.shared
            .master_volume_bits
            .store(vol.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn set_track_mix(&self, track_idx: usize, muted: bool, volume: f32) {
        let tracks = self.shared.tracks.read();
        if let Some(tr) = tracks.iter().find(|t| t.track_index == track_idx) {
            tr.muted.store(muted, Ordering::Relaxed);
            tr.volume_bits
                .store(volume.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
        }
    }

    pub fn position_secs(&self) -> f64 {
        self.shared.position()
    }

    pub fn duration_secs(&self) -> f64 {
        self.shared.duration()
    }

    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Acquire)
    }

    pub fn latest_frame(&self) -> Option<Arc<VideoFrame>> {
        self.shared.latest_frame.lock().clone()
    }

    /// Stops playback, kills all FFmpeg decoder processes, and frees all frame & audio buffers immediately.
    pub fn close(&self) {
        self.shared.playing.store(false, Ordering::Release);
        self.shared.generation.fetch_add(1, Ordering::AcqRel);
        self.shared.kill_video_pid();
        self.shared.kill_audio_pids();
        self.shared.notify_all();

        *self.shared.latest_frame.lock() = None;
        *self.shared.tracks.write() = Vec::new();
        *self.shared.stream_ring.lock() = None;
        *self.shared.source.lock() = None;
        self.shared
            .duration_bits
            .store(0.0f64.to_bits(), Ordering::Relaxed);
        self.shared
            .position_bits
            .store(0.0f64.to_bits(), Ordering::Relaxed);
    }
}

impl Drop for ClipPlayer {
    fn drop(&mut self) {
        self.close();
    }
}

/// Spawns a thread that owns the `!Send` `cpal::Stream` for `gen_id`, returning the negotiated sample rate.
fn start_audio_host(shared: Arc<SharedState>, gen_id: u64) -> u32 {
    let (tx, rx) = std::sync::mpsc::channel::<u32>();
    let _ = std::thread::Builder::new()
        .name("liteclip-audio-out".into())
        .spawn(move || {
            let host = cpal::default_host();
            let Some(device) = host.default_output_device() else {
                shared.audio_device_active.store(false, Ordering::Relaxed);
                let _ = tx.send(48_000);
                return;
            };
            let Ok(def_cfg) = device.default_output_config() else {
                shared.audio_device_active.store(false, Ordering::Relaxed);
                let _ = tx.send(48_000);
                return;
            };
            let rate = def_cfg.sample_rate().0;
            let channels = def_cfg.channels() as usize;
            let sample_fmt = def_cfg.sample_format();
            let stream_cfg: StreamConfig = def_cfg.into();

            let cb_shared = Arc::clone(&shared);
            let err_fn = |err| tracing::debug!("cpal output stream error: {err}");
            let stream_res = match sample_fmt {
                SampleFormat::F32 => device.build_output_stream(
                    &stream_cfg,
                    move |data: &mut [f32], _| {
                        for frame in data.chunks_mut(channels) {
                            let (l, r) = cb_shared.mix_next_stereo_frame();
                            write_stereo_to_channels(frame, l, r, |v| v);
                        }
                    },
                    err_fn,
                    None,
                ),
                SampleFormat::I16 => device.build_output_stream(
                    &stream_cfg,
                    move |data: &mut [i16], _| {
                        for frame in data.chunks_mut(channels) {
                            let (l, r) = cb_shared.mix_next_stereo_frame();
                            write_stereo_to_channels(frame, l, r, |v| {
                                (v * 32767.0).clamp(-32768.0, 32767.0) as i16
                            });
                        }
                    },
                    err_fn,
                    None,
                ),
                SampleFormat::U16 => device.build_output_stream(
                    &stream_cfg,
                    move |data: &mut [u16], _| {
                        for frame in data.chunks_mut(channels) {
                            let (l, r) = cb_shared.mix_next_stereo_frame();
                            write_stereo_to_channels(frame, l, r, |v| {
                                ((v * 0.5 + 0.5) * 65535.0).clamp(0.0, 65535.0) as u16
                            });
                        }
                    },
                    err_fn,
                    None,
                ),
                _ => Err(cpal::BuildStreamError::StreamConfigNotSupported),
            };

            match stream_res {
                Ok(stream) if stream.play().is_ok() => {
                    shared.audio_device_active.store(true, Ordering::Relaxed);
                    let _ = tx.send(rate);
                    while shared.generation.load(Ordering::Acquire) == gen_id {
                        shared.wait_briefly(Duration::from_millis(100));
                    }
                    shared.audio_device_active.store(false, Ordering::Relaxed);
                    drop(stream);
                }
                _ => {
                    shared.audio_device_active.store(false, Ordering::Relaxed);
                    let _ = tx.send(48_000);
                }
            }
        });

    rx.recv_timeout(Duration::from_secs(2)).unwrap_or(48_000)
}

#[inline]
fn write_stereo_to_channels<T: Copy>(frame: &mut [T], l: f32, r: f32, conv: impl Fn(f32) -> T) {
    match frame.len() {
        0 => {}
        1 => frame[0] = conv((l + r) * 0.5),
        _ => {
            frame[0] = conv(l);
            frame[1] = conv(r);
            let zero = conv(0.0);
            for slot in &mut frame[2..] {
                *slot = zero;
            }
        }
    }
}

fn decode_full_track(
    shared: Arc<SharedState>,
    gen_id: u64,
    ffmpeg_exe: &Path,
    input: &str,
    audio_map_idx: Option<usize>,
    sample_rate: u32,
    live: Arc<LiveTrack>,
) {
    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".into(),
        "error".into(),
        "-nostdin".into(),
        "-i".into(),
        input.to_string(),
    ];
    if let Some(idx) = audio_map_idx {
        args.extend(["-map".into(), format!("0:a:{idx}")]);
    } else {
        args.extend(["-map".into(), "0:a:0".into()]);
    }
    args.extend([
        "-vn".into(),
        "-f".into(),
        "s16le".into(),
        "-ac".into(),
        "2".into(),
        "-ar".into(),
        sample_rate.to_string(),
        "pipe:1".into(),
    ]);

    let mut cmd = Command::new(ffmpeg_exe);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let Ok(mut child) = cmd.spawn() else { return };
    win32::kill_with_me(&child);
    let pid = child.id();
    shared.audio_pids.lock().push(pid);

    if let Some(mut stdout) = child.stdout.take() {
        let mut buf = vec![0u8; 32_768];
        let mut carry: Option<u8> = None;
        while shared.generation.load(Ordering::Acquire) == gen_id {
            match stdout.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut samples = Vec::with_capacity(n / 2 + 1);
                    let mut i = 0;
                    if let Some(prev) = carry.take() {
                        samples.push(i16::from_le_bytes([prev, buf[0]]));
                        i = 1;
                    }
                    while i + 1 < n {
                        samples.push(i16::from_le_bytes([buf[i], buf[i + 1]]));
                        i += 2;
                    }
                    if i < n {
                        carry = Some(buf[i]);
                    }
                    if !samples.is_empty() {
                        live.pcm.write().extend_from_slice(&samples);
                    }
                }
            }
        }
    }

    let _ = child.kill();
    let _ = child.wait();
    shared.audio_pids.lock().retain(|&p| p != pid);
}

fn spawn_streaming_audio(shared: Arc<SharedState>, gen_id: u64, seek_sec: f64) {
    let Some(ffmpeg_exe) = shared.ffmpeg_exe.lock().clone() else {
        return;
    };
    let Some(source) = shared.source.lock().clone() else {
        return;
    };
    let rate = shared.audio_sample_rate.load(Ordering::Relaxed).max(1);
    let start_frame = (seek_sec * rate as f64) as usize;
    *shared.stream_ring.lock() = Some(StreamRing {
        buf: VecDeque::with_capacity(rate as usize * 4),
        base_frame: start_frame,
    });

    let _ = std::thread::Builder::new()
        .name("liteclip-audio-stream".into())
        .spawn(move || {
            let mut args = vec![
                "-hide_banner".to_string(),
                "-loglevel".into(),
                "error".into(),
                "-nostdin".into(),
            ];
            if seek_sec > 0.01 {
                args.extend(["-ss".into(), Ffmpeg::num(seek_sec)]);
            }
            args.extend([
                "-i".into(),
                source.as_ffmpeg_input(),
                "-vn".into(),
                "-f".into(),
                "s16le".into(),
                "-ac".into(),
                "2".into(),
                "-ar".into(),
                rate.to_string(),
                "pipe:1".into(),
            ]);

            let mut cmd = Command::new(&ffmpeg_exe);
            cmd.args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);

            let Ok(mut child) = cmd.spawn() else { return };
            win32::kill_with_me(&child);
            let pid = child.id();
            shared.audio_pids.lock().push(pid);

            let max_samples = (rate as usize) * 2 * 3; // 3 seconds stereo cap
            if let Some(mut stdout) = child.stdout.take() {
                let mut buf = vec![0u8; 16_384];
                while shared.generation.load(Ordering::Acquire) == gen_id {
                    // Backpressure so RAM stays tiny on long streams.
                    let cur_len = shared
                        .stream_ring
                        .lock()
                        .as_ref()
                        .map_or(0, |r| r.buf.len());
                    if cur_len >= max_samples {
                        shared.wait_briefly(Duration::from_millis(20));
                        continue;
                    }
                    match stdout.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut guard = shared.stream_ring.lock();
                            let Some(ref mut ring) = *guard else { break };
                            let pairs = n / 2;
                            for i in 0..pairs {
                                ring.buf
                                    .push_back(i16::from_le_bytes([buf[2 * i], buf[2 * i + 1]]));
                            }
                        }
                    }
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            shared.audio_pids.lock().retain(|&p| p != pid);
        });
}

fn spawn_video_decoder(shared: Arc<SharedState>, gen_id: u64, seek_sec: f64) {
    let Some(ffmpeg_exe) = shared.ffmpeg_exe.lock().clone() else {
        return;
    };
    let Some(source) = shared.source.lock().clone() else {
        return;
    };
    let (out_w, out_h, target_fps) = *shared.video_dims.lock();

    let _ = std::thread::Builder::new()
        .name("liteclip-video-dec".into())
        .spawn(move || {
            let vf = if target_fps >= 59.5 {
                format!("scale={out_w}:{out_h}:flags=fast_bilinear,fps=60")
            } else {
                format!("scale={out_w}:{out_h}:flags=fast_bilinear")
            };
            let mut args = vec![
                "-hide_banner".to_string(),
                "-loglevel".into(),
                "error".into(),
                "-nostdin".into(),
            ];
            if seek_sec > 0.01 {
                args.extend(["-ss".into(), Ffmpeg::num(seek_sec)]);
            }
            args.extend([
                "-i".into(),
                source.as_ffmpeg_input(),
                "-an".into(),
                "-vf".into(),
                vf,
                "-f".into(),
                "rawvideo".into(),
                "-pix_fmt".into(),
                "rgba".into(),
                "pipe:1".into(),
            ]);

            let mut cmd = Command::new(&ffmpeg_exe);
            cmd.args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);

            let Ok(mut child) = cmd.spawn() else { return };
            win32::kill_with_me(&child);
            let pid = child.id();
            let prev = shared.video_pid.swap(pid, Ordering::AcqRel);
            if prev != 0 {
                win32::terminate_pid(prev);
            }

            let frame_bytes = (out_w as usize) * (out_h as usize) * 4;
            let mut slots = [vec![0u8; frame_bytes], vec![0u8; frame_bytes]];
            let mut slot_idx = 0usize;
            let mut frame_num = 0u64;
            let mut last_wall = Instant::now();

            if let Some(mut stdout) = child.stdout.take() {
                while shared.generation.load(Ordering::Acquire) == gen_id
                    && shared.video_pid.load(Ordering::Acquire) == pid
                {
                    let buf = &mut slots[slot_idx];
                    if read_exact_or_eof(&mut stdout, buf).is_err() {
                        break;
                    }
                    let pts_sec = seek_sec + (frame_num as f64) / target_fps;

                    // Frame 0 always publishes immediately so scrubbing/opening shows a frame right away.
                    if frame_num > 0 {
                        loop {
                            if shared.generation.load(Ordering::Acquire) != gen_id
                                || shared.video_pid.load(Ordering::Acquire) != pid
                            {
                                break;
                            }
                            if !shared.playing.load(Ordering::Acquire) {
                                last_wall = Instant::now();
                                shared.wait_briefly(Duration::from_millis(16));
                                continue;
                            }
                            // Fallback clock if audio device is unavailable.
                            if !shared.audio_device_active.load(Ordering::Relaxed) {
                                let dt = last_wall.elapsed().as_secs_f64();
                                last_wall = Instant::now();
                                let next_pos = shared.position() + dt;
                                let dur = shared.duration();
                                if dur > 0.0 && next_pos >= dur {
                                    shared.set_position(dur);
                                    shared.playing.store(false, Ordering::Release);
                                    continue;
                                }
                                shared.set_position(next_pos);
                            } else {
                                last_wall = Instant::now();
                            }

                            let pos = shared.position();
                            let ahead = pts_sec - pos;
                            if ahead > 0.004 {
                                let sleep_ms = ((ahead * 1000.0) as u64).min(12).max(1);
                                shared.wait_briefly(Duration::from_millis(sleep_ms));
                            } else {
                                break;
                            }
                        }
                    }

                    if shared.generation.load(Ordering::Acquire) != gen_id
                        || shared.video_pid.load(Ordering::Acquire) != pid
                    {
                        break;
                    }

                    let pos = shared.position();
                    let behind = pos - pts_sec;
                    if frame_num == 0 || behind < 0.15 {
                        *shared.latest_frame.lock() = Some(Arc::new(VideoFrame {
                            width: out_w,
                            height: out_h,
                            rgba: buf.clone(),
                            pts_sec,
                        }));
                    }

                    slot_idx ^= 1;
                    frame_num += 1;
                }
            }

            let _ = child.kill();
            let _ = child.wait();
            let _ = shared
                .video_pid
                .compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Relaxed);
        });
}

fn read_exact_or_eof(reader: &mut impl Read, mut buf: &mut [u8]) -> Result<()> {
    while !buf.is_empty() {
        match reader.read(buf) {
            Ok(0) => return Err(anyhow!("eof")),
            Ok(n) => buf = &mut buf[n..],
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}
