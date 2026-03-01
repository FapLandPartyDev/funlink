// SPDX-License-Identifier: LGPL-3.0-or-later

using System.Buffers;
using System.Buffers.Binary;
using System.Net;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Unicode;
using System.Threading.Channels;

namespace Funlink;

/// <summary>
/// Serves the OpenFunscripter WebSocket API with the ofs-ws-extended extension on <c>127.0.0.1</c>, and announces it
/// over Funlink, so a device player such as RustyFunPlayer can follow playback and drive devices.
/// It serves in the background until disposed, even when no reference to it remains. Dispose it on exit.
/// </summary>
/// <remarks>
/// Setters may be called from any thread. Each keeps its value, sends it to every player, and sends it again to
/// players that connect later. Events arrive one at a time on a library thread.
/// </remarks>
/// <example>
/// <code>
/// await using var ofs = await OfsServer.StartAsync(new OfsServerOptions("My Game") { Id = "my-game" },
///     e => Console.WriteLine(e));
/// ofs.SetMedia("/videos/round.mp4");
/// ofs.SetScript("round.funscript", funscript);
/// ofs.SetPlaying(true);
/// </code>
/// </example>
public sealed class OfsServer : IAsyncDisposable
{
    internal const int MaxMessage = 256 * 1024;
    private const int MaxQueue = 1024 * 1024;
    private const int MaxPlayers = 16;
    private const int MaxHead = 16 * 1024;
    private static readonly TimeSpan HandshakeTimeout = TimeSpan.FromSeconds(5);
    private static readonly TimeSpan CloseTimeout = TimeSpan.FromSeconds(2);
    // Keeps running servers reachable, so they serve until disposed even without a reference.
    private static readonly HashSet<OfsServer> Running = [];

    private readonly OfsServerOptions _options;
    private readonly Action<OfsEvent>? _onEvent;
    private readonly TcpListener _listener;
    private readonly CancellationTokenSource _stop = new();
    private readonly Channel<OfsEvent> _events = Channel.CreateUnbounded<OfsEvent>(new UnboundedChannelOptions { SingleReader = true });
    private readonly object _gate = new();
    private readonly HashSet<Connection> _all = [];
    private readonly List<Connection> _players = [];
    // Each value is a funscript_change frame or a LiveScript.
    private readonly List<KeyValuePair<string, object>> _scripts = [];
    private readonly byte[] _hello;
    private readonly byte[] _legacyHello;
    private readonly FunlinkPeer? _peer;
    private readonly Task _accepting;
    private byte[]? _media, _duration, _playing, _time, _speed;
    private int _slots;
    private long _nextId;
    private int _closed;

    private OfsServer(OfsServerOptions options, Action<OfsEvent>? onEvent, TcpListener listener)
    {
        _options = options;
        _onEvent = onEvent;
        _listener = listener;
        Port = ((IPEndPoint)listener.LocalEndpoint).Port;
        Endpoint = $"ws://127.0.0.1:{Port}{options.Path}";
        _hello = Hello("device_hello");
        _legacyHello = Hello("fapland_hello");
        if (options.Announce) _peer = FunlinkPeer.Announce(Announcement(options, Endpoint));
        lock (Running) Running.Add(this);
        _ = PumpAsync();
        _accepting = AcceptAsync();
    }

    /// <summary>Starts serving on <c>127.0.0.1</c> and, unless turned off, announces the socket over Funlink.</summary>
    /// <param name="options">Where to listen and how to present the app.</param>
    /// <param name="onEvent">Called one at a time for everything players do. Exceptions are ignored.</param>
    /// <exception cref="ArgumentException">
    /// The name is empty, the path does not start with <c>/</c>, <see cref="OfsServerOptions.Id"/> is missing without a
    /// <see cref="OfsServerOptions.ManualPort"/>, or the manual port is not 1 to 65535. Checked before binding.
    /// </exception>
    /// <exception cref="FunlinkException">
    /// <see cref="FunlinkErrorCode.InvalidAnnounce"/> when the Funlink announcement is invalid, checked before binding;
    /// <see cref="FunlinkErrorCode.NoPort"/> when the manual port is taken, or the port from the id and the 99 after it
    /// are all taken.
    /// </exception>
    public static Task<OfsServer> StartAsync(OfsServerOptions options, Action<OfsEvent>? onEvent = null)
    {
        ArgumentNullException.ThrowIfNull(options);
        ArgumentException.ThrowIfNullOrEmpty(options.Name, nameof(options));
        if (options.Path is null || !options.Path.StartsWith('/') || options.Path.Any(c => c is '?' or '#' || char.IsWhiteSpace(c)))
        {
            throw new ArgumentException("path must start with / and hold no query, fragment or spaces", nameof(options));
        }
        if (options.ManualPort is < 1 or > 65535) throw new ArgumentOutOfRangeException(nameof(options), "the manual port must be 1 to 65535");
        if (options.ManualPort is null && string.IsNullOrEmpty(options.Id))
        {
            throw new ArgumentException("an id is required, as it seeds the port", nameof(options));
        }
        if (options.Announce)
        {
            Validation.Check(Announcement(options, $"ws://127.0.0.1:1{options.Path}"), null, requireSession: false);
        }
        var listener = Bind(options.ManualPort, options.Id);
        try
        {
            return Task.FromResult(new OfsServer(options, onEvent, listener));
        }
        catch
        {
            listener.Stop();
            throw;
        }
    }

