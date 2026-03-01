// SPDX-License-Identifier: LGPL-3.0-or-later

using System.Buffers.Binary;
using System.Net;
using System.Text;

namespace Funlink;

/// <summary>DNS record types that Funlink uses.</summary>
internal enum DnsType : ushort
{
    A = 1,
    Ptr = 12,
    Txt = 16,
    Srv = 33,
    Any = 255,
}

/// <summary>A question of a DNS message.</summary>
internal sealed record DnsQuestion(IReadOnlyList<string> Name, DnsType Type, bool UnicastResponse = false);

/// <summary>
/// A resource record. Exactly the field for its type is set: <see cref="Target"/> for PTR and SRV,
/// <see cref="Text"/> for TXT, <see cref="Address"/> for A, <see cref="Raw"/> for anything else.
/// </summary>
internal sealed record DnsRecord(IReadOnlyList<string> Name, DnsType Type, uint Ttl)
{
    /// <summary>The mDNS cache flush bit, set on records that only one host owns.</summary>
    public bool CacheFlush { get; init; }
    public IReadOnlyList<string>? Target { get; init; }
    public ushort Port { get; init; }
    public IReadOnlyList<byte[]>? Text { get; init; }
    public IPAddress? Address { get; init; }
    public byte[]? Raw { get; init; }
}

/// <summary>A DNS message, as far as multicast DNS service discovery needs it. Only class IN is used.</summary>
internal sealed class DnsMessage
{
    private const ushort ClassIn = 1;
    private const int MaxName = 255;

    public ushort Id { get; init; }
    public ushort Flags { get; init; }
    public List<DnsQuestion> Questions { get; init; } = [];
    public List<DnsRecord> Answers { get; init; } = [];
    public List<DnsRecord> Authorities { get; init; } = [];
    public List<DnsRecord> Additionals { get; init; } = [];

    /// <summary>Whether this is a response rather than a query.</summary>
    public bool IsResponse => (Flags & 0x8000) != 0;

    public IEnumerable<DnsRecord> AllRecords => Answers.Concat(Authorities).Concat(Additionals);

    public static bool SameName(IReadOnlyList<string> a, IReadOnlyList<string> b) =>
        a.Count == b.Count && a.Zip(b).All(pair => string.Equals(pair.First, pair.Second, StringComparison.OrdinalIgnoreCase));

    /// <summary>Encodes the message, compressing repeated name suffixes.</summary>
    public byte[] Encode()
    {
        var writer = new Writer();
        writer.U16(Id);
        writer.U16(Flags);
        writer.U16((ushort)Questions.Count);
        writer.U16((ushort)Answers.Count);
        writer.U16((ushort)Authorities.Count);
        writer.U16((ushort)Additionals.Count);
        foreach (var question in Questions)
        {
            writer.Name(question.Name);
            writer.U16((ushort)question.Type);
            writer.U16((ushort)(ClassIn | (question.UnicastResponse ? 0x8000 : 0)));
        }
        foreach (var record in AllRecords) writer.Record(record);
        return writer.ToArray();
    }

    /// <summary>Decodes a message. <see langword="null"/> when it is malformed.</summary>
    public static DnsMessage? Decode(ReadOnlySpan<byte> data)
    {
        try
        {
            var reader = new Reader(data.ToArray());
            var id = reader.U16();
            var flags = reader.U16();
            int questions = reader.U16(), answers = reader.U16(), authorities = reader.U16(), additionals = reader.U16();
            var message = new DnsMessage { Id = id, Flags = flags };
            for (var i = 0; i < questions; i++)
            {
                var name = reader.Name();
                var type = (DnsType)reader.U16();
                var @class = reader.U16();
                message.Questions.Add(new DnsQuestion(name, type, (@class & 0x8000) != 0));
            }
            for (var i = 0; i < answers; i++) message.Answers.Add(reader.Record());
            for (var i = 0; i < authorities; i++) message.Authorities.Add(reader.Record());
            for (var i = 0; i < additionals; i++) message.Additionals.Add(reader.Record());
            return message;
        }
        catch (FormatException)
        {
            return null;
        }
    }

