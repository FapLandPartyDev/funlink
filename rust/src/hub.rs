// SPDX-License-Identifier: LGPL-3.0-or-later

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::http::{self, Head};
use crate::lan::{self, Beacon, Heard, Name, Transport};
use crate::protocol::{self, Announcement, HubInfo, PeerState, Protocol, Service};
use crate::{lock, Error, ErrorCode};

const EXPIRY: Duration = Duration::from_secs(15);
const MIN_GAP: Duration = Duration::from_millis(200);
const MAX_PEERS: usize = 64;
const MAX_LAN_PEERS: usize = 64;
const MAX_PER_ADDRESS: usize = 8;
/// A hub sends a peer on the local network at most one `status` this often.
const STATUS_GAP: Duration = Duration::from_secs(1);
const MAX_BODY: usize = 96 * 1024;
const ANNOUNCE: &str = "/funlink/v1/announce";
const BYE: &str = "/funlink/v1/bye";

/// An app that announced itself to a hub. A snapshot; [`HubEvent::Updated`] brings new ones.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Peer {
    /// Stable ID of the peer's installation.
    pub id: String,
    /// Random for each launch of the peer.
    pub session: String,
    /// Display name.
    pub name: String,
    /// Display version.
    pub version: Option<String>,
    /// `data:image/png;base64,...` icon.
    pub icon: Option<String>,
    /// Every announced service, in announced order.
    pub services: Vec<Service>,
    /// Application data under reverse domain keys.
    pub ext: Map<String, Value>,
    /// The browser origin that sent the announce, when browsers are allowed.
    pub origin: Option<String>,
    /// The source address of a peer heard on the local network, which its endpoints point
    /// to. `None` for peers that announced over HTTP on this machine.
    pub address: Option<IpAddr>,
    /// What this hub thinks of the peer.
    pub state: PeerState,
    /// The announced services this hub supports, in announced order.
    pub usable: Vec<Service>,
}

/// Why a peer left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LostReason {
    /// The peer said bye.
    Bye,
    /// No announce arrived for 15 seconds.
    Expired,
    /// The peer announced a new session. A [`HubEvent::Found`] follows.
    Restarted,
}

/// A peer that appeared, changed or left.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum HubEvent {
    /// A new peer, or a restarted one.
    Found(Peer),
    /// A known peer changed its record or state.
    Updated(Peer),
    /// A peer left.
    Lost {
        /// The last snapshot of the peer.
        peer: Peer,
        /// Why it left.
        reason: LostReason,
    },
}

impl HubEvent {
    /// The peer the event is about.
    pub fn peer(&self) -> &Peer {
        match self {
            Self::Found(peer) | Self::Updated(peer) | Self::Lost { peer, .. } => peer,
        }
    }
}

/// Options for a [`Hub`], from [`Hub::builder`].
#[must_use]
pub struct HubBuilder {
    info: HubInfo,
    supports: Vec<Protocol>,
    allow_browsers: bool,
    port: Option<u16>,
    lan: bool,
    lan_config: lan::Config,
    query_hosts: Vec<Ipv4Addr>,
}

