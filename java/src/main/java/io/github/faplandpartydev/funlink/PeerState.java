// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.Locale;

/** What a hub did with a peer. */
public enum PeerState {
    /** The hub knows the peer and may offer it to the user. */
    AVAILABLE,
    /** The hub is connected to one of the peer's services. */
    CONNECTED,
    /** The user declined for this session. */
    DISMISSED,
    /** The hub cannot use any of the announced services. */
    UNSUPPORTED;

    /** {@return the wire value, such as {@code available}} */
    public String wire() {
        return name().toLowerCase(Locale.ROOT);
    }

    /**
     * Reads a wire value. Unknown values mean {@link #AVAILABLE}, as the specification requires.
     *
     * @param wire the wire value
     * @return the state
     */
    public static PeerState fromWire(String wire) {
        for (var state : values()) {
            if (state.wire().equals(wire)) return state;
        }
        return AVAILABLE;
    }
}
