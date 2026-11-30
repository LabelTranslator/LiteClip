use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use argon2::password_hash::SaltString;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use chrono::Utc;
use liteclip_protocol::{
    Album, Channel, ChannelKind, ChatMessage, ClipComment, DmConversation, FriendEntry,
    FriendStatus, MessageAttachment, ReactionSummary, Squad, SquadClip, SquadMember, UserPublic,
};
use parking_lot::Mutex;
use rand::{Rng, RngCore};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

const AVATAR_PALETTE: &[&str] = &[
    "#6366f1", "#ec4899", "#14b8a6", "#f59e0b", "#ef4444", "#8b5cf6", "#06b6d4", "#10b981",
];

const INVITE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

#[derive(Debug)]
pub enum DbError {
    NotFound(&'static str),
    Conflict(String),
    Forbidden(&'static str),
    BadRequest(String),
    Internal(anyhow::Error),
}

impl From<rusqlite::Error> for DbError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Internal(err.into())
    }
}

impl From<anyhow::Error> for DbError {
    fn from(err: anyhow::Error) -> Self {
        Self::Internal(err)
    }
}

pub type DbResult<T> = std::result::Result<T, DbError>;

pub struct Database {
    conn: Mutex<Connection>,
}

#[derive(Debug, Clone)]
pub struct UserRow {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub password_hash: String,
    pub avatar_color: String,
    pub created_at: i64,
    pub avatar_ext: Option<String>,
    pub avatar_updated_at: Option<i64>,
}

pub fn make_avatar_url(
    user_id: &str,
    avatar_ext: Option<&str>,
    updated_at: Option<i64>,
) -> Option<String> {
    if avatar_ext.is_some_and(|e| !e.is_empty()) {
        Some(format!(
            "/api/avatars/{user_id}?v={}",
            updated_at.unwrap_or(1)
        ))
    } else {
        None
    }
}

impl UserRow {
    pub fn avatar_url(&self) -> Option<String> {
        make_avatar_url(&self.id, self.avatar_ext.as_deref(), self.avatar_updated_at)
    }

    pub fn into_public(self, online: bool) -> UserPublic {
        let avatar_url = self.avatar_url();
        UserPublic {
            id: self.id,
            username: self.username,
            display_name: self.display_name,
            avatar_color: self.avatar_color,
            avatar_url,
            created_at: self.created_at,
            online,
            status: if online { Some("online".into()) } else { None },
        }
    }
}

#[derive(Debug, Clone)]
pub struct NewClipParams {
    pub id: String,
    pub squad_id: String,
    pub uploader_id: String,
    pub title: String,
    pub description: String,
    pub game: Option<String>,
    pub duration: f64,
    pub width: i32,
    pub height: i32,
    pub size_bytes: i64,
    pub has_thumb: bool,
    pub album_id: Option<String>,
    pub post_channel_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LeaveSquadResult {
    pub voice_channel_ids: Vec<String>,
    pub deleted_clips: Vec<(String, bool)>,
}

#[derive(Debug, Clone)]
pub struct AttachmentRow {
    pub id: String,
    pub uploader_id: String,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub created_at: i64,
}

impl AttachmentRow {
    pub fn into_public(self) -> MessageAttachment {
        let url = format!("/api/attachments/{}", self.id);
        MessageAttachment {
            id: self.id,
            filename: self.filename,
            content_type: self.content_type,
            size_bytes: self.size_bytes,
            url,
        }
    }
}

pub fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

pub fn random_color() -> String {
    let idx = rand::rng().random_range(0..AVATAR_PALETTE.len());
    AVATAR_PALETTE[idx].to_string()
}

pub fn generate_session_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub fn generate_invite_code() -> String {
    let mut rng = rand::rng();
    let mut out = String::with_capacity(8);
    for _ in 0..8 {
        let idx = rng.random_range(0..INVITE_ALPHABET.len());
        out.push(INVITE_ALPHABET[idx] as char);
    }
    out
}

pub fn normalize_invite_code(code: &str) -> String {
    code.trim().replace('-', "").to_uppercase()
}

pub fn hash_password(password: &str) -> Result<String> {
    let mut salt_bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut salt_bytes);
    let salt = SaltString::encode_b64(&salt_bytes)
        .map_err(|e| anyhow::anyhow!("salt encode failed: {e}"))?;
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("password hash failed: {e}"))?;
    Ok(hash.to_string())
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

fn channel_kind_to_str(kind: &ChannelKind) -> &'static str {
    match kind {
        ChannelKind::Text => "text",
        ChannelKind::Voice => "voice",
        ChannelKind::Dm => "dm",
        ChannelKind::GroupDm => "group_dm",
    }
}

