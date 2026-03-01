// SPDX-License-Identifier: LGPL-3.0-or-later

//! Serve media and scripts to device players over the OpenFunscripter WebSocket API, with the
//! [ofs-ws-extended](https://github.com/FapLandPartyDev/funlink/blob/main/OFS-WS-EXTENDED.md)
//! device state, and announce the server over Funlink.
//!
//! ```no_run
//! use funlink::ofs::{OfsEvent, OfsServer};
//! let ofs = OfsServer::builder("My Game")
//!     .id("my-game")
//!     .version("1.0.0")
//!     .start(|event| {
//!         if let OfsEvent::Devices { state, .. } = event {
//!             println!("{} outputs", state.outputs.len());
//!         }
//!     })?;
//! println!("players connect to {}", ofs.endpoint());
//! ofs.set_media(Some("/videos/round.mp4"));
//! ofs.set_duration(60.0)?;
//! ofs.set_script("round.funscript", serde_json::json!({ "actions": [] }))?;
//! ofs.set_playing(true);
//! ofs.set_time(12.3)?;
//! # Ok::<(), funlink::Error>(())
//! ```

mod device;
mod live;
mod ws;

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

pub use device::{DeviceAxis, DeviceOutput, DeviceOutputAxis, DeviceState, PlaybackState};
pub use live::LiveScript;

use crate::http::{self, Head};
use crate::hub::{own_uid, same_user};
use crate::protocol::{Announcement, HubStatus, Protocol};
use crate::{lock, Announcer, Error, ErrorCode};

/// Largest message a player may send.
const MAX_MESSAGE: usize = 256 * 1024;
const MAX_PLAYERS: usize = 16;
/// A player whose unsent data exceeds this is dropped.
const MAX_QUEUE: usize = 1024 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const CLOSE_WAIT: Duration = Duration::from_secs(1);

/// A connected device player. A snapshot; events bring new ones.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct OfsPlayer {
    /// Assigned by this server, unique per connection.
    pub id: String,
    /// The player's display name, from its hello.
    pub application: Option<String>,
    /// The player's display version, from its hello.
    pub version: Option<String>,
    /// Whether the player speaks ofs-ws-extended (it sent a hello).
    pub extended: bool,
    /// Optional capabilities from the player's `device_hello`, such as `funscript_append`.
    /// Empty for players that used the earlier hello names.
    pub features: Vec<String>,
    /// The latest device state the player reported.
    pub devices: Option<DeviceState>,
}

/// Something a device player did.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum OfsEvent {
    /// A player opened the socket.
    Connected(OfsPlayer),
    /// A player said hello: the extension is active, `application` and `version` are known.
    Hello(OfsPlayer),
    /// A player reported its devices.
    Devices {
        /// The player, with `devices` already updated.
        player: OfsPlayer,
        /// The reported state.
        state: DeviceState,
    },
    /// A player sent a command this server does not handle itself, such as `change_play`,
    /// `change_time` or `change_playbackspeed`. The server does not apply it to its own state.
    Command {
        /// The player.
        player: OfsPlayer,
        /// The command name.
        name: String,
        /// The command's `data`, `null` when missing.
        data: Value,
    },
    /// A player left.
    Disconnected(OfsPlayer),
}

impl OfsEvent {
    /// The player the event is about.
    pub fn player(&self) -> &OfsPlayer {
        match self {
            Self::Connected(player)
            | Self::Hello(player)
            | Self::Devices { player, .. }
            | Self::Command { player, .. }
            | Self::Disconnected(player) => player,
        }
    }
}

/// Options for an [`OfsServer`], from [`OfsServer::builder`].
#[must_use]
pub struct OfsServerBuilder {
    name: String,
    id: String,
    version: Option<String>,
    manual_port: Option<u16>,
    path: String,
    announce: bool,
    extended: bool,
}

