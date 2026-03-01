// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.io.BufferedInputStream;
import java.io.BufferedOutputStream;
import java.io.ByteArrayOutputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.io.UncheckedIOException;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.ByteBuffer;
import java.nio.charset.CharacterCodingException;
import java.nio.charset.CodingErrorAction;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.Base64;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Objects;
import java.util.Optional;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.ThreadFactory;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicLong;
import java.util.function.Consumer;
import java.util.stream.IntStream;

/**
 * A running OpenFunscripter WebSocket server, created by {@link Ofs#serve(OfsOptions, Consumer)}. Close it
 * on exit.
 *
 * <p>The server keeps the media, duration, playback and scripts, sends them to every player that connects,
 * and broadcasts every change. Setters may be called from any thread; a slow player does not block them.
 */
public final class OfsServer implements AutoCloseable {
    private static final int FIRST_PORT = 20000;
    private static final int PORTS = 10000;
    private static final int PROBES = 100;
    private static final int MAX_MESSAGE = 256 * 1024;
    private static final int MAX_PLAYERS = 16;
    private static final long MAX_QUEUE = 1024 * 1024;
    private static final int MAX_HEADER = 16 * 1024;
    private static final int HANDSHAKE_TIMEOUT_MS = 5000;
    private static final long CLOSE_WAIT_MS = 1000;
    private static final String GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    private static final byte[] END = new byte[0];

    private final OfsOptions options;
    private final Consumer<OfsEvent> onEvent;
    private final ServerSocket server;
    private final int port;
    private final String endpoint;
    private final String uid = Hub.readUid();
    private final AtomicLong nextId = new AtomicLong();
    private final ExecutorService threads = Executors.newCachedThreadPool(daemon("funlink-ofs"));
    private final ExecutorService events = Executors.newSingleThreadExecutor(daemon("funlink-ofs-events"));
    private final ScheduledExecutorService timer = Executors.newSingleThreadScheduledExecutor(daemon("funlink-ofs-timer"));
    private final Announcer announcer;

    // Guarded by this.
    private final List<Connection> connections = new ArrayList<>();
    // A frame, or a LiveScript.
    private final Map<String, Object> scripts = new LinkedHashMap<>();
    private byte[] media;
    private byte[] duration;
    private byte[] playing;
    private byte[] time;
    private byte[] speed;
    private boolean closed;

    OfsServer(OfsOptions options, Consumer<OfsEvent> onEvent) {
        this.options = options;
        this.onEvent = onEvent;
        if (options.id().isEmpty() && (options.announce() || options.manualPort().isEmpty())) {
            throw new FunlinkException(ErrorCode.INVALID_ARGUMENT, "an id is required to announce and to derive the port");
        }
        if (options.announce()) {
            // Checks the record before binding; the endpoint only gets its port later.
            Wire.body(announcement("ws://127.0.0.1:1" + options.path()), Wire.newSession());
        }
        server = bind(options);
        port = server.getLocalPort();
        endpoint = "ws://127.0.0.1:" + port + options.path();
        if (options.announce()) {
            try {
                announcer = Funlink.announce(announcement(endpoint));
            } catch (RuntimeException e) {
                shutdown();
                throw e;
            }
        } else {
            announcer = null;
        }
        threads.execute(this::accept);
    }

    private Announcement announcement(String endpoint) {
        var services = options.extended()
                ? new Service[] {Service.of(Protocol.OFS_WS_EXTENDED, endpoint), Service.of(Protocol.OFS_WS, endpoint)}
                : new Service[] {Service.of(Protocol.OFS_WS, endpoint)};
        var announcement = Announcement.of(options.id().orElseThrow(), options.name(), services);
        return options.version().map(announcement::withVersion).orElse(announcement);
    }