fn str_to_channel_kind(s: &str) -> ChannelKind {
    match s {
        "voice" => ChannelKind::Voice,
        "dm" => ChannelKind::Dm,
        "group_dm" => ChannelKind::GroupDm,
        _ => ChannelKind::Text,
    }
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open sqlite db at {}", path.display()))?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;
            PRAGMA synchronous = NORMAL;

            CREATE TABLE IF NOT EXISTS users (
                id TEXT PRIMARY KEY,
                username TEXT NOT NULL UNIQUE COLLATE NOCASE,
                display_name TEXT NOT NULL,
                password_hash TEXT NOT NULL,
                avatar_color TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS sessions (
                token TEXT PRIMARY KEY,
                user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_sessions_user ON sessions(user_id);

            CREATE TABLE IF NOT EXISTS squads (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                invite_code TEXT NOT NULL UNIQUE COLLATE NOCASE,
                icon_color TEXT NOT NULL,
                owner_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS squad_members (
                squad_id TEXT NOT NULL REFERENCES squads(id) ON DELETE CASCADE,
                user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                role TEXT NOT NULL,
                joined_at INTEGER NOT NULL,
                PRIMARY KEY (squad_id, user_id)
            );
            CREATE INDEX IF NOT EXISTS idx_squad_members_user ON squad_members(user_id);

            CREATE TABLE IF NOT EXISTS channels (
                id TEXT PRIMARY KEY,
                squad_id TEXT REFERENCES squads(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                kind TEXT NOT NULL,
                position INTEGER NOT NULL,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_channels_squad ON channels(squad_id);

            CREATE TABLE IF NOT EXISTS dm_participants (
                channel_id TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
                user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                PRIMARY KEY (channel_id, user_id)
            );
            CREATE INDEX IF NOT EXISTS idx_dm_participants_user ON dm_participants(user_id);

            CREATE TABLE IF NOT EXISTS albums (
                id TEXT PRIMARY KEY,
                squad_id TEXT NOT NULL REFERENCES squads(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                description TEXT NOT NULL,
                created_by TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_albums_squad ON albums(squad_id);

            CREATE TABLE IF NOT EXISTS clips (
                id TEXT PRIMARY KEY,
                squad_id TEXT NOT NULL REFERENCES squads(id) ON DELETE CASCADE,
                uploader_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                title TEXT NOT NULL,
                description TEXT NOT NULL,
                game TEXT,
                duration REAL NOT NULL,
                width INTEGER NOT NULL,
                height INTEGER NOT NULL,
                size_bytes INTEGER NOT NULL,
                has_thumb INTEGER NOT NULL,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_clips_squad_created ON clips(squad_id, created_at DESC);

            CREATE TABLE IF NOT EXISTS album_clips (
                album_id TEXT NOT NULL REFERENCES albums(id) ON DELETE CASCADE,
                clip_id TEXT NOT NULL REFERENCES clips(id) ON DELETE CASCADE,
                added_at INTEGER NOT NULL,
                PRIMARY KEY (album_id, clip_id)
            );
            CREATE INDEX IF NOT EXISTS idx_album_clips_clip ON album_clips(clip_id);

            CREATE TABLE IF NOT EXISTS clip_reactions (
                clip_id TEXT NOT NULL REFERENCES clips(id) ON DELETE CASCADE,
                user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                emoji TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                PRIMARY KEY (clip_id, user_id, emoji)
            );

            CREATE TABLE IF NOT EXISTS clip_comments (
                id TEXT PRIMARY KEY,
                clip_id TEXT NOT NULL REFERENCES clips(id) ON DELETE CASCADE,
                user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                content TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_clip_comments_clip ON clip_comments(clip_id, created_at ASC);

            CREATE TABLE IF NOT EXISTS attachments (
                id TEXT PRIMARY KEY,
                uploader_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                filename TEXT NOT NULL,
                content_type TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS messages (
                id TEXT PRIMARY KEY,
                channel_id TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
                author_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                content TEXT NOT NULL,
                clip_id TEXT REFERENCES clips(id) ON DELETE SET NULL,
                attachment_id TEXT REFERENCES attachments(id) ON DELETE SET NULL,
                created_at INTEGER NOT NULL,
                edited_at INTEGER,
                reply_to_id TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_messages_channel_created ON messages(channel_id, created_at DESC);

            CREATE TABLE IF NOT EXISTS message_reactions (
                message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
                user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                emoji TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                PRIMARY KEY (message_id, user_id, emoji)
            );
            CREATE INDEX IF NOT EXISTS idx_message_reactions_msg ON message_reactions(message_id);

            CREATE TABLE IF NOT EXISTS friendships (
                user_a TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                user_b TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                status TEXT NOT NULL,
                requested_by TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                created_at INTEGER NOT NULL,
                PRIMARY KEY (user_a, user_b)
            );
            CREATE INDEX IF NOT EXISTS idx_friendships_a ON friendships(user_a);
            CREATE INDEX IF NOT EXISTS idx_friendships_b ON friendships(user_b);

            CREATE TABLE IF NOT EXISTS blocked_users (
                blocker_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                blocked_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                created_at INTEGER NOT NULL,
                PRIMARY KEY (blocker_id, blocked_id)
            );
            CREATE INDEX IF NOT EXISTS idx_blocked_users_blocked ON blocked_users(blocked_id);
            ",
        )
        .context("failed to initialize sqlite schema")?;

        // Backward-compatible additive migrations for existing databases.
        let _ = conn.execute("ALTER TABLE messages ADD COLUMN edited_at INTEGER", []);
        let _ = conn.execute("ALTER TABLE messages ADD COLUMN reply_to_id TEXT", []);
        let _ = conn.execute("ALTER TABLE messages ADD COLUMN pinned_at INTEGER", []);
        let _ = conn.execute("ALTER TABLE messages ADD COLUMN pinned_by TEXT", []);
        let _ = conn.execute("ALTER TABLE dm_participants ADD COLUMN hidden_at INTEGER", []);
        let _ = conn.execute("ALTER TABLE users ADD COLUMN avatar_ext TEXT", []);
        let _ = conn.execute("ALTER TABLE users ADD COLUMN avatar_updated_at INTEGER", []);

        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    // ---- Health ----

    pub fn total_clips(&self) -> DbResult<i64> {
        let conn = self.conn.lock();
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM clips", [], |r| r.get(0))?;
        Ok(count)
    }

    // ---- Users & Sessions ----

    pub fn create_user(
        &self,
        username: &str,
        display_name: &str,
        password_hash: &str,
        avatar_color: &str,
    ) -> DbResult<(UserRow, String)> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;

        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM users WHERE username = ?1 COLLATE NOCASE)",
            params![username],
            |r| r.get(0),
        )?;
        if exists {
            return Err(DbError::Conflict("Username is already taken".into()));
        }

        let id = Uuid::new_v4().to_string();
        let created_at = now_ms();
        tx.execute(
            "INSERT INTO users (id, username, display_name, password_hash, avatar_color, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, username, display_name, password_hash, avatar_color, created_at],
        )?;

        let token = generate_session_token();
        tx.execute(
            "INSERT INTO sessions (token, user_id, created_at) VALUES (?1, ?2, ?3)",
            params![token, id, created_at],
        )?;

        tx.commit()?;

        Ok((
            UserRow {
                id,
                username: username.to_string(),
                display_name: display_name.to_string(),
                password_hash: password_hash.to_string(),
                avatar_color: avatar_color.to_string(),
                created_at,
                avatar_ext: None,
                avatar_updated_at: None,
            },
            token,
        ))
    }

    pub fn get_user_by_username(&self, username: &str) -> DbResult<Option<UserRow>> {
        let conn = self.conn.lock();
        let user = conn
            .query_row(
                "SELECT id, username, display_name, password_hash, avatar_color, created_at,
                        avatar_ext, avatar_updated_at
                 FROM users WHERE username = ?1 COLLATE NOCASE",
                params![username],
                row_to_user,
            )
            .optional()?;
        Ok(user)
    }

    pub fn get_user_by_id(&self, user_id: &str) -> DbResult<Option<UserRow>> {
        let conn = self.conn.lock();
        let user = conn
            .query_row(
                "SELECT id, username, display_name, password_hash, avatar_color, created_at,
                        avatar_ext, avatar_updated_at
                 FROM users WHERE id = ?1",
                params![user_id],
                row_to_user,
            )
            .optional()?;
        Ok(user)
    }

    pub fn create_session(&self, user_id: &str) -> DbResult<String> {
        let conn = self.conn.lock();
        let token = generate_session_token();
        conn.execute(
            "INSERT INTO sessions (token, user_id, created_at) VALUES (?1, ?2, ?3)",
            params![token, user_id, now_ms()],
        )?;
        Ok(token)
    }

    pub fn get_user_by_token(&self, token: &str) -> DbResult<Option<UserRow>> {
        let conn = self.conn.lock();
        let user = conn
            .query_row(
                "SELECT u.id, u.username, u.display_name, u.password_hash, u.avatar_color, u.created_at,
                        u.avatar_ext, u.avatar_updated_at
                 FROM sessions s
                 JOIN users u ON u.id = s.user_id
                 WHERE s.token = ?1",
                params![token],
                row_to_user,
            )
            .optional()?;
        Ok(user)
    }

    pub fn update_user_profile(
        &self,
        user_id: &str,
        display_name: Option<&str>,
        avatar_color: Option<&str>,
    ) -> DbResult<UserRow> {
        let conn = self.conn.lock();
        if let Some(dn) = display_name {
            conn.execute(
                "UPDATE users SET display_name = ?1 WHERE id = ?2",
                params![dn, user_id],
            )?;
        }
        if let Some(color) = avatar_color {
            conn.execute(
                "UPDATE users SET avatar_color = ?1 WHERE id = ?2",
                params![color, user_id],
            )?;
        }
        conn.query_row(
            "SELECT id, username, display_name, password_hash, avatar_color, created_at,
                    avatar_ext, avatar_updated_at
             FROM users WHERE id = ?1",
            params![user_id],
            row_to_user,
        )
        .optional()?
        .ok_or(DbError::NotFound("User not found"))
    }

    pub fn update_user_avatar(
        &self,
        user_id: &str,
        ext: Option<&str>,
    ) -> DbResult<(UserRow, Option<String>)> {
        let conn = self.conn.lock();
        let prev_ext: Option<String> = conn
            .query_row(
                "SELECT avatar_ext FROM users WHERE id = ?1",
                params![user_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let updated_at = ext.map(|_| now_ms());
        conn.execute(
            "UPDATE users SET avatar_ext = ?1, avatar_updated_at = ?2 WHERE id = ?3",
            params![ext, updated_at, user_id],
        )?;
        let user = conn
            .query_row(
                "SELECT id, username, display_name, password_hash, avatar_color, created_at,
                        avatar_ext, avatar_updated_at
                 FROM users WHERE id = ?1",
                params![user_id],
                row_to_user,
            )
            .optional()?
            .ok_or(DbError::NotFound("User not found"))?;
        Ok((user, prev_ext))
    }

    // ---- Squads ----

    pub fn list_user_squads(&self, user_id: &str) -> DbResult<Vec<Squad>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT s.id, s.name, s.invite_code, s.icon_color, s.owner_id, s.created_at,
                    (SELECT COUNT(*) FROM squad_members sm2 WHERE sm2.squad_id = s.id) AS member_count,
                    (SELECT COUNT(*) FROM clips c WHERE c.squad_id = s.id) AS clip_count
             FROM squads s
             JOIN squad_members sm ON sm.squad_id = s.id
             WHERE sm.user_id = ?1
             ORDER BY sm.joined_at ASC, s.created_at ASC",
        )?;
        let rows = stmt
            .query_map(params![user_id], row_to_squad)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn create_squad(&self, owner_id: &str, name: &str, icon_color: &str) -> DbResult<String> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;

        let squad_id = Uuid::new_v4().to_string();
        let invite_code = next_unique_invite_code(&tx)?;
        let created_at = now_ms();

        tx.execute(
            "INSERT INTO squads (id, name, invite_code, icon_color, owner_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![squad_id, name, invite_code, icon_color, owner_id, created_at],
        )?;
        tx.execute(
            "INSERT INTO squad_members (squad_id, user_id, role, joined_at)
             VALUES (?1, ?2, 'owner', ?3)",
            params![squad_id, owner_id, created_at],
        )?;

        // Default text channel #general, voice channel Lounge, album Highlights
        tx.execute(
            "INSERT INTO channels (id, squad_id, name, kind, position, created_at)
             VALUES (?1, ?2, 'general', 'text', 0, ?3)",
            params![Uuid::new_v4().to_string(), squad_id, created_at],
        )?;
        tx.execute(
            "INSERT INTO channels (id, squad_id, name, kind, position, created_at)
             VALUES (?1, ?2, 'Lounge', 'voice', 1, ?3)",
            params![Uuid::new_v4().to_string(), squad_id, created_at + 1],
        )?;
        tx.execute(
            "INSERT INTO albums (id, squad_id, name, description, created_by, created_at)
             VALUES (?1, ?2, 'Highlights', '', ?3, ?4)",
            params![Uuid::new_v4().to_string(), squad_id, owner_id, created_at],
        )?;

        tx.commit()?;
        Ok(squad_id)
    }

    pub fn join_squad_by_invite(&self, user_id: &str, raw_invite_code: &str) -> DbResult<String> {
        let code = normalize_invite_code(raw_invite_code);
        if code.is_empty() {
            return Err(DbError::BadRequest("Invite code is required".into()));
        }
        let conn = self.conn.lock();
        let squad_id: String = conn
            .query_row(
                "SELECT id FROM squads WHERE REPLACE(UPPER(invite_code), '-', '') = ?1",
                params![code],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(DbError::NotFound("Invalid invite code"))?;

        conn.execute(
            "INSERT OR IGNORE INTO squad_members (squad_id, user_id, role, joined_at)
             VALUES (?1, ?2, 'member', ?3)",
            params![squad_id, user_id, now_ms()],
        )?;
        Ok(squad_id)
    }

    pub fn is_squad_member(&self, squad_id: &str, user_id: &str) -> DbResult<bool> {
        let conn = self.conn.lock();
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM squad_members WHERE squad_id = ?1 AND user_id = ?2)",
            params![squad_id, user_id],
            |r| r.get(0),
        )?;
        Ok(exists)
    }

    pub fn get_squad_role(&self, squad_id: &str, user_id: &str) -> DbResult<Option<String>> {
        let conn = self.conn.lock();
        let role = conn
            .query_row(
                "SELECT role FROM squad_members WHERE squad_id = ?1 AND user_id = ?2",
                params![squad_id, user_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(role)
    }

    pub fn get_squad(&self, squad_id: &str) -> DbResult<Squad> {
        let conn = self.conn.lock();
        get_squad_with_conn(&conn, squad_id)
    }

    pub fn get_squad_members(&self, squad_id: &str) -> DbResult<Vec<SquadMember>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT u.id, u.username, u.display_name, u.avatar_color, u.created_at,
                    u.avatar_ext, u.avatar_updated_at,
                    sm.role, sm.joined_at
             FROM squad_members sm
             JOIN users u ON u.id = sm.user_id
             WHERE sm.squad_id = ?1
             ORDER BY sm.joined_at ASC",
        )?;
        let rows = stmt
            .query_map(params![squad_id], |r| {
                let id: String = r.get(0)?;
                let avatar_ext: Option<String> = r.get(5)?;
                let avatar_updated_at: Option<i64> = r.get(6)?;
                let avatar_url = make_avatar_url(&id, avatar_ext.as_deref(), avatar_updated_at);
                Ok(SquadMember {
                    user: UserPublic {
                        id,
                        username: r.get(1)?,
                        display_name: r.get(2)?,
                        avatar_color: r.get(3)?,
                        avatar_url,
                        created_at: r.get(4)?,
                        online: false,
                        status: None,
                    },
                    role: r.get(7)?,
                    joined_at: r.get(8)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_squad_member_ids(&self, squad_id: &str) -> DbResult<Vec<String>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare("SELECT user_id FROM squad_members WHERE squad_id = ?1")?;
        let ids = stmt
            .query_map(params![squad_id], |r| r.get(0))?
            .collect::<std::result::Result<Vec<String>, _>>()?;
        Ok(ids)
    }

    pub fn regenerate_invite_code(&self, squad_id: &str) -> DbResult<Squad> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let new_code = next_unique_invite_code(&tx)?;
        let updated = tx.execute(
            "UPDATE squads SET invite_code = ?1 WHERE id = ?2",
            params![new_code, squad_id],
        )?;
        if updated == 0 {
            return Err(DbError::NotFound("Squad not found"));
        }
        let squad = get_squad_with_conn(&tx, squad_id)?;
        tx.commit()?;
        Ok(squad)
    }

    pub fn update_squad(
        &self,
        squad_id: &str,
        name: Option<&str>,
        icon_color: Option<&str>,
    ) -> DbResult<Squad> {
        let conn = self.conn.lock();
        if let Some(n) = name {
            conn.execute(
                "UPDATE squads SET name = ?1 WHERE id = ?2",
                params![n, squad_id],
            )?;
        }
        if let Some(c) = icon_color {
            conn.execute(
                "UPDATE squads SET icon_color = ?1 WHERE id = ?2",
                params![c, squad_id],
            )?;
        }
        get_squad_with_conn(&conn, squad_id)
    }

    /// Leaves a squad. Returns voice channel IDs belonging to the squad plus any clip files
    /// that must be deleted from disk if the squad had no remaining members.
    pub fn leave_squad(&self, squad_id: &str, user_id: &str) -> DbResult<LeaveSquadResult> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;

        let role: Option<String> = tx
            .query_row(
                "SELECT role FROM squad_members WHERE squad_id = ?1 AND user_id = ?2",
                params![squad_id, user_id],
                |r| r.get(0),
            )
            .optional()?;
        if role.is_none() {
            return Err(DbError::Forbidden("Not a member of this squad"));
        }

        let voice_channel_ids: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT id FROM channels WHERE squad_id = ?1 AND kind = 'voice'",
            )?;
            stmt.query_map(params![squad_id], |r| r.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?
        };

        tx.execute(
            "DELETE FROM squad_members WHERE squad_id = ?1 AND user_id = ?2",
            params![squad_id, user_id],
        )?;

        let next_owner: Option<String> = tx
            .query_row(
                "SELECT user_id FROM squad_members WHERE squad_id = ?1 ORDER BY joined_at ASC LIMIT 1",
                params![squad_id],
                |r| r.get(0),
            )
            .optional()?;

        let mut deleted_clips = Vec::new();
        match next_owner {
            None => {
                // Last member left; collect clip files to delete and remove squad.
                {
                    let mut stmt =
                        tx.prepare("SELECT id, has_thumb FROM clips WHERE squad_id = ?1")?;
                    deleted_clips = stmt
                        .query_map(params![squad_id], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0))
                        })?
                        .collect::<std::result::Result<Vec<_>, _>>()?;
                }
                tx.execute("DELETE FROM squads WHERE id = ?1", params![squad_id])?;
            }
            Some(new_owner_id) if role.as_deref() == Some("owner") => {
                tx.execute(
                    "UPDATE squads SET owner_id = ?1 WHERE id = ?2",
                    params![new_owner_id, squad_id],
                )?;
                tx.execute(
                    "UPDATE squad_members SET role = 'owner' WHERE squad_id = ?1 AND user_id = ?2",
                    params![squad_id, new_owner_id],
                )?;
            }
            _ => {}
        }

        tx.commit()?;
        Ok(LeaveSquadResult {
            voice_channel_ids,
            deleted_clips,
        })
    }

    /// Kicks a member from a squad (owner/admin only; cannot kick self or owner).
    /// Returns the squad's voice channel IDs so the caller can disconnect them from voice.
    pub fn kick_squad_member(
        &self,
        squad_id: &str,
        requester_id: &str,
        target_user_id: &str,
    ) -> DbResult<Vec<String>> {
        if requester_id == target_user_id {
            return Err(DbError::BadRequest(
                "Use Leave Server to leave your own server".into(),
            ));
        }
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;

        let req_role: Option<String> = tx
            .query_row(
                "SELECT role FROM squad_members WHERE squad_id = ?1 AND user_id = ?2",
                params![squad_id, requester_id],
                |r| r.get(0),
            )
            .optional()?;
        if !matches!(req_role.as_deref(), Some("owner" | "admin")) {
            return Err(DbError::Forbidden(
                "Only server owners or admins can kick members",
            ));
        }

        let target_role: Option<String> = tx
            .query_row(
                "SELECT role FROM squad_members WHERE squad_id = ?1 AND user_id = ?2",
                params![squad_id, target_user_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(target_role) = target_role else {
            return Err(DbError::NotFound("Member not found in this server"));
        };
        if target_role == "owner" {
            return Err(DbError::Forbidden("Cannot kick the server owner"));
        }

        let voice_channel_ids: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT id FROM channels WHERE squad_id = ?1 AND kind = 'voice'",
            )?;
            stmt.query_map(params![squad_id], |r| r.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?
        };

        tx.execute(
            "DELETE FROM squad_members WHERE squad_id = ?1 AND user_id = ?2",
            params![squad_id, target_user_id],
        )?;
        tx.commit()?;
        Ok(voice_channel_ids)
    }

    /// Permanently deletes a squad (owner only). Returns `(member_ids, voice_channel_ids, deleted_clips)`.
    pub fn delete_squad(
        &self,
        squad_id: &str,
        requester_id: &str,
    ) -> DbResult<(Vec<String>, Vec<String>, Vec<(String, bool)>)> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;

        let owner_id: Option<String> = tx
            .query_row(
                "SELECT owner_id FROM squads WHERE id = ?1",
                params![squad_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(owner_id) = owner_id else {
            return Err(DbError::NotFound("Server not found"));
        };
        if owner_id != requester_id {
            return Err(DbError::Forbidden(
                "Only the server owner can delete this server",
            ));
        }

        let member_ids: Vec<String> = {
            let mut stmt =
                tx.prepare("SELECT user_id FROM squad_members WHERE squad_id = ?1")?;
            stmt.query_map(params![squad_id], |r| r.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?
        };
        let voice_channel_ids: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT id FROM channels WHERE squad_id = ?1 AND kind = 'voice'",
            )?;
            stmt.query_map(params![squad_id], |r| r.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?
        };
        let deleted_clips: Vec<(String, bool)> = {
            let mut stmt =
                tx.prepare("SELECT id, has_thumb FROM clips WHERE squad_id = ?1")?;
            stmt.query_map(params![squad_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        };

        tx.execute("DELETE FROM squads WHERE id = ?1", params![squad_id])?;
        tx.commit()?;
        Ok((member_ids, voice_channel_ids, deleted_clips))
    }

    // ---- Channels ----

    pub fn list_squad_channels(&self, squad_id: &str) -> DbResult<Vec<Channel>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, squad_id, name, kind, position, created_at
             FROM channels
             WHERE squad_id = ?1
             ORDER BY position ASC, created_at ASC",
        )?;
        let rows = stmt
            .query_map(params![squad_id], row_to_channel)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn create_squad_channel(
        &self,
        squad_id: &str,
        name: &str,
        kind: ChannelKind,
    ) -> DbResult<Channel> {
        if matches!(kind, ChannelKind::Dm | ChannelKind::GroupDm) {
            return Err(DbError::BadRequest(
                "Cannot create a DM channel inside a squad".into(),
            ));
        }
        let conn = self.conn.lock();
        let next_pos: i32 = conn.query_row(
            "SELECT COALESCE(MAX(position), -1) + 1 FROM channels WHERE squad_id = ?1",
            params![squad_id],
            |r| r.get(0),
        )?;
        let id = Uuid::new_v4().to_string();
        let created_at = now_ms();
        conn.execute(
            "INSERT INTO channels (id, squad_id, name, kind, position, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, squad_id, name, channel_kind_to_str(&kind), next_pos, created_at],
        )?;
        Ok(Channel {
            id,
            squad_id: Some(squad_id.to_string()),
            name: name.to_string(),
            kind,
            position: next_pos,
            created_at,
        })
    }

    pub fn rename_squad_channel(
        &self,
        squad_id: &str,
        channel_id: &str,
        name: &str,
    ) -> DbResult<Channel> {
        let conn = self.conn.lock();
        let updated = conn.execute(
            "UPDATE channels SET name = ?1 WHERE id = ?2 AND squad_id = ?3",
            params![name, channel_id, squad_id],
        )?;
        if updated == 0 {
            return Err(DbError::NotFound("Channel not found"));
        }
        conn.query_row(
            "SELECT id, squad_id, name, kind, position, created_at FROM channels WHERE id = ?1",
            params![channel_id],
            row_to_channel,
        )
        .optional()?
        .ok_or(DbError::NotFound("Channel not found"))
    }

    pub fn get_channel(&self, channel_id: &str) -> DbResult<Option<Channel>> {
        let conn = self.conn.lock();
        let ch = conn
            .query_row(
                "SELECT id, squad_id, name, kind, position, created_at
                 FROM channels WHERE id = ?1",
                params![channel_id],
                row_to_channel,
            )
            .optional()?;
        Ok(ch)
    }

    pub fn delete_squad_channel(&self, squad_id: &str, channel_id: &str) -> DbResult<()> {
        let conn = self.conn.lock();
        let deleted = conn.execute(
            "DELETE FROM channels WHERE id = ?1 AND squad_id = ?2",
            params![channel_id, squad_id],
        )?;
        if deleted == 0 {
            return Err(DbError::NotFound("Channel not found"));
        }
        Ok(())
    }

    pub fn user_has_channel_access(&self, channel_id: &str, user_id: &str) -> DbResult<Channel> {
        let conn = self.conn.lock();
        let ch = conn
            .query_row(
                "SELECT id, squad_id, name, kind, position, created_at
                 FROM channels WHERE id = ?1",
                params![channel_id],
                row_to_channel,
            )
            .optional()?
            .ok_or(DbError::NotFound("Channel not found"))?;

        let allowed = match &ch.squad_id {
            Some(sid) => conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM squad_members WHERE squad_id = ?1 AND user_id = ?2)",
                params![sid, user_id],
                |r| r.get::<_, bool>(0),
            )?,
            None => conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM dm_participants WHERE channel_id = ?1 AND user_id = ?2)",
                params![channel_id, user_id],
                |r| r.get::<_, bool>(0),
            )?,
        };
        if !allowed {
            return Err(DbError::Forbidden("No access to this channel"));
        }
        Ok(ch)
    }

    pub fn get_channel_audience(&self, channel_id: &str) -> DbResult<Vec<String>> {
        let conn = self.conn.lock();
        let squad_id: Option<String> = conn
            .query_row(
                "SELECT squad_id FROM channels WHERE id = ?1",
                params![channel_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();

        if let Some(sid) = squad_id {
            let mut stmt = conn.prepare("SELECT user_id FROM squad_members WHERE squad_id = ?1")?;
            let ids = stmt
                .query_map(params![sid], |r| r.get(0))?
                .collect::<std::result::Result<Vec<String>, _>>()?;
            Ok(ids)
        } else {
            let mut stmt =
                conn.prepare("SELECT user_id FROM dm_participants WHERE channel_id = ?1")?;
            let ids = stmt
                .query_map(params![channel_id], |r| r.get(0))?
                .collect::<std::result::Result<Vec<String>, _>>()?;
            Ok(ids)
        }
    }

    /// All distinct user IDs that share a squad, DM, or friendship with `user_id` (excluding `user_id`).
    pub fn get_presence_peers(&self, user_id: &str) -> DbResult<Vec<String>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT DISTINCT peer_id FROM (
                SELECT sm2.user_id AS peer_id
                FROM squad_members sm1
                JOIN squad_members sm2 ON sm1.squad_id = sm2.squad_id
                WHERE sm1.user_id = ?1
                UNION
                SELECT dp2.user_id AS peer_id
                FROM dm_participants dp1
                JOIN dm_participants dp2 ON dp1.channel_id = dp2.channel_id
                WHERE dp1.user_id = ?1
                UNION
                SELECT CASE WHEN user_a = ?1 THEN user_b ELSE user_a END AS peer_id
                FROM friendships
                WHERE (user_a = ?1 OR user_b = ?1)
             ) WHERE peer_id != ?1",
        )?;
        let ids = stmt
            .query_map(params![user_id], |r| r.get(0))?
            .collect::<std::result::Result<Vec<String>, _>>()?;
        Ok(ids)
    }

    /// All channel IDs (voice channels in user's squads + DM channels) visible to `user_id`.
    pub fn get_accessible_voice_channel_ids(&self, user_id: &str) -> DbResult<Vec<String>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT c.id FROM channels c
             JOIN squad_members sm ON sm.squad_id = c.squad_id
             WHERE sm.user_id = ?1 AND c.kind = 'voice'
             UNION
             SELECT dp.channel_id FROM dm_participants dp
             WHERE dp.user_id = ?1",
        )?;
        let ids = stmt
            .query_map(params![user_id], |r| r.get(0))?
            .collect::<std::result::Result<Vec<String>, _>>()?;
        Ok(ids)
    }

    // ---- Albums ----

    pub fn list_squad_albums(&self, squad_id: &str) -> DbResult<Vec<Album>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT a.id, a.squad_id, a.name, a.description, a.created_by, a.created_at,
                    (SELECT COUNT(*) FROM album_clips ac WHERE ac.album_id = a.id) AS clip_count,
                    (SELECT c.id FROM album_clips ac
                     JOIN clips c ON c.id = ac.clip_id
                     WHERE ac.album_id = a.id
                     ORDER BY c.has_thumb DESC, ac.added_at DESC
                     LIMIT 1) AS cover_clip_id
             FROM albums a
             WHERE a.squad_id = ?1
             ORDER BY a.created_at ASC",
        )?;
        let rows = stmt
            .query_map(params![squad_id], row_to_album)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_album(&self, album_id: &str) -> DbResult<Album> {
        let conn = self.conn.lock();
        get_album_with_conn(&conn, album_id)
    }

    pub fn create_album(
        &self,
        squad_id: &str,
        created_by: &str,
        name: &str,
        description: &str,
    ) -> DbResult<Album> {
        let conn = self.conn.lock();
        let id = Uuid::new_v4().to_string();
        let created_at = now_ms();
        conn.execute(
            "INSERT INTO albums (id, squad_id, name, description, created_by, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, squad_id, name, description, created_by, created_at],
        )?;
        Ok(Album {
            id,
            squad_id: squad_id.to_string(),
            name: name.to_string(),
            description: description.to_string(),
            created_by: created_by.to_string(),
            created_at,
            clip_count: 0,
            cover_clip_id: None,
        })
    }

    pub fn update_album(
        &self,
        album_id: &str,
        name: Option<&str>,
        description: Option<&str>,
    ) -> DbResult<Album> {
        let conn = self.conn.lock();
        if let Some(n) = name {
            conn.execute("UPDATE albums SET name = ?1 WHERE id = ?2", params![n, album_id])?;
        }
        if let Some(d) = description {
            conn.execute(
                "UPDATE albums SET description = ?1 WHERE id = ?2",
                params![d, album_id],
            )?;
        }
        get_album_with_conn(&conn, album_id)
    }

    pub fn delete_album(&self, album_id: &str) -> DbResult<()> {
        let conn = self.conn.lock();
        let deleted = conn.execute("DELETE FROM albums WHERE id = ?1", params![album_id])?;
        if deleted == 0 {
            return Err(DbError::NotFound("Album not found"));
        }
        Ok(())
    }

    pub fn add_clip_to_album(&self, album_id: &str, clip_id: &str) -> DbResult<Album> {
        let conn = self.conn.lock();
        let album_squad: String = conn
            .query_row(
                "SELECT squad_id FROM albums WHERE id = ?1",
                params![album_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(DbError::NotFound("Album not found"))?;
        let clip_squad: String = conn
            .query_row(
                "SELECT squad_id FROM clips WHERE id = ?1",
                params![clip_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(DbError::NotFound("Clip not found"))?;
        if album_squad != clip_squad {
            return Err(DbError::BadRequest(
                "Clip and album must belong to the same squad".into(),
            ));
        }
        conn.execute(
            "INSERT OR IGNORE INTO album_clips (album_id, clip_id, added_at) VALUES (?1, ?2, ?3)",
            params![album_id, clip_id, now_ms()],
        )?;
        get_album_with_conn(&conn, album_id)
    }

    pub fn remove_clip_from_album(&self, album_id: &str, clip_id: &str) -> DbResult<Album> {
        let conn = self.conn.lock();
        conn.execute(
            "DELETE FROM album_clips WHERE album_id = ?1 AND clip_id = ?2",
            params![album_id, clip_id],
        )?;
        get_album_with_conn(&conn, album_id)
    }

    // ---- Clips ----

    pub fn create_clip(
        &self,
        p: NewClipParams,
    ) -> DbResult<(SquadClip, Option<Album>, Option<ChatMessage>)> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let created_at = now_ms();

        if let Some(ref album_id) = p.album_id {
            let album_squad: Option<String> = tx
                .query_row(
                    "SELECT squad_id FROM albums WHERE id = ?1",
                    params![album_id],
                    |r| r.get(0),
                )
                .optional()?;
            match album_squad {
                Some(ref sid) if sid == &p.squad_id => {}
                _ => {
                    return Err(DbError::BadRequest(
                        "Specified album_id does not exist in this squad".into(),
                    ));
                }
            }
        }

        if let Some(ref ch_id) = p.post_channel_id {
            let ch_squad: Option<String> = tx
                .query_row(
                    "SELECT squad_id FROM channels WHERE id = ?1",
                    params![ch_id],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            match ch_squad {
                Some(ref sid) if sid == &p.squad_id => {}
                _ => {
                    return Err(DbError::BadRequest(
                        "Specified post_channel_id does not exist in this squad".into(),
                    ));
                }
            }
        }

        tx.execute(
            "INSERT INTO clips (
                id, squad_id, uploader_id, title, description, game,
                duration, width, height, size_bytes, has_thumb, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                p.id,
                p.squad_id,
                p.uploader_id,
                p.title,
                p.description,
                p.game,
                p.duration,
                p.width,
                p.height,
                p.size_bytes,
                if p.has_thumb { 1i64 } else { 0i64 },
                created_at
            ],
        )?;

        let updated_album = if let Some(ref album_id) = p.album_id {
            tx.execute(
                "INSERT OR IGNORE INTO album_clips (album_id, clip_id, added_at)
                 VALUES (?1, ?2, ?3)",
                params![album_id, p.id, created_at],
            )?;
            Some(get_album_with_conn(&tx, album_id)?)
        } else {
            None
        };

        let clip = get_clip_with_conn(&tx, &p.id, Some(&p.uploader_id))?;

        let posted_msg = if let Some(ref ch_id) = p.post_channel_id {
            let msg_id = Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO messages (id, channel_id, author_id, content, clip_id, attachment_id, created_at)
                 VALUES (?1, ?2, ?3, '', ?4, NULL, ?5)",
                params![msg_id, ch_id, p.uploader_id, p.id, created_at],
            )?;
            Some(get_message_with_conn(&tx, &msg_id, None)?)
        } else {
            None
        };

        tx.commit()?;
        Ok((clip, updated_album, posted_msg))
    }

    pub fn list_squad_clips(
        &self,
        squad_id: &str,
        viewer_id: &str,
        album_id: Option<&str>,
        query: Option<&str>,
    ) -> DbResult<Vec<SquadClip>> {
        let conn = self.conn.lock();
        let q_like = query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("%{}%", s.to_lowercase()));

        let clip_ids: Vec<String> = match (album_id.filter(|s| !s.is_empty()), q_like.as_deref()) {
            (Some(aid), Some(pattern)) => {
                let mut stmt = conn.prepare(
                    "SELECT c.id FROM clips c
                     JOIN album_clips ac ON ac.clip_id = c.id
                     JOIN users u ON u.id = c.uploader_id
                     WHERE c.squad_id = ?1 AND ac.album_id = ?2
                       AND (LOWER(c.title) LIKE ?3
                            OR LOWER(c.description) LIKE ?3
                            OR LOWER(COALESCE(c.game, '')) LIKE ?3
                            OR LOWER(u.display_name) LIKE ?3
                            OR LOWER(u.username) LIKE ?3)
                     ORDER BY c.created_at DESC, c.rowid DESC",
                )?;
                stmt.query_map(params![squad_id, aid, pattern], |r| r.get(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?
            }
            (Some(aid), None) => {
                let mut stmt = conn.prepare(
                    "SELECT c.id FROM clips c
                     JOIN album_clips ac ON ac.clip_id = c.id
                     WHERE c.squad_id = ?1 AND ac.album_id = ?2
                     ORDER BY c.created_at DESC, c.rowid DESC",
                )?;
                stmt.query_map(params![squad_id, aid], |r| r.get(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?
            }
            (None, Some(pattern)) => {
                let mut stmt = conn.prepare(
                    "SELECT c.id FROM clips c
                     JOIN users u ON u.id = c.uploader_id
                     WHERE c.squad_id = ?1
                       AND (LOWER(c.title) LIKE ?2
                            OR LOWER(c.description) LIKE ?2
                            OR LOWER(COALESCE(c.game, '')) LIKE ?2
                            OR LOWER(u.display_name) LIKE ?2
                            OR LOWER(u.username) LIKE ?2)
                     ORDER BY c.created_at DESC, c.rowid DESC",
                )?;
                stmt.query_map(params![squad_id, pattern], |r| r.get(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?
            }
            (None, None) => {
                let mut stmt = conn.prepare(
                    "SELECT c.id FROM clips c
                     WHERE c.squad_id = ?1
                     ORDER BY c.created_at DESC, c.rowid DESC",
                )?;
                stmt.query_map(params![squad_id], |r| r.get(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?
            }
        };

        let mut clips = Vec::with_capacity(clip_ids.len());
        for cid in clip_ids {
            clips.push(get_clip_with_conn(&conn, &cid, Some(viewer_id))?);
        }
        Ok(clips)
    }

    pub fn get_clip(&self, clip_id: &str, viewer_id: Option<&str>) -> DbResult<SquadClip> {
        let conn = self.conn.lock();
        get_clip_with_conn(&conn, clip_id, viewer_id)
    }

    pub fn delete_clip(&self, clip_id: &str, requester_id: &str) -> DbResult<bool> {
        let conn = self.conn.lock();
        let row: Option<(String, String, i64)> = conn
            .query_row(
                "SELECT c.uploader_id, s.owner_id, c.has_thumb
                 FROM clips c
                 JOIN squads s ON s.id = c.squad_id
                 WHERE c.id = ?1",
                params![clip_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let (uploader_id, owner_id, has_thumb) = row.ok_or(DbError::NotFound("Clip not found"))?;
        if uploader_id != requester_id && owner_id != requester_id {
            return Err(DbError::Forbidden(
                "Only the uploader or squad owner can delete this clip",
            ));
        }
        conn.execute("DELETE FROM clips WHERE id = ?1", params![clip_id])?;
        Ok(has_thumb != 0)
    }

    // ---- Reactions & Comments ----

    pub fn toggle_reaction(
        &self,
        clip_id: &str,
        user_id: &str,
        emoji: &str,
    ) -> DbResult<Vec<ReactionSummary>> {
        let conn = self.conn.lock();
        let deleted = conn.execute(
            "DELETE FROM clip_reactions WHERE clip_id = ?1 AND user_id = ?2 AND emoji = ?3",
            params![clip_id, user_id, emoji],
        )?;
        if deleted == 0 {
            conn.execute(
                "INSERT INTO clip_reactions (clip_id, user_id, emoji, created_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![clip_id, user_id, emoji, now_ms()],
            )?;
        }
        get_clip_reactions(&conn, clip_id, Some(user_id))
    }

    pub fn list_clip_comments(&self, clip_id: &str) -> DbResult<Vec<ClipComment>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT cc.id, cc.clip_id, cc.user_id, u.username, u.display_name, u.avatar_color,
                    u.avatar_ext, u.avatar_updated_at,
                    cc.content, cc.created_at
             FROM clip_comments cc
             JOIN users u ON u.id = cc.user_id
             WHERE cc.clip_id = ?1
             ORDER BY cc.created_at ASC, cc.rowid ASC",
        )?;
        let rows = stmt
            .query_map(params![clip_id], |r| {
                let user_id: String = r.get(2)?;
                let avatar_ext: Option<String> = r.get(6)?;
                let avatar_updated_at: Option<i64> = r.get(7)?;
                let avatar_url = make_avatar_url(&user_id, avatar_ext.as_deref(), avatar_updated_at);
                Ok(ClipComment {
                    id: r.get(0)?,
                    clip_id: r.get(1)?,
                    user_id,
                    username: r.get(3)?,
                    display_name: r.get(4)?,
                    avatar_color: r.get(5)?,
                    avatar_url,
                    content: r.get(8)?,
                    created_at: r.get(9)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn create_clip_comment(
        &self,
        clip_id: &str,
        user_id: &str,
        content: &str,
    ) -> DbResult<ClipComment> {
        let conn = self.conn.lock();
        let id = Uuid::new_v4().to_string();
        let created_at = now_ms();
        conn.execute(
            "INSERT INTO clip_comments (id, clip_id, user_id, content, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, clip_id, user_id, content, created_at],
        )?;
        let comment = conn.query_row(
            "SELECT cc.id, cc.clip_id, cc.user_id, u.username, u.display_name, u.avatar_color,
                    u.avatar_ext, u.avatar_updated_at,
                    cc.content, cc.created_at
             FROM clip_comments cc
             JOIN users u ON u.id = cc.user_id
             WHERE cc.id = ?1",
            params![id],
            |r| {
                let uid: String = r.get(2)?;
                let avatar_ext: Option<String> = r.get(6)?;
                let avatar_updated_at: Option<i64> = r.get(7)?;
                let avatar_url = make_avatar_url(&uid, avatar_ext.as_deref(), avatar_updated_at);
                Ok(ClipComment {
                    id: r.get(0)?,
                    clip_id: r.get(1)?,
                    user_id: uid,
                    username: r.get(3)?,
                    display_name: r.get(4)?,
                    avatar_color: r.get(5)?,
                    avatar_url,
                    content: r.get(8)?,
                    created_at: r.get(9)?,
                })
            },
        )?;
        Ok(comment)
    }

    // ---- Attachments ----

    pub fn create_attachment(
        &self,
        id: &str,
        uploader_id: &str,
        filename: &str,
        content_type: &str,
        size_bytes: i64,
    ) -> DbResult<AttachmentRow> {
        let conn = self.conn.lock();
        let created_at = now_ms();
        conn.execute(
            "INSERT INTO attachments (id, uploader_id, filename, content_type, size_bytes, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, uploader_id, filename, content_type, size_bytes, created_at],
        )?;
        Ok(AttachmentRow {
            id: id.to_string(),
            uploader_id: uploader_id.to_string(),
            filename: filename.to_string(),
            content_type: content_type.to_string(),
            size_bytes,
            created_at,
        })
    }

    pub fn get_attachment(&self, att_id: &str) -> DbResult<AttachmentRow> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT id, uploader_id, filename, content_type, size_bytes, created_at
             FROM attachments WHERE id = ?1",
            params![att_id],
            |r| {
                Ok(AttachmentRow {
                    id: r.get(0)?,
                    uploader_id: r.get(1)?,
                    filename: r.get(2)?,
                    content_type: r.get(3)?,
                    size_bytes: r.get(4)?,
                    created_at: r.get(5)?,
                })
            },
        )
        .optional()?
        .ok_or(DbError::NotFound("Attachment not found"))
    }

    // ---- Messages ----

    pub fn list_channel_messages(
        &self,
        channel_id: &str,
        viewer_id: &str,
        before: Option<i64>,
        limit: usize,
        query: Option<&str>,
        pinned_only: bool,
    ) -> DbResult<Vec<ChatMessage>> {
        let conn = self.conn.lock();
        let limit_i64 = limit as i64;
        let clean_q = query.map(str::trim).filter(|s| !s.is_empty());
        let msg_ids: Vec<String> = if let Some(q) = clean_q {
            let escaped = q
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            let pattern = format!("%{escaped}%");
            let mut stmt = conn.prepare(
                "SELECT id FROM messages
                 WHERE channel_id = ?1
                   AND content LIKE ?2 ESCAPE '\\' COLLATE NOCASE
                 ORDER BY created_at DESC, rowid DESC
                 LIMIT ?3",
            )?;
            stmt.query_map(params![channel_id, pattern, limit_i64], |r| r.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?
        } else if pinned_only {
            let mut stmt = conn.prepare(
                "SELECT id FROM messages
                 WHERE channel_id = ?1 AND pinned_at IS NOT NULL
                 ORDER BY pinned_at DESC, rowid DESC
                 LIMIT ?2",
            )?;
            stmt.query_map(params![channel_id, limit_i64], |r| r.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?
        } else if let Some(before_ts) = before {
            let mut stmt = conn.prepare(
                "SELECT id FROM messages
                 WHERE channel_id = ?1 AND created_at < ?2
                 ORDER BY created_at DESC, rowid DESC
                 LIMIT ?3",
            )?;
            stmt.query_map(params![channel_id, before_ts, limit_i64], |r| r.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?
        } else {
            let mut stmt = conn.prepare(
                "SELECT id FROM messages
                 WHERE channel_id = ?1
                 ORDER BY created_at DESC, rowid DESC
                 LIMIT ?2",
            )?;
            stmt.query_map(params![channel_id, limit_i64], |r| r.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?
        };

        let mut messages = Vec::with_capacity(msg_ids.len());
        // Reverse so messages are returned oldest-to-newest for display.
        for mid in msg_ids.into_iter().rev() {
            messages.push(get_message_with_conn(&conn, &mid, Some(viewer_id))?);
        }
        Ok(messages)
    }

    pub fn create_message(
        &self,
        channel_id: &str,
        author_id: &str,
        content: &str,
        clip_id: Option<&str>,
        attachment_id: Option<&str>,
        reply_to_id: Option<&str>,
    ) -> DbResult<ChatMessage> {
        let conn = self.conn.lock();

        // Enforce 1-on-1 DM blocks and re-open hidden DM threads on new messages.
        let ch_kind: Option<String> = conn
            .query_row(
                "SELECT kind FROM channels WHERE id = ?1",
                params![channel_id],
                |r| r.get(0),
            )
            .optional()?;
        if ch_kind.as_deref() == Some("dm") {
            let peer_id: Option<String> = conn
                .query_row(
                    "SELECT user_id FROM dm_participants WHERE channel_id = ?1 AND user_id != ?2 LIMIT 1",
                    params![channel_id, author_id],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(pid) = peer_id
                && is_blocked_between(&conn, author_id, &pid)?
            {
                return Err(DbError::Forbidden(
                    "Cannot send messages to this user",
                ));
            }
            let _ = conn.execute(
                "UPDATE dm_participants SET hidden_at = NULL WHERE channel_id = ?1",
                params![channel_id],
            );
        }

        if let Some(cid) = clip_id {
            let squad_id: String = conn
                .query_row("SELECT squad_id FROM clips WHERE id = ?1", params![cid], |r| {
                    r.get(0)
                })
                .optional()?
                .ok_or(DbError::NotFound("Referenced clip not found"))?;
            let allowed: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM squad_members WHERE squad_id = ?1 AND user_id = ?2)",
                params![squad_id, author_id],
                |r| r.get(0),
            )?;
            if !allowed {
                return Err(DbError::Forbidden("No access to referenced clip"));
            }
        }

        if let Some(aid) = attachment_id {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM attachments WHERE id = ?1)",
                params![aid],
                |r| r.get(0),
            )?;
            if !exists {
                return Err(DbError::NotFound("Referenced attachment not found"));
            }
        }

        let valid_reply = if let Some(rid) = reply_to_id.filter(|s| !s.trim().is_empty()) {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM messages WHERE id = ?1 AND channel_id = ?2)",
                params![rid, channel_id],
                |r| r.get(0),
            )?;
            if exists { Some(rid) } else { None }
        } else {
            None
        };

        let id = Uuid::new_v4().to_string();
        let created_at = now_ms();
        conn.execute(
            "INSERT INTO messages (id, channel_id, author_id, content, clip_id, attachment_id, created_at, reply_to_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![id, channel_id, author_id, content, clip_id, attachment_id, created_at, valid_reply],
        )?;
        get_message_with_conn(&conn, &id, Some(author_id))
    }

    pub fn edit_message(
        &self,
        message_id: &str,
        requester_id: &str,
        content: &str,
    ) -> DbResult<ChatMessage> {
        let conn = self.conn.lock();
        let author_id: String = conn
            .query_row(
                "SELECT author_id FROM messages WHERE id = ?1",
                params![message_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(DbError::NotFound("Message not found"))?;
        if author_id != requester_id {
            return Err(DbError::Forbidden("You can only edit your own messages"));
        }
        conn.execute(
            "UPDATE messages SET content = ?1, edited_at = ?2 WHERE id = ?3",
            params![content, now_ms(), message_id],
        )?;
        get_message_with_conn(&conn, message_id, Some(requester_id))
    }

    pub fn delete_message(&self, message_id: &str, requester_id: &str) -> DbResult<String> {
        let conn = self.conn.lock();
        let row: Option<(String, String, Option<String>)> = conn
            .query_row(
                "SELECT m.channel_id, m.author_id, c.squad_id
                 FROM messages m
                 JOIN channels c ON c.id = m.channel_id
                 WHERE m.id = ?1",
                params![message_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((channel_id, author_id, squad_id)) = row else {
            return Err(DbError::NotFound("Message not found"));
        };
        let is_owner = if let Some(sid) = squad_id {
            conn.query_row(
                "SELECT owner_id FROM squads WHERE id = ?1",
                params![sid],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .is_some_and(|oid| oid == requester_id)
        } else {
            false
        };
        if author_id != requester_id && !is_owner {
            return Err(DbError::Forbidden(
                "Only the author or squad owner can delete this message",
            ));
        }
        conn.execute("DELETE FROM messages WHERE id = ?1", params![message_id])?;
        Ok(channel_id)
    }

    pub fn toggle_pin_message(
        &self,
        message_id: &str,
        requester_id: &str,
    ) -> DbResult<ChatMessage> {
        let conn = self.conn.lock();
        let row: Option<(String, String, Option<String>, Option<i64>)> = conn
            .query_row(
                "SELECT m.channel_id, m.author_id, c.squad_id, m.pinned_at
                 FROM messages m
                 JOIN channels c ON c.id = m.channel_id
                 WHERE m.id = ?1",
                params![message_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((channel_id, author_id, squad_id, pinned_at)) = row else {
            return Err(DbError::NotFound("Message not found"));
        };

        let allowed = match squad_id.as_deref() {
            Some(sid) => {
                let role: Option<String> = conn
                    .query_row(
                        "SELECT role FROM squad_members WHERE squad_id = ?1 AND user_id = ?2",
                        params![sid, requester_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                matches!(role.as_deref(), Some("owner" | "admin"))
                    || (role.is_some() && author_id == requester_id)
            }
            None => conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM dm_participants WHERE channel_id = ?1 AND user_id = ?2)",
                params![channel_id, requester_id],
                |r| r.get(0),
            )?,
        };
        if !allowed {
            return Err(DbError::Forbidden(
                "You don't have permission to pin this message",
            ));
        }

        if pinned_at.is_some() {
            conn.execute(
                "UPDATE messages SET pinned_at = NULL, pinned_by = NULL WHERE id = ?1",
                params![message_id],
            )?;
        } else {
            conn.execute(
                "UPDATE messages SET pinned_at = ?1, pinned_by = ?2 WHERE id = ?3",
                params![now_ms(), requester_id, message_id],
            )?;
        }
        get_message_with_conn(&conn, message_id, Some(requester_id))
    }

    pub fn toggle_message_reaction(
        &self,
        message_id: &str,
        user_id: &str,
        emoji: &str,
    ) -> DbResult<(String, Vec<ReactionSummary>)> {
        let conn = self.conn.lock();
        let (channel_id, squad_id): (String, Option<String>) = conn
            .query_row(
                "SELECT m.channel_id, c.squad_id
                 FROM messages m
                 JOIN channels c ON c.id = m.channel_id
                 WHERE m.id = ?1",
                params![message_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or(DbError::NotFound("Message not found"))?;
        let allowed: bool = match squad_id.as_deref() {
            Some(sid) => conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM squad_members WHERE squad_id = ?1 AND user_id = ?2)",
                params![sid, user_id],
                |r| r.get(0),
            )?,
            None => conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM dm_participants WHERE channel_id = ?1 AND user_id = ?2)",
                params![channel_id, user_id],
                |r| r.get(0),
            )?,
        };
        if !allowed {
            return Err(DbError::Forbidden("No access to this channel"));
        }
        let deleted = conn.execute(
            "DELETE FROM message_reactions WHERE message_id = ?1 AND user_id = ?2 AND emoji = ?3",
            params![message_id, user_id, emoji],
        )?;
        if deleted == 0 {
            conn.execute(
                "INSERT INTO message_reactions (message_id, user_id, emoji, created_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![message_id, user_id, emoji, now_ms()],
            )?;
        }
        let reactions = get_message_reactions(&conn, message_id, Some(user_id))?;
        Ok((channel_id, reactions))
    }

    // ---- Direct Messages & Group Chats ----

    pub fn list_dms(&self, user_id: &str) -> DbResult<Vec<DmConversation>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT c.id, c.kind, c.name, c.created_at,
                    (SELECT m.content FROM messages m
                     WHERE m.channel_id = c.id
                     ORDER BY m.created_at DESC, m.rowid DESC LIMIT 1) AS last_msg,
                    (SELECT m.created_at FROM messages m
                     WHERE m.channel_id = c.id
                     ORDER BY m.created_at DESC, m.rowid DESC LIMIT 1) AS last_msg_at
             FROM dm_participants dp
             JOIN channels c ON c.id = dp.channel_id AND c.kind IN ('dm', 'group_dm')
             WHERE dp.user_id = ?1 AND dp.hidden_at IS NULL
             ORDER BY COALESCE(last_msg_at, c.created_at) DESC",
        )?;
        let rows: Vec<(String, String, String, i64, Option<String>, Option<i64>)> = stmt
            .query_map(params![user_id], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut out = Vec::with_capacity(rows.len());
        for (channel_id, kind, name, _created_at, last_message, last_message_at) in rows {
            let members = get_dm_members_with_conn(&conn, &channel_id)?;
            let peer = members
                .iter()
                .find(|u| u.id != user_id)
                .or_else(|| members.first())
                .cloned();
            let Some(peer) = peer else {
                continue;
            };
            let is_group = kind == "group_dm";
            let group_name = if is_group {
                let t = name.trim();
                if t.is_empty() {
                    Some(default_group_name(&members, user_id))
                } else {
                    Some(t.to_string())
                }
            } else {
                None
            };
            out.push(DmConversation {
                channel_id,
                peer,
                last_message,
                last_message_at,
                is_group,
                name: group_name,
                members,
            });
        }
        Ok(out)
    }

    pub fn get_or_create_dm(&self, user_id: &str, target_username: &str) -> DbResult<DmConversation> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;

        let peer = find_user_by_handle(&tx, target_username)?
            .ok_or(DbError::NotFound("Target user not found"))?;

        if peer.id == user_id {
            return Err(DbError::BadRequest(
                "Cannot start a direct message with yourself".into(),
            ));
        }

        let existing_channel_id: Option<String> = tx
            .query_row(
                "SELECT c.id
                 FROM channels c
                 JOIN dm_participants dp1 ON dp1.channel_id = c.id AND dp1.user_id = ?1
                 JOIN dm_participants dp2 ON dp2.channel_id = c.id AND dp2.user_id = ?2
                 WHERE c.kind = 'dm'
                 LIMIT 1",
                params![user_id, peer.id],
                |r| r.get(0),
            )
            .optional()?;

        let channel_id = if let Some(cid) = existing_channel_id {
            tx.execute(
                "UPDATE dm_participants SET hidden_at = NULL WHERE channel_id = ?1 AND user_id = ?2",
                params![cid, user_id],
            )?;
            cid
        } else {
            let cid = Uuid::new_v4().to_string();
            let created_at = now_ms();
            tx.execute(
                "INSERT INTO channels (id, squad_id, name, kind, position, created_at)
                 VALUES (?1, NULL, '', 'dm', 0, ?2)",
                params![cid, created_at],
            )?;
            tx.execute(
                "INSERT INTO dm_participants (channel_id, user_id) VALUES (?1, ?2)",
                params![cid, user_id],
            )?;
            tx.execute(
                "INSERT INTO dm_participants (channel_id, user_id) VALUES (?1, ?2)",
                params![cid, peer.id],
            )?;
            cid
        };

        let last: Option<(String, i64)> = tx
            .query_row(
                "SELECT content, created_at FROM messages
                 WHERE channel_id = ?1
                 ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![channel_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let members = get_dm_members_with_conn(&tx, &channel_id)?;

        tx.commit()?;

        Ok(DmConversation {
            channel_id,
            peer: peer.into_public(false),
            last_message: last.as_ref().map(|(c, _)| c.clone()),
            last_message_at: last.map(|(_, ts)| ts),
            is_group: false,
            name: None,
            members,
        })
    }

    /// Hides a 1-on-1 DM from the requester's DM list (reopens automatically on new messages or reopening).
    /// Returns `Ok(true)` if closed as 1-on-1 DM, or `Ok(false)` if this channel is a group DM.
    pub fn close_dm(&self, channel_id: &str, user_id: &str) -> DbResult<bool> {
        let conn = self.conn.lock();
        let kind: Option<String> = conn
            .query_row(
                "SELECT c.kind
                 FROM channels c
                 JOIN dm_participants dp ON dp.channel_id = c.id AND dp.user_id = ?2
                 WHERE c.id = ?1",
                params![channel_id, user_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(kind) = kind else {
            return Err(DbError::NotFound("Direct message not found"));
        };
        if kind == "group_dm" {
            return Ok(false);
        }
        conn.execute(
            "UPDATE dm_participants SET hidden_at = ?1 WHERE channel_id = ?2 AND user_id = ?3",
            params![now_ms(), channel_id, user_id],
        )?;
        Ok(true)
    }

    pub fn create_group_dm(
        &self,
        creator_id: &str,
        name: Option<&str>,
        usernames: &[String],
    ) -> DbResult<(DmConversation, Vec<String>)> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;

        let mut member_ids: Vec<String> = vec![creator_id.to_string()];
        for raw in usernames {
            let uname = raw.trim().trim_start_matches('@');
            if uname.is_empty() {
                continue;
            }
            let u = find_user_by_handle(&tx, uname)?
                .ok_or_else(|| DbError::BadRequest(format!("No user found named @{uname}")))?;
            if u.id != creator_id && is_blocked_between(&tx, creator_id, &u.id)? {
                return Err(DbError::Forbidden("Unable to add this user to a group chat"));
            }
            if !member_ids.contains(&u.id) {
                member_ids.push(u.id);
            }
        }
        if member_ids.len() < 2 {
            return Err(DbError::BadRequest(
                "Add at least one friend to create a group chat".into(),
            ));
        }
        if member_ids.len() > 25 {
            return Err(DbError::BadRequest(
                "Group chats support up to 25 members".into(),
            ));
        }

        let channel_id = Uuid::new_v4().to_string();
        let created_at = now_ms();
        let clean_name = name.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("");
        tx.execute(
            "INSERT INTO channels (id, squad_id, name, kind, position, created_at)
             VALUES (?1, NULL, ?2, 'group_dm', 0, ?3)",
            params![channel_id, clean_name, created_at],
        )?;
        for uid in &member_ids {
            tx.execute(
                "INSERT OR IGNORE INTO dm_participants (channel_id, user_id) VALUES (?1, ?2)",
                params![channel_id, uid],
            )?;
        }

        let members = get_dm_members_with_conn(&tx, &channel_id)?;
        let peer = members
            .iter()
            .find(|u| u.id != creator_id)
            .or_else(|| members.first())
            .cloned()
            .ok_or(DbError::NotFound("Group members not found"))?;
        let display_name = if clean_name.is_empty() {
            default_group_name(&members, creator_id)
        } else {
            clean_name.to_string()
        };

        tx.commit()?;

        Ok((
            DmConversation {
                channel_id,
                peer,
                last_message: None,
                last_message_at: None,
                is_group: true,
                name: Some(display_name),
                members,
            },
            member_ids,
        ))
    }

    pub fn update_group_dm(
        &self,
        channel_id: &str,
        requester_id: &str,
        name: &str,
    ) -> DbResult<(DmConversation, Vec<String>)> {
        let conn = self.conn.lock();
        let ch = conn
            .query_row(
                "SELECT id, squad_id, name, kind, position, created_at FROM channels WHERE id = ?1",
                params![channel_id],
                row_to_channel,
            )
            .optional()?
            .ok_or(DbError::NotFound("Group chat not found"))?;
        if ch.kind != ChannelKind::GroupDm {
            return Err(DbError::BadRequest("Only group chats can be renamed".into()));
        }
        let allowed: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM dm_participants WHERE channel_id = ?1 AND user_id = ?2)",
            params![channel_id, requester_id],
            |r| r.get(0),
        )?;
        if !allowed {
            return Err(DbError::Forbidden("Not a member of this group chat"));
        }
        conn.execute(
            "UPDATE channels SET name = ?1 WHERE id = ?2",
            params![name, channel_id],
        )?;
        build_group_conversation_with_conn(&conn, channel_id, requester_id)
    }

    pub fn add_group_dm_member(
        &self,
        channel_id: &str,
        requester_id: &str,
        target_username: &str,
    ) -> DbResult<(DmConversation, Vec<String>)> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let ch = tx
            .query_row(
                "SELECT id, squad_id, name, kind, position, created_at FROM channels WHERE id = ?1",
                params![channel_id],
                row_to_channel,
            )
            .optional()?
            .ok_or(DbError::NotFound("Group chat not found"))?;
        if ch.kind != ChannelKind::GroupDm {
            return Err(DbError::BadRequest(
                "Cannot add members to a 1-on-1 DM".into(),
            ));
        }
        let allowed: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM dm_participants WHERE channel_id = ?1 AND user_id = ?2)",
            params![channel_id, requester_id],
            |r| r.get(0),
        )?;
        if !allowed {
            return Err(DbError::Forbidden("Not a member of this group chat"));
        }
        let target = find_user_by_handle(&tx, target_username)?
            .ok_or(DbError::NotFound("No user found with that username"))?;
        if is_blocked_between(&tx, requester_id, &target.id)? {
            return Err(DbError::Forbidden("Unable to add this user to the group"));
        }
        tx.execute(
            "INSERT OR IGNORE INTO dm_participants (channel_id, user_id) VALUES (?1, ?2)",
            params![channel_id, target.id],
        )?;
        let res = build_group_conversation_with_conn(&tx, channel_id, requester_id)?;
        tx.commit()?;
        Ok(res)
    }

    pub fn leave_group_dm(
        &self,
        channel_id: &str,
        user_id: &str,
    ) -> DbResult<Option<(DmConversation, Vec<String>)>> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let ch = tx
            .query_row(
                "SELECT id, squad_id, name, kind, position, created_at FROM channels WHERE id = ?1",
                params![channel_id],
                row_to_channel,
            )
            .optional()?
            .ok_or(DbError::NotFound("Group chat not found"))?;
        if ch.kind != ChannelKind::GroupDm {
            return Err(DbError::BadRequest("Cannot leave a 1-on-1 DM".into()));
        }
        let deleted = tx.execute(
            "DELETE FROM dm_participants WHERE channel_id = ?1 AND user_id = ?2",
            params![channel_id, user_id],
        )?;
        if deleted == 0 {
            return Err(DbError::Forbidden("Not a member of this group chat"));
        }
        let remaining: i64 = tx.query_row(
            "SELECT COUNT(*) FROM dm_participants WHERE channel_id = ?1",
            params![channel_id],
            |r| r.get(0),
        )?;
        let res = if remaining == 0 {
            tx.execute("DELETE FROM channels WHERE id = ?1", params![channel_id])?;
            None
        } else {
            let first_uid: String = tx.query_row(
                "SELECT user_id FROM dm_participants WHERE channel_id = ?1 LIMIT 1",
                params![channel_id],
                |r| r.get(0),
            )?;
            Some(build_group_conversation_with_conn(
                &tx, channel_id, &first_uid,
            )?)
        };
        tx.commit()?;
        Ok(res)
    }

    // ---- Users Search, Friends & Direct Username Squad Invites ----

    pub fn search_users(&self, exclude_user_id: &str, query: &str) -> DbResult<Vec<UserPublic>> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let escaped = q
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = format!("%{escaped}%");
        let prefix = format!("{escaped}%");
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, username, display_name, password_hash, avatar_color, created_at,
                    avatar_ext, avatar_updated_at
             FROM users
             WHERE id != ?1
               AND (username LIKE ?2 ESCAPE '\\' COLLATE NOCASE
                    OR display_name LIKE ?2 ESCAPE '\\' COLLATE NOCASE)
             ORDER BY
               CASE WHEN username = ?3 COLLATE NOCASE THEN 0
                    WHEN username LIKE ?4 ESCAPE '\\' COLLATE NOCASE THEN 1
                    ELSE 2 END,
               username ASC
             LIMIT 15",
        )?;
        let rows = stmt
            .query_map(params![exclude_user_id, pattern, q, prefix], row_to_user)?
            .collect::<std::result::Result<Vec<UserRow>, _>>()?;
        Ok(rows.into_iter().map(|u| u.into_public(false)).collect())
    }

    pub fn list_friends(&self, user_id: &str) -> DbResult<Vec<FriendEntry>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT u.id, u.username, u.display_name, u.password_hash, u.avatar_color, u.created_at,
                    u.avatar_ext, u.avatar_updated_at,
                    f.status, f.requested_by, f.created_at
             FROM friendships f
             JOIN users u ON u.id = CASE WHEN f.user_a = ?1 THEN f.user_b ELSE f.user_a END
             WHERE f.user_a = ?1 OR f.user_b = ?1
             ORDER BY
               CASE WHEN f.status = 'pending' AND f.requested_by != ?1 THEN 0
                    WHEN f.status = 'accepted' THEN 1
                    ELSE 2 END,
               u.display_name COLLATE NOCASE ASC",
        )?;
        let rows = stmt
            .query_map(params![user_id], |r| {
                let user = row_to_user(r)?.into_public(false);
                let status_str: String = r.get(8)?;
                let requested_by: String = r.get(9)?;
                let since: i64 = r.get(10)?;
                let status = if status_str == "accepted" {
                    FriendStatus::Accepted
                } else if requested_by == user_id {
                    FriendStatus::PendingOutgoing
                } else {
                    FriendStatus::PendingIncoming
                };
                Ok(FriendEntry {
                    user,
                    status,
                    since,
                })
            })?
            .collect::<std::result::Result<Vec<FriendEntry>, _>>()?;
        Ok(rows)
    }

    /// Sends a friend request by username. If the target already sent a pending request,
    /// accepts it automatically! Returns `(entry_for_requester, entry_for_target, target_user_id)`.
    pub fn send_friend_request(
        &self,
        requester_id: &str,
        target_username: &str,
    ) -> DbResult<(FriendEntry, FriendEntry, String)> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;

        let requester = tx
            .query_row(
                "SELECT id, username, display_name, password_hash, avatar_color, created_at,
                        avatar_ext, avatar_updated_at
                 FROM users WHERE id = ?1",
                params![requester_id],
                row_to_user,
            )
            .optional()?
            .ok_or(DbError::NotFound("User not found"))?;

        let target = find_user_by_handle(&tx, target_username)?
            .ok_or(DbError::NotFound("No user found with that username"))?;

        if target.id == requester.id {
            return Err(DbError::BadRequest("You cannot add yourself as a friend".into()));
        }
        if is_blocked_between(&tx, &requester.id, &target.id)? {
            return Err(DbError::Forbidden("Unable to send friend request"));
        }

        let (a, b) = canonical_pair(&requester.id, &target.id);
        let existing: Option<(String, String, i64)> = tx
            .query_row(
                "SELECT status, requested_by, created_at FROM friendships
                 WHERE user_a = ?1 AND user_b = ?2",
                params![a, b],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;

        let now = now_ms();
        let (req_status, tgt_status, since) = match existing {
            Some((st, _, ts)) if st == "accepted" => {
                (FriendStatus::Accepted, FriendStatus::Accepted, ts)
            }
            Some((_, req_by, ts)) if req_by == requester.id => {
                (FriendStatus::PendingOutgoing, FriendStatus::PendingIncoming, ts)
            }
            Some((_, _, _)) => {
                // Mutual request: auto-accept!
                tx.execute(
                    "UPDATE friendships SET status = 'accepted', created_at = ?3
                     WHERE user_a = ?1 AND user_b = ?2",
                    params![a, b, now],
                )?;
                (FriendStatus::Accepted, FriendStatus::Accepted, now)
            }
            None => {
                tx.execute(
                    "INSERT INTO friendships (user_a, user_b, status, requested_by, created_at)
                     VALUES (?1, ?2, 'pending', ?3, ?4)",
                    params![a, b, requester.id, now],
                )?;
                (FriendStatus::PendingOutgoing, FriendStatus::PendingIncoming, now)
            }
        };

        tx.commit()?;

        let target_id = target.id.clone();
        let for_requester = FriendEntry {
            user: target.into_public(false),
            status: req_status,
            since,
        };
        let for_target = FriendEntry {
            user: requester.into_public(false),
            status: tgt_status,
            since,
        };
        Ok((for_requester, for_target, target_id))
    }

    pub fn accept_friend_request(
        &self,
        accepter_id: &str,
        peer_user_id: &str,
    ) -> DbResult<(FriendEntry, FriendEntry)> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;

        let (a, b) = canonical_pair(accepter_id, peer_user_id);
        let row: Option<(String, String)> = tx
            .query_row(
                "SELECT status, requested_by FROM friendships WHERE user_a = ?1 AND user_b = ?2",
                params![a, b],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((status, requested_by)) = row else {
            return Err(DbError::NotFound("Friend request not found"));
        };
        if status == "pending" && requested_by == accepter_id {
            return Err(DbError::BadRequest(
                "Waiting for the other user to accept your request".into(),
            ));
        }

        let now = now_ms();
        tx.execute(
            "UPDATE friendships SET status = 'accepted', created_at = ?3
             WHERE user_a = ?1 AND user_b = ?2",
            params![a, b, now],
        )?;

        let accepter = tx
            .query_row(
                "SELECT id, username, display_name, password_hash, avatar_color, created_at,
                        avatar_ext, avatar_updated_at
                 FROM users WHERE id = ?1",
                params![accepter_id],
                row_to_user,
            )
            .optional()?
            .ok_or(DbError::NotFound("User not found"))?;
        let peer = tx
            .query_row(
                "SELECT id, username, display_name, password_hash, avatar_color, created_at,
                        avatar_ext, avatar_updated_at
                 FROM users WHERE id = ?1",
                params![peer_user_id],
                row_to_user,
            )
            .optional()?
            .ok_or(DbError::NotFound("User not found"))?;

        tx.commit()?;

        let for_accepter = FriendEntry {
            user: peer.into_public(false),
            status: FriendStatus::Accepted,
            since: now,
        };
        let for_peer = FriendEntry {
            user: accepter.into_public(false),
            status: FriendStatus::Accepted,
            since: now,
        };
        Ok((for_accepter, for_peer))
    }

    pub fn remove_friend(&self, user_id: &str, peer_user_id: &str) -> DbResult<bool> {
        let conn = self.conn.lock();
        let (a, b) = canonical_pair(user_id, peer_user_id);
        let deleted = conn.execute(
            "DELETE FROM friendships WHERE user_a = ?1 AND user_b = ?2",
            params![a, b],
        )?;
        Ok(deleted > 0)
    }

    /// Directly adds a user by username to a squad (any current squad member can invite friends).
    pub fn add_squad_member_by_username(
        &self,
        squad_id: &str,
        inviter_id: &str,
        target_username: &str,
    ) -> DbResult<(Squad, UserRow, bool)> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;

        let inviter_in: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM squad_members WHERE squad_id = ?1 AND user_id = ?2)",
            params![squad_id, inviter_id],
            |r| r.get(0),
        )?;
        if !inviter_in {
            return Err(DbError::Forbidden("Not a member of this squad"));
        }

        let target = find_user_by_handle(&tx, target_username)?
            .ok_or(DbError::NotFound("No user found with that username"))?;
        if is_blocked_between(&tx, inviter_id, &target.id)? {
            return Err(DbError::Forbidden("Unable to invite this user"));
        }

        let now = now_ms();
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO squad_members (squad_id, user_id, role, joined_at)
             VALUES (?1, ?2, 'member', ?3)",
            params![squad_id, target.id, now],
        )?;
        let squad = get_squad_with_conn(&tx, squad_id)?;
        tx.commit()?;
        Ok((squad, target, inserted > 0))
    }

    // ---- Blocking ----

    pub fn has_blocked(&self, blocker_id: &str, blocked_id: &str) -> DbResult<bool> {
        let conn = self.conn.lock();
        has_blocked_with_conn(&conn, blocker_id, blocked_id)
    }

    pub fn list_blocked_users(&self, user_id: &str) -> DbResult<Vec<UserPublic>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT u.id, u.username, u.display_name, u.password_hash, u.avatar_color, u.created_at,
                    u.avatar_ext, u.avatar_updated_at
             FROM blocked_users b
             JOIN users u ON u.id = b.blocked_id
             WHERE b.blocker_id = ?1
             ORDER BY b.created_at DESC",
        )?;
        let rows = stmt
            .query_map(params![user_id], row_to_user)?
            .collect::<std::result::Result<Vec<UserRow>, _>>()?;
        Ok(rows.into_iter().map(|u| u.into_public(false)).collect())
    }

    /// Blocks a user and removes any existing friendship/request between them.
    /// Returns `(blocked_user_public, removed_friendship)`.
    pub fn block_user(&self, blocker_id: &str, target_user_id: &str) -> DbResult<(UserPublic, bool)> {
        if blocker_id == target_user_id {
            return Err(DbError::BadRequest("You cannot block yourself".into()));
        }
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;

        let target = tx
            .query_row(
                "SELECT id, username, display_name, password_hash, avatar_color, created_at,
                        avatar_ext, avatar_updated_at
                 FROM users WHERE id = ?1",
                params![target_user_id],
                row_to_user,
            )
            .optional()?
            .ok_or(DbError::NotFound("User not found"))?;

        tx.execute(
            "INSERT OR IGNORE INTO blocked_users (blocker_id, blocked_id, created_at)
             VALUES (?1, ?2, ?3)",
            params![blocker_id, target_user_id, now_ms()],
        )?;

        let (a, b) = canonical_pair(blocker_id, target_user_id);
        let removed = tx.execute(
            "DELETE FROM friendships WHERE user_a = ?1 AND user_b = ?2",
            params![a, b],
        )?;

        tx.commit()?;
        Ok((target.into_public(false), removed > 0))
    }

    pub fn unblock_user(&self, blocker_id: &str, target_user_id: &str) -> DbResult<bool> {
        let conn = self.conn.lock();
        let deleted = conn.execute(
            "DELETE FROM blocked_users WHERE blocker_id = ?1 AND blocked_id = ?2",
            params![blocker_id, target_user_id],
        )?;
        Ok(deleted > 0)
    }
}

fn has_blocked_with_conn(conn: &Connection, blocker_id: &str, blocked_id: &str) -> DbResult<bool> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM blocked_users WHERE blocker_id = ?1 AND blocked_id = ?2)",
        params![blocker_id, blocked_id],
        |r| r.get(0),
    )?;
    Ok(exists)
}

