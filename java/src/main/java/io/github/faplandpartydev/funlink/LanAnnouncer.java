// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.URI;
import java.net.URISyntaxException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;
import java.util.function.Consumer;

/** The local network side of a peer: a multicast DNS responder and the beacon for one record. */
final class LanAnnouncer implements AutoCloseable {
    private static final long ANSWER_GAP_NS = TimeUnit.SECONDS.toNanos(1);

    /**
     * A record ready for the local network.
     *
     * @param id the peer's ID
     * @param session the session
     * @param beacon the {@code announce} datagram
     * @param txt the TXT strings
     * @param instance the DNS-SD instance name
     * @param port the port of the first service
     */
    record Prepared(String id, String session, byte[] beacon, List<String> txt, String instance, int port) {}

    /**
     * Builds and checks the local network record of a checked announcement.
     *
     * @throws FunlinkException if it has no network service, or its beacon datagram or TXT data would exceed
     *     1200 bytes, or a TXT string 255 bytes
     */
    static Prepared prepare(Announcement announcement, String session) {
        var record = Wire.lanRecord(announcement, session);
        var fields = new LinkedHashMap<String, Object>(record);
        if (!announcement.ext().isEmpty()) fields.put("ext", announcement.ext());
        var beacon = Beacon.encode(Beacon.ANNOUNCE, fields);
        if (beacon.length > Lan.MAX_DATAGRAM) {
            throw Wire.invalid("the local network record exceeds 1200 bytes");
        }
        for (var service : announcement.services()) {
            if (service.features().stream().anyMatch(feature -> feature.contains(","))) {
                throw Wire.invalid("features sent over DNS-SD must not contain commas");
            }
        }
        var txt = Mdns.txt(record);
        for (var string : txt) {
            if (string.getBytes(StandardCharsets.UTF_8).length > 255) {
                throw Wire.invalid("a DNS-SD TXT string exceeds 255 bytes: " + string);
            }
        }
        if (Mdns.txtSize(txt) > Lan.MAX_DATAGRAM) throw Wire.invalid("the DNS-SD TXT data exceeds 1200 bytes");
        var first = (String) ((Map<?, ?>) ((List<?>) record.get("services")).get(0)).get("endpoint");
        return new Prepared(announcement.id(), session, beacon, txt, Mdns.instance(announcement.name(), session),
                port(first));
    }

    private static int port(String endpoint) {
        try {
            var uri = new URI(endpoint);
            if (uri.getPort() != -1) return uri.getPort();
            return switch (uri.getScheme().toLowerCase(Locale.ROOT)) {
                case "http", "ws" -> 80;
                case "https", "wss" -> 443;
                default -> 0;
            };
        } catch (URISyntaxException e) {
            return 0;
        }
    }

    private final Consumer<HubStatus> onStatus;
    private final int beaconPort = Lan.beaconPort();
    private final InetSocketAddress beaconGroup = new InetSocketAddress(Lan.address(Lan.BEACON_GROUP), beaconPort);
    private final InetSocketAddress mdnsGroup = new InetSocketAddress(Lan.address(Mdns.GROUP), Lan.mdnsPort());
    private final ScheduledExecutorService timer = Executors.newSingleThreadScheduledExecutor(runnable -> {
        var thread = new Thread(runnable, "funlink-lan-announcer");
        thread.setDaemon(true);
        return thread;
    });
    private final Map<InetAddress, Long> answered = new HashMap<>();
    /** The hubs answered directly, such as one on this machine over loopback; they hear the bye the same way. */
    private final LinkedHashSet<InetSocketAddress> asked = new LinkedHashSet<>();
    private final Lan.Socket listener;
    private final Lan.Socket sender;
    private final Lan.Socket mdns;
    private Prepared record;
    private boolean mdnsPending;
    private boolean closed;

    /**
     * Starts listening. Nothing is sent until {@link #beacon()} or {@link #announceMdns()}.
     *
     * @param record the first record
     * @param onStatus called on a background thread with each {@code status} of a hub for this record
     */
    LanAnnouncer(Prepared record, Consumer<HubStatus> onStatus) {
        this.record = record;
        this.onStatus = onStatus;
        this.listener = Lan.open(beaconPort, beaconGroup.getAddress(), this::onBeacon);
        this.sender = Lan.open(0, null, this::onBeacon);
        this.mdns = Lan.open(mdnsGroup.getPort(), mdnsGroup.getAddress(), this::onMdns);
    }

    /** Replaces the record; the caller announces it. */
    synchronized void set(Prepared next) {
        record = next;
    }

    /** Sends the {@code announce} datagram to the group and the broadcast address. */
    void beacon() {
        byte[] data;
        synchronized (this) {
            if (closed || sender == null) return;
            data = record.beacon();
        }
        sender.multicast(data, beaconGroup);
        sender.broadcast(data, beaconPort);
    }

