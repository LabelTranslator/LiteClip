use serde::{Deserialize, Serialize};

use crate::models::{
    Album, ChatMessage, DmConversation, FriendEntry, ReactionSummary, Squad, SquadClip, UserPublic,
    VoiceParticipant, VoiceRoomState,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientEvent {
    Authenticate {
        token: String,
    },
    SubscribeSquad {
        squad_id: String,
    },
    SendMessage {
        channel_id: String,
        content: String,
        #[serde(default)]
        clip_id: Option<String>,
        #[serde(default)]
        attachment_id: Option<String>,
        #[serde(default)]
        reply_to_id: Option<String>,
    },
    Typing {
        channel_id: String,
    },
    JoinVoice {
        channel_id: String,
        muted: bool,
        deafened: bool,
    },
    LeaveVoice,
    DeclineCall {
        channel_id: String,
    },
    UpdateVoiceState {
        muted: bool,
        deafened: bool,
        speaking: bool,
    },
    UpdatePresence {
        status: String,
    },
    Ping {
        ts: i64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    Authenticated {
        user_id: String,
        username: String,
        display_name: String,
        udp_voice_port: u16,
    },
    MessageCreated {
        message: ChatMessage,
    },
    MessageUpdated {
        message: ChatMessage,
    },
    MessageDeleted {
        channel_id: String,
        message_id: String,
    },
    MessageReactionsUpdated {
        channel_id: String,
        message_id: String,
        reactions: Vec<ReactionSummary>,
    },
    Typing {
        channel_id: String,
        user_id: String,
        display_name: String,
    },
    ClipPosted {
        squad_id: String,
        clip: SquadClip,
    },
    AlbumUpdated {
        squad_id: String,
        album: Album,
    },
    SquadUpdated {
        squad: Squad,
    },
    SquadRemoved {
        squad_id: String,
    },
    GroupUpdated {
        conversation: DmConversation,
    },
    PresenceUpdated {
        user_id: String,
        online: bool,
        #[serde(default)]
        status: Option<String>,
    },
    UserUpdated {
        user: UserPublic,
    },
    FriendUpdated {
        entry: FriendEntry,
    },
    FriendRemoved {
        user_id: String,
    },
    SquadInvited {
        squad: Squad,
        invited_by: String,
    },
    IncomingCall {
        channel_id: String,
        channel_name: String,
        is_group: bool,
        caller: UserPublic,
    },
    CallDeclined {
        channel_id: String,
        user_id: String,
        display_name: String,
    },
    VoiceJoined {
        channel_id: String,
        speaker_id: u32,
        udp_token: u64,
        udp_voice_port: u16,
        participants: Vec<VoiceParticipant>,
    },
    VoiceStateSnapshot {
        rooms: Vec<VoiceRoomState>,
    },
    VoiceUserJoined {
        channel_id: String,
        participant: VoiceParticipant,
    },
    VoiceUserLeft {
        channel_id: String,
        user_id: String,
        speaker_id: u32,
    },
    VoiceUserUpdated {
        channel_id: String,
        participant: VoiceParticipant,
    },
    Pong {
        ts: i64,
    },
    Error {
        message: String,
    },
}
