// SPDX-License-Identifier: LGPL-3.0-or-later

using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Text.Json;
using Xunit;
using static Funlink.Tests.FunlinkTests;

namespace Funlink.Tests;

public sealed class LanTests
{
    private const string Session = "f3a91c0e5b7d";

    // Random ports keep the tests away from avahi on 5353 and real peers on 37420; loopback keeps them on this machine.
    private static int UseLan()
    {
        var beacon = FreeUdpPort();
        Environment.SetEnvironmentVariable("FUNLINK_LAN_PORT", beacon.ToString());
        Lan.MdnsPortOverride = FreeUdpPort();
        Lan.InterfacesOverride = () => [IPAddress.Loopback];
        return beacon;
    }

    private static int FreeUdpPort()
    {
        using var socket = new Socket(AddressFamily.InterNetwork, SocketType.Dgram, ProtocolType.Udp);
        socket.Bind(new IPEndPoint(IPAddress.Loopback, 0));
        return ((IPEndPoint)socket.LocalEndPoint!).Port;
    }

    private static async Task<T> Receive<T>(Socket socket, Func<byte[], T?> match, int ms = 3000) where T : class
    {
        using var timeout = new CancellationTokenSource(ms);
        var buffer = new byte[9000];
        while (true)
        {
            var result = await socket.ReceiveFromAsync(buffer, SocketFlags.None, new IPEndPoint(IPAddress.Any, 0), timeout.Token);
            if (match(buffer[..result.ReceivedBytes]) is { } value) return value;
        }
    }

    private static byte[] Json(string text) => Encoding.UTF8.GetBytes(text);

    private static string AnnounceJson(string id, string services, string extra = "") =>
        $$"""{"funlink":1,"type":"announce","id":"{{id}}","session":"{{Session}}","name":"SR6","services":[{{services}}]{{extra}}}""";

    private sealed class Events
    {
        private readonly List<HubEvent> _list = [];
        public void Add(HubEvent e) { lock (_list) _list.Add(e); }
        public HubEvent[] All() { lock (_list) return [.. _list]; }
        public HubEvent[] For(string id) => All().Where(e => e.Peer.Id == id).ToArray();
    }

    [Fact]
    public void DnsMessagesRoundTripWithCompression()
    {
        var record = new Announcement("sr6-a41c", "SR6", [new Service(Protocol.TcodeUdp, "udp://0.0.0.0:8000") { Features = ["a", "b"] }]) { Version = "1.2" };
        var txt = Mdns.ToTxt(record, Session);
        Assert.Equal(["v=1", "id=sr6-a41c", $"s={Session}", "n=SR6", "ver=1.2", "p0=tcode-udp udp://0.0.0.0:8000", "f0=a,b"], txt.Select(Encoding.UTF8.GetString));
        var bytes = Mdns.Response(record, Session, txt, [IPAddress.Parse("192.168.1.20")], goodbye: false);
        // Every later use of the service name and the instance name is a pointer.
        Assert.Equal(1, CountOf(bytes, "_funlink"u8.ToArray()));
        Assert.Equal(1, CountOf(bytes, "SR6 f3a91c0e"u8.ToArray()));

        var message = DnsMessage.Decode(bytes)!;
        Assert.True(message.IsResponse);
        var ptr = Assert.Single(message.Answers);
        Assert.Equal(DnsType.Ptr, ptr.Type);
        Assert.Equal(15u, ptr.Ttl);
        Assert.Equal(["SR6 f3a91c0e", "_funlink", "_udp", "local"], ptr.Target);
        var srv = message.Additionals.Single(r => r.Type == DnsType.Srv);
        Assert.Equal(8000, srv.Port);
        Assert.Equal([$"funlink-{Session}", "local"], srv.Target);
        Assert.True(srv.CacheFlush);
        var a = message.Additionals.Single(r => r.Type == DnsType.A);
        Assert.Equal(IPAddress.Parse("192.168.1.20"), a.Address);
        Assert.Equal(120u, a.Ttl);
        var (parsed, session) = Mdns.FromTxt(message.Additionals.Single(r => r.Type == DnsType.Txt).Text!)!.Value;
        Assert.Equal(Session, session);
        Assert.Equal("sr6-a41c", parsed.Id);
        Assert.Equal("1.2", parsed.Version);
        Assert.Equal(["a", "b"], parsed.Services[0].Features!);
        Assert.Equal(bytes, message.Encode());

        var goodbye = DnsMessage.Decode(Mdns.Response(record, Session, txt, [IPAddress.Loopback], goodbye: true))!;
        Assert.All(goodbye.AllRecords, r => Assert.Equal(0u, r.Ttl));
        Assert.True(Assert.Single(Mdns.Instances(goodbye)).Goodbye);

        var query = DnsMessage.Decode(Mdns.Query())!;
        Assert.False(query.IsResponse);
        Assert.Empty(query.Answers);
        Assert.Equal(DnsType.Ptr, Assert.Single(query.Questions).Type);

        // A hand-written response whose PTR target ends in a pointer to the answer's name.
        byte[] handWritten =
        [
            0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0,
            8, .. "_funlink"u8, 4, .. "_udp"u8, 5, .. "local"u8, 0,
            0, 12, 0, 1, 0, 0, 0, 15, 0, 7,
            4, .. "inst"u8, 0xC0, 12,
        ];
        Assert.Equal(["inst", "_funlink", "_udp", "local"], Assert.Single(DnsMessage.Decode(handWritten)!.Answers).Target);
        // Forward pointers, which could loop, and truncated messages are rejected.
        var looping = handWritten.ToArray();
        looping[^1] = (byte)(handWritten.Length - 2);
        Assert.Null(DnsMessage.Decode(looping));
        Assert.Null(DnsMessage.Decode(handWritten[..^3]));
    }

