// SPDX-License-Identifier: LGPL-3.0-or-later

//! Funlink on the local network: DNS-SD over multicast DNS and the UDP beacon.

mod advertise;
mod dns;
mod listen;

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use socket2::{Domain, SockRef, Socket, Type};

use crate::protocol::{self, Announcement};
use crate::{lock, Error, ErrorCode};

pub(crate) use advertise::Advertiser;
pub(crate) use dns::Name;
pub(crate) use listen::{Heard, Listener, Sink, Transport};

/// The beacon port. `FUNLINK_LAN_PORT` replaces it.
const BEACON_PORT: u16 = 37420;
const MDNS_PORT: u16 = 5353;
const BEACON_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 37, 20);
const MDNS_GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
/// The largest beacon datagram, and the largest TXT data.
pub(crate) const MAX_DATAGRAM: usize = 1200;
const SERVICE: [&str; 3] = ["_funlink", "_udp", "local"];
const RECORD_TTL: u32 = 15;
const ADDRESS_TTL: u32 = 120;
/// How often blocked socket reads check whether to stop.
const POLL: Duration = Duration::from_millis(100);

/// Where the local network transports run. Tests override the ports and interfaces.
#[derive(Debug, Clone, Default)]
pub(crate) struct Config {
    pub(crate) beacon_port: Option<u16>,
    pub(crate) mdns_port: Option<u16>,
    /// Only these IPv4 interfaces, and no broadcast. `None` means every interface.
    pub(crate) interfaces: Option<Vec<Ipv4Addr>>,
}

impl Config {
    fn beacon_port(&self) -> u16 {
        let env = || {
            std::env::var("FUNLINK_LAN_PORT")
                .ok()
                .and_then(|raw| raw.trim().parse::<u16>().ok())
        };
        self.beacon_port
            .or_else(env)
            .filter(|&port| port > 0)
            .unwrap_or(BEACON_PORT)
    }

    fn mdns_port(&self) -> u16 {
        self.mdns_port.unwrap_or(MDNS_PORT)
    }
}

/// Whether a hub accepts packets from this address: loopback, private IPv4, link-local or
/// unique local IPv6.
pub(crate) fn is_lan_source(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(v4) => is_lan_source(IpAddr::V4(v4)),
            None => {
                let first = ip.segments()[0];
                ip.is_loopback() || first & 0xffc0 == 0xfe80 || first & 0xfe00 == 0xfc00
            }
        },
    }
}

/// A random delay of 20 to 120 milliseconds before answering a query.
fn jitter() -> Duration {
    let bytes = protocol::random::<2>().unwrap_or_default();
    Duration::from_millis(20 + u64::from(u16::from_le_bytes(bytes)) % 101)
}

/// The sockets of one side: the shared beacon port, a sending socket on a random port,
/// and the shared mDNS port.
pub(crate) struct Net {
    config: Config,
    beacon_port: u16,
    mdns_port: u16,
    beacon: UdpSocket,
    sender: UdpSocket,
    mdns: UdpSocket,
    /// The interfaces with group memberships. Its lock also serializes multicast sends,
    /// which switch the outgoing interface.
    joined: Mutex<Vec<Ipv4Addr>>,
    closed: AtomicBool,
}

impl Net {
    fn open(config: Config) -> Result<Arc<Net>, Error> {
        let beacon_port = config.beacon_port();
        let mdns_port = config.mdns_port();
        let net = Net {
            beacon: shared_socket(beacon_port, 1)?,
            sender: sender_socket()?,
            mdns: shared_socket(mdns_port, 255)?,
            config,
            beacon_port,
            mdns_port,
            joined: Mutex::new(Vec::new()),
            closed: AtomicBool::new(false),
        };
        net.interfaces(&mut lock(&net.joined));
        Ok(Arc::new(net))
    }

