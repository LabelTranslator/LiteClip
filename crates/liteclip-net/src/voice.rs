use std::collections::{HashMap, VecDeque};
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc as std_mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use liteclip_protocol::{ClientEvent, VoicePacket, VoicePacketKind, VoiceParticipant};
use parking_lot::Mutex;
use tracing::{debug, info, warn};

use crate::client::WsHandle;
use crate::dsp::{
    AEC_FRAME_SAMPLES, AcousticEchoCanceller, ActiveChannelDownmixer, AutomaticGainControl,
    HighPassFilter, JitterBuffer, JitterPop, OPUS_FRAME_SAMPLES, OpusVoiceDecoder,
    OpusVoiceEncoder, SimpleResampler, VOICE_SAMPLE_RATE, VoiceActivityDetector,
    VoiceNoiseSuppressor, apply_gain_in_place, compute_rms_and_db, soft_limit,
};

/// Callback receiving every decoded 20ms remote speaker frame `(speaker_name, pcm_48k_mono_960, qpc_now)`
/// for isolated multi-track clip recording.
pub type RemoteAudioSink = Arc<dyn Fn(&str, &[i16], i64) + Send + Sync>;

/// Monotonic timestamp callback (e.g., `liteclip_core::clock::now`).
pub type ClockNowFn = Arc<dyn Fn() -> i64 + Send + Sync>;

/// Active transport path carrying voice frames to/from the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceTransportMode {
    Connecting,
    Udp,
    WebSocket,
}

/// User-configurable voice engine settings.
#[derive(Debug, Clone)]
pub struct VoiceSettings {
    pub noise_suppression: bool,
    pub echo_cancellation: bool,
    pub auto_gain_control: bool,
    pub input_gain: f32,
    pub vad_threshold_db: f32,
    pub push_to_talk: bool,
    pub ptt_active: bool,
    pub muted: bool,
    pub deafened: bool,
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub master_volume: f32,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            noise_suppression: true,
            echo_cancellation: true,
            auto_gain_control: true,
            input_gain: 1.0,
            vad_threshold_db: -50.0,
            push_to_talk: false,
            ptt_active: false,
            muted: false,
            deafened: false,
            input_device: None,
            output_device: None,
            master_volume: 1.0,
        }
    }
}

/// Live voice state of a remote participant in the active voice room.
#[derive(Debug, Clone)]
pub struct PeerVoiceState {
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub avatar_color: String,
    pub avatar_url: Option<String>,
    pub speaker_id: u32,
    pub volume: f32,
    pub local_muted: bool,
    pub remote_muted: bool,
    pub remote_deafened: bool,
    pub speaking: bool,
    pub rms_level: f32,
}

impl PeerVoiceState {
    fn label(&self) -> &str {
        if !self.display_name.trim().is_empty() {
            &self.display_name
        } else {
            &self.username
        }
    }
}

/// Snapshot of current voice engine status for UI rendering.
#[derive(Debug, Clone)]
pub struct VoiceStatusSnapshot {
    pub connected: bool,
    pub channel_id: Option<String>,
    pub transport: VoiceTransportMode,
    pub ping_ms: Option<u32>,
    pub local_speaking: bool,
    pub local_rms: f32,
    pub muted: bool,
    pub deafened: bool,
    pub peers: Vec<PeerVoiceState>,
}

/// List available OS audio input (microphone) device names.
pub fn list_input_devices() -> Vec<String> {
    let host = cpal::default_host();
    let Ok(devices) = host.input_devices() else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for dev in devices {
        if let Ok(name) = dev.name()
            && !name.is_empty()
            && !names.contains(&name)
        {
            names.push(name);
        }
    }
    names
}

/// List available OS audio output (speaker/headset) device names.
pub fn list_output_devices() -> Vec<String> {
    let host = cpal::default_host();
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for dev in devices {
        if let Ok(name) = dev.name()
            && !name.is_empty()
            && !names.contains(&name)
        {
            names.push(name);
        }
    }
    names
}

struct SpeakerRxPipeline {
    jitter: JitterBuffer,
    decoder: OpusVoiceDecoder,
    rx_agc: AutomaticGainControl,
}

impl SpeakerRxPipeline {
    fn new() -> Option<Self> {
        let decoder = OpusVoiceDecoder::new().ok()?;
        Some(Self {
            jitter: JitterBuffer::new(),
            decoder,
            rx_agc: AutomaticGainControl::for_remote_speaker(),
        })
    }
}

#[derive(Default)]
struct PeersState {
    by_user_id: HashMap<String, PeerVoiceState>,
    speaker_to_user: HashMap<u32, String>,
    /// Persisted local preferences `(volume, local_muted)` keyed by `user_id`.
    local_prefs: HashMap<String, (f32, bool)>,
}

impl PeersState {
    fn upsert(&mut self, p: VoiceParticipant, my_speaker_id: u32) {
        if my_speaker_id != 0 && p.speaker_id == my_speaker_id {
            return;
        }
        let (volume, local_muted) = self
            .local_prefs
            .get(&p.user_id)
            .copied()
            .unwrap_or((1.0, false));

        if let Some(existing) = self.by_user_id.get_mut(&p.user_id) {
            if existing.speaker_id != p.speaker_id {
                self.speaker_to_user.remove(&existing.speaker_id);
            }
            existing.username = p.username;
            existing.display_name = p.display_name;
            existing.avatar_color = p.avatar_color;
            existing.avatar_url = p.avatar_url;
            existing.speaker_id = p.speaker_id;
            existing.remote_muted = p.muted;
            existing.remote_deafened = p.deafened;
            existing.volume = volume;
            existing.local_muted = local_muted;
            self.speaker_to_user
                .insert(p.speaker_id, existing.user_id.clone());
        } else {
            self.speaker_to_user.insert(p.speaker_id, p.user_id.clone());
            self.by_user_id.insert(
                p.user_id.clone(),
                PeerVoiceState {
                    user_id: p.user_id,
                    username: p.username,
                    display_name: p.display_name,
                    avatar_color: p.avatar_color,
                    avatar_url: p.avatar_url,
                    speaker_id: p.speaker_id,
                    volume,
                    local_muted,
                    remote_muted: p.muted,
                    remote_deafened: p.deafened,
                    speaking: p.speaking,
                    rms_level: 0.0,
                },
            );
        }
    }

    fn remove(&mut self, user_id: &str, speaker_id: u32) -> Option<u32> {
        let removed_speaker = self
            .by_user_id
            .remove(user_id)
            .map(|p| p.speaker_id)
            .or_else(|| (speaker_id != 0).then_some(speaker_id));
        if let Some(sid) = removed_speaker {
            self.speaker_to_user.remove(&sid);
        }
        if speaker_id != 0 {
            self.speaker_to_user.remove(&speaker_id);
        }
        removed_speaker
    }
}

struct TransportState {
    mode: VoiceTransportMode,
    ping_ms: Option<u32>,
    last_udp_ack: Option<Instant>,
    joined_at: Option<Instant>,
}

