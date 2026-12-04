use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use liteclip_protocol::{
    AddFriendRequest, AddGroupMemberRequest, Album, AuthResponse, Channel, ChatMessage,
    ClientEvent, ClipComment, CreateAlbumRequest, CreateChannelRequest, CreateCommentRequest,
    CreateDmRequest, CreateGroupDmRequest, CreateSquadRequest, DmConversation, EditMessageRequest,
    ErrorResponse, FriendEntry, HealthResponse, InviteUserToSquadRequest, JoinSquadRequest,
    LoginRequest, MessageAttachment, ReactionSummary, RegisterRequest, SendMessageRequest,
    ServerEvent, Squad, SquadClip, SquadDetail, ToggleReactionRequest, UpdateAlbumRequest,
    UpdateChannelRequest, UpdateGroupDmRequest, UpdateProfileRequest, UpdateSquadRequest,
    UserPublic,
};
use parking_lot::RwLock;
use reqwest::multipart::{Form, Part};
use reqwest::{Method, RequestBuilder, Response, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::io::ReaderStream;
use tracing::{debug, info, warn};

const JSON_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const UPLOAD_REQUEST_TIMEOUT: Duration = Duration::from_secs(1800);
const WS_BACKOFF_SECS: [u64; 3] = [1, 2, 5];

/// Structured HTTP API error returned inside `anyhow::Error` when the server rejects a request.
#[derive(Debug, Error)]
#[error("HTTP {status}: {message}")]
pub struct ApiError {
    pub status: StatusCode,
    pub message: String,
}

/// Parameters for streaming a clip upload to a squad.
#[derive(Debug, Clone)]
pub struct UploadClipParams {
    pub file_path: PathBuf,
    pub thumb_path: Option<PathBuf>,
    pub title: String,
    pub description: String,
    pub game: Option<String>,
    pub duration: f64,
    pub width: i32,
    pub height: i32,
    pub album_id: Option<String>,
    pub post_channel_id: Option<String>,
}

/// Incoming item emitted by a live WebSocket connection.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum WsIncoming {
    Event(ServerEvent),
    VoiceBinary(Vec<u8>),
    Connected,
    Disconnected(String),
}

#[derive(Debug)]
pub(crate) enum WsOutgoing {
    Event(ClientEvent),
    VoiceBinary(Vec<u8>),
    Close,
}

/// Thread-safe handle to send events/voice packets over a live [`WsConnection`].
#[derive(Clone)]
pub struct WsHandle {
    out_tx: mpsc::UnboundedSender<WsOutgoing>,
    connected: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
}

impl WsHandle {
    pub fn send_event(&self, ev: ClientEvent) -> Result<()> {
        if self.closed.load(Ordering::SeqCst) {
            bail!("WebSocket handle is closed");
        }
        self.out_tx
            .send(WsOutgoing::Event(ev))
            .map_err(|_| anyhow::anyhow!("WebSocket worker stopped"))
    }

    pub fn send_voice_binary(&self, data: Vec<u8>) -> Result<()> {
        if self.closed.load(Ordering::SeqCst) {
            bail!("WebSocket handle is closed");
        }
        self.out_tx
            .send(WsOutgoing::VoiceBinary(data))
            .map_err(|_| anyhow::anyhow!("WebSocket worker stopped"))
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst) && !self.closed.load(Ordering::SeqCst)
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.connected.store(false, Ordering::SeqCst);
        let _ = self.out_tx.send(WsOutgoing::Close);
    }

    #[cfg(test)]
    pub(crate) fn new_test_channel() -> (Self, mpsc::UnboundedReceiver<WsOutgoing>) {
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        (
            Self {
                out_tx,
                connected: Arc::new(AtomicBool::new(true)),
                closed: Arc::new(AtomicBool::new(false)),
            },
            out_rx,
        )
    }
}

/// Convenience wrapper bundling a [`WsHandle`] and its incoming event receiver.
pub struct WsConnection {
    pub handle: WsHandle,
    pub rx: mpsc::UnboundedReceiver<WsIncoming>,
}

impl WsConnection {
    pub fn into_parts(self) -> (WsHandle, mpsc::UnboundedReceiver<WsIncoming>) {
        (self.handle, self.rx)
    }
}

/// Async REST + WebSocket client for `liteclip-server`.
#[derive(Clone)]
pub struct SquadClient {
    http: reqwest::Client,
    base_url: Arc<RwLock<String>>,
    token: Arc<RwLock<Option<String>>>,
}

