use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::response::IntoResponse;
use futures_util::{SinkExt, StreamExt};
use liteclip_protocol::{ChannelKind, ClientEvent, ServerEvent};
use serde::Deserialize;
use tokio::sync::mpsc;
use tracing::{debug, trace};

use crate::db::UserRow;
use crate::state::{AppState, VoiceJoinParams, WsOut};
use crate::voice_relay;

const AUTH_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Deserialize)]
pub struct WsQuery {
    pub token: Option<String>,
}

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    Query(query): Query<WsQuery>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, state, query.token))
}

async fn send_direct_error(
    ws_sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    message: impl Into<String>,
) {
    let ev = ServerEvent::Error {
        message: message.into(),
    };
    if let Ok(json) = serde_json::to_string(&ev) {
        let _ = ws_sink.send(Message::Text(json.into())).await;
    }
    let _ = ws_sink.send(Message::Close(None)).await;
}

async fn authenticate_socket(
    state: &AppState,
    query_token: Option<String>,
    ws_sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    ws_stream: &mut futures_util::stream::SplitStream<WebSocket>,
) -> Option<UserRow> {
    if let Some(tok) = query_token.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) {
        return match state.db.get_user_by_token(&tok) {
            Ok(Some(user)) => Some(user),
            _ => {
                send_direct_error(ws_sink, "Invalid authentication token").await;
                None
            }
        };
    }

    let auth_fut = async {
        while let Some(item) = ws_stream.next().await {
            match item {
                Ok(Message::Text(text)) => {
                    let ev: ClientEvent = match serde_json::from_str(&text) {
                        Ok(e) => e,
                        Err(_) => {
                            send_direct_error(ws_sink, "Invalid authentication payload").await;
                            return None;
                        }
                    };
                    match ev {
                        ClientEvent::Authenticate { token } => {
                            match state.db.get_user_by_token(token.trim()) {
                                Ok(Some(user)) => return Some(user),
                                _ => {
                                    send_direct_error(ws_sink, "Invalid authentication token").await;
                                    return None;
                                }
                            }
                        }
                        _ => {
                            send_direct_error(ws_sink, "First event must be authenticate").await;
                            return None;
                        }
                    }
                }
                Ok(Message::Ping(_) | Message::Pong(_)) => continue,
                Ok(Message::Binary(_)) => {
                    send_direct_error(ws_sink, "Authenticate before sending binary frames").await;
                    return None;
                }
                Ok(Message::Close(_)) | Err(_) => return None,
            }
        }
        None
    };

    match tokio::time::timeout(AUTH_TIMEOUT, auth_fut).await {
        Ok(res) => res,
        Err(_) => {
            send_direct_error(ws_sink, "Authentication timeout").await;
            None
        }
    }
}

async fn handle_socket(socket: WebSocket, state: Arc<AppState>, query_token: Option<String>) {
    let (mut ws_sink, mut ws_stream) = socket.split();

    let Some(user) = authenticate_socket(&state, query_token, &mut ws_sink, &mut ws_stream).await
    else {
        return;
    };

    let conn_id = state.next_conn_id();
    let (out_tx, mut out_rx) = mpsc::channel::<WsOut>(512);

    let writer_task = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            let ws_msg = match msg {
                WsOut::Text(s) => Message::Text(s.into()),
                WsOut::Binary(b) => Message::Binary(b),
            };
            if ws_sink.send(ws_msg).await.is_err() {
                break;
            }
        }
    });

    let went_online = state.ws_hub.register(conn_id, user.id.clone(), out_tx.clone());
    debug!(conn_id, user_id = %user.id, username = %user.username, "ws authenticated");

    state.ws_hub.send_to_conn(
        conn_id,
        &ServerEvent::Authenticated {
            user_id: user.id.clone(),
            username: user.username.clone(),
            display_name: user.display_name.clone(),
            udp_voice_port: state.udp_voice_port,
        },
    );

    let accessible_channels = state
        .db
        .get_accessible_voice_channel_ids(&user.id)
        .unwrap_or_default();
    let rooms = state.voice_hub.snapshot_for_channels(&accessible_channels);
    state
        .ws_hub
        .send_to_conn(conn_id, &ServerEvent::VoiceStateSnapshot { rooms });

    if went_online {
        state.broadcast_presence(&user.id, true);
    }

    while let Some(item) = ws_stream.next().await {
        match item {
            Ok(Message::Text(text)) => {
                match serde_json::from_str::<ClientEvent>(&text) {
                    Ok(event) => {
                        handle_client_event(&state, conn_id, &user.id, &out_tx, event);
                    }
                    Err(err) => {
                        trace!(conn_id, "invalid ws json: {err}");
                        state.ws_hub.send_to_conn(
                            conn_id,
                            &ServerEvent::Error {
                                message: format!("Invalid event: {err}"),
                            },
                        );
                    }
                }
            }
            Ok(Message::Binary(bytes)) => {
                voice_relay::handle_ws_voice_packet(&state, conn_id, &bytes).await;
            }
            Ok(Message::Ping(_) | Message::Pong(_)) => {}
            Ok(Message::Close(_)) | Err(_) => break,
        }
    }

    // Disconnect cleanup: remove from voice room, update presence if offline.
    if let Some(left) = state.voice_hub.leave_by_conn(conn_id) {
        let ev = ServerEvent::VoiceUserLeft {
            channel_id: left.channel_id.clone(),
            user_id: left.user_id,
            speaker_id: left.speaker_id,
        };
        state.broadcast_to_channel(&left.channel_id, &ev, None);
    }

    if let Some((uid, went_offline)) = state.ws_hub.unregister(conn_id) {
        debug!(conn_id, user_id = %uid, went_offline, "ws disconnected");
        if went_offline {
            state.broadcast_presence(&uid, false);
        }
    }

    drop(out_tx);
    writer_task.abort();
}

