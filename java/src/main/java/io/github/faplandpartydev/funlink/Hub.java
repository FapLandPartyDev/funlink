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

    private static final int MAX_LAN_PEERS = 64;
    private static final int MAX_LAN_PEERS_PER_ADDRESS = 8;
    private static final long STATUS_GAP_NS = TimeUnit.SECONDS.toNanos(1);

    private static final class Entry {
        Peer peer;
        long seen;
        // For local network peers: when each transport was last heard (null: never), and the beacon's ext.
        Long lastBeacon;
        Long lastMdns;
        Long lastStatus;
        Map<String, Object> beaconExt;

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
    private final LanHub lan;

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
        this.lan = options.lan() ? new LanHub(new LanHub.Listener() {
            @Override
            public byte[] record(Map<?, ?> record, InetAddress from, boolean beacon) {
                return lanRecord(record, from, beacon);
            }

            @Override
            public void bye(String id, String session, InetAddress from) {
                lanBye(id, session, from);
            }
        }, options.queryHosts()) : null;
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
        var entry = entries.get(key(peer));
        if (entry == null || !entry.peer.session().equals(peer.session())) return Optional.empty();
        var next = snapshot(entry.peer.id(), entry.peer.session(), announcement(entry.peer), peer.origin(),
                entry.peer.address(), state);
        if (next.state() != entry.peer.state()) {
            entry.peer = next;
            emit(new HubEvent.Updated(next));
        }
        return Optional.of(next);
    }

    /**
     * Searches the local network now: sends a DNS-SD query, and a beacon query to the multicast group, the
     * broadcast address and the query hosts. Does nothing unless {@link HubOptions#lan()} is on.
     */
    public void search() {
        if (lan != null) lan.search();
    }

    /** Stops the hub. Peers are forgotten without events. */
    @Override
    public void close() {
        if (lan != null) lan.close();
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
        return "h" + origin.orElse("") + "\n" + id;
    }

    private static String lanKey(InetAddress address, String id) {
        return "l" + address.getHostAddress() + "\n" + id;
    }

    private static String key(Peer peer) {
        return peer.address().map(address -> lanKey(address, peer.id())).orElseGet(() -> key(peer.origin(), peer.id()));
    }

    private static Announcement announcement(Peer peer) {
        return new Announcement(peer.id(), peer.name(), peer.version(), peer.icon(), peer.services(), peer.ext());
    }

    private Peer snapshot(String id, String session, Announcement record, Optional<String> origin,
            Optional<InetAddress> address, PeerState state) {
        var usable = record.services().stream().filter(service -> supported.contains(service.protocol())).toList();
        var next = usable.isEmpty()
                ? PeerState.UNSUPPORTED
                : state == PeerState.UNSUPPORTED ? PeerState.AVAILABLE : state;
        return new Peer(id, session, record.name(), record.version(), record.icon(), record.services(), record.ext(),
                origin, address, next, usable);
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
            } else if (entry.beaconExt != null && now - entry.lastBeacon > EXPIRY_NS) {
                // Only DNS-SD still hears this peer, so the beacon's ext is gone.
                entry.beaconExt = null;
                var record = announcement(entry.peer);
                var next = snapshot(entry.peer.id(), entry.peer.session(),
                        new Announcement(record.id(), record.name(), record.version(), record.icon(), record.services(),
                                Map.of()),
                        entry.peer.origin(), entry.peer.address(), entry.peer.state());
                if (!next.equals(entry.peer)) {
                    entry.peer = next;
                    emit(new HubEvent.Updated(next));
                }
            }
        }
    }

    /** The fields of a hub's answer to an announce. */
    private Map<String, Object> reply(PeerState state) {
        var reply = new LinkedHashMap<String, Object>();
        var hub = new LinkedHashMap<String, Object>();
        hub.put("id", info.id());
        hub.put("name", info.name());
        info.version().ifPresent(version -> hub.put("version", version));
        reply.put("hub", hub);
        reply.put("supported", supported.stream().map(Protocol::name).toList());
        reply.put("state", state.wire());
        return reply;
    }

    /** Handles a record heard on the local network and returns the {@code status} to send back, or null. */
    private byte[] lanRecord(Map<?, ?> raw, InetAddress address, boolean beacon) {
        Wire.Parsed record;
        try {
            record = Wire.parseLan(raw, address);
        } catch (FunlinkException e) {
            return null;
        }
        var id = record.announcement().id();
        var session = record.session();
        PeerState state;
        synchronized (this) {
            // A peer on this machine that also announces over HTTP is listed once, as the HTTP peer.
            if (entries.values().stream().anyMatch(e -> e.peer.address().isEmpty()
                    && e.peer.id().equals(id)
                    && e.peer.session().equals(session))) {
                return null;
            }
            var key = lanKey(address, id);
            long now = System.nanoTime();
            var entry = entries.get(key);
            // The same launch heard from another address, such as over a second interface, is only a sign of
            // life of the entry that already exists.
            if (entry == null || !entry.peer.session().equals(session)) {
                var first = entries.values().stream()
                        .filter(e -> e.peer.address().isPresent()
                                && e.peer.id().equals(id)
                                && e.peer.session().equals(session))
                        .findFirst();
                if (first.isPresent()) {
                    var alias = first.get();
                    alias.seen = now;
                    // A beacon announce still gets its status, which reports the entry's state.
                    if (!beacon || (alias.lastStatus != null && now - alias.lastStatus < STATUS_GAP_NS)) return null;
                    alias.lastStatus = now;
                    return status(id, session, alias.peer.state());
                }
            }
            if (entry != null) {
                var last = beacon ? entry.lastBeacon : entry.lastMdns;
                if (last != null && now - last < MIN_GAP_NS) return null;
            } else {
                long lanPeers = entries.values().stream().filter(e -> e.peer.address().isPresent()).count();
                long fromAddress = entries.values().stream()
                        .filter(e -> e.peer.address().equals(Optional.of(address)))
                        .count();
                if (lanPeers >= MAX_LAN_PEERS || fromAddress >= MAX_LAN_PEERS_PER_ADDRESS) return null;
            }
            boolean fresh = entry == null || !entry.peer.session().equals(session);
            var target = fresh ? new Entry(null, now) : entry;
            target.seen = now;
            var announcement = record.announcement();
            if (beacon) {
                target.lastBeacon = now;
                target.beaconExt = announcement.ext();
            } else {
                target.lastMdns = now;
                announcement = new Announcement(announcement.id(), announcement.name(), announcement.version(),
                        Optional.empty(), announcement.services(),
                        target.beaconExt == null ? Map.of() : target.beaconExt);
            }
            if (fresh) {
                target.peer = snapshot(id, session, announcement, Optional.empty(), Optional.of(address),
                        PeerState.AVAILABLE);
                entries.put(key, target);
                if (entry != null) emit(new HubEvent.Lost(entry.peer, LostReason.RESTARTED));
                emit(new HubEvent.Found(target.peer));
            } else {
                var peer = snapshot(id, session, announcement, Optional.empty(), Optional.of(address),
                        entry.peer.state());
                if (!peer.equals(entry.peer)) {
                    entry.peer = peer;
                    emit(new HubEvent.Updated(peer));
                }
            }
            if (!beacon || (target.lastStatus != null && now - target.lastStatus < STATUS_GAP_NS)) return null;
            target.lastStatus = now;
            state = target.peer.state();
        }
        return status(id, session, state);
    }

    private byte[] status(String id, String session, PeerState state) {
        var fields = new LinkedHashMap<String, Object>();
        fields.put("id", id);
        fields.put("session", session);
        fields.putAll(reply(state));
        return Beacon.encode(Beacon.STATUS, fields);
    }

    /** A bye from any address the launch was heard from removes its entry. */
    private synchronized void lanBye(String id, String session, InetAddress address) {
        var found = entries.entrySet().stream()
                .filter(e -> e.getValue().peer.address().isPresent()
                        && e.getValue().peer.id().equals(id)
                        && e.getValue().peer.session().equals(session))
                .findFirst();
        if (found.isPresent()) {
            entries.remove(found.get().getKey());
            emit(new HubEvent.Lost(found.get().getValue().peer, LostReason.BYE));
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
        send(exchange, 200, Json.write(reply(state)));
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
        if (entry == null && entries.values().stream().filter(e -> e.peer.address().isEmpty()).count() >= MAX_PEERS) {
            throw new FunlinkException(ErrorCode.RATE_LIMITED, "too many peers");
        }
        if (entry == null || !entry.peer.session().equals(record.session())) {
            var peer = snapshot(id, record.session(), record.announcement(), origin, Optional.empty(),
                    PeerState.AVAILABLE);
            // The same launch heard on the local network first is now listed as this peer.
            var copies = entries.values().iterator();
            while (copies.hasNext()) {
                var copy = copies.next();
                if (copy.peer.address().isPresent()
                        && copy.peer.id().equals(id)
                        && copy.peer.session().equals(record.session())) {
                    copies.remove();
                    emit(new HubEvent.Lost(copy.peer, LostReason.BYE));
                }
            }
            entries.put(key, new Entry(peer, now));
            if (entry != null) emit(new HubEvent.Lost(entry.peer, LostReason.RESTARTED));
            emit(new HubEvent.Found(peer));
            return peer.state();
        }
        var peer = snapshot(id, record.session(), record.announcement(), origin, Optional.empty(), entry.peer.state());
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
