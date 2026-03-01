// SPDX-License-Identifier: LGPL-3.0-or-later

using System.Net;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Xunit;

namespace Funlink.Tests;

public sealed class OfsServerTests
{
    private static int FreePort()
    {
        var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var port = ((IPEndPoint)listener.LocalEndpoint).Port;
        listener.Stop();
        return port;
    }

    private sealed class Recorder
    {
        private readonly List<OfsEvent> _events = [];
        public void Add(OfsEvent e) { lock (_events) _events.Add(e); }
        public Task<T> Next<T>(Func<T, bool>? match = null) where T : OfsEvent =>
            FunlinkTests.WaitFor(() => { lock (_events) return _events.OfType<T>().FirstOrDefault(e => match?.Invoke(e) ?? true); });
    }

    private static async Task<(OfsServer Server, Recorder Events)> Start(Func<OfsServerOptions, OfsServerOptions>? configure = null)
    {
        var events = new Recorder();
        var options = new OfsServerOptions("Test Game") { Version = "1.2.3", ManualPort = FreePort(), Announce = false };
        return (await OfsServer.StartAsync(configure?.Invoke(options) ?? options, events.Add), events);
    }

    private static JsonElement Json(string text) => JsonDocument.Parse(text).RootElement.Clone();

    /// <summary>A WebSocket client written by hand, so the tests see the bytes on the wire.</summary>
    private sealed class RawClient : IAsyncDisposable
    {
        private const string Key = "dGhlIHNhbXBsZSBub25jZQ=="; // The RFC 6455 sample nonce. gitleaks:allow
        private readonly TcpClient _tcp;
        private readonly NetworkStream _stream;

        private RawClient(TcpClient tcp)
        {
            _tcp = tcp;
            _stream = tcp.GetStream();
        }

