// SPDX-License-Identifier: LGPL-3.0-or-later

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use funlink::ofs::{default_port, OfsEvent, OfsServer};
use funlink::ErrorCode;
use serde_json::{json, Value};

const TEXT: u8 = 0x1;
const BINARY: u8 = 0x2;
const CONTINUATION: u8 = 0x0;
const CLOSE: u8 = 0x8;
const PING: u8 = 0x9;
const PONG: u8 = 0xA;

fn wait_for<T>(mut check: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(started.elapsed() < Duration::from_secs(3), "timed out");
        sleep(Duration::from_millis(10));
    }
}

type Events = Arc<Mutex<Vec<OfsEvent>>>;

/// An id no other test, or parallel run, uses, so the seeded ports rarely collide.
fn unique_id() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    format!(
        "test-{}-{nanos}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    )
}

/// Starts a server with a unique id, without announcing.
fn start(builder: funlink::OfsServerBuilder) -> (OfsServer, Events) {
    start_with_id(builder, unique_id())
}

fn start_with_id(builder: funlink::OfsServerBuilder, id: String) -> (OfsServer, Events) {
    let events = Events::default();
    let sink = events.clone();
    let server = builder
        .id(id)
        .announce(false)
        .start(move |event| sink.lock().unwrap().push(event))
        .unwrap();
    (server, events)
}

fn server() -> (OfsServer, Events) {
    start(OfsServer::builder("Test Game").version("1.2.3"))
}

fn port(server: &OfsServer) -> u16 {
    let rest = server.endpoint().strip_prefix("ws://127.0.0.1:").unwrap();
    rest.split('/').next().unwrap().parse().unwrap()
}

/// Waits for an event that `pick` accepts.
fn event<T>(events: &Events, mut pick: impl FnMut(&OfsEvent) -> Option<T>) -> T {
    wait_for(|| events.lock().unwrap().iter().find_map(&mut pick))
}

/// A raw WebSocket client that masks its frames, as RFC 6455 requires.
struct Client {
    stream: TcpStream,
}

impl Client {
    fn connect(server: &OfsServer) -> Self {
        let port = port(server);
        let (status, head, stream) = request(
            port,
            &format!(
                "GET /ofs HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
            ),
        );
        assert_eq!(status, 101, "{head}");
        assert!(
            head.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
            "{head}"
        );
        Self { stream }
    }

    fn send_frame(&mut self, first: u8, payload: &[u8]) {
        let mask = [0x37, 0xfa, 0x21, 0x3d];
        let mut frame = vec![first];
        match payload.len() {
            len @ 0..=125 => frame.push(0x80 | len as u8),
            len @ 126..=0xFFFF => {
                frame.push(0x80 | 126);
                frame.extend_from_slice(&(len as u16).to_be_bytes());
            }
            len => {
                frame.push(0x80 | 127);
                frame.extend_from_slice(&(len as u64).to_be_bytes());
            }
        }
        frame.extend_from_slice(&mask);
        frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.stream.write_all(&frame).unwrap();
    }

    fn send(&mut self, value: Value) {
        self.send_frame(0x80 | TEXT, value.to_string().as_bytes());
    }

    fn command(&mut self, name: &str, data: Value) {
        self.send(json!({ "type": "command", "name": name, "data": data }));
    }

    /// The next frame, or `None` at the end of the stream.
    fn frame(&mut self) -> Option<(u8, Vec<u8>)> {
        let mut head = [0; 2];
        match self.stream.read_exact(&mut head) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::UnexpectedEof => return None,
            Err(error) if error.kind() == ErrorKind::ConnectionReset => return None,
            Err(error) => panic!("{error}"),
        }
        assert_eq!(head[0] & 0x80, 0x80, "the server sends whole messages");
        assert_eq!(head[1] & 0x80, 0, "server frames are not masked");
        let length = match head[1] & 0x7F {
            126 => {
                let mut bytes = [0; 2];
                self.stream.read_exact(&mut bytes).unwrap();
                u16::from_be_bytes(bytes) as usize
            }
            127 => {
                let mut bytes = [0; 8];
                self.stream.read_exact(&mut bytes).unwrap();
                u64::from_be_bytes(bytes) as usize
            }
            length => length as usize,
        };
        let mut payload = vec![0; length];
        self.stream.read_exact(&mut payload).unwrap();
        Some((head[0] & 0x0F, payload))
    }

    /// The next event as `(name, data)`.
    fn event(&mut self) -> (String, Value) {
        let (opcode, payload) = self.frame().expect("an event");
        assert_eq!(opcode, TEXT);
        let message: Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(message["type"], "event");
        (
            message["name"].as_str().unwrap().to_owned(),
            message["data"].clone(),
        )
    }

    fn close_code(&mut self) -> u16 {
        let (opcode, payload) = self.frame().expect("a close frame");
        assert_eq!(opcode, CLOSE);
        u16::from_be_bytes([payload[0], payload[1]])
    }

    /// Asserts that nothing arrives for a moment.
    fn quiet(&mut self) {
        self.stream
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let mut byte = [0; 1];
        let result = self.stream.read(&mut byte);
        assert!(
            matches!(&result, Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)),
            "unexpected data: {result:?}"
        );
        self.stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
    }
}

