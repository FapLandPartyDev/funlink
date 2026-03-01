// SPDX-License-Identifier: LGPL-3.0-or-later

//! The peer side: an mDNS responder and the beacon for one record.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::{dns, is_lan_source, jitter, Beacon, Config, LanRecord, Net};
use crate::protocol::HubStatus;
use crate::{lock, Error};

const INTERVAL: Duration = Duration::from_secs(5);
const REPEAT: Duration = Duration::from_secs(1);
/// Hubs ignore records of one peer less than 200 ms apart.
const MIN_GAP: Duration = Duration::from_millis(250);
/// Queries from one address, or over mDNS, are answered at most this often.
const ANSWER_GAP: Duration = Duration::from_secs(1);

type OnStatus = Box<dyn Fn(SocketAddr, HubStatus) + Send + Sync>;
type Job = fn(&Shared);

struct Shared {
    net: Arc<Net>,
    state: Mutex<State>,
    wake: Condvar,
    on_status: OnStatus,
    /// The beacon and one-shot mDNS askers answered directly, such as a hub on this machine
    /// over loopback. They hear the goodbye the same way.
    asked: Mutex<Asked>,
}

#[derive(Default)]
struct Asked {
    beacon: Vec<SocketAddr>,
    mdns: Vec<SocketAddr>,
}

/// At most this many direct askers per transport are remembered for the goodbye.
const MAX_ASKED: usize = 64;

fn remember(list: &mut Vec<SocketAddr>, from: SocketAddr) {
    if list.contains(&from) {
        return;
    }
    if list.len() >= MAX_ASKED {
        list.remove(0);
    }
    list.push(from);
}

struct State {
    record: LanRecord,
    beacon_due: Instant,
    beacon_sent: Option<Instant>,
    mdns_due: Option<Instant>,
    mdns_sent: Option<Instant>,
    /// Announce over mDNS once more, a second after the next announcement.
    mdns_repeat: bool,
}

/// Announces one record on the local network until dropped, then says goodbye.
pub(crate) struct Advertiser {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl Advertiser {
    /// Binds the sockets and starts announcing. `on_status` gets each hub `status`.
    pub(crate) fn start(
        config: Config,
        record: LanRecord,
        on_status: impl Fn(SocketAddr, HubStatus) + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        let net = Net::open(config)?;
        let now = Instant::now();
        let shared = Arc::new(Shared {
            net,
            state: Mutex::new(State {
                record,
                beacon_due: now,
                beacon_sent: None,
                mdns_due: Some(now),
                mdns_sent: None,
                mdns_repeat: true,
            }),
            wake: Condvar::new(),
            on_status: Box::new(on_status),
            asked: Mutex::default(),
        });
        let mut advertiser = Advertiser {
            shared,
            threads: Vec::new(),
        };
        let jobs: [(&str, Job); 4] = [
            ("funlink-lan-announce", announce),
            ("funlink-lan-beacon", answer_queries),
            ("funlink-lan-status", read_statuses),
            ("funlink-lan-mdns", answer_mdns),
        ];
        for (name, job) in jobs {
            let shared = advertiser.shared.clone();
            let thread = thread::Builder::new()
                .name(name.into())
                .spawn(move || job(&shared))?;
            advertiser.threads.push(thread);
        }
        Ok(advertiser)
    }