        public static async Task<(int Status, RawClient Client)> Request(int port, string head)
        {
            var tcp = new TcpClient();
            await tcp.ConnectAsync(IPAddress.Loopback, port);
            var client = new RawClient(tcp);
            await client._stream.WriteAsync(Encoding.ASCII.GetBytes(head));
            var response = new List<byte>();
            var one = new byte[1];
            while (response.Count < 4 || !response.TakeLast(4).SequenceEqual("\r\n\r\n"u8.ToArray()))
            {
                using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(3));
                if (await client._stream.ReadAsync(one, timeout.Token) == 0) break;
                response.Add(one[0]);
            }
            var text = Encoding.ASCII.GetString(response.ToArray());
            var status = int.Parse(text.Split(' ')[1]);
            if (status == 101)
            {
                var accept = Convert.ToBase64String(SHA1.HashData(Encoding.ASCII.GetBytes(Key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11")));
                Assert.Contains($"Sec-WebSocket-Accept: {accept}\r\n", text);
            }
            return (status, client);
        }

        public static string Head(int port, string path = "/ofs", string? host = null, string extra = "") =>
            $"GET {path} HTTP/1.1\r\nHost: {host ?? $"127.0.0.1:{port}"}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n" +
            $"Sec-WebSocket-Key: {Key}\r\nSec-WebSocket-Version: 13\r\n{extra}\r\n";

        public static async Task<RawClient> Connect(int port)
        {
            var (status, client) = await Request(port, Head(port));
            Assert.Equal(101, status);
            return client;
        }

        public async Task Send(int opcode, byte[] payload, bool fin = true)
        {
            var mask = new byte[] { 0x12, 0x34, 0x56, 0x78 };
            var frame = new List<byte> { (byte)((fin ? 0x80 : 0) | opcode) };
            if (payload.Length < 126) frame.Add((byte)(0x80 | payload.Length));
            else
            {
                frame.Add(0x80 | 126);
                frame.Add((byte)(payload.Length >> 8));
                frame.Add((byte)payload.Length);
            }
            frame.AddRange(mask);
            frame.AddRange(payload.Select((b, i) => (byte)(b ^ mask[i & 3])));
            await _stream.WriteAsync(frame.ToArray());
        }

        public Task SendText(string json) => Send(0x1, Encoding.UTF8.GetBytes(json));

        private Task<(int Opcode, byte[] Payload)>? _next;

        public async Task<(int Opcode, byte[] Payload)> Receive() => await TryReceive(3000) ?? throw new TimeoutException();

        /// <summary>The next frame, or null when none arrives in time. A frame still on its way is kept for the next call.</summary>
        public async Task<(int Opcode, byte[] Payload)?> TryReceive(int ms)
        {
            _next ??= ReadFrame();
            try
            {
                var frame = await _next.WaitAsync(TimeSpan.FromMilliseconds(ms));
                _next = null;
                return frame;
            }
            catch (TimeoutException)
            {
                return null;
            }
        }

        public async Task<JsonElement?> TryReceiveJson(int ms) =>
            await TryReceive(ms) is { } frame ? Json(Encoding.UTF8.GetString(frame.Payload)) : null;

        private async Task<(int Opcode, byte[] Payload)> ReadFrame()
        {
            var head = new byte[2];
            await _stream.ReadExactlyAsync(head);
            Assert.Equal(0, head[1] & 0x80);
            long length = head[1] & 0x7F;
            if (length >= 126)
            {
                var extended = new byte[length == 126 ? 2 : 8];
                await _stream.ReadExactlyAsync(extended);
                length = extended.Aggregate(0L, (sum, b) => (sum << 8) | b);
            }
            var payload = new byte[length];
            await _stream.ReadExactlyAsync(payload);
            return (head[0] & 0x0F, payload);
        }

        public async Task<JsonElement> ReceiveJson()
        {
            var (opcode, payload) = await Receive();
            Assert.Equal(0x1, opcode);
            return Json(Encoding.UTF8.GetString(payload));
        }

        public async Task<JsonElement> ReceiveEvent(string name)
        {
            var message = await ReceiveJson();
            Assert.Equal("event", message.GetProperty("type").GetString());
            Assert.Equal(name, message.GetProperty("name").GetString());
            return message.GetProperty("data");
        }

        public ValueTask DisposeAsync()
        {
            _tcp.Dispose();
            return ValueTask.CompletedTask;
        }
    }

    [Fact]
    public async Task ANewPlayerGetsTheStateInOrder()
    {
        var (server, events) = await Start();
        await using var _ = server;
        Assert.Equal($"ws://127.0.0.1:{server.Port}/ofs", server.Endpoint);
        server.SetMedia("/videos/round.mp4");
        server.SetDuration(60.5);
        server.SetScript("round.funscript", Json("""{"actions":[{"at":0,"pos":10}]}"""));
        server.SetScript("other.funscript", Json("""{"actions":[]}"""));
        server.RemoveScript("other.funscript");
        server.SetPlaying(true);
        server.SetTime(12.3);

        await using var client = await RawClient.Connect(server.Port);
        Assert.Equal("/videos/round.mp4", (await client.ReceiveEvent("media_change")).GetProperty("path").GetString());
        Assert.Equal(60.5, (await client.ReceiveEvent("duration_change")).GetProperty("duration").GetDouble());
        var script = await client.ReceiveEvent("funscript_change");
        Assert.Equal("round.funscript", script.GetProperty("name").GetString());
        Assert.Equal(10, script.GetProperty("funscript").GetProperty("actions")[0].GetProperty("pos").GetInt32());
        Assert.True((await client.ReceiveEvent("play_change")).GetProperty("playing").GetBoolean());
        Assert.Equal(12.3, (await client.ReceiveEvent("time_change")).GetProperty("time").GetDouble());

        var connected = await events.Next<OfsPlayerConnected>();
        Assert.False(connected.Player.Extended);
        Assert.Equal(connected.Player.Id, Assert.Single(server.Players).Id);

        server.SetMedia(null);
        Assert.Equal(JsonValueKind.Null, (await client.ReceiveEvent("media_change")).GetProperty("path").ValueKind);
        server.ClearScripts();
        Assert.Equal(JsonValueKind.Object, (await client.ReceiveEvent("project_change")).ValueKind);
    }

    [Fact]
    public async Task SettersReachEveryPlayer()
    {
        var (server, _) = await Start();
        await using var __ = server;
        await using var first = await RawClient.Connect(server.Port);
        await using var second = await RawClient.Connect(server.Port);
        await FunlinkTests.WaitFor(() => server.Players.Count == 2 ? server : null);
        server.SetTime(5);
        server.SetSpeed(1.5);
        foreach (var client in new[] { first, second })
        {
            Assert.Equal(5, (await client.ReceiveEvent("time_change")).GetProperty("time").GetDouble());
            Assert.Equal(1.5, (await client.ReceiveEvent("playbackspeed_change")).GetProperty("speed").GetDouble());
        }
    }

    private const string State = """
        {"type":"command","name":"device_state","data":{
          "outputs":[{"id":"serial:0","kind":"Serial","detail":"/dev/ttyUSB0","status":"sleeping","error":null,"rate":60,"future":1,
                      "axes":[{"axis":"L0","enabled":true,"minimum":0.1,"maximum":0.8}]}],
          "axes":[{"axis":"L0","name":"Up/Down","script":"round.funscript","motionProvider":null,"link":null,"syncing":true},{"name":"no axis"}],
          "playback":{"media":"round.mp4","playing":true,"position":12.3,"duration":null,"speed":1.0}}}
        """;

    [Fact]
    public async Task ThePlayerAndAppTalkTheExtension()
    {
        var (server, events) = await Start();
        await using var _ = server;
        await using var client = await RawClient.Connect(server.Port);
        await client.SendText("""{"type":"command","name":"device_hello","data":{"protocol":3,"application":"RustyFunPlayer","version":"0.2.0"}}""");
        var hello = await client.ReceiveEvent("device_hello");
        Assert.Equal(1, hello.GetProperty("protocol").GetInt32());
        Assert.Equal("Test Game", hello.GetProperty("application").GetString());
        Assert.Equal("1.2.3", hello.GetProperty("version").GetString());
        var said = await events.Next<OfsPlayerHello>();
        Assert.Equal(("RustyFunPlayer", "0.2.0", true), (said.Player.Application, said.Player.Version, said.Player.Extended));
        Assert.Empty(said.Player.Features);

        await client.SendText(State);
        var devices = await events.Next<OfsDevicesChanged>();
        var output = Assert.Single(devices.State.Outputs);
        Assert.Equal(("serial:0", "Serial", "/dev/ttyUSB0", "sleeping", (string?)null, (double?)60), (output.Id, output.Kind, output.Detail, output.Status, output.Error, output.Rate));
        Assert.Equal(new DeviceOutputAxis("L0", true, 0.1, 0.8), Assert.Single(output.Axes));
        Assert.Equal(new DeviceAxis("L0", "Up/Down", "round.funscript", null, null, true), Assert.Single(devices.State.Axes));
        Assert.Equal(new PlaybackState("round.mp4", true, 12.3, null, 1.0), devices.State.Playback);
        Assert.Same(devices.State, Assert.Single(server.Players).Devices);

        server.SetRange(null, "serial:0", "L0", 0.1, 0.9);
        var range = await client.ReceiveEvent("device_set_range");
        Assert.Equal("serial:0", range.GetProperty("output").GetString());
        Assert.Equal("L0", range.GetProperty("axis").GetString());
        Assert.Equal(0.1, range.GetProperty("minimum").GetDouble());
        Assert.Equal(0.9, range.GetProperty("maximum").GetDouble());
        server.SetRange(said.Player.Id, "serial:0", "L0", 0, 1);
        Assert.Equal(1, (await client.ReceiveEvent("device_set_range")).GetProperty("maximum").GetDouble());

        Assert.Throws<ArgumentOutOfRangeException>(() => server.SetRange(null, "serial:0", "L0", 0.5, 0.5));
        Assert.Throws<ArgumentOutOfRangeException>(() => server.SetRange(null, "serial:0", "L0", -0.1, 0.5));
        Assert.Throws<ArgumentOutOfRangeException>(() => server.SetRange(null, "serial:0", "L0", 0.1, double.NaN));
        Assert.Throws<ArgumentException>(() => server.SetRange(null, "serial:0", "", 0.1, 0.5));
    }

    [Fact]
    public async Task OlderPlayersGetTheEarlierNames()
    {
        var (server, events) = await Start();
        await using var _ = server;
        await using var client = await RawClient.Connect(server.Port);
        await client.SendText("""{"type":"command","name":"rfp_hello","data":{"application":"RustyFunPlayer","version":"0.1.0","features":["funscript_append"]}}""");
        Assert.Equal("Test Game", (await client.ReceiveEvent("fapland_hello")).GetProperty("application").GetString());
        Assert.Empty((await events.Next<OfsPlayerHello>()).Player.Features);
        await client.SendText(State.Replace("device_state", "rfp_state"));
        Assert.Equal("serial:0", Assert.Single((await events.Next<OfsDevicesChanged>()).State.Outputs).Id);
        server.SetRange(null, "serial:0", "L0", 0.2, 0.7);
        Assert.Equal(0.2, (await client.ReceiveEvent("fapland_set_range")).GetProperty("minimum").GetDouble());

        // A player that also sends the new hello gets the new names.
        await client.SendText("""{"type":"command","name":"device_hello","data":{"protocol":1,"application":"RustyFunPlayer","version":"0.2.0"}}""");
        await client.ReceiveEvent("device_hello");
        server.SetRange(null, "serial:0", "L0", 0.2, 0.7);
        await client.ReceiveEvent("device_set_range");
    }

    [Fact]
    public async Task PlainPlayersAndPlainServersStayPlain()
    {
        var (server, events) = await Start(o => o with { Extended = false });
        await using var _ = server;
        await using var client = await RawClient.Connect(server.Port);
        await client.SendText("""{"type":"command","name":"device_hello","data":{"protocol":1,"application":"P","version":null}}""");
        Assert.Equal("device_hello", (await events.Next<OfsCommand>()).Name);
        server.SetRange(null, "serial:0", "L0", 0.2, 0.7);
        server.SetTime(1);
        // Nothing but the time arrives: no hello answer, no range edit.
        await client.ReceiveEvent("time_change");
    }

    [Fact]
    public async Task CommandsArriveAsEvents()
    {
        var (server, events) = await Start();
        await using var _ = server;
        await using var client = await RawClient.Connect(server.Port);
        await client.SendText("not json");
        await client.Send(0x1, [0xFF, 0xFE, 0x7B, 0x7D]);
        await client.SendText("""{"type":"command","name":"change_time","data":{"time":42.5}}""");
        var command = await events.Next<OfsCommand>();
        Assert.Equal("change_time", command.Name);
        Assert.Equal(42.5, command.Data.GetProperty("time").GetDouble());
        // The server keeps its own state; the command is only reported.
        server.SetPlaying(false);
        Assert.False((await client.ReceiveEvent("play_change")).GetProperty("playing").GetBoolean());
    }

    [Fact]
    public async Task OnlyLocalNativePlayersMayConnect()
    {
        var (server, _) = await Start();
        await using var __ = server;
        var port = server.Port;
        Assert.Equal(403, (await RawClient.Request(port, RawClient.Head(port, extra: "Origin: https://example.org\r\n"))).Status);
        Assert.Equal(403, (await RawClient.Request(port, RawClient.Head(port, host: "evil.example:80"))).Status);
        Assert.Equal(403, (await RawClient.Request(port, RawClient.Head(port, host: $"127.0.0.1:{port + 1}"))).Status);
        Assert.Equal(404, (await RawClient.Request(port, RawClient.Head(port, path: "/other"))).Status);
        Assert.Equal(426, (await RawClient.Request(port, $"GET /ofs HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n")).Status);
        Assert.Equal(101, (await RawClient.Request(port, RawClient.Head(port, path: "/ofs?x=1", host: $"localhost:{port}"))).Status);
    }

    [Fact]
    public async Task FragmentsPingsAndOversizedMessagesAreHandled()
    {
        var (server, events) = await Start();
        await using var _ = server;
        await using var client = await RawClient.Connect(server.Port);
        var message = Encoding.UTF8.GetBytes("""{"type":"command","name":"change_play","data":{"playing":true}}""");
        await client.Send(0x1, message[..10], fin: false);
        await client.Send(0x9, "hi"u8.ToArray());
        await client.Send(0x0, message[10..30], fin: false);
        await client.Send(0x0, message[30..]);
        var (opcode, payload) = await client.Receive();
        Assert.Equal(0xA, opcode);
        Assert.Equal("hi", Encoding.UTF8.GetString(payload));
        Assert.True((await events.Next<OfsCommand>(c => c.Name == "change_play")).Data.GetProperty("playing").GetBoolean());

        // Binary frames with JSON count too.
        await client.Send(0x2, Encoding.UTF8.GetBytes("""{"type":"command","name":"change_playbackspeed","data":{"speed":2}}"""));
        await events.Next<OfsCommand>(c => c.Name == "change_playbackspeed");

        // A message above 256 KiB closes the socket with 1009.
        var chunk = new byte[60_000];
        for (var i = 0; i < 5; i++) await client.Send(i == 0 ? 0x1 : 0x0, chunk, fin: false);
        (opcode, payload) = await client.Receive();
        Assert.Equal(0x8, opcode);
        Assert.Equal(1009, payload[0] << 8 | payload[1]);
        await events.Next<OfsPlayerDisconnected>();
    }

    [Fact]
    public async Task UnmaskedFramesCloseTheSocket()
    {
        var (server, _) = await Start();
        await using var __ = server;
        using var raw = new TcpClient();
        await raw.ConnectAsync(IPAddress.Loopback, server.Port);
        var stream = raw.GetStream();
        await stream.WriteAsync(Encoding.ASCII.GetBytes(RawClient.Head(server.Port)));
        var buffer = new byte[4096];
        var read = 0;
        while (!Encoding.ASCII.GetString(buffer, 0, read).Contains("\r\n\r\n")) read += await stream.ReadAsync(buffer.AsMemory(read));
        await stream.WriteAsync(new byte[] { 0x81, 0x02, (byte)'{', (byte)'}' });
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(3));
        var frame = new byte[4];
        await stream.ReadExactlyAsync(frame, timeout.Token);
        Assert.Equal(0x88, frame[0]);
        Assert.Equal(1002, frame[2] << 8 | frame[3]);
    }