impl OfsServerBuilder {
    /// Sets the Funlink ID, stable for one installation. Required: it seeds the port (see
    /// [`default_port`]) and names the server to hubs.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    /// Sets the display version for Funlink and the hello answer.
    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.version = Some(version.into());
        self
    }

    /// Only for users who must pin a port; the default derives a stable port from the id.
    ///
    /// Binds exactly this port on `127.0.0.1` and fails with `no_port` if it is taken.
    /// Port 0 is refused with `invalid_argument`.
    pub fn manual_port(mut self, port: u16) -> Self {
        self.manual_port = Some(port);
        self
    }

    /// Sets the WebSocket path. Defaults to `/ofs`.
    pub fn path(mut self, path: impl Into<String>) -> Self {
        self.path = path.into();
        self
    }

    /// Whether to announce the server over Funlink. On by default.
    pub fn announce(mut self, announce: bool) -> Self {
        self.announce = announce;
        self
    }

    /// Whether to speak ofs-ws-extended. On by default; off serves and announces plain `ofs-ws`.
    pub fn extended(mut self, extended: bool) -> Self {
        self.extended = extended;
        self
    }

    /// Binds the port, starts serving and, unless turned off, announcing.
    ///
    /// `on_event` runs on a dedicated thread, one event at a time, in order.
    pub fn start(
        self,
        mut on_event: impl FnMut(OfsEvent) + Send + 'static,
    ) -> Result<OfsServer, Error> {
        if !self.path.starts_with('/')
            || self
                .path
                .contains(|c: char| matches!(c, '?' | '#') || c.is_whitespace())
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "path must start with / and have no query",
            ));
        }
        if self.manual_port == Some(0) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "the manual port must not be 0",
            ));
        }
        if self.id.is_empty() && (self.announce || self.manual_port.is_none()) {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "an id is required: it seeds the port and names the server to hubs",
            ));
        }
        let listener = listen(self.manual_port, &self.id)?;
        let port = listener.local_addr()?.port();
        let endpoint = format!("ws://127.0.0.1:{port}{}", self.path);
        let announcer = if self.announce {
            let mut announcement = Announcement::new(self.id, self.name.clone());
            if let Some(version) = &self.version {
                announcement = announcement.version(version.clone());
            }
            if self.extended {
                announcement = announcement.service(Protocol::OfsWsExtended, endpoint.clone());
            }
            Some(crate::announce(
                announcement.service(Protocol::OfsWs, endpoint.clone()),
            )?)
        } else {
            None
        };
        let (events, received) = channel::<OfsEvent>();
        thread::Builder::new()
            .name("funlink-ofs-events".into())
            .spawn(move || {
                for event in received {
                    let _ = catch_unwind(AssertUnwindSafe(|| on_event(event)));
                }
            })?;
        let inner = Arc::new(Inner {
            name: self.name,
            version: self.version,
            path: self.path,
            port,
            extended: self.extended,
            uid: own_uid(),
            stop: AtomicBool::new(false),
            state: Mutex::new(State {
                media: None,
                duration: None,
                playing: None,
                time: None,
                speed: None,
                scripts: Vec::new(),
                live_pending: false,
                next_live: 1,
                players: Vec::new(),
                live: 0,
                next_id: 1,
                events: Some(events),
                closed: false,
            }),
            idle: Condvar::new(),
            wake: Condvar::new(),
        });
        let accept = {
            let inner = inner.clone();
            thread::Builder::new()
                .name("funlink-ofs".into())
                .spawn(move || accept(&inner, listener))?
        };
        let flusher = {
            let inner = inner.clone();
            thread::Builder::new()
                .name("funlink-ofs-live".into())
                .spawn(move || live::flusher(&inner))
        };
        let flusher = match flusher {
            Ok(flusher) => flusher,
            Err(error) => {
                // Stop the accept thread again.
                drop(OfsServer {
                    inner,
                    endpoint,
                    accept: Mutex::new(Some(accept)),
                    flusher: Mutex::new(None),
                    announcer: Mutex::new(announcer),
                });
                return Err(error.into());
            }
        };
        Ok(OfsServer {
            inner,
            endpoint,
            accept: Mutex::new(Some(accept)),
            flusher: Mutex::new(Some(flusher)),
            announcer: Mutex::new(announcer),
        })
    }
}

