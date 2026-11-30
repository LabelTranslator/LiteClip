use crate::audio_capture::{
    AudioCapture, AudioKind, BUFFERFLAG_DATA_DISCONTINUITY, PcmRingBuffer, VoiceTrackRecorder,
};
use crate::clip_saver::ClipSaver;
use crate::clock;
use crate::config::{ClipKey, Config, normalize_squad_code, parse_hotkeys};
use crate::encoders::{self, Encoder};
use crate::ffmpeg::Ffmpeg;
use crate::library::{ClipInfo, Library, TrackMix, editable_track_indices, track_kind};
use crate::medal::{decode_jsonb, is_named};
use crate::player::{ClipPlayer, PlayerSource, TrackMixState};
use crate::share;
use crate::video_capture::{VideoCapture, VideoSegment};
use crate::win32;
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use tempfile::TempDir;

// ---- Helpers for synthetic MPEG-TS generation ----

fn make_ts_pat() -> [u8; 188] {
    let mut pkt = [0xFFu8; 188];
    pkt[0] = 0x47;
    pkt[1] = 0x40; // PUSI=1, PID=0x0000
    pkt[2] = 0x00;
    pkt[3] = 0x10;
    pkt[4] = 0x00; // pointer
    pkt
}

fn make_ts_pmt() -> [u8; 188] {
    let mut pkt = [0xFFu8; 188];
    pkt[0] = 0x47;
    pkt[1] = 0x50; // PUSI=1, PID=0x1000
    pkt[2] = 0x00;
    pkt[3] = 0x10;
    pkt[4] = 0x00;
    pkt
}

/// Builds a valid 188-byte MPEG-TS video packet (PID 0x100) with PUSI, 33-bit PES PTS,
/// and optional Random Access Indicator (keyframe flag).
fn make_ts_video_packet(pts_90k: i64, keyframe: bool, payload_marker: u8) -> [u8; 188] {
    let mut pkt = [payload_marker; 188];
    pkt[0] = 0x47;
    pkt[1] = 0x41; // PUSI=1, PID high = 0x01
    pkt[2] = 0x00; // PID low  = 0x00 => PID 0x100
    pkt[3] = 0x30; // afc=3 (adaptation + payload)
    pkt[4] = 1; // adaptation_field_length = 1
    pkt[5] = if keyframe { 0x40 } else { 0x00 }; // RAI

    // PES header starts at byte 6
    let p = 6;
    pkt[p] = 0x00;
    pkt[p + 1] = 0x00;
    pkt[p + 2] = 0x01;
    pkt[p + 3] = 0xE0; // video stream
    pkt[p + 4] = 0x00;
    pkt[p + 5] = 0x00;
    pkt[p + 6] = 0x80;
    pkt[p + 7] = 0x80; // PTS present
    pkt[p + 8] = 0x05; // PES header data length

    let pts = (pts_90k as u64) & ((1u64 << 33) - 1);
    pkt[p + 9] = (0x20 | (((pts >> 30) & 0x07) << 1) | 0x01) as u8;
    pkt[p + 10] = ((pts >> 22) & 0xFF) as u8;
    pkt[p + 11] = ((((pts >> 15) & 0x7F) << 1) | 0x01) as u8;
    pkt[p + 12] = ((pts >> 7) & 0xFF) as u8;
    pkt[p + 13] = ((((pts) & 0x7F) << 1) | 0x01) as u8;
    pkt
}

/// Generates a real MPEG-TS file via FFmpeg (no audio) for end-to-end tests.
fn generate_real_ts(ffmpeg_exe: &Path, out_ts: &Path, width: i32, height: i32, secs: f64) {
    let args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-y".into(),
        "-f".into(),
        "lavfi".into(),
        "-i".into(),
        format!("testsrc2=size={width}x{height}:rate=30:duration={secs}"),
        "-c:v".into(),
        "libx264".into(),
        "-preset".into(),
        "ultrafast".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-g".into(),
        "30".into(),
        "-bf".into(),
        "0".into(),
        "-f".into(),
        "mpegts".into(),
        "-mpegts_pmt_start_pid".into(),
        "0x1000".into(),
        "-mpegts_start_pid".into(),
        "0x100".into(),
        out_ts.to_string_lossy().into_owned(),
    ];
    let (code, err) = Ffmpeg::run(ffmpeg_exe, &args, None, None).expect("ffmpeg spawn");
    assert_eq!(code, 0, "generate_real_ts failed: {err}");
}

fn feed_ts_file_into_capture(cap: &VideoCapture, ts_path: &Path, base_wall: i64, fps: f64) -> i64 {
    let data = fs::read(ts_path).expect("read ts");
    let mut off = 0usize;
    let mut frame_idx = 0i64;
    let mut last_wall = base_wall;
    while off + 188 <= data.len() {
        if data[off] != 0x47 {
            off += 1;
            continue;
        }
        let pkt: &[u8; 188] = (&data[off..off + 188]).try_into().unwrap();
        let pid = (((pkt[1] & 0x1F) as u16) << 8) | (pkt[2] as u16);
        let pusi = (pkt[1] & 0x40) != 0;
        if pid == 0x100 && pusi {
            last_wall = base_wall + (frame_idx as f64 * clock::SEC as f64 / fps) as i64;
            frame_idx += 1;
        }
        cap.feed_packet(pkt, last_wall);
        off += 188;
    }
    last_wall + (clock::SEC as f64 / fps) as i64
}

