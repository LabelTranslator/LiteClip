use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use opus2::{Channels, Decoder};
use parking_lot::Mutex;

const SFX_SAMPLE_RATE: f32 = 48_000.0;

static SFX_CALL_RING_IN: &[u8] = include_bytes!("../assets/sfx/call_ring_in.lcsfx");
static SFX_CALL_RING_OUT: &[u8] = include_bytes!("../assets/sfx/call_ring_out.lcsfx");
static SFX_VOICE_JOIN: &[u8] = include_bytes!("../assets/sfx/voice_join.lcsfx");
static SFX_VOICE_LEAVE: &[u8] = include_bytes!("../assets/sfx/voice_leave.lcsfx");
static SFX_PEER_JOIN: &[u8] = include_bytes!("../assets/sfx/peer_join.lcsfx");
static SFX_PEER_LEAVE: &[u8] = include_bytes!("../assets/sfx/peer_leave.lcsfx");
static SFX_MIC_MUTE: &[u8] = include_bytes!("../assets/sfx/mic_mute.lcsfx");
static SFX_MIC_UNMUTE: &[u8] = include_bytes!("../assets/sfx/mic_unmute.lcsfx");
static SFX_DEAFEN_ON: &[u8] = include_bytes!("../assets/sfx/deafen_on.lcsfx");
static SFX_DEAFEN_OFF: &[u8] = include_bytes!("../assets/sfx/deafen_off.lcsfx");
static SFX_MESSAGE_IN: &[u8] = include_bytes!("../assets/sfx/message_in.lcsfx");
static SFX_CLIP_SAVED: &[u8] = include_bytes!("../assets/sfx/clip_saved.lcsfx");

/// Studio UI & voice sound effects generated via ElevenLabs SFX v3 and embedded as compact 48 kHz Opus frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SfxKind {
    VoiceJoin,
    VoiceLeave,
    PeerJoin,
    PeerLeave,
    MicMute,
    MicUnmute,
    DeafenOn,
    DeafenOff,
    MessageIn,
    ClipSaved,
}

#[derive(Debug, Clone, Copy)]
enum AssetSlot {
    CallRingIn,
    CallRingOut,
    VoiceJoin,
    VoiceLeave,
    PeerJoin,
    PeerLeave,
    MicMute,
    MicUnmute,
    DeafenOn,
    DeafenOff,
    MessageIn,
    ClipSaved,
}

impl From<SfxKind> for AssetSlot {
    fn from(k: SfxKind) -> Self {
        match k {
            SfxKind::VoiceJoin => Self::VoiceJoin,
            SfxKind::VoiceLeave => Self::VoiceLeave,
            SfxKind::PeerJoin => Self::PeerJoin,
            SfxKind::PeerLeave => Self::PeerLeave,
            SfxKind::MicMute => Self::MicMute,
            SfxKind::MicUnmute => Self::MicUnmute,
            SfxKind::DeafenOn => Self::DeafenOn,
            SfxKind::DeafenOff => Self::DeafenOff,
            SfxKind::MessageIn => Self::MessageIn,
            SfxKind::ClipSaved => Self::ClipSaved,
        }
    }
}

fn cached_pcm(slot: AssetSlot) -> Arc<[f32]> {
    macro_rules! slot_cache {
        ($bytes:expr) => {{
            static CACHE: OnceLock<Arc<[f32]>> = OnceLock::new();
            Arc::clone(CACHE.get_or_init(|| decode_lcsfx($bytes).into()))
        }};
    }
    match slot {
        AssetSlot::CallRingIn => slot_cache!(SFX_CALL_RING_IN),
        AssetSlot::CallRingOut => slot_cache!(SFX_CALL_RING_OUT),
        AssetSlot::VoiceJoin => slot_cache!(SFX_VOICE_JOIN),
        AssetSlot::VoiceLeave => slot_cache!(SFX_VOICE_LEAVE),
        AssetSlot::PeerJoin => slot_cache!(SFX_PEER_JOIN),
        AssetSlot::PeerLeave => slot_cache!(SFX_PEER_LEAVE),
        AssetSlot::MicMute => slot_cache!(SFX_MIC_MUTE),
        AssetSlot::MicUnmute => slot_cache!(SFX_MIC_UNMUTE),
        AssetSlot::DeafenOn => slot_cache!(SFX_DEAFEN_ON),
        AssetSlot::DeafenOff => slot_cache!(SFX_DEAFEN_OFF),
        AssetSlot::MessageIn => slot_cache!(SFX_MESSAGE_IN),
        AssetSlot::ClipSaved => slot_cache!(SFX_CLIP_SAVED),
    }
}