    [Fact]
    public async Task TheServerAnnouncesItselfOverFunlink()
    {
        FunlinkTests.UseFreePort();
        var found = new List<HubEvent>();
        await using var hub = await FunlinkHub.StartAsync(new HubOptions("Hub", [Protocol.OfsWsExtended, Protocol.OfsWs]), e => { lock (found) found.Add(e); });
        await using var server = await OfsServer.StartAsync(new OfsServerOptions("Test Game") { Id = "test-game", Version = "1.0", ManualPort = FreePort() });
        var peer = (await FunlinkTests.WaitFor(() => { lock (found) return found.OfType<PeerFound>().FirstOrDefault(); })).Peer;
        Assert.Equal(("test-game", "Test Game", "1.0"), (peer.Id, peer.Name, peer.Version));
        Assert.Equal([Protocol.OfsWsExtended, Protocol.OfsWs], peer.Usable.Select(s => s.Protocol));
        Assert.All(peer.Usable, s => Assert.Equal(server.Endpoint, s.Endpoint));
        await FunlinkTests.WaitFor(() => server.Hubs.FirstOrDefault());

        await server.DisposeAsync();
        await FunlinkTests.WaitFor(() => { lock (found) return found.OfType<PeerLost>().FirstOrDefault(); });
    }

    [Theory]
    [InlineData("my-game", 21976)]
    [InlineData("fapland", 20445)]
    [InlineData("org.fapland.app", 25112)]
    [InlineData("a", 22220)]
    [InlineData("Castle-of-Temptation", 20087)]
    public void ThePortComesFromTheId(string id, int port) => Assert.Equal(port, OfsServer.DefaultPortFor(id));

