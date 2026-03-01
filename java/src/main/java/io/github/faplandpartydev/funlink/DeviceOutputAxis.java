// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.Objects;

/**
 * One TCode axis of a {@link DeviceOutput}.
 *
 * @param axis the TCode axis, such as {@code L0}
 * @param enabled whether the output drives it
 * @param minimum the lower travel bound, a fraction from 0 to 1
 * @param maximum the upper travel bound, a fraction from 0 to 1
 */
public record DeviceOutputAxis(String axis, boolean enabled, double minimum, double maximum) {
    /** Checks that the axis is not null. */
    public DeviceOutputAxis {
        Objects.requireNonNull(axis, "axis");
    }
}
