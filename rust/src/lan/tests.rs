// SPDX-License-Identifier: LGPL-3.0-or-later

use std::net::{Ipv6Addr, TcpListener};
use std::sync::Mutex;

use serde_json::json;

use super::*;
use crate::{Hub, HubEvent, LostReason, Protocol, Service};

fn free_udp_port() -> u16 {
    UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn wait_for<T>(mut check: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(started.elapsed() < Duration::from_secs(3), "timed out");
        thread::sleep(Duration::from_millis(10));
    }
}

/// A hub on the loopback interface with its own ports, and a socket to talk to it.
struct Lab {
    hub: Hub,
    events: Arc<Mutex<Vec<HubEvent>>>,
    beacon: SocketAddr,
    mdns: SocketAddr,
    socket: UdpSocket,
}

impl Lab {
    fn new() -> Self {
        Self::with(|builder| builder)
    }

    fn with(configure: impl FnOnce(crate::HubBuilder) -> crate::HubBuilder) -> Self {
        let beacon = free_udp_port();
        let mdns = free_udp_port();
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let builder = Hub::builder("Hub")
            .supports([Protocol::OfsWs])
            .port(port)
            .lan(true)
            .lan_ports(beacon, mdns)
            .lan_interfaces([Ipv4Addr::LOCALHOST]);
        let hub = configure(builder)
            .start(move |event| sink.lock().unwrap().push(event))
            .unwrap();
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        Lab {
            hub,
            events,
            beacon: SocketAddr::from((Ipv4Addr::LOCALHOST, beacon)),
            mdns: SocketAddr::from((Ipv4Addr::LOCALHOST, mdns)),
            socket,
        }
    }

    fn send_beacon(&self, value: &Value) {
        self.socket
            .send_to(value.to_string().as_bytes(), self.beacon)
            .unwrap();
    }

    fn kinds(&self) -> Vec<&'static str> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .map(|event| match event {
                HubEvent::Found(_) => "found",
                HubEvent::Updated(_) => "updated",
                HubEvent::Lost { .. } => "lost",
            })
            .collect()
    }

    fn wait_kinds(&self, expected: &[&str]) {
        wait_for(|| (self.kinds() == expected).then_some(()));
    }

    fn lost_reason(&self) -> LostReason {
        wait_for(|| {
            self.events
                .lock()
                .unwrap()
                .iter()
                .find_map(|event| match event {
                    HubEvent::Lost { reason, .. } => Some(*reason),
                    _ => None,
                })
        })
    }
}

fn announce(id: &str, session: &str) -> Value {
    json!({
        "funlink": 1, "type": "announce", "id": id, "session": session, "name": "SR6",
        "services": [{ "protocol": "ofs-ws", "endpoint": "ws://0.0.0.0:8080/ofs" }],
        "ext": { "org.example": { "a": 1 } },
    })
}

fn announcement() -> Announcement {
    Announcement::new("sr6", "SR6")
        .version("1.0")
        .icon("data:image/png;base64,AAAA")
        .service(Protocol::OfsWs, "ws://127.0.0.1:8080/ofs")
        .with_service(Service::new(Protocol::TcodeUdp, "udp://127.0.0.1:8000").feature("a"))
        .service(Protocol::TcodeSerial, "serial:///dev/ttyUSB0")
        .ext("org.example", json!({ "a": 1 }))
}

#[test]
fn only_local_sources_pass_the_address_filter() {
    for ip in [
        "127.0.0.1",
        "10.1.2.3",
        "172.16.0.1",
        "172.31.255.255",
        "192.168.1.20",
        "169.254.3.4",
        "::1",
        "fe80::1",
        "fd12:3456::1",
        "fc00::1",
        "::ffff:192.168.0.1",
    ] {
        assert!(is_lan_source(ip.parse().unwrap()), "{ip}");
    }
    for ip in [
        "8.8.8.8",
        "172.32.0.1",
        "100.64.0.1",
        "224.0.0.251",
        "255.255.255.255",
        "0.0.0.0",
        "2001:db8::1",
        "fec0::1",
        "::ffff:8.8.8.8",
    ] {
        assert!(!is_lan_source(ip.parse().unwrap()), "{ip}");
    }
    assert!(!is_lan_source(IpAddr::V6(Ipv6Addr::UNSPECIFIED)));
}

