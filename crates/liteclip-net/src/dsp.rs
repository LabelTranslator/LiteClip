use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use nnnoiseless::DenoiseState;
use opus2::{Application, Bandwidth, Bitrate, Channels, Decoder, Encoder};

/// Voice pipeline sample rate (48 kHz, native for both RNNoise and Opus).
pub const VOICE_SAMPLE_RATE: u32 = 48_000;

/// Opus 20ms mono frame length at 48 kHz.
pub const OPUS_FRAME_SAMPLES: usize = 960;
/// 10 ms at 48 kHz mono (WebRTC AEC3 & RNNoise frame length).
pub const AEC_FRAME_SAMPLES: usize = 480;

/// RNNoise 10ms mono frame length at 48 kHz.
pub const RNNOISE_FRAME_SAMPLES: usize = 480;

/// Default VoIP Opus bitrate (64 kbps mono Fullband = Discord-grade 20 kHz speech clarity).
pub const DEFAULT_OPUS_BITRATE: i32 = 64_000;

/// Default VAD hangover in 20ms frames (18 frames = 360ms so word endings never clip).
pub const DEFAULT_VAD_HANGOVER_FRAMES: u32 = 18;

const _: () = assert!(RNNOISE_FRAME_SAMPLES == DenoiseState::FRAME_SIZE);
const _: () = assert!(OPUS_FRAME_SAMPLES == RNNOISE_FRAME_SAMPLES * 2);

/// Compute normalized RMS in `[0.0, 1.0]` and dBFS (clamped to `-120.0` for silence).
pub fn compute_rms_and_db(samples: &[i16]) -> (f32, f32) {
    if samples.is_empty() {
        return (0.0, -120.0);
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let f = s as f64 / 32768.0;
            f * f
        })
        .sum();
    let rms = (sum_sq / samples.len() as f64).sqrt().clamp(0.0, 1.0) as f32;
    let db = if rms > 1e-6 {
        20.0 * rms.log10()
    } else {
        -120.0
    };
    (rms, db)
}

/// 1st-order 80 Hz high-pass filter removing DC offset and low-frequency desk/fan rumble.
#[derive(Debug, Clone)]
pub struct HighPassFilter {
    coeff: f32,
    prev_x: f32,
    prev_y: f32,
}

impl Default for HighPassFilter {
    fn default() -> Self {
        Self::new(80.0, VOICE_SAMPLE_RATE as f32)
    }
}

impl HighPassFilter {
    pub fn new(cutoff_hz: f32, sample_rate: f32) -> Self {
        let rc = (-2.0 * std::f32::consts::PI * cutoff_hz / sample_rate.max(1.0)).exp();
        Self {
            coeff: rc.clamp(0.8, 0.999),
            prev_x: 0.0,
            prev_y: 0.0,
        }
    }

    pub fn process_in_place(&mut self, frame: &mut [i16]) {
        for s in frame.iter_mut() {
            let x = *s as f32;
            let y = x - self.prev_x + self.coeff * self.prev_y;
            self.prev_x = x;
            self.prev_y = if y.is_finite() { y } else { 0.0 };
            *s = self
                .prev_y
                .round()
                .clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        }
    }
}

/// Transparent soft-knee limiter mapping normalized audio into `[-1.0, 1.0]` without harsh clipping.
#[inline]
pub fn soft_limit(x: f32) -> f32 {
    const KNEE: f32 = 0.85;
    let ax = x.abs();
    if ax <= KNEE {
        x
    } else {
        let headroom = 1.0 - KNEE;
        x.signum() * (KNEE + headroom * ((ax - KNEE) / headroom).tanh())
    }
}

/// Discord-style speech-aware Automatic Gain Control (AGC) with noise-floor gating,
/// smooth per-sample gain interpolation, and transparent peak limiting.
#[derive(Debug, Clone)]
pub struct AutomaticGainControl {
    target_rms: f32,
    min_gain: f32,
    max_gain: f32,
    speech_gate_rms: f32,
    gain: f32,
    noise_floor_rms: f32,
}

impl AutomaticGainControl {
    /// TX microphone AGC: gently brings quiet mics up to `-16.5 dBFS` without pumping room reverb.
    pub fn for_mic() -> Self {
        Self {
            target_rms: 0.15,        // ~ -16.5 dBFS (clean headroom below soft limiter)
            min_gain: 0.25,          // -12 dB attenuation for shouting
            max_gain: 10.0,          // +20 dB max boost (avoids dragging up room reverb)
            speech_gate_rms: 0.0022, // ~ -53 dBFS floor
            gain: 1.6,
            noise_floor_rms: 0.001,
        }
    }

    /// RX per-speaker normalizer: gently brings quiet remote friends up by up to +12 dB (`4x`).
    pub fn for_remote_speaker() -> Self {
        Self {
            target_rms: 0.14,       // ~ -17 dBFS
            min_gain: 0.6,          // Never overly crush loud speakers
            max_gain: 4.5,          // +13 dB boost for quiet friends
            speech_gate_rms: 0.0035, // ~ -49 dBFS
            gain: 1.35,
            noise_floor_rms: 0.001,
        }
    }

    pub fn current_gain(&self) -> f32 {
        self.gain
    }

    /// Process one 20ms frame in-place, returning the applied gain.
    pub fn process_in_place(&mut self, frame: &mut [i16]) -> f32 {
        let (rms, _) = compute_rms_and_db(frame);
        let peak = frame
            .iter()
            .map(|&s| (s as f32).abs() / 32768.0)
            .fold(0.0f32, f32::max);

        // Update noise floor estimate conservatively (tracks down quickly, up only on very quiet frames).
        if rms < self.noise_floor_rms {
            self.noise_floor_rms = self.noise_floor_rms * 0.85 + rms * 0.15;
        } else if rms < self.speech_gate_rms * 2.0 {
            self.noise_floor_rms = self.noise_floor_rms * 0.992 + rms * 0.008;
        }

        let prev_gain = self.gain;
        let speech_threshold = (self.noise_floor_rms * 2.6).max(self.speech_gate_rms);

        if rms >= speech_threshold {
            // Compute ideal RMS gain, capped so instantaneous peaks never exceed ~0.92.
            let desired_rms = (self.target_rms / rms.max(1e-5)).clamp(self.min_gain, self.max_gain);
            let peak_cap = if peak > 1e-4 {
                (0.92 / peak).clamp(self.min_gain, self.max_gain)
            } else {
                self.max_gain
            };
            let target = desired_rms.min(peak_cap);
            let alpha = if target < self.gain { 0.24 } else { 0.11 };
            self.gain += (target - self.gain) * alpha;
        } else if peak * self.gain > 0.92 {
            // Sudden transient above threshold -> clamp fast.
            let target = (0.92 / peak.max(1e-4)).clamp(self.min_gain, self.max_gain);
            self.gain += (target - self.gain) * 0.45;
        }
        self.gain = self.gain.clamp(self.min_gain, self.max_gain);

        let n = frame.len().max(1) as f32;
        for (i, s) in frame.iter_mut().enumerate() {
            let g = prev_gain + (self.gain - prev_gain) * (i as f32 / n);
            let scaled = soft_limit((*s as f32 / 32768.0) * g);
            *s = (scaled * 32767.0)
                .round()
                .clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        }
        self.gain
    }
}

