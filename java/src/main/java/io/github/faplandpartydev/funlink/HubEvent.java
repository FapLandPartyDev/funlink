// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.Objects;

/** A peer appeared, changed or left. */
public sealed interface HubEvent {
    /** {@return the peer, as it is now or as it was when it left} */
    Peer peer();

    /**
     * A new peer, or a known one with a new session.
     *
     * @param peer the peer
     */
    record Found(Peer peer) implements HubEvent {
        /** Checks that the peer is not null. */
        public Found {
            Objects.requireNonNull(peer, "peer");
        }
    }

    /**
     * A peer changed its record, or its state changed.
     *
     * @param peer the new snapshot
     */
    record Updated(Peer peer) implements HubEvent {
        /** Checks that the peer is not null. */
        public Updated {
            Objects.requireNonNull(peer, "peer");
        }
    }

    /**
     * A peer left.
     *
     * @param peer the last snapshot
     * @param reason why it left
     */
    record Lost(Peer peer, LostReason reason) implements HubEvent {
        /** Checks that no component is null. */
        public Lost {
            Objects.requireNonNull(peer, "peer");
            Objects.requireNonNull(reason, "reason");
        }
    }
}
