// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

/** Why a hub forgot a peer. */
public enum LostReason {
    /** The peer said goodbye. */
    BYE,
    /** The peer stopped announcing for 15 seconds. */
    EXPIRED,
    /** The peer announced a new session; a {@link HubEvent.Found} follows. */
    RESTARTED
}