/// Active-channel mono downmixer: prevents -6 dB / -12 dB volume loss when a stereo or
/// multi-channel USB/XLR interface carries a mono mic on only 1 channel (with silent dead channels).
#[derive(Debug, Clone)]
pub struct ActiveChannelDownmixer {
    ch_energy: Vec<f32>,
}

impl ActiveChannelDownmixer {
    pub fn new(channels: usize) -> Self {
        Self {
            ch_energy: vec![0.0; channels.max(1)],
        }
    }

    pub fn downmix_f32(&mut self, interleaved: &[f32], channels: usize, out: &mut Vec<f32>) {
        out.clear();
        if channels <= 1 {
            out.extend_from_slice(interleaved);
            return;
        }
        if self.ch_energy.len() != channels {
            self.ch_energy.resize(channels, 0.0);
        }
        let frames = interleaved.len() / channels;
        if frames == 0 {
            return;
        }
        out.reserve(frames);

        // Update smoothed per-channel RMS energy.
        let mut block_sq = vec![0.0f32; channels];
        for frame in interleaved.chunks_exact(channels) {
            for (c, &s) in frame.iter().enumerate() {
                block_sq[c] += s * s;
            }
        }
        let mut max_e = 0.0f32;
        for c in 0..channels {
            let rms = (block_sq[c] / frames as f32).sqrt();
            self.ch_energy[c] = self.ch_energy[c] * 0.90 + rms * 0.10;
            max_e = max_e.max(self.ch_energy[c]);
        }

        // Only average channels carrying at least 15% of the strongest channel's energy.
        let mut active_mask = [false; 16];
        let mut active_count = 0usize;
        if max_e > 1e-4 {
            let cutoff = max_e * 0.15;
            for (c, &e) in self.ch_energy.iter().enumerate().take(16) {
                if e >= cutoff {
                    active_mask[c] = true;
                    active_count += 1;
                }
            }
        }
        if active_count == 0 {
            active_count = channels;
            for m in active_mask.iter_mut().take(channels.min(16)) {
                *m = true;
            }
        }
        let inv = 1.0 / active_count as f32;
        for frame in interleaved.chunks_exact(channels) {
            let mut sum = 0.0f32;
            for (c, &s) in frame.iter().enumerate() {
                if c < 16 && active_mask[c] {
                    sum += s;
                }
            }
            out.push(sum * inv);
        }
    }
}

/// Apply manual linear gain with transparent soft limiting to a frame in-place.
pub fn apply_gain_in_place(frame: &mut [i16], gain: f32) {
    if (gain - 1.0).abs() < 0.005 {
        return;
    }
    for s in frame.iter_mut() {
        let scaled = soft_limit((*s as f32 / 32768.0) * gain);
        *s = (scaled * 32767.0)
            .round()
            .clamp(i16::MIN as f32, i16::MAX as f32) as i16;
    }
}

/// Real-time pure-Rust RNNoise suppressor (`nnnoiseless`) operating on 20ms (960-sample) 48 kHz frames,
/// with a speech-preserving dry/wet blend so background noise is silenced without hollowing out voice harmonics.
pub struct VoiceNoiseSuppressor {
    state: Box<DenoiseState<'static>>,
    dry_mix: f32,
}

impl Default for VoiceNoiseSuppressor {
    fn default() -> Self {
        Self::new()
    }
}

impl VoiceNoiseSuppressor {
    pub fn new() -> Self {
        Self {
            state: DenoiseState::new(),
            dry_mix: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.state = DenoiseState::new();
        self.dry_mix = 0.0;
    }

    /// Denoise a 960-sample (20ms @ 48 kHz) frame as two 480-sample RNNoise chunks.
    /// Returns `(denoised_i16_960, max_vad_prob)`.
    pub fn process_frame(
        &mut self,
        input: &[i16; OPUS_FRAME_SAMPLES],
    ) -> ([i16; OPUS_FRAME_SAMPLES], f32) {
        let mut out = [0i16; OPUS_FRAME_SAMPLES];
        let mut in_chunk = [0.0f32; RNNOISE_FRAME_SAMPLES];
        let mut out_chunk = [0.0f32; RNNOISE_FRAME_SAMPLES];
        let mut max_vad = 0.0f32;

        for half in 0..2 {
            let offset = half * RNNOISE_FRAME_SAMPLES;
            for i in 0..RNNOISE_FRAME_SAMPLES {
                // nnnoiseless expects f32 values scaled to i16 range [-32768.0, 32767.0].
                in_chunk[i] = input[offset + i] as f32;
            }
            let raw_vad = self.state.process_frame(&mut out_chunk, &in_chunk);
            let vad = if raw_vad.is_finite() {
                raw_vad.clamp(0.0, 1.0)
            } else {
                0.0
            };
            max_vad = max_vad.max(vad);

            // Preserve natural vocal air/presence during active speech (up to 28% dry blend)
            // while keeping silence/background noise 100% denoised.
            let prev_dry = self.dry_mix;
            let target_dry = if vad >= 0.45 {
                0.28
            } else if vad <= 0.20 {
                0.0
            } else {
                0.28 * ((vad - 0.20) / 0.25)
            };
            let alpha = if target_dry > self.dry_mix { 0.45 } else { 0.18 };
            self.dry_mix += (target_dry - self.dry_mix) * alpha;

            let inv_n = 1.0 / RNNOISE_FRAME_SAMPLES as f32;
            for i in 0..RNNOISE_FRAME_SAMPLES {
                let wet = if out_chunk[i].is_finite() {
                    out_chunk[i]
                } else {
                    0.0
                };
                let dry = prev_dry + (self.dry_mix - prev_dry) * (i as f32 * inv_n);
                let s = wet * (1.0 - dry) + in_chunk[i] * dry;
                out[offset + i] = s.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
            }
        }

        (out, max_vad)
    }
}

/// Output of a single VAD frame evaluation.
#[derive(Debug, Clone, Copy)]
pub struct VadDecision {
    pub speaking: bool,
    pub rms: f32,
    pub db: f32,
}

/// Voice Activity Detector combining RMS dB threshold, optional RNNoise speech probability,
/// and a smooth hangover timer so word endings never get clipped.
#[derive(Debug, Clone)]
pub struct VoiceActivityDetector {
    threshold_db: f32,
    hangover_frames: u32,
    hangover_remaining: u32,
}

impl VoiceActivityDetector {
    pub fn new(threshold_db: f32) -> Self {
        Self::with_hangover(threshold_db, DEFAULT_VAD_HANGOVER_FRAMES)
    }

