// SPDX-License-Identifier: LGPL-3.0-or-later

using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Text.Json;

namespace Funlink;

/// <summary>How a hub presents itself and what it can connect to.</summary>
/// <param name="Name">Display name of the hub.</param>
/// <param name="Supports">Protocols this hub can connect to. Peers offering none of them are <see cref="PeerState.Unsupported"/>.</param>
public sealed record HubOptions(string Name, IReadOnlyList<Protocol> Supports)
{
    /// <summary>Display version of the hub.</summary>
    public string? Version { get; init; }

    /// <summary>Stable hub ID. Defaults to a random ID per start.</summary>
    public string? Id { get; init; }

    /// <summary>Accept announces from web pages. Off by default.</summary>
    public bool AllowBrowsers { get; init; }

    /// <summary>
    /// Also find peers on the local network, over DNS-SD and the Funlink beacon. Off by default; turn it on only when
    /// the user asks for it. Such peers carry their <see cref="Peer.Address"/>. Show it in the prompt and store
    /// "always connect" decisions per address and ID, and never act on <c>ext</c> data that names files, programs or
    /// processes, since it describes another machine.
    /// </summary>
    public bool Lan { get; init; }

    /// <summary>Addresses the user entered that get beacon queries by unicast, which reaches peers on other subnets. Needs <see cref="Lan"/>.</summary>
    public IReadOnlyList<IPAddress>? QueryHosts { get; init; }
}

/// <summary>An app that announced itself to a hub. Snapshots are immutable.</summary>
public sealed record Peer : Announcement
{
    internal Peer(Announcement record, string session, string? origin, IPAddress? address, PeerState state, IReadOnlyList<Service> usable) : base(record)
    {
        Session = session;
        Origin = origin;
        Address = address;
        State = state;
        Usable = usable;
    }

    /// <summary>The peer's current launch.</summary>
    public string Session { get; }

    /// <summary>The browser origin that sent the announce, when browsers are allowed.</summary>
    public string? Origin { get; }

    /// <summary>
    /// For a peer on the local network, the address its records came from, which every endpoint host names.
    /// <see langword="null"/> for a peer that announced over HTTP on this machine.
    /// </summary>
    public IPAddress? Address { get; }

    /// <summary>What this hub thinks of the peer.</summary>
    public PeerState State { get; }

    /// <summary>The announced services this hub supports, in announced order.</summary>
    public IReadOnlyList<Service> Usable { get; }
}

/// <summary>Why a peer left.</summary>
public enum LostReason
{
    /// <summary>The peer said bye.</summary>
    Bye,
    /// <summary>The peer stopped announcing for 15 seconds.</summary>
    Expired,
    /// <summary>The peer announced a new session. A <see cref="PeerFound"/> follows.</summary>
    Restarted,
}

/// <summary>Something happened to a peer. One of <see cref="PeerFound"/>, <see cref="PeerUpdated"/> or <see cref="PeerLost"/>.</summary>
/// <param name="Peer">The peer's snapshot.</param>
public abstract record HubEvent(Peer Peer);

/// <summary>A peer appeared.</summary>
public sealed record PeerFound(Peer Peer) : HubEvent(Peer);

/// <summary>A peer changed its announcement or state.</summary>
public sealed record PeerUpdated(Peer Peer) : HubEvent(Peer);

/// <summary>A peer left.</summary>
public sealed record PeerLost(Peer Peer, LostReason Reason) : HubEvent(Peer);

/// <summary>
/// A running hub on the first free Funlink port. It serves in the background until disposed,
/// even when no reference to it remains. Dispose it on exit.
/// </summary>
/// <example>
/// <code>
/// await using var hub = await FunlinkHub.StartAsync(new HubOptions("My Player", [Protocol.ButtplugWs]),
///     e => Console.WriteLine($"{e.GetType().Name} {e.Peer.Name}"));
/// </code>
/// </example>
public sealed class FunlinkHub : IAsyncDisposable
{
    private const long ExpiryMs = 15_000;
    private const long MinGapMs = 200;
    private const int MaxPeers = 64;
    private const int MaxPerAddress = 8;
    private const long StatusGapMs = 1000;
    private const int MaxHead = 16 * 1024;
    private static readonly TimeSpan RequestTimeout = TimeSpan.FromSeconds(5);
    private static readonly Lazy<string?> OwnUid = new(ReadOwnUid);

