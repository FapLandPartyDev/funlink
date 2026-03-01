# funlink

[Funlink v1](https://github.com/FapLandPartyDev/funlink/blob/main/SPEC.md) for
Node.js 20+ and Electron: tell other apps on this machine what your app offers,
or find the apps that offer something you can use. No dependencies.

```sh
npm install https://github.com/FapLandPartyDev/funlink/releases/download/v0.1.0/funlink-0.1.0.tgz
```

The package is not on the npm registry; see the [install guide](https://faplandpartydev.github.io/funlink/install.html).

## Announce your app

```ts
import { announce } from "funlink";

const funlink = announce({
  id: "my-player", // stable for this installation
  name: "My Player",
  services: [{ protocol: "ofs-ws", endpoint: "ws://127.0.0.1:8080/ofs" }],
});

// On exit:
await funlink.close();
```

The library adds the session, repeats the announcement every 5 seconds,
respects the hubs' rate limit and says goodbye on `close()`. `funlink.hubs`
lists the hubs that answered and whether they are connected to you; pass
`{ onHubs }` as the second argument to be told when that changes. Call
`funlink.update(...)` when your services change. Invalid records throw a
`FunlinkError` at once.

## Find apps

```ts
import { startHub } from "funlink";

const hub = await startHub({
  name: "My Player",
  supports: ["buttplug-ws", "tcode-ws"],
  onEvent: (event) => {
    if (event.type === "found" && event.peer.state === "available") {
      // Ask the user, connect to event.peer.usable[0].endpoint, then:
      hub.setState(event.peer, "connected");
    }
  },
});
```

The hub binds the first free port from 37420 to 37429, validates every
announcement, applies the rate limits, forgets apps 15 seconds after their last
announcement, reports restarts and rejects requests from web pages and, on
Linux, from other users. `dismissed` lasts until the app restarts.

Hubs, announcements and OFS servers are `AsyncDisposable`, so `await using` works too.

## Local network

Apps on other machines, such as a Wi-Fi device or a player on a Steam Deck,
can be found too, over DNS-SD (Bonjour, Avahi) and the Funlink UDP beacon.
Both sides opt in:

```ts
// Peer: services must listen on a network interface, not only on 127.0.0.1.
const funlink = announce(
  { id: "my-device", name: "My Device", services: [{ protocol: "tcode-udp", endpoint: "udp://127.0.0.1:8000" }] },
  { lan: true },
);

// Hub:
const hub = await startHub({
  name: "My Player",
  supports: ["tcode-udp"],
  lan: true,
  queryHosts: ["10.0.5.20"], // optional: devices on other subnets
  onEvent: (event) => console.log(event.type, event.peer.address, event.peer.usable[0]?.endpoint),
});
hub.search(); // when the user asks to search again
```

The peer keeps announcing over loopback HTTP and also sends the record,
without its icon and with endpoint hosts `0.0.0.0`, as an mDNS service
`_funlink._udp.local` and as a beacon on UDP port 37420. `unix` and `serial`
services are left out, and a record that does not fit in 1200 bytes throws a
`FunlinkError`. Hubs on the network appear in `funlink.hubs` like local ones.

The hub accepts only private, link-local and loopback sources, replaces every
endpoint host with the sender's address and sets `peer.address` to it; peers
on this machine have no `address`. Show the address to the user and store
"always connect" decisions per address and `id`. `FUNLINK_LAN_PORT` replaces
the beacon port for tests.

## Serve scripts to a device player (ofs-ws-extended)

An app such as a game or a video wrapper can serve the
[OpenFunscripter WebSocket API](https://github.com/FapLandPartyDev/funlink/blob/main/OFS-WS-EXTENDED.md)
in a few lines. A device player such as RustyFunPlayer finds it over Funlink,
follows playback and drives the devices.

```ts
import { serveOfs } from "funlink";

const ofs = await serveOfs({
  id: "my-game", // stable for this installation
  name: "My Game",
  onEvent: (event) => {
    if (event.type === "devices") console.log(event.player.application, event.state.outputs);
  },
});

ofs.setMedia("/videos/round.mp4");
ofs.setDuration(60);
ofs.setScript("round.funscript", funscript); // the whole script
ofs.setPlaying(true);
ofs.setTime(12.3); // as often as you like

// Let the user narrow a device's stroke from your own interface:
ofs.setRange(undefined, "serial:0", "L0", 0.1, 0.9);

// On exit:
await ofs.close();
```

The server listens on `127.0.0.1` at `ofs.endpoint`, by default at `/ofs` on a
port derived from the `id`: `ofsPort(id)`, a number from 20000 to 29999 that
stays the same across starts, so you can show it before serving. When that
port is taken, the server tries the next ones, up to 100. It replays the
current media, scripts and playback state to every player that connects, and
unless you pass `announce: false` it announces itself over Funlink as
`ofs-ws-extended` and `ofs-ws`. Players that speak the extension say hello and
report their devices in `ofs.players` and `devices` events; plain OFS players
just follow along. Their `change_play`, `change_time` and
`change_playbackspeed` commands arrive as `command` events, and the server
does not apply them itself. Like the hub it refuses web pages and, on Linux,
other users. Pass `extended: false` to serve plain OFS only.

Advanced: if your users must pin a port, pass `manualPort`; the server then
binds exactly that port and fails with a `FunlinkError` when it is taken.

### Live scripts

When your app generates motion while it runs, for example from game state,
push it into a live script instead of resending whole scripts:

```ts
const live = ofs.liveScript("live.funscript");

setInterval(() => {
  const now = Math.round(mediaTimeSeconds * 1000);
  live.push(now + 200, game.intensity * 100); // about 100–250 ms ahead of setTime
  ofs.setTime(mediaTimeSeconds);
}, 100);

// Later: live.clear() starts over, live.remove() (or disposing it) removes the script.
```

Each action needs a later `at` (whole milliseconds) than the one before and a
`pos` from 0 to 100. The server sends new actions every 50 ms, or at once on
`live.flush()`. Players that list the `funscript_append` feature
(`player.features`) receive only the new actions; other players receive the
whole script at most every 250 ms. New players get the script in the replay.
The server keeps the latest 8000 actions; pass `{ maxActions }` to change
that. A whole script that would exceed the 256 KiB message limit goes out with
only its newest actions that fit.

## Custom protocols

Protocol names are typed, so a misspelled name does not compile. A protocol
that the registry does not list must be named explicitly, which gives it the
form `x-<vendor>-<name>`. A peer refuses to announce any other unregistered
name. Hubs still accept unknown names from other apps, as the specification
requires.

```ts
import { customProtocol } from "funlink";

const sync = customProtocol("acme", "sync-ws"); // "x-acme-sync-ws"
announce({ id: "my-player", name: "My Player", services: [{ protocol: sync, endpoint: "ws://127.0.0.1:9000/" }] });
```

## License

LGPL-3.0-or-later.