fn make_sine_pcm(freq_hz: f64, rate: u32, channels: u16, secs: f64, amp: f64) -> Vec<i16> {
    let frames = (rate as f64 * secs) as usize;
    let mut out = Vec::with_capacity(frames * channels as usize);
    for i in 0..frames {
        let s = (2.0 * std::f64::consts::PI * freq_hz * i as f64 / rate as f64).sin() * amp;
        let sample = s.clamp(-32767.0, 32767.0) as i16;
        for _ in 0..channels {
            out.push(sample);
        }
    }
    out
}

// ---- 1. Clock & Win32 tests ----

#[test]
fn clock_ticks_and_monotonic() {
    let t1 = clock::now();
    let t2 = clock::now();
    assert!(t2 >= t1);
    assert_eq!(clock::system_time_to_dotnet_ticks(UNIX_EPOCH), 621_355_968_000_000_000);
    let one_sec_after = UNIX_EPOCH + Duration::new(1, 500_000_000);
    assert_eq!(
        clock::system_time_to_dotnet_ticks(one_sec_after),
        621_355_968_000_000_000 + 15_000_000
    );
    assert_eq!(clock::system_time_to_unix_ms(one_sec_after), 1500);
    assert!(clock::unix_ms_now() > 1_700_000_000_000);
}

#[test]
fn win32_diagnostics_and_hotkeys() {
    assert!(win32::test_tone_wav_len() > 44);
    assert_eq!(win32::parse_hotkey("F8"), Some((0, 0x77)));
    assert_eq!(win32::parse_hotkey("Shift+F8"), Some((4, 0x77)));
    assert_eq!(win32::parse_hotkey("Ctrl+Alt+F10"), Some((3, 0x79)));
    assert_eq!(win32::parse_hotkey("Ctrl+V"), Some((2, 0x56)));
    assert_eq!(win32::parse_hotkey("1"), None);
    assert_eq!(win32::parse_hotkey(""), None);

    #[cfg(windows)]
    {
        assert!(win32::windows_build() >= 10_000);
        assert!(win32::process_memory_mb() > 0.0);
        let (vendors, sig) = win32::enum_gpu_vendors();
        assert!(!vendors.is_empty());
        assert!(sig.contains('|'));
    }
}

// ---- 2. Config tests ----

#[test]
fn config_match_monitor_and_hotkeys() {
    assert_eq!(Config::match_monitor(270), 135);
    assert_eq!(Config::match_monitor(240), 120);
    assert_eq!(Config::match_monitor(144), 144);
    assert_eq!(Config::match_monitor(60), 60);
    assert_eq!(Config::match_monitor(360), 120);

    let keys = parse_hotkeys("F8 30s 720p, Shift+F8 45s full, Ctrl+F9 999s 1080p");
    assert_eq!(
        keys,
        vec![
            ClipKey::new("F8", 30, false),
            ClipKey::new("Shift+F8", 45, true),
            ClipKey::new("Ctrl+F9", 300, true),
        ]
    );
    assert_eq!(keys[0].to_string(), "F8 30s 720p");
    assert_eq!(keys[1].to_string(), "Shift+F8 45s full");

    assert!(Config::is_color("#e5484d"));
    assert!(Config::is_color("#00FFAA"));
    assert!(!Config::is_color("e5484d"));
    assert!(!Config::is_color("#zzzzzz"));
    assert_eq!(normalize_squad_code(" RUW3-XCHZ_w5u4! "), "ruw3-xchz_w5u4");
}

