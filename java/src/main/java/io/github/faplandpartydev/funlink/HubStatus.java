// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.List;
import java.util.Objects;

/**
 * A hub's answer to an announce.
 *
 * @param hub who the hub is
 * @param supported the protocol names the hub supports
 * @param state what the hub did with this peer
 */
public record HubStatus(HubInfo hub, List<String> supported, PeerState state) {
    /** Copies the list and checks that no component is null. */
    public HubStatus {
        Objects.requireNonNull(hub, "hub");
        supported = List.copyOf(supported);
        Objects.requireNonNull(state, "state");
    }
}