    /** Announces the DNS-SD records unsolicited. */
    void announceMdns() {
        Mdns.Message message;
        synchronized (this) {
            if (closed || mdns == null) return;
            message = message(record, false, false);
        }
        mdns.multicast(message.encode(), mdnsGroup);
    }

    /** The records of this peer: PTR, SRV, TXT and one A record for each IPv4 address. */
    static Mdns.Message message(Prepared record, boolean goodbye, boolean asAnswer) {
        var instance = new ArrayList<String>();
        instance.add(record.instance());
        instance.addAll(Mdns.SERVICE);
        var target = List.of("funlink-" + record.session(), "local");
        long ttl = goodbye ? 0 : Mdns.TTL;
        var ptr = new Mdns.Record(Mdns.SERVICE, Mdns.PTR, false, ttl, instance);
        var rest = new ArrayList<Mdns.Record>();
        rest.add(new Mdns.Record(instance, Mdns.SRV, true, ttl, new Mdns.Srv(0, 0, record.port(), target)));
        rest.add(new Mdns.Record(instance, Mdns.TXT, true, ttl, record.txt()));
        for (var address : Lan.addresses()) {
            rest.add(new Mdns.Record(target, Mdns.A, true, goodbye ? 0 : Mdns.ADDRESS_TTL, address));
        }
        if (asAnswer) return new Mdns.Message(true, List.of(), List.of(ptr), List.of(), rest);
        var all = new ArrayList<Mdns.Record>();
        all.add(ptr);
        all.addAll(rest);
        return new Mdns.Message(true, List.of(), all, List.of(), List.of());
    }

    private void onBeacon(byte[] bytes, InetSocketAddress from) {
        if (!Lan.allowed(from.getAddress())) return;
        var datagram = Beacon.decode(bytes);
        if (datagram == null) return;
        switch (Beacon.type(datagram)) {
            case Beacon.QUERY -> answer(from);
            case Beacon.STATUS -> {
                synchronized (this) {
                    if (closed
                            || !record.id().equals(datagram.get("id"))
                            || !record.session().equals(datagram.get("session"))) {
                        return;
                    }
                }
                var status = Beacon.status(datagram);
                if (status != null) onStatus.accept(status);
            }
            default -> {
                // Announces and byes are for hubs.
            }
        }
    }

    private synchronized void answer(InetSocketAddress to) {
        if (closed || sender == null) return;
        long now = System.nanoTime();
        var last = answered.get(to.getAddress());
        if (last != null && now - last < ANSWER_GAP_NS) return;
        if (answered.size() > 256) answered.values().removeIf(time -> now - time >= ANSWER_GAP_NS);
        answered.put(to.getAddress(), now);
        timer.schedule(() -> {
            byte[] data;
            synchronized (this) {
                if (closed) return;
                data = record.beacon();
                if (!asked.contains(to) && asked.size() >= 64) asked.remove(asked.iterator().next());
                asked.add(to);
            }
            sender.send(data, to);
        }, Lan.answerDelay(), TimeUnit.MILLISECONDS);
    }

    private void onMdns(byte[] bytes, InetSocketAddress from) {
        if (!Lan.allowed(from.getAddress())) return;
        Mdns.Message message;
        try {
            message = Mdns.decode(bytes, bytes.length);
        } catch (IllegalArgumentException e) {
            return;
        }
        if (!Mdns.asksForPeers(message)) return;
        synchronized (this) {
            if (closed || mdnsPending) return;
            mdnsPending = true;
        }
        timer.schedule(() -> {
            Mdns.Message reply;
            synchronized (this) {
                mdnsPending = false;
                if (closed) return;
                reply = message(record, false, true);
            }
            mdns.multicast(reply.encode(), mdnsGroup);
        }, Lan.answerDelay(), TimeUnit.MILLISECONDS);
    }

    /** Sends the multicast DNS goodbye and a beacon {@code bye}, then closes the sockets. */
    @Override
    public void close() {
        Prepared last;
        List<InetSocketAddress> hubs;
        synchronized (this) {
            if (closed) return;
            closed = true;
            last = record;
            hubs = List.copyOf(asked);
        }
        timer.shutdownNow();
        if (mdns != null) {
            mdns.multicast(message(last, true, false).encode(), mdnsGroup);
            mdns.close();
        }
        if (sender != null) {
            var bye = Beacon.bye(last.id(), last.session());
            sender.multicast(bye, beaconGroup);
            sender.broadcast(bye, beaconPort);
            for (var hub : hubs) sender.send(bye, hub);
            sender.close();
        }
        if (listener != null) listener.close();
    }
}
