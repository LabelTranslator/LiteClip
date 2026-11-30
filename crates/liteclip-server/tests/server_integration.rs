use std::net::SocketAddr;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use liteclip_protocol::{
    AddFriendRequest, Album, AuthResponse, Channel, ChannelKind, ChatMessage, ClientEvent,
    ClipComment, CreateAlbumRequest, CreateChannelRequest, CreateCommentRequest, CreateDmRequest,
    CreateSquadRequest, DmConversation, FriendEntry, FriendStatus, HealthResponse,
    JoinSquadRequest, LoginRequest, MessageAttachment, PROTOCOL_VERSION, ReactionSummary,
    RegisterRequest, SendMessageRequest, ServerEvent, Squad, SquadClip, SquadDetail,
    ToggleReactionRequest, UpdateAlbumRequest, UpdateProfileRequest, UserPublic, VoicePacket,
    VoicePacketKind,
};
use liteclip_server::{RunningServer, ServerConfig, start_server};
use reqwest::header::{AUTHORIZATION, RANGE};
use reqwest::multipart::{Form, Part};
use reqwest::{Client, StatusCode};
use tempfile::TempDir;
use tokio::net::UdpSocket;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type TestWs = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

struct TestHarness {
    _tmp: TempDir,
    server: RunningServer,
    client: Client,
    base_url: String,
    ws_url: String,
}

impl TestHarness {
    async fn start() -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let cfg = ServerConfig {
            http_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            udp_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            data_dir: tmp.path().to_path_buf(),
        };
        let server = start_server(cfg).await.expect("start_server");
        let base_url = format!("http://{}", server.http_addr);
        let ws_url = format!("ws://{}/ws", server.http_addr);
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .expect("reqwest client");
        Self {
            _tmp: tmp,
            server,
            client,
            base_url,
            ws_url,
        }
    }

    async fn register(&self, username: &str, password: &str, display_name: Option<&str>) -> AuthResponse {
        let resp = self
            .client
            .post(format!("{}/api/auth/register", self.base_url))
            .json(&RegisterRequest {
                username: username.into(),
                display_name: display_name.map(Into::into),
                password: password.into(),
                avatar_color: Some("#6366f1".into()),
            })
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "register failed for {username}");
        resp.json::<AuthResponse>().await.unwrap()
    }

    fn bearer(token: &str) -> String {
        format!("Bearer {token}")
    }
}

async fn recv_ws_event(ws: &mut TestWs) -> ServerEvent {
    let deadline = Duration::from_secs(5);
    tokio::time::timeout(deadline, async {
        loop {
            match ws.next().await.expect("ws stream ended").expect("ws err") {
                WsMessage::Text(txt) => {
                    return serde_json::from_str::<ServerEvent>(&txt)
                        .expect("valid ServerEvent json");
                }
                WsMessage::Ping(_) | WsMessage::Pong(_) => continue,
                other => panic!("unexpected ws frame while expecting text event: {other:?}"),
            }
        }
    })
    .await
    .expect("timed out waiting for ServerEvent")
}

async fn recv_ws_matching<F, T>(ws: &mut TestWs, mut pred: F) -> T
where
    F: FnMut(ServerEvent) -> Option<T>,
{
    let deadline = Duration::from_secs(5);
    tokio::time::timeout(deadline, async {
        loop {
            let ev = recv_ws_event(ws).await;
            if let Some(val) = pred(ev) {
                return val;
            }
        }
    })
    .await
    .expect("timed out waiting for matching ServerEvent")
}

async fn recv_ws_binary_voice(ws: &mut TestWs) -> VoicePacket {
    let deadline = Duration::from_secs(5);
    tokio::time::timeout(deadline, async {
        loop {
            match ws.next().await.expect("ws stream ended").expect("ws err") {
                WsMessage::Binary(bytes) => {
                    return VoicePacket::decode(&bytes).expect("valid ws VoicePacket");
                }
                WsMessage::Text(_) | WsMessage::Ping(_) | WsMessage::Pong(_) => continue,
                other => panic!("unexpected ws frame while expecting binary: {other:?}"),
            }
        }
    })
    .await
    .expect("timed out waiting for ws binary voice packet")
}

async fn send_ws_event(ws: &mut TestWs, ev: &ClientEvent) {
    let txt = serde_json::to_string(ev).unwrap();
    ws.send(WsMessage::Text(txt.into())).await.unwrap();
}

async fn recv_udp_voice(sock: &UdpSocket) -> VoicePacket {
    let mut buf = [0u8; 2048];
    let (n, _) = tokio::time::timeout(Duration::from_secs(5), sock.recv_from(&mut buf))
        .await
        .expect("timed out waiting for udp packet")
        .expect("udp recv_from failed");
    VoicePacket::decode(&buf[..n]).expect("valid udp VoicePacket")
}

