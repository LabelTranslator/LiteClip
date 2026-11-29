use std::sync::Arc;

use bytes::Bytes;
use liteclip_protocol::{VoicePacket, VoicePacketKind};
use tokio::sync::watch;
use tracing::{trace, warn};

use crate::state::{AppState, VoiceFanoutTargets, WsOut};

async fn fanout_audio(state: &AppState, targets: VoiceFanoutTargets, mut pkt: VoicePacket) {
    if targets.udp_targets.is_empty() && targets.ws_targets.is_empty() {
        return;
    }

    pkt.kind = VoicePacketKind::Audio;
    pkt.session_token = 0;
    pkt.speaker_id = targets.speaker_id;

    let Ok(encoded) = pkt.encode() else {
        return;
    };
    let bytes = Bytes::from(encoded);

    for addr in targets.udp_targets {
        if let Err(err) = state.udp_socket.send_to(&bytes, addr).await {
            trace!("udp send_to {addr} failed: {err}");
        }
    }
    for tx in targets.ws_targets {
        let _ = tx.try_send(WsOut::Binary(bytes.clone()));
    }
}

pub async fn run_udp_voice_relay(state: Arc<AppState>, mut shutdown_rx: watch::Receiver<bool>) {
    let mut buf = [0u8; 2048];
    loop {
        let recv_res = tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            res = state.udp_socket.recv_from(&mut buf) => res,
        };

        let (len, src_addr) = match recv_res {
            Ok(v) => v,
            Err(err) => {
                // On Windows, ICMP Port Unreachable can surface as ConnectionReset on UDP sockets.
                if err.kind() == std::io::ErrorKind::ConnectionReset {
                    continue;
                }
                warn!("udp recv_from error: {err}");
                continue;
            }
        };

        let Ok(pkt) = VoicePacket::decode(&buf[..len]) else {
            trace!("dropping malformed udp voice packet ({len} bytes) from {src_addr}");
            continue;
        };

        match pkt.kind {
            VoicePacketKind::Keepalive => {
                if let Some(speaker_id) = state.voice_hub.touch_udp(pkt.session_token, src_addr) {
                    let ack = VoicePacket {
                        kind: VoicePacketKind::KeepaliveAck,
                        session_token: 0,
                        speaker_id,
                        seq: pkt.seq,
                        flags: 0,
                        payload: pkt.payload,
                    };
                    if let Ok(encoded) = ack.encode() {
                        let _ = state.udp_socket.send_to(&encoded, src_addr).await;
                    }
                }
            }
            VoicePacketKind::Audio => {
                if let Some(targets) = state
                    .voice_hub
                    .prepare_udp_fanout(pkt.session_token, src_addr)
                {
                    fanout_audio(&state, targets, pkt).await;
                }
            }
            VoicePacketKind::KeepaliveAck => {}
        }
    }
}

pub async fn handle_ws_voice_packet(state: &AppState, conn_id: u64, raw: &[u8]) {
    let Ok(pkt) = VoicePacket::decode(raw) else {
        trace!("dropping malformed ws binary voice packet ({} bytes)", raw.len());
        return;
    };

    match pkt.kind {
        VoicePacketKind::Keepalive => {
            if let Some((speaker_id, ws_tx)) = state.voice_hub.touch_ws_keepalive(conn_id) {
                let ack = VoicePacket {
                    kind: VoicePacketKind::KeepaliveAck,
                    session_token: 0,
                    speaker_id,
                    seq: pkt.seq,
                    flags: 0,
                    payload: pkt.payload,
                };
                if let Ok(encoded) = ack.encode() {
                    let _ = ws_tx.try_send(WsOut::Binary(Bytes::from(encoded)));
                }
            }
        }
        VoicePacketKind::Audio => {
            if let Some(targets) = state.voice_hub.prepare_ws_fanout(conn_id) {
                fanout_audio(state, targets, pkt).await;
            }
        }
        VoicePacketKind::KeepaliveAck => {}
    }
}
