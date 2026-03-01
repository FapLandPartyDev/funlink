// SPDX-License-Identifier: LGPL-3.0-or-later

using System.Text.Encodings.Web;
using System.Text.Json;

namespace Funlink;

/// <summary>The Funlink beacon: JSON datagrams on UDP port 37420.</summary>
internal static class Beacon
{
    public const string Announce = "announce";
    public const string Bye = "bye";
    public const string Query = "query";
    public const string Status = "status";

    /// <summary>An <c>announce</c> datagram for a local network record.</summary>
    /// <exception cref="FunlinkException">The datagram exceeds 1200 bytes.</exception>
    public static byte[] AnnounceDatagram(Announcement record, string session)
    {
        var data = Write(Announce, writer =>
        {
            writer.WriteString("id", record.Id);
            writer.WriteString("session", session);
            writer.WriteString("name", record.Name);
            if (record.Version is not null) writer.WriteString("version", record.Version);
            writer.WriteStartArray("services");
            foreach (var service in record.Services)
            {
                writer.WriteStartObject();
                writer.WriteString("protocol", service.Protocol.Value);
                writer.WriteString("endpoint", service.Endpoint);
                if (service.Features is { } features)
                {
                    writer.WriteStartArray("features");
                    foreach (var feature in features) writer.WriteStringValue(feature);
                    writer.WriteEndArray();
                }
                writer.WriteEndObject();
            }
            writer.WriteEndArray();
            if (record.Ext is { } ext)
            {
                writer.WriteStartObject("ext");
                foreach (var (key, value) in ext)
                {
                    writer.WritePropertyName(key);
                    value.WriteTo(writer);
                }
                writer.WriteEndObject();
            }
        });
        if (data.Length > Lan.MaxDatagram)
        {
            throw new FunlinkException(FunlinkErrorCode.InvalidAnnounce, "the local network announcement exceeds 1200 bytes");
        }
        return data;
    }

    public static byte[] ByeDatagram(string id, string session) => Write(Bye, writer =>
    {
        writer.WriteString("id", id);
        writer.WriteString("session", session);
    });

    public static byte[] QueryDatagram() => Write(Query, _ => { });

    public static byte[] StatusDatagram(string id, string session, HubInfo hub, IReadOnlyList<Protocol> supported, PeerState state) => Write(Status, writer =>
    {
        writer.WriteString("id", id);
        writer.WriteString("session", session);
        writer.WriteStartObject("hub");
        writer.WriteString("id", hub.Id);
        writer.WriteString("name", hub.Name);
        if (hub.Version is not null) writer.WriteString("version", hub.Version);
        writer.WriteEndObject();
        writer.WriteStartArray("supported");
        foreach (var protocol in supported) writer.WriteStringValue(protocol.Value);
        writer.WriteEndArray();
        writer.WriteString("state", Validation.Wire(state));
    });

    /// <summary>
    /// Reads a beacon datagram. <see langword="null"/> when it exceeds 1200 bytes, is not a JSON object, has another
    /// <c>funlink</c> value or an unknown <c>type</c>.
    /// </summary>
    public static (string Type, JsonDocument Document)? Parse(byte[] data)
    {
        if (data.Length > Lan.MaxDatagram) return null;
        JsonDocument document;
        try
        {
            document = JsonDocument.Parse(data);
        }
        catch (JsonException)
        {
            return null;
        }
        var root = document.RootElement;
        if (root.ValueKind == JsonValueKind.Object
            && root.TryGetProperty("funlink", out var version) && version.ValueKind == JsonValueKind.Number && version.GetDouble() == 1
            && root.TryGetProperty("type", out var type) && type.ValueKind == JsonValueKind.String && type.GetString() is Announce or Bye or Query or Status)
        {
            return (type.GetString()!, document);
        }
        document.Dispose();
        return null;
    }

    private static byte[] Write(string type, Action<Utf8JsonWriter> fields)
    {
        using var stream = new MemoryStream();
        // Unescaped UTF-8 keeps names in other scripts within the 1200 byte limit.
        using (var writer = new Utf8JsonWriter(stream, new JsonWriterOptions { Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping }))
        {
            writer.WriteStartObject();
            writer.WriteNumber("funlink", 1);
            writer.WriteString("type", type);
            fields(writer);
            writer.WriteEndObject();
        }
        return stream.ToArray();
    }
}
