// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.io.ByteArrayOutputStream;
import java.net.Inet4Address;
import java.net.InetAddress;
import java.net.UnknownHostException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Objects;

/**
 * The part of DNS that DNS-SD over multicast DNS needs for Funlink: messages with PTR, SRV, TXT and A records.
 * Names are lists of labels, so that dots inside an instance name need no escaping.
 */
final class Mdns {
    static final int A = 1;
    static final int PTR = 12;
    static final int TXT = 16;
    static final int SRV = 33;
    static final int ANY = 255;
    static final int IN = 1;

    /** {@code _funlink._udp.local}. */
    static final List<String> SERVICE = List.of("_funlink", "_udp", "local");
    static final String GROUP = "224.0.0.251";
    static final int PORT = 5353;
    static final long TTL = 15;
    static final long ADDRESS_TTL = 120;

    private static final int MAX_NAME = 255;
    private static final int MAX_HOPS = 64;

    private Mdns() {}

    /**
     * A question.
     *
     * @param name the name asked about
     * @param type the record type, such as {@link #PTR}
     * @param unicast whether the asker wants a unicast answer (the QU bit)
     */
    record Question(List<String> name, int type, boolean unicast) {
        Question {
            name = List.copyOf(name);
        }
    }

    /**
     * The data of an SRV record.
     *
     * @param priority the priority
     * @param weight the weight
     * @param port the port
     * @param target the host name
     */
    record Srv(int priority, int weight, int port, List<String> target) {
        Srv {
            target = List.copyOf(target);
        }
    }

    /**
     * A resource record of class IN.
     *
     * @param name the owner name
     * @param type the record type
     * @param flush the cache-flush bit
     * @param ttl seconds; 0 says goodbye
     * @param data a name for PTR, {@link Srv} for SRV, a list of strings for TXT, an {@link Inet4Address} for A,
     *     and other types are skipped when reading
     */
    record Record(List<String> name, int type, boolean flush, long ttl, Object data) {
        Record {
            name = List.copyOf(name);
            Objects.requireNonNull(data, "data");
        }

        /** {@return a copy with this TTL} */
        Record withTtl(long next) {
            return new Record(name, type, flush, next, data);
        }
    }

    /**
     * A DNS message. The ID is always 0, as multicast DNS asks.
     *
     * @param response whether the QR bit is set
     * @param questions the question section
     * @param answers the answer section
     * @param authorities the authority section
     * @param additionals the additional section
     */
    record Message(
            boolean response,
            List<Question> questions,
            List<Record> answers,
            List<Record> authorities,
            List<Record> additionals) {
        Message {
            questions = List.copyOf(questions);
            answers = List.copyOf(answers);
            authorities = List.copyOf(authorities);
            additionals = List.copyOf(additionals);
        }

        /** {@return every record of every section} */
        List<Record> records() {
            var all = new ArrayList<Record>(answers);
            all.addAll(authorities);
            all.addAll(additionals);
            return all;
        }

        /** {@return the message on the wire, without name compression} */
        byte[] encode() {
            var out = new ByteArrayOutputStream();
            short16(out, 0);
            short16(out, response ? 0x8400 : 0);
            short16(out, questions.size());
            short16(out, answers.size());
            short16(out, authorities.size());
            short16(out, additionals.size());
            for (var question : questions) {
                name(out, question.name());
                short16(out, question.type());
                short16(out, IN | (question.unicast() ? 0x8000 : 0));
            }
            for (var section : List.of(answers, authorities, additionals)) {
                for (var record : section) record(out, record);
            }
            return out.toByteArray();
        }
    }

    /** {@return whether two names are equal, ignoring ASCII case} */
    static boolean same(List<String> a, List<String> b) {
        if (a.size() != b.size()) return false;
        for (int i = 0; i < a.size(); i++) {
            if (!a.get(i).toLowerCase(Locale.ROOT).equals(b.get(i).toLowerCase(Locale.ROOT))) return false;
        }
        return true;
    }

    private static void short16(ByteArrayOutputStream out, int value) {
        out.write(value >>> 8);
        out.write(value);
    }

    private static void name(ByteArrayOutputStream out, List<String> labels) {
        int total = 1;
        for (var label : labels) {
            var bytes = label.getBytes(StandardCharsets.UTF_8);
            if (bytes.length == 0 || bytes.length > 63) throw new IllegalArgumentException("a DNS label has 1 to 63 bytes");
            total += bytes.length + 1;
            out.write(bytes.length);
            out.writeBytes(bytes);
        }
        if (total > MAX_NAME) throw new IllegalArgumentException("a DNS name has at most 255 bytes");
        out.write(0);
    }

