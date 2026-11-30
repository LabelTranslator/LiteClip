use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::multipart::Field;
use axum::extract::{DefaultBodyLimit, FromRequestParts, Multipart, Path as AxumPath, Query, State};
use axum::http::header::{
    ACCEPT_RANGES, AUTHORIZATION, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE,
    CONTENT_TYPE, RANGE, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use liteclip_protocol::{
    AddFriendRequest, AddGroupMemberRequest, Album, AuthResponse, Channel, ChatMessage,
    ClipComment, CreateAlbumRequest, CreateChannelRequest, CreateCommentRequest, CreateDmRequest,
    CreateGroupDmRequest, CreateSquadRequest, DmConversation, EditMessageRequest, ErrorResponse,
    FriendEntry, HealthResponse, InviteUserToSquadRequest, JoinSquadRequest, LoginRequest,
    MessageAttachment, PROTOCOL_VERSION, ReactionSummary, RegisterRequest, SendMessageRequest,
    ServerEvent, Squad, SquadClip, SquadDetail, ToggleReactionRequest, UpdateAlbumRequest,
    UpdateChannelRequest, UpdateGroupDmRequest, UpdateProfileRequest, UpdateSquadRequest,
    UserPublic,
};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;
use uuid::Uuid;

use crate::db::{
    DbError, NewClipParams, UserRow, hash_password, random_color, verify_password,
};
use crate::state::AppState;
use crate::ws;

const MAX_UPLOAD_BYTES: usize = 512 * 1024 * 1024;
const MAX_AVATAR_BYTES: usize = 5 * 1024 * 1024;

// ---- Error Type ----

pub enum ApiError {
    BadRequest(String),
    Unauthorized(String),
    Forbidden(String),
    NotFound(String),
    Conflict(String),
    Internal(anyhow::Error),
}

impl From<DbError> for ApiError {
    fn from(err: DbError) -> Self {
        match err {
            DbError::NotFound(m) => Self::NotFound(m.into()),
            DbError::Conflict(m) => Self::Conflict(m),
            DbError::Forbidden(m) => Self::Forbidden(m.into()),
            DbError::BadRequest(m) => Self::BadRequest(m),
            DbError::Internal(e) => Self::Internal(e),
        }
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(err: anyhow::Error) -> Self {
        Self::Internal(err)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, msg) = match self {
            Self::BadRequest(m) => (StatusCode::BAD_REQUEST, m),
            Self::Unauthorized(m) => (StatusCode::UNAUTHORIZED, m),
            Self::Forbidden(m) => (StatusCode::FORBIDDEN, m),
            Self::NotFound(m) => (StatusCode::NOT_FOUND, m),
            Self::Conflict(m) => (StatusCode::CONFLICT, m),
            Self::Internal(err) => {
                tracing::error!("internal server error: {err:#}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal server error".into(),
                )
            }
        };
        (status, Json(ErrorResponse { error: msg })).into_response()
    }
}

type ApiResult<T> = Result<T, ApiError>;

// ---- Auth Extractor ----

struct AuthUser(UserRow);

impl FromRequestParts<Arc<AppState>> for AuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let token = extract_token_from_parts(parts)
            .ok_or_else(|| ApiError::Unauthorized("Missing authentication token".into()))?;
        let user = state
            .db
            .get_user_by_token(&token)?
            .ok_or_else(|| ApiError::Unauthorized("Invalid authentication token".into()))?;
        Ok(Self(user))
    }
}

fn extract_token_from_parts(parts: &Parts) -> Option<String> {
    if let Some(val) = parts.headers.get(AUTHORIZATION)
        && let Ok(s) = val.to_str()
    {
        let trimmed = s.trim();
        if let Some(rest) = trimmed
            .strip_prefix("Bearer ")
            .or_else(|| trimmed.strip_prefix("bearer "))
        {
            let tok = rest.trim();
            if !tok.is_empty() {
                return Some(tok.to_string());
            }
        }
    }
    if let Some(query) = parts.uri.query() {
        for pair in query.split('&') {
            if let Some(v) = pair.strip_prefix("token=")
                && !v.is_empty()
            {
                return Some(v.to_string());
            }
        }
    }
    None
}

// ---- Router ----

pub fn build_router(state: Arc<AppState>) -> Router {
    let upload_routes = Router::new()
        .route("/api/squads/{id}/clips", post(upload_clip))
        .route("/api/channels/{channel_id}/attachments", post(upload_attachment))
        .layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES));

    let avatar_upload_routes = Router::new()
        .route("/api/auth/avatar", post(upload_avatar).delete(delete_avatar))
        .layer(DefaultBodyLimit::max(MAX_AVATAR_BYTES));

    Router::new()
        .route("/", get(download_landing_page))
        .route("/download", get(download_latest_redirect))
        .route("/api/health", get(health))
        // Auth
        .route("/api/auth/register", post(register))
        .route("/api/auth/login", post(login))
        .route("/api/auth/me", get(get_me).patch(update_me))
        .route("/api/avatars/{user_id}", get(get_avatar))
        // Squads
        .route("/api/squads", get(list_squads).post(create_squad))
        .route("/api/squads/join", post(join_squad))
        .route(
            "/api/squads/{id}",
            get(get_squad_detail).patch(update_squad).delete(delete_squad),
        )
        .route("/api/squads/{id}/invite", post(regenerate_invite))
        .route("/api/squads/{id}/members", post(add_squad_member))
        .route(
            "/api/squads/{id}/members/{user_id}",
            delete(kick_squad_member),
        )
        .route("/api/squads/{id}/leave", delete(leave_squad))
        // Channels
        .route("/api/squads/{id}/channels", post(create_channel))
        .route(
            "/api/squads/{id}/channels/{channel_id}",
            patch(rename_channel).delete(delete_channel),
        )
        // Albums
        .route(
            "/api/squads/{id}/albums",
            get(list_albums).post(create_album),
        )
        .route(
            "/api/albums/{album_id}",
            patch(update_album).delete(delete_album),
        )
        .route(
            "/api/albums/{album_id}/clips/{clip_id}",
            post(add_clip_to_album).delete(remove_clip_from_album),
        )
        // Clips
        .route("/api/squads/{id}/clips", get(list_clips))
        .route("/api/clips/{clip_id}", get(get_clip).delete(delete_clip))
        .route("/api/clips/{clip_id}/stream", get(stream_clip))
        .route("/api/clips/{clip_id}/thumb", get(get_clip_thumb))
        .route("/api/clips/{clip_id}/reactions", post(toggle_reaction))
        .route(
            "/api/clips/{clip_id}/comments",
            get(list_comments).post(create_comment),
        )
        // Messages & Attachments
        .route(
            "/api/channels/{channel_id}/messages",
            get(list_messages).post(send_message),
        )
        .route(
            "/api/messages/{message_id}",
            patch(edit_message).delete(delete_message),
        )
        .route(
            "/api/messages/{message_id}/reactions",
            post(toggle_message_reaction),
        )
        .route("/api/messages/{message_id}/pin", post(toggle_pin_message))
        .route("/api/attachments/{att_id}", get(get_attachment))
        // Direct Messages, Group Chats, Friends & Blocks
        .route("/api/dms", get(list_dms).post(create_dm))
        .route("/api/dms/{channel_id}", delete(close_dm))
        .route("/api/groups", post(create_group_dm))
        .route("/api/groups/{channel_id}", patch(update_group_dm))
        .route("/api/groups/{channel_id}/members", post(add_group_member))
        .route("/api/groups/{channel_id}/leave", delete(leave_group_dm))
        .route("/api/friends", get(list_friends))
        .route("/api/friends/request", post(send_friend_request))
        .route("/api/friends/{user_id}/accept", post(accept_friend_request))
        .route("/api/friends/{user_id}", delete(remove_friend))
        .route("/api/blocks", get(list_blocked))
        .route("/api/blocks/{user_id}", post(block_user).delete(unblock_user))
        .route("/api/users/search", get(search_users))
        // Browser watch page & WebSocket
        .route("/watch/{clip_id}", get(watch_clip_page))
        .route("/ws", get(ws::ws_handler))
        .merge(upload_routes)
        .merge(avatar_upload_routes)
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

// ---- Health ----

async fn health(State(state): State<Arc<AppState>>) -> ApiResult<Json<HealthResponse>> {
    let total_clips = state.db.total_clips()?;
    let data_dir = state.data_dir.clone();
    let storage_bytes = tokio::task::spawn_blocking(move || compute_dir_size(&data_dir))
        .await
        .unwrap_or(0);

    Ok(Json(HealthResponse {
        status: "ok".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        protocol_version: PROTOCOL_VERSION,
        uptime_secs: state.started_at.elapsed().as_secs(),
        udp_voice_port: state.udp_voice_port,
        active_ws_connections: state.ws_hub.active_connections(),
        active_voice_rooms: state.voice_hub.active_room_count(),
        total_clips,
        storage_bytes,
    }))
}

fn compute_dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_file() {
            total = total.saturating_add(meta.len());
        } else if meta.is_dir() {
            total = total.saturating_add(compute_dir_size(&entry.path()));
        }
    }
    total
}

// ---- Auth ----

async fn register(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RegisterRequest>,
) -> ApiResult<Json<AuthResponse>> {
    let username = req.username.trim().to_string();
    if !(2..=32).contains(&username.len())
        || !username
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        return Err(ApiError::BadRequest(
            "Username must be 2-32 chars using letters, numbers, _, ., or -".into(),
        ));
    }
    if req.password.len() < 4 || req.password.len() > 256 {
        return Err(ApiError::BadRequest(
            "Password must be between 4 and 256 characters".into(),
        ));
    }

    let display_name = req
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| username.clone());
    if display_name.len() > 64 {
        return Err(ApiError::BadRequest(
            "Display name must be at most 64 characters".into(),
        ));
    }

    let avatar_color = req
        .avatar_color
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(random_color);

    let password = req.password;
    let password_hash = tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|e| ApiError::Internal(e.into()))??;

    let (user, token) =
        state
            .db
            .create_user(&username, &display_name, &password_hash, &avatar_color)?;

    Ok(Json(AuthResponse {
        token,
        user: user.into_public(false),
    }))
}

async fn login(
    State(state): State<Arc<AppState>>,
    Json(req): Json<LoginRequest>,
) -> ApiResult<Json<AuthResponse>> {
    let username = req.username.trim();
    if username.is_empty() || req.password.is_empty() {
        return Err(ApiError::Unauthorized(
            "Invalid username or password".into(),
        ));
    }
    let user = state
        .db
        .get_user_by_username(username)?
        .ok_or_else(|| ApiError::Unauthorized("Invalid username or password".into()))?;

    let password = req.password;
    let stored_hash = user.password_hash.clone();
    let valid = tokio::task::spawn_blocking(move || verify_password(&password, &stored_hash))
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;

    if !valid {
        return Err(ApiError::Unauthorized(
            "Invalid username or password".into(),
        ));
    }

    let token = state.db.create_session(&user.id)?;
    let online = state.ws_hub.is_online(&user.id);
    Ok(Json(AuthResponse {
        token,
        user: user.into_public(online),
    }))
}

