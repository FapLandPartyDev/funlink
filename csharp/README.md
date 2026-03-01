# Funlink for .NET

Discover local apps and connect to them with [Funlink v1](https://github.com/FapLandPartyDev/funlink/blob/main/SPEC.md), as a peer or a hub. No dependencies, trimming and AOT friendly.

The package is not on nuget.org. Download `Funlink.0.1.1.nupkg` from the
[release](https://github.com/FapLandPartyDev/funlink/releases) into a `packages`
directory, add it as a source in a `nuget.config` next to your solution
([install guide](https://faplandpartydev.github.io/funlink/install.html)), then:

```sh
dotnet add package Funlink --version 0.1.1
```

The [MultiFunPlayer plugin](../examples/mfp-funlink/) is a complete Windows hub example with OFS playback, live scripts and device range controls.

## Peer: announce your app

```csharp
using Funlink;

await using var peer = FunlinkPeer.Announce(
    new Announcement("my-player", "My Player", [new Service(Protocol.OfsWs, "ws://127.0.0.1:8080/ofs")]) { Version = "1.0" },
    onHubs: hubs => Console.WriteLine(string.Join(", ", hubs.Select(h => $"{h.Hub.Name}: {h.State}"))));

// When a service starts or stops:
peer.Update(new Announcement("my-player", "My Player", [new Service(Protocol.OfsWs, "ws://127.0.0.1:8081/ofs")]));
```

The announcement is validated at once and throws `FunlinkException` when it breaks a rule. The peer announces every 5 seconds and says bye to every hub when disposed.

## Hub: find apps

```csharp
using Funlink;

await using var hub = await FunlinkHub.StartAsync(new HubOptions("My Player", [Protocol.ButtplugWs]), e =>
{
    switch (e)
    {
        case PeerFound found: Console.WriteLine($"Found {found.Peer.Name} with {found.Peer.Usable.Count} usable services"); break;
        case PeerUpdated updated: Console.WriteLine($"{updated.Peer.Name} is {updated.Peer.State}"); break;
        case PeerLost lost: Console.WriteLine($"{lost.Peer.Name} left ({lost.Reason})"); break;
    }
});

// After the user connects to, or declines, a peer:
hub.SetState(hub.Peers[0], PeerState.Connected);
```

The hub binds the first free port from 37420 to 37429, or `FUNLINK_PORT` when set, and enforces the specification: validation, Host and Origin checks, rate limits, expiry and, on Linux, refusing other users.

## Local network

Peers on other machines, such as a TCode device with Wi-Fi or a player on a Steam Deck, can be found over DNS-SD
(`_funlink._udp.local`) and the Funlink beacon (UDP port 37420). Both sides opt in.

```csharp
using System.Net;
using Funlink;

// Peer: also announce on the local network. Services must listen on an interface other machines reach.
await using var peer = FunlinkPeer.Announce(
    new Announcement("my-device", "My Device", [new Service(Protocol.TcodeUdp, "udp://127.0.0.1:8000")]),
    onHubs: hubs => Console.WriteLine(string.Join(", ", hubs.Select(h => $"{h.Hub.Name}: {h.State}"))),
    options: new AnnounceOptions { Lan = true });

// Hub: also listen on the local network, only when the user turns it on.
await using var hub = await FunlinkHub.StartAsync(
    new HubOptions("My Player", [Protocol.TcodeUdp]) { Lan = true, QueryHosts = [IPAddress.Parse("192.168.2.40")] },
    e => Console.WriteLine($"{e.GetType().Name} {e.Peer.Name} at {e.Peer.Address?.ToString() ?? "this machine"}"));

hub.Search(); // when the user asks to search again
```

- The local network record writes every endpoint host as `0.0.0.0`, leaves out the icon, sends `ext` only in the
  beacon and drops `unix` and `serial` services. Starting or updating fails with `FunlinkException` when it has no
  network service or exceeds 1200 bytes. Disposing the peer sends a DNS-SD goodbye and a beacon bye.
- Hubs answer beacon announces with a `status`, which shows up in `peer.Hubs` like the answers of local hubs.
- A local network peer has `Address` set, and its endpoints name that address. Show it in the prompt and store
  decisions per address and id. Hubs only accept private, link-local and loopback sources, keep at most 64 such
  peers (8 per address), and ignore the local network record of an app that also announces over loopback HTTP.
- `FUNLINK_LAN_PORT` moves the beacon port, for tests.

## Serve scripts to a device player (ofs-ws-extended)

`OfsServer` serves the OpenFunscripter WebSocket API with the
[ofs-ws-extended](https://github.com/FapLandPartyDev/funlink/blob/main/OFS-WS-EXTENDED.md) extension, so a device
player such as RustyFunPlayer can follow your playback, drive devices and report them back.

```csharp
using System.Text.Json;
using Funlink;

await using var ofs = await OfsServer.StartAsync(new OfsServerOptions("My Game") { Id = "my-game", Version = "1.0.0" }, e =>
{
    switch (e)
    {
        case OfsPlayerHello hello: Console.WriteLine($"{hello.Player.Application} {hello.Player.Version} connected"); break;
        case OfsDevicesChanged devices: Console.WriteLine(string.Join(", ", devices.State.Outputs.Select(o => $"{o.Kind}: {o.Status}"))); break;
        case OfsCommand command: Console.WriteLine($"Player asks for {command.Name} {command.Data}"); break;
        case OfsPlayerDisconnected left: Console.WriteLine($"{left.Player.Id} left"); break;
    }
});

Console.WriteLine(ofs.Endpoint); // ws://127.0.0.1:21976/ofs
ofs.SetMedia("/videos/round.mp4");
ofs.SetDuration(60.0);
ofs.SetScript("round.funscript", JsonDocument.Parse(File.ReadAllText("round.funscript")).RootElement);
ofs.SetPlaying(true);
ofs.SetTime(12.3);   // as often as you like
ofs.SetSpeed(1.0);
ofs.RemoveScript("round.funscript");
ofs.ClearScripts();
ofs.SetRange(null, "serial:0", "L0", 0.1, 0.9); // every extended player, or pass an OfsPlayer.Id
```

- The server listens on `127.0.0.1` only, on a port derived from `Id`: 20000 + FNV-1a-32 of the id mod 10000, so
  the same app gets the same port every start. `OfsServer.DefaultPortFor("my-game")` returns it (21976) before
  starting. If it is taken, the server tries the next ports, up to 100, and fails with `FunlinkErrorCode.NoPort`.
- It announces itself over Funlink as `ofs-ws-extended` and `ofs-ws` by default. Set `Announce = false` to turn that
  off, or `Extended = false` to serve plain OFS and announce only `ofs-ws`.
- Each setter keeps its value and sends it to every player; a player that connects later gets the media, duration,
  scripts, speed, play state and time at once. Setters may be called from any thread; events arrive one at a time.
- Commands from players (`change_play`, `change_time`, `change_playbackspeed`) are reported, not applied.
- Browsers (requests with an `Origin`), other Host headers and, on Linux, other users are refused. At most 16
  players, and messages of at most 256 KiB.

Advanced: `ManualPort` pins an exact port, and starting fails when it is taken; only use it if you must pin a
port, since the default derives a stable port from the id.

### Live scripts

For motion that the app generates while it runs, for example from game state, create a live script and push actions
to it. Push them a little ahead of `SetTime`, about 100 to 250 ms, so the player can move towards them.

```csharp
using var live = ofs.CreateLiveScript("live.funscript");
var clock = System.Diagnostics.Stopwatch.StartNew();
using var timer = new Timer(_ =>
{
    var now = clock.ElapsedMilliseconds;
    ofs.SetTime(now / 1000.0);
    live.Push(now + 200, game.Intensity * 100); // 200 ms ahead; positions 0 to 100, times strictly increasing
}, null, 0, 100);
```

Players that list `funscript_append` in their hello get only the new actions, every 50 ms or at `live.Flush()`;
other players get the whole script at most every 250 ms. A player that connects later gets the script so far. The
server keeps the newest `maxActions` actions (default 8000), and a full resend never exceeds 256 KiB.
`live.Clear()` empties the script, and `live.Remove()` or disposing it removes it; `SetScript`, `RemoveScript` or
`ClearScripts` on the same name end it too.

## Custom protocols

Protocol names are typed, so a misspelled name does not compile. A protocol
that the registry does not list must be named explicitly, which gives it the
form `x-<vendor>-<name>`. A peer refuses to announce any other unregistered
name. Hubs still accept unknown names from other apps, as the specification
requires.

```csharp
var sync = Protocol.Custom("acme", "sync-ws"); // x-acme-sync-ws
```

## License

LGPL-3.0-or-later
