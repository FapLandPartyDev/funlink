// SPDX-License-Identifier: LGPL-3.0-or-later

using System.Text.Json;
using System.Text.Json.Serialization;

namespace Funlink;

/// <summary>
/// A registered protocol, or one of your own from <see cref="Custom"/>. Strings never turn into
/// protocols by themselves, so a misspelled name cannot slip in.
/// </summary>
[JsonConverter(typeof(ProtocolConverter))]
public readonly record struct Protocol
{
    private static readonly Dictionary<string, string[]> Schemes = new()
    {
        ["ofs-ws"] = ["ws", "wss"],
        ["ofs-ws-extended"] = ["ws", "wss"],
        ["ofs-ws-fapland"] = ["ws", "wss"],
        ["buttplug-ws"] = ["ws", "wss"],
        ["vlc-http"] = ["http"],
        ["mpc-http"] = ["http"],
        ["whirligig-tcp"] = ["tcp"],
        ["tcode-ws"] = ["ws", "wss"],
        ["tcode-tcp"] = ["tcp"],
        ["tcode-udp"] = ["udp"],
        ["edi"] = ["http"],
        ["mpv-ipc"] = ["unix"],
        ["tcode-serial"] = ["serial"],
    };

    internal Protocol(string value) => Value = value;

    /// <summary>The name on the wire, such as <c>ofs-ws</c>.</summary>
    public string Value { get; }

    /// <summary>OpenFunscripter WebSocket API (<c>ws</c>, <c>wss</c>).</summary>
    public static Protocol OfsWs { get; } = new("ofs-ws");
    /// <summary>OpenFunscripter WebSocket API with device state and range edits (<c>ws</c>, <c>wss</c>).</summary>
    public static Protocol OfsWsExtended { get; } = new("ofs-ws-extended");
    /// <summary>Alias of <see cref="OfsWsExtended"/> that FapLand announces (<c>ws</c>, <c>wss</c>).</summary>
    public static Protocol OfsWsFapland { get; } = new("ofs-ws-fapland");
    /// <summary>Buttplug protocol server, such as Intiface (<c>ws</c>, <c>wss</c>).</summary>
    public static Protocol ButtplugWs { get; } = new("buttplug-ws");
    /// <summary>VLC HTTP interface (<c>http</c>).</summary>
    public static Protocol VlcHttp { get; } = new("vlc-http");
    /// <summary>MPC-HC web interface (<c>http</c>).</summary>
    public static Protocol MpcHttp { get; } = new("mpc-http");
    /// <summary>Whirligig timecode server (<c>tcp</c>).</summary>
    public static Protocol WhirligigTcp { get; } = new("whirligig-tcp");
    /// <summary>TCode device over WebSocket (<c>ws</c>, <c>wss</c>).</summary>
    public static Protocol TcodeWs { get; } = new("tcode-ws");
    /// <summary>TCode device over TCP (<c>tcp</c>).</summary>
    public static Protocol TcodeTcp { get; } = new("tcode-tcp");
    /// <summary>TCode device over UDP (<c>udp</c>).</summary>
    public static Protocol TcodeUdp { get; } = new("tcode-udp");
    /// <summary>A game that expects an EDI server at the endpoint (<c>http</c>).</summary>
    public static Protocol Edi { get; } = new("edi");
    /// <summary>An mpv player's JSON IPC socket (<c>unix</c>).</summary>
    public static Protocol MpvIpc { get; } = new("mpv-ipc");
    /// <summary>A TCode device on a serial port of this machine (<c>serial</c>).</summary>
    public static Protocol TcodeSerial { get; } = new("tcode-serial");

    /// <summary>Every protocol in the Funlink registry.</summary>
    public static IReadOnlyList<Protocol> Registered { get; } = Schemes.Keys.Select(name => new Protocol(name)).ToArray();

    /// <summary>
    /// Names an unregistered protocol <c>x-&lt;vendor&gt;-&lt;name&gt;</c>. Use it only for a protocol of your own
    /// that the registry does not list; hubs only connect to it if they support the same name.
    /// </summary>
    /// <param name="vendor">Lowercase letters and digits, such as <c>acme</c>.</param>
    /// <param name="name">Lowercase words joined by <c>-</c>, such as <c>sync-ws</c>.</param>
    /// <exception cref="FunlinkException">A part has another form, or the whole name exceeds 64 characters.</exception>
    public static Protocol Custom(string vendor, string name)
    {
        if (!Validation.IsWord(vendor)) throw new FunlinkException(FunlinkErrorCode.InvalidAnnounce, "vendor must be lowercase letters and digits");
        var protocol = new Protocol($"x-{vendor}-{name}");
        if (!Validation.IsProtocolName(protocol.Value) || name.StartsWith('-'))
        {
            throw new FunlinkException(FunlinkErrorCode.InvalidAnnounce, "name must be lowercase words joined by -, and the whole name at most 64 characters");
        }
        return protocol;
    }

    /// <summary>Whether this protocol is in the registry.</summary>
    public bool IsRegistered => Value is not null && Schemes.ContainsKey(Value);

    internal IReadOnlyList<string>? EndpointSchemes => Value is not null && Schemes.TryGetValue(Value, out var schemes) ? schemes : null;

    /// <inheritdoc />
    public override string ToString() => Value ?? "";
}