/// Frames waiting for one player's socket, written by that player's own thread.
struct Outbox {
    stream: TcpStream,
    queue: Mutex<Queue>,
    ready: Condvar,
}

#[derive(Default)]
struct Queue {
    frames: VecDeque<Arc<[u8]>>,
    bytes: usize,
    /// No more frames; the writer stops once the queue is empty.
    closing: bool,
    /// The connection was dropped; unsent frames are discarded.
    dropped: bool,
}

impl Outbox {
    fn push(&self, frame: Arc<[u8]>) {
        let mut queue = lock(&self.queue);
        if queue.closing || queue.dropped {
            return;
        }
        if queue.bytes > MAX_QUEUE {
            drop(queue);
            self.kill();
            return;
        }
        queue.bytes += frame.len();
        queue.frames.push_back(frame);
        self.ready.notify_all();
    }

    /// Sends `last`, if any, after everything queued, then ends the stream.
    fn finish(&self, last: Option<Vec<u8>>) {
        if let Some(last) = last {
            self.push(last.into());
        }
        lock(&self.queue).closing = true;
        self.ready.notify_all();
    }

    /// Drops the connection at once, which also ends the reading thread.
    fn kill(&self) {
        lock(&self.queue).dropped = true;
        self.ready.notify_all();
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    fn write_loop(&self) {
        loop {
            let frame = {
                let mut queue = lock(&self.queue);
                loop {
                    if queue.dropped {
                        return;
                    }
                    if let Some(frame) = queue.frames.pop_front() {
                        break frame;
                    }
                    if queue.closing {
                        let _ = self.stream.shutdown(Shutdown::Write);
                        return;
                    }
                    queue = self
                        .ready
                        .wait(queue)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            };
            if (&self.stream).write_all(&frame).is_err() {
                self.kill();
                return;
            }
            lock(&self.queue).bytes -= frame.len();
        }
    }
}

struct Connection {
    player: OfsPlayer,
    /// Spoke the earlier FapLand names: `fapland_hello` and `fapland_set_range`.
    legacy: bool,
    outbox: Arc<Outbox>,
    /// For each live script by ID, the latest action `at` this player has.
    sent: HashMap<u64, u64>,
}

impl Connection {
    /// Whether the player accepts `funscript_append`.
    fn appends(&self) -> bool {
        self.player.extended
            && !self.legacy
            && self
                .player
                .features
                .iter()
                .any(|feature| feature == live::APPEND_FEATURE)
    }
}

/// A kept script: one set whole, or a live one.
enum Script {
    Fixed(Value),
    Live(live::LiveState),
}

struct State {
    /// `Some(None)` once media was set to nothing.
    media: Option<Option<String>>,
    duration: Option<f64>,
    playing: Option<bool>,
    time: Option<f64>,
    speed: Option<f64>,
    scripts: Vec<(String, Script)>,
    /// Some live script has actions to send.
    live_pending: bool,
    next_live: u64,
    players: Vec<Connection>,
    /// Connection threads that registered and have not finished.
    live: usize,
    next_id: u64,
    events: Option<Sender<OfsEvent>>,
    closed: bool,
}

impl State {
    fn emit(&self, event: OfsEvent) {
        if let Some(events) = &self.events {
            let _ = events.send(event);
        }
    }

    fn broadcast(&self, name: &str, data: Value) {
        let frame = event(name, data);
        for connection in &self.players {
            connection.outbox.push(frame.clone());
        }
    }

    /// Replaces the script of that name in place, or adds it. A live script it replaces ends.
    fn put_script(&mut self, name: &str, script: Script) {
        match self.scripts.iter_mut().find(|(known, _)| known == name) {
            Some(entry) => entry.1 = script,
            None => self.scripts.push((name.to_owned(), script)),
        }
    }

    /// Everything a new player needs, and for each live script the latest action it gets.
    fn replay(&self) -> (Vec<Arc<[u8]>>, HashMap<u64, u64>) {
        let mut frames = Vec::new();
        let mut sent = HashMap::new();
        if let Some(media) = &self.media {
            frames.push(event("media_change", json!({ "path": media })));
        }
        if let Some(duration) = self.duration {
            frames.push(event("duration_change", json!({ "duration": duration })));
        }
        for (name, script) in &self.scripts {
            let funscript = match script {
                Script::Fixed(funscript) => funscript.clone(),
                Script::Live(live) => {
                    if let Some(latest) = live.latest() {
                        sent.insert(live.id, latest);
                    }
                    live.funscript(name)
                }
            };
            frames.push(event(
                "funscript_change",
                json!({ "name": name, "funscript": funscript }),
            ));
        }
        if let Some(speed) = self.speed {
            frames.push(event("playbackspeed_change", json!({ "speed": speed })));
        }
        if let Some(playing) = self.playing {
            frames.push(event("play_change", json!({ "playing": playing })));
        }
        if let Some(time) = self.time {
            frames.push(event("time_change", json!({ "time": time })));
        }
        (frames, sent)
    }
}

fn event(name: &str, data: Value) -> Arc<[u8]> {
    let text = json!({ "type": "event", "name": name, "data": data }).to_string();
    ws::frame(ws::TEXT, text.as_bytes()).into()
}

struct Inner {
    name: String,
    version: Option<String>,
    path: String,
    port: u16,
    extended: bool,
    uid: Option<u32>,
    stop: AtomicBool,
    state: Mutex<State>,
    /// Signalled when `live` drops.
    idle: Condvar,
    /// Wakes the live script flusher.
    wake: Condvar,
}

/// A running OFS WebSocket server. Dropping it, or calling [`OfsServer::close`], stops it.
///
/// Every setter keeps the value, sends it to every connected player, and replays it to players
/// that connect later. Setters may be called from any thread; a slow player never blocks them.
///
/// ```no_run
/// use funlink::ofs::OfsServer;
/// let ofs = OfsServer::builder("My Game").id("my-game").start(|event| println!("{event:?}"))?;
/// ofs.set_media(Some("/videos/round.mp4"));
/// for player in ofs.players() {
///     ofs.set_range(Some(&player.id), "serial:0", "L0", 0.1, 0.9)?;
/// }
/// # Ok::<(), funlink::Error>(())
/// ```
pub struct OfsServer {
    inner: Arc<Inner>,
    endpoint: String,
    accept: Mutex<Option<JoinHandle<()>>>,
    flusher: Mutex<Option<JoinHandle<()>>>,
    announcer: Mutex<Option<Announcer>>,
}

impl OfsServer {
    /// Starts configuring a server with the display name sent to Funlink hubs and players.
    pub fn builder(name: impl Into<String>) -> OfsServerBuilder {
        OfsServerBuilder {
            name: name.into(),
            id: String::new(),
            version: None,
            manual_port: None,
            path: "/ofs".into(),
            announce: true,
            extended: true,
        }
    }

    /// The WebSocket URL players connect to, such as `ws://127.0.0.1:21976/ofs`.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// The bound port.
    pub fn port(&self) -> u16 {
        self.inner.port
    }

    /// The hubs that know this server, empty when not announcing.
    pub fn hubs(&self) -> Vec<HubStatus> {
        lock(&self.announcer)
            .as_ref()
            .map(Announcer::hubs)
            .unwrap_or_default()
    }

    fn update(&self, name: &str, data: Value, change: impl FnOnce(&mut State)) {
        let mut state = lock(&self.inner.state);
        change(&mut state);
        state.broadcast(name, data);
    }

    /// Sends `media_change`: the playing media's path, or `None` when nothing plays.
    pub fn set_media(&self, path: Option<&str>) {
        let path = path.map(str::to_owned);
        self.update("media_change", json!({ "path": path }), |state| {
            state.media = Some(path);
        });
    }

    /// Sends `duration_change`, in seconds. Fails with `invalid_argument` when not finite.
    pub fn set_duration(&self, duration: f64) -> Result<(), Error> {
        finite(duration, "duration")?;
        self.update(
            "duration_change",
            json!({ "duration": duration }),
            |state| {
                state.duration = Some(duration);
            },
        );
        Ok(())
    }

    /// Sends `play_change`.
    pub fn set_playing(&self, playing: bool) {
        self.update("play_change", json!({ "playing": playing }), |state| {
            state.playing = Some(playing);
        });
    }

    /// Sends `time_change`, the position in seconds. Call it as often as you like. Fails with
    /// `invalid_argument` when not finite.
    pub fn set_time(&self, time: f64) -> Result<(), Error> {
        finite(time, "time")?;
        self.update("time_change", json!({ "time": time }), |state| {
            state.time = Some(time);
        });
        Ok(())
    }

    /// Sends `playbackspeed_change`. Fails with `invalid_argument` when not finite.
    pub fn set_speed(&self, speed: f64) -> Result<(), Error> {
        finite(speed, "speed")?;
        self.update("playbackspeed_change", json!({ "speed": speed }), |state| {
            state.speed = Some(speed);
        });
        Ok(())
    }

    /// Sends `funscript_change` with a whole script, named like a file such as `round.funscript`.
    /// It replaces a script of that name, also a live one, which then ends.
    /// Fails with `invalid_argument` when the name is empty.
    pub fn set_script(&self, name: impl Into<String>, funscript: Value) -> Result<(), Error> {
        let name = name.into();
        if name.is_empty() {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "the script name must not be empty",
            ));
        }
        let data = json!({ "name": name, "funscript": funscript });
        self.update("funscript_change", data, |state| {
            state.put_script(&name, Script::Fixed(funscript));
        });
        Ok(())
    }

