use std::f32::consts::TAU;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use parking_lot::Mutex;

/// Lightweight native OS sound synthesizer for call ringtones and voice connect/disconnect chimes.
/// Opens a `cpal` output stream ONLY while actively playing, so it uses zero RAM/CPU when idle
/// and works reliably even when the LiteClip window is closed to the system tray.
#[derive(Clone, Default)]
pub struct CallTonePlayer {
    ring_gen: Arc<AtomicU64>,
    ring_stop: Arc<Mutex<Option<Arc<AtomicBool>>>>,
}

impl CallTonePlayer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start a melodic incoming call ringtone (auto-stops after 28s or when `stop_ring` is called).
    pub fn start_incoming(&self, output_device: Option<String>) {
        self.start_loop(output_device, ToneKind::IncomingRing, Duration::from_secs(28));
    }

    /// Start a soft outgoing ringback tone while waiting for a friend to pick up (auto-stops after 35s).
    pub fn start_outgoing(&self, output_device: Option<String>) {
        self.start_loop(output_device, ToneKind::OutgoingRing, Duration::from_secs(35));
    }

    /// Immediately stop any active incoming or outgoing ringtone.
    pub fn stop_ring(&self) {
        self.ring_gen.fetch_add(1, Ordering::SeqCst);
        if let Some(flag) = self.ring_stop.lock().take() {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// Play a crisp one-shot voice connect chime.
    pub fn play_join(&self, output_device: Option<String>) {
        play_oneshot(output_device, ToneKind::VoiceJoin);
    }

    /// Play a crisp one-shot voice disconnect chime.
    pub fn play_leave(&self, output_device: Option<String>) {
        play_oneshot(output_device, ToneKind::VoiceLeave);
    }

    fn start_loop(&self, output_device: Option<String>, kind: ToneKind, max_duration: Duration) {
        self.stop_ring();
        let generation = self.ring_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let stop = Arc::new(AtomicBool::new(false));
        *self.ring_stop.lock() = Some(Arc::clone(&stop));
        let gen_ref = Arc::clone(&self.ring_gen);

        let _ = thread::Builder::new()
            .name("liteclip-ringtone".into())
            .spawn(move || {
                let started = Instant::now();
                play_tone_blocking(
                    output_device.as_deref(),
                    kind,
                    &stop,
                    &gen_ref,
                    generation,
                    max_duration,
                    started,
                );
            });
    }
}

#[derive(Debug, Clone, Copy)]
enum ToneKind {
    IncomingRing,
    OutgoingRing,
    VoiceJoin,
    VoiceLeave,
}

fn play_oneshot(output_device: Option<String>, kind: ToneKind) {
    let _ = thread::Builder::new()
        .name("liteclip-chime".into())
        .spawn(move || {
            let stop = AtomicBool::new(false);
            let dummy_gen = AtomicU64::new(0);
            play_tone_blocking(
                output_device.as_deref(),
                kind,
                &stop,
                &dummy_gen,
                0,
                Duration::from_millis(320),
                Instant::now(),
            );
        });
}

fn synth_sample(kind: ToneKind, t_sec: f32) -> f32 {
    match kind {
        // Warm Discord-inspired melodic incoming ring repeating every 3.4s
        ToneKind::IncomingRing => {
            let cyc = t_sec % 3.4;
            let notes: &[(f32, f32, f32)] = &[
                (0.00, 0.22, 659.25), // E5
                (0.14, 0.24, 830.61), // G#5
                (0.28, 0.26, 987.77), // B5
                (0.46, 0.42, 1318.51), // E6
                (1.10, 0.22, 659.25), // E5
                (1.24, 0.24, 830.61), // G#5
                (1.38, 0.26, 987.77), // B5
                (1.56, 0.44, 1318.51), // E6
            ];
            let mut sum = 0.0f32;
            for &(start, dur, freq) in notes {
                if cyc >= start && cyc < start + dur {
                    let u = (cyc - start) / dur;
                    let env = (u * 14.0).min(1.0) * (1.0 - u).powf(1.6);
                    let tone = (TAU * freq * (cyc - start)).sin()
                        + 0.22 * (TAU * freq * 2.0 * (cyc - start)).sin();
                    sum += tone * env * 0.14;
                }
            }
            sum
        }
        // Subtle warm outgoing dial ringback repeating every 3.2s
        ToneKind::OutgoingRing => {
            let cyc = t_sec % 3.2;
            if cyc >= 0.95 {
                return 0.0;
            }
            let env = (cyc * 18.0).min(1.0) * ((0.95 - cyc) * 10.0).min(1.0);
            let s = 0.55 * (TAU * 440.0 * cyc).sin() + 0.45 * (TAU * 480.0 * cyc).sin();
            s * env * 0.075
        }
        // Crisp 2-note rising chime (connected)
        ToneKind::VoiceJoin => {
            let mut sum = 0.0f32;
            for &(start, dur, freq) in &[(0.0, 0.11, 523.25), (0.08, 0.16, 783.99)] {
                if t_sec >= start && t_sec < start + dur {
                    let u = (t_sec - start) / dur;
                    let env = (u * 20.0).min(1.0) * (1.0 - u).powf(1.4);
                    sum += (TAU * freq * (t_sec - start)).sin() * env * 0.13;
                }
            }
            sum
        }
        // Crisp 2-note falling chime (disconnected)
        ToneKind::VoiceLeave => {
            let mut sum = 0.0f32;
            for &(start, dur, freq) in &[(0.0, 0.10, 587.33), (0.07, 0.15, 392.00)] {
                if t_sec >= start && t_sec < start + dur {
                    let u = (t_sec - start) / dur;
                    let env = (u * 20.0).min(1.0) * (1.0 - u).powf(1.4);
                    sum += (TAU * freq * (t_sec - start)).sin() * env * 0.12;
                }
            }
            sum
        }
    }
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

fn play_tone_blocking(
    device_name: Option<&str>,
    kind: ToneKind,
    stop: &AtomicBool,
    gen_ref: &AtomicU64,
    expected_gen: u64,
    max_duration: Duration,
    started: Instant,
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
    let sr = config.sample_rate.0.max(1) as f32;
    let sample_idx = Arc::new(AtomicU64::new(0));
    let idx_cb = Arc::clone(&sample_idx);
    let err_fn = |_| {};

    let stream = match fmt {
        cpal::SampleFormat::F32 => device.build_output_stream(
            &config,
            move |data: &mut [f32], _| {
                let mut n = idx_cb.load(Ordering::Relaxed);
                for frame in data.chunks_exact_mut(channels) {
                    let s = synth_sample(kind, n as f32 / sr);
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
                    let s = (synth_sample(kind, n as f32 / sr) * 32767.0).clamp(-32768.0, 32767.0) as i16;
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

    while started.elapsed() < max_duration
        && !stop.load(Ordering::Relaxed)
        && gen_ref.load(Ordering::Relaxed) == expected_gen
    {
        thread::sleep(Duration::from_millis(30));
    }
    drop(stream);
}
