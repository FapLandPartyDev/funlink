// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.Objects;
import java.util.Optional;

/**
 * One axis a player knows, from {@code device_state}.
 *
 * @param axis the TCode axis, such as {@code L0}
 * @param name display name, such as {@code Up/Down}
 * @param script the script that drives it
 * @param motionProvider the motion provider that drives it
 * @param link the axis it follows
 * @param syncing whether it blends back to its script after a seek or media change
 */
public record DeviceAxis(
        String axis, String name, Optional<String> script, Optional<String> motionProvider, Optional<String> link,
        boolean syncing) {
    /** Checks that no component is null. */
    public DeviceAxis {
        Objects.requireNonNull(axis, "axis");
        Objects.requireNonNull(name, "name");
        Objects.requireNonNull(script, "script");
        Objects.requireNonNull(motionProvider, "motionProvider");
        Objects.requireNonNull(link, "link");
    }
}
