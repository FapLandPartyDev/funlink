// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.IOException;
import java.net.DatagramPacket;
import java.net.DatagramSocket;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.MulticastSocket;
import java.net.NetworkInterface;
import java.net.ServerSocket;
import java.net.SocketTimeoutException;
import java.net.StandardSocketOptions;
import java.nio.charset.StandardCharsets;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.UUID;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.function.Supplier;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;

/** The local network over loopback multicast, on random ports so that avahi or real peers do not interfere. */
class LanTest {
    private static final InetAddress LOOPBACK = Lan.address("127.0.0.1");

    private String id;
    private MulticastSocket raw;
    private final List<HubEvent> events = new CopyOnWriteArrayList<>();

    @BeforeEach
    void usePorts() throws IOException {
        System.setProperty("funlink.port", String.valueOf(freeTcpPort()));
        System.setProperty("funlink.lanPort", String.valueOf(freeUdpPort()));
        System.setProperty("funlink.mdnsPort", String.valueOf(freeUdpPort()));
        System.setProperty("funlink.lanLoopback", "true");
        id = "lan-test-" + UUID.randomUUID().toString().substring(0, 8);
        raw = new MulticastSocket(new InetSocketAddress(0));
        raw.setOption(StandardSocketOptions.IP_MULTICAST_IF, loopback());
        raw.setOption(StandardSocketOptions.IP_MULTICAST_LOOP, true);
        raw.setSoTimeout(3000);
    }

    @AfterEach
    void clearPorts() {
        raw.close();
        for (var key : List.of("funlink.port", "funlink.lanPort", "funlink.mdnsPort", "funlink.lanLoopback")) {
            System.clearProperty(key);
        }
    }

    private static int freeTcpPort() throws IOException {
        try (var socket = new ServerSocket(0)) {
            return socket.getLocalPort();
        }
    }

    private static int freeUdpPort() throws IOException {
        try (var socket = new DatagramSocket(0)) {
            return socket.getLocalPort();
        }
    }

    private static NetworkInterface loopback() throws IOException {
        return Collections.list(NetworkInterface.getNetworkInterfaces()).stream()
                .filter(nif -> {
                    try {
                        return nif.isLoopback();
                    } catch (IOException e) {
                        return false;
                    }
                })
                .findFirst()
                .orElseThrow();
    }

    private static <T> T waitFor(Supplier<Optional<T>> check) throws InterruptedException {
        long deadline = System.currentTimeMillis() + 4000;
        while (true) {
            var value = check.get();
            if (value.isPresent()) return value.get();
            if (System.currentTimeMillis() > deadline) throw new AssertionError("timed out");
            Thread.sleep(10);
        }
    }

    /** The events about this test's peer only. */
    private List<HubEvent> mine() {
        return events.stream().filter(event -> event.peer().id().equals(id)).toList();
    }

    private <T extends HubEvent> T waitForEvent(Class<T> type) throws InterruptedException {
        return waitFor(() -> mine().stream().filter(type::isInstance).map(type::cast).findFirst());
    }

    private List<Peer> peers(Hub hub) {
        return hub.peers().stream().filter(peer -> peer.id().equals(id)).toList();
    }

    private Hub lanHub() {
        return Funlink.hub(HubOptions.of("LAN Hub", Protocol.OFS_WS).withLan(true), events::add);
    }

    private Map<String, Object> record(String session) {
        var record = new LinkedHashMap<String, Object>();
        record.put("id", id);
        record.put("session", session);
        record.put("name", "Stroker");
        record.put("services", List.of(Map.of("protocol", "ofs-ws", "endpoint", "ws://0.0.0.0:8080/ofs")));
        return record;
    }

    private void sendBeacon(String type, Map<String, Object> fields) throws IOException {
        sendBeacon(Beacon.encode(type, fields));
    }

    private void sendBeacon(byte[] data) throws IOException {
        var group = new InetSocketAddress(Lan.address(Lan.BEACON_GROUP), Lan.beaconPort());
        raw.send(new DatagramPacket(data, data.length, group));
    }

