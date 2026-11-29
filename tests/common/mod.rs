//! Shared helpers for the integration tests.

#![allow(dead_code)]

use std::{
    collections::VecDeque,
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, AtomicI64, AtomicU64},
        Arc, Mutex,
    },
    time::{SystemTime, UNIX_EPOCH},
};

use openvpn_status_rust::{
    config::Config,
    db::EventStore,
    metrics::Metrics,
    state::{AppState, ClientEntry, ServerState},
};
use tokio::sync::{broadcast, mpsc, RwLock};

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// A unique on-disk SQLite URL (a shared `:memory:` DB would give each pooled
/// connection its own private database, so tests use a temp file).
pub fn temp_db_url() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path =
        std::env::temp_dir().join(format!("ovpn-test-{}-{}.sqlite", std::process::id(), nanos));
    format!("sqlite://{}", path.display())
}

pub async fn test_db() -> EventStore {
    EventStore::init(&temp_db_url())
        .await
        .expect("init test db")
}

/// Remove the temp DB and its WAL/SHM sidecars.
pub fn cleanup_db(url: &str) {
    let path = url.strip_prefix("sqlite://").unwrap_or(url);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{path}{suffix}"));
    }
}

pub fn test_server(id: usize, name: &str, online: bool) -> Arc<ServerState> {
    let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
    Arc::new(ServerState {
        id,
        name: name.to_string(),
        host: "127.0.0.1".to_string(),
        man_port: 7656,
        entries: RwLock::new(Vec::<ClientEntry>::new()),
        online: AtomicBool::new(online),
        cmd_tx,
        connects: AtomicU64::new(0),
        disconnects: AtomicU64::new(0),
        latency_ms: AtomicU64::new(0),
        last_poll: AtomicI64::new(0),
        history: Mutex::new(VecDeque::new()),
    })
}

pub struct TestApp {
    pub state: Arc<AppState>,
    pub tx: broadcast::Sender<String>,
}

pub fn test_app(config: Config, servers: Vec<Arc<ServerState>>, db: EventStore) -> TestApp {
    let (tx, _rx) = broadcast::channel::<String>(256);
    let state = Arc::new(AppState {
        config: Arc::new(config),
        servers,
        db,
        geo: None,
        metrics: Arc::new(Metrics::default()),
        tx: tx.clone(),
    });
    TestApp { state, tx }
}

/// A request with `ConnectInfo` injected so `auth_mw`'s extractor succeeds under
/// `oneshot` (which, unlike a real server, has no socket to derive it from).
pub fn inject_connect_info(req: &mut axum::http::Request<axum::body::Body>) {
    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
    req.extensions_mut()
        .insert(axum::extract::ConnectInfo(addr));
}

pub fn basic_auth(user: &str, pass: &str) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    format!("Basic {}", STANDARD.encode(format!("{user}:{pass}")))
}