    private static string UniqueId() => $"test-{Guid.NewGuid():N}";

    private static int Next(int port) => port == 29999 ? 20000 : port + 1;

    [Fact]
    public async Task TheServerBindsThePortFromItsIdOrTheNextFreeOne()
    {
        var id = UniqueId();
        var hashed = OfsServer.DefaultPortFor(id);
        await using var server = await OfsServer.StartAsync(new OfsServerOptions("Test Game") { Id = id, Announce = false, Path = "/x" });
        // Another process may hold the hashed port; then the server probes onward.
        Assert.Contains(server.Port, Enumerable.Range(0, 100).Select(i => 20000 + (hashed - 20000 + i) % 10000));
        Assert.Equal($"ws://127.0.0.1:{server.Port}/x", server.Endpoint);

        // The same id again finds its port taken and moves on.
        await using var second = await OfsServer.StartAsync(new OfsServerOptions("Test Game") { Id = id, Announce = false });
        Assert.NotEqual(server.Port, second.Port);
    }

    [Fact]
    public async Task AnOccupiedHashedPortMovesTheServerToTheNextPort()
    {
        // Find an id whose hashed port and the one after it are free right now, then occupy the hashed one.
        for (var attempt = 0; attempt < 20; attempt++)
        {
            var id = UniqueId();
            var hashed = OfsServer.DefaultPortFor(id);
            var blocker = new TcpListener(IPAddress.Loopback, hashed);
            try
            {
                blocker.Start();
            }
            catch (SocketException)
            {
                continue;
            }
            try
            {
                if (!IsFree(Next(hashed))) continue;
                await using var server = await OfsServer.StartAsync(new OfsServerOptions("Test Game") { Id = id, Announce = false });
                Assert.Equal(Next(hashed), server.Port);
                return;
            }
            finally
            {
                blocker.Stop();
            }
        }
        Assert.Fail("no free port pair found");
    }