#[test]
fn beacon_datagrams_are_checked() {
    let read = |value: Value| Beacon::read(value.to_string().as_bytes());
    assert_eq!(
        read(json!({ "funlink": 1, "type": "query" })),
        Some(Beacon::Query)
    );
    assert_eq!(
        read(json!({ "funlink": 1, "type": "bye", "id": "a", "session": "abcdefgh" })),
        Some(Beacon::Bye {
            id: "a".into(),
            session: "abcdefgh".into()
        })
    );
    assert_eq!(read(json!({ "funlink": 2, "type": "query" })), None);
    assert_eq!(read(json!({ "funlink": "1", "type": "query" })), None);
    assert_eq!(read(json!({ "funlink": 1, "type": "hello" })), None);
    assert_eq!(read(json!({ "funlink": 1, "type": "bye" })), None);
    assert_eq!(read(json!([1])), None);
    assert_eq!(Beacon::read(b"not json"), None);
    let mut big = announce("a", "abcdefgh");
    big["pad"] = json!("x".repeat(1200));
    assert_eq!(read(big), None);
}

#[test]
fn the_lan_record_points_at_any_address_and_leaves_things_out() {
    let record = LanRecord::new(&announcement(), "f3a91c0e5b7d").unwrap();
    let beacon: Value = serde_json::from_slice(&record.announce).unwrap();
    assert_eq!(beacon["type"], "announce");
    assert_eq!(beacon["funlink"], 1);
    assert_eq!(beacon.get("icon"), None);
    assert_eq!(beacon["ext"]["org.example"]["a"], 1);
    assert_eq!(
        beacon["services"],
        json!([
            { "protocol": "ofs-ws", "endpoint": "ws://0.0.0.0:8080/ofs" },
            { "protocol": "tcode-udp", "endpoint": "udp://0.0.0.0:8000", "features": ["a"] },
        ])
    );
    let txt: Vec<String> = record
        .txt
        .iter()
        .map(|entry| String::from_utf8(entry.clone()).unwrap())
        .collect();
    assert_eq!(
        txt,
        [
            "v=1",
            "id=sr6",
            "s=f3a91c0e5b7d",
            "n=SR6",
            "ver=1.0",
            "p0=ofs-ws ws://0.0.0.0:8080/ofs",
            "p1=tcode-udp udp://0.0.0.0:8000",
            "f1=a",
        ]
    );
    assert_eq!(record.instance.0[0], "SR6 f3a91c0e");
    assert_eq!(record.port, 8080);

    // The instance name keeps 54 bytes of the name at a character boundary.
    let long = Announcement::new("x", "é".repeat(30)).service(Protocol::OfsWs, "ws://127.0.0.1/");
    let record = LanRecord::new(&long, "abcdefgh").unwrap();
    assert_eq!(record.instance.0[0], format!("{} abcdefgh", "é".repeat(27)));
    assert_eq!(record.port, 80);

    let error = |announcement: Announcement| {
        LanRecord::new(&announcement, "abcdefgh")
            .unwrap_err()
            .to_string()
    };
    let huge = Announcement::new("x", "X")
        .service(Protocol::OfsWs, "ws://127.0.0.1/")
        .ext("org.example", json!("x".repeat(1200)));
    assert!(error(huge).contains("exceeds 1200 bytes"));
    let serial = Announcement::new("x", "X").service(Protocol::TcodeSerial, "serial:///dev/tty");
    assert!(error(serial).contains("network socket"));
    let comma = Announcement::new("x", "X")
        .with_service(Service::new(Protocol::OfsWs, "ws://127.0.0.1/").feature("a,b"));
    assert!(error(comma).contains("commas"));
}