    private sealed class Writer
    {
        private readonly List<byte> _bytes = [];
        private readonly Dictionary<string, int> _names = [];

        public byte[] ToArray() => [.. _bytes];

        public void U16(ushort value)
        {
            _bytes.Add((byte)(value >> 8));
            _bytes.Add((byte)value);
        }

        private void U32(uint value)
        {
            U16((ushort)(value >> 16));
            U16((ushort)value);
        }

        public void Name(IReadOnlyList<string> labels)
        {
            for (var i = 0; i < labels.Count; i++)
            {
                var suffix = string.Join('\0', labels.Skip(i)).ToLowerInvariant();
                if (_names.TryGetValue(suffix, out var offset))
                {
                    U16((ushort)(0xC000 | offset));
                    return;
                }
                if (_bytes.Count < 0x3FFF) _names[suffix] = _bytes.Count;
                var label = Encoding.UTF8.GetBytes(labels[i]);
                if (label.Length is 0 or > 63) throw new ArgumentException("DNS labels are 1 to 63 bytes");
                _bytes.Add((byte)label.Length);
                _bytes.AddRange(label);
            }
            _bytes.Add(0);
        }

        public void Record(DnsRecord record)
        {
            Name(record.Name);
            U16((ushort)record.Type);
            U16((ushort)(ClassIn | (record.CacheFlush ? 0x8000 : 0)));
            U32(record.Ttl);
            var lengthAt = _bytes.Count;
            U16(0);
            var start = _bytes.Count;
            switch (record.Type)
            {
                case DnsType.Ptr:
                    Name(record.Target!);
                    break;
                case DnsType.Srv:
                    U16(0);
                    U16(0);
                    U16(record.Port);
                    Name(record.Target!);
                    break;
                case DnsType.Txt:
                    foreach (var text in record.Text!)
                    {
                        if (text.Length > 255) throw new ArgumentException("TXT strings are at most 255 bytes");
                        _bytes.Add((byte)text.Length);
                        _bytes.AddRange(text);
                    }
                    if (record.Text!.Count == 0) _bytes.Add(0);
                    break;
                case DnsType.A:
                    _bytes.AddRange(record.Address!.GetAddressBytes());
                    break;
                default:
                    _bytes.AddRange(record.Raw ?? []);
                    break;
            }
            var length = _bytes.Count - start;
            _bytes[lengthAt] = (byte)(length >> 8);
            _bytes[lengthAt + 1] = (byte)length;
        }
    }

    private sealed class Reader(byte[] data)
    {
        private int _at;

        private static FormatException Bad() => new("malformed DNS message");

        private void Need(int count)
        {
            if (_at + count > data.Length) throw Bad();
        }

        public ushort U16()
        {
            Need(2);
            var value = BinaryPrimitives.ReadUInt16BigEndian(data.AsSpan(_at));
            _at += 2;
            return value;
        }

        private uint U32()
        {
            Need(4);
            var value = BinaryPrimitives.ReadUInt32BigEndian(data.AsSpan(_at));
            _at += 4;
            return value;
        }

        public IReadOnlyList<string> Name()
        {
            var labels = new List<string>();
            var at = _at;
            var jumped = false;
            var length = 0;
            for (var hops = 0; ; hops++)
            {
                if (at >= data.Length || hops > 128) throw Bad();
                int size = data[at];
                if (size == 0)
                {
                    if (!jumped) _at = at + 1;
                    return labels;
                }
                if ((size & 0xC0) == 0xC0)
                {
                    if (at + 1 >= data.Length) throw Bad();
                    var target = ((size & 0x3F) << 8) | data[at + 1];
                    // Pointers only point backwards, which also rules out loops.
                    if (target >= at) throw Bad();
                    if (!jumped) _at = at + 2;
                    jumped = true;
                    at = target;
                    continue;
                }
                if ((size & 0xC0) != 0 || at + 1 + size > data.Length) throw Bad();
                length += size + 1;
                if (length > MaxName) throw Bad();
                labels.Add(Encoding.UTF8.GetString(data, at + 1, size));
                at += 1 + size;
            }
        }