impl HubBuilder {
    /// Sets the display version.
    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.info.version = Some(version.into());
        self
    }

    /// Sets a stable hub ID. Defaults to a random ID per start.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.info.id = id.into();
        self
    }

    /// Adds protocols this hub can connect to. Peers offering none of them are `unsupported`.
    pub fn supports(mut self, protocols: impl IntoIterator<Item = Protocol>) -> Self {
        for protocol in protocols {
            if !self.supports.contains(&protocol) {
                self.supports.push(protocol);
            }
        }
        self
    }

    /// Accepts announces from web pages and answers their CORS preflights. Off by default.
    pub fn allow_browsers(mut self, allow: bool) -> Self {
        self.allow_browsers = allow;
        self
    }

    /// Also finds peers on other machines of the local network, over DNS-SD and the
    /// Funlink beacon. Off by default; turn it on only when the user asks for it.
    ///
    /// Such peers have an [`Peer::address`], and the host of each endpoint is that address.
    /// The hub listens on UDP port 37420 (`FUNLINK_LAN_PORT` replaces it) and 5353, shared
    /// with other programs, and accepts only private, link-local and loopback sources.
    ///
    /// ```no_run
    /// use funlink::{Hub, HubEvent, Protocol};
    /// let hub = Hub::builder("My Player")
    ///     .supports([Protocol::TcodeUdp])
    ///     .lan(true)
    ///     .start(|event| {
    ///         if let HubEvent::Found(peer) = event {
    ///             println!("{} at {:?}", peer.name, peer.address);
    ///         }
    ///     })?;
    /// hub.search();
    /// # Ok::<(), funlink::Error>(())
    /// ```
    pub fn lan(mut self, lan: bool) -> Self {
        self.lan = lan;
        self
    }

    /// Adds addresses that also get beacon queries, such as peers on another subnet that the
    /// user entered. Only IPv4 addresses are used. Needs [`HubBuilder::lan`].
    pub fn query_hosts(mut self, hosts: impl IntoIterator<Item = IpAddr>) -> Self {
        for host in hosts {
            if let IpAddr::V4(host) = host {
                if !self.query_hosts.contains(&host) {
                    self.query_hosts.push(host);
                }
            }
        }
        self
    }

    #[doc(hidden)]
    pub fn port(mut self, port: u16) -> Self {
        self.port = Some(port);
        self
    }

    /// Uses these ports for the beacon and mDNS instead of 37420 and 5353.
    #[doc(hidden)]
    pub fn lan_ports(mut self, beacon: u16, mdns: u16) -> Self {
        self.lan_config.beacon_port = Some(beacon);
        self.lan_config.mdns_port = Some(mdns);
        self
    }

    /// Uses only these IPv4 interfaces on the local network, and no broadcast.
    #[doc(hidden)]
    pub fn lan_interfaces(mut self, interfaces: impl IntoIterator<Item = Ipv4Addr>) -> Self {
        self.lan_config.interfaces = Some(interfaces.into_iter().collect());
        self
    }

    /// Binds the first free Funlink port and starts serving.
    ///
    /// `on_event` runs on a dedicated thread, one event at a time, in order.
    pub fn start(
        mut self,
        mut on_event: impl FnMut(HubEvent) + Send + 'static,
    ) -> Result<Hub, Error> {
        if self.info.id.is_empty() {
            self.info.id = protocol::new_uuid()?;
        }
        let (listener, port) = listen(&protocol::ports(self.port))?;
        let (events, received) = channel::<HubEvent>();
        thread::Builder::new()
            .name("funlink-events".into())
            .spawn(move || {
                for event in received {
                    let _ = catch_unwind(AssertUnwindSafe(|| on_event(event)));
                }
            })?;
        let inner = Arc::new(Inner {
            info: self.info,
            supported: self.supports,
            allow_browsers: self.allow_browsers,
            port,
            uid: own_uid(),
            state: Mutex::new(State {
                entries: Vec::new(),
                events,
                closed: false,
            }),
            stop: Mutex::new(false),
            stopped: Condvar::new(),
        });
        let lan = if self.lan {
            let sink: Arc<dyn lan::Sink> = inner.clone();
            Some(lan::Listener::start(
                self.lan_config,
                self.query_hosts,
                sink,
            )?)
        } else {
            None
        };
        let accept = {
            let inner = inner.clone();
            thread::Builder::new()
                .name("funlink-hub".into())
                .spawn(move || accept(&inner, listener))?
        };
        let sweep = {
            let inner = inner.clone();
            thread::Builder::new()
                .name("funlink-sweep".into())
                .spawn(move || sweep(&inner))?
        };
        Ok(Hub {
            inner,
            threads: vec![accept, sweep],
            lan,
        })
    }
}

struct Entry {
    key: String,
    peer: Peer,
    seen: Instant,
    /// What the hub knows about a peer on the local network.
    lan: Option<LanEntry>,
}

