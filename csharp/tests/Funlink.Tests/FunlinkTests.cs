// SPDX-License-Identifier: LGPL-3.0-or-later

using System.Net;
using System.Net.Sockets;
using System.Runtime.CompilerServices;
using System.Text;
using System.Text.Json;
using Xunit;

[assembly: CollectionBehavior(DisableTestParallelization = true)]

namespace Funlink.Tests;

public sealed class FunlinkTests
{
    private static readonly HttpClient Http = new(new SocketsHttpHandler { UseProxy = false });

    private const string Record =
        """{"id":"test-app","session":"abcdefgh","name":"Test","services":[{"protocol":"ofs-ws","endpoint":"ws://127.0.0.1:8080/ofs"}]""";

    private static string RecordWith(string extra) => Record + extra + "}";

    internal static void UseFreePort()
    {
        var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var port = ((IPEndPoint)listener.LocalEndpoint).Port;
        listener.Stop();
        Environment.SetEnvironmentVariable("FUNLINK_PORT", port.ToString());
    }

    internal static async Task<T> WaitFor<T>(Func<T?> check, int ms = 3000) where T : class
    {
        var started = Environment.TickCount64;
        while (true)
        {
            if (check() is { } value) return value;
            if (Environment.TickCount64 - started > ms) throw new TimeoutException();
            await Task.Delay(10);
        }
    }

    private static Task<HttpResponseMessage> Post(int port, string path, string body, string? origin = null)
    {
        var request = new HttpRequestMessage(HttpMethod.Post, $"http://127.0.0.1:{port}/funlink/v1/{path}")
        {
            Content = new StringContent(body, Encoding.UTF8, "application/json"),
        };
        if (origin is not null) request.Headers.Add("Origin", origin);
        return Http.SendAsync(request);
    }

    private static async Task<string> Field(HttpResponseMessage response, string name)
    {
        using var document = JsonDocument.Parse(await response.Content.ReadAsStringAsync());
        return document.RootElement.GetProperty(name).GetString()!;
    }

    [Fact]
    public async Task APeerAnnouncesToAHubWhichReportsItFoundConnectedAndGone()
    {
        UseFreePort();
        var events = new List<HubEvent>();
        HubEvent[] Events() { lock (events) return [.. events]; }
        await using var hub = await FunlinkHub.StartAsync(new HubOptions("Hub", [Protocol.OfsWs]), e => { lock (events) events.Add(e); });
        var peer = FunlinkPeer.Announce(new Announcement("player", "Player", [new Service(Protocol.OfsWs, "ws://127.0.0.1:8080/ofs")]) { Version = "1.0.0" });

        var found = await WaitFor(() => Events().OfType<PeerFound>().FirstOrDefault());
        Assert.Equal("Player", found.Peer.Name);
        Assert.Equal(peer.Session, found.Peer.Session);
        Assert.Equal([Protocol.OfsWs], found.Peer.Usable.Select(s => s.Protocol));

        hub.SetState(found.Peer, PeerState.Connected);
        peer.Update(new Announcement("player", "Player", [new Service(Protocol.OfsWs, "ws://127.0.0.1:8081/ofs")]));
        var status = await WaitFor(() => peer.Hubs.FirstOrDefault(h => h.State == PeerState.Connected));
        Assert.Equal("Hub", status.Hub.Name);
        Assert.Equal([Protocol.OfsWs], status.Supported);

        await peer.DisposeAsync();
        var lost = await WaitFor(() => Events().OfType<PeerLost>().FirstOrDefault());
        Assert.Equal(LostReason.Bye, lost.Reason);
        Assert.Empty(hub.Peers);
    }

    [Fact]
    public async Task ANewSessionCountsAsARestart()
    {
        UseFreePort();
        var events = new List<HubEvent>();
        await using var hub = await FunlinkHub.StartAsync(new HubOptions("Hub", [Protocol.TcodeWs]), e => { lock (events) events.Add(e); });
        Assert.Equal(HttpStatusCode.OK, (await Post(hub.Port, "announce", RecordWith(""))).StatusCode);
        await Task.Delay(250);
        var reply = await Post(hub.Port, "announce", RecordWith("").Replace("abcdefgh", "zyxwvuts"));
        Assert.Equal("unsupported", await Field(reply, "state"));
        lock (events) Assert.Equal(["PeerFound", "PeerLost", "PeerFound"], events.Select(e => e.GetType().Name));
        lock (events) Assert.Equal(LostReason.Restarted, events.OfType<PeerLost>().Single().Reason);
    }

    [Fact]
    public async Task TheHubEnforcesTheTransportRules()
    {
        UseFreePort();
        await using var hub = await FunlinkHub.StartAsync(new HubOptions("Hub", [Protocol.OfsWs]), _ => throw new InvalidOperationException("ignored"));
        var bad = await Post(hub.Port, "announce", RecordWith("").Replace("127.0.0.1:8080", "10.0.0.1"));
        Assert.Equal(HttpStatusCode.BadRequest, bad.StatusCode);
        Assert.Equal("invalid_announce", await Field(bad, "code"));
        Assert.Equal(HttpStatusCode.Forbidden, (await Post(hub.Port, "announce", RecordWith(""), "https://example.org")).StatusCode);
        Assert.Equal(HttpStatusCode.NotFound, (await Post(hub.Port, "nope", RecordWith(""))).StatusCode);
        Assert.Equal(HttpStatusCode.RequestEntityTooLarge, (await Post(hub.Port, "announce", RecordWith($",\"pad\":\"{new string('x', 100_000)}\""))).StatusCode);
        Assert.Equal(HttpStatusCode.OK, (await Post(hub.Port, "announce", RecordWith(""))).StatusCode);
        Assert.Equal(HttpStatusCode.TooManyRequests, (await Post(hub.Port, "announce", RecordWith(""))).StatusCode);
    }