    private static bool IsFree(int port)
    {
        var probe = new TcpListener(IPAddress.Loopback, port);
        try
        {
            probe.Start();
            return true;
        }
        catch (SocketException)
        {
            return false;
        }
        finally
        {
            probe.Stop();
        }
    }

    [Fact]
    public async Task AManualPortIsBoundExactly()
    {
        var port = FreePort();
        await using var server = await OfsServer.StartAsync(new OfsServerOptions("Test Game") { Announce = false, ManualPort = port });
        Assert.Equal(port, server.Port);
        // A taken manual port fails instead of moving on.
        var taken = await Assert.ThrowsAsync<FunlinkException>(() => OfsServer.StartAsync(new OfsServerOptions("Other") { Id = UniqueId(), Announce = false, ManualPort = port }));
        Assert.Equal(FunlinkErrorCode.NoPort, taken.Code);
        await Assert.ThrowsAnyAsync<ArgumentException>(() => OfsServer.StartAsync(new OfsServerOptions("Other") { Id = UniqueId(), Announce = false, ManualPort = 0 }));
    }

    [Fact]
    public async Task AnIdIsRequired()
    {
        // Checked before binding: the port given here is taken, which would fail otherwise.
        await using var server = await OfsServer.StartAsync(new OfsServerOptions("Test Game") { Announce = false, ManualPort = FreePort() });
        await Assert.ThrowsAnyAsync<ArgumentException>(() => OfsServer.StartAsync(new OfsServerOptions("Other") { Announce = false }));
        var noId = await Assert.ThrowsAsync<FunlinkException>(() => OfsServer.StartAsync(new OfsServerOptions("Other") { ManualPort = server.Port }));
        Assert.Equal(FunlinkErrorCode.InvalidAnnounce, noId.Code);
    }