/// Sends a raw request and returns the status, the response head and the stream after the head.
fn request(port: u16, request: &str) -> (u16, String, TcpStream) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut head = Vec::new();
    let mut byte = [0; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).unwrap();
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).unwrap();
    (head[9..12].parse().unwrap(), head, stream)
}

#[test]
fn a_new_player_gets_the_kept_state_in_order() {
    let (server, events) = server();
    assert!(server.endpoint().ends_with("/ofs"));
    server.set_time(1.0).unwrap();
    server.set_media(Some("/videos/round.mp4"));
    server.set_duration(60.0).unwrap();
    server
        .set_script(
            "round.funscript",
            json!({ "actions": [{ "at": 0, "pos": 0 }] }),
        )
        .unwrap();
    server
        .set_script("other.funscript", json!({ "actions": [] }))
        .unwrap();
    server
        .set_script(
            "round.funscript",
            json!({ "actions": [{ "at": 100, "pos": 90 }] }),
        )
        .unwrap();
    server.set_playing(true);
    server.set_time(12.5).unwrap();
    server.set_speed(1.5).unwrap();

    let mut client = Client::connect(&server);
    let replay: Vec<_> = (0..7).map(|_| client.event()).collect();
    assert_eq!(
        replay,
        [
            (
                "media_change".into(),
                json!({ "path": "/videos/round.mp4" })
            ),
            ("duration_change".into(), json!({ "duration": 60.0 })),
            (
                "funscript_change".into(),
                json!({ "name": "round.funscript", "funscript": { "actions": [{ "at": 100, "pos": 90 }] } })
            ),
            (
                "funscript_change".into(),
                json!({ "name": "other.funscript", "funscript": { "actions": [] } })
            ),
            ("playbackspeed_change".into(), json!({ "speed": 1.5 })),
            ("play_change".into(), json!({ "playing": true })),
            ("time_change".into(), json!({ "time": 12.5 })),
        ]
    );
    client.quiet();
    let player = event(&events, |event| match event {
        OfsEvent::Connected(player) => Some(player.clone()),
        _ => None,
    });
    assert!(!player.extended);
    assert_eq!(server.players(), [player]);

    server.remove_script("other.funscript");
    assert_eq!(
        client.event(),
        (
            "funscript_remove".into(),
            json!({ "name": "other.funscript" })
        )
    );
    server.clear_scripts();
    assert_eq!(client.event(), ("project_change".into(), json!({})));
    server.set_media(None);
    assert_eq!(
        client.event(),
        ("media_change".into(), json!({ "path": null }))
    );

    // Removed scripts are not replayed.
    let mut late = Client::connect(&server);
    assert_eq!(
        late.event(),
        ("media_change".into(), json!({ "path": null }))
    );
    assert_eq!(late.event().0, "duration_change");
    assert_eq!(late.event().0, "playbackspeed_change");
}

#[test]
fn setters_reach_every_player() {
    let (server, events) = server();
    let mut first = Client::connect(&server);
    let mut second = Client::connect(&server);
    wait_for(|| (server.players().len() == 2).then_some(()));
    first.quiet();
    server.set_time(5.25).unwrap();
    assert_eq!(
        first.event(),
        ("time_change".into(), json!({ "time": 5.25 }))
    );
    assert_eq!(
        second.event(),
        ("time_change".into(), json!({ "time": 5.25 }))
    );
    let ids: Vec<_> = server.players().into_iter().map(|p| p.id).collect();
    assert_ne!(ids[0], ids[1]);
    drop(first);
    event(&events, |event| match event {
        OfsEvent::Disconnected(player) => (player.id == ids[0]).then_some(()),
        _ => None,
    });
    assert_eq!(server.players().len(), 1);
}

