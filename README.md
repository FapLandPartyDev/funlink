<img src="assets/logo.svg" width="64" height="64" alt="">

# Funlink

Funlink lets an application tell other applications on the same machine that it
is running and which services it offers. A hub can then show a one-click
**Connect** prompt instead of asking the user to type ports and URLs.
Funlink only handles discovery; the connection itself uses each app's existing
protocol, such as Buttplug, TCode over WebSocket or the OpenFunscripter API.

**[Developer guide](https://faplandpartydev.github.io/funlink/)**: step-by-step integration for peers and hubs in every language.

The documentation was generated with AI assistance and has been thoroughly proofread, but errors or omissions may remain.

This repository holds the [specification](SPEC.md), the
[ofs-ws-extended](OFS-WS-EXTENDED.md) protocol and small libraries that
implement both roles:

- **Peer:** announce your app. One call; the library repeats the
  announcement, respects rate limits and says goodbye on exit.
- **Hub:** find apps. One call; the library runs the local server, validates
  every announcement, tracks restarts and expiry, and rejects web pages and
  other users.

| Language | Install | Directory |
| --- | --- | --- |
| TypeScript / JavaScript (Node.js 20+, Electron) | `npm install https://github.com/FapLandPartyDev/funlink/releases/download/v0.1.1/funlink-0.1.1.tgz` | [typescript](typescript) |
| Rust | `cargo add funlink --git https://github.com/FapLandPartyDev/funlink --tag v0.1.1` | [rust](rust) |
| C# / .NET 8+ | `Funlink.0.1.1.nupkg` from the release, as a local package source | [csharp](csharp) |
| Java 17+ | `funlink-0.1.1.jar` and its pom from the release | [java](java) |
| C99 / Arduino (ESP32, ESP8266, Pico W), peer on the local network only | `Funlink-arduino-0.1.1.zip` from the release, as an Arduino or PlatformIO library | [c](c) |
| Godot 4.2+ (GDScript), peer only | `funlink-godot-0.1.1.zip` from the release, unpacked into the project | [godot](godot) |

The libraries are not published to npm, crates.io, NuGet or Maven Central.
Every [release](https://github.com/FapLandPartyDev/funlink/releases) carries
the built packages and their `SHA256SUMS`; the
[install guide](https://faplandpartydev.github.io/funlink/install.html) shows
each step.

None of them has dependencies beyond the standard library, except `serde`,
`serde_json` and `getrandom` in Rust. All of them speak the same wire format
and were tested against each other; the C library and the Godot add-on are
peers only.

## Example: MultiFunPlayer for Windows

[Install the plugin](https://faplandpartydev.github.io/funlink/guides/multifunplayer.html) to discover PlayHound, FapLand and other local OFS servers. The [C# example](examples/mfp-funlink/) shows how a hub connects, follows playback and exchanges device state and range edits over extended OFS.

## Example: an Electron player

A player like FunSync Player drives devices through Buttplug and TCode over
WebSocket. Running a hub for those protocols takes this much code in the
Electron main process:

```ts
import { startHub } from "funlink";

const hub = await startHub({
  name: "FunSync Player",
  supports: ["buttplug-ws", "tcode-ws"],
  onEvent: (event) => {
    if (event.type === "found" && event.peer.state === "available") {
      // Ask the user. On "Connect", hand event.peer.usable[0].endpoint to the
      // existing connection code and call hub.setState(event.peer, "connected").
    }
  },
});
```

[examples/funsync.ts](examples/funsync.ts) shows the full round trip with the
renderer. Announcing a service of your own is one call:

```ts
import { announce } from "funlink";

const funlink = announce({
  id: "my-player",
  name: "My Player",
  services: [{ protocol: "ofs-ws", endpoint: "ws://127.0.0.1:8080/ofs" }],
});
```

Each language directory has a README with the same two examples.

## Local network

Peers on other machines, such as a Wi-Fi TCode device or a player on a
Steam Deck, announce the same record over DNS-SD (`_funlink._udp.local`) and a
UDP beacon on port 37420. Peers and hubs opt in with a `lan` option; see the
[guide](https://faplandpartydev.github.io/funlink/lan.html). Microcontrollers
use the C library: no heap, fixed buffers, fuzzed parsers. It is licensed under
the LGPL with a static linking exception, so it can be built into closed
firmware.

## Protocols

Protocol names are typed in every language, so a misspelled name does not
compile. A protocol of your own needs an explicit call, `customProtocol`,
`Protocol::custom`, `Protocol.Custom` or `Protocol.custom`, which names it
`x-<vendor>-<name>`. Peers refuse to announce any other unregistered name.
Hubs still accept unknown names from other apps, as the specification requires.

## Sending scripts to a device player

The libraries include an **OFS server**: one call serves the OpenFunscripter WebSocket API with [ofs-ws-extended](OFS-WS-EXTENDED.md) and announces it, so a device player such as RustyFunPlayer can follow your app:

```ts
import { serveOfs } from "funlink";

const ofs = await serveOfs({ id: "my-game", name: "My Game" });
ofs.setMedia("/videos/round.mp4");
ofs.setScript("round.funscript", script);
ofs.setPlaying(true);
ofs.setTime(12.3);
```

Its port is derived from the `id` (`my-game` always gets 21976), and it announces over Funlink unless `announce: false`. See the [guide](https://faplandpartydev.github.io/funlink/guides/device-player.html).

Funlink itself only finds apps. To have a device player such as RustyFunPlayer play
your scripts, serve the OpenFunscripter WebSocket API and announce it as
`ofs-ws`. [ofs-ws-extended](OFS-WS-EXTENDED.md) describes that API in short
and an extension on the same socket: the player reports its devices and
their state, and your app can adjust their travel ranges. Announce
`ofs-ws-extended` beside `ofs-ws` when you implement it.

## Testing

| Directory | Command |
| --- | --- |
| typescript | `npm ci && npm test` |
| rust | `cargo test` |
| csharp | `dotnet test` |
| java | `mvn verify` |

Set `FUNLINK_PORT` to keep tests and experiments away from a hub that already
runs on ports 37420 to 37429.

## Releases

A release attaches the npm tarball, the NuGet package and the Maven jars with
their pom, built from the tagged commit, plus `SHA256SUMS`. Rust users depend on
the git tag. Bump the version in `typescript/package.json` (and its lock file),
`rust/Cargo.toml`, `csharp/src/Funlink/Funlink.csproj` and `java/pom.xml`
first, and the version in the install instructions.

To build the packages by hand: `npm pack` in `typescript`,
`dotnet pack src/Funlink -c Release` in `csharp`, and `mvn package` in `java`.
[publish.yml](.github/workflows/publish.yml) can publish to the registries
when started by hand, but is not used for releases.

## License

The libraries are free software under the
[GNU Lesser General Public License, version 3 or later](COPYING.LESSER)
(`LGPL-3.0-or-later`), which builds on the [GNU GPL version 3](COPYING).
Applications of any license may use them; changes to the libraries themselves
stay under the LGPL.