fn is_blocked_between(conn: &Connection, a: &str, b: &str) -> DbResult<bool> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM blocked_users
            WHERE (blocker_id = ?1 AND blocked_id = ?2)
               OR (blocker_id = ?2 AND blocked_id = ?1)
        )",
        params![a, b],
        |r| r.get(0),
    )?;
    Ok(exists)
}

fn canonical_pair<'a>(a: &'a str, b: &'a str) -> (&'a str, &'a str) {
    if a <= b { (a, b) } else { (b, a) }
}

/// Finds a user by exact case-insensitive `@username`, falling back to a unique case-insensitive `display_name`.
fn find_user_by_handle(conn: &Connection, raw: &str) -> DbResult<Option<UserRow>> {
    let q = raw.trim().trim_start_matches('@').trim();
    if q.is_empty() {
        return Ok(None);
    }
    if let Some(u) = conn
        .query_row(
            "SELECT id, username, display_name, password_hash, avatar_color, created_at,
                    avatar_ext, avatar_updated_at
             FROM users WHERE username = ?1 COLLATE NOCASE",
            params![q],
            row_to_user,
        )
        .optional()?
    {
        return Ok(Some(u));
    }
    let mut stmt = conn.prepare(
        "SELECT id, username, display_name, password_hash, avatar_color, created_at,
                avatar_ext, avatar_updated_at
         FROM users WHERE display_name = ?1 COLLATE NOCASE LIMIT 2",
    )?;
    let mut matches = stmt
        .query_map(params![q], row_to_user)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if matches.len() == 1 {
        Ok(matches.pop())
    } else {
        Ok(None)
    }
}

