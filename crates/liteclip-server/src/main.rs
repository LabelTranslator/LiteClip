use anyhow::Result;
use liteclip_server::{ServerConfig, start_server};
use tracing::info;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("liteclip_server=info,tower_http=info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let cfg = ServerConfig::from_env()?;
    info!(
        http_addr = %cfg.http_addr,
        udp_addr = %cfg.udp_addr,
        data_dir = %cfg.data_dir.display(),
        "starting liteclip-server"
    );

    let server = start_server(cfg).await?;
    info!(
        http = %format!("http://{}", server.http_addr),
        udp = %server.udp_addr,
        "liteclip-server ready"
    );

    shutdown_signal().await;
    info!("shutdown signal received, stopping liteclip-server");
    server.shutdown().await;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
