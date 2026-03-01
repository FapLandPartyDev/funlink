// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.List;
import java.util.Objects;
import java.util.function.Consumer;
import java.util.stream.IntStream;

/**
 * Entry point: announce an app to the hubs on this machine, or start a hub that finds such apps.
 *
 * <p>Both roles use the ports {@link #DEFAULT_PORTS}. The system property {@code funlink.port}, or else the
 * environment variable {@code FUNLINK_PORT}, replaces them with one port, for tests and unusual setups.
 */
public final class Funlink {
    /** Ports a hub may bind, in order. */
    public static final List<Integer> DEFAULT_PORTS = IntStream.rangeClosed(37420, 37429).boxed().toList();

    private Funlink() {}

    /**
     * Announces an app to every Funlink hub on this machine, now and every 5 seconds.
     *
     * <pre>{@code
     * try (var peer = Funlink.announce(Announcement.of("my-player", "My Player",
     *         Service.of(Protocol.OFS_WS, "ws://127.0.0.1:8080/ofs")))) {
     *     // ...
     * }
     * }</pre>
     *
     * @param announcement what to announce
     * @return the running announcement; close it on exit to say goodbye
     * @throws FunlinkException if the announcement breaks a Funlink rule
     */
    public static Announcer announce(Announcement announcement) {
        return new Announcer(announcement, null);
    }

    /**
     * Announces an app and reports the hubs that know it.
     *
     * @param announcement what to announce
     * @param onHubs called on a background thread whenever the hubs that answered, or their answers, change
     * @return the running announcement; close it on exit to say goodbye
     * @throws FunlinkException if the announcement breaks a Funlink rule
     */
    public static Announcer announce(Announcement announcement, Consumer<List<HubStatus>> onHubs) {
        return new Announcer(announcement, Objects.requireNonNull(onHubs, "onHubs"));
    }

    /**
     * Configures an announcement before starting it, for options such as announcing on the local network.
     *
     * <pre>{@code
     * try (var peer = Funlink.announcer(announcement).lan(true).start()) {
     *     // ...
     * }
     * }</pre>
     *
     * @param announcement what to announce
     * @return a builder; {@link Announcer.Builder#start()} starts announcing
     */
    public static Announcer.Builder announcer(Announcement announcement) {
        return new Announcer.Builder(announcement);
    }

    /**
     * Starts a hub on the first free Funlink port.
     *
     * <pre>{@code
     * try (var hub = Funlink.hub(HubOptions.of("My Player", Protocol.BUTTPLUG_WS), event -> {
     *     if (event instanceof HubEvent.Found found) System.out.println(found.peer().name());
     * })) {
     *     // ...
     * }
     * }</pre>
     *
     * @param options how the hub presents itself and what it accepts
     * @param onEvent called on a background thread for every peer that appears, changes or leaves
     * @return the running hub
     * @throws FunlinkException with {@link ErrorCode#NO_PORT} if every port is taken
     */
    public static Hub hub(HubOptions options, Consumer<HubEvent> onEvent) {
        return new Hub(options, Objects.requireNonNull(onEvent, "onEvent"));
    }

    /** Runs a user callback. Its exceptions go to the thread's handler instead of stopping the library. */
    static void call(Runnable callback) {
        try {
            callback.run();
        } catch (RuntimeException | Error e) {
            var thread = Thread.currentThread();
            thread.getUncaughtExceptionHandler().uncaughtException(thread, e);
        }
    }
}