// ---- Internal SQL helpers ----

fn row_to_user(r: &rusqlite::Row<'_>) -> rusqlite::Result<UserRow> {
    Ok(UserRow {
        id: r.get(0)?,
        username: r.get(1)?,
        display_name: r.get(2)?,
        password_hash: r.get(3)?,
        avatar_color: r.get(4)?,
        created_at: r.get(5)?,
        avatar_ext: r.get(6)?,
        avatar_updated_at: r.get(7)?,
    })
}

fn row_to_squad(r: &rusqlite::Row<'_>) -> rusqlite::Result<Squad> {
    Ok(Squad {
        id: r.get(0)?,
        name: r.get(1)?,
        invite_code: r.get(2)?,
        icon_color: r.get(3)?,
        owner_id: r.get(4)?,
        created_at: r.get(5)?,
        member_count: r.get(6)?,
        clip_count: r.get(7)?,
    })
}

fn row_to_channel(r: &rusqlite::Row<'_>) -> rusqlite::Result<Channel> {
    let kind_str: String = r.get(3)?;
    Ok(Channel {
        id: r.get(0)?,
        squad_id: r.get(1)?,
        name: r.get(2)?,
        kind: str_to_channel_kind(&kind_str),
        position: r.get(4)?,
        created_at: r.get(5)?,
    })
}

