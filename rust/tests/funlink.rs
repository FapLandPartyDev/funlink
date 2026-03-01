// SPDX-License-Identifier: LGPL-3.0-or-later

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use funlink::{Announcement, Announcer, ErrorCode, Hub, HubEvent, LostReason, PeerState, Protocol};
use serde_json::{json, Value};

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn wait_for<T>(mut check: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(started.elapsed() < Duration::from_secs(3), "timed out");
        sleep(Duration::from_millis(10));
    }
}

/// Sends a raw request and returns the status, the response head and the JSON body.
fn send(
    port: u16,
    method: &str,
    path: &str,
    body: &str,
    headers: &[(&str, &str)],
) -> (u16, String, Value) {
    let mut request = format!("{method} /funlink/v1/{path} HTTP/1.1\r\n");
    if !headers.iter().any(|(name, _)| *name == "Host") {
        request += &format!("Host: 127.0.0.1:{port}\r\n");
    }
    for (name, value) in headers {
        request += &format!("{name}: {value}\r\n");
    }
    request += &format!(
        "Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    let status = head[9..12].parse().unwrap();
    (
        status,
        head.to_owned(),
        serde_json::from_str(body).unwrap_or(Value::Null),
    )
}

fn post(port: u16, path: &str, body: &Value) -> (u16, Value) {
    let (status, _, body) = send(port, "POST", path, &body.to_string(), &[]);
    (status, body)
}

fn record() -> Value {
    json!({
        "id": "test-app",
        "session": "abcdefgh",
        "name": "Test",
        "services": [{ "protocol": "ofs-ws", "endpoint": "ws://127.0.0.1:8080/ofs" }],
    })
}

fn collect() -> (
    Arc<Mutex<Vec<HubEvent>>>,
    impl FnMut(HubEvent) + Send + 'static,
) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    (events, move |event| sink.lock().unwrap().push(event))
}

#[test]
fn a_peer_announces_to_a_hub_which_reports_it_found_connected_and_gone() {
    let port = free_port();
    let (events, on_event) = collect();
    let hub = Hub::builder("Hub")
        .supports([Protocol::OfsWs])
        .port(port)
        .start(on_event)
        .unwrap();
    let answers = Arc::new(Mutex::new(0));
    let peer = {
        let answers = answers.clone();
        Announcer::builder(
            Announcement::new("player", "Player")
                .version("1.0.0")
                .service(Protocol::OfsWs, "ws://127.0.0.1:8080/ofs"),
        )
        .on_hubs(move |_| *answers.lock().unwrap() += 1)
        .port(port)
        .start()
        .unwrap()
    };

    let found = wait_for(|| {
        events.lock().unwrap().iter().find_map(|event| match event {
            HubEvent::Found(peer) => Some(peer.clone()),
            _ => None,
        })
    });
    assert_eq!(found.name, "Player");
    assert_eq!(found.session, peer.session());
    assert_eq!(
        found.usable.iter().map(|s| &s.protocol).collect::<Vec<_>>(),
        [&Protocol::OfsWs]
    );

    assert_eq!(
        hub.set_state(&found, PeerState::Connected).unwrap().state,
        PeerState::Connected
    );
    peer.update(
        Announcement::new("player", "Player").service(Protocol::OfsWs, "ws://127.0.0.1:8081/ofs"),
    )
    .unwrap();
    let status = wait_for(|| {
        peer.hubs()
            .into_iter()
            .find(|hub| hub.state == PeerState::Connected)
    });
    assert_eq!(status.hub.name, "Hub");
    assert_eq!(status.supported, [Protocol::OfsWs]);
    assert!(*answers.lock().unwrap() >= 1);

    peer.close();
    let reason = wait_for(|| {
        events.lock().unwrap().iter().find_map(|event| match event {
            HubEvent::Lost { reason, .. } => Some(*reason),
            _ => None,
        })
    });
    assert_eq!(reason, LostReason::Bye);
    assert!(hub.peers().is_empty());
}

#[test]
fn a_new_session_counts_as_a_restart() {
    let (events, on_event) = collect();
    let hub = Hub::builder("Hub")
        .supports([Protocol::TcodeWs])
        .port(free_port())
        .start(on_event)
        .unwrap();
    assert_eq!(post(hub.port(), "announce", &record()).0, 200);
    sleep(Duration::from_millis(250));
    let mut restarted = record();
    restarted["session"] = json!("zyxwvuts");
    let (status, reply) = post(hub.port(), "announce", &restarted);
    assert_eq!(status, 200);
    assert_eq!(reply["state"], "unsupported");
    let kinds = wait_for(|| {
        let events = events.lock().unwrap();
        (events.len() == 3).then(|| {
            events
                .iter()
                .map(|event| match event {
                    HubEvent::Found(_) => "found",
                    HubEvent::Lost {
                        reason: LostReason::Restarted,
                        ..
                    } => "lost",
                    _ => "other",
                })
                .collect::<Vec<_>>()
        })
    });
    assert_eq!(kinds, ["found", "lost", "found"]);
}