    /** Binds the manual port, or else the port derived from the ID or one of the next 99. */
    private static ServerSocket bind(OfsOptions options) {
        var port = options.manualPort();
        InetAddress address;
        try {
            address = InetAddress.getByAddress(new byte[] {127, 0, 0, 1});
        } catch (IOException e) {
            throw new UncheckedIOException(e);
        }
        var candidates = port.isPresent()
                ? IntStream.of(port.getAsInt())
                : IntStream.range(0, PROBES).map(i -> FIRST_PORT + (Ofs.defaultPort(options.id().orElseThrow()) - FIRST_PORT + i) % PORTS);
        for (int candidate : candidates.toArray()) {
            ServerSocket socket = null;
            try {
                socket = new ServerSocket();
                socket.bind(new InetSocketAddress(address, candidate), 50);
                return socket;
            } catch (IOException taken) {
                if (socket != null) {
                    try {
                        socket.close();
                    } catch (IOException ignored) {
                        // Never bound.
                    }
                }
            }
        }
        throw new FunlinkException(ErrorCode.NO_PORT, port.isPresent()
                ? "port " + port.getAsInt() + " is taken"
                : PROBES + " ports from " + Ofs.defaultPort(options.id().orElseThrow()) + " on are taken");
    }

    private static ThreadFactory daemon(String name) {
        return runnable -> {
            var thread = new Thread(runnable, name);
            thread.setDaemon(true);
            return thread;
        };
    }

    private void shutdown() {
        try {
            server.close();
        } catch (IOException ignored) {
            // Already closed.
        }
        threads.shutdown();
        events.shutdown();
        timer.shutdownNow();
    }

    /** {@return the WebSocket URL players connect to, such as {@code ws://127.0.0.1:8080/ofs}} */
    public String endpoint() {
        return endpoint;
    }

    /** {@return the port this server listens on} */
    public int port() {
        return port;
    }

    /** {@return the hubs that answered the latest announcement; empty when not announcing} */
    public List<HubStatus> hubs() {
        return announcer == null ? List.of() : announcer.hubs();
    }

    /** {@return snapshots of the connected players, in the order they connected} */
    public synchronized List<OfsPlayer> players() {
        return connections.stream().map(Connection::snapshot).toList();
    }

    /**
     * Sets the media and sends {@code media_change}.
     *
     * @param path the media path, or null when nothing plays
     */
    public void setMedia(String path) {
        var data = new LinkedHashMap<String, Object>();
        data.put("path", path);
        var frame = event("media_change", data);
        synchronized (this) {
            media = frame;
            broadcast(frame);
        }
    }

    /**
     * Sets the duration and sends {@code duration_change}.
     *
     * @param seconds the duration in seconds
     * @throws FunlinkException with {@link ErrorCode#INVALID_ARGUMENT} if it is not finite
     */
    public void setDuration(double seconds) {
        var frame = event("duration_change", Map.of("duration", finite(seconds)));
        synchronized (this) {
            duration = frame;
            broadcast(frame);
        }
    }

    /**
     * Sets whether the media plays and sends {@code play_change}.
     *
     * @param value whether it plays
     */
    public void setPlaying(boolean value) {
        var frame = event("play_change", Map.of("playing", value));
        synchronized (this) {
            playing = frame;
            broadcast(frame);
        }
    }

    /**
     * Sets the position and sends {@code time_change}. Call it as often as you like.
     *
     * @param seconds the position in seconds
     * @throws FunlinkException with {@link ErrorCode#INVALID_ARGUMENT} if it is not finite
     */
    public void setTime(double seconds) {
        var frame = event("time_change", Map.of("time", finite(seconds)));
        synchronized (this) {
            time = frame;
            broadcast(frame);
        }
    }

    /**
     * Sets the playback speed and sends {@code playbackspeed_change}.
     *
     * @param value the speed, 1 for normal
     * @throws FunlinkException with {@link ErrorCode#INVALID_ARGUMENT} if it is not finite
     */
    public void setSpeed(double value) {
        var frame = event("playbackspeed_change", Map.of("speed", finite(value)));
        synchronized (this) {
            speed = frame;
            broadcast(frame);
        }
    }

