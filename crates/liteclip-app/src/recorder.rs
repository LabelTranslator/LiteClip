use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Instant;

use liteclip_core::{
    AudioCapture, AudioKind, ClipSaver, Config, Encoder, Ffmpeg, Library, VideoCapture,
    VoiceTrackRecorder, clock, encoders, win32,
};

pub fn format_length_short(seconds: i32) -> String {
    if seconds >= 60 && seconds % 60 == 0 {
        format!("{} min", seconds / 60)
    } else if seconds >= 60 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds} s")
    }
}

pub struct RecorderController {
    video: Option<Arc<VideoCapture>>,
    game: Option<Arc<AudioCapture>>,
    discord: Option<Arc<AudioCapture>>,
    mic: Option<Arc<AudioCapture>>,
    voice_tracks: Arc<VoiceTrackRecorder>,
    last_enc: Option<Encoder>,
    paused: bool,
    saving: Arc<AtomicI32>,
}

impl RecorderController {
    pub fn new(keep_seconds: i32) -> Self {
        Self {
            video: None,
            game: None,
            discord: None,
            mic: None,
            voice_tracks: Arc::new(VoiceTrackRecorder::new(keep_seconds)),
            last_enc: None,
            paused: false,
            saving: Arc::new(AtomicI32::new(0)),
        }
    }

    pub fn voice_tracks(&self) -> Arc<VoiceTrackRecorder> {
        Arc::clone(&self.voice_tracks)
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn is_saving(&self) -> bool {
        self.saving.load(Ordering::Relaxed) > 0
    }

    pub fn start(&mut self, cfg: &Config, ffmpeg_exe: Option<&PathBuf>) {
        self.stop();
        let Some(exe) = ffmpeg_exe else {
            return;
        };
        let keep = cfg.buffer_seconds() + 15;
        let video = Arc::new(VideoCapture::new(cfg.clone(), exe.clone()));
        if let Some(ref enc) = self.last_enc {
            video.set_initial_encoder(Some(enc.clone()));
        }
        video.start();
        self.video = Some(video);

        let game = Arc::new(AudioCapture::new(AudioKind::Game, keep, cfg.discord));
        game.start();
        self.game = Some(game);

        if cfg.discord {
            let discord = Arc::new(AudioCapture::new(AudioKind::Discord, keep, false));
            discord.start();
            self.discord = Some(discord);
        }

        if cfg.mic {
            let mic = Arc::new(AudioCapture::new(AudioKind::Mic, keep, false));
            mic.start();
            self.mic = Some(mic);
        }
    }

    pub fn stop(&mut self) {
        if let Some(v) = self.video.take() {
            if let Some(enc) = v.encoder() {
                self.last_enc = Some(enc);
            }
            v.stop();
        }
        if let Some(g) = self.game.take() {
            g.stop();
        }
        if let Some(d) = self.discord.take() {
            d.stop();
        }
        if let Some(m) = self.mic.take() {
            m.stop();
        }
    }

    pub fn set_paused(&mut self, paused: bool, cfg: &Config, ffmpeg_exe: Option<&PathBuf>) {
        if self.paused == paused {
            return;
        }
        self.paused = paused;
        if paused {
            self.stop();
        } else {
            self.start(cfg, ffmpeg_exe);
        }
    }

    pub fn check_stall(&self) {
        if let Some(ref v) = self.video {
            v.check_stall();
        }
    }

    pub fn encoder(&self, cfg: &Config, ffmpeg_exe: Option<&PathBuf>) -> Option<Encoder> {
        if let Some(ref v) = self.video
            && let Some(e) = v.encoder()
        {
            return Some(e);
        }
        if let Some(ref e) = self.last_enc {
            return Some(e.clone());
        }
        if let Some(e) = encoders::cached(cfg) {
            return Some(e);
        }
        ffmpeg_exe.and_then(|exe| encoders::for_files(exe, cfg))
    }

    pub fn encoder_vendor(&self, cfg: &Config) -> Option<&'static str> {
        if let Some(ref v) = self.video
            && let Some(e) = v.encoder()
        {
            return Some(e.vendor());
        }
        if let Some(ref e) = self.last_enc {
            return Some(e.vendor());
        }
        encoders::cached(cfg).map(|e| e.vendor())
    }