    pub fn with_hangover(threshold_db: f32, hangover_frames: u32) -> Self {
        Self {
            threshold_db,
            hangover_frames,
            hangover_remaining: 0,
        }
    }

    pub fn set_threshold_db(&mut self, threshold_db: f32) {
        self.threshold_db = threshold_db;
    }

    pub fn threshold_db(&self) -> f32 {
        self.threshold_db
    }

    pub fn reset(&mut self) {
        self.hangover_remaining = 0;
    }

    /// Evaluate a frame of PCM audio and optional RNNoise speech probability (`0.0..=1.0`).
    pub fn process(&mut self, samples: &[i16], rnnoise_vad: Option<f32>) -> VadDecision {
        let (rms, db) = compute_rms_and_db(samples);

        let triggered = match rnnoise_vad {
            None => db >= self.threshold_db,
            Some(prob) => {
                let above_rms = db >= self.threshold_db;
                let speech_likely = prob >= 0.25;
                let strong_speech = prob >= 0.55 && db >= (self.threshold_db - 10.0);
                let loud_signal = db >= (self.threshold_db + 12.0);
                (above_rms && speech_likely) || strong_speech || loud_signal
            }
        };

        let speaking = if triggered {
            self.hangover_remaining = self.hangover_frames;
            true
        } else if self.hangover_remaining > 0 {
            self.hangover_remaining -= 1;
            true
        } else {
            false
        };

        VadDecision { speaking, rms, db }
    }
}

/// 4-point Catmull-Rom cubic interpolation between `y0, y1, y2, y3` at fractional offset `t` in `[0, 1]`.
#[inline]
fn catmull_rom(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * y1)
        + (-y0 + y2) * t
        + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t2
        + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t3)
}

/// Streaming 4-point cubic (Catmull-Rom) resampler with fractional phase accumulator for crisp,
/// click-free conversion across arbitrary audio callback boundaries (e.g., 44.1 kHz / 96 kHz <-> 48 kHz).
#[derive(Debug, Clone)]
pub struct SimpleResampler {
    in_rate: u32,
    out_rate: u32,
    channels: usize,
    step: f64,
    pos: f64,
    prev2: Vec<f32>,
    prev1: Vec<f32>,
}

impl SimpleResampler {
    pub fn new(in_rate: u32, out_rate: u32, channels: usize) -> Self {
        let in_rate = in_rate.max(1);
        let out_rate = out_rate.max(1);
        let channels = channels.max(1);
        Self {
            in_rate,
            out_rate,
            channels,
            step: in_rate as f64 / out_rate as f64,
            pos: 0.0,
            prev2: vec![0.0; channels],
            prev1: vec![0.0; channels],
        }
    }

    pub fn in_rate(&self) -> u32 {
        self.in_rate
    }