    /**
     * Adds or replaces a script and sends {@code funscript_change}.
     *
     * @param name the script name, like a file name such as {@code round.funscript}
     * @param funscript the whole script as JSON values: maps, lists, strings, numbers, booleans and null
     * @throws FunlinkException with {@link ErrorCode#INVALID_ARGUMENT} if the name is empty or the script
     *     holds anything but JSON values
     */
    public void setScript(String name, Object funscript) {
        var data = new LinkedHashMap<String, Object>();
        if (Objects.requireNonNull(name, "name").isEmpty()) throw invalid("the script name must not be empty");
        data.put("name", name);
        data.put("funscript", Objects.requireNonNull(funscript, "funscript"));
        var frame = event("funscript_change", data);
        synchronized (this) {
            end(scripts.put(name, frame));
            broadcast(frame);
        }
    }

    /**
     * Removes a script and sends {@code funscript_remove}.
     *
     * @param name the script name
     */
    public void removeScript(String name) {
        var frame = event("funscript_remove", Map.of("name", Objects.requireNonNull(name, "name")));
        synchronized (this) {
            end(scripts.remove(name));
            broadcast(frame);
        }
    }

    /** Forgets all scripts and sends {@code project_change}. */
    public void clearScripts() {
        var frame = event("project_change", Map.of());
        synchronized (this) {
            scripts.values().forEach(OfsServer::end);
            scripts.clear();
            broadcast(frame);
        }
    }

    /**
     * Starts a live script that the app generates while it runs, keeping at most 8000 actions. See
     * {@link #liveScript(String, int)}.
     *
     * @param name the script name, like a file name such as {@code live.funscript}
     * @return the live script; close it to remove the script
     * @throws FunlinkException with {@link ErrorCode#INVALID_ARGUMENT} if the name is empty
     */
    public LiveScript liveScript(String name) {
        return liveScript(name, LiveScript.DEFAULT_MAX_ACTIONS);
    }

    /**
     * Starts a live script that the app generates while it runs. It replaces any script of that name and starts
     * empty. Pushed actions go to players every 50 ms: as {@code funscript_append} to players that support it,
     * otherwise as the whole script with {@code funscript_change} at most every 250 ms.
     *
     * @param name the script name, like a file name such as {@code live.funscript}
     * @param maxActions how many actions to keep for players that need the whole script; older ones are dropped
     * @return the live script; close it to remove the script
     * @throws FunlinkException with {@link ErrorCode#INVALID_ARGUMENT} if the name is empty or
     *     {@code maxActions} is less than 1
     */
    public LiveScript liveScript(String name, int maxActions) {
        if (Objects.requireNonNull(name, "name").isEmpty()) throw invalid("the script name must not be empty");
        if (maxActions < 1) throw invalid("maxActions must be at least 1");
        synchronized (this) {
            var live = new LiveScript(this, name, maxActions);
            end(scripts.put(name, live));
            broadcast(live.fullFrame());
            return live;
        }
    }

    private static void end(Object script) {
        if (script instanceof LiveScript live) live.end();
    }

    /** Removes a live script that is still registered. Called with this server locked. */
    void removeLive(LiveScript live) {
        if (scripts.get(live.name()) == live) {
            scripts.remove(live.name());
            broadcast(event("funscript_remove", Map.of("name", live.name())));
        }
        live.end();
    }

    /** Sends to every player, or only to players with or without {@code funscript_append}. Locked. */
    void sendLive(byte[] frame, Boolean appending) {
        for (var connection : connections) {
            if (appending == null || connection.appends() == appending) connection.send(frame);
        }
    }

    /** {@return whether a connected player lacks {@code funscript_append}} Locked. */
    boolean hasPlainPlayers() {
        return connections.stream().anyMatch(connection -> !connection.appends());
    }