    [Fact]
    public async Task BrowsersGetCorsHeadersWhenAllowed()
    {
        UseFreePort();
        await using var hub = await FunlinkHub.StartAsync(new HubOptions("Hub", [Protocol.OfsWs]) { AllowBrowsers = true }, _ => { });
        var preflight = new HttpRequestMessage(HttpMethod.Options, $"http://127.0.0.1:{hub.Port}/funlink/v1/announce");
        preflight.Headers.Add("Origin", "https://example.org");
        var answer = await Http.SendAsync(preflight);
        Assert.Equal(HttpStatusCode.NoContent, answer.StatusCode);
        Assert.Equal("https://example.org", answer.Headers.GetValues("Access-Control-Allow-Origin").Single());
        Assert.Equal(HttpStatusCode.OK, (await Post(hub.Port, "announce", RecordWith(""), "https://example.org")).StatusCode);
        Assert.Equal("https://example.org", Assert.Single(hub.Peers).Origin);
    }

    [Fact]
    public void InvalidAnnouncementsFailBeforeAnythingIsSent()
    {
        Assert.Throws<FunlinkException>(() =>
            FunlinkPeer.Announce(new Announcement("bad id", "X", [new Service(Protocol.OfsWs, "ws://127.0.0.1/")])));
        var error = Assert.Throws<FunlinkException>(() =>
            FunlinkPeer.Announce(new Announcement("ok", "X", [new Service(Protocol.Edi, "ws://127.0.0.1/")])));
        Assert.Contains("must use http", error.Message);
        Assert.Equal(FunlinkErrorCode.InvalidAnnounce, error.Code);
    }

    [Fact]
    public async Task APeerKeepsAnnouncingWithoutAReference()
    {
        UseFreePort();
        var events = new List<HubEvent>();
        await using var hub = await FunlinkHub.StartAsync(new HubOptions("Hub", [Protocol.OfsWs]), e => { lock (events) events.Add(e); });
        var connected = new TaskCompletionSource();
        var weak = StartUnreferencedPeer(hubs => { if (hubs.Any(h => h.State == PeerState.Connected)) connected.TrySetResult(); });
        GC.Collect();
        GC.WaitForPendingFinalizers();
        GC.Collect();

        var found = await WaitFor(() => { lock (events) return events.OfType<PeerFound>().FirstOrDefault(); });
        hub.SetState(found.Peer, PeerState.Connected);
        // Only the next round, 5 seconds after the first, carries the new state back.
        await connected.Task.WaitAsync(TimeSpan.FromSeconds(8));
        Assert.True(weak.TryGetTarget(out var peer));
        await peer.DisposeAsync();
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static WeakReference<FunlinkPeer> StartUnreferencedPeer(Action<IReadOnlyList<HubStatus>> onHubs) =>
        new(FunlinkPeer.Announce(new Announcement("player", "Player", [new Service(Protocol.OfsWs, "ws://127.0.0.1:8080/ofs")]), onHubs));

    [Fact]
    public async Task CustomProtocolsMustBeMadeExplicitly()
    {
        Assert.Throws<FunlinkException>(() => Protocol.Custom("Acme", "sync"));
        Assert.Throws<FunlinkException>(() => Protocol.Custom("acme", "-sync"));
        Assert.Throws<FunlinkException>(() => Protocol.Custom("acme", new string('a', 64)));
        var sync = Protocol.Custom("acme", "sync-ws");
        Assert.Equal("x-acme-sync-ws", sync.Value);
        Assert.False(sync.IsRegistered);

        // A protocol only another app knows, or an empty one, cannot be announced.
        var future = JsonSerializer.Deserialize<Protocol>("\"future-thing\"");
        var error = Assert.Throws<FunlinkException>(() =>
            FunlinkPeer.Announce(new Announcement("ok", "X", [new Service(future, "ws://127.0.0.1/")])));
        Assert.Contains("name your own with Protocol.Custom", error.Message);
        Assert.Throws<FunlinkException>(() =>
            FunlinkPeer.Announce(new Announcement("ok", "X", [new Service(default, "ws://127.0.0.1/")])));

        UseFreePort();
        var events = new List<HubEvent>();
        await using var hub = await FunlinkHub.StartAsync(new HubOptions("Hub", [sync]), e => { lock (events) events.Add(e); });
        await using var peer = FunlinkPeer.Announce(new Announcement("ok", "X", [new Service(sync, "ws://127.0.0.1/")]));
        await WaitFor(() => { lock (events) return events.FirstOrDefault(e => e.Peer.Usable.Any(s => s.Protocol == sync)); });
        // Hubs still accept protocols they do not know, as the specification requires.
        var reply = await Post(hub.Port, "announce", Record.Replace("ofs-ws", "future-thing") + "}");
        Assert.Equal("unsupported", await Field(reply, "state"));
    }
}