    /// Sends `funscript_remove`. Also ends a live script of that name.
    pub fn remove_script(&self, name: &str) {
        self.update("funscript_remove", json!({ "name": name }), |state| {
            state.scripts.retain(|(known, _)| known != name);
        });
    }

    /// Sends `project_change`: players forget all scripts. Also ends every live script.
    pub fn clear_scripts(&self) {
        self.update("project_change", json!({}), |state| state.scripts.clear());
    }

    /// The connected players, oldest first.
    pub fn players(&self) -> Vec<OfsPlayer> {
        lock(&self.inner.state)
            .players
            .iter()
            .map(|connection| connection.player.clone())
            .collect()
    }

    /// Moves both travel bounds of one output axis, as fractions with
    /// `0 <= minimum < maximum <= 1`.
    ///
    /// Sends `device_set_range` to the player with `player_id`, or to every extended player
    /// when `None`. Players that do not speak the extension, and unknown player IDs, are
    /// skipped. The player ignores unknown outputs and axes.
    pub fn set_range(
        &self,
        player_id: Option<&str>,
        output: &str,
        axis: &str,
        minimum: f64,
        maximum: f64,
    ) -> Result<(), Error> {
        if !(0.0..=1.0).contains(&minimum) || !(0.0..=1.0).contains(&maximum) || minimum >= maximum
        {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "the range must satisfy 0 <= minimum < maximum <= 1",
            ));
        }
        if axis.is_empty() {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "axis must not be empty",
            ));
        }
        let data =
            json!({ "output": output, "axis": axis, "minimum": minimum, "maximum": maximum });
        let state = lock(&self.inner.state);
        let current = event("device_set_range", data.clone());
        let legacy = event("fapland_set_range", data);
        for connection in &state.players {
            if connection.player.extended && player_id.map_or(true, |id| id == connection.player.id)
            {
                let frame = if connection.legacy { &legacy } else { &current };
                connection.outbox.push(frame.clone());
            }
        }
        Ok(())
    }

    /// Closes every player's socket, stops listening and stops announcing. Calling it again
    /// does nothing. Dropping the server does the same.
    pub fn close(&self) {
        if self.inner.stop.swap(true, Ordering::SeqCst) {
            return;
        }
        drop(lock(&self.announcer).take());
        // Wake the accept loop.
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, self.inner.port));
        let _ = TcpStream::connect_timeout(&address, Duration::from_millis(200));
        if let Some(accept) = lock(&self.accept).take() {
            let _ = accept.join();
        }
        lock(&self.inner.state).closed = true;
        self.inner.wake.notify_all();
        if let Some(flusher) = lock(&self.flusher).take() {
            let _ = flusher.join();
        }
        let mut state = lock(&self.inner.state);
        for connection in &state.players {
            connection.outbox.finish(Some(ws::close_frame(1001)));
        }
        // Give players a moment to answer the close, then cut the rest off.
        for round in 0..2 {
            let deadline = Instant::now() + CLOSE_WAIT;
            while state.live > 0 {
                let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                state = self
                    .inner
                    .idle
                    .wait_timeout(state, left)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            if round == 0 {
                for connection in &state.players {
                    connection.outbox.kill();
                }
            }
        }
        // Ends the event thread once it has delivered everything.
        state.events = None;
    }
}