fn row_to_album(r: &rusqlite::Row<'_>) -> rusqlite::Result<Album> {
    Ok(Album {
        id: r.get(0)?,
        squad_id: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        created_by: r.get(4)?,
        created_at: r.get(5)?,
        clip_count: r.get(6)?,
        cover_clip_id: r.get(7)?,
    })
}

fn next_unique_invite_code(conn: &Connection) -> DbResult<String> {
    for _ in 0..16 {
        let candidate = generate_invite_code();
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM squads WHERE invite_code = ?1 COLLATE NOCASE)",
            params![candidate],
            |r| r.get(0),
        )?;
        if !exists {
            return Ok(candidate);
        }
    }
    Err(DbError::Internal(anyhow::anyhow!(
        "failed to generate unique invite code"
    )))
}

fn get_squad_with_conn(conn: &Connection, squad_id: &str) -> DbResult<Squad> {
    conn.query_row(
        "SELECT s.id, s.name, s.invite_code, s.icon_color, s.owner_id, s.created_at,
                (SELECT COUNT(*) FROM squad_members sm WHERE sm.squad_id = s.id) AS member_count,
                (SELECT COUNT(*) FROM clips c WHERE c.squad_id = s.id) AS clip_count
         FROM squads s
         WHERE s.id = ?1",
        params![squad_id],
        row_to_squad,
    )
    .optional()?
    .ok_or(DbError::NotFound("Squad not found"))
}