fn device_state() -> Value {
    json!({
        "outputs": [{
            "id": "serial:0",
            "kind": "Serial",
            "detail": "/dev/ttyUSB0",
            "status": "warming-up",
            "error": null,
            "rate": 60,
            "future": true,
            "axes": [{ "axis": "L0", "enabled": true, "minimum": 0.2, "maximum": 0.8 }]
        }],
        "axes": [
            { "axis": "L0", "name": "Up/Down", "script": "round.funscript", "motionProvider": null, "link": null, "syncing": true },
            { "axis": "R0", "name": "Twist", "motionProvider": "random" }
        ],
        "playback": { "media": "round.mp4", "playing": true, "position": 12.3, "duration": 60.0, "speed": 1.0 }
    })
}

#[test]
fn an_extended_player_says_hello_reports_devices_and_gets_range_edits() {
    let (server, events) = server();
    let mut client = Client::connect(&server);
    client.command(
        "device_hello",
        json!({ "protocol": 3, "application": "RustyFunPlayer", "version": "0.2.0" }),
    );
    client.command(
        "rfp_hello",
        json!({ "protocol": 1, "application": "RustyFunPlayer", "version": "0.2.0" }),
    );
    assert_eq!(
        client.event(),
        (
            "device_hello".into(),
            json!({ "protocol": 1, "application": "Test Game", "version": "1.2.3" })
        )
    );
    let player = event(&events, |event| match event {
        OfsEvent::Hello(player) => Some(player.clone()),
        _ => None,
    });
    assert!(player.extended);
    assert_eq!(player.application.as_deref(), Some("RustyFunPlayer"));
    assert_eq!(player.version.as_deref(), Some("0.2.0"));

    client.command("device_state", device_state());
    let (player, state) = event(&events, |event| match event {
        OfsEvent::Devices { player, state } => Some((player.clone(), state.clone())),
        _ => None,
    });
    assert_eq!(player.devices.as_ref(), Some(&state));
    let output = &state.outputs[0];
    assert_eq!(
        (
            output.id.as_str(),
            output.kind.as_str(),
            output.detail.as_str()
        ),
        ("serial:0", "Serial", "/dev/ttyUSB0")
    );
    assert_eq!(output.status, "warming-up");
    assert_eq!((output.error.clone(), output.rate), (None, Some(60.0)));
    assert_eq!(output.axes[0].axis, "L0");
    assert!(output.axes[0].enabled);
    assert_eq!((output.axes[0].minimum, output.axes[0].maximum), (0.2, 0.8));
    assert_eq!(state.axes.len(), 2);
    assert_eq!(state.axes[0].script.as_deref(), Some("round.funscript"));
    assert!(state.axes[0].syncing);
    assert_eq!(state.axes[1].motion_provider.as_deref(), Some("random"));
    assert_eq!(state.axes[1].script, None);
    let playback = state.playback.clone().unwrap();
    assert_eq!(playback.media.as_deref(), Some("round.mp4"));
    assert!(playback.playing);
    assert_eq!(
        (playback.position, playback.duration, playback.speed),
        (12.3, Some(60.0), 1.0)
    );
    assert_eq!(server.players()[0].devices.as_ref(), Some(&state));

    server.set_range(None, "serial:0", "L0", 0.1, 0.9).unwrap();
    assert_eq!(
        client.event(),
        (
            "device_set_range".into(),
            json!({ "output": "serial:0", "axis": "L0", "minimum": 0.1, "maximum": 0.9 })
        )
    );
    server
        .set_range(Some("nobody"), "serial:0", "L0", 0.1, 0.9)
        .unwrap();
    for (minimum, maximum, axis) in [
        (0.5, 0.5, "L0"),
        (-0.1, 0.5, "L0"),
        (0.1, 1.1, "L0"),
        (0.1, 0.9, ""),
    ] {
        let error = server
            .set_range(None, "serial:0", axis, minimum, maximum)
            .unwrap_err();
        assert_eq!(error.code(), Some(ErrorCode::InvalidArgument));
    }
    assert!(server
        .set_range(None, "serial:0", "L0", f64::NAN, 0.5)
        .is_err());
    client.quiet();
}

