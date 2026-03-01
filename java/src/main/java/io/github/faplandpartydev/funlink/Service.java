// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.List;
import java.util.Objects;

/**
 * One endpoint that a peer offers.
 *
 * @param protocol the protocol
 * @param endpoint an absolute URL on a loopback host, such as {@code ws://127.0.0.1:8080/ofs}
 * @param features up to 16 optional capabilities
 */
public record Service(Protocol protocol, String endpoint, List<String> features) {
    /** Copies the list and checks that no component is null. */
    public Service {
        Objects.requireNonNull(protocol, "protocol");
        Objects.requireNonNull(endpoint, "endpoint");
        features = List.copyOf(features);
    }

    /**
     * A service without features.
     *
     * @param protocol the protocol
     * @param endpoint an absolute URL on a loopback host
     * @return the service
     */
    public static Service of(Protocol protocol, String endpoint) {
        return new Service(protocol, endpoint, List.of());
    }

    /**
     * {@return a copy with these features}
     *
     * @param features capabilities, such as {@code fapland-native}
     */
    public Service withFeatures(String... features) {
        return new Service(protocol, endpoint, List.of(features));
    }
}
