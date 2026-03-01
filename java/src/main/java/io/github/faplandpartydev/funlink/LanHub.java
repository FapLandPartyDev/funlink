// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.util.List;
import java.util.Map;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;

/** The local network side of a hub: listens for DNS-SD and beacon records and sends queries. */
final class LanHub implements AutoCloseable {
    private static final long QUERY_INTERVAL_MS = 5000;

    /** What the hub does with what it hears. Called on reader threads. */
    interface Listener {
        /**
         * A record heard on the local network.
         *
         * @param record the parsed JSON of a beacon {@code announce}, or a record read from TXT
         * @param from the source address, already checked against the address filter
         * @param beacon whether it came from the beacon rather than DNS-SD
         * @return a {@code status} datagram to send back to a beacon announce, or null
         */
        byte[] record(Map<?, ?> record, InetAddress from, boolean beacon);

        /**
         * A beacon {@code bye} or a DNS-SD record with a TTL of 0.
         *
         * @param id the peer's ID
         * @param session its session
         * @param from the source address
         */
        void bye(String id, String session, InetAddress from);
    }

    private final Listener listener;
    private final List<InetAddress> queryHosts;
    private final int beaconPort = Lan.beaconPort();
    private final InetSocketAddress beaconGroup = new InetSocketAddress(Lan.address(Lan.BEACON_GROUP), beaconPort);
    private final InetSocketAddress mdnsGroup = new InetSocketAddress(Lan.address(Mdns.GROUP), Lan.mdnsPort());
    private final ScheduledExecutorService timer = Executors.newSingleThreadScheduledExecutor(runnable -> {
        var thread = new Thread(runnable, "funlink-lan-hub");
        thread.setDaemon(true);
        return thread;
    });
    private final Lan.Socket beacon;
    private final Lan.Socket sender;
    private final Lan.Socket mdns;

    /**
     * Starts listening and querying: both transports at once and 1 second later, then DNS-SD and the query hosts
     * every 5 seconds. A transport whose port cannot be bound stays off.
     */
    LanHub(Listener listener, List<InetAddress> queryHosts) {
        this.listener = listener;
        this.queryHosts = List.copyOf(queryHosts);
        this.beacon = Lan.open(beaconPort, beaconGroup.getAddress(), this::onBeacon);
        this.sender = Lan.open(0, null, this::onBeacon);
        this.mdns = Lan.open(mdnsGroup.getPort(), mdnsGroup.getAddress(), this::onMdns);
        timer.schedule(this::search, 0, TimeUnit.MILLISECONDS);
        timer.schedule(this::search, 1, TimeUnit.SECONDS);
        timer.scheduleAtFixedRate(() -> {
            queryMdns();
            queryHosts();
        }, QUERY_INTERVAL_MS + 1000, QUERY_INTERVAL_MS, TimeUnit.MILLISECONDS);
    }

    /** Sends DNS-SD and beacon queries now. */
    void search() {
        queryMdns();
        if (sender != null) {
            var query = Beacon.query();
            sender.multicast(query, beaconGroup);
            sender.broadcast(query, beaconPort);
        }
        queryHosts();
    }

    private void queryMdns() {
        if (mdns != null) mdns.multicast(Mdns.query().encode(), mdnsGroup);
    }

    private void queryHosts() {
        if (sender == null) return;
        var query = Beacon.query();
        for (var host : queryHosts) sender.send(query, new InetSocketAddress(host, beaconPort));
    }

    private void onBeacon(byte[] bytes, InetSocketAddress from) {
        if (!Lan.allowed(from.getAddress())) return;
        var datagram = Beacon.decode(bytes);
        if (datagram == null) return;
        switch (Beacon.type(datagram)) {
            case Beacon.ANNOUNCE -> {
                var status = listener.record(datagram, from.getAddress(), true);
                if (status != null && sender != null) sender.send(status, from);
            }
            case Beacon.BYE -> {
                if (datagram.get("id") instanceof String id && datagram.get("session") instanceof String session) {
                    listener.bye(id, session, from.getAddress());
                }
            }
            default -> {
                // Queries and statuses are for peers.
            }
        }
    }

    private void onMdns(byte[] bytes, InetSocketAddress from) {
        if (!Lan.allowed(from.getAddress())) return;
        Mdns.Message message;
        try {
            message = Mdns.decode(bytes, bytes.length);
        } catch (IllegalArgumentException e) {
            return;
        }
        if (!message.response()) return;
        var records = message.records();
        for (var ptr : records) {
            if (ptr.type() != Mdns.PTR || !Mdns.same(ptr.name(), Mdns.SERVICE)) continue;
            @SuppressWarnings("unchecked")
            var instance = (List<String>) ptr.data();
            Mdns.Record txt = null;
            Mdns.Record srv = null;
            for (var record : records) {
                if (!Mdns.same(record.name(), instance)) continue;
                if (record.type() == Mdns.TXT && txt == null) txt = record;
                if (record.type() == Mdns.SRV && srv == null) srv = record;
            }
            if (txt == null || srv == null) continue;
            @SuppressWarnings("unchecked")
            var strings = (List<String>) txt.data();
            var parsed = Mdns.record(strings);
            if (parsed == null) continue;
            if (ptr.ttl() == 0 || txt.ttl() == 0) {
                if (parsed.get("id") instanceof String id && parsed.get("session") instanceof String session) {
                    listener.bye(id, session, from.getAddress());
                }
            } else {
                listener.record(parsed, from.getAddress(), false);
            }
        }
    }

    @Override
    public void close() {
        timer.shutdownNow();
        for (var socket : new Lan.Socket[] {beacon, sender, mdns}) {
            if (socket != null) socket.close();
        }
    }
}
