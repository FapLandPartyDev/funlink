// SPDX-License-Identifier: LGPL-3.0-or-later

using System.Text.Json;

namespace Funlink;

/// <summary>How an <see cref="OfsServer"/> presents itself and where it listens.</summary>
/// <param name="Name">Display name, for Funlink and the <c>device_hello</c> answer.</param>
public sealed record OfsServerOptions(string Name)
{
    /// <summary>Funlink ID, stable for one installation. Seeds the port; required unless <see cref="ManualPort"/> is set, and while <see cref="Announce"/> is on.</summary>
    public string? Id { get; init; }

    /// <summary>Display version, for Funlink and the <c>device_hello</c> answer.</summary>
    public string? Version { get; init; }

    /// <summary>
    /// Only for users who must pin a port; the default derives a stable port from the id
    /// (<see cref="OfsServer.DefaultPortFor"/>). Bound exactly on <c>127.0.0.1</c>; starting fails when it is taken.
    /// </summary>
    public int? ManualPort { get; init; }

    /// <summary>The WebSocket path. Defaults to <c>/ofs</c>.</summary>
    public string Path { get; init; } = "/ofs";

    /// <summary>Announce the socket over Funlink as <c>ofs-ws-extended</c> and <c>ofs-ws</c>. On by default.</summary>
    public bool Announce { get; init; } = true;

    /// <summary>Speak ofs-ws-extended. Off serves plain OFS and announces only <c>ofs-ws</c>. On by default.</summary>
    public bool Extended { get; init; } = true;
}

/// <summary>A device player connected to an <see cref="OfsServer"/>. Snapshots are immutable.</summary>
/// <param name="Id">Assigned by the library, unique per connection.</param>
/// <param name="Application">The player's display name, once it said hello.</param>
/// <param name="Version">The player's display version, once it said hello.</param>
/// <param name="Extended">Whether the player speaks ofs-ws-extended.</param>
/// <param name="Devices">The latest device state the player sent.</param>
public sealed record OfsPlayer(string Id, string? Application, string? Version, bool Extended, DeviceState? Devices)
{
    /// <summary>The optional capabilities from the player's <c>device_hello</c>, such as <c>funscript_append</c>. Empty for earlier hellos.</summary>
    public IReadOnlyList<string> Features { get; init; } = [];
}

/// <summary>A player's devices, axes and playback, from its latest <c>device_state</c>.</summary>
public sealed record DeviceState(IReadOnlyList<DeviceOutput> Outputs, IReadOnlyList<DeviceAxis> Axes, PlaybackState? Playback)
{
    private const int MaxItems = 64;

    internal static DeviceState Parse(JsonElement data)
    {
        // Entries without an ID or axis are dropped, missing fields get defaults, and lists stop at 64 entries.
        var outputs = Items(data, "outputs", "id").Select(o => new DeviceOutput(
            Text(o, "id")!,
            Text(o, "kind") ?? "",
            Text(o, "detail") ?? "",
            Text(o, "status") ?? "disconnected",
            Text(o, "error"),
            Number(o, "rate"),
            Items(o, "axes", "axis").Select(a => new DeviceOutputAxis(
                Text(a, "axis")!, Flag(a, "enabled"), Number(a, "minimum") ?? 0, Number(a, "maximum") ?? 1)).ToArray())).ToArray();
        var axes = Items(data, "axes", "axis").Select(a => new DeviceAxis(
            Text(a, "axis")!, Text(a, "name") ?? Text(a, "axis")!, Text(a, "script"), Text(a, "motionProvider"), Text(a, "link"), Flag(a, "syncing"))).ToArray();
        PlaybackState? playback = null;
        if (data.ValueKind == JsonValueKind.Object && data.TryGetProperty("playback", out var p) && p.ValueKind == JsonValueKind.Object)
        {
            playback = new PlaybackState(Text(p, "media"), Flag(p, "playing"), Number(p, "position") ?? 0, Number(p, "duration"), Number(p, "speed") ?? 1);
        }
        return new DeviceState(outputs, axes, playback);
    }

    private static IEnumerable<JsonElement> Items(JsonElement value, string property, string key) =>
        value.ValueKind == JsonValueKind.Object && value.TryGetProperty(property, out var list) && list.ValueKind == JsonValueKind.Array
            ? list.EnumerateArray().Where(item => item.ValueKind == JsonValueKind.Object && Text(item, key) is not null).Take(MaxItems)
            : [];

