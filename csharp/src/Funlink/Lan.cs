// SPDX-License-Identifier: LGPL-3.0-or-later

using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;

namespace Funlink;

/// <summary>Shared pieces of local network discovery: ports, address rules, sockets and endpoint rewriting.</summary>
internal static class Lan
{
    /// <summary>Largest beacon datagram, and largest encoded local network record.</summary>
    public const int MaxDatagram = 1200;
    public const int DefaultBeaconPort = 37420;
    public const int DefaultMdnsPort = 5353;
    public const long ExpiryMs = 15_000;
    public static readonly IPAddress BeaconGroup = IPAddress.Parse("239.255.37.20");
    public static readonly IPAddress MdnsGroup = IPAddress.Parse("224.0.0.251");

    // Test hooks; FUNLINK_LAN_PORT moves the beacon.
    internal static int? MdnsPortOverride;
    internal static Func<IReadOnlyList<IPAddress>>? InterfacesOverride;

    /// <summary>The beacon port: <c>FUNLINK_LAN_PORT</c> or 37420.</summary>
    public static int BeaconPort()
    {
        var raw = Environment.GetEnvironmentVariable("FUNLINK_LAN_PORT");
        return int.TryParse(raw, out var env) && env is > 0 and < 65536 ? env : DefaultBeaconPort;
    }

    public static int MdnsPort() => MdnsPortOverride ?? DefaultMdnsPort;

    /// <summary>The IPv4 address of every interface that is up, loopback included.</summary>
    public static IReadOnlyList<IPAddress> Interfaces()
    {
        if (InterfacesOverride is { } list) return list();
        var addresses = new List<IPAddress>();
        try
        {
            foreach (var nic in NetworkInterface.GetAllNetworkInterfaces())
            {
                var loopback = nic.NetworkInterfaceType == NetworkInterfaceType.Loopback;
                // Linux reports the loopback interface as Unknown rather than Up.
                if (nic.OperationalStatus != OperationalStatus.Up && !loopback) continue;
                foreach (var unicast in nic.GetIPProperties().UnicastAddresses)
                {
                    if (unicast.Address.AddressFamily == AddressFamily.InterNetwork && !addresses.Contains(unicast.Address)) addresses.Add(unicast.Address);
                }
            }
        }
        catch (NetworkInformationException)
        {
            // Without interface information, only the default interface is used.
        }
        if (!addresses.Contains(IPAddress.Loopback)) addresses.Add(IPAddress.Loopback);
        return addresses;
    }

    /// <summary>Whether a packet from this address may carry a local network record.</summary>
    public static bool IsAllowedSource(IPAddress address)
    {
        if (address.IsIPv4MappedToIPv6) address = address.MapToIPv4();
        if (IPAddress.IsLoopback(address)) return true;
        var b = address.GetAddressBytes();
        if (address.AddressFamily == AddressFamily.InterNetwork)
        {
            return b[0] == 10
                || (b[0] == 172 && b[1] is >= 16 and <= 31)
                || (b[0] == 192 && b[1] == 168)
                || (b[0] == 169 && b[1] == 254);
        }
        if (address.AddressFamily == AddressFamily.InterNetworkV6)
        {
            return (b[0] == 0xfe && (b[1] & 0xc0) == 0x80) || (b[0] & 0xfe) == 0xfc;
        }
        return false;
    }

    /// <summary>The host of an endpoint URL for an address, with brackets around IPv6 and its zone as in RFC 6874.</summary>
    public static string HostText(IPAddress address)
    {
        if (address.IsIPv4MappedToIPv6) address = address.MapToIPv4();
        return address.AddressFamily == AddressFamily.InterNetworkV6 ? $"[{address.ToString().Replace("%", "%25", StringComparison.Ordinal)}]" : address.ToString();
    }

    /// <summary>
    /// Replaces the host of a network endpoint. <see langword="null"/> when the endpoint does not name a network socket,
    /// such as <c>unix</c> and <c>serial</c> endpoints.
    /// </summary>
    public static string? WithHost(string endpoint, string host)
    {
        var separator = endpoint.IndexOf("://", StringComparison.Ordinal);
        if (separator <= 0) return null;
        var scheme = endpoint[..separator].ToLowerInvariant();
        if (scheme is "unix" or "serial" or "file") return null;
        var start = separator + 3;
        var end = endpoint.IndexOfAny(['/', '?', '#'], start);
        if (end < 0) end = endpoint.Length;
        var authority = endpoint[start..end];
        var at = authority.LastIndexOf('@');
        var userInfo = authority[..(at + 1)];
        var hostPort = authority[(at + 1)..];
        string oldHost, port;
        if (hostPort.StartsWith('['))
        {
            var close = hostPort.IndexOf(']');
            if (close < 0) return null;
            oldHost = hostPort[..(close + 1)];
            port = hostPort[(close + 1)..];
        }
        else
        {
            var colon = hostPort.LastIndexOf(':');
            oldHost = colon < 0 ? hostPort : hostPort[..colon];
            port = colon < 0 ? "" : hostPort[colon..];
        }
        if (oldHost.Length == 0) return null;
        if (port.Length > 0 && (port.Length == 1 || !port.Skip(1).All(char.IsAsciiDigit))) return null;
        return endpoint[..start] + userInfo + host + port + endpoint[end..];
    }