#[test]
fn a_legacy_player_gets_the_earlier_names() {
    let (server, events) = server();
    let mut client = Client::connect(&server);
    client.command(
        "rfp_hello",
        json!({ "application": "RustyFunPlayer", "version": "0.1.0" }),
    );
    assert_eq!(
        client.event(),
        (
            "fapland_hello".into(),
            json!({ "protocol": 1, "application": "Test Game", "version": "1.2.3" })
        )
    );
    let player = event(&events, |event| match event {
        OfsEvent::Hello(player) => Some(player.clone()),
        _ => None,
    });
    assert!(player.extended);
    client.command("rfp_state", device_state());
    let state = event(&events, |event| match event {
        OfsEvent::Devices { state, .. } => Some(state.clone()),
        _ => None,
    });
    assert_eq!(state.outputs[0].id, "serial:0");
    server
        .set_range(Some(&player.id), "serial:0", "L0", 0.0, 1.0)
        .unwrap();
    assert_eq!(
        client.event(),
        (
            "fapland_set_range".into(),
            json!({ "output": "serial:0", "axis": "L0", "minimum": 0.0, "maximum": 1.0 })
        )
    );

    // A later device_hello switches to the new names.
    client.command(
        "device_hello",
        json!({ "protocol": 1, "application": "RustyFunPlayer" }),
    );
    assert_eq!(client.event().0, "device_hello");
    server.set_range(None, "serial:0", "L0", 0.2, 0.3).unwrap();
    assert_eq!(client.event().0, "device_set_range");
}

#[test]
fn commands_reach_the_app_without_changing_its_state() {
    let (server, events) = server();
    let mut client = Client::connect(&server);
    client.command("change_time", json!({ "time": 30.5 }));
    client.command(
        "device_hello",
        json!({ "protocol": 0, "application": "Old" }),
    );
    client.command("change_play", json!({ "playing": false }));
    let commands = wait_for(|| {
        let commands: Vec<_> = events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|event| match event {
                OfsEvent::Command { name, data, player } => {
                    Some((name.clone(), data.clone(), player.extended))
                }
                _ => None,
            })
            .collect();
        (commands.len() == 2).then_some(commands)
    });
    assert_eq!(
        commands,
        [
            ("change_time".into(), json!({ "time": 30.5 }), false),
            ("change_play".into(), json!({ "playing": false }), false),
        ]
    );
    // device_hello with protocol 0 is ignored, so no answer and no hello.
    client.quiet();
    assert!(!events
        .lock()
        .unwrap()
        .iter()
        .any(|event| matches!(event, OfsEvent::Hello(_))));
    // The command did not move the server's own time.
    drop(client);
    let mut late = Client::connect(&server);
    late.quiet();
}

#[test]
fn a_plain_server_treats_extension_messages_as_commands() {
    let (server, events) = start(OfsServer::builder("Plain").extended(false));
    let mut client = Client::connect(&server);
    client.command(
        "device_hello",
        json!({ "protocol": 1, "application": "RustyFunPlayer" }),
    );
    let name = event(&events, |event| match event {
        OfsEvent::Command { name, .. } => Some(name.clone()),
        _ => None,
    });
    assert_eq!(name, "device_hello");
    client.quiet();
    server.set_range(None, "serial:0", "L0", 0.1, 0.9).unwrap();
    client.quiet();
}

#[test]
fn the_server_enforces_the_transport_rules() {
    let (server, _events) = start(OfsServer::builder("Test").path("/socket"));
    assert!(server.endpoint().ends_with("/socket"));
    let port = port(&server);
    let upgrade = |path: &str, host: &str, extra: &str| {
        format!(
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: keep-alive, Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n{extra}\r\n"
        )
    };
    let local = format!("127.0.0.1:{port}");
    let status = |text: String| request(port, &text).0;
    assert_eq!(
        status(upgrade("/socket", &local, "Origin: http://example.com\r\n")),
        403
    );
    assert_eq!(status(upgrade("/socket", "evil.example:80", "")), 403);
    assert_eq!(
        status(upgrade("/socket", &format!("127.0.0.1:{}", port + 1), "")),
        403
    );
    assert_eq!(status(upgrade("/ofs", &local, "")), 404);
    assert_eq!(
        status(format!("GET /socket HTTP/1.1\r\nHost: {local}\r\n\r\n")),
        426
    );
    assert_eq!(
        status(upgrade("/socket?x=1", &format!("localhost:{port}"), "")),
        101
    );
    assert_eq!(
        status(upgrade("/socket", &format!("[::1]:{port}"), "")),
        101
    );

    let invalid = |path: &str| {
        OfsServer::builder("Test")
            .announce(false)
            .path(path)
            .start(|_| {})
            .unwrap_err()
            .code()
    };
    assert_eq!(invalid("ofs"), Some(ErrorCode::InvalidArgument));
    assert_eq!(invalid("/ofs?x"), Some(ErrorCode::InvalidArgument));
}