    private readonly HubOptions _options;
    private readonly Action<HubEvent> _onEvent;
    private readonly Protocol[] _supported;
    private readonly Dictionary<string, Entry> _entries = [];
    private readonly TcpListener _listener;
    private readonly CancellationTokenSource _stop = new();
    private readonly Timer _sweep;
    // Keeps running hubs reachable, so they serve until disposed even without a reference.
    private static readonly HashSet<FunlinkHub> Running = [];
    private readonly Task _accepting;
    private readonly LanListener? _lan;

    private FunlinkHub(HubOptions options, Action<HubEvent> onEvent, TcpListener listener)
    {
        _options = options;
        _onEvent = onEvent;
        _supported = options.Supports.Distinct().ToArray();
        _listener = listener;
        Port = ((IPEndPoint)listener.LocalEndpoint).Port;
        Info = new HubInfo(options.Id ?? Guid.NewGuid().ToString(), options.Name, options.Version);
        lock (Running) Running.Add(this);
        _sweep = new Timer(_ => Sweep(), null, TimeSpan.FromSeconds(1), TimeSpan.FromSeconds(1));
        _accepting = AcceptAsync();
        if (options.Lan) _lan = new LanListener(options.QueryHosts ?? [], OnLanRecord, OnLanBye);
    }

    /// <summary>The ports a hub may bind, in order. <c>FUNLINK_PORT</c> replaces them with one port.</summary>
    public static IReadOnlyList<int> DefaultPorts => Validation.DefaultPorts;

    /// <summary>Starts a hub on the first free Funlink port.</summary>
    /// <param name="options">How the hub presents itself.</param>
    /// <param name="onEvent">Called for every peer that appears, changes or leaves. Exceptions are ignored.</param>
    /// <exception cref="FunlinkException"><see cref="FunlinkErrorCode.NoPort"/> when every port is taken.</exception>
    public static Task<FunlinkHub> StartAsync(HubOptions options, Action<HubEvent> onEvent)
    {
        foreach (var port in Validation.Ports())
        {
            var listener = new TcpListener(IPAddress.Loopback, port);
            try
            {
                listener.Start();
                return Task.FromResult(new FunlinkHub(options, onEvent, listener));
            }
            catch (SocketException e) when (e.SocketErrorCode is SocketError.AddressAlreadyInUse or SocketError.AccessDenied)
            {
                listener.Stop();
            }
        }
        throw new FunlinkException(FunlinkErrorCode.NoPort, "every Funlink port is taken");
    }

    /// <summary>Who this hub is, as sent to peers.</summary>
    public HubInfo Info { get; }

    /// <summary>The port this hub listens on.</summary>
    public int Port { get; }

    /// <summary>The peers this hub knows now.</summary>
    public IReadOnlyList<Peer> Peers
    {
        get
        {
            lock (_entries) return _entries.Values.Select(entry => entry.Peer).ToArray();
        }
    }

    /// <summary>
    /// With <see cref="HubOptions.Lan"/>, asks peers on the local network to announce themselves now, over DNS-SD
    /// and the beacon, for example when the user asks to search again. Does nothing otherwise.
    /// </summary>
    public void Search() => _lan?.Search();

    /// <summary>Records what the user did with a peer. <see cref="PeerState.Dismissed"/> lasts until the peer restarts.</summary>
    /// <returns>The new snapshot, or <see langword="null"/> when the peer is gone.</returns>
    /// <exception cref="ArgumentOutOfRangeException"><paramref name="state"/> is <see cref="PeerState.Unsupported"/>, which the hub computes.</exception>
    public Peer? SetState(Peer peer, PeerState state)
    {
        if (state is PeerState.Unsupported or < PeerState.Available or > PeerState.Unsupported) throw new ArgumentOutOfRangeException(nameof(state));
        lock (_entries)
        {
            if (!_entries.TryGetValue(Key(peer), out var entry) || entry.Peer.Session != peer.Session) return null;
            var next = Snapshot(entry.Peer, entry.Peer.Session, entry.Peer.Origin, entry.Peer.Address, state);
            if (next.State != entry.Peer.State)
            {
                entry.Peer = next;
                Emit(new PeerUpdated(next));
            }
            return next;
        }
    }

