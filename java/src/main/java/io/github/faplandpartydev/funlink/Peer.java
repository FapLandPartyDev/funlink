// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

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
 * @param services the announced services
 * @param ext application data under reverse domain keys
 * @param origin the browser origin that sent the announce, when browsers are allowed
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
        Objects.requireNonNull(state, "state");
        usable = List.copyOf(usable);
    }
}
