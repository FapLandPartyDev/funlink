// SPDX-License-Identifier: LGPL-3.0-or-later

using System.Net;
using System.Text.Json;
using System.Text.Json.Serialization;
using System.Text.RegularExpressions;

namespace Funlink;

internal sealed record WireRecord(
    string Id,
    string Session,
    string Name,
    string? Version,
    string? Icon,
    IReadOnlyList<Service> Services,
    IReadOnlyDictionary<string, JsonElement>? Ext)
{
    public WireRecord(Announcement a, string session) : this(a.Id, session, a.Name, a.Version, a.Icon, a.Services, a.Ext) { }
}

internal sealed record WireReply(HubInfo Hub, IReadOnlyList<Protocol> Supported, string State);

internal sealed record WireError(string Code, string Message);

internal sealed record WireBye(string Id, string Session);

[JsonSourceGenerationOptions(PropertyNamingPolicy = JsonKnownNamingPolicy.CamelCase, DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull)]
[JsonSerializable(typeof(WireRecord))]
[JsonSerializable(typeof(WireReply))]
[JsonSerializable(typeof(WireError))]
[JsonSerializable(typeof(WireBye))]
internal sealed partial class WireContext : JsonSerializerContext;

internal static partial class Validation
{
    public const int MaxBody = 96 * 1024;
    private const int MaxIcon = 64 * 1024;

    [GeneratedRegex("^[A-Za-z0-9._-]{1,64}$")]
    private static partial Regex IdPattern();

    [GeneratedRegex("^[A-Za-z0-9]{8,32}$")]
    private static partial Regex SessionPattern();

    [GeneratedRegex("^[a-z0-9]+(?:-[a-z0-9]+)*$")]
    private static partial Regex ProtocolPattern();

    [GeneratedRegex("^[a-z0-9]+$")]
    private static partial Regex WordPattern();

    [GeneratedRegex("^x-[a-z0-9]+-[a-z0-9]+(?:-[a-z0-9]+)*$")]
    private static partial Regex CustomPattern();

    [GeneratedRegex(@"^[a-z0-9-]+(\.[a-z0-9-]+)+$", RegexOptions.IgnoreCase)]
    private static partial Regex ExtKeyPattern();

    [GeneratedRegex(@"^127(?:\.\d{1,3}){3}$")]
    private static partial Regex Ipv4LoopbackPattern();

    public static IReadOnlyList<int> DefaultPorts { get; } = Enumerable.Range(37420, 10).ToArray();

    /// <summary><c>FUNLINK_PORT</c> when set, otherwise the default ports.</summary>
    public static IReadOnlyList<int> Ports()
    {
        var raw = Environment.GetEnvironmentVariable("FUNLINK_PORT");
        return int.TryParse(raw, out var port) && port is > 0 and < 65536 ? [port] : DefaultPorts;
    }

    public static string NewSession() => Guid.NewGuid().ToString("N");

    public static bool IsWord(string? value) => value is not null && WordPattern().IsMatch(value);

    public static bool IsProtocolName(string? value) => value is { Length: <= 64 } && ProtocolPattern().IsMatch(value);

    public static string Wire(PeerState state) => state switch
    {
        PeerState.Connected => "connected",
        PeerState.Dismissed => "dismissed",
        PeerState.Unsupported => "unsupported",
        _ => "available",
    };

    public static PeerState ParseState(string? value) => value switch
    {
        "connected" => PeerState.Connected,
        "dismissed" => PeerState.Dismissed,
        "unsupported" => PeerState.Unsupported,
        _ => PeerState.Available,
    };

    public static string Wire(FunlinkErrorCode code) => code switch
    {
        FunlinkErrorCode.InvalidAnnounce => "invalid_announce",
        FunlinkErrorCode.Forbidden => "forbidden",
        FunlinkErrorCode.NotFound => "not_found",
        FunlinkErrorCode.TooLarge => "too_large",
        FunlinkErrorCode.RateLimited => "rate_limited",
        _ => "no_port",
    };

    private static FunlinkException Invalid(string message) => new(FunlinkErrorCode.InvalidAnnounce, message);

    private static bool IsText(string? value, int min, int max)
    {
        if (value is null) return false;
        var length = value.EnumerateRunes().Count();
        return length >= min && length <= max;
    }

    private static bool IsLoopback(string host) =>
        host == "[::1]" || (Ipv4LoopbackPattern().IsMatch(host) && host.Split('.').All(octet => int.Parse(octet) <= 255));

