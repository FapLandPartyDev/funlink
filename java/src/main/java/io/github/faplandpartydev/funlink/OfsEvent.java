// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.Objects;

/** Something a device player connected to an {@link OfsServer} did. */
public sealed interface OfsEvent {
    /** {@return the player, as it is after the event} */
    OfsPlayer player();

    /**
     * A player opened the socket. It already received the current media, scripts and playback.
     *
     * @param player the player
     */
    record Connected(OfsPlayer player) implements OfsEvent {
        /** Checks that the player is not null. */
        public Connected {
            Objects.requireNonNull(player, "player");
        }
    }

    /**
     * The extension is active; the player's application and version are known.
     *
     * @param player the player
     */
    record Hello(OfsPlayer player) implements OfsEvent {
        /** Checks that the player is not null. */
        public Hello {
            Objects.requireNonNull(player, "player");
        }
    }

    /**
     * The player reported its devices.
     *
     * @param player the player
     * @param state the complete device state
     */
    record Devices(OfsPlayer player, DeviceState state) implements OfsEvent {
        /** Checks that no component is null. */
        public Devices {
            Objects.requireNonNull(player, "player");
            Objects.requireNonNull(state, "state");
        }
    }

    /**
     * The player sent a command, such as {@code change_play}, {@code change_time} or
     * {@code change_playbackspeed}. The server does not apply it to its own state.
     *
     * @param player the player
     * @param name the command name
     * @param data the raw {@code data}: a map, list, string, boolean, {@code Long}, {@code Double} or null
     */
    record Command(OfsPlayer player, String name, Object data) implements OfsEvent {
        /** Checks that the player and name are not null. */
        public Command {
            Objects.requireNonNull(player, "player");
            Objects.requireNonNull(name, "name");
        }
    }

    /**
     * The player left or was disconnected.
     *
     * @param player the last snapshot
     */
    record Disconnected(OfsPlayer player) implements OfsEvent {
        /** Checks that the player is not null. */
        public Disconnected {
            Objects.requireNonNull(player, "player");
        }
    }
}