    /// <summary>
    /// The port a server with this id tries first: 20000 + FNV-1a-32 of the id's UTF-8 bytes mod 10000.
    /// When it is taken, the server tries the next ports, wrapping from 29999 to 20000, 100 ports in all.
    /// </summary>
    /// <param name="id">The <see cref="OfsServerOptions.Id"/>.</param>
    public static int DefaultPortFor(string id)
    {
        ArgumentNullException.ThrowIfNull(id);
        var hash = 0x811C9DC5u;
        foreach (var b in Encoding.UTF8.GetBytes(id))
        {
            hash ^= b;
            hash = unchecked(hash * 0x01000193u);
        }
        return 20000 + (int)(hash % 10000);
    }

    private static Announcement Announcement(OfsServerOptions options, string endpoint)
    {
        List<Service> services = options.Extended
            ? [new Service(Protocol.OfsWsExtended, endpoint), new Service(Protocol.OfsWs, endpoint)]
            : [new Service(Protocol.OfsWs, endpoint)];
        return new Announcement(options.Id!, options.Name, services) { Version = options.Version };
    }

    private static TcpListener Bind(int? manual, string? id)
    {
        IEnumerable<int> candidates = manual is { } exact
            ? [exact]
            : Enumerable.Range(0, 100).Select(i => 20000 + (DefaultPortFor(id!) - 20000 + i) % 10000);
        foreach (var candidate in candidates)
        {
            var listener = new TcpListener(IPAddress.Loopback, candidate);
            try
            {
                listener.Start();
                return listener;
            }
            catch (SocketException e) when (e.SocketErrorCode is SocketError.AddressAlreadyInUse or SocketError.AccessDenied)
            {
                listener.Stop();
            }
        }
        throw new FunlinkException(FunlinkErrorCode.NoPort, manual is null ? "the port from the id and the 99 after it are taken" : $"port {manual} is taken");
    }

    /// <summary>The port this server listens on.</summary>
    public int Port { get; }

    /// <summary>The WebSocket URL, such as <c>ws://127.0.0.1:8080/ofs</c>.</summary>
    public string Endpoint { get; }

    /// <summary>The Funlink hubs that answered the latest announce; empty when not announcing.</summary>
    public IReadOnlyList<HubStatus> Hubs => _peer?.Hubs ?? [];

    /// <summary>The players connected now.</summary>
    public IReadOnlyList<OfsPlayer> Players
    {
        get
        {
            lock (_gate) return _players.Select(c => c.Player).ToArray();
        }
    }

    /// <summary>Sends <c>media_change</c>.</summary>
    /// <param name="path">The media that plays, or <see langword="null"/> when nothing plays.</param>
    public void SetMedia(string? path) => Set(ref _media, Event("media_change", w =>
    {
        w.WriteStartObject();
        if (path is null) w.WriteNull("path");
        else w.WriteString("path", path);
        w.WriteEndObject();
    }));

    /// <summary>Sends <c>duration_change</c>.</summary>
    /// <param name="seconds">The media duration in seconds.</param>
    /// <exception cref="ArgumentOutOfRangeException">The value is not finite.</exception>
    public void SetDuration(double seconds) => Set(ref _duration, Number("duration_change", "duration", seconds, nameof(seconds)));

    /// <summary>Sends <c>play_change</c>.</summary>
    public void SetPlaying(bool playing) => Set(ref _playing, Event("play_change", w =>
    {
        w.WriteStartObject();
        w.WriteBoolean("playing", playing);
        w.WriteEndObject();
    }));

