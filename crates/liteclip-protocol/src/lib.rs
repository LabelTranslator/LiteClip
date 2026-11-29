pub mod models;
pub mod voice_packet;
pub mod ws;

pub use models::*;
pub use voice_packet::*;
pub use ws::*;

pub const PROTOCOL_VERSION: u32 = 1;
pub const DEFAULT_HTTP_PORT: u16 = 8480;
pub const DEFAULT_UDP_VOICE_PORT: u16 = 8481;
pub const DEFAULT_SERVER_URL: &str = "https://liteclip.labeltranslator.com";