#[test]
fn default_port_matches_the_shared_vectors() {
    for (id, port) in [
        ("my-game", 21976),
        ("fapland", 20445),
        ("org.fapland.app", 25112),
        ("a", 22220),
        ("Castle-of-Temptation", 20087),
    ] {
        assert_eq!(default_port(id), port, "{id}");
    }
}

/// The port a server with `id` should get: its default port, or one of the next ones when
/// something else on this machine holds it.
fn assert_probed(server: &OfsServer, id: &str) {
    let first = default_port(id);
    let offset = (port(server) + 10000 - first) % 10000;
    assert!(offset < 100, "{} for {first}", server.endpoint());
}

#[test]
fn the_port_derives_from_the_id_and_probes_onward() {
    let id = unique_id();
    let (first, _) = start_with_id(OfsServer::builder("Test"), id.clone());
    assert_probed(&first, &id);
    // The same id again: its port is taken, so the next free one follows.
    let (second, _) = start_with_id(OfsServer::builder("Test"), id.clone());
    assert_probed(&second, &id);
    let offset = |server: &OfsServer| (port(server) + 10000 - default_port(&id)) % 10000;
    // Usually exactly one further; more only if another process holds the ports in between.
    assert!(offset(&second) > offset(&first));
    assert_eq!(first.port(), port(&first));
    Client::connect(&second);
}

#[test]
fn a_manual_port_is_bound_exactly() {
    let free = TcpListener::bind("127.0.0.1:0").unwrap();
    let taken = free.local_addr().unwrap().port();
    let error = OfsServer::builder("Test")
        .id(unique_id())
        .announce(false)
        .manual_port(taken)
        .start(|_| {})
        .unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::NoPort), "{error}");
    drop(free);
    // A manual port needs no id while not announcing.
    let exact = OfsServer::builder("Test")
        .announce(false)
        .manual_port(taken)
        .start(|_| {})
        .unwrap();
    assert_eq!(exact.endpoint(), format!("ws://127.0.0.1:{taken}/ofs"));
    assert_eq!(exact.port(), taken);
    Client::connect(&exact);

    let error = OfsServer::builder("Test")
        .id(unique_id())
        .announce(false)
        .manual_port(0)
        .start(|_| {})
        .unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::InvalidArgument));
}

#[test]
fn invalid_values_are_refused() {
    // The id seeds the port, so it is required even without announcing.
    for announce in [true, false] {
        let error = OfsServer::builder("Test")
            .announce(announce)
            .start(|_| {})
            .unwrap_err();
        assert_eq!(error.code(), Some(ErrorCode::InvalidArgument));
    }

    let (server, _events) = server();
    let mut client = Client::connect(&server);
    let invalid = |result: Result<(), funlink::Error>| {
        assert_eq!(result.unwrap_err().code(), Some(ErrorCode::InvalidArgument));
    };
    invalid(server.set_time(f64::NAN));
    invalid(server.set_duration(f64::INFINITY));
    invalid(server.set_speed(f64::NEG_INFINITY));
    invalid(server.set_script("", json!({})));
    client.quiet();
    assert!(server.hubs().is_empty());
}