impl SquadClient {
    pub fn new(base_url: String, token: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .pool_idle_timeout(Duration::from_secs(60))
            .user_agent(concat!("LiteClip/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("build reqwest client");

        Self {
            http,
            base_url: Arc::new(RwLock::new(normalize_base_url(&base_url))),
            token: Arc::new(RwLock::new(token)),
        }
    }

    pub fn set_token(&self, token: Option<String>) {
        *self.token.write() = token;
    }

    pub fn set_base_url(&self, base_url: String) {
        *self.base_url.write() = normalize_base_url(&base_url);
    }

    pub fn base_url(&self) -> String {
        self.base_url.read().clone()
    }

    pub fn token(&self) -> Option<String> {
        self.token.read().clone()
    }

    /// Turn a relative server path (e.g. `/api/clips/123/stream`) into an absolute URL.
    pub fn absolute_url(&self, path: &str) -> String {
        let trimmed = path.trim();
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            return trimmed.to_string();
        }
        let base = self.base_url();
        let rel = trimmed.trim_start_matches('/');
        if rel.is_empty() {
            base
        } else {
            format!("{base}/{rel}")
        }
    }

    // ---- Health & Auth ----

    pub async fn health(&self) -> Result<HealthResponse> {
        let req = self.request(Method::GET, "/api/health", false);
        self.send_json(req).await
    }

    pub async fn register(&self, body: RegisterRequest) -> Result<AuthResponse> {
        let req = self.request(Method::POST, "/api/auth/register", false).json(&body);
        self.send_json(req).await
    }

    pub async fn login(&self, body: LoginRequest) -> Result<AuthResponse> {
        let req = self.request(Method::POST, "/api/auth/login", false).json(&body);
        self.send_json(req).await
    }

    pub async fn me(&self) -> Result<UserPublic> {
        let req = self.request(Method::GET, "/api/auth/me", true);
        self.send_json(req).await
    }

    pub async fn update_profile(&self, body: UpdateProfileRequest) -> Result<UserPublic> {
        let req = self
            .request(Method::PATCH, "/api/auth/me", true)
            .json(&body);
        self.send_json(req).await
    }

    pub async fn upload_avatar(&self, bytes: Vec<u8>, content_type: &str) -> Result<UserPublic> {
        let req = self
            .request(Method::POST, "/api/auth/avatar", true)
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .body(bytes);
        self.send_json(req).await
    }

    pub async fn delete_avatar(&self) -> Result<UserPublic> {
        let req = self.request(Method::DELETE, "/api/auth/avatar", true);
        self.send_json(req).await
    }

    // ---- Squads & Channels ----

    pub async fn list_squads(&self) -> Result<Vec<Squad>> {
        let req = self.request(Method::GET, "/api/squads", true);
        self.send_json(req).await
    }

    pub async fn create_squad(&self, body: CreateSquadRequest) -> Result<SquadDetail> {
        let req = self.request(Method::POST, "/api/squads", true).json(&body);
        self.send_json(req).await
    }

    pub async fn join_squad(&self, invite_code: &str) -> Result<SquadDetail> {
        let body = JoinSquadRequest {
            invite_code: invite_code.to_string(),
        };
        let req = self.request(Method::POST, "/api/squads/join", true).json(&body);
        self.send_json(req).await
    }

    pub async fn get_squad(&self, squad_id: &str) -> Result<SquadDetail> {
        let req = self.request(Method::GET, &format!("/api/squads/{squad_id}"), true);
        self.send_json(req).await
    }

    pub async fn regenerate_invite(&self, squad_id: &str) -> Result<Squad> {
        let req = self.request(
            Method::POST,
            &format!("/api/squads/{squad_id}/invite"),
            true,
        );
        self.send_json(req).await
    }

    pub async fn update_squad(&self, squad_id: &str, body: UpdateSquadRequest) -> Result<Squad> {
        let req = self
            .request(Method::PATCH, &format!("/api/squads/{squad_id}"), true)
            .json(&body);
        self.send_json(req).await
    }

    pub async fn leave_squad(&self, squad_id: &str) -> Result<()> {
        let req = self.request(
            Method::DELETE,
            &format!("/api/squads/{squad_id}/leave"),
            true,
        );
        self.send_empty(req).await
    }

    pub async fn create_channel(
        &self,
        squad_id: &str,
        body: CreateChannelRequest,
    ) -> Result<Channel> {
        let req = self
            .request(
                Method::POST,
                &format!("/api/squads/{squad_id}/channels"),
                true,
            )
            .json(&body);
        self.send_json(req).await
    }

    pub async fn rename_channel(
        &self,
        squad_id: &str,
        channel_id: &str,
        name: &str,
    ) -> Result<Channel> {
        let req = self
            .request(
                Method::PATCH,
                &format!("/api/squads/{squad_id}/channels/{channel_id}"),
                true,
            )
            .json(&UpdateChannelRequest {
                name: name.to_string(),
            });
        self.send_json(req).await
    }

    pub async fn delete_channel(&self, squad_id: &str, channel_id: &str) -> Result<()> {
        let req = self.request(
            Method::DELETE,
            &format!("/api/squads/{squad_id}/channels/{channel_id}"),
            true,
        );
        self.send_empty(req).await
    }

    // ---- Albums ----

    pub async fn list_albums(&self, squad_id: &str) -> Result<Vec<Album>> {
        let req = self.request(
            Method::GET,
            &format!("/api/squads/{squad_id}/albums"),
            true,
        );
        self.send_json(req).await
    }

    pub async fn create_album(&self, squad_id: &str, body: CreateAlbumRequest) -> Result<Album> {
        let req = self
            .request(
                Method::POST,
                &format!("/api/squads/{squad_id}/albums"),
                true,
            )
            .json(&body);
        self.send_json(req).await
    }

    pub async fn update_album(&self, album_id: &str, body: UpdateAlbumRequest) -> Result<Album> {
        let req = self
            .request(Method::PATCH, &format!("/api/albums/{album_id}"), true)
            .json(&body);
        self.send_json(req).await
    }

    pub async fn delete_album(&self, album_id: &str) -> Result<()> {
        let req = self.request(Method::DELETE, &format!("/api/albums/{album_id}"), true);
        self.send_empty(req).await
    }

    pub async fn add_clip_to_album(&self, album_id: &str, clip_id: &str) -> Result<()> {
        let req = self.request(
            Method::POST,
            &format!("/api/albums/{album_id}/clips/{clip_id}"),
            true,
        );
        self.send_empty(req).await
    }

    pub async fn remove_clip_from_album(&self, album_id: &str, clip_id: &str) -> Result<()> {
        let req = self.request(
            Method::DELETE,
            &format!("/api/albums/{album_id}/clips/{clip_id}"),
            true,
        );
        self.send_empty(req).await
    }

    // ---- Clips, Reactions & Comments ----

    pub async fn list_clips(
        &self,
        squad_id: &str,
        album_id: Option<&str>,
        q: Option<&str>,
    ) -> Result<Vec<SquadClip>> {
        let mut query: Vec<(&str, &str)> = Vec::new();
        if let Some(aid) = album_id.filter(|s| !s.is_empty()) {
            query.push(("album_id", aid));
        }
        if let Some(search) = q.filter(|s| !s.is_empty()) {
            query.push(("q", search));
        }
        let req = self
            .request(Method::GET, &format!("/api/squads/{squad_id}/clips"), true)
            .query(&query);
        self.send_json(req).await
    }

    /// Stream a video clip file from disk using multipart upload with progress callbacks.
    pub async fn upload_clip(
        &self,
        squad_id: &str,
        params: UploadClipParams,
        on_progress: Option<Arc<dyn Fn(u64, u64) + Send + Sync>>,
    ) -> Result<SquadClip> {
        let file = tokio::fs::File::open(&params.file_path)
            .await
            .with_context(|| format!("open clip file {}", params.file_path.display()))?;
        let total_bytes = file
            .metadata()
            .await
            .context("read clip file metadata")?
            .len();

        let filename = params
            .file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("clip.mp4")
            .to_string();
        let mime = guess_mime_type(&params.file_path, "video/mp4");

        if let Some(ref cb) = on_progress {
            cb(0, total_bytes);
        }

        let sent_counter = Arc::new(AtomicU64::new(0));
        let sent_clone = Arc::clone(&sent_counter);
        let progress_cb = on_progress.clone();

        let stream = ReaderStream::with_capacity(file, 64 * 1024).map(move |chunk| {
            if let Ok(ref bytes) = chunk {
                let done = sent_clone.fetch_add(bytes.len() as u64, Ordering::Relaxed)
                    + bytes.len() as u64;
                if let Some(ref cb) = progress_cb {
                    cb(done.min(total_bytes), total_bytes);
                }
            }
            chunk
        });

        let video_body = reqwest::Body::wrap_stream(stream);
        let video_part = Part::stream_with_length(video_body, total_bytes)
            .file_name(filename)
            .mime_str(mime)
            .context("set video mime type")?;

        let mut form = Form::new()
            .text("title", params.title)
            .text("description", params.description)
            .text("duration", params.duration.to_string())
            .text("width", params.width.to_string())
            .text("height", params.height.to_string())
            .part("video", video_part);

        if let Some(game) = params.game.filter(|g| !g.trim().is_empty()) {
            form = form.text("game", game);
        }
        if let Some(album_id) = params.album_id.filter(|a| !a.trim().is_empty()) {
            form = form.text("album_id", album_id);
        }
        if let Some(channel_id) = params.post_channel_id.filter(|c| !c.trim().is_empty()) {
            form = form.text("post_channel_id", channel_id);
        }

        if let Some(ref thumb_path) = params.thumb_path {
            let thumb_bytes = tokio::fs::read(thumb_path)
                .await
                .with_context(|| format!("read thumbnail {}", thumb_path.display()))?;
            let thumb_name = thumb_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("thumb.jpg")
                .to_string();
            let thumb_part = Part::bytes(thumb_bytes)
                .file_name(thumb_name)
                .mime_str("image/jpeg")
                .context("set thumbnail mime type")?;
            form = form.part("thumb", thumb_part);
        }

        let req = self
            .request_with_timeout(
                Method::POST,
                &format!("/api/squads/{squad_id}/clips"),
                true,
                UPLOAD_REQUEST_TIMEOUT,
            )
            .multipart(form);

        let clip = self.send_json(req).await?;
        if let Some(ref cb) = on_progress {
            cb(total_bytes, total_bytes);
        }
        Ok(clip)
    }

    pub async fn get_clip(&self, clip_id: &str) -> Result<SquadClip> {
        let req = self.request(Method::GET, &format!("/api/clips/{clip_id}"), true);
        self.send_json(req).await
    }

    pub async fn delete_clip(&self, clip_id: &str) -> Result<()> {
        let req = self.request(Method::DELETE, &format!("/api/clips/{clip_id}"), true);
        self.send_empty(req).await
    }

    pub async fn toggle_reaction(
        &self,
        clip_id: &str,
        emoji: &str,
    ) -> Result<Vec<ReactionSummary>> {
        let body = ToggleReactionRequest {
            emoji: emoji.to_string(),
        };
        let req = self
            .request(Method::POST, &format!("/api/clips/{clip_id}/reactions"), true)
            .json(&body);
        self.send_json(req).await
    }

    pub async fn list_comments(&self, clip_id: &str) -> Result<Vec<ClipComment>> {
        let req = self.request(Method::GET, &format!("/api/clips/{clip_id}/comments"), true);
        self.send_json(req).await
    }

    pub async fn post_comment(&self, clip_id: &str, content: &str) -> Result<ClipComment> {
        let body = CreateCommentRequest {
            content: content.to_string(),
        };
        let req = self
            .request(Method::POST, &format!("/api/clips/{clip_id}/comments"), true)
            .json(&body);
        self.send_json(req).await
    }

    // ---- Chat & Direct Messages ----

    pub async fn list_messages(
        &self,
        channel_id: &str,
        before: Option<i64>,
        limit: Option<i64>,
    ) -> Result<Vec<ChatMessage>> {
        self.list_messages_filtered(channel_id, before, limit, None, false)
            .await
    }

    pub async fn list_messages_filtered(
        &self,
        channel_id: &str,
        before: Option<i64>,
        limit: Option<i64>,
        q: Option<&str>,
        pinned: bool,
    ) -> Result<Vec<ChatMessage>> {
        let mut query: Vec<(&str, String)> = Vec::new();
        if let Some(b) = before {
            query.push(("before", b.to_string()));
        }
        if let Some(l) = limit {
            query.push(("limit", l.to_string()));
        }
        if let Some(s) = q.map(str::trim).filter(|s| !s.is_empty()) {
            query.push(("q", s.to_string()));
        }
        if pinned {
            query.push(("pinned", "true".to_string()));
        }
        let req = self
            .request(
                Method::GET,
                &format!("/api/channels/{channel_id}/messages"),
                true,
            )
            .query(&query);
        self.send_json(req).await
    }

    pub async fn send_message(
        &self,
        channel_id: &str,
        body: SendMessageRequest,
    ) -> Result<ChatMessage> {
        let req = self
            .request(
                Method::POST,
                &format!("/api/channels/{channel_id}/messages"),
                true,
            )
            .json(&body);
        self.send_json(req).await
    }

    pub async fn edit_message(&self, message_id: &str, content: &str) -> Result<ChatMessage> {
        let req = self
            .request(Method::PATCH, &format!("/api/messages/{message_id}"), true)
            .json(&EditMessageRequest {
                content: content.to_string(),
            });
        self.send_json(req).await
    }

    pub async fn delete_message(&self, message_id: &str) -> Result<()> {
        let req = self.request(Method::DELETE, &format!("/api/messages/{message_id}"), true);
        self.send_empty(req).await
    }

    pub async fn toggle_message_reaction(
        &self,
        message_id: &str,
        emoji: &str,
    ) -> Result<Vec<ReactionSummary>> {
        let req = self
            .request(
                Method::POST,
                &format!("/api/messages/{message_id}/reactions"),
                true,
            )
            .json(&ToggleReactionRequest {
                emoji: emoji.to_string(),
            });
        self.send_json(req).await
    }

    pub async fn toggle_pin_message(&self, message_id: &str) -> Result<ChatMessage> {
        let req = self.request(Method::POST, &format!("/api/messages/{message_id}/pin"), true);
        self.send_json(req).await
    }

    pub async fn upload_attachment(
        &self,
        channel_id: &str,
        file_path: &Path,
    ) -> Result<MessageAttachment> {
        let file = tokio::fs::File::open(file_path)
            .await
            .with_context(|| format!("open attachment {}", file_path.display()))?;
        let total_bytes = file
            .metadata()
            .await
            .context("read attachment metadata")?
            .len();
        let filename = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("attachment.bin")
            .to_string();
        let mime = guess_mime_type(file_path, "application/octet-stream");

        let body = reqwest::Body::wrap_stream(ReaderStream::with_capacity(file, 64 * 1024));
        let part = Part::stream_with_length(body, total_bytes)
            .file_name(filename)
            .mime_str(mime)
            .context("set attachment mime type")?;
        let form = Form::new().part("file", part);

        let req = self
            .request_with_timeout(
                Method::POST,
                &format!("/api/channels/{channel_id}/attachments"),
                true,
                UPLOAD_REQUEST_TIMEOUT,
            )
            .multipart(form);
        self.send_json(req).await
    }

    pub async fn upload_attachment_bytes(
        &self,
        channel_id: &str,
        filename: &str,
        content_type: &str,
        bytes: Vec<u8>,
    ) -> Result<MessageAttachment> {
        let part = Part::bytes(bytes)
            .file_name(filename.to_string())
            .mime_str(content_type)
            .context("set attachment mime type")?;
        let form = Form::new().part("file", part);
        let req = self
            .request_with_timeout(
                Method::POST,
                &format!("/api/channels/{channel_id}/attachments"),
                true,
                UPLOAD_REQUEST_TIMEOUT,
            )
            .multipart(form);
        self.send_json(req).await
    }

    pub async fn list_dms(&self) -> Result<Vec<DmConversation>> {
        let req = self.request(Method::GET, "/api/dms", true);
        self.send_json(req).await
    }

    pub async fn create_dm(&self, username: &str) -> Result<DmConversation> {
        let body = CreateDmRequest {
            username: username.to_string(),
        };
        let req = self.request(Method::POST, "/api/dms", true).json(&body);
        self.send_json(req).await
    }

    pub async fn close_dm(&self, channel_id: &str) -> Result<()> {
        let req = self.request(Method::DELETE, &format!("/api/dms/{channel_id}"), true);
        self.send_empty(req).await
    }

    pub async fn create_group_dm(
        &self,
        name: Option<String>,
        usernames: Vec<String>,
    ) -> Result<DmConversation> {
        let body = CreateGroupDmRequest { name, usernames };
        let req = self.request(Method::POST, "/api/groups", true).json(&body);
        self.send_json(req).await
    }

    pub async fn update_group_dm(&self, channel_id: &str, name: &str) -> Result<DmConversation> {
        let req = self
            .request(Method::PATCH, &format!("/api/groups/{channel_id}"), true)
            .json(&UpdateGroupDmRequest {
                name: name.to_string(),
            });
        self.send_json(req).await
    }

    pub async fn add_group_member(
        &self,
        channel_id: &str,
        username: &str,
    ) -> Result<DmConversation> {
        let req = self
            .request(
                Method::POST,
                &format!("/api/groups/{channel_id}/members"),
                true,
            )
            .json(&AddGroupMemberRequest {
                username: username.to_string(),
            });
        self.send_json(req).await
    }

    pub async fn leave_group_dm(&self, channel_id: &str) -> Result<()> {
        let req = self.request(
            Method::DELETE,
            &format!("/api/groups/{channel_id}/leave"),
            true,
        );
        self.send_empty(req).await
    }

    // ---- Friends, User Search & Direct Username Squad Invites ----

    pub async fn list_friends(&self) -> Result<Vec<FriendEntry>> {
        let req = self.request(Method::GET, "/api/friends", true);
        self.send_json(req).await
    }

    pub async fn send_friend_request(&self, username: &str) -> Result<FriendEntry> {
        let body = AddFriendRequest {
            username: username.to_string(),
        };
        let req = self
            .request(Method::POST, "/api/friends/request", true)
            .json(&body);
        self.send_json(req).await
    }

    pub async fn accept_friend(&self, user_id: &str) -> Result<FriendEntry> {
        let req = self.request(Method::POST, &format!("/api/friends/{user_id}/accept"), true);
        self.send_json(req).await
    }

    pub async fn remove_friend(&self, user_id: &str) -> Result<()> {
        let req = self.request(Method::DELETE, &format!("/api/friends/{user_id}"), true);
        self.send_empty(req).await
    }

    pub async fn search_users(&self, query: &str) -> Result<Vec<UserPublic>> {
        let req = self
            .request(Method::GET, "/api/users/search", true)
            .query(&[("q", query)]);
        self.send_json(req).await
    }

    pub async fn add_squad_member_by_username(
        &self,
        squad_id: &str,
        username: &str,
    ) -> Result<SquadDetail> {
        let body = InviteUserToSquadRequest {
            username: username.to_string(),
        };
        let req = self
            .request(Method::POST, &format!("/api/squads/{squad_id}/members"), true)
            .json(&body);
        self.send_json(req).await
    }

    pub async fn kick_squad_member(
        &self,
        squad_id: &str,
        user_id: &str,
    ) -> Result<SquadDetail> {
        let req = self.request(
            Method::DELETE,
            &format!("/api/squads/{squad_id}/members/{user_id}"),
            true,
        );
        self.send_json(req).await
    }

    pub async fn delete_squad(&self, squad_id: &str) -> Result<()> {
        let req = self.request(Method::DELETE, &format!("/api/squads/{squad_id}"), true);
        self.send_empty(req).await
    }

    pub async fn list_blocked(&self) -> Result<Vec<UserPublic>> {
        let req = self.request(Method::GET, "/api/blocks", true);
        self.send_json(req).await
    }

    pub async fn block_user(&self, user_id: &str) -> Result<UserPublic> {
        let req = self.request(Method::POST, &format!("/api/blocks/{user_id}"), true);
        self.send_json(req).await
    }

    pub async fn unblock_user(&self, user_id: &str) -> Result<()> {
        let req = self.request(Method::DELETE, &format!("/api/blocks/{user_id}"), true);
        self.send_empty(req).await
    }

    // ---- WebSocket Live Connection ----

    /// Spawn a resilient WebSocket connection to `/ws` with auto-authentication and
    /// exponential backoff reconnect (`1s -> 2s -> 5s`) until [`WsHandle::close`] is called.
    pub fn connect_ws(&self) -> Result<(WsHandle, mpsc::UnboundedReceiver<WsIncoming>)> {
        if self.token().as_deref().unwrap_or("").trim().is_empty() {
            bail!("Cannot open WebSocket connection without an auth token");
        }
        let rt = tokio::runtime::Handle::try_current()
            .context("Cannot open WebSocket connection outside a Tokio runtime")?;

        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let (in_tx, in_rx) = mpsc::unbounded_channel();
        let connected = Arc::new(AtomicBool::new(false));
        let closed = Arc::new(AtomicBool::new(false));

        let handle = WsHandle {
            out_tx,
            connected: Arc::clone(&connected),
            closed: Arc::clone(&closed),
        };

        let base_url = Arc::clone(&self.base_url);
        let token = Arc::clone(&self.token);

        rt.spawn(ws_worker_loop(
            base_url, token, out_rx, in_tx, connected, closed,
        ));

        Ok((handle, in_rx))
    }

    // ---- Internal HTTP helpers ----

    fn request(&self, method: Method, path: &str, with_auth: bool) -> RequestBuilder {
        self.request_with_timeout(method, path, with_auth, JSON_REQUEST_TIMEOUT)
    }

    fn request_with_timeout(
        &self,
        method: Method,
        path: &str,
        with_auth: bool,
        timeout: Duration,
    ) -> RequestBuilder {
        let url = self.absolute_url(path);
        let mut req = self.http.request(method, url).timeout(timeout);
        if with_auth
            && let Some(tok) = self.token()
            && !tok.is_empty()
        {
            req = req.bearer_auth(tok);
        }
        req
    }

    async fn send_json<T: DeserializeOwned>(&self, req: RequestBuilder) -> Result<T> {
        let resp = req.send().await.context("HTTP request failed")?;
        let resp = check_response(resp).await?;
        resp.json::<T>().await.context("parse JSON response")
    }

    async fn send_empty(&self, req: RequestBuilder) -> Result<()> {
        let resp = req.send().await.context("HTTP request failed")?;
        let _ = check_response(resp).await?;
        Ok(())
    }
}

#[allow(dead_code)]
fn _assert_serialize<T: Serialize>() {}

async fn check_response(resp: Response) -> Result<Response> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body = resp.text().await.unwrap_or_default();
    let message = serde_json::from_str::<ErrorResponse>(&body)
        .map(|e| e.error)
        .unwrap_or_else(|_| {
            let trimmed = body.trim();
            if trimmed.is_empty() {
                status
                    .canonical_reason()
                    .unwrap_or("request failed")
                    .to_string()
            } else {
                trimmed.chars().take(300).collect()
            }
        });
    Err(ApiError { status, message }.into())
}

