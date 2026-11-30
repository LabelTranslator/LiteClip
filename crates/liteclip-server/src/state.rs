use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::Context;
use bytes::Bytes;
use liteclip_protocol::{
    ChannelKind, DEFAULT_HTTP_PORT, DEFAULT_UDP_VOICE_PORT, ServerEvent, SquadDetail, UserPublic,
    VoiceParticipant, VoiceRoomState,
};
use parking_lot::RwLock;
use rand::Rng;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

use crate::db::{Database, DbResult};

const UDP_ACTIVE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub http_addr: SocketAddr,
    pub udp_addr: SocketAddr,
    pub data_dir: PathBuf,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            http_addr: SocketAddr::from(([0, 0, 0, 0], DEFAULT_HTTP_PORT)),
            udp_addr: SocketAddr::from(([0, 0, 0, 0], DEFAULT_UDP_VOICE_PORT)),
            data_dir: PathBuf::from("./liteclip-data"),
        }
    }
}

impl ServerConfig {
    pub fn from_env() -> anyhow::Result<Self> {
        let mut cfg = Self::default();
        if let Ok(val) = std::env::var("LITECLIP_HTTP_ADDR") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                cfg.http_addr = trimmed
                    .parse()
                    .with_context(|| format!("invalid LITECLIP_HTTP_ADDR: {trimmed}"))?;
            }
        }
        if let Ok(val) = std::env::var("LITECLIP_UDP_ADDR") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                cfg.udp_addr = trimmed
                    .parse()
                    .with_context(|| format!("invalid LITECLIP_UDP_ADDR: {trimmed}"))?;
            }
        }
        if let Ok(val) = std::env::var("LITECLIP_DATA_DIR") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                cfg.data_dir = PathBuf::from(trimmed);
            }
        }
        Ok(cfg)
    }
}

#[derive(Debug, Clone)]
pub enum WsOut {
    Text(String),
    Binary(Bytes),
}

struct WsClient {
    user_id: String,
    tx: mpsc::Sender<WsOut>,
}

#[derive(Default)]
struct WsHubInner {
    connections: HashMap<u64, WsClient>,
    user_conns: HashMap<String, HashSet<u64>>,
    user_status: HashMap<String, String>,
}

#[derive(Default)]
pub struct WsHub {
    inner: RwLock<WsHubInner>,
}

impl WsHub {
    /// Registers a WebSocket connection. Returns `true` if the user transitioned offline -> online.
    pub fn register(&self, conn_id: u64, user_id: String, tx: mpsc::Sender<WsOut>) -> bool {
        let mut inner = self.inner.write();
        inner.connections.insert(
            conn_id,
            WsClient {
                user_id: user_id.clone(),
                tx,
            },
        );
        let set = inner.user_conns.entry(user_id.clone()).or_default();
        let was_empty = set.is_empty();
        set.insert(conn_id);
        if was_empty {
            inner.user_status.entry(user_id).or_insert_with(|| "online".into());
        }
        was_empty
    }

    /// Unregisters a WebSocket connection. Returns `(user_id, went_offline)` if it existed.
    pub fn unregister(&self, conn_id: u64) -> Option<(String, bool)> {
        let mut inner = self.inner.write();
        let client = inner.connections.remove(&conn_id)?;
        let mut went_offline = false;
        if let Some(set) = inner.user_conns.get_mut(&client.user_id) {
            set.remove(&conn_id);
            if set.is_empty() {
                inner.user_conns.remove(&client.user_id);
                inner.user_status.remove(&client.user_id);
                went_offline = true;
            }
        }
        Some((client.user_id, went_offline))
    }

    pub fn active_connections(&self) -> usize {
        self.inner.read().connections.len()
    }

    pub fn is_online(&self, user_id: &str) -> bool {
        self.inner
            .read()
            .user_conns
            .get(user_id)
            .is_some_and(|s| !s.is_empty())
    }

    pub fn set_status(&self, user_id: &str, raw: &str) -> String {
        let normalized = match raw.trim() {
            "idle" => "idle",
            "dnd" => "dnd",
            _ => "online",
        };
        let mut inner = self.inner.write();
        inner
            .user_status
            .insert(user_id.to_string(), normalized.to_string());
        normalized.to_string()
    }