    private static void record(ByteArrayOutputStream out, Record record) {
        name(out, record.name());
        short16(out, record.type());
        short16(out, IN | (record.flush() ? 0x8000 : 0));
        long ttl = record.ttl();
        short16(out, (int) (ttl >>> 16));
        short16(out, (int) ttl);
        var data = new ByteArrayOutputStream();
        switch (record.type()) {
            case PTR -> name(data, names(record.data()));
            case SRV -> {
                var srv = (Srv) record.data();
                short16(data, srv.priority());
                short16(data, srv.weight());
                short16(data, srv.port());
                name(data, srv.target());
            }
            case TXT -> {
                var strings = strings(record.data());
                if (strings.isEmpty()) data.write(0);
                for (var string : strings) {
                    var bytes = string.getBytes(StandardCharsets.UTF_8);
                    if (bytes.length > 255) throw new IllegalArgumentException("a TXT string has at most 255 bytes");
                    data.write(bytes.length);
                    data.writeBytes(bytes);
                }
            }
            case A -> data.writeBytes(((Inet4Address) record.data()).getAddress());
            default -> throw new IllegalArgumentException("unsupported record type " + record.type());
        }
        short16(out, data.size());
        out.writeBytes(data.toByteArray());
    }

    @SuppressWarnings("unchecked")
    private static List<String> names(Object data) {
        return (List<String>) data;
    }

    @SuppressWarnings("unchecked")
    private static List<String> strings(Object data) {
        return (List<String>) data;
    }

    /**
     * Reads a DNS message, following compression pointers.
     *
     * @throws IllegalArgumentException if it is malformed
     */
    static Message decode(byte[] bytes, int length) {
        var reader = new Reader(bytes, length);
        reader.u16();
        int flags = reader.u16();
        int qd = reader.u16();
        int an = reader.u16();
        int ns = reader.u16();
        int ar = reader.u16();
        var questions = new ArrayList<Question>();
        for (int i = 0; i < qd; i++) {
            var name = reader.name();
            int type = reader.u16();
            int klass = reader.u16();
            questions.add(new Question(name, type, (klass & 0x8000) != 0));
        }
        var sections = new ArrayList<List<Record>>();
        for (int count : new int[] {an, ns, ar}) {
            var records = new ArrayList<Record>();
            for (int i = 0; i < count; i++) {
                var record = reader.record();
                if (record != null) records.add(record);
            }
            sections.add(records);
        }
        return new Message((flags & 0x8000) != 0, questions, sections.get(0), sections.get(1), sections.get(2));
    }

    private static final class Reader {
        private final byte[] bytes;
        private final int length;
        private int at;

        Reader(byte[] bytes, int length) {
            this.bytes = bytes;
            this.length = length;
        }

        private static IllegalArgumentException malformed() {
            return new IllegalArgumentException("malformed DNS message");
        }

        int u8(int offset) {
            if (offset < 0 || offset >= length) throw malformed();
            return bytes[offset] & 0xff;
        }

        int u16() {
            int value = (u8(at) << 8) | u8(at + 1);
            at += 2;
            return value;
        }

        long u32() {
            return ((long) u16() << 16) | u16();
        }

        List<String> name() {
            var result = nameAt(at);
            at = result.next;
            return result.labels;
        }

        private record Name(List<String> labels, int next) {}

        Name nameAt(int offset) {
            var labels = new ArrayList<String>();
            int next = -1;
            int total = 1;
            for (int hops = 0; ; ) {
                int size = u8(offset);
                if ((size & 0xc0) == 0xc0) {
                    if (++hops > MAX_HOPS) throw malformed();
                    int target = ((size & 0x3f) << 8) | u8(offset + 1);
                    if (next < 0) next = offset + 2;
                    offset = target;
                } else if ((size & 0xc0) != 0) {
                    throw malformed();
                } else if (size == 0) {
                    if (next < 0) next = offset + 1;
                    return new Name(labels, next);
                } else {
                    if (offset + 1 + size > length) throw malformed();
                    total += size + 1;
                    if (total > MAX_NAME) throw malformed();
                    labels.add(new String(bytes, offset + 1, size, StandardCharsets.UTF_8));
                    offset += 1 + size;
                }
            }
        }