    /// <summary>Stops listening.</summary>
    public async ValueTask DisposeAsync()
    {
        if (_stop.IsCancellationRequested) return;
        _stop.Cancel();
        lock (Running) Running.Remove(this);
        _listener.Stop();
        _lan?.Dispose();
        await _sweep.DisposeAsync().ConfigureAwait(false);
        await _accepting.ConfigureAwait(false);
        _stop.Dispose();
    }

    private sealed class Entry(Peer peer, long seen)
    {
        public Peer Peer = peer;
        public long Seen = seen;
        // Local network entries only: ext from the beacon, when each transport last delivered a record, and the last status sent.
        public IReadOnlyDictionary<string, JsonElement>? BeaconExt;
        public long BeaconSeen = long.MinValue / 2;
        public long MdnsSeen = long.MinValue / 2;
        public long StatusSent = long.MinValue / 2;
    }

    private sealed record Response(int Status, List<KeyValuePair<string, string>> Headers, byte[]? Body = null);

    // Loopback peers are keyed by origin and ID, local network peers by address and ID; the prefixes keep them apart.
    private static string Key(string? origin, string id) => $"http\n{origin}\n{id}";

    private static string LanKey(IPAddress address, string id) => $"lan\n{address}\n{id}";

    private static string Key(Peer peer) => peer.Address is { } address ? LanKey(address, peer.Id) : Key(peer.Origin, peer.Id);

    private Peer Snapshot(Announcement record, string session, string? origin, IPAddress? address, PeerState state)
    {
        var usable = record.Services.Where(service => _supported.Contains(service.Protocol)).ToArray();
        return new Peer(record, session, origin, address, usable.Length == 0 ? PeerState.Unsupported : state == PeerState.Unsupported ? PeerState.Available : state, usable);
    }

    /// <summary>Stores a record: a new entry, a restart or an update. Call with <see cref="_entries"/> locked.</summary>
    private Peer Apply(string key, Entry? entry, Announcement record, string session, string? origin, IPAddress? address, long now)
    {
        if (entry is null || entry.Peer.Session != session)
        {
            var peer = Snapshot(record, session, origin, address, PeerState.Available);
            _entries[key] = new Entry(peer, now);
            if (entry is not null) Emit(new PeerLost(entry.Peer, LostReason.Restarted));
            Emit(new PeerFound(peer));
            return peer;
        }
        var next = Snapshot(record, session, origin, address, entry.Peer.State);
        entry.Seen = now;
        if (Fingerprint(next) != Fingerprint(entry.Peer))
        {
            entry.Peer = next;
            Emit(new PeerUpdated(next));
        }
        return next;
    }

    private void OnLanRecord(LanHeard heard)
    {
        byte[]? status;
        lock (_entries) status = StoreLanRecord(heard);
        if (status is not null && heard.ReplyTo is { } replyTo) _lan?.Send(status, replyTo);
    }

    /// <summary>Stores a local network record. Call with <see cref="_entries"/> locked. Returns the status to send back.</summary>
    private byte[]? StoreLanRecord(LanHeard heard)
    {
        var (source, record, session, replyTo) = heard;
        if (_stop.IsCancellationRequested) return null;
        // The same launch announcing over loopback HTTP is the same app on this machine.
        if (_entries.Values.Any(e => e.Peer.Address is null && e.Peer.Id == record.Id && e.Peer.Session == session)) return null;
        var key = LanKey(source, record.Id);
        var now = Environment.TickCount64;
        _entries.TryGetValue(key, out var entry);
        // The same launch heard from another address, such as over a second interface, is only a sign of life of the
        // entry that already exists.
        if (entry is null || entry.Peer.Session != session)
        {
            var first = _entries.Values.FirstOrDefault(e => e.Peer.Address is not null && e.Peer.Id == record.Id && e.Peer.Session == session);
            if (first is not null)
            {
                first.Seen = now;
                // A beacon announce still gets its status, which reports the entry's state.
                if (replyTo is null || now - first.StatusSent < StatusGapMs) return null;
                first.StatusSent = now;
                return Beacon.StatusDatagram(record.Id, session, Info, _supported, first.Peer.State);
            }
        }
        // The 200 ms gap applies per transport, so the DNS-SD copy of a record does not hide the beacon copy, which
        // carries ext and gets the status.
        if (entry is not null && now - (replyTo is null ? entry.MdnsSeen : entry.BeaconSeen) < MinGapMs) return null;
        if (entry is null)
        {
            var lan = _entries.Values.Where(e => e.Peer.Address is not null).ToArray();
            if (lan.Length >= MaxPeers || lan.Count(e => e.Peer.Address!.Equals(source)) >= MaxPerAddress) return null;
        }
        var sameLaunch = entry is not null && entry.Peer.Session == session;
        IReadOnlyDictionary<string, JsonElement>? ext;
        if (replyTo is not null) ext = record.Ext;
        else ext = sameLaunch ? entry!.BeaconExt : null;
        var peer = Apply(key, entry, record with { Ext = ext }, session, null, source, now);
        var stored = _entries[key];
        if (replyTo is not null)
        {
            stored.BeaconExt = record.Ext;
            stored.BeaconSeen = now;
        }
        else
        {
            stored.MdnsSeen = now;
            if (!sameLaunch) stored.BeaconExt = null;
        }
        if (replyTo is null || now - stored.StatusSent < StatusGapMs) return null;
        stored.StatusSent = now;
        return Beacon.StatusDatagram(record.Id, session, Info, _supported, peer.State);
    }