    fn closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
    }

    /// Sleeps in short steps. False when closed meanwhile.
    fn sleep(&self, duration: Duration) -> bool {
        let until = Instant::now() + duration;
        loop {
            if self.closed() {
                return false;
            }
            let now = Instant::now();
            if now >= until {
                return true;
            }
            thread::sleep((until - now).min(POLL));
        }
    }

    /// Joins the groups on interfaces that appeared and returns the ones to send on.
    fn interfaces(&self, joined: &mut Vec<Ipv4Addr>) -> Vec<Ipv4Addr> {
        let (all, send) = match &self.config.interfaces {
            Some(list) => (list.clone(), list.clone()),
            None => {
                let mut all: Vec<Ipv4Addr> = if_addrs::get_if_addrs()
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|interface| match interface.addr {
                        if_addrs::IfAddr::V4(v4) => Some(v4.ip),
                        if_addrs::IfAddr::V6(_) => None,
                    })
                    .collect();
                all.sort_unstable();
                all.dedup();
                let mut send: Vec<Ipv4Addr> =
                    all.iter().copied().filter(|ip| !ip.is_loopback()).collect();
                if !all.contains(&Ipv4Addr::LOCALHOST) {
                    all.push(Ipv4Addr::LOCALHOST);
                }
                if send.is_empty() {
                    send.push(Ipv4Addr::LOCALHOST);
                }
                (all, send)
            }
        };
        joined.retain(|ip| all.contains(ip));
        for ip in all {
            if joined.contains(&ip) {
                continue;
            }
            let member = |result: io::Result<()>| {
                result.is_ok()
                    || result.is_err_and(|error| error.kind() == io::ErrorKind::AddrInUse)
            };
            let beacon = member(self.beacon.join_multicast_v4(&BEACON_GROUP, &ip));
            let mdns = member(self.mdns.join_multicast_v4(&MDNS_GROUP, &ip));
            if beacon && mdns {
                joined.push(ip);
            }
        }
        send
    }

    /// The IPv4 addresses this side announces in A records.
    fn addresses(&self) -> Vec<Ipv4Addr> {
        self.interfaces(&mut lock(&self.joined))
    }

    fn multicast(&self, socket: &UdpSocket, group: SocketAddrV4, data: &[u8], broadcast: bool) {
        let mut joined = lock(&self.joined);
        for ip in self.interfaces(&mut joined) {
            if SockRef::from(socket).set_multicast_if_v4(&ip).is_ok() {
                let _ = socket.send_to(data, group);
            }
        }
        if broadcast && self.config.interfaces.is_none() {
            let _ = socket.send_to(data, (Ipv4Addr::BROADCAST, group.port()));
        }
    }

    /// Sends a beacon datagram to the group on every interface and as a broadcast.
    fn send_beacon(&self, data: &[u8]) {
        let group = SocketAddrV4::new(BEACON_GROUP, self.beacon_port);
        self.multicast(&self.sender, group, data, true);
    }

    /// Sends an mDNS message to the group on every interface, from the mDNS port.
    fn send_mdns(&self, data: &[u8]) {
        let group = SocketAddrV4::new(MDNS_GROUP, self.mdns_port);
        self.multicast(&self.mdns, group, data, false);
    }

    /// Sends a beacon datagram to one address from the sending socket.
    fn reply(&self, to: SocketAddr, data: &[u8]) {
        let _ = self.sender.send_to(data, to);
    }

    /// Reads datagrams until closed.
    fn receive(&self, socket: &UdpSocket, mut on: impl FnMut(&[u8], SocketAddr)) {
        let _ = socket.set_read_timeout(Some(POLL));
        let mut buffer = vec![0; 9000];
        while !self.closed() {
            match socket.recv_from(&mut buffer) {
                Ok((length, from)) => on(&buffer[..length], from),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                            | io::ErrorKind::ConnectionReset
                    ) => {}
                Err(_) => thread::sleep(POLL),
            }
        }
    }
}