#[test]
fn config_save_and_load_round_trip() {
    let dir = TempDir::new().unwrap();
    let settings = dir.path().join("settings.txt");

    let mut cfg = Config::default();
    cfg.hotkeys = vec![
        ClipKey::new("F8", 30, false),
        ClipKey::new("Shift+F8", 60, true),
    ];
    cfg.fps = 0;
    cfg.monitor = 1;
    cfg.mic = false;
    cfg.discord = true;
    cfg.squad_code = "abc-123".into();
    cfg.squad_name = "Filip".into();
    cfg.max_storage_gb = 50;
    cfg.set_quality_preset("max");
    cfg.clips_folder = dir.path().join("clips");
    cfg.accent = "#3b82f6".into();
    cfg.server_url = "http://100.108.251.44:8480".into();
    cfg.auth_token = "tok_secret_123".into();
    cfg.username = "filip".into();
    cfg.voice_noise_suppression = false;
    cfg.voice_vad_threshold_db = -38.5;
    cfg.voice_push_to_talk = true;
    cfg.voice_ptt_key = "F13".into();
    cfg.voice_input_device = "Mic A".into();
    cfg.voice_output_device = "Headset B".into();
    cfg.voice_output_volume = 1.25;

    cfg.save_to(&settings).unwrap();
    let loaded = Config::load_from(&settings);

    assert_eq!(loaded.hotkeys, cfg.hotkeys);
    assert_eq!(loaded.buffer_seconds(), 60);
    assert_eq!(loaded.fps, 0);
    assert_eq!(loaded.monitor, 1);
    assert!(!loaded.mic);
    assert!(loaded.discord);
    assert_eq!(loaded.squad_code, "abc-123");
    assert_eq!(loaded.squad_name, "Filip");
    assert_eq!(loaded.max_storage_gb, 50);
    assert_eq!(loaded.quality_preset(), "max");
    assert_eq!(loaded.quality, 19);
    assert_eq!(loaded.quality_720, 21);
    assert_eq!(loaded.clips_folder, cfg.clips_folder);
    assert_eq!(loaded.accent, "#3b82f6");
    assert_eq!(loaded.server_url, liteclip_protocol::DEFAULT_SERVER_URL);
    assert_eq!(loaded.auth_token, "tok_secret_123");
    assert_eq!(loaded.username, "filip");
    assert!(!loaded.voice_noise_suppression);
    assert!((loaded.voice_vad_threshold_db - (-38.5)).abs() < 0.01);
    assert!(loaded.voice_push_to_talk);
    assert_eq!(loaded.voice_ptt_key, "F13");
    assert_eq!(loaded.voice_input_device, "Mic A");
    assert_eq!(loaded.voice_output_device, "Headset B");
    assert!((loaded.voice_output_volume - 1.25).abs() < 0.01);

    // Read-only compatibility check on real settings.txt if present (never mutates it!)
    let real_settings = Config::settings_path();
    if real_settings.is_file() {
        let parsed = Config::load_from(&real_settings);
        assert!(!parsed.hotkeys.is_empty());
        assert!(Config::is_color(&parsed.accent));
    }
}

// ---- 3. Encoders tests ----

#[test]
fn encoders_flags_and_dda_error_patterns() {
    let mut cfg = Config::default();
    cfg.fps = 60;
    cfg.quality = 23;

    let qsv_hevc = Encoder::parse("qsv").unwrap();
    assert_eq!(qsv_hevc.id(), "qsv");
    assert_eq!(qsv_hevc.vendor(), "Intel");
    assert!(!qsv_hevc.live_args(&cfg).iter().any(|a| a == "-look_ahead"));

    let qsv_h264 = Encoder::parse("qsv-h264-ram").unwrap();
    assert_eq!(qsv_h264.id(), "qsv-h264-ram");
    assert!(!qsv_h264.zero_copy);
    assert!(qsv_h264.h264);
    assert!(qsv_h264.live_args(&cfg).iter().any(|a| a == "-look_ahead"));

    let amf_hevc = Encoder::parse("amf").unwrap();
    assert!(
        amf_hevc
            .live_args(&cfg)
            .iter()
            .any(|a| a == "-header_insertion_mode")
    );
    let amf_h264 = Encoder::parse("amf-h264").unwrap();
    assert!(
        !amf_h264
            .live_args(&cfg)
            .iter()
            .any(|a| a == "-header_insertion_mode")
    );

    assert!(encoders::is_transient_dda_error("DDA ReleaseFrame failed: 887a0026"));
    assert!(encoders::is_transient_dda_error("AcquireNextFrame failed"));
    assert!(encoders::is_locked_error("Desktop duplication access denied"));
    assert!(!encoders::is_transient_dda_error("Unknown encoder 'hevc_nvenc'"));
}

// ---- 4. VideoCapture synthetic MPEG-TS multi-session test ----

#[test]
fn video_capture_preserves_chunks_across_dxgi_reset() {
    let mut cfg = Config::default();
    cfg.fps = 60;
    cfg.hotkeys = vec![ClipKey::new("F8", 30, false)];

    let cap = VideoCapture::new(cfg, PathBuf::from("ffmpeg"));
    let pat = make_ts_pat();
    let pmt = make_ts_pmt();
    let base_wall = 100 * clock::SEC;

    // Session 1: 20 seconds (t = 100s .. 120s), keyframe every 1s
    cap.feed_packet(&pat, base_wall);
    cap.feed_packet(&pmt, base_wall);
    for sec in 0..20i64 {
        let wall = base_wall + sec * clock::SEC;
        let pts = sec * 90_000;
        cap.feed_packet(&make_ts_video_packet(pts, true, 0x11), wall);
        // Second frame 16.6ms later so keyframe packet is finalized cleanly
        cap.feed_packet(
            &make_ts_video_packet(pts + 1500, false, 0x12),
            wall + clock::SEC / 60,
        );
    }
    // Simulate DXGI Desktop Duplication reset with chunk preservation!
    cap.reset_session(true);

    // Session 2: 12 seconds (t = 120.5s .. 132.5s), PTS resets back to 0
    let sess2_base = base_wall + 20 * clock::SEC + clock::SEC / 2;
    cap.feed_packet(&pat, sess2_base);
    cap.feed_packet(&pmt, sess2_base);
    for sec in 0..12i64 {
        let wall = sess2_base + sec * clock::SEC;
        let pts = sec * 90_000;
        cap.feed_packet(&make_ts_video_packet(pts, true, 0x21), wall);
        cap.feed_packet(
            &make_ts_video_packet(pts + 1500, false, 0x22),
            wall + clock::SEC / 60,
        );
    }

    let now = sess2_base + 12 * clock::SEC;
    let snap = cap
        .snapshot_at(30, now)
        .expect("snapshot across DXGI reset must succeed");

    assert_eq!(snap.segments.len(), 2, "must preserve BOTH sessions");
    assert!(!snap.segments[0].parts.is_empty());
    assert!(!snap.segments[1].parts.is_empty());
    let total_span_sec = (snap.end_wall() - snap.start_wall()) as f64 / clock::SEC as f64;
    assert!(
        total_span_sec >= 29.0 && total_span_sec <= 33.0,
        "expected ~30s span across both segments, got {total_span_sec:.2}s"
    );

    // reset_session(false) clears everything
    cap.reset_session(false);
    assert!(cap.snapshot_at(30, now).is_none());
}