    /** Runs a task later with this server locked, unless the server is closed. */
    void later(Runnable task, long delayMs) {
        try {
            timer.schedule(() -> {
                synchronized (this) {
                    if (!closed) task.run();
                }
            }, delayMs, TimeUnit.MILLISECONDS);
        } catch (RejectedExecutionException closing) {
            // The server is closed.
        }
    }

    /**
     * Moves both travel bounds of one output axis on every extended player.
     *
     * @param output the output ID from {@link DeviceOutput#id()}
     * @param axis the TCode axis, such as {@code L0}
     * @param minimum the lower bound, a fraction from 0 to 1
     * @param maximum the upper bound, greater than {@code minimum} and at most 1
     * @throws FunlinkException with {@link ErrorCode#INVALID_ARGUMENT} if the bounds, a number or the axis are invalid
     */
    public void setRange(String output, String axis, double minimum, double maximum) {
        setRange(null, output, axis, minimum, maximum);
    }

    /**
     * Moves both travel bounds of one output axis on one player, or on every extended player. Players that
     * do not speak the extension are skipped, and unknown outputs or axes are ignored by the player.
     *
     * @param playerId the {@link OfsPlayer#id()}, or null for every extended player
     * @param output the output ID from {@link DeviceOutput#id()}
     * @param axis the TCode axis, such as {@code L0}
     * @param minimum the lower bound, a fraction from 0 to 1
     * @param maximum the upper bound, greater than {@code minimum} and at most 1
     * @throws FunlinkException with {@link ErrorCode#INVALID_ARGUMENT} if the bounds, a number or the axis are invalid
     */
    public void setRange(String playerId, String output, String axis, double minimum, double maximum) {
        Objects.requireNonNull(output, "output");
        if (axis == null || axis.isEmpty()) throw invalid("axis must not be empty");
        if (!(minimum >= 0 && minimum < maximum && maximum <= 1)) {
            throw invalid("the range must satisfy 0 <= minimum < maximum <= 1");
        }
        var data = new LinkedHashMap<String, Object>();
        data.put("output", output);
        data.put("axis", axis);
        data.put("minimum", minimum);
        data.put("maximum", maximum);
        var current = event("device_set_range", data);
        var legacy = event("fapland_set_range", data);
        synchronized (this) {
            for (var connection : connections) {
                if (connection.extended && (playerId == null || playerId.equals(connection.id))) {
                    connection.send(connection.legacy ? legacy : current);
                }
            }
        }
    }

    /**
     * Sends a WebSocket close to every player, stops listening and stops announcing. Waits at most about
     * two seconds. Calling it again does nothing.
     */
    @Override
    public void close() {
        List<Connection> open;
        synchronized (this) {
            if (closed) return;
            closed = true;
            open = List.copyOf(connections);
            connections.clear();
            for (var connection : open) {
                connection.close(1001);
                emit(new OfsEvent.Disconnected(connection.snapshot()));
            }
        }
        try {
            server.close();
        } catch (IOException ignored) {
            // Already closed.
        }
        long deadline = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(2 * CLOSE_WAIT_MS);
        for (var connection : open) {
            try {
                connection.writerDone.await(Math.max(0, deadline - System.nanoTime()), TimeUnit.NANOSECONDS);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
                break;
            }
        }
        if (announcer != null) announcer.close();
        threads.shutdown();
        events.shutdown();
        timer.shutdownNow();
    }

    static FunlinkException invalid(String message) {
        return new FunlinkException(ErrorCode.INVALID_ARGUMENT, message);
    }

    private static double finite(double value) {
        if (!Double.isFinite(value)) throw invalid("the value must be finite");
        return value;
    }

