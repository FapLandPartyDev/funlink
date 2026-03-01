// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.net.URI;
import java.net.URISyntaxException;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Optional;
import java.util.UUID;
import java.util.regex.Pattern;

/** Funlink v1 records on the wire. */
final class Wire {
    static final String PREFIX = "/funlink/v1/";

    private static final Pattern ID = Pattern.compile("[A-Za-z0-9._-]{1,64}");
    private static final Pattern SESSION = Pattern.compile("[A-Za-z0-9]{8,32}");
    private static final Pattern PROTOCOL = Pattern.compile("[a-z0-9]+(?:-[a-z0-9]+)*");
    private static final Pattern EXT_KEY = Pattern.compile("[a-z0-9-]+(?:\\.[a-z0-9-]+)+", Pattern.CASE_INSENSITIVE);
    private static final Pattern IPV4_LOOPBACK = Pattern.compile("127(?:\\.\\d{1,3}){3}");
    private static final int MAX_ICON = 64 * 1024;

    private Wire() {}

    /** An announcement and its session, which is null when it was not required. */
    record Parsed(Announcement announcement, String session) {}

    /** The ports to use: {@code funlink.port} or {@code FUNLINK_PORT} when set, otherwise the defaults. */
    static List<Integer> ports() {
        var raw = System.getProperty("funlink.port");
        if (raw == null || raw.isEmpty()) raw = System.getenv("FUNLINK_PORT");
        if (raw != null) {
            try {
                int port = Integer.parseInt(raw.trim());
                if (port > 0 && port < 65536) return List.of(port);
            } catch (NumberFormatException ignored) {
                // Falls back to the defaults.
            }
        }
        return Funlink.DEFAULT_PORTS;
    }

    /** A random session for one launch: 32 hexadecimal characters. */
    static String newSession() {
        return UUID.randomUUID().toString().replace("-", "");
    }

    static FunlinkException invalid(String message) {
        return new FunlinkException(ErrorCode.INVALID_ANNOUNCE, message);
    }

    /** The JSON body for an announcement, checked against Funlink v1. */
    static String body(Announcement announcement, String session) {
        var record = new LinkedHashMap<String, Object>();
        record.put("id", announcement.id());
        record.put("session", session);
        record.put("name", announcement.name());
        announcement.version().ifPresent(version -> record.put("version", version));
        announcement.icon().ifPresent(icon -> record.put("icon", icon));
        var services = new ArrayList<Object>();
        for (var service : announcement.services()) {
            var map = new LinkedHashMap<String, Object>();
            map.put("protocol", service.protocol().name());
            map.put("endpoint", service.endpoint());
            if (!service.features().isEmpty()) map.put("features", service.features());
            services.add(map);
        }
        record.put("services", services);
        if (!announcement.ext().isEmpty()) record.put("ext", announcement.ext());
        String body;
        try {
            body = Json.write(record);
        } catch (IllegalArgumentException e) {
            throw invalid("ext must hold JSON values: " + e.getMessage());
        }
        parse(Json.parse(body), true, true);
        return body;
    }

    private static boolean isText(Object value, int min, int max) {
        if (!(value instanceof String text)) return false;
        int length = text.codePointCount(0, text.length());
        return length >= min && length <= max;
    }

    private static boolean isLoopback(String host) {
        if (host.equals("[::1]")) return true;
        if (!IPV4_LOOPBACK.matcher(host).matches()) return false;
        for (var octet : host.split("\\.")) {
            if (Integer.parseInt(octet) > 255) return false;
        }
        return true;
    }