    pub fn status_of(&self, user_id: &str) -> Option<String> {
        let inner = self.inner.read();
        if !inner
            .user_conns
            .get(user_id)
            .is_some_and(|s| !s.is_empty())
        {
            return None;
        }
        Some(
            inner
                .user_status
                .get(user_id)
                .cloned()
                .unwrap_or_else(|| "online".into()),
        )
    }

    pub fn hydrate_user_presence(&self, u: &mut UserPublic) {
        if let Some(st) = self.status_of(&u.id) {
            u.online = true;
            u.status = Some(st);
        } else {
            u.online = false;
            u.status = Some("offline".into());
        }
    }

    pub fn send_to_conn(&self, conn_id: u64, event: &ServerEvent) {
        let Ok(payload) = serde_json::to_string(event) else {
            return;
        };
        let tx = self.inner.read().connections.get(&conn_id).map(|c| c.tx.clone());
        if let Some(tx) = tx {
            let _ = tx.try_send(WsOut::Text(payload));
        }
    }

    pub fn send_to_users(
        &self,
        user_ids: &[String],
        event: &ServerEvent,
        except_conn: Option<u64>,
    ) {
        if user_ids.is_empty() {
            return;
        }
        let Ok(payload) = serde_json::to_string(event) else {
            return;
        };
        let targets: Vec<mpsc::Sender<WsOut>> = {
            let inner = self.inner.read();
            let mut out = Vec::new();
            for uid in user_ids {
                if let Some(conns) = inner.user_conns.get(uid) {
                    for &cid in conns {
                        if except_conn == Some(cid) {
                            continue;
                        }
                        if let Some(client) = inner.connections.get(&cid) {
                            out.push(client.tx.clone());
                        }
                    }
                }
            }
            out
        };
        for tx in targets {
            let _ = tx.try_send(WsOut::Text(payload.clone()));
        }
    }
}

// ---- Voice Hub ----

#[derive(Clone)]
struct VoicePeer {
    conn_id: u64,
    channel_id: String,
    squad_id: Option<String>,
    user_id: String,
    username: String,
    display_name: String,
    avatar_color: String,
    avatar_url: Option<String>,
    speaker_id: u32,
    udp_token: u64,
    muted: bool,
    deafened: bool,
    speaking: bool,
    udp_addr: Option<SocketAddr>,
    last_udp_seen: Option<Instant>,
    ws_tx: mpsc::Sender<WsOut>,
}

impl VoicePeer {
    fn to_participant(&self) -> VoiceParticipant {
        VoiceParticipant {
            user_id: self.user_id.clone(),
            username: self.username.clone(),
            display_name: self.display_name.clone(),
            avatar_color: self.avatar_color.clone(),
            avatar_url: self.avatar_url.clone(),
            speaker_id: self.speaker_id,
            muted: self.muted,
            deafened: self.deafened,
            speaking: self.speaking,
        }
    }

    fn has_active_udp(&self, now: Instant) -> Option<SocketAddr> {
        let addr = self.udp_addr?;
        let seen = self.last_udp_seen?;
        if now.saturating_duration_since(seen) <= UDP_ACTIVE_TIMEOUT {
            Some(addr)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone)]
pub struct VoiceLeaveInfo {
    pub channel_id: String,
    pub squad_id: Option<String>,
    pub user_id: String,
    pub speaker_id: u32,
}

pub struct VoiceJoinParams {
    pub conn_id: u64,
    pub channel_id: String,
    pub squad_id: Option<String>,
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub avatar_color: String,
    pub avatar_url: Option<String>,
    pub muted: bool,
    pub deafened: bool,
    pub ws_tx: mpsc::Sender<WsOut>,
}

#[derive(Debug, Clone)]
pub struct VoiceJoinOutcome {
    pub left_previous: Option<VoiceLeaveInfo>,
    pub speaker_id: u32,
    pub udp_token: u64,
    pub participant: VoiceParticipant,
    pub participants: Vec<VoiceParticipant>,
}

pub struct VoiceFanoutTargets {
    pub speaker_id: u32,
    pub udp_targets: Vec<SocketAddr>,
    pub ws_targets: Vec<mpsc::Sender<WsOut>>,
}

#[derive(Default)]
struct VoiceHubInner {
    rooms: HashMap<String, Vec<VoicePeer>>,
    token_index: HashMap<u64, String>,
    conn_index: HashMap<u64, String>,
    user_index: HashMap<String, String>,
}

impl VoiceHubInner {
    fn remove_user(&mut self, user_id: &str) -> Option<VoiceLeaveInfo> {
        let channel_id = self.user_index.remove(user_id)?;
        let room = self.rooms.get_mut(&channel_id)?;
        let pos = room.iter().position(|p| p.user_id == user_id)?;
        let peer = room.remove(pos);
        self.token_index.remove(&peer.udp_token);
        self.conn_index.remove(&peer.conn_id);
        if room.is_empty() {
            self.rooms.remove(&channel_id);
        }
        Some(VoiceLeaveInfo {
            channel_id: peer.channel_id,
            squad_id: peer.squad_id,
            user_id: peer.user_id,
            speaker_id: peer.speaker_id,
        })
    }