    /// <summary>Sends <c>time_change</c>. Call it as often as you like.</summary>
    /// <param name="seconds">The media position in seconds.</param>
    /// <exception cref="ArgumentOutOfRangeException">The value is not finite.</exception>
    public void SetTime(double seconds) => Set(ref _time, Number("time_change", "time", seconds, nameof(seconds)));

    /// <summary>Sends <c>playbackspeed_change</c>.</summary>
    /// <param name="speed">The playback speed, 1 for normal.</param>
    /// <exception cref="ArgumentOutOfRangeException">The value is not finite.</exception>
    public void SetSpeed(double speed) => Set(ref _speed, Number("playbackspeed_change", "speed", speed, nameof(speed)));

    /// <summary>Sends <c>funscript_change</c> with the whole script, replacing a script of the same name.</summary>
    /// <param name="name">Named like a file, such as <c>round.funscript</c>.</param>
    /// <param name="funscript">The script's JSON.</param>
    /// <exception cref="ArgumentException">The name is empty or the script undefined.</exception>
    public void SetScript(string name, JsonElement funscript)
    {
        ArgumentException.ThrowIfNullOrEmpty(name);
        if (funscript.ValueKind == JsonValueKind.Undefined) throw new ArgumentException("the script must be JSON", nameof(funscript));
        var frame = ScriptFrame(name, w => funscript.WriteTo(w));
        lock (_gate)
        {
            PutScript(name, frame);
            Broadcast(frame);
        }
    }

    /// <summary>
    /// Starts a script generated while the app runs, replacing any script of the same name. Players that support
    /// <c>funscript_append</c> receive only new actions; others receive the whole script at most every 250 ms.
    /// </summary>
    /// <param name="name">Named like a file, such as <c>live.funscript</c>.</param>
    /// <param name="maxActions">How many actions the server keeps for resends and players that connect later; older ones are dropped.</param>
    /// <exception cref="ArgumentException">The name is empty, or <paramref name="maxActions"/> is below 1.</exception>
    public LiveScript CreateLiveScript(string name, int maxActions = 8000)
    {
        ArgumentException.ThrowIfNullOrEmpty(name);
        ArgumentOutOfRangeException.ThrowIfLessThan(maxActions, 1);
        var live = new LiveScript(this, name, maxActions);
        lock (_gate)
        {
            PutScript(name, live);
            Broadcast(live.FullFrame());
        }
        return live;
    }

    /// <summary>Sends <c>funscript_remove</c>. Ends a live script of that name.</summary>
    /// <param name="name">The script's name.</param>
    public void RemoveScript(string name)
    {
        ArgumentNullException.ThrowIfNull(name);
        lock (_gate) RemoveScriptLocked(name);
    }

    /// <summary>Sends <c>project_change</c>, which makes players forget all scripts. Ends every live script.</summary>
    public void ClearScripts()
    {
        var frame = Event("project_change", w =>
        {
            w.WriteStartObject();
            w.WriteEndObject();
        });
        lock (_gate)
        {
            foreach (var script in _scripts) (script.Value as LiveScript)?.End();
            _scripts.Clear();
            Broadcast(frame);
        }
    }

    internal object Gate => _gate;

    internal void RemoveScriptLocked(string name)
    {
        var index = _scripts.FindIndex(s => s.Key == name);
        if (index >= 0)
        {
            (_scripts[index].Value as LiveScript)?.End();
            _scripts.RemoveAt(index);
        }
        Broadcast(Event("funscript_remove", w =>
        {
            w.WriteStartObject();
            w.WriteString("name", name);
            w.WriteEndObject();
        }));
    }

    /// <summary>Sends to players that accept <c>funscript_append</c> (<paramref name="appending"/>) or to the others.</summary>
    /// <returns>Whether any player matched.</returns>
    internal bool SendTo(bool appending, Func<IReadOnlyList<byte[]>> frames)
    {
        IReadOnlyList<byte[]>? built = null;
        foreach (var connection in _players)
        {
            if (Appends(connection) != appending) continue;
            built ??= frames();
            foreach (var frame in built) connection.Enqueue(frame);
        }
        return built is not null;
    }

    internal bool HasPlayers(bool appending) => _players.Any(c => Appends(c) == appending);

    private static bool Appends(Connection connection) =>
        connection.Player.Extended && !connection.Legacy && connection.Player.Features.Contains("funscript_append");