impl Default for TransportState {
    fn default() -> Self {
        Self {
            mode: VoiceTransportMode::Connecting,
            ping_ms: None,
            last_udp_ack: None,
            joined_at: None,
        }
    }
}

enum AudioDeviceCmd {
    RebuildInput(Option<String>),
    RebuildOutput(Option<String>),
    Shutdown,
}

struct VoiceShared {
    settings: Mutex<VoiceSettings>,
    remote_sink: Mutex<Option<RemoteAudioSink>>,
    clock_now: ClockNowFn,
    transport: Mutex<TransportState>,
    local_meter: Mutex<(bool, f32)>,
    peers: Mutex<PeersState>,
    rx_pipelines: Mutex<HashMap<u32, SpeakerRxPipeline>>,
    playback_ring: Mutex<VecDeque<i16>>,
    aec_render_ring: Mutex<VecDeque<[f32; AEC_FRAME_SAMPLES]>>,
    my_speaker_id: Mutex<u32>,
    channel_id: Mutex<Option<String>>,
    ws_handle: Mutex<Option<WsHandle>>,
}

struct ActiveSession {
    stop_flag: Arc<AtomicBool>,
    audio_cmd_tx: std_mpsc::Sender<AudioDeviceCmd>,
    threads: Vec<JoinHandle<()>>,
}

/// Real-time low-latency VoIP voice engine with RNNoise, VAD, Opus (48 kHz mono),
/// UDP + automatic WebSocket fallback, per-peer mixing, and isolated speaker clip feeds.
pub struct VoiceEngine {
    shared: Arc<VoiceShared>,
    session: Mutex<Option<ActiveSession>>,
}

impl VoiceEngine {
    pub fn new(clock_now: ClockNowFn, remote_sink: Option<RemoteAudioSink>) -> Self {
        Self::with_settings(VoiceSettings::default(), clock_now, remote_sink)
    }

    pub fn with_settings(
        settings: VoiceSettings,
        clock_now: ClockNowFn,
        remote_sink: Option<RemoteAudioSink>,
    ) -> Self {
        Self {
            shared: Arc::new(VoiceShared {
                settings: Mutex::new(settings),
                remote_sink: Mutex::new(remote_sink),
                clock_now,
                transport: Mutex::new(TransportState::default()),
                local_meter: Mutex::new((false, 0.0)),
                peers: Mutex::new(PeersState::default()),
                rx_pipelines: Mutex::new(HashMap::new()),
                playback_ring: Mutex::new(VecDeque::with_capacity(OPUS_FRAME_SAMPLES * 6)),
                aec_render_ring: Mutex::new(VecDeque::with_capacity(48)),
                my_speaker_id: Mutex::new(0),
                channel_id: Mutex::new(None),
                ws_handle: Mutex::new(None),
            }),
            session: Mutex::new(None),
        }
    }

    pub fn list_input_devices() -> Vec<String> {
        list_input_devices()
    }

    pub fn list_output_devices() -> Vec<String> {
        list_output_devices()
    }

    pub fn set_remote_audio_sink(&self, sink: Option<RemoteAudioSink>) {
        *self.shared.remote_sink.lock() = sink;
    }

    pub fn settings(&self) -> VoiceSettings {
        self.shared.settings.lock().clone()
    }