impl Drop for OfsServer {
    fn drop(&mut self) {
        self.close();
    }
}

impl std::fmt::Debug for OfsServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OfsServer")
            .field("name", &self.inner.name)
            .field("endpoint", &self.endpoint)
            .field("extended", &self.inner.extended)
            .finish_non_exhaustive()
    }
}

const PORT_BASE: u16 = 20000;
const PORT_SPAN: u16 = 10000;
const PORT_ATTEMPTS: u16 = 100;

/// The port an OFS server with this Funlink `id` binds when it is free: 20000 plus the
/// FNV-1a 32-bit hash of the id's UTF-8 bytes modulo 10000. Apps can show it before starting.
///
/// ```
/// assert_eq!(funlink::ofs::default_port("my-game"), 21976);
/// ```
pub fn default_port(id: &str) -> u16 {
    let mut hash: u32 = 0x811C_9DC5;
    for byte in id.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    PORT_BASE + (hash % u32::from(PORT_SPAN)) as u16
}

fn bind(port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port))
}

/// Binds the manual port exactly, or else the id's default port, probing the next ones
/// (wrapping from 29999 to 20000) for at most 100 attempts.
fn listen(manual: Option<u16>, id: &str) -> Result<TcpListener, Error> {
    if let Some(port) = manual {
        return bind(port).map_err(|error| {
            if error.kind() == std::io::ErrorKind::AddrInUse {
                Error::new(ErrorCode::NoPort, format!("port {port} is taken"))
            } else {
                error.into()
            }
        });
    }
    let first = default_port(id) - PORT_BASE;
    for attempt in 0..PORT_ATTEMPTS {
        let port = PORT_BASE + (first + attempt) % PORT_SPAN;
        match bind(port) {
            Ok(listener) => return Ok(listener),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::AddrInUse | std::io::ErrorKind::PermissionDenied
                ) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(Error::new(
        ErrorCode::NoPort,
        format!(
            "the {PORT_ATTEMPTS} ports from {} on are taken",
            default_port(id)
        ),
    ))
}

fn accept(inner: &Arc<Inner>, listener: TcpListener) {
    for stream in listener.incoming() {
        if inner.stop.load(Ordering::SeqCst) {
            return;
        }
        if let Ok(stream) = stream {
            let inner = inner.clone();
            let _ = thread::Builder::new()
                .name("funlink-ofs-player".into())
                .spawn(move || serve(&inner, stream));
        }
    }
}

fn reject(stream: &mut TcpStream, status: (u16, &str), message: &str) {
    let mut headers = vec![("Content-Type", "text/plain; charset=utf-8".to_owned())];
    if status.0 == 426 {
        headers.push(("Upgrade", "websocket".into()));
        headers.push(("Sec-WebSocket-Version", "13".into()));
    }
    http::respond(stream, status, &headers, message.as_bytes());
}

/// Whether the request asks for a WebSocket upgrade this server can accept.
fn upgrade_key(head: &Head) -> Option<&str> {
    let has_token = |name: &str, token: &str| {
        head.header(name).is_some_and(|value| {
            value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case(token))
        })
    };
    if head.method != "GET"
        || !has_token("upgrade", "websocket")
        || !has_token("connection", "upgrade")
        || head.header("sec-websocket-version") != Some("13")
    {
        return None;
    }
    head.header("sec-websocket-key")
        .filter(|key| !key.is_empty())
}