    /// <summary>
    /// Checks an announcement against Funlink v1 and returns a copy without shared mutable state. With
    /// <paramref name="lanSource"/>, it is a local network record: the icon and services without a network socket are
    /// dropped, and every endpoint host is replaced with the source instead of being checked.
    /// </summary>
    public static Announcement Check(Announcement a, string? session, bool requireSession, IPAddress? lanSource = null)
    {
        if (lanSource is not null && a.Services is not null) a = a with { Icon = null, Services = Lan.WithHosts(a.Services, Lan.HostText(lanSource)) };
        if (a.Id is null || !IdPattern().IsMatch(a.Id)) throw Invalid("id must be 1 to 64 characters from A-Z a-z 0-9 . _ -");
        if (requireSession && (session is null || !SessionPattern().IsMatch(session)))
        {
            throw Invalid("session must be 8 to 32 characters from A-Z a-z 0-9");
        }
        if (!IsText(a.Name, 1, 64)) throw Invalid("name must be 1 to 64 characters");
        if (a.Version is not null && !IsText(a.Version, 0, 32)) throw Invalid("version must be up to 32 characters");
        if (a.Icon is not null && (!a.Icon.StartsWith("data:image/png;base64,", StringComparison.Ordinal) || a.Icon.Length > MaxIcon))
        {
            throw Invalid("icon must be a data:image/png;base64 URI of at most 64 KiB");
        }
        if (a.Services is null || a.Services.Count is < 1 or > 8) throw Invalid("services must hold 1 to 8 services");
        if (a.Ext is not null && !a.Ext.Keys.All(key => ExtKeyPattern().IsMatch(key)))
        {
            throw Invalid("ext keys must be reverse domain names such as org.example");
        }
        return a with
        {
            Services = a.Services.Select((service, i) => CheckService(service, $"services[{i}]", outgoing: !requireSession, lan: lanSource is not null)).ToArray(),
            Ext = a.Ext?.ToDictionary(pair => pair.Key, pair => pair.Value.Clone()),
        };
    }

    private static Service CheckService(Service? service, string at, bool outgoing, bool lan)
    {
        if (service is null) throw Invalid($"{at} must be an object");
        if (!IsProtocolName(service.Protocol.Value)) throw Invalid($"{at}.protocol must be a protocol name");
        // Received records may name protocols from newer registries; our own may not.
        if (outgoing && !service.Protocol.IsRegistered && !CustomPattern().IsMatch(service.Protocol.Value!))
        {
            throw Invalid($"{at}.protocol {service.Protocol.Value} is not registered; name your own with Protocol.Custom");
        }
        if (service.Endpoint is null) throw Invalid($"{at}.endpoint must be a URL");
        if (!Uri.TryCreate(service.Endpoint, UriKind.Absolute, out var url)) throw Invalid($"{at}.endpoint must be an absolute URL");
        if (!lan && !IsLoopback(url.Host)) throw Invalid($"{at}.endpoint must use a loopback host");
        if (service.Protocol.EndpointSchemes is { } schemes && !schemes.Contains(url.Scheme))
        {
            throw Invalid($"{at}.endpoint must use {string.Join(" or ", schemes)} for {service.Protocol.Value}");
        }
        if (service.Features is { } features && (features.Count > 16 || !features.All(f => IsText(f, 1, 64))))
        {
            throw Invalid($"{at}.features must be up to 16 strings");
        }
        return service with { Features = service.Features?.ToArray() };
    }

    /// <summary>Reads a record from JSON. Wrong types fail with the same messages as <see cref="Check"/>.</summary>
    public static (Announcement Announcement, string Session) ParseRecord(JsonElement value, IPAddress? lanSource = null)
    {
        if (value.ValueKind != JsonValueKind.Object) throw Invalid("the record must be an object");
        var session = Text(value, "session");
        var announcement = new Announcement(Text(value, "id")!, Text(value, "name")!, Services(value)!)
        {
            Version = Text(value, "version", "version must be up to 32 characters"),
            Icon = Text(value, "icon", "icon must be a data:image/png;base64 URI of at most 64 KiB"),
            Ext = Ext(value),
        };
        return (Check(announcement, session, requireSession: true, lanSource), session!);
    }

    // Wrong types become values that Check rejects with the matching message.
    private static Service[]? Services(JsonElement record)
    {
        if (!record.TryGetProperty("services", out var raw) || raw.ValueKind != JsonValueKind.Array) return null;
        return raw.EnumerateArray().Select(value =>
        {
            if (value.ValueKind != JsonValueKind.Object) return null!;
            var protocol = Text(value, "protocol");
            IReadOnlyList<string>? features = null;
            if (value.TryGetProperty("features", out var list))
            {
                features = list.ValueKind == JsonValueKind.Array
                    ? list.EnumerateArray().Select(f => f.ValueKind == JsonValueKind.String ? f.GetString()! : null!).ToArray()
                    : [null!];
            }
            return new Service(protocol is null ? default : new Protocol(protocol), Text(value, "endpoint")!) { Features = features };
        }).ToArray();
    }

    private static Dictionary<string, JsonElement>? Ext(JsonElement record)
    {
        if (!record.TryGetProperty("ext", out var raw)) return null;
        // The empty key is never valid, so it stands in for an ext that is not an object.
        return raw.ValueKind == JsonValueKind.Object ? raw.EnumerateObject().ToDictionary(p => p.Name, p => p.Value) : new() { [""] = raw };
    }

    private static string? Text(JsonElement value, string property, string? message = null)
    {
        if (!value.TryGetProperty(property, out var field)) return null;
        if (field.ValueKind == JsonValueKind.String) return field.GetString();
        return message is null ? null : throw Invalid(message);
    }
}