    static byte[] event(String name, Object data) {
        var message = new LinkedHashMap<String, Object>();
        message.put("type", "event");
        message.put("name", name);
        message.put("data", data);
        try {
            return frame(1, Json.write(message).getBytes(StandardCharsets.UTF_8));
        } catch (IllegalArgumentException e) {
            throw invalid(e.getMessage());
        }
    }

    private static byte[] frame(int opcode, byte[] payload) {
        int n = payload.length;
        int header = n < 126 ? 2 : n < 65536 ? 4 : 10;
        var frame = new byte[header + n];
        frame[0] = (byte) (0x80 | opcode);
        if (n < 126) {
            frame[1] = (byte) n;
        } else if (n < 65536) {
            frame[1] = 126;
            frame[2] = (byte) (n >>> 8);
            frame[3] = (byte) n;
        } else {
            frame[1] = 127;
            for (int i = 0; i < 8; i++) frame[2 + i] = (byte) ((long) n >>> (56 - 8 * i));
        }
        System.arraycopy(payload, 0, frame, header, n);
        return frame;
    }

    private static byte[] closeFrame(int code) {
        return frame(8, new byte[] {(byte) (code >>> 8), (byte) code});
    }

    private void broadcast(byte[] frame) {
        for (var connection : connections) connection.send(frame);
    }

    private void emit(OfsEvent event) {
        if (onEvent == null) return;
        try {
            events.execute(() -> Funlink.call(() -> onEvent.accept(event)));
        } catch (RejectedExecutionException closing) {
            // The server is closed.
        }
    }

    private void accept() {
        while (true) {
            Socket socket;
            try {
                socket = server.accept();
            } catch (IOException closed) {
                return;
            }
            try {
                threads.execute(() -> serve(socket));
            } catch (RejectedExecutionException closing) {
                quietly(socket);
            }
        }
    }

    private static void quietly(Socket socket) {
        try {
            socket.close();
        } catch (IOException ignored) {
            // Already closed.
        }
    }

    private void serve(Socket socket) {
        Connection connection = null;
        try {
            socket.setTcpNoDelay(true);
            socket.setSoTimeout(HANDSHAKE_TIMEOUT_MS);
            var in = new BufferedInputStream(socket.getInputStream());
            var out = socket.getOutputStream();
            connection = handshake(socket, in, out);
            if (connection == null) return;
            socket.setSoTimeout(0);
            connection.read(in);
        } catch (IOException | RuntimeException e) {
            if (connection != null) connection.drop();
        } finally {
            if (connection == null) {
                quietly(socket);
            } else {
                disconnect(connection);
                connection.readerDone.countDown();
            }
        }
    }

    private record Request(String method, String target, String version, Map<String, String> headers) {
        String header(String name) {
            return headers.get(name);
        }
    }

    private static Request readRequest(InputStream in) throws IOException {
        var lines = new ArrayList<String>();
        var line = new StringBuilder();
        int total = 0;
        while (true) {
            int b = in.read();
            if (b < 0) throw new EOFException();
            if (++total > MAX_HEADER) return null;
            if (b == '\n') {
                int end = line.length();
                if (end > 0 && line.charAt(end - 1) == '\r') line.setLength(end - 1);
                if (line.length() == 0) break;
                lines.add(line.toString());
                line.setLength(0);
            } else {
                line.append((char) b);
            }
        }
        if (lines.isEmpty()) return null;
        var parts = lines.get(0).split(" ");
        if (parts.length != 3) return null;
        var headers = new HashMap<String, String>();
        for (int i = 1; i < lines.size(); i++) {
            int colon = lines.get(i).indexOf(':');
            if (colon <= 0) return null;
            var name = lines.get(i).substring(0, colon).trim().toLowerCase(Locale.ROOT);
            headers.putIfAbsent(name, lines.get(i).substring(colon + 1).trim());
        }
        return new Request(parts[0], parts[1], parts[2], headers);
    }