fn decode_lcsfx(bytes: &[u8]) -> Vec<f32> {
    if bytes.len() < 4 {
        return Vec::new();
    }
    let expected_samples = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let Ok(mut dec) = Decoder::new(48_000, Channels::Mono) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(expected_samples + 960);
    let mut frame = [0.0f32; 960];
    let mut pos = 4usize;
    while pos + 2 <= bytes.len() {
        let len = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        pos += 2;
        if pos + len > bytes.len() {
            break;
        }
        if let Ok(n) = dec.decode_float(&bytes[pos..pos + len], &mut frame, false) {
            out.extend_from_slice(&frame[..n]);
        }
        pos += len;
    }
    // Trim Opus ~312-sample encoder pre-skip and cap to original length with clean 4ms edge fades.
    let preskip = 312usize.min(out.len());
    out.drain(..preskip);
    if expected_samples > 0 && out.len() > expected_samples {
        out.truncate(expected_samples);
    }
    let fade = 192usize.min(out.len() / 2);
    for i in 0..fade {
        let g = i as f32 / fade as f32;
        out[i] *= g;
        let tail = out.len() - 1 - i;
        out[tail] *= g;
    }
    out
}

/// Native OS sound effects & ringtone engine backed by custom ElevenLabs SFX assets.
/// Opens a `cpal` output stream ONLY while actively playing, so it uses zero RAM/CPU when idle
/// and works reliably even when LiteClip is minimized to the system tray.
#[derive(Clone, Default)]
pub struct CallTonePlayer {
    ring_gen: Arc<AtomicU64>,
    ring_stop: Arc<Mutex<Option<Arc<AtomicBool>>>>,
}

