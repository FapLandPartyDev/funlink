// SPDX-License-Identifier: LGPL-3.0-or-later

using System.Net.Http.Headers;
using System.Text;
using System.Text.Json;

namespace Funlink;

/// <summary>How a peer announces itself besides announcing to the hubs on this machine.</summary>
public sealed record AnnounceOptions
{
    /// <summary>
    /// Also announce on the local network, over DNS-SD (<c>_funlink._udp.local</c>) and the Funlink beacon, so hubs
    /// on other machines find the app. Off by default. The local network record writes every endpoint host as
    /// <c>0.0.0.0</c>, leaves out the icon, sends <c>ext</c> only in the beacon and keeps only services on network
    /// sockets, so the services must listen on an interface that other machines reach. Anyone on the network can
    /// then connect to them.
    /// </summary>
    public bool Lan { get; init; }
}

/// <summary>
/// Announces an app to every Funlink hub on this machine, now and every 5 seconds, and with
/// <see cref="AnnounceOptions.Lan"/> to hubs on the local network too.
/// It keeps announcing in the background until disposed, even when no reference to it remains.
/// Dispose it on exit to tell every hub that the app left.
/// </summary>
/// <example>
/// <code>
/// await using var peer = FunlinkPeer.Announce(new Announcement("my-player", "My Player",
///     [new Service(Protocol.OfsWs, "ws://127.0.0.1:8080/ofs")]));
/// </code>
/// </example>
public sealed class FunlinkPeer : IAsyncDisposable
{
    private static readonly TimeSpan Interval = TimeSpan.FromSeconds(5);
    // Hubs refuse announces of one ID less than 200 ms apart.
    private static readonly TimeSpan MinGap = TimeSpan.FromMilliseconds(250);
    private static readonly TimeSpan Timeout = TimeSpan.FromSeconds(1);
    private static readonly HttpClient Http = new(new SocketsHttpHandler { UseProxy = false, ConnectTimeout = Timeout });
    // Keeps running peers reachable, so their timers announce until disposed even without a reference.
    private static readonly HashSet<FunlinkPeer> Running = [];

    private readonly IReadOnlyList<int> _ports = Validation.Ports();
    private readonly Action<IReadOnlyList<HubStatus>>? _onHubs;
    private readonly Timer _timer;
    private readonly Timer _pending;
    private readonly LanAnnouncer? _lan;
    private readonly Dictionary<string, (HubStatus Status, long Seen)> _lanHubs = [];
    private readonly object _lock = new();
    private Announcement _announcement;
    private string _body;
    private IReadOnlyList<HubStatus> _httpHubs = [];
    private long _lastRound;
    private bool _scheduled;
    private bool _closed;

    private FunlinkPeer(Announcement announcement, Action<IReadOnlyList<HubStatus>>? onHubs, AnnounceOptions? options)
    {
        Session = Validation.NewSession();
        _announcement = announcement;
        _body = ToBody(announcement, Session);
        if (options?.Lan == true) _lan = new LanAnnouncer(ToLan(announcement, Session), Session, OnLanStatus);
        _onHubs = onHubs;
        _pending = new Timer(_ => { lock (_lock) _scheduled = false; _ = RoundAsync(); });
        lock (Running) Running.Add(this);
        _timer = new Timer(_ => _ = RoundAsync(), null, TimeSpan.Zero, Interval);
    }

    /// <summary>Starts announcing. Validates the announcement at once.</summary>
    /// <param name="announcement">What to tell hubs.</param>
    /// <param name="onHubs">Called whenever the set of hubs that know this app, or their answers, change.</param>
    /// <param name="options">Where else to announce, such as on the local network.</param>
    /// <exception cref="FunlinkException">
    /// The announcement does not follow Funlink v1, or with <see cref="AnnounceOptions.Lan"/> its local network
    /// record has no network service or exceeds 1200 bytes.
    /// </exception>
    public static FunlinkPeer Announce(Announcement announcement, Action<IReadOnlyList<HubStatus>>? onHubs = null, AnnounceOptions? options = null) =>
        new(announcement, onHubs, options);

    /// <summary>This launch's session.</summary>
    public string Session { get; }

    /// <summary>
    /// The hubs that answered the latest round on this machine, then the hubs on the local network that sent a
    /// status in the last 15 seconds.
    /// </summary>
    public IReadOnlyList<HubStatus> Hubs { get; private set; } = [];

    /// <summary>Replaces the announcement, for example when a service starts or stops, and sends it soon.</summary>
    /// <exception cref="FunlinkException">The announcement does not follow Funlink v1, or its local network record does not fit.</exception>
    public void Update(Announcement announcement)
    {
        var body = ToBody(announcement, Session);
        var lan = _lan is null ? null : ToLan(announcement, Session);
        lock (_lock)
        {
            _body = body;
            _announcement = announcement;
            if (lan is not null) _lan!.Set(lan);
            if (_closed || _scheduled) return;
            _scheduled = true;
            var wait = MinGap - TimeSpan.FromMilliseconds(Environment.TickCount64 - _lastRound);
            _pending.Change(wait > TimeSpan.Zero ? wait : TimeSpan.Zero, System.Threading.Timeout.InfiniteTimeSpan);
        }
    }

