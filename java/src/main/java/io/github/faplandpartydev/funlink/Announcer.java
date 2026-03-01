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
import java.util.Objects;
import java.util.Optional;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.TimeUnit;
import java.util.function.Consumer;

/**
 * A running announcement, created by {@link Funlink#announce(Announcement, Consumer)} or
 * {@link Funlink#announcer(Announcement)}. Close it on exit.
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

    /**
     * Configures an announcement before it starts. Created by {@link Funlink#announcer(Announcement)}.
     *
     * <pre>{@code
     * try (var peer = Funlink.announcer(announcement).lan(true).onHubs(System.out::println).start()) {
     *     // ...
     * }
     * }</pre>
     */
    public static final class Builder {
        private final Announcement announcement;
        private Consumer<List<HubStatus>> onHubs;
        private boolean lan;

        Builder(Announcement announcement) {
            this.announcement = Objects.requireNonNull(announcement, "announcement");
        }

        /**
         * Reports the hubs that know this app.
         *
         * @param onHubs called on a background thread whenever the hubs that answered, or their answers, change
         * @return this builder
         */
        public Builder onHubs(Consumer<List<HubStatus>> onHubs) {
            this.onHubs = Objects.requireNonNull(onHubs, "onHubs");
            return this;
        }

        /**
         * Also announces on the local network, over DNS-SD and the Funlink beacon. Off by default.
         *
         * <p>The local network record writes every endpoint host as {@code 0.0.0.0}, leaves out the icon and
         * services without a network socket, and carries {@code ext} only in the beacon. The services must then
         * listen on a network interface, where anyone on the network can reach them.
         *
         * @param lan whether to announce on the local network
         * @return this builder
         */
        public Builder lan(boolean lan) {
            this.lan = lan;
            return this;
        }

        /**
         * Starts announcing.
         *
         * @return the running announcement; close it on exit to say goodbye
         * @throws FunlinkException if the announcement breaks a Funlink rule, or with {@code lan} has no network
         *     service or a local network record over 1200 bytes
         */
        public Announcer start() {
            return new Announcer(announcement, onHubs, lan);
        }
    }

    private record LanHub(HubStatus status, long seen) {}

    private final String session = Wire.newSession();
    private final List<Integer> ports = Wire.ports();
    private final Consumer<List<HubStatus>> onHubs;
    private final ScheduledExecutorService timer = Executors.newSingleThreadScheduledExecutor(runnable -> {
        var thread = new Thread(runnable, "funlink-announcer");
        thread.setDaemon(true);
        return thread;
    });
    private final LanAnnouncer lan;
    private final Map<String, LanHub> lanHubs = new LinkedHashMap<>();
    private Announcement announcement;
    private String body;
    private LanAnnouncer.Prepared lanRecord;
    private boolean lanChanged = true;
    private List<HubStatus> httpHubs = List.of();
    private List<HubStatus> hubs = List.of();
    private boolean closed;
    private long lastRound;
    private ScheduledFuture<?> pending;

    Announcer(Announcement announcement, Consumer<List<HubStatus>> onHubs) {
        this(announcement, onHubs, false);
    }

    Announcer(Announcement announcement, Consumer<List<HubStatus>> onHubs, boolean lan) {
        this.announcement = announcement;
        this.body = Wire.body(announcement, session);
        this.onHubs = onHubs;
        if (lan) {
            this.lanRecord = LanAnnouncer.prepare(announcement, session);
            this.lan = new LanAnnouncer(lanRecord, this::onLanStatus);
            timer.schedule(this.lan::announceMdns, 1, TimeUnit.SECONDS);
        } else {
            this.lan = null;
        }
        timer.scheduleAtFixedRate(this::round, 0, INTERVAL_MS, TimeUnit.MILLISECONDS);
    }

    /** {@return this launch's session} */
    public String session() {
        return session;
    }

    /** {@return the hubs that answered the latest round, and hubs on the local network that answered lately} */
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
        var nextBody = Wire.body(next, session);
        if (lan != null) {
            var prepared = LanAnnouncer.prepare(next, session);
            lanChanged |= !prepared.txt().equals(lanRecord.txt());
            lanRecord = prepared;
            lan.set(prepared);
        }
        body = nextBody;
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
                if (closed) return;
                httpHubs = next;
                publish();
            }
            // After the loopback hubs know this session, so that they ignore the local network copy.
            if (lan != null) announceLan();
        });
    }

    private void announceLan() {
        boolean mdns;
        synchronized (this) {
            mdns = lanChanged;
            lanChanged = false;
        }
        lan.beacon();
        if (mdns) lan.announceMdns();
    }

    private void onLanStatus(HubStatus status) {
        synchronized (this) {
            if (closed) return;
            lanHubs.put(status.hub().id(), new LanHub(status, System.nanoTime()));
            publish();
        }
    }

    /** Merges the HTTP and local network answers and reports a change. Call with the lock held. */
    private void publish() {
        long now = System.nanoTime();
        lanHubs.values().removeIf(hub -> now - hub.seen() > TimeUnit.MILLISECONDS.toNanos(Lan.EXPIRY_MS));
        var next = new ArrayList<>(httpHubs);
        for (var hub : lanHubs.values()) {
            if (next.stream().noneMatch(known -> known.hub().id().equals(hub.status().hub().id()))) {
                next.add(hub.status());
            }
        }
        if (next.equals(hubs)) return;
        hubs = List.copyOf(next);
        var snapshot = hubs;
        if (onHubs != null) Funlink.call(() -> onHubs.accept(snapshot));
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
            return Optional.ofNullable(Beacon.status(Json.parse(response.body())));
        } catch (IllegalArgumentException e) {
            return Optional.empty();
        }
    }

    /**
     * Stops announcing and tells every hub that this app left, on the local network too when it announces there.
     * Waits at most about one second.
     */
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
        if (lan != null) lan.close();
        var bye = new LinkedHashMap<String, Object>();
        bye.put("id", id);
        bye.put("session", session);
        var payload = Json.write(bye);
        CompletableFuture.allOf(ports.stream().map(port -> post(port, "bye", payload)).toArray(CompletableFuture[]::new))
                .join();
    }
}
