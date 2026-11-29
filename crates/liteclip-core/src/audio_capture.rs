use crate::clock;
use crate::video_capture::VideoSegment;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

const ANCHOR_CAP: usize = 16_384;

/// WASAPI buffer flag constants.
pub const BUFFERFLAG_DATA_DISCONTINUITY: u32 = 1;
pub const BUFFERFLAG_SILENT: u32 = 2;
pub const BUFFERFLAG_TIMESTAMP_ERROR: u32 = 4;

struct RingState {
    ring: Vec<i16>,
    rate: u32,
    channels: u16,
    cap_frames: usize,
    keep_seconds: i32,
    written: i64,
    anchor_frame: Vec<i64>,
    anchor_time: Vec<i64>,
    anchor_count: usize,
    anchor_next: usize,
}

impl RingState {
    fn new(rate: u32, channels: u16, keep_seconds: i32) -> Self {
        let rate = rate.max(1);
        let channels = channels.max(1);
        let cap_frames = (rate as usize) * (keep_seconds.max(1) as usize);
        Self {
            ring: vec![0i16; cap_frames * (channels as usize)],
            rate,
            channels,
            cap_frames,
            keep_seconds: keep_seconds.max(1),
            written: 0,
            anchor_frame: vec![0i64; ANCHOR_CAP],
            anchor_time: vec![0i64; ANCHOR_CAP],
            anchor_count: 0,
            anchor_next: 0,
        }
    }

    fn reconfigure(&mut self, rate: u32, channels: u16) {
        if self.ring.is_empty() || self.rate != rate || self.channels != channels {
            *self = Self::new(rate, channels, self.keep_seconds);
        }
    }

    fn write_frames(&mut self, src: &[i16], frames: usize) {
        let ch = self.channels as usize;
        let mut done = 0usize;
        while done < frames {
            let idx = ((self.written as usize).wrapping_add(done)) % self.cap_frames;
            let run = (frames - done).min(self.cap_frames - idx);
            let dst_off = idx * ch;
            let src_off = done * ch;
            let count = run * ch;
            self.ring[dst_off..dst_off + count].copy_from_slice(&src[src_off..src_off + count]);
            done += run;
        }
        self.written += frames as i64;
    }

    fn write_zeros(&mut self, frames: i64) {
        if frames <= 0 {
            return;
        }
        if frames as usize >= self.cap_frames {
            self.ring.fill(0);
            self.written += frames;
            return;
        }
        let ch = self.channels as usize;
        let mut done = 0usize;
        let total = frames as usize;
        while done < total {
            let idx = ((self.written as usize).wrapping_add(done)) % self.cap_frames;
            let run = (total - done).min(self.cap_frames - idx);
            let off = idx * ch;
            self.ring[off..off + run * ch].fill(0);
            done += run;
        }
        self.written += frames;
    }

    fn append_internal(&mut self, samples: Option<&[i16]>, frames: usize, qpc: i64, flags: u32) {
        if frames == 0 || self.cap_frames == 0 {
            return;
        }
        let silent = (flags & BUFFERFLAG_SILENT) != 0 || samples.is_none();
        let bad_time = qpc <= 0 || (flags & BUFFERFLAG_TIMESTAMP_ERROR) != 0;
        let rate = self.rate as i64;
        let mut t = if bad_time {
            clock::now() - (frames as i64) * clock::SEC / rate
        } else {
            qpc
        };

        if self.anchor_count > 0 {
            let last = (self.anchor_next + ANCHOR_CAP - 1) % ANCHOR_CAP;
            let expected =
                self.anchor_time[last] + (self.written - self.anchor_frame[last]) * clock::SEC / rate;
            let gap = t - expected;
            let lost = (flags & BUFFERFLAG_DATA_DISCONTINUITY) != 0 && !bad_time;
            if gap < -clock::SEC / 20 {
                t = expected;
            } else if gap > if lost { clock::SEC / 1000 } else { clock::SEC / 20 } {
                self.write_zeros(gap * rate / clock::SEC);
            }
        }

        let idx = self.anchor_next;
        self.anchor_frame[idx] = self.written;
        self.anchor_time[idx] = t;
        self.anchor_next = (idx + 1) % ANCHOR_CAP;
        if self.anchor_count < ANCHOR_CAP {
            self.anchor_count += 1;
        }

        if silent {
            self.write_zeros(frames as i64);
        } else if let Some(src) = samples {
            self.write_frames(src, frames);
        }
    }

