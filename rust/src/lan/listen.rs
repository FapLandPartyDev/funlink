// SPDX-License-Identifier: LGPL-3.0-or-later

//! The hub side: listens for DNS-SD responses and beacon datagrams, and sends queries.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::Value;

use super::{dns, is_lan_source, mdns_query, read_response, Beacon, Config, Name, Net};
use crate::Error;

const MDNS_INTERVAL: Duration = Duration::from_secs(5);
const REPEAT: Duration = Duration::from_secs(1);

type Reader = fn(&Net, &dyn Sink);

/// The transport a record arrived by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transport {
    Mdns = 0,
    Beacon = 1,
}

/// Something a hub heard on the local network, from a source that passed the address filter.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Heard {
    /// A record, not yet validated.
    Record {
        source: IpAddr,
        transport: Transport,
        record: Value,
        /// The DNS-SD instance name, for records heard over mDNS.
        instance: Option<Name>,
    },
    /// A beacon `bye`, or a DNS-SD record with a TTL of 0 that names the peer.
    Bye {
        source: IpAddr,
        id: String,
        session: String,
    },
    /// A DNS-SD PTR record with a TTL of 0 without TXT data.
    Goodbye { source: IpAddr, instance: Name },
}

/// Where a [`Listener`] delivers what it hears.
pub(crate) trait Sink: Send + Sync {
    /// Handles one thing heard. Returns a `status` datagram to send back to a beacon announce.
    fn heard(&self, heard: Heard) -> Option<Vec<u8>>;
}

/// Listens on the local network for a hub until dropped.
pub(crate) struct Listener {
    net: Arc<Net>,
    hosts: Vec<Ipv4Addr>,
    threads: Vec<JoinHandle<()>>,
}

impl Listener {
    /// Binds the sockets, starts listening and sends the first queries.
    pub(crate) fn start(
        config: Config,
        hosts: Vec<Ipv4Addr>,
        sink: Arc<dyn Sink>,
    ) -> Result<Self, Error> {
        let mut listener = Listener {
            net: Net::open(config)?,
            hosts,
            threads: Vec::new(),
        };
        let readers: [(&str, Reader); 3] = [
            ("funlink-lan-beacon", |net, sink| {
                net.receive(&net.beacon, |data, from| on_beacon(net, sink, data, from));
            }),
            ("funlink-lan-replies", |net, sink| {
                net.receive(&net.sender, |data, from| on_beacon(net, sink, data, from));
            }),
            ("funlink-lan-mdns", |net, sink| {
                net.receive(&net.mdns, |data, from| on_mdns(sink, data, from));
            }),
        ];
        for (name, reader) in readers {
            let net = listener.net.clone();
            let sink = sink.clone();
            let thread = thread::Builder::new()
                .name(name.into())
                .spawn(move || reader(&net, &*sink))?;
            listener.threads.push(thread);
        }
        let net = listener.net.clone();
        let hosts = listener.hosts.clone();
        let thread = thread::Builder::new()
            .name("funlink-lan-query".into())
            .spawn(move || query(&net, &hosts))?;
        listener.threads.push(thread);
        Ok(listener)
    }

    /// Sends mDNS and beacon queries now.
    pub(crate) fn search(&self) {
        search_beacon(&self.net, &self.hosts);
        self.net.send_mdns(&mdns_query());
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.net.close();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

fn search_beacon(net: &Net, hosts: &[Ipv4Addr]) {
    net.send_beacon(&Beacon::query());
    query_hosts(net, hosts);
}

fn query_hosts(net: &Net, hosts: &[Ipv4Addr]) {
    let query = Beacon::query();
    for &host in hosts {
        net.reply(SocketAddr::from((host, net.beacon_port)), &query);
    }
}

/// Queries over both transports at once and a second later, then over mDNS and the
/// entered hosts every 5 seconds.
fn query(net: &Net, hosts: &[Ipv4Addr]) {
    for round in 0.. {
        if round < 2 {
            search_beacon(net, hosts);
        } else {
            query_hosts(net, hosts);
        }
        net.send_mdns(&mdns_query());
        let pause = if round == 0 { REPEAT } else { MDNS_INTERVAL };
        if !net.sleep(pause) {
            return;
        }
    }
}

fn on_beacon(net: &Net, sink: &dyn Sink, data: &[u8], from: SocketAddr) {
    if !is_lan_source(from.ip()) {
        return;
    }
    match Beacon::read(data) {
        Some(Beacon::Announce(record)) => {
            let heard = Heard::Record {
                source: from.ip(),
                transport: Transport::Beacon,
                record,
                instance: None,
            };
            if let Some(status) = sink.heard(heard) {
                net.reply(from, &status);
            }
        }
        Some(Beacon::Bye { id, session }) => {
            sink.heard(Heard::Bye {
                source: from.ip(),
                id,
                session,
            });
        }
        _ => {}
    }
}

fn on_mdns(sink: &dyn Sink, data: &[u8], from: SocketAddr) {
    if !is_lan_source(from.ip()) {
        return;
    }
    let Some(message) = dns::Message::decode(data).filter(dns::Message::is_response) else {
        return;
    };
    let source = from.ip();
    for instance in read_response(&message) {
        let text =
            |record: &Value, key: &str| record.get(key).and_then(Value::as_str).map(str::to_owned);
        let heard = match instance.record {
            Some(record) if instance.bye => match (text(&record, "id"), text(&record, "session")) {
                (Some(id), Some(session)) => Heard::Bye {
                    source,
                    id,
                    session,
                },
                _ => Heard::Goodbye {
                    source,
                    instance: instance.name,
                },
            },
            Some(record) => Heard::Record {
                source,
                transport: Transport::Mdns,
                record,
                instance: Some(instance.name),
            },
            None if instance.bye => Heard::Goodbye {
                source,
                instance: instance.name,
            },
            None => continue,
        };
        sink.heard(heard);
    }
}