    private static int CountOf(byte[] haystack, byte[] needle)
    {
        var count = 0;
        for (var i = 0; i <= haystack.Length - needle.Length; i++) if (haystack.AsSpan(i, needle.Length).SequenceEqual(needle)) count++;
        return count;
    }

    [Fact]
    public void OnlyLocalSourcesAreAllowed()
    {
        foreach (var allowed in new[] { "127.0.0.1", "127.8.9.10", "10.1.2.3", "172.16.0.1", "172.31.255.255", "192.168.0.1", "169.254.1.1", "::1", "fe80::1", "fd12::1", "fc00::1", "::ffff:192.168.1.1" })
        {
            Assert.True(Lan.IsAllowedSource(IPAddress.Parse(allowed)), allowed);
        }
        foreach (var refused in new[] { "8.8.8.8", "172.15.0.1", "172.32.0.1", "192.169.0.1", "100.64.0.1", "224.0.0.251", "2001:db8::1", "fec0::1", "::ffff:8.8.8.8" })
        {
            Assert.False(Lan.IsAllowedSource(IPAddress.Parse(refused)), refused);
        }
    }

    [Fact]
    public void EndpointHostsAreReplacedAndNonNetworkServicesDropped()
    {
        Assert.Equal("ws://192.168.1.5:8080/ofs", Lan.WithHost("ws://0.0.0.0:8080/ofs", "192.168.1.5"));
        Assert.Equal("http://u:p@10.0.0.2/x?y#z", Lan.WithHost("http://u:p@evil.example/x?y#z", "10.0.0.2"));
        Assert.Equal("tcp://[fe80::1%253]:9", Lan.WithHost("tcp://[::1]:9", Lan.HostText(IPAddress.Parse("fe80::1%3"))));
        Assert.Equal("[fd00::5]", Lan.HostText(IPAddress.Parse("fd00::5")));
        Assert.Null(Lan.WithHost("unix:///tmp/mpv", "10.0.0.2"));
        Assert.Null(Lan.WithHost("serial:///dev/ttyUSB0", "10.0.0.2"));
        Assert.Null(Lan.WithHost("ws://0.0.0.0:80x/", "10.0.0.2"));

        var lan = Lan.ForLan(new Announcement("x", "X", [new Service(Protocol.MpvIpc, "unix:///tmp/mpv"), new Service(Protocol.OfsWs, "ws://127.0.0.1:8080/ofs")]) { Icon = "data:image/png;base64,AA" });
        Assert.Null(lan.Icon);
        Assert.Equal("ws://0.0.0.0:8080/ofs", Assert.Single(lan.Services).Endpoint);
    }