#[derive(Default)]
struct LanEntry {
    /// When each transport last delivered an accepted record.
    heard: [Option<Instant>; 2],
    /// The DNS-SD instance name.
    instance: Option<Name>,
    /// When the beacon record was last heard, and its `ext`.
    beacon: Option<(Instant, Map<String, Value>)>,
    status_sent: Option<Instant>,
    /// Other source addresses the same launch was heard from, such as a second interface.
    aliases: Vec<IpAddr>,
}

struct State {
    entries: Vec<Entry>,
    events: Sender<HubEvent>,
    closed: bool,
}

impl State {
    fn emit(&self, event: HubEvent) {
        if !self.closed {
            let _ = self.events.send(event);
        }
    }

    fn position(&self, key: &str) -> Option<usize> {
        self.entries.iter().position(|entry| entry.key == key)
    }

    fn remove(&mut self, index: usize, reason: LostReason) {
        let entry = self.entries.remove(index);
        self.emit(HubEvent::Lost {
            peer: entry.peer,
            reason,
        });
    }
}

struct Inner {
    info: HubInfo,
    supported: Vec<Protocol>,
    allow_browsers: bool,
    port: u16,
    uid: Option<u32>,
    state: Mutex<State>,
    stop: Mutex<bool>,
    stopped: Condvar,
}

/// A running hub. Dropping it, or calling [`Hub::close`], stops it.
///
/// ```no_run
/// use funlink::{Hub, HubEvent, PeerState, Protocol};
/// let hub = Hub::builder("My Player")
///     .supports([Protocol::ButtplugWs])
///     .start(|event| match event {
///         HubEvent::Found(peer) => println!("offer to connect to {}", peer.name),
///         HubEvent::Lost { peer, reason } => println!("{} left: {reason:?}", peer.name),
///         _ => {}
///     })?;
/// println!("listening on {}", hub.port());
/// # Ok::<(), funlink::Error>(())
/// ```
pub struct Hub {
    inner: Arc<Inner>,
    threads: Vec<JoinHandle<()>>,
    lan: Option<lan::Listener>,
}

impl Hub {
    /// Starts configuring a hub with a display name.
    pub fn builder(name: impl Into<String>) -> HubBuilder {
        HubBuilder {
            info: HubInfo {
                id: String::new(),
                name: name.into(),
                version: None,
            },
            supports: Vec::new(),
            allow_browsers: false,
            port: None,
            lan: false,
            lan_config: lan::Config::default(),
            query_hosts: Vec::new(),
        }
    }

    /// Who this hub is, as sent to peers.
    pub fn info(&self) -> &HubInfo {
        &self.inner.info
    }

    /// The bound port.
    pub fn port(&self) -> u16 {
        self.inner.port
    }

    /// The protocols this hub supports.
    pub fn supported(&self) -> &[Protocol] {
        &self.inner.supported
    }

    /// The known peers, oldest first.
    pub fn peers(&self) -> Vec<Peer> {
        let state = lock(&self.inner.state);
        state
            .entries
            .iter()
            .map(|entry| entry.peer.clone())
            .collect()
    }

    /// Records what the user did with a peer. `Dismissed` lasts until the peer restarts.
    ///
    /// Returns the new snapshot, or `None` when the peer is gone. A peer without usable
    /// services stays `Unsupported`.
    pub fn set_state(&self, peer: &Peer, state: PeerState) -> Option<Peer> {
        let mut hub = lock(&self.inner.state);
        let index = hub.position(&peer_key(peer))?;
        let entry = &mut hub.entries[index];
        if entry.peer.session != peer.session {
            return None;
        }
        let next = self.inner.with_state(entry.peer.clone(), state);
        if next.state != entry.peer.state {
            entry.peer = next.clone();
            hub.emit(HubEvent::Updated(next.clone()));
        }
        Some(next)
    }

    /// Asks peers on the local network to announce themselves now, over DNS-SD and the
    /// beacon. Does nothing unless [`HubBuilder::lan`] is on.
    pub fn search(&self) {
        if let Some(lan) = &self.lan {
            lan.search();
        }
    }