    fn remove_conn(&mut self, conn_id: u64) -> Option<VoiceLeaveInfo> {
        let channel_id = self.conn_index.remove(&conn_id)?;
        let room = self.rooms.get_mut(&channel_id)?;
        let pos = room.iter().position(|p| p.conn_id == conn_id)?;
        let peer = room.remove(pos);
        self.token_index.remove(&peer.udp_token);
        self.user_index.remove(&peer.user_id);
        if room.is_empty() {
            self.rooms.remove(&channel_id);
        }
        Some(VoiceLeaveInfo {
            channel_id: peer.channel_id,
            squad_id: peer.squad_id,
            user_id: peer.user_id,
            speaker_id: peer.speaker_id,
        })
    }
}

pub struct VoiceHub {
    next_speaker_id: AtomicU32,
    inner: RwLock<VoiceHubInner>,
}

impl Default for VoiceHub {
    fn default() -> Self {
        Self {
            next_speaker_id: AtomicU32::new(1),
            inner: RwLock::new(VoiceHubInner::default()),
        }
    }
}

impl VoiceHub {
    fn alloc_speaker_id(&self) -> u32 {
        loop {
            let id = self.next_speaker_id.fetch_add(1, Ordering::Relaxed);
            if id != 0 {
                return id;
            }
        }
    }

    pub fn join_room(&self, p: VoiceJoinParams) -> VoiceJoinOutcome {
        let mut inner = self.inner.write();
        let left_previous = inner
            .remove_user(&p.user_id)
            .or_else(|| inner.remove_conn(p.conn_id));

        let speaker_id = self.alloc_speaker_id();
        let mut rng = rand::rng();
        let udp_token = loop {
            let tok: u64 = rng.random();
            if tok != 0 && !inner.token_index.contains_key(&tok) {
                break tok;
            }
        };

        let peer = VoicePeer {
            conn_id: p.conn_id,
            channel_id: p.channel_id.clone(),
            squad_id: p.squad_id,
            user_id: p.user_id.clone(),
            username: p.username,
            display_name: p.display_name,
            avatar_color: p.avatar_color,
            avatar_url: p.avatar_url,
            speaker_id,
            udp_token,
            muted: p.muted,
            deafened: p.deafened,
            speaking: false,
            udp_addr: None,
            last_udp_seen: None,
            ws_tx: p.ws_tx,
        };
        let participant = peer.to_participant();

        inner.token_index.insert(udp_token, p.channel_id.clone());
        inner.conn_index.insert(p.conn_id, p.channel_id.clone());
        inner.user_index.insert(p.user_id, p.channel_id.clone());

        let room = inner.rooms.entry(p.channel_id).or_default();
        room.push(peer);
        let participants = room.iter().map(VoicePeer::to_participant).collect();

        VoiceJoinOutcome {
            left_previous,
            speaker_id,
            udp_token,
            participant,
            participants,
        }
    }

    pub fn leave_by_conn(&self, conn_id: u64) -> Option<VoiceLeaveInfo> {
        self.inner.write().remove_conn(conn_id)
    }

