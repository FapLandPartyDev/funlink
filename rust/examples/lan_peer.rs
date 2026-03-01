// SPDX-License-Identifier: LGPL-3.0-or-later

//! Announces a test peer on the local network until stdin closes, then says bye.
//!
//! Prints a JSON line with the hubs whenever they change. `FUNLINK_PORT` and
//! `FUNLINK_LAN_PORT` move the HTTP and beacon ports; `FUNLINK_MDNS_PORT` moves the
//! multicast DNS port, and `FUNLINK_LAN_LOOPBACK` keeps the
//! local network on the loopback interface. Run with `cargo run --example lan_peer -- <id>`.

use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use funlink::{Announcement, Announcer, Protocol};

fn main() -> Result<(), funlink::Error> {
    let id = std::env::args().nth(1).unwrap_or_else(|| "lan-peer".into());
    let announcement = Announcement::new(&id, "Peer rust")
        .version("1.0.0")
        .service(Protocol::OfsWs, "ws://127.0.0.1:8080/ofs")
        .service(Protocol::TcodeUdp, "udp://127.0.0.1:8000")
        .ext("org.example", serde_json::json!({ "theme": "dark" }));
    let mut builder = Announcer::builder(announcement).lan(true);
    if let Some(mdns) = env_port("FUNLINK_MDNS_PORT") {
        builder = builder.lan_ports(env_port("FUNLINK_LAN_PORT").unwrap_or(37420), mdns);
    }
    if std::env::var_os("FUNLINK_LAN_LOOPBACK").is_some() {
        builder = builder.lan_interfaces([std::net::Ipv4Addr::LOCALHOST]);
    }
    let peer = builder.start()?;
    println!(
        "{}",
        serde_json::json!({ "ev": "started", "session": peer.session() })
    );

    let done = Arc::new(AtomicBool::new(false));
    let stop = done.clone();
    thread::spawn(move || {
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
        stop.store(true, Ordering::Relaxed);
    });
    let mut last = String::new();
    while !done.load(Ordering::Relaxed) {
        let hubs: Vec<_> = peer
            .hubs()
            .iter()
            .map(|status| serde_json::json!({ "name": status.hub.name, "state": format!("{:?}", status.state) }))
            .collect();
        let line = serde_json::json!({ "ev": "hubs", "hubs": hubs }).to_string();
        if line != last {
            println!("{line}");
            last = line;
        }
        thread::sleep(Duration::from_millis(100));
    }
    peer.close();
    println!("{}", serde_json::json!({ "ev": "closed" }));
    Ok(())
}

fn env_port(name: &str) -> Option<u16> {
    std::env::var(name).ok()?.trim().parse().ok()
}
