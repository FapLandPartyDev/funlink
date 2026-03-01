// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.io.IOException;
import java.net.Inet4Address;
import java.net.Inet6Address;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.NetworkInterface;
import java.net.SocketException;
import java.net.StandardProtocolFamily;
import java.net.StandardSocketOptions;
import java.net.UnknownHostException;
import java.nio.ByteBuffer;
import java.nio.channels.ClosedChannelException;
import java.nio.channels.DatagramChannel;
import java.nio.charset.CharacterCodingException;
import java.nio.charset.CodingErrorAction;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.concurrent.ThreadLocalRandom;
import java.util.function.BiConsumer;

/**
 * What both sides of the local network share: ports, the source address filter and UDP sockets.
 *
 * <p>Test hooks: the system property {@code funlink.lanPort}, or else the environment variable
 * {@code FUNLINK_LAN_PORT}, replaces the beacon port; {@code funlink.mdnsPort} replaces the multicast DNS port;
 * {@code funlink.lanLoopback=true} uses only loopback interfaces and sends no broadcasts.
 */
final class Lan {
    static final int BEACON_PORT = 37420;
    static final String BEACON_GROUP = "239.255.37.20";
    static final int MAX_DATAGRAM = 1200;
    static final long EXPIRY_MS = 15_000;

    private static final int BUFFER = 9000;

    private Lan() {}

    /** {@return the beacon port} */
    static int beaconPort() {
        var raw = System.getProperty("funlink.lanPort");
        if (raw == null || raw.isEmpty()) raw = System.getenv("FUNLINK_LAN_PORT");
        return port(raw, BEACON_PORT);
    }

    /** {@return the multicast DNS port} */
    static int mdnsPort() {
        return port(System.getProperty("funlink.mdnsPort"), Mdns.PORT);
    }

    private static int port(String raw, int fallback) {
        if (raw != null) {
            try {
                int port = Integer.parseInt(raw.trim());
                if (port > 0 && port < 65536) return port;
            } catch (NumberFormatException ignored) {
                // Falls back to the default.
            }
        }
        return fallback;
    }

    private static boolean loopbackOnly() {
        return Boolean.getBoolean("funlink.lanLoopback");
    }

    /**
     * Whether a hub accepts packets from this address: loopback, private IPv4, link-local or unique local IPv6.
     */
    static boolean allowed(InetAddress address) {
        var b = address.getAddress();
        if (address instanceof Inet4Address) {
            int first = b[0] & 0xff;
            int second = b[1] & 0xff;
            return first == 127
                    || first == 10
                    || (first == 172 && (second & 0xf0) == 16)
                    || (first == 192 && second == 168)
                    || (first == 169 && second == 254);
        }
        if (address instanceof Inet6Address) {
            int first = b[0] & 0xff;
            int second = b[1] & 0xff;
            return address.isLoopbackAddress()
                    || (first == 0xfe && (second & 0xc0) == 0x80)
                    || (first & 0xfe) == 0xfc;
        }
        return false;
    }

    /** {@return a random delay of 20 to 120 milliseconds} */
    static long answerDelay() {
        return ThreadLocalRandom.current().nextLong(20, 121);
    }

    /** {@return the text of a strict UTF-8 datagram, or null} */
    static String utf8(byte[] bytes, int length) {
        try {
            return StandardCharsets.UTF_8.newDecoder()
                    .onMalformedInput(CodingErrorAction.REPORT)
                    .onUnmappableCharacter(CodingErrorAction.REPORT)
                    .decode(ByteBuffer.wrap(bytes, 0, length))
                    .toString();
        } catch (CharacterCodingException e) {
            return null;
        }
    }

    static InetAddress address(String literal) {
        try {
            return InetAddress.getByName(literal);
        } catch (UnknownHostException e) {
            throw new IllegalStateException(e);
        }
    }

    /** {@return the running interfaces with an IPv4 address, loopback included} */
    static List<NetworkInterface> interfaces() {
        var result = new ArrayList<NetworkInterface>();
        try {
            for (var nif : Collections.list(NetworkInterface.getNetworkInterfaces())) {
                if (!nif.isUp()) continue;
                if (loopbackOnly() && !nif.isLoopback()) continue;
                if (nif.inetAddresses().anyMatch(a -> a instanceof Inet4Address)) result.add(nif);
            }
        } catch (SocketException e) {
            // No interfaces are known.
        }
        return result;
    }

