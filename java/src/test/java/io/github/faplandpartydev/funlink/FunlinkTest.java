// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.ServerSocket;
import java.net.Socket;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.function.Supplier;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;

class FunlinkTest {
    private static final HttpClient CLIENT =
            HttpClient.newBuilder().version(HttpClient.Version.HTTP_1_1).build();

    private static final Map<String, Object> RECORD = Map.of(
            "id", "test-app",
            "session", "abcdefgh",
            "name", "Test",
            "services", List.of(Map.of("protocol", "ofs-ws", "endpoint", "ws://127.0.0.1:8080/ofs")));

    @BeforeEach
    void usePort() throws IOException {
        try (var socket = new ServerSocket(0)) {
            System.setProperty("funlink.port", String.valueOf(socket.getLocalPort()));
        }
    }

    @AfterEach
    void clearPort() {
        System.clearProperty("funlink.port");
    }

    private static <T> T waitFor(Supplier<Optional<T>> check) throws InterruptedException {
        long deadline = System.currentTimeMillis() + 3000;
        while (true) {
            var value = check.get();
            if (value.isPresent()) return value.get();
            if (System.currentTimeMillis() > deadline) throw new AssertionError("timed out");
            Thread.sleep(10);
        }
    }

    private static HttpResponse<String> post(int port, String path, Object body, String... headers) throws Exception {
        var builder = HttpRequest.newBuilder(URI.create("http://127.0.0.1:" + port + "/funlink/v1/" + path))
                .header("Content-Type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofString(Json.write(body)));
        if (headers.length > 0) builder.headers(headers);
        return CLIENT.send(builder.build(), HttpResponse.BodyHandlers.ofString());
    }

    private static Map<String, Object> with(String key, Object value) {
        var copy = new LinkedHashMap<>(RECORD);
        copy.put(key, value);
        return copy;
    }

    private static <T extends HubEvent> Optional<T> find(List<HubEvent> events, Class<T> type) {
        return events.stream().filter(type::isInstance).map(type::cast).findFirst();
    }

    @Test
    void peerAnnouncesToHubWhichReportsItFoundConnectedAndGone() throws Exception {
        var events = new CopyOnWriteArrayList<HubEvent>();
        try (var hub = Funlink.hub(HubOptions.of("Hub", Protocol.OFS_WS), events::add)) {
            var peer = Funlink.announce(Announcement.of("player", "Player",
                            Service.of(Protocol.OFS_WS, "ws://127.0.0.1:8080/ofs"))
                    .withVersion("1.0.0"));

            var found = waitFor(() -> find(events, HubEvent.Found.class));
            assertEquals("Player", found.peer().name());
            assertEquals(peer.session(), found.peer().session());
            assertEquals(List.of(Protocol.OFS_WS), found.peer().usable().stream().map(Service::protocol).toList());

            hub.setState(found.peer(), PeerState.CONNECTED);
            peer.update(Announcement.of("player", "Player", Service.of(Protocol.OFS_WS, "ws://127.0.0.1:8081/ofs")));
            var status = waitFor(() -> peer.hubs().stream().filter(h -> h.state() == PeerState.CONNECTED).findFirst());
            assertEquals("Hub", status.hub().name());
            assertEquals(List.of("ofs-ws"), status.supported());

            peer.close();
            var lost = waitFor(() -> find(events, HubEvent.Lost.class));
            assertEquals(LostReason.BYE, lost.reason());
            assertEquals(0, hub.peers().size());
        }
    }

    @Test
    void newSessionCountsAsRestart() throws Exception {
        var events = new CopyOnWriteArrayList<HubEvent>();
        try (var hub = Funlink.hub(HubOptions.of("Hub", Protocol.TCODE_WS), events::add)) {
            assertEquals(200, post(hub.port(), "announce", RECORD).statusCode());
            Thread.sleep(250);
            var reply = post(hub.port(), "announce", with("session", "zyxwvuts"));
            assertEquals("unsupported", ((Map<?, ?>) Json.parse(reply.body())).get("state"));
            assertEquals(
                    List.of(HubEvent.Found.class, HubEvent.Lost.class, HubEvent.Found.class),
                    events.stream().map(Object::getClass).toList());
            assertEquals(LostReason.RESTARTED, ((HubEvent.Lost) events.get(1)).reason());
        }
    }

    @Test
    void hubEnforcesTransportRules() throws Exception {
        try (var hub = Funlink.hub(HubOptions.of("Hub", Protocol.OFS_WS), event -> {})) {
            int port = hub.port();
            var bad = post(port, "announce",
                    with("services", List.of(Map.of("protocol", "ofs-ws", "endpoint", "ws://10.0.0.1/"))));
            assertEquals(400, bad.statusCode());
            assertEquals("invalid_announce", ((Map<?, ?>) Json.parse(bad.body())).get("code"));
            assertEquals(403, post(port, "announce", RECORD, "Origin", "https://example.org").statusCode());
            assertEquals(404, post(port, "nope", RECORD).statusCode());
            assertEquals(413, post(port, "announce", with("pad", "x".repeat(100_000))).statusCode());
            assertEquals(200, post(port, "announce", RECORD).statusCode());
            assertEquals(429, post(port, "announce", RECORD).statusCode());
            assertTrue(raw(port, "Host: example.org:" + port).startsWith("HTTP/1.1 403"));
        }
    }

    @Test
    void browsersGetCorsWhenAllowed() throws Exception {
        var events = new CopyOnWriteArrayList<HubEvent>();
        try (var hub = Funlink.hub(HubOptions.of("Hub", Protocol.OFS_WS).withBrowsers(true), events::add)) {
            var preflight = raw(hub.port(), "Host: 127.0.0.1:" + hub.port(), "Origin: https://example.org");
            assertTrue(preflight.startsWith("HTTP/1.1 204"), preflight);
            assertTrue(preflight.toLowerCase().contains("access-control-allow-origin: https://example.org"));
            assertEquals(200, post(hub.port(), "announce", RECORD, "Origin", "https://example.org").statusCode());
            assertEquals(200, post(hub.port(), "announce", with("session", "zyxwvuts")).statusCode());
            assertEquals(2, hub.peers().size());
            assertEquals(Optional.of("https://example.org"), hub.peers().get(0).origin());
        }
    }

    @Test
    void callbackExceptionsDoNotStopTheHub() throws Exception {
        var reported = new CopyOnWriteArrayList<Throwable>();
        var previous = Thread.getDefaultUncaughtExceptionHandler();
        Thread.setDefaultUncaughtExceptionHandler((thread, error) -> reported.add(error));
        try (var hub = Funlink.hub(HubOptions.of("Hub", Protocol.OFS_WS), event -> {
            throw new IllegalStateException("callback failed on purpose");
        })) {
            assertEquals(200, post(hub.port(), "announce", RECORD).statusCode());
            assertEquals(200, post(hub.port(), "announce", with("id", "other")).statusCode());
            assertEquals(2, hub.peers().size());
            assertEquals(2, reported.size());
        } finally {
            Thread.setDefaultUncaughtExceptionHandler(previous);
        }
    }

    @Test
    void invalidAnnouncementsFailBeforeAnythingIsSent() {
        assertThrows(FunlinkException.class, () -> Funlink.announce(
                Announcement.of("bad id", "X", Service.of(Protocol.OFS_WS, "ws://127.0.0.1/"))));
        var error = assertThrows(FunlinkException.class, () -> Funlink.announce(
                Announcement.of("ok", "X", Service.of(Protocol.EDI, "ws://127.0.0.1/"))));
        assertTrue(error.getMessage().contains("must use http"), error.getMessage());
        assertEquals(ErrorCode.INVALID_ANNOUNCE, error.code());
    }

    @Test
    void customProtocolsMustBeMadeExplicitly() throws Exception {
        assertThrows(FunlinkException.class, () -> Protocol.custom("Acme", "stroker"));
        assertThrows(FunlinkException.class, () -> Protocol.custom("acme", "-stroker"));
        assertThrows(FunlinkException.class, () -> Protocol.custom("acme", "a".repeat(64)));
        var sync = Protocol.custom("acme", "sync-ws");
        assertEquals("x-acme-sync-ws", sync.name());
        assertFalse(sync.isRegistered());
        assertEquals(sync, Protocol.custom("acme", "sync-ws"));

        // A protocol a hub reported, but this version does not know, cannot be announced.
        var future = Protocol.fromWire("future-thing");
        var error = assertThrows(FunlinkException.class, () -> Funlink.announce(
                Announcement.of("ok", "X", Service.of(future, "ws://127.0.0.1/"))));
        assertTrue(error.getMessage().contains("name your own with Protocol.custom"), error.getMessage());
        assertEquals(Protocol.OFS_WS, Protocol.fromWire("ofs-ws"));

        var events = new CopyOnWriteArrayList<HubEvent>();
        try (var hub = Funlink.hub(HubOptions.of("Hub", sync), events::add);
                var peer = Funlink.announce(Announcement.of("ok", "X", Service.of(sync, "ws://127.0.0.1/")))) {
            waitFor(() -> events.stream().filter(e -> e.peer().usable().stream().anyMatch(s -> s.protocol().equals(sync))).findFirst());
        }
    }

    @Test
    void jsonIsStrict() {
        assertEquals(Map.of("a", List.of(1L, 2.5, true, "\u00e9")), Json.parse("{\"a\":[1,2.5,true,\"\\u00e9\"]}"));
        for (var bad : List.of("", "{", "[1,]", "01", "{\"a\":1}x", "'a'", "\"\t\"", "NaN")) {
            assertThrows(IllegalArgumentException.class, () -> Json.parse(bad), bad);
        }
    }

    /** Sends an OPTIONS request with exact headers, which HttpClient does not allow. */
    private static String raw(int port, String... headers) throws IOException {
        try (var socket = new Socket("127.0.0.1", port)) {
            OutputStream out = socket.getOutputStream();
            var request = "OPTIONS /funlink/v1/announce HTTP/1.1\r\n" + String.join("\r\n", headers)
                    + "\r\nConnection: close\r\n\r\n";
            out.write(request.getBytes(StandardCharsets.US_ASCII));
            out.flush();
            InputStream in = socket.getInputStream();
            return new String(in.readAllBytes(), StandardCharsets.US_ASCII);
        }
    }
}