// ---- 5. PcmRingBuffer + VoiceTrackRecorder tests ----

#[test]
fn pcm_ring_buffer_gap_fill_and_voice_track_isolation() {
    let ring = PcmRingBuffer::new(48_000, 2, 10);
    let t0 = 50 * clock::SEC;

    // 100 ms of constant +1000 stereo
    let burst1 = vec![1000i16; 4800 * 2];
    ring.append_pcm(&burst1, t0, 0);

    // Leave a 200 ms silence gap (t0 + 100ms .. t0 + 300ms), then write 100 ms of -2000
    let burst2 = vec![-2000i16; 4800 * 2];
    ring.append_pcm(&burst2, t0 + 3 * (clock::SEC / 10), 0);

    let (pcm, rate, ch) = ring
        .extract(t0, t0 + 4 * (clock::SEC / 10))
        .expect("extract");
    assert_eq!(rate, 48_000);
    assert_eq!(ch, 2);
    assert_eq!(pcm.len(), 19_200 * 2);

    // First 100ms = +1000
    assert_eq!(pcm[0], 1000);
    assert_eq!(pcm[4799 * 2], 1000);
    // Middle 200ms gap = 0
    assert_eq!(pcm[5000 * 2], 0);
    assert_eq!(pcm[14_000 * 2], 0);
    // Final 100ms = -2000
    assert_eq!(pcm[14_500 * 2], -2000);
    assert_eq!(pcm[19_199 * 2], -2000);

    // Discontinuity flag fills even small (10ms) gaps
    ring.append_pcm(
        &vec![3000i16; 480 * 2],
        t0 + 4 * (clock::SEC / 10) + clock::SEC / 100,
        BUFFERFLAG_DATA_DISCONTINUITY,
    );
    let (pcm2, _, _) = ring
        .extract(t0 + 4 * (clock::SEC / 10), t0 + 4 * (clock::SEC / 10) + 2 * (clock::SEC / 100))
        .unwrap();
    assert_eq!(pcm2[100 * 2], 0);
    assert_eq!(pcm2[500 * 2], 3000);

    // VoiceTrackRecorder isolation test
    let vt = VoiceTrackRecorder::new(30);
    let alice_pcm = vec![5000i16; 48_000]; // 1s
    let bob_pcm = vec![-7000i16; 48_000]; // 1s
    let silent_pcm = vec![0i16; 48_000]; // 1s silence
    vt.push_speaker_pcm("Bob", &bob_pcm, t0);
    vt.push_speaker_pcm("Alice", &alice_pcm, t0);
    vt.push_speaker_pcm("MutedUser", &silent_pcm, t0);
    vt.push_speaker_pcm("StaleUser", &alice_pcm, t0 - 5 * clock::SEC);

    let seg = VideoSegment {
        pat: [0u8; 188],
        pmt: [0u8; 188],
        parts: Vec::new(),
        start_wall: t0,
        end_wall: t0 + clock::SEC,
    };
    let tracks = vt.extract_active_tracks(&[seg]);
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[0].0, "Voice: Alice");
    assert_eq!(tracks[1].0, "Voice: Bob");
    assert!(tracks[0].1.iter().all(|&s| s == 5000));
    assert!(tracks[1].1.iter().all(|&s| s == -7000));
}

// ---- 6. Real FFmpeg end-to-end tests (same-res & mixed-res + multi-track + timeline + trim + player) ----