    /// Replaces the record and announces it on both transports soon.
    pub(crate) fn update(&self, record: LanRecord) {
        let mut state = lock(&self.shared.state);
        if state.record == record {
            return;
        }
        state.record = record;
        let now = Instant::now();
        let soon = |sent: Option<Instant>| sent.map_or(now, |sent| (sent + MIN_GAP).max(now));
        state.beacon_due = state.beacon_due.min(soon(state.beacon_sent));
        let mdns_due = soon(state.mdns_sent);
        state.mdns_due = Some(state.mdns_due.map_or(mdns_due, |due| due.min(mdns_due)));
        state.mdns_repeat = true;
        self.shared.wake.notify_all();
    }
}

impl Drop for Advertiser {
    fn drop(&mut self) {
        {
            let _state = lock(&self.shared.state);
            self.shared.net.close();
            self.shared.wake.notify_all();
        }
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
        let net = &self.shared.net;
        let state = lock(&self.shared.state);
        let asked = lock(&self.shared.asked);
        if let Some(goodbye) = state.record.response(0, Vec::new(), &net.addresses(), true) {
            net.send_mdns(&goodbye);
            for &to in &asked.mdns {
                let _ = net.mdns.send_to(&goodbye, to);
            }
        }
        let bye = Beacon::bye(&state.record.id, &state.record.session);
        net.send_beacon(&bye);
        for &to in &asked.beacon {
            net.reply(to, &bye);
        }
    }
}

/// Sends the beacon every 5 seconds and mDNS announcements when due.
fn announce(shared: &Shared) {
    let net = &shared.net;
    let mut state = lock(&shared.state);
    loop {
        if net.closed() {
            return;
        }
        let now = Instant::now();
        if now >= state.beacon_due {
            state.beacon_due = now + INTERVAL;
            state.beacon_sent = Some(now);
            let data = state.record.announce.clone();
            drop(state);
            net.send_beacon(&data);
            state = lock(&shared.state);
            continue;
        }
        if state.mdns_due.is_some_and(|due| now >= due) {
            state.mdns_due = state.mdns_repeat.then(|| now + REPEAT);
            state.mdns_repeat = false;
            state.mdns_sent = Some(now);
            let record = state.record.clone();
            drop(state);
            if let Some(packet) = record.response(0, Vec::new(), &net.addresses(), false) {
                net.send_mdns(&packet);
            }
            state = lock(&shared.state);
            continue;
        }
        let next = state
            .mdns_due
            .map_or(state.beacon_due, |due| due.min(state.beacon_due));
        state = shared
            .wake
            .wait_timeout(state, next - now)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
}

/// Answers beacon queries with an `announce` to the asker, at most once a second per address.
fn answer_queries(shared: &Shared) {
    let net = &shared.net;
    let mut answered: HashMap<IpAddr, Instant> = HashMap::new();
    net.receive(&net.beacon, |data, from| {
        if !is_lan_source(from.ip()) || Beacon::read(data) != Some(Beacon::Query) {
            return;
        }
        let now = Instant::now();
        answered.retain(|_, at| now.duration_since(*at) < ANSWER_GAP);
        if answered.contains_key(&from.ip()) {
            return;
        }
        answered.insert(from.ip(), now);
        if net.sleep(jitter()) {
            let data = lock(&shared.state).record.announce.clone();
            net.reply(from, &data);
            remember(&mut lock(&shared.asked).beacon, from);
        }
    });
}

/// Reads the `status` datagrams that hubs send back to the sending socket.
fn read_statuses(shared: &Shared) {
    let net = &shared.net;
    net.receive(&net.sender, |data, from| {
        let Some(Beacon::Status(value)) = Beacon::read(data) else {
            return;
        };
        let text = |key: &str| value.get(key).and_then(serde_json::Value::as_str);
        let ours = {
            let state = lock(&shared.state);
            text("id") == Some(state.record.id.as_str())
                && text("session") == Some(state.record.session.as_str())
        };
        if let Some(status) = crate::peer::read_status_value(&value).filter(|_| ours) {
            (shared.on_status)(from, status);
        }
    });
}

/// Answers mDNS queries for this peer's records by multicast after a short delay, or
/// directly to one-shot queriers that do not use the mDNS port.
fn answer_mdns(shared: &Shared) {
    let net = &shared.net;
    let mut answered: Option<Instant> = None;
    net.receive(&net.mdns, |data, from| {
        let Some(query) = dns::Message::decode(data).filter(|message| !message.is_response())
        else {
            return;
        };
        let record = lock(&shared.state).record.clone();
        if !query
            .questions
            .iter()
            .any(|question| record.answers(question))
        {
            return;
        }
        if from.port() != net.mdns_port {
            if let Some(packet) =
                record.response(query.id, query.questions, &net.addresses(), false)
            {
                let _ = net.mdns.send_to(&packet, from);
                remember(&mut lock(&shared.asked).mdns, from);
            }
            return;
        }
        let now = Instant::now();
        if answered.is_some_and(|at| now.duration_since(at) < ANSWER_GAP) {
            return;
        }
        answered = Some(now);
        if net.sleep(jitter()) {
            if let Some(packet) = record.response(0, Vec::new(), &net.addresses(), false) {
                net.send_mdns(&packet);
            }
        }
    });
}