/// A socket on a port that other peers and hubs, and mDNS daemons, share.
fn shared_socket(port: u16, ttl: u32) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(socket2::Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    #[cfg(all(
        unix,
        not(any(target_os = "solaris", target_os = "illumos", target_os = "cygwin"))
    ))]
    socket.set_reuse_port(true)?;
    socket.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
    let socket = UdpSocket::from(socket);
    socket.set_multicast_loop_v4(true)?;
    socket.set_multicast_ttl_v4(ttl)?;
    Ok(socket)
}

/// A socket on a random port, so that answers reach this program and no other.
fn sender_socket() -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_broadcast(true)?;
    socket.set_multicast_loop_v4(true)?;
    socket.set_multicast_ttl_v4(1)?;
    Ok(socket)
}

/// One beacon datagram.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Beacon {
    /// A peer's record.
    Announce(Value),
    /// A peer left.
    Bye { id: String, session: String },
    /// A hub asks peers to announce.
    Query,
    /// A hub's answer to an announce.
    Status(Value),
}

impl Beacon {
    /// Reads a datagram. `None` for anything a receiver must ignore.
    pub(crate) fn read(data: &[u8]) -> Option<Beacon> {
        if data.len() > MAX_DATAGRAM {
            return None;
        }
        let value: Value = serde_json::from_slice(data).ok()?;
        let object = value.as_object()?;
        if object.get("funlink").and_then(Value::as_u64) != Some(1) {
            return None;
        }
        let text = |key: &str| object.get(key).and_then(Value::as_str).map(str::to_owned);
        Some(match object.get("type").and_then(Value::as_str)? {
            "announce" => Beacon::Announce(value),
            "bye" => Beacon::Bye {
                id: text("id")?,
                session: text("session")?,
            },
            "query" => Beacon::Query,
            "status" => Beacon::Status(value),
            _ => return None,
        })
    }

    fn message(kind: &str, fields: Map<String, Value>) -> Vec<u8> {
        let mut object = Map::new();
        object.insert("funlink".into(), 1.into());
        object.insert("type".into(), kind.into());
        object.extend(fields);
        Value::Object(object).to_string().into_bytes()
    }

    pub(crate) fn query() -> Vec<u8> {
        Self::message("query", Map::new())
    }

    pub(crate) fn bye(id: &str, session: &str) -> Vec<u8> {
        let mut fields = Map::new();
        fields.insert("id".into(), id.into());
        fields.insert("session".into(), session.into());
        Self::message("bye", fields)
    }

    /// A hub's `status` for a peer, or `None` when it would exceed 1200 bytes.
    pub(crate) fn status(id: &str, session: &str, reply: Value) -> Option<Vec<u8>> {
        let mut fields = Map::new();
        fields.insert("id".into(), id.into());
        fields.insert("session".into(), session.into());
        if let Value::Object(reply) = reply {
            fields.extend(reply);
        }
        Some(Self::message("status", fields)).filter(|data| data.len() <= MAX_DATAGRAM)
    }
}

/// What a peer sends on the local network, built from its announcement.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LanRecord {
    id: String,
    session: String,
    /// The beacon `announce` datagram.
    announce: Vec<u8>,
    instance: Name,
    host: Name,
    port: u16,
    txt: Vec<Vec<u8>>,
}

fn too_big(what: &str) -> Error {
    Error::new(
        ErrorCode::InvalidAnnounce,
        format!("{what} of the local network record exceeds 1200 bytes"),
    )
}

