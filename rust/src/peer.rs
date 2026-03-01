// SPDX-License-Identifier: LGPL-3.0-or-later

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::lan::{self, LanRecord};
use crate::protocol::{self, Announcement, HubInfo, HubStatus, PeerState, Protocol};
use crate::{http, lock, Error, ErrorCode};

const INTERVAL: Duration = Duration::from_secs(5);
// Hubs refuse announces of one ID less than 200 ms apart.
const MIN_GAP: Duration = Duration::from_millis(250);
const TIMEOUT: Duration = Duration::from_secs(1);
// Hubs heard on the local network count until they stay silent this long.
const LAN_HUB_EXPIRY: Duration = Duration::from_secs(15);

type OnHubs = Box<dyn FnMut(&[HubStatus]) + Send>;

/// Announces an app to every Funlink hub on this machine, now and every 5 seconds.
///
/// Shorthand for `Announcer::builder(announcement).start()`. Fails without sending
/// anything when the announcement breaks a Funlink rule.
///
/// ```no_run
/// use funlink::{Announcement, Protocol};
/// let peer = funlink::announce(
///     Announcement::new("my-player", "My Player").service(Protocol::OfsWs, "ws://127.0.0.1:8080/ofs"),
/// )?;
/// # Ok::<(), funlink::Error>(())
/// ```
pub fn announce(announcement: Announcement) -> Result<Announcer, Error> {
    Announcer::builder(announcement).start()
}

/// Options for an [`Announcer`], from [`Announcer::builder`].
#[must_use]
pub struct AnnouncerBuilder {
    announcement: Announcement,
    on_hubs: Option<OnHubs>,
    port: Option<u16>,
    lan: bool,
    lan_config: lan::Config,
}

impl AnnouncerBuilder {
    /// Called on a background thread whenever the hubs that know this app, or their answers, change.
    pub fn on_hubs(mut self, on_hubs: impl FnMut(&[HubStatus]) + Send + 'static) -> Self {
        self.on_hubs = Some(Box::new(on_hubs));
        self
    }

    /// Also announces on the local network, over DNS-SD and the Funlink beacon, so hubs on
    /// other machines find this app. Off by default.
    ///
    /// The local network record carries the endpoints with the host `0.0.0.0`, which hubs
    /// replace with this machine's address, so the services must listen on a network
    /// interface, not only on loopback. It has no icon, leaves out `unix` and `serial`
    /// services, and carries `ext` only in the beacon. [`AnnouncerBuilder::start`] and
    /// [`Announcer::update`] fail with [`ErrorCode::InvalidAnnounce`] when it would exceed
    /// 1200 bytes. Hubs that answer appear in [`Announcer::hubs`] like local ones.
    ///
    /// ```no_run
    /// use funlink::{Announcement, Announcer, Protocol};
    /// let peer = Announcer::builder(
    ///     Announcement::new("sr6-a41c", "SR6").service(Protocol::TcodeUdp, "udp://127.0.0.1:8000"),
    /// )
    /// .lan(true)
    /// .start()?;
    /// # Ok::<(), funlink::Error>(())
    /// ```
    pub fn lan(mut self, lan: bool) -> Self {
        self.lan = lan;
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

    /// Validates the announcement and starts announcing on a background thread.
    pub fn start(self) -> Result<Announcer, Error> {
        let session = protocol::new_session()?;
        let body = to_body(&self.announcement, &session)?;
        let record = if self.lan {
            Some(LanRecord::new(&self.announcement, &session)?)
        } else {
            None
        };
        let now = Instant::now();
        let shared = Arc::new(Shared {
            session,
            ports: protocol::ports(self.port),
            state: Mutex::new(State {
                body,
                id: self.announcement.id,
                http_hubs: Vec::new(),
                lan_hubs: Vec::new(),
                hubs: Vec::new(),
                closed: false,
                last_round: now,
                due: now,
            }),
            wake: Condvar::new(),
            on_hubs: Mutex::new(self.on_hubs),
        });
        let lan = match record {
            Some(record) => {
                let shared = shared.clone();
                Some(lan::Advertiser::start(
                    self.lan_config,
                    record,
                    move |_: SocketAddr, status: HubStatus| {
                        report(&shared, |state| {
                            let now = Instant::now();
                            state
                                .lan_hubs
                                .retain(|(known, _)| known.hub.id != status.hub.id);
                            state.lan_hubs.push((status, now));
                        });
                    },
                )?)
            }
            None => None,
        };
        let thread = {
            let shared = shared.clone();
            thread::Builder::new()
                .name("funlink-announce".into())
                .spawn(move || run(&shared))?
        };
        Ok(Announcer {
            shared,
            thread: Some(thread),
            lan,
        })
    }
}

struct Shared {
    session: String,
    ports: Vec<u16>,
    state: Mutex<State>,
    wake: Condvar,
    on_hubs: Mutex<Option<OnHubs>>,
}

struct State {
    body: String,
    id: String,
    /// The hubs that answered the latest HTTP round.
    http_hubs: Vec<HubStatus>,
    /// The latest `status` of each hub on the local network, by hub ID.
    lan_hubs: Vec<(HubStatus, Instant)>,
    /// What [`Announcer::hubs`] returns: HTTP hubs, then local network hubs.
    hubs: Vec<HubStatus>,
    closed: bool,
    last_round: Instant,
    due: Instant,
}

/// A running announcement. Dropping it, or calling [`Announcer::close`], stops
/// announcing and tells every hub that this app left.
pub struct Announcer {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    lan: Option<lan::Advertiser>,
}

impl Announcer {
    /// Starts configuring an announcement, for example to add [`AnnouncerBuilder::on_hubs`].
    pub fn builder(announcement: Announcement) -> AnnouncerBuilder {
        AnnouncerBuilder {
            announcement,
            on_hubs: None,
            port: None,
            lan: false,
            lan_config: lan::Config::default(),
        }
    }