    private static string? Text(JsonElement value, string property) =>
        value.TryGetProperty(property, out var field) && field.ValueKind == JsonValueKind.String ? field.GetString() : null;

    private static double? Number(JsonElement value, string property) =>
        value.TryGetProperty(property, out var field) && field.ValueKind == JsonValueKind.Number ? field.GetDouble() : null;

    private static bool Flag(JsonElement value, string property) =>
        value.TryGetProperty(property, out var field) && field.ValueKind == JsonValueKind.True;
}

/// <summary>One device of a player.</summary>
/// <param name="Id">Stable for the session, such as <c>serial:0</c>.</param>
/// <param name="Kind">Display text for the device type.</param>
/// <param name="Detail">Display text for its address.</param>
/// <param name="Status"><c>connected</c>, <c>connecting</c>, <c>disconnecting</c>, <c>disconnected</c>, <c>failed</c>, or a newer value.</param>
/// <param name="Error">Display text while failed.</param>
/// <param name="Rate">Update rate in Hz.</param>
/// <param name="Axes">The TCode axes of this device.</param>
public sealed record DeviceOutput(string Id, string Kind, string Detail, string Status, string? Error, double? Rate, IReadOnlyList<DeviceOutputAxis> Axes);

/// <summary>One axis of a device and its travel range.</summary>
/// <param name="Axis">TCode axis, such as <c>L0</c>.</param>
/// <param name="Enabled">Whether the device drives it.</param>
/// <param name="Minimum">Lower travel bound, a fraction from 0 to 1.</param>
/// <param name="Maximum">Upper travel bound, a fraction from 0 to 1.</param>
public sealed record DeviceOutputAxis(string Axis, bool Enabled, double Minimum, double Maximum);

/// <summary>An axis the player knows.</summary>
/// <param name="Axis">TCode axis, such as <c>L0</c>.</param>
/// <param name="Name">Display name.</param>
/// <param name="Script">The script that drives it.</param>
/// <param name="MotionProvider">The motion provider that drives it.</param>
/// <param name="Link">The axis it follows.</param>
/// <param name="Syncing">Whether it blends back to its script after a seek or media change.</param>
public sealed record DeviceAxis(string Axis, string Name, string? Script, string? MotionProvider, string? Link, bool Syncing);

/// <summary>What the player plays.</summary>
/// <param name="Media">The media it plays.</param>
/// <param name="Playing">Whether it plays.</param>
/// <param name="Position">Position in seconds.</param>
/// <param name="Duration">Duration in seconds.</param>
/// <param name="Speed">Playback speed.</param>
public sealed record PlaybackState(string? Media, bool Playing, double Position, double? Duration, double Speed);

/// <summary>
/// Something a player did. One of <see cref="OfsPlayerConnected"/>, <see cref="OfsPlayerHello"/>,
/// <see cref="OfsDevicesChanged"/>, <see cref="OfsCommand"/> or <see cref="OfsPlayerDisconnected"/>.
/// </summary>
/// <param name="Player">The player's snapshot.</param>
public abstract record OfsEvent(OfsPlayer Player);

/// <summary>A player opened the socket.</summary>
public sealed record OfsPlayerConnected(OfsPlayer Player) : OfsEvent(Player);

/// <summary>A player said hello; the extension is active and its name and version are known.</summary>
public sealed record OfsPlayerHello(OfsPlayer Player) : OfsEvent(Player);

/// <summary>A player sent its device state.</summary>
/// <param name="Player">The player's snapshot.</param>
/// <param name="State">The new state, also in <see cref="OfsPlayer.Devices"/>.</param>
public sealed record OfsDevicesChanged(OfsPlayer Player, DeviceState State) : OfsEvent(Player);

/// <summary>
/// A player sent a command, such as <c>change_play</c>, <c>change_time</c> or <c>change_playbackspeed</c>.
/// The server does not apply it to its own state.
/// </summary>
/// <param name="Player">The player's snapshot.</param>
/// <param name="Name">The command name.</param>
/// <param name="Data">The raw <c>data</c>, or an undefined element when missing.</param>
public sealed record OfsCommand(OfsPlayer Player, string Name, JsonElement Data) : OfsEvent(Player);

/// <summary>A player left.</summary>
public sealed record OfsPlayerDisconnected(OfsPlayer Player) : OfsEvent(Player);
