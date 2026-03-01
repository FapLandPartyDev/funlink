// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.net.InetAddress;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Optional;

/**
 * An app that announced itself to a hub. Snapshots are immutable; events carry new ones.
 *
 * @param id stable for one installation of the peer
 * @param session random for each launch of the peer
 * @param name display name
 * @param version display version
 * @param icon {@code data:image/png;base64,...}
 * @param services the announced services; for a local network peer, endpoint hosts are its address
 * @param ext application data under reverse domain keys; for a local network peer it describes another machine,
 *     so never act on data in it that names files, programs or processes
 * @param origin the browser origin that sent the announce, when browsers are allowed
 * @param address the source address of a peer heard on the local network; empty for a peer that announced over
 *     loopback HTTP. Show it to the user and store their decisions per address and ID.
 * @param state what the hub did with the peer
 * @param usable the announced services the hub supports, in announced order
 */
public record Peer(
        String id,
        String session,
        String name,
        Optional<String> version,
        Optional<String> icon,
        List<Service> services,
        Map<String, Object> ext,
        Optional<String> origin,
        Optional<InetAddress> address,
        PeerState state,
        List<Service> usable) {
    /** Copies the collections and checks that no component is null. */
    public Peer {
        Objects.requireNonNull(id, "id");
        Objects.requireNonNull(session, "session");
        Objects.requireNonNull(name, "name");
        Objects.requireNonNull(version, "version");
        Objects.requireNonNull(icon, "icon");
        services = List.copyOf(services);
        Objects.requireNonNull(ext, "ext");
        Objects.requireNonNull(origin, "origin");
        Objects.requireNonNull(address, "address");
        Objects.requireNonNull(state, "state");
        usable = List.copyOf(usable);
    }

    /**
     * A peer that announced over loopback HTTP, without an address.
     *
     * @param id stable for one installation of the peer
     * @param session random for each launch of the peer
     * @param name display name
     * @param version display version
     * @param icon {@code data:image/png;base64,...}
     * @param services the announced services
     * @param ext application data under reverse domain keys
     * @param origin the browser origin that sent the announce, when browsers are allowed
     * @param state what the hub did with the peer
     * @param usable the announced services the hub supports, in announced order
     */
    public Peer(
            String id,
            String session,
            String name,
            Optional<String> version,
            Optional<String> icon,
            List<Service> services,
            Map<String, Object> ext,
            Optional<String> origin,
            PeerState state,
            List<Service> usable) {
        this(id, session, name, version, icon, services, ext, origin, Optional.empty(), state, usable);
    }
}
