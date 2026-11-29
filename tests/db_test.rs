//! Integration tests for the SQLite event store.

mod common;

use common::{cleanup_db, now, temp_db_url, test_db};
use openvpn_status_rust::db::NewEvent;

fn ev(node: &str, event: &str, ts: i64, pub_addr: Option<&str>) -> NewEvent {
    NewEvent {
        timestamp: ts,
        server: 0,
        node: node.to_string(),
        event: event.to_string(),
        vpn: Some("10.8.0.2".to_string()),
        pub_addr: pub_addr.map(str::to_string),
        country_code: Some("DE".to_string()),
        country_name: Some("Germany".to_string()),
    }
}

#[tokio::test]
async fn insert_then_count_and_page() {
    let url = temp_db_url();
    let db = test_db().await;
    let t = now();
    db.log(&ev("a", "connect", t, Some("1.1.1.1")), 60)
        .await
        .unwrap();
    db.log(&ev("b", "connect", t, Some("2.2.2.2")), 60)
        .await
        .unwrap();
    db.log(&ev("a", "disconnect", t + 1, Some("1.1.1.1")), 60)
        .await
        .unwrap();

    assert_eq!(db.count(0, "").await.unwrap(), 3);
    let page = db.page(0, 1, 2, "").await.unwrap();
    assert_eq!(page.len(), 2, "page size honoured");
    assert_eq!(db.count(0, "a").await.unwrap(), 2, "search filters by node");

    cleanup_db(&url);
}

#[tokio::test]
async fn connect_after_disconnect_is_coalesced_into_reconnect() {
    let url = temp_db_url();
    let db = test_db().await;
    let t = now();
    db.log(&ev("c1", "disconnect", t, Some("1.1.1.1")), 60)
        .await
        .unwrap();
    let outcome = db
        .log(&ev("c1", "connect", t + 5, Some("1.1.1.1")), 60)
        .await
        .unwrap();
    assert_eq!(outcome, "reconnect");
    // The disconnect row was rewritten, not duplicated.
    assert_eq!(db.count(0, "c1").await.unwrap(), 1);
    let rows = db.page(0, 1, 10, "c1").await.unwrap();
    assert_eq!(rows[0].event, "reconnect");

    cleanup_db(&url);
}

#[tokio::test]
async fn same_node_different_pub_is_not_coalesced() {
    let url = temp_db_url();
    let db = test_db().await;
    let t = now();
    db.log(&ev("c1", "disconnect", t, Some("1.1.1.1")), 60)
        .await
        .unwrap();
    // Same node, different public IP -> distinct client, no reconnect rewrite.
    let outcome = db
        .log(&ev("c1", "connect", t + 5, Some("9.9.9.9")), 60)
        .await
        .unwrap();
    assert_eq!(outcome, "connect");
    assert_eq!(db.count(0, "c1").await.unwrap(), 2);

    cleanup_db(&url);
}

#[tokio::test]
async fn search_escapes_like_wildcards() {
    let url = temp_db_url();
    let db = test_db().await;
    let t = now();
    db.log(&ev("plain", "connect", t, Some("1.1.1.1")), 60)
        .await
        .unwrap();
    db.log(&ev("weird%name", "connect", t, Some("2.2.2.2")), 60)
        .await
        .unwrap();

    // A bare % must be treated literally, not as "match everything".
    assert_eq!(
        db.count(0, "%").await.unwrap(),
        1,
        "only the node containing %"
    );
    assert_eq!(db.count(0, "plain").await.unwrap(), 1);
    assert_eq!(db.count(0, "nomatch").await.unwrap(), 0);

    cleanup_db(&url);
}

#[tokio::test]
async fn export_returns_all_matching_rows() {
    let url = temp_db_url();
    let db = test_db().await;
    let t = now();
    for i in 0..5 {
        db.log(&ev(&format!("n{i}"), "connect", t + i, Some("1.1.1.1")), 60)
            .await
            .unwrap();
    }
    let rows = db.export(0, "", 100).await.unwrap();
    assert_eq!(rows.len(), 5);
    let limited = db.export(0, "", 2).await.unwrap();
    assert_eq!(limited.len(), 2, "export limit honoured");

    cleanup_db(&url);
}

#[tokio::test]
async fn prune_removes_old_events() {
    let url = temp_db_url();
    let db = test_db().await;
    let old = now() - 10 * 86_400;
    db.log(&ev("old", "connect", old, Some("1.1.1.1")), 60)
        .await
        .unwrap();
    db.log(&ev("new", "connect", now(), Some("2.2.2.2")), 60)
        .await
        .unwrap();

    let removed = db.prune(1).await.unwrap();
    assert!(removed >= 1, "old event pruned");
    assert_eq!(db.count(0, "old").await.unwrap(), 0);
    assert_eq!(db.count(0, "new").await.unwrap(), 1);

    cleanup_db(&url);
}