    private void PutScript(string name, object script)
    {
        var index = _scripts.FindIndex(s => s.Key == name);
        if (index < 0)
        {
            _scripts.Add(new(name, script));
            return;
        }
        if (!ReferenceEquals(_scripts[index].Value, script)) (_scripts[index].Value as LiveScript)?.End();
        _scripts[index] = new(name, script);
    }

    internal static byte[] ScriptFrame(string name, Action<Utf8JsonWriter> funscript) => Event("funscript_change", w =>
    {
        w.WriteStartObject();
        w.WriteString("name", name);
        w.WritePropertyName("funscript");
        funscript(w);
        w.WriteEndObject();
    });

    /// <summary>Moves both travel bounds of one device axis with <c>device_set_range</c>.</summary>
    /// <param name="playerId">The <see cref="OfsPlayer.Id"/> to send to, or <see langword="null"/> for every extended player.</param>
    /// <param name="output">The <see cref="DeviceOutput.Id"/>, such as <c>serial:0</c>.</param>
    /// <param name="axis">The TCode axis, such as <c>L0</c>.</param>
    /// <param name="minimum">Lower bound, a fraction from 0 to 1.</param>
    /// <param name="maximum">Upper bound, a fraction from 0 to 1, above <paramref name="minimum"/>.</param>
    /// <exception cref="ArgumentException">The axis is empty, or not 0 ≤ minimum &lt; maximum ≤ 1.</exception>
    public void SetRange(string? playerId, string output, string axis, double minimum, double maximum)
    {
        ArgumentNullException.ThrowIfNull(output);
        ArgumentException.ThrowIfNullOrEmpty(axis);
        if (!(minimum >= 0 && minimum < maximum && maximum <= 1))
        {
            throw new ArgumentOutOfRangeException(nameof(minimum), "the range must satisfy 0 <= minimum < maximum <= 1");
        }
        void Data(Utf8JsonWriter w)
        {
            w.WriteStartObject();
            w.WriteString("output", output);
            w.WriteString("axis", axis);
            w.WriteNumber("minimum", minimum);
            w.WriteNumber("maximum", maximum);
            w.WriteEndObject();
        }
        var frame = Event("device_set_range", Data);
        var legacy = Event("fapland_set_range", Data);
        lock (_gate)
        {
            foreach (var connection in _players)
            {
                if (connection.Player.Extended && (playerId is null || connection.Player.Id == playerId))
                {
                    connection.Enqueue(connection.Legacy ? legacy : frame);
                }
            }
        }
    }

    /// <summary>Closes every player's socket, stops listening and tells Funlink hubs that the app left.</summary>
    public async ValueTask DisposeAsync()
    {
        if (Interlocked.Exchange(ref _closed, 1) != 0) return;
        _stop.Cancel();
        lock (Running) Running.Remove(this);
        _listener.Stop();
        await _accepting.ConfigureAwait(false);
        Connection[] all;
        lock (_gate)
        {
            all = [.. _all];
            foreach (var script in _scripts) (script.Value as LiveScript)?.End();
        }
        foreach (var connection in all) connection.Close(1001);
        var running = Task.WhenAll(all.Select(c => c.Running));
        try
        {
            await running.WaitAsync(CloseTimeout).ConfigureAwait(false);
        }
        catch (TimeoutException)
        {
            foreach (var connection in all) connection.Abort();
            await running.ConfigureAwait(false);
        }
        if (_peer is not null) await _peer.DisposeAsync().ConfigureAwait(false);
        _events.Writer.TryComplete();
        _stop.Dispose();
    }

    private void Set(ref byte[]? slot, byte[] frame)
    {
        lock (_gate)
        {
            slot = frame;
            Broadcast(frame);
        }
    }

    internal void Broadcast(byte[] frame)
    {
        foreach (var connection in _players) connection.Enqueue(frame);
    }

    private void Emit(OfsEvent e) => _events.Writer.TryWrite(e);

    private async Task PumpAsync()
    {
        await foreach (var e in _events.Reader.ReadAllAsync().ConfigureAwait(false))
        {
            try
            {
                _onEvent?.Invoke(e);
            }
            catch
            {
                // A failing callback must not stop the server.
            }
        }
    }