#[test]
fn the_server_refuses_a_seventeenth_player() {
    let (server, _events) = server();
    let clients: Vec<_> = (0..16).map(|_| Client::connect(&server)).collect();
    let port = port(&server);
    let (status, _, _) = request(
        port,
        &format!(
            "GET /ofs HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        ),
    );
    assert_eq!(status, 503);
    drop(clients);
    wait_for(|| server.players().is_empty().then_some(()));
    Client::connect(&server);
}

#[test]
fn fragments_pings_and_bad_messages_are_handled() {
    let (server, events) = server();
    let mut client = Client::connect(&server);
    let text =
        json!({ "type": "command", "name": "change_playbackspeed", "data": { "speed": 2.0 } })
            .to_string();
    let (start, rest) = text.as_bytes().split_at(10);
    let (middle, end) = rest.split_at(10);
    client.send_frame(TEXT, start);
    client.send_frame(0x80 | PING, b"are you there");
    client.send_frame(CONTINUATION, middle);
    client.send_frame(0x80 | CONTINUATION, end);
    assert_eq!(client.frame(), Some((PONG, b"are you there".to_vec())));
    // Ignored: invalid UTF-8, invalid JSON, events and messages without a name.
    client.send_frame(0x80 | TEXT, &[0xff, 0xfe, 0x7b]);
    client.send_frame(0x80 | TEXT, b"{not json");
    client.send(json!({ "type": "event", "name": "time_change", "data": { "time": 1 } }));
    client.send(json!({ "type": "command" }));
    // Binary frames with UTF-8 JSON count as text.
    client.send_frame(
        0x80 | BINARY,
        json!({ "type": "command", "name": "change_play", "data": { "playing": true } })
            .to_string()
            .as_bytes(),
    );
    let commands = wait_for(|| {
        let names: Vec<_> = events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|event| match event {
                OfsEvent::Command { name, data, .. } => Some((name.clone(), data.clone())),
                _ => None,
            })
            .collect();
        (names.len() == 2).then_some(names)
    });
    assert_eq!(
        commands,
        [
            ("change_playbackspeed".into(), json!({ "speed": 2.0 })),
            ("change_play".into(), json!({ "playing": true })),
        ]
    );
    // The connection survived the garbage.
    server.set_playing(false);
    assert_eq!(
        client.event(),
        ("play_change".into(), json!({ "playing": false }))
    );

    // Messages over 256 KiB end the connection with 1009, before the payload is read.
    let mut header = vec![0x81, 0x80 | 127];
    header.extend_from_slice(&(300u64 * 1024).to_be_bytes());
    header.extend_from_slice(&[1, 2, 3, 4]);
    client.stream.write_all(&header).unwrap();
    assert_eq!(client.close_code(), 1009);

    // Unmasked frames end it with 1002.
    let mut client = Client::connect(&server);
    client.event();
    client.stream.write_all(&[0x81, 0x02, b'{', b'}']).unwrap();
    assert_eq!(client.close_code(), 1002);

    // A close from the player is answered.
    let mut client = Client::connect(&server);
    client.event();
    client.send_frame(0x80 | CLOSE, &1000u16.to_be_bytes());
    assert_eq!(client.close_code(), 1000);
    assert_eq!(client.frame(), None);
}

#[test]
fn close_ends_every_connection_and_is_idempotent() {
    let (server, events) = server();
    let mut client = Client::connect(&server);
    wait_for(|| (!server.players().is_empty()).then_some(()));
    let port = port(&server);
    server.close();
    assert_eq!(client.close_code(), 1001);
    client.send_frame(0x80 | CLOSE, &1001u16.to_be_bytes());
    assert_eq!(client.frame(), None);
    event(&events, |event| match event {
        OfsEvent::Disconnected(_) => Some(()),
        _ => None,
    });
    assert!(server.players().is_empty());
    server.close();
    server.set_time(1.0).unwrap();
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());

    // A player that never answers the close is cut off after a moment.
    let (server, _events) = self::server();
    let mut silent = Client::connect(&server);
    wait_for(|| (!server.players().is_empty()).then_some(()));
    let started = Instant::now();
    drop(server);
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(silent.close_code(), 1001);
}

fn appending_client(server: &OfsServer) -> Client {
    let mut client = Client::connect(server);
    client.command(
        "device_hello",
        json!({ "protocol": 1, "application": "Live", "features": ["funscript_append"] }),
    );
    assert_eq!(client.event().0, "device_hello");
    wait_for(|| {
        server
            .players()
            .iter()
            .all(|p| !p.features.is_empty())
            .then_some(())
    });
    client
}

fn appended(client: &mut Client) -> Vec<(u64, f64)> {
    let (name, data) = client.event();
    assert_eq!(name, "funscript_append", "{data}");
    assert_eq!(data["name"], "live.funscript");
    pairs(&data["actions"])
}

fn pairs(actions: &Value) -> Vec<(u64, f64)> {
    actions
        .as_array()
        .unwrap()
        .iter()
        .map(|action| {
            (
                action["at"].as_u64().unwrap(),
                action["pos"].as_f64().unwrap(),
            )
        })
        .collect()
}

/// The actions of a full `funscript_change` for the live script.
fn changed(client: &mut Client) -> Vec<(u64, f64)> {
    let (name, data) = client.event();
    assert_eq!(name, "funscript_change", "{data}");
    assert_eq!(data["name"], "live.funscript");
    let funscript = &data["funscript"];
    assert_eq!(
        (
            &funscript["version"],
            &funscript["inverted"],
            &funscript["range"]
        ),
        (&json!("1.0"), &json!(false), &json!(100))
    );
    pairs(&funscript["actions"])
}

