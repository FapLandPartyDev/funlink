// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;
import java.io.IOException;
import java.io.InputStream;
import java.io.UncheckedIOException;
import java.net.BindException;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.nio.ByteBuffer;
import java.nio.charset.CharacterCodingException;
import java.nio.charset.CodingErrorAction;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Optional;
import java.util.UUID;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;
import java.util.function.Consumer;

/** A running hub, created by {@link Funlink#hub(HubOptions, Consumer)}. Close it on exit. */
public final class Hub implements AutoCloseable {
    private static final long EXPIRY_NS = TimeUnit.SECONDS.toNanos(15);
    private static final long MIN_GAP_NS = TimeUnit.MILLISECONDS.toNanos(200);
    private static final int MAX_PEERS = 64;
    private static final int MAX_BODY = 96 * 1024;
    // Oversized bodies are read up to this size so that the client sees the 413.
    private static final int MAX_DRAIN = 1024 * 1024;

    private static final class Entry {
        Peer peer;
        long seen;

        Entry(Peer peer, long seen) {
            this.peer = peer;
            this.seen = seen;
        }
    }

    private final HubInfo info;
    private final List<Protocol> supported;
    private final boolean allowBrowsers;
    private final Consumer<HubEvent> onEvent;
    private final Map<String, Entry> entries = new LinkedHashMap<>();
    private final String uid = Hub.readUid();
    private final ExecutorService workers = Executors.newCachedThreadPool(Hub::daemon);
    private final ScheduledExecutorService sweeper = Executors.newSingleThreadScheduledExecutor(Hub::daemon);
    private final HttpServer server;
    private final int port;

    Hub(HubOptions options, Consumer<HubEvent> onEvent) {
        this.info = new HubInfo(options.id().orElseGet(() -> UUID.randomUUID().toString()), options.name(), options.version());
        this.supported = options.supports();
        this.allowBrowsers = options.allowBrowsers();
        this.onEvent = onEvent;
        this.server = listen();
        this.port = server.getAddress().getPort();
        server.createContext("/", this::handle);
        server.setExecutor(workers);
        server.start();
        sweeper.scheduleAtFixedRate(this::sweep, 1, 1, TimeUnit.SECONDS);
    }

    private static Thread daemon(Runnable runnable) {
        var thread = new Thread(runnable, "funlink-hub");
        thread.setDaemon(true);
        return thread;
    }

    /** {@return who this hub is} */
    public HubInfo info() {
        return info;
    }

    /** {@return the port this hub listens on} */
    public int port() {
        return port;
    }

    /** {@return the peers this hub knows, in the order they were found} */
    public synchronized List<Peer> peers() {
        return entries.values().stream().map(entry -> entry.peer).toList();
    }

    /**
     * Records what the user did with a peer. {@link PeerState#DISMISSED} lasts until the peer restarts.
     *
     * @param peer a snapshot of the peer
     * @param state {@link PeerState#AVAILABLE}, {@link PeerState#CONNECTED} or {@link PeerState#DISMISSED}
     * @return the new snapshot, or empty when the peer is gone or restarted
     * @throws IllegalArgumentException if the state is {@link PeerState#UNSUPPORTED}, which the hub computes
     */
    public synchronized Optional<Peer> setState(Peer peer, PeerState state) {
        if (state == PeerState.UNSUPPORTED) throw new IllegalArgumentException("unsupported is computed by the hub");
        var entry = entries.get(key(peer.origin(), peer.id()));
        if (entry == null || !entry.peer.session().equals(peer.session())) return Optional.empty();
        var next = snapshot(entry.peer.id(), entry.peer.session(), announcement(entry.peer), peer.origin(), state);
        if (next.state() != entry.peer.state()) {
            entry.peer = next;
            emit(new HubEvent.Updated(next));
        }
        return Optional.of(next);
    }

    /** Stops the hub. Peers are forgotten without events. */
    @Override
    public void close() {
        sweeper.shutdownNow();
        server.stop(0);
        workers.shutdownNow();
    }

    private static HttpServer listen() {
        for (int candidate : Wire.ports()) {
            try {
                var address = InetAddress.getByAddress(new byte[] {127, 0, 0, 1});
                return HttpServer.create(new InetSocketAddress(address, candidate), 0);
            } catch (BindException taken) {
                // Tries the next port.
            } catch (IOException e) {
                throw new UncheckedIOException(e);
            }
        }
        throw new FunlinkException(ErrorCode.NO_PORT, "every Funlink port is taken");
    }

    private static String key(Optional<String> origin, String id) {
        return origin.orElse("") + "\n" + id;
    }