    pub fn leave_user_if_in_channels(
        &self,
        user_id: &str,
        channel_ids: &[String],
    ) -> Option<VoiceLeaveInfo> {
        let mut inner = self.inner.write();
        let in_target = inner
            .user_index
            .get(user_id)
            .is_some_and(|ch| channel_ids.iter().any(|c| c == ch));
        if in_target {
            inner.remove_user(user_id)
        } else {
            None
        }
    }

    pub fn kick_channel(&self, channel_id: &str) -> Vec<VoiceLeaveInfo> {
        let mut inner = self.inner.write();
        let Some(peers) = inner.rooms.remove(channel_id) else {
            return Vec::new();
        };
        peers
            .into_iter()
            .map(|peer| {
                inner.token_index.remove(&peer.udp_token);
                inner.conn_index.remove(&peer.conn_id);
                inner.user_index.remove(&peer.user_id);
                VoiceLeaveInfo {
                    channel_id: peer.channel_id,
                    squad_id: peer.squad_id,
                    user_id: peer.user_id,
                    speaker_id: peer.speaker_id,
                }
            })
            .collect()
    }

    pub fn update_state(
        &self,
        conn_id: u64,
        muted: bool,
        deafened: bool,
        speaking: bool,
    ) -> Option<(String, VoiceParticipant)> {
        let mut inner = self.inner.write();
        let channel_id = inner.conn_index.get(&conn_id)?.clone();
        let room = inner.rooms.get_mut(&channel_id)?;
        let peer = room.iter_mut().find(|p| p.conn_id == conn_id)?;
        peer.muted = muted;
        peer.deafened = deafened;
        peer.speaking = speaking && !muted;
        Some((channel_id, peer.to_participant()))
    }

    pub fn active_room_count(&self) -> usize {
        self.inner.read().rooms.len()
    }

    pub fn snapshot_for_channels(&self, channel_ids: &[String]) -> Vec<VoiceRoomState> {
        let inner = self.inner.read();
        let mut out = Vec::new();
        for ch_id in channel_ids {
            if let Some(peers) = inner.rooms.get(ch_id)
                && !peers.is_empty()
            {
                out.push(VoiceRoomState {
                    channel_id: ch_id.clone(),
                    squad_id: peers[0].squad_id.clone(),
                    participants: peers.iter().map(VoicePeer::to_participant).collect(),
                });
            }
        }
        out
    }

    pub fn squad_voice_states(
        &self,
        squad_id: &str,
        voice_channel_ids: &[String],
    ) -> Vec<VoiceRoomState> {
        let inner = self.inner.read();
        voice_channel_ids
            .iter()
            .map(|ch_id| {
                let participants = inner
                    .rooms
                    .get(ch_id)
                    .map(|peers| peers.iter().map(VoicePeer::to_participant).collect())
                    .unwrap_or_default();
                VoiceRoomState {
                    channel_id: ch_id.clone(),
                    squad_id: Some(squad_id.to_string()),
                    participants,
                }
            })
            .collect()
    }

    /// Updates UDP endpoint on Keepalive and returns the peer's authoritative `speaker_id`.
    pub fn touch_udp(&self, session_token: u64, addr: SocketAddr) -> Option<u32> {
        if session_token == 0 {
            return None;
        }
        let mut inner = self.inner.write();
        let channel_id = inner.token_index.get(&session_token)?.clone();
        let room = inner.rooms.get_mut(&channel_id)?;
        let peer = room.iter_mut().find(|p| p.udp_token == session_token)?;
        peer.udp_addr = Some(addr);
        peer.last_udp_seen = Some(Instant::now());
        Some(peer.speaker_id)
    }

    /// Updates sender's UDP endpoint and collects all other non-deafened room participants for fanout.
    pub fn prepare_udp_fanout(
        &self,
        session_token: u64,
        addr: SocketAddr,
    ) -> Option<VoiceFanoutTargets> {
        if session_token == 0 {
            return None;
        }
        let now = Instant::now();
        let mut inner = self.inner.write();
        let channel_id = inner.token_index.get(&session_token)?.clone();
        let room = inner.rooms.get_mut(&channel_id)?;

        let mut sender_idx = None;
        for (i, peer) in room.iter_mut().enumerate() {
            if peer.udp_token == session_token {
                peer.udp_addr = Some(addr);
                peer.last_udp_seen = Some(now);
                sender_idx = Some(i);
                break;
            }
        }
        let sender_idx = sender_idx?;
        let speaker_id = room[sender_idx].speaker_id;
        let sender_user_id = room[sender_idx].user_id.clone();

        let mut udp_targets = Vec::new();
        let mut ws_targets = Vec::new();
        for peer in room.iter() {
            if peer.user_id == sender_user_id || peer.deafened {
                continue;
            }
            if let Some(udp_addr) = peer.has_active_udp(now) {
                udp_targets.push(udp_addr);
            } else {
                ws_targets.push(peer.ws_tx.clone());
            }
        }

        Some(VoiceFanoutTargets {
            speaker_id,
            udp_targets,
            ws_targets,
        })
    }