fn normalize_base_url(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_string()
}

pub(crate) fn build_ws_url(base_url: &str) -> String {
    let base = normalize_base_url(base_url);
    let converted = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if base.starts_with("wss://") || base.starts_with("ws://") {
        base
    } else {
        format!("ws://{base}")
    };
    if converted.ends_with("/ws") {
        converted
    } else {
        format!("{converted}/ws")
    }
}

fn guess_mime_type(path: &Path, fallback: &'static str) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("mp4" | "m4v") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("mkv") => "video/x-matroska",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg") => "audio/ogg",
        Some("txt" | "log") => "text/plain",
        Some("json") => "application/json",
        Some("pdf") => "application/pdf",
        Some("zip") => "application/zip",
        _ => fallback,
    }
}

async fn ws_worker_loop(
    base_url: Arc<RwLock<String>>,
    token_lock: Arc<RwLock<Option<String>>>,
    mut out_rx: mpsc::UnboundedReceiver<WsOutgoing>,
    in_tx: mpsc::UnboundedSender<WsIncoming>,
    connected: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
) {
    let mut backoff_idx: usize = 0;

    loop {
        if closed.load(Ordering::SeqCst) || in_tx.is_closed() {
            break;
        }

        let ws_url = build_ws_url(&base_url.read());
        let auth_token = token_lock.read().clone().unwrap_or_default();
        if auth_token.trim().is_empty() {
            let _ = in_tx.send(WsIncoming::Disconnected("missing auth token".into()));
            if wait_backoff_or_close(&mut out_rx, &closed, &mut backoff_idx).await {
                break;
            }
            continue;
        }

        debug!(url = %ws_url, "connecting WebSocket");
        let ws_stream = match tokio_tungstenite::connect_async(&ws_url).await {
            Ok((stream, _resp)) => stream,
            Err(err) => {
                warn!(url = %ws_url, error = %err, "WebSocket connect failed");
                let _ = in_tx.send(WsIncoming::Disconnected(format!("connect failed: {err}")));
                if wait_backoff_or_close(&mut out_rx, &closed, &mut backoff_idx).await {
                    break;
                }
                continue;
            }
        };

        let (mut sink, mut stream) = ws_stream.split();

        let auth_json = match serde_json::to_string(&ClientEvent::Authenticate { token: auth_token })
        {
            Ok(j) => j,
            Err(err) => {
                warn!(error = %err, "failed to serialize WS Authenticate");
                break;
            }
        };
        if let Err(err) = sink.send(Message::Text(auth_json.into())).await {
            warn!(error = %err, "failed to send WS Authenticate");
            let _ = in_tx.send(WsIncoming::Disconnected(format!("auth send failed: {err}")));
            if wait_backoff_or_close(&mut out_rx, &closed, &mut backoff_idx).await {
                break;
            }
            continue;
        }

        info!(url = %ws_url, "WebSocket connected");
        backoff_idx = 0;
        connected.store(true, Ordering::SeqCst);
        if in_tx.send(WsIncoming::Connected).is_err() {
            let _ = sink.send(Message::Close(None)).await;
            break;
        }

        let mut ping_interval = tokio::time::interval(Duration::from_secs(25));
        ping_interval.tick().await; // skip immediate first tick

        let mut disconnect_reason = String::from("connection closed");

        loop {
            tokio::select! {
                _ = ping_interval.tick() => {
                    let ts = Utc::now().timestamp_millis();
                    if let Ok(json) = serde_json::to_string(&ClientEvent::Ping { ts })
                        && let Err(err) = sink.send(Message::Text(json.into())).await
                    {
                        disconnect_reason = format!("ping failed: {err}");
                        break;
                    }
                }
                outgoing = out_rx.recv() => {
                    match outgoing {
                        Some(WsOutgoing::Event(ev)) => {
                            if let Ok(json) = serde_json::to_string(&ev)
                                && let Err(err) = sink.send(Message::Text(json.into())).await
                            {
                                disconnect_reason = format!("send event failed: {err}");
                                break;
                            }
                        }
                        Some(WsOutgoing::VoiceBinary(bytes)) => {
                            if let Err(err) = sink.send(Message::Binary(bytes.into())).await {
                                disconnect_reason = format!("send binary failed: {err}");
                                break;
                            }
                        }
                        Some(WsOutgoing::Close) | None => {
                            closed.store(true, Ordering::SeqCst);
                            let _ = sink.send(Message::Close(None)).await;
                            break;
                        }
                    }
                }
                incoming = stream.next() => {
                    match incoming {
                        Some(Ok(Message::Text(text))) => {
                            match serde_json::from_str::<ServerEvent>(text.as_str()) {
                                Ok(ev) => {
                                    if in_tx.send(WsIncoming::Event(ev)).is_err() {
                                        closed.store(true, Ordering::SeqCst);
                                        break;
                                    }
                                }
                                Err(err) => {
                                    debug!(error = %err, "failed to deserialize ServerEvent");
                                }
                            }
                        }
                        Some(Ok(Message::Binary(bytes))) => {
                            if in_tx.send(WsIncoming::VoiceBinary(bytes.to_vec())).is_err() {
                                closed.store(true, Ordering::SeqCst);
                                break;
                            }
                        }
                        Some(Ok(Message::Ping(payload))) => {
                            let _ = sink.send(Message::Pong(payload)).await;
                        }
                        Some(Ok(Message::Pong(_))) => {}
                        Some(Ok(Message::Frame(_))) => {}
                        Some(Ok(Message::Close(frame))) => {
                            disconnect_reason = frame
                                .map(|f| format!("closed ({}): {}", f.code, f.reason))
                                .unwrap_or_else(|| "server closed connection".into());
                            break;
                        }
                        Some(Err(err)) => {
                            disconnect_reason = format!("read error: {err}");
                            break;
                        }
                        None => {
                            disconnect_reason = "stream ended".into();
                            break;
                        }
                    }
                }
            }
        }

        connected.store(false, Ordering::SeqCst);

        if closed.load(Ordering::SeqCst) || in_tx.is_closed() {
            break;
        }

        // Discard queued voice frames while offline so stale audio does not burst on reconnect.
        while let Ok(msg) = out_rx.try_recv() {
            if matches!(msg, WsOutgoing::Close) {
                closed.store(true, Ordering::SeqCst);
                break;
            }
        }
        if closed.load(Ordering::SeqCst) {
            break;
        }

        let _ = in_tx.send(WsIncoming::Disconnected(disconnect_reason));

        if wait_backoff_or_close(&mut out_rx, &closed, &mut backoff_idx).await {
            break;
        }
    }

    connected.store(false, Ordering::SeqCst);
    debug!("WebSocket worker exited");
}