    [Fact]
    public async Task LanRecordsMustFit()
    {
        UseFreePort();
        UseLan();
        var big = JsonDocument.Parse($"{{\"pad\":\"{new string('x', 1200)}\"}}").RootElement;
        var announcement = new Announcement("big", "Big", [new Service(Protocol.OfsWs, "ws://127.0.0.1:8080/ofs")]) { Ext = new Dictionary<string, JsonElement> { ["org.example"] = big } };
        var error = Assert.Throws<FunlinkException>(() => FunlinkPeer.Announce(announcement, options: new AnnounceOptions { Lan = true }));
        Assert.Equal(FunlinkErrorCode.InvalidAnnounce, error.Code);
        // 64 characters of 4 bytes do not fit in one 255 byte TXT string.
        Assert.Throws<FunlinkException>(() => FunlinkPeer.Announce(announcement with { Ext = null, Name = string.Concat(Enumerable.Repeat("\U0001F600", 64)) },
            options: new AnnounceOptions { Lan = true }));
        Assert.Throws<FunlinkException>(() => FunlinkPeer.Announce(new Announcement("mpv", "mpv", [new Service(Protocol.MpvIpc, "unix:///tmp/mpv")]), options: new AnnounceOptions { Lan = true }));
        // Without the local network, the same record is fine.
        await FunlinkPeer.Announce(announcement).DisposeAsync();
    }

    [Fact]
    public async Task AHubFindsABeaconPeerAndAnswersWithStatus()
    {
        UseFreePort();
        var port = UseLan();
        var events = new Events();
        await using var hub = await FunlinkHub.StartAsync(new HubOptions("Hub", [Protocol.TcodeUdp]) { Lan = true }, events.Add);
        using var raw = Lan.Sender();
        var target = new IPEndPoint(IPAddress.Loopback, port);
        var udp = """{"protocol":"tcode-udp","endpoint":"udp://0.0.0.0:8000"}""";

        raw.SendTo(Json("not json"), target);
        raw.SendTo(Json(AnnounceJson("lan-bad-1", udp).Replace("\"funlink\":1", "\"funlink\":2")), target);
        raw.SendTo(Json(AnnounceJson("lan-bad-2", udp, $",\"ext\":{{\"org.example\":\"{new string('x', 1200)}\"}}")), target);
        raw.SendTo(Json(AnnounceJson("lan-bad-3", """{"protocol":"mpv-ipc","endpoint":"unix:///tmp/mpv"}""")), target);
        raw.SendTo(Json(AnnounceJson("lan-bad-4", udp).Replace("\"announce\"", "\"shout\"")), target);
        raw.SendTo(Json(AnnounceJson("lan-sr6", """{"protocol":"tcode-udp","endpoint":"udp://10.9.9.9:8000"},{"protocol":"mpv-ipc","endpoint":"unix:///tmp/mpv"}""",
            ",\"icon\":\"data:image/png;base64,AA\",\"ext\":{\"org.example\":1}")), target);

        var found = await WaitFor(() => events.For("lan-sr6").OfType<PeerFound>().FirstOrDefault());
        Assert.Equal(IPAddress.Loopback, found.Peer.Address);
        Assert.Null(found.Peer.Icon);
        Assert.Equal("1", found.Peer.Ext!["org.example"].GetRawText());
        // The record named another machine; the hub uses the sender's address and drops the unix service.
        Assert.Equal("udp://127.0.0.1:8000", Assert.Single(found.Peer.Services).Endpoint);
        Assert.Equal(PeerState.Available, found.Peer.State);

        var status = await Receive(raw, data => Beacon.Parse(data) is var (type, doc) && type == Beacon.Status ? doc : null);
        using (status)
        {
            Assert.Equal("lan-sr6", status.RootElement.GetProperty("id").GetString());
            Assert.Equal(Session, status.RootElement.GetProperty("session").GetString());
            Assert.Equal(hub.Info.Id, status.RootElement.GetProperty("hub").GetProperty("id").GetString());
            Assert.Equal("available", status.RootElement.GetProperty("state").GetString());
        }

        // A bye of another session is ignored, the peer's own removes it.
        await Task.Delay(250);
        raw.SendTo(Json($$"""{"funlink":1,"type":"bye","id":"lan-sr6","session":"othersession"}"""), target);
        raw.SendTo(Json($$"""{"funlink":1,"type":"bye","id":"lan-sr6","session":"{{Session}}"}"""), target);
        var lost = await WaitFor(() => events.For("lan-sr6").OfType<PeerLost>().FirstOrDefault());
        Assert.Equal(LostReason.Bye, lost.Reason);
        Assert.DoesNotContain(events.All(), e => e.Peer.Id.StartsWith("lan-bad", StringComparison.Ordinal));
        Assert.DoesNotContain(hub.Peers, p => p.Id.StartsWith("lan-", StringComparison.Ordinal));
    }

