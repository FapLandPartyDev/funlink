// SPDX-License-Identifier: LGPL-3.0-or-later

//! Runs a hub that listens on the local network until stdin closes, and prints every
//! event as a JSON line.
//!
//! `FUNLINK_PORT` and `FUNLINK_LAN_PORT` move the HTTP and beacon ports;
//! `FUNLINK_MDNS_PORT` moves the multicast DNS port, and `FUNLINK_LAN_LOOPBACK` keeps the
//! local network on the loopback interface. Run with
//! `cargo run --example lan_hub`.

use std::io::Read;

use funlink::{Hub, HubEvent, Protocol};

fn main() -> Result<(), funlink::Error> {
    let mut builder = Hub::builder("Hub rust")
        .supports([Protocol::OfsWs, Protocol::TcodeUdp])
        .lan(true);
    if let Some(mdns) = env_port("FUNLINK_MDNS_PORT") {
        builder = builder.lan_ports(env_port("FUNLINK_LAN_PORT").unwrap_or(37420), mdns);
    }
    if std::env::var_os("FUNLINK_LAN_LOOPBACK").is_some() {
        builder = builder.lan_interfaces([std::net::Ipv4Addr::LOCALHOST]);
    }
    let hub = builder.start(|event| {
        let (ev, peer, reason) = match &event {
            HubEvent::Found(peer) => ("found", peer, None),
            HubEvent::Updated(peer) => ("updated", peer, None),
            HubEvent::Lost { peer, reason } => ("lost", peer, Some(format!("{reason:?}"))),
            _ => return,
        };
        let endpoints: Vec<_> = peer
            .services
            .iter()
            .map(|service| &service.endpoint)
            .collect();
        println!(
            "{}",
            serde_json::json!({
                "ev": ev,
                "reason": reason,
                "id": peer.id,
                "session": peer.session,
                "name": peer.name,
                "address": peer.address.map(|address| address.to_string()),
                "endpoints": endpoints,
                "ext": serde_json::Value::Object(peer.ext.clone()).to_string(),
            })
        );
    })?;
    println!(
        "{}",
        serde_json::json!({ "ev": "started", "port": hub.port() })
    );
    let _ = std::io::stdin().read_to_end(&mut Vec::new());
    hub.close();
    Ok(())
}

fn env_port(name: &str) -> Option<u16> {
    std::env::var(name).ok()?.trim().parse().ok()
}
