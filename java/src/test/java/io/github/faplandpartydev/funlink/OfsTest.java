// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.security.SecureRandom;
import java.util.ArrayList;
import java.util.Base64;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.OptionalDouble;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.function.Supplier;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.Test;

class OfsTest {
    private static final SecureRandom RANDOM = new SecureRandom();

    private final List<OfsEvent> events = new CopyOnWriteArrayList<>();

    @AfterEach
    void clearPort() {
        System.clearProperty("funlink.port");
    }

    private OfsServer serve(OfsOptions options) {
        return Ofs.serve(options, events::add);
    }

    private static OfsOptions local() {
        return OfsOptions.of("My Game").withId("test-" + java.util.UUID.randomUUID()).withVersion("1.0.0")
                .withAnnounce(false);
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

    private <T extends OfsEvent> T next(Class<T> type) throws InterruptedException {
        return waitFor(() -> events.stream().filter(type::isInstance).map(type::cast).findFirst());
    }

    private static Map<String, Object> event(String name, Object data) {
        var map = new java.util.LinkedHashMap<String, Object>();
        map.put("type", "event");
        map.put("name", name);
        map.put("data", data);
        return map;
    }

    private static String command(String name, Object data) {
        var map = new java.util.LinkedHashMap<String, Object>();
        map.put("type", "command");
        map.put("name", name);
        map.put("data", data);
        return Json.write(map);
    }

    private static final Map<String, Object> STATE = Map.of(
            "outputs", List.of(Map.of(
                    "id", "serial:0", "kind", "Serial", "detail", "/dev/ttyUSB0", "status", "connected",
                    "rate", 60, "extra", true,
                    "axes", List.of(Map.of("axis", "L0", "enabled", true, "minimum", 0.0, "maximum", 1.0)))),
            "axes", List.of(Map.of("axis", "L0", "name", "Up/Down", "script", "round.funscript", "syncing", false)),
            "playback", Map.of("media", "round.mp4", "playing", true, "position", 12.3, "duration", 60.0, "speed", 1.0));

    @Test
    void replaysStateInOrderToNewPlayers() throws Exception {
        try (var ofs = serve(local())) {
            assertEquals("ws://127.0.0.1:" + ofs.port() + "/ofs", ofs.endpoint());
            var script = Map.of("actions", List.of(Map.of("at", 0, "pos", 50)));
            ofs.setTime(12.5);
            ofs.setPlaying(true);
            ofs.setScript("round.funscript", script);
            ofs.setDuration(60.5);
            ofs.setMedia("/videos/round.mp4");
            ofs.setScript("other.funscript", script);
            ofs.removeScript("other.funscript");
            try (var client = WsClient.connect(ofs.port(), "/ofs")) {
                assertEquals(event("media_change", Map.of("path", "/videos/round.mp4")), client.readMessage());
                assertEquals(event("duration_change", Map.of("duration", 60.5)), client.readMessage());
                assertEquals(event("funscript_change",
                                Map.of("name", "round.funscript", "funscript", Map.of("actions",
                                        List.of(Map.of("at", 0L, "pos", 50L))))),
                        client.readMessage());
                assertEquals(event("play_change", Map.of("playing", true)), client.readMessage());
                assertEquals(event("time_change", Map.of("time", 12.5)), client.readMessage());
                var connected = next(OfsEvent.Connected.class);
                assertFalse(connected.player().extended());
                assertEquals(List.of(connected.player()), ofs.players());
            }
            next(OfsEvent.Disconnected.class);
        }
    }

    @Test
    void broadcastsToEveryPlayer() throws Exception {
        try (var ofs = serve(local());
                var first = WsClient.connect(ofs.port(), "/ofs");
                var second = WsClient.connect(ofs.port(), "/ofs")) {
            waitFor(() -> ofs.players().size() == 2 ? Optional.of(true) : Optional.empty());
            ofs.setTime(3.25);
            assertEquals(event("time_change", Map.of("time", 3.25)), first.readMessage());
            assertEquals(event("time_change", Map.of("time", 3.25)), second.readMessage());
            ofs.clearScripts();
            assertEquals(event("project_change", Map.of()), first.readMessage());
            assertEquals(event("project_change", Map.of()), second.readMessage());
            ofs.setMedia(null);
            var media = new java.util.HashMap<String, Object>();
            media.put("path", null);
            assertEquals(event("media_change", media), second.readMessage());
        }
    }

    @Test
    void speaksTheExtension() throws Exception {
        try (var ofs = serve(local()); var client = WsClient.connect(ofs.port(), "/ofs")) {
            client.sendText(command("device_hello",
                    Map.of("protocol", 2, "application", "RustyFunPlayer", "version", "0.2.0")));
            assertEquals(event("device_hello", Map.of("protocol", 1L, "application", "My Game", "version", "1.0.0")),
                    client.readMessage());
            var hello = next(OfsEvent.Hello.class);
            assertEquals(Optional.of("RustyFunPlayer"), hello.player().application());
            assertEquals(Optional.of("0.2.0"), hello.player().version());
            assertTrue(hello.player().extended());

            client.sendText(command("device_state", STATE));
            var state = next(OfsEvent.Devices.class).state();
            var output = state.outputs().get(0);
            assertEquals("serial:0", output.id());
            assertEquals("connected", output.status());
            assertEquals(Optional.empty(), output.error());
            assertEquals(OptionalDouble.of(60), output.rate());
            assertEquals(List.of(new DeviceOutputAxis("L0", true, 0.0, 1.0)), output.axes());
            assertEquals(new DeviceAxis("L0", "Up/Down", Optional.of("round.funscript"), Optional.empty(),
                    Optional.empty(), false), state.axes().get(0));
            assertEquals(Optional.of(new PlaybackState(Optional.of("round.mp4"), true, 12.3, OptionalDouble.of(60), 1)),
                    state.playback());
            assertEquals(Optional.of(state), ofs.players().get(0).devices());

            ofs.setRange(null, "serial:0", "L0", 0.1, 0.9);
            assertEquals(event("device_set_range",
                            Map.of("output", "serial:0", "axis", "L0", "minimum", 0.1, "maximum", 0.9)),
                    client.readMessage());
            ofs.setRange(hello.player().id(), "serial:0", "L0", 0.25, 0.5);
            assertEquals(event("device_set_range",
                            Map.of("output", "serial:0", "axis", "L0", "minimum", 0.25, "maximum", 0.5)),
                    client.readMessage());

            assertThrows(FunlinkException.class, () -> ofs.setRange("serial:0", "L0", 0.5, 0.5));
            assertThrows(FunlinkException.class, () -> ofs.setRange("serial:0", "L0", -0.1, 0.5));
            assertThrows(FunlinkException.class, () -> ofs.setRange("serial:0", "L0", 0.1, 1.1));
            assertThrows(FunlinkException.class, () -> ofs.setRange("serial:0", "", 0.1, 0.5));
            assertThrows(FunlinkException.class, () -> ofs.setRange("serial:0", "L0", Double.NaN, 0.5));
            assertEquals(ErrorCode.INVALID_ARGUMENT,
                    assertThrows(FunlinkException.class, () -> ofs.setTime(Double.POSITIVE_INFINITY)).code());
            assertThrows(FunlinkException.class, () -> ofs.setScript("", Map.of()));
            assertThrows(FunlinkException.class, () -> ofs.setScript("x.funscript", Map.of("a", new Object())));
        }
    }

    @Test
    void speaksEarlierNamesToLegacyPlayers() throws Exception {
        try (var ofs = serve(local()); var client = WsClient.connect(ofs.port(), "/ofs")) {
            client.sendText(command("rfp_hello", Map.of("protocol", 1, "application", "Old Player")));
            var answer = new java.util.HashMap<String, Object>(Map.of("protocol", 1L, "application", "My Game"));
            answer.put("version", "1.0.0");
            assertEquals(event("fapland_hello", answer), client.readMessage());
            var legacyHello = next(OfsEvent.Hello.class).player();
            assertEquals(Optional.of("Old Player"), legacyHello.application());
            assertEquals(List.of(), legacyHello.features());
            client.sendText(command("rfp_state", STATE));
            assertEquals("serial:0", next(OfsEvent.Devices.class).state().outputs().get(0).id());
            ofs.setRange("serial:0", "L0", 0.1, 0.9);
            assertEquals(event("fapland_set_range",
                            Map.of("output", "serial:0", "axis", "L0", "minimum", 0.1, "maximum", 0.9)),
                    client.readMessage());

            // A later device_hello switches to the new names for good.
            client.sendText(command("device_hello", Map.of("protocol", 1, "application", "Old Player")));
            assertEquals("device_hello", client.readMessage().get("name"));
            client.sendText(command("mfp_hello", Map.of("protocol", 1, "application", "Old Player")));
            ofs.setRange("serial:0", "L0", 0.2, 0.8);
            assertEquals("device_set_range", client.readMessage().get("name"));
        }
    }

    @Test
    void reportsCommands() throws Exception {
        try (var ofs = serve(local()); var client = WsClient.connect(ofs.port(), "/ofs")) {
            client.sendText("not json");
            client.sendText(command("change_time", Map.of("time", 4.5)));
            var command = next(OfsEvent.Command.class);
            assertEquals("change_time", command.name());
            assertEquals(Map.of("time", 4.5), command.data());
            assertEquals(1, events.stream().filter(OfsEvent.Command.class::isInstance).count());
        }
    }

    @Test
    void plainServerReportsExtensionCommandsAsCommands() throws Exception {
        try (var ofs = serve(local().withExtended(false)); var client = WsClient.connect(ofs.port(), "/ofs")) {
            client.sendText(command("device_hello", Map.of("protocol", 1, "application", "X")));
            assertEquals("device_hello", next(OfsEvent.Command.class).name());
            ofs.setTime(1);
            assertEquals("time_change", client.readMessage().get("name"));
        }
    }

    @Test
    void refusesForeignRequests() throws Exception {
        try (var ofs = serve(local())) {
            int port = ofs.port();
            var host = "Host: 127.0.0.1:" + port;
            assertTrue(WsClient.raw(port, "/ofs", host, "Origin: https://example.org").startsWith("HTTP/1.1 403"));
            assertTrue(WsClient.raw(port, "/ofs", "Host: example.org:" + port).startsWith("HTTP/1.1 403"));
            assertTrue(WsClient.raw(port, "/nope", host).startsWith("HTTP/1.1 404"));
            assertTrue(WsClient.raw(port, "/ofs", "Host: localhost:" + port).startsWith("HTTP/1.1 101"));
            var plain = new Socket("127.0.0.1", port);
            try (plain) {
                plain.getOutputStream().write(("GET /ofs HTTP/1.1\r\n" + host + "\r\n\r\n")
                        .getBytes(StandardCharsets.US_ASCII));
                var response = new String(plain.getInputStream().readAllBytes(), StandardCharsets.US_ASCII);
                assertTrue(response.startsWith("HTTP/1.1 426"), response);
            }
        }
    }

    @Test
    void limitsPlayersAndMessageSize() throws Exception {
        try (var ofs = serve(local())) {
            var clients = new ArrayList<WsClient>();
            try {
                for (int i = 0; i < 16; i++) clients.add(WsClient.connect(ofs.port(), "/ofs"));
                assertTrue(WsClient.raw(ofs.port(), "/ofs", "Host: 127.0.0.1:" + ofs.port())
                        .startsWith("HTTP/1.1 503"));
                var big = clients.get(0);
                // Only the header: the server refuses before it reads the payload.
                int size = 256 * 1024 + 1;
                big.out.write(new byte[] {(byte) 0x81, (byte) 0xff, 0, 0, 0, 0, 0, (byte) (size >>> 16),
                        (byte) (size >>> 8), (byte) size, 1, 2, 3, 4});
                var close = big.readFrame();
                assertEquals(8, close.opcode());
                assertEquals(1009, ((close.payload()[0] & 0xff) << 8) | (close.payload()[1] & 0xff));
            } finally {
                for (var client : clients) client.close();
            }
        }
    }

    @Test
    void handlesFragmentsPingsAndBinaryFrames() throws Exception {
        try (var ofs = serve(local()); var client = WsClient.connect(ofs.port(), "/ofs")) {
            var bytes = command("change_play", Map.of("playing", true)).getBytes(StandardCharsets.UTF_8);
            client.sendFrame(false, 1, java.util.Arrays.copyOfRange(bytes, 0, 10));
            client.sendFrame(true, 9, "hi".getBytes(StandardCharsets.UTF_8));
            client.sendFrame(false, 0, java.util.Arrays.copyOfRange(bytes, 10, 20));
            client.sendFrame(true, 0, java.util.Arrays.copyOfRange(bytes, 20, bytes.length));
            var pong = client.readFrame();
            assertEquals(10, pong.opcode());
            assertEquals("hi", new String(pong.payload(), StandardCharsets.UTF_8));
            assertEquals(Map.of("playing", true), next(OfsEvent.Command.class).data());

            client.sendFrame(true, 1, new byte[] {(byte) 0xff, '{', '}'});
            client.sendFrame(true, 2, command("change_playbackspeed", Map.of("speed", 2)).getBytes(StandardCharsets.UTF_8));
            waitFor(() -> events.stream().filter(OfsEvent.Command.class::isInstance).map(OfsEvent.Command.class::cast)
                    .filter(c -> c.name().equals("change_playbackspeed")).findFirst());
        }
    }

    @Test
    void announcesBothServicesToHubs() throws Exception {
        try (var socket = new ServerSocket(0)) {
            System.setProperty("funlink.port", String.valueOf(socket.getLocalPort()));
        }
        var found = new CopyOnWriteArrayList<HubEvent>();
        try (var hub = Funlink.hub(HubOptions.of("Hub", Protocol.OFS_WS_EXTENDED, Protocol.OFS_WS), found::add);
                var ofs = serve(OfsOptions.of("My Game").withId("my-game").withVersion("1.0.0"))) {
            var peer = waitFor(() -> found.stream().filter(HubEvent.Found.class::isInstance).findFirst()).peer();
            assertEquals("my-game", peer.id());
            assertEquals("My Game", peer.name());
            assertEquals(List.of(Service.of(Protocol.OFS_WS_EXTENDED, ofs.endpoint()), Service.of(Protocol.OFS_WS, ofs.endpoint())),
                    peer.usable());
            waitFor(() -> ofs.hubs().stream().findFirst());
        }
        assertEquals(ErrorCode.INVALID_ARGUMENT,
                assertThrows(FunlinkException.class, () -> Ofs.serve(OfsOptions.of("No ID"))).code());
    }

    @Test
    void derivesTheDefaultPortFromTheId() {
        assertEquals(21976, Ofs.defaultPort("my-game"));
        assertEquals(20445, Ofs.defaultPort("fapland"));
        assertEquals(25112, Ofs.defaultPort("org.fapland.app"));
        assertEquals(22220, Ofs.defaultPort("a"));
        assertEquals(20087, Ofs.defaultPort("Castle-of-Temptation"));
    }

    /** How many ports after the derived one {@code port} is, wrapping from 29999 to 20000. */
    private static int probes(String id, int port) {
        return Math.floorMod(port - Ofs.defaultPort(id), 10000);
    }

    private static boolean free(int port) {
        try (var socket = new ServerSocket()) {
            socket.bind(new java.net.InetSocketAddress("127.0.0.1", port));
            return true;
        } catch (IOException e) {
            return false;
        }
    }

    @Test
    void bindsThePortDerivedFromTheIdOrTheNextFreeOne() throws Exception {
        var options = local();
        var id = options.id().orElseThrow();
        try (var ofs = serve(options)) {
            assertTrue(probes(id, ofs.port()) < 100, ofs.endpoint());
            assertEquals("ws://127.0.0.1:" + ofs.port() + "/ofs", ofs.endpoint());
            if (ofs.port() == Ofs.defaultPort(id)) {
                // The same ID finds its port occupied and takes a later one.
                try (var again = serve(local().withId(id))) {
                    assertTrue(probes(id, again.port()) >= 1 && probes(id, again.port()) < 100, again.endpoint());
                }
            }
        }

        // Occupies the derived port of a fresh ID whose next port is free.
        while (true) {
            var other = local();
            var otherId = other.id().orElseThrow();
            int derived = Ofs.defaultPort(otherId);
            int next = derived == 29999 ? 20000 : derived + 1;
            if (!free(next)) continue;
            try (var occupant = new ServerSocket()) {
                occupant.bind(new java.net.InetSocketAddress("127.0.0.1", derived));
                try (var ofs = serve(other)) {
                    if (ofs.port() != next) assertTrue(probes(otherId, ofs.port()) < 100); // raced with another program
                    else assertEquals(next, ofs.port());
                }
                break;
            } catch (java.net.BindException busy) {
                // Try another ID.
            }
        }
    }

    @Test
    void manualPortBindsExactlyThatPort() throws Exception {
        int port;
        try (var socket = new ServerSocket(0)) {
            port = socket.getLocalPort();
        }
        var noId = OfsOptions.of("My Game").withAnnounce(false);
        try (var ofs = serve(noId.withManualPort(port).withPath("/script"))) {
            assertEquals("ws://127.0.0.1:" + port + "/script", ofs.endpoint());
            WsClient.connect(port, "/script").close();
            var taken = assertThrows(FunlinkException.class, () -> serve(local().withManualPort(port)));
            assertEquals(ErrorCode.NO_PORT, taken.code());
        }
        assertEquals(ErrorCode.INVALID_ARGUMENT,
                assertThrows(FunlinkException.class, () -> local().withManualPort(0)).code());
        assertEquals(ErrorCode.INVALID_ARGUMENT,
                assertThrows(FunlinkException.class, () -> serve(noId)).code());
        assertEquals(ErrorCode.INVALID_ARGUMENT,
                assertThrows(FunlinkException.class, () -> local().withPath("ofs")).code());
    }

    @Test
    void closeClosesPlayersAndIsIdempotent() throws Exception {
        var ofs = serve(local());
        var client = WsClient.connect(ofs.port(), "/ofs");
        next(OfsEvent.Connected.class);
        var closing = new Thread(ofs::close);
        closing.start();
        var close = client.readFrame();
        assertEquals(8, close.opcode());
        assertEquals(1001, ((close.payload()[0] & 0xff) << 8) | (close.payload()[1] & 0xff));
        client.sendFrame(true, 8, close.payload());
        assertEquals(-1, client.in.read());
        client.close();
        closing.join();
        next(OfsEvent.Disconnected.class);
        ofs.close();
        assertTrue(ofs.players().isEmpty());
        ofs.setTime(1);
    }

    /** Sends device_hello with these features and reads the answer. */
    private static void hello(WsClient client, String... features) throws IOException {
        var data = new java.util.LinkedHashMap<String, Object>();
        data.put("protocol", 1);
        data.put("application", "Player");
        data.put("features", List.of(features));
        client.sendText(command("device_hello", data));
        assertEquals("device_hello", client.readMessage().get("name"));
    }

    private static List<?> actionsOf(Map<?, ?> message) {
        var data = (Map<?, ?>) message.get("data");
        if (message.get("name").equals("funscript_append")) return (List<?>) data.get("actions");
        return (List<?>) ((Map<?, ?>) data.get("funscript")).get("actions");
    }

    private static long at(Object action) {
        return ((Number) ((Map<?, ?>) action).get("at")).longValue();
    }

    @Test
    void parsesHelloFeatures() throws Exception {
        try (var ofs = serve(local()); var client = WsClient.connect(ofs.port(), "/ofs")) {
            client.sendText(command("device_hello", Map.of("protocol", 1, "application", "P",
                    "features", List.of("funscript_append", 5, "future", "future"))));
            client.readMessage();
            assertEquals(List.of("funscript_append", "future"), next(OfsEvent.Hello.class).player().features());
        }
    }

    @Test
    void appendsOnlyNewActionsToFeaturePlayers() throws Exception {
        try (var ofs = serve(local()); var client = WsClient.connect(ofs.port(), "/ofs")) {
            hello(client, "funscript_append");
            try (var live = ofs.liveScript("live.funscript")) {
                var created = client.readMessage();
                assertEquals("funscript_change", created.get("name"));
                assertEquals(Map.of("version", "1.0", "inverted", false, "range", 100L, "actions", List.of()),
                        ((Map<?, ?>) created.get("data")).get("funscript"));

                long start = System.nanoTime();
                live.push(100, 10);
                live.push(200, 90.5);
                var append = client.readMessage();
                assertTrue(System.nanoTime() - start < 1_000_000_000L);
                assertEquals(event("funscript_append", Map.of("name", "live.funscript", "actions",
                        List.of(Map.of("at", 100L, "pos", 10L), Map.of("at", 200L, "pos", 90.5)))), append);

                var batch = new ArrayList<LiveScript.Action>();
                for (int i = 0; i < 2500; i++) batch.add(new LiveScript.Action(300 + i, i % 101));
                live.pushAll(batch);
                live.flush();
                var sizes = new ArrayList<Integer>();
                for (int i = 0; i < 3; i++) {
                    var chunk = client.readMessage();
                    assertEquals("funscript_append", chunk.get("name"));
                    sizes.add(actionsOf(chunk).size());
                    if (i == 0) assertEquals(300, at(actionsOf(chunk).get(0)));
                }
                assertEquals(List.of(1000, 1000, 500), sizes);
            }
            assertEquals(event("funscript_remove", Map.of("name", "live.funscript")), client.readMessage());
        }
    }

    @Test
    void throttlesWholeScriptsToPlainPlayers() throws Exception {
        try (var ofs = serve(local()); var client = WsClient.connect(ofs.port(), "/ofs")) {
            var live = ofs.liveScript("live.funscript");
            assertEquals(0, actionsOf(client.readMessage()).size());
            int count = 60;
            var times = new CopyOnWriteArrayList<Long>();
            var last = new java.util.concurrent.atomic.AtomicReference<List<?>>();
            var reader = new Thread(() -> {
                try {
                    while (last.get() == null || last.get().size() < count) {
                        var message = client.readMessage();
                        assertEquals("funscript_change", message.get("name"));
                        times.add(System.nanoTime());
                        last.set(actionsOf(message));
                    }
                } catch (IOException e) {
                    throw new java.io.UncheckedIOException(e);
                }
            });
            reader.start();
            for (int i = 0; i < count; i++) {
                live.push(i * 100L, 50);
                Thread.sleep(10);
            }
            reader.join(5000);
            assertEquals(count, last.get().size());
            assertTrue(times.size() >= 2 && times.size() <= 5, "messages: " + times.size());
            for (int i = 1; i < times.size(); i++) {
                assertTrue(times.get(i) - times.get(i - 1) >= 200_000_000L, "resent too often");
            }
        }
    }

    @Test
    void replaysLiveScriptsToLatePlayersThenAppends() throws Exception {
        try (var ofs = serve(local())) {
            ofs.setScript("a.funscript", Map.of("actions", List.of()));
            var live = ofs.liveScript("live.funscript", 3);
            for (int i = 1; i <= 5; i++) live.push(i * 100L, 50);
            live.flush();
            try (var client = WsClient.connect(ofs.port(), "/ofs")) {
                assertEquals("a.funscript", ((Map<?, ?>) client.readMessage().get("data")).get("name"));
                var replay = client.readMessage();
                assertEquals("live.funscript", ((Map<?, ?>) replay.get("data")).get("name"));
                assertEquals(List.of(300L, 400L, 500L), actionsOf(replay).stream().map(OfsTest::at).toList());
                hello(client, "funscript_append");
                live.push(600, 0);
                live.flush();
                var append = client.readMessage();
                assertEquals("funscript_append", append.get("name"));
                assertEquals(List.of(600L), actionsOf(append).stream().map(OfsTest::at).toList());
            }
        }
    }

    @Test
    void sendsOnlyTheNewestActionsThatFitInOneMessage() throws Exception {
        try (var ofs = serve(local())) {
            var live = ofs.liveScript("live.funscript", 20000);
            var batch = new ArrayList<LiveScript.Action>();
            for (int i = 0; i < 20000; i++) batch.add(new LiveScript.Action(1_000_000L + i, 12.345678));
            live.pushAll(batch);
            live.flush();
            try (var client = WsClient.connect(ofs.port(), "/ofs")) {
                var frame = client.readFrame();
                assertTrue(frame.payload().length <= 256 * 1024, "payload: " + frame.payload().length);
                var actions = actionsOf((Map<?, ?>) Json.parse(new String(frame.payload(), StandardCharsets.UTF_8)));
                assertTrue(actions.size() > 1000 && actions.size() < 20000, "actions: " + actions.size());
                assertEquals(1_019_999L, at(actions.get(actions.size() - 1)));
                assertEquals(1_020_000L - actions.size(), at(actions.get(0)));
            }
        }
    }

    @Test
    void rejectsBadActionsAndEndsWithTheScript() throws Exception {
        try (var ofs = serve(local()); var client = WsClient.connect(ofs.port(), "/ofs")) {
            hello(client, "funscript_append");
            assertThrows(FunlinkException.class, () -> ofs.liveScript(""));
            assertThrows(FunlinkException.class, () -> ofs.liveScript("x.funscript", 0));
            var live = ofs.liveScript("live.funscript");
            client.readMessage();
            live.push(100, 50);
            for (var bad : List.<Runnable>of(
                    () -> live.push(100, 50), () -> live.push(50, 50), () -> live.push(200, -1),
                    () -> live.push(200, 100.5), () -> live.push(200, Double.NaN), () -> live.push(-5, 50),
                    () -> live.pushAll(List.of(new LiveScript.Action(300, 1), new LiveScript.Action(300, 2))))) {
                assertEquals(ErrorCode.INVALID_ARGUMENT, assertThrows(FunlinkException.class, bad::run).code());
            }
            live.flush();
            assertEquals(1, actionsOf(client.readMessage()).size());

            live.clear();
            var cleared = client.readMessage();
            assertEquals("funscript_change", cleared.get("name"));
            assertEquals(0, actionsOf(cleared).size());
            live.push(10, 50); // Times start over after clear.

            live.remove();
            assertEquals(event("funscript_remove", Map.of("name", "live.funscript")), client.readMessage());
            live.remove();
            assertThrows(FunlinkException.class, () -> live.push(20, 50));

            var replaced = ofs.liveScript("other.funscript");
            client.readMessage();
            ofs.setScript("other.funscript", Map.of("actions", List.of()));
            assertThrows(FunlinkException.class, () -> replaced.push(1, 50));
            var cleared2 = ofs.liveScript("third.funscript");
            ofs.clearScripts();
            assertThrows(FunlinkException.class, () -> cleared2.clear());
        }
    }

    /** A minimal WebSocket client that masks its frames, as RFC 6455 requires. */
    private static final class WsClient implements AutoCloseable {
        record Frame(int opcode, byte[] payload) {}

        final Socket socket;
        final InputStream in;
        final OutputStream out;

        private WsClient(Socket socket) throws IOException {
            this.socket = socket;
            this.in = socket.getInputStream();
            this.out = socket.getOutputStream();
        }

        private static String upgrade(Socket socket, String path, String... headers) throws IOException {
            socket.setSoTimeout(3000);
            var key = new byte[16];
            RANDOM.nextBytes(key);
            var request = "GET " + path + " HTTP/1.1\r\n" + String.join("\r\n", headers)
                    + "\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n"
                    + "Sec-WebSocket-Key: " + Base64.getEncoder().encodeToString(key) + "\r\n\r\n";
            socket.getOutputStream().write(request.getBytes(StandardCharsets.US_ASCII));
            var head = new ByteArrayOutputStream();
            var in = socket.getInputStream();
            while (!head.toString(StandardCharsets.US_ASCII).endsWith("\r\n\r\n")) {
                int b = in.read();
                if (b < 0) break;
                head.write(b);
            }
            return head.toString(StandardCharsets.US_ASCII);
        }

        static WsClient connect(int port, String path) throws IOException {
            var socket = new Socket("127.0.0.1", port);
            var head = upgrade(socket, path, "Host: 127.0.0.1:" + port);
            assertTrue(head.startsWith("HTTP/1.1 101"), head);
            return new WsClient(socket);
        }

        /** Sends an upgrade request with exact headers and returns the response head. */
        static String raw(int port, String path, String... headers) throws IOException {
            try (var socket = new Socket("127.0.0.1", port)) {
                return upgrade(socket, path, headers);
            }
        }

        void sendFrame(boolean fin, int opcode, byte[] payload) throws IOException {
            var frame = new ByteArrayOutputStream();
            frame.write((fin ? 0x80 : 0) | opcode);
            int n = payload.length;
            if (n < 126) {
                frame.write(0x80 | n);
            } else if (n < 65536) {
                frame.write(0x80 | 126);
                frame.write(n >>> 8);
                frame.write(n);
            } else {
                frame.write(0x80 | 127);
                for (int i = 7; i >= 0; i--) frame.write((int) ((long) n >>> (8 * i)));
            }
            var mask = new byte[4];
            RANDOM.nextBytes(mask);
            frame.write(mask);
            for (int i = 0; i < n; i++) frame.write(payload[i] ^ mask[i & 3]);
            out.write(frame.toByteArray());
            out.flush();
        }

        void sendText(String text) throws IOException {
            sendFrame(true, 1, text.getBytes(StandardCharsets.UTF_8));
        }

        Frame readFrame() throws IOException {
            int first = in.read();
            int second = in.read();
            if (first < 0 || second < 0) throw new IOException("closed");
            assertEquals(0, second & 0x80, "server frames are not masked");
            long length = second & 0x7f;
            if (length == 126) length = ((in.read() & 0xff) << 8) | (in.read() & 0xff);
            else if (length == 127) {
                length = 0;
                for (int i = 0; i < 8; i++) length = (length << 8) | (in.read() & 0xff);
            }
            return new Frame(first & 0x0f, in.readNBytes((int) length));
        }

        Map<?, ?> readMessage() throws IOException {
            while (true) {
                var frame = readFrame();
                if (frame.opcode() == 1) {
                    return (Map<?, ?>) Json.parse(new String(frame.payload(), StandardCharsets.UTF_8));
                }
            }
        }

        @Override
        public void close() throws IOException {
            socket.close();
        }
    }
}