    private async Task AcceptAsync()
    {
        while (!_stop.IsCancellationRequested)
        {
            try
            {
                var client = await _listener.AcceptTcpClientAsync(_stop.Token).ConfigureAwait(false);
                var connection = new Connection(this, client, $"player-{Interlocked.Increment(ref _nextId)}");
                lock (_gate) _all.Add(connection);
                connection.Running = Task.Run(connection.RunAsync);
            }
            catch (Exception e) when (e is OperationCanceledException or ObjectDisposedException or SocketException)
            {
                if (_stop.IsCancellationRequested) return;
            }
        }
    }

    private byte[] Hello(string name) => Event(name, w =>
    {
        w.WriteStartObject();
        w.WriteNumber("protocol", 1);
        w.WriteString("application", _options.Name);
        if (_options.Version is null) w.WriteNull("version");
        else w.WriteString("version", _options.Version);
        w.WriteEndObject();
    });

    private static byte[] Number(string name, string property, double value, string argument)
    {
        if (!double.IsFinite(value)) throw new ArgumentOutOfRangeException(argument, "the value must be finite");
        return Event(name, w =>
        {
            w.WriteStartObject();
            w.WriteNumber(property, value);
            w.WriteEndObject();
        });
    }

    internal static byte[] Event(string name, Action<Utf8JsonWriter> data)
    {
        var buffer = new ArrayBufferWriter<byte>();
        using (var w = new Utf8JsonWriter(buffer))
        {
            w.WriteStartObject();
            w.WriteString("type", "event");
            w.WriteString("name", name);
            w.WritePropertyName("data");
            data(w);
            w.WriteEndObject();
        }
        return Frame(0x1, buffer.WrittenSpan);
    }

    internal static byte[] Frame(int opcode, ReadOnlySpan<byte> payload)
    {
        var head = payload.Length < 126 ? 2 : payload.Length <= ushort.MaxValue ? 4 : 10;
        var frame = new byte[head + payload.Length];
        frame[0] = (byte)(0x80 | opcode);
        if (head == 2) frame[1] = (byte)payload.Length;
        else if (head == 4)
        {
            frame[1] = 126;
            BinaryPrimitives.WriteUInt16BigEndian(frame.AsSpan(2), (ushort)payload.Length);
        }
        else
        {
            frame[1] = 127;
            BinaryPrimitives.WriteUInt64BigEndian(frame.AsSpan(2), (ulong)payload.Length);
        }
        payload.CopyTo(frame.AsSpan(head));
        return frame;
    }

    private void OnMessage(Connection connection, string name, JsonElement data)
    {
        if (_options.Extended)
        {
            switch (name)
            {
                case "device_hello":
                    if (HelloProtocol(data) is not >= 1) return;
                    lock (_gate)
                    {
                        connection.Legacy = false;
                        connection.SaidHello = true;
                        connection.Enqueue(_hello);
                        Greeted(connection, data, withFeatures: true);
                    }
                    return;
                case "rfp_hello" or "mfp_hello":
                    // Older releases may omit the protocol; one below 1 is still refused.
                    if (connection.SaidHello || HelloProtocol(data) is < 1) return;
                    lock (_gate)
                    {
                        connection.Legacy = true;
                        connection.Enqueue(_legacyHello);
                        Greeted(connection, data, withFeatures: false);
                    }
                    return;
                case "device_state" or "rfp_state" or "mfp_state":
                    var state = DeviceState.Parse(data);
                    lock (_gate)
                    {
                        connection.Player = connection.Player with { Devices = state };
                        Emit(new OfsDevicesChanged(connection.Player, state));
                    }
                    return;
            }
        }
        var copy = data.ValueKind == JsonValueKind.Undefined ? default : data.Clone();
        lock (_gate) Emit(new OfsCommand(connection.Player, name, copy));
    }

    /// <summary>Marks the player extended; reports it when it just became so or changed its name or version.</summary>
    private void Greeted(Connection connection, JsonElement data, bool withFeatures)
    {
        var before = connection.Player;
        string[] features = withFeatures && data.TryGetProperty("features", out var list) && list.ValueKind == JsonValueKind.Array
            ? list.EnumerateArray().Where(f => f.ValueKind == JsonValueKind.String).Select(f => f.GetString()!).ToArray()
            : [];
        var after = before with { Application = Text(data, "application"), Version = Text(data, "version"), Extended = true, Features = features };
        connection.Player = after;
        if (!before.Extended || before.Application != after.Application || before.Version != after.Version || !before.Features.SequenceEqual(features))
        {
            Emit(new OfsPlayerHello(after));
        }
    }