        public DnsRecord Record()
        {
            var name = Name();
            var type = (DnsType)U16();
            var @class = U16();
            var ttl = U32();
            var length = U16();
            Need(length);
            var end = _at + length;
            var record = new DnsRecord(name, type, ttl) { CacheFlush = (@class & 0x8000) != 0 };
            switch (type)
            {
                case DnsType.Ptr:
                    record = record with { Target = Name() };
                    break;
                case DnsType.Srv:
                    U16();
                    U16();
                    var port = U16();
                    record = record with { Port = port, Target = Name() };
                    break;
                case DnsType.Txt:
                    var texts = new List<byte[]>();
                    while (_at < end)
                    {
                        int size = data[_at++];
                        if (_at + size > end) throw Bad();
                        if (size > 0) texts.Add(data.AsSpan(_at, size).ToArray());
                        _at += size;
                    }
                    record = record with { Text = texts };
                    break;
                case DnsType.A when length == 4:
                    record = record with { Address = new IPAddress(data.AsSpan(_at, 4)) };
                    break;
                default:
                    record = record with { Raw = data.AsSpan(_at, length).ToArray() };
                    break;
            }
            if (_at > end) throw Bad();
            _at = end;
            return record;
        }
    }
}

/// <summary>Funlink records over DNS-SD: names, TXT encoding and the messages a peer and a hub send.</summary>
internal static class Mdns
{
    public const uint RecordTtl = 15;
    public const uint AddressTtl = 120;
    private const int MaxInstanceName = 54;

    public static readonly IReadOnlyList<string> ServiceName = ["_funlink", "_udp", "local"];

    /// <summary>The instance name: the display name cut to 54 bytes, a space and the first 8 characters of the session.</summary>
    public static IReadOnlyList<string> InstanceName(string name, string session)
    {
        var bytes = 0;
        var cut = new StringBuilder();
        foreach (var rune in name.EnumerateRunes())
        {
            bytes += rune.Utf8SequenceLength;
            if (bytes > MaxInstanceName) break;
            cut.Append(rune.ToString());
        }
        return [$"{cut} {session[..Math.Min(8, session.Length)]}", .. ServiceName];
    }

    public static IReadOnlyList<string> HostName(string session) => [$"funlink-{session}", "local"];

    /// <summary>The TXT strings of a local network record.</summary>
    /// <exception cref="FunlinkException">A string exceeds 255 bytes, a feature holds a comma, or the TXT data exceeds 1200 bytes.</exception>
    public static IReadOnlyList<byte[]> ToTxt(Announcement record, string session)
    {
        var pairs = new List<(string Key, string Value)> { ("v", "1"), ("id", record.Id), ("s", session), ("n", record.Name) };
        if (record.Version is not null) pairs.Add(("ver", record.Version));
        for (var i = 0; i < record.Services.Count; i++)
        {
            var service = record.Services[i];
            pairs.Add(($"p{i}", $"{service.Protocol.Value} {service.Endpoint}"));
            if (service.Features is { Count: > 0 } features)
            {
                if (features.Any(f => f.Contains(',')))
                {
                    throw new FunlinkException(FunlinkErrorCode.InvalidAnnounce, "features of a local network announcement must not contain commas");
                }
                pairs.Add(($"f{i}", string.Join(',', features)));
            }
        }
        var texts = pairs.Select(pair => Encoding.UTF8.GetBytes($"{pair.Key}={pair.Value}")).ToArray();
        if (texts.Any(text => text.Length > 255))
        {
            throw new FunlinkException(FunlinkErrorCode.InvalidAnnounce, "every DNS-SD TXT entry of a local network announcement must fit in 255 bytes");
        }
        if (texts.Sum(text => text.Length + 1) > Lan.MaxDatagram)
        {
            throw new FunlinkException(FunlinkErrorCode.InvalidAnnounce, "the local network announcement exceeds 1200 bytes over DNS-SD");
        }
        return texts;
    }