fn serve(inner: &Arc<Inner>, mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
    let _ = stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT));
    let Some(head) = http::read_head(&mut stream) else {
        return;
    };
    let port = inner.port;
    let host = head.header("host").unwrap_or_default();
    if host != format!("127.0.0.1:{port}")
        && host != format!("localhost:{port}")
        && host != format!("[::1]:{port}")
    {
        return reject(
            &mut stream,
            (403, "Forbidden"),
            "the Host header was rejected",
        );
    }
    if head.header("origin").is_some() {
        return reject(&mut stream, (403, "Forbidden"), "browsers are not allowed");
    }
    if !same_user(&stream, inner.uid) {
        return reject(
            &mut stream,
            (403, "Forbidden"),
            "the request came from another user",
        );
    }
    if head.path != inner.path {
        return reject(&mut stream, (404, "Not Found"), "unknown path");
    }
    let Some(key) = upgrade_key(&head) else {
        return reject(
            &mut stream,
            (426, "Upgrade Required"),
            "connect with a WebSocket",
        );
    };
    let Ok(writer) = stream.try_clone() else {
        return;
    };
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    let outbox = Arc::new(Outbox {
        stream: writer,
        queue: Mutex::new(Queue::default()),
        ready: Condvar::new(),
    });
    let response = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        ws::accept_key(key)
    );
    let id = {
        let mut state = lock(&inner.state);
        if state.closed || state.players.len() >= MAX_PLAYERS {
            drop(state);
            return reject(
                &mut stream,
                (503, "Service Unavailable"),
                "too many players",
            );
        }
        // The handshake and the replay go out before any later broadcast.
        outbox.push(response.into_bytes().into());
        let (frames, sent) = state.replay();
        for frame in frames {
            outbox.push(frame);
        }
        let id = format!("player-{}", state.next_id);
        state.next_id += 1;
        let player = OfsPlayer {
            id: id.clone(),
            application: None,
            version: None,
            extended: false,
            features: Vec::new(),
            devices: None,
        };
        state.emit(OfsEvent::Connected(player.clone()));
        state.players.push(Connection {
            player,
            legacy: false,
            outbox: outbox.clone(),
            sent,
        });
        state.live += 1;
        id
    };
    let writer = {
        let outbox = outbox.clone();
        thread::Builder::new()
            .name("funlink-ofs-writer".into())
            .spawn(move || outbox.write_loop())
    };
    if writer.is_ok() {
        let _ = stream.set_read_timeout(None);
        let rest = std::io::Cursor::new(head.rest.clone());
        read_loop(inner, &id, &outbox, rest.chain(&stream));
    }
    outbox.finish(None);
    if let Ok(writer) = writer {
        let _ = writer.join();
    }
    let mut state = lock(&inner.state);
    if let Some(index) = state.players.iter().position(|c| c.player.id == id) {
        let connection = state.players.remove(index);
        state.emit(OfsEvent::Disconnected(connection.player));
    }
    state.live -= 1;
    inner.idle.notify_all();
}

