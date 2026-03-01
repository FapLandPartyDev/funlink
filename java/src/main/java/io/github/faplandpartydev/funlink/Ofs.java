// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.nio.charset.StandardCharsets;
import java.util.Objects;
import java.util.function.Consumer;

/**
 * Entry point for apps that serve scripts to a device player such as RustyFunPlayer: an OpenFunscripter
 * WebSocket server that speaks {@code ofs-ws-extended} and announces itself over Funlink.
 */
public final class Ofs {
    private Ofs() {}

    /**
     * Starts an OFS WebSocket server on {@code 127.0.0.1}.
     *
     * <pre>{@code
     * try (var ofs = Ofs.serve(OfsOptions.of("My Game").withId("my-game"), event -> {
     *     if (event instanceof OfsEvent.Devices devices) show(devices.state());
     * })) {
     *     ofs.setMedia("/videos/round.mp4");
     *     ofs.setScript("round.funscript", funscript);
     *     ofs.setPlaying(true);
     * }
     * }</pre>
     *
     * @param options how the server presents itself and where it listens
     * @param onEvent called on a background thread, one event at a time, when players connect, report their
     *     devices, send commands or leave
     * @return the running server; close it on exit
     * @throws FunlinkException with {@link ErrorCode#INVALID_ARGUMENT} if the options are invalid, for example
     *     without an ID, or with {@link ErrorCode#NO_PORT} if no port is free
     * @throws java.io.UncheckedIOException if the port cannot be bound
     */
    public static OfsServer serve(OfsOptions options, Consumer<OfsEvent> onEvent) {
        return new OfsServer(options, Objects.requireNonNull(onEvent, "onEvent"));
    }

    /**
     * The port a server with this ID binds by default: {@code 20000 + FNV-1a-32(UTF-8 bytes of id) mod 10000}.
     * When it is taken, the server tries the next ports, wrapping from 29999 to 20000, at most 100 in all. Apps
     * may show it before starting.
     *
     * @param id the Funlink ID
     * @return a port from 20000 to 29999
     */
    public static int defaultPort(String id) {
        int hash = 0x811C9DC5;
        for (byte b : id.getBytes(StandardCharsets.UTF_8)) {
            hash ^= b & 0xff;
            hash *= 0x01000193;
        }
        return 20000 + (int) (Integer.toUnsignedLong(hash) % 10000);
    }

    /**
     * Starts an OFS WebSocket server on {@code 127.0.0.1} without event callbacks.
     *
     * @param options how the server presents itself and where it listens
     * @return the running server; close it on exit
     * @throws FunlinkException with {@link ErrorCode#INVALID_ARGUMENT} if the options are invalid, for example
     *     without an ID, or with {@link ErrorCode#NO_PORT} if no port is free
     * @throws java.io.UncheckedIOException if the port cannot be bound
     */
    public static OfsServer serve(OfsOptions options) {
        return new OfsServer(options, null);
    }
}