#[test]
fn hello_features_are_parsed() {
    let (server, events) = server();
    let mut client = Client::connect(&server);
    client.command(
        "device_hello",
        json!({ "protocol": 1, "application": "P", "features": ["funscript_append", 3, null, "later"] }),
    );
    client.event();
    let player = event(&events, |event| match event {
        OfsEvent::Hello(player) => Some(player.clone()),
        _ => None,
    });
    assert_eq!(player.features, ["funscript_append", "later"]);

    let mut legacy = Client::connect(&server);
    legacy.command(
        "rfp_hello",
        json!({ "protocol": 1, "application": "Old", "features": ["funscript_append"] }),
    );
    assert_eq!(legacy.event().0, "fapland_hello");
    let player = event(&events, |event| match event {
        OfsEvent::Hello(player) if player.application.as_deref() == Some("Old") => {
            Some(player.clone())
        }
        _ => None,
    });
    assert!(player.features.is_empty());
}

#[test]
fn live_scripts_append_new_actions_in_batches() {
    let (server, _events) = server();
    let mut client = appending_client(&server);
    let live = server.live_script("live.funscript").unwrap();
    assert_eq!(live.name(), "live.funscript");
    assert_eq!(changed(&mut client), []);

    live.push(100, 10.0).unwrap();
    live.push(200, 20.5).unwrap();
    live.push_all([(300, 30.0)]).unwrap();
    assert_eq!(
        appended(&mut client),
        [(100, 10.0), (200, 20.5), (300, 30.0)]
    );
    live.push(400, 40.0).unwrap();
    assert_eq!(appended(&mut client), [(400, 40.0)]);

    // Large batches are split into messages of at most 1000 actions.
    live.push_all((0..2500).map(|i| (1000 + i, 50.0))).unwrap();
    let sizes: Vec<_> = (0..3).map(|_| appended(&mut client).len()).collect();
    assert_eq!(sizes, [1000, 1000, 500]);
    client.quiet();

    // flush() sends at once instead of with the next batch.
    live.push(10_000, 1.0).unwrap();
    live.flush();
    live.push(10_001, 2.0).unwrap();
    assert_eq!(appended(&mut client), [(10_000, 1.0)]);
    assert_eq!(appended(&mut client), [(10_001, 2.0)]);
}

#[test]
fn players_without_appends_get_throttled_full_scripts() {
    let (server, _events) = server();
    let mut client = Client::connect(&server);
    let live = server.live_script("live.funscript").unwrap();
    assert_eq!(changed(&mut client), []);
    let count = 80u64;
    let mut received = Vec::new();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for i in 0..count {
                live.push(i * 10, (i % 100) as f64).unwrap();
                sleep(Duration::from_millis(10));
            }
        });
        loop {
            let actions = changed(&mut client);
            received.push((Instant::now(), actions.len()));
            if actions.len() as u64 == count {
                assert_eq!(
                    actions.last(),
                    Some(&((count - 1) * 10, ((count - 1) % 100) as f64))
                );
                break;
            }
        }
    });
    for pair in received.windows(2) {
        let gap = pair[1].0 - pair[0].0;
        assert!(gap >= Duration::from_millis(200), "{gap:?} between resends");
    }
    assert!(
        received.len() <= 6,
        "{} resends in about 800 ms",
        received.len()
    );
}

#[test]
fn late_players_get_live_scripts_replayed_then_appended() {
    let (server, _events) = server();
    server
        .set_script("fixed.funscript", json!({ "actions": [] }))
        .unwrap();
    let live = server.live_script("live.funscript").unwrap();
    live.push_all([(0, 0.0), (500, 100.0)]).unwrap();
    live.flush();

    let mut client = Client::connect(&server);
    assert_eq!(client.event().0, "funscript_change");
    assert_eq!(changed(&mut client), [(0, 0.0), (500, 100.0)]);
    client.command(
        "device_hello",
        json!({ "protocol": 1, "application": "Live", "features": ["funscript_append"] }),
    );
    assert_eq!(client.event().0, "device_hello");
    wait_for(|| (!server.players()[0].features.is_empty()).then_some(()));
    live.push(1000, 50.0).unwrap();
    assert_eq!(appended(&mut client), [(1000, 50.0)]);
}