fn get_album_with_conn(conn: &Connection, album_id: &str) -> DbResult<Album> {
    conn.query_row(
        "SELECT a.id, a.squad_id, a.name, a.description, a.created_by, a.created_at,
                (SELECT COUNT(*) FROM album_clips ac WHERE ac.album_id = a.id) AS clip_count,
                (SELECT c.id FROM album_clips ac
                 JOIN clips c ON c.id = ac.clip_id
                 WHERE ac.album_id = a.id
                 ORDER BY c.has_thumb DESC, ac.added_at DESC
                 LIMIT 1) AS cover_clip_id
         FROM albums a
         WHERE a.id = ?1",
        params![album_id],
        row_to_album,
    )
    .optional()?
    .ok_or(DbError::NotFound("Album not found"))
}

fn get_clip_reactions(
    conn: &Connection,
    clip_id: &str,
    viewer_id: Option<&str>,
) -> DbResult<Vec<ReactionSummary>> {
    let mut stmt = conn.prepare(
        "SELECT emoji, user_id FROM clip_reactions
         WHERE clip_id = ?1
         ORDER BY created_at ASC",
    )?;
    let mut order: Vec<String> = Vec::new();
    let mut counts: HashMap<String, (i64, bool)> = HashMap::new();

    let rows = stmt.query_map(params![clip_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (emoji, uid) = row?;
        let entry = counts.entry(emoji.clone()).or_insert_with(|| {
            order.push(emoji);
            (0, false)
        });
        entry.0 += 1;
        if viewer_id.is_some_and(|v| v == uid) {
            entry.1 = true;
        }
    }

    Ok(order
        .into_iter()
        .map(|emoji| {
            let (count, reacted_by_me) = counts.remove(&emoji).unwrap_or((0, false));
            ReactionSummary {
                emoji,
                count,
                reacted_by_me,
            }
        })
        .collect())
}

fn get_clip_with_conn(
    conn: &Connection,
    clip_id: &str,
    viewer_id: Option<&str>,
) -> DbResult<SquadClip> {
    let base = conn
        .query_row(
            "SELECT c.id, c.squad_id, c.uploader_id, u.display_name, u.avatar_color,
                    u.avatar_ext, u.avatar_updated_at,
                    c.title, c.description, c.game, c.duration, c.width, c.height,
                    c.size_bytes, c.has_thumb, c.created_at,
                    (SELECT COUNT(*) FROM clip_comments cc WHERE cc.clip_id = c.id)
             FROM clips c
             JOIN users u ON u.id = c.uploader_id
             WHERE c.id = ?1",
            params![clip_id],
            |r| {
                let id: String = r.get(0)?;
                let uploader_id: String = r.get(2)?;
                let avatar_ext: Option<String> = r.get(5)?;
                let avatar_updated_at: Option<i64> = r.get(6)?;
                let uploader_avatar_url =
                    make_avatar_url(&uploader_id, avatar_ext.as_deref(), avatar_updated_at);
                let has_thumb = r.get::<_, i64>(14)? != 0;
                Ok(SquadClip {
                    stream_url: format!("/api/clips/{id}/stream"),
                    thumb_url: if has_thumb {
                        Some(format!("/api/clips/{id}/thumb"))
                    } else {
                        None
                    },
                    id,
                    squad_id: r.get(1)?,
                    uploader_id,
                    uploader_name: r.get(3)?,
                    uploader_color: r.get(4)?,
                    uploader_avatar_url,
                    title: r.get(7)?,
                    description: r.get(8)?,
                    game: r.get(9)?,
                    duration: r.get(10)?,
                    width: r.get(11)?,
                    height: r.get(12)?,
                    size_bytes: r.get(13)?,
                    has_thumb,
                    album_ids: Vec::new(),
                    reactions: Vec::new(),
                    comment_count: r.get(16)?,
                    created_at: r.get(15)?,
                })
            },
        )
        .optional()?
        .ok_or(DbError::NotFound("Clip not found"))?;

    let album_ids: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT album_id FROM album_clips WHERE clip_id = ?1 ORDER BY added_at ASC",
        )?;
        stmt.query_map(params![clip_id], |r| r.get(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?
    };

    let reactions = get_clip_reactions(conn, clip_id, viewer_id)?;

    Ok(SquadClip {
        album_ids,
        reactions,
        ..base
    })
}

fn get_dm_members_with_conn(conn: &Connection, channel_id: &str) -> DbResult<Vec<UserPublic>> {
    let mut stmt = conn.prepare(
        "SELECT u.id, u.username, u.display_name, u.password_hash, u.avatar_color, u.created_at,
                u.avatar_ext, u.avatar_updated_at
         FROM dm_participants dp
         JOIN users u ON u.id = dp.user_id
         WHERE dp.channel_id = ?1
         ORDER BY u.display_name COLLATE NOCASE ASC",
    )?;
    let rows = stmt
        .query_map(params![channel_id], row_to_user)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows.into_iter().map(|u| u.into_public(false)).collect())
}