    private static long? HelloProtocol(JsonElement data) =>
        data.ValueKind == JsonValueKind.Object && data.TryGetProperty("protocol", out var field) && field.ValueKind == JsonValueKind.Number
            ? field.TryGetInt64(out var value) ? value : field.GetDouble() >= 1 ? long.MaxValue : 0
            : null;

    private static string? Text(JsonElement data, string property) =>
        data.ValueKind == JsonValueKind.Object && data.TryGetProperty(property, out var field) && field.ValueKind == JsonValueKind.String ? field.GetString() : null;

    /// <summary>One TCP connection: the HTTP upgrade, then RFC 6455 frames.</summary>
    private sealed class Connection(OfsServer server, TcpClient client, string id)
    {
        private const string AcceptGuid = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
        private readonly NetworkStream _stream = client.GetStream();
        private readonly Channel<byte[]> _queue = Channel.CreateUnbounded<byte[]>(new UnboundedChannelOptions { SingleReader = true });
        private readonly byte[] _buffer = new byte[MaxHead];
        private int _start;
        private int _end;
        private long _pending;
        private bool _failed;
        private byte[]? _closeFrame;

        public Task Running { get; set; } = Task.CompletedTask;

        // Guarded by the server's gate.
        public OfsPlayer Player { get; set; } = new(id, null, null, false, null);
        public bool Legacy { get; set; }
        public bool SaidHello { get; set; }

        public void Enqueue(byte[] frame, bool force = false)
        {
            if (Volatile.Read(ref _closeFrame) is not null) return;
            if (!force && Interlocked.Read(ref _pending) > MaxQueue)
            {
                // The player does not keep up; drop it rather than buffer without bound.
                Abort();
                return;
            }
            Interlocked.Add(ref _pending, frame.Length);
            _queue.Writer.TryWrite(frame);
        }

        public void Close(ushort code)
        {
            var body = new byte[2];
            BinaryPrimitives.WriteUInt16BigEndian(body, code);
            Close(body);
        }

        /// <summary>Queues the close frame; nothing is sent after it.</summary>
        private void Close(byte[] body)
        {
            var frame = Frame(0x8, body);
            if (Interlocked.CompareExchange(ref _closeFrame, frame, null) is null) _queue.Writer.TryWrite(frame);
        }

        /// <summary>Closes after the player broke the protocol.</summary>
        private void Fail(ushort code)
        {
            _failed = true;
            Close(code);
        }

        public void Abort()
        {
            try
            {
                client.Client.Close();
            }
            catch
            {
                // Already closed.
            }
        }

        public async Task RunAsync()
        {
            var reserved = false;
            var registered = false;
            Task? writer = null;
            try
            {
                using (var timeout = CancellationTokenSource.CreateLinkedTokenSource(server._stop.Token))
                {
                    timeout.CancelAfter(HandshakeTimeout);
                    reserved = await HandshakeAsync(timeout.Token).ConfigureAwait(false);
                }
                if (!reserved) return;
                lock (server._gate)
                {
                    server._players.Add(this);
                    registered = true;
                    server.Emit(new OfsPlayerConnected(Player));
                    byte[]?[] replay = [server._media, server._duration, .. server._scripts.Select(s => s.Value as byte[] ?? ((LiveScript)s.Value).FullFrame()), server._speed, server._playing, server._time];
                    foreach (var frame in replay)
                    {
                        if (frame is not null) Enqueue(frame, force: true);
                    }
                }
                writer = WriteAsync();
                await ReadAsync().ConfigureAwait(false);
            }
            catch
            {
                // The player left, broke the protocol, or the server closed.
            }
            finally
            {
                lock (server._gate)
                {
                    if (registered)
                    {
                        server._players.Remove(this);
                        server.Emit(new OfsPlayerDisconnected(Player));
                    }
                    if (reserved) server._slots--;
                    server._all.Remove(this);
                }
                _queue.Writer.TryComplete();
                if (writer is not null)
                {
                    try
                    {
                        await writer.WaitAsync(CloseTimeout).ConfigureAwait(false);
                    }
                    catch
                    {
                        // Closing the socket ends the writer.
                    }
                }
                if (_failed)
                {
                    // Read what the player still sends, so closing does not reset the connection before it reads the close frame.
                    try
                    {
                        client.Client.Shutdown(SocketShutdown.Send);
                        using var drain = new CancellationTokenSource(CloseTimeout);
                        var sink = new byte[8192];
                        while (await _stream.ReadAsync(sink, drain.Token).ConfigureAwait(false) > 0) { }
                    }
                    catch
                    {
                        // The player left or took too long.
                    }
                }
                client.Dispose();
            }
        }

