use std::net::SocketAddr;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into()))
        .init();
    let host = donghuaku::env("APP_HOST", "127.0.0.1");
    let port = donghuaku::env("APP_PORT", "3000")
        .parse::<u16>()
        .expect("invalid APP_PORT");
    let listener = tokio::net::TcpListener::bind((host.as_str(), port))
        .await
        .expect("bind failed");
    let app = donghuaku::app(donghuaku::provider::configured());
    let bound_port = listener.local_addr().unwrap().port();
    tracing::info!(host, port = u64::from(bound_port), "DonghuaKu");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown())
    .await
    .unwrap();
}

async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).unwrap();
        tokio::select! {
            _ = term.recv() => (),
            _ = tokio::signal::ctrl_c() => (),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await.unwrap();
}