    private void sendMdns(Mdns.Message message) throws IOException {
        var data = message.encode();
        var group = new InetSocketAddress(Lan.address(Mdns.GROUP), Lan.mdnsPort());
        raw.send(new DatagramPacket(data, data.length, group));
    }

    private Map<?, ?> receiveBeacon(String type) throws IOException {
        var buffer = new byte[2048];
        while (true) {
            var packet = new DatagramPacket(buffer, buffer.length);
            raw.receive(packet);
            var datagram = Beacon.decode(java.util.Arrays.copyOf(packet.getData(), packet.getLength()));
            if (datagram != null && type.equals(Beacon.type(datagram)) && id.equals(datagram.get("id"))) return datagram;
        }
    }

    @Test
    void beaconAnnounceIsFoundWithTheSourceAsHostAndAnsweredWithStatus() throws Exception {
        try (var hub = lanHub()) {
            var record = record("abcdefgh12");
            record.put("ext", Map.of("org.example", Map.of("axes", 2L)));
            sendBeacon(Beacon.ANNOUNCE, record);

            var found = waitForEvent(HubEvent.Found.class);
            assertEquals(Optional.of(LOOPBACK), found.peer().address());
            assertEquals("ws://127.0.0.1:8080/ofs", found.peer().services().get(0).endpoint());
            assertEquals(Map.of("org.example", Map.of("axes", 2L)), found.peer().ext());
            assertEquals(PeerState.AVAILABLE, found.peer().state());

            var status = receiveBeacon(Beacon.STATUS);
            assertEquals("abcdefgh12", status.get("session"));
            assertEquals("LAN Hub", ((Map<?, ?>) status.get("hub")).get("name"));
            assertEquals("available", status.get("state"));

            // setState works for local network peers too.
            var connected = hub.setState(found.peer(), PeerState.CONNECTED).orElseThrow();
            assertEquals(PeerState.CONNECTED, connected.state());
            assertEquals(Optional.of(LOOPBACK), connected.address());

            sendBeacon(Beacon.bye(id, "abcdefgh12"));
            assertEquals(LostReason.BYE, waitForEvent(HubEvent.Lost.class).reason());
            assertTrue(peers(hub).isEmpty());
        }
    }

    @Test
    void dnsSdRecordIsFoundAndItsGoodbyeRemovesIt() throws Exception {
        try (var hub = lanHub()) {
            var prepared = LanAnnouncer.prepare(
                    Announcement.of(id, "Stroker", Service.of(Protocol.OFS_WS, "ws://127.0.0.1:8080/ofs"))
                            .withVersion("2.0")
                            .withExt("org.example", "beacon only"),
                    "abcdefgh12");
            sendMdns(LanAnnouncer.message(prepared, false, true));

            var found = waitForEvent(HubEvent.Found.class);
            assertEquals(Optional.of(LOOPBACK), found.peer().address());
            assertEquals("ws://127.0.0.1:8080/ofs", found.peer().services().get(0).endpoint());
            assertEquals(Optional.of("2.0"), found.peer().version());
            assertEquals(Map.of(), found.peer().ext());

            sendMdns(LanAnnouncer.message(prepared, true, false));
            assertEquals(LostReason.BYE, waitForEvent(HubEvent.Lost.class).reason());
            assertTrue(peers(hub).isEmpty());
        }
    }