impl CallTonePlayer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start the custom ElevenLabs incoming call ringtone loop (auto-stops after 28s or on `stop_ring`).
    pub fn start_incoming(&self, output_device: Option<String>) {
        self.start_loop(
            output_device,
            AssetSlot::CallRingIn,
            1.45,
            0.82,
            Duration::from_secs(28),
        );
    }

    /// Start the soft outgoing call ringback pulse while waiting for a friend to pick up (auto-stops after 35s).
    pub fn start_outgoing(&self, output_device: Option<String>) {
        self.start_loop(
            output_device,
            AssetSlot::CallRingOut,
            1.75,
            0.62,
            Duration::from_secs(35),
        );
    }

    /// Immediately stop any active incoming or outgoing ringtone.
    pub fn stop_ring(&self) {
        self.ring_gen.fetch_add(1, Ordering::SeqCst);
        if let Some(flag) = self.ring_stop.lock().take() {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// Play any custom one-shot LiteClip UI / voice sound effect.
    pub fn play(&self, kind: SfxKind, output_device: Option<String>) {
        let gain = match kind {
            SfxKind::MicMute | SfxKind::MicUnmute | SfxKind::DeafenOn | SfxKind::DeafenOff => 0.72,
            SfxKind::MessageIn => 0.68,
            SfxKind::ClipSaved => 0.78,
            SfxKind::VoiceJoin | SfxKind::VoiceLeave | SfxKind::PeerJoin | SfxKind::PeerLeave => 0.78,
        };
        let slot: AssetSlot = kind.into();
        let _ = thread::Builder::new()
            .name("liteclip-sfx".into())
            .spawn(move || {
                let pcm = cached_pcm(slot);
                if pcm.is_empty() {
                    return;
                }
                let dur_ms = ((pcm.len() as f32 / SFX_SAMPLE_RATE) * 1000.0) as u64 + 120;
                let stop = AtomicBool::new(false);
                let dummy_gen = AtomicU64::new(0);
                play_buffer_blocking(
                    output_device.as_deref(),
                    pcm,
                    None,
                    gain,
                    &stop,
                    &dummy_gen,
                    0,
                    Duration::from_millis(dur_ms),
                );
            });
    }

    /// Convenience helper for voice join chime.
    pub fn play_join(&self, output_device: Option<String>) {
        self.play(SfxKind::VoiceJoin, output_device);
    }

    /// Convenience helper for voice leave chime.
    pub fn play_leave(&self, output_device: Option<String>) {
        self.play(SfxKind::VoiceLeave, output_device);
    }

    fn start_loop(
        &self,
        output_device: Option<String>,
        slot: AssetSlot,
        pause_secs: f32,
        gain: f32,
        max_duration: Duration,
    ) {
        self.stop_ring();
        let generation = self.ring_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let stop = Arc::new(AtomicBool::new(false));
        *self.ring_stop.lock() = Some(Arc::clone(&stop));
        let gen_ref = Arc::clone(&self.ring_gen);

        let _ = thread::Builder::new()
            .name("liteclip-ringtone".into())
            .spawn(move || {
                let pcm = cached_pcm(slot);
                if pcm.is_empty() {
                    return;
                }
                let cycle_samples = pcm.len() + (pause_secs * SFX_SAMPLE_RATE) as usize;
                play_buffer_blocking(
                    output_device.as_deref(),
                    pcm,
                    Some(cycle_samples),
                    gain,
                    &stop,
                    &gen_ref,
                    generation,
                    max_duration,
                );
            });
    }
}

fn sample_linear(pcm: &[f32], pos: f64) -> f32 {
    if pos < 0.0 || pcm.is_empty() {
        return 0.0;
    }
    let idx = pos as usize;
    if idx >= pcm.len() {
        return 0.0;
    }
    let frac = (pos - idx as f64) as f32;
    let a = pcm[idx];
    let b = pcm.get(idx + 1).copied().unwrap_or(0.0);
    a + (b - a) * frac
}

fn select_output(host: &cpal::Host, name: Option<&str>) -> Option<cpal::Device> {
    if let Some(target) = name.filter(|s| !s.trim().is_empty())
        && let Ok(mut devs) = host.output_devices()
        && let Some(dev) = devs.find(|d| d.name().ok().as_deref() == Some(target))
    {
        return Some(dev);
    }
    host.default_output_device()
}

#[allow(clippy::too_many_arguments)]
fn play_buffer_blocking(
    device_name: Option<&str>,
    pcm: Arc<[f32]>,
    loop_cycle_samples: Option<usize>,
    gain: f32,
    stop: &AtomicBool,
    gen_ref: &AtomicU64,
    expected_gen: u64,
    max_duration: Duration,
) {
    let host = cpal::default_host();
    let Some(device) = select_output(&host, device_name) else {
        return;
    };
    let Ok(supported) = device.default_output_config() else {
        return;
    };
    let fmt = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let channels = (config.channels as usize).max(1);
    let dev_sr = config.sample_rate.0.max(1) as f64;
    let step = SFX_SAMPLE_RATE as f64 / dev_sr;
    let frame_idx = Arc::new(AtomicU64::new(0));
    let idx_cb = Arc::clone(&frame_idx);
    let pcm_cb = Arc::clone(&pcm);
    let err_fn = |_| {};

    let render_next = move |n: u64| -> f32 {
        let src_pos = n as f64 * step;
        let mapped = match loop_cycle_samples {
            Some(cyc) if cyc > 0 => src_pos % (cyc as f64),
            _ => src_pos,
        };
        (sample_linear(&pcm_cb, mapped) * gain).clamp(-0.98, 0.98)
    };

    let stream = match fmt {
        cpal::SampleFormat::F32 => device.build_output_stream(
            &config,
            move |data: &mut [f32], _| {
                let mut n = idx_cb.load(Ordering::Relaxed);
                for frame in data.chunks_exact_mut(channels) {
                    let s = render_next(n);
                    frame.fill(s);
                    n += 1;
                }
                idx_cb.store(n, Ordering::Relaxed);
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_output_stream(
            &config,
            move |data: &mut [i16], _| {
                let mut n = idx_cb.load(Ordering::Relaxed);
                for frame in data.chunks_exact_mut(channels) {
                    let s = (render_next(n) * 32767.0).clamp(-32768.0, 32767.0) as i16;
                    frame.fill(s);
                    n += 1;
                }
                idx_cb.store(n, Ordering::Relaxed);
            },
            err_fn,
            None,
        ),
        _ => return,
    };

    let Ok(stream) = stream else {
        return;
    };
    if stream.play().is_err() {
        return;
    }

    let started = Instant::now();
    while started.elapsed() < max_duration
        && !stop.load(Ordering::Relaxed)
        && gen_ref.load(Ordering::Relaxed) == expected_gen
    {
        thread::sleep(Duration::from_millis(25));
    }
    drop(stream);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_embedded_elevenlabs_sfx_decode_cleanly() {
        let slots = [
            AssetSlot::CallRingIn,
            AssetSlot::CallRingOut,
            AssetSlot::VoiceJoin,
            AssetSlot::VoiceLeave,
            AssetSlot::PeerJoin,
            AssetSlot::PeerLeave,
            AssetSlot::MicMute,
            AssetSlot::MicUnmute,
            AssetSlot::DeafenOn,
            AssetSlot::DeafenOff,
            AssetSlot::MessageIn,
            AssetSlot::ClipSaved,
        ];
        for slot in slots {
            let pcm = cached_pcm(slot);
            assert!(pcm.len() >= 2000, "{slot:?} decoded too short: {}", pcm.len());
            assert!(
                pcm.iter().all(|s| s.is_finite()),
                "{slot:?} has non-finite samples"
            );
            let peak = pcm.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
            assert!(peak > 0.05 && peak <= 1.0, "{slot:?} unexpected peak {peak}");
        }
    }
}