internal sealed class ProtocolConverter : JsonConverter<Protocol>
{
    public override Protocol Read(ref Utf8JsonReader reader, Type typeToConvert, JsonSerializerOptions options) =>
        new(reader.GetString() ?? throw new JsonException("protocol must be a string"));

    public override void Write(Utf8JsonWriter writer, Protocol value, JsonSerializerOptions options) => writer.WriteStringValue(value.Value);
}

/// <summary>One endpoint that a peer offers.</summary>
/// <param name="Protocol">The protocol spoken at the endpoint.</param>
/// <param name="Endpoint">Absolute URL on a loopback host, such as <c>ws://127.0.0.1:8080/ofs</c>.</param>
public sealed record Service(Protocol Protocol, string Endpoint)
{
    /// <summary>Up to 16 optional capabilities.</summary>
    public IReadOnlyList<string>? Features { get; init; }
}

/// <summary>What a peer tells hubs about itself. The library adds the session.</summary>
/// <param name="Id">Stable for one installation: 1 to 64 characters from <c>A-Z a-z 0-9 . _ -</c>.</param>
/// <param name="Name">Display name, 1 to 64 characters.</param>
/// <param name="Services">1 to 8 services.</param>
public record Announcement(string Id, string Name, IReadOnlyList<Service> Services)
{
    /// <summary>Display version, up to 32 characters.</summary>
    public string? Version { get; init; }

    /// <summary><c>data:image/png;base64,...</c>, at most 64 KiB.</summary>
    public string? Icon { get; init; }

    /// <summary>Application data under reverse domain keys such as <c>org.example</c>.</summary>
    public IReadOnlyDictionary<string, JsonElement>? Ext { get; init; }
}

/// <summary>What a hub thinks of a peer.</summary>
public enum PeerState
{
    /// <summary>The hub knows the peer and may offer it to the user.</summary>
    Available,
    /// <summary>The hub is connected to one of the peer's services.</summary>
    Connected,
    /// <summary>The user declined for this session.</summary>
    Dismissed,
    /// <summary>The hub cannot use any of the announced services.</summary>
    Unsupported,
}

/// <summary>Who a hub is.</summary>
public sealed record HubInfo(string Id, string Name, string? Version = null);

/// <summary>A hub's answer to an announce.</summary>
public sealed record HubStatus(HubInfo Hub, IReadOnlyList<Protocol> Supported, PeerState State);

/// <summary>Why a Funlink operation failed. Matches the <c>code</c> on the wire.</summary>
public enum FunlinkErrorCode
{
    /// <summary><c>invalid_announce</c>: the record does not follow the specification.</summary>
    InvalidAnnounce,
    /// <summary><c>forbidden</c>: the Host or Origin header, or the calling user, was rejected.</summary>
    Forbidden,
    /// <summary><c>not_found</c>: unknown path.</summary>
    NotFound,
    /// <summary><c>too_large</c>: the body exceeds 96 KiB.</summary>
    TooLarge,
    /// <summary><c>rate_limited</c>: announces too frequent, or too many peers.</summary>
    RateLimited,
    /// <summary><c>no_port</c>: every Funlink port is taken.</summary>
    NoPort,
}

/// <summary>A Funlink rule was broken.</summary>
public sealed class FunlinkException(FunlinkErrorCode code, string message) : Exception(message)
{
    /// <summary>What went wrong.</summary>
    public FunlinkErrorCode Code { get; } = code;
}