    @Test
    void announcerOnTheLocalNetworkIsOneEntryAndHearsTheHub() throws Exception {
        try (var hub = lanHub()) {
            // No loopback hub on this port, so the hub only hears the local network.
            System.setProperty("funlink.port", String.valueOf(freeTcpPort()));
            var hubs = new CopyOnWriteArrayList<List<HubStatus>>();
            var announcement = Announcement.of(id, "Stroker", Service.of(Protocol.OFS_WS, "ws://127.0.0.1:8080/ofs"))
                    .withExt("org.example", "from the beacon");
            try (var peer = Funlink.announcer(announcement).lan(true).onHubs(hubs::add).start()) {
                var found = waitForEvent(HubEvent.Found.class);
                assertEquals(Optional.of(LOOPBACK), found.peer().address());
                assertEquals(peer.session(), found.peer().session());

                var status = waitFor(() -> peer.hubs().stream().filter(h -> h.hub().id().equals(hub.info().id())).findFirst());
                assertEquals("LAN Hub", status.hub().name());
                assertFalse(hubs.isEmpty());

                // Both transports have spoken by now (the second DNS-SD announce comes after 1 second).
                Thread.sleep(1500);
                hub.search();
                Thread.sleep(300);
                var listed = peers(hub);
                assertEquals(1, listed.size());
                assertEquals(Map.of("org.example", "from the beacon"), listed.get(0).ext());
                assertEquals(1, mine().stream().filter(HubEvent.Found.class::isInstance).count());

                peer.update(announcement.withServices(Service.of(Protocol.OFS_WS, "ws://127.0.0.1:9090/ofs")));
                waitFor(() -> peers(hub).stream()
                        .filter(p -> p.services().get(0).endpoint().equals("ws://127.0.0.1:9090/ofs"))
                        .findFirst());
            }
            assertEquals(LostReason.BYE, waitForEvent(HubEvent.Lost.class).reason());
            assertTrue(peers(hub).isEmpty());
        }
    }

    @Test
    void localNetworkCopyOfAPeerThatAnnouncesOverHttpIsIgnored() throws Exception {
        try (var hub = lanHub();
                var peer = Funlink.announcer(Announcement.of(id, "Player",
                        Service.of(Protocol.OFS_WS, "ws://127.0.0.1:8080/ofs"))).lan(true).start()) {
            var found = waitForEvent(HubEvent.Found.class);
            Thread.sleep(1500);
            hub.search();
            Thread.sleep(300);
            assertEquals(Optional.empty(), found.peer().address());
            assertEquals(1, peers(hub).size());
            assertEquals(Optional.empty(), peers(hub).get(0).address());
            assertTrue(mine().stream().noneMatch(event -> event.peer().address().isPresent()), mine().toString());
            assertNotNull(peer.session());
        }
    }

    @Test
    void invalidDatagramsAreIgnored() throws Exception {
        try (var hub = lanHub()) {
            var big = record("abcdefgh12");
            big.put("ext", Map.of("org.example", "x".repeat(1200)));
            sendBeacon(Beacon.ANNOUNCE, big);
            sendBeacon("not json".getBytes(StandardCharsets.UTF_8));
            sendBeacon(new byte[] {(byte) 0xff, (byte) 0xfe});
            var wrongVersion = new LinkedHashMap<String, Object>(record("abcdefgh12"));
            wrongVersion.put("funlink", 2);
            wrongVersion.put("type", "announce");
            sendBeacon(Json.write(wrongVersion).getBytes(StandardCharsets.UTF_8));
            sendBeacon("future", record("abcdefgh12"));
            var badSession = record("short");
            sendBeacon(Beacon.ANNOUNCE, badSession);
            sendMdns(new Mdns.Message(true, List.of(), List.of(), List.of(), List.of()));
            raw.send(new DatagramPacket(new byte[] {1, 2, 3}, 3,
                    new InetSocketAddress(Lan.address(Mdns.GROUP), Lan.mdnsPort())));

            var valid = record("validsession");
            sendBeacon(Beacon.ANNOUNCE, valid);
            var found = waitForEvent(HubEvent.Found.class);
            assertEquals("validsession", found.peer().session());
            assertEquals(1, mine().size());
        }
        assertNull(Beacon.decode(new byte[1201]));
        assertNull(Beacon.decode("[1]".getBytes(StandardCharsets.UTF_8)));
        assertNull(Beacon.decode("{\"funlink\":1,\"type\":\"other\"}".getBytes(StandardCharsets.UTF_8)));
        assertNotNull(Beacon.decode("{\"funlink\":1,\"type\":\"query\"}".getBytes(StandardCharsets.UTF_8)));
    }