async fn get_me(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<UserPublic>> {
    let online = state.ws_hub.is_online(&user.id);
    Ok(Json(user.into_public(online)))
}

async fn update_me(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Json(req): Json<UpdateProfileRequest>,
) -> ApiResult<Json<UserPublic>> {
    let display_name = match req.display_name {
        Some(ref s) => {
            let t = s.trim();
            if t.is_empty() || t.len() > 64 {
                return Err(ApiError::BadRequest(
                    "Display name must be 1-64 characters".into(),
                ));
            }
            Some(t)
        }
        None => None,
    };
    let avatar_color = req
        .avatar_color
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let updated = state
        .db
        .update_user_profile(&user.id, display_name, avatar_color)?;
    let online = state.ws_hub.is_online(&updated.id);
    let pub_user = updated.into_public(online);
    state.broadcast_user_updated(&pub_user);
    Ok(Json(pub_user))
}

fn detect_image_type(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        Some(("png", "image/png"))
    } else if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        Some(("jpg", "image/jpeg"))
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(("webp", "image/webp"))
    } else if bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        Some(("gif", "image/gif"))
    } else {
        None
    }
}

fn content_type_for_avatar_ext(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => "application/octet-stream",
    }
}

async fn upload_avatar(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    body: Bytes,
) -> ApiResult<Json<UserPublic>> {
    if body.is_empty() || body.len() > MAX_AVATAR_BYTES {
        return Err(ApiError::BadRequest(
            "Avatar image must be between 1 byte and 5 MB".into(),
        ));
    }
    let Some((ext, _ct)) = detect_image_type(&body) else {
        return Err(ApiError::BadRequest(
            "Avatar must be a valid PNG, JPEG, WebP, or GIF image".into(),
        ));
    };

    tokio::fs::create_dir_all(state.avatars_dir())
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;

    let target = state.avatar_path(&user.id, ext);
    let tmp = target.with_extension(format!("{ext}.tmp"));
    tokio::fs::write(&tmp, &body)
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
    tokio::fs::rename(&tmp, &target)
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;

    let (updated, prev_ext) = state.db.update_user_avatar(&user.id, Some(ext))?;
    if let Some(old) = prev_ext
        && old != ext
    {
        let _ = tokio::fs::remove_file(state.avatar_path(&user.id, &old)).await;
    }

    let online = state.ws_hub.is_online(&updated.id);
    let pub_user = updated.into_public(online);
    state.broadcast_user_updated(&pub_user);
    Ok(Json(pub_user))
}

async fn delete_avatar(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<UserPublic>> {
    let (updated, prev_ext) = state.db.update_user_avatar(&user.id, None)?;
    if let Some(old) = prev_ext {
        let _ = tokio::fs::remove_file(state.avatar_path(&user.id, &old)).await;
    }
    let online = state.ws_hub.is_online(&updated.id);
    let pub_user = updated.into_public(online);
    state.broadcast_user_updated(&pub_user);
    Ok(Json(pub_user))
}

#[derive(Deserialize)]
struct AvatarQuery {
    v: Option<String>,
}

async fn get_avatar(
    State(state): State<Arc<AppState>>,
    AxumPath(user_id): AxumPath<String>,
    Query(q): Query<AvatarQuery>,
) -> ApiResult<Response> {
    let Some(user) = state.db.get_user_by_id(&user_id)? else {
        return Err(ApiError::NotFound("Avatar not found".into()));
    };
    let Some(ext) = user.avatar_ext.as_deref().filter(|s| !s.is_empty()) else {
        return Err(ApiError::NotFound("Avatar not found".into()));
    };
    let path = state.avatar_path(&user.id, ext);
    let data = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError::NotFound("Avatar not found".into()))?;
    let cache = if q.v.is_some() {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=60"
    };
    let resp = Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, content_type_for_avatar_ext(ext))
        .header(CONTENT_LENGTH, data.len())
        .header(CACHE_CONTROL, cache)
        .header(X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(Body::from(data))
        .map_err(|e| ApiError::Internal(e.into()))?;
    Ok(resp)
}

// ---- Squads ----