    private static boolean hasToken(String header, String token) {
        if (header == null) return false;
        for (var part : header.split(",")) {
            if (part.trim().equalsIgnoreCase(token)) return true;
        }
        return false;
    }

    private static void reject(OutputStream out, int status, String reason, String... extra) throws IOException {
        var response = new StringBuilder("HTTP/1.1 ").append(status).append(' ').append(reason).append("\r\n");
        for (var header : extra) response.append(header).append("\r\n");
        response.append("Content-Length: 0\r\nConnection: close\r\n\r\n");
        out.write(response.toString().getBytes(StandardCharsets.ISO_8859_1));
        out.flush();
    }

    /** Answers the HTTP request. Returns the registered connection, or null after a refusal. */
    private Connection handshake(Socket socket, InputStream in, OutputStream out) throws IOException {
        var request = readRequest(in);
        if (request == null) {
            reject(out, 400, "Bad Request");
            return null;
        }
        if (!List.of("127.0.0.1:" + port, "localhost:" + port, "[::1]:" + port).contains(request.header("host"))
                || request.header("origin") != null
                || !Hub.sameUser(uid, socket.getPort(), socket.getLocalPort())) {
            reject(out, 403, "Forbidden");
            return null;
        }
        var target = request.target();
        int query = target.indexOf('?');
        if (!(query < 0 ? target : target.substring(0, query)).equals(options.path())) {
            reject(out, 404, "Not Found");
            return null;
        }
        if (!hasToken(request.header("upgrade"), "websocket") || !hasToken(request.header("connection"), "upgrade")) {
            reject(out, 426, "Upgrade Required", "Upgrade: websocket", "Sec-WebSocket-Version: 13");
            return null;
        }
        var key = request.header("sec-websocket-key");
        if (!request.method().equals("GET") || !request.version().equals("HTTP/1.1") || !validKey(key)) {
            reject(out, 400, "Bad Request");
            return null;
        }
        if (!"13".equals(request.header("sec-websocket-version"))) {
            reject(out, 426, "Upgrade Required", "Sec-WebSocket-Version: 13");
            return null;
        }
        var accepted = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                + "Sec-WebSocket-Accept: " + accept(key) + "\r\n\r\n";
        synchronized (this) {
            if (closed || connections.size() >= MAX_PLAYERS) {
                reject(out, 503, "Service Unavailable");
                return null;
            }
            var connection = new Connection(socket, "player-" + nextId.incrementAndGet());
            connection.queue.add(accepted.getBytes(StandardCharsets.ISO_8859_1));
            long replay = 0;
            var frames = new ArrayList<byte[]>();
            if (media != null) frames.add(media);
            if (duration != null) frames.add(duration);
            for (var script : scripts.values()) frames.add(script instanceof LiveScript live ? live.fullFrame() : (byte[]) script);
            if (speed != null) frames.add(speed);
            if (playing != null) frames.add(playing);
            if (time != null) frames.add(time);
            for (var frame : frames) {
                connection.queue.add(frame);
                replay += frame.length;
            }
            // The replay may be large; only what queues up after it counts against the limit.
            connection.budget = MAX_QUEUE + replay;
            connection.queued.set(replay);
            connections.add(connection);
            threads.execute(connection::write);
            emit(new OfsEvent.Connected(connection.snapshot()));
            return connection;
        }
    }

    private static boolean validKey(String key) {
        if (key == null) return false;
        try {
            return Base64.getDecoder().decode(key).length == 16;
        } catch (IllegalArgumentException e) {
            return false;
        }
    }

    private static String accept(String key) {
        try {
            var sha1 = MessageDigest.getInstance("SHA-1");
            return Base64.getEncoder().encodeToString(sha1.digest((key + GUID).getBytes(StandardCharsets.US_ASCII)));
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException("SHA-1 is missing", e);
        }
    }

    private void disconnect(Connection connection) {
        synchronized (this) {
            if (!connections.remove(connection)) return;
            emit(new OfsEvent.Disconnected(connection.snapshot()));
        }
    }