    [Fact]
    public async Task AHubQueriesAndFindsADnsSdPeer()
    {
        UseFreePort();
        UseLan();
        var mdnsPort = Lan.MdnsPort();
        using var mdns = Lan.Bind(mdnsPort, Lan.MdnsGroup, [IPAddress.Loopback])!;
        var events = new Events();
        await using var hub = await FunlinkHub.StartAsync(new HubOptions("Hub", [Protocol.TcodeUdp]) { Lan = true }, events.Add);

        var query = await Receive(mdns, data => DnsMessage.Decode(data) is { IsResponse: false } m ? m : null);
        Assert.Equal(Mdns.ServiceName, Assert.Single(query.Questions).Name);
        Assert.Empty(query.Answers);

        var record = new Announcement("lan-mdns", "Device", [new Service(Protocol.TcodeUdp, "udp://0.0.0.0:8000"), new Service(Protocol.TcodeSerial, "serial:///dev/ttyUSB0")]);
        var txt = Mdns.ToTxt(record, Session);
        Lan.SendMulticast(mdns, Mdns.Response(record, Session, txt, [IPAddress.Parse("192.168.1.20")], goodbye: false), Lan.MdnsGroup, mdnsPort, [IPAddress.Loopback]);
        var found = await WaitFor(() => events.For("lan-mdns").OfType<PeerFound>().FirstOrDefault());
        Assert.Equal(IPAddress.Loopback, found.Peer.Address);
        Assert.Equal("udp://127.0.0.1:8000", Assert.Single(found.Peer.Services).Endpoint);
        Assert.Equal(PeerState.Connected, hub.SetState(found.Peer, PeerState.Connected)!.State);

        Lan.SendMulticast(mdns, Mdns.Response(record, Session, txt, [IPAddress.Parse("192.168.1.20")], goodbye: true), Lan.MdnsGroup, mdnsPort, [IPAddress.Loopback]);
        var lost = await WaitFor(() => events.For("lan-mdns").OfType<PeerLost>().FirstOrDefault());
        Assert.Equal(LostReason.Bye, lost.Reason);
        Assert.Single(events.For("lan-mdns").OfType<PeerFound>());
    }