fn read_loop(inner: &Inner, id: &str, outbox: &Outbox, source: impl Read) {
    let mut reader = ws::Reader::new(source, MAX_MESSAGE);
    loop {
        match reader.next() {
            Ok(ws::Message::Data(bytes)) => handle(inner, id, outbox, &bytes),
            Ok(ws::Message::Ping(payload)) => outbox.push(ws::frame(ws::PONG, &payload).into()),
            Ok(ws::Message::Pong) => {}
            Ok(ws::Message::Close(code)) => {
                // Echo a valid code, as RFC 6455 suggests.
                let code =
                    code.filter(|code| matches!(code, 1000..=1003 | 1007..=1011 | 3000..=4999));
                outbox.finish(Some(ws::close_frame(code.unwrap_or(1000))));
                return;
            }
            Err(ws::Failure::Protocol(code)) => {
                outbox.finish(Some(ws::close_frame(code)));
                return;
            }
            Err(ws::Failure::Io) => return,
        }
    }
}

fn finite(value: f64, name: &str) -> Result<(), Error> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(Error::new(
            ErrorCode::InvalidArgument,
            format!("{name} must be a finite number"),
        ))
    }
}

fn hello_protocol(data: &Value, required: bool) -> bool {
    match data.get("protocol").and_then(Value::as_f64) {
        Some(protocol) => protocol >= 1.0,
        None => !required,
    }
}