        private async Task WriteAsync()
        {
            try
            {
                await foreach (var frame in _queue.Reader.ReadAllAsync().ConfigureAwait(false))
                {
                    Interlocked.Add(ref _pending, -frame.Length);
                    await _stream.WriteAsync(frame).ConfigureAwait(false);
                    if (ReferenceEquals(frame, Volatile.Read(ref _closeFrame))) break;
                }
            }
            catch
            {
                Abort();
            }
        }

        /// <summary>Answers the HTTP request. Returns whether it upgraded and took a player slot.</summary>
        private async Task<bool> HandshakeAsync(CancellationToken token)
        {
            if (await ReadHeadAsync(token).ConfigureAwait(false) is not { } head)
            {
                await RespondAsync(400, "Bad Request", "", token).ConfigureAwait(false);
                return false;
            }
            var (method, target, fields) = head;
            fields.TryGetValue("host", out var host);
            var port = server.Port;
            if (host != $"127.0.0.1:{port}" && host != $"localhost:{port}" && host != $"[::1]:{port}"
                || fields.ContainsKey("origin")
                || !FunlinkHub.SameUser(client))
            {
                await RespondAsync(403, "Forbidden", "", token).ConfigureAwait(false);
                return false;
            }
            if (target.Split('?')[0] != server._options.Path)
            {
                await RespondAsync(404, "Not Found", "", token).ConfigureAwait(false);
                return false;
            }
            var upgrade = method == "GET"
                && fields.TryGetValue("upgrade", out var protocol) && protocol.Split(',').Any(p => p.Trim().Equals("websocket", StringComparison.OrdinalIgnoreCase))
                && fields.TryGetValue("connection", out var connection) && connection.Split(',').Any(p => p.Trim().Equals("upgrade", StringComparison.OrdinalIgnoreCase));
            if (!upgrade || !fields.TryGetValue("sec-websocket-version", out var version) || version != "13")
            {
                await RespondAsync(426, "Upgrade Required", "Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\n", token).ConfigureAwait(false);
                return false;
            }
            if (!fields.TryGetValue("sec-websocket-key", out var key) || !IsKey(key))
            {
                await RespondAsync(400, "Bad Request", "", token).ConfigureAwait(false);
                return false;
            }
            lock (server._gate)
            {
                if (server._closed != 0) return false;
                if (server._slots < MaxPlayers) server._slots++;
                else key = null;
            }
            if (key is null)
            {
                await RespondAsync(503, "Service Unavailable", "", token).ConfigureAwait(false);
                return false;
            }
            var accept = Convert.ToBase64String(SHA1.HashData(Encoding.ASCII.GetBytes(key + AcceptGuid)));
            var answer = $"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n";
            try
            {
                await _stream.WriteAsync(Encoding.ASCII.GetBytes(answer), token).ConfigureAwait(false);
            }
            catch
            {
                lock (server._gate) server._slots--;
                throw;
            }
            return true;
        }

        private static bool IsKey(string key)
        {
            Span<byte> bytes = stackalloc byte[24];
            return Convert.TryFromBase64String(key, bytes, out var length) && length == 16;
        }

        private async Task RespondAsync(int status, string reason, string headers, CancellationToken token)
        {
            var head = $"HTTP/1.1 {status} {reason}\r\n{headers}Content-Length: 0\r\nConnection: close\r\n\r\n";
            try
            {
                await _stream.WriteAsync(Encoding.ASCII.GetBytes(head), token).ConfigureAwait(false);
                // Read what the client still sends, so closing does not reset the connection before it reads the answer.
                client.Client.Shutdown(SocketShutdown.Send);
                var sink = new byte[4096];
                while (await _stream.ReadAsync(sink, token).ConfigureAwait(false) > 0) { }
            }
            catch
            {
                // The client left.
            }
        }