        /** A record, or null when its type is not one this library reads. */
        Record record() {
            var name = name();
            int type = u16();
            int klass = u16();
            long ttl = u32();
            int size = u16();
            int start = at;
            int end = start + size;
            if (end > length) throw malformed();
            Object data;
            switch (type) {
                case PTR -> data = nameAt(start).labels;
                case SRV -> {
                    if (size < 7) throw malformed();
                    int priority = (u8(start) << 8) | u8(start + 1);
                    int weight = (u8(start + 2) << 8) | u8(start + 3);
                    int port = (u8(start + 4) << 8) | u8(start + 5);
                    data = new Srv(priority, weight, port, nameAt(start + 6).labels);
                }
                case TXT -> {
                    var strings = new ArrayList<String>();
                    for (int i = start; i < end; ) {
                        int len = u8(i);
                        if (i + 1 + len > end) throw malformed();
                        if (len > 0) strings.add(new String(bytes, i + 1, len, StandardCharsets.UTF_8));
                        i += 1 + len;
                    }
                    data = strings;
                }
                case A -> {
                    if (size != 4) throw malformed();
                    try {
                        data = InetAddress.getByAddress(Arrays.copyOfRange(bytes, start, end));
                    } catch (UnknownHostException e) {
                        throw malformed();
                    }
                }
                default -> data = null;
            }
            at = end;
            if (data == null || (klass & 0x7fff) != IN) return null;
            return new Record(name, type, (klass & 0x8000) != 0, ttl, data);
        }
    }

    /** {@return the query a hub sends: the PTR records of {@code _funlink._udp.local}, without known answers} */
    static Message query() {
        return new Message(false, List.of(new Question(SERVICE, PTR, false)), List.of(), List.of(), List.of());
    }

    /** {@return whether a message is a query that asks for Funlink peers} */
    static boolean asksForPeers(Message message) {
        if (message.response()) return false;
        return message.questions().stream()
                .anyMatch(q -> (q.type() == PTR || q.type() == ANY) && same(q.name(), SERVICE));
    }

    /**
     * The instance name of a peer: its display name cut to at most 54 bytes at a character boundary, a space and
     * the first 8 characters of its session.
     */
    static String instance(String name, String session) {
        var out = new StringBuilder();
        int bytes = 0;
        for (int i = 0; i < name.length(); ) {
            int codePoint = name.codePointAt(i);
            var text = new String(Character.toChars(codePoint));
            int size = text.getBytes(StandardCharsets.UTF_8).length;
            if (bytes + size > 54) break;
            out.append(text);
            bytes += size;
            i += Character.charCount(codePoint);
        }
        return out + " " + session.substring(0, Math.min(8, session.length()));
    }

    /**
     * The TXT strings of a local network record.
     *
     * @param record a record as {@link Wire#lanRecord} builds it, without {@code ext}
     */
    static List<String> txt(Map<String, Object> record) {
        var strings = new ArrayList<String>();
        strings.add("v=1");
        strings.add("id=" + record.get("id"));
        strings.add("s=" + record.get("session"));
        strings.add("n=" + record.get("name"));
        if (record.get("version") != null) strings.add("ver=" + record.get("version"));
        var services = (List<?>) record.get("services");
        for (int i = 0; i < services.size(); i++) {
            var service = (Map<?, ?>) services.get(i);
            strings.add("p" + i + "=" + service.get("protocol") + " " + service.get("endpoint"));
            if (service.get("features") instanceof List<?> features && !features.isEmpty()) {
                strings.add("f" + i + "=" + String.join(",", features.stream().map(String::valueOf).toList()));
            }
        }
        return strings;
    }

    /** {@return the size of TXT data with these strings} */
    static int txtSize(List<String> strings) {
        return strings.stream().mapToInt(s -> 1 + s.getBytes(StandardCharsets.UTF_8).length).sum();
    }

    /**
     * Reads TXT strings into a record like an announce body, or returns null when {@code v} is not {@code 1}.
     * Keys are matched without regard to case; the first of a repeated key wins.
     */
    static Map<String, Object> record(List<String> strings) {
        var pairs = new LinkedHashMap<String, String>();
        for (var string : strings) {
            int equals = string.indexOf('=');
            if (equals <= 0) continue;
            pairs.putIfAbsent(string.substring(0, equals).toLowerCase(Locale.ROOT), string.substring(equals + 1));
        }
        if (!"1".equals(pairs.get("v"))) return null;
        var record = new LinkedHashMap<String, Object>();
        record.put("id", pairs.get("id"));
        record.put("session", pairs.get("s"));
        record.put("name", pairs.get("n"));
        if (pairs.containsKey("ver")) record.put("version", pairs.get("ver"));
        var services = new ArrayList<Object>();
        for (int i = 0; i < 8 && pairs.containsKey("p" + i); i++) {
            var value = pairs.get("p" + i);
            int space = value.indexOf(' ');
            var service = new LinkedHashMap<String, Object>();
            service.put("protocol", space < 0 ? value : value.substring(0, space));
            service.put("endpoint", space < 0 ? "" : value.substring(space + 1));
            var features = pairs.get("f" + i);
            if (features != null && !features.isEmpty()) service.put("features", List.of(features.split(",", -1)));
            services.add(service);
        }
        record.put("services", services);
        return record;
    }
}