    pub fn out_rate(&self) -> u32 {
        self.out_rate
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn reset(&mut self) {
        self.pos = 0.0;
        self.prev2.fill(0.0);
        self.prev1.fill(0.0);
    }

    #[inline]
    fn sample_f32(&self, input: &[f32], frames: usize, idx: isize, c: usize) -> f32 {
        if idx == -2 {
            self.prev2[c]
        } else if idx == -1 {
            self.prev1[c]
        } else if idx < 0 {
            self.prev2[c]
        } else {
            let clamped = (idx as usize).min(frames - 1);
            input[clamped * self.channels + c]
        }
    }

    #[inline]
    fn sample_i16(&self, input: &[i16], frames: usize, idx: isize, c: usize) -> f32 {
        if idx == -2 {
            self.prev2[c]
        } else if idx == -1 {
            self.prev1[c]
        } else if idx < 0 {
            self.prev2[c]
        } else {
            let clamped = (idx as usize).min(frames - 1);
            input[clamped * self.channels + c] as f32
        }
    }

    /// Resample interleaved `f32` frames and append to `output`.
    pub fn process_f32(&mut self, input: &[f32], output: &mut Vec<f32>) {
        let ch = self.channels;
        let frames = input.len() / ch;
        if frames == 0 {
            return;
        }
        if self.in_rate == self.out_rate {
            output.extend_from_slice(&input[..frames * ch]);
            if frames >= 2 {
                self.prev2.copy_from_slice(&input[(frames - 2) * ch..(frames - 1) * ch]);
            } else {
                self.prev2.copy_from_slice(&self.prev1);
            }
            self.prev1.copy_from_slice(&input[(frames - 1) * ch..frames * ch]);
            return;
        }

        let est_out = ((frames as f64 / self.step).ceil() as usize + 2) * ch;
        output.reserve(est_out);

        let limit = (frames - 1) as f64;
        while self.pos < limit {
            let idx = self.pos.floor() as isize;
            let frac = (self.pos - idx as f64) as f32;
            for c in 0..ch {
                let y0 = self.sample_f32(input, frames, idx - 1, c);
                let y1 = self.sample_f32(input, frames, idx, c);
                let y2 = self.sample_f32(input, frames, idx + 1, c);
                let y3 = self.sample_f32(input, frames, idx + 2, c);
                output.push(catmull_rom(y0, y1, y2, y3, frac));
            }
            self.pos += self.step;
        }

        if frames >= 2 {
            self.prev2.copy_from_slice(&input[(frames - 2) * ch..(frames - 1) * ch]);
        } else {
            self.prev2.copy_from_slice(&self.prev1);
        }
        self.prev1.copy_from_slice(&input[(frames - 1) * ch..frames * ch]);
        self.pos -= frames as f64;
    }

    /// Resample interleaved `i16` frames and append to `output`.
    pub fn process_i16(&mut self, input: &[i16], output: &mut Vec<i16>) {
        let ch = self.channels;
        let frames = input.len() / ch;
        if frames == 0 {
            return;
        }
        if self.in_rate == self.out_rate {
            output.extend_from_slice(&input[..frames * ch]);
            if frames >= 2 {
                for c in 0..ch {
                    self.prev2[c] = input[(frames - 2) * ch + c] as f32;
                }
            } else {
                self.prev2.copy_from_slice(&self.prev1);
            }
            for c in 0..ch {
                self.prev1[c] = input[(frames - 1) * ch + c] as f32;
            }
            return;
        }

        let est_out = ((frames as f64 / self.step).ceil() as usize + 2) * ch;
        output.reserve(est_out);

        let limit = (frames - 1) as f64;
        while self.pos < limit {
            let idx = self.pos.floor() as isize;
            let frac = (self.pos - idx as f64) as f32;
            for c in 0..ch {
                let y0 = self.sample_i16(input, frames, idx - 1, c);
                let y1 = self.sample_i16(input, frames, idx, c);
                let y2 = self.sample_i16(input, frames, idx + 1, c);
                let y3 = self.sample_i16(input, frames, idx + 2, c);
                let v = catmull_rom(y0, y1, y2, y3, frac);
                output.push(v.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16);
            }
            self.pos += self.step;
        }

        if frames >= 2 {
            for c in 0..ch {
                self.prev2[c] = input[(frames - 2) * ch + c] as f32;
            }
        } else {
            self.prev2.copy_from_slice(&self.prev1);
        }
        for c in 0..ch {
            self.prev1[c] = input[(frames - 1) * ch + c] as f32;
        }
        self.pos -= frames as f64;
    }
}

/// Official statically-linked Xiph `libopus` Fullband encoder (`opus2`), 48 kHz mono.
pub struct OpusVoiceEncoder {
    encoder: Encoder,
}

impl OpusVoiceEncoder {
    pub fn new() -> Result<Self> {
        Self::with_bitrate(DEFAULT_OPUS_BITRATE)
    }

    pub fn with_bitrate(bitrate_bps: i32) -> Result<Self> {
        // Pure CELT Fullband (0..20 kHz, 64 kbps) delivers crystal-clear Discord-grade voice
        // without the 8 kHz Wideband telephone cutoff and avoids `mousiki 0.2.1`'s SILK+CELT hybrid bug.
        let mut encoder = Encoder::new(VOICE_SAMPLE_RATE, Channels::Mono, Application::Audio)
            .context("create Opus Fullband encoder")?;
        encoder
            .set_bitrate(Bitrate::Bits(bitrate_bps))
            .context("set Opus bitrate")?;
        encoder
            .set_max_bandwidth(Bandwidth::Fullband)
            .context("set Opus max bandwidth")?;
        let _ = encoder.set_inband_fec(true);
        let _ = encoder.set_packet_loss_perc(5);
        Ok(Self { encoder })
    }

    pub fn encode_i16(&mut self, pcm: &[i16]) -> Result<Vec<u8>> {
        if pcm.len() != OPUS_FRAME_SAMPLES {
            bail!(
                "OpusVoiceEncoder expects {OPUS_FRAME_SAMPLES} samples, got {}",
                pcm.len()
            );
        }
        self.encoder
            .encode_vec(pcm, liteclip_protocol::MAX_VOICE_PAYLOAD)
            .context("encode Opus frame")
    }

    pub fn reset(&mut self) -> Result<()> {
        self.encoder.reset_state().context("reset Opus encoder")
    }
}

/// Pure-Rust Opus VoIP decoder (`opus2` with `backend-mousiki`), 48 kHz mono.
pub struct OpusVoiceDecoder {
    decoder: Decoder,
}

impl OpusVoiceDecoder {
    pub fn new() -> Result<Self> {
        let decoder =
            Decoder::new(VOICE_SAMPLE_RATE, Channels::Mono).context("create Opus decoder")?;
        Ok(Self { decoder })
    }

    pub fn decode_i16(&mut self, packet: &[u8]) -> Result<[i16; OPUS_FRAME_SAMPLES]> {
        if packet.is_empty() {
            return self.decode_plc();
        }
        let mut out = [0i16; OPUS_FRAME_SAMPLES];
        let decoded = self
            .decoder
            .decode(packet, &mut out, false)
            .context("decode Opus packet")?;
        if decoded < OPUS_FRAME_SAMPLES {
            out[decoded..].fill(0);
        }
        Ok(out)
    }

    /// Generate a 20ms packet-loss concealment frame (960 samples).
    pub fn decode_plc(&mut self) -> Result<[i16; OPUS_FRAME_SAMPLES]> {
        let mut out = [0i16; OPUS_FRAME_SAMPLES];
        let decoded = self
            .decoder
            .decode(&[], &mut out, false)
            .context("decode Opus PLC frame")?;
        if decoded < OPUS_FRAME_SAMPLES {
            out[decoded..].fill(0);
        }
        Ok(out)
    }

    pub fn reset(&mut self) -> Result<()> {
        self.decoder.reset_state().context("reset Opus decoder")
    }
}

/// Combined 48 kHz mono VoIP Opus encoder + decoder pair.
pub struct OpusVoiceCodec {
    encoder: OpusVoiceEncoder,
    decoder: OpusVoiceDecoder,
}

impl OpusVoiceCodec {
    pub fn new() -> Result<Self> {
        Self::with_bitrate(DEFAULT_OPUS_BITRATE)
    }

    pub fn with_bitrate(bitrate_bps: i32) -> Result<Self> {
        Ok(Self {
            encoder: OpusVoiceEncoder::with_bitrate(bitrate_bps)?,
            decoder: OpusVoiceDecoder::new()?,
        })
    }

