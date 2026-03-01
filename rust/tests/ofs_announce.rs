// SPDX-License-Identifier: LGPL-3.0-or-later

//! Its own test binary because it sets `FUNLINK_PORT` for the whole process.

use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use funlink::ofs::OfsServer;
use funlink::{Hub, HubEvent, LostReason, Protocol};

fn wait_for<T>(mut check: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(started.elapsed() < Duration::from_secs(5), "timed out");
        sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_server_announces_both_services_to_hubs_and_says_bye() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    std::env::set_var("FUNLINK_PORT", port.to_string());
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let hub = Hub::builder("Test Hub")
        .supports([Protocol::OfsWsExtended, Protocol::OfsWs])
        .start(move |event| sink.lock().unwrap().push(event))
        .unwrap();
    assert_eq!(hub.port(), port);

    let server = OfsServer::builder("Test Game")
        .id("test-game")
        .version("1.2.3")
        .start(|_| {})
        .unwrap();
    let peer = wait_for(|| {
        events.lock().unwrap().iter().find_map(|event| match event {
            HubEvent::Found(peer) => Some(peer.clone()),
            _ => None,
        })
    });
    assert_eq!(peer.id, "test-game");
    assert_eq!(peer.name, "Test Game");
    assert_eq!(peer.version.as_deref(), Some("1.2.3"));
    let usable: Vec<_> = peer
        .usable
        .iter()
        .map(|service| (service.protocol.clone(), service.endpoint.as_str()))
        .collect();
    assert_eq!(
        usable,
        [
            (Protocol::OfsWsExtended, server.endpoint()),
            (Protocol::OfsWs, server.endpoint()),
        ]
    );
    wait_for(|| (!server.hubs().is_empty()).then_some(()));
    assert_eq!(server.hubs()[0].hub.name, "Test Hub");

    server.close();
    wait_for(|| {
        events.lock().unwrap().iter().find_map(|event| match event {
            HubEvent::Lost { reason, .. } => (*reason == LostReason::Bye).then_some(()),
            _ => None,
        })
    });
    assert!(server.hubs().is_empty());

    // A plain server announces only ofs-ws.
    let plain = OfsServer::builder("Plain Game")
        .id("plain-game")
        .extended(false)
        .start(|_| {})
        .unwrap();
    let peer = wait_for(|| hub.peers().into_iter().find(|peer| peer.id == "plain-game"));
    assert_eq!(peer.services.len(), 1);
    assert_eq!(peer.services[0].protocol, Protocol::OfsWs);
    assert_eq!(peer.services[0].endpoint, plain.endpoint());
}