    fn frame_at(&self, t: i64) -> i64 {
        let rate = self.rate as i64;
        let mut i = (self.anchor_next + ANCHOR_CAP - 1) % ANCHOR_CAP;
        for _ in 0..self.anchor_count {
            if self.anchor_time[i] <= t {
                return self.anchor_frame[i] + (t - self.anchor_time[i]) * rate / clock::SEC;
            }
            i = (i + ANCHOR_CAP - 1) % ANCHOR_CAP;
        }
        let oldest = (self.anchor_next + ANCHOR_CAP - self.anchor_count) % ANCHOR_CAP;
        self.anchor_frame[oldest] - (self.anchor_time[oldest] - t) * rate / clock::SEC
    }

    fn last_end_time(&self) -> Option<i64> {
        if self.anchor_count == 0 {
            return None;
        }
        let last = (self.anchor_next + ANCHOR_CAP - 1) % ANCHOR_CAP;
        Some(
            self.anchor_time[last]
                + (self.written - self.anchor_frame[last]) * clock::SEC / (self.rate as i64),
        )
    }

    fn extract(&self, t0: i64, t1: i64) -> Option<(Vec<i16>, u32, u16)> {
        if self.ring.is_empty() || self.rate == 0 || self.channels == 0 {
            return None;
        }
        let rate = self.rate as i64;
        let n = (t1 - t0) * rate / clock::SEC;
        if n <= 0 || n > rate * 600 {
            return None;
        }
        let ch = self.channels as usize;
        let mut pcm = vec![0i16; (n as usize) * ch];
        if self.anchor_count == 0 {
            return Some((pcm, self.rate, self.channels));
        }

        let start = self.frame_at(t0);
        let oldest = (self.written - self.cap_frames as i64).max(0);
        let from = start.max(oldest);
        let to = (start + n).min(self.written);

        let mut f = from;
        while f < to {
            let idx = (f % self.cap_frames as i64) as usize;
            let run = ((to - f) as usize).min(self.cap_frames - idx);
            let src_off = idx * ch;
            let dst_off = ((f - start) as usize) * ch;
            let count = run * ch;
            pcm[dst_off..dst_off + count].copy_from_slice(&self.ring[src_off..src_off + count]);
            f += run as i64;
        }
        Some((pcm, self.rate, self.channels))
    }
}

/// Thread-safe QPC-anchored 16-bit PCM ring buffer (exact v1.0.9 sync math).
pub struct PcmRingBuffer {
    state: Mutex<RingState>,
}

impl PcmRingBuffer {
    pub fn new(rate: u32, channels: u16, keep_seconds: i32) -> Self {
        Self {
            state: Mutex::new(RingState::new(rate, channels, keep_seconds)),
        }
    }

    /// Creates an empty uninitialized buffer (configured once the audio device starts).
    pub fn uninitialized(keep_seconds: i32) -> Self {
        Self {
            state: Mutex::new(RingState {
                ring: Vec::new(),
                rate: 0,
                channels: 0,
                cap_frames: 0,
                keep_seconds: keep_seconds.max(1),
                written: 0,
                anchor_frame: vec![0i64; ANCHOR_CAP],
                anchor_time: vec![0i64; ANCHOR_CAP],
                anchor_count: 0,
                anchor_next: 0,
            }),
        }
    }

    pub fn reconfigure(&self, rate: u32, channels: u16) {
        self.state.lock().reconfigure(rate, channels);
    }