impl LanRecord {
    /// Builds the local network record of a valid announcement: endpoints on `0.0.0.0`,
    /// no icon, no services without a network socket, and no `ext` over DNS-SD.
    pub(crate) fn new(announcement: &Announcement, session: &str) -> Result<Self, Error> {
        let invalid = |message: String| Error::new(ErrorCode::InvalidAnnounce, message);
        let services: Vec<_> = announcement
            .services
            .iter()
            .filter(|service| {
                !protocol::scheme(&service.endpoint)
                    .is_some_and(|scheme| scheme == "unix" || scheme == "serial")
            })
            .map(|service| {
                let mut service = service.clone();
                if let Some(endpoint) = protocol::replace_host(&service.endpoint, "0.0.0.0") {
                    service.endpoint = endpoint;
                }
                service
            })
            .collect();
        if services.is_empty() {
            return Err(invalid(
                "the local network record needs a service on a network socket".into(),
            ));
        }

        let mut fields = Map::new();
        fields.insert("id".into(), announcement.id.clone().into());
        fields.insert("session".into(), session.into());
        fields.insert("name".into(), announcement.name.clone().into());
        if let Some(version) = &announcement.version {
            fields.insert("version".into(), version.clone().into());
        }
        let services_json =
            serde_json::to_value(&services).map_err(|error| invalid(error.to_string()))?;
        fields.insert("services".into(), services_json);
        if !announcement.ext.is_empty() {
            fields.insert("ext".into(), Value::Object(announcement.ext.clone()));
        }
        let announce = Beacon::message("announce", fields);
        if announce.len() > MAX_DATAGRAM {
            return Err(too_big("the beacon datagram"));
        }

        let mut txt = vec![
            "v=1".to_owned(),
            format!("id={}", announcement.id),
            format!("s={session}"),
            format!("n={}", announcement.name),
        ];
        if let Some(version) = &announcement.version {
            txt.push(format!("ver={version}"));
        }
        for (i, service) in services.iter().enumerate() {
            txt.push(format!("p{i}={} {}", service.protocol, service.endpoint));
        }
        for (i, service) in services.iter().enumerate() {
            if service.features.iter().any(|feature| feature.contains(',')) {
                return Err(invalid(format!(
                    "services[{i}].features must not contain commas on the local network"
                )));
            }
            if !service.features.is_empty() {
                txt.push(format!("f{i}={}", service.features.join(",")));
            }
        }
        if let Some(long) = txt.iter().find(|string| string.len() > 255) {
            let key = long.split('=').next().unwrap_or_default();
            return Err(invalid(format!(
                "the DNS-SD TXT entry {key} exceeds 255 bytes"
            )));
        }
        if txt.iter().map(|string| string.len() + 1).sum::<usize>() > MAX_DATAGRAM {
            return Err(too_big("the TXT data"));
        }

        let mut cut = announcement.name.len().min(54);
        while !announcement.name.is_char_boundary(cut) {
            cut -= 1;
        }
        let short_session = &session[..session.len().min(8)];
        let instance = format!("{} {short_session}", &announcement.name[..cut]);
        Ok(LanRecord {
            id: announcement.id.clone(),
            session: session.to_owned(),
            announce,
            instance: Name(
                std::iter::once(instance)
                    .chain(SERVICE.iter().map(|label| (*label).to_owned()))
                    .collect(),
            ),
            host: Name::new([format!("funlink-{session}"), "local".into()]),
            port: protocol::url_port(&services[0].endpoint).unwrap_or(0),
            txt: txt.into_iter().map(String::into_bytes).collect(),
        })
    }

    /// The DNS-SD response: the PTR record as the answer, SRV, TXT and A as additional records.
    /// `goodbye` sets every TTL to 0.
    fn response(
        &self,
        id: u16,
        questions: Vec<dns::Question>,
        addresses: &[Ipv4Addr],
        goodbye: bool,
    ) -> Option<Vec<u8>> {
        let ttl = |ttl| if goodbye { 0 } else { ttl };
        let unique = dns::IN | dns::FLUSH;
        let mut additionals = vec![
            dns::Record {
                name: self.instance.clone(),
                class: unique,
                ttl: ttl(RECORD_TTL),
                data: dns::Data::Srv {
                    priority: 0,
                    weight: 0,
                    port: self.port,
                    target: self.host.clone(),
                },
            },
            dns::Record {
                name: self.instance.clone(),
                class: unique,
                ttl: ttl(RECORD_TTL),
                data: dns::Data::Txt(self.txt.clone()),
            },
        ];
        additionals.extend(addresses.iter().map(|&ip| dns::Record {
            name: self.host.clone(),
            class: unique,
            ttl: ttl(ADDRESS_TTL),
            data: dns::Data::A(ip),
        }));
        dns::Message {
            id,
            flags: dns::RESPONSE,
            questions,
            answers: vec![dns::Record {
                name: Name::new(SERVICE),
                class: dns::IN,
                ttl: ttl(RECORD_TTL),
                data: dns::Data::Ptr(self.instance.clone()),
            }],
            authorities: Vec::new(),
            additionals,
        }
        .encode()
    }

