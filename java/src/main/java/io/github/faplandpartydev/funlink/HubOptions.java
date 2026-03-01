// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.LinkedHashSet;
import java.util.List;
import java.util.Objects;
import java.util.Optional;

/**
 * How a hub presents itself and what it accepts.
 *
 * @param name the display name
 * @param version the display version
 * @param id a stable hub ID; a random one per start when empty
 * @param supports the protocols this hub can connect to; peers offering none are {@link PeerState#UNSUPPORTED}
 * @param allowBrowsers whether to accept announces from web pages
 */
public record HubOptions(
        String name, Optional<String> version, Optional<String> id, List<Protocol> supports, boolean allowBrowsers) {
    /** Removes duplicate protocols and checks that no component is null. */
    public HubOptions {
        Objects.requireNonNull(name, "name");
        Objects.requireNonNull(version, "version");
        Objects.requireNonNull(id, "id");
        supports = List.copyOf(new LinkedHashSet<>(supports));
    }

    /**
     * Options with a name and the supported protocols. Browsers are refused.
     *
     * @param name the display name
     * @param supports the protocols this hub can connect to
     * @return the options
     */
    public static HubOptions of(String name, Protocol... supports) {
        return new HubOptions(name, Optional.empty(), Optional.empty(), List.of(supports), false);
    }

    /**
     * {@return a copy with this display version}
     *
     * @param version the version
     */
    public HubOptions withVersion(String version) {
        return new HubOptions(name, Optional.of(version), id, supports, allowBrowsers);
    }

    /**
     * {@return a copy with this stable hub ID}
     *
     * @param id the ID
     */
    public HubOptions withId(String id) {
        return new HubOptions(name, version, Optional.of(id), supports, allowBrowsers);
    }

    /**
     * {@return a copy that accepts or refuses announces from web pages}
     *
     * @param allowBrowsers whether to accept them
     */
    public HubOptions withBrowsers(boolean allowBrowsers) {
        return new HubOptions(name, version, id, supports, allowBrowsers);
    }
}