    private static Service parseService(Object value, String at, boolean outgoing) {
        if (!(value instanceof Map<?, ?> map)) throw invalid(at + " must be an object");
        var protocol = map.get("protocol");
        var endpoint = map.get("endpoint");
        var features = map.get("features");
        if (!(protocol instanceof String name) || name.length() > 64 || !PROTOCOL.matcher(name).matches()) {
            throw invalid(at + ".protocol must be a protocol name");
        }
        if (!(endpoint instanceof String url)) throw invalid(at + ".endpoint must be a URL");
        URI uri;
        try {
            uri = new URI(url);
        } catch (URISyntaxException e) {
            throw invalid(at + ".endpoint must be an absolute URL");
        }
        if (!uri.isAbsolute() || uri.getHost() == null) throw invalid(at + ".endpoint must be an absolute URL");
        if (!isLoopback(uri.getHost())) throw invalid(at + ".endpoint must use a loopback host");
        var parsed = Protocol.fromWire(name);
        // Received records may name protocols from newer registries; our own may not.
        if (outgoing && !parsed.isRegistered() && !parsed.isCustom()) {
            throw invalid(at + ".protocol " + name + " is not registered; name your own with Protocol.custom");
        }
        var schemes = parsed.schemes();
        if (!schemes.isEmpty() && !schemes.contains(uri.getScheme().toLowerCase(Locale.ROOT))) {
            throw invalid(at + ".endpoint must use " + String.join(" or ", schemes) + " for " + name);
        }
        var list = new ArrayList<String>();
        if (features != null) {
            if (!(features instanceof List<?> items) || items.size() > 16) {
                throw invalid(at + ".features must be up to 16 strings");
            }
            for (var feature : items) {
                if (!isText(feature, 1, 64)) throw invalid(at + ".features must be up to 16 strings");
                list.add((String) feature);
            }
        }
        return new Service(parsed, url, list);
    }

    /** Checks a parsed JSON record against Funlink v1 and returns it without unknown fields. */
    static Parsed parse(Object value, boolean requireSession) {
        return parse(value, requireSession, false);
    }

    /** Checks a record; an {@code outgoing} one may only name registered or custom protocols. */
    static Parsed parse(Object value, boolean requireSession, boolean outgoing) {
        if (!(value instanceof Map<?, ?> map)) throw invalid("the record must be an object");
        var id = map.get("id");
        var session = map.get("session");
        var name = map.get("name");
        var version = map.get("version");
        var icon = map.get("icon");
        var services = map.get("services");
        var ext = map.get("ext");
        if (!(id instanceof String text) || !ID.matcher(text).matches()) {
            throw invalid("id must be 1 to 64 characters from A-Z a-z 0-9 . _ -");
        }
        if (requireSession && (!(session instanceof String s) || !SESSION.matcher(s).matches())) {
            throw invalid("session must be 8 to 32 characters from A-Z a-z 0-9");
        }
        if (!isText(name, 1, 64)) throw invalid("name must be 1 to 64 characters");
        if (version != null && !isText(version, 0, 32)) throw invalid("version must be up to 32 characters");
        if (icon != null
                && (!(icon instanceof String uri) || !uri.startsWith("data:image/png;base64,") || uri.length() > MAX_ICON)) {
            throw invalid("icon must be a data:image/png;base64 URI of at most 64 KiB");
        }
        if (!(services instanceof List<?> items) || items.isEmpty() || items.size() > 8) {
            throw invalid("services must hold 1 to 8 services");
        }
        if (ext != null) {
            if (!(ext instanceof Map<?, ?> entries)
                    || !entries.keySet().stream().allMatch(key -> EXT_KEY.matcher((String) key).matches())) {
                throw invalid("ext keys must be reverse domain names such as org.example");
            }
        }
        var list = new ArrayList<Service>();
        for (int i = 0; i < items.size(); i++) list.add(parseService(items.get(i), "services[" + i + "]", outgoing));
        @SuppressWarnings("unchecked")
        var extMap = ext == null ? Map.<String, Object>of() : (Map<String, Object>) ext;
        var announcement = new Announcement(
                (String) id,
                (String) name,
                Optional.ofNullable((String) version),
                Optional.ofNullable((String) icon),
                list,
                extMap);
        return new Parsed(announcement, requireSession ? (String) session : null);
    }
}