    [Fact]
    public async Task ALanPeerHeardOverBothTransportsIsOneEntry()
    {
        UseFreePort();
        UseLan();
        var events = new Events();
        await using var hub = await FunlinkHub.StartAsync(new HubOptions("Hub", [Protocol.OfsWs]) { Lan = true }, events.Add);
        // The peer announces over HTTP to a port without a hub, so the hub only hears the local network.
        UseFreePort();
        var hubs = new List<IReadOnlyList<HubStatus>>();
        var ext = new Dictionary<string, JsonElement> { ["org.example"] = JsonDocument.Parse("{\"level\":3}").RootElement };
        var peer = FunlinkPeer.Announce(new Announcement("lan-player", "Player", [new Service(Protocol.OfsWs, "ws://127.0.0.1:8080/ofs")]) { Ext = ext },
            list => { lock (hubs) hubs.Add(list); }, new AnnounceOptions { Lan = true });

        var found = await WaitFor(() => events.For("lan-player").OfType<PeerFound>().FirstOrDefault());
        Assert.Equal(IPAddress.Loopback, found.Peer.Address);
        Assert.Equal(peer.Session, found.Peer.Session);
        Assert.Equal("ws://127.0.0.1:8080/ofs", Assert.Single(found.Peer.Services).Endpoint);
        var status = await WaitFor(() => peer.Hubs.FirstOrDefault(h => h.Hub.Id == hub.Info.Id));
        Assert.Equal([Protocol.OfsWs], status.Supported);
        lock (hubs) Assert.Contains(hubs, list => list.Any(h => h.Hub.Id == hub.Info.Id));

        // The DNS-SD announce 1 second after the start, and the answers to the hub's queries, keep the same entry.
        await Task.Delay(1500);
        Assert.Single(events.For("lan-player").OfType<PeerFound>());
        var entry = Assert.Single(hub.Peers, p => p.Id == "lan-player");
        await WaitFor(() => hub.Peers.FirstOrDefault(p => p.Id == "lan-player" && p.Ext is not null), 6000);

        hub.SetState(entry, PeerState.Connected);
        await WaitFor(() => peer.Hubs.FirstOrDefault(h => h.Hub.Id == hub.Info.Id && h.State == PeerState.Connected), 7000);

        await peer.DisposeAsync();
        var lost = await WaitFor(() => events.For("lan-player").OfType<PeerLost>().FirstOrDefault());
        Assert.Equal(LostReason.Bye, lost.Reason);
        Assert.DoesNotContain(hub.Peers, p => p.Id == "lan-player");
    }

    [Fact]
    public async Task ALanRecordOfALoopbackPeerIsIgnored()
    {
        UseFreePort();
        UseLan();
        var events = new Events();
        await using var hub = await FunlinkHub.StartAsync(new HubOptions("Hub", [Protocol.OfsWs]) { Lan = true }, events.Add);
        await using var peer = FunlinkPeer.Announce(new Announcement("lan-both", "Both", [new Service(Protocol.OfsWs, "ws://127.0.0.1:8080/ofs")]),
            options: new AnnounceOptions { Lan = true });
        await WaitFor(() => hub.Peers.FirstOrDefault(p => p.Id == "lan-both" && p.Address is null));
        await Task.Delay(1500);
        var only = Assert.Single(hub.Peers, p => p.Id == "lan-both");
        Assert.Null(only.Address);
    }

    [Fact]
    public async Task APeerAnswersQueriesOnBothTransports()
    {
        UseFreePort();
        var port = UseLan();
        var mdnsPort = Lan.MdnsPort();
        using var mdns = Lan.Bind(mdnsPort, Lan.MdnsGroup, [IPAddress.Loopback])!;
        await using var peer = FunlinkPeer.Announce(new Announcement("lan-answer", "Answer", [new Service(Protocol.OfsWs, "ws://127.0.0.1:8080/ofs")]) { Icon = "data:image/png;base64,AA" },
            options: new AnnounceOptions { Lan = true });
        await Task.Delay(1200);

        using var raw = Lan.Sender();
        raw.SendTo(Beacon.QueryDatagram(), new IPEndPoint(IPAddress.Loopback, port));
        var announce = await Receive(raw, data => Beacon.Parse(data) is var (type, doc) && type == Beacon.Announce ? doc : null);
        using (announce)
        {
            var root = announce.RootElement;
            Assert.Equal(peer.Session, root.GetProperty("session").GetString());
            Assert.False(root.TryGetProperty("icon", out _));
            Assert.Equal("ws://0.0.0.0:8080/ofs", root.GetProperty("services")[0].GetProperty("endpoint").GetString());
        }

        Lan.SendMulticast(mdns, Mdns.Query(), Lan.MdnsGroup, mdnsPort, [IPAddress.Loopback]);
        var answer = await Receive(mdns, data => DnsMessage.Decode(data) is { IsResponse: true } m && Mdns.Instances(m).Any() ? m : null);
        var (record, session) = Mdns.FromTxt(Mdns.Instances(answer).Single().Txt)!.Value;
        Assert.Equal("lan-answer", record.Id);
        Assert.Equal(peer.Session, session);
    }

