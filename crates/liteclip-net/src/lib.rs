pub mod client;
pub mod dsp;
pub mod voice;

pub use client::{ApiError, SquadClient, UploadClipParams, WsConnection, WsHandle, WsIncoming};
pub use dsp::{
    DEFAULT_OPUS_BITRATE, DEFAULT_VAD_HANGOVER_FRAMES, JitterBuffer, JitterPop,
    OPUS_FRAME_SAMPLES, OpusVoiceCodec, OpusVoiceDecoder, OpusVoiceEncoder, RNNOISE_FRAME_SAMPLES,
    SimpleResampler, VOICE_SAMPLE_RATE, VadDecision, VoiceActivityDetector, VoiceNoiseSuppressor,
    compute_rms_and_db,
};
pub use voice::{
    ClockNowFn, PeerVoiceState, RemoteAudioSink, VoiceEngine, VoiceSettings, VoiceStatusSnapshot,
    VoiceTransportMode, list_input_devices, list_output_devices,
};
