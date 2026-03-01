// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.List;
import java.util.Objects;
import java.util.Optional;

/**
 * A device player connected to an {@link OfsServer}. Snapshots are immutable; events carry new ones.
 *
 * @param id assigned by the library, unique per connection
 * @param application the player's display name from its hello
 * @param version the player's display version from its hello
 * @param extended whether the player speaks {@code ofs-ws-extended}
 * @param features optional capabilities from the player's {@code device_hello}, such as {@code funscript_append};
 *     empty for players that use the earlier names
 * @param devices the latest device state the player reported
 */
public record OfsPlayer(
        String id, Optional<String> application, Optional<String> version, boolean extended,
        List<String> features, Optional<DeviceState> devices) {
    /** Checks that no component is null. */
    public OfsPlayer {
        Objects.requireNonNull(id, "id");
        Objects.requireNonNull(application, "application");
        Objects.requireNonNull(version, "version");
        features = List.copyOf(features);
        Objects.requireNonNull(devices, "devices");
    }
}