#[test]
fn live_scripts_keep_at_most_max_actions() {
    let (server, _events) = server();
    let live = server.live_script("live.funscript").unwrap();
    live.set_max_actions(3).unwrap();
    live.push_all((0..5).map(|i| (i * 100, 10.0))).unwrap();
    assert_eq!(live.actions(), [(200, 10.0), (300, 10.0), (400, 10.0)]);
    let mut client = Client::connect(&server);
    assert_eq!(
        changed(&mut client),
        [(200, 10.0), (300, 10.0), (400, 10.0)]
    );
    // Trimmed actions still count for the order.
    assert!(live.push(50, 1.0).is_err());
    assert_eq!(
        live.set_max_actions(0).unwrap_err().code(),
        Some(ErrorCode::InvalidArgument)
    );
}

#[test]
fn bad_live_actions_are_refused() {
    let (server, _events) = server();
    assert!(server.live_script("").is_err());
    let live = server.live_script("live.funscript").unwrap();
    live.push(100, 50.0).unwrap();
    for (at, pos) in [
        (100, 50.0),
        (50, 50.0),
        (200, 100.5),
        (200, -1.0),
        (200, f64::NAN),
    ] {
        let error = live.push(at, pos).unwrap_err();
        assert_eq!(error.code(), Some(ErrorCode::InvalidArgument));
    }
    // A batch with one bad action adds none.
    assert!(live.push_all([(200, 1.0), (150, 1.0)]).is_err());
    assert_eq!(live.actions(), [(100, 50.0)]);
    live.push_all([(200, 0.0), (300, 100.0)]).unwrap();
    assert_eq!(live.actions().len(), 3);
}

#[test]
fn live_scripts_clear_remove_and_end() {
    let (server, _events) = server();
    let mut client = appending_client(&server);
    let live = server.live_script("live.funscript").unwrap();
    assert_eq!(changed(&mut client), []);
    live.push(1000, 10.0).unwrap();
    assert_eq!(appended(&mut client), [(1000, 10.0)]);

    live.clear().unwrap();
    assert_eq!(changed(&mut client), []);
    assert!(live.actions().is_empty());
    // After clear the script may start over.
    live.push(0, 20.0).unwrap();
    assert_eq!(appended(&mut client), [(0, 20.0)]);

    live.remove();
    assert_eq!(
        client.event(),
        (
            "funscript_remove".into(),
            json!({ "name": "live.funscript" })
        )
    );
    let mut late = Client::connect(&server);
    late.quiet();

    // set_script, remove_script and clear_scripts end a live script of that name.
    let ended = |end: &dyn Fn()| {
        let live = server.live_script("live.funscript").unwrap();
        end();
        let error = live.push(1, 1.0).unwrap_err();
        assert_eq!(error.code(), Some(ErrorCode::InvalidArgument));
        assert!(live.clear().is_err());
    };
    ended(&|| {
        server
            .set_script("live.funscript", json!({ "actions": [] }))
            .unwrap()
    });
    ended(&|| server.remove_script("live.funscript"));
    ended(&|| server.clear_scripts());
    ended(&|| drop(server.live_script("live.funscript").unwrap()));
}

#[test]
fn full_live_scripts_stay_within_the_message_limit() {
    let (server, _events) = server();
    let live = server.live_script("live.funscript").unwrap();
    // The default keeps 8000 actions.
    live.push_all((0..9000).map(|i| (i * 10, 33.333_333_333)))
        .unwrap();
    assert_eq!(live.actions().len(), 8000);
    assert_eq!(live.actions()[0].0, 10_000);

    live.set_max_actions(20_000).unwrap();
    live.push_all((9000..20_000).map(|i| (i * 10, 33.333_333_333)))
        .unwrap();
    assert_eq!(live.actions().len(), 19_000);
    let mut client = Client::connect(&server);
    let (opcode, payload) = client.frame().unwrap();
    assert_eq!(opcode, TEXT);
    assert!(payload.len() <= 256 * 1024, "{} bytes", payload.len());
    let message: Value = serde_json::from_slice(&payload).unwrap();
    let actions = pairs(&message["data"]["funscript"]["actions"]);
    // Only the newest actions that fit, in order, ending with the latest.
    assert!(
        actions.len() < 19_000 && actions.len() > 5_000,
        "{}",
        actions.len()
    );
    assert_eq!(actions.last().unwrap().0, 199_990);
    assert!(actions.windows(2).all(|pair| pair[1].0 == pair[0].0 + 10));
}