    private void handle(Connection connection, Object message) {
        if (!(message instanceof Map<?, ?> map)
                || !"command".equals(map.get("type"))
                || !(map.get("name") instanceof String name)) {
            return;
        }
        var data = map.get("data");
        synchronized (this) {
            if (!connections.contains(connection)) return;
            if (options.extended()) {
                switch (name) {
                    case "device_hello" -> {
                        hello(connection, data, false);
                        return;
                    }
                    case "rfp_hello", "mfp_hello" -> {
                        if (!connection.newNames) hello(connection, data, true);
                        return;
                    }
                    case "device_state", "rfp_state", "mfp_state" -> {
                        DeviceState.parse(data).ifPresent(state -> {
                            connection.devices = Optional.of(state);
                            emit(new OfsEvent.Devices(connection.snapshot(), state));
                        });
                        return;
                    }
                    default -> {
                        // An ordinary command.
                    }
                }
            }
            emit(new OfsEvent.Command(connection.snapshot(), name, data));
        }
    }

    private void hello(Connection connection, Object data, boolean legacy) {
        if (!(data instanceof Map<?, ?> map) || !(map.get("protocol") instanceof Number protocol)) return;
        double value = protocol.doubleValue();
        if (!(value >= 1) || value != Math.rint(value)) return;
        var application = limit(map.get("application"), 200);
        var version = limit(map.get("version"), 100);
        var features = new ArrayList<String>();
        if (!legacy && map.get("features") instanceof List<?> list) {
            for (var feature : list) {
                if (feature instanceof String text && !features.contains(text)) features.add(text);
            }
        }
        boolean changed = !connection.extended || !application.equals(connection.application)
                || !version.equals(connection.version) || !features.equals(connection.features);
        connection.features = List.copyOf(features);
        connection.application = application;
        connection.version = version;
        connection.extended = true;
        connection.legacy = legacy;
        if (!legacy) connection.newNames = true;
        var answer = new LinkedHashMap<String, Object>();
        answer.put("protocol", 1L);
        answer.put("application", options.name());
        answer.put("version", options.version().orElse(null));
        connection.send(event(legacy ? "fapland_hello" : "device_hello", answer));
        if (changed) emit(new OfsEvent.Hello(connection.snapshot()));
    }

    private static Optional<String> limit(Object value, int max) {
        if (!(value instanceof String text)) return Optional.empty();
        if (text.codePointCount(0, text.length()) <= max) return Optional.of(text);
        return Optional.of(text.substring(0, text.offsetByCodePoints(0, max)));
    }

    /** One player. Its player fields are guarded by the server. */
    private final class Connection {
        final Socket socket;
        final String id;
        final LinkedBlockingQueue<byte[]> queue = new LinkedBlockingQueue<>();
        final AtomicLong queued = new AtomicLong();
        final CountDownLatch readerDone = new CountDownLatch(1);
        final CountDownLatch writerDone = new CountDownLatch(1);
        long budget = MAX_QUEUE;
        volatile boolean closing;
        Optional<String> application = Optional.empty();
        Optional<String> version = Optional.empty();
        boolean extended;
        boolean legacy;
        boolean newNames;
        List<String> features = List.of();
        Optional<DeviceState> devices = Optional.empty();

        Connection(Socket socket, String id) {
            this.socket = socket;
            this.id = id;
        }

        boolean appends() {
            return extended && !legacy && features.contains(LiveScript.APPEND_FEATURE);
        }

        OfsPlayer snapshot() {
            return new OfsPlayer(id, application, version, extended, features, devices);
        }

        /** Queues a frame, or drops a player that does not keep up. */
        void send(byte[] frame) {
            if (closing) return;
            if (queued.get() > budget) {
                drop();
                return;
            }
            queued.addAndGet(frame.length);
            queue.add(frame);
        }

