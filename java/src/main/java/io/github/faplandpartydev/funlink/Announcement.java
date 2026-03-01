// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Optional;

/**
 * What a peer tells hubs about itself. The library adds the session and checks the rules when it
 * announces.
 *
 * @param id stable for one installation: 1 to 64 characters from {@code A-Z a-z 0-9 . _ -}
 * @param name display name, 1 to 64 characters
 * @param version display version, up to 32 characters
 * @param icon {@code data:image/png;base64,...}, at most 64 KiB
 * @param services 1 to 8 services
 * @param ext application data under reverse domain keys such as {@code org.example}; values are
 *     strings, numbers, booleans, {@code null}, lists and maps
 */
public record Announcement(
        String id,
        String name,
        Optional<String> version,
        Optional<String> icon,
        List<Service> services,
        Map<String, Object> ext) {
    /** Copies the collections and checks that no component is null. */
    public Announcement {
        Objects.requireNonNull(id, "id");
        Objects.requireNonNull(name, "name");
        Objects.requireNonNull(version, "version");
        Objects.requireNonNull(icon, "icon");
        services = List.copyOf(services);
        ext = Collections.unmodifiableMap(new LinkedHashMap<>(ext));
    }

    /**
     * An announcement with just the required fields.
     *
     * @param id stable for one installation, such as a UUID created on first run
     * @param name display name
     * @param services 1 to 8 services
     * @return the announcement
     */
    public static Announcement of(String id, String name, Service... services) {
        return new Announcement(id, name, Optional.empty(), Optional.empty(), List.of(services), Map.of());
    }

    /**
     * {@return a copy with this display version}
     *
     * @param version up to 32 characters
     */
    public Announcement withVersion(String version) {
        return new Announcement(id, name, Optional.of(version), icon, services, ext);
    }

    /**
     * {@return a copy with this icon}
     *
     * @param icon a {@code data:image/png;base64,...} URI
     */
    public Announcement withIcon(String icon) {
        return new Announcement(id, name, version, Optional.of(icon), services, ext);
    }

    /**
     * {@return a copy with these services}
     *
     * @param services 1 to 8 services
     */
    public Announcement withServices(Service... services) {
        return new Announcement(id, name, version, icon, List.of(services), ext);
    }

    /**
     * {@return a copy with one more, or a replaced, {@code ext} entry}
     *
     * @param key a reverse domain name such as {@code org.example}
     * @param value strings, numbers, booleans, {@code null}, lists and maps
     */
    public Announcement withExt(String key, Object value) {
        var next = new LinkedHashMap<>(ext);
        next.put(key, value);
        return new Announcement(id, name, version, icon, services, next);
    }
}