/// The strings in a hello's `features`, at most 64 of up to 100 characters.
fn features(data: &Value) -> Vec<String> {
    data.get("features")
        .and_then(Value::as_array)
        .map(|features| {
            features
                .iter()
                .filter_map(Value::as_str)
                .filter(|feature| feature.chars().count() <= 100)
                .take(64)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn limited(data: &Value, key: &str, max: usize) -> Option<String> {
    data.get(key)
        .and_then(Value::as_str)
        .map(|text| text.chars().take(max).collect())
}

/// Handles one message from a player. Invalid UTF-8, invalid JSON and events are ignored.
fn handle(inner: &Inner, id: &str, outbox: &Outbox, bytes: &[u8]) {
    let Ok(message) = serde_json::from_slice::<Value>(bytes) else {
        return;
    };
    if message.get("type").and_then(Value::as_str) != Some("command") {
        return;
    }
    let Some(name) = message.get("name").and_then(Value::as_str) else {
        return;
    };
    let data = message.get("data").cloned().unwrap_or(Value::Null);
    let mut state = lock(&inner.state);
    let Some(index) = state.players.iter().position(|c| c.player.id == id) else {
        return;
    };
    if inner.extended {
        let connection = &mut state.players[index];
        let answer = match name {
            "device_hello" => hello_protocol(&data, true).then_some("device_hello"),
            "rfp_hello" | "mfp_hello" => (hello_protocol(&data, false)
                && !(connection.player.extended && !connection.legacy))
                .then_some("fapland_hello"),
            "device_state" | "rfp_state" | "mfp_state" => {
                if let Some(devices) = DeviceState::parse(&data) {
                    connection.player.devices = Some(devices.clone());
                    let player = connection.player.clone();
                    state.emit(OfsEvent::Devices {
                        player,
                        state: devices,
                    });
                }
                return;
            }
            _ => None,
        };
        if matches!(name, "device_hello" | "rfp_hello" | "mfp_hello") {
            if let Some(answer) = answer {
                let before = connection.player.clone();
                connection.legacy = answer == "fapland_hello";
                connection.player.extended = true;
                connection.player.application = limited(&data, "application", 200);
                connection.player.version = limited(&data, "version", 100);
                connection.player.features = if connection.legacy {
                    Vec::new()
                } else {
                    features(&data)
                };
                let reply =
                    json!({ "protocol": 1, "application": inner.name, "version": inner.version });
                outbox.push(event(answer, reply));
                // Only when the player becomes extended or names itself differently.
                if connection.player != before {
                    let player = connection.player.clone();
                    state.emit(OfsEvent::Hello(player));
                }
            }
            return;
        }
    }
    let player = state.players[index].player.clone();
    state.emit(OfsEvent::Command {
        player,
        name: name.to_owned(),
        data,
    });
}