    private void OnLanBye(IPAddress _, string id, string session)
    {
        lock (_entries)
        {
            // A bye from any address the launch was heard from removes its entry.
            var (key, entry) = _entries.FirstOrDefault(e => e.Value.Peer.Address is not null && e.Value.Peer.Id == id && e.Value.Peer.Session == session);
            if (entry is null) return;
            _entries.Remove(key);
            Emit(new PeerLost(entry.Peer, LostReason.Bye));
        }
    }

    private void Emit(HubEvent e)
    {
        try
        {
            _onEvent(e);
        }
        catch
        {
            // A failing callback must not stop the hub.
        }
    }

    private void Sweep()
    {
        var now = Environment.TickCount64;
        lock (_entries)
        {
            foreach (var (key, entry) in _entries.ToArray())
            {
                if (now - entry.Seen <= ExpiryMs)
                {
                    // Ext from the beacon lasts as long as the beacon record.
                    if (entry.BeaconExt is not null && now - entry.BeaconSeen > ExpiryMs)
                    {
                        entry.BeaconExt = null;
                        entry.Peer = Snapshot(entry.Peer with { Ext = null }, entry.Peer.Session, null, entry.Peer.Address, entry.Peer.State);
                        Emit(new PeerUpdated(entry.Peer));
                    }
                    continue;
                }
                _entries.Remove(key);
                Emit(new PeerLost(entry.Peer, LostReason.Expired));
            }
        }
    }

    private async Task AcceptAsync()
    {
        while (!_stop.IsCancellationRequested)
        {
            try
            {
                _ = ServeAsync(await _listener.AcceptTcpClientAsync(_stop.Token).ConfigureAwait(false));
            }
            catch (Exception e) when (e is OperationCanceledException or ObjectDisposedException or SocketException)
            {
                if (_stop.IsCancellationRequested) return;
            }
        }
    }

    private async Task ServeAsync(TcpClient client)
    {
        using var _ = client;
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(_stop.Token);
        timeout.CancelAfter(RequestTimeout);
        var stream = client.GetStream();
        var headers = new List<KeyValuePair<string, string>>();
        Response response;
        try
        {
            response = await HandleAsync(client, stream, headers, timeout.Token).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            return;
        }
        catch (Exception e)
        {
            var error = e as FunlinkException ?? new FunlinkException(FunlinkErrorCode.InvalidAnnounce, "bad request");
            var body = JsonSerializer.SerializeToUtf8Bytes(new WireError(Validation.Wire(error.Code), error.Message), WireContext.Default.WireError);
            response = new Response(Status(error.Code), headers, body);
        }
        try
        {
            await WriteAsync(stream, response, timeout.Token).ConfigureAwait(false);
            // Read what the client still sends, so closing does not reset the connection before it reads the answer.
            client.Client.Shutdown(SocketShutdown.Send);
            var sink = new byte[8192];
            while (await stream.ReadAsync(sink, timeout.Token).ConfigureAwait(false) > 0) { }
        }
        catch
        {
            // The client left.
        }
    }