    /// <summary>Stops announcing and tells every hub that this app left.</summary>
    public async ValueTask DisposeAsync()
    {
        string bye;
        lock (_lock)
        {
            if (_closed) return;
            _closed = true;
            bye = JsonSerializer.Serialize(new WireBye(_announcement.Id, Session), WireContext.Default.WireBye);
        }
        lock (Running) Running.Remove(this);
        await _timer.DisposeAsync().ConfigureAwait(false);
        await _pending.DisposeAsync().ConfigureAwait(false);
        _lan?.Dispose();
        await Task.WhenAll(_ports.Select(port => PostAsync(port, "bye", bye))).ConfigureAwait(false);
    }

    private async Task RoundAsync()
    {
        string body;
        lock (_lock)
        {
            if (_closed) return;
            _lastRound = Environment.TickCount64;
            body = _body;
        }
        _lan?.Round();
        var answers = await Task.WhenAll(_ports.Select(port => PostAsync(port, "announce", body))).ConfigureAwait(false);
        lock (_lock) _httpHubs = answers.OfType<HubStatus>().ToArray();
        Publish();
    }

    private void OnLanStatus(JsonElement datagram)
    {
        if (ReadStatus(datagram) is not { } status) return;
        lock (_lock) _lanHubs[status.Hub.Id] = (status, Environment.TickCount64);
        Publish();
    }

    private void Publish()
    {
        IReadOnlyList<HubStatus> next;
        lock (_lock)
        {
            if (_closed) return;
            var now = Environment.TickCount64;
            foreach (var (id, (_, seen)) in _lanHubs.ToArray()) if (now - seen > Lan.ExpiryMs) _lanHubs.Remove(id);
            var local = _httpHubs.Select(h => h.Hub.Id).ToHashSet();
            next = [.. _httpHubs, .. _lanHubs.Values.Select(v => v.Status).Where(h => !local.Contains(h.Hub.Id)).OrderBy(h => h.Hub.Id, StringComparer.Ordinal)];
            if (Same(next, Hubs)) return;
            Hubs = next;
        }
        try
        {
            _onHubs?.Invoke(next);
        }
        catch
        {
            // A failing callback must not stop the announcements.
        }
    }

    private static async Task<HubStatus?> PostAsync(int port, string path, string body)
    {
        try
        {
            using var timeout = new CancellationTokenSource(Timeout);
            using var request = new HttpRequestMessage(HttpMethod.Post, $"http://127.0.0.1:{port}/funlink/v1/{path}")
            {
                Content = new StringContent(body, Encoding.UTF8, new MediaTypeHeaderValue("application/json")),
            };
            request.Headers.ConnectionClose = true;
            using var response = await Http.SendAsync(request, timeout.Token).ConfigureAwait(false);
            if ((int)response.StatusCode != 200) return null;
            var bytes = await response.Content.ReadAsByteArrayAsync(timeout.Token).ConfigureAwait(false);
            using var document = JsonDocument.Parse(bytes);
            return ReadStatus(document.RootElement);
        }
        catch
        {
            return null;
        }
    }

    private static HubStatus? ReadStatus(JsonElement value)
    {
        if (value.ValueKind != JsonValueKind.Object || !value.TryGetProperty("hub", out var hub) || hub.ValueKind != JsonValueKind.Object) return null;
        if (String(hub, "id") is not { } id || String(hub, "name") is not { } name) return null;
        var supported = value.TryGetProperty("supported", out var list) && list.ValueKind == JsonValueKind.Array
            ? list.EnumerateArray().Where(p => p.ValueKind == JsonValueKind.String).Select(p => new Protocol(p.GetString()!)).ToArray()
            : [];
        return new HubStatus(new HubInfo(id, name, String(hub, "version")), supported, Validation.ParseState(String(value, "state")));
    }

    private static string? String(JsonElement value, string property) =>
        value.TryGetProperty(property, out var field) && field.ValueKind == JsonValueKind.String ? field.GetString() : null;

    private static bool Same(IReadOnlyList<HubStatus> a, IReadOnlyList<HubStatus> b) =>
        a.Count == b.Count && a.Zip(b).All(pair =>
            pair.First.Hub == pair.Second.Hub && pair.First.State == pair.Second.State && pair.First.Supported.SequenceEqual(pair.Second.Supported));

    private static string ToBody(Announcement announcement, string session) =>
        JsonSerializer.Serialize(new WireRecord(Validation.Check(announcement, session, requireSession: false), session), WireContext.Default.WireRecord);

    private static LanAnnouncer.Encoded ToLan(Announcement announcement, string session) =>
        LanAnnouncer.Encode(Validation.Check(announcement, session, requireSession: false), session);
}