#[test]
fn real_ffmpeg_clip_saver_same_res_and_mixed_res_multitrack() {
    let Some(ffmpeg_exe) = Ffmpeg::find(&Config::default()) else {
        panic!("Bundled FFmpeg not found; expected %LOCALAPPDATA%\\LiteClip\\ffmpeg\\ffmpeg.exe");
    };
    let dir = TempDir::new().unwrap();
    let clips_dir = dir.path().join("clips");
    let thumb_dir = dir.path().join("thumbs");
    let preview_dir = dir.path().join("preview");
    fs::create_dir_all(&clips_dir).unwrap();

    let mut cfg = Config::default();
    cfg.fps = 30;
    cfg.clips_folder = clips_dir.clone();
    cfg.hotkeys = vec![ClipKey::new("F8", 30, true)];

    let lib = Library::with_dirs(thumb_dir, preview_dir);

    // ---- Part A: Same-resolution 2-segment DXGI reset + Game + Voice: Alice + Mic ----
    let ts1 = dir.path().join("same1.ts");
    let ts2 = dir.path().join("same2.ts");
    generate_real_ts(&ffmpeg_exe, &ts1, 640, 360, 2.0);
    generate_real_ts(&ffmpeg_exe, &ts2, 640, 360, 2.0);

    let vcap = VideoCapture::new(cfg.clone(), ffmpeg_exe.clone());
    let base_wall = 200 * clock::SEC;
    let end1 = feed_ts_file_into_capture(&vcap, &ts1, base_wall, 30.0);
    vcap.reset_session(true);
    let end2 = feed_ts_file_into_capture(&vcap, &ts2, end1 + clock::SEC / 5, 30.0);

    let snap = vcap
        .snapshot_at(30, end2)
        .expect("real TS 2-segment snapshot");
    assert_eq!(snap.segments.len(), 2);

    // Populate synthetic Game (stereo), Voice: Alice (mono), Mic (mono) spanning the whole clip
    let total_secs = ((snap.end_wall() - snap.start_wall()) as f64 / clock::SEC as f64) + 1.0;
    let game = AudioCapture::new(AudioKind::Game, 30, false);
    game.ring().reconfigure(48_000, 2);
    game.ring().append_pcm(
        &make_sine_pcm(440.0, 48_000, 2, total_secs, 12_000.0),
        snap.start_wall(),
        0,
    );

    let vt = VoiceTrackRecorder::new(30);
    vt.push_speaker_pcm(
        "Alice",
        &make_sine_pcm(660.0, 48_000, 1, total_secs, 14_000.0),
        snap.start_wall(),
    );

    let mic = AudioCapture::new(AudioKind::Mic, 30, false);
    mic.ring().reconfigure(48_000, 1);
    mic.ring().append_pcm(
        &make_sine_pcm(880.0, 48_000, 1, total_secs, 10_000.0),
        snap.start_wall(),
        0,
    );

    let saved_path = ClipSaver::save_with_library(
        &cfg,
        &ffmpeg_exe,
        None, // CPU/copy path works identically on every machine
        &snap,
        Some(&game),
        None,
        Some(&vt),
        Some(&mic),
        true,
        &lib,
    )
    .expect("ClipSaver same-res save");

    assert!(saved_path.is_file());
    let probed = Ffmpeg::probe(&ffmpeg_exe, &saved_path);
    assert!(
        probed.duration >= 3.5,
        "expected >=3.5s from 2x2s segments, got {:.2}s",
        probed.duration
    );
    assert_eq!(probed.width, 640);
    assert_eq!(probed.height, 360);
    assert_eq!(probed.codec, "h264");
    assert_eq!(
        probed.audio,
        vec![
            "All audio".to_string(),
            "Game".to_string(),
            "Voice: Alice".to_string(),
            "Mic".to_string(),
        ]
    );

    // Timeline & stem extraction + Voice: Alice classification
    let clip_id = saved_path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let tl = lib
        .ensure_timeline(&cfg, &ffmpeg_exe, &clip_id)
        .expect("ensure_timeline");
    assert!(tl.strip_path.as_ref().is_some_and(|p| p.is_file()));
    assert_eq!(tl.frames, 20);
    assert_eq!(tl.tracks.len(), 4);
    assert_eq!(tl.tracks[0].kind, "mix");
    assert_eq!(tl.tracks[1].kind, "game");
    assert_eq!(tl.tracks[2].kind, "discord-user");
    assert_eq!(tl.tracks[2].user.as_deref(), Some("Alice"));
    assert_eq!(tl.tracks[3].kind, "mic");
    assert_eq!(tl.tracks[1].wave.len(), 300);
    assert!(tl.tracks[1].stem_path.as_ref().is_some_and(|p| p.is_file()));
    assert!(tl.tracks[2].stem_path.as_ref().is_some_and(|p| p.is_file()));
    assert!(tl.tracks[3].stem_path.as_ref().is_some_and(|p| p.is_file()));

    // Verify custom mix trim (keep new copy) preserves all 4 tracks and trims duration
    lib.set_audio_mix(
        &cfg,
        &clip_id,
        vec![
            TrackMix {
                track: 1,
                muted: false,
                volume: 1.0,
            },
            TrackMix {
                track: 2,
                muted: false,
                volume: 1.5,
            },
            TrackMix {
                track: 3,
                muted: true,
                volume: 1.0,
            },
        ],
    )
    .unwrap();
    let trimmed_id = share::trim(
        &cfg,
        &ffmpeg_exe,
        None,
        &lib,
        &clip_id,
        0.5,
        2.5,
        false,
        &|_| {},
    )
    .expect("share::trim");
    let trimmed_probe = Ffmpeg::probe(&ffmpeg_exe, &clips_dir.join(&trimmed_id));
    assert!(
        (trimmed_probe.duration - 2.0).abs() < 0.4,
        "expected ~2s trimmed clip, got {:.2}s",
        trimmed_probe.duration
    );
    assert_eq!(trimmed_probe.audio.len(), 4);

    // Verify prepare_for_squad produces a valid H.264 streamable file
    let info = lib.info(&cfg, &clip_id).unwrap();
    let (squad_file, is_temp) = share::prepare_for_squad(
        &ffmpeg_exe,
        None,
        &saved_path,
        Some(&info),
        0.0,
        0.0,
        &|_| {},
    )
    .expect("prepare_for_squad");
    let sq_probe = Ffmpeg::probe(&ffmpeg_exe, &squad_file);
    assert_eq!(sq_probe.codec, "h264");
    assert_eq!(sq_probe.audio.len(), 1);
    if is_temp {
        let _ = fs::remove_file(&squad_file);
    }

    // Verify ClipPlayer opens, decodes an RGBA frame, and closes cleanly
    let player = ClipPlayer::new();
    let tracks: Vec<TrackMixState> = tl
        .tracks
        .iter()
        .filter(|t| t.kind != "mix")
        .map(|t| TrackMixState {
            track_index: t.index,
            stem_path: t.stem_path.clone(),
            muted: false,
            volume: 1.0,
        })
        .collect();
    player
        .open(
            ffmpeg_exe.clone(),
            PlayerSource::LocalFile(saved_path.clone()),
            tracks,
        )
        .expect("player open");
    assert!(player.duration_secs() >= 3.5);
    let mut got_frame = false;
    for _ in 0..40 {
        if let Some(frame) = player.latest_frame() {
            assert_eq!(frame.width, 640);
            assert_eq!(frame.height, 360);
            assert_eq!(frame.rgba.len(), 640 * 360 * 4);
            got_frame = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(got_frame, "ClipPlayer should decode initial preview frame");
    player.set_track_mix(2, true, 0.5);
    player.close();
    assert!(player.latest_frame().is_none());

    // ---- Part B: Mixed-resolution 2-segment DXGI reset (640x360 -> 480x270) ----
    let ts_a = dir.path().join("mixed1.ts");
    let ts_b = dir.path().join("mixed2.ts");
    generate_real_ts(&ffmpeg_exe, &ts_a, 640, 360, 2.0);
    generate_real_ts(&ffmpeg_exe, &ts_b, 480, 270, 2.0);

    let vcap2 = VideoCapture::new(cfg.clone(), ffmpeg_exe.clone());
    let e1 = feed_ts_file_into_capture(&vcap2, &ts_a, base_wall, 30.0);
    vcap2.reset_session(true);
    let e2 = feed_ts_file_into_capture(&vcap2, &ts_b, e1 + clock::SEC / 5, 30.0);
    let snap2 = vcap2.snapshot_at(30, e2).expect("mixed-res snapshot");
    assert_eq!(snap2.segments.len(), 2);

    let mixed_path = ClipSaver::save_with_library(
        &cfg,
        &ffmpeg_exe,
        None,
        &snap2,
        Some(&game),
        None,
        None,
        None,
        true,
        &lib,
    )
    .expect("ClipSaver mixed-res save");
    let mixed_probe = Ffmpeg::probe(&ffmpeg_exe, &mixed_path);
    assert!(
        mixed_probe.duration >= 3.5,
        "expected >=3.5s mixed-res clip, got {:.2}s",
        mixed_probe.duration
    );
    assert_eq!(mixed_probe.width, 480);
    assert_eq!(mixed_probe.height, 270);
}

// ---- 7. Library compatibility, rename validation, favorites & cap enforcement ----

#[test]
fn library_reads_real_library_json_and_enforces_rules() {
    // 1. Read-only parse test on Filip's real library.json (NEVER modifies it!)
    let real_lib = PathBuf::from(r"C:\Users\filip\Videos\LiteClip\.liteclip\library.json");
    if real_lib.is_file() {
        let raw = fs::read_to_string(&real_lib).expect("read real library.json");
        let parsed: HashMap<String, ClipInfo> =
            serde_json::from_str(&raw).expect("100% backward-compatible ClipInfo parse");
        assert!(!parsed.is_empty(), "real library.json should contain clips");
        assert!(parsed.values().any(|c| c.size > 0 && c.mtime > 600_000_000_000_000_000));
    }

    // 2. Track kind & editable indices tests
    assert_eq!(track_kind("Voice: Alice", 2, 4, false), "discord-user");
    assert_eq!(track_kind("Discord: Bob", 2, 4, false), "discord-user");
    assert_eq!(track_kind("All audio", 0, 4, false), "mix");
    let (ed, mix) = editable_track_indices(&["mix", "game", "discord-user", "mic"]);
    assert_eq!(mix, Some(0));
    assert_eq!(ed, vec![1, 2, 3]);

    // 3. Isolated TempDir library behavior tests
    let dir = TempDir::new().unwrap();
    let clips_dir = dir.path().join("clips");
    fs::create_dir_all(&clips_dir).unwrap();
    let mut cfg = Config::default();
    cfg.clips_folder = clips_dir.clone();

    let lib = Library::with_dirs(dir.path().join("thumbs"), dir.path().join("preview"));

    // Create 4 synthetic MP4 files (1000 bytes each)
    let make_clip = |name: &str, source: &str, created: i64, fav: bool| {
        let p = clips_dir.join(name);
        fs::write(&p, vec![0x42u8; 1000]).unwrap();
        lib.added(&cfg, &p, source, None, created, fav);
    };
    make_clip("Clip 2026-01-01 00-00-01 720p.mp4", "recorded", 1000, false); // oldest deletable
    make_clip("Clip 2026-01-01 00-00-02 720p.mp4", "recorded", 2000, true);  // favorite: protected!
    make_clip("cool import.mp4", "imported", 500, false);                    // imported: protected!
    make_clip("Clip 2026-01-01 00-00-03 720p.mp4", "recorded", 3000, false); // newest deletable

    assert_eq!(lib.auto_deletable_bytes(&cfg), 2000);

    // Rename validation
    let id = "Clip 2026-01-01 00-00-03 720p.mp4";
    assert!(lib.rename(&cfg, id, "CON").is_err());
    assert!(lib.rename(&cfg, id, "com1").is_err());
    assert!(lib.rename(&cfg, id, "foo:bar").is_err());
    assert!(lib.rename(&cfg, id, ".hidden").is_err());
    assert!(lib.rename(&cfg, id, "   ").is_err());

    let renamed = lib.rename(&cfg, id, "Epic Clutch").unwrap();
    assert_eq!(renamed.id, "Epic Clutch.mp4");
    assert_eq!(renamed.title, "Epic Clutch");
    assert!(clips_dir.join("Epic Clutch.mp4").is_file());
    assert!(!clips_dir.join(id).exists());

    // Favorite toggle
    let fav_entry = lib.set_favorite(&cfg, "Epic Clutch.mp4", true).unwrap();
    assert!(fav_entry.favorite);
    lib.set_favorite(&cfg, "Epic Clutch.mp4", false).unwrap();

    // Cap enforcement with 1200-byte limit: must delete oldest recorded non-fav (00-00-01),
    // keep newest recorded (Epic Clutch, 1000 bytes <= 1200), AND never delete favorite or imported!
    lib.enforce_cap_bytes(&cfg, 1200, None);
    assert!(!clips_dir.join("Clip 2026-01-01 00-00-01 720p.mp4").exists());
    assert!(clips_dir.join("Clip 2026-01-01 00-00-02 720p.mp4").exists());
    assert!(clips_dir.join("cool import.mp4").exists());
    assert!(clips_dir.join("Epic Clutch.mp4").exists());
}

// ---- 8. Medal JSONB decoder & is_named tests ----

fn encode_jsonb_elem(ty: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let len = payload.len();
    if len <= 11 {
        out.push(((len as u8) << 4) | (ty & 0x0F));
    } else if len <= 0xFF {
        out.push((12u8 << 4) | (ty & 0x0F));
        out.push(len as u8);
    } else {
        out.push((13u8 << 4) | (ty & 0x0F));
        out.extend_from_slice(&(len as u16).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

#[test]
fn medal_jsonb_decoder_and_is_named() {
    // Build a realistic SQLite JSONB object:
    // {"title":"Clutch\nPlay","isFavorited":true,"clipDuration":15.5,"width":1920,"tags":["fps",null,false]}
    let mut inner = Vec::new();
    inner.extend(encode_jsonb_elem(7, b"title"));
    inner.extend(encode_jsonb_elem(8, br#"Clutch\nPlay"#));
    inner.extend(encode_jsonb_elem(7, b"isFavorited"));
    inner.extend(encode_jsonb_elem(1, b""));
    inner.extend(encode_jsonb_elem(7, b"clipDuration"));
    inner.extend(encode_jsonb_elem(5, b"15.5"));
    inner.extend(encode_jsonb_elem(7, b"width"));
    inner.extend(encode_jsonb_elem(3, b"1920"));
    inner.extend(encode_jsonb_elem(7, b"tags"));
    let mut arr = Vec::new();
    arr.extend(encode_jsonb_elem(7, b"fps"));
    arr.extend(encode_jsonb_elem(0, b""));
    arr.extend(encode_jsonb_elem(2, b""));
    inner.extend(encode_jsonb_elem(11, &arr));

    let blob = encode_jsonb_elem(12, &inner);
    let val = decode_jsonb(&blob).expect("decode jsonb");
    assert_eq!(
        val,
        json!({
            "title": "Clutch\nPlay",
            "isFavorited": true,
            "clipDuration": 15.5,
            "width": 1920,
            "tags": ["fps", null, false]
        })
    );

    // is_named checks
    assert!(is_named(Some("Untitled Clip"), true)); // favorite always named
    assert!(!is_named(None, false));
    assert!(!is_named(Some(""), false));
    assert!(!is_named(Some("Untitled Clip"), false));
    assert!(!is_named(Some("Minecraft 2025-10-01 12:30:05"), false));
    assert!(!is_named(Some("Valorant 10/1/2025 1:05 PM"), false));
    assert!(!is_named(Some("🎯Headshot x2 - Mirage"), false));
    assert!(!is_named(Some("👊3K - Mirage"), false));
    assert!(is_named(Some("☝️One Tap  crazy"), false));
    assert!(is_named(Some("crazy 6 block clutch"), false));
}

#[test]
fn extracts_ffmpeg_binary_from_nested_zip_archive() {
    use std::io::Write;
    let tmp = TempDir::new().unwrap();
    let zip_path = tmp.path().join("ffmpeg.zip");
    let dest_exe = tmp
        .path()
        .join("out")
        .join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });

    {
        let file = std::fs::File::create(&zip_path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        writer.start_file("ffmpeg-8.1.1/README.txt", opts).unwrap();
        writer.write_all(b"readme").unwrap();
        let bin_name = if cfg!(windows) {
            "ffmpeg-8.1.1/bin/ffmpeg.exe"
        } else {
            "ffmpeg-8.1.1/bin/ffmpeg"
        };
        writer.start_file(bin_name, opts).unwrap();
        writer.write_all(b"MZ-fake-ffmpeg-binary-payload").unwrap();
        writer.finish().unwrap();
    }

    crate::ffmpeg::extract_ffmpeg_from_zip(&zip_path, &dest_exe).unwrap();
    assert_eq!(
        std::fs::read(&dest_exe).unwrap(),
        b"MZ-fake-ffmpeg-binary-payload"
    );
}

#[test]
fn clip_player_opens_local_mp4_decodes_frames_and_seeks() {
    let Some(ffmpeg_exe) = Ffmpeg::find(&Config::default()) else {
        return;
    };
    let tmp = TempDir::new().unwrap();
    let mp4 = tmp.path().join("sample.mp4");

    let status = std::process::Command::new(&ffmpeg_exe)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=640x360:rate=30:duration=2.0",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2.0",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            mp4.to_str().unwrap(),
        ])
        .status()
        .expect("spawn ffmpeg for sample mp4");
    assert!(status.success(), "ffmpeg failed generating sample.mp4");

    let player = crate::ClipPlayer::new();
    player
        .open(
            ffmpeg_exe,
            crate::PlayerSource::LocalFile(mp4),
            Vec::new(),
        )
        .expect("ClipPlayer::open");
    assert!(
        player.duration_secs() >= 1.5,
        "expected duration >= 1.5s, got {}",
        player.duration_secs()
    );

    // Wait for frame 0 to decode (even before play() is called)
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    let mut first_frame = None;
    while std::time::Instant::now() < deadline {
        if let Some(f) = player.latest_frame() {
            first_frame = Some(f);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let f0 = first_frame.expect("expected first decoded video frame");
    assert_eq!((f0.width, f0.height), (640, 360));
    assert_eq!(f0.rgba.len(), 640 * 360 * 4);
    assert!(
        f0.rgba.iter().any(|&b| b != 0),
        "decoded frame pixels should not be all zero"
    );

    // Play and confirm playback position advances
    player.set_master_volume(0.0);
    player.play();
    std::thread::sleep(std::time::Duration::from_millis(350));
    assert!(
        player.position_secs() > 0.08,
        "expected playback position to advance, got {}",
        player.position_secs()
    );

    // Seek to 1.0s and confirm position & frame PTS move forward
    player.seek(1.0);
    let seek_deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    let mut seek_pts = 0.0;
    while std::time::Instant::now() < seek_deadline {
        if let Some(f) = player.latest_frame()
            && f.pts_sec >= 0.9
        {
            seek_pts = f.pts_sec;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        seek_pts >= 0.9,
        "expected decoded frame after seek(1.0), got pts {seek_pts}"
    );
    player.close();
}

#[test]
fn trim_replace_refreshes_duration_and_thumb_synchronously() {
    let Some(ffmpeg_exe) = Ffmpeg::find(&Config::default()) else {
        return;
    };
    let tmp = TempDir::new().unwrap();
    let clips_dir = tmp.path().join("clips");
    let thumb_dir = tmp.path().join("thumbs");
    let preview_dir = tmp.path().join("preview");
    fs::create_dir_all(&clips_dir).unwrap();

    let mut cfg = Config::default();
    cfg.clips_folder = clips_dir.clone();

    let clip_path = clips_dir.join("auto-trim-test.mp4");
    let status = std::process::Command::new(&ffmpeg_exe)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=640x360:rate=30:duration=4.0",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=4.0",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            clip_path.to_str().unwrap(),
        ])
        .status()
        .expect("ffmpeg sample clip");
    assert!(status.success());

    let lib = Library::with_dirs(thumb_dir, preview_dir);
    lib.set_ffmpeg(Some(ffmpeg_exe.clone()));
    lib.added(&cfg, &clip_path, "recorded", None, 0, false);

    let replaced_id = share::trim(
        &cfg,
        &ffmpeg_exe,
        None,
        &lib,
        "auto-trim-test.mp4",
        1.0,
        2.5,
        true,
        &|_| {},
    )
    .expect("trim replace");
    assert_eq!(replaced_id, "auto-trim-test.mp4");

    let entry = lib.get(&cfg, &replaced_id).expect("library get after trim");
    assert!(
        (entry.duration - 1.5).abs() < 0.35,
        "expected ~1.5s trimmed duration immediately after replace, got {:.2}s",
        entry.duration
    );
    assert_eq!((entry.width, entry.height), (640, 360));
    assert!(
        entry.thumb_path.as_ref().is_some_and(|p| p.is_file()),
        "expected fresh thumbnail immediately after trim replace"
    );
}
