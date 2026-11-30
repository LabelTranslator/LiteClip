pub mod db;
pub mod routes;
pub mod state;
pub mod voice_relay;
pub mod ws;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{error, info};

use crate::db::Database;
use crate::state::AppState;

pub use crate::state::ServerConfig;

pub struct RunningServer {
    pub http_addr: SocketAddr,
    pub udp_addr: SocketAddr,
    shutdown_tx: Option<watch::Sender<bool>>,
    http_task: Option<JoinHandle<()>>,
    udp_task: Option<JoinHandle<()>>,
}

impl RunningServer {
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        if let Some(mut udp_task) = self.udp_task.take() {
            tokio::select! {
                _ = &mut udp_task => {},
                _ = tokio::time::sleep(Duration::from_secs(2)) => {
                    udp_task.abort();
                }
            }
        }
        if let Some(mut http_task) = self.http_task.take() {
            tokio::select! {
                _ = &mut http_task => {},
                _ = tokio::time::sleep(Duration::from_secs(2)) => {
                    http_task.abort();
                }
            }
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        if let Some(h) = self.http_task.take() {
            h.abort();
        }
        if let Some(h) = self.udp_task.take() {
            h.abort();
        }
    }
}

pub async fn start_server(cfg: ServerConfig) -> Result<RunningServer> {
    tokio::fs::create_dir_all(&cfg.data_dir)
        .await
        .with_context(|| format!("failed to create data_dir {}", cfg.data_dir.display()))?;
    tokio::fs::create_dir_all(cfg.data_dir.join("clips")).await?;
    tokio::fs::create_dir_all(cfg.data_dir.join("thumbs")).await?;
    tokio::fs::create_dir_all(cfg.data_dir.join("attachments")).await?;
    tokio::fs::create_dir_all(cfg.data_dir.join("avatars")).await?;

    let db_path = cfg.data_dir.join("liteclip.db");
    let db = Database::open(&db_path)?;

    let tcp_listener = TcpListener::bind(cfg.http_addr)
        .await
        .with_context(|| format!("failed to bind HTTP listener on {}", cfg.http_addr))?;
    let http_addr = tcp_listener.local_addr()?;

    let udp_socket = Arc::new(
        UdpSocket::bind(cfg.udp_addr)
            .await
            .with_context(|| format!("failed to bind UDP voice socket on {}", cfg.udp_addr))?,
    );
    let udp_addr = udp_socket.local_addr()?;

    let state = AppState::new(db, cfg.data_dir, udp_socket, udp_addr.port());
    let router = routes::build_router(state.clone());

    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let udp_state = state.clone();
    let udp_shutdown = shutdown_rx.clone();
    let udp_task = tokio::spawn(async move {
        voice_relay::run_udp_voice_relay(udp_state, udp_shutdown).await;
    });

    let mut http_shutdown = shutdown_rx;
    let http_task = tokio::spawn(async move {
        let serve = axum::serve(tcp_listener, router).with_graceful_shutdown(async move {
            loop {
                if *http_shutdown.borrow() {
                    break;
                }
                if http_shutdown.changed().await.is_err() {
                    break;
                }
            }
        });
        if let Err(err) = serve.await {
            error!("HTTP server exited with error: {err:#}");
        }
    });

    info!(
        %http_addr,
        %udp_addr,
        "liteclip-server listening"
    );

    Ok(RunningServer {
        http_addr,
        udp_addr,
        shutdown_tx: Some(shutdown_tx),
        http_task: Some(http_task),
        udp_task: Some(udp_task),
    })
}