    private async Task<Response> HandleAsync(TcpClient client, NetworkStream stream, List<KeyValuePair<string, string>> headers, CancellationToken token)
    {
        var (method, target, fields, buffered) = await ReadHeadAsync(stream, token).ConfigureAwait(false);
        fields.TryGetValue("host", out var host);
        if (host != $"127.0.0.1:{Port}" && host != $"localhost:{Port}" && host != $"[::1]:{Port}")
        {
            throw new FunlinkException(FunlinkErrorCode.Forbidden, "the Host header was rejected");
        }
        if (fields.TryGetValue("origin", out var origin))
        {
            if (!_options.AllowBrowsers) throw new FunlinkException(FunlinkErrorCode.Forbidden, "the Origin header was rejected");
            headers.Add(new("Access-Control-Allow-Origin", origin));
            headers.Add(new("Vary", "Origin"));
        }
        if (!SameUser(client)) throw new FunlinkException(FunlinkErrorCode.Forbidden, "the request came from another user");
        var path = target.Split('?')[0];
        var known = path is "/funlink/v1/announce" or "/funlink/v1/bye";
        if (method == "OPTIONS" && origin is not null && known)
        {
            headers.Add(new("Access-Control-Allow-Methods", "POST"));
            headers.Add(new("Access-Control-Allow-Headers", "Content-Type"));
            return new Response(204, headers);
        }
        if (method != "POST" || !known) throw new FunlinkException(FunlinkErrorCode.NotFound, "unknown path");

        using var body = await ReadJsonAsync(stream, fields, buffered, token).ConfigureAwait(false);
        var key = $"http\n{origin}\n";
        if (path == "/funlink/v1/bye")
        {
            var root = body.RootElement;
            if (root.ValueKind == JsonValueKind.Object
                && root.TryGetProperty("id", out var id) && id.ValueKind == JsonValueKind.String
                && root.TryGetProperty("session", out var session) && session.ValueKind == JsonValueKind.String)
            {
                lock (_entries)
                {
                    if (_entries.TryGetValue(key + id.GetString(), out var entry) && entry.Peer.Session == session.GetString())
                    {
                        _entries.Remove(key + entry.Peer.Id);
                        Emit(new PeerLost(entry.Peer, LostReason.Bye));
                    }
                }
            }
            return new Response(204, headers);
        }

        var (record, recordSession) = Validation.ParseRecord(body.RootElement);
        Peer peer;
        lock (_entries)
        {
            var now = Environment.TickCount64;
            _entries.TryGetValue(key + record.Id, out var entry);
            if (entry is not null && now - entry.Seen < MinGapMs) throw new FunlinkException(FunlinkErrorCode.RateLimited, "announces are too frequent");
            if (entry is null && _entries.Values.Count(e => e.Peer.Address is null) >= MaxPeers)
            {
                throw new FunlinkException(FunlinkErrorCode.RateLimited, "too many peers");
            }
            peer = Apply(key + record.Id, entry, record, recordSession, origin, null, now);
            // A local network record of this launch, heard before this announce, is the same app.
            foreach (var (lanKey, lan) in _entries.Where(e => e.Value.Peer.Address is not null && e.Value.Peer.Id == record.Id && e.Value.Peer.Session == recordSession).ToArray())
            {
                _entries.Remove(lanKey);
                Emit(new PeerLost(lan.Peer, LostReason.Bye));
            }
        }
        var reply = new WireReply(Info, _supported, Validation.Wire(peer.State));
        return new Response(200, headers, JsonSerializer.SerializeToUtf8Bytes(reply, WireContext.Default.WireReply));
    }

    private static string Fingerprint(Peer peer) =>
        $"{peer.State}\n{JsonSerializer.Serialize(new WireRecord(peer, peer.Session), WireContext.Default.WireRecord)}";

    private static async Task<(string Method, string Target, Dictionary<string, string> Fields, ArraySegment<byte> Buffered)> ReadHeadAsync(
        NetworkStream stream, CancellationToken token)
    {
        var buffer = new byte[MaxHead];
        var length = 0;
        int end;
        while ((end = buffer.AsSpan(0, length).IndexOf("\r\n\r\n"u8)) < 0)
        {
            if (length == buffer.Length) throw new FunlinkException(FunlinkErrorCode.InvalidAnnounce, "the request head is too large");
            var read = await stream.ReadAsync(buffer.AsMemory(length), token).ConfigureAwait(false);
            if (read == 0) throw new OperationCanceledException();
            length += read;
        }
        var lines = Encoding.Latin1.GetString(buffer, 0, end).Split("\r\n");
        var start = lines[0].Split(' ');
        if (start.Length != 3) throw new FunlinkException(FunlinkErrorCode.InvalidAnnounce, "bad request");
        var fields = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        foreach (var line in lines.Skip(1))
        {
            var colon = line.IndexOf(':');
            if (colon > 0) fields.TryAdd(line[..colon].Trim(), line[(colon + 1)..].Trim());
        }
        return (start[0], start[1], fields, new ArraySegment<byte>(buffer, end + 4, length - end - 4));
    }