#[tokio::test]
async fn test_1_auth_register_login_profile_and_health() {
    let h = TestHarness::start().await;

    // Health check
    let health: HealthResponse = h
        .client
        .get(format!("{}/api/health", h.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health.status, "ok");
    assert_eq!(health.protocol_version, PROTOCOL_VERSION);
    assert_eq!(health.udp_voice_port, h.server.udp_addr.port());
    assert_eq!(health.total_clips, 0);

    // Invalid username / short password rejected
    let bad_user = h
        .client
        .post(format!("{}/api/auth/register", h.base_url))
        .json(&RegisterRequest {
            username: "bad user!".into(),
            display_name: None,
            password: "secret".into(),
            avatar_color: None,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(bad_user.status(), StatusCode::BAD_REQUEST);

    let short_pw = h
        .client
        .post(format!("{}/api/auth/register", h.base_url))
        .json(&RegisterRequest {
            username: "valid_user".into(),
            display_name: None,
            password: "123".into(),
            avatar_color: None,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(short_pw.status(), StatusCode::BAD_REQUEST);

    // Register alice & bob
    let alice = h.register("alice", "hunter2", Some("Alice A.")).await;
    let bob = h.register("bob", "password123", None).await;
    assert_eq!(alice.user.username, "alice");
    assert_eq!(alice.user.display_name, "Alice A.");
    assert_eq!(bob.user.display_name, "bob");
    assert_eq!(alice.token.len(), 64);

    // Duplicate username (case-insensitive) -> 409 Conflict
    let dup = h
        .client
        .post(format!("{}/api/auth/register", h.base_url))
        .json(&RegisterRequest {
            username: "ALICE".into(),
            display_name: None,
            password: "anotherpassword".into(),
            avatar_color: None,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(dup.status(), StatusCode::CONFLICT);

    // Login wrong password -> 401
    let bad_login = h
        .client
        .post(format!("{}/api/auth/login", h.base_url))
        .json(&LoginRequest {
            username: "alice".into(),
            password: "wrong".into(),
        })
        .send()
        .await
        .unwrap();
    assert_eq!(bad_login.status(), StatusCode::UNAUTHORIZED);

    // Login valid (case-insensitive) -> 200
    let login_resp: AuthResponse = h
        .client
        .post(format!("{}/api/auth/login", h.base_url))
        .json(&LoginRequest {
            username: "Alice".into(),
            password: "hunter2".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(login_resp.user.id, alice.user.id);
    assert_ne!(login_resp.token, alice.token);

    // Unauthenticated /me -> 401
    let unauth = h
        .client
        .get(format!("{}/api/auth/me", h.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Update profile
    let updated: UserPublic = h
        .client
        .patch(format!("{}/api/auth/me", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&UpdateProfileRequest {
            display_name: Some("Alice Prime".into()),
            avatar_color: Some("#ec4899".into()),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(updated.display_name, "Alice Prime");
    assert_eq!(updated.avatar_color, "#ec4899");

    let me: UserPublic = h
        .client
        .get(format!("{}/api/auth/me", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&login_resp.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(me.display_name, "Alice Prime");

    h.server.shutdown().await;
}

#[tokio::test]
async fn test_2_squads_invites_channels_and_albums() {
    let h = TestHarness::start().await;
    let alice = h.register("alice", "pass1234", Some("Alice")).await;
    let bob = h.register("bob", "pass1234", Some("Bob")).await;

    // Alice creates squad
    let created: SquadDetail = h
        .client
        .post(format!("{}/api/squads", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&CreateSquadRequest {
            name: "Clutch Squad".into(),
            icon_color: Some("#14b8a6".into()),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_eq!(created.squad.name, "Clutch Squad");
    assert_eq!(created.squad.invite_code.len(), 8);
    assert_eq!(created.members.len(), 1);
    assert_eq!(created.members[0].role, "owner");
    assert!(created
        .channels
        .iter()
        .any(|c| c.name == "general" && c.kind == ChannelKind::Text));
    assert!(created
        .channels
        .iter()
        .any(|c| c.name == "Lounge" && c.kind == ChannelKind::Voice));
    assert!(created.albums.iter().any(|a| a.name == "Highlights"));
    assert_eq!(created.voice_states.len(), 1);

    // Bob cannot view squad before joining
    let forbidden = h
        .client
        .get(format!("{}/api/squads/{}", h.base_url, created.squad.id))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .send()
        .await
        .unwrap();
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

    // Bob joins using lowercase hyphenated invite code
    let code = &created.squad.invite_code;
    let messy_code = format!("{}-{}", code[..4].to_lowercase(), code[4..].to_lowercase());
    let joined: SquadDetail = h
        .client
        .post(format!("{}/api/squads/join", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .json(&JoinSquadRequest {
            invite_code: messy_code,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(joined.squad.id, created.squad.id);
    assert_eq!(joined.squad.member_count, 2);
    assert_eq!(joined.members.len(), 2);

    // List Bob's squads
    let bob_squads: Vec<Squad> = h
        .client
        .get(format!("{}/api/squads", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(bob_squads.len(), 1);

    // Create custom text & voice channels, then delete one
    let custom_ch: Channel = h
        .client
        .post(format!(
            "{}/api/squads/{}/channels",
            h.base_url, created.squad.id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&CreateChannelRequest {
            name: "clips-feed".into(),
            kind: ChannelKind::Text,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(custom_ch.name, "clips-feed");

    let del_ch = h
        .client
        .delete(format!(
            "{}/api/squads/{}/channels/{}",
            h.base_url, created.squad.id, custom_ch.id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap();
    assert_eq!(del_ch.status(), StatusCode::NO_CONTENT);

    // Create, update, list, delete custom album
    let album: Album = h
        .client
        .post(format!(
            "{}/api/squads/{}/albums",
            h.base_url, created.squad.id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&CreateAlbumRequest {
            name: "Ace Clips".into(),
            description: "Only 5ks".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(album.name, "Ace Clips");

    let patched_album: Album = h
        .client
        .patch(format!("{}/api/albums/{}", h.base_url, album.id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&UpdateAlbumRequest {
            name: Some("Insane Aces".into()),
            description: Some("Updated desc".into()),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(patched_album.name, "Insane Aces");
    assert_eq!(patched_album.description, "Updated desc");

    let albums: Vec<Album> = h
        .client
        .get(format!(
            "{}/api/squads/{}/albums",
            h.base_url, created.squad.id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(albums.len(), 2);

    let del_album = h
        .client
        .delete(format!("{}/api/albums/{}", h.base_url, album.id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap();
    assert_eq!(del_album.status(), StatusCode::NO_CONTENT);

    // Regenerate invite code (Bob forbidden, Alice succeeds)
    let bob_regen = h
        .client
        .post(format!(
            "{}/api/squads/{}/invite",
            h.base_url, created.squad.id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .send()
        .await
        .unwrap();
    assert_eq!(bob_regen.status(), StatusCode::FORBIDDEN);

    let regen: Squad = h
        .client
        .post(format!(
            "{}/api/squads/{}/invite",
            h.base_url, created.squad.id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_ne!(regen.invite_code, created.squad.invite_code);

    // Bob leaves squad
    let leave = h
        .client
        .delete(format!(
            "{}/api/squads/{}/leave",
            h.base_url, created.squad.id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .send()
        .await
        .unwrap();
    assert_eq!(leave.status(), StatusCode::NO_CONTENT);

    let bob_after: Vec<Squad> = h
        .client
        .get(format!("{}/api/squads", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(bob_after.is_empty());

    h.server.shutdown().await;
}

#[tokio::test]
async fn test_3_clips_upload_range_streaming_reactions_comments_watch_and_delete() {
    let h = TestHarness::start().await;
    let alice = h.register("alice", "pass1234", Some("Alice")).await;
    let bob = h.register("bob", "pass1234", Some("Bob")).await;

    let squad: SquadDetail = h
        .client
        .post(format!("{}/api/squads", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&CreateSquadRequest {
            name: "Highlight Reel".into(),
            icon_color: None,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    h.client
        .post(format!("{}/api/squads/join", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .json(&JoinSquadRequest {
            invite_code: squad.squad.invite_code.clone(),
        })
        .send()
        .await
        .unwrap();

    let general_ch = squad
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Text)
        .unwrap();
    let highlights_album = &squad.albums[0];

    // Deterministic 1024-byte synthetic MP4 payload + fake JPEG thumb
    let video_bytes: Vec<u8> = (0..1024u32).map(|i| (i % 251) as u8).collect();
    let thumb_bytes = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'];

    let form = Form::new()
        .part(
            "video",
            Part::bytes(video_bytes.clone())
                .file_name("clutch.mp4")
                .mime_str("video/mp4")
                .unwrap(),
        )
        .part(
            "thumb",
            Part::bytes(thumb_bytes.clone())
                .file_name("thumb.jpg")
                .mime_str("image/jpeg")
                .unwrap(),
        )
        .text("title", "1v5 AWP Clutch")
        .text("description", "No scope on Mirage")
        .text("game", "Counter-Strike 2")
        .text("duration", "24.5")
        .text("width", "1920")
        .text("height", "1080")
        .text("album_id", highlights_album.id.clone())
        .text("post_channel_id", general_ch.id.clone());

    let clip: SquadClip = h
        .client
        .post(format!("{}/api/squads/{}/clips", h.base_url, squad.squad.id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .multipart(form)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_eq!(clip.title, "1v5 AWP Clutch");
    assert_eq!(clip.game.as_deref(), Some("Counter-Strike 2"));
    assert_eq!(clip.size_bytes, 1024);
    assert!(clip.has_thumb);
    assert_eq!(clip.album_ids, vec![highlights_album.id.clone()]);

    // Verify Squad feed, Album filter, Search query
    let all_clips: Vec<SquadClip> = h
        .client
        .get(format!("{}/api/squads/{}/clips", h.base_url, squad.squad.id))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(all_clips.len(), 1);

    let album_clips: Vec<SquadClip> = h
        .client
        .get(format!(
            "{}/api/squads/{}/clips?album_id={}&q=mirage",
            h.base_url, squad.squad.id, highlights_album.id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(album_clips.len(), 1);
    assert_eq!(album_clips[0].id, clip.id);

    // Verify auto-posted chat message contains clip embed
    let msgs: Vec<ChatMessage> = h
        .client
        .get(format!("{}/api/channels/{}/messages", h.base_url, general_ch.id))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].clip_id.as_deref(), Some(clip.id.as_str()));
    assert_eq!(
        msgs[0].clip.as_ref().map(|c| c.title.as_str()),
        Some("1v5 AWP Clutch")
    );

    // Full stream (200 OK)
    let full_resp = h
        .client
        .get(format!("{}{}", h.base_url, clip.stream_url))
        .send()
        .await
        .unwrap();
    assert_eq!(full_resp.status(), StatusCode::OK);
    assert_eq!(
        full_resp.headers().get("accept-ranges").unwrap(),
        "bytes"
    );
    assert_eq!(full_resp.headers().get("content-type").unwrap(), "video/mp4");
    let got_full = full_resp.bytes().await.unwrap();
    assert_eq!(got_full.as_ref(), video_bytes.as_slice());

    // Partial Range stream: bytes=0-99 -> 206 Partial Content
    let range_resp = h
        .client
        .get(format!("{}{}", h.base_url, clip.stream_url))
        .header(RANGE, "bytes=0-99")
        .send()
        .await
        .unwrap();
    assert_eq!(range_resp.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        range_resp.headers().get("content-range").unwrap(),
        "bytes 0-99/1024"
    );
    assert_eq!(range_resp.headers().get("content-length").unwrap(), "100");
    let got_range = range_resp.bytes().await.unwrap();
    assert_eq!(got_range.as_ref(), &video_bytes[0..100]);

    // Open-ended range (bytes=900-) and suffix range (bytes=-24)
    let open_range = h
        .client
        .get(format!("{}{}", h.base_url, clip.stream_url))
        .header(RANGE, "bytes=900-")
        .send()
        .await
        .unwrap();
    assert_eq!(open_range.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        open_range.headers().get("content-range").unwrap(),
        "bytes 900-1023/1024"
    );
    assert_eq!(open_range.bytes().await.unwrap().as_ref(), &video_bytes[900..]);

    let suffix_range = h
        .client
        .get(format!("{}{}", h.base_url, clip.stream_url))
        .header(RANGE, "bytes=-24")
        .send()
        .await
        .unwrap();
    assert_eq!(suffix_range.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        suffix_range.headers().get("content-range").unwrap(),
        "bytes 1000-1023/1024"
    );
    assert_eq!(suffix_range.bytes().await.unwrap().as_ref(), &video_bytes[1000..]);

    // Album add/remove clip endpoints
    let second_album: Album = h
        .client
        .post(format!(
            "{}/api/squads/{}/albums",
            h.base_url, squad.squad.id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&CreateAlbumRequest {
            name: "Best of Mirage".into(),
            description: "".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let added_album: Album = h
        .client
        .post(format!(
            "{}/api/albums/{}/clips/{}",
            h.base_url, second_album.id, clip.id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(added_album.clip_count, 1);
    assert_eq!(added_album.cover_clip_id.as_deref(), Some(clip.id.as_str()));

    let removed = h
        .client
        .delete(format!(
            "{}/api/albums/{}/clips/{}",
            h.base_url, second_album.id, clip.id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap();
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);

    // Out-of-bounds range -> 416
    let oob_resp = h
        .client
        .get(format!("{}{}", h.base_url, clip.stream_url))
        .header(RANGE, "bytes=5000-6000")
        .send()
        .await
        .unwrap();
    assert_eq!(oob_resp.status(), StatusCode::RANGE_NOT_SATISFIABLE);

    // Thumbnail fetch
    let thumb_resp = h
        .client
        .get(format!("{}{}", h.base_url, clip.thumb_url.as_ref().unwrap()))
        .send()
        .await
        .unwrap();
    assert_eq!(thumb_resp.status(), StatusCode::OK);
    assert_eq!(
        thumb_resp.headers().get("content-type").unwrap(),
        "image/jpeg"
    );
    assert_eq!(thumb_resp.bytes().await.unwrap().as_ref(), thumb_bytes.as_slice());

    // Reactions toggle
    let r1: Vec<ReactionSummary> = h
        .client
        .post(format!("{}/api/clips/{}/reactions", h.base_url, clip.id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&ToggleReactionRequest {
            emoji: "🔥".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r1.len(), 1);
    assert_eq!(r1[0].count, 1);
    assert!(r1[0].reacted_by_me);

    let r2: Vec<ReactionSummary> = h
        .client
        .post(format!("{}/api/clips/{}/reactions", h.base_url, clip.id))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .json(&ToggleReactionRequest {
            emoji: "🔥".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r2[0].count, 2);
    assert!(r2[0].reacted_by_me);

    // Alice toggles off
    let r3: Vec<ReactionSummary> = h
        .client
        .post(format!("{}/api/clips/{}/reactions", h.base_url, clip.id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&ToggleReactionRequest {
            emoji: "🔥".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r3[0].count, 1);
    assert!(!r3[0].reacted_by_me);

    // Comments
    let comment: ClipComment = h
        .client
        .post(format!("{}/api/clips/{}/comments", h.base_url, clip.id))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .json(&CreateCommentRequest {
            content: "Cleanest shot ever!".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(comment.content, "Cleanest shot ever!");
    assert_eq!(comment.username, "bob");

    let comments: Vec<ClipComment> = h
        .client
        .get(format!("{}/api/clips/{}/comments", h.base_url, clip.id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(comments.len(), 1);

    // Browser watch share page
    let watch_resp = h
        .client
        .get(format!("{}/watch/{}", h.base_url, clip.id))
        .send()
        .await
        .unwrap();
    assert_eq!(watch_resp.status(), StatusCode::OK);
    let html = watch_resp.text().await.unwrap();
    assert!(html.contains("<video"));
    assert!(html.contains("1v5 AWP Clutch"));
    assert!(html.contains(&clip.stream_url));

    // Bob (neither uploader nor squad owner) cannot delete Alice's clip
    let bob_del = h
        .client
        .delete(format!("{}/api/clips/{}", h.base_url, clip.id))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .send()
        .await
        .unwrap();
    assert_eq!(bob_del.status(), StatusCode::FORBIDDEN);

    // Alice deletes clip -> files removed from disk and clip returns 404
    let alice_del = h
        .client
        .delete(format!("{}/api/clips/{}", h.base_url, clip.id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap();
    assert_eq!(alice_del.status(), StatusCode::NO_CONTENT);

    assert!(!h._tmp.path().join("clips").join(format!("{}.mp4", clip.id)).exists());
    assert!(!h._tmp.path().join("thumbs").join(format!("{}.jpg", clip.id)).exists());

    let gone = h
        .client
        .get(format!("{}/api/clips/{}", h.base_url, clip.id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);

    h.server.shutdown().await;
}

#[tokio::test]
async fn test_4_dms_and_attachments() {
    let h = TestHarness::start().await;
    let alice = h.register("alice", "pass1234", Some("Alice")).await;
    let bob = h.register("bob", "pass1234", Some("Bob")).await;

    // Alice starts DM with Bob
    let dm1: DmConversation = h
        .client
        .post(format!("{}/api/dms", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&CreateDmRequest {
            username: "bob".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dm1.peer.username, "bob");

    // Bob requesting DM with Alice returns the exact same channel
    let dm2: DmConversation = h
        .client
        .post(format!("{}/api/dms", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .json(&CreateDmRequest {
            username: "alice".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dm1.channel_id, dm2.channel_id);

    // Upload attachment to DM channel
    let payload = b"hello attachment binary data 1234567890".to_vec();
    let form = Form::new().part(
        "file",
        Part::bytes(payload.clone())
            .file_name("notes.txt")
            .mime_str("text/plain")
            .unwrap(),
    );
    let att: MessageAttachment = h
        .client
        .post(format!(
            "{}/api/channels/{}/attachments",
            h.base_url, dm1.channel_id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .multipart(form)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(att.filename, "notes.txt");
    assert_eq!(att.content_type, "text/plain");
    assert_eq!(att.size_bytes, payload.len() as i64);

    // Send DM message referencing the attachment
    let msg: ChatMessage = h
        .client
        .post(format!(
            "{}/api/channels/{}/messages",
            h.base_url, dm1.channel_id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&SendMessageRequest {
            content: "Check out this file".into(),
            clip_id: None,
            attachment_id: Some(att.id.clone()),
            reply_to_id: None,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(msg.attachment.as_ref().map(|a| a.id.as_str()), Some(att.id.as_str()));

    // Download attachment via Bearer header AND via ?token= query param
    let dl1 = h
        .client
        .get(format!("{}{}", h.base_url, att.url))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .send()
        .await
        .unwrap();
    assert_eq!(dl1.status(), StatusCode::OK);
    assert_eq!(dl1.headers().get("content-type").unwrap(), "text/plain");
    assert_eq!(dl1.bytes().await.unwrap().as_ref(), payload.as_slice());

    let dl2 = h
        .client
        .get(format!("{}{}?token={}", h.base_url, att.url, bob.token))
        .send()
        .await
        .unwrap();
    assert_eq!(dl2.status(), StatusCode::OK);
    assert_eq!(dl2.bytes().await.unwrap().as_ref(), payload.as_slice());

    // Bob lists DMs and sees last_message populated
    let bob_dms: Vec<DmConversation> = h
        .client
        .get(format!("{}/api/dms", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(bob_dms.len(), 1);
    assert_eq!(bob_dms[0].last_message.as_deref(), Some("Check out this file"));

    // Send a second DM after 5ms and verify ?before=<unix_ms>&limit=1 pagination
    tokio::time::sleep(Duration::from_millis(5)).await;
    let msg2: ChatMessage = h
        .client
        .post(format!(
            "{}/api/channels/{}/messages",
            h.base_url, dm1.channel_id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .json(&SendMessageRequest {
            content: "Got it, thanks!".into(),
            clip_id: None,
            attachment_id: None,
            reply_to_id: None,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(msg2.created_at > msg.created_at);

    let all_msgs: Vec<ChatMessage> = h
        .client
        .get(format!(
            "{}/api/channels/{}/messages",
            h.base_url, dm1.channel_id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(all_msgs.len(), 2);
    assert_eq!(all_msgs[0].id, msg.id);
    assert_eq!(all_msgs[1].id, msg2.id);

    let page_before: Vec<ChatMessage> = h
        .client
        .get(format!(
            "{}/api/channels/{}/messages?before={}&limit=10",
            h.base_url, dm1.channel_id, msg2.created_at
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(page_before.len(), 1);
    assert_eq!(page_before[0].id, msg.id);

    h.server.shutdown().await;
}

#[tokio::test]
async fn test_5_realtime_ws_chat_presence_and_voice_udp_ws_bridge() {
    let h = TestHarness::start().await;
    let alice = h.register("alice", "pass1234", Some("Alice")).await;
    let bob = h.register("bob", "pass1234", Some("Bob")).await;

    // Setup shared squad
    let squad: SquadDetail = h
        .client
        .post(format!("{}/api/squads", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&CreateSquadRequest {
            name: "Voice Test Squad".into(),
            icon_color: None,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    h.client
        .post(format!("{}/api/squads/join", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .json(&JoinSquadRequest {
            invite_code: squad.squad.invite_code.clone(),
        })
        .send()
        .await
        .unwrap();

    let text_ch = squad
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Text)
        .unwrap()
        .clone();
    let voice_ch = squad
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Voice)
        .unwrap()
        .clone();

    // 1. Alice connects via /ws and authenticates with ClientEvent::Authenticate
    let (mut alice_ws, _) = connect_async(&h.ws_url).await.unwrap();
    send_ws_event(
        &mut alice_ws,
        &ClientEvent::Authenticate {
            token: alice.token.clone(),
        },
    )
    .await;

    match recv_ws_event(&mut alice_ws).await {
        ServerEvent::Authenticated {
            user_id,
            udp_voice_port,
            ..
        } => {
            assert_eq!(user_id, alice.user.id);
            assert_eq!(udp_voice_port, h.server.udp_addr.port());
        }
        other => panic!("expected Authenticated, got {other:?}"),
    }
    match recv_ws_event(&mut alice_ws).await {
        ServerEvent::VoiceStateSnapshot { rooms } => assert!(rooms.is_empty()),
        other => panic!("expected VoiceStateSnapshot, got {other:?}"),
    }

    // 2. Bob connects via /ws?token=... and Alice receives PresenceUpdated(online: true)
    let (mut bob_ws, _) = connect_async(format!("{}?token={}", h.ws_url, bob.token))
        .await
        .unwrap();
    match recv_ws_event(&mut bob_ws).await {
        ServerEvent::Authenticated { user_id, .. } => assert_eq!(user_id, bob.user.id),
        other => panic!("expected Authenticated for bob, got {other:?}"),
    }
    match recv_ws_event(&mut bob_ws).await {
        ServerEvent::VoiceStateSnapshot { .. } => {}
        other => panic!("expected VoiceStateSnapshot for bob, got {other:?}"),
    }

    recv_ws_matching(&mut alice_ws, |ev| match ev {
        ServerEvent::PresenceUpdated { user_id, online, .. }
            if user_id == bob.user.id && online =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    // Ping -> Pong check
    send_ws_event(&mut alice_ws, &ClientEvent::Ping { ts: 123456789 }).await;
    recv_ws_matching(&mut alice_ws, |ev| match ev {
        ServerEvent::Pong { ts: 123456789 } => Some(()),
        _ => None,
    })
    .await;

    // 3. Real-time WS chat + typing indicator
    send_ws_event(
        &mut alice_ws,
        &ClientEvent::Typing {
            channel_id: text_ch.id.clone(),
        },
    )
    .await;
    recv_ws_matching(&mut bob_ws, |ev| match ev {
        ServerEvent::Typing {
            channel_id,
            user_id,
            ..
        } if channel_id == text_ch.id && user_id == alice.user.id => Some(()),
        _ => None,
    })
    .await;

    send_ws_event(
        &mut alice_ws,
        &ClientEvent::SendMessage {
            channel_id: text_ch.id.clone(),
            content: "Hop in Lounge!".into(),
            clip_id: None,
            attachment_id: None,
            reply_to_id: None,
        },
    )
    .await;
    recv_ws_matching(&mut bob_ws, |ev| match ev {
        ServerEvent::MessageCreated { message }
            if message.channel_id == text_ch.id && message.content == "Hop in Lounge!" =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    // 4. Both Alice and Bob join the same voice room
    send_ws_event(
        &mut alice_ws,
        &ClientEvent::JoinVoice {
            channel_id: voice_ch.id.clone(),
            muted: false,
            deafened: false,
        },
    )
    .await;
    let (alice_speaker_id, alice_udp_token) = recv_ws_matching(&mut alice_ws, |ev| match ev {
        ServerEvent::VoiceJoined {
            channel_id,
            speaker_id,
            udp_token,
            udp_voice_port,
            participants,
        } if channel_id == voice_ch.id => {
            assert!(speaker_id >= 1);
            assert_ne!(udp_token, 0);
            assert_eq!(udp_voice_port, h.server.udp_addr.port());
            assert_eq!(participants.len(), 1);
            Some((speaker_id, udp_token))
        }
        _ => None,
    })
    .await;

    // Bob sees Alice join
    recv_ws_matching(&mut bob_ws, |ev| match ev {
        ServerEvent::VoiceUserJoined {
            channel_id,
            participant,
        } if channel_id == voice_ch.id && participant.user_id == alice.user.id => Some(()),
        _ => None,
    })
    .await;

    // Bob joins voice room
    send_ws_event(
        &mut bob_ws,
        &ClientEvent::JoinVoice {
            channel_id: voice_ch.id.clone(),
            muted: false,
            deafened: false,
        },
    )
    .await;
    let (bob_speaker_id, bob_udp_token) = recv_ws_matching(&mut bob_ws, |ev| match ev {
        ServerEvent::VoiceJoined {
            channel_id,
            speaker_id,
            udp_token,
            participants,
            ..
        } if channel_id == voice_ch.id => {
            assert!(speaker_id >= 1);
            assert_ne!(speaker_id, alice_speaker_id);
            assert_ne!(udp_token, 0);
            assert_eq!(participants.len(), 2);
            Some((speaker_id, udp_token))
        }
        _ => None,
    })
    .await;

    // Alice sees Bob join
    recv_ws_matching(&mut alice_ws, |ev| match ev {
        ServerEvent::VoiceUserJoined {
            channel_id,
            participant,
        } if channel_id == voice_ch.id && participant.user_id == bob.user.id => Some(()),
        _ => None,
    })
    .await;

    // Verify SquadDetail reflects live presence & voice states
    let detail: SquadDetail = h
        .client
        .get(format!("{}/api/squads/{}", h.base_url, squad.squad.id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(detail.members.iter().all(|m| m.user.online));
    let room_state = detail
        .voice_states
        .iter()
        .find(|r| r.channel_id == voice_ch.id)
        .unwrap();
    assert_eq!(room_state.participants.len(), 2);

    // 5. UDP Keepalive -> KeepaliveAck for both Alice and Bob
    let alice_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let bob_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();

    let alice_ka = VoicePacket::keepalive(alice_udp_token, 1730000001111)
        .encode()
        .unwrap();
    alice_udp.send_to(&alice_ka, h.server.udp_addr).await.unwrap();
    let alice_ack = recv_udp_voice(&alice_udp).await;
    assert_eq!(alice_ack.kind, VoicePacketKind::KeepaliveAck);
    assert_eq!(alice_ack.session_token, 0);
    assert_eq!(alice_ack.speaker_id, alice_speaker_id);
    assert_eq!(alice_ack.keepalive_ts_ms(), Some(1730000001111));

    let bob_ka = VoicePacket::keepalive(bob_udp_token, 1730000002222)
        .encode()
        .unwrap();
    bob_udp.send_to(&bob_ka, h.server.udp_addr).await.unwrap();
    let bob_ack = recv_udp_voice(&bob_udp).await;
    assert_eq!(bob_ack.kind, VoicePacketKind::KeepaliveAck);
    assert_eq!(bob_ack.session_token, 0);
    assert_eq!(bob_ack.speaker_id, bob_speaker_id);
    assert_eq!(bob_ack.keepalive_ts_ms(), Some(1730000002222));

    // 6. UDP Audio forwarding: Alice -> Bob (verify authoritative speaker_id & session_token == 0)
    let alice_audio = VoicePacket {
        kind: VoicePacketKind::Audio,
        session_token: alice_udp_token,
        speaker_id: 99999, // spoofed by client; server must overwrite!
        seq: 7,
        flags: 1,
        payload: b"alice-udp-opus-frame".to_vec(),
    };
    alice_udp
        .send_to(&alice_audio.encode().unwrap(), h.server.udp_addr)
        .await
        .unwrap();

    let bob_recv = recv_udp_voice(&bob_udp).await;
    assert_eq!(bob_recv.kind, VoicePacketKind::Audio);
    assert_eq!(bob_recv.session_token, 0);
    assert_eq!(bob_recv.speaker_id, alice_speaker_id);
    assert_eq!(bob_recv.seq, 7);
    assert_eq!(bob_recv.flags, 1);
    assert_eq!(bob_recv.payload, b"alice-udp-opus-frame");

    // 7. WS Binary Voice cross-bridge: Bob sends WS binary audio -> Alice receives over UDP!
    let bob_ws_audio = VoicePacket {
        kind: VoicePacketKind::Audio,
        session_token: bob_udp_token,
        speaker_id: 77777, // spoofed; server must overwrite!
        seq: 42,
        flags: 1,
        payload: b"bob-ws-binary-opus".to_vec(),
    };
    bob_ws
        .send(WsMessage::Binary(bob_ws_audio.encode().unwrap().into()))
        .await
        .unwrap();

    let alice_recv = recv_udp_voice(&alice_udp).await;
    assert_eq!(alice_recv.kind, VoicePacketKind::Audio);
    assert_eq!(alice_recv.session_token, 0);
    assert_eq!(alice_recv.speaker_id, bob_speaker_id);
    assert_eq!(alice_recv.seq, 42);
    assert_eq!(alice_recv.flags, 1);
    assert_eq!(alice_recv.payload, b"bob-ws-binary-opus");

    // 8. WS Keepalive + UDP -> WS Binary reverse cross-bridge!
    let bob_ws_ka = VoicePacket::keepalive(bob_udp_token, 1730000003333)
        .encode()
        .unwrap();
    bob_ws
        .send(WsMessage::Binary(bob_ws_ka.into()))
        .await
        .unwrap();
    let bob_ws_ack = recv_ws_binary_voice(&mut bob_ws).await;
    assert_eq!(bob_ws_ack.kind, VoicePacketKind::KeepaliveAck);
    assert_eq!(bob_ws_ack.keepalive_ts_ms(), Some(1730000003333));

    // Now Alice sends UDP audio -> Bob receives via WS binary!
    let alice_audio2 = VoicePacket {
        kind: VoicePacketKind::Audio,
        session_token: alice_udp_token,
        speaker_id: 0,
        seq: 8,
        flags: 1,
        payload: b"udp-to-ws-fallback".to_vec(),
    };
    alice_udp
        .send_to(&alice_audio2.encode().unwrap(), h.server.udp_addr)
        .await
        .unwrap();
    let bob_ws_recv = recv_ws_binary_voice(&mut bob_ws).await;
    assert_eq!(bob_ws_recv.kind, VoicePacketKind::Audio);
    assert_eq!(bob_ws_recv.session_token, 0);
    assert_eq!(bob_ws_recv.speaker_id, alice_speaker_id);
    assert_eq!(bob_ws_recv.seq, 8);
    assert_eq!(bob_ws_recv.payload, b"udp-to-ws-fallback");

    // 9. UpdateVoiceState, LeaveVoice, and disconnect cleanup
    send_ws_event(
        &mut alice_ws,
        &ClientEvent::UpdateVoiceState {
            muted: true,
            deafened: false,
            speaking: true,
        },
    )
    .await;
    recv_ws_matching(&mut bob_ws, |ev| match ev {
        ServerEvent::VoiceUserUpdated {
            channel_id,
            participant,
        } if channel_id == voice_ch.id
            && participant.user_id == alice.user.id
            && participant.muted
            && !participant.speaking =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    // Bob explicitly leaves voice
    send_ws_event(&mut bob_ws, &ClientEvent::LeaveVoice).await;
    recv_ws_matching(&mut alice_ws, |ev| match ev {
        ServerEvent::VoiceUserLeft {
            channel_id,
            user_id,
            speaker_id,
        } if channel_id == voice_ch.id
            && user_id == bob.user.id
            && speaker_id == bob_speaker_id =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    // Alice closes WS abruptly while still in voice -> Bob gets VoiceUserLeft + PresenceUpdated(offline)
    alice_ws.close(None).await.unwrap();
    drop(alice_ws);

    let mut got_voice_left = false;
    let mut got_offline = false;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !(got_voice_left && got_offline) {
            match recv_ws_event(&mut bob_ws).await {
                ServerEvent::VoiceUserLeft {
                    channel_id,
                    user_id,
                    speaker_id,
                } if channel_id == voice_ch.id
                    && user_id == alice.user.id
                    && speaker_id == alice_speaker_id =>
                {
                    got_voice_left = true;
                }
                ServerEvent::PresenceUpdated { user_id, online, .. }
                    if user_id == alice.user.id && !online =>
                {
                    got_offline = true;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("timed out waiting for disconnect VoiceUserLeft and PresenceUpdated(offline)");

    let _ = bob_ws.close(None).await;
    h.server.shutdown().await;
}

#[tokio::test]
async fn test_6_friends_search_username_squad_invite_and_dm_call() {
    let h = TestHarness::start().await;
    let alice = h.register("alice_f", "pass1234", Some("Alice")).await;
    let bob = h.register("bob_f", "pass1234", Some("Bob")).await;

    // 1. User search by prefix
    let found: Vec<UserPublic> = h
        .client
        .get(format!("{}/api/users/search?q=bob", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].username, "bob_f");

    // Connect both WebSockets so real-time friend & squad events are verified
    let (mut alice_ws, _) = connect_async(format!("{}?token={}", h.ws_url, alice.token))
        .await
        .unwrap();
    let (mut bob_ws, _) = connect_async(format!("{}?token={}", h.ws_url, bob.token))
        .await
        .unwrap();
    let _ = recv_ws_event(&mut alice_ws).await; // Authenticated
    let _ = recv_ws_event(&mut alice_ws).await; // VoiceStateSnapshot
    let _ = recv_ws_event(&mut bob_ws).await; // Authenticated
    let _ = recv_ws_event(&mut bob_ws).await; // VoiceStateSnapshot

    // 2. Alice sends friend request to Bob by username -> Bob receives live FriendUpdated(PendingIncoming)
    let req_entry: liteclip_protocol::FriendEntry = h
        .client
        .post(format!("{}/api/friends/request", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&liteclip_protocol::AddFriendRequest {
            username: "bob_f".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(req_entry.status, liteclip_protocol::FriendStatus::PendingOutgoing);

    recv_ws_matching(&mut bob_ws, |ev| match ev {
        ServerEvent::FriendUpdated { entry }
            if entry.user.id == alice.user.id
                && entry.status == liteclip_protocol::FriendStatus::PendingIncoming =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    // 3. Bob accepts friend request -> Alice receives live FriendUpdated(Accepted)
    let acc: liteclip_protocol::FriendEntry = h
        .client
        .post(format!("{}/api/friends/{}/accept", h.base_url, alice.user.id))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(acc.status, liteclip_protocol::FriendStatus::Accepted);

    recv_ws_matching(&mut alice_ws, |ev| match ev {
        ServerEvent::FriendUpdated { entry }
            if entry.user.id == bob.user.id
                && entry.status == liteclip_protocol::FriendStatus::Accepted =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    // 4. Alice creates a Squad and adds Bob directly by username (no invite code needed!)
    let squad: SquadDetail = h
        .client
        .post(format!("{}/api/squads", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&CreateSquadRequest {
            name: "Direct Invite Squad".into(),
            icon_color: None,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let updated: SquadDetail = h
        .client
        .post(format!("{}/api/squads/{}/members", h.base_url, squad.squad.id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&liteclip_protocol::InviteUserToSquadRequest {
            username: "bob_f".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(updated.members.len(), 2);

    recv_ws_matching(&mut bob_ws, |ev| match ev {
        ServerEvent::SquadInvited { squad: sq, .. } if sq.id == squad.squad.id => Some(()),
        _ => None,
    })
    .await;

    // 5. Direct 1-on-1 DM Voice Call (without needing a Squad!)
    let dm: DmConversation = h
        .client
        .post(format!("{}/api/dms", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&CreateDmRequest {
            username: "bob_f".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    send_ws_event(
        &mut alice_ws,
        &ClientEvent::JoinVoice {
            channel_id: dm.channel_id.clone(),
            muted: false,
            deafened: false,
        },
    )
    .await;
    recv_ws_matching(&mut alice_ws, |ev| match ev {
        ServerEvent::VoiceJoined { channel_id, .. } if channel_id == dm.channel_id => Some(()),
        _ => None,
    })
    .await;

    // 6. Remove friend cleanly
    let del_resp = h
        .client
        .delete(format!("{}/api/friends/{}", h.base_url, bob.user.id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::NO_CONTENT);

    let friends_after: Vec<liteclip_protocol::FriendEntry> = h
        .client
        .get(format!("{}/api/friends", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(friends_after.is_empty());

    let _ = alice_ws.close(None).await;
    let _ = bob_ws.close(None).await;
    h.server.shutdown().await;
}

#[tokio::test]
async fn public_download_landing_and_redirect() {
    let h = TestHarness::start().await;

    let landing = h
        .client
        .get(format!("{}/", h.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(landing.status(), StatusCode::OK);
    let html = landing.text().await.unwrap();
    assert!(html.contains("Download for Windows"));
    assert!(html.contains("href=\"/download\""));

    let no_redir = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let dl = no_redir
        .get(format!("{}/download", h.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(dl.status(), StatusCode::TEMPORARY_REDIRECT);
    let loc = dl
        .headers()
        .get(reqwest::header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(
        loc,
        "https://github.com/LabelTranslator/LiteClip/releases/latest/download/LiteClip.exe"
    );

    h.server.shutdown().await;
}

#[tokio::test]
async fn group_dms_calling_rich_chat_and_server_settings() {
    let h = TestHarness::start().await;
    let alice = h.register("alice_g", "pass1234", Some("Alice")).await;
    let bob = h.register("bob_g", "pass1234", Some("Bob")).await;
    let carol = h.register("carol_g", "pass1234", Some("Carol")).await;

    let (mut alice_ws, _) = connect_async(format!("{}?token={}", h.ws_url, alice.token))
        .await
        .unwrap();
    let (mut bob_ws, _) = connect_async(format!("{}?token={}", h.ws_url, bob.token))
        .await
        .unwrap();
    let (mut carol_ws, _) = connect_async(format!("{}?token={}", h.ws_url, carol.token))
        .await
        .unwrap();
    let _ = recv_ws_event(&mut alice_ws).await;
    let _ = recv_ws_event(&mut alice_ws).await;
    let _ = recv_ws_event(&mut bob_ws).await;
    let _ = recv_ws_event(&mut bob_ws).await;
    let _ = recv_ws_event(&mut carol_ws).await;
    let _ = recv_ws_event(&mut carol_ws).await;

    // 1. Create Group DM with Alice + Bob, then add Carol & rename
    let group: DmConversation = h
        .client
        .post(format!("{}/api/groups", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&liteclip_protocol::CreateGroupDmRequest {
            name: Some("Late Night Queue".into()),
            usernames: vec!["bob_g".into()],
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(group.is_group);
    assert_eq!(group.name.as_deref(), Some("Late Night Queue"));
    assert_eq!(group.members.len(), 2);

    let group_added: DmConversation = h
        .client
        .post(format!(
            "{}/api/groups/{}/members",
            h.base_url, group.channel_id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&liteclip_protocol::AddGroupMemberRequest {
            username: "carol_g".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(group_added.members.len(), 3);

    let group_renamed: DmConversation = h
        .client
        .patch(format!("{}/api/groups/{}", h.base_url, group.channel_id))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .json(&liteclip_protocol::UpdateGroupDmRequest {
            name: "Clutch Squad".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(group_renamed.name.as_deref(), Some("Clutch Squad"));

    // Carol sees the group in /api/dms
    let carol_dms: Vec<DmConversation> = h
        .client
        .get(format!("{}/api/dms", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&carol.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(carol_dms.len(), 1);
    assert!(carol_dms[0].is_group);
    assert_eq!(carol_dms[0].name.as_deref(), Some("Clutch Squad"));

    // 2. Group Voice Call -> broadcasts IncomingCall to Bob & Carol!
    send_ws_event(
        &mut alice_ws,
        &ClientEvent::JoinVoice {
            channel_id: group.channel_id.clone(),
            muted: false,
            deafened: false,
        },
    )
    .await;

    recv_ws_matching(&mut bob_ws, |ev| match ev {
        ServerEvent::IncomingCall {
            channel_id,
            channel_name,
            is_group,
            caller,
        } if channel_id == group.channel_id
            && is_group
            && channel_name == "Clutch Squad"
            && caller.username == "alice_g" =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    // Carol declines call -> Alice receives CallDeclined
    send_ws_event(
        &mut carol_ws,
        &ClientEvent::DeclineCall {
            channel_id: group.channel_id.clone(),
        },
    )
    .await;
    recv_ws_matching(&mut alice_ws, |ev| match ev {
        ServerEvent::CallDeclined {
            channel_id,
            user_id,
            ..
        } if channel_id == group.channel_id && user_id == carol.user.id => Some(()),
        _ => None,
    })
    .await;

    // 3. Rich chat: send message, reply to it, edit it, react to it, delete it
    let m1: ChatMessage = h
        .client
        .post(format!(
            "{}/api/channels/{}/messages",
            h.base_url, group.channel_id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&SendMessageRequest {
            content: "Who's down for Premier?".into(),
            clip_id: None,
            attachment_id: None,
            reply_to_id: None,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let m2: ChatMessage = h
        .client
        .post(format!(
            "{}/api/channels/{}/messages",
            h.base_url, group.channel_id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .json(&SendMessageRequest {
            content: "I'm in!".into(),
            clip_id: None,
            attachment_id: None,
            reply_to_id: Some(m1.id.clone()),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(m2.reply_to_id.as_deref(), Some(m1.id.as_str()));
    assert_eq!(m2.reply_to_preview.as_deref(), Some("Who's down for Premier?"));

    // Edit message
    let m1_edited: ChatMessage = h
        .client
        .patch(format!("{}/api/messages/{}", h.base_url, m1.id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&liteclip_protocol::EditMessageRequest {
            content: "Who's down for Mirage Premier?".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(m1_edited.content, "Who's down for Mirage Premier?");
    assert!(m1_edited.edited_at.is_some());

    // Bob cannot edit Alice's message
    let forbidden_edit = h
        .client
        .patch(format!("{}/api/messages/{}", h.base_url, m1.id))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .json(&liteclip_protocol::EditMessageRequest {
            content: "hacked".into(),
        })
        .send()
        .await
        .unwrap();
    assert_eq!(forbidden_edit.status(), StatusCode::FORBIDDEN);

    // React to message
    let reacts: Vec<ReactionSummary> = h
        .client
        .post(format!("{}/api/messages/{}/reactions", h.base_url, m1.id))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .json(&ToggleReactionRequest {
            emoji: "🔥".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reacts.len(), 1);
    assert_eq!(reacts[0].count, 1);
    assert!(reacts[0].reacted_by_me);

    // Delete message
    let del_msg = h
        .client
        .delete(format!("{}/api/messages/{}", h.base_url, m2.id))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .send()
        .await
        .unwrap();
    assert_eq!(del_msg.status(), StatusCode::NO_CONTENT);

    // Carol leaves group
    let leave_res = h
        .client
        .delete(format!(
            "{}/api/groups/{}/leave",
            h.base_url, group.channel_id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&carol.token))
        .send()
        .await
        .unwrap();
    assert_eq!(leave_res.status(), StatusCode::NO_CONTENT);

    // 4. Squad update + Channel rename
    let sq: SquadDetail = h
        .client
        .post(format!("{}/api/squads", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&CreateSquadRequest {
            name: "Alpha".into(),
            icon_color: Some("#6366f1".into()),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let updated_sq: Squad = h
        .client
        .patch(format!("{}/api/squads/{}", h.base_url, sq.squad.id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&liteclip_protocol::UpdateSquadRequest {
            name: Some("Alpha Prime".into()),
            icon_color: Some("#e5484d".into()),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(updated_sq.name, "Alpha Prime");
    assert_eq!(updated_sq.icon_color, "#e5484d");

    let ch = &sq.channels[0];
    let renamed_ch: Channel = h
        .client
        .patch(format!(
            "{}/api/squads/{}/channels/{}",
            h.base_url, sq.squad.id, ch.id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&liteclip_protocol::UpdateChannelRequest {
            name: "announcements".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(renamed_ch.name, "announcements");

    let _ = alice_ws.close(None).await;
    let _ = bob_ws.close(None).await;
    let _ = carol_ws.close(None).await;
    h.server.shutdown().await;
}

#[tokio::test]
async fn avatar_upload_fetch_ws_broadcast_and_delete() {
    let h = TestHarness::start().await;
    let alice = h.register("alice", "pass1234", Some("Alice")).await;
    let bob = h.register("bob", "pass1234", Some("Bob")).await;
    assert_eq!(alice.user.avatar_url, None);

    // Connect Alice & Bob via DM so they are presence peers
    let dm: DmConversation = h
        .client
        .post(format!("{}/api/dms", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&CreateDmRequest {
            username: "bob".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let (mut bob_ws, _) = connect_async(format!("{}?token={}", h.ws_url, bob.token))
        .await
        .unwrap();
    let _ = recv_ws_event(&mut bob_ws).await;
    let _ = recv_ws_event(&mut bob_ws).await;

    // Invalid file bytes rejected with 400
    let bad = h
        .client
        .post(format!("{}/api/auth/avatar", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .body(b"not-a-valid-image".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    // Minimal valid PNG header + bytes
    let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRfake-png-payload".to_vec();
    let updated: UserPublic = h
        .client
        .post(format!("{}/api/auth/avatar", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .header(reqwest::header::CONTENT_TYPE, "image/png")
        .body(png_bytes.clone())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let avatar_url = updated
        .avatar_url
        .as_deref()
        .expect("avatar_url should be populated");
    assert!(avatar_url.starts_with(&format!("/api/avatars/{}?v=", alice.user.id)));

    // Public avatar fetch returns exact bytes and image/png
    let fetched = h
        .client
        .get(format!("{}{}", h.base_url, avatar_url))
        .send()
        .await
        .unwrap();
    assert_eq!(fetched.status(), StatusCode::OK);
    assert_eq!(
        fetched.headers().get(reqwest::header::CONTENT_TYPE).unwrap(),
        "image/png"
    );
    assert_eq!(fetched.bytes().await.unwrap().as_ref(), png_bytes.as_slice());

    // Bob receives live WS UserUpdated event with Alice's new avatar_url
    let updated_user = recv_ws_matching(&mut bob_ws, |e| match e {
        ServerEvent::UserUpdated { user } if user.id == alice.user.id => Some(user),
        _ => None,
    })
    .await;
    assert_eq!(updated_user.avatar_url.as_deref(), Some(avatar_url));

    // Message sent by Alice carries her author_avatar_url
    let msg: ChatMessage = h
        .client
        .post(format!("{}/api/channels/{}/messages", h.base_url, dm.channel_id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&SendMessageRequest {
            content: "New PFP!".into(),
            clip_id: None,
            attachment_id: None,
            reply_to_id: None,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(msg.author_avatar_url.as_deref(), Some(avatar_url));

    // Delete avatar -> avatar_url becomes None and GET returns 404
    let cleared: UserPublic = h
        .client
        .delete(format!("{}/api/auth/avatar", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cleared.avatar_url, None);

    let gone = h
        .client
        .get(format!("{}{}", h.base_url, avatar_url))
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);

    let _ = bob_ws.close(None).await;
    h.server.shutdown().await;
}

#[tokio::test]
async fn test_10_add_friend_and_dm_by_display_name_or_at_handle() {
    let h = TestHarness::start().await;
    let alice = h.register("alice_u", "pass1234", Some("Alice Wonder")).await;
    let bob = h.register("bob_u", "pass1234", Some("Oli Pro")).await;

    // Add friend using display name (case-insensitive)
    let fr: FriendEntry = h
        .client
        .post(format!("{}/api/friends/request", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&AddFriendRequest {
            username: "oli pro".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(fr.user.id, bob.user.id);
    assert_eq!(fr.status, FriendStatus::PendingOutgoing);

    // Start DM using @username handle
    let dm: DmConversation = h
        .client
        .post(format!("{}/api/dms", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&CreateDmRequest {
            username: "@BOB_U".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dm.peer.id, bob.user.id);

    h.server.shutdown().await;
}

#[tokio::test]
async fn test_11_blocks_close_dm_pins_kick_delete_and_presence() {
    let h = TestHarness::start().await;
    let alice = h.register("alice11", "pass1234", Some("Alice")).await;
    let bob = h.register("bob11", "pass1234", Some("Bob")).await;

    // 1. Create DM, send a message, pin it, search for it, then close the DM
    let dm: DmConversation = h
        .client
        .post(format!("{}/api/dms", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&CreateDmRequest {
            username: "bob11".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let msg: ChatMessage = h
        .client
        .post(format!("{}/api/channels/{}/messages", h.base_url, dm.channel_id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&SendMessageRequest {
            content: "Meet at mirage A site".into(),
            clip_id: None,
            attachment_id: None,
            reply_to_id: None,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!msg.pinned);

    let pinned: ChatMessage = h
        .client
        .post(format!("{}/api/messages/{}/pin", h.base_url, msg.id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(pinned.pinned);

    let searched: Vec<ChatMessage> = h
        .client
        .get(format!(
            "{}/api/channels/{}/messages?q=mirage",
            h.base_url, dm.channel_id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(searched.len(), 1);
    assert!(searched[0].pinned);

    // Close DM for Alice -> disappears from Alice's list, still present for Bob
    let close_resp = h
        .client
        .delete(format!("{}/api/dms/{}", h.base_url, dm.channel_id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap();
    assert_eq!(close_resp.status(), StatusCode::NO_CONTENT);

    let alice_dms: Vec<DmConversation> = h
        .client
        .get(format!("{}/api/dms", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(alice_dms.is_empty());

    // Bob sends a new message -> DM automatically reopens in Alice's list!
    let _bob_msg: ChatMessage = h
        .client
        .post(format!("{}/api/channels/{}/messages", h.base_url, dm.channel_id))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .json(&SendMessageRequest {
            content: "On my way!".into(),
            clip_id: None,
            attachment_id: None,
            reply_to_id: None,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let alice_dms_after: Vec<DmConversation> = h
        .client
        .get(format!("{}/api/dms", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(alice_dms_after.len(), 1);

    // 2. Live Presence status sync (Idle / DND)
    let (mut alice_ws, _) = connect_async(format!("{}?token={}", h.ws_url, alice.token))
        .await
        .unwrap();
    let _ = recv_ws_event(&mut alice_ws).await; // Authenticated
    let _ = recv_ws_event(&mut alice_ws).await; // VoiceStateSnapshot
    let (mut bob_ws, _) = connect_async(format!("{}?token={}", h.ws_url, bob.token))
        .await
        .unwrap();
    let _ = recv_ws_event(&mut bob_ws).await;
    let _ = recv_ws_event(&mut bob_ws).await;

    send_ws_event(
        &mut bob_ws,
        &ClientEvent::UpdatePresence {
            status: "dnd".into(),
        },
    )
    .await;
    let st = recv_ws_matching(&mut alice_ws, |ev| match ev {
        ServerEvent::PresenceUpdated {
            user_id,
            online,
            status,
        } if user_id == bob.user.id && online && status.as_deref() == Some("dnd") => status,
        _ => None,
    })
    .await;
    assert_eq!(st, "dnd");

    // 3. Blocking removes friendship, blocks DMs & friend requests, then unblocking restores access
    let _: FriendEntry = h
        .client
        .post(format!("{}/api/friends/request", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&AddFriendRequest {
            username: "bob11".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let blocked_u: UserPublic = h
        .client
        .post(format!("{}/api/blocks/{}", h.base_url, bob.user.id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(blocked_u.id, bob.user.id);

    let blocked_list: Vec<UserPublic> = h
        .client
        .get(format!("{}/api/blocks", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(blocked_list.len(), 1);

    let dm_blocked = h
        .client
        .post(format!("{}/api/channels/{}/messages", h.base_url, dm.channel_id))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .json(&SendMessageRequest {
            content: "Can you hear me?".into(),
            clip_id: None,
            attachment_id: None,
            reply_to_id: None,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(dm_blocked.status(), StatusCode::FORBIDDEN);

    let fr_blocked = h
        .client
        .post(format!("{}/api/friends/request", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .json(&AddFriendRequest {
            username: "alice11".into(),
        })
        .send()
        .await
        .unwrap();
    assert_eq!(fr_blocked.status(), StatusCode::FORBIDDEN);

    let unblock_resp = h
        .client
        .delete(format!("{}/api/blocks/{}", h.base_url, bob.user.id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap();
    assert_eq!(unblock_resp.status(), StatusCode::NO_CONTENT);

    // 4. Kick member & Delete Server
    let sq: SquadDetail = h
        .client
        .post(format!("{}/api/squads", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .json(&CreateSquadRequest {
            name: "Mod Squad".into(),
            icon_color: None,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let _: SquadDetail = h
        .client
        .post(format!("{}/api/squads/join", h.base_url))
        .header(AUTHORIZATION, TestHarness::bearer(&bob.token))
        .json(&JoinSquadRequest {
            invite_code: sq.squad.invite_code.clone(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let after_kick: SquadDetail = h
        .client
        .delete(format!(
            "{}/api/squads/{}/members/{}",
            h.base_url, sq.squad.id, bob.user.id
        ))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after_kick.members.len(), 1);

    let kicked_ev = recv_ws_matching(&mut bob_ws, |ev| match ev {
        ServerEvent::SquadRemoved { squad_id } if squad_id == sq.squad.id => Some(squad_id),
        _ => None,
    })
    .await;
    assert_eq!(kicked_ev, sq.squad.id);

    let del_resp = h
        .client
        .delete(format!("{}/api/squads/{}", h.base_url, sq.squad.id))
        .header(AUTHORIZATION, TestHarness::bearer(&alice.token))
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::NO_CONTENT);

    let _ = alice_ws.close(None).await;
    let _ = bob_ws.close(None).await;
    h.server.shutdown().await;
}
