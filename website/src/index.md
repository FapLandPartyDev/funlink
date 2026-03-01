<div class="hero">
<img class="logo" src="logo.svg" width="128" height="128" alt="">
<h1>Funlink</h1>
<p class="tagline">Let device players, games and script apps on the same computer find each other. One call to announce, one click for the user to connect.</p>
<p class="cta">
<a class="button primary" href="announce.html">Announce your app</a>
<a class="button" href="hub.html">Build a hub</a>
<a class="button" href="reference/SPEC.html">Specification</a>
</p>
</div>

Users of apps like FapLand, games with EDI mods or script editors normally have to type ports and URLs into their device player. With Funlink, your app tells every interested app on the machine, and optionally on the [local network](lan.md), *"I am running and offer this service"*. A **hub**, such as [RustyFunPlayer](https://faplandpartydev.github.io/RustyFunPlayer/), shows a card: **FapLand is running. Connect?** One click, and it connects using the protocol you already speak.

<div class="flow">Your app (peer)                          Device player (hub)
  announce every 5 s  ── HTTP POST ──▶  127.0.0.1:37420–37429
  "ofs-ws at ws://127.0.0.1:8080/ofs"      shows "Connect?" card
                       ◀── connects over your own protocol ──</div>

Funlink only does **discovery**. It never carries media, scripts or device commands, so adding it changes nothing about how your app already talks to others.

The documentation was generated with AI assistance and has been thoroughly proofread, but errors or omissions may remain.

Using MultiFunPlayer on Windows? [Install the plugin and connect PlayHound](guides/multifunplayer.md).

## Pick your role

<div class="cards">
<a class="card" href="announce.html">
<h3>Peer: announce your app</h3>
<p>You serve something others can connect to: an OFS WebSocket, a Buttplug server, a TCode device, an EDI game.</p>
</a>
<a class="card" href="hub.html">
<h3>Hub: find apps</h3>
<p>You connect to others: a device player, a script tool. Get notified when a usable app starts or stops.</p>
</a>
<a class="card" href="guides/device-player.html">
<h3>Play scripts on devices</h3>
<p>One call serves your scripts to RustyFunPlayer, which plays them on every connected device, and reports the devices back.</p>
</a>
</div>

## Libraries

Four libraries implement both roles, validate everything and handle timers, rate limits, expiry and goodbyes. All speak the same wire format and are tested against each other. The C library and the Godot add-on are peers only.

| Language | [Install](install.md) | Runtime dependencies |
| --- | --- | --- |
| TypeScript / JavaScript | `funlink-0.1.1.tgz` from the release | none (Node.js 20+, Electron) |
| Rust | git dependency on tag `v0.1.1` | `serde`, `serde_json`, `getrandom` |
| C# / .NET | `Funlink.0.1.1.nupkg` from the release | none (.NET 8+, AOT friendly) |
| Java | `funlink-0.1.1.jar` from the release | none (Java 17+) |
| Godot (GDScript, peer only) | `funlink-godot-0.1.1.zip` from the release | none (Godot 4.2+) |
| C / Arduino (local network peer only) | `Funlink-arduino-0.1.1.zip` from the release | none (C99, no `malloc`) |

The libraries are not on public package registries: they install from the [GitHub release](https://github.com/FapLandPartyDev/funlink/releases) or from git.

Any other language works too: the protocol is one HTTP POST of a JSON object every 5 seconds. See [Without a library](guides/raw-http.md).

## Who uses it

- **RustyFunPlayer** is a hub. It offers OFS, FapLand, EDI games, mpv, VLC, MPC, Intiface and TCode serial devices.
- **FapLand** announces its OFS bridge with [ofs-ws-extended](reference/OFS-WS-EXTENDED.md).
- **Wi-Fi TCode devices** can announce themselves with the [C library](guides/wifi-device.md), and **Godot games** with the [Godot add-on](guides/godot.md).

The libraries are free software under LGPL-3.0-or-later and can be used by applications under any license. Status: v1 draft; the name and port range are provisional.