    pub fn encode_i16(&mut self, pcm: &[i16]) -> Result<Vec<u8>> {
        self.encoder.encode_i16(pcm)
    }

    pub fn decode_i16(&mut self, packet: &[u8]) -> Result<[i16; OPUS_FRAME_SAMPLES]> {
        self.decoder.decode_i16(packet)
    }

    pub fn decode_plc(&mut self) -> Result<[i16; OPUS_FRAME_SAMPLES]> {
        self.decoder.decode_plc()
    }
}

/// Result of popping the next 20ms playout slot from [`JitterBuffer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JitterPop {
    Packet(Vec<u8>),
    Plc,
    Silence,
}

/// Sequence-ordered per-speaker jitter buffer handling `u16` wraparound,
/// priming cushion, packet loss detection, and max latency capping.
#[derive(Debug, Clone)]
pub struct JitterBuffer {
    min_delay_frames: usize,
    max_queue_frames: usize,
    packets: BTreeMap<i64, Vec<u8>>,
    next_seq: Option<i64>,
    priming: bool,
    priming_waits: usize,
    empty_ticks: usize,
}

impl Default for JitterBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl JitterBuffer {
    pub const DEFAULT_MIN_DELAY_FRAMES: usize = 2;
    pub const DEFAULT_MAX_QUEUE_FRAMES: usize = 12;

    pub fn new() -> Self {
        Self::with_limits(Self::DEFAULT_MIN_DELAY_FRAMES, Self::DEFAULT_MAX_QUEUE_FRAMES)
    }

    pub fn with_limits(min_delay_frames: usize, max_queue_frames: usize) -> Self {
        let min_delay = min_delay_frames.max(1);
        let max_queue = max_queue_frames.max(min_delay);
        Self {
            min_delay_frames: min_delay,
            max_queue_frames: max_queue,
            packets: BTreeMap::new(),
            next_seq: None,
            priming: true,
            priming_waits: 0,
            empty_ticks: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.packets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.packets.is_empty()
    }

    pub fn reset(&mut self) {
        self.packets.clear();
        self.next_seq = None;
        self.priming = true;
        self.priming_waits = 0;
        self.empty_ticks = 0;
    }

    pub fn push(&mut self, seq: u16, payload: Vec<u8>) {
        self.empty_ticks = 0;

        let unwrapped = match self.next_seq {
            None => {
                let s = seq as i64;
                self.next_seq = Some(s);
                self.priming = true;
                self.priming_waits = 0;
                s
            }
            Some(base) => {
                let base_u16 = (base & 0xFFFF) as u16;
                let delta = seq.wrapping_sub(base_u16) as i16 as i64;
                let jump_limit = (self.max_queue_frames as i64) * 4;

                if delta.abs() > jump_limit {
                    // Speaker reset sequence numbers or was silent across a huge gap; re-sync.
                    self.packets.clear();
                    let s = seq as i64;
                    self.next_seq = Some(s);
                    self.priming = true;
                    self.priming_waits = 0;
                    s
                } else if delta < 0 {
                    if self.priming && delta >= -(self.max_queue_frames as i64) {
                        // Earlier packet arrived out-of-order while still priming.
                        let s = base + delta;
                        self.next_seq = Some(s);
                        s
                    } else {
                        // Too late (already played or skipped); discard.
                        return;
                    }
                } else {
                    base + delta
                }
            }
        };

        self.packets.insert(unwrapped, payload);

        while self.packets.len() > self.max_queue_frames {
            self.packets.pop_first();
        }
        if let (Some(next), Some((&first_key, _))) = (self.next_seq, self.packets.first_key_value())
            && first_key > next
            && self.packets.len() >= self.max_queue_frames
        {
            self.next_seq = Some(first_key);
        }

        if self.priming && self.packets.len() >= self.min_delay_frames {
            self.priming = false;
            self.priming_waits = 0;
        }
    }

    pub fn pop(&mut self) -> JitterPop {
        if self.packets.is_empty() {
            self.empty_ticks = self.empty_ticks.saturating_add(1);
            if self.empty_ticks >= 3 {
                self.priming = true;
                self.priming_waits = 0;
                self.next_seq = None;
            }
            return JitterPop::Silence;
        }

        if self.priming {
            self.priming_waits += 1;
            if self.priming_waits < self.min_delay_frames {
                return JitterPop::Silence;
            }
            self.priming = false;
            self.priming_waits = 0;
        }

        let Some(mut expected) = self.next_seq else {
            let (&first_key, _) = self.packets.first_key_value().unwrap();
            let pkt = self.packets.remove(&first_key).unwrap();
            self.next_seq = Some(first_key + 1);
            return JitterPop::Packet(pkt);
        };

        if let Some(pkt) = self.packets.remove(&expected) {
            self.next_seq = Some(expected + 1);
            return JitterPop::Packet(pkt);
        }

        // Missing expected sequence number while later packets are buffered.
        if let Some((&earliest, _)) = self.packets.first_key_value() {
            if earliest > expected + self.max_queue_frames as i64 {
                // Gap too wide for PLC; fast-forward to earliest available packet.
                expected = earliest;
                let pkt = self.packets.remove(&expected).unwrap();
                self.next_seq = Some(expected + 1);
                return JitterPop::Packet(pkt);
            }
            self.next_seq = Some(expected + 1);
            return JitterPop::Plc;
        }

        JitterPop::Silence
    }
}

/// Pure-Rust WebRTC AEC3 Acoustic Echo Canceller (`aec3` crate), configured for 48 kHz mono VoIP.
/// Cancels speaker-to-mic acoustic echo BEFORE AGC and RNNoise without altering voice loudness.
pub struct AcousticEchoCanceller {
    pipeline: aec3::pipelines::linear::LinearPipeline,
    in_buf: [f32; AEC_FRAME_SAMPLES],
    out_buf: [f32; AEC_FRAME_SAMPLES],
}

impl AcousticEchoCanceller {
    pub fn new() -> Option<Self> {
        let fmt = aec3::nodes::audio::AudioFormat::ten_ms(VOICE_SAMPLE_RATE, 1);
        let pipeline = aec3::pipelines::linear::builder(fmt, fmt)
            .enable_high_pass_filter(true)
            .enable_noise_suppression(false)
            .enable_gain_controller2(false)
            .enable_post_filter(false)
            .initial_delay_ms(30)
            .build()
            .ok()?;
        Some(Self {
            pipeline,
            in_buf: [0.0; AEC_FRAME_SAMPLES],
            out_buf: [0.0; AEC_FRAME_SAMPLES],
        })
    }