#[test]
fn dns_sd_responses_carry_the_record() {
    let record = LanRecord::new(&announcement(), "f3a91c0e5b7d").unwrap();
    let packet = record
        .response(0, Vec::new(), &[Ipv4Addr::new(10, 0, 0, 2)], false)
        .unwrap();
    let message = dns::Message::decode(&packet).unwrap();
    assert!(message.is_response());
    assert_eq!(message.answers.len(), 1);
    assert_eq!(message.additionals.len(), 3);
    let instances = read_response(&message);
    assert_eq!(instances.len(), 1);
    assert!(!instances[0].bye);
    let heard = instances[0].record.clone().unwrap();
    let source = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2));
    let (session, parsed) = protocol::parse_lan_record(&heard, source).unwrap();
    assert_eq!(session, "f3a91c0e5b7d");
    assert_eq!(parsed.version.as_deref(), Some("1.0"));
    assert_eq!(parsed.services[0].endpoint, "ws://10.0.0.2:8080/ofs");
    assert_eq!(parsed.services[1].features, ["a"]);
    assert!(parsed.ext.is_empty());

    let goodbye = record.response(0, Vec::new(), &[], true).unwrap();
    let instances = read_response(&dns::Message::decode(&goodbye).unwrap());
    assert!(instances[0].bye);

    // Queries for the service type, the instance and the host are ours; others are not.
    let question = |name: Name, kind| dns::Question {
        name,
        kind,
        class: dns::IN,
    };
    assert!(record.answers(&question(
        Name::new(["_FUNLINK", "_udp", "local"]),
        dns::PTR
    )));
    assert!(record.answers(&question(record.instance.clone(), dns::TXT)));
    assert!(record.answers(&question(record.host.clone(), dns::A)));
    assert!(!record.answers(&question(Name::new(["_http", "_tcp", "local"]), dns::PTR)));
    assert!(!record.answers(&question(record.instance.clone(), dns::A)));
}

#[test]
fn txt_data_without_version_1_is_ignored() {
    assert_eq!(txt_record(&[b"v=2".to_vec(), b"id=a".to_vec()]), None);
    let record = txt_record(&[
        b"V=1".to_vec(),
        b"id=a".to_vec(),
        b"id=b".to_vec(),
        b"p0=ofs-ws ws://0.0.0.0/".to_vec(),
        b"p2=ofs-ws ws://0.0.0.0:2/".to_vec(),
        b"f0=x,,y".to_vec(),
    ])
    .unwrap();
    assert_eq!(record["id"], "a");
    assert_eq!(
        record["services"],
        json!([{ "protocol": "ofs-ws", "endpoint": "ws://0.0.0.0/", "features": ["x", "y"] }])
    );
}

