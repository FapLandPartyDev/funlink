//#r "Funlink.dll"
//#r "System.Net.WebSockets"
//#r "System.Net.WebSockets.Client"
//#r "System.Collections.Immutable"
using System.Collections;
using System.Collections.Concurrent;
using System.Net.WebSockets;
using System.Text;
using System.Windows;
using System.Windows.Controls;
using Funlink;
using DeviceAxis = MultiFunPlayer.Common.DeviceAxis;
using MultiFunPlayer.MediaSource.MediaResource;

[DisplayName("FunLink")]
public sealed class FunLinkPlugin : PluginBase
{
    private FunlinkHub hub;
    private PluginViewBase panel;
    private StackPanel offers;
    private TextBlock status;
    private Button disconnect;
    private CancellationTokenSource session;
    private volatile ConcurrentQueue<string> commands;
    private const string StatusSuffix = "::Connection::Status";
    private const string RangeSuffix = "::Axis::Range::Minimum";
    private const int MessageLimit = 256 * 1024;
    private const int ScriptLimit = 16 * 1024 * 1024;

    public override UIElement CreateView()
    {
        status = new TextBlock { Text = "Starting FunLink…", VerticalAlignment = VerticalAlignment.Center };
        offers = new StackPanel();
        disconnect = new Button { Content = "Disconnect", IsEnabled = false };
        disconnect.Click += (_, _) => session?.Cancel();
        var body = new StackPanel();
        body.Children.Add(offers);
        body.Children.Add(new TextBlock {
            Text = "Connect only to trusted apps. Extended OFS shares device state and lets the app change output ranges.",
            TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 8, 0, 8)
        });
        body.Children.Add(disconnect);
        panel = new PluginViewBase { ToolBarContent = status, Content = body };
        return panel;
    }

    protected override void OnInitialize()
    {
        StartTask(async token =>
        {
            try
            {
                var options = new HubOptions("MultiFunPlayer",
                    [Protocol.OfsWsExtended, Protocol.OfsWsFapland, Protocol.OfsWs]);
                await using var listener = await FunlinkHub.StartAsync(options, _ => RefreshOffers());
                hub = listener;
                RefreshOffers();
                await Task.Delay(-1, token);
            }
            catch (OperationCanceledException) when (token.IsCancellationRequested) { }
            catch (Exception e) { _ = panel.Dispatcher.InvokeAsync(() => { status.Text = e.Message; }); }
        });
    }

    private void RefreshOffers()
    {
        panel.Dispatcher.InvokeAsync(() =>
        {
            if (IsDisposing || hub == null) return;
            offers.Children.Clear();
            foreach (var peer in hub.Peers)
            {
                // Both extended aliases and plain OFS can name the same socket.
                foreach (var endpoint in peer.Usable.Select(s => s.Endpoint).Distinct())
                {
                    var button = new Button { Content = $"Connect to {peer.Name}   ·   {endpoint}", Margin = new Thickness(0, 2, 0, 2) };
                    button.Click += async (_, _) => await Connect(peer, endpoint);
                    offers.Children.Add(button);
                }
            }
            if (session == null)
                status.Text = offers.Children.Count == 0 ? "Waiting for PlayHound or another local OFS app…" : "Ready";
        });
    }

    private bool OtherSourceActive() => AvailableProperties.Any(p =>
        p.EndsWith(StatusSuffix, StringComparison.Ordinal) && !p.Contains('/') &&
        ReadProperty<ConnectionStatus>(p) == ConnectionStatus.Connected);

    private async Task Connect(Peer peer, string endpoint)
    {
        if (session != null || IsDisposing) return;
        if (OtherSourceActive())
        {
            status.Text = "Disconnect the active MFP media source first.";
            return;
        }

        using var stop = CancellationTokenSource.CreateLinkedTokenSource(CancellationToken);
        using var socket = new ClientWebSocket();
        session = stop;
        offers.IsEnabled = false;
        disconnect.IsEnabled = true;
        status.Text = $"Connecting to {peer.Name}…";
        var connected = false;
        var result = "Disconnected";
        try
        {
            using (var timeout = CancellationTokenSource.CreateLinkedTokenSource(stop.Token))
            {
                timeout.CancelAfter(TimeSpan.FromSeconds(6));
                await socket.ConnectAsync(new Uri(endpoint), timeout.Token);
            }
            stop.Token.ThrowIfCancellationRequested();
            if (OtherSourceActive()) throw new InvalidOperationException("Another MFP source is active.");
            connected = true;
            hub.SetState(peer, PeerState.Connected);
            status.Text = $"{peer.Name} · OFS";
            commands = new ConcurrentQueue<string>();
            await Run(socket, endpoint, peer.Name, stop.Token);
        }
        catch (OperationCanceledException) { if (!stop.IsCancellationRequested) result = "Connection timed out"; }
        catch (Exception e) { if (!stop.IsCancellationRequested) result = e.Message; }
        finally
        {
            commands = null;
            stop.Cancel();
            session = null;
            if (connected && !IsDisposing)
            {
                hub.SetState(peer, PeerState.Available);
                if (!OtherSourceActive()) PublishMessage(new MediaResetMessage());
            }
            disconnect.IsEnabled = false;
            offers.IsEnabled = true;
            status.Text = result;
        }
    }

    protected override void OnDispose()
    {
        if (commands != null && !OtherSourceActive()) PublishMessage(new MediaResetMessage());
    }

    protected override void HandleMessage(MediaPlayPauseMessage m) =>
        commands?.Enqueue(Command("change_play", new { playing = m.ShouldBePlaying }));
    protected override void HandleMessage(MediaSeekMessage m) =>
        commands?.Enqueue(Command("change_time", new { time = m.Position.TotalSeconds }));
    protected override void HandleMessage(MediaChangeSpeedMessage m) =>
        commands?.Enqueue(Command("change_playbackspeed", new { speed = m.Speed }));

    private static string Command(string name, object data) =>
        JsonConvert.SerializeObject(new { type = "command", name, data });

    private static Task Send(ClientWebSocket socket, string text, CancellationToken token) =>
        socket.SendAsync(new ArraySegment<byte>(Encoding.UTF8.GetBytes(text)), WebSocketMessageType.Text, true, token);

    private static async Task<JObject> Receive(ClientWebSocket socket, byte[] buffer, CancellationToken token)
    {
        var length = 0;
        while (true)
        {
            var frame = await socket.ReceiveAsync(new ArraySegment<byte>(buffer, length, buffer.Length - length), token)
                                    .ConfigureAwait(false);
            if (frame.MessageType == WebSocketMessageType.Close) return null;
            length += frame.Count;
            if (frame.EndOfMessage)
            {
                if (frame.MessageType != WebSocketMessageType.Text) return new JObject();
                try { return JObject.Parse(Encoding.UTF8.GetString(buffer, 0, length)); }
                catch (JsonException) { return new JObject(); }
            }
            // PlayHound can replay a full video script larger than an extension frame.
            if (length == buffer.Length)
            {
                if (length == ScriptLimit) throw new InvalidOperationException("OFS script exceeds 16 MiB.");
                Array.Resize(ref buffer, length * 2);
            }
        }
    }

    // One writer, one outstanding receive. All host access stays on the view's dispatcher.
    private async Task Run(ClientWebSocket socket, string endpoint, string name, CancellationToken token)
    {
        var update = ScriptUpdateLock();
        await Send(socket, Command("device_hello", new {
            protocol = 1, application = "MultiFunPlayer", version = typeof(PluginBase).Assembly.GetName().Version.ToString(),
            features = update.enter == null ? Array.Empty<string>() : new[] { "funscript_append" }
        }), token);
        var extended = false;
        var buffer = new byte[MessageLimit];
        var incoming = Receive(socket, buffer, token);
        var tick = Task.Delay(100, token);
        string previous = null;
        long sent = 0;
        while (true)
        {
            await Task.WhenAny(incoming, tick);
            token.ThrowIfCancellationRequested();
            if (OtherSourceActive()) throw new InvalidOperationException("Another MFP media source took over.");
            if (incoming.IsCompleted)
            {
                var message = await incoming;
                if (message == null) return;
                if ((string)message["type"] == "event" && message["data"] is JObject data)
                {
                    var eventName = (string)message["name"];
                    if (eventName == "device_hello" && data["protocol"]?.Type == JTokenType.Integer && (double)data["protocol"] >= 1)
                    {
                        extended = true;
                        status.Text = $"{name} · Extended OFS";
                        previous = null;
                    }
                    else if (eventName == "device_set_range" && extended)
                    {
                        await SetRange(data);
                        previous = null;
                    }
                    else if (eventName == "funscript_append" && extended && update.enter != null)
                        Append(data, endpoint, update);
                    else Playback(eventName, data, endpoint);
                }
                incoming = Receive(socket, buffer, token);
            }
            if (tick.IsCompleted || (extended && previous == null))
            {
                tick = Task.Delay(100, token);
                while (commands.TryDequeue(out var command)) await Send(socket, command, token);
                if (!extended) continue;
                var state = Command("device_state", DeviceState());
                if (Encoding.UTF8.GetByteCount(state) > MessageLimit) throw new InvalidOperationException("Device state exceeds 256 KiB.");
                if (state == previous && Environment.TickCount64 - sent < 900) continue;
                await Send(socket, state, token);
                previous = state;
                sent = Environment.TickCount64;
            }
        }
    }

    private static double Number(JToken value) =>
        value?.Type is JTokenType.Float or JTokenType.Integer && double.IsFinite((double)value) ? (double)value : double.NaN;

    // MFP 1.32.1 holds all axis update locks while interpolating. Taking one on the
    // UI thread excludes that reader without publishing a replacement script.
    private static (Action enter, Action exit) ScriptUpdateLock()
    {
        var script = Property(Application.Current.MainWindow?.DataContext, "Script");
        var states = Property(script, "AxisStates");
        var state = (Property(states, "Values") as IEnumerable)?.Cast<object>().FirstOrDefault();
        var enter = state?.GetType().GetMethod("BeginUpdate", Type.EmptyTypes);
        var exit = state?.GetType().GetMethod("EndUpdate", Type.EmptyTypes);
        if (enter?.ReturnType != typeof(void) || exit?.ReturnType != typeof(void)) return default;
        return (enter.CreateDelegate<Action>(state), exit.CreateDelegate<Action>(state));
    }

    private void Append(JObject data, string endpoint, (Action enter, Action exit) update)
    {
        if (data["name"]?.Type != JTokenType.String || data["actions"] is not JArray { Count: > 0 and <= 1000 } actions) return;
        var file = (string)data["name"];
        if (string.IsNullOrWhiteSpace(file)) return;
        if (!file.EndsWith(".funscript", StringComparison.OrdinalIgnoreCase)) file += ".funscript";
        var axes = DeviceAxisUtils.FindAxesMatchingName(file).ToArray();
        if (axes.Length == 0) return;
        var current = ReadProperty<DeviceAxis, IScriptResource>("Axis::Script", axes[0]);
        var existing = current?.Name == file && current.Source == endpoint ? current.Keyframes : null;
        var frames = existing ?? new KeyframeCollection();
        var last = frames.Count == 0 ? -1 : frames[^1].Position;
        var fresh = new List<Keyframe>();
        foreach (var action in actions.OfType<JObject>())
        {
            var time = Number(action["at"]) / 1000;
            var value = Number(action["pos"]);
            if (action["at"]?.Type != JTokenType.Integer || !(time >= 0 && time > last && value >= 0 && value <= 100)) continue;
            fresh.Add(new Keyframe(time, value / 100));
            last = time;
        }
        if (fresh.Count == 0) return;
        update.enter();
        try { foreach (var frame in fresh) frames.Add(frame); }
        finally { update.exit(); }
        if (existing == null)
            PublishMessage(new ChangeScriptMessage(axes, new ScriptResource(file, endpoint, frames, null, null)));
    }

    private void Playback(string name, JObject data, string endpoint)
    {
        switch (name)
        {
            case "project_change":
                PublishMessage(new MediaResetMessage());
                break;
            case "media_change":
                if (data["path"]?.Type == JTokenType.String && !string.IsNullOrWhiteSpace((string)data["path"]))
                    PublishMessage(new MediaPathChangedMessage((string)data["path"], ReloadScripts: false));
                else PublishMessage(new MediaResetMessage());
                break;
            case "play_change" when data["playing"]?.Type == JTokenType.Boolean:
                PublishMessage(new MediaPlayingChangedMessage((bool)data["playing"]));
                break;
            case "time_change" when Number(data["time"]) is >= 0 and < 922337203685:
                PublishMessage(new MediaPositionChangedMessage(TimeSpan.FromSeconds((double)data["time"])));
                break;
            case "duration_change" when Number(data["duration"]) is >= 0 and < 922337203685:
                PublishMessage(new MediaDurationChangedMessage(TimeSpan.FromSeconds((double)data["duration"])));
                break;
            case "playbackspeed_change" when Number(data["speed"]) > 0:
                PublishMessage(new MediaSpeedChangedMessage((double)data["speed"]));
                break;
            case "funscript_remove":
            case "funscript_change":
                if (data["name"]?.Type != JTokenType.String || string.IsNullOrWhiteSpace((string)data["name"])) return;
                var file = (string)data["name"];
                if (!file.EndsWith(".funscript", StringComparison.OrdinalIgnoreCase)) file += ".funscript";
                var axes = DeviceAxisUtils.FindAxesMatchingName(file);
                IScriptResource script = null;
                if (name == "funscript_change")
                {
                    if (data["funscript"] is not JObject json) return;
                    var parsed = FunscriptReader.Default.FromText(file, endpoint, json.ToString(Formatting.None));
                    if (!parsed.IsSuccess) return;
                    if (parsed.IsMultiAxis) { PublishMessage(new ChangeScriptMessage(parsed.Resources)); return; }
                    script = parsed.Resource;
                }
                PublishMessage(new ChangeScriptMessage(axes, script));
                break;
        }
    }

    private IEnumerable<string> Outputs() => AvailableProperties
        .Where(p => p.EndsWith(RangeSuffix, StringComparison.Ordinal))
        .Select(p => p[..^RangeSuffix.Length]).Take(64);

    private double Bound(string id, DeviceAxis axis, string bound) =>
        ReadProperty<DeviceAxis, double>($"{id}::Axis::Range::{bound}", axis);

    private async Task SetRange(JObject data)
    {
        var min = Number(data["minimum"]);
        var max = Number(data["maximum"]);
        if (!(0 <= min && min < max && max <= 1) || data["output"]?.Type != JTokenType.String ||
            data["axis"]?.Type != JTokenType.String) return;
        var id = (string)data["output"];
        var axis = DeviceAxis.All.Take(64).FirstOrDefault(a => a.Name == (string)data["axis"]);
        if (axis == null || !Outputs().Contains(id)) return;
        // MFP clamps each slider against its opposite. Move the far bound first for disjoint ranges.
        ValueTask Set(string bound, double value) =>
            InvokeActionAsync($"{id}::Axis::Range::{bound}::Set", axis, value, invokeDirectly: true);
        if (min >= Bound(id, axis, "Maximum") - 0.01)
        {
            await Set("Maximum", max);
            await Set("Minimum", min);
        }
        else
        {
            await Set("Minimum", min);
            await Set("Maximum", max);
        }
    }

    // MFP 1.32.1 exposes range properties but no shortcut property for Enabled.
    private static object Property(object target, string name) => target?.GetType().GetProperty(name)?.GetValue(target);

    private object DeviceState()
    {
        var axes = DeviceAxis.All.Take(64).ToArray();
        var root = Application.Current.MainWindow?.DataContext;
        var targets = (Property(Property(root, "OutputTarget"), "Items") as IEnumerable)?.Cast<object>().ToArray();
        object Output(string id)
        {
            var target = targets?.FirstOrDefault(t => (string)Property(t, "Identifier") == id);
            var settings = Property(target, "AxisSettings") as IDictionary;
            var source = Property(target, "SourceAxis") as DeviceAxis;
            return new {
                id, kind = id.Split('/')[0], detail = id,
                status = ReadProperty<ConnectionStatus>(id + StatusSuffix).ToString().ToLowerInvariant(),
                error = (string)null, rate = (double?)null,
                axes = axes.Select(a => new {
                    axis = a.Name, enabled = (source == null || a == source) && Property(settings?[a], "Enabled") is true,
                    minimum = Bound(id, a, "Minimum"), maximum = Bound(id, a, "Maximum")
                })
            };
        }
        double? Seconds(string key) => ReadProperty<double>(key) is var n && double.IsFinite(n) && n >= 0 ? n : null;
        return new {
            outputs = Outputs().Select(Output),
            axes = axes.Select(a => new {
                axis = a.Name, name = a.FriendlyName,
                script = ReadProperty<DeviceAxis, IScriptResource>("Axis::Script", a)?.Name,
                motionProvider = ReadProperty<DeviceAxis, string>("Axis::MotionProvider", a),
                link = ReadProperty<DeviceAxis, DeviceAxis>("Axis::LinkAxis", a)?.Name,
                syncing = ReadProperty<DeviceAxis, double>("Axis::SyncTime", a) > 0
            }),
            playback = new {
                media = ReadProperty<MediaResourceInfo>("Media::Resource")?.Name,
                playing = ReadProperty<bool>("Media::PlayPause"), position = Seconds("Media::Position") ?? 0,
                duration = Seconds("Media::Duration"), speed = Seconds("Media::Speed") ?? 1
            }
        };
    }
}
