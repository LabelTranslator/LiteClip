//! Full live end-to-end test over public Cloudflare HTTPS (`https://liteclip.labeltranslator.com` + `wss://`)
//! verifying ZERO-SETUP friend addition by username, direct Squad username invites, Albums, Clip upload/streaming,
//! live WebSocket chat, and real 48 kHz Opus voice calls over Cloudflare WebSocket!
//! Run explicitly via:
//!   cargo test -p liteclip-net --test live_macmini_e2e -- --ignored --nocapture

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use liteclip_net::{
    OPUS_FRAME_SAMPLES, OpusVoiceDecoder, OpusVoiceEncoder, SquadClient, UploadClipParams,
    VOICE_SAMPLE_RATE, WsIncoming, compute_rms_and_db,
};
use liteclip_protocol::{
    ChannelKind, ClientEvent, CreateAlbumRequest, CreateSquadRequest, FriendStatus, LoginRequest,
    RegisterRequest, SendMessageRequest, ServerEvent, VoicePacket, VoicePacketKind,
};
use tokio::time::timeout;

const PUBLIC_URL: &str = liteclip_protocol::DEFAULT_SERVER_URL;

#[tokio::test]
#[ignore]
async fn live_cloudflare_full_stack_e2e() {
    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
        % 100_000;
    let alice_user = format!("e2e_alice_{suffix}");
    let bob_user = format!("e2e_bob_{suffix}");

    println!("=== 1. Public Cloudflare HTTPS Health ({PUBLIC_URL}) ===");
    let anon = SquadClient::new(PUBLIC_URL.into(), None);
    let health = anon.health().await.expect("public HTTPS health check failed");
    assert_eq!(health.status, "ok");
    println!("Health OK over Cloudflare HTTPS: v{}", health.version);

    println!("=== 2. Register 2 Users & Add Friend by Username ===");
    let alice_client = SquadClient::new(PUBLIC_URL.into(), None);
    let alice_auth = alice_client
        .register(RegisterRequest {
            username: alice_user.clone(),
            display_name: Some("E2E Alice".into()),
            password: "test-pass-123".into(),
            avatar_color: Some("#e5484d".into()),
        })
        .await
        .expect("register alice");
    alice_client.set_token(Some(alice_auth.token.clone()));

    let bob_client = SquadClient::new(PUBLIC_URL.into(), None);
    let bob_auth = bob_client
        .register(RegisterRequest {
            username: bob_user.clone(),
            display_name: Some("E2E Bob".into()),
            password: "test-pass-123".into(),
            avatar_color: Some("#46d68f".into()),
        })
        .await
        .expect("register bob");
    bob_client.set_token(Some(bob_auth.token.clone()));

    let relogin = anon
        .login(LoginRequest {
            username: alice_user.clone(),
            password: "test-pass-123".into(),
        })
        .await
        .expect("login alice");
    assert_eq!(relogin.user.id, alice_auth.user.id);

    // Search Bob by username prefix
    let found = alice_client
        .search_users(&bob_user[..10])
        .await
        .expect("search users");
    assert!(found.iter().any(|u| u.username == bob_user));

    // Connect WebSockets over public Cloudflare WSS!
    let (alice_ws, mut alice_rx) = alice_client.connect_ws().expect("alice wss");
    let (bob_ws, mut bob_rx) = bob_client.connect_ws().expect("bob wss");
    wait_ws_auth(&mut alice_rx).await;
    wait_ws_auth(&mut bob_rx).await;

    // Alice adds Bob by username -> Bob receives live FriendUpdated -> Bob accepts
    let req = alice_client
        .send_friend_request(&bob_user)
        .await
        .expect("send friend request");
    assert_eq!(req.status, FriendStatus::PendingOutgoing);

    let got_req = timeout(Duration::from_secs(5), async {
        while let Some(msg) = bob_rx.recv().await {
            if let WsIncoming::Event(ServerEvent::FriendUpdated { entry }) = msg
                && entry.user.id == alice_auth.user.id
                && entry.status == FriendStatus::PendingIncoming
            {
                return true;
            }
        }
        false
    })
    .await
    .expect("friend req ws timeout");
    assert!(got_req);

    let acc = bob_client
        .accept_friend(&alice_auth.user.id)
        .await
        .expect("accept friend");
    assert_eq!(acc.status, FriendStatus::Accepted);

    println!("=== 3. Create Squad, Direct Add Friend by Username & Create Album ===");
    let sq_detail = alice_client
        .create_squad(CreateSquadRequest {
            name: format!("Cloud Squad {suffix}"),
            icon_color: Some("#e5484d".into()),
        })
        .await
        .expect("create squad");
    let squad_id = sq_detail.squad.id.clone();
    let general_ch = sq_detail
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Text)
        .expect("default text channel")
        .id
        .clone();

    let updated = alice_client
        .add_squad_member_by_username(&squad_id, &bob_user)
        .await
        .expect("direct add bob to squad");
    assert_eq!(updated.members.len(), 2);

    let got_sq_inv = timeout(Duration::from_secs(5), async {
        while let Some(msg) = bob_rx.recv().await {
            if let WsIncoming::Event(ServerEvent::SquadInvited { squad, .. }) = msg
                && squad.id == squad_id
            {
                return true;
            }
        }
        false
    })
    .await
    .expect("squad invite ws timeout");
    assert!(got_sq_inv);

    let album = alice_client
        .create_album(
            &squad_id,
            CreateAlbumRequest {
                name: "Cloud Highlights".into(),
                description: "Live Cloudflare E2E album".into(),
            },
        )
        .await
        .expect("create album");

    println!("=== 4. Upload Real FFmpeg MP4 + Thumb over Cloudflare HTTPS & Verify 206 Stream ===");
    let tmp_dir = std::env::temp_dir().join(format!("liteclip-cf-e2e-{suffix}"));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let mp4_path = tmp_dir.join("e2e_clip.mp4");
    let thumb_path = tmp_dir.join("e2e_thumb.jpg");

    let ffmpeg = find_local_ffmpeg();
    let status = Command::new(&ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=640x360:rate=30:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-movflags",
            "+faststart",
            mp4_path.to_str().unwrap(),
        ])
        .status()
        .expect("run ffmpeg test clip");
    assert!(status.success());

    let tstatus = Command::new(&ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-i",
            mp4_path.to_str().unwrap(),
            "-frames:v",
            "1",
            thumb_path.to_str().unwrap(),
        ])
        .status()
        .expect("run ffmpeg thumb");
    assert!(tstatus.success());

    let uploaded_bytes = Arc::new(AtomicU64::new(0));
    let ub = Arc::clone(&uploaded_bytes);
    let clip = alice_client
        .upload_clip(
            &squad_id,
            UploadClipParams {
                file_path: mp4_path.clone(),
                thumb_path: Some(thumb_path.clone()),
                title: "Cloudflare Clutch".into(),
                description: "Uploaded over public HTTPS".into(),
                game: Some("Minecraft".into()),
                duration: 2.0,
                width: 640,
                height: 360,
                album_id: Some(album.id.clone()),
                post_channel_id: Some(general_ch.clone()),
            },
            Some(Arc::new(move |sent, _total| {
                ub.store(sent, Ordering::Relaxed);
            })),
        )
        .await
        .expect("upload clip over Cloudflare HTTPS");
    assert!(uploaded_bytes.load(Ordering::Relaxed) > 0);
    assert!(clip.has_thumb);
    assert!(clip.album_ids.contains(&album.id));

    let http = reqwest::Client::new();
    let stream_url = alice_client.absolute_url(&clip.stream_url);
    let range_resp = http
        .get(&stream_url)
        .header("Range", "bytes=0-1023")
        .send()
        .await
        .expect("range stream");
    assert_eq!(range_resp.status().as_u16(), 206);
    assert_eq!(range_resp.bytes().await.unwrap().len(), 1024);

    let watch_html = http
        .get(format!("{PUBLIC_URL}/watch/{}", clip.id))
        .send()
        .await
        .expect("watch page")
        .text()
        .await
        .unwrap();
    assert!(watch_html.contains("Cloudflare Clutch"));
    println!("Cloudflare HTTPS clip upload, HTTP 206 Range stream, and /watch page verified!");

    println!("=== 5. Real-Time Chat + 1-on-1 DM Voice Call (Opus over Cloudflare WSS) ===");
    bob_client
        .send_message(
            &general_ch,
            SendMessageRequest {
                content: "Calling you in DM!".into(),
                clip_id: None,
                attachment_id: None,
                reply_to_id: None,
            },
        )
        .await
        .expect("send chat");

    let got_chat = timeout(Duration::from_secs(5), async {
        while let Some(msg) = alice_rx.recv().await {
            if let WsIncoming::Event(ServerEvent::MessageCreated { message }) = msg
                && message.content == "Calling you in DM!"
            {
                return true;
            }
        }
        false
    })
    .await
    .expect("chat timeout");
    assert!(got_chat);

    // Start direct 1-on-1 DM Voice Call between Alice and Bob over Cloudflare WSS!
    let dm = alice_client.create_dm(&bob_user).await.expect("create dm");
    alice_ws
        .send_event(ClientEvent::JoinVoice {
            channel_id: dm.channel_id.clone(),
            muted: false,
            deafened: false,
        })
        .unwrap();
    bob_ws
        .send_event(ClientEvent::JoinVoice {
            channel_id: dm.channel_id.clone(),
            muted: false,
            deafened: false,
        })
        .unwrap();

    let (alice_spk, alice_tok) = wait_voice_joined(&mut alice_rx).await;
    let (_bob_spk, _bob_tok) = wait_voice_joined(&mut bob_rx).await;

    // Measure live Cloudflare WSS Voice Ping RTT via binary Keepalive -> KeepaliveAck!
    let t0 = Instant::now();
    alice_ws
        .send_voice_binary(VoicePacket::keepalive(alice_tok, 77777).encode().unwrap())
        .unwrap();
    let ws_rtt_ms = timeout(Duration::from_secs(5), async {
        while let Some(msg) = alice_rx.recv().await {
            if let WsIncoming::VoiceBinary(bytes) = msg
                && let Ok(pkt) = VoicePacket::decode(&bytes)
                && pkt.kind == VoicePacketKind::KeepaliveAck
                && pkt.keepalive_ts_ms() == Some(77777)
            {
                return t0.elapsed().as_millis();
            }
        }
        panic!("ws closed before KeepaliveAck");
    })
    .await
    .expect("WSS voice keepalive ack timeout");
    println!("Live Cloudflare WSS Voice RTT: {ws_rtt_ms} ms!");

    // Encode 10 real 440 Hz Opus frames -> send over Cloudflare WSS -> Bob receives & decodes!
    let mut enc = OpusVoiceEncoder::new().unwrap();
    let mut dec = OpusVoiceDecoder::new().unwrap();
    let mut decoded_frames = 0usize;
    let mut max_rms = 0.0f32;

    for seq in 0..10u16 {
        let mut pcm = [0i16; OPUS_FRAME_SAMPLES];
        for (i, s) in pcm.iter_mut().enumerate() {
            let t = (seq as usize * OPUS_FRAME_SAMPLES + i) as f32 / VOICE_SAMPLE_RATE as f32;
            *s = ((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 14_000.0) as i16;
        }
        let opus_bytes = enc.encode_i16(&pcm).unwrap();
        let pkt = VoicePacket {
            kind: VoicePacketKind::Audio,
            session_token: alice_tok,
            speaker_id: 99999,
            seq,
            flags: 1,
            payload: opus_bytes,
        };
        alice_ws.send_voice_binary(pkt.encode().unwrap()).unwrap();

        let out_pcm = timeout(Duration::from_secs(5), async {
            while let Some(msg) = bob_rx.recv().await {
                if let WsIncoming::VoiceBinary(bytes) = msg
                    && let Ok(rpkt) = VoicePacket::decode(&bytes)
                    && rpkt.kind == VoicePacketKind::Audio
                {
                    assert_eq!(rpkt.speaker_id, alice_spk);
                    assert_eq!(rpkt.session_token, 0);
                    return dec.decode_i16(&rpkt.payload).unwrap();
                }
            }
            panic!("ws closed before audio");
        })
        .await
        .expect("WSS audio recv timeout");
        let (rms, _) = compute_rms_and_db(&out_pcm);
        if rms > max_rms {
            max_rms = rms;
        }
        decoded_frames += 1;
    }
    assert_eq!(decoded_frames, 10);
    assert!(max_rms > 0.1);
    println!("Live Cloudflare WSS Opus Voice verified: 10/10 frames decoded cleanly (max_rms={max_rms:.3})!");

    alice_ws.send_event(ClientEvent::LeaveVoice).unwrap();
    bob_ws.send_event(ClientEvent::LeaveVoice).unwrap();
    alice_ws.close();
    bob_ws.close();

    alice_client.delete_clip(&clip.id).await.expect("delete test clip");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    println!("=== PUBLIC CLOUDFLARE HTTPS FULL-STACK E2E PASSED 100%! ===");
}

async fn wait_ws_auth(rx: &mut tokio::sync::mpsc::UnboundedReceiver<WsIncoming>) {
    let ok = timeout(Duration::from_secs(5), async {
        while let Some(msg) = rx.recv().await {
            if matches!(msg, WsIncoming::Event(ServerEvent::Authenticated { .. })) {
                return true;
            }
        }
        false
    })
    .await
    .expect("ws auth timeout");
    assert!(ok);
}

async fn wait_voice_joined(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<WsIncoming>,
) -> (u32, u64) {
    timeout(Duration::from_secs(5), async {
        while let Some(msg) = rx.recv().await {
            if let WsIncoming::Event(ServerEvent::VoiceJoined {
                speaker_id,
                udp_token,
                ..
            }) = msg
            {
                return (speaker_id, udp_token);
            }
        }
        panic!("ws closed before VoiceJoined");
    })
    .await
    .expect("VoiceJoined timeout")
}

fn find_local_ffmpeg() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local)
            .join("LiteClip")
            .join("ffmpeg")
            .join("ffmpeg.exe");
        if p.exists() {
            return p;
        }
    }
    PathBuf::from("ffmpeg")
}