    /// Whether an mDNS question asks for one of this peer's records.
    fn answers(&self, question: &dns::Question) -> bool {
        let kind = question.kind;
        (question.name.same(&Name::new(SERVICE)) && matches!(kind, dns::PTR | dns::ANY))
            || (question.name.same(&self.instance)
                && matches!(kind, dns::SRV | dns::TXT | dns::ANY))
            || (question.name.same(&self.host) && matches!(kind, dns::A | dns::ANY))
    }
}

/// The PTR query for `_funlink._udp.local`, without known answers.
fn mdns_query() -> Vec<u8> {
    dns::Message {
        questions: vec![dns::Question {
            name: Name::new(SERVICE),
            kind: dns::PTR,
            class: dns::IN,
        }],
        ..dns::Message::default()
    }
    .encode()
    .unwrap_or_default()
}

/// A Funlink instance in an mDNS response.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Instance {
    pub(crate) name: Name,
    /// The record from the TXT data, when the response carries it.
    pub(crate) record: Option<Value>,
    /// A TTL of 0: the peer left.
    pub(crate) bye: bool,
}

/// Reads the Funlink instances of an mDNS response.
fn read_response(message: &dns::Message) -> Vec<Instance> {
    let service = Name::new(SERVICE);
    let mut instances: Vec<Instance> = Vec::new();
    for record in message.records() {
        let dns::Data::Ptr(name) = &record.data else {
            continue;
        };
        if !record.name.same(&service) || instances.iter().any(|known| known.name.same(name)) {
            continue;
        }
        let txt = message.records().find_map(|txt| match &txt.data {
            dns::Data::Txt(strings) if txt.name.same(name) => Some((strings, txt.ttl)),
            _ => None,
        });
        instances.push(Instance {
            name: name.clone(),
            record: txt.and_then(|(strings, _)| txt_record(strings)),
            bye: record.ttl == 0 || txt.is_some_and(|(_, ttl)| ttl == 0),
        });
    }
    instances
}

/// Turns TXT strings into a record for validation. `None` without `v=1`.
fn txt_record(strings: &[Vec<u8>]) -> Option<Value> {
    let mut pairs: HashMap<String, String> = HashMap::new();
    for string in strings {
        let string = std::str::from_utf8(string).ok()?;
        if let Some((key, value)) = string.split_once('=') {
            pairs
                .entry(key.to_ascii_lowercase())
                .or_insert_with(|| value.to_owned());
        }
    }
    if pairs.get("v").map(String::as_str) != Some("1") {
        return None;
    }
    let mut record = Map::new();
    for (key, field) in [
        ("id", "id"),
        ("s", "session"),
        ("n", "name"),
        ("ver", "version"),
    ] {
        if let Some(value) = pairs.get(key) {
            record.insert(field.into(), value.clone().into());
        }
    }
    let mut services = Vec::new();
    for i in 0..8 {
        let Some(service) = pairs.get(&format!("p{i}")) else {
            break;
        };
        let (protocol, endpoint) = service.split_once(' ').unwrap_or((service, ""));
        let mut object = Map::new();
        object.insert("protocol".into(), protocol.into());
        object.insert("endpoint".into(), endpoint.into());
        if let Some(features) = pairs.get(&format!("f{i}")) {
            let features: Vec<Value> = features
                .split(',')
                .filter(|feature| !feature.is_empty())
                .map(Into::into)
                .collect();
            object.insert("features".into(), features.into());
        }
        services.push(Value::Object(object));
    }
    record.insert("services".into(), services.into());
    Some(Value::Object(record))
}

#[cfg(test)]
mod tests;
