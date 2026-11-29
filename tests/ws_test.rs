//! Integration test for the live WebSocket stream.

mod common;

use std::{net::SocketAddr, time::Duration};

use common::{cleanup_db, temp_db_url, test_app, test_db, test_server};
use futures_util::StreamExt;
use openvpn_status_rust::{config::Config, web::build_router};
use tokio::net::TcpListener;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn websocket_receives_broadcast_messages() {
    let url = temp_db_url();
    let db = test_db().await;
    let app = test_app(Config::default(), vec![test_server(0, "A", true)], db);
    let tx = app.tx.clone();
    let router = build_router(app.state.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/live"))
        .await
        .expect("websocket upgrade");

    let payload = r#"{"kind":"server","server":0,"online":true}"#;
    tx.send(payload.to_string()).unwrap();

    let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("timed out waiting for broadcast")
        .expect("stream ended")
        .expect("ws error");
    assert_eq!(msg.into_text().unwrap(), payload);

    cleanup_db(&url);
}