    @Test
    void servicesWithoutANetworkSocketAreDropped() throws Exception {
        var source = Lan.address("192.168.1.20");
        var record = record("abcdefgh12");
        record.put("services", List.of(
                Map.of("protocol", "mpv-ipc", "endpoint", "unix:///tmp/mpv.sock"),
                Map.of("protocol", "tcode-serial", "endpoint", "serial:///dev/ttyUSB0"),
                Map.of("protocol", "tcode-udp", "endpoint", "udp://10.0.0.9:8000"),
                Map.of("protocol", "buttplug-ws", "endpoint", "ws://user@0.0.0.0/path?q=1#f")));
        var parsed = Wire.parseLan(record, source);
        assertEquals(
                List.of("udp://192.168.1.20:8000", "ws://user@192.168.1.20/path?q=1#f"),
                parsed.announcement().services().stream().map(Service::endpoint).toList());

        record.put("services", List.of(Map.of("protocol", "mpv-ipc", "endpoint", "unix:///tmp/mpv.sock")));
        assertThrows(FunlinkException.class, () -> Wire.parseLan(record, source));

        try (var hub = lanHub()) {
            sendBeacon(Beacon.ANNOUNCE, record);
            var withNetwork = record("abcdefgh34");
            withNetwork.put("services", List.of(
                    Map.of("protocol", "tcode-serial", "endpoint", "serial:///dev/ttyUSB0"),
                    Map.of("protocol", "ofs-ws", "endpoint", "ws://0.0.0.0:1/")));
            sendBeacon(Beacon.ANNOUNCE, withNetwork);
            var found = waitForEvent(HubEvent.Found.class);
            assertEquals("abcdefgh34", found.peer().session());
            assertEquals(List.of("ws://127.0.0.1:1/"), found.peer().services().stream().map(Service::endpoint).toList());
        }
    }

    @Test
    void onlyLocalSourcesAreAllowed() {
        for (var address : List.of("127.0.0.1", "127.8.9.1", "10.1.2.3", "172.16.0.1", "172.31.255.255",
                "192.168.0.10", "169.254.1.1", "::1", "fe80::1", "febf::1", "fc00::1", "fd12:3456::1")) {
            assertTrue(Lan.allowed(Lan.address(address)), address);
        }
        for (var address : List.of("8.8.8.8", "172.15.0.1", "172.32.0.1", "192.169.0.1", "169.255.0.1",
                "100.64.0.1", "224.0.0.251", "2001:db8::1", "fec0::1", "ff02::fb")) {
            assertFalse(Lan.allowed(Lan.address(address)), address);
        }
    }

    @Test
    void localNetworkRecordsHaveLimits() {
        var tooBig = Announcement.of(id, "X", Service.of(Protocol.OFS_WS, "ws://127.0.0.1:8080/ofs"))
                .withExt("org.example", "x".repeat(1200));
        var error = assertThrows(FunlinkException.class, () -> Funlink.announcer(tooBig).lan(true).start());
        assertEquals(ErrorCode.INVALID_ANNOUNCE, error.code());
        // Without the local network the same record is fine.
        Funlink.announcer(tooBig).start().close();
        var comma = Announcement.of(id, "X", Service.of(Protocol.OFS_WS, "ws://127.0.0.1:8080/ofs").withFeatures("a,b"));
        assertEquals(ErrorCode.INVALID_ANNOUNCE,
                assertThrows(FunlinkException.class, () -> Funlink.announcer(comma).lan(true).start()).code());
        var longName = Announcement.of(id, "X", Service.of(Protocol.OFS_WS, "ws://127.0.0.1:8080/" + "p".repeat(250)));
        assertEquals(ErrorCode.INVALID_ANNOUNCE,
                assertThrows(FunlinkException.class, () -> Funlink.announcer(longName).lan(true).start()).code());

        var prepared = LanAnnouncer.prepare(
                Announcement.of(id, "é".repeat(40), Service.of(Protocol.OFS_WS, "ws://127.0.0.1:8080/ofs")
                        .withFeatures("a", "b")).withIcon("data:image/png;base64,AAAA"),
                "f3a91c0e5b7d");
        assertEquals("é".repeat(27) + " f3a91c0e", prepared.instance());
        assertEquals(List.of("v=1", "id=" + id, "s=f3a91c0e5b7d", "n=" + "é".repeat(40),
                "p0=ofs-ws ws://0.0.0.0:8080/ofs", "f0=a,b"), prepared.txt());
        assertFalse(new String(prepared.beacon(), StandardCharsets.UTF_8).contains("icon"));
        assertEquals(8080, prepared.port());

        var parsed = Mdns.record(prepared.txt());
        assertEquals(id, parsed.get("id"));
        assertEquals(List.of(Map.of("protocol", "ofs-ws", "endpoint", "ws://0.0.0.0:8080/ofs",
                "features", List.of("a", "b"))), parsed.get("services"));
        assertNull(Mdns.record(List.of("v=2", "id=x")));
    }