    /// This launch's session.
    pub fn session(&self) -> &str {
        &self.shared.session
    }

    /// The hubs that know this app: those that answered the latest round on this machine,
    /// then those on the local network that sent a status in the last 15 seconds.
    pub fn hubs(&self) -> Vec<HubStatus> {
        lock(&self.shared.state).hubs.clone()
    }

    /// Replaces the announcement, for example when a service starts or stops, and
    /// sends it as soon as hubs accept it.
    pub fn update(&self, announcement: Announcement) -> Result<(), Error> {
        let body = to_body(&announcement, &self.shared.session)?;
        let record = match self.lan {
            Some(_) => Some(LanRecord::new(&announcement, &self.shared.session)?),
            None => None,
        };
        let mut state = lock(&self.shared.state);
        state.body = body;
        state.id = announcement.id;
        state.due = state.due.min(state.last_round + MIN_GAP);
        self.shared.wake.notify_all();
        drop(state);
        if let (Some(lan), Some(record)) = (&self.lan, record) {
            lan.update(record);
        }
        Ok(())
    }

    /// Stops announcing and tells every hub that this app left. Same as dropping.
    pub fn close(self) {}
}

impl Drop for Announcer {
    fn drop(&mut self) {
        let id = {
            let mut state = lock(&self.shared.state);
            state.closed = true;
            state.id.clone()
        };
        self.shared.wake.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let bye = serde_json::json!({ "id": id, "session": self.shared.session }).to_string();
        post_all(&self.shared.ports, "bye", &bye);
        // Sends the mDNS goodbye and the beacon bye.
        self.lan.take();
    }
}

fn run(shared: &Shared) {
    loop {
        let body = {
            let mut state = lock(&shared.state);
            loop {
                if state.closed {
                    return;
                }
                let now = Instant::now();
                if now >= state.due {
                    break;
                }
                let wait = state.due - now;
                state = shared
                    .wake
                    .wait_timeout(state, wait)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            let now = Instant::now();
            state.last_round = now;
            state.due = now + INTERVAL;
            state.body.clone()
        };
        let hubs: Vec<HubStatus> = post_all(&shared.ports, "announce", &body)
            .into_iter()
            .filter_map(read_status)
            .collect();
        report(shared, |state| state.http_hubs = hubs);
    }
}

/// Applies a change to the known hubs and calls `on_hubs` when the combined list changed.
fn report(shared: &Shared, change: impl FnOnce(&mut State)) {
    let mut on_hubs = lock(&shared.on_hubs);
    let hubs = {
        let mut state = lock(&shared.state);
        if state.closed {
            return;
        }
        change(&mut state);
        let now = Instant::now();
        state
            .lan_hubs
            .retain(|(_, heard)| now.duration_since(*heard) <= LAN_HUB_EXPIRY);
        let mut hubs = state.http_hubs.clone();
        for (status, _) in &state.lan_hubs {
            if !hubs.iter().any(|known| known.hub.id == status.hub.id) {
                hubs.push(status.clone());
            }
        }
        if state.hubs == hubs {
            return;
        }
        state.hubs.clone_from(&hubs);
        hubs
    };
    if let Some(on_hubs) = on_hubs.as_mut() {
        on_hubs(&hubs);
    }
}

fn post_all(ports: &[u16], path: &str, body: &str) -> Vec<Option<(u16, Vec<u8>)>> {
    thread::scope(|scope| {
        let posts: Vec<_> = ports
            .iter()
            .map(|&port| scope.spawn(move || http::post(port, path, body, TIMEOUT)))
            .collect();
        posts
            .into_iter()
            .map(|post| post.join().ok().flatten())
            .collect()
    })
}

fn to_body(announcement: &Announcement, session: &str) -> Result<String, Error> {
    let mut value = serde_json::to_value(announcement)
        .map_err(|error| Error::new(ErrorCode::InvalidAnnounce, error.to_string()))?;
    protocol::parse_record(&value, false)?;
    if let Value::Object(record) = &mut value {
        record.insert("session".into(), session.into());
    }
    Ok(value.to_string())
}

fn read_status(response: Option<(u16, Vec<u8>)>) -> Option<HubStatus> {
    let (200, body) = response? else {
        return None;
    };
    let value: Value = serde_json::from_slice(&body).ok()?;
    read_status_value(&value)
}

/// Reads a hub's answer to an announce, from HTTP or a beacon `status`.
pub(crate) fn read_status_value(value: &Value) -> Option<HubStatus> {
    let hub = value.get("hub")?;
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    let supported = value
        .get("supported")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(Protocol::from_wire)
                .collect()
        })
        .unwrap_or_default();
    Some(HubStatus {
        hub: HubInfo {
            id: text(hub, "id")?,
            name: text(hub, "name")?,
            version: text(hub, "version"),
        },
        supported,
        state: value
            .get("state")
            .and_then(Value::as_str)
            .map_or(PeerState::Available, PeerState::from_wire),
    })
}

impl std::fmt::Debug for Announcer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Announcer")
            .field("session", &self.shared.session)
            .field("ports", &self.shared.ports)
            .finish_non_exhaustive()
    }
}