    /** {@return the IPv4 addresses of this machine; loopback ones only when there are no others} */
    static List<Inet4Address> addresses() {
        var all = interfaces().stream()
                .flatMap(NetworkInterface::inetAddresses)
                .filter(a -> a instanceof Inet4Address)
                .map(a -> (Inet4Address) a)
                .distinct()
                .toList();
        var outside = all.stream().filter(a -> !a.isLoopbackAddress()).toList();
        return outside.isEmpty() ? all : outside;
    }

    /** A UDP socket with a reader thread. Sends are serialized. */
    static final class Socket implements AutoCloseable {
        private final DatagramChannel channel;
        private final Thread reader;
        private final BiConsumer<byte[], InetSocketAddress> onPacket;

        /**
         * Opens a socket.
         *
         * @param port the port to bind with address reuse, or 0 for a random port
         * @param group a multicast group to join on every interface, or null
         * @param onPacket called on the reader thread with the bytes (sized to the datagram) and the source
         */
        Socket(int port, InetAddress group, BiConsumer<byte[], InetSocketAddress> onPacket) throws IOException {
            this.onPacket = onPacket;
            channel = DatagramChannel.open(StandardProtocolFamily.INET);
            try {
                if (port != 0) {
                    channel.setOption(StandardSocketOptions.SO_REUSEADDR, true);
                    if (channel.supportedOptions().contains(StandardSocketOptions.SO_REUSEPORT)) {
                        channel.setOption(StandardSocketOptions.SO_REUSEPORT, true);
                    }
                }
                channel.setOption(StandardSocketOptions.SO_BROADCAST, true);
                channel.setOption(StandardSocketOptions.IP_MULTICAST_LOOP, true);
                channel.bind(new InetSocketAddress(port));
                if (group != null) {
                    int joined = 0;
                    for (var nif : interfaces()) {
                        try {
                            channel.join(group, nif);
                            joined++;
                        } catch (IOException | UnsupportedOperationException ignored) {
                            // This interface cannot do multicast.
                        }
                    }
                    if (joined == 0) throw new IOException("no interface joined " + group.getHostAddress());
                }
            } catch (IOException | RuntimeException e) {
                channel.close();
                throw e;
            }
            reader = new Thread(this::read, "funlink-lan");
            reader.setDaemon(true);
            reader.start();
        }

        private void read() {
            var buffer = ByteBuffer.allocate(BUFFER);
            while (channel.isOpen()) {
                try {
                    buffer.clear();
                    var from = (InetSocketAddress) channel.receive(buffer);
                    if (from == null) continue;
                    buffer.flip();
                    var bytes = new byte[buffer.remaining()];
                    buffer.get(bytes);
                    Funlink.call(() -> onPacket.accept(bytes, from));
                } catch (ClosedChannelException closed) {
                    return;
                } catch (IOException e) {
                    // Keeps reading; ICMP errors may surface here on some systems.
                }
            }
        }

        /** {@return the port this socket is bound to} */
        int port() {
            try {
                return ((InetSocketAddress) channel.getLocalAddress()).getPort();
            } catch (IOException e) {
                return 0;
            }
        }

        /** Sends to one address, ignoring errors. */
        synchronized void send(byte[] data, InetSocketAddress to) {
            try {
                channel.send(ByteBuffer.wrap(data), to);
            } catch (IOException | RuntimeException ignored) {
                // Unreachable networks and closed sockets are not the caller's problem.
            }
        }

        /** Sends to a multicast group once on every interface, ignoring errors. */
        synchronized void multicast(byte[] data, InetSocketAddress group) {
            for (var nif : interfaces()) {
                try {
                    channel.setOption(StandardSocketOptions.IP_MULTICAST_IF, nif);
                    channel.send(ByteBuffer.wrap(data), group);
                } catch (IOException | RuntimeException ignored) {
                    // This interface cannot send multicast.
                }
            }
        }

        /** Sends to the limited broadcast address, unless only loopback interfaces are used. */
        void broadcast(byte[] data, int port) {
            if (loopbackOnly()) return;
            send(data, new InetSocketAddress(address("255.255.255.255"), port));
        }

        @Override
        public void close() {
            try {
                channel.close();
            } catch (IOException ignored) {
                // Already closed.
            }
        }
    }

    /** Opens a socket, or returns null when the port cannot be bound. */
    static Socket open(int port, InetAddress group, BiConsumer<byte[], InetSocketAddress> onPacket) {
        try {
            return new Socket(port, group, onPacket);
        } catch (IOException | RuntimeException e) {
            return null;
        }
    }
}