    /// <summary>
    /// Keeps the services that name a network socket, with every host replaced. Leaves malformed services for
    /// validation to reject.
    /// </summary>
    public static IReadOnlyList<Service> WithHosts(IReadOnlyList<Service> services, string host)
    {
        var kept = new List<Service>();
        foreach (var service in services)
        {
            if (service?.Endpoint is null)
            {
                kept.Add(service!);
                continue;
            }
            if (WithHost(service.Endpoint, host) is { } endpoint) kept.Add(service with { Endpoint = endpoint });
        }
        return kept;
    }

    /// <summary>The record a peer sends on the local network: hosts <c>0.0.0.0</c>, no icon, only network services.</summary>
    /// <exception cref="FunlinkException">No service names a network socket.</exception>
    public static Announcement ForLan(Announcement announcement)
    {
        var services = WithHosts(announcement.Services, "0.0.0.0");
        if (services.Count == 0) throw new FunlinkException(FunlinkErrorCode.InvalidAnnounce, "a local network announcement needs a service on a network socket");
        return announcement with { Icon = null, Services = services };
    }

    /// <summary>A UDP socket bound to <paramref name="port"/> on every address, shared with other programs, in the group on every interface.</summary>
    public static Socket? Bind(int port, IPAddress group, IReadOnlyList<IPAddress> interfaces)
    {
        var socket = NewSocket();
        try
        {
            if (OperatingSystem.IsWindows()) socket.ExclusiveAddressUse = false;
            socket.SetSocketOption(SocketOptionLevel.Socket, SocketOptionName.ReuseAddress, true);
            SetReusePort(socket);
            socket.Bind(new IPEndPoint(IPAddress.Any, port));
        }
        catch (SocketException)
        {
            socket.Dispose();
            return null;
        }
        foreach (var address in interfaces)
        {
            try
            {
                socket.SetSocketOption(SocketOptionLevel.IP, SocketOptionName.AddMembership, new MulticastOption(group, address));
            }
            catch (SocketException)
            {
                // An interface without multicast, or one that went away.
            }
        }
        return socket;
    }

    /// <summary>A UDP socket on a random port for sending, which also receives the answers.</summary>
    public static Socket Sender()
    {
        var socket = NewSocket();
        socket.EnableBroadcast = true;
        socket.Bind(new IPEndPoint(IPAddress.Any, 0));
        return socket;
    }

    private static Socket NewSocket()
    {
        var socket = new Socket(AddressFamily.InterNetwork, SocketType.Dgram, ProtocolType.Udp);
        try
        {
            socket.MulticastLoopback = true;
            if (OperatingSystem.IsWindows())
            {
                // Stop ICMP port unreachable messages from failing later receives (SIO_UDP_CONNRESET).
                socket.IOControl(unchecked((int)0x9800000C), [0, 0, 0, 0], null);
            }
        }
        catch (SocketException)
        {
        }
        return socket;
    }

    private static void SetReusePort(Socket socket)
    {
        try
        {
            if (OperatingSystem.IsLinux()) socket.SetRawSocketOption(1, 15, BitConverter.GetBytes(1));
            else if (OperatingSystem.IsMacOS() || OperatingSystem.IsIOS() || OperatingSystem.IsFreeBSD()) socket.SetRawSocketOption(0xffff, 0x200, BitConverter.GetBytes(1));
        }
        catch (SocketException)
        {
            // SO_REUSEADDR alone still shares the port with most responders.
        }
    }

    /// <summary>Sends a datagram to a multicast group once per interface.</summary>
    public static void SendMulticast(Socket socket, byte[] data, IPAddress group, int port, IReadOnlyList<IPAddress> interfaces)
    {
        var target = new IPEndPoint(group, port);
        lock (socket)
        {
            foreach (var address in interfaces)
            {
                try
                {
                    socket.SetSocketOption(SocketOptionLevel.IP, SocketOptionName.MulticastInterface, address.GetAddressBytes());
                    socket.SendTo(data, target);
                }
                catch (Exception e) when (e is SocketException or ObjectDisposedException)
                {
                    // That interface cannot send now; the others still can.
                }
            }
        }
    }

    /// <summary>Sends a datagram to one address, ignoring failures.</summary>
    public static void Send(Socket socket, byte[] data, IPEndPoint target)
    {
        try
        {
            lock (socket) socket.SendTo(data, target);
        }
        catch (Exception e) when (e is SocketException or ObjectDisposedException)
        {
            // Unreachable networks and closed sockets are not errors for discovery.
        }
    }

    /// <summary>Receives datagrams until the socket closes or <paramref name="token"/> is cancelled.</summary>
    public static async Task ReceiveAsync(Socket socket, Action<byte[], IPEndPoint> handle, CancellationToken token)
    {
        var buffer = new byte[9000];
        EndPoint any = new IPEndPoint(IPAddress.Any, 0);
        while (!token.IsCancellationRequested)
        {
            SocketReceiveFromResult result;
            try
            {
                result = await socket.ReceiveFromAsync(buffer, SocketFlags.None, any, token).ConfigureAwait(false);
            }
            catch (Exception e) when (e is OperationCanceledException or ObjectDisposedException)
            {
                return;
            }
            catch (SocketException) when (!token.IsCancellationRequested)
            {
                // Oversized datagrams and stray ICMP errors; the socket still works.
                continue;
            }
            catch (SocketException)
            {
                return;
            }
            try
            {
                handle(buffer.AsSpan(0, result.ReceivedBytes).ToArray(), (IPEndPoint)result.RemoteEndPoint);
            }
            catch
            {
                // A malformed datagram must not stop discovery.
            }
        }
    }

    /// <summary>A random delay of 20 to 120 milliseconds before answering a query.</summary>
    public static TimeSpan AnswerDelay() => TimeSpan.FromMilliseconds(Random.Shared.Next(20, 121));
}
