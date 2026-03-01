// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.Set;

/** Funlink beacon datagrams: one JSON object of at most 1200 bytes. */
final class Beacon {
    static final String ANNOUNCE = "announce";
    static final String BYE = "bye";
    static final String QUERY = "query";
    static final String STATUS = "status";

    private static final Set<String> TYPES = Set.of(ANNOUNCE, BYE, QUERY, STATUS);

    private Beacon() {}

    /** {@return a datagram of this type with these fields after {@code funlink} and {@code type}} */
    static byte[] encode(String type, Map<String, Object> fields) {
        var map = new LinkedHashMap<String, Object>();
        map.put("funlink", 1);
        map.put("type", type);
        map.putAll(fields);
        return Json.write(map).getBytes(StandardCharsets.UTF_8);
    }

    /** {@return a {@code query} datagram} */
    static byte[] query() {
        return encode(QUERY, Map.of());
    }

    /** {@return a {@code bye} datagram} */
    static byte[] bye(String id, String session) {
        var fields = new LinkedHashMap<String, Object>();
        fields.put("id", id);
        fields.put("session", session);
        return encode(BYE, fields);
    }

    /**
     * Reads a datagram. Returns null for datagrams that receivers must ignore: larger than 1200 bytes, not a UTF-8
     * JSON object, another {@code funlink} value or an unknown {@code type}.
     */
    static Map<?, ?> decode(byte[] bytes) {
        if (bytes.length > Lan.MAX_DATAGRAM) return null;
        var text = Lan.utf8(bytes, bytes.length);
        if (text == null) return null;
        Object value;
        try {
            value = Json.parse(text);
        } catch (IllegalArgumentException e) {
            return null;
        }
        if (!(value instanceof Map<?, ?> map)) return null;
        if (!(map.get("funlink") instanceof Number version) || version.doubleValue() != 1) return null;
        if (!(map.get("type") instanceof String type) || !TYPES.contains(type)) return null;
        return map;
    }

    /** {@return the type of a decoded datagram} */
    static String type(Map<?, ?> datagram) {
        return (String) datagram.get("type");
    }

    /** {@return a hub's answer, as sent over HTTP or in a {@code status} datagram, or null when it is malformed} */
    static HubStatus status(Object value) {
        if (!(value instanceof Map<?, ?> map)) return null;
        if (!(map.get("hub") instanceof Map<?, ?> hub)
                || !(hub.get("id") instanceof String id)
                || !(hub.get("name") instanceof String name)) {
            return null;
        }
        var version = hub.get("version") instanceof String v ? Optional.of(v) : Optional.<String>empty();
        var supported = new ArrayList<String>();
        if (map.get("supported") instanceof List<?> list) {
            for (var item : list) {
                if (item instanceof String protocol) supported.add(protocol);
            }
        }
        var state = map.get("state") instanceof String s ? PeerState.fromWire(s) : PeerState.AVAILABLE;
        return new HubStatus(new HubInfo(id, name, version), supported, state);
    }
}
