//! Integration tests for the HTTP API, auth, security headers and static assets.

mod common;

use std::net::SocketAddr;

use axum::{
    body::Body,
    http::{header, Request, StatusCode},
    Router,
};
use common::{
    basic_auth, cleanup_db, inject_connect_info, now, test_app, test_db, test_server, TestApp,
};
use openvpn_status_rust::{config::Config, db::NewEvent, web::build_router};
use tower::ServiceExt;

fn get(uri: &str) -> Request<Body> {
    Request::builder().uri(uri).body(Body::empty()).unwrap()
}
fn get_auth(uri: &str, user: &str, pass: &str) -> Request<Body> {
    Request::builder()
        .uri(uri)
        .header(header::AUTHORIZATION, basic_auth(user, pass))
        .body(Body::empty())
        .unwrap()
}
fn post(uri: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .body(Body::empty())
        .unwrap()
}

async fn send(app: &Router, mut req: Request<Body>) -> (StatusCode, header::HeaderMap, Vec<u8>) {
    inject_connect_info(&mut req);
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, headers, bytes.to_vec())
}

fn body_str(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn app_with_one_online_server() -> (Router, TestApp, String) {
    let url = common::temp_db_url();
    let db = test_db().await;
    let app = test_app(
        Config::default(),
        vec![test_server(0, "Server A", true)],
        db,
    );
    let router = build_router(app.state.clone());
    (router, app, url)
}

#[tokio::test]
async fn healthz_is_open_and_ok() {
    let (router, _app, url) = app_with_one_online_server().await;
    let (status, _h, body) = send(&router, get("/healthz")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_str(&body), "ok");
    cleanup_db(&url);
}

#[tokio::test]
async fn security_headers_present_on_every_response() {
    let (router, _app, url) = app_with_one_online_server().await;
    let (_s, h, _b) = send(&router, get("/healthz")).await;
    assert_eq!(h.get("x-content-type-options").unwrap(), "nosniff");
    assert_eq!(h.get("x-frame-options").unwrap(), "DENY");
    assert_eq!(
        h.get("referrer-policy").unwrap(),
        "strict-origin-when-cross-origin"
    );
    let csp = h.get("content-security-policy").unwrap().to_str().unwrap();
    assert!(csp.contains("default-src 'self'"));
    assert!(
        csp.contains("https://tile.openstreetmap.org"),
        "tile host allowed: {csp}"
    );
    cleanup_db(&url);
}

#[tokio::test]
async fn index_and_assets_have_correct_types_and_cache() {
    let (router, _app, url) = app_with_one_online_server().await;

    let (s, h, b) = send(&router, get("/")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h.get(header::CONTENT_TYPE).unwrap(), "text/html");
    assert_eq!(h.get(header::CACHE_CONTROL).unwrap(), "no-cache");
    assert!(body_str(&b).contains("OpenVPN Status"));

    let (s, h, _b) = send(&router, get("/app.js")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        h.get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=3600"
    );

    cleanup_db(&url);
}

#[tokio::test]
async fn unknown_paths_return_404() {
    let (router, _app, url) = app_with_one_online_server().await;
    assert_eq!(
        send(&router, get("/does-not-exist")).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(&router, get("/api/servers/99/clients")).await.0,
        StatusCode::NOT_FOUND
    );
    cleanup_db(&url);
}

#[tokio::test]
async fn config_and_time_endpoints() {
    let (router, _app, url) = app_with_one_online_server().await;

    let (s, _h, b) = send(&router, get("/api/config")).await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert!(v["map_tile_url"]
        .as_str()
        .unwrap()
        .contains("openstreetmap"));

    let (s, _h, b) = send(&router, get("/api/time")).await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert!(v["time"].as_i64().unwrap() > 0);

    cleanup_db(&url);
}

#[tokio::test]
async fn servers_listing_reports_online_and_counts() {
    let (router, _app, url) = app_with_one_online_server().await;
    let (s, _h, b) = send(&router, get("/api/servers")).await;
    assert_eq!(s, StatusCode::OK);
    let list: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["name"], "Server A");
    assert_eq!(list[0]["online"], true);
    assert_eq!(list[0]["clients"], 0);
    cleanup_db(&url);
}

#[tokio::test]
async fn clients_and_history_are_empty_arrays() {
    let (router, _app, url) = app_with_one_online_server().await;
    let (s, _h, b) = send(&router, get("/api/servers/0/clients")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&b).unwrap(),
        serde_json::json!([])
    );
    let (s, _h, b) = send(&router, get("/api/servers/0/history")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&b).unwrap(),
        serde_json::json!([])
    );
    cleanup_db(&url);
}