async fn list_squads(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Vec<Squad>>> {
    Ok(Json(state.db.list_user_squads(&user.id)?))
}

async fn create_squad(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Json(req): Json<CreateSquadRequest>,
) -> ApiResult<Json<SquadDetail>> {
    let name = req.name.trim();
    if name.is_empty() || name.len() > 64 {
        return Err(ApiError::BadRequest(
            "Squad name must be 1-64 characters".into(),
        ));
    }
    let color = req
        .icon_color
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(random_color);

    let squad_id = state.db.create_squad(&user.id, name, &color)?;
    Ok(Json(state.build_squad_detail(&squad_id)?))
}

async fn join_squad(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Json(req): Json<JoinSquadRequest>,
) -> ApiResult<Json<SquadDetail>> {
    let squad_id = state.db.join_squad_by_invite(&user.id, &req.invite_code)?;
    Ok(Json(state.build_squad_detail(&squad_id)?))
}

async fn get_squad_detail(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(squad_id): AxumPath<String>,
) -> ApiResult<Json<SquadDetail>> {
    if !state.db.is_squad_member(&squad_id, &user.id)? {
        return Err(ApiError::Forbidden("Not a member of this squad".into()));
    }
    Ok(Json(state.build_squad_detail(&squad_id)?))
}

async fn regenerate_invite(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(squad_id): AxumPath<String>,
) -> ApiResult<Json<Squad>> {
    let role = state
        .db
        .get_squad_role(&squad_id, &user.id)?
        .ok_or_else(|| ApiError::Forbidden("Not a member of this squad".into()))?;
    if role != "owner" && role != "admin" {
        return Err(ApiError::Forbidden(
            "Only squad owners or admins can regenerate invite codes".into(),
        ));
    }
    let squad = state.db.regenerate_invite_code(&squad_id)?;
    state.broadcast_to_squad(
        &squad_id,
        &ServerEvent::SquadUpdated {
            squad: squad.clone(),
        },
        None,
    );
    Ok(Json(squad))
}

async fn update_squad(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(squad_id): AxumPath<String>,
    Json(req): Json<UpdateSquadRequest>,
) -> ApiResult<Json<Squad>> {
    let role = state
        .db
        .get_squad_role(&squad_id, &user.id)?
        .ok_or_else(|| ApiError::Forbidden("Not a member of this squad".into()))?;
    if role != "owner" && role != "admin" {
        return Err(ApiError::Forbidden(
            "Only squad owners or admins can update squad settings".into(),
        ));
    }
    let name = match req.name {
        Some(ref s) => {
            let t = s.trim();
            if t.is_empty() || t.len() > 64 {
                return Err(ApiError::BadRequest(
                    "Squad name must be 1-64 characters".into(),
                ));
            }
            Some(t)
        }
        None => None,
    };
    let icon_color = req
        .icon_color
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let squad = state.db.update_squad(&squad_id, name, icon_color)?;
    state.broadcast_to_squad(
        &squad_id,
        &ServerEvent::SquadUpdated {
            squad: squad.clone(),
        },
        None,
    );
    Ok(Json(squad))
}

async fn leave_squad(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(squad_id): AxumPath<String>,
) -> ApiResult<StatusCode> {
    let left_squad = state.db.leave_squad(&squad_id, &user.id)?;

    if let Some(left) = state
        .voice_hub
        .leave_user_if_in_channels(&user.id, &left_squad.voice_channel_ids)
    {
        state.broadcast_to_squad(
            &squad_id,
            &ServerEvent::VoiceUserLeft {
                channel_id: left.channel_id,
                user_id: left.user_id,
                speaker_id: left.speaker_id,
            },
            None,
        );
    }

    for (clip_id, has_thumb) in left_squad.deleted_clips {
        let _ = tokio::fs::remove_file(state.clip_path(&clip_id)).await;
        if has_thumb {
            let _ = tokio::fs::remove_file(state.thumb_path(&clip_id)).await;
        }
    }

    Ok(StatusCode::NO_CONTENT)
}

async fn kick_squad_member(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath((squad_id, target_user_id)): AxumPath<(String, String)>,
) -> ApiResult<Json<SquadDetail>> {
    let voice_channel_ids =
        state
            .db
            .kick_squad_member(&squad_id, &user.id, &target_user_id)?;

    if let Some(left) = state
        .voice_hub
        .leave_user_if_in_channels(&target_user_id, &voice_channel_ids)
    {
        state.broadcast_to_squad(
            &squad_id,
            &ServerEvent::VoiceUserLeft {
                channel_id: left.channel_id,
                user_id: left.user_id,
                speaker_id: left.speaker_id,
            },
            None,
        );
    }

    state.ws_hub.send_to_users(
        std::slice::from_ref(&target_user_id),
        &ServerEvent::SquadRemoved {
            squad_id: squad_id.clone(),
        },
        None,
    );

    let detail = state.build_squad_detail(&squad_id)?;
    state.broadcast_to_squad(
        &squad_id,
        &ServerEvent::SquadUpdated {
            squad: detail.squad.clone(),
        },
        None,
    );
    Ok(Json(detail))
}

async fn delete_squad(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(squad_id): AxumPath<String>,
) -> ApiResult<StatusCode> {
    let (member_ids, voice_channel_ids, deleted_clips) =
        state.db.delete_squad(&squad_id, &user.id)?;

    for uid in &member_ids {
        let _ = state
            .voice_hub
            .leave_user_if_in_channels(uid, &voice_channel_ids);
    }

    state.ws_hub.send_to_users(
        &member_ids,
        &ServerEvent::SquadRemoved { squad_id },
        None,
    );

    for (clip_id, has_thumb) in deleted_clips {
        let _ = tokio::fs::remove_file(state.clip_path(&clip_id)).await;
        if has_thumb {
            let _ = tokio::fs::remove_file(state.thumb_path(&clip_id)).await;
        }
    }

    Ok(StatusCode::NO_CONTENT)
}

// ---- Channels ----

async fn create_channel(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(squad_id): AxumPath<String>,
    Json(req): Json<CreateChannelRequest>,
) -> ApiResult<Json<Channel>> {
    if !state.db.is_squad_member(&squad_id, &user.id)? {
        return Err(ApiError::Forbidden("Not a member of this squad".into()));
    }
    let name = req.name.trim();
    if name.is_empty() || name.len() > 64 {
        return Err(ApiError::BadRequest(
            "Channel name must be 1-64 characters".into(),
        ));
    }
    let channel = state.db.create_squad_channel(&squad_id, name, req.kind)?;
    Ok(Json(channel))
}

async fn rename_channel(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath((squad_id, channel_id)): AxumPath<(String, String)>,
    Json(req): Json<UpdateChannelRequest>,
) -> ApiResult<Json<Channel>> {
    if !state.db.is_squad_member(&squad_id, &user.id)? {
        return Err(ApiError::Forbidden("Not a member of this squad".into()));
    }
    let name = req.name.trim();
    if name.is_empty() || name.len() > 64 {
        return Err(ApiError::BadRequest(
            "Channel name must be 1-64 characters".into(),
        ));
    }
    let ch = state.db.rename_squad_channel(&squad_id, &channel_id, name)?;
    Ok(Json(ch))
}

async fn delete_channel(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath((squad_id, channel_id)): AxumPath<(String, String)>,
) -> ApiResult<StatusCode> {
    if !state.db.is_squad_member(&squad_id, &user.id)? {
        return Err(ApiError::Forbidden("Not a member of this squad".into()));
    }
    state.db.delete_squad_channel(&squad_id, &channel_id)?;

    for left in state.voice_hub.kick_channel(&channel_id) {
        state.broadcast_to_squad(
            &squad_id,
            &ServerEvent::VoiceUserLeft {
                channel_id: left.channel_id,
                user_id: left.user_id,
                speaker_id: left.speaker_id,
            },
            None,
        );
    }

    Ok(StatusCode::NO_CONTENT)
}

// ---- Albums ----

async fn list_albums(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(squad_id): AxumPath<String>,
) -> ApiResult<Json<Vec<Album>>> {
    if !state.db.is_squad_member(&squad_id, &user.id)? {
        return Err(ApiError::Forbidden("Not a member of this squad".into()));
    }
    Ok(Json(state.db.list_squad_albums(&squad_id)?))
}

async fn create_album(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(squad_id): AxumPath<String>,
    Json(req): Json<CreateAlbumRequest>,
) -> ApiResult<Json<Album>> {
    if !state.db.is_squad_member(&squad_id, &user.id)? {
        return Err(ApiError::Forbidden("Not a member of this squad".into()));
    }
    let name = req.name.trim();
    if name.is_empty() || name.len() > 64 {
        return Err(ApiError::BadRequest(
            "Album name must be 1-64 characters".into(),
        ));
    }
    let album = state
        .db
        .create_album(&squad_id, &user.id, name, req.description.trim())?;
    state.broadcast_to_squad(
        &squad_id,
        &ServerEvent::AlbumUpdated {
            squad_id: squad_id.clone(),
            album: album.clone(),
        },
        None,
    );
    Ok(Json(album))
}

async fn update_album(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(album_id): AxumPath<String>,
    Json(req): Json<UpdateAlbumRequest>,
) -> ApiResult<Json<Album>> {
    let existing = state.db.get_album(&album_id)?;
    if !state.db.is_squad_member(&existing.squad_id, &user.id)? {
        return Err(ApiError::Forbidden("Not a member of this squad".into()));
    }
    let name = match req.name {
        Some(ref s) => {
            let t = s.trim();
            if t.is_empty() || t.len() > 64 {
                return Err(ApiError::BadRequest(
                    "Album name must be 1-64 characters".into(),
                ));
            }
            Some(t)
        }
        None => None,
    };
    let description = req.description.as_deref().map(str::trim);
    let album = state.db.update_album(&album_id, name, description)?;
    state.broadcast_to_squad(
        &album.squad_id,
        &ServerEvent::AlbumUpdated {
            squad_id: album.squad_id.clone(),
            album: album.clone(),
        },
        None,
    );
    Ok(Json(album))
}

async fn delete_album(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(album_id): AxumPath<String>,
) -> ApiResult<StatusCode> {
    let existing = state.db.get_album(&album_id)?;
    if !state.db.is_squad_member(&existing.squad_id, &user.id)? {
        return Err(ApiError::Forbidden("Not a member of this squad".into()));
    }
    state.db.delete_album(&album_id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn add_clip_to_album(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath((album_id, clip_id)): AxumPath<(String, String)>,
) -> ApiResult<Json<Album>> {
    let existing = state.db.get_album(&album_id)?;
    if !state.db.is_squad_member(&existing.squad_id, &user.id)? {
        return Err(ApiError::Forbidden("Not a member of this squad".into()));
    }
    let album = state.db.add_clip_to_album(&album_id, &clip_id)?;
    state.broadcast_to_squad(
        &album.squad_id,
        &ServerEvent::AlbumUpdated {
            squad_id: album.squad_id.clone(),
            album: album.clone(),
        },
        None,
    );
    Ok(Json(album))
}

async fn remove_clip_from_album(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath((album_id, clip_id)): AxumPath<(String, String)>,
) -> ApiResult<StatusCode> {
    let existing = state.db.get_album(&album_id)?;
    if !state.db.is_squad_member(&existing.squad_id, &user.id)? {
        return Err(ApiError::Forbidden("Not a member of this squad".into()));
    }
    let album = state.db.remove_clip_from_album(&album_id, &clip_id)?;
    let squad_id = album.squad_id.clone();
    state.broadcast_to_squad(
        &squad_id,
        &ServerEvent::AlbumUpdated {
            squad_id: squad_id.clone(),
            album,
        },
        None,
    );
    Ok(StatusCode::NO_CONTENT)
}

// ---- Clips ----

#[derive(Debug, Deserialize)]
struct ClipsQuery {
    album_id: Option<String>,
    q: Option<String>,
}

async fn list_clips(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(squad_id): AxumPath<String>,
    Query(query): Query<ClipsQuery>,
) -> ApiResult<Json<Vec<SquadClip>>> {
    if !state.db.is_squad_member(&squad_id, &user.id)? {
        return Err(ApiError::Forbidden("Not a member of this squad".into()));
    }
    let clips = state.db.list_squad_clips(
        &squad_id,
        &user.id,
        query.album_id.as_deref(),
        query.q.as_deref(),
    )?;
    Ok(Json(clips))
}

async fn upload_clip(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(squad_id): AxumPath<String>,
    mut multipart: Multipart,
) -> ApiResult<Json<SquadClip>> {
    if !state.db.is_squad_member(&squad_id, &user.id)? {
        return Err(ApiError::Forbidden("Not a member of this squad".into()));
    }

    let clip_id = Uuid::new_v4().to_string();
    let clip_dest = state.clip_path(&clip_id);
    let thumb_dest = state.thumb_path(&clip_id);

    let mut video_size: Option<u64> = None;
    let mut has_thumb = false;
    let mut title: Option<String> = None;
    let mut description = String::new();
    let mut game: Option<String> = None;
    let mut duration = 0.0f64;
    let mut width = 0i32;
    let mut height = 0i32;
    let mut album_id: Option<String> = None;
    let mut post_channel_id: Option<String> = None;

    let parse_res: ApiResult<()> = async {
        while let Some(mut field) = multipart
            .next_field()
            .await
            .map_err(|e| ApiError::BadRequest(format!("Multipart error: {e}")))?
        {
            let name = field.name().unwrap_or("").to_string();
            match name.as_str() {
                "video" => {
                    let bytes = stream_field_to_file(&mut field, &clip_dest).await?;
                    video_size = Some(bytes);
                }
                "thumb" => {
                    let bytes = stream_field_to_file(&mut field, &thumb_dest).await?;
                    if bytes > 0 {
                        has_thumb = true;
                    } else {
                        let _ = tokio::fs::remove_file(&thumb_dest).await;
                    }
                }
                "title" => {
                    title = Some(read_text_field(field).await?);
                }
                "description" => {
                    description = read_text_field(field).await?;
                }
                "game" => {
                    let v = read_text_field(field).await?;
                    let t = v.trim();
                    game = if t.is_empty() {
                        None
                    } else {
                        Some(t.to_string())
                    };
                }
                "duration" => {
                    let v = read_text_field(field).await?;
                    if let Ok(d) = v.trim().parse::<f64>()
                        && d.is_finite()
                        && d >= 0.0
                    {
                        duration = d;
                    }
                }
                "width" => {
                    let v = read_text_field(field).await?;
                    if let Ok(w) = v.trim().parse::<i32>() {
                        width = w.max(0);
                    }
                }
                "height" => {
                    let v = read_text_field(field).await?;
                    if let Ok(h) = v.trim().parse::<i32>() {
                        height = h.max(0);
                    }
                }
                "album_id" => {
                    let v = read_text_field(field).await?;
                    let t = v.trim();
                    album_id = if t.is_empty() {
                        None
                    } else {
                        Some(t.to_string())
                    };
                }
                "post_channel_id" => {
                    let v = read_text_field(field).await?;
                    let t = v.trim();
                    post_channel_id = if t.is_empty() {
                        None
                    } else {
                        Some(t.to_string())
                    };
                }
                _ => {}
            }
        }
        Ok(())
    }
    .await;

    if let Err(err) = parse_res {
        cleanup_upload_files(&clip_dest, &thumb_dest).await;
        return Err(err);
    }

    let Some(size_bytes) = video_size.filter(|&s| s > 0) else {
        cleanup_upload_files(&clip_dest, &thumb_dest).await;
        return Err(ApiError::BadRequest(
            "Required non-empty 'video' file field is missing".into(),
        ));
    };

    let clean_title = title.as_deref().map(str::trim).unwrap_or("").to_string();
    if clean_title.is_empty() || clean_title.len() > 160 {
        cleanup_upload_files(&clip_dest, &thumb_dest).await;
        return Err(ApiError::BadRequest(
            "Required 'title' field must be 1-160 characters".into(),
        ));
    }

    let created = state.db.create_clip(NewClipParams {
        id: clip_id,
        squad_id: squad_id.clone(),
        uploader_id: user.id,
        title: clean_title,
        description: description.trim().to_string(),
        game,
        duration,
        width,
        height,
        size_bytes: size_bytes as i64,
        has_thumb,
        album_id,
        post_channel_id,
    });

    let (clip, updated_album, posted_msg) = match created {
        Ok(res) => res,
        Err(err) => {
            cleanup_upload_files(&clip_dest, &thumb_dest).await;
            return Err(err.into());
        }
    };

    state.broadcast_to_squad(
        &squad_id,
        &ServerEvent::ClipPosted {
            squad_id: squad_id.clone(),
            clip: clip.clone(),
        },
        None,
    );
    if let Some(album) = updated_album {
        state.broadcast_to_squad(
            &squad_id,
            &ServerEvent::AlbumUpdated {
                squad_id: squad_id.clone(),
                album,
            },
            None,
        );
    }
    if let Some(message) = posted_msg {
        let ch_id = message.channel_id.clone();
        state.broadcast_to_channel(
            &ch_id,
            &ServerEvent::MessageCreated { message },
            None,
        );
    }

    Ok(Json(clip))
}

async fn get_clip(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(clip_id): AxumPath<String>,
) -> ApiResult<Json<SquadClip>> {
    let clip = state.db.get_clip(&clip_id, Some(&user.id))?;
    if !state.db.is_squad_member(&clip.squad_id, &user.id)? {
        return Err(ApiError::Forbidden("Not a member of this squad".into()));
    }
    Ok(Json(clip))
}

async fn delete_clip(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(clip_id): AxumPath<String>,
) -> ApiResult<StatusCode> {
    let had_thumb = state.db.delete_clip(&clip_id, &user.id)?;
    let _ = tokio::fs::remove_file(state.clip_path(&clip_id)).await;
    if had_thumb {
        let _ = tokio::fs::remove_file(state.thumb_path(&clip_id)).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn stream_clip(
    State(state): State<Arc<AppState>>,
    AxumPath(clip_id): AxumPath<String>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    // Verify clip exists in DB before serving file.
    let _ = state.db.get_clip(&clip_id, None)?;
    let path = state.clip_path(&clip_id);
    let mut file = tokio::fs::File::open(&path)
        .await
        .map_err(|_| ApiError::NotFound("Clip media file not found".into()))?;
    let meta = file
        .metadata()
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
    let file_len = meta.len();

    if let Some(range_val) = headers.get(RANGE) {
        let range_str = range_val
            .to_str()
            .map_err(|_| ApiError::BadRequest("Invalid Range header".into()))?;
        let Some((start, end)) = parse_byte_range(range_str, file_len) else {
            let mut resp = Response::new(Body::empty());
            *resp.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            resp.headers_mut()
                .insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
            if let Ok(cr) = HeaderValue::from_str(&format!("bytes */{file_len}")) {
                resp.headers_mut().insert(CONTENT_RANGE, cr);
            }
            return Ok(resp);
        };

        let chunk_len = end - start + 1;
        file.seek(SeekFrom::Start(start))
            .await
            .map_err(|e| ApiError::Internal(e.into()))?;
        let stream = ReaderStream::new(file.take(chunk_len));

        let mut resp = Response::new(Body::from_stream(stream));
        *resp.status_mut() = StatusCode::PARTIAL_CONTENT;
        let h = resp.headers_mut();
        h.insert(CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
        h.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        h.insert(
            CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {start}-{end}/{file_len}"))
                .map_err(|e| ApiError::Internal(e.into()))?,
        );
        h.insert(
            CONTENT_LENGTH,
            HeaderValue::from_str(&chunk_len.to_string())
                .map_err(|e| ApiError::Internal(e.into()))?,
        );
        return Ok(resp);
    }

    let stream = ReaderStream::new(file);
    let mut resp = Response::new(Body::from_stream(stream));
    *resp.status_mut() = StatusCode::OK;
    let h = resp.headers_mut();
    h.insert(CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
    h.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    h.insert(
        CONTENT_LENGTH,
        HeaderValue::from_str(&file_len.to_string()).map_err(|e| ApiError::Internal(e.into()))?,
    );
    Ok(resp)
}

fn parse_byte_range(header: &str, file_len: u64) -> Option<(u64, u64)> {
    if file_len == 0 {
        return None;
    }
    let spec = header.trim().strip_prefix("bytes=")?;
    let first = spec.split(',').next()?.trim();
    let (start_s, end_s) = first.split_once('-')?;
    let start_s = start_s.trim();
    let end_s = end_s.trim();

    if start_s.is_empty() {
        // Suffix byte range: bytes=-N
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = file_len.saturating_sub(suffix);
        Some((start, file_len - 1))
    } else {
        let start: u64 = start_s.parse().ok()?;
        if start >= file_len {
            return None;
        }
        let end = if end_s.is_empty() {
            file_len - 1
        } else {
            end_s.parse::<u64>().ok()?.min(file_len - 1)
        };
        if start > end {
            return None;
        }
        Some((start, end))
    }
}

async fn get_clip_thumb(
    State(state): State<Arc<AppState>>,
    AxumPath(clip_id): AxumPath<String>,
) -> ApiResult<Response> {
    let clip = state.db.get_clip(&clip_id, None)?;
    if !clip.has_thumb {
        return Err(ApiError::NotFound("Clip has no thumbnail".into()));
    }
    let file = tokio::fs::File::open(state.thumb_path(&clip_id))
        .await
        .map_err(|_| ApiError::NotFound("Thumbnail file not found".into()))?;
    let meta = file
        .metadata()
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
    let stream = ReaderStream::new(file);

    let mut resp = Response::new(Body::from_stream(stream));
    let h = resp.headers_mut();
    h.insert(CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
    h.insert(
        CONTENT_LENGTH,
        HeaderValue::from_str(&meta.len().to_string()).map_err(|e| ApiError::Internal(e.into()))?,
    );
    h.insert(
        CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=3600"),
    );
    Ok(resp)
}

async fn toggle_reaction(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(clip_id): AxumPath<String>,
    Json(req): Json<ToggleReactionRequest>,
) -> ApiResult<Json<Vec<ReactionSummary>>> {
    let clip = state.db.get_clip(&clip_id, Some(&user.id))?;
    if !state.db.is_squad_member(&clip.squad_id, &user.id)? {
        return Err(ApiError::Forbidden("Not a member of this squad".into()));
    }
    let emoji = req.emoji.trim();
    if emoji.is_empty() || emoji.len() > 32 {
        return Err(ApiError::BadRequest("Invalid emoji".into()));
    }
    let summary = state.db.toggle_reaction(&clip_id, &user.id, emoji)?;
    Ok(Json(summary))
}

async fn list_comments(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(clip_id): AxumPath<String>,
) -> ApiResult<Json<Vec<ClipComment>>> {
    let clip = state.db.get_clip(&clip_id, Some(&user.id))?;
    if !state.db.is_squad_member(&clip.squad_id, &user.id)? {
        return Err(ApiError::Forbidden("Not a member of this squad".into()));
    }
    Ok(Json(state.db.list_clip_comments(&clip_id)?))
}

async fn create_comment(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(clip_id): AxumPath<String>,
    Json(req): Json<CreateCommentRequest>,
) -> ApiResult<Json<ClipComment>> {
    let clip = state.db.get_clip(&clip_id, Some(&user.id))?;
    if !state.db.is_squad_member(&clip.squad_id, &user.id)? {
        return Err(ApiError::Forbidden("Not a member of this squad".into()));
    }
    let content = req.content.trim();
    if content.is_empty() || content.len() > 2000 {
        return Err(ApiError::BadRequest(
            "Comment must be 1-2000 characters".into(),
        ));
    }
    Ok(Json(state.db.create_clip_comment(&clip_id, &user.id, content)?))
}

// ---- Messages & Attachments ----

#[derive(Debug, Deserialize)]
struct MessagesQuery {
    before: Option<i64>,
    limit: Option<usize>,
    q: Option<String>,
    pinned: Option<bool>,
}

async fn list_messages(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(channel_id): AxumPath<String>,
    Query(query): Query<MessagesQuery>,
) -> ApiResult<Json<Vec<ChatMessage>>> {
    let _ = state.db.user_has_channel_access(&channel_id, &user.id)?;
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let messages = state.db.list_channel_messages(
        &channel_id,
        &user.id,
        query.before,
        limit,
        query.q.as_deref(),
        query.pinned.unwrap_or(false),
    )?;
    Ok(Json(messages))
}

async fn send_message(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(channel_id): AxumPath<String>,
    Json(req): Json<SendMessageRequest>,
) -> ApiResult<Json<ChatMessage>> {
    let _ = state.db.user_has_channel_access(&channel_id, &user.id)?;
    let content = req.content.trim();
    if content.is_empty() && req.clip_id.is_none() && req.attachment_id.is_none() {
        return Err(ApiError::BadRequest("Message cannot be empty".into()));
    }
    if content.len() > 4000 {
        return Err(ApiError::BadRequest(
            "Message must be at most 4000 characters".into(),
        ));
    }
    let message = state.db.create_message(
        &channel_id,
        &user.id,
        content,
        req.clip_id.as_deref(),
        req.attachment_id.as_deref(),
        req.reply_to_id.as_deref(),
    )?;
    state.broadcast_to_channel(
        &channel_id,
        &ServerEvent::MessageCreated {
            message: message.clone(),
        },
        None,
    );
    Ok(Json(message))
}

async fn edit_message(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(message_id): AxumPath<String>,
    Json(req): Json<EditMessageRequest>,
) -> ApiResult<Json<ChatMessage>> {
    let content = req.content.trim();
    if content.is_empty() || content.len() > 4000 {
        return Err(ApiError::BadRequest(
            "Message must be 1-4000 characters".into(),
        ));
    }
    let message = state.db.edit_message(&message_id, &user.id, content)?;
    state.broadcast_to_channel(
        &message.channel_id,
        &ServerEvent::MessageUpdated {
            message: message.clone(),
        },
        None,
    );
    Ok(Json(message))
}

async fn delete_message(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(message_id): AxumPath<String>,
) -> ApiResult<StatusCode> {
    let channel_id = state.db.delete_message(&message_id, &user.id)?;
    state.broadcast_to_channel(
        &channel_id,
        &ServerEvent::MessageDeleted {
            channel_id: channel_id.clone(),
            message_id,
        },
        None,
    );
    Ok(StatusCode::NO_CONTENT)
}

async fn toggle_message_reaction(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(message_id): AxumPath<String>,
    Json(req): Json<ToggleReactionRequest>,
) -> ApiResult<Json<Vec<ReactionSummary>>> {
    let emoji = req.emoji.trim();
    if emoji.is_empty() || emoji.len() > 32 {
        return Err(ApiError::BadRequest("Invalid reaction emoji".into()));
    }
    let (channel_id, reactions) = state
        .db
        .toggle_message_reaction(&message_id, &user.id, emoji)?;
    let broadcast_reactions: Vec<ReactionSummary> = reactions
        .iter()
        .map(|r| ReactionSummary {
            emoji: r.emoji.clone(),
            count: r.count,
            reacted_by_me: false,
        })
        .collect();
    state.broadcast_to_channel(
        &channel_id,
        &ServerEvent::MessageReactionsUpdated {
            channel_id: channel_id.clone(),
            message_id,
            reactions: broadcast_reactions,
        },
        None,
    );
    Ok(Json(reactions))
}

async fn toggle_pin_message(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(message_id): AxumPath<String>,
) -> ApiResult<Json<ChatMessage>> {
    let message = state.db.toggle_pin_message(&message_id, &user.id)?;
    state.broadcast_to_channel(
        &message.channel_id,
        &ServerEvent::MessageUpdated {
            message: message.clone(),
        },
        None,
    );
    Ok(Json(message))
}

async fn upload_attachment(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(channel_id): AxumPath<String>,
    mut multipart: Multipart,
) -> ApiResult<Json<MessageAttachment>> {
    let _ = state.db.user_has_channel_access(&channel_id, &user.id)?;

    let att_id = Uuid::new_v4().to_string();
    let dest = state.attachment_path(&att_id);

    let mut uploaded: Option<(String, String, u64)> = None;
    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::BadRequest(format!("Multipart error: {e}")))?
    {
        if field.name() == Some("file") {
            let filename = field
                .file_name()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("attachment")
                .to_string();
            let content_type = field
                .content_type()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("application/octet-stream")
                .to_string();
            let size = stream_field_to_file(&mut field, &dest).await?;
            uploaded = Some((filename, content_type, size));
            break;
        }
    }

    let Some((filename, content_type, size)) = uploaded else {
        let _ = tokio::fs::remove_file(&dest).await;
        return Err(ApiError::BadRequest(
            "Required 'file' multipart field is missing".into(),
        ));
    };

    match state
        .db
        .create_attachment(&att_id, &user.id, &filename, &content_type, size as i64)
    {
        Ok(row) => Ok(Json(row.into_public())),
        Err(err) => {
            let _ = tokio::fs::remove_file(&dest).await;
            Err(err.into())
        }
    }
}

async fn get_attachment(
    State(state): State<Arc<AppState>>,
    AuthUser(_user): AuthUser,
    AxumPath(att_id): AxumPath<String>,
) -> ApiResult<Response> {
    let att = state.db.get_attachment(&att_id)?;
    let file = tokio::fs::File::open(state.attachment_path(&att_id))
        .await
        .map_err(|_| ApiError::NotFound("Attachment file not found".into()))?;
    let meta = file
        .metadata()
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;
    let stream = ReaderStream::new(file);

    let mut resp = Response::new(Body::from_stream(stream));
    let h = resp.headers_mut();
    let content_type = HeaderValue::from_str(&att.content_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    h.insert(CONTENT_TYPE, content_type);
    h.insert(
        CONTENT_LENGTH,
        HeaderValue::from_str(&meta.len().to_string()).map_err(|e| ApiError::Internal(e.into()))?,
    );
    let safe_name: String = att
        .filename
        .chars()
        .filter(|c| !matches!(c, '"' | '\\' | '\r' | '\n'))
        .collect();
    if let Ok(disp) = HeaderValue::from_str(&format!("inline; filename=\"{safe_name}\"")) {
        h.insert(CONTENT_DISPOSITION, disp);
    }
    Ok(resp)
}

// ---- Direct Messages & Group Chats ----

fn populate_dm_online(state: &AppState, dm: &mut DmConversation) {
    state.ws_hub.hydrate_user_presence(&mut dm.peer);
    for m in &mut dm.members {
        state.ws_hub.hydrate_user_presence(m);
    }
}

async fn list_dms(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Vec<DmConversation>>> {
    let mut dms = state.db.list_dms(&user.id)?;
    for dm in &mut dms {
        populate_dm_online(&state, dm);
    }
    Ok(Json(dms))
}

async fn create_dm(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Json(req): Json<CreateDmRequest>,
) -> ApiResult<Json<DmConversation>> {
    let username = req.username.trim();
    if username.is_empty() {
        return Err(ApiError::BadRequest("Username is required".into()));
    }
    let mut dm = state.db.get_or_create_dm(&user.id, username)?;
    populate_dm_online(&state, &mut dm);
    Ok(Json(dm))
}

async fn close_dm(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(channel_id): AxumPath<String>,
) -> ApiResult<StatusCode> {
    let was_direct = state.db.close_dm(&channel_id, &user.id)?;
    if !was_direct {
        return leave_group_dm(State(state), AuthUser(user), AxumPath(channel_id)).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn create_group_dm(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Json(req): Json<CreateGroupDmRequest>,
) -> ApiResult<Json<DmConversation>> {
    if let Some(ref name) = req.name
        && name.trim().len() > 64
    {
        return Err(ApiError::BadRequest(
            "Group name must be at most 64 characters".into(),
        ));
    }
    let (mut conv, member_ids) =
        state
            .db
            .create_group_dm(&user.id, req.name.as_deref(), &req.usernames)?;
    populate_dm_online(&state, &mut conv);
    state.ws_hub.send_to_users(
        &member_ids,
        &ServerEvent::GroupUpdated {
            conversation: conv.clone(),
        },
        None,
    );
    Ok(Json(conv))
}

async fn update_group_dm(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(channel_id): AxumPath<String>,
    Json(req): Json<UpdateGroupDmRequest>,
) -> ApiResult<Json<DmConversation>> {
    let name = req.name.trim();
    if name.is_empty() || name.len() > 64 {
        return Err(ApiError::BadRequest(
            "Group name must be 1-64 characters".into(),
        ));
    }
    let (mut conv, member_ids) = state.db.update_group_dm(&channel_id, &user.id, name)?;
    populate_dm_online(&state, &mut conv);
    state.ws_hub.send_to_users(
        &member_ids,
        &ServerEvent::GroupUpdated {
            conversation: conv.clone(),
        },
        None,
    );
    Ok(Json(conv))
}

async fn add_group_member(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(channel_id): AxumPath<String>,
    Json(req): Json<AddGroupMemberRequest>,
) -> ApiResult<Json<DmConversation>> {
    let username = req.username.trim();
    if username.is_empty() {
        return Err(ApiError::BadRequest("Username is required".into()));
    }
    let (mut conv, member_ids) = state
        .db
        .add_group_dm_member(&channel_id, &user.id, username)?;
    populate_dm_online(&state, &mut conv);
    state.ws_hub.send_to_users(
        &member_ids,
        &ServerEvent::GroupUpdated {
            conversation: conv.clone(),
        },
        None,
    );
    Ok(Json(conv))
}

async fn leave_group_dm(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(channel_id): AxumPath<String>,
) -> ApiResult<StatusCode> {
    let remaining = state.db.leave_group_dm(&channel_id, &user.id)?;
    if let Some(left) = state
        .voice_hub
        .leave_user_if_in_channels(&user.id, std::slice::from_ref(&channel_id))
    {
        state.broadcast_to_channel(
            &channel_id,
            &ServerEvent::VoiceUserLeft {
                channel_id: left.channel_id,
                user_id: left.user_id,
                speaker_id: left.speaker_id,
            },
            None,
        );
    }
    if let Some((mut conv, member_ids)) = remaining {
        populate_dm_online(&state, &mut conv);
        state.ws_hub.send_to_users(
            &member_ids,
            &ServerEvent::GroupUpdated { conversation: conv },
            None,
        );
    }
    Ok(StatusCode::NO_CONTENT)
}

// ---- Browser Watch Page ----

async fn watch_clip_page(
    State(state): State<Arc<AppState>>,
    AxumPath(clip_id): AxumPath<String>,
) -> ApiResult<Html<String>> {
    let clip = state.db.get_clip(&clip_id, None)?;
    let title = escape_html(&clip.title);
    let uploader = escape_html(&clip.uploader_name);
    let description = escape_html(&clip.description);
    let game_badge = clip
        .game
        .as_deref()
        .map(|g| format!("<span class=\"badge\">{}</span>", escape_html(g)))
        .unwrap_or_default();
    let poster_attr = clip
        .thumb_url
        .as_deref()
        .map(|u| format!(" poster=\"{}\"", escape_html(u)))
        .unwrap_or_default();
    let stream_url = escape_html(&clip.stream_url);
    let desc_html = if description.is_empty() {
        String::new()
    } else {
        format!("<p class=\"desc\">{description}</p>")
    };

    let html = format!(
        r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title} — LiteClip</title>
<style>
  :root {{
    color-scheme: dark;
    --bg: #0b0c10;
    --surface: #14151b;
    --border: rgba(255, 255, 255, 0.08);
    --border-strong: rgba(255, 255, 255, 0.14);
    --text: #f3f4f6;
    --text-2: #a3a7b3;
    --text-3: #707584;
    --accent: #e5484d;
  }}
  * {{ box-sizing: border-box; }}
  ::selection {{ background: rgba(229, 72, 77, 0.32); color: #fff; }}
  :focus-visible {{ outline: 2px solid var(--accent); outline-offset: 2px; border-radius: 6px; }}
  body {{
    margin: 0; min-height: 100vh; background: var(--bg); color: var(--text);
    font-family: -apple-system, BlinkMacSystemFont, "SF Pro Text", "Segoe UI Variable", "Segoe UI", sans-serif;
    -webkit-font-smoothing: antialiased;
  }}
  .topbar {{
    position: sticky; top: 0; z-index: 10;
    display: flex; align-items: center; justify-content: space-between;
    padding: 14px 28px; border-bottom: 1px solid var(--border);
    background: rgba(11, 12, 16, 0.72);
    -webkit-backdrop-filter: blur(22px) saturate(1.4);
    backdrop-filter: blur(22px) saturate(1.4);
  }}
  .brand {{
    display: inline-flex; align-items: center; gap: 10px;
    color: var(--text); text-decoration: none; font-weight: 600; font-size: 0.96rem; letter-spacing: -0.01em;
  }}
  .cta-sm {{
    display: inline-flex; align-items: center; gap: 7px;
    padding: 7px 14px; border-radius: 8px; background: rgba(255, 255, 255, 0.08);
    border: 1px solid var(--border-strong); color: var(--text); text-decoration: none;
    font-size: 0.84rem; font-weight: 500; transition: background 140ms ease, transform 100ms ease;
  }}
  .cta-sm:hover {{ background: rgba(255, 255, 255, 0.14); }}
  .cta-sm:active {{ transform: scale(0.98); }}
  .wrap {{ max-width: 1040px; margin: 32px auto; padding: 0 24px 48px; }}
  .player {{
    background: var(--surface); border: 1px solid var(--border);
    border-radius: 16px; overflow: hidden;
    box-shadow: 0 24px 64px rgba(0, 0, 0, 0.55);
  }}
  video {{ width: 100%; max-height: 74vh; display: block; background: #000; }}
  .meta {{ padding: 22px 26px; }}
  .top {{ display: flex; align-items: center; gap: 12px; flex-wrap: wrap; }}
  h1 {{ margin: 0; font-size: 1.3rem; font-weight: 600; letter-spacing: -0.015em; }}
  .badge {{
    font-size: 0.78rem; padding: 3px 10px; border-radius: 999px;
    background: rgba(255, 255, 255, 0.07); color: var(--text-2); border: 1px solid var(--border);
  }}
  .by {{ margin-top: 8px; color: var(--text-2); font-size: 0.9rem; }}
  .by strong {{ color: var(--text); font-weight: 500; }}
  .desc {{ margin: 14px 0 0; color: var(--text-2); line-height: 1.55; max-width: 70ch; white-space: pre-wrap; }}
  @media (prefers-reduced-transparency: reduce) {{
    .topbar {{ background: var(--bg); backdrop-filter: none; -webkit-backdrop-filter: none; }}
  }}
</style>
</head>
<body>
  <header class="topbar">
    <a class="brand" href="/">
      <svg width="20" height="20" viewBox="0 0 24 24" fill="none" aria-hidden="true">
        <circle cx="12" cy="12" r="9.2" stroke="#e5484d" stroke-width="2.2"/>
        <circle cx="12" cy="12" r="4.4" fill="#e5484d"/>
      </svg>
      LiteClip
    </a>
    <a class="cta-sm" href="/download">Get LiteClip for Windows</a>
  </header>
  <main class="wrap">
    <div class="player">
      <video controls playsinline preload="metadata"{poster_attr}>
        <source src="{stream_url}" type="video/mp4">
      </video>
      <section class="meta">
        <div class="top">
          <h1>{title}</h1>
          {game_badge}
        </div>
        <div class="by">Uploaded by <strong>{uploader}</strong></div>
        {desc_html}
      </section>
    </div>
  </main>
</body>
</html>"##
    );

    Ok(Html(html))
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

// ---- Streaming Upload Helpers ----

async fn read_text_field(field: Field<'_>) -> ApiResult<String> {
    field
        .text()
        .await
        .map_err(|e| ApiError::BadRequest(format!("Invalid multipart text field: {e}")))
}

fn temp_path_for(dest: &Path) -> PathBuf {
    let mut os = dest.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

async fn stream_field_to_file(field: &mut Field<'_>, dest: &Path) -> ApiResult<u64> {
    let tmp = temp_path_for(dest);
    let mut file = tokio::fs::File::create(&tmp)
        .await
        .map_err(|e| ApiError::Internal(e.into()))?;

    let mut written = 0u64;
    let write_res: ApiResult<()> = async {
        while let Some(chunk) = field
            .chunk()
            .await
            .map_err(|e| ApiError::BadRequest(format!("Failed reading upload stream: {e}")))?
        {
            file.write_all(&chunk)
                .await
                .map_err(|e| ApiError::Internal(e.into()))?;
            written = written.saturating_add(chunk.len() as u64);
        }
        file.flush()
            .await
            .map_err(|e| ApiError::Internal(e.into()))?;
        Ok(())
    }
    .await;

    drop(file);

    if let Err(err) = write_res {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(err);
    }

    if let Err(err) = tokio::fs::rename(&tmp, dest).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(ApiError::Internal(err.into()));
    }

    Ok(written)
}

async fn cleanup_upload_files(clip_dest: &Path, thumb_dest: &Path) {
    let _ = tokio::fs::remove_file(clip_dest).await;
    let _ = tokio::fs::remove_file(temp_path_for(clip_dest)).await;
    let _ = tokio::fs::remove_file(thumb_dest).await;
    let _ = tokio::fs::remove_file(temp_path_for(thumb_dest)).await;
}

// ---- Friends, User Search & Direct Username Squad Invites ----

#[derive(Deserialize)]
struct UserSearchQuery {
    #[serde(default)]
    q: String,
}

async fn search_users(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Query(query): Query<UserSearchQuery>,
) -> ApiResult<Json<Vec<UserPublic>>> {
    let mut users = state.db.search_users(&user.id, &query.q)?;
    for u in &mut users {
        state.ws_hub.hydrate_user_presence(u);
    }
    Ok(Json(users))
}

async fn list_friends(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Vec<FriendEntry>>> {
    let mut list = state.db.list_friends(&user.id)?;
    for entry in &mut list {
        state.ws_hub.hydrate_user_presence(&mut entry.user);
    }
    Ok(Json(list))
}

async fn send_friend_request(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Json(req): Json<AddFriendRequest>,
) -> ApiResult<Json<FriendEntry>> {
    let username = req.username.trim();
    if username.is_empty() {
        return Err(ApiError::BadRequest("Enter a username".into()));
    }
    let (mut for_requester, mut for_target, target_id) =
        state.db.send_friend_request(&user.id, username)?;
    state.ws_hub.hydrate_user_presence(&mut for_requester.user);
    state.ws_hub.hydrate_user_presence(&mut for_target.user);

    state.ws_hub.send_to_users(
        std::slice::from_ref(&target_id),
        &ServerEvent::FriendUpdated { entry: for_target },
        None,
    );
    state.ws_hub.send_to_users(
        std::slice::from_ref(&user.id),
        &ServerEvent::FriendUpdated {
            entry: for_requester.clone(),
        },
        None,
    );
    Ok(Json(for_requester))
}

async fn accept_friend_request(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(peer_user_id): AxumPath<String>,
) -> ApiResult<Json<FriendEntry>> {
    let (mut for_accepter, mut for_peer) = state
        .db
        .accept_friend_request(&user.id, &peer_user_id)?;
    state.ws_hub.hydrate_user_presence(&mut for_accepter.user);
    state.ws_hub.hydrate_user_presence(&mut for_peer.user);

    state.ws_hub.send_to_users(
        std::slice::from_ref(&peer_user_id),
        &ServerEvent::FriendUpdated { entry: for_peer },
        None,
    );
    state.ws_hub.send_to_users(
        std::slice::from_ref(&user.id),
        &ServerEvent::FriendUpdated {
            entry: for_accepter.clone(),
        },
        None,
    );
    Ok(Json(for_accepter))
}

async fn remove_friend(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(peer_user_id): AxumPath<String>,
) -> ApiResult<StatusCode> {
    let removed = state.db.remove_friend(&user.id, &peer_user_id)?;
    if removed {
        state.ws_hub.send_to_users(
            std::slice::from_ref(&peer_user_id),
            &ServerEvent::FriendRemoved {
                user_id: user.id.clone(),
            },
            None,
        );
        state.ws_hub.send_to_users(
            std::slice::from_ref(&user.id),
            &ServerEvent::FriendRemoved {
                user_id: peer_user_id,
            },
            None,
        );
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn list_blocked(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> ApiResult<Json<Vec<UserPublic>>> {
    let users = state.db.list_blocked_users(&user.id)?;
    Ok(Json(users))
}

async fn block_user(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(target_user_id): AxumPath<String>,
) -> ApiResult<Json<UserPublic>> {
    let (blocked, removed_friend) = state.db.block_user(&user.id, &target_user_id)?;
    if removed_friend {
        state.ws_hub.send_to_users(
            std::slice::from_ref(&target_user_id),
            &ServerEvent::FriendRemoved {
                user_id: user.id.clone(),
            },
            None,
        );
        state.ws_hub.send_to_users(
            std::slice::from_ref(&user.id),
            &ServerEvent::FriendRemoved {
                user_id: target_user_id,
            },
            None,
        );
    }
    Ok(Json(blocked))
}

async fn unblock_user(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(target_user_id): AxumPath<String>,
) -> ApiResult<StatusCode> {
    let _ = state.db.unblock_user(&user.id, &target_user_id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn add_squad_member(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    AxumPath(squad_id): AxumPath<String>,
    Json(req): Json<InviteUserToSquadRequest>,
) -> ApiResult<Json<SquadDetail>> {
    let username = req.username.trim();
    if username.is_empty() {
        return Err(ApiError::BadRequest("Enter a username".into()));
    }
    let (squad, target, newly_added) =
        state
            .db
            .add_squad_member_by_username(&squad_id, &user.id, username)?;
    if newly_added {
        state.ws_hub.send_to_users(
            std::slice::from_ref(&target.id),
            &ServerEvent::SquadInvited {
                squad,
                invited_by: user.display_name.clone(),
            },
            None,
        );
    }
    let detail = state.build_squad_detail(&squad_id)?;
    Ok(Json(detail))
}

// ---- Public Download Page & Redirect ----

const LATEST_DOWNLOAD_URL: &str =
    "https://github.com/LabelTranslator/LiteClip/releases/latest/download/LiteClip.exe";
const RELEASES_PAGE_URL: &str = "https://github.com/LabelTranslator/LiteClip/releases/latest";

async fn download_latest_redirect() -> Redirect {
    Redirect::temporary(LATEST_DOWNLOAD_URL)
}

async fn download_landing_page() -> Html<String> {
    let html = format!(
        r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>LiteClip — Game Clipper, Squads &amp; Voice for Windows</title>
<style>
  :root {{
    color-scheme: dark;
    --bg: #0a0b0f;
    --surface: #13151b;
    --surface-2: #1a1c24;
    --surface-3: #232631;
    --border: rgba(255, 255, 255, 0.07);
    --border-strong: rgba(255, 255, 255, 0.13);
    --text: #f4f5f7;
    --text-2: #a5aab8;
    --text-3: #868c9e;
    --accent: #d4353b;
    --accent-hover: #bf2b31;
    --green: #34d384;
    --blue: #60a5fa;
    --purple: #a78bfa;
  }}
  * {{ box-sizing: border-box; }}
  html {{ scroll-behavior: smooth; }}
  ::selection {{ background: rgba(229, 72, 77, 0.34); color: #fff; }}
  :focus-visible {{ outline: 2px solid var(--accent); outline-offset: 3px; border-radius: 8px; }}
  ::-webkit-scrollbar {{ width: 8px; height: 8px; }}
  ::-webkit-scrollbar-track {{ background: var(--bg); }}
  ::-webkit-scrollbar-thumb {{ background: #262936; border-radius: 99px; }}
  body {{
    margin: 0; background: var(--bg); color: var(--text);
    font-family: -apple-system, BlinkMacSystemFont, "SF Pro Display", "SF Pro Text", "Segoe UI Variable", "Segoe UI", sans-serif;
    -webkit-font-smoothing: antialiased;
    font-feature-settings: "cv02", "cv03", "cv04", "cv11";
    overflow-x: hidden;
  }}

  /* Apple Liquid Glass sticky top bar */
  .nav {{
    position: sticky; top: 0; z-index: 40;
    border-bottom: 1px solid var(--border);
    background: rgba(10, 11, 15, 0.72);
    -webkit-backdrop-filter: blur(22px) saturate(1.45);
    backdrop-filter: blur(22px) saturate(1.45);
  }}
  .nav-inner {{
    max-width: 1120px; margin: 0 auto; padding: 13px 28px;
    display: flex; align-items: center; justify-content: space-between; gap: 16px;
  }}
  .brand {{
    display: inline-flex; align-items: center; gap: 10px;
    color: var(--text); text-decoration: none; font-weight: 600; font-size: 0.98rem; letter-spacing: -0.015em;
  }}
  .nav-links {{ display: flex; align-items: center; gap: 20px; }}
  .nav-link {{
    color: var(--text-2); text-decoration: none; font-size: 0.87rem; font-weight: 500;
    transition: color 140ms ease;
  }}
  .nav-link:hover {{ color: var(--text); }}
  .nav-dl {{
    display: inline-flex; align-items: center; gap: 7px;
    padding: 7px 14px; border-radius: 999px;
    background: rgba(255, 255, 255, 0.09); border: 1px solid var(--border-strong);
    color: var(--text); text-decoration: none; font-size: 0.84rem; font-weight: 500;
    transition: background 140ms ease, transform 100ms ease;
  }}
  .nav-dl:hover {{ background: rgba(255, 255, 255, 0.15); }}
  .nav-dl:active {{ transform: scale(0.97); }}

  /* Hero */
  .hero {{
    max-width: 1120px; margin: 0 auto; padding: 72px 28px 36px;
    text-align: center;
  }}
  h1 {{
    margin: 0 auto; max-width: 15ch;
    font-size: clamp(2.65rem, 6vw, 4.35rem);
    font-weight: 700; line-height: 1.04; letter-spacing: -0.036em;
    color: var(--text); text-wrap: balance;
  }}
  .lead {{
    margin: 20px auto 0; max-width: 54ch;
    font-size: clamp(1.02rem, 1.8vw, 1.18rem);
    line-height: 1.55; color: var(--text-2); font-weight: 400; text-wrap: balance;
  }}
  .actions {{
    margin-top: 30px; display: flex; align-items: center; justify-content: center;
    gap: 12px; flex-wrap: wrap;
  }}
  .btn-primary {{
    display: inline-flex; align-items: center; gap: 10px;
    padding: 13px 24px; border-radius: 12px;
    background: var(--accent); color: #fff; text-decoration: none;
    font-weight: 600; font-size: 0.98rem; letter-spacing: -0.01em;
    box-shadow: 0 10px 28px rgba(0, 0, 0, 0.42);
    transition: background 140ms ease, transform 100ms ease;
  }}
  .btn-primary:hover {{ background: var(--accent-hover); }}
  .btn-primary:active {{ transform: scale(0.975); }}
  .btn-secondary {{
    display: inline-flex; align-items: center; gap: 8px;
    padding: 13px 20px; border-radius: 12px;
    background: rgba(255, 255, 255, 0.06); border: 1px solid var(--border-strong);
    color: var(--text); text-decoration: none; font-weight: 500; font-size: 0.95rem;
    transition: background 140ms ease, transform 100ms ease;
  }}
  .btn-secondary:hover {{ background: rgba(255, 255, 255, 0.11); }}
  .btn-secondary:active {{ transform: scale(0.975); }}
  .meta-line {{
    margin-top: 14px; font-size: 0.83rem; color: var(--text-3);
    font-variant-numeric: tabular-nums;
  }}

  /* Interactive-fidelity desktop app showcase */
  .stage-wrap {{
    max-width: 1040px; margin: 42px auto 0; padding: 0 28px;
  }}
  .app-frame {{
    background: #101116; border: 1px solid var(--border-strong);
    border-radius: 16px; overflow: hidden;
    box-shadow: 0 36px 90px rgba(0, 0, 0, 0.68);
  }}
  .app-titlebar {{
    display: flex; align-items: center; justify-content: space-between;
    padding: 10px 16px; background: #131419; border-bottom: 1px solid var(--border);
    font-size: 0.78rem; color: var(--text-3);
  }}
  .app-title-l {{ display: flex; align-items: center; gap: 8px; color: var(--text-2); font-weight: 500; }}
  .app-body {{
    display: grid; grid-template-columns: 196px 1fr; min-height: 360px; text-align: left;
  }}
  .app-side {{
    background: #121318; border-right: 1px solid var(--border);
    padding: 14px 10px; display: flex; flex-direction: column; justify-content: space-between;
  }}
  .side-nav {{ display: grid; gap: 3px; }}
  .side-item {{
    display: flex; align-items: center; justify-content: space-between;
    padding: 7px 10px; border-radius: 7px; font-size: 0.82rem; color: var(--text-2);
  }}
  .side-item.active {{ background: rgba(255, 255, 255, 0.08); color: var(--text); font-weight: 600; }}
  .side-item span.l {{ display: inline-flex; align-items: center; gap: 8px; }}
  .pill-live {{
    font-size: 0.72rem; font-weight: 600; color: var(--green);
    background: rgba(52, 211, 132, 0.14); padding: 2px 7px; border-radius: 99px;
  }}
  .side-foot {{
    padding-top: 12px; border-top: 1px solid var(--border);
    display: grid; gap: 8px; font-size: 0.75rem; color: var(--text-3);
  }}
  .rec-chip {{
    background: var(--surface); border: 1px solid var(--border); border-radius: 8px;
    padding: 8px 10px; display: flex; align-items: center; justify-content: space-between; color: var(--text);
    font-weight: 500;
  }}
  .dot {{ width: 7px; height: 7px; flex: 0 0 7px; border-radius: 99px; display: inline-block; }}
  .app-main {{ padding: 18px 20px; display: grid; gap: 14px; background: #0d0e12; }}
  .voice-bar {{
    display: flex; align-items: center; justify-content: space-between; flex-wrap: wrap; gap: 10px;
    padding: 10px 14px; border-radius: 10px;
    background: rgba(52, 211, 132, 0.08); border: 1px solid rgba(52, 211, 132, 0.24);
    font-size: 0.82rem;
  }}
  .voice-l {{ display: flex; align-items: center; flex-wrap: wrap; gap: 8px; font-weight: 600; color: var(--text); }}
  .voice-tag {{
    font-size: 0.74rem; font-weight: 500; color: var(--text-2); white-space: nowrap;
    background: rgba(255, 255, 255, 0.06); padding: 3px 8px; border-radius: 6px;
    font-variant-numeric: tabular-nums;
  }}
  .mixer {{
    background: var(--surface); border: 1px solid var(--border);
    border-radius: 12px; padding: 14px 16px; display: grid; gap: 10px;
  }}
  .mixer-head {{
    display: flex; align-items: center; justify-content: space-between; flex-wrap: wrap; gap: 6px;
    font-size: 0.84rem; font-weight: 600; color: var(--text);
  }}
  .mixer-sub {{ font-size: 0.76rem; font-weight: 400; color: var(--text-3); }}
  .track {{
    display: grid; grid-template-columns: 126px 1fr; align-items: center; gap: 12px;
    padding: 7px 10px; border-radius: 8px; background: var(--surface-2);
  }}
  .track-name {{
    display: inline-flex; align-items: center; gap: 8px;
    font-size: 0.78rem; font-weight: 500; color: var(--text); white-space: nowrap;
  }}
  .wave {{
    height: 26px; display: flex; align-items: center; gap: 3px; overflow: hidden;
  }}
  .wave i {{
    display: block; flex: 1 1 0; max-width: 6px; border-radius: 99px; opacity: 0.9;
  }}

  /* Editorial sections */
  .sections {{
    max-width: 1040px; margin: 84px auto 0; padding: 0 28px;
    display: grid; gap: 56px;
  }}
  .row {{
    display: grid; grid-template-columns: 1.05fr 1fr; gap: 40px; align-items: start;
    padding-top: 40px; border-top: 1px solid var(--border);
  }}
  .row h2 {{
    margin: 0; font-size: clamp(1.45rem, 2.6vw, 1.9rem);
    font-weight: 650; letter-spacing: -0.026em; line-height: 1.15;
  }}
  .row p {{
    margin: 12px 0 0; color: var(--text-2); font-size: 0.96rem; line-height: 1.62; max-width: 52ch;
  }}
  .specs {{
    display: grid; gap: 12px; align-content: start;
  }}
  .spec-item {{
    display: flex; align-items: baseline; justify-content: space-between; gap: 16px;
    padding: 12px 0; border-bottom: 1px solid var(--border); font-size: 0.9rem;
  }}
  .spec-item:last-child {{ border-bottom: none; }}
  .spec-k {{ color: var(--text-2); }}
  .spec-v {{ color: var(--text); font-weight: 550; font-variant-numeric: tabular-nums; text-align: right; }}
  kbd {{
    font-family: ui-monospace, SFMono-Regular, Consolas, monospace;
    font-size: 0.82rem; padding: 2px 7px; border-radius: 6px;
    background: var(--surface-2); border: 1px solid var(--border-strong); color: var(--text);
  }}

  /* Footer */
  footer {{
    max-width: 1040px; margin: 88px auto 0; padding: 28px 28px 56px;
    border-top: 1px solid var(--border);
    display: flex; align-items: flex-start; justify-content: space-between; gap: 24px; flex-wrap: wrap;
    color: var(--text-3); font-size: 0.83rem; line-height: 1.55;
  }}
  footer strong {{ color: var(--text-2); font-weight: 550; }}
  footer a {{ color: var(--text-2); text-decoration: none; }}
  footer a:hover {{ color: var(--text); }}

  @media (max-width: 820px) {{
    .hero {{ padding-top: 48px; }}
    .app-body {{ grid-template-columns: 1fr; }}
    .app-side {{ display: none; }}
    .row {{ grid-template-columns: 1fr; gap: 20px; }}
    .track {{ grid-template-columns: 96px 1fr; }}
  }}
  @media (prefers-reduced-transparency: reduce) {{
    .nav {{ background: var(--bg); backdrop-filter: none; -webkit-backdrop-filter: none; }}
  }}
</style>
</head>
<body>
  <nav class="nav">
    <div class="nav-inner">
      <a class="brand" href="/">
        <svg width="20" height="20" viewBox="0 0 24 24" fill="none" aria-hidden="true">
          <circle cx="12" cy="12" r="9.2" stroke="#e5484d" stroke-width="2.2"/>
          <circle cx="12" cy="12" r="4.4" fill="#e5484d"/>
        </svg>
        LiteClip
      </a>
      <div class="nav-links">
        <a class="nav-link" href="{RELEASES_PAGE_URL}">Releases</a>
        <a class="nav-dl" href="/download">Download</a>
      </div>
    </div>
  </nav>

  <section class="hero">
    <h1>Clip. Talk. Share.</h1>
    <p class="lead">
      A native Rust game clipper for Windows with Squads, Albums, and low-latency voice calls — built so you can close heavy clippers and Discord while keeping your FPS.
    </p>
    <div class="actions">
      <a class="btn-primary" href="/download">
        <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          <path d="M12 3v12m0 0l-4.5-4.5M12 15l4.5-4.5"/>
          <path d="M4 19h16"/>
        </svg>
        Download for Windows
      </a>
      <a class="btn-secondary" href="{RELEASES_PAGE_URL}">Release notes</a>
    </div>
    <div class="meta-line">Windows 10 &amp; 11 · No admin rights required · Automatic GitHub updates</div>
  </section>

  <section class="stage-wrap" aria-label="LiteClip workspace preview">
    <div class="app-frame">
      <div class="app-titlebar">
        <span class="app-title-l">
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" aria-hidden="true">
            <circle cx="12" cy="12" r="9" stroke="#e5484d" stroke-width="2.4"/>
            <circle cx="12" cy="12" r="4.2" fill="#e5484d"/>
          </svg>
          LiteClip
        </span>
        <span>NVENC Zero-Copy · 105 MB RAM</span>
      </div>
      <div class="app-body">
        <aside class="app-side">
          <div class="side-nav">
            <div class="side-item"><span class="l">Clips</span><span>2,226</span></div>
            <div class="side-item"><span class="l">Favorites</span><span>28</span></div>
            <div class="side-item"><span class="l">Friends</span><span>4</span></div>
            <div class="side-item active"><span class="l">Squads</span><span class="pill-live">LIVE</span></div>
            <div class="side-item"><span class="l">Settings</span></div>
          </div>
          <div class="side-foot">
            <div class="rec-chip">
              <span><span class="dot" style="background:var(--accent);margin-right:7px;"></span>Recording · 30 s</span>
              <span style="color:var(--text-3)">F8</span>
            </div>
            <div>2.41 GB / 20 GB</div>
          </div>
        </aside>
        <div class="app-main">
          <div class="voice-bar">
            <div class="voice-l">
              <span class="dot" style="background:var(--green);"></span>
              Voice Lounge
              <span class="voice-tag">Cloud Voice · 9 ms</span>
              <span class="voice-tag" style="color:var(--green);background:rgba(52,211,132,0.12);">Opus + RNNoise</span>
            </div>
            <span style="font-size:0.76rem;color:var(--text-2);">Per-friend clip tracks active</span>
          </div>
          <div class="mixer">
            <div class="mixer-head">
              <span>Multi-Track Clip Timeline</span>
              <span class="mixer-sub">Every friend saved on an isolated audio track</span>
            </div>
            <div class="track">
              <span class="track-name"><span class="dot" style="background:var(--blue);"></span>Game Audio</span>
              <div class="wave">
                <i style="height:35%;background:var(--blue)"></i><i style="height:60%;background:var(--blue)"></i><i style="height:48%;background:var(--blue)"></i><i style="height:82%;background:var(--blue)"></i><i style="height:65%;background:var(--blue)"></i><i style="height:42%;background:var(--blue)"></i><i style="height:76%;background:var(--blue)"></i><i style="height:94%;background:var(--blue)"></i><i style="height:58%;background:var(--blue)"></i><i style="height:38%;background:var(--blue)"></i><i style="height:70%;background:var(--blue)"></i><i style="height:88%;background:var(--blue)"></i><i style="height:50%;background:var(--blue)"></i><i style="height:64%;background:var(--blue)"></i><i style="height:78%;background:var(--blue)"></i><i style="height:40%;background:var(--blue)"></i><i style="height:54%;background:var(--blue)"></i><i style="height:86%;background:var(--blue)"></i><i style="height:72%;background:var(--blue)"></i><i style="height:46%;background:var(--blue)"></i><i style="height:62%;background:var(--blue)"></i><i style="height:90%;background:var(--blue)"></i><i style="height:68%;background:var(--blue)"></i><i style="height:44%;background:var(--blue)"></i><i style="height:56%;background:var(--blue)"></i><i style="height:80%;background:var(--blue)"></i><i style="height:66%;background:var(--blue)"></i><i style="height:36%;background:var(--blue)"></i><i style="height:52%;background:var(--blue)"></i><i style="height:74%;background:var(--blue)"></i><i style="height:60%;background:var(--blue)"></i><i style="height:42%;background:var(--blue)"></i><i style="height:84%;background:var(--blue)"></i><i style="height:92%;background:var(--blue)"></i><i style="height:58%;background:var(--blue)"></i><i style="height:40%;background:var(--blue)"></i><i style="height:68%;background:var(--blue)"></i><i style="height:78%;background:var(--blue)"></i><i style="height:48%;background:var(--blue)"></i><i style="height:34%;background:var(--blue)"></i>
              </div>
            </div>
            <div class="track">
              <span class="track-name"><span class="dot" style="background:var(--purple);"></span>Voice: Alex</span>
              <div class="wave">
                <i style="height:14%;background:var(--purple)"></i><i style="height:16%;background:var(--purple)"></i><i style="height:52%;background:var(--purple)"></i><i style="height:84%;background:var(--purple)"></i><i style="height:66%;background:var(--purple)"></i><i style="height:28%;background:var(--purple)"></i><i style="height:14%;background:var(--purple)"></i><i style="height:14%;background:var(--purple)"></i><i style="height:68%;background:var(--purple)"></i><i style="height:92%;background:var(--purple)"></i><i style="height:74%;background:var(--purple)"></i><i style="height:46%;background:var(--purple)"></i><i style="height:18%;background:var(--purple)"></i><i style="height:14%;background:var(--purple)"></i><i style="height:14%;background:var(--purple)"></i><i style="height:62%;background:var(--purple)"></i><i style="height:86%;background:var(--purple)"></i><i style="height:54%;background:var(--purple)"></i><i style="height:22%;background:var(--purple)"></i><i style="height:14%;background:var(--purple)"></i><i style="height:14%;background:var(--purple)"></i><i style="height:44%;background:var(--purple)"></i><i style="height:78%;background:var(--purple)"></i><i style="height:90%;background:var(--purple)"></i><i style="height:62%;background:var(--purple)"></i><i style="height:30%;background:var(--purple)"></i><i style="height:14%;background:var(--purple)"></i><i style="height:14%;background:var(--purple)"></i><i style="height:58%;background:var(--purple)"></i><i style="height:82%;background:var(--purple)"></i><i style="height:70%;background:var(--purple)"></i><i style="height:38%;background:var(--purple)"></i><i style="height:14%;background:var(--purple)"></i><i style="height:14%;background:var(--purple)"></i><i style="height:50%;background:var(--purple)"></i><i style="height:76%;background:var(--purple)"></i><i style="height:48%;background:var(--purple)"></i><i style="height:20%;background:var(--purple)"></i><i style="height:14%;background:var(--purple)"></i><i style="height:14%;background:var(--purple)"></i>
              </div>
            </div>
            <div class="track">
              <span class="track-name"><span class="dot" style="background:var(--green);"></span>Microphone</span>
              <div class="wave">
                <i style="height:16%;background:var(--green)"></i><i style="height:44%;background:var(--green)"></i><i style="height:72%;background:var(--green)"></i><i style="height:34%;background:var(--green)"></i><i style="height:16%;background:var(--green)"></i><i style="height:54%;background:var(--green)"></i><i style="height:84%;background:var(--green)"></i><i style="height:62%;background:var(--green)"></i><i style="height:20%;background:var(--green)"></i><i style="height:16%;background:var(--green)"></i><i style="height:64%;background:var(--green)"></i><i style="height:88%;background:var(--green)"></i><i style="height:50%;background:var(--green)"></i><i style="height:18%;background:var(--green)"></i><i style="height:58%;background:var(--green)"></i><i style="height:28%;background:var(--green)"></i><i style="height:16%;background:var(--green)"></i><i style="height:46%;background:var(--green)"></i><i style="height:76%;background:var(--green)"></i><i style="height:54%;background:var(--green)"></i><i style="height:18%;background:var(--green)"></i><i style="height:16%;background:var(--green)"></i><i style="height:60%;background:var(--green)"></i><i style="height:86%;background:var(--green)"></i><i style="height:68%;background:var(--green)"></i><i style="height:24%;background:var(--green)"></i><i style="height:16%;background:var(--green)"></i><i style="height:52%;background:var(--green)"></i><i style="height:78%;background:var(--green)"></i><i style="height:42%;background:var(--green)"></i><i style="height:16%;background:var(--green)"></i><i style="height:16%;background:var(--green)"></i><i style="height:66%;background:var(--green)"></i><i style="height:90%;background:var(--green)"></i><i style="height:58%;background:var(--green)"></i><i style="height:26%;background:var(--green)"></i><i style="height:16%;background:var(--green)"></i><i style="height:44%;background:var(--green)"></i><i style="height:62%;background:var(--green)"></i><i style="height:22%;background:var(--green)"></i>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  </section>

  <main class="sections">
    <section class="row">
      <div>
        <h2>Hardware capture that stays out of your way.</h2>
        <p>
          LiteClip keeps a rolling hardware-encoded replay buffer on your GPU (NVIDIA NVENC, AMD AMF, or Intel Quick Sync) and survives Alt-Tab and resolution changes without cutting your clips short.
        </p>
      </div>
      <div class="specs">
        <div class="spec-item"><span class="spec-k">Quick 720p clip</span><span class="spec-v"><kbd>F8</kbd></span></div>
        <div class="spec-item"><span class="spec-k">Full-resolution clip</span><span class="spec-v"><kbd>Shift</kbd> + <kbd>F8</kbd></span></div>
        <div class="spec-item"><span class="spec-k">Frame rate</span><span class="spec-v">60, 120, or Match Monitor</span></div>
        <div class="spec-item"><span class="spec-k">Audio isolation</span><span class="spec-v">Game, Mic, Discord &amp; Per-Friend Voice</span></div>
      </div>
    </section>

    <section class="row">
      <div>
        <h2>Squads, Albums, and Voice in one quiet window.</h2>
        <p>
          Pick a username in five seconds, add friends directly by username, organize your best moments into shared Albums, and hop into Opus voice rooms with AI noise suppression — no port forwarding or server config.
        </p>
      </div>
      <div class="specs">
        <div class="spec-item"><span class="spec-k">Add friends</span><span class="spec-v">By @username</span></div>
        <div class="spec-item"><span class="spec-k">Voice engine</span><span class="spec-v">Pure-Rust Opus + RNNoise</span></div>
        <div class="spec-item"><span class="spec-k">Clip sharing</span><span class="spec-v">Squads, Albums, Watch links &amp; Ctrl+V</span></div>
        <div class="spec-item"><span class="spec-k">Updates</span><span class="spec-v">Automatic on startup</span></div>
      </div>
    </section>
  </main>

  <footer>
    <div style="max-width:58ch;">
      <strong>First launch note:</strong> Windows SmartScreen may show <em>&ldquo;Windows protected your PC&rdquo;</em> because LiteClip is unsigned. Click <strong>More info</strong> &rarr; <strong>Run anyway</strong>. On first launch, LiteClip installs itself to your user folder and downloads FFmpeg (~83 MB) once.
    </div>
    <div>
      <strong>Uninstall anytime:</strong> Settings &rarr; Apps &rarr; LiteClip.<br>
      Your clips always stay in <code>Videos\LiteClip</code> · <a href="{RELEASES_PAGE_URL}">GitHub</a>
    </div>
  </footer>
</body>
</html>"##
    );
    Html(html)
}