    /// Feed a 10 ms (`480` samples @ 48 kHz mono, `[-1.0, 1.0]`) far-end speaker reference frame.
    pub fn feed_render_10ms(&mut self, render_480: &[f32; AEC_FRAME_SAMPLES]) {
        let _ = self.pipeline.handle_render_frame(render_480);
    }

    /// Process a 20 ms (`960` samples @ 48 kHz mono) microphone capture frame in place as two 10 ms blocks.
    pub fn process_capture_20ms(&mut self, frame: &mut [i16; OPUS_FRAME_SAMPLES]) {
        for half in 0..2 {
            let off = half * AEC_FRAME_SAMPLES;
            for i in 0..AEC_FRAME_SAMPLES {
                self.in_buf[i] = frame[off + i] as f32 / 32768.0;
            }
            if let Ok(true) = self
                .pipeline
                .process_capture_frame(&self.in_buf, &mut self.out_buf)
            {
                for i in 0..AEC_FRAME_SAMPLES {
                    let s = self.out_buf[i].clamp(-1.0, 1.0);
                    frame[off + i] =
                        (s * 32767.0).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_wave(freq_hz: f32, sample_rate: u32, samples: usize, amp: f32) -> Vec<i16> {
        (0..samples)
            .map(|i| {
                let t = i as f32 / sample_rate as f32;
                let v = (2.0 * std::f32::consts::PI * freq_hz * t).sin() * amp;
                v.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16
            })
            .collect()
    }

    #[test]
    fn opus_codec_roundtrip_and_plc() {
        let mut codec = OpusVoiceCodec::new().expect("init OpusVoiceCodec");
        let full_sine = sine_wave(440.0, VOICE_SAMPLE_RATE, OPUS_FRAME_SAMPLES * 6, 16_000.0);

        let mut last_packet = Vec::new();
        let mut decoded_all = Vec::new();

        for chunk in full_sine.as_chunks::<OPUS_FRAME_SAMPLES>().0 {
            let pkt = codec.encode_i16(chunk).expect("encode 20ms frame");
            assert!(
                !pkt.is_empty() && pkt.len() <= 250,
                "unexpected compressed Opus size: {} bytes",
                pkt.len()
            );
            last_packet = pkt;
            let pcm = codec.decode_i16(&last_packet).expect("decode 20ms frame");
            assert_eq!(pcm.len(), OPUS_FRAME_SAMPLES);
            decoded_all.extend_from_slice(&pcm);
        }

        // Verify compressed packet size is in the typical VoIP range (~40..160 bytes).
        assert!(
            (20..=200).contains(&last_packet.len()),
            "last Opus packet size was {}",
            last_packet.len()
        );

        // After Opus lookahead settles (frames 2..6), decoded signal has strong energy and
        // high normalized cross-correlation with the 440 Hz input (accounting for codec delay).
        let tail_in = &full_sine[OPUS_FRAME_SAMPLES * 2..];
        let tail_out = &decoded_all[OPUS_FRAME_SAMPLES * 2..];
        let (in_rms, _) = compute_rms_and_db(tail_in);
        let (out_rms, _) = compute_rms_and_db(tail_out);
        assert!(
            out_rms > in_rms * 0.5,
            "decoded energy too low: in_rms={in_rms}, out_rms={out_rms}"
        );

        // Search small codec delay window (0..400 samples) for high waveform correlation.
        let mut best_corr = 0.0f64;
        let window = OPUS_FRAME_SAMPLES * 2;
        for lag in 0..400usize {
            let mut dot = 0.0f64;
            let mut e_in = 0.0f64;
            let mut e_out = 0.0f64;
            for i in 0..window {
                let x = tail_in[i] as f64;
                let y = tail_out[i + lag] as f64;
                dot += x * y;
                e_in += x * x;
                e_out += y * y;
            }
            let corr = dot / (e_in.sqrt() * e_out.sqrt() + 1e-9);
            if corr > best_corr {
                best_corr = corr;
            }
        }
        assert!(
            best_corr > 0.85,
            "expected high correlation with 440 Hz sine, got {best_corr}"
        );

        // Verify PLC produces 960 valid samples with non-zero continuity.
        let plc = codec.decode_plc().expect("decode PLC");
        assert_eq!(plc.len(), OPUS_FRAME_SAMPLES);
        let (plc_rms, _) = compute_rms_and_db(&plc);
        assert!(plc_rms > 0.0, "PLC frame should continue signal energy");
    }

    #[test]
    fn opus_fullband_preserves_high_frequency_speech_clarity() {
        let mut codec = OpusVoiceCodec::new().expect("init Fullband OpusVoiceCodec");
        // 12 kHz tone (above the 8 kHz Wideband cutoff!) — Fullband must preserve it cleanly.
        let hf = sine_wave(12_000.0, VOICE_SAMPLE_RATE, OPUS_FRAME_SAMPLES * 20, 12_000.0);
        let mut decoded_all = Vec::new();
        for chunk in hf.as_chunks::<OPUS_FRAME_SAMPLES>().0 {
            let pkt = codec.encode_i16(chunk).expect("encode Fullband 20ms frame");
            assert!(!pkt.is_empty() && pkt.len() <= 300);
            let pcm = codec.decode_i16(&pkt).expect("decode Fullband 20ms frame");
            decoded_all.extend_from_slice(&pcm);
        }
        let (in_rms, _) = compute_rms_and_db(&hf[OPUS_FRAME_SAMPLES * 4..]);
        let (out_rms, _) = compute_rms_and_db(&decoded_all[OPUS_FRAME_SAMPLES * 4..]);
        assert!(
            out_rms > in_rms * 0.55,
            "Fullband Opus must preserve 12 kHz clarity (not brickwall at 8 kHz): in={in_rms}, out={out_rms}"
        );
    }

    #[test]
    fn noise_suppressor_handles_silence_noise_and_speech_like() {
        let mut ns = VoiceNoiseSuppressor::new();

        // 1. Silent frame
        let silence = [0i16; OPUS_FRAME_SAMPLES];
        let (out_sil, vad_sil) = ns.process_frame(&silence);
        assert_eq!(out_sil.len(), OPUS_FRAME_SAMPLES);
        assert!(vad_sil.is_finite() && (0.0..=1.0).contains(&vad_sil));

        // 2. Deterministic pseudo-white noise frame
        let mut noise = [0i16; OPUS_FRAME_SAMPLES];
        let mut state: u32 = 0x1234_5678;
        for s in &mut noise {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            *s = ((state >> 16) as i16) / 8;
        }
        let (out_noise, vad_noise) = ns.process_frame(&noise);
        assert_eq!(out_noise.len(), OPUS_FRAME_SAMPLES);
        assert!(vad_noise.is_finite() && (0.0..=1.0).contains(&vad_noise));

        // 3. Multi-harmonic speech-like waveform
        let mut speech = [0i16; OPUS_FRAME_SAMPLES];
        for (i, s) in speech.iter_mut().enumerate() {
            let t = i as f32 / VOICE_SAMPLE_RATE as f32;
            let v = (2.0 * std::f32::consts::PI * 180.0 * t).sin() * 9000.0
                + (2.0 * std::f32::consts::PI * 540.0 * t).sin() * 6000.0
                + (2.0 * std::f32::consts::PI * 1100.0 * t).sin() * 4000.0;
            *s = v.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        }
        let mut last_out = [0i16; OPUS_FRAME_SAMPLES];
        let mut last_vad = 0.0f32;
        for _ in 0..5 {
            let (out, vad) = ns.process_frame(&speech);
            last_out = out;
            last_vad = vad;
        }
        assert_eq!(last_out.len(), OPUS_FRAME_SAMPLES);
        assert!(last_vad.is_finite() && (0.0..=1.0).contains(&last_vad));
    }

    #[test]
    fn vad_silence_activation_and_hangover() {
        let mut vad = VoiceActivityDetector::with_hangover(-42.0, 4);
        let silence = [0i16; OPUS_FRAME_SAMPLES];
        let loud = sine_wave(300.0, VOICE_SAMPLE_RATE, OPUS_FRAME_SAMPLES, 12_000.0);

        // Silence stays inactive
        assert!(!vad.process(&silence, Some(0.0)).speaking);
        assert!(!vad.process(&silence, None).speaking);

        // Loud signal activates
        let d = vad.process(&loud, Some(0.85));
        assert!(d.speaking);
        assert!(d.rms > 0.2);

        // Hangover keeps active for exactly 4 silent frames, then drops to inactive
        for _ in 0..4 {
            assert!(vad.process(&silence, Some(0.0)).speaking);
        }
        assert!(!vad.process(&silence, Some(0.0)).speaking);
    }

    #[test]
    fn resampler_44100_48000_roundtrip() {
        let freq = 440.0;
        let in_44k = sine_wave(freq, 44_100, 44_100, 16_000.0);

        // Stream in uneven chunks (like OS audio callbacks) 44.1k -> 48k -> 44.1k
        let mut up = SimpleResampler::new(44_100, 48_000, 1);
        let mut mid_48k = Vec::new();
        for chunk in in_44k.chunks(441) {
            up.process_i16(chunk, &mut mid_48k);
        }
        assert!(
            (47_990..=48_010).contains(&mid_48k.len()),
            "expected ~48000 samples, got {}",
            mid_48k.len()
        );

        let mut down = SimpleResampler::new(48_000, 44_100, 1);
        let mut out_44k = Vec::new();
        for chunk in mid_48k.chunks(960) {
            down.process_i16(chunk, &mut out_44k);
        }
        assert!(
            (44_085..=44_115).contains(&out_44k.len()),
            "expected ~44100 samples, got {}",
            out_44k.len()
        );

        // Verify waveform smoothness (no clicks/spikes) and high correlation with original 440 Hz sine.
        let mut max_step = 0i32;
        for w in out_44k[500..40_000].windows(2) {
            max_step = max_step.max((w[1] as i32 - w[0] as i32).abs());
        }
        // Max adjacent sample diff for 440 Hz @ 44.1k amp 16000 is ~1003; allow small headroom.
        assert!(max_step < 1500, "detected click/discontinuity: max_step={max_step}");

        // Correlation with original allowing 0..5 sample phase offset from lookahead.
        let mut best_corr = 0.0f64;
        for lag in 0..8usize {
            let mut dot = 0.0f64;
            let mut e1 = 0.0f64;
            let mut e2 = 0.0f64;
            for i in 1000..10_000 {
                let a = in_44k[i] as f64;
                let b = out_44k[i + lag] as f64;
                dot += a * b;
                e1 += a * a;
                e2 += b * b;
            }
            best_corr = best_corr.max(dot / (e1.sqrt() * e2.sqrt() + 1e-9));
        }
        assert!(best_corr > 0.99, "expected >0.99 correlation, got {best_corr}");
    }

    #[test]
    fn jitter_buffer_reordering_wraparound_and_plc() {
        // 1. Out-of-order reordering: 10, 12, 11 -> plays 10, 11, 12
        let mut jb = JitterBuffer::new();
        jb.push(10, vec![10]);
        jb.push(12, vec![12]);
        jb.push(11, vec![11]);
        assert_eq!(jb.pop(), JitterPop::Packet(vec![10]));
        assert_eq!(jb.pop(), JitterPop::Packet(vec![11]));
        assert_eq!(jb.pop(), JitterPop::Packet(vec![12]));
        assert_eq!(jb.pop(), JitterPop::Silence);

        // 2. u16::MAX -> 0 wraparound (including out-of-order across wrap)
        let mut jb_wrap = JitterBuffer::new();
        jb_wrap.push(u16::MAX - 1, vec![1]);
        jb_wrap.push(0, vec![3]);
        jb_wrap.push(u16::MAX, vec![2]);
        jb_wrap.push(1, vec![4]);
        assert_eq!(jb_wrap.pop(), JitterPop::Packet(vec![1]));
        assert_eq!(jb_wrap.pop(), JitterPop::Packet(vec![2]));
        assert_eq!(jb_wrap.pop(), JitterPop::Packet(vec![3]));
        assert_eq!(jb_wrap.pop(), JitterPop::Packet(vec![4]));
        assert_eq!(jb_wrap.pop(), JitterPop::Silence);

        // 3. Missing seq triggers PLC then resumes ordered playback
        let mut jb_plc = JitterBuffer::new();
        jb_plc.push(50, vec![50]);
        jb_plc.push(52, vec![52]);
        assert_eq!(jb_plc.pop(), JitterPop::Packet(vec![50]));
        assert_eq!(jb_plc.pop(), JitterPop::Plc);
        assert_eq!(jb_plc.pop(), JitterPop::Packet(vec![52]));
        assert_eq!(jb_plc.pop(), JitterPop::Silence);

        // 4. Max queue cap prevents unbounded latency buildup
        let mut jb_cap = JitterBuffer::new();
        for seq in 0u16..20 {
            jb_cap.push(seq, vec![seq as u8]);
        }
        assert_eq!(jb_cap.len(), JitterBuffer::DEFAULT_MAX_QUEUE_FRAMES);
        assert_eq!(jb_cap.pop(), JitterPop::Packet(vec![8]));
    }

    #[test]
    fn agc_boosts_quiet_mic_to_discord_loudness_without_clipping_or_pumping_silence() {
        // Quiet mic at ~-34 dBFS (amplitude ~900 out of 32768)
        let quiet = sine_wave(240.0, VOICE_SAMPLE_RATE, OPUS_FRAME_SAMPLES, 900.0);
        let (_, in_db) = compute_rms_and_db(&quiet);
        assert!(in_db < -30.0, "expected quiet input <-30 dBFS, got {in_db}");

        let mut agc = AutomaticGainControl::for_mic();
        let mut last_db = in_db;
        let mut max_peak = 0i16;
        for _ in 0..35 {
            let mut f = quiet.clone();
            agc.process_in_place(&mut f);
            let (_, db) = compute_rms_and_db(&f);
            last_db = db;
            max_peak = max_peak.max(f.iter().map(|s| s.saturating_abs()).max().unwrap_or(0));
        }
        assert!(
            last_db > -20.0 && last_db < -11.0,
            "expected AGC to bring -34 dBFS speech into [-20, -11] dBFS, got {last_db:.1} dBFS"
        );
        assert!(max_peak < 32_700, "AGC must soft-limit peaks, got {max_peak}");

        // Pure silence / -70 dBFS floor should NOT pump gain up!
        let mut agc_quiet = AutomaticGainControl::for_mic();
        let start_gain = agc_quiet.current_gain();
        let noise = sine_wave(120.0, VOICE_SAMPLE_RATE, OPUS_FRAME_SAMPLES, 10.0);
        for _ in 0..40 {
            let mut f = noise.clone();
            agc_quiet.process_in_place(&mut f);
        }
        assert!(
            agc_quiet.current_gain() <= start_gain + 0.05,
            "AGC must not pump background floor: start={start_gain}, end={}",
            agc_quiet.current_gain()
        );
    }

    #[test]
    fn active_channel_downmixer_preserves_full_level_for_single_channel_stereo_interface() {
        let mut dm = ActiveChannelDownmixer::new(2);
        // Stereo buffer where Left = 0.5 (mono XLR mic) and Right = 0.0 (unplugged input 2)
        let mut stereo = Vec::with_capacity(960 * 2);
        for i in 0..960 {
            let v = (i as f32 * 0.05).sin() * 0.5;
            stereo.push(v);
            stereo.push(0.0);
        }
        let mut mono = Vec::new();
        for _ in 0..5 {
            dm.downmix_f32(&stereo, 2, &mut mono);
        }
        let peak = mono.iter().map(|x| x.abs()).fold(0.0f32, f32::max);
        assert!(
            peak > 0.45,
            "single-channel stereo mic must preserve full level (>0.45), not halve to 0.25; got {peak}"
        );
    }

    #[test]
    fn aec3_cancels_delayed_speaker_echo_from_mic_capture() {
        let mut aec = AcousticEchoCanceller::new().expect("AEC3 pipeline builds cleanly");
        // Simulate 2.4 seconds of broadband speech-like far-end speaker signal leaking into mic after 40ms (4x10ms)
        let delay_frames = 4usize;
        let total_20ms_frames = 120usize;
        let mut render_history: Vec<[f32; AEC_FRAME_SAMPLES]> = Vec::new();
        let mut rng_state: u32 = 0x1234_5678;
        let mut next_sample = || -> f32 {
            // xorshift32 broadband pseudo-speech signal
            rng_state ^= rng_state << 13;
            rng_state ^= rng_state >> 17;
            rng_state ^= rng_state << 5;
            let u = (rng_state as f32 / u32::MAX as f32) * 2.0 - 1.0;
            u * 0.45
        };

        let mut in_power_tail = 0.0f64;
        let mut out_power_tail = 0.0f64;
        for f_idx in 0..total_20ms_frames {
            let mut mic = [0i16; OPUS_FRAME_SAMPLES];
            for half in 0..2 {
                let mut r = [0.0f32; AEC_FRAME_SAMPLES];
                for s in &mut r {
                    *s = next_sample();
                }
                aec.feed_render_10ms(&r);
                render_history.push(r);

                let h_idx = render_history.len().saturating_sub(1);
                if h_idx >= delay_frames {
                    let echo_src = &render_history[h_idx - delay_frames];
                    for i in 0..AEC_FRAME_SAMPLES {
                        let e = (echo_src[i] * 0.55).clamp(-1.0, 1.0);
                        mic[half * AEC_FRAME_SAMPLES + i] = (e * 32767.0) as i16;
                    }
                }
            }

            let raw = mic;
            aec.process_capture_20ms(&mut mic);

            // Measure echo reduction after adaptive filter converges (last 40 frames = 800ms)
            if f_idx >= 80 {
                for i in 0..OPUS_FRAME_SAMPLES {
                    in_power_tail += (raw[i] as f64).powi(2);
                    out_power_tail += (mic[i] as f64).powi(2);
                }
            }
        }

        let erle_db = 10.0 * (in_power_tail / out_power_tail.max(1.0)).log10();
        assert!(
            erle_db >= 12.0,
            "expected AEC3 to suppress delayed speaker echo by >= 12 dB, got {erle_db:.1} dB"
        );
    }
}