    @Test
    void dnsMessagesRoundTrip() {
        var instance = List.of("Stroker.v2 f3a91c0e", "_funlink", "_udp", "local");
        var target = List.of("funlink-f3a91c0e", "local");
        var message = new Mdns.Message(true,
                List.of(new Mdns.Question(Mdns.SERVICE, Mdns.PTR, true)),
                List.of(new Mdns.Record(Mdns.SERVICE, Mdns.PTR, false, 15, instance)),
                List.of(),
                List.of(new Mdns.Record(instance, Mdns.SRV, true, 15, new Mdns.Srv(0, 0, 8080, target)),
                        new Mdns.Record(instance, Mdns.TXT, true, 15, List.of("v=1", "n=é")),
                        new Mdns.Record(target, Mdns.A, true, 120, Lan.address("192.168.1.20"))));
        var bytes = message.encode();
        assertEquals(message, Mdns.decode(bytes, bytes.length));
        assertArrayEquals(bytes, Mdns.decode(bytes, bytes.length).encode());
        assertTrue(Mdns.asksForPeers(Mdns.decode(Mdns.query().encode(), Mdns.query().encode().length)));
        assertThrows(IllegalArgumentException.class, () -> Mdns.decode(bytes, bytes.length - 3));
    }

    @Test
    void dnsNamesFollowCompressionPointers() {
        var bytes = new byte[] {
            0, 0, (byte) 0x84, 0, 0, 0, 0, 2, 0, 0, 0, 0,
            // 12: _funlink._udp.local PTR -> "Box" + pointer to 12
            8, '_', 'f', 'u', 'n', 'l', 'i', 'n', 'k', 4, '_', 'u', 'd', 'p', 5, 'l', 'o', 'c', 'a', 'l', 0,
            0, 12, 0, 1, 0, 0, 0, 15, 0, 6,
            3, 'B', 'o', 'x', (byte) 0xc0, 12,
            // 49: a pointer to the PTR data at 43, TXT "v=1"
            (byte) 0xc0, 43, 0, 16, (byte) 0x80, 1, 0, 0, 0, 15, 0, 4, 3, 'v', '=', '1',
        };
        var message = Mdns.decode(bytes, bytes.length);
        assertEquals(Mdns.SERVICE, message.answers().get(0).name());
        assertEquals(List.of("Box", "_funlink", "_udp", "local"), message.answers().get(0).data());
        assertEquals(List.of("Box", "_funlink", "_udp", "local"), message.answers().get(1).name());
        assertEquals(List.of("v=1"), message.answers().get(1).data());
        assertTrue(message.answers().get(1).flush());

        var loop = new byte[] {0, 0, (byte) 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0, (byte) 0xc0, 12, 0, 12, 0, 1};
        assertThrows(IllegalArgumentException.class, () -> Mdns.decode(loop, loop.length));
    }