#[test]
fn a_hub_finds_a_peer_by_beacon_and_answers_with_a_status() {
    let lab = Lab::new();
    // Datagrams a receiver must ignore.
    lab.socket.send_to(b"\xff\xfe junk", lab.beacon).unwrap();
    let mut big = announce("sr6", "abcdefgh");
    big["pad"] = json!("x".repeat(1200));
    lab.send_beacon(&big);
    let mut other = announce("sr6", "abcdefgh");
    other["funlink"] = json!(2);
    lab.send_beacon(&other);
    let mut invalid = announce("sr6", "abcdefgh");
    invalid["session"] = json!("short");
    lab.send_beacon(&invalid);

    lab.send_beacon(&announce("sr6", "abcdefgh"));
    let mut buffer = [0; 2048];
    let (length, from) = lab.socket.recv_from(&mut buffer).unwrap();
    let Some(Beacon::Status(status)) = Beacon::read(&buffer[..length]) else {
        panic!("not a status");
    };
    assert_eq!(from.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
    assert_eq!(status["id"], "sr6");
    assert_eq!(status["session"], "abcdefgh");
    assert_eq!(status["hub"]["name"], "Hub");
    assert_eq!(status["supported"], json!(["ofs-ws"]));
    assert_eq!(status["state"], "available");

    lab.wait_kinds(&["found"]);
    let peers = lab.hub.peers();
    assert_eq!(peers.len(), 1);
    let peer = &peers[0];
    assert_eq!(peer.address, Some(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    assert_eq!(peer.services[0].endpoint, "ws://127.0.0.1:8080/ofs");
    assert_eq!(peer.ext["org.example"]["a"], 1);
    assert_eq!(peer.usable.len(), 1);

    // set_state works for local network peers, and the next status carries it.
    let connected = lab
        .hub
        .set_state(peer, crate::PeerState::Connected)
        .unwrap();
    assert_eq!(connected.state, crate::PeerState::Connected);
    thread::sleep(STATUS_GAP_FOR_TESTS);
    lab.send_beacon(&announce("sr6", "abcdefgh"));
    let (length, _) = lab.socket.recv_from(&mut buffer).unwrap();
    let Some(Beacon::Status(status)) = Beacon::read(&buffer[..length]) else {
        panic!("not a status");
    };
    assert_eq!(status["state"], "connected");

    lab.send_beacon(&json!({ "funlink": 1, "type": "bye", "id": "sr6", "session": "other123" }));
    lab.send_beacon(&json!({ "funlink": 1, "type": "bye", "id": "sr6", "session": "abcdefgh" }));
    assert_eq!(lab.lost_reason(), LostReason::Bye);
    assert!(lab.hub.peers().is_empty());
}

const STATUS_GAP_FOR_TESTS: Duration = Duration::from_millis(1050);

#[test]
fn a_hub_drops_services_without_a_network_socket() {
    let lab = Lab::new();
    let mut only_serial = announce("serial-only", "abcdefgh");
    only_serial["services"] =
        json!([{ "protocol": "tcode-serial", "endpoint": "serial:///dev/ttyUSB0" }]);
    lab.send_beacon(&only_serial);
    let mut mixed = announce("mixed", "abcdefgh");
    mixed["services"] = json!([
        { "protocol": "mpv-ipc", "endpoint": "unix:///run/mpv.sock" },
        { "protocol": "tcode-serial", "endpoint": "serial:///dev/ttyUSB0" },
        { "protocol": "tcode-udp", "endpoint": "udp://203.0.113.9:8000" },
    ]);
    lab.send_beacon(&mixed);
    lab.wait_kinds(&["found"]);
    thread::sleep(Duration::from_millis(100));
    let peers = lab.hub.peers();
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].id, "mixed");
    // Whatever host the record names, the endpoint points at the source.
    assert_eq!(
        peers[0]
            .services
            .iter()
            .map(|service| service.endpoint.as_str())
            .collect::<Vec<_>>(),
        ["udp://127.0.0.1:8000"]
    );
}

fn mdns_response(announcement: &Announcement, session: &str, goodbye: bool) -> Vec<u8> {
    LanRecord::new(announcement, session)
        .unwrap()
        .response(0, Vec::new(), &[Ipv4Addr::LOCALHOST], goodbye)
        .unwrap()
}

#[test]
fn a_hub_finds_a_peer_by_dns_sd_until_its_goodbye() {
    let lab = Lab::new();
    let record = announcement();
    lab.socket
        .send_to(&mdns_response(&record, "abcdefgh", false), lab.mdns)
        .unwrap();
    lab.wait_kinds(&["found"]);
    let peer = lab.hub.peers().remove(0);
    assert_eq!(peer.address, Some(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    assert_eq!(peer.session, "abcdefgh");
    assert_eq!(peer.icon, None);
    assert!(peer.ext.is_empty());
    assert_eq!(peer.services.len(), 2);
    assert_eq!(peer.services[1].endpoint, "udp://127.0.0.1:8000");

    lab.socket
        .send_to(&mdns_response(&record, "abcdefgh", true), lab.mdns)
        .unwrap();
    assert_eq!(lab.lost_reason(), LostReason::Bye);
    assert!(lab.hub.peers().is_empty());
}

#[test]
fn a_dns_sd_goodbye_without_txt_data_names_the_instance() {
    let lab = Lab::new();
    let record = announcement();
    lab.socket
        .send_to(&mdns_response(&record, "abcdefgh", false), lab.mdns)
        .unwrap();
    lab.wait_kinds(&["found"]);
    let mut goodbye = dns::Message::decode(&mdns_response(&record, "abcdefgh", true)).unwrap();
    goodbye.additionals.clear();
    lab.socket
        .send_to(&goodbye.encode().unwrap(), lab.mdns)
        .unwrap();
    assert_eq!(lab.lost_reason(), LostReason::Bye);
}

#[test]
fn both_transports_make_one_entry_that_keeps_the_beacon_ext() {
    let lab = Lab::new();
    let mut beacon = announce("sr6", "abcdefgh");
    beacon["version"] = json!("1.0");
    lab.send_beacon(&beacon);
    lab.wait_kinds(&["found"]);
    // DNS-SD has no ext; the entry keeps the beacon's.
    let record = Announcement::new("sr6", "SR6")
        .version("2.0")
        .service(Protocol::OfsWs, "ws://127.0.0.1:8080/ofs");
    lab.socket
        .send_to(&mdns_response(&record, "abcdefgh", false), lab.mdns)
        .unwrap();
    lab.wait_kinds(&["found", "updated"]);
    let peers = lab.hub.peers();
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].version.as_deref(), Some("2.0"));
    assert_eq!(peers[0].ext["org.example"]["a"], 1);
    // Records for one key and transport less than 200 ms apart are ignored.
    beacon["version"] = json!("3.0");
    lab.send_beacon(&beacon);
    thread::sleep(Duration::from_millis(100));
    assert_eq!(lab.hub.peers()[0].version.as_deref(), Some("2.0"));
}

#[test]
fn a_record_of_a_peer_announcing_over_http_is_ignored() {
    let lab = Lab::new();
    let record = json!({
        "id": "sr6", "session": "abcdefgh", "name": "SR6",
        "services": [{ "protocol": "ofs-ws", "endpoint": "ws://127.0.0.1:8080/ofs" }],
    });
    let response = crate::http::post(
        lab.hub.port(),
        "announce",
        &record.to_string(),
        Duration::from_secs(1),
    );
    assert_eq!(response.map(|(status, _)| status), Some(200));
    lab.send_beacon(&announce("sr6", "abcdefgh"));
    lab.socket
        .send_to(&mdns_response(&announcement(), "abcdefgh", false), lab.mdns)
        .unwrap();
    // Another launch of the same app on another machine is a separate peer.
    lab.send_beacon(&announce("sr6", "zyxwvuts"));
    lab.wait_kinds(&["found", "found"]);
    thread::sleep(Duration::from_millis(100));
    let peers = lab.hub.peers();
    assert_eq!(peers.len(), 2);
    assert_eq!(peers[0].address, None);
    assert_eq!(peers[1].session, "zyxwvuts");
}

#[test]
fn a_hub_keeps_at_most_8_entries_per_address() {
    let lab = Lab::new();
    for i in 0..10 {
        lab.send_beacon(&announce(&format!("app{i}"), "abcdefgh"));
    }
    wait_for(|| (lab.hub.peers().len() == 8).then_some(()));
    thread::sleep(Duration::from_millis(100));
    assert_eq!(lab.hub.peers().len(), 8);
}

#[cfg(target_os = "linux")]
#[test]
fn a_hub_queries_the_hosts_the_user_entered() {
    // A socket on 127.0.0.2 stands in for a peer on another subnet. Linux routes all of
    // 127.0.0.0/8 to the loopback interface, and the specific address wins over the hub's
    // wildcard socket on the same port.
    let port = free_udp_port();
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, None).unwrap();
    socket.set_reuse_address(true).unwrap();
    socket.set_reuse_port(true).unwrap();
    socket
        .bind(&SocketAddr::from((Ipv4Addr::new(127, 0, 0, 2), port)).into())
        .unwrap();
    let peer = UdpSocket::from(socket);
    peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let lab = Lab::with(|builder| {
        builder
            .lan_ports(port, free_udp_port())
            .query_hosts([IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))])
    });
    let mut buffer = [0; 2048];
    let (length, hub) = peer.recv_from(&mut buffer).unwrap();
    assert_eq!(Beacon::read(&buffer[..length]), Some(Beacon::Query));
    // Answering the query from the peer socket finds the peer.
    peer.send_to(announce("far", "abcdefgh").to_string().as_bytes(), hub)
        .unwrap();
    lab.wait_kinds(&["found"]);
    assert_eq!(
        lab.hub.peers()[0].address,
        Some(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)))
    );
    // search() queries again.
    lab.hub.search();
    loop {
        let (length, _) = peer.recv_from(&mut buffer).unwrap();
        if Beacon::read(&buffer[..length]) == Some(Beacon::Query) {
            break;
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_same_launch_from_another_address_is_one_entry() {
    // Linux routes all of 127.0.0.0/8 to the loopback interface, so a socket on 127.0.0.2
    // stands in for the second interface of a peer.
    let lab = Lab::new();
    let second = UdpSocket::bind((Ipv4Addr::new(127, 0, 0, 2), 0)).unwrap();
    let send_second = |value: &Value| {
        second
            .send_to(value.to_string().as_bytes(), lab.beacon)
            .unwrap();
    };
    lab.send_beacon(&announce("sr6", "abcdefgh"));
    lab.wait_kinds(&["found"]);
    let mut changed = announce("sr6", "abcdefgh");
    changed["name"] = json!("Other");
    send_second(&changed);
    thread::sleep(Duration::from_millis(100));
    assert_eq!(lab.kinds(), ["found"]);
    let peers = lab.hub.peers();
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].address, Some(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    assert_eq!(peers[0].name, "SR6");
    // A beacon from the second address still gets a status, at most once a second per entry.
    second
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    thread::sleep(STATUS_GAP_FOR_TESTS);
    send_second(&announce("sr6", "abcdefgh"));
    let mut buffer = [0; 2048];
    let (length, _) = second.recv_from(&mut buffer).unwrap();
    let Some(Beacon::Status(status)) = Beacon::read(&buffer[..length]) else {
        panic!("not a status");
    };
    assert_eq!(status["session"], "abcdefgh");
    assert_eq!(lab.kinds(), ["found"]);

    // Another launch with the same id from the second address is a separate entry.
    send_second(&announce("sr6", "zyxwvuts"));
    lab.wait_kinds(&["found", "found"]);
    assert_eq!(lab.hub.peers().len(), 2);

    // A bye from the second address removes the first entry.
    send_second(&json!({ "funlink": 1, "type": "bye", "id": "sr6", "session": "abcdefgh" }));
    lab.wait_kinds(&["found", "found", "lost"]);
    let peers = lab.hub.peers();
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].session, "zyxwvuts");
}