    private static Announcement announcement(Peer peer) {
        return new Announcement(peer.id(), peer.name(), peer.version(), peer.icon(), peer.services(), peer.ext());
    }

    private Peer snapshot(String id, String session, Announcement record, Optional<String> origin, PeerState state) {
        var usable = record.services().stream().filter(service -> supported.contains(service.protocol())).toList();
        var next = usable.isEmpty()
                ? PeerState.UNSUPPORTED
                : state == PeerState.UNSUPPORTED ? PeerState.AVAILABLE : state;
        return new Peer(id, session, record.name(), record.version(), record.icon(), record.services(), record.ext(),
                origin, next, usable);
    }

    private void emit(HubEvent event) {
        Funlink.call(() -> onEvent.accept(event));
    }

    private synchronized void sweep() {
        long now = System.nanoTime();
        var iterator = entries.values().iterator();
        while (iterator.hasNext()) {
            var entry = iterator.next();
            if (now - entry.seen > EXPIRY_NS) {
                iterator.remove();
                emit(new HubEvent.Lost(entry.peer, LostReason.EXPIRED));
            }
        }
    }

    private void handle(HttpExchange exchange) {
        try {
            respond(exchange);
        } catch (FunlinkException e) {
            fail(exchange, e.code(), e.getMessage());
        } catch (IOException | RuntimeException e) {
            fail(exchange, ErrorCode.INVALID_ANNOUNCE, "bad request");
        } finally {
            exchange.close();
        }
    }

    private void respond(HttpExchange exchange) throws IOException {
        var host = exchange.getRequestHeaders().getFirst("Host");
        if (!List.of("127.0.0.1:" + port, "localhost:" + port, "[::1]:" + port).contains(host)) {
            throw new FunlinkException(ErrorCode.FORBIDDEN, "the Host header was rejected");
        }
        var origin = Optional.ofNullable(exchange.getRequestHeaders().getFirst("Origin"));
        if (origin.isPresent()) {
            if (!allowBrowsers) throw new FunlinkException(ErrorCode.FORBIDDEN, "the Origin header was rejected");
            exchange.getResponseHeaders().set("Access-Control-Allow-Origin", origin.get());
            exchange.getResponseHeaders().set("Vary", "Origin");
        }
        if (!sameUser(exchange)) throw new FunlinkException(ErrorCode.FORBIDDEN, "the request came from another user");
        var path = exchange.getRequestURI().getRawPath();
        var method = exchange.getRequestMethod();
        boolean known = path.equals(Wire.PREFIX + "announce") || path.equals(Wire.PREFIX + "bye");
        if (method.equals("OPTIONS") && origin.isPresent() && known) {
            exchange.getResponseHeaders().set("Access-Control-Allow-Methods", "POST");
            exchange.getResponseHeaders().set("Access-Control-Allow-Headers", "Content-Type");
            exchange.sendResponseHeaders(204, -1);
            return;
        }
        if (!method.equals("POST") || !known) throw new FunlinkException(ErrorCode.NOT_FOUND, "unknown path");
        var body = readJson(exchange);
        if (path.endsWith("/bye")) {
            bye(body, origin);
            exchange.sendResponseHeaders(204, -1);
            return;
        }
        var state = announce(Wire.parse(body, true), origin);
        var reply = new LinkedHashMap<String, Object>();
        var hub = new LinkedHashMap<String, Object>();
        hub.put("id", info.id());
        hub.put("name", info.name());
        info.version().ifPresent(version -> hub.put("version", version));
        reply.put("hub", hub);
        reply.put("supported", supported.stream().map(Protocol::name).toList());
        reply.put("state", state.wire());
        send(exchange, 200, Json.write(reply));
    }

    private synchronized void bye(Object body, Optional<String> origin) {
        if (!(body instanceof Map<?, ?> map) || !(map.get("id") instanceof String id)) return;
        var key = key(origin, id);
        var entry = entries.get(key);
        if (entry != null && entry.peer.session().equals(map.get("session"))) {
            entries.remove(key);
            emit(new HubEvent.Lost(entry.peer, LostReason.BYE));
        }
    }

