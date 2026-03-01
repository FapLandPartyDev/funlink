// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.time.Duration;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.TimeUnit;
import java.util.function.Consumer;

/**
 * A running announcement, created by {@link Funlink#announce(Announcement, Consumer)}. Close it on exit.
 */
public final class Announcer implements AutoCloseable {
    private static final long INTERVAL_MS = 5000;
    // Hubs refuse announces of one ID less than 200 ms apart.
    private static final long MIN_GAP_MS = 250;
    private static final Duration TIMEOUT = Duration.ofSeconds(1);

    private static final class Client {
        static final HttpClient INSTANCE = HttpClient.newBuilder()
                .version(HttpClient.Version.HTTP_1_1)
                .connectTimeout(TIMEOUT)
                .build();
    }

    private final String session = Wire.newSession();
    private final List<Integer> ports = Wire.ports();
    private final Consumer<List<HubStatus>> onHubs;
    private final ScheduledExecutorService timer = Executors.newSingleThreadScheduledExecutor(runnable -> {
        var thread = new Thread(runnable, "funlink-announcer");
        thread.setDaemon(true);
        return thread;
    });
    private Announcement announcement;
    private String body;
    private List<HubStatus> hubs = List.of();
    private boolean closed;
    private long lastRound;
    private ScheduledFuture<?> pending;

    Announcer(Announcement announcement, Consumer<List<HubStatus>> onHubs) {
        this.announcement = announcement;
        this.body = Wire.body(announcement, session);
        this.onHubs = onHubs;
        timer.scheduleAtFixedRate(this::round, 0, INTERVAL_MS, TimeUnit.MILLISECONDS);
    }

    /** {@return this launch's session} */
    public String session() {
        return session;
    }

    /** {@return the hubs that answered the latest round} */
    public synchronized List<HubStatus> hubs() {
        return hubs;
    }

    /**
     * Replaces the announcement, for example when a service starts or stops, and sends it as soon as the
     * hubs' rate limit allows.
     *
     * @param next the new announcement
     * @throws FunlinkException if it breaks a Funlink rule
     */
    public synchronized void update(Announcement next) {
        body = Wire.body(next, session);
        announcement = next;
        if (closed || pending != null) return;
        long delay = Math.max(0, lastRound + MIN_GAP_MS - System.currentTimeMillis());
        pending = timer.schedule(() -> {
            synchronized (this) {
                pending = null;
            }
            round();
        }, delay, TimeUnit.MILLISECONDS);
    }

    private void round() {
        String payload;
        synchronized (this) {
            if (closed) return;
            lastRound = System.currentTimeMillis();
            payload = body;
        }
        var answers = ports.stream()
                .map(port -> post(port, "announce", payload).thenApply(Announcer::readStatus))
                .toList();
        CompletableFuture.allOf(answers.toArray(CompletableFuture[]::new)).thenRun(() -> {
            var next = answers.stream().map(CompletableFuture::join).flatMap(Optional::stream).toList();
            synchronized (this) {
                if (closed || next.equals(hubs)) return;
                hubs = next;
                if (onHubs != null) Funlink.call(() -> onHubs.accept(next));
            }
        });
    }

    private static CompletableFuture<HttpResponse<String>> post(int port, String path, String payload) {
        var request = HttpRequest.newBuilder(URI.create("http://127.0.0.1:" + port + Wire.PREFIX + path))
                .timeout(TIMEOUT)
                .header("Content-Type", "application/json")
                .POST(HttpRequest.BodyPublishers.ofString(payload))
                .build();
        return Client.INSTANCE
                .sendAsync(request, HttpResponse.BodyHandlers.ofString())
                .exceptionally(error -> null);
    }

    private static Optional<HubStatus> readStatus(HttpResponse<String> response) {
        if (response == null || response.statusCode() != 200) return Optional.empty();
        try {
            if (!(Json.parse(response.body()) instanceof Map<?, ?> value)) return Optional.empty();
            if (!(value.get("hub") instanceof Map<?, ?> hub)
                    || !(hub.get("id") instanceof String id)
                    || !(hub.get("name") instanceof String name)) {
                return Optional.empty();
            }
            var version = hub.get("version") instanceof String v ? Optional.of(v) : Optional.<String>empty();
            var supported = new ArrayList<String>();
            if (value.get("supported") instanceof List<?> list) {
                for (var item : list) {
                    if (item instanceof String protocol) supported.add(protocol);
                }
            }
            var state = value.get("state") instanceof String s ? PeerState.fromWire(s) : PeerState.AVAILABLE;
            return Optional.of(new HubStatus(new HubInfo(id, name, version), supported, state));
        } catch (IllegalArgumentException e) {
            return Optional.empty();
        }
    }

    /** Stops announcing and tells every hub that this app left. Waits at most about one second. */
    @Override
    public void close() {
        String id;
        synchronized (this) {
            if (closed) return;
            closed = true;
            if (pending != null) pending.cancel(false);
            id = announcement.id();
        }
        timer.shutdownNow();
        var bye = new LinkedHashMap<String, Object>();
        bye.put("id", id);
        bye.put("session", session);
        var payload = Json.write(bye);
        CompletableFuture.allOf(ports.stream().map(port -> post(port, "bye", payload)).toArray(CompletableFuture[]::new))
                .join();
    }
}