    /// Stops the hub. Same as dropping.
    pub fn close(self) {}
}

impl Drop for Hub {
    fn drop(&mut self) {
        lock(&self.inner.state).closed = true;
        self.lan.take();
        *lock(&self.inner.stop) = true;
        self.inner.stopped.notify_all();
        // Wake the accept loop.
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, self.inner.port));
        let _ = TcpStream::connect_timeout(&address, Duration::from_millis(200));
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

fn key(origin: Option<&str>, id: &str) -> String {
    format!("{}\n{id}", origin.unwrap_or_default())
}

/// The key of a peer on the local network. Origins never start with a control character.
fn lan_key(address: IpAddr, id: &str) -> String {
    format!("\u{1}{address}\n{id}")
}

fn peer_key(peer: &Peer) -> String {
    match peer.address {
        Some(address) => lan_key(address, &peer.id),
        None => key(peer.origin.as_deref(), &peer.id),
    }
}

fn listen(ports: &[u16]) -> Result<(TcpListener, u16), Error> {
    for &port in ports {
        match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
            Ok(listener) => return Ok((listener, port)),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
                ) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(Error::new(ErrorCode::NoPort, "every Funlink port is taken"))
}

fn accept(inner: &Arc<Inner>, listener: TcpListener) {
    for stream in listener.incoming() {
        if *lock(&inner.stop) {
            return;
        }
        if let Ok(stream) = stream {
            let inner = inner.clone();
            let _ = thread::Builder::new()
                .name("funlink-request".into())
                .spawn(move || serve(&inner, stream));
        }
    }
}

fn sweep(inner: &Inner) {
    let mut stop = lock(&inner.stop);
    loop {
        stop = inner
            .stopped
            .wait_timeout(stop, Duration::from_secs(1))
            .unwrap_or_else(PoisonError::into_inner)
            .0;
        if *stop {
            return;
        }
        let mut state = lock(&inner.state);
        let (expired, kept) = std::mem::take(&mut state.entries)
            .into_iter()
            .partition(|entry| entry.seen.elapsed() > EXPIRY);
        state.entries = kept;
        for entry in expired {
            state.emit(HubEvent::Lost {
                peer: entry.peer,
                reason: LostReason::Expired,
            });
        }
    }
}

fn serve(inner: &Inner, mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let Some(head) = http::read_head(&mut stream) else {
        return;
    };
    let mut headers = Vec::new();
    match inner.handle(&head, &mut stream, &mut headers) {
        Ok(Some(body)) => {
            headers.push(("Content-Type", "application/json".into()));
            http::respond(&mut stream, (200, "OK"), &headers, body.as_bytes());
        }
        Ok(None) => http::respond(&mut stream, (204, "No Content"), &headers, b""),
        Err(Error::Funlink { code, message }) => {
            headers.push(("Content-Type", "application/json".into()));
            let body = serde_json::json!({ "code": code.as_str(), "message": message });
            http::respond(
                &mut stream,
                code.status(),
                &headers,
                body.to_string().as_bytes(),
            );
        }
        Err(_) => {}
    }
}

