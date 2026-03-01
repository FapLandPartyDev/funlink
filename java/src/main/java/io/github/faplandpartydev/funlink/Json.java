// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.math.BigDecimal;
import java.math.BigInteger;
import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * Strict RFC 8259 JSON. Values are {@code Map<String, Object>}, {@code List<Object>}, {@code String},
 * {@code Boolean}, {@code Long}, {@code Double} or {@code null}. Parsed containers are unmodifiable.
 */
final class Json {
    private static final int MAX_DEPTH = 128;

    private final String text;
    private int at;

    private Json(String text) {
        this.text = text;
    }

    /** Parses one JSON value. Throws {@link IllegalArgumentException} on anything else. */
    static Object parse(String text) {
        var json = new Json(text);
        var value = json.value(0);
        json.space();
        if (json.at != text.length()) throw json.error();
        return value;
    }

    static String write(Object value) {
        var out = new StringBuilder();
        write(value, out, 0);
        return out.toString();
    }

    private IllegalArgumentException error() {
        return new IllegalArgumentException("invalid JSON at " + at);
    }

    private void space() {
        while (at < text.length()) {
            char c = text.charAt(at);
            if (c != ' ' && c != '\t' && c != '\n' && c != '\r') return;
            at++;
        }
    }

    private boolean take(char c) {
        if (at < text.length() && text.charAt(at) == c) {
            at++;
            return true;
        }
        return false;
    }

    private void expect(char c) {
        if (!take(c)) throw error();
    }

    private Object value(int depth) {
        if (depth > MAX_DEPTH) throw error();
        space();
        if (at >= text.length()) throw error();
        char c = text.charAt(at);
        switch (c) {
            case '{':
                return object(depth);
            case '[':
                return array(depth);
            case '"':
                return string();
            case 't':
                return word("true", Boolean.TRUE);
            case 'f':
                return word("false", Boolean.FALSE);
            case 'n':
                return word("null", null);
            default:
                return number();
        }
    }

    private Object word(String word, Object value) {
        if (!text.startsWith(word, at)) throw error();
        at += word.length();
        return value;
    }

    private Map<String, Object> object(int depth) {
        at++;
        var map = new LinkedHashMap<String, Object>();
        space();
        if (take('}')) return Collections.unmodifiableMap(map);
        do {
            space();
            if (at >= text.length() || text.charAt(at) != '"') throw error();
            var key = string();
            space();
            expect(':');
            map.put(key, value(depth + 1));
            space();
        } while (take(','));
        expect('}');
        return Collections.unmodifiableMap(map);
    }

    private List<Object> array(int depth) {
        at++;
        var list = new ArrayList<Object>();
        space();
        if (take(']')) return Collections.unmodifiableList(list);
        do {
            list.add(value(depth + 1));
            space();
        } while (take(','));
        expect(']');
        return Collections.unmodifiableList(list);
    }

    private String string() {
        at++;
        var out = new StringBuilder();
        while (true) {
            if (at >= text.length()) throw error();
            char c = text.charAt(at++);
            if (c == '"') return out.toString();
            if (c < 0x20) throw error();
            if (c != '\\') {
                out.append(c);
                continue;
            }
            if (at >= text.length()) throw error();
            char e = text.charAt(at++);
            switch (e) {
                case '"', '\\', '/' -> out.append(e);
                case 'b' -> out.append('\b');
                case 'f' -> out.append('\f');
                case 'n' -> out.append('\n');
                case 'r' -> out.append('\r');
                case 't' -> out.append('\t');
                case 'u' -> {
                    if (at + 4 > text.length()) throw error();
                    int code = 0;
                    for (int i = 0; i < 4; i++) {
                        int digit = Character.digit(text.charAt(at++), 16);
                        if (digit < 0) throw error();
                        code = code * 16 + digit;
                    }
                    out.append((char) code);
                }
                default -> throw error();
            }
        }
    }

    private Object number() {
        int start = at;
        take('-');
        if (take('0')) {
            // No leading zeros.
        } else if (!digits()) {
            throw error();
        }
        boolean integral = true;
        if (take('.')) {
            integral = false;
            if (!digits()) throw error();
        }
        if (take('e') || take('E')) {
            integral = false;
            if (!take('+')) take('-');
            if (!digits()) throw error();
        }
        var raw = text.substring(start, at);
        if (integral) {
            try {
                return Long.parseLong(raw);
            } catch (NumberFormatException tooBig) {
                // Falls through to a double, as in JavaScript.
            }
        }
        return Double.parseDouble(raw);
    }

    private boolean digits() {
        int start = at;
        while (at < text.length() && text.charAt(at) >= '0' && text.charAt(at) <= '9') at++;
        return at > start;
    }

    private static void write(Object value, StringBuilder out, int depth) {
        if (depth > MAX_DEPTH) throw new IllegalArgumentException("the value is nested too deeply");
        if (value == null) {
            out.append("null");
        } else if (value instanceof String s) {
            quote(s, out);
        } else if (value instanceof Boolean b) {
            out.append(b);
        } else if (value instanceof Long || value instanceof Integer || value instanceof Short
                || value instanceof Byte || value instanceof BigInteger) {
            out.append(value);
        } else if (value instanceof Double || value instanceof Float) {
            double d = ((Number) value).doubleValue();
            if (!Double.isFinite(d)) throw new IllegalArgumentException("JSON numbers must be finite");
            out.append(d == Math.rint(d) && Math.abs(d) < 1e15 ? Long.toString((long) d) : Double.toString(d));
        } else if (value instanceof BigDecimal d) {
            out.append(d.toString());
        } else if (value instanceof Map<?, ?> map) {
            out.append('{');
            boolean first = true;
            for (var entry : map.entrySet()) {
                if (!(entry.getKey() instanceof String key)) {
                    throw new IllegalArgumentException("JSON object keys must be strings");
                }
                if (!first) out.append(',');
                first = false;
                quote(key, out);
                out.append(':');
                write(entry.getValue(), out, depth + 1);
            }
            out.append('}');
        } else if (value instanceof List<?> list) {
            out.append('[');
            for (int i = 0; i < list.size(); i++) {
                if (i > 0) out.append(',');
                write(list.get(i), out, depth + 1);
            }
            out.append(']');
        } else {
            throw new IllegalArgumentException("cannot write " + value.getClass().getName() + " as JSON");
        }
    }

    private static void quote(String s, StringBuilder out) {
        out.append('"');
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            switch (c) {
                case '"' -> out.append("\\\"");
                case '\\' -> out.append("\\\\");
                case '\n' -> out.append("\\n");
                case '\r' -> out.append("\\r");
                case '\t' -> out.append("\\t");
                default -> {
                    if (c < 0x20) out.append(String.format("\\u%04x", (int) c));
                    else out.append(c);
                }
            }
        }
        out.append('"');
    }
}