    /// Appends interleaved 16-bit PCM samples anchored at QPC timestamp `qpc`.
    pub fn append_pcm(&self, samples: &[i16], qpc: i64, flags: u32) {
        let mut st = self.state.lock();
        if st.channels == 0 {
            return;
        }
        let frames = samples.len() / (st.channels as usize);
        st.append_internal(Some(samples), frames, qpc, flags);
    }

    /// Appends `frames` of silence (or samples if `Some`) anchored at `qpc`.
    pub fn append_frames(&self, samples: Option<&[i16]>, frames: usize, qpc: i64, flags: u32) {
        self.state.lock().append_internal(samples, frames, qpc, flags);
    }

    pub fn last_end_time(&self) -> Option<i64> {
        self.state.lock().last_end_time()
    }

    pub fn extract(&self, t0: i64, t1: i64) -> Option<(Vec<i16>, u32, u16)> {
        self.state.lock().extract(t0, t1)
    }

    pub fn extract_segments(&self, segs: &[VideoSegment]) -> Option<(Vec<i16>, u32, u16)> {
        if segs.is_empty() {
            return None;
        }
        if segs.len() == 1 {
            return self.extract(segs[0].start_wall, segs[0].end_wall);
        }
        let mut parts: Vec<Vec<i16>> = Vec::with_capacity(segs.len());
        let mut rate = 0u32;
        let mut ch = 0u16;
        let mut total = 0usize;
        for seg in segs {
            let Some((p, r, c)) = self.extract(seg.start_wall, seg.end_wall) else {
                continue;
            };
            if p.is_empty() {
                continue;
            }
            if rate == 0 {
                rate = r;
                ch = c;
            } else if r != rate || c != ch {
                continue;
            }
            total += p.len();
            parts.push(p);
        }
        if parts.is_empty() || total == 0 {
            return None;
        }
        let mut out = Vec::with_capacity(total);
        for p in parts {
            out.extend_from_slice(&p);
        }
        Some((out, rate, ch))
    }
}

/// Records isolated per-friend voice tracks (48 kHz mono) directly from LiteClip Voice Calls
/// so every clip embeds unmixed `"Voice: <Name>"` sub-tracks with zero extra CPU!
pub struct VoiceTrackRecorder {
    keep_seconds: i32,
    tracks: Mutex<HashMap<String, Arc<PcmRingBuffer>>>,
}

impl VoiceTrackRecorder {
    pub fn new(keep_seconds: i32) -> Self {
        Self {
            keep_seconds: keep_seconds.max(10),
            tracks: Mutex::new(HashMap::new()),
        }
    }

    /// Pushes decoded 48 kHz mono 16-bit PCM from a remote voice call participant.
    pub fn push_speaker_pcm(&self, speaker_name: &str, pcm_48k_mono: &[i16], qpc_now: i64) {
        if speaker_name.trim().is_empty() || pcm_48k_mono.is_empty() {
            return;
        }
        let ring = {
            let mut map = self.tracks.lock();
            Arc::clone(
                map.entry(speaker_name.trim().to_string())
                    .or_insert_with(|| Arc::new(PcmRingBuffer::new(48_000, 1, self.keep_seconds))),
            )
        };
        ring.append_pcm(pcm_48k_mono, qpc_now, 0);
    }

    /// Extracts every friend who had non-silent audio during `segs`, returning `("Voice: <Name>", pcm, rate, channels)`.
    pub fn extract_active_tracks(
        &self,
        segs: &[VideoSegment],
    ) -> Vec<(String, Vec<i16>, u32, u16)> {
        if segs.is_empty() {
            return Vec::new();
        }
        let t0 = segs[0].start_wall;
        let snapshot: Vec<(String, Arc<PcmRingBuffer>)> = {
            let map = self.tracks.lock();
            let mut entries: Vec<_> = map.iter().map(|(k, v)| (k.clone(), Arc::clone(v))).collect();
            entries.sort_by(|a, b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()));
            entries
        };

