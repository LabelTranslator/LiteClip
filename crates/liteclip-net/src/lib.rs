pub mod client;
pub mod dsp;
pub mod tones;
pub mod voice;

pub use client::{ApiError, SquadClient, UploadClipParams, WsConnection, WsHandle, WsIncoming};
pub use dsp::{
    AEC_FRAME_SAMPLES, AcousticEchoCanceller, ActiveChannelDownmixer, AutomaticGainControl,
    DEFAULT_OPUS_BITRATE, DEFAULT_VAD_HANGOVER_FRAMES, HighPassFilter, JitterBuffer, JitterPop,
    OPUS_FRAME_SAMPLES, OpusVoiceCodec, OpusVoiceDecoder, OpusVoiceEncoder, RNNOISE_FRAME_SAMPLES,
    SimpleResampler, VOICE_SAMPLE_RATE, VadDecision, VoiceActivityDetector, VoiceNoiseSuppressor,
    apply_gain_in_place, compute_rms_and_db, soft_limit,
};
pub use tones::{CallTonePlayer, SfxKind};
pub use voice::{
    ClockNowFn, PeerVoiceState, RemoteAudioSink, VoiceEngine, VoiceSettings, VoiceStatusSnapshot,
    VoiceTransportMode, list_input_devices, list_output_devices,
};