fn default_group_name(members: &[UserPublic], viewer_id: &str) -> String {
    let others: Vec<&str> = members
        .iter()
        .filter(|u| u.id != viewer_id)
        .map(|u| u.display_name.as_str())
        .collect();
    if others.is_empty() {
        "Group Chat".into()
    } else if others.len() <= 3 {
        others.join(", ")
    } else {
        format!("{}, {} +{}", others[0], others[1], others.len() - 2)
    }
}

fn build_group_conversation_with_conn(
    conn: &Connection,
    channel_id: &str,
    viewer_id: &str,
) -> DbResult<(DmConversation, Vec<String>)> {
    let name: String = conn
        .query_row(
            "SELECT name FROM channels WHERE id = ?1",
            params![channel_id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(DbError::NotFound("Group chat not found"))?;
    let last: Option<(String, i64)> = conn
        .query_row(
            "SELECT content, created_at FROM messages
             WHERE channel_id = ?1
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![channel_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let members = get_dm_members_with_conn(conn, channel_id)?;
    let member_ids: Vec<String> = members.iter().map(|u| u.id.clone()).collect();
    let peer = members
        .iter()
        .find(|u| u.id != viewer_id)
        .or_else(|| members.first())
        .cloned()
        .ok_or(DbError::NotFound("Group members not found"))?;
    let display_name = {
        let t = name.trim();
        if t.is_empty() {
            default_group_name(&members, viewer_id)
        } else {
            t.to_string()
        }
    };
    Ok((
        DmConversation {
            channel_id: channel_id.to_string(),
            peer,
            last_message: last.as_ref().map(|(c, _)| c.clone()),
            last_message_at: last.map(|(_, ts)| ts),
            is_group: true,
            name: Some(display_name),
            members,
        },
        member_ids,
    ))
}

fn get_message_reactions(
    conn: &Connection,
    message_id: &str,
    viewer_id: Option<&str>,
) -> DbResult<Vec<ReactionSummary>> {
    let mut stmt = conn.prepare(
        "SELECT emoji, user_id FROM message_reactions
         WHERE message_id = ?1
         ORDER BY created_at ASC",
    )?;
    let mut order: Vec<String> = Vec::new();
    let mut counts: HashMap<String, (i64, bool)> = HashMap::new();
    let rows = stmt.query_map(params![message_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (emoji, uid) = row?;
        let entry = counts.entry(emoji.clone()).or_insert_with(|| {
            order.push(emoji);
            (0, false)
        });
        entry.0 += 1;
        if viewer_id.is_some_and(|v| v == uid) {
            entry.1 = true;
        }
    }
    Ok(order
        .into_iter()
        .map(|emoji| {
            let (count, reacted_by_me) = counts.remove(&emoji).unwrap_or((0, false));
            ReactionSummary {
                emoji,
                count,
                reacted_by_me,
            }
        })
        .collect())
}

fn get_message_with_conn(
    conn: &Connection,
    msg_id: &str,
    viewer_id: Option<&str>,
) -> DbResult<ChatMessage> {
    let (
        id,
        channel_id,
        author_id,
        author_name,
        author_color,
        author_avatar_url,
        content,
        clip_id,
        attachment_id,
        created_at,
        edited_at,
        reply_to_id,
        pinned,
    ): (
        String,
        String,
        String,
        String,
        String,
        Option<String>,
        String,
        Option<String>,
        Option<String>,
        i64,
        Option<i64>,
        Option<String>,
        bool,
    ) = conn
        .query_row(
            "SELECT m.id, m.channel_id, m.author_id, u.display_name, u.avatar_color,
                    u.avatar_ext, u.avatar_updated_at,
                    m.content, m.clip_id, m.attachment_id, m.created_at, m.edited_at,
                    m.reply_to_id, m.pinned_at
             FROM messages m
             JOIN users u ON u.id = m.author_id
             WHERE m.id = ?1",
            params![msg_id],
            |r| {
                let author_id: String = r.get(2)?;
                let avatar_ext: Option<String> = r.get(5)?;
                let avatar_updated_at: Option<i64> = r.get(6)?;
                let author_avatar_url =
                    make_avatar_url(&author_id, avatar_ext.as_deref(), avatar_updated_at);
                let pinned_at: Option<i64> = r.get(13)?;
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    author_id,
                    r.get(3)?,
                    r.get(4)?,
                    author_avatar_url,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                    r.get(12)?,
                    pinned_at.is_some(),
                ))
            },
        )
        .optional()?
        .ok_or(DbError::NotFound("Message not found"))?;

    let clip = match clip_id.as_deref() {
        Some(cid) => get_clip_with_conn(conn, cid, viewer_id).ok(),
        None => None,
    };

    let attachment = match attachment_id.as_deref() {
        Some(aid) => conn
            .query_row(
                "SELECT id, uploader_id, filename, content_type, size_bytes, created_at
                 FROM attachments WHERE id = ?1",
                params![aid],
                |r| {
                    Ok(AttachmentRow {
                        id: r.get(0)?,
                        uploader_id: r.get(1)?,
                        filename: r.get(2)?,
                        content_type: r.get(3)?,
                        size_bytes: r.get(4)?,
                        created_at: r.get(5)?,
                    })
                },
            )
            .optional()?
            .map(AttachmentRow::into_public),
        None => None,
    };

    let (reply_to_author, reply_to_preview) = match reply_to_id.as_deref() {
        Some(rid) => conn
            .query_row(
                "SELECT u.display_name, m.content, m.clip_id, m.attachment_id
                 FROM messages m
                 JOIN users u ON u.id = m.author_id
                 WHERE m.id = ?1",
                params![rid],
                |r| {
                    let author: String = r.get(0)?;
                    let body: String = r.get(1)?;
                    let cid: Option<String> = r.get(2)?;
                    let aid: Option<String> = r.get(3)?;
                    let preview = if !body.trim().is_empty() {
                        body.chars().take(120).collect::<String>()
                    } else if cid.is_some() {
                        "Shared a clip".into()
                    } else if aid.is_some() {
                        "Shared an attachment".into()
                    } else {
                        String::new()
                    };
                    Ok((Some(author), Some(preview)))
                },
            )
            .optional()?
            .unwrap_or((None, None)),
        None => (None, None),
    };

    let reactions = get_message_reactions(conn, &id, viewer_id)?;

    Ok(ChatMessage {
        id,
        channel_id,
        author_id,
        author_name,
        author_color,
        author_avatar_url,
        content,
        clip_id,
        clip,
        attachment,
        created_at,
        edited_at,
        reply_to_id,
        reply_to_author,
        reply_to_preview,
        reactions,
        pinned,
    })
}
