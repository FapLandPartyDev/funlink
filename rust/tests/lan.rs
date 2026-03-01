// SPDX-License-Identifier: LGPL-3.0-or-later

//! Peers and hubs on the local network, over multicast on the loopback interface.

use std::net::{IpAddr, Ipv4Addr, TcpListener, UdpSocket};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use funlink::{Announcement, Announcer, ErrorCode, Hub, HubEvent, LostReason, PeerState, Protocol};

fn free_tcp_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn free_udp_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0")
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
        // Hubs send one status per second at most, so a change can wait for the next 5 s round.
        assert!(started.elapsed() < Duration::from_secs(8), "timed out");
        sleep(Duration::from_millis(10));
    }
}

/// The ports of one test, so tests neither share them nor need 37420 and 5353.
struct Ports {
    beacon: u16,
    mdns: u16,
}

impl Ports {
    fn new() -> Self {
        Ports {
            beacon: free_udp_port(),
            mdns: free_udp_port(),
        }
    }

    fn hub(&self, http_port: u16) -> (Hub, Arc<Mutex<Vec<HubEvent>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let hub = Hub::builder("Hub")
            .supports([Protocol::OfsWs])
            .port(http_port)
            .lan(true)
            .lan_ports(self.beacon, self.mdns)
            .lan_interfaces([Ipv4Addr::LOCALHOST])
            .start(move |event| sink.lock().unwrap().push(event))
            .unwrap();
        (hub, events)
    }

    fn peer(&self, http_port: u16, announcement: Announcement) -> Announcer {
        Announcer::builder(announcement)
            .port(http_port)
            .lan(true)
            .lan_ports(self.beacon, self.mdns)
            .lan_interfaces([Ipv4Addr::LOCALHOST])
            .start()
            .unwrap()
    }
}

fn player() -> Announcement {
    Announcement::new("lan-player", "Player")
        .version("1.0.0")
        .service(Protocol::OfsWs, "ws://127.0.0.1:8080/ofs")
        .ext("org.example", serde_json::json!({ "theme": "dark" }))
}

#[test]
fn a_peer_on_the_local_network_is_found_once_and_learns_the_hub_state() {
    let ports = Ports::new();
    let (hub, events) = ports.hub(free_tcp_port());
    // No hub listens on this HTTP port, so the hub hears only the local network.
    let peer = ports.peer(free_tcp_port(), player());

    let found = wait_for(|| {
        hub.peers()
            .into_iter()
            .find(|found| found.id == "lan-player")
    });
    assert_eq!(found.session, peer.session());
    assert_eq!(found.address, Some(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    assert_eq!(found.services[0].endpoint, "ws://127.0.0.1:8080/ofs");
    assert_eq!(found.icon, None);
    // Heard over DNS-SD and the beacon, still one entry, with the beacon's ext.
    sleep(Duration::from_millis(1300));
    let peers: Vec<_> = hub
        .peers()
        .into_iter()
        .filter(|known| known.id == "lan-player")
        .collect();
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].ext["org.example"]["theme"], "dark");

    // The hub's status datagrams reach the peer.
    let status = wait_for(|| {
        peer.hubs()
            .into_iter()
            .find(|status| status.hub.name == "Hub")
    });
    assert_eq!(status.state, PeerState::Available);
    hub.set_state(&peers[0], PeerState::Connected).unwrap();
    peer.update(player().version("1.0.1")).unwrap();
    wait_for(|| {
        peer.hubs()
            .into_iter()
            .find(|status| status.state == PeerState::Connected)
    });
    wait_for(|| {
        hub.peers()
            .into_iter()
            .find(|known| known.version.as_deref() == Some("1.0.1"))
    });

    peer.close();
    let reason = wait_for(|| {
        events.lock().unwrap().iter().find_map(|event| match event {
            HubEvent::Lost { peer, reason } if peer.id == "lan-player" => Some(*reason),
            _ => None,
        })
    });
    assert_eq!(reason, LostReason::Bye);
    assert!(hub.peers().iter().all(|known| known.id != "lan-player"));
}

#[test]
fn a_peer_on_this_machine_is_listed_once_over_http() {
    let ports = Ports::new();
    let http_port = free_tcp_port();
    let (hub, _) = ports.hub(http_port);
    let peer = ports.peer(http_port, player());
    wait_for(|| {
        hub.peers()
            .into_iter()
            .find(|known| known.id == "lan-player")
    });
    sleep(Duration::from_millis(1500));
    let peers: Vec<_> = hub
        .peers()
        .into_iter()
        .filter(|known| known.id == "lan-player")
        .collect();
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].address, None);
    assert_eq!(peers[0].session, peer.session());
}

#[test]
fn a_record_too_large_for_the_local_network_fails_to_start() {
    let error = Announcer::builder(player().ext("org.example.big", "x".repeat(1200).into()))
        .lan(true)
        .lan_ports(free_udp_port(), free_udp_port())
        .lan_interfaces([Ipv4Addr::LOCALHOST])
        .port(free_tcp_port())
        .start()
        .unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::InvalidAnnounce));
    assert!(error.to_string().contains("1200 bytes"), "{error}");
}