    pub fn recording_state(&self, ffmpeg_exe: Option<&PathBuf>) -> &'static str {
        if ffmpeg_exe.is_none() {
            return "error";
        }
        if self.paused {
            return "paused";
        }
        let Some(ref v) = self.video else {
            return "error";
        };
        match v.state().as_str() {
            "recording" => "recording",
            "no encoder" => "error",
            _ => "starting",
        }
    }

    pub fn status_text(&self, cfg: &Config, ffmpeg_exe: Option<&PathBuf>) -> String {
        if ffmpeg_exe.is_none() {
            return "FFmpeg missing".into();
        }
        if self.paused {
            return "Paused".into();
        }
        let Some(ref v) = self.video else {
            return "Not recording".into();
        };
        if self.is_saving() {
            return "Saving clip...".into();
        }
        match v.state().as_str() {
            "recording" => format!("Recording – last {}", format_length_short(cfg.buffer_seconds())),
            "no encoder" => "No GPU encoder".into(),
            _ => "Starting…".into(),
        }
    }

    /// Triggers an asynchronous clip save from the live ring buffers (Video + Game + Discord + per-friend Voice tracks + Mic).
    pub fn save_clip<F>(
        &self,
        cfg: Config,
        ffmpeg_exe: Option<PathBuf>,
        library: Arc<Library>,
        hd: bool,
        seconds: i32,
        on_done: F,
    ) where
        F: FnOnce(Result<(PathBuf, String), String>) + Send + 'static,
    {
        let Some(exe) = ffmpeg_exe else {
            win32::play_error_sound();
            on_done(Err("FFmpeg engine is missing.".into()));
            return;
        };
        let Some(ref video) = self.video else {
            win32::play_error_sound();
            on_done(Err("Recording is paused.".into()));
            return;
        };
        let Some(snap) = video.snapshot(seconds) else {
            win32::play_error_sound();
            on_done(Err("Nothing recorded in buffer yet.".into()));
            return;
        };

        win32::play_clipped_sound();

        let enc = video.encoder().or_else(|| self.last_enc.clone()).or_else(|| encoders::cached(&cfg));
        let game = self.game.clone();
        let discord = self.discord.clone();
        let mic = self.mic.clone();
        let voice_tracks = Arc::clone(&self.voice_tracks);
        let saving = Arc::clone(&self.saving);

        let disp_h = if hd {
            win32::display_height_for(cfg.monitor)
        } else {
            720
        };
        let res_label = if hd {
            if disp_h > 0 {
                format!("{disp_h}p")
            } else {
                "Full".into()
            }
        } else {
            "720p".into()
        };

        saving.fetch_add(1, Ordering::Relaxed);
        std::thread::Builder::new()
            .name("liteclip-save".into())
            .spawn(move || {
                let started = Instant::now();
                let res = ClipSaver::save_with_library(
                    &cfg,
                    &exe,
                    enc.as_ref(),
                    &snap,
                    game.as_deref(),
                    discord.as_deref(),
                    Some(voice_tracks.as_ref()),
                    mic.as_deref(),
                    hd,
                    library.as_ref(),
                );
                saving.fetch_sub(1, Ordering::Relaxed);
                match res {
                    Ok(path) => {
                        let est_sec: f64 = snap
                            .segments
                            .iter()
                            .map(|s| ((s.end_wall - s.start_wall).max(0) as f64) / clock::SEC as f64)
                            .sum();
                        tracing::info!(
                            "Saved {} (~{}s / req {}s, {} seg) in {} ms",
                            path.display(),
                            Ffmpeg::num(est_sec),
                            seconds,
                            snap.segments.len(),
                            started.elapsed().as_millis()
                        );
                        on_done(Ok((path, res_label)));
                    }
                    Err(e) => {
                        tracing::error!("Clip save failed: {e:#}");
                        win32::play_error_sound();
                        on_done(Err(format!("Clip save failed: {e}")));
                    }
                }
            })
            .ok();
    }
}

impl Drop for RecorderController {
    fn drop(&mut self) {
        self.stop();
    }
}