fn handle_client_event(
    state: &AppState,
    conn_id: u64,
    user_id: &str,
    out_tx: &mpsc::Sender<WsOut>,
    event: ClientEvent,
) {
    match event {
        ClientEvent::Authenticate { .. } => {}

        ClientEvent::SubscribeSquad { squad_id } => {
            match state.db.is_squad_member(&squad_id, user_id) {
                Ok(true) => {
                    if let Ok(channels) = state.db.list_squad_channels(&squad_id) {
                        let voice_ids: Vec<String> = channels
                            .into_iter()
                            .filter(|c| c.kind == ChannelKind::Voice)
                            .map(|c| c.id)
                            .collect();
                        let rooms = state.voice_hub.snapshot_for_channels(&voice_ids);
                        state
                            .ws_hub
                            .send_to_conn(conn_id, &ServerEvent::VoiceStateSnapshot { rooms });
                    }
                }
                _ => {
                    state.ws_hub.send_to_conn(
                        conn_id,
                        &ServerEvent::Error {
                            message: "Not a member of that squad".into(),
                        },
                    );
                }
            }
        }

        ClientEvent::SendMessage {
            channel_id,
            content,
            clip_id,
            attachment_id,
            reply_to_id,
        } => {
            if let Err(err) = state.db.user_has_channel_access(&channel_id, user_id) {
                send_db_err(state, conn_id, err);
                return;
            }
            let trimmed = content.trim();
            if trimmed.is_empty() && clip_id.is_none() && attachment_id.is_none() {
                state.ws_hub.send_to_conn(
                    conn_id,
                    &ServerEvent::Error {
                        message: "Message cannot be empty".into(),
                    },
                );
                return;
            }
            if trimmed.len() > 4000 {
                state.ws_hub.send_to_conn(
                    conn_id,
                    &ServerEvent::Error {
                        message: "Message too long".into(),
                    },
                );
                return;
            }
            match state.db.create_message(
                &channel_id,
                user_id,
                trimmed,
                clip_id.as_deref(),
                attachment_id.as_deref(),
                reply_to_id.as_deref(),
            ) {
                Ok(message) => {
                    state.broadcast_to_channel(
                        &channel_id,
                        &ServerEvent::MessageCreated { message },
                        None,
                    );
                }
                Err(err) => send_db_err(state, conn_id, err),
            }
        }

        ClientEvent::Typing { channel_id } => {
            if state.db.user_has_channel_access(&channel_id, user_id).is_err() {
                return;
            }
            let display_name = state
                .db
                .get_user_by_id(user_id)
                .ok()
                .flatten()
                .map(|u| u.display_name)
                .unwrap_or_default();
            state.broadcast_to_channel(
                &channel_id,
                &ServerEvent::Typing {
                    channel_id: channel_id.clone(),
                    user_id: user_id.to_string(),
                    display_name,
                },
                Some(conn_id),
            );
        }

        ClientEvent::JoinVoice {
            channel_id,
            muted,
            deafened,
        } => {
            let channel = match state.db.user_has_channel_access(&channel_id, user_id) {
                Ok(ch) => ch,
                Err(err) => {
                    send_db_err(state, conn_id, err);
                    return;
                }
            };
            if !matches!(
                channel.kind,
                ChannelKind::Voice | ChannelKind::Dm | ChannelKind::GroupDm
            ) {
                state.ws_hub.send_to_conn(
                    conn_id,
                    &ServerEvent::Error {
                        message: "Channel does not support voice".into(),
                    },
                );
                return;
            }
            let Ok(Some(fresh_user)) = state.db.get_user_by_id(user_id) else {
                return;
            };
            let caller_pub = fresh_user.clone().into_public(true);
            let is_dm_call = matches!(channel.kind, ChannelKind::Dm | ChannelKind::GroupDm);
            let is_group = channel.kind == ChannelKind::GroupDm;
            let ch_name = channel.name.clone();

            let outcome = state.voice_hub.join_room(VoiceJoinParams {
                conn_id,
                channel_id: channel_id.clone(),
                squad_id: channel.squad_id,
                avatar_url: fresh_user.avatar_url(),
                user_id: fresh_user.id,
                username: fresh_user.username,
                display_name: fresh_user.display_name,
                avatar_color: fresh_user.avatar_color,
                muted,
                deafened,
                ws_tx: out_tx.clone(),
            });

            if let Some(prev) = outcome.left_previous {
                state.broadcast_to_channel(
                    &prev.channel_id,
                    &ServerEvent::VoiceUserLeft {
                        channel_id: prev.channel_id.clone(),
                        user_id: prev.user_id,
                        speaker_id: prev.speaker_id,
                    },
                    None,
                );
            }

            let is_new_call = is_dm_call && outcome.participants.len() == 1;

            state.ws_hub.send_to_conn(
                conn_id,
                &ServerEvent::VoiceJoined {
                    channel_id: channel_id.clone(),
                    speaker_id: outcome.speaker_id,
                    udp_token: outcome.udp_token,
                    udp_voice_port: state.udp_voice_port,
                    participants: outcome.participants,
                },
            );

            state.broadcast_to_channel(
                &channel_id,
                &ServerEvent::VoiceUserJoined {
                    channel_id: channel_id.clone(),
                    participant: outcome.participant,
                },
                Some(conn_id),
            );

            if is_new_call {
                let channel_name = if is_group && !ch_name.trim().is_empty() {
                    ch_name
                } else {
                    caller_pub.display_name.clone()
                };
                state.broadcast_incoming_call_filtered(
                    &channel_id,
                    user_id,
                    &ServerEvent::IncomingCall {
                        channel_id: channel_id.clone(),
                        channel_name,
                        is_group,
                        caller: caller_pub,
                    },
                    Some(conn_id),
                );
            }
        }

        ClientEvent::LeaveVoice => {
            if let Some(left) = state.voice_hub.leave_by_conn(conn_id) {
                state.broadcast_to_channel(
                    &left.channel_id,
                    &ServerEvent::VoiceUserLeft {
                        channel_id: left.channel_id.clone(),
                        user_id: left.user_id,
                        speaker_id: left.speaker_id,
                    },
                    None,
                );
            }
        }

        ClientEvent::DeclineCall { channel_id } => {
            if state.db.user_has_channel_access(&channel_id, user_id).is_err() {
                return;
            }
            let display_name = state
                .db
                .get_user_by_id(user_id)
                .ok()
                .flatten()
                .map(|u| u.display_name)
                .unwrap_or_default();
            state.broadcast_to_channel(
                &channel_id,
                &ServerEvent::CallDeclined {
                    channel_id: channel_id.clone(),
                    user_id: user_id.to_string(),
                    display_name,
                },
                Some(conn_id),
            );
        }

        ClientEvent::UpdateVoiceState {
            muted,
            deafened,
            speaking,
        } => {
            if let Some((channel_id, participant)) =
                state.voice_hub.update_state(conn_id, muted, deafened, speaking)
            {
                state.broadcast_to_channel(
                    &channel_id,
                    &ServerEvent::VoiceUserUpdated {
                        channel_id: channel_id.clone(),
                        participant,
                    },
                    None,
                );
            }
        }

        ClientEvent::UpdatePresence { status } => {
            state.ws_hub.set_status(user_id, &status);
            state.broadcast_presence(user_id, true);
        }

        ClientEvent::Ping { ts } => {
            state.ws_hub.send_to_conn(conn_id, &ServerEvent::Pong { ts });
        }
    }
}

fn send_db_err(state: &AppState, conn_id: u64, err: crate::db::DbError) {
    let message = match err {
        crate::db::DbError::NotFound(m) | crate::db::DbError::Forbidden(m) => m.to_string(),
        crate::db::DbError::Conflict(m) | crate::db::DbError::BadRequest(m) => m,
        crate::db::DbError::Internal(_) => "Internal server error".into(),
    };
    state
        .ws_hub
        .send_to_conn(conn_id, &ServerEvent::Error { message });
}