    [Fact]
    public async Task ClosingClosesPlayersAndCanBeRepeated()
    {
        var (server, events) = await Start();
        await using var client = await RawClient.Connect(server.Port);
        await events.Next<OfsPlayerConnected>();
        var closing = server.DisposeAsync().AsTask();
        var (opcode, payload) = await client.Receive();
        Assert.Equal(0x8, opcode);
        Assert.Equal(1001, payload[0] << 8 | payload[1]);
        await client.Send(0x8, payload);
        await closing;
        await server.DisposeAsync();
        await events.Next<OfsPlayerDisconnected>();
        Assert.Empty(server.Players);
        await Assert.ThrowsAnyAsync<SocketException>(() => RawClient.Connect(server.Port));
    }

    private const string AppendHello =
        """{"type":"command","name":"device_hello","data":{"protocol":1,"application":"P","version":"1","features":["funscript_append",5,"other"]}}""";

    private static async Task<RawClient> ConnectAppender(OfsServer server)
    {
        var client = await RawClient.Connect(server.Port);
        await client.SendText(AppendHello);
        await client.ReceiveEvent("device_hello");
        await FunlinkTests.WaitFor(() => server.Players.FirstOrDefault(p => p.Features.Count > 0));
        return client;
    }

    private static (long At, double Pos)[] Actions(JsonElement data) =>
        data.GetProperty("actions").EnumerateArray().Select(a => (a.GetProperty("at").GetInt64(), a.GetProperty("pos").GetDouble())).ToArray();

    private static JsonElement Funscript(JsonElement data) => data.GetProperty("funscript");