        /** Starts the closing handshake; the writer closes the socket once the player answers. */
        void close(int code) {
            if (closing) return;
            closing = true;
            queue.add(closeFrame(code));
            queue.add(END);
        }

        /** Closes the socket at once. */
        void drop() {
            closing = true;
            queue.clear();
            queue.add(END);
            quietly(socket);
        }

        void write() {
            try {
                var out = new BufferedOutputStream(socket.getOutputStream(), 64 * 1024);
                while (true) {
                    var frame = queue.take();
                    if (frame == END) {
                        out.flush();
                        socket.shutdownOutput();
                        readerDone.await(CLOSE_WAIT_MS, TimeUnit.MILLISECONDS);
                        return;
                    }
                    out.write(frame);
                    queued.addAndGet(-frame.length);
                    if (queue.isEmpty()) out.flush();
                }
            } catch (IOException e) {
                // The player is gone.
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            } finally {
                quietly(socket);
                writerDone.countDown();
            }
        }

        void read(InputStream in) throws IOException {
            var message = new ByteArrayOutputStream();
            int messageOpcode = -1;
            while (true) {
                int first = in.read();
                if (first < 0) throw new EOFException();
                int second = readByte(in);
                boolean fin = (first & 0x80) != 0;
                int opcode = first & 0x0f;
                long length = second & 0x7f;
                if (length == 126) length = readNumber(in, 2);
                else if (length == 127) length = readNumber(in, 8);
                boolean control = opcode >= 8;
                if ((first & 0x70) != 0 || (second & 0x80) == 0 || (control && (!fin || length > 125))) {
                    close(1002);
                    return;
                }
                if (length < 0 || length > MAX_MESSAGE || (!control && message.size() + length > MAX_MESSAGE)) {
                    close(1009);
                    return;
                }
                var mask = in.readNBytes(4);
                var payload = in.readNBytes((int) length);
                if (mask.length < 4 || payload.length < length) throw new EOFException();
                for (int i = 0; i < payload.length; i++) payload[i] ^= mask[i & 3];
                switch (opcode) {
                    case 0, 1, 2 -> {
                        if ((opcode == 0) != (messageOpcode >= 0)) {
                            close(1002);
                            return;
                        }
                        if (opcode != 0) messageOpcode = opcode;
                        message.write(payload);
                        if (fin) {
                            deliver(message.toByteArray());
                            message.reset();
                            messageOpcode = -1;
                        }
                    }
                    case 8 -> {
                        int code = payload.length >= 2 ? ((payload[0] & 0xff) << 8) | (payload[1] & 0xff) : 1000;
                        close(code >= 1000 && code < 5000 && code != 1005 && code != 1006 && code != 1015 ? code : 1000);
                        return;
                    }
                    case 9 -> {
                        synchronized (OfsServer.this) {
                            send(frame(10, payload));
                        }
                    }
                    case 10 -> {
                        // Pongs need no answer.
                    }
                    default -> {
                        close(1002);
                        return;
                    }
                }
            }
        }

        private void deliver(byte[] bytes) {
            Object value;
            try {
                var text = StandardCharsets.UTF_8.newDecoder()
                        .onMalformedInput(CodingErrorAction.REPORT)
                        .onUnmappableCharacter(CodingErrorAction.REPORT)
                        .decode(ByteBuffer.wrap(bytes))
                        .toString();
                value = Json.parse(text);
            } catch (CharacterCodingException | IllegalArgumentException e) {
                return;
            }
            handle(this, value);
        }
    }

    private static int readByte(InputStream in) throws IOException {
        int b = in.read();
        if (b < 0) throw new EOFException();
        return b;
    }

    private static long readNumber(InputStream in, int bytes) throws IOException {
        long value = 0;
        for (int i = 0; i < bytes; i++) value = (value << 8) | readByte(in);
        return value;
    }
}
