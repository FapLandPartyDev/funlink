# funlink

Rust library for [Funlink v1](https://github.com/FapLandPartyDev/funlink/blob/main/SPEC.md),
a local discovery protocol: apps tell other apps on the same machine that they are
running and which services they offer, so a hub can offer a one-click "Connect".

The library handles validation, timers, rate limits, expiry, bye, restarts and the
transport checks. It runs on plain threads and needs no async runtime.

## Install

```sh
cargo add funlink --git https://github.com/FapLandPartyDev/funlink --tag v0.1.0
```

The crate is not on crates.io; Cargo takes it from the git tag.

## Announce your app (peer)

```rust
use funlink::{Announcement, Protocol};

let peer = funlink::announce(
    Announcement::new("my-player", "My Player")
        .version("1.0.0")
        .service(Protocol::OfsWs, "ws://127.0.0.1:8080/ofs"),
).expect("valid announcement");
// Announces every 5 seconds. Dropping `peer` tells every hub that the app left.
```

Use `Announcer::builder(announcement).on_hubs(|hubs| ...).start()` to learn which hubs
know your app, and `peer.update(announcement)` when your services change.

## Find apps (hub)

```rust
use funlink::{Hub, HubEvent, PeerState, Protocol};

let hub = Hub::builder("My Player")
    .supports([Protocol::ButtplugWs])
    .start(|event| match event {
        HubEvent::Found(peer) => println!("offer to connect to {}", peer.name),
        HubEvent::Lost { peer, reason } => println!("{} left: {reason:?}", peer.name),
        _ => {}
    }).expect("a free Funlink port");
for peer in hub.peers() {
    hub.set_state(&peer, PeerState::Connected);
}
```

Set `FUNLINK_PORT` to use one port instead of 37420 to 37429.

## Local network

Both sides can opt in to finding apps on other machines of the local network, over
DNS-SD (`_funlink._udp.local`) and the Funlink UDP beacon on port 37420. A peer keeps
announcing over loopback HTTP as before:

```rust
use funlink::{Announcement, Announcer, Protocol};

let peer = Announcer::builder(
    Announcement::new("sr6-a41c", "SR6").service(Protocol::TcodeUdp, "udp://127.0.0.1:8000"),
)
.lan(true) // also mDNS and the beacon, with the endpoint host 0.0.0.0
.start()?;
```

The services must listen on a network interface. The local network record has no icon,
no `unix` or `serial` services, and `ext` only in the beacon; `start` and `update` fail
with `invalid_announce` when it exceeds 1200 bytes. Hubs that answer show up in
`peer.hubs()`.

```rust
use std::net::IpAddr;
use funlink::{Hub, HubEvent, Protocol};

let hub = Hub::builder("My Player")
    .supports([Protocol::TcodeUdp])
    .lan(true)                                                // only when the user turns it on
    .query_hosts(["192.168.2.40".parse::<IpAddr>().unwrap()]) // optional, other subnets
    .start(|event| {
        if let HubEvent::Found(peer) = event {
            // peer.address is the source address; every endpoint host is replaced with it.
            println!("{} at {:?}: {}", peer.name, peer.address, peer.services[0].endpoint);
        }
    })?;
hub.search(); // ask peers to announce now, for a "Search again" button
```

The hub accepts only loopback, private and link-local sources, keys local network peers by
address and `id`, and ignores a record whose `id` and `session` already announce over
HTTP. It shares UDP ports 37420 and 5353 with other programs such as Avahi. Set
`FUNLINK_LAN_PORT` to use another beacon port.

## Serve scripts to a device player (ofs-ws-extended)

`funlink::ofs` serves the OpenFunscripter WebSocket API with the
[ofs-ws-extended](https://github.com/FapLandPartyDev/funlink/blob/main/OFS-WS-EXTENDED.md)
device state, so a device player such as RustyFunPlayer can follow your playback and
drive devices. It announces itself over Funlink by default, as `ofs-ws-extended` and
`ofs-ws` with the same endpoint; `.announce(false)` turns that off.

```rust
use funlink::ofs::{OfsEvent, OfsServer};

let ofs = OfsServer::builder("My Game")
    .id("my-game")              // Funlink id, stable per installation; seeds the port
    .version("1.0.0")
    .start(|event| match event {
        OfsEvent::Hello(player) => println!("{:?} connected", player.application),
        OfsEvent::Devices { state, .. } => println!("{} devices", state.outputs.len()),
        OfsEvent::Command { name, data, .. } => println!("player asks {name}: {data}"),
        _ => {}
    })?;
println!("players connect to {}", ofs.endpoint()); // ws://127.0.0.1:21976/ofs

ofs.set_media(Some("/videos/round.mp4"));
ofs.set_duration(60.0)?;
ofs.set_script("round.funscript", serde_json::json!({ "actions": [] }))?;
ofs.set_playing(true);
ofs.set_time(12.3)?;                         // as often as you like
ofs.set_range(None, "serial:0", "L0", 0.1, 0.9)?; // every extended player
// Dropping `ofs`, or ofs.close(), closes the players' sockets and says bye to hubs.
```

The `id` is required: it seeds the port. The server binds `20000 + FNV-1a(id) % 10000`
(`funlink::ofs::default_port("my-game")` is 21976, so you can show it before starting);
if that port is taken it tries the next ones, up to 100, and then fails with `no_port`.
It listens on `127.0.0.1` only, refuses browsers and, on Linux, other users. New
players get the current media, duration, scripts, speed, play state and time at once.
`.extended(false)` serves and announces plain `ofs-ws`.

### Live scripts

A script your app generates while it runs, for example from game state, lives in
memory and grows. Push actions about 100 to 250 ms ahead of what you pass to
`set_time`, so players can move towards them:

```rust
let live = ofs.live_script("live.funscript")?;
let mut at_ms = 0;
loop {                                   // your game loop or timer
    at_ms += 250;
    let pos = 50.0 + 50.0 * (at_ms as f64 / 1000.0).sin(); // 0 to 100
    live.push(at_ms, pos)?;                // at must keep increasing
    ofs.set_time((at_ms - 250) as f64 / 1000.0)?;
    std::thread::sleep(std::time::Duration::from_millis(250));
}
```

Pushes go out every 50 ms: as `funscript_append` to players that list that feature
in their hello (`player.features`), and as the whole script, at most every 250 ms,
to the rest. New players get the whole script, or its newest actions when the whole
would exceed the 256 KiB message limit. The server keeps the latest 8000
actions (`live.set_max_actions(n)`). `live.clear()` resets the script on players,
`live.flush()` sends at once, and dropping the handle or `live.remove()` removes it.

Advanced: `.manual_port(port)` binds exactly that port and fails if it is taken; use it
only when users must pin a port.

## Custom protocols

Protocol names are typed, so a misspelled name does not compile. A protocol
that the registry does not list must be named explicitly, which gives it the
form `x-<vendor>-<name>`. A peer refuses to announce any other unregistered
name. Hubs still accept unknown names from other apps, as the specification
requires.

```rust
let sync = funlink::Protocol::custom("acme", "sync-ws")?; // x-acme-sync-ws
```

## License

LGPL-3.0-or-later.
