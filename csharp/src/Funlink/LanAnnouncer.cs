// SPDX-License-Identifier: LGPL-3.0-or-later

using System.Net;
using System.Net.Sockets;
using System.Text.Json;

namespace Funlink;

/// <summary>The local network side of a peer: an mDNS responder and the beacon for one record.</summary>
internal sealed class LanAnnouncer : IDisposable
{
    /// <summary>A record ready to send, encoded for both transports.</summary>
    internal sealed record Encoded(Announcement Record, IReadOnlyList<byte[]> Txt, byte[] Beacon);

    private readonly string _session;
    private readonly Action<JsonElement> _onStatus;
    private readonly IReadOnlyList<IPAddress> _interfaces = Lan.Interfaces();
    private readonly int _beaconPort = Lan.BeaconPort();
    private readonly int _mdnsPort = Lan.MdnsPort();
    private readonly Socket? _beaconBound;
    private readonly Socket? _mdns;
    private readonly Socket _sender;
    private readonly CancellationTokenSource _stop = new();
    private readonly Timer _repeat;
    private readonly Dictionary<IPAddress, long> _answered = [];
    // The hubs answered directly, such as one on this machine over loopback; they hear the bye the same way.
    private readonly List<IPEndPoint> _asked = [];
    private readonly object _lock = new();
    private Encoded _record;
    private bool _mdnsPending = true;
    private bool _mdnsAnswerScheduled;
    private bool _closed;

    /// <summary>Encodes a validated announcement for the local network.</summary>
    /// <exception cref="FunlinkException">The record has no network service or does not fit in 1200 bytes.</exception>
    public static Encoded Encode(Announcement announcement, string session)
    {
        var record = Lan.ForLan(announcement);
        return new Encoded(record, Mdns.ToTxt(record, session), Beacon.AnnounceDatagram(record, session));
    }

    /// <param name="record">The first record, from <see cref="Encode"/>.</param>
    /// <param name="session">The peer's session.</param>
    /// <param name="onStatus">Called with each hub <c>status</c> datagram meant for this peer.</param>
    public LanAnnouncer(Encoded record, string session, Action<JsonElement> onStatus)
    {
        _record = record;
        _session = session;
        _onStatus = onStatus;
        _sender = Lan.Sender();
        _beaconBound = Lan.Bind(_beaconPort, Lan.BeaconGroup, _interfaces);
        _mdns = Lan.Bind(_mdnsPort, Lan.MdnsGroup, _interfaces);
        if (_mdns is not null) _mdns.SetSocketOption(SocketOptionLevel.IP, SocketOptionName.MulticastTimeToLive, 255);
        _ = Lan.ReceiveAsync(_sender, OnBeacon, _stop.Token);
        if (_beaconBound is not null) _ = Lan.ReceiveAsync(_beaconBound, OnBeacon, _stop.Token);
        if (_mdns is not null) _ = Lan.ReceiveAsync(_mdns, OnMdns, _stop.Token);
        _repeat = new Timer(_ => SendMdns(goodbye: false), null, TimeSpan.FromSeconds(1), Timeout.InfiniteTimeSpan);
    }

    /// <summary>Replaces the record. The next <see cref="Round"/> announces it on both transports.</summary>
    public void Set(Encoded record)
    {
        lock (_lock)
        {
            _record = record;
            _mdnsPending = true;
        }
    }

    /// <summary>Sends the beacon announce, and the DNS-SD records when they are new.</summary>
    public void Round()
    {
        byte[] beacon;
        bool mdns;
        lock (_lock)
        {
            if (_closed) return;
            beacon = _record.Beacon;
            mdns = _mdnsPending;
            _mdnsPending = false;
        }
        // The beacon goes first: it carries ext, and hubs ignore a second record that follows within 200 ms.
        SendBeacon(beacon);
        if (mdns) SendMdns(goodbye: false);
    }