#[cfg(target_os = "linux")]
#[test]
fn a_peer_says_bye_to_each_hub_it_answered_directly() {
    let beacon = free_udp_port();
    let config = Config {
        beacon_port: Some(beacon),
        mdns_port: Some(free_udp_port()),
        interfaces: Some(vec![Ipv4Addr::LOCALHOST]),
    };
    let record = LanRecord::new(&announcement(), "abcdefgh").unwrap();
    let advertiser = advertise::Advertiser::start(config, record, |_, _| {}).unwrap();
    // A hub socket that is in no multicast group hears only what is sent to it directly.
    let hub = UdpSocket::bind((Ipv4Addr::new(127, 0, 0, 2), 0)).unwrap();
    hub.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    hub.send_to(
        &Beacon::query(),
        SocketAddr::from((Ipv4Addr::LOCALHOST, beacon)),
    )
    .unwrap();
    let mut buffer = [0; 2048];
    let (length, _) = hub.recv_from(&mut buffer).unwrap();
    assert!(matches!(
        Beacon::read(&buffer[..length]),
        Some(Beacon::Announce(_))
    ));
    drop(advertiser);
    let (length, _) = hub.recv_from(&mut buffer).unwrap();
    assert_eq!(
        Beacon::read(&buffer[..length]),
        Some(Beacon::Bye {
            id: "sr6".into(),
            session: "abcdefgh".into()
        })
    );
}