        private async Task<(string Method, string Target, Dictionary<string, string> Fields)?> ReadHeadAsync(CancellationToken token)
        {
            int end;
            while ((end = _buffer.AsSpan(0, _end).IndexOf("\r\n\r\n"u8)) < 0)
            {
                if (_end == _buffer.Length) return null;
                var read = await _stream.ReadAsync(_buffer.AsMemory(_end), token).ConfigureAwait(false);
                if (read == 0) throw new EndOfStreamException();
                _end += read;
            }
            _start = end + 4;
            var lines = Encoding.Latin1.GetString(_buffer, 0, end).Split("\r\n");
            var start = lines[0].Split(' ');
            if (start.Length != 3) return null;
            var fields = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
            foreach (var line in lines.Skip(1))
            {
                var colon = line.IndexOf(':');
                if (colon > 0) fields.TryAdd(line[..colon].Trim(), line[(colon + 1)..].Trim());
            }
            return (start[0], start[1], fields);
        }

        private async Task ReadExactlyAsync(Memory<byte> target)
        {
            var done = 0;
            while (done < target.Length)
            {
                if (_start == _end)
                {
                    _start = _end = 0;
                    if (target.Length - done >= _buffer.Length)
                    {
                        var direct = await _stream.ReadAsync(target[done..]).ConfigureAwait(false);
                        if (direct == 0) throw new EndOfStreamException();
                        done += direct;
                        continue;
                    }
                    var read = await _stream.ReadAsync(_buffer).ConfigureAwait(false);
                    if (read == 0) throw new EndOfStreamException();
                    _end = read;
                }
                var take = Math.Min(_end - _start, target.Length - done);
                _buffer.AsMemory(_start, take).CopyTo(target[done..]);
                _start += take;
                done += take;
            }
        }

        private async Task ReadAsync()
        {
            var header = new byte[8];
            MemoryStream? message = null;
            while (true)
            {
                await ReadExactlyAsync(header.AsMemory(0, 2)).ConfigureAwait(false);
                var fin = (header[0] & 0x80) != 0;
                var reserved = header[0] & 0x70;
                var opcode = header[0] & 0x0F;
                var masked = (header[1] & 0x80) != 0;
                ulong length = (ulong)(header[1] & 0x7F);
                if (length == 126)
                {
                    await ReadExactlyAsync(header.AsMemory(0, 2)).ConfigureAwait(false);
                    length = BinaryPrimitives.ReadUInt16BigEndian(header);
                }
                else if (length == 127)
                {
                    await ReadExactlyAsync(header.AsMemory(0, 8)).ConfigureAwait(false);
                    length = BinaryPrimitives.ReadUInt64BigEndian(header);
                }
                if (reserved != 0 || !masked || (opcode >= 8 && (!fin || length > 125)))
                {
                    Fail(1002);
                    return;
                }
                if (length > (ulong)(MaxMessage - (message is null ? 0 : (int)message.Length)))
                {
                    Fail(1009);
                    return;
                }
                await ReadExactlyAsync(header.AsMemory(0, 4)).ConfigureAwait(false);
                var payload = new byte[(int)length];
                await ReadExactlyAsync(payload).ConfigureAwait(false);
                for (var i = 0; i < payload.Length; i++) payload[i] ^= header[i & 3];

                switch (opcode)
                {
                    case 0x1 or 0x2 when message is null:
                        if (fin) Handle(payload);
                        else
                        {
                            message = new MemoryStream();
                            message.Write(payload);
                        }
                        break;
                    case 0x0 when message is not null:
                        message.Write(payload);
                        if (fin)
                        {
                            Handle(message.ToArray());
                            message = null;
                        }
                        break;
                    case 0x8:
                        // Echo the player's status code, if any.
                        Close(payload.Length >= 2 ? payload[..2] : []);
                        return;
                    case 0x9:
                        Enqueue(Frame(0xA, payload), force: true);
                        break;
                    case 0xA:
                        break;
                    default:
                        Fail(1002);
                        return;
                }
            }
        }

        private void Handle(byte[] bytes)
        {
            if (!Utf8.IsValid(bytes)) return;
            try
            {
                using var document = JsonDocument.Parse(bytes);
                var root = document.RootElement;
                if (root.ValueKind != JsonValueKind.Object
                    || !root.TryGetProperty("type", out var type) || type.ValueKind != JsonValueKind.String || type.GetString() != "command"
                    || !root.TryGetProperty("name", out var name) || name.ValueKind != JsonValueKind.String)
                {
                    return;
                }
                root.TryGetProperty("data", out var data);
                server.OnMessage(this, name.GetString()!, data);
            }
            catch (Exception e) when (e is JsonException or ArgumentException or InvalidOperationException or FormatException)
            {
                // Not a message this server understands.
            }
        }
    }
}
