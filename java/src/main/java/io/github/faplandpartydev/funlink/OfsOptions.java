// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.Objects;
import java.util.Optional;
import java.util.OptionalInt;

/**
 * How an {@link OfsServer} presents itself and where it listens. The host is always {@code 127.0.0.1}.
 *
 * @param name display name for Funlink and the {@code device_hello} answer
 * @param id the Funlink ID, stable for one installation; it seeds the default port, so it is required unless a
 *     manual port is given and {@code announce} is off
 * @param version display version
 * @param manualPort an exact port to bind instead of the default; only for users who must pin a port, since the
 *     default derives a stable port from the ID with {@link Ofs#defaultPort(String)}
 * @param path the WebSocket path, {@code /ofs} by default
 * @param announce whether to announce the socket over Funlink
 * @param extended whether to speak {@code ofs-ws-extended}; when false the server is plain {@code ofs-ws}
 */
public record OfsOptions(
        String name,
        Optional<String> id,
        Optional<String> version,
        OptionalInt manualPort,
        String path,
        boolean announce,
        boolean extended) {
    /**
     * Checks that no component is null, that the port fits and that the path starts with a slash.
     *
     * @throws FunlinkException with {@link ErrorCode#INVALID_ARGUMENT} if the manual port or path is invalid
     */
    public OfsOptions {
        Objects.requireNonNull(name, "name");
        Objects.requireNonNull(id, "id");
        Objects.requireNonNull(version, "version");
        Objects.requireNonNull(manualPort, "manualPort");
        Objects.requireNonNull(path, "path");
        if (manualPort.isPresent() && (manualPort.getAsInt() < 1 || manualPort.getAsInt() > 65535)) {
            throw new FunlinkException(ErrorCode.INVALID_ARGUMENT, "the manual port must be 1 to 65535");
        }
        if (!path.startsWith("/") || path.chars().anyMatch(c -> c <= ' ' || c == '?' || c == '#' || c >= 0x7f)) {
            throw new FunlinkException(ErrorCode.INVALID_ARGUMENT, "path must start with / and hold no spaces, ? or #");
        }
    }

    /**
     * Options with a display name: the port derived from the ID, path {@code /ofs}, announced and extended.
     *
     * @param name the display name
     * @return the options
     */
    public static OfsOptions of(String name) {
        return new OfsOptions(name, Optional.empty(), Optional.empty(), OptionalInt.empty(), "/ofs", true, true);
    }

    /**
     * {@return a copy with this Funlink ID}
     *
     * @param id stable for one installation, such as a UUID created on first run
     */
    public OfsOptions withId(String id) {
        return new OfsOptions(name, Optional.of(id), version, manualPort, path, announce, extended);
    }

    /**
     * {@return a copy with this display version}
     *
     * @param version the version
     */
    public OfsOptions withVersion(String version) {
        return new OfsOptions(name, id, Optional.of(version), manualPort, path, announce, extended);
    }

    /**
     * {@return a copy that binds exactly this port and fails with {@link ErrorCode#NO_PORT} when it is taken}
     *
     * <p>Only for users who must pin a port; the default derives a stable port from the ID.
     *
     * @param port the port, 1 to 65535
     */
    public OfsOptions withManualPort(int port) {
        return new OfsOptions(name, id, version, OptionalInt.of(port), path, announce, extended);
    }

    /**
     * {@return a copy that serves this path}
     *
     * @param path the WebSocket path, such as {@code /ofs}
     */
    public OfsOptions withPath(String path) {
        return new OfsOptions(name, id, version, manualPort, path, announce, extended);
    }

    /**
     * {@return a copy that announces, or does not announce, the socket over Funlink}
     *
     * @param announce whether to announce
     */
    public OfsOptions withAnnounce(boolean announce) {
        return new OfsOptions(name, id, version, manualPort, path, announce, extended);
    }

    /**
     * {@return a copy that speaks, or does not speak, {@code ofs-ws-extended}}
     *
     * @param extended whether to speak the extension
     */
    public OfsOptions withExtended(boolean extended) {
        return new OfsOptions(name, id, version, manualPort, path, announce, extended);
    }
}