    /// Join a voice room, starting audio capture/playback, 20ms mixer, and UDP+WS transport.
    #[allow(clippy::too_many_arguments)]
    pub fn join_room(
        &self,
        server_host: String,
        udp_port: u16,
        channel_id: String,
        my_speaker_id: u32,
        udp_token: u64,
        initial_participants: Vec<VoiceParticipant>,
        ws_handle: WsHandle,
    ) {
        self.leave_room();

        *self.shared.my_speaker_id.lock() = my_speaker_id;
        *self.shared.channel_id.lock() = Some(channel_id.clone());
        *self.shared.ws_handle.lock() = Some(ws_handle.clone());
        *self.shared.local_meter.lock() = (false, 0.0);
        self.shared.playback_ring.lock().clear();
        self.shared.rx_pipelines.lock().clear();

        {
            let mut peers = self.shared.peers.lock();
            peers.by_user_id.clear();
            peers.speaker_to_user.clear();
            for p in initial_participants {
                peers.upsert(p, my_speaker_id);
            }
        }

        // Bind UDP socket only for non-HTTPS (direct LAN/Tailscale) servers.
        // Public HTTPS servers (e.g., Cloudflare Tunnel) carry voice over WebSocket binary frames
        // immediately with zero startup delay and live WS ping RTT!
        let use_ws_only = server_host.trim().to_ascii_lowercase().starts_with("https://")
            || server_host.trim().to_ascii_lowercase().starts_with("wss://");
        let udp_socket: Option<Arc<UdpSocket>> = if !use_ws_only && udp_port > 0 {
            bind_udp_socket(&server_host, udp_port)
        } else {
            None
        };

        {
            let mut tr = self.shared.transport.lock();
            tr.mode = if udp_socket.is_some() {
                VoiceTransportMode::Connecting
            } else {
                VoiceTransportMode::WebSocket
            };
            tr.ping_ms = None;
            tr.last_udp_ack = None;
            tr.joined_at = Some(Instant::now());
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        let (cap_tx, cap_rx) = std_mpsc::sync_channel::<Vec<i16>>(32);
        let (audio_cmd_tx, audio_cmd_rx) = std_mpsc::channel::<AudioDeviceCmd>();

        let mut threads = Vec::with_capacity(4);

        // 1. Audio hardware owner thread (keeps !Send cpal::Stream alive on its creator thread).
        {
            let shared = Arc::clone(&self.shared);
            let init_in = shared.settings.lock().input_device.clone();
            let init_out = shared.settings.lock().output_device.clone();
            if let Ok(handle) = thread::Builder::new()
                .name("liteclip-voice-cpal".into())
                .spawn(move || {
                    audio_device_owner_loop(shared, cap_tx, audio_cmd_rx, init_in, init_out);
                })
            {
                threads.push(handle);
            }
        }

        // 2. Capture DSP + Opus encode + TX thread.
        {
            let shared = Arc::clone(&self.shared);
            let stop = Arc::clone(&stop_flag);
            let udp = udp_socket.clone();
            let ws = ws_handle.clone();
            if let Ok(handle) = thread::Builder::new()
                .name("liteclip-voice-tx".into())
                .spawn(move || {
                    capture_tx_loop(shared, stop, cap_rx, udp, ws, my_speaker_id, udp_token);
                })
            {
                threads.push(handle);
            }
        }

        // 3. 20ms JitterBuffer -> Opus decode -> RemoteAudioSink -> Playback Mixer thread.
        {
            let shared = Arc::clone(&self.shared);
            let stop = Arc::clone(&stop_flag);
            if let Ok(handle) = thread::Builder::new()
                .name("liteclip-voice-mixer".into())
                .spawn(move || {
                    mixer_playout_loop(shared, stop);
                })
            {
                threads.push(handle);
            }
        }

        // 4. UDP recv + keepalive + automatic WS fallback thread (or pure WS keepalive loop for HTTPS/Cloudflare).
        if let Some(udp) = udp_socket {
            let shared = Arc::clone(&self.shared);
            let stop = Arc::clone(&stop_flag);
            let ws = ws_handle.clone();
            if let Ok(handle) = thread::Builder::new()
                .name("liteclip-voice-udp".into())
                .spawn(move || {
                    udp_io_loop(shared, stop, udp, ws, udp_token);
                })
            {
                threads.push(handle);
            }
        } else {
            let stop = Arc::clone(&stop_flag);
            let ws = ws_handle.clone();
            if let Ok(handle) = thread::Builder::new()
                .name("liteclip-voice-wska".into())
                .spawn(move || {
                    ws_keepalive_loop(stop, ws, udp_token);
                })
            {
                threads.push(handle);
            }
        }

        *self.session.lock() = Some(ActiveSession {
            stop_flag,
            audio_cmd_tx,
            threads,
        });

        info!(
            channel_id = %channel_id,
            my_speaker_id,
            udp_port,
            "VoiceEngine joined room"
        );
    }

    /// Leave the active voice room and cleanly tear down streams and threads.
    pub fn leave_room(&self) {
        let active = self.session.lock().take();
        if let Some(session) = active {
            session.stop_flag.store(true, Ordering::SeqCst);
            let _ = session.audio_cmd_tx.send(AudioDeviceCmd::Shutdown);
            for handle in session.threads {
                let _ = handle.join();
            }
        }

        *self.shared.channel_id.lock() = None;
        *self.shared.ws_handle.lock() = None;
        *self.shared.my_speaker_id.lock() = 0;
        *self.shared.local_meter.lock() = (false, 0.0);
        *self.shared.transport.lock() = TransportState::default();
        self.shared.rx_pipelines.lock().clear();
        self.shared.playback_ring.lock().clear();
        {
            let mut peers = self.shared.peers.lock();
            peers.by_user_id.clear();
            peers.speaker_to_user.clear();
        }
    }

    /// Feed a raw binary voice packet received over WebSocket fallback into the voice engine.
    pub fn feed_ws_voice_packet(&self, bytes: &[u8]) {
        match VoicePacket::decode(bytes) {
            Ok(pkt) => handle_incoming_voice_packet(&self.shared, pkt, false),
            Err(err) => debug!(error = %err, "ignored malformed WS voice packet"),
        }
    }

    pub fn update_participants(&self, participants: Vec<VoiceParticipant>) {
        let my_id = *self.shared.my_speaker_id.lock();
        let mut peers = self.shared.peers.lock();
        let mut valid_speakers = Vec::with_capacity(participants.len());

        peers.by_user_id.clear();
        peers.speaker_to_user.clear();
        for p in participants {
            if my_id == 0 || p.speaker_id != my_id {
                valid_speakers.push(p.speaker_id);
                peers.upsert(p, my_id);
            }
        }
        drop(peers);

        let mut rx = self.shared.rx_pipelines.lock();
        rx.retain(|sid, _| valid_speakers.contains(sid));
    }

    pub fn peer_joined(&self, participant: VoiceParticipant) {
        let my_id = *self.shared.my_speaker_id.lock();
        self.shared.peers.lock().upsert(participant, my_id);
    }

    pub fn peer_left(&self, user_id: &str, speaker_id: u32) {
        let removed_sid = self.shared.peers.lock().remove(user_id, speaker_id);
        let mut rx = self.shared.rx_pipelines.lock();
        if let Some(sid) = removed_sid {
            rx.remove(&sid);
        }
        if speaker_id != 0 {
            rx.remove(&speaker_id);
        }
    }

    pub fn peer_updated(&self, participant: VoiceParticipant) {
        let my_id = *self.shared.my_speaker_id.lock();
        self.shared.peers.lock().upsert(participant, my_id);
    }

    pub fn set_peer_volume(&self, user_id: &str, vol: f32) {
        let clamped = vol.clamp(0.0, 3.0);
        let mut peers = self.shared.peers.lock();
        let entry = peers
            .local_prefs
            .entry(user_id.to_string())
            .or_insert((1.0, false));
        entry.0 = clamped;
        if let Some(p) = peers.by_user_id.get_mut(user_id) {
            p.volume = clamped;
        }
    }

    pub fn set_peer_muted(&self, user_id: &str, muted: bool) {
        let mut peers = self.shared.peers.lock();
        let entry = peers
            .local_prefs
            .entry(user_id.to_string())
            .or_insert((1.0, false));
        entry.1 = muted;
        if let Some(p) = peers.by_user_id.get_mut(user_id) {
            p.local_muted = muted;
        }
    }

    pub fn set_muted(&self, muted: bool) {
        let deafened = {
            let mut s = self.shared.settings.lock();
            s.muted = muted;
            s.deafened
        };
        self.send_voice_state_update(muted, deafened);
    }

    pub fn set_deafened(&self, deafened: bool) {
        let muted = {
            let mut s = self.shared.settings.lock();
            s.deafened = deafened;
            s.muted
        };
        self.send_voice_state_update(muted, deafened);
    }

    pub fn set_noise_suppression(&self, enabled: bool) {
        self.shared.settings.lock().noise_suppression = enabled;
    }

    pub fn set_echo_cancellation(&self, enabled: bool) {
        self.shared.settings.lock().echo_cancellation = enabled;
    }

    pub fn set_auto_gain_control(&self, enabled: bool) {
        self.shared.settings.lock().auto_gain_control = enabled;
    }

    pub fn set_input_gain(&self, gain: f32) {
        self.shared.settings.lock().input_gain = gain.clamp(0.0, 2.5);
    }

    pub fn set_vad_threshold(&self, threshold_db: f32) {
        self.shared.settings.lock().vad_threshold_db = threshold_db.clamp(-90.0, 0.0);
    }

    pub fn set_push_to_talk(&self, enabled: bool) {
        self.shared.settings.lock().push_to_talk = enabled;
    }

    pub fn set_ptt_active(&self, active: bool) {
        self.shared.settings.lock().ptt_active = active;
    }

    pub fn set_master_volume(&self, volume: f32) {
        self.shared.settings.lock().master_volume = volume.clamp(0.0, 2.0);
    }

    pub fn set_input_device(&self, device: Option<String>) {
        self.shared.settings.lock().input_device = device.clone();
        if let Some(ref session) = *self.session.lock() {
            let _ = session
                .audio_cmd_tx
                .send(AudioDeviceCmd::RebuildInput(device));
        }
    }

    pub fn set_output_device(&self, device: Option<String>) {
        self.shared.settings.lock().output_device = device.clone();
        if let Some(ref session) = *self.session.lock() {
            let _ = session
                .audio_cmd_tx
                .send(AudioDeviceCmd::RebuildOutput(device));
        }
    }

    /// Return a lock-free-friendly UI snapshot of the current voice engine state.
    pub fn status(&self) -> VoiceStatusSnapshot {
        let channel_id = self.shared.channel_id.lock().clone();
        let connected = channel_id.is_some();
        let (transport, ping_ms) = {
            let tr = self.shared.transport.lock();
            (tr.mode, tr.ping_ms)
        };
        let (local_speaking, local_rms) = *self.shared.local_meter.lock();
        let (muted, deafened) = {
            let s = self.shared.settings.lock();
            (s.muted, s.deafened)
        };
        let mut peers: Vec<PeerVoiceState> = self
            .shared
            .peers
            .lock()
            .by_user_id
            .values()
            .cloned()
            .collect();
        peers.sort_by(|a, b| a.display_name.cmp(&b.display_name).then(a.user_id.cmp(&b.user_id)));

        VoiceStatusSnapshot {
            connected,
            channel_id,
            transport,
            ping_ms,
            local_speaking,
            local_rms,
            muted,
            deafened,
            peers,
        }
    }

    fn send_voice_state_update(&self, muted: bool, deafened: bool) {
        let speaking = if muted || deafened {
            false
        } else {
            self.shared.local_meter.lock().0
        };
        if let Some(ws) = self.shared.ws_handle.lock().clone() {
            let _ = ws.send_event(ClientEvent::UpdateVoiceState {
                muted,
                deafened,
                speaking,
            });
        }
    }
}

impl Drop for VoiceEngine {
    fn drop(&mut self) {
        self.leave_room();
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn normalize_udp_host(host: &str) -> String {
    let trimmed = host.trim();
    let without_scheme = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .or_else(|| trimmed.strip_prefix("ws://"))
        .or_else(|| trimmed.strip_prefix("wss://"))
        .unwrap_or(trimmed);
    let authority = without_scheme.split('/').next().unwrap_or(without_scheme);

    if let Some(rest) = authority.strip_prefix('[')
        && let Some(end) = rest.find(']')
    {
        return rest[..end].to_string();
    }
    if authority.matches(':').count() == 1
        && let Some((h, _port)) = authority.split_once(':')
    {
        return h.to_string();
    }
    authority.to_string()
}

fn bind_udp_socket(server_host: &str, udp_port: u16) -> Option<Arc<UdpSocket>> {
    let clean_host = normalize_udp_host(server_host);
    let addrs: Vec<SocketAddr> = match (clean_host.as_str(), udp_port).to_socket_addrs() {
        Ok(iter) => iter.collect(),
        Err(err) => {
            warn!(host = %clean_host, udp_port, error = %err, "failed to resolve UDP voice host");
            return None;
        }
    };
    let target = addrs
        .iter()
        .find(|a| a.is_ipv4())
        .copied()
        .or_else(|| addrs.first().copied())?;

    let bind_addr = if target.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    };
    let socket = match UdpSocket::bind(bind_addr) {
        Ok(s) => s,
        Err(err) => {
            warn!(error = %err, "failed to bind UDP voice socket");
            return None;
        }
    };
    if let Err(err) = socket.connect(target) {
        warn!(target = %target, error = %err, "failed to connect UDP voice socket");
        return None;
    }
    let _ = socket.set_read_timeout(Some(Duration::from_millis(50)));
    let _ = socket.set_write_timeout(Some(Duration::from_millis(50)));
    Some(Arc::new(socket))
}

fn handle_incoming_voice_packet(shared: &Arc<VoiceShared>, pkt: VoicePacket, from_udp: bool) {
    match pkt.kind {
        VoicePacketKind::KeepaliveAck => {
            let now_ms = now_epoch_ms();
            let ping = pkt
                .keepalive_ts_ms()
                .map(|sent| now_ms.saturating_sub(sent).min(60_000) as u32);
            let mut tr = shared.transport.lock();
            if let Some(ms) = ping {
                tr.ping_ms = Some(ms);
            }
            if from_udp {
                tr.last_udp_ack = Some(Instant::now());
                if tr.mode != VoiceTransportMode::Udp {
                    info!(ping_ms = ?tr.ping_ms, "Voice transport switched to UDP");
                    tr.mode = VoiceTransportMode::Udp;
                }
            }
        }
        VoicePacketKind::Audio => {
            let my_id = *shared.my_speaker_id.lock();
            if my_id != 0 && pkt.speaker_id == my_id {
                return;
            }
            if pkt.payload.is_empty() {
                return;
            }
            let mut rx = shared.rx_pipelines.lock();
            let pipeline = match rx.entry(pkt.speaker_id) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => match SpeakerRxPipeline::new() {
                    Some(p) => e.insert(p),
                    None => {
                        warn!(speaker_id = pkt.speaker_id, "failed to create OpusVoiceDecoder");
                        return;
                    }
                },
            };
            pipeline.jitter.push(pkt.seq, pkt.payload);
        }
        VoicePacketKind::Keepalive => {}
    }
}

fn udp_io_loop(
    shared: Arc<VoiceShared>,
    stop_flag: Arc<AtomicBool>,
    udp: Arc<UdpSocket>,
    ws: WsHandle,
    udp_token: u64,
) {
    let mut buf = [0u8; 2048];
    let mut last_ka_sent: Option<Instant> = None;
    let mut last_ws_ka_sent: Option<Instant> = None;
    const KEEPALIVE_INTERVAL: Duration = Duration::from_millis(1000);
    const WS_KEEPALIVE_INTERVAL: Duration = Duration::from_millis(2000);
    const INITIAL_FALLBACK_TIMEOUT: Duration = Duration::from_millis(1500);
    const ACTIVE_UDP_TIMEOUT: Duration = Duration::from_millis(4500);

    while !stop_flag.load(Ordering::Relaxed) {
        let now = Instant::now();
        if last_ka_sent.is_none_or(|t| now.duration_since(t) >= KEEPALIVE_INTERVAL) {
            let ka = VoicePacket::keepalive(udp_token, now_epoch_ms());
            if let Ok(encoded) = ka.encode() {
                let _ = udp.send(&encoded);
            }
            last_ka_sent = Some(now);
        }

        // Check UDP health -> WebSocket fallback if UDP hasn't ACKed.
        let mode = {
            let mut tr = shared.transport.lock();
            match tr.mode {
                VoiceTransportMode::Connecting => {
                    if tr
                        .joined_at
                        .is_some_and(|j| now.duration_since(j) >= INITIAL_FALLBACK_TIMEOUT)
                    {
                        warn!("UDP voice ACK timed out after 1500ms; falling back to WebSocket");
                        tr.mode = VoiceTransportMode::WebSocket;
                    }
                }
                VoiceTransportMode::Udp => {
                    if tr
                        .last_udp_ack
                        .is_some_and(|a| now.duration_since(a) >= ACTIVE_UDP_TIMEOUT)
                    {
                        warn!("UDP voice keepalive lost; falling back to WebSocket");
                        tr.mode = VoiceTransportMode::WebSocket;
                    }
                }
                VoiceTransportMode::WebSocket => {}
            }
            tr.mode
        };

        // Keep ping measurements fresh over WS when UDP is unavailable.
        if mode == VoiceTransportMode::WebSocket
            && last_ws_ka_sent.is_none_or(|t| now.duration_since(t) >= WS_KEEPALIVE_INTERVAL)
        {
            let ka = VoicePacket::keepalive(udp_token, now_epoch_ms());
            if let Ok(encoded) = ka.encode() {
                let _ = ws.send_voice_binary(encoded);
            }
            last_ws_ka_sent = Some(now);
        }

        match udp.recv(&mut buf) {
            Ok(n) if n > 0 => match VoicePacket::decode(&buf[..n]) {
                Ok(pkt) => handle_incoming_voice_packet(&shared, pkt, true),
                Err(err) => debug!(error = %err, "ignored malformed UDP voice packet"),
            },
            Ok(_) => {}
            Err(err) => match err.kind() {
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {}
                std::io::ErrorKind::ConnectionReset => {
                    // Windows raises WSAECONNRESET on ICMP Port Unreachable for connected UDP sockets.
                    debug!("UDP voice ICMP unreachable (continuing keepalive / WS fallback)");
                }
                _ => {
                    debug!(error = %err, "UDP voice recv error");
                    thread::sleep(Duration::from_millis(20));
                }
            },
        }
    }
}

fn ws_keepalive_loop(stop_flag: Arc<AtomicBool>, ws: WsHandle, udp_token: u64) {
    let mut last_sent: Option<Instant> = None;
    const INTERVAL: Duration = Duration::from_millis(2000);
    while !stop_flag.load(Ordering::Relaxed) {
        let now = Instant::now();
        if last_sent.is_none_or(|t| now.duration_since(t) >= INTERVAL) {
            let ka = VoicePacket::keepalive(udp_token, now_epoch_ms());
            if let Ok(encoded) = ka.encode() {
                let _ = ws.send_voice_binary(encoded);
            }
            last_sent = Some(now);
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn capture_tx_loop(
    shared: Arc<VoiceShared>,
    stop_flag: Arc<AtomicBool>,
    cap_rx: std_mpsc::Receiver<Vec<i16>>,
    udp: Option<Arc<UdpSocket>>,
    ws: WsHandle,
    my_speaker_id: u32,
    udp_token: u64,
) {
    let mut hpf = HighPassFilter::default();
    let mut aec = AcousticEchoCanceller::new();
    let mut mic_agc = AutomaticGainControl::for_mic();
    let mut suppressor = VoiceNoiseSuppressor::new();
    let init_thresh = shared.settings.lock().vad_threshold_db;
    let mut vad = VoiceActivityDetector::new(init_thresh);
    let mut encoder = match OpusVoiceEncoder::new() {
        Ok(enc) => enc,
        Err(err) => {
            warn!(error = %err, "failed to create Opus encoder in capture loop");
            return;
        }
    };

    let mut pending = VecDeque::<i16>::with_capacity(OPUS_FRAME_SAMPLES * 4);
    let mut seq: u16 = 0;
    let mut was_speaking = false;

    while !stop_flag.load(Ordering::Relaxed) {
        match cap_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(chunk) => {
                pending.extend(chunk);
                // Prevent capture latency buildup if thread ever stalls.
                while pending.len() > OPUS_FRAME_SAMPLES * 8 {
                    pending.pop_front();
                }
            }
            Err(std_mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
        }

        while pending.len() >= OPUS_FRAME_SAMPLES && !stop_flag.load(Ordering::Relaxed) {
            let mut frame = [0i16; OPUS_FRAME_SAMPLES];
            for s in &mut frame {
                *s = pending.pop_front().unwrap_or(0);
            }

            let settings = shared.settings.lock().clone();
            if (vad.threshold_db() - settings.vad_threshold_db).abs() > f32::EPSILON {
                vad.set_threshold_db(settings.vad_threshold_db);
            }

            // Always drain queued hardware speaker reference frames so AEC3 stays delay-locked
            // with zero stale backlog (even while muted or when AEC is temporarily toggled off).
            if let Some(ref mut aec_eng) = aec {
                let mut drained = Vec::new();
                {
                    let mut q = shared.aec_render_ring.lock();
                    while let Some(rf) = q.pop_front() {
                        drained.push(rf);
                    }
                }
                for rf in &drained {
                    aec_eng.feed_render_10ms(rf);
                }
            } else {
                shared.aec_render_ring.lock().clear();
            }

            if settings.muted || settings.deafened {
                *shared.local_meter.lock() = (false, 0.0);
                if was_speaking {
                    was_speaking = false;
                    let _ = ws.send_event(ClientEvent::UpdateVoiceState {
                        muted: settings.muted,
                        deafened: settings.deafened,
                        speaking: false,
                    });
                }
                continue;
            }

            // 1. Acoustic Echo Cancellation (WebRTC AEC3) BEFORE AGC & RNNoise so adaptive
            //    echo filters see linear, un-compressed speaker-to-mic transfer characteristics.
            if settings.echo_cancellation
                && let Some(ref mut aec_eng) = aec
            {
                aec_eng.process_capture_20ms(&mut frame);
            } else {
                // Remove DC offset / desk rumble when AEC3's built-in HPF isn't active.
                hpf.process_in_place(&mut frame);
            }

            // 2. Discord-style speech-aware AGC brings quiet mics up to -15.5 dBFS BEFORE RNNoise
            //    so RNNoise separates voice cleanly instead of suppressing quiet speech!
            if settings.auto_gain_control {
                mic_agc.process_in_place(&mut frame);
            }

            // 3. Apply user manual input gain with transparent soft limiter.
            apply_gain_in_place(&mut frame, settings.input_gain);

            // 4. AI Noise Suppression (RNNoise).
            let (processed, rnnoise_vad) = if settings.noise_suppression {
                let (out, prob) = suppressor.process_frame(&frame);
                (out, Some(prob))
            } else {
                (frame, None)
            };

            let decision = vad.process(&processed, rnnoise_vad);
            let transmit = if settings.push_to_talk {
                settings.ptt_active
            } else {
                decision.speaking
            };

            *shared.local_meter.lock() = (transmit, decision.rms);

            if transmit != was_speaking {
                was_speaking = transmit;
                let _ = ws.send_event(ClientEvent::UpdateVoiceState {
                    muted: settings.muted,
                    deafened: settings.deafened,
                    speaking: transmit,
                });
            }

            if !transmit {
                continue;
            }

            let payload = match encoder.encode_i16(&processed) {
                Ok(p) => p,
                Err(err) => {
                    debug!(error = %err, "Opus encode failed");
                    continue;
                }
            };

            let pkt = VoicePacket {
                kind: VoicePacketKind::Audio,
                session_token: udp_token,
                speaker_id: my_speaker_id,
                seq,
                flags: 1,
                payload,
            };
            seq = seq.wrapping_add(1);

            let Ok(encoded) = pkt.encode() else {
                continue;
            };

            let mode = shared.transport.lock().mode;
            match mode {
                VoiceTransportMode::Udp | VoiceTransportMode::Connecting => {
                    if let Some(ref sock) = udp {
                        if let Err(err) = sock.send(&encoded) {
                            debug!(error = %err, "UDP audio send failed, trying WS");
                            let _ = ws.send_voice_binary(encoded);
                        }
                    } else {
                        let _ = ws.send_voice_binary(encoded);
                    }
                }
                VoiceTransportMode::WebSocket => {
                    let _ = ws.send_voice_binary(encoded);
                }
            }
        }
    }
}

fn mixer_playout_loop(shared: Arc<VoiceShared>, stop_flag: Arc<AtomicBool>) {
    const TICK: Duration = Duration::from_millis(20);
    let mut next_tick = Instant::now() + TICK;

    while !stop_flag.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now < next_tick {
            thread::sleep(next_tick - now);
        }
        next_tick += TICK;
        if Instant::now().saturating_duration_since(next_tick) > Duration::from_millis(100) {
            next_tick = Instant::now() + TICK;
        }

        if stop_flag.load(Ordering::Relaxed) {
            break;
        }

        run_mixer_tick(&shared);
    }
}

fn run_mixer_tick(shared: &Arc<VoiceShared>) {
    let qpc_now = (shared.clock_now)();
    let (deafened, master_volume) = {
        let s = shared.settings.lock();
        (s.deafened, s.master_volume)
    };
    let remote_sink = shared.remote_sink.lock().clone();

    let mut mix_acc = [0.0f32; OPUS_FRAME_SAMPLES];
    let mut any_audio = false;

    // Decode all active speakers in one pass.
    let mut decoded_frames: Vec<(u32, [i16; OPUS_FRAME_SAMPLES], f32)> = Vec::new();
    let mut silent_speakers: Vec<u32> = Vec::new();

    {
        let mut pipelines = shared.rx_pipelines.lock();
        for (&speaker_id, pipeline) in pipelines.iter_mut() {
            match pipeline.jitter.pop() {
                JitterPop::Packet(opus_bytes) => {
                    if let Ok(mut pcm) = pipeline.decoder.decode_i16(&opus_bytes) {
                        // Gently normalize quiet remote speakers toward Discord loudness.
                        pipeline.rx_agc.process_in_place(&mut pcm);
                        let (rms, _) = compute_rms_and_db(&pcm);
                        decoded_frames.push((speaker_id, pcm, rms));
                    }
                }
                JitterPop::Plc => {
                    if let Ok(mut pcm) = pipeline.decoder.decode_plc() {
                        pipeline.rx_agc.process_in_place(&mut pcm);
                        let (rms, _) = compute_rms_and_db(&pcm);
                        decoded_frames.push((speaker_id, pcm, rms));
                    }
                }
                JitterPop::Silence => {
                    silent_speakers.push(speaker_id);
                }
            }
        }
    }

    // Update peer speaking meters, emit isolated clip tracks, and accumulate playback mix.
    let mut sink_deliveries: Vec<(String, [i16; OPUS_FRAME_SAMPLES])> = Vec::new();
    {
        let mut peers = shared.peers.lock();

        for sid in silent_speakers {
            if let Some(uid) = peers.speaker_to_user.get(&sid).cloned()
                && let Some(p) = peers.by_user_id.get_mut(&uid)
            {
                p.speaking = false;
                p.rms_level *= 0.5;
                if p.rms_level < 0.001 {
                    p.rms_level = 0.0;
                }
            }
        }

        for (speaker_id, pcm, rms) in decoded_frames {
            let (label, volume, local_muted) =
                if let Some(uid) = peers.speaker_to_user.get(&speaker_id).cloned() {
                    if let Some(p) = peers.by_user_id.get_mut(&uid) {
                        p.speaking = rms > 0.002;
                        p.rms_level = rms;
                        (p.label().to_string(), p.volume, p.local_muted)
                    } else {
                        (format!("speaker-{speaker_id}"), 1.0, false)
                    }
                } else {
                    (format!("speaker-{speaker_id}"), 1.0, false)
                };

            if !local_muted && remote_sink.is_some() {
                sink_deliveries.push((label, pcm));
            }

            if !deafened && !local_muted && volume > 0.0 {
                any_audio = true;
                for i in 0..OPUS_FRAME_SAMPLES {
                    mix_acc[i] += (pcm[i] as f32 / 32768.0) * volume;
                }
            }
        }
    }

    // Fire RemoteAudioSink callbacks outside all locks!
    if let Some(sink) = remote_sink {
        for (label, pcm) in sink_deliveries {
            sink(&label, &pcm, qpc_now);
        }
    }

    if !any_audio {
        return;
    }

    // Soft-limit mixed audio and push into playback ring buffer.
    let mut out_frame = [0i16; OPUS_FRAME_SAMPLES];
    for i in 0..OPUS_FRAME_SAMPLES {
        let x = soft_limit(mix_acc[i] * master_volume);
        out_frame[i] = (x * 32767.0).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
    }

    let mut ring = shared.playback_ring.lock();
    // Cap ring buffer at 100ms (5 frames) to prevent latency accumulation.
    while ring.len() > OPUS_FRAME_SAMPLES * 4 {
        ring.pop_front();
    }
    ring.extend(out_frame);
}

fn audio_device_owner_loop(
    shared: Arc<VoiceShared>,
    cap_tx: std_mpsc::SyncSender<Vec<i16>>,
    cmd_rx: std_mpsc::Receiver<AudioDeviceCmd>,
    init_in: Option<String>,
    init_out: Option<String>,
) {
    let mut input_stream = open_input_stream(init_in.as_deref(), cap_tx.clone());
    let mut output_stream = open_output_stream(init_out.as_deref(), Arc::clone(&shared));

    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            AudioDeviceCmd::RebuildInput(dev) => {
                drop(input_stream.take());
                input_stream = open_input_stream(dev.as_deref(), cap_tx.clone());
            }
            AudioDeviceCmd::RebuildOutput(dev) => {
                drop(output_stream.take());
                output_stream = open_output_stream(dev.as_deref(), Arc::clone(&shared));
            }
            AudioDeviceCmd::Shutdown => break,
        }
    }

    drop(input_stream);
    drop(output_stream);
}

fn select_input_device(host: &cpal::Host, name: Option<&str>) -> Option<cpal::Device> {
    if let Some(target) = name
        && let Ok(mut devs) = host.input_devices()
        && let Some(dev) = devs.find(|d| d.name().ok().as_deref() == Some(target))
    {
        return Some(dev);
    }
    host.default_input_device()
}

fn select_output_device(host: &cpal::Host, name: Option<&str>) -> Option<cpal::Device> {
    if let Some(target) = name
        && let Ok(mut devs) = host.output_devices()
        && let Some(dev) = devs.find(|d| d.name().ok().as_deref() == Some(target))
    {
        return Some(dev);
    }
    host.default_output_device()
}

fn open_input_stream(
    device_name: Option<&str>,
    cap_tx: std_mpsc::SyncSender<Vec<i16>>,
) -> Option<cpal::Stream> {
    let host = cpal::default_host();
    let device = match select_input_device(&host, device_name) {
        Some(d) => d,
        None => {
            warn!("No audio input device available; continuing in listen-only mode");
            return None;
        }
    };
    let supported = match device.default_input_config() {
        Ok(c) => c,
        Err(err) => {
            warn!(error = %err, "Failed to query default input config");
            return None;
        }
    };

    let sample_format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let channels = config.channels as usize;
    let in_rate = config.sample_rate.0;

    let err_fn = |err| warn!(error = %err, "cpal input stream error");

    let mut downmixer = ActiveChannelDownmixer::new(channels);
    let mut resampler = SimpleResampler::new(in_rate, VOICE_SAMPLE_RATE, 1);
    let mut scratch_f32 = Vec::<f32>::new();
    let mut mono_buf = Vec::<f32>::new();
    let mut resampled_f32 = Vec::<f32>::new();

    let stream = match sample_format {
        cpal::SampleFormat::F32 => device.build_input_stream(
            &config,
            move |data: &[f32], _| {
                downmix_and_send_f32(
                    data,
                    channels,
                    &mut downmixer,
                    &mut resampler,
                    &mut mono_buf,
                    &mut resampled_f32,
                    &cap_tx,
                );
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_input_stream(
            &config,
            move |data: &[i16], _| {
                scratch_f32.clear();
                scratch_f32.extend(data.iter().map(|&s| s as f32 / 32768.0));
                downmix_and_send_f32(
                    &scratch_f32,
                    channels,
                    &mut downmixer,
                    &mut resampler,
                    &mut mono_buf,
                    &mut resampled_f32,
                    &cap_tx,
                );
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::U16 => device.build_input_stream(
            &config,
            move |data: &[u16], _| {
                scratch_f32.clear();
                scratch_f32.extend(data.iter().map(|&s| (s as f32 - 32768.0) / 32768.0));
                downmix_and_send_f32(
                    &scratch_f32,
                    channels,
                    &mut downmixer,
                    &mut resampler,
                    &mut mono_buf,
                    &mut resampled_f32,
                    &cap_tx,
                );
            },
            err_fn,
            None,
        ),
        other => {
            warn!(format = ?other, "Unsupported cpal input sample format");
            return None;
        }
    };

    match stream {
        Ok(s) => {
            if let Err(err) = s.play() {
                warn!(error = %err, "Failed to start cpal input stream");
                return None;
            }
            Some(s)
        }
        Err(err) => {
            warn!(error = %err, "Failed to build cpal input stream");
            None
        }
    }
}

fn downmix_and_send_f32(
    data: &[f32],
    channels: usize,
    downmixer: &mut ActiveChannelDownmixer,
    resampler: &mut SimpleResampler,
    mono_buf: &mut Vec<f32>,
    resampled_f32: &mut Vec<f32>,
    cap_tx: &std_mpsc::SyncSender<Vec<i16>>,
) {
    downmixer.downmix_f32(data, channels, mono_buf);
    resampled_f32.clear();
    resampler.process_f32(mono_buf, resampled_f32);
    let pcm: Vec<i16> = resampled_f32
        .iter()
        .map(|&s| (s * 32767.0).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16)
        .collect();
    if !pcm.is_empty() {
        let _ = cap_tx.try_send(pcm);
    }
}

struct OutputPuller {
    shared: Arc<VoiceShared>,
    out_rate: u32,
    resampler: SimpleResampler,
    fifo: VecDeque<i16>,
    in_scratch: Vec<i16>,
    out_scratch: Vec<i16>,
    aec_acc: Vec<f32>,
}

impl OutputPuller {
    fn new(shared: Arc<VoiceShared>, out_rate: u32) -> Self {
        Self {
            shared,
            out_rate,
            resampler: SimpleResampler::new(VOICE_SAMPLE_RATE, out_rate, 1),
            fifo: VecDeque::with_capacity(2048),
            in_scratch: Vec::with_capacity(1024),
            out_scratch: Vec::with_capacity(2048),
            aec_acc: Vec::with_capacity(AEC_FRAME_SAMPLES * 2),
        }
    }

    fn push_aec_ref(&mut self, sample_i16: i16) {
        self.aec_acc.push(sample_i16 as f32 / 32768.0);
        if self.aec_acc.len() >= AEC_FRAME_SAMPLES {
            let mut block = [0.0f32; AEC_FRAME_SAMPLES];
            block.copy_from_slice(&self.aec_acc[..AEC_FRAME_SAMPLES]);
            self.aec_acc.drain(..AEC_FRAME_SAMPLES);
            if let Some(mut q) = self.shared.aec_render_ring.try_lock() {
                while q.len() >= 40 {
                    q.pop_front();
                }
                q.push_back(block);
            }
        }
    }

    fn fill_mono(&mut self, frames: usize) {
        if self.out_rate == VOICE_SAMPLE_RATE {
            self.in_scratch.clear();
            {
                let mut ring = self.shared.playback_ring.lock();
                for _ in 0..frames {
                    let s = ring.pop_front().unwrap_or(0);
                    self.fifo.push_back(s);
                    self.in_scratch.push(s);
                }
            }
            for i in 0..self.in_scratch.len() {
                let s = self.in_scratch[i];
                self.push_aec_ref(s);
            }
            return;
        }

        while self.fifo.len() < frames {
            let needed = frames - self.fifo.len();
            let in_frames =
                ((needed as f64 * VOICE_SAMPLE_RATE as f64 / self.out_rate as f64).ceil() as usize)
                    .max(4)
                    + 2;
            self.in_scratch.clear();
            {
                let mut ring = self.shared.playback_ring.lock();
                for _ in 0..in_frames {
                    self.in_scratch.push(ring.pop_front().unwrap_or(0));
                }
            }
            for i in 0..self.in_scratch.len() {
                let s = self.in_scratch[i];
                self.push_aec_ref(s);
            }
            self.out_scratch.clear();
            self.resampler
                .process_i16(&self.in_scratch, &mut self.out_scratch);
            self.fifo.extend(self.out_scratch.iter().copied());
        }
    }
}

fn open_output_stream(
    device_name: Option<&str>,
    shared: Arc<VoiceShared>,
) -> Option<cpal::Stream> {
    let host = cpal::default_host();
    let device = match select_output_device(&host, device_name) {
        Some(d) => d,
        None => {
            warn!("No audio output device available; continuing without speaker playback");
            return None;
        }
    };
    let supported = match device.default_output_config() {
        Ok(c) => c,
        Err(err) => {
            warn!(error = %err, "Failed to query default output config");
            return None;
        }
    };

    let sample_format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let channels = config.channels as usize;
    let out_rate = config.sample_rate.0;

    let err_fn = |err| warn!(error = %err, "cpal output stream error");
    let mut puller = OutputPuller::new(shared, out_rate);

    let stream = match sample_format {
        cpal::SampleFormat::F32 => device.build_output_stream(
            &config,
            move |data: &mut [f32], _| {
                let frames = data.len() / channels.max(1);
                puller.fill_mono(frames);
                for frame in data.chunks_exact_mut(channels.max(1)) {
                    let s = puller.fifo.pop_front().unwrap_or(0) as f32 / 32768.0;
                    frame.fill(s);
                }
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_output_stream(
            &config,
            move |data: &mut [i16], _| {
                let frames = data.len() / channels.max(1);
                puller.fill_mono(frames);
                for frame in data.chunks_exact_mut(channels.max(1)) {
                    let s = puller.fifo.pop_front().unwrap_or(0);
                    frame.fill(s);
                }
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::U16 => device.build_output_stream(
            &config,
            move |data: &mut [u16], _| {
                let frames = data.len() / channels.max(1);
                puller.fill_mono(frames);
                for frame in data.chunks_exact_mut(channels.max(1)) {
                    let s = (puller.fifo.pop_front().unwrap_or(0) as i32 + 32768) as u16;
                    frame.fill(s);
                }
            },
            err_fn,
            None,
        ),
        other => {
            warn!(format = ?other, "Unsupported cpal output sample format");
            return None;
        }
    };

    match stream {
        Ok(s) => {
            if let Err(err) = s.play() {
                warn!(error = %err, "Failed to start cpal output stream");
                return None;
            }
            Some(s)
        }
        Err(err) => {
            warn!(error = %err, "Failed to build cpal output stream");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::OpusVoiceEncoder;
    use std::sync::atomic::AtomicI64;

    #[test]
    fn voice_engine_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<VoiceEngine>();
    }

    #[test]
    fn normalize_udp_host_strips_scheme_and_port() {
        assert_eq!(normalize_udp_host("http://100.108.251.44:8480"), "100.108.251.44");
        assert_eq!(normalize_udp_host("https://voice.example.com/ws"), "voice.example.com");
        assert_eq!(normalize_udp_host("127.0.0.1"), "127.0.0.1");
        assert_eq!(normalize_udp_host("[::1]:8480"), "::1");
    }

    #[test]
    fn feed_ws_voice_packet_decodes_and_invokes_remote_audio_sink() {
        let clock_val = Arc::new(AtomicI64::new(1_000_000));
        let clock_clone = Arc::clone(&clock_val);
        let clock_now: ClockNowFn = Arc::new(move || clock_clone.fetch_add(20_000, Ordering::SeqCst));

        type SinkFrame = (String, Vec<i16>, i64);
        let received: Arc<Mutex<Vec<SinkFrame>>> = Arc::new(Mutex::new(Vec::new()));
        let recv_clone = Arc::clone(&received);
        let sink: RemoteAudioSink = Arc::new(move |speaker, pcm, ts| {
            recv_clone
                .lock()
                .push((speaker.to_string(), pcm.to_vec(), ts));
        });

        let engine = VoiceEngine::new(clock_now, Some(sink));
        let (ws_handle, _ws_rx) = WsHandle::new_test_channel();

        let peer = VoiceParticipant {
            user_id: "user-alice".into(),
            username: "alice".into(),
            display_name: "Alice".into(),
            avatar_color: "#ff5500".into(),
            avatar_url: None,
            speaker_id: 77,
            muted: false,
            deafened: false,
            speaking: false,
        };

        // Join with udp_port=0 so transport immediately uses WebSocket mode without needing a live UDP peer.
        engine.join_room(
            "127.0.0.1".into(),
            0,
            "voice-1".into(),
            1,
            0xDEAD_BEEF,
            vec![peer],
            ws_handle,
        );

        // Encode 3 consecutive 20ms frames of a 440 Hz sine wave as Opus VoicePackets from speaker 77.
        let mut encoder = OpusVoiceEncoder::new().expect("encoder");
        for seq in 0u16..3 {
            let pcm: Vec<i16> = (0..OPUS_FRAME_SAMPLES)
                .map(|i| {
                    let idx = seq as usize * OPUS_FRAME_SAMPLES + i;
                    let t = idx as f32 / VOICE_SAMPLE_RATE as f32;
                    ((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 14_000.0) as i16
                })
                .collect();
            let payload = encoder.encode_i16(&pcm).expect("encode opus");
            let pkt = VoicePacket {
                kind: VoicePacketKind::Audio,
                session_token: 0,
                speaker_id: 77,
                seq,
                flags: 1,
                payload,
            };
            engine.feed_ws_voice_packet(&pkt.encode().expect("encode voice packet"));
        }

        // Wait up to 400ms for the 20ms mixer loop to decode all 3 frames.
        let deadline = Instant::now() + Duration::from_millis(400);
        while Instant::now() < deadline {
            if received.lock().len() >= 3 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }

        let frames = received.lock().clone();
        assert!(
            frames.len() >= 3,
            "expected >= 3 decoded frames in RemoteAudioSink, got {}",
            frames.len()
        );
        for (speaker, pcm, ts) in &frames {
            assert_eq!(speaker, "Alice");
            assert_eq!(pcm.len(), OPUS_FRAME_SAMPLES);
            assert!(*ts >= 1_000_000);
        }
        // Last frame (after Opus lookahead) must have real decoded signal energy.
        let (rms, _) = compute_rms_and_db(&frames[2].1);
        assert!(rms > 0.05, "expected decoded voice energy > 0.05, got {rms}");

        // Verify local mute suppresses RemoteAudioSink for that speaker.
        engine.set_peer_muted("user-alice", true);
        let count_before = received.lock().len();
        let pcm = vec![8000i16; OPUS_FRAME_SAMPLES];
        let payload = encoder.encode_i16(&pcm).expect("encode opus");
        let pkt = VoicePacket {
            kind: VoicePacketKind::Audio,
            session_token: 0,
            speaker_id: 77,
            seq: 3,
            flags: 1,
            payload,
        };
        engine.feed_ws_voice_packet(&pkt.encode().unwrap());
        thread::sleep(Duration::from_millis(80));
        assert_eq!(
            received.lock().len(),
            count_before,
            "locally muted peer must not leak into RemoteAudioSink"
        );

        engine.leave_room();
        assert!(!engine.status().connected);
    }

    #[test]
    fn udp_keepalive_switches_transport_to_udp_and_measures_ping() {
        let server_udp = UdpSocket::bind("127.0.0.1:0").expect("bind mock udp server");
        let port = server_udp.local_addr().unwrap().port();
        server_udp
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();

        let server_thread = thread::spawn(move || {
            let mut buf = [0u8; 256];
            if let Ok((n, src)) = server_udp.recv_from(&mut buf)
                && let Ok(pkt) = VoicePacket::decode(&buf[..n])
                && pkt.kind == VoicePacketKind::Keepalive
            {
                let ack = VoicePacket {
                    kind: VoicePacketKind::KeepaliveAck,
                    session_token: 0,
                    speaker_id: 42,
                    seq: 0,
                    flags: 0,
                    payload: pkt.payload,
                };
                let _ = server_udp.send_to(&ack.encode().unwrap(), src);
            }
        });

        let engine = VoiceEngine::new(Arc::new(|| 0), None);
        let (ws_handle, _ws_rx) = WsHandle::new_test_channel();
        engine.join_room(
            "127.0.0.1".into(),
            port,
            "voice-udp".into(),
            42,
            0xCAFE_BABE,
            vec![],
            ws_handle,
        );

        let deadline = Instant::now() + Duration::from_millis(600);
        while Instant::now() < deadline {
            if engine.status().transport == VoiceTransportMode::Udp {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }

        let snap = engine.status();
        assert_eq!(snap.transport, VoiceTransportMode::Udp);
        assert!(snap.ping_ms.is_some());
        assert!(snap.ping_ms.unwrap() < 500);

        engine.leave_room();
        let _ = server_thread.join();
    }
}