    /// <summary>Sends the DNS-SD goodbye and the beacon bye, then stops.</summary>
    public void Dispose()
    {
        Encoded record;
        lock (_lock)
        {
            if (_closed) return;
            record = _record;
        }
        _repeat.Dispose();
        SendMdns(goodbye: true);
        var bye = Beacon.ByeDatagram(record.Record.Id, _session);
        SendBeacon(bye);
        IPEndPoint[] asked;
        lock (_lock) asked = [.. _asked];
        foreach (var hub in asked) Lan.Send(_sender, bye, hub);
        lock (_lock) _closed = true;
        _stop.Cancel();
        _sender.Dispose();
        _beaconBound?.Dispose();
        _mdns?.Dispose();
        _stop.Dispose();
    }

    private void SendBeacon(byte[] data)
    {
        Lan.SendMulticast(_sender, data, Lan.BeaconGroup, _beaconPort, _interfaces);
        Lan.Send(_sender, data, new IPEndPoint(IPAddress.Broadcast, _beaconPort));
    }

    private void SendMdns(bool goodbye)
    {
        if (_mdns is null) return;
        Encoded record;
        lock (_lock)
        {
            if (_closed) return;
            record = _record;
        }
        var addresses = _interfaces.Where(address => !IPAddress.IsLoopback(address)).ToArray();
        var data = Mdns.Response(record.Record, _session, record.Txt, addresses.Length > 0 ? addresses : [IPAddress.Loopback], goodbye);
        Lan.SendMulticast(_mdns, data, Lan.MdnsGroup, _mdnsPort, _interfaces);
    }

    private void OnBeacon(byte[] data, IPEndPoint source)
    {
        if (Beacon.Parse(data) is not var (type, document)) return;
        using var owned = document;
        var root = document.RootElement;
        if (type == Beacon.Status)
        {
            if (Field(root, "id") == _record.Record.Id && Field(root, "session") == _session) _onStatus(root);
            return;
        }
        if (type != Beacon.Query) return;
        var now = Environment.TickCount64;
        lock (_lock)
        {
            if (_closed || (_answered.TryGetValue(source.Address, out var last) && now - last < 1000)) return;
            _answered[source.Address] = now;
            if (_answered.Count > 256)
            {
                foreach (var (address, at) in _answered.ToArray()) if (now - at >= 1000) _answered.Remove(address);
            }
        }
        _ = AnswerAsync(source);
    }

    private async Task AnswerAsync(IPEndPoint source)
    {
        try
        {
            await Task.Delay(Lan.AnswerDelay(), _stop.Token).ConfigureAwait(false);
        }
        catch (Exception e) when (e is OperationCanceledException or ObjectDisposedException)
        {
            return;
        }
        byte[] beacon;
        lock (_lock)
        {
            if (_closed) return;
            beacon = _record.Beacon;
            if (!_asked.Contains(source))
            {
                if (_asked.Count >= 64) _asked.RemoveAt(0);
                _asked.Add(source);
            }
        }
        Lan.Send(_sender, beacon, source);
    }

    private void OnMdns(byte[] data, IPEndPoint source)
    {
        if (DnsMessage.Decode(data) is not { } query) return;
        Encoded record;
        lock (_lock)
        {
            record = _record;
            if (_closed || _mdnsAnswerScheduled || !Mdns.Asks(query, Mdns.InstanceName(record.Record.Name, _session))) return;
            // Queries that arrive while an answer waits share that answer.
            _mdnsAnswerScheduled = true;
        }
        _ = AnswerMdnsAsync();
    }

    private async Task AnswerMdnsAsync()
    {
        try
        {
            await Task.Delay(Lan.AnswerDelay(), _stop.Token).ConfigureAwait(false);
        }
        catch (Exception e) when (e is OperationCanceledException or ObjectDisposedException)
        {
            return;
        }
        lock (_lock) _mdnsAnswerScheduled = false;
        SendMdns(goodbye: false);
    }

    private static string? Field(JsonElement value, string property) =>
        value.TryGetProperty(property, out var field) && field.ValueKind == JsonValueKind.String ? field.GetString() : null;
}