    private static async Task<JsonDocument> ReadJsonAsync(NetworkStream stream, Dictionary<string, string> fields, ArraySegment<byte> buffered, CancellationToken token)
    {
        if (fields.ContainsKey("transfer-encoding")) throw new FunlinkException(FunlinkErrorCode.InvalidAnnounce, "the body needs a Content-Length");
        var size = 0L;
        if (fields.TryGetValue("content-length", out var raw) && !long.TryParse(raw, out size) || size < 0)
        {
            throw new FunlinkException(FunlinkErrorCode.InvalidAnnounce, "the Content-Length is invalid");
        }
        if (size > Validation.MaxBody) throw new FunlinkException(FunlinkErrorCode.TooLarge, "the body exceeds 96 KiB");
        var body = new byte[size];
        var length = Math.Min(buffered.Count, body.Length);
        buffered[..length].CopyTo(body);
        while (length < body.Length)
        {
            var read = await stream.ReadAsync(body.AsMemory(length), token).ConfigureAwait(false);
            if (read == 0) throw new OperationCanceledException();
            length += read;
        }
        try
        {
            return JsonDocument.Parse(body);
        }
        catch (JsonException)
        {
            throw new FunlinkException(FunlinkErrorCode.InvalidAnnounce, "the body is not JSON");
        }
    }

    private static async Task WriteAsync(NetworkStream stream, Response response, CancellationToken token)
    {
        var head = new StringBuilder($"HTTP/1.1 {response.Status} {Reason(response.Status)}\r\n");
        foreach (var (name, value) in response.Headers) head.Append($"{name}: {value}\r\n");
        if (response.Body is { } body) head.Append($"Content-Length: {body.Length}\r\n");
        if (response.Body is not null) head.Append("Content-Type: application/json\r\n");
        head.Append("Connection: close\r\n\r\n");
        await stream.WriteAsync(Encoding.Latin1.GetBytes(head.ToString()), token).ConfigureAwait(false);
        if (response.Body is not null) await stream.WriteAsync(response.Body, token).ConfigureAwait(false);
    }

    private static int Status(FunlinkErrorCode code) => code switch
    {
        FunlinkErrorCode.InvalidAnnounce => 400,
        FunlinkErrorCode.Forbidden => 403,
        FunlinkErrorCode.NotFound => 404,
        FunlinkErrorCode.TooLarge => 413,
        FunlinkErrorCode.RateLimited => 429,
        _ => 500,
    };

    private static string Reason(int status) => status switch
    {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Content Too Large",
        429 => "Too Many Requests",
        _ => "Internal Server Error",
    };

    /// <summary>On Linux, whether the connecting process runs as this user. Elsewhere always true.</summary>
    internal static bool SameUser(TcpClient client)
    {
        if (!OperatingSystem.IsLinux() || OwnUid.Value is not { } uid) return true;
        if (client.Client.RemoteEndPoint is not IPEndPoint remote || client.Client.LocalEndPoint is not IPEndPoint local) return true;
        try
        {
            foreach (var line in File.ReadLines("/proc/net/tcp").Skip(1))
            {
                var fields = line.Split(' ', StringSplitOptions.RemoveEmptyEntries);
                if (fields.Length > 7 && fields[1].EndsWith($":{remote.Port:X4}") && fields[2].EndsWith($":{local.Port:X4}"))
                {
                    return fields[7] == uid;
                }
            }
        }
        catch (IOException)
        {
            // Without /proc the owner is unknown.
        }
        catch (UnauthorizedAccessException)
        {
        }
        return true;
    }

    private static string? ReadOwnUid()
    {
        try
        {
            var line = File.ReadLines("/proc/self/status").FirstOrDefault(l => l.StartsWith("Uid:", StringComparison.Ordinal));
            return line?.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries).ElementAtOrDefault(1);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            return null;
        }
    }
}
