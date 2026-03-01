// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.List;
import java.util.Objects;
import java.util.Optional;
import java.util.OptionalDouble;

/**
 * One device output of a player, from {@code device_state}.
 *
 * @param id stable for the session
 * @param kind display text for the device type
 * @param detail display text for its address
 * @param status {@code connected}, {@code connecting}, {@code disconnecting}, {@code disconnected},
 *     {@code failed}, or a newer value kept as sent
 * @param error display text while {@code failed}
 * @param rate update rate in Hz
 * @param axes the TCode axes of this output
 */
public record DeviceOutput(
        String id, String kind, String detail, String status, Optional<String> error, OptionalDouble rate,
        List<DeviceOutputAxis> axes) {
    /** Copies the list and checks that no component is null. */
    public DeviceOutput {
        Objects.requireNonNull(id, "id");
        Objects.requireNonNull(kind, "kind");
        Objects.requireNonNull(detail, "detail");
        Objects.requireNonNull(status, "status");
        Objects.requireNonNull(error, "error");
        Objects.requireNonNull(rate, "rate");
        axes = List.copyOf(axes);
    }
}
