<!-- SPDX-License-Identifier: LGPL-3.0-or-later -->

# funlink

[Funlink v1](https://github.com/FapLandPartyDev/funlink/blob/main/SPEC.md) for
Java 17+: tell other apps on this machine what your app offers, or find the
apps that offer something you can use. No dependencies beyond the JDK.

The library is not on Maven Central. Download the jars and the pom from the
[release](https://github.com/FapLandPartyDev/funlink/releases).

Maven: install them into your local repository, then depend on
`io.github.faplandpartydev:funlink:0.1.0` as usual.

```sh
mvn install:install-file -Dfile=funlink-0.1.0.jar -DpomFile=funlink-0.1.0.pom \
  -Dsources=funlink-0.1.0-sources.jar -Djavadoc=funlink-0.1.0-javadoc.jar
```

Gradle, with the jar in `libs/`:

```kotlin
implementation(files("libs/funlink-0.1.0.jar"))
```

The JPMS module is `io.github.faplandpartydev.funlink`.

## Announce your app

```java
import io.github.faplandpartydev.funlink.*;

var announcement = Announcement.of(
        "my-player", // stable for this installation
        "My Player",
        Service.of(Protocol.OFS_WS, "ws://127.0.0.1:8080/ofs"))
    .withVersion("1.0");

try (var funlink = Funlink.announce(announcement, hubs -> System.out.println(hubs))) {
    // Run your app. Call funlink.update(...) when your services change.
}
```

The library adds the session, repeats the announcement every 5 seconds,
respects the hubs' rate limit and says goodbye on `close()`. `funlink.hubs()`
lists the hubs that answered and whether they are connected to you; the
optional callback is told when that changes. Invalid records throw a
`FunlinkException` at once.

## Find apps

```java
try (var hub = Funlink.hub(HubOptions.of("My Player", Protocol.BUTTPLUG_WS, Protocol.TCODE_WS), event -> {
    if (event instanceof HubEvent.Found found && found.peer().state() == PeerState.AVAILABLE) {
        // Ask the user, connect to found.peer().usable().get(0).endpoint(), then:
        // hub.setState(found.peer(), PeerState.CONNECTED);
    }
})) {
    // Run your app.
}
```

On Java 21 a pattern `switch` over the sealed `HubEvent` works too:

```java
switch (event) {
    case HubEvent.Found found -> show(found.peer());
    case HubEvent.Updated updated -> refresh(updated.peer());
    case HubEvent.Lost lost -> hide(lost.peer());
}
```

The hub binds the first free port from 37420 to 37429, validates every
announcement, applies the rate limits, forgets apps 15 seconds after their last
announcement, reports restarts and rejects requests from web pages and, on
Linux, from other users. `dismissed` lasts until the app restarts. Use
`HubOptions.withBrowsers(true)` to accept web pages; their origin is then part
of each peer.

Callbacks run on background threads, one at a time. Exceptions they throw go
to the thread's uncaught exception handler and do not stop the library.

## Local network

Both sides can also use the local network, so that a hub finds a device or
player on another machine. It is off by default on both sides; turn it on only
when the user asks for it.

```java
// Peer: also announce over DNS-SD (_funlink._udp.local) and the Funlink beacon.
try (var peer = Funlink.announcer(announcement).lan(true).onHubs(System.out::println).start()) {
    // ...
}

// Hub: also listen there, and query addresses the user entered (other subnets).
var options = HubOptions.of("My Player", Protocol.TCODE_UDP)
        .withLan(true)
        .withQueryHosts(InetAddress.getByName("192.168.2.40"));
try (var hub = Funlink.hub(options, event -> {
    var peer = event.peer();
    peer.address().ifPresent(address -> System.out.println(peer.name() + " at " + address));
})) {
    hub.search(); // query again now, for a "Search" button
}
```

The peer writes every endpoint host as `0.0.0.0`, leaves out the icon and
`unix`/`serial` services, and sends `ext` only in the beacon; its services
must listen on a network interface, where anyone on the network can reach
them. A local network record over 1200 bytes, a TXT string over 255 bytes or a
feature with a comma throws `FunlinkException` at once. Hubs answer with a
`status` datagram, which shows up in `peer.hubs()` like an HTTP answer.

The hub replaces each endpoint host with the packet's source address, which
`Peer.address()` reports (empty for peers on this machine). It accepts only
loopback, private and link-local sources, merges DNS-SD and the beacon into
one entry per address and ID, keeps at most 64 such peers (8 per address),
forgets them after 15 seconds or at their goodbye, and lists a peer that also
announces over loopback HTTP only once. Show the address to the user and
store their decisions per address and ID, and never act on `ext` data that
names files or programs. If a port cannot be bound, that transport stays off.

Tests can set `FUNLINK_LAN_PORT` (or the system property `funlink.lanPort`)
for the beacon port, `funlink.mdnsPort` for the multicast DNS port and
`funlink.lanLoopback=true` to use only loopback interfaces.

## Serve scripts to a device player (ofs-ws-extended)

A game, video wrapper or editor can let a device player such as
RustyFunPlayer drive devices in a few lines. `Ofs.serve` runs an
OpenFunscripter WebSocket server on `127.0.0.1`, speaks
[ofs-ws-extended](https://github.com/FapLandPartyDev/funlink/blob/main/OFS-WS-EXTENDED.md)
and announces it over Funlink as `ofs-ws-extended` and `ofs-ws`.

```java
try (var ofs = Ofs.serve(OfsOptions.of("My Game").withId("my-game").withVersion("1.0.0"), event -> {
    if (event instanceof OfsEvent.Devices devices) show(devices.player(), devices.state());
    if (event instanceof OfsEvent.Command command) handle(command.name(), command.data()); // change_time, ...
})) {
    ofs.setMedia("/videos/round.mp4");
    ofs.setDuration(60.0);
    ofs.setScript("round.funscript", funscript); // Map/List values, as parsed JSON
    ofs.setPlaying(true);
    ofs.setTime(12.3);                           // as often as you like
    ofs.setRange("serial:0", "L0", 0.1, 0.9);    // every extended player; or setRange(playerId, ...)
    System.out.println(ofs.endpoint());          // ws://127.0.0.1:21976/ofs
}
```

The ID is required: it seeds the port, and serving announces over Funlink
by default (`withAnnounce(false)` turns that off). The port is
`20000 + FNV-1a-32(id) mod 10000`, so it stays the same across starts;
`Ofs.defaultPort(id)` tells it before starting. When that port is taken, the
server tries the next ones (wrapping from 29999 to 20000, at most 100) and
then throws `FunlinkException` with `NO_PORT`.
`withPath(...)` changes the default path `/ofs`, and `withExtended(false)`
serves plain `ofs-ws`.

Players that connect get the current media, duration, scripts, speed,
playback state and time at once, and every later change. `ofs.players()`
lists them with their latest `DeviceState`. Browsers, other users on Linux, more
than 16 players and messages over 256 KiB are refused. Setters may be called
from any thread; invalid arguments throw `FunlinkException` with
`INVALID_ARGUMENT`. Events arrive one at a time on a background thread.

### Live scripts

A script that the app generates while it runs, for example from game state,
can be pushed action by action:

```java
var live = ofs.liveScript("live.funscript"); // keeps the latest 8000 actions
var timer = Executors.newSingleThreadScheduledExecutor();
timer.scheduleAtFixedRate(() -> {
    long now = gameTimeMs();
    live.push(now + 200, intensity() * 100); // ~100–250 ms ahead of setTime
    ofs.setTime(now / 1000.0);
}, 0, 100, TimeUnit.MILLISECONDS);
// ...
live.close(); // funscript_remove
```

Actions must come in increasing time with positions from 0 to 100. They go
out every 50 ms (or at `live.flush()`): players that list the
`funscript_append` feature (see `OfsPlayer.features()`) get only the new
actions, others get the whole script at most every 250 ms. Players that
connect later get the kept actions with the other scripts. `live.clear()`
resets the script on every player; `setScript`, `removeScript` or
`clearScripts` on the same name end it.

Advanced: `withManualPort(port)` binds exactly that port and throws `NO_PORT`
when it is taken; use it only when a user must pin a port.

## Ports

The system property `funlink.port`, or else the environment variable
`FUNLINK_PORT`, makes hubs bind and peers send to that single port. This is
meant for tests and unusual setups.

## Custom protocols

Protocol names are typed, so a misspelled name does not compile. A protocol
that the registry does not list must be named explicitly, which gives it the
form `x-<vendor>-<name>`. A peer refuses to announce any other unregistered
name. Hubs still accept unknown names from other apps, as the specification
requires.

```java
var sync = Protocol.custom("acme", "sync-ws"); // x-acme-sync-ws
```

## License

LGPL-3.0-or-later.