/// Sleeps for the current exponential backoff duration (`1s -> 2s -> 5s`), returning `true`
/// if shutdown was requested during the wait.
async fn wait_backoff_or_close(
    out_rx: &mut mpsc::UnboundedReceiver<WsOutgoing>,
    closed: &Arc<AtomicBool>,
    backoff_idx: &mut usize,
) -> bool {
    let secs = WS_BACKOFF_SECS[(*backoff_idx).min(WS_BACKOFF_SECS.len() - 1)];
    *backoff_idx = (*backoff_idx + 1).min(WS_BACKOFF_SECS.len() - 1);

    let sleep = tokio::time::sleep(Duration::from_secs(secs));
    tokio::pin!(sleep);

    loop {
        tokio::select! {
            _ = &mut sleep => return closed.load(Ordering::SeqCst),
            msg = out_rx.recv() => {
                match msg {
                    Some(WsOutgoing::Close) | None => {
                        closed.store(true, Ordering::SeqCst);
                        return true;
                    }
                    Some(WsOutgoing::VoiceBinary(_)) => {
                        // Drop voice audio while disconnected.
                    }
                    Some(WsOutgoing::Event(_)) => {
                        // Drop queued events while disconnected; UI re-syncs on Connected.
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_helpers_handle_http_https_and_trailing_slashes() {
        let client = SquadClient::new("http://100.108.251.44:8480/".into(), None);
        assert_eq!(client.base_url(), "http://100.108.251.44:8480");
        assert_eq!(
            client.absolute_url("/api/clips/abc/stream"),
            "http://100.108.251.44:8480/api/clips/abc/stream"
        );
        assert_eq!(
            client.absolute_url("api/clips/abc/thumb"),
            "http://100.108.251.44:8480/api/clips/abc/thumb"
        );
        assert_eq!(
            client.absolute_url("https://cdn.example.com/v.mp4"),
            "https://cdn.example.com/v.mp4"
        );

        assert_eq!(
            build_ws_url("http://100.108.251.44:8480/"),
            "ws://100.108.251.44:8480/ws"
        );
        assert_eq!(
            build_ws_url("https://clips.example.com"),
            "wss://clips.example.com/ws"
        );
        assert_eq!(
            build_ws_url("wss://clips.example.com/ws"),
            "wss://clips.example.com/ws"
        );
    }

    #[test]
    fn token_and_base_url_mutators_work() {
        let client = SquadClient::new("http://localhost:8480".into(), None);
        assert_eq!(client.token(), None);
        client.set_token(Some("tok-123".into()));
        assert_eq!(client.token().as_deref(), Some("tok-123"));
        client.set_base_url("https://squad.local:9000/".into());
        assert_eq!(client.base_url(), "https://squad.local:9000");
    }

    #[tokio::test]
    async fn ws_connect_authenticates_forwards_events_and_closes_cleanly() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let (mut sink, mut rx) = ws.split();

            // Expect ClientEvent::Authenticate first.
            let first = rx.next().await.unwrap().unwrap();
            let Message::Text(txt) = first else {
                panic!("expected text auth message");
            };
            let ev: ClientEvent = serde_json::from_str(txt.as_str()).unwrap();
            match ev {
                ClientEvent::Authenticate { token } => assert_eq!(token, "secret-tok"),
                other => panic!("unexpected first event: {other:?}"),
            }

            // Reply with Authenticated + echo binary voice frame.
            let auth_reply = serde_json::to_string(&ServerEvent::Authenticated {
                user_id: "u1".into(),
                username: "filip".into(),
                display_name: "Filip".into(),
                udp_voice_port: 8481,
            })
            .unwrap();
            sink.send(Message::Text(auth_reply.into())).await.unwrap();

            if let Some(Ok(Message::Binary(bin))) = rx.next().await {
                sink.send(Message::Binary(bin)).await.unwrap();
            }
            let _ = rx.next().await;
        });

        let client = SquadClient::new(format!("http://{addr}"), Some("secret-tok".into()));
        let (handle, mut incoming) = client.connect_ws().unwrap();

        let first = tokio::time::timeout(Duration::from_secs(3), incoming.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(first, WsIncoming::Connected));
        assert!(handle.is_connected());

        let second = tokio::time::timeout(Duration::from_secs(3), incoming.recv())
            .await
            .unwrap()
            .unwrap();
        match second {
            WsIncoming::Event(ServerEvent::Authenticated { username, .. }) => {
                assert_eq!(username, "filip");
            }
            other => panic!("expected Authenticated, got {other:?}"),
        }

        handle.send_voice_binary(vec![1, 2, 3, 4]).unwrap();
        let third = tokio::time::timeout(Duration::from_secs(3), incoming.recv())
            .await
            .unwrap()
            .unwrap();
        match third {
            WsIncoming::VoiceBinary(bytes) => assert_eq!(bytes, vec![1, 2, 3, 4]),
            other => panic!("expected VoiceBinary, got {other:?}"),
        }

        handle.close();
        assert!(!handle.is_connected());
        let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
    }

    #[test]
    fn ws_connect_without_runtime_returns_err_instead_of_panicking() {
        let client = SquadClient::new("http://127.0.0.1:1".into(), Some("secret-tok".into()));
        let err = match client.connect_ws() {
            Ok(_) => panic!("expected Err when no Tokio runtime is active"),
            Err(e) => e,
        };
        assert!(
            err.to_string().contains("Tokio runtime"),
            "unexpected error: {err:#}"
        );
    }

    #[test]
    fn ws_connect_works_when_entering_runtime_from_os_thread() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();

        let (addr, server) = rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                let (mut sink, mut rx) = ws.split();
                let _ = rx.next().await;
                let auth_reply = serde_json::to_string(&ServerEvent::Authenticated {
                    user_id: "u2".into(),
                    username: "babycoach".into(),
                    display_name: "babycoach".into(),
                    udp_voice_port: 8481,
                })
                .unwrap();
                let _ = sink.send(Message::Text(auth_reply.into())).await;
                let _ = rx.next().await;
            });
            (addr, server)
        });

        // Mirrors the exact IPC worker thread sequence after `rt.block_on(client.register(...))`:
        // the OS thread is outside Tokio and enters `rt` inside `AppBackend::connect_ws`.
        let client = SquadClient::new(format!("http://{addr}"), Some("tok-reg".into()));
        let (handle, mut incoming) = {
            let _guard = rt.enter();
            client.connect_ws().expect("connect_ws after entering runtime")
        };

        rt.block_on(async {
            let first = tokio::time::timeout(Duration::from_secs(3), incoming.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(first, WsIncoming::Connected));

            let second = tokio::time::timeout(Duration::from_secs(3), incoming.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(
                second,
                WsIncoming::Event(ServerEvent::Authenticated { ref username, .. }) if username == "babycoach"
            ));

            handle.close();
            let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
        });
    }
}
