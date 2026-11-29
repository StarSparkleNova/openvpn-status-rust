//! Integration tests for the `status 3` / byte-count parser.

use openvpn_status_rust::openvpn::StatusParser;

fn drive(
    parser: &mut StatusParser,
    dump: &str,
) -> Option<openvpn_status_rust::openvpn::StatusDiff> {
    let mut out = None;
    for line in dump.lines() {
        if let Some(d) = parser.handle_line(line) {
            out = Some(d);
        }
    }
    out
}

const HEADER: &str = "HEADER\tCLIENT_LIST\tCommon Name\tReal Address\tVirtual Address\tBytes Received\tBytes Sent\tConnected Since (time_t)\tUsername\tClient ID";

#[test]
fn ipv6_real_address_is_split_into_host_and_port() {
    let mut p = StatusParser::new(None);
    let dump = format!(
        "TITLE\tx\n{HEADER}\nCLIENT_LIST\tv6client\t[2001:db8::1]:1194\t10.8.0.9\t5\t6\t100\tUNDEF\t3\nEND"
    );
    let d = drive(&mut p, &dump).expect("diff");
    assert_eq!(d.snapshot.len(), 1);
    assert_eq!(d.snapshot[0].pub_addr, "[2001:db8::1]");
    assert_eq!(d.snapshot[0].port, "1194");
    assert_eq!(d.snapshot[0].cid, 3);
}

#[test]
fn undef_username_falls_back_to_common_name() {
    let mut p = StatusParser::new(None);
    let dump = format!(
        "TITLE\tx\n{HEADER}\nCLIENT_LIST\tAlice\t1.2.3.4:1194\t10.8.0.2\t1\t2\t100\tUNDEF\t1\nEND"
    );
    let d = drive(&mut p, &dump).expect("diff");
    assert_eq!(d.snapshot[0].node, "Alice");
}

#[test]
fn missing_client_id_defaults_to_zero() {
    let mut p = StatusParser::new(None);
    let dump = "TITLE\tx\n\
HEADER\tCLIENT_LIST\tCommon Name\tReal Address\tVirtual Address\tBytes Received\tBytes Sent\tConnected Since (time_t)\tClient ID\n\
CLIENT_LIST\tNoId\t1.2.3.4:1194\t10.8.0.2\t1\t2\t100\t\nEND";
    let d = drive(&mut p, dump).expect("diff");
    assert_eq!(d.snapshot.len(), 1);
    assert_eq!(d.snapshot[0].node, "NoId");
    assert_eq!(d.snapshot[0].cid, 0, "absent Client ID defaults to 0");
    // The entry is keyed by CN and carries cid 0, so a cid-0 update matches it.
    assert!(p.update_bytecount(0, 10, 20).is_some());
}

#[test]
fn comma_separated_values_are_trimmed() {
    let mut p = StatusParser::new(None);
    let dump = "TITLE,OpenVPN\n\
HEADER,CLIENT_LIST,Common Name,Real Address,Virtual Address,Bytes Received,Bytes Sent,Client ID\n\
CLIENT_LIST, client1 , 1.2.3.4:1194 , 10.8.0.2 , 10 , 20 , 7\nEND";
    let d = drive(&mut p, dump).expect("diff");
    let c = &d.snapshot[0];
    assert_eq!(c.node, "client1");
    assert_eq!(c.pub_addr, "1.2.3.4");
    assert_eq!(c.received, 10);
    assert_eq!(c.sent, 20);
}

#[test]
fn connect_disconnect_reconnect_is_detected_across_dumps() {
    let mut p = StatusParser::new(None);
    let one = format!(
        "TITLE\tx\n{HEADER}\nCLIENT_LIST\tc1\t1.1.1.1:1\t10.8.0.2\t1\t2\t100\tUNDEF\t1\nEND"
    );
    let none = format!("TITLE\tx\n{HEADER}\nEND");
    let two = format!(
        "TITLE\tx\n{HEADER}\nCLIENT_LIST\tc1\t1.1.1.1:1\t10.8.0.2\t3\t4\t300\tUNDEF\t1\nEND"
    );

    let d1 = drive(&mut p, &one).unwrap();
    assert_eq!(d1.connected.len(), 1);
    assert!(d1.disconnected.is_empty());

    let d2 = drive(&mut p, &none).unwrap();
    assert!(d2.connected.is_empty());
    assert_eq!(d2.disconnected.len(), 1);

    let d3 = drive(&mut p, &two).unwrap();
    assert_eq!(d3.connected.len(), 1);
    assert!(d3.disconnected.is_empty());
}

#[test]
fn netmask_inside_cidr_merges_routing_seen() {
    let mut p = StatusParser::new(openvpn_status_rust::openvpn::parse_netmask(&Some(
        "10.0.0.0/8".to_string(),
    )));
    let dump = "TITLE\tx\n\
HEADER\tCLIENT_LIST\tCommon Name\tReal Address\tVirtual Address\tConnected Since (time_t)\tClient ID\n\
CLIENT_LIST\tc1\t10.1.2.3:1194\t10.8.0.2\t100\t1\n\
HEADER\tROUTING_TABLE\tVirtual Address\tCommon Name\tReal Address\tLast Ref (time_t)\n\
ROUTING_TABLE\t10.8.0.2\tc1\t10.1.2.3:1194\t999\nEND";
    let d = drive(&mut p, dump).unwrap();
    assert_eq!(d.snapshot[0].seen, 999, "inside netmask -> seen merged");
}

#[test]
fn bytecount_updates_known_client_and_reports_ids() {
    let mut p = StatusParser::new(None);
    let dump = format!(
        "TITLE\tx\n{HEADER}\nCLIENT_LIST\tc1\t1.2.3.4:1194\t10.8.0.2\t1\t2\t100\tUNDEF\t7\nEND"
    );
    drive(&mut p, &dump);
    assert_eq!(p.client_ids(), vec![7]);
    let updated = p.update_bytecount(7, 500, 600).expect("known cid");
    assert_eq!((updated.received, updated.sent), (500, 600));
    assert!(p.update_bytecount(99, 1, 1).is_none());
}
