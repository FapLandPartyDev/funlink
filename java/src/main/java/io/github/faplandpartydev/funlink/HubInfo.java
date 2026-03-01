// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.Objects;
import java.util.Optional;

/**
 * Who a hub is.
 *
 * @param id the hub's ID
 * @param name the display name
 * @param version the display version
 */
public record HubInfo(String id, String name, Optional<String> version) {
    /** Checks that no component is null. */
    public HubInfo {
        Objects.requireNonNull(id, "id");
        Objects.requireNonNull(name, "name");
        Objects.requireNonNull(version, "version");
    }
}