    // A socket on 127.0.0.2, which Linux routes to loopback like 127.0.0.1: a second interface of a peer.
    private static Socket SecondAddress()
    {
        var socket = new Socket(AddressFamily.InterNetwork, SocketType.Dgram, ProtocolType.Udp);
        socket.Bind(new IPEndPoint(IPAddress.Parse("127.0.0.2"), 0));
        return socket;
    }

    [Fact]
    public async Task TheSameLaunchFromAnotherAddressIsOneEntry()
    {
        if (!OperatingSystem.IsLinux()) return;
        UseFreePort();
        var port = UseLan();
        var events = new Events();
        await using var hub = await FunlinkHub.StartAsync(new HubOptions("Hub", [Protocol.TcodeUdp]) { Lan = true }, events.Add);
        using var first = Lan.Sender();
        using var second = SecondAddress();
        var target = new IPEndPoint(IPAddress.Loopback, port);
        var udp = """{"protocol":"tcode-udp","endpoint":"udp://0.0.0.0:8000"}""";

        first.SendTo(Json(AnnounceJson("lan-alias", udp)), target);
        await WaitFor(() => events.For("lan-alias").OfType<PeerFound>().FirstOrDefault());
        second.SendTo(Json(AnnounceJson("lan-alias", udp).Replace("\"SR6\"", "\"Changed\"")), target);
        await Task.Delay(300);
        Assert.Single(events.For("lan-alias"));
        var entry = Assert.Single(hub.Peers, p => p.Id == "lan-alias");
        Assert.Equal(IPAddress.Loopback, entry.Address);
        Assert.Equal("SR6", entry.Name);
        // A beacon from the second address still gets a status, at most once a second per entry.
        await Task.Delay(1000);
        second.SendTo(Json(AnnounceJson("lan-alias", udp)), target);
        using (var status = await Receive(second, data => Beacon.Parse(data) is var (type, doc) && type == Beacon.Status ? doc : null))
            Assert.Equal(Session, status.RootElement.GetProperty("session").GetString());
        Assert.Single(events.For("lan-alias"));

        // Another launch with the same id from the second address is a separate entry.
        second.SendTo(Json(AnnounceJson("lan-alias", udp).Replace(Session, "zyxwvutsrqpo")), target);
        await WaitFor(() => events.For("lan-alias").Length == 2 ? "" : null);
        Assert.Equal(2, hub.Peers.Count(p => p.Id == "lan-alias"));

        // A bye from the second address removes the first entry.
        second.SendTo(Json($$"""{"funlink":1,"type":"bye","id":"lan-alias","session":"{{Session}}"}"""), target);
        var lost = await WaitFor(() => events.For("lan-alias").OfType<PeerLost>().FirstOrDefault());
        Assert.Equal(Session, lost.Peer.Session);
        Assert.Equal("zyxwvutsrqpo", Assert.Single(hub.Peers, p => p.Id == "lan-alias").Session);
    }

    [Fact]
    public async Task APeerSaysByeToEachHubItAnsweredDirectly()
    {
        if (!OperatingSystem.IsLinux()) return;
        UseFreePort();
        var port = UseLan();
        var peer = FunlinkPeer.Announce(new Announcement("lan-direct", "Direct", [new Service(Protocol.OfsWs, "ws://127.0.0.1:8080/ofs")]),
            options: new AnnounceOptions { Lan = true });
        // A hub socket in no multicast group hears only what is sent to it directly.
        using var asker = SecondAddress();
        await Task.Delay(300);
        asker.SendTo(Beacon.QueryDatagram(), new IPEndPoint(IPAddress.Loopback, port));
        (await Receive(asker, data => Beacon.Parse(data) is var (type, doc) && type == Beacon.Announce ? doc : null)).Dispose();
        var session = peer.Session;
        await peer.DisposeAsync();
        using var bye = await Receive(asker, data => Beacon.Parse(data) is var (type, doc) && type == Beacon.Bye ? doc : null);
        Assert.Equal("lan-direct", bye.RootElement.GetProperty("id").GetString());
        Assert.Equal(session, bye.RootElement.GetProperty("session").GetString());
    }
}