impl Inner {
    /// Answers one request: `Some(json)` for 200, `None` for 204.
    fn handle(
        &self,
        head: &Head,
        stream: &mut TcpStream,
        headers: &mut Vec<(&'static str, String)>,
    ) -> Result<Option<String>, Error> {
        let port = self.port;
        let host = head.header("host").unwrap_or_default();
        if host != format!("127.0.0.1:{port}")
            && host != format!("localhost:{port}")
            && host != format!("[::1]:{port}")
        {
            return Err(Error::new(
                ErrorCode::Forbidden,
                "the Host header was rejected",
            ));
        }
        let origin = head.header("origin").map(str::to_owned);
        if let Some(origin) = &origin {
            if !self.allow_browsers {
                return Err(Error::new(
                    ErrorCode::Forbidden,
                    "the Origin header was rejected",
                ));
            }
            headers.push(("Access-Control-Allow-Origin", origin.clone()));
            headers.push(("Vary", "Origin".into()));
        }
        if !same_user(stream, self.uid) {
            return Err(Error::new(
                ErrorCode::Forbidden,
                "the request came from another user",
            ));
        }
        let known = head.path == ANNOUNCE || head.path == BYE;
        if head.method == "OPTIONS" && origin.is_some() && known {
            headers.push(("Access-Control-Allow-Methods", "POST".into()));
            headers.push(("Access-Control-Allow-Headers", "Content-Type".into()));
            return Ok(None);
        }
        if head.method != "POST" || !known {
            return Err(Error::new(ErrorCode::NotFound, "unknown path"));
        }
        let body = read_json(head, stream)?;

        if head.path == BYE {
            let id = body.get("id").and_then(Value::as_str).unwrap_or_default();
            let session = body.get("session").and_then(Value::as_str);
            let mut state = lock(&self.state);
            if let Some(index) = state.position(&key(origin.as_deref(), id)) {
                if Some(state.entries[index].peer.session.as_str()) == session {
                    let entry = state.entries.remove(index);
                    state.emit(HubEvent::Lost {
                        peer: entry.peer,
                        reason: LostReason::Bye,
                    });
                }
            }
            return Ok(None);
        }

        let (session, announcement) = protocol::parse_record(&body, true)?;
        let key = key(origin.as_deref(), &announcement.id);
        let now = Instant::now();
        let mut state = lock(&self.state);
        let index = state.position(&key);
        if let Some(index) = index {
            if now.duration_since(state.entries[index].seen) < MIN_GAP {
                return Err(Error::new(
                    ErrorCode::RateLimited,
                    "announces are too frequent",
                ));
            }
        } else if state
            .entries
            .iter()
            .filter(|entry| entry.peer.address.is_none())
            .count()
            >= MAX_PEERS
        {
            return Err(Error::new(ErrorCode::RateLimited, "too many peers"));
        }

        let peer = self.upsert(
            &mut state,
            key,
            index,
            announcement,
            session,
            origin,
            None,
            now,
        );
        // The same launch heard on the local network is this peer; HTTP wins.
        while let Some(index) = state.entries.iter().position(|entry| {
            entry.peer.address.is_some()
                && entry.peer.id == peer.id
                && entry.peer.session == peer.session
        }) {
            state.remove(index, LostReason::Bye);
        }
        Ok(Some(self.reply(&peer).to_string()))
    }

    /// Stores a valid record under `key`, at `index` when known, and reports the change.
    /// Returns the new snapshot.
    #[allow(clippy::too_many_arguments)]
    fn upsert(
        &self,
        state: &mut State,
        key: String,
        index: Option<usize>,
        announcement: Announcement,
        session: String,
        origin: Option<String>,
        address: Option<IpAddr>,
        now: Instant,
    ) -> Peer {
        match index {
            Some(index) if state.entries[index].peer.session == session => {
                let entry = &mut state.entries[index];
                let peer = self.snapshot(announcement, session, origin, address, entry.peer.state);
                entry.seen = now;
                if peer != entry.peer {
                    entry.peer = peer.clone();
                    state.emit(HubEvent::Updated(peer.clone()));
                }
                peer
            }
            _ => {
                let peer =
                    self.snapshot(announcement, session, origin, address, PeerState::Available);
                let entry = Entry {
                    key,
                    peer: peer.clone(),
                    seen: now,
                    lan: None,
                };
                if let Some(index) = index {
                    let old = std::mem::replace(&mut state.entries[index], entry);
                    state.emit(HubEvent::Lost {
                        peer: old.peer,
                        reason: LostReason::Restarted,
                    });
                } else {
                    state.entries.push(entry);
                }
                state.emit(HubEvent::Found(peer.clone()));
                peer
            }
        }
    }

    /// Handles a record heard on the local network. Returns the `status` to send back
    /// to a beacon announce.
    fn lan_record(
        &self,
        source: IpAddr,
        transport: Transport,
        record: &Value,
        instance: Option<Name>,
    ) -> Option<Vec<u8>> {
        let (session, mut announcement) = protocol::parse_lan_record(record, source).ok()?;
        let now = Instant::now();
        let mut state = lock(&self.state);
        let over_http = state.entries.iter().any(|entry| {
            entry.peer.address.is_none()
                && entry.peer.id == announcement.id
                && entry.peer.session == session
        });
        if over_http {
            return None;
        }
        let key = lan_key(source, &announcement.id);
        let index = state.position(&key);
        // The same launch heard from another address, such as over a second interface, is
        // only a sign of life of the entry that already exists.
        if !index.is_some_and(|index| state.entries[index].peer.session == session) {
            let alias = state.entries.iter_mut().find(|entry| {
                entry.peer.address.is_some()
                    && entry.peer.id == announcement.id
                    && entry.peer.session == session
            });
            if let Some(entry) = alias {
                entry.seen = now;
                let lan = entry.lan.get_or_insert_with(LanEntry::default);
                if !lan.aliases.contains(&source) && lan.aliases.len() < MAX_PER_ADDRESS {
                    lan.aliases.push(source);
                }
                // A beacon announce still gets its status, which reports the entry's state.
                if transport != Transport::Beacon
                    || lan
                        .status_sent
                        .is_some_and(|sent| now.duration_since(sent) < STATUS_GAP)
                {
                    return None;
                }
                lan.status_sent = Some(now);
                let peer = entry.peer.clone();
                drop(state);
                return Beacon::status(&peer.id, &peer.session, self.reply(&peer));
            }
        }
        let slot = transport as usize;
        match index {
            Some(index) => {
                let heard = state.entries[index]
                    .lan
                    .as_ref()
                    .and_then(|lan| lan.heard[slot]);
                if heard.is_some_and(|heard| now.duration_since(heard) < MIN_GAP) {
                    return None;
                }
            }
            None => {
                let lan = || {
                    state
                        .entries
                        .iter()
                        .filter(|entry| entry.peer.address.is_some())
                };
                if lan().count() >= MAX_LAN_PEERS
                    || lan()
                        .filter(|entry| entry.peer.address == Some(source))
                        .count()
                        >= MAX_PER_ADDRESS
                {
                    return None;
                }
            }
        }
        let mut lan = match index {
            Some(index) if state.entries[index].peer.session == session => {
                state.entries[index].lan.take().unwrap_or_default()
            }
            _ => LanEntry::default(),
        };
        lan.heard[slot] = Some(now);
        if instance.is_some() {
            lan.instance = instance;
        }
        match transport {
            Transport::Beacon => lan.beacon = Some((now, announcement.ext.clone())),
            // DNS-SD has no ext; the beacon's stays until it changes or expires.
            Transport::Mdns => {
                lan.beacon = lan
                    .beacon
                    .take()
                    .filter(|(heard, _)| now.duration_since(*heard) <= EXPIRY);
                announcement.ext = lan
                    .beacon
                    .as_ref()
                    .map(|(_, ext)| ext.clone())
                    .unwrap_or_default();
            }
        }
        let id = announcement.id.clone();
        let peer = self.upsert(
            &mut state,
            key.clone(),
            index,
            announcement,
            session,
            None,
            Some(source),
            now,
        );
        let send_status = transport == Transport::Beacon
            && !lan
                .status_sent
                .is_some_and(|sent| now.duration_since(sent) < STATUS_GAP);
        if send_status {
            lan.status_sent = Some(now);
        }
        if let Some(index) = state.position(&key) {
            state.entries[index].lan = Some(lan);
        }
        drop(state);
        if !send_status {
            return None;
        }
        Beacon::status(&id, &peer.session, self.reply(&peer))
    }

    fn reply(&self, peer: &Peer) -> Value {
        serde_json::json!({
            "hub": self.info,
            "supported": self.supported,
            "state": peer.state,
        })
    }

    fn snapshot(
        &self,
        announcement: Announcement,
        session: String,
        origin: Option<String>,
        address: Option<IpAddr>,
        state: PeerState,
    ) -> Peer {
        let peer = Peer {
            id: announcement.id,
            session,
            name: announcement.name,
            version: announcement.version,
            icon: announcement.icon,
            services: announcement.services,
            ext: announcement.ext,
            origin,
            address,
            state,
            usable: Vec::new(),
        };
        self.with_state(peer, state)
    }

    fn with_state(&self, mut peer: Peer, state: PeerState) -> Peer {
        peer.usable = peer
            .services
            .iter()
            .filter(|service| self.supported.contains(&service.protocol))
            .cloned()
            .collect();
        peer.state = match state {
            _ if peer.usable.is_empty() => PeerState::Unsupported,
            PeerState::Unsupported => PeerState::Available,
            state => state,
        };
        peer
    }
}

impl lan::Sink for Inner {
    fn heard(&self, heard: Heard) -> Option<Vec<u8>> {
        match heard {
            Heard::Record {
                source,
                transport,
                record,
                instance,
            } => self.lan_record(source, transport, &record, instance),
            // A bye from any address the launch was heard from removes its entry.
            Heard::Bye { id, session, .. } => {
                let mut state = lock(&self.state);
                let index = state.entries.iter().position(|entry| {
                    entry.peer.address.is_some()
                        && entry.peer.id == id
                        && entry.peer.session == session
                });
                if let Some(index) = index {
                    state.remove(index, LostReason::Bye);
                }
                None
            }
            Heard::Goodbye { source, instance } => {
                let mut state = lock(&self.state);
                let index = state.entries.iter().position(|entry| {
                    let Some(lan) = &entry.lan else {
                        return false;
                    };
                    (entry.peer.address == Some(source) || lan.aliases.contains(&source))
                        && lan
                            .instance
                            .as_ref()
                            .is_some_and(|name| name.same(&instance))
                });
                if let Some(index) = index {
                    state.remove(index, LostReason::Bye);
                }
                None
            }
        }
    }
}

fn read_json(head: &Head, stream: &mut TcpStream) -> Result<Value, Error> {
    let too_large = || Error::new(ErrorCode::TooLarge, "the body exceeds 96 KiB");
    let length = match head.header("content-length") {
        Some(length) => length.parse::<usize>().map_err(|_| {
            Error::new(
                ErrorCode::InvalidAnnounce,
                "the Content-Length header is invalid",
            )
        })?,
        None if head.header("transfer-encoding").is_some() => {
            return Err(Error::new(
                ErrorCode::InvalidAnnounce,
                "the body needs a Content-Length",
            ))
        }
        None => 0,
    };
    if length > MAX_BODY {
        return Err(too_large());
    }
    let body = http::read_body(stream, head, length)?;
    serde_json::from_slice(&body)
        .map_err(|_| Error::new(ErrorCode::InvalidAnnounce, "the body is not JSON"))
}

#[cfg(target_os = "linux")]
pub(crate) fn own_uid() -> Option<u32> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find_map(|line| line.strip_prefix("Uid:"))?;
    line.split_whitespace().next()?.parse().ok()
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn own_uid() -> Option<u32> {
    None
}

/// On Linux, whether the connecting process runs as this user. Elsewhere always true.
pub(crate) fn same_user(stream: &TcpStream, uid: Option<u32>) -> bool {
    let (Some(uid), Ok(local), Ok(remote)) = (uid, stream.local_addr(), stream.peer_addr()) else {
        return true;
    };
    let Ok(table) = std::fs::read_to_string("/proc/net/tcp") else {
        // Without /proc the owner is unknown.
        return true;
    };
    let local = format!(":{:04X}", local.port());
    let remote = format!(":{:04X}", remote.port());
    for line in table.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() > 7 && fields[1].ends_with(&remote) && fields[2].ends_with(&local) {
            return fields[7].parse() == Ok(uid);
        }
    }
    true
}

impl std::fmt::Debug for Hub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hub")
            .field("info", &self.inner.info)
            .field("port", &self.inner.port)
            .field("supported", &self.inner.supported)
            .finish_non_exhaustive()
    }
}