    /// Marks peer as using WS fallback (clears stale UDP addr) and returns `(speaker_id, ws_tx)`.
    pub fn touch_ws_keepalive(&self, conn_id: u64) -> Option<(u32, mpsc::Sender<WsOut>)> {
        let mut inner = self.inner.write();
        let channel_id = inner.conn_index.get(&conn_id)?.clone();
        let room = inner.rooms.get_mut(&channel_id)?;
        let peer = room.iter_mut().find(|p| p.conn_id == conn_id)?;
        peer.udp_addr = None;
        peer.last_udp_seen = None;
        Some((peer.speaker_id, peer.ws_tx.clone()))
    }

    /// Looks up WS sender by `conn_id` and collects all other non-deafened room participants for fanout.
    pub fn prepare_ws_fanout(&self, conn_id: u64) -> Option<VoiceFanoutTargets> {
        let now = Instant::now();
        let inner = self.inner.read();
        let channel_id = inner.conn_index.get(&conn_id)?;
        let room = inner.rooms.get(channel_id)?;
        let sender = room.iter().find(|p| p.conn_id == conn_id)?;
        let speaker_id = sender.speaker_id;
        let sender_user_id = &sender.user_id;

        let mut udp_targets = Vec::new();
        let mut ws_targets = Vec::new();
        for peer in room.iter() {
            if &peer.user_id == sender_user_id || peer.deafened {
                continue;
            }
            if let Some(udp_addr) = peer.has_active_udp(now) {
                udp_targets.push(udp_addr);
            } else {
                ws_targets.push(peer.ws_tx.clone());
            }
        }

        Some(VoiceFanoutTargets {
            speaker_id,
            udp_targets,
            ws_targets,
        })
    }

    /// Updates a user's display name / avatar color / avatar URL in any active voice room.
    pub fn update_user_profile(
        &self,
        user_id: &str,
        display_name: &str,
        avatar_color: &str,
        avatar_url: Option<String>,
    ) -> Option<(String, VoiceParticipant)> {
        let mut inner = self.inner.write();
        let channel_id = inner.user_index.get(user_id)?.clone();
        let room = inner.rooms.get_mut(&channel_id)?;
        let peer = room.iter_mut().find(|p| p.user_id == user_id)?;
        peer.display_name = display_name.to_string();
        peer.avatar_color = avatar_color.to_string();
        peer.avatar_url = avatar_url;
        Some((channel_id, peer.to_participant()))
    }
}

// ---- Shared AppState ----

pub struct AppState {
    pub db: Database,
    pub data_dir: PathBuf,
    pub udp_socket: Arc<UdpSocket>,
    pub udp_voice_port: u16,
    pub started_at: Instant,
    pub ws_hub: WsHub,
    pub voice_hub: VoiceHub,
    next_conn_id: AtomicU64,
}

impl AppState {
    pub fn new(
        db: Database,
        data_dir: PathBuf,
        udp_socket: Arc<UdpSocket>,
        udp_voice_port: u16,
    ) -> Arc<Self> {
        Arc::new(Self {
            db,
            data_dir,
            udp_socket,
            udp_voice_port,
            started_at: Instant::now(),
            ws_hub: WsHub::default(),
            voice_hub: VoiceHub::default(),
            next_conn_id: AtomicU64::new(1),
        })
    }

    pub fn next_conn_id(&self) -> u64 {
        self.next_conn_id.fetch_add(1, Ordering::Relaxed)
    }

    pub fn clips_dir(&self) -> PathBuf {
        self.data_dir.join("clips")
    }