    @Test
    void peerAnswersQueriesFromTheirSource() throws Exception {
        System.setProperty("funlink.port", String.valueOf(freeTcpPort()));
        try (var peer = Funlink.announcer(Announcement.of(id, "Stroker",
                Service.of(Protocol.TCODE_UDP, "udp://127.0.0.1:8000"))).lan(true).start()) {
            Thread.sleep(200);
            sendBeacon(Beacon.query());
            var announce = receiveBeacon(Beacon.ANNOUNCE);
            assertEquals(peer.session(), announce.get("session"));
            try {
                // Unicast replies only, at most one per second for this address; the periodic ones go to the group.
                var second = new DatagramPacket(new byte[2048], 2048);
                raw.setSoTimeout(300);
                sendBeacon(Beacon.query());
                raw.receive(second);
                var datagram = Beacon.decode(java.util.Arrays.copyOf(second.getData(), second.getLength()));
                assertTrue(datagram == null || !id.equals(datagram.get("id")), "answered twice within a second");
            } catch (SocketTimeoutException expected) {
                // No second answer.
            }
        }
    }

    @Test
    void beaconAndDnsSdOfOnePeerMergeIntoOneEntry() throws Exception {
        try (var hub = lanHub()) {
            var record = record("abcdefgh12");
            record.put("ext", Map.of("org.example", "kept"));
            sendBeacon(Beacon.ANNOUNCE, record);
            waitForEvent(HubEvent.Found.class);

            var prepared = LanAnnouncer.prepare(
                    Announcement.of(id, "Stroker", Service.of(Protocol.OFS_WS, "ws://127.0.0.1:8080/ofs"))
                            .withVersion("3.0"),
                    "abcdefgh12");
            sendMdns(LanAnnouncer.message(prepared, false, false));
            var updated = waitForEvent(HubEvent.Updated.class);
            assertEquals(Optional.of("3.0"), updated.peer().version());
            assertEquals(Map.of("org.example", "kept"), updated.peer().ext());
            assertEquals(1, peers(hub).size());
            assertEquals(1, mine().stream().filter(HubEvent.Found.class::isInstance).count());
        }
    }

    @Test
    void peerAnswersDnsSdQueries() throws Exception {
        System.setProperty("funlink.port", String.valueOf(freeTcpPort()));
        var group = Lan.address(Mdns.GROUP);
        try (var listener = new MulticastSocket(null)) {
            listener.setReuseAddress(true);
            listener.bind(new InetSocketAddress(Lan.mdnsPort()));
            listener.joinGroup(new InetSocketAddress(group, 0), loopback());
            listener.setSoTimeout(3000);
            try (var peer = Funlink.announcer(Announcement.of(id, "Stroker",
                    Service.of(Protocol.OFS_WS, "ws://127.0.0.1:8080/ofs"))).lan(true).start()) {
                Thread.sleep(300);
                sendMdns(Mdns.query());
                var buffer = new byte[9000];
                long deadline = System.currentTimeMillis() + 3000;
                while (true) {
                    assertTrue(System.currentTimeMillis() < deadline, "no DNS-SD answer");
                    var packet = new DatagramPacket(buffer, buffer.length);
                    listener.receive(packet);
                    var message = Mdns.decode(packet.getData(), packet.getLength());
                    // Skip the query itself and the unsolicited announcement (everything in the answer section).
                    if (!message.response() || message.additionals().isEmpty()) continue;
                    assertEquals(Mdns.PTR, message.answers().get(0).type());
                    var txt = message.additionals().stream().filter(r -> r.type() == Mdns.TXT).findFirst().orElseThrow();
                    @SuppressWarnings("unchecked")
                    var parsed = Mdns.record((List<String>) txt.data());
                    assertEquals(id, parsed.get("id"));
                    assertEquals(peer.session(), parsed.get("session"));
                    assertEquals(15, txt.ttl());
                    assertTrue(message.additionals().stream().anyMatch(r -> r.type() == Mdns.A && r.ttl() == 120));
                    break;
                }
            }
        }
    }