#[test]
fn the_hub_enforces_the_transport_rules() {
    let hub = Hub::builder("Hub")
        .supports([Protocol::OfsWs])
        .port(free_port())
        .start(|_| {})
        .unwrap();
    let port = hub.port();
    let mut bad = record();
    bad["services"][0]["endpoint"] = json!("ws://10.0.0.1/");
    let (status, body) = post(port, "announce", &bad);
    assert_eq!(status, 400);
    assert_eq!(body["code"], "invalid_announce");
    assert_eq!(
        body["message"],
        "services[0].endpoint must use a loopback host"
    );
    let record = record().to_string();
    assert_eq!(
        send(
            port,
            "POST",
            "announce",
            &record,
            &[("Origin", "https://example.org")]
        )
        .0,
        403
    );
    assert_eq!(
        send(
            port,
            "POST",
            "announce",
            &record,
            &[("Host", "evil.example:80")]
        )
        .0,
        403
    );
    assert_eq!(send(port, "POST", "nope", &record, &[]).0, 404);
    let mut padded = self::record();
    padded["pad"] = json!("x".repeat(100_000));
    assert_eq!(post(port, "announce", &padded).0, 413);
    assert_eq!(send(port, "POST", "announce", &record, &[]).0, 200);
    let (status, _, body) = send(port, "POST", "announce", &record, &[]);
    assert_eq!((status, body["code"].as_str()), (429, Some("rate_limited")));
}

#[test]
fn browsers_need_permission_and_are_keyed_by_origin() {
    let (events, on_event) = collect();
    let hub = Hub::builder("Hub")
        .supports([Protocol::OfsWs])
        .allow_browsers(true)
        .port(free_port())
        .start(on_event)
        .unwrap();
    let origin = [("Origin", "https://example.org")];
    let (status, head, _) = send(hub.port(), "OPTIONS", "announce", "", &origin);
    assert_eq!(status, 204);
    assert!(head.contains("Access-Control-Allow-Origin: https://example.org"));
    assert!(head.contains("Access-Control-Allow-Headers: Content-Type"));
    assert_eq!(
        send(
            hub.port(),
            "POST",
            "announce",
            &record().to_string(),
            &origin
        )
        .0,
        200
    );
    assert_eq!(post(hub.port(), "announce", &record()).0, 200);
    let peers = hub.peers();
    assert_eq!(peers.len(), 2);
    assert_eq!(peers[0].origin.as_deref(), Some("https://example.org"));
    assert_eq!(peers[1].origin, None);
    wait_for(|| (events.lock().unwrap().len() == 2).then_some(()));
}

#[test]
fn dismissed_lasts_until_the_session_changes() {
    let hub = Hub::builder("Hub")
        .supports([Protocol::OfsWs])
        .port(free_port())
        .start(|_| {})
        .unwrap();
    post(hub.port(), "announce", &record());
    let peer = hub.peers().remove(0);
    hub.set_state(&peer, PeerState::Dismissed);
    sleep(Duration::from_millis(250));
    assert_eq!(
        post(hub.port(), "announce", &record()).1["state"],
        "dismissed"
    );
    sleep(Duration::from_millis(250));
    let mut restarted = record();
    restarted["session"] = json!("zyxwvuts");
    assert_eq!(
        post(hub.port(), "announce", &restarted).1["state"],
        "available"
    );
    assert_eq!(hub.set_state(&peer, PeerState::Connected), None);
}

#[test]
fn invalid_announcements_fail_before_anything_is_sent() {
    let error = funlink::announce(
        Announcement::new("bad id", "X").service(Protocol::OfsWs, "ws://127.0.0.1/"),
    )
    .err()
    .unwrap();
    assert_eq!(error.code(), Some(ErrorCode::InvalidAnnounce));
    let error =
        funlink::announce(Announcement::new("ok", "X").service(Protocol::Edi, "ws://127.0.0.1/"))
            .err()
            .unwrap();
    assert!(error.to_string().contains("must use http"), "{error}");
    let error = funlink::announce(Announcement::new("ok", "X"))
        .err()
        .unwrap();
    assert!(error.to_string().contains("1 to 8 services"), "{error}");
}

#[test]
fn a_taken_port_means_no_port() {
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let error = Hub::builder("Hub").port(port).start(|_| {}).err().unwrap();
    assert_eq!(error.code(), Some(ErrorCode::NoPort));
}