    pub fn thumbs_dir(&self) -> PathBuf {
        self.data_dir.join("thumbs")
    }

    pub fn attachments_dir(&self) -> PathBuf {
        self.data_dir.join("attachments")
    }

    pub fn clip_path(&self, clip_id: &str) -> PathBuf {
        self.clips_dir().join(format!("{clip_id}.mp4"))
    }

    pub fn thumb_path(&self, clip_id: &str) -> PathBuf {
        self.thumbs_dir().join(format!("{clip_id}.jpg"))
    }

    pub fn attachment_path(&self, att_id: &str) -> PathBuf {
        self.attachments_dir().join(att_id)
    }

    pub fn avatars_dir(&self) -> PathBuf {
        self.data_dir.join("avatars")
    }

    pub fn avatar_path(&self, user_id: &str, ext: &str) -> PathBuf {
        self.avatars_dir().join(format!("{user_id}.{ext}"))
    }

    pub fn build_squad_detail(&self, squad_id: &str) -> DbResult<SquadDetail> {
        let squad = self.db.get_squad(squad_id)?;
        let mut members = self.db.get_squad_members(squad_id)?;
        for m in &mut members {
            self.ws_hub.hydrate_user_presence(&mut m.user);
        }
        let channels = self.db.list_squad_channels(squad_id)?;
        let albums = self.db.list_squad_albums(squad_id)?;
        let voice_ch_ids: Vec<String> = channels
            .iter()
            .filter(|c| c.kind == ChannelKind::Voice)
            .map(|c| c.id.clone())
            .collect();
        let voice_states = self.voice_hub.squad_voice_states(squad_id, &voice_ch_ids);

        Ok(SquadDetail {
            squad,
            members,
            channels,
            albums,
            voice_states,
        })
    }

    pub fn broadcast_to_squad(
        &self,
        squad_id: &str,
        event: &ServerEvent,
        except_conn: Option<u64>,
    ) {
        if let Ok(member_ids) = self.db.get_squad_member_ids(squad_id) {
            self.ws_hub.send_to_users(&member_ids, event, except_conn);
        }
    }

    pub fn broadcast_to_channel(
        &self,
        channel_id: &str,
        event: &ServerEvent,
        except_conn: Option<u64>,
    ) {
        if let Ok(audience) = self.db.get_channel_audience(channel_id) {
            self.ws_hub.send_to_users(&audience, event, except_conn);
        }
    }

    pub fn broadcast_incoming_call_filtered(
        &self,
        channel_id: &str,
        caller_id: &str,
        event: &ServerEvent,
        except_conn: Option<u64>,
    ) {
        if let Ok(audience) = self.db.get_channel_audience(channel_id) {
            let filtered: Vec<String> = audience
                .into_iter()
                .filter(|uid| {
                    uid != caller_id && !self.db.has_blocked(uid, caller_id).unwrap_or(false)
                })
                .collect();
            self.ws_hub.send_to_users(&filtered, event, except_conn);
        }
    }

    pub fn broadcast_presence(&self, user_id: &str, online: bool) {
        if let Ok(peers) = self.db.get_presence_peers(user_id) {
            let status = if online {
                self.ws_hub.status_of(user_id).or_else(|| Some("online".into()))
            } else {
                Some("offline".into())
            };
            let ev = ServerEvent::PresenceUpdated {
                user_id: user_id.to_string(),
                online,
                status,
            };
            self.ws_hub.send_to_users(&peers, &ev, None);
        }
    }

    pub fn broadcast_user_updated(&self, user: &UserPublic) {
        let mut targets = self.db.get_presence_peers(&user.id).unwrap_or_default();
        if !targets.iter().any(|id| id == &user.id) {
            targets.push(user.id.clone());
        }
        let ev = ServerEvent::UserUpdated { user: user.clone() };
        self.ws_hub.send_to_users(&targets, &ev, None);

        if let Some((channel_id, participant)) = self.voice_hub.update_user_profile(
            &user.id,
            &user.display_name,
            &user.avatar_color,
            user.avatar_url.clone(),
        ) {
            self.broadcast_to_channel(
                &channel_id,
                &ServerEvent::VoiceUserUpdated {
                    channel_id: channel_id.clone(),
                    participant,
                },
                None,
            );
        }
    }
}