        let mut out = Vec::new();
        for (name, ring) in snapshot {
            let Some(last_end) = ring.last_end_time() else {
                continue;
            };
            if last_end < t0 {
                continue;
            }
            let Some((pcm, rate, ch)) = ring.extract_segments(segs) else {
                continue;
            };
            if pcm.iter().any(|&s| s != 0) {
                out.push((format!("Voice: {name}"), pcm, rate, ch));
            }
        }
        out
    }

    /// Drops buffered voice tracks (e.g. when leaving a voice channel).
    pub fn clear(&self) {
        self.tracks.lock().clear();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioKind {
    Game,
    Discord,
    Mic,
}

impl AudioKind {
    pub fn label(self) -> &'static str {
        match self {
            AudioKind::Game => "Game audio",
            AudioKind::Discord => "Discord audio",
            AudioKind::Mic => "Mic",
        }
    }
}

/// Captures one Windows WASAPI audio source (`Game`, `Discord`, or `Mic`) into a QPC-anchored `PcmRingBuffer`.
pub struct AudioCapture {
    kind: AudioKind,
    separate_discord: bool,
    ring: Arc<PcmRingBuffer>,
    stop: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl AudioCapture {
    pub fn new(kind: AudioKind, keep_seconds: i32, separate_discord: bool) -> Self {
        Self {
            kind,
            separate_discord,
            ring: Arc::new(PcmRingBuffer::uninitialized(keep_seconds)),
            stop: Arc::new(AtomicBool::new(false)),
            thread: Mutex::new(None),
        }
    }

    /// Direct access to the underlying PCM ring buffer (useful for testing & diagnostics).
    pub fn ring(&self) -> &Arc<PcmRingBuffer> {
        &self.ring
    }

    pub fn start(&self) {
        let mut slot = self.thread.lock();
        if slot.is_some() {
            return;
        }
        self.stop.store(false, Ordering::Release);
        #[cfg(windows)]
        {
            let kind = self.kind;
            let separate_discord = self.separate_discord;
            let ring = Arc::clone(&self.ring);
            let stop = Arc::clone(&self.stop);
            let handle = std::thread::Builder::new()
                .name(format!("liteclip-{}", kind.label()))
                .spawn(move || wasapi::run(kind, separate_discord, ring, stop))
                .ok();
            *slot = handle;
        }
    }

    pub fn extract(&self, t0: i64, t1: i64) -> Option<(Vec<i16>, u32, u16)> {
        if self.kind == AudioKind::Discord {
            let last_end = self.ring.last_end_time()?;
            if last_end < t0 {
                return None;
            }
        }
        self.ring.extract(t0, t1)
    }

    pub fn extract_segments(&self, segs: &[VideoSegment]) -> Option<(Vec<i16>, u32, u16)> {
        if segs.is_empty() {
            return None;
        }
        if self.kind == AudioKind::Discord {
            let last_end = self.ring.last_end_time()?;
            if last_end < segs[0].start_wall {
                return None;
            }
        }
        self.ring.extract_segments(segs)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.thread.lock().take() {
            let _ = h.join();
        }
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(windows)]
mod wasapi {
    use super::{AudioKind, BUFFERFLAG_SILENT, PcmRingBuffer};
    use crate::{clock, win32};
    use parking_lot::{Condvar, Mutex};
    use std::mem::size_of;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    use windows::Win32::Media::Audio::{
        AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, AUDIOCLIENT_ACTIVATION_PARAMS,
        AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync,
        IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
        IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
        IMMDeviceEnumerator, MMDeviceEnumerator, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, WAVEFORMATEX, eCapture, eConsole,
        eRender,
    };
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize, IAgileObject, IAgileObject_Impl,
    };
    use windows::core::{GUID, HRESULT, Interface, Ref, Result as WinResult, implement, w};

    const FLOAT_SUBTYPE: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

    const DISCORD_EXES: &[&str] = &[
        "Discord.exe",
        "DiscordPTB.exe",
        "DiscordCanary.exe",
        "Vesktop.exe",
    ];
    const LOOPBACK_RATE: u32 = 48_000;
    const LOOPBACK_CHANNELS: u16 = 2;

    static PROCESS_LOOPBACK_UNSUPPORTED: AtomicBool = AtomicBool::new(false);

    fn find_discord_pid() -> u32 {
        win32::find_process_tree_root(DISCORD_EXES)
    }

    fn sleep_interruptible(stop: &AtomicBool, ms: u64) {
        let mut left = ms;
        while left > 0 && !stop.load(Ordering::Acquire) {
            let chunk = left.min(100);
            std::thread::sleep(Duration::from_millis(chunk));
            left -= chunk;
        }
    }

    fn is_unsupported_hr(hr: i32) -> bool {
        matches!(
            hr as u32,
            0x8000_4001 | 0x8007_0057 | 0x8007_0032 | 0x8000_4002
        )
    }

    #[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
    struct ActivationHandler {
        gate: Arc<(Mutex<Option<(i32, Option<IAudioClient>)>>, Condvar)>,
    }

    impl IAgileObject_Impl for ActivationHandler_Impl {}

    impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationHandler_Impl {
        fn ActivateCompleted(
            &self,
            operation: Ref<'_, IActivateAudioInterfaceAsyncOperation>,
        ) -> WinResult<()> {
            let mut activate_hr = HRESULT(0);
            let mut unk = None;
            let result = if let Some(op) = operation.as_ref() {
                unsafe { op.GetActivateResult(&mut activate_hr, &mut unk) }
            } else {
                Err(windows::core::Error::from(HRESULT(-1)))
            };

            let outcome = match result {
                Ok(()) => {
                    let client = unk.and_then(|u| u.cast::<IAudioClient>().ok());
                    (activate_hr.0, client)
                }
                Err(e) => (e.code().0, None),
            };
            let (lock, cvar) = &*self.gate;
            *lock.lock() = Some(outcome);
            cvar.notify_all();
            Ok(())
        }
    }

    fn convert_to_i16(
        data: *const u8,
        samples: usize,
        bits: u16,
        is_float: bool,
        out: &mut Vec<i16>,
    ) {
        out.resize(samples, 0);
        if data.is_null() || samples == 0 {
            out.fill(0);
            return;
        }
        unsafe {
            if is_float && bits == 32 {
                let src = std::slice::from_raw_parts(data as *const f32, samples);
                for (dst, &s) in out.iter_mut().zip(src.iter()) {
                    let v = s * 32767.0;
                    *dst = if !v.is_finite() {
                        0
                    } else {
                        v.clamp(-32768.0, 32767.0) as i16
                    };
                }
            } else if bits == 16 {
                let src = std::slice::from_raw_parts(data as *const i16, samples);
                out.copy_from_slice(src);
            } else if bits == 32 {
                let src = std::slice::from_raw_parts(data as *const i32, samples);
                for (dst, &s) in out.iter_mut().zip(src.iter()) {
                    *dst = (s >> 16) as i16;
                }
            } else if bits == 24 {
                let src = std::slice::from_raw_parts(data, samples * 3);
                for (i, dst) in out.iter_mut().enumerate() {
                    let lo = src[i * 3 + 1] as u16;
                    let hi = src[i * 3 + 2] as u16;
                    *dst = (lo | (hi << 8)) as i16;
                }
            } else {
                out.fill(0);
            }
        }
    }

    fn drain_packets(
        cap: &IAudioCaptureClient,
        ring: &PcmRingBuffer,
        channels: u16,
        bits: u16,
        is_float: bool,
        tmp: &mut Vec<i16>,
    ) -> WinResult<()> {
        unsafe {
            let mut packet = cap.GetNextPacketSize()?;
            while packet > 0 {
                let mut data_ptr = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                let mut qpc = 0u64;
                cap.GetBuffer(&mut data_ptr, &mut frames, &mut flags, None, Some(&mut qpc))?;
                let frames_usize = frames as usize;
                let silent = (flags & BUFFERFLAG_SILENT) != 0 || data_ptr.is_null();
                if silent {
                    ring.append_frames(None, frames_usize, qpc as i64, flags);
                } else {
                    convert_to_i16(
                        data_ptr,
                        frames_usize * (channels as usize),
                        bits,
                        is_float,
                        tmp,
                    );
                    ring.append_frames(Some(tmp), frames_usize, qpc as i64, flags);
                }
                cap.ReleaseBuffer(frames)?;
                packet = cap.GetNextPacketSize()?;
            }
        }
        Ok(())
    }

    fn process_loopback_session(
        kind: AudioKind,
        target_pid: u32,
        include: bool,
        ring: &PcmRingBuffer,
        stop: &AtomicBool,
    ) -> Result<bool, String> {
        let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: target_pid,
                    ProcessLoopbackMode: if include {
                        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
                    } else {
                        PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE
                    },
                },
            },
        };

        // Construct VT_BLOB PROPVARIANT pointing to `params` (matches C# 24-byte layout on x64).
        #[repr(C)]
        struct RawBlobPropVariant {
            vt: u16,
            r1: u16,
            r2: u16,
            r3: u16,
            cb_size: u32,
            _pad: u32,
            p_blob_data: *mut u8,
        }
        let raw_pv = RawBlobPropVariant {
            vt: 65, // VT_BLOB
            r1: 0,
            r2: 0,
            r3: 0,
            cb_size: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
            _pad: 0,
            p_blob_data: (&mut params as *mut AUDIOCLIENT_ACTIVATION_PARAMS).cast(),
        };

        let gate = Arc::new((Mutex::new(None), Condvar::new()));
        let handler: IActivateAudioInterfaceCompletionHandler = ActivationHandler {
            gate: Arc::clone(&gate),
        }
        .into();

        let _op = unsafe {
            let pv_ptr = &raw_pv as *const RawBlobPropVariant as *const PROPVARIANT;
            match ActivateAudioInterfaceAsync(
                w!("VAD\\Process_Loopback"),
                &IAudioClient::IID,
                Some(pv_ptr),
                &handler,
            ) {
                Ok(op) => op,
                Err(e) => {
                    let hr = e.code().0;
                    if is_unsupported_hr(hr) {
                        PROCESS_LOOPBACK_UNSUPPORTED.store(true, Ordering::Relaxed);
                        tracing::info!("{}: process loopback unavailable (0x{:08X})", kind.label(), hr);
                        return Ok(false);
                    }
                    return Err(format!("ActivateAudioInterfaceAsync failed: {e}"));
                }
            }
        };

        let mut waited = 0u32;
        let outcome = loop {
            let (lock, cvar) = &*gate;
            let mut guard = lock.lock();
            if let Some(res) = guard.take() {
                break res;
            }
            if stop.load(Ordering::Acquire) {
                return Ok(false);
            }
            if waited >= 5000 {
                tracing::warn!("{}: process loopback activation timed out", kind.label());
                return Ok(false);
            }
            let _ = cvar.wait_for(&mut guard, Duration::from_millis(100));
            waited += 100;
        };

        let (hr, client_opt) = outcome;
        if is_unsupported_hr(hr) || hr as u32 == 0x8007_0490 {
            if is_unsupported_hr(hr) || find_discord_pid() == target_pid {
                PROCESS_LOOPBACK_UNSUPPORTED.store(true, Ordering::Relaxed);
            }
            tracing::info!(
                "{}: process loopback result 0x{:08X}, falling back",
                kind.label(),
                hr
            );
            return Ok(false);
        }
        if hr < 0 {
            return Err(format!("ProcessLoopback Activate failed (0x{:08X})", hr));
        }
        let Some(client) = client_opt else {
            return Err("ProcessLoopback returned no IAudioClient".into());
        };

        let fmt = WAVEFORMATEX {
            wFormatTag: 1, // WAVE_FORMAT_PCM
            nChannels: LOOPBACK_CHANNELS,
            nSamplesPerSec: LOOPBACK_RATE,
            nAvgBytesPerSec: LOOPBACK_RATE * (LOOPBACK_CHANNELS as u32) * 2,
            nBlockAlign: LOOPBACK_CHANNELS * 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        unsafe {
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK,
                    2_000_000,
                    0,
                    &fmt,
                    None,
                )
                .map_err(|e| format!("Initialize failed: {e}"))?;
            let cap: IAudioCaptureClient = client
                .GetService()
                .map_err(|e| format!("GetService failed: {e}"))?;
            ring.reconfigure(LOOPBACK_RATE, LOOPBACK_CHANNELS);
            client.Start().map_err(|e| format!("Start failed: {e}"))?;
            tracing::info!(
                "{}: recording {} Hz, {} ch, 16-bit ({} Discord PID {})",
                kind.label(),
                LOOPBACK_RATE,
                LOOPBACK_CHANNELS,
                if include { "only" } else { "excluding" },
                target_pid
            );

            let mut tmp = Vec::new();
            let mut tick = 0u32;
            while !stop.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(10));
                if let Err(e) =
                    drain_packets(&cap, ring, LOOPBACK_CHANNELS, 16, false, &mut tmp)
                {
                    let _ = client.Stop();
                    return Err(format!("capture error: {e}"));
                }
                tick += 1;
                if tick >= 150 {
                    tick = 0;
                    if find_discord_pid() != target_pid {
                        tracing::info!("{}: Discord process changed", kind.label());
                        break;
                    }
                }
            }
            let _ = client.Stop();
        }
        Ok(true)
    }

    fn default_device_id(en: &IMMDeviceEnumerator, loopback: bool) -> Option<String> {
        unsafe {
            let dev = en
                .GetDefaultAudioEndpoint(if loopback { eRender } else { eCapture }, eConsole)
                .ok()?;
            let id = dev.GetId().ok()?;
            let s = id.to_string().ok();
            CoTaskMemFree(Some(id.0 as *const _));
            s
        }
    }

    fn device_session(
        kind: AudioKind,
        separate_discord: bool,
        ring: &PcmRingBuffer,
        stop: &AtomicBool,
    ) -> Result<(), String> {
        let loopback = kind != AudioKind::Mic;
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|e| format!("MMDeviceEnumerator failed: {e}"))?;
            let dev = en
                .GetDefaultAudioEndpoint(if loopback { eRender } else { eCapture }, eConsole)
                .map_err(|e| {
                    format!(
                        "Finding {} failed: {e}",
                        if loopback { "speakers" } else { "microphone" }
                    )
                })?;
            let dev_id_pwstr = dev.GetId().map_err(|e| format!("GetId failed: {e}"))?;
            let dev_id = dev_id_pwstr.to_string().unwrap_or_default();
            CoTaskMemFree(Some(dev_id_pwstr.0 as *const _));

            let client: IAudioClient = dev
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("Activate failed: {e}"))?;
            let fmt_ptr = client
                .GetMixFormat()
                .map_err(|e| format!("GetMixFormat failed: {e}"))?;

            let (rate, channels, bits, is_float) = {
                let wf = &*fmt_ptr;
                let tag = wf.wFormatTag;
                let ch = wf.nChannels;
                let r = wf.nSamplesPerSec;
                let b = wf.wBitsPerSample;
                let mut flt = tag == 3;
                if tag == 0xFFFE {
                    let sub_ptr = (fmt_ptr as *const u8).add(24) as *const GUID;
                    flt = std::ptr::read_unaligned(sub_ptr) == FLOAT_SUBTYPE;
                }
                let flags = if loopback {
                    AUDCLNT_STREAMFLAGS_LOOPBACK
                } else {
                    0
                };
                let init_res = client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    flags,
                    2_000_000,
                    0,
                    fmt_ptr,
                    None,
                );
                CoTaskMemFree(Some(fmt_ptr as *const _));
                init_res.map_err(|e| format!("Initialize failed: {e}"))?;
                (r, ch, b, flt)
            };

            let cap: IAudioCaptureClient = client
                .GetService()
                .map_err(|e| format!("GetService failed: {e}"))?;
            ring.reconfigure(rate, channels);
            client.Start().map_err(|e| format!("Start failed: {e}"))?;
            tracing::info!(
                "{}: recording {} Hz, {} ch, {}-bit{}",
                kind.label(),
                rate,
                channels,
                bits,
                if is_float { " float" } else { "" }
            );

            let mut tmp = Vec::new();
            let mut tick = 0u32;
            while !stop.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(10));
                if let Err(e) = drain_packets(&cap, ring, channels, bits, is_float, &mut tmp) {
                    let _ = client.Stop();
                    return Err(format!("capture error: {e}"));
                }
                tick += 1;
                if tick >= 150 {
                    tick = 0;
                    if default_device_id(&en, loopback).as_deref() != Some(dev_id.as_str()) {
                        tracing::info!("{}: default device changed", kind.label());
                        break;
                    }
                    if kind == AudioKind::Game
                        && separate_discord
                        && !PROCESS_LOOPBACK_UNSUPPORTED.load(Ordering::Relaxed)
                        && find_discord_pid() != 0
                    {
                        tracing::info!("{}: Discord started, switching to exclude Discord", kind.label());
                        break;
                    }
                }
            }
            let _ = client.Stop();
        }
        Ok(())
    }

    pub fn run(
        kind: AudioKind,
        separate_discord: bool,
        ring: Arc<PcmRingBuffer>,
        stop: Arc<AtomicBool>,
    ) {
        if win32::windows_build() < 20348 {
            PROCESS_LOOPBACK_UNSUPPORTED.store(true, Ordering::Relaxed);
        }
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let mut wait_ms = 1000u64;
        let mut last_err = String::new();

        while !stop.load(Ordering::Acquire) {
            if kind == AudioKind::Discord {
                if PROCESS_LOOPBACK_UNSUPPORTED.load(Ordering::Relaxed) {
                    sleep_interruptible(&stop, 2000);
                    continue;
                }
                if find_discord_pid() == 0 {
                    sleep_interruptible(&stop, 1500);
                    continue;
                }
            }

            let started = clock::now();
            let res: Result<(), String> = match kind {
                AudioKind::Discord => {
                    let pid = find_discord_pid();
                    if pid != 0 {
                        process_loopback_session(kind, pid, true, &ring, &stop).map(|_| ())
                    } else {
                        Ok(())
                    }
                }
                AudioKind::Game
                    if separate_discord
                        && !PROCESS_LOOPBACK_UNSUPPORTED.load(Ordering::Relaxed) =>
                {
                    let pid = find_discord_pid();
                    if pid != 0 {
                        match process_loopback_session(kind, pid, false, &ring, &stop) {
                            Ok(true) => Ok(()),
                            Ok(false) => {
                                if !stop.load(Ordering::Acquire) {
                                    device_session(kind, separate_discord, &ring, &stop)
                                } else {
                                    Ok(())
                                }
                            }
                            Err(e) => Err(e),
                        }
                    } else {
                        device_session(kind, separate_discord, &ring, &stop)
                    }
                }
                _ => device_session(kind, separate_discord, &ring, &stop),
            };

            match res {
                Ok(()) => {
                    last_err.clear();
                    wait_ms = 300;
                }
                Err(e) => {
                    if e != last_err {
                        tracing::warn!("{}: {}", kind.label(), e);
                        last_err = e;
                    }
                    wait_ms = if clock::now() - started > 10 * clock::SEC {
                        1000
                    } else {
                        (wait_ms * 2).min(5000)
                    };
                }
            }
            sleep_interruptible(&stop, wait_ms);
        }

        unsafe {
            CoUninitialize();
        }
    }
}