    /** A socket on 127.0.0.2, which Linux routes to loopback like 127.0.0.1: a second interface of a peer. */
    private static DatagramSocket secondAddress() throws IOException {
        var socket = new DatagramSocket(new InetSocketAddress(Lan.address("127.0.0.2"), 0));
        socket.setSoTimeout(3000);
        return socket;
    }

    private static void sendTo(DatagramSocket socket, byte[] data, int port) throws IOException {
        socket.send(new DatagramPacket(data, data.length, new InetSocketAddress(LOOPBACK, port)));
    }

    @Test
    void theSameLaunchFromAnotherAddressIsOneEntry() throws Exception {
        if (!System.getProperty("os.name").toLowerCase(java.util.Locale.ROOT).contains("linux")) return;
        try (var hub = lanHub(); var second = secondAddress()) {
            sendBeacon(Beacon.ANNOUNCE, record("abcdefgh12"));
            waitForEvent(HubEvent.Found.class);
            var changed = record("abcdefgh12");
            changed.put("name", "Changed");
            sendTo(second, Beacon.encode(Beacon.ANNOUNCE, changed), Lan.beaconPort());
            Thread.sleep(300);
            assertEquals(1, mine().size());
            var entry = peers(hub);
            assertEquals(1, entry.size());
            assertEquals(Optional.of(LOOPBACK), entry.get(0).address());
            assertEquals("Stroker", entry.get(0).name());
            // A beacon from the second address still gets a status, at most once a second per entry.
            Thread.sleep(1000);
            sendTo(second, Beacon.encode(Beacon.ANNOUNCE, record("abcdefgh12")), Lan.beaconPort());
            var status = receive(second);
            assertEquals(Beacon.STATUS, Beacon.type(status));
            assertEquals("abcdefgh12", status.get("session"));
            assertEquals(1, mine().size());

            // Another launch with the same id from the second address is a separate entry.
            sendTo(second, Beacon.encode(Beacon.ANNOUNCE, record("zyxwvutsrq")), Lan.beaconPort());
            waitFor(() -> Optional.of(true).filter(x -> mine().size() == 2));
            assertEquals(2, peers(hub).size());

            // A bye from the second address removes the first entry.
            sendTo(second, Beacon.bye(id, "abcdefgh12"), Lan.beaconPort());
            assertEquals("abcdefgh12", waitForEvent(HubEvent.Lost.class).peer().session());
            assertEquals(List.of("zyxwvutsrq"), peers(hub).stream().map(Peer::session).toList());
        }
    }

    @Test
    void peerSaysByeToEachHubItAnsweredDirectly() throws Exception {
        if (!System.getProperty("os.name").toLowerCase(java.util.Locale.ROOT).contains("linux")) return;
        System.setProperty("funlink.port", String.valueOf(freeTcpPort()));
        // A hub socket in no multicast group hears only what is sent to it directly.
        try (var asker = secondAddress()) {
            String session;
            try (var peer = Funlink.announcer(Announcement.of(id, "Stroker",
                    Service.of(Protocol.TCODE_UDP, "udp://127.0.0.1:8000"))).lan(true).start()) {
                session = peer.session();
                Thread.sleep(200);
                sendTo(asker, Beacon.query(), Lan.beaconPort());
                assertEquals(Beacon.ANNOUNCE, Beacon.type(receive(asker)));
            }
            var bye = receive(asker);
            assertEquals(Beacon.BYE, Beacon.type(bye));
            assertEquals(id, bye.get("id"));
            assertEquals(session, bye.get("session"));
        }
    }

    private static Map<?, ?> receive(DatagramSocket socket) throws IOException {
        var packet = new DatagramPacket(new byte[2048], 2048);
        socket.receive(packet);
        return Beacon.decode(java.util.Arrays.copyOf(packet.getData(), packet.getLength()));
    }
}
