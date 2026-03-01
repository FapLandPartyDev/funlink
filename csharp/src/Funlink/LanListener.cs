// SPDX-License-Identifier: LGPL-3.0-or-later

using System.Net;
using System.Net.Sockets;
using System.Text.Json;

namespace Funlink;

/// <summary>A validated record heard on the local network.</summary>
/// <param name="Source">The packet's source address, which every endpoint host already names.</param>
/// <param name="Record">The record, without icon.</param>
/// <param name="Session">The record's session.</param>
/// <param name="ReplyTo">Where to send a <c>status</c>, for beacon records; <see langword="null"/> for DNS-SD.</param>
internal sealed record LanHeard(IPAddress Source, Announcement Record, string Session, IPEndPoint? ReplyTo);

/// <summary>The local network side of a hub: listens for DNS-SD responses and beacons, and sends queries.</summary>
internal sealed class LanListener : IDisposable
{
    private static readonly TimeSpan MdnsInterval = TimeSpan.FromSeconds(5);

    private readonly IReadOnlyList<IPAddress> _queryHosts;
    private readonly Action<LanHeard> _onRecord;
    private readonly Action<IPAddress, string, string> _onBye;
    private readonly IReadOnlyList<IPAddress> _interfaces = Lan.Interfaces();
    private readonly int _beaconPort = Lan.BeaconPort();
    private readonly int _mdnsPort = Lan.MdnsPort();
    private readonly Socket? _beaconBound;
    private readonly Socket? _mdns;
    private readonly Socket _sender;
    private readonly CancellationTokenSource _stop = new();
    private readonly Timer _timer;
    private int _ticks;

    /// <param name="queryHosts">Extra addresses that get beacon queries by unicast.</param>
    /// <param name="onRecord">Called with each valid record from an allowed source.</param>
    /// <param name="onBye">Called with source, id and session for each beacon bye and DNS-SD goodbye.</param>
    public LanListener(IReadOnlyList<IPAddress> queryHosts, Action<LanHeard> onRecord, Action<IPAddress, string, string> onBye)
    {
        _queryHosts = queryHosts;
        _onRecord = onRecord;
        _onBye = onBye;
        _sender = Lan.Sender();
        _beaconBound = Lan.Bind(_beaconPort, Lan.BeaconGroup, _interfaces);
        _mdns = Lan.Bind(_mdnsPort, Lan.MdnsGroup, _interfaces);
        if (_mdns is not null) _mdns.SetSocketOption(SocketOptionLevel.IP, SocketOptionName.MulticastTimeToLive, 255);
        _ = Lan.ReceiveAsync(_sender, OnBeacon, _stop.Token);
        if (_beaconBound is not null) _ = Lan.ReceiveAsync(_beaconBound, OnBeacon, _stop.Token);
        if (_mdns is not null) _ = Lan.ReceiveAsync(_mdns, OnMdns, _stop.Token);
        Search();
        // 1 second after the start all queries repeat; after that DNS-SD and the unicast beacon queries, every 5 seconds.
        _timer = new Timer(_ => Tick(), null, TimeSpan.FromSeconds(1), MdnsInterval);
    }

    /// <summary>Sends a DNS-SD query and beacon queries now.</summary>
    public void Search()
    {
        if (_stop.IsCancellationRequested) return;
        SendMdnsQuery();
        var query = Beacon.QueryDatagram();
        Lan.SendMulticast(_sender, query, Lan.BeaconGroup, _beaconPort, _interfaces);
        Lan.Send(_sender, query, new IPEndPoint(IPAddress.Broadcast, _beaconPort));
        QueryHosts(query);
    }

    // Peers on other subnets only hear unicast queries, so these repeat with every tick.
    private void QueryHosts(byte[] query)
    {
        foreach (var host in _queryHosts) Lan.Send(_sender, query, new IPEndPoint(host, _beaconPort));
    }

    /// <summary>Sends a beacon datagram to one peer.</summary>
    public void Send(byte[] data, IPEndPoint target) => Lan.Send(_sender, data, target);

    public void Dispose()
    {
        if (_stop.IsCancellationRequested) return;
        _stop.Cancel();
        _timer.Dispose();
        _sender.Dispose();
        _beaconBound?.Dispose();
        _mdns?.Dispose();
    }

    private void Tick()
    {
        if (Interlocked.Increment(ref _ticks) == 1)
        {
            Search();
            return;
        }
        SendMdnsQuery();
        if (!_stop.IsCancellationRequested) QueryHosts(Beacon.QueryDatagram());
    }

    private void SendMdnsQuery()
    {
        if (_mdns is not null && !_stop.IsCancellationRequested) Lan.SendMulticast(_mdns, Mdns.Query(), Lan.MdnsGroup, _mdnsPort, _interfaces);
    }

    private void OnBeacon(byte[] data, IPEndPoint source)
    {
        var address = source.Address.IsIPv4MappedToIPv6 ? source.Address.MapToIPv4() : source.Address;
        if (!Lan.IsAllowedSource(address) || Beacon.Parse(data) is not var (type, document)) return;
        using var owned = document;
        var root = document.RootElement;
        if (type == Beacon.Bye)
        {
            if (Field(root, "id") is { } id && Field(root, "session") is { } session) _onBye(address, id, session);
            return;
        }
        if (type != Beacon.Announce) return;
        try
        {
            var (record, recordSession) = Validation.ParseRecord(root, address);
            _onRecord(new LanHeard(address, record, recordSession, new IPEndPoint(address, source.Port)));
        }
        catch (FunlinkException)
        {
            // Invalid records are ignored without an answer.
        }
    }

    private void OnMdns(byte[] data, IPEndPoint source)
    {
        var address = source.Address.IsIPv4MappedToIPv6 ? source.Address.MapToIPv4() : source.Address;
        // RFC 6762 responses come from the mDNS port.
        if (source.Port != _mdnsPort || !Lan.IsAllowedSource(address) || DnsMessage.Decode(data) is not { } message) return;
        foreach (var (txt, goodbye) in Mdns.Instances(message))
        {
            if (Mdns.FromTxt(txt) is not var (announcement, session)) continue;
            if (goodbye)
            {
                _onBye(address, announcement.Id, session);
                continue;
            }
            try
            {
                _onRecord(new LanHeard(address, Validation.Check(announcement, session, requireSession: true, address), session, null));
            }
            catch (FunlinkException)
            {
                // Invalid records are ignored.
            }
        }
    }

    private static string? Field(JsonElement value, string property) =>
        value.TryGetProperty(property, out var field) && field.ValueKind == JsonValueKind.String ? field.GetString() : null;
}
