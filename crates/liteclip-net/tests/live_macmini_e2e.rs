//! Full live end-to-end test against Filip's Mac mini server over Tailscale (`100.108.251.44:8480` + UDP `:8481`).
//! Run explicitly via:
//!   cargo test -p liteclip-net --test live_macmini_e2e -- --ignored --nocapture

use std::net::UdpSocket;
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
    ChannelKind, ClientEvent, CreateAlbumRequest, CreateSquadRequest, LoginRequest,
    RegisterRequest, SendMessageRequest, ServerEvent, VoicePacket, VoicePacketKind,
};
use tokio::time::timeout;

const MACMINI_URL: &str = "http://100.108.251.44:8480";
const MACMINI_HOST: &str = "100.108.251.44";

#[tokio::test]
#[ignore]
async fn live_macmini_full_stack_e2e() {
    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
        % 100_000;
    let alice_user = format!("e2e_alice_{suffix}");
    let bob_user = format!("e2e_bob_{suffix}");

    println!("=== 1. Health Check over Tailscale ({MACMINI_URL}) ===");
    let anon = SquadClient::new(MACMINI_URL.into(), None);
    let health = anon.health().await.expect("Mac mini health check failed");
    assert_eq!(health.status, "ok");
    assert_eq!(health.udp_voice_port, 8481);
    println!("Health OK: v{}, udp_port={}", health.version, health.udp_voice_port);

    println!("=== 2. Register & Login 2 Users ===");
    let alice_client = SquadClient::new(MACMINI_URL.into(), None);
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

    let bob_client = SquadClient::new(MACMINI_URL.into(), None);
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

    // Verify login works too
    let relogin = anon
        .login(LoginRequest {
            username: alice_user.clone(),
            password: "test-pass-123".into(),
        })
        .await
        .expect("login alice");
    assert_eq!(relogin.user.id, alice_auth.user.id);

    println!("=== 3. Create Squad, Join via Invite Code & Create Album ===");
    let sq_detail = alice_client
        .create_squad(CreateSquadRequest {
            name: format!("E2E Squad {suffix}"),
            icon_color: Some("#e5484d".into()),
        })
        .await
        .expect("create squad");
    let squad_id = sq_detail.squad.id.clone();
    let invite = sq_detail.squad.invite_code.clone();
    let general_ch = sq_detail
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Text)
        .expect("default text channel")
        .id
        .clone();
    let voice_ch = sq_detail
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Voice)
        .expect("default voice channel")
        .id
        .clone();

    let joined = bob_client.join_squad(&invite).await.expect("bob join squad");
    assert_eq!(joined.squad.id, squad_id);
    assert_eq!(joined.members.len(), 2);

    let album = alice_client
        .create_album(
            &squad_id,
            CreateAlbumRequest {
                name: "Best Clutches".into(),
                description: "Live E2E album".into(),
            },
        )
        .await
        .expect("create album");

    println!("=== 4. Generate Real MP4 + Thumb with FFmpeg & Upload to Mac mini ===");
    let tmp_dir = std::env::temp_dir().join(format!("liteclip-e2e-{suffix}"));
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
    assert!(status.success(), "ffmpeg failed generating test clip");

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
                title: "E2E Clutch Clip".into(),
                description: "Uploaded over Tailscale".into(),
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
        .expect("upload clip to Mac mini");
    assert!(uploaded_bytes.load(Ordering::Relaxed) > 0);
    assert!(clip.has_thumb);
    assert!(clip.album_ids.contains(&album.id));
    println!("Uploaded clip {} ({} bytes)", clip.id, clip.size_bytes);

    // Verify HTTP 206 Range streaming & HTML /watch page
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
        .get(format!("{MACMINI_URL}/watch/{}", clip.id))
        .send()
        .await
        .expect("watch page")
        .text()
        .await
        .unwrap();
    assert!(watch_html.contains("E2E Clutch Clip"));
    println!("HTTP 206 Range streaming & /watch page verified!");

    // Reactions & Comments
    let reacts = bob_client
        .toggle_reaction(&clip.id, "🔥")
        .await
        .expect("toggle reaction");
    assert_eq!(reacts.len(), 1);
    assert_eq!(reacts[0].count, 1);

    let comment = bob_client
        .post_comment(&clip.id, "Insane clutch!")
        .await
        .expect("post comment");
    assert_eq!(comment.content, "Insane clutch!");

    // Verify album filter returns the clip
    let alb_clips = bob_client
        .list_clips(&squad_id, Some(&album.id), None)
        .await
        .expect("list album clips");
    assert_eq!(alb_clips.len(), 1);
    assert_eq!(alb_clips[0].id, clip.id);

    println!("=== 5. Real-Time WebSocket Chat + Live UDP Opus Voice Call over Tailscale ===");
    let (alice_ws, mut alice_rx) = alice_client.connect_ws().expect("alice ws");
    let (bob_ws, mut bob_rx) = bob_client.connect_ws().expect("bob ws");

    // Wait for both Authenticated events
    wait_ws_auth(&mut alice_rx).await;
    wait_ws_auth(&mut bob_rx).await;

    // Bob sends chat message -> Alice receives it live over WebSocket!
    bob_client
        .send_message(
            &general_ch,
            SendMessageRequest {
                content: "Hop in voice!".into(),
                clip_id: None,
                attachment_id: None,
            },
        )
        .await
        .expect("send chat");

    let got_chat = timeout(Duration::from_secs(5), async {
        while let Some(msg) = alice_rx.recv().await {
            if let WsIncoming::Event(ServerEvent::MessageCreated { message }) = msg
                && message.content == "Hop in voice!"
            {
                return true;
            }
        }
        false
    })
    .await
    .expect("chat timeout");
    assert!(got_chat, "Alice did not receive Bob's live WS chat message");

    // Both join Voice Room
    alice_ws
        .send_event(ClientEvent::JoinVoice {
            channel_id: voice_ch.clone(),
            muted: false,
            deafened: false,
        })
        .unwrap();
    bob_ws
        .send_event(ClientEvent::JoinVoice {
            channel_id: voice_ch.clone(),
            muted: false,
            deafened: false,
        })
        .unwrap();

    let (alice_spk, alice_tok, udp_port) = wait_voice_joined(&mut alice_rx).await;
    let (_bob_spk, bob_tok, _) = wait_voice_joined(&mut bob_rx).await;

    let server_udp = format!("{MACMINI_HOST}:{udp_port}");
    let sock_a = UdpSocket::bind("0.0.0.0:0").unwrap();
    let sock_b = UdpSocket::bind("0.0.0.0:0").unwrap();
    sock_a.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    sock_b.set_read_timeout(Some(Duration::from_secs(3))).unwrap();

    // UDP Keepalive -> KeepaliveAck RTT measurement over Tailscale!
    let t0 = Instant::now();
    let ka_a = VoicePacket::keepalive(alice_tok, 12345).encode().unwrap();
    let ka_b = VoicePacket::keepalive(bob_tok, 67890).encode().unwrap();
    sock_a.send_to(&ka_a, &server_udp).unwrap();
    sock_b.send_to(&ka_b, &server_udp).unwrap();

    let mut buf = [0u8; 2048];
    let (n_a, _) = sock_a.recv_from(&mut buf).expect("UDP KeepaliveAck A");
    let ack_a = VoicePacket::decode(&buf[..n_a]).unwrap();
    assert_eq!(ack_a.kind, VoicePacketKind::KeepaliveAck);
    assert_eq!(ack_a.keepalive_ts_ms(), Some(12345));
    let rtt_ms = t0.elapsed().as_millis();

    let (n_b, _) = sock_b.recv_from(&mut buf).expect("UDP KeepaliveAck B");
    let ack_b = VoicePacket::decode(&buf[..n_b]).unwrap();
    assert_eq!(ack_b.kind, VoicePacketKind::KeepaliveAck);
    println!("Live Tailscale UDP Voice RTT to Mac mini: {rtt_ms} ms!");

    // Alice encodes real 440 Hz Opus frames -> sends over UDP to Mac mini -> Bob receives & decodes!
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
            speaker_id: 99999, // spoofed on purpose: server MUST overwrite with alice_spk!
            seq,
            flags: 1,
            payload: opus_bytes,
        };
        sock_a.send_to(&pkt.encode().unwrap(), &server_udp).unwrap();

        let (rn, _) = sock_b.recv_from(&mut buf).expect("Bob UDP audio recv");
        let recv_pkt = VoicePacket::decode(&buf[..rn]).unwrap();
        assert_eq!(recv_pkt.kind, VoicePacketKind::Audio);
        assert_eq!(recv_pkt.speaker_id, alice_spk, "server must enforce authoritative speaker_id");
        assert_eq!(recv_pkt.session_token, 0, "server must strip sender session_token");
        let out_pcm = dec.decode_i16(&recv_pkt.payload).unwrap();
        let (rms, _) = compute_rms_and_db(&out_pcm);
        if rms > max_rms {
            max_rms = rms;
        }
        decoded_frames += 1;
    }
    assert_eq!(decoded_frames, 10);
    assert!(max_rms > 0.1, "decoded Opus voice frame should carry audible 440Hz energy (got rms={max_rms})");
    println!("Live Opus UDP voice relay verified: {decoded_frames}/10 frames decoded cleanly (max_rms={max_rms:.3})!");

    // Leave voice & cleanup clip on Mac mini
    alice_ws.send_event(ClientEvent::LeaveVoice).unwrap();
    bob_ws.send_event(ClientEvent::LeaveVoice).unwrap();
    alice_ws.close();
    bob_ws.close();

    alice_client.delete_clip(&clip.id).await.expect("delete test clip");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    println!("=== LIVE MAC MINI E2E PASSED 100%! (test users: {alice_user}, {bob_user}) ===");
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
    assert!(ok, "did not receive Authenticated event");
}

async fn wait_voice_joined(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<WsIncoming>,
) -> (u32, u64, u16) {
    timeout(Duration::from_secs(5), async {
        while let Some(msg) = rx.recv().await {
            if let WsIncoming::Event(ServerEvent::VoiceJoined {
                speaker_id,
                udp_token,
                udp_voice_port,
                ..
            }) = msg
            {
                return (speaker_id, udp_token, udp_voice_port);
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
