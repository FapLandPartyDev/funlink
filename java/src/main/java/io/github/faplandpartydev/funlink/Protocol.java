// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.List;
import java.util.Map;
import java.util.regex.Pattern;

/**
 * A service protocol, identified by its wire name. Constants cover the Funlink registry, and
 * {@link #custom(String, String)} names a protocol of your own. Strings never turn into protocols
 * by themselves, so a misspelled name cannot slip in.
 */
public final class Protocol {
    private static final Pattern WORD = Pattern.compile("[a-z0-9]+");
    private static final Pattern WORDS = Pattern.compile("[a-z0-9]+(?:-[a-z0-9]+)*");

    private final String name;

    private Protocol(String name) {
        this.name = name;
    }

    /** OpenFunscripter WebSocket API ({@code ws}, {@code wss}). */
    public static final Protocol OFS_WS = new Protocol("ofs-ws");
    /** OpenFunscripter WebSocket API with device state and range edits ({@code ws}, {@code wss}). */
    public static final Protocol OFS_WS_EXTENDED = new Protocol("ofs-ws-extended");
    /** Alias of {@link #OFS_WS_EXTENDED} that FapLand announces ({@code ws}, {@code wss}). */
    public static final Protocol OFS_WS_FAPLAND = new Protocol("ofs-ws-fapland");
    /** Buttplug protocol server, such as Intiface ({@code ws}, {@code wss}). */
    public static final Protocol BUTTPLUG_WS = new Protocol("buttplug-ws");
    /** VLC HTTP interface ({@code http}). */
    public static final Protocol VLC_HTTP = new Protocol("vlc-http");
    /** MPC-HC web interface ({@code http}). */
    public static final Protocol MPC_HTTP = new Protocol("mpc-http");
    /** Whirligig timecode server ({@code tcp}). */
    public static final Protocol WHIRLIGIG_TCP = new Protocol("whirligig-tcp");
    /** TCode device over WebSocket ({@code ws}, {@code wss}). */
    public static final Protocol TCODE_WS = new Protocol("tcode-ws");
    /** TCode device over TCP ({@code tcp}). */
    public static final Protocol TCODE_TCP = new Protocol("tcode-tcp");
    /** TCode device over UDP ({@code udp}). */
    public static final Protocol TCODE_UDP = new Protocol("tcode-udp");
    /** A game that expects an EDI server at the endpoint ({@code http}). */
    public static final Protocol EDI = new Protocol("edi");
    /** An mpv player's JSON IPC socket ({@code unix}). */
    public static final Protocol MPV_IPC = new Protocol("mpv-ipc");
    /** A TCode device on a serial port of this machine ({@code serial}). */
    public static final Protocol TCODE_SERIAL = new Protocol("tcode-serial");

    private static final Map<Protocol, List<String>> SCHEMES = Map.ofEntries(
            Map.entry(OFS_WS, List.of("ws", "wss")),
            Map.entry(OFS_WS_EXTENDED, List.of("ws", "wss")),
            Map.entry(OFS_WS_FAPLAND, List.of("ws", "wss")),
            Map.entry(BUTTPLUG_WS, List.of("ws", "wss")),
            Map.entry(VLC_HTTP, List.of("http")),
            Map.entry(MPC_HTTP, List.of("http")),
            Map.entry(WHIRLIGIG_TCP, List.of("tcp")),
            Map.entry(TCODE_WS, List.of("ws", "wss")),
            Map.entry(TCODE_TCP, List.of("tcp")),
            Map.entry(TCODE_UDP, List.of("udp")),
            Map.entry(EDI, List.of("http")),
            Map.entry(MPV_IPC, List.of("unix")),
            Map.entry(TCODE_SERIAL, List.of("serial")));

    /** Every registered protocol, in registry order. */
    public static final List<Protocol> REGISTERED = List.of(OFS_WS, OFS_WS_EXTENDED, OFS_WS_FAPLAND, BUTTPLUG_WS, VLC_HTTP, MPC_HTTP,
            WHIRLIGIG_TCP, TCODE_WS, TCODE_TCP, TCODE_UDP, EDI, MPV_IPC, TCODE_SERIAL);

    /**
     * Names an unregistered protocol {@code x-<vendor>-<name>}. Use it only for a protocol of your own
     * that the registry does not list; hubs only connect to it if they support the same name.
     *
     * <pre>{@code
     * var sync = Protocol.custom("acme", "sync-ws"); // x-acme-sync-ws
     * }</pre>
     *
     * @param vendor lowercase letters and digits, such as {@code acme}
     * @param name lowercase words joined by {@code -}, such as {@code sync-ws}
     * @return the protocol
     * @throws FunlinkException if a part has another form or the whole name exceeds 64 characters
     */
    public static Protocol custom(String vendor, String name) {
        if (vendor == null || !WORD.matcher(vendor).matches()) {
            throw new FunlinkException(ErrorCode.INVALID_ANNOUNCE, "vendor must be lowercase letters and digits");
        }
        if (name == null || !WORDS.matcher(name).matches()) {
            throw new FunlinkException(ErrorCode.INVALID_ANNOUNCE, "name must be lowercase words joined by -");
        }
        var protocol = "x-" + vendor + "-" + name;
        if (protocol.length() > 64) {
            throw new FunlinkException(ErrorCode.INVALID_ANNOUNCE, "a protocol name has at most 64 characters");
        }
        return new Protocol(protocol);
    }

    /** A protocol named by another app. Unknown names are kept, as the specification requires. */
    static Protocol fromWire(String name) {
        return REGISTERED.stream().filter(p -> p.name.equals(name)).findFirst().orElseGet(() -> new Protocol(name));
    }

    /** {@return whether the name has the form {@code x-<vendor>-<name>}} */
    boolean isCustom() {
        return name.startsWith("x-") && name.indexOf('-', 2) > 2 && !name.endsWith("-");
    }

    /** {@return the wire name, such as {@code ofs-ws}} */
    public String name() {
        return name;
    }

    /** {@return whether this protocol is in the Funlink registry} */
    public boolean isRegistered() {
        return SCHEMES.containsKey(this);
    }

    /** {@return the endpoint schemes of a registered protocol, or an empty list for others} */
    public List<String> schemes() {
        return SCHEMES.getOrDefault(this, List.of());
    }

    @Override
    public boolean equals(Object other) {
        return other instanceof Protocol protocol && protocol.name.equals(name);
    }

    @Override
    public int hashCode() {
        return name.hashCode();
    }

    @Override
    public String toString() {
        return name;
    }
}