    [Fact]
    public async Task PlayersListTheirFeatures()
    {
        var (server, events) = await Start();
        await using var _ = server;
        await using var client = await ConnectAppender(server);
        Assert.Equal(["funscript_append", "other"], (await events.Next<OfsPlayerHello>()).Player.Features);
        Assert.Equal(["funscript_append", "other"], Assert.Single(server.Players).Features);
    }

    [Fact]
    public async Task LiveScriptsAppendToPlayersThatSupportIt()
    {
        var (server, _) = await Start();
        await using var __ = server;
        await using var client = await ConnectAppender(server);
        using var live = server.CreateLiveScript("live.funscript");
        var created = await client.ReceiveEvent("funscript_change");
        Assert.Equal("live.funscript", created.GetProperty("name").GetString());
        Assert.Equal(("1.0", false, 100), (Funscript(created).GetProperty("version").GetString(), Funscript(created).GetProperty("inverted").GetBoolean(), Funscript(created).GetProperty("range").GetInt32()));
        Assert.Empty(Actions(Funscript(created)));

        // Pushes within 50 ms go out together.
        var started = Environment.TickCount64;
        live.Push(100, 10);
        live.Push(200, 90);
        live.Push(300, 50.5);
        var append = await client.ReceiveEvent("funscript_append");
        Assert.InRange(Environment.TickCount64 - started, 0, 1000);
        Assert.Equal("live.funscript", append.GetProperty("name").GetString());
        Assert.Equal([(100L, 10.0), (200L, 90.0), (300L, 50.5)], Actions(append));

        // Only new actions follow, at most 1000 per message; Flush sends at once.
        live.PushAll(Enumerable.Range(1, 2500).Select(i => new FunscriptAction(300 + i, i % 101)));
        live.Flush();
        var sizes = new List<int>();
        for (var i = 0; i < 3; i++)
        {
            var part = Actions(await client.ReceiveEvent("funscript_append"));
            Assert.Equal(301 + sizes.Sum(), part[0].At);
            sizes.Add(part.Length);
        }
        Assert.Equal([1000, 1000, 500], sizes);
        Assert.Null(await client.TryReceiveJson(200));
    }

    [Fact]
    public async Task OtherPlayersGetTheWholeLiveScriptAtMostEvery250Ms()
    {
        var (server, _) = await Start();
        await using var __ = server;
        await using var client = await RawClient.Connect(server.Port);
        await FunlinkTests.WaitFor(() => server.Players.FirstOrDefault());
        using var live = server.CreateLiveScript("live.funscript");
        Assert.Empty(Actions(Funscript(await client.ReceiveEvent("funscript_change"))));

        var received = new List<(long Time, JsonElement Data)>();
        var reader = Task.Run(async () =>
        {
            while (await client.TryReceiveJson(800) is { } message)
            {
                Assert.Equal("funscript_change", message.GetProperty("name").GetString());
                received.Add((Environment.TickCount64, message.GetProperty("data")));
            }
        });
        for (var i = 0; i < 60; i++)
        {
            live.Push(i * 100, i % 2 * 100);
            await Task.Delay(15);
        }
        await reader;

        var gaps = received.Zip(received.Skip(1), (a, b) => b.Time - a.Time).ToArray();
        Assert.True(received.Count is >= 2 and <= 8 && gaps.All(g => g >= 200), $"{received.Count} resends, gaps {string.Join(", ", gaps)}");
        var last = Actions(Funscript(received[^1].Data));
        Assert.Equal(60, last.Length);
        Assert.Equal(5900, last[^1].At);
    }

    [Fact]
    public async Task ALatePlayerGetsTheLiveScriptThenAppends()
    {
        var (server, _) = await Start();
        await using var __ = server;
        server.SetMedia("/game");
        using var live = server.CreateLiveScript("live.funscript");
        live.PushAll([new(0, 0), new(250, 100)]);
        live.Flush();
        await using var client = await RawClient.Connect(server.Port);
        await client.ReceiveEvent("media_change");
        Assert.Equal([(0L, 0.0), (250L, 100.0)], Actions(Funscript(await client.ReceiveEvent("funscript_change"))));
        await client.SendText(AppendHello);
        await client.ReceiveEvent("device_hello");
        await FunlinkTests.WaitFor(() => server.Players.FirstOrDefault(p => p.Features.Count > 0));
        live.Push(500, 40);
        live.Flush();
        Assert.Equal([(500L, 40.0)], Actions(await client.ReceiveEvent("funscript_append")));
    }

