pub mod audio_capture;
pub mod clip_saver;
pub mod clock;
pub mod config;
pub mod encoders;
pub mod ffmpeg;
pub mod library;
pub mod medal;
pub mod player;
pub mod share;
pub mod updater;
pub mod video_capture;
pub mod win32;

pub use audio_capture::{AudioCapture, AudioKind, PcmRingBuffer, VoiceTrackRecorder};
pub use clip_saver::{ClipSaver, reserve_name, write_pcm_wav};
pub use config::{ClipKey, Config, MAX_HOTKEYS, normalize_squad_code, parse_hotkeys, replace_file};
pub use encoders::Encoder;
pub use ffmpeg::{Ffmpeg, MediaInfo};
pub use library::{
    ClipEntry, ClipInfo, Library, TimelineData, TimelineTrack, TrackMix, editable_track_indices,
    safe_name, track_kind,
};
pub use medal::{MedalClip, MedalImportResult};
pub use player::{ClipPlayer, PlayerSource, TrackMixState, VideoFrame};
pub use share::ShareLink;
pub use video_capture::{VideoCapture, VideoSegment, VideoSnapshot};

#[cfg(test)]
mod tests;