    private synchronized PeerState announce(Wire.Parsed record, Optional<String> origin) {
        var id = record.announcement().id();
        var key = key(origin, id);
        long now = System.nanoTime();
        var entry = entries.get(key);
        if (entry != null && now - entry.seen < MIN_GAP_NS) {
            throw new FunlinkException(ErrorCode.RATE_LIMITED, "announces are too frequent");
        }
        if (entry == null && entries.size() >= MAX_PEERS) {
            throw new FunlinkException(ErrorCode.RATE_LIMITED, "too many peers");
        }
        if (entry == null || !entry.peer.session().equals(record.session())) {
            var peer = snapshot(id, record.session(), record.announcement(), origin, PeerState.AVAILABLE);
            entries.put(key, new Entry(peer, now));
            if (entry != null) emit(new HubEvent.Lost(entry.peer, LostReason.RESTARTED));
            emit(new HubEvent.Found(peer));
            return peer.state();
        }
        var peer = snapshot(id, record.session(), record.announcement(), origin, entry.peer.state());
        entry.seen = now;
        if (!peer.equals(entry.peer)) {
            entry.peer = peer;
            emit(new HubEvent.Updated(peer));
        }
        return peer.state();
    }

    private static Object readJson(HttpExchange exchange) throws IOException {
        var length = exchange.getRequestHeaders().getFirst("Content-Length");
        if (length != null) {
            try {
                if (Long.parseLong(length.trim()) > MAX_DRAIN) throw tooLarge();
            } catch (NumberFormatException e) {
                throw new FunlinkException(ErrorCode.INVALID_ANNOUNCE, "bad request");
            }
        }
        byte[] bytes = new byte[MAX_BODY + 1];
        int size = 0;
        int total = 0;
        try (InputStream in = exchange.getRequestBody()) {
            byte[] buffer = new byte[8192];
            for (int read; (read = in.read(buffer)) != -1; ) {
                if (size < bytes.length) {
                    int copy = Math.min(read, bytes.length - size);
                    System.arraycopy(buffer, 0, bytes, size, copy);
                    size += copy;
                }
                total += read;
                if (total > MAX_DRAIN) break;
            }
        }
        if (total > MAX_BODY) throw tooLarge();
        try {
            var text = StandardCharsets.UTF_8.newDecoder()
                    .onMalformedInput(CodingErrorAction.REPORT)
                    .onUnmappableCharacter(CodingErrorAction.REPORT)
                    .decode(ByteBuffer.wrap(Arrays.copyOf(bytes, size)))
                    .toString();
            return Json.parse(text);
        } catch (CharacterCodingException | IllegalArgumentException e) {
            throw new FunlinkException(ErrorCode.INVALID_ANNOUNCE, "the body is not JSON");
        }
    }

    private static FunlinkException tooLarge() {
        return new FunlinkException(ErrorCode.TOO_LARGE, "the body exceeds 96 KiB");
    }

    private static void send(HttpExchange exchange, int status, String json) throws IOException {
        var bytes = json.getBytes(StandardCharsets.UTF_8);
        exchange.getResponseHeaders().set("Content-Type", "application/json");
        exchange.sendResponseHeaders(status, bytes.length);
        exchange.getResponseBody().write(bytes);
    }

    private static void fail(HttpExchange exchange, ErrorCode code, String message) {
        if (exchange.getResponseCode() != -1) return;
        var error = new LinkedHashMap<String, Object>();
        error.put("code", code.wire());
        error.put("message", message);
        exchange.getResponseHeaders().set("Connection", "close");
        try {
            send(exchange, code.status(), Json.write(error));
        } catch (IOException ignored) {
            // The client is gone.
        }
    }

    /** On Linux, whether the connecting process runs as this user. Elsewhere always true. */
    private boolean sameUser(HttpExchange exchange) {
        return sameUser(uid, exchange.getRemoteAddress().getPort(), exchange.getLocalAddress().getPort());
    }

    /**
     * Whether the loopback TCP connection from {@code remotePort} to {@code localPort} belongs to the user
     * {@code uid}. True when {@code uid} is null or the owner is unknown.
     */
    static boolean sameUser(String uid, int remotePort, int localPort) {
        if (uid == null) return true;
        var remote = String.format(":%04X", remotePort);
        var local = String.format(":%04X", localPort);
        try {
            for (var line : Files.readAllLines(Path.of("/proc/net/tcp"))) {
                var fields = line.trim().split("\\s+");
                if (fields.length > 7 && fields[1].endsWith(remote) && fields[2].endsWith(local)) {
                    return fields[7].equals(uid);
                }
            }
        } catch (IOException | UncheckedIOException e) {
            // Without /proc the owner is unknown.
        }
        return true;
    }

    /** This process's real user ID on Linux, or null. */
    static String readUid() {
        if (!System.getProperty("os.name", "").toLowerCase(Locale.ROOT).startsWith("linux")) return null;
        try {
            for (var line : Files.readAllLines(Path.of("/proc/self/status"))) {
                if (line.startsWith("Uid:")) return line.substring(4).trim().split("\\s+")[0];
            }
        } catch (IOException | UncheckedIOException e) {
            // Without /proc the owner is unknown.
        }
        return null;
    }
}