    [Fact]
    public async Task LiveScriptsKeepOnlyTheNewestActions()
    {
        var (server, _) = await Start();
        await using var __ = server;
        using var live = server.CreateLiveScript("live.funscript", maxActions: 5);
        live.PushAll(Enumerable.Range(0, 8).Select(i => new FunscriptAction(i, 50)));
        live.Flush();
        Assert.Equal([3L, 4, 5, 6, 7], live.Actions.Select(a => a.At));
        await using var client = await RawClient.Connect(server.Port);
        Assert.Equal([3L, 4, 5, 6, 7], Actions(Funscript(await client.ReceiveEvent("funscript_change"))).Select(a => a.At));

        // A full resend never exceeds 256 KiB; it carries the newest actions that fit.
        using var big = server.CreateLiveScript("big.funscript", maxActions: 30000);
        big.PushAll(Enumerable.Range(0, 20000).Select(i => new FunscriptAction(1_000_000 + i, 12.3456789)));
        big.Flush();
        await client.ReceiveEvent("funscript_change"); // The empty script from CreateLiveScript.
        await using var late = await RawClient.Connect(server.Port);
        await late.ReceiveEvent("funscript_change");
        var (_, payload) = await late.Receive();
        Assert.InRange(payload.Length, 200 * 1024, 256 * 1024);
        var kept = Actions(Funscript(Json(Encoding.UTF8.GetString(payload)).GetProperty("data")));
        Assert.Equal(1_019_999, kept[^1].At);
        Assert.Equal(kept.Length, kept[^1].At - kept[0].At + 1);
        Assert.InRange(kept.Length, 1000, 19999);
    }

    [Fact]
    public async Task LiveScriptsRejectBadActions()
    {
        var (server, _) = await Start();
        await using var __ = server;
        using var live = server.CreateLiveScript("live.funscript");
        live.Push(10, 0);
        Assert.Throws<ArgumentException>(() => live.Push(10, 50));
        Assert.Throws<ArgumentException>(() => live.Push(5, 50));
        Assert.Throws<ArgumentOutOfRangeException>(() => live.Push(20, 100.5));
        Assert.Throws<ArgumentOutOfRangeException>(() => live.Push(20, -1));
        Assert.Throws<ArgumentOutOfRangeException>(() => live.Push(20, double.NaN));
        // A batch is added whole or not at all.
        Assert.Throws<ArgumentException>(() => live.PushAll([new(30, 1), new(25, 1)]));
        Assert.Equal([10L], live.Actions.Select(a => a.At));
        Assert.Throws<ArgumentException>(() => server.CreateLiveScript(""));
    }

    [Fact]
    public async Task LiveScriptsCanBeClearedAndRemoved()
    {
        var (server, _) = await Start();
        await using var __ = server;
        await using var client = await ConnectAppender(server);
        var live = server.CreateLiveScript("live.funscript");
        await client.ReceiveEvent("funscript_change");
        live.Push(1000, 10);
        live.Flush();
        await client.ReceiveEvent("funscript_append");

        live.Clear();
        Assert.Empty(Actions(Funscript(await client.ReceiveEvent("funscript_change"))));
        live.Push(0, 20); // Time may start over after a clear.
        live.Flush();
        Assert.Equal([(0L, 20.0)], Actions(await client.ReceiveEvent("funscript_append")));

        live.Dispose();
        Assert.Equal("live.funscript", (await client.ReceiveEvent("funscript_remove")).GetProperty("name").GetString());
        Assert.True(live.IsEnded);
        Assert.Throws<ObjectDisposedException>(() => live.Push(100, 1));
        live.Remove();
        Assert.Null(await client.TryReceiveJson(200));

        // Setting a script of the same name ends the live one.
        var second = server.CreateLiveScript("live.funscript");
        await client.ReceiveEvent("funscript_change");
        server.SetScript("live.funscript", Json("""{"actions":[]}"""));
        await client.ReceiveEvent("funscript_change");
        Assert.True(second.IsEnded);
        Assert.Throws<ObjectDisposedException>(() => second.Push(1, 1));
        second.Remove(); // Leaves the replacement alone.
        Assert.Null(await client.TryReceiveJson(200));
    }
}