    /// <summary>Reads a record from TXT strings, unvalidated. <see langword="null"/> when a required key is missing.</summary>
    public static (Announcement Announcement, string Session)? FromTxt(IReadOnlyList<byte[]> texts)
    {
        if (texts.Sum(text => text.Length + 1) > Lan.MaxDatagram) return null;
        var values = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        foreach (var text in texts)
        {
            var pair = Encoding.UTF8.GetString(text);
            var equals = pair.IndexOf('=');
            // The first occurrence of a key wins, as RFC 6763 requires.
            if (equals > 0) values.TryAdd(pair[..equals], pair[(equals + 1)..]);
        }
        if (!values.TryGetValue("v", out var v) || v != "1") return null;
        if (!values.TryGetValue("id", out var id) || !values.TryGetValue("s", out var session) || !values.TryGetValue("n", out var name)) return null;
        var services = new List<Service>();
        for (var i = 0; i < 8 && values.TryGetValue($"p{i}", out var entry); i++)
        {
            var space = entry.IndexOf(' ');
            if (space <= 0) return null;
            IReadOnlyList<string>? features = values.TryGetValue($"f{i}", out var list) && list.Length > 0 ? list.Split(',') : null;
            services.Add(new Service(new Protocol(entry[..space]), entry[(space + 1)..]) { Features = features });
        }
        values.TryGetValue("ver", out var version);
        return (new Announcement(id, name, services) { Version = version }, session);
    }

    /// <summary>The query a hub sends: PTR records of the Funlink service, with no known answers.</summary>
    public static byte[] Query() => new DnsMessage { Questions = [new DnsQuestion(ServiceName, DnsType.Ptr)] }.Encode();

    /// <summary>A peer's response: the PTR answer with SRV, TXT and A records as additional records.</summary>
    public static byte[] Response(Announcement record, string session, IReadOnlyList<byte[]> txt, IReadOnlyList<IPAddress> addresses, bool goodbye)
    {
        var instance = InstanceName(record.Name, session);
        var host = HostName(session);
        var ttl = goodbye ? 0 : RecordTtl;
        var port = Uri.TryCreate(record.Services[0].Endpoint, UriKind.Absolute, out var url) && url.Port > 0 ? (ushort)url.Port : (ushort)0;
        var message = new DnsMessage
        {
            Flags = 0x8400,
            Answers = [new DnsRecord(ServiceName, DnsType.Ptr, ttl) { Target = instance }],
            Additionals =
            [
                new DnsRecord(instance, DnsType.Srv, ttl) { CacheFlush = true, Port = port, Target = host },
                new DnsRecord(instance, DnsType.Txt, ttl) { CacheFlush = true, Text = txt },
                .. addresses.Select(address => new DnsRecord(host, DnsType.A, goodbye ? 0 : AddressTtl) { CacheFlush = true, Address = address }),
            ],
        };
        return message.Encode();
    }

    /// <summary>Whether a query asks for the Funlink service or for this instance.</summary>
    public static bool Asks(DnsMessage query, IReadOnlyList<string> instance) =>
        !query.IsResponse && query.Questions.Any(q =>
            (DnsMessage.SameName(q.Name, ServiceName) && q.Type is DnsType.Ptr or DnsType.Any)
            || (DnsMessage.SameName(q.Name, instance) && q.Type is DnsType.Srv or DnsType.Txt or DnsType.Any));

    /// <summary>The Funlink instances a response carries, with their TXT strings and whether they say goodbye.</summary>
    public static IEnumerable<(IReadOnlyList<byte[]> Txt, bool Goodbye)> Instances(DnsMessage response)
    {
        if (!response.IsResponse) yield break;
        var records = response.AllRecords.ToArray();
        foreach (var ptr in records.Where(r => r.Type == DnsType.Ptr && DnsMessage.SameName(r.Name, ServiceName) && r.Target is not null))
        {
            var srv = records.FirstOrDefault(r => r.Type == DnsType.Srv && DnsMessage.SameName(r.Name, ptr.Target!));
            var txt = records.FirstOrDefault(r => r.Type == DnsType.Txt && DnsMessage.SameName(r.Name, ptr.Target!) && r.Text is not null);
            if (srv is null || txt is null) continue;
            yield return (txt.Text!, ptr.Ttl == 0 || srv.Ttl == 0 || txt.Ttl == 0);
        }
    }
}