#[tokio::test]
async fn events_endpoint_paginates_and_searches() {
    let url = common::temp_db_url();
    let db = test_db().await;
    let t = now();
    for i in 0..3 {
        db.log(
            &NewEvent {
                timestamp: t + i,
                server: 0,
                node: format!("node{i}"),
                event: "connect".into(),
                vpn: Some("10.8.0.2".into()),
                pub_addr: Some("1.1.1.1".into()),
                country_code: None,
                country_name: None,
            },
            60,
        )
        .await
        .unwrap();
    }
    let app = test_app(Config::default(), vec![test_server(0, "A", true)], db);
    let router = build_router(app.state.clone());

    let (s, _h, b) = send(&router, get("/api/servers/0/events?page=1&size=2")).await;
    assert_eq!(s, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["total"], 3);
    assert_eq!(v["items"].as_array().unwrap().len(), 2);

    let (_s, _h, b) = send(&router, get("/api/servers/0/events?search=node1")).await;
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["total"], 1);

    cleanup_db(&url);
}

#[tokio::test]
async fn export_returns_csv_and_json_attachments() {
    let url = common::temp_db_url();
    let db = test_db().await;
    db.log(
        &NewEvent {
            timestamp: now(),
            server: 0,
            node: "=evil()".into(),
            event: "connect".into(),
            vpn: Some("10.8.0.2".into()),
            pub_addr: Some("1.1.1.1".into()),
            country_code: None,
            country_name: None,
        },
        60,
    )
    .await
    .unwrap();
    let app = test_app(Config::default(), vec![test_server(0, "A", true)], db);
    let router = build_router(app.state.clone());

    let (s, h, b) = send(&router, get("/api/servers/0/events/export?format=csv")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        h.get(header::CONTENT_TYPE).unwrap(),
        "text/csv; charset=utf-8"
    );
    assert!(h
        .get(header::CONTENT_DISPOSITION)
        .unwrap()
        .to_str()
        .unwrap()
        .contains("attachment"));
    let csv = body_str(&b);
    assert!(csv.starts_with("timestamp,server,node"));
    assert!(
        csv.contains("'=evil()"),
        "formula injection neutralised: {csv}"
    );

    let (s, h, _b) = send(&router, get("/api/servers/0/events/export?format=json")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h.get(header::CONTENT_TYPE).unwrap(), "application/json");

    cleanup_db(&url);
}

#[tokio::test]
async fn offline_server_rejects_disconnect_and_refresh() {
    let url = common::temp_db_url();
    let db = test_db().await;
    let app = test_app(Config::default(), vec![test_server(0, "A", false)], db);
    let router = build_router(app.state.clone());

    assert_eq!(
        send(&router, post("/api/servers/0/clients/1/disconnect"))
            .await
            .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        send(&router, post("/api/servers/0/refresh")).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    cleanup_db(&url);
}

#[tokio::test]
async fn metrics_endpoint_renders_prometheus_text() {
    let (router, _app, url) = app_with_one_online_server().await;
    let (s, h, b) = send(&router, get("/metrics")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        h.get(header::CONTENT_TYPE).unwrap(),
        "text/plain; version=0.0.4"
    );
    let text = body_str(&b);
    assert!(text.contains("openvpn_status_build_info"));
    assert!(text.contains("openvpn_status_server_online{server=\"0\",name=\"Server A\"}"));
    cleanup_db(&url);
}

fn auth_config() -> Config {
    Config {
        username: Some("admin".into()),
        password: Some("secret".into()),
        ..Default::default()
    }
}

#[tokio::test]
async fn auth_required_when_configured() {
    let url = common::temp_db_url();
    let db = test_db().await;
    let app = test_app(auth_config(), vec![test_server(0, "A", true)], db);
    let router = build_router(app.state.clone());

    // healthz stays open.
    assert_eq!(send(&router, get("/healthz")).await.0, StatusCode::OK);

    // Protected endpoints require credentials.
    let (s, h, _b) = send(&router, get("/api/config")).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert!(h.get(header::WWW_AUTHENTICATE).is_some());

    // Metrics is now gated too.
    assert_eq!(
        send(&router, get("/metrics")).await.0,
        StatusCode::UNAUTHORIZED
    );

    // Wrong credentials rejected.
    assert_eq!(
        send(&router, get_auth("/api/config", "admin", "nope"))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );

    // Correct credentials accepted.
    assert_eq!(
        send(&router, get_auth("/api/config", "admin", "secret"))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        send(&router, get_auth("/metrics", "admin", "secret"))
            .await
            .0,
        StatusCode::OK
    );

    cleanup_db(&url);
}

#[tokio::test]
async fn repeated_failures_trigger_lockout() {
    let url = common::temp_db_url();
    let db = test_db().await;
    let app = test_app(auth_config(), vec![test_server(0, "A", true)], db);
    let router = build_router(app.state.clone());

    for _ in 0..5 {
        assert_eq!(
            send(&router, get_auth("/api/config", "admin", "bad"))
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
    }
    // 6th attempt (even with correct creds) is locked out.
    assert_eq!(
        send(&router, get_auth("/api/config", "admin", "bad"))
            .await
            .0,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        send(&router, get_auth("/api/config", "admin", "secret"))
            .await
            .0,
        StatusCode::TOO_MANY_REQUESTS
    );

    cleanup_db(&url);
}

#[test]
fn connect_info_injection_is_wired() {
    // Sanity check that the helper compiles and yields a socket addr.
    let mut req = get("/");
    inject_connect_info(&mut req);
    let ci = req
        .extensions()
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
        .expect("connect info present");
    assert!(ci.0.ip().is_loopback());
}
