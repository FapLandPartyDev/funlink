// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Collection;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.TimeUnit;

/**
 * A script that the app generates while it runs, created by {@link OfsServer#liveScript(String, int)}. Push
 * actions a little ahead of the media time, about 100 to 250 ms, so players can move towards them. Close it to
 * remove the script. Methods may be called from any thread.
 *
 * <p>Pushed actions go out every 50 ms, or at {@link #flush()}: as {@code funscript_append} to players that
 * list the {@code funscript_append} feature, otherwise as the whole script with {@code funscript_change} at
 * most every 250 ms. {@link OfsServer#setScript}, {@link OfsServer#removeScript} and
 * {@link OfsServer#clearScripts} on the same name end the live script.
 */
public final class LiveScript implements AutoCloseable {
    /** The {@code device_hello} feature of players that accept {@code funscript_append}. */
    static final String APPEND_FEATURE = "funscript_append";
    static final int DEFAULT_MAX_ACTIONS = 8000;
    private static final int MAX_BATCH = 1000;
    private static final long FLUSH_MS = 50;
    private static final long RESEND_MS = 250;
    // Frame header included, so the payload stays well within the limit.
    private static final int MAX_MESSAGE = 256 * 1024;

    /**
     * One action in media time.
     *
     * @param at the time in milliseconds, at least 0
     * @param pos the position from 0 to 100
     */
    public record Action(long at, double pos) {
        /**
         * Checks the time and position.
         *
         * @throws FunlinkException with {@link ErrorCode#INVALID_ARGUMENT} if {@code at} is negative or
         *     {@code pos} is not from 0 to 100
         */
        public Action {
            if (at < 0) throw OfsServer.invalid("at must not be negative");
            if (!(pos >= 0 && pos <= 100)) throw OfsServer.invalid("pos must be from 0 to 100");
        }
    }

    private final OfsServer server;
    private final String name;
    private final int maxActions;

    // Guarded by server.
    private final ArrayDeque<Action> actions = new ArrayDeque<>();
    private final List<Action> pending = new ArrayList<>();
    private long lastAt = -1;
    private boolean ended;
    private boolean flushScheduled;
    private boolean resendScheduled;
    private long lastFull;

    LiveScript(OfsServer server, String name, int maxActions) {
        this.server = server;
        this.name = name;
        this.maxActions = maxActions;
        this.lastFull = System.nanoTime();
    }

    /** {@return the script name} */
    public String name() {
        return name;
    }

    /**
     * Adds one action.
     *
     * @param atMs the time in milliseconds, later than the previous action
     * @param pos the position from 0 to 100
     * @throws FunlinkException with {@link ErrorCode#INVALID_ARGUMENT} if the action is invalid, not later than
     *     the previous one, or the script has ended
     */
    public void push(long atMs, double pos) {
        pushAll(List.of(new Action(atMs, pos)));
    }

    /**
     * Adds actions, all or none.
     *
     * @param batch actions in increasing time, later than the previous action
     * @throws FunlinkException with {@link ErrorCode#INVALID_ARGUMENT} if an action is not later than the one
     *     before it, or the script has ended
     */
    public void pushAll(Collection<Action> batch) {
        var copy = List.copyOf(batch);
        synchronized (server) {
            checkOpen();
            long last = lastAt;
            for (var action : copy) {
                if (action.at() <= last) throw OfsServer.invalid("each action must be later than the previous one");
                last = action.at();
            }
            if (copy.isEmpty()) return;
            pending.addAll(copy);
            lastAt = last;
            if (!flushScheduled) {
                flushScheduled = true;
                server.later(() -> {
                    flushScheduled = false;
                    send();
                }, FLUSH_MS);
            }
        }
    }

    /** Sends pushed actions now instead of at the next 50 ms tick. Whole-script resends stay throttled. */
    public void flush() {
        synchronized (server) {
            send();
        }
    }

    /**
     * Drops all actions and sends the empty script to every player, which resets it. The next action may start
     * at any time.
     *
     * @throws FunlinkException with {@link ErrorCode#INVALID_ARGUMENT} if the script has ended
     */
    public void clear() {
        synchronized (server) {
            checkOpen();
            actions.clear();
            pending.clear();
            lastAt = -1;
            lastFull = System.nanoTime();
            server.sendLive(fullFrame(), null);
        }
    }

    /** Removes the script from every player with {@code funscript_remove}. Calling it again does nothing. */
    public void remove() {
        synchronized (server) {
            if (!ended) server.removeLive(this);
        }
    }

    /** Same as {@link #remove()}. */
    @Override
    public void close() {
        remove();
    }

    private void checkOpen() {
        if (ended) throw OfsServer.invalid("the live script " + name + " has ended");
    }

    /** Ends the script without messages. Called with the server locked. */
    void end() {
        ended = true;
        pending.clear();
    }

    /**
     * {@return the kept script as {@code funscript_change}, with only the newest actions that fit in 256 KiB}
     * Called with the server locked.
     */
    byte[] fullFrame() {
        var all = new ArrayList<>(actions);
        var frame = fullFrame(all);
        if (frame.length <= MAX_MESSAGE) return frame;
        // Finds how many of the newest actions fit.
        int low = 0;
        int high = all.size();
        while (low < high) {
            int mid = (low + high + 1) >>> 1;
            if (fullFrame(all.subList(all.size() - mid, all.size())).length <= MAX_MESSAGE) low = mid;
            else high = mid - 1;
        }
        return fullFrame(all.subList(all.size() - low, all.size()));
    }

    private byte[] fullFrame(List<Action> kept) {
        var list = new ArrayList<Object>(kept.size());
        for (var action : kept) list.add(json(action));
        var funscript = new LinkedHashMap<String, Object>();
        funscript.put("version", "1.0");
        funscript.put("inverted", false);
        funscript.put("range", 100L);
        funscript.put("actions", list);
        var data = new LinkedHashMap<String, Object>();
        data.put("name", name);
        data.put("funscript", funscript);
        return OfsServer.event("funscript_change", data);
    }

    private static Map<String, Object> json(Action action) {
        var map = new LinkedHashMap<String, Object>();
        map.put("at", action.at());
        map.put("pos", action.pos());
        return map;
    }

    private void send() {
        if (ended || pending.isEmpty()) return;
        var fresh = List.copyOf(pending);
        pending.clear();
        actions.addAll(fresh);
        while (actions.size() > maxActions) actions.pollFirst();
        for (int from = 0; from < fresh.size(); from += MAX_BATCH) {
            var chunk = new ArrayList<Object>();
            for (var action : fresh.subList(from, Math.min(fresh.size(), from + MAX_BATCH))) chunk.add(json(action));
            var data = new LinkedHashMap<String, Object>();
            data.put("name", name);
            data.put("actions", chunk);
            server.sendLive(OfsServer.event("funscript_append", data), true);
        }
        resend();
    }

    /** Sends the whole script to players without appends, at most every 250 ms. */
    private void resend() {
        if (resendScheduled || !server.hasPlainPlayers()) return;
        long wait = RESEND_MS - TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - lastFull);
        if (wait <= 0) {
            lastFull = System.nanoTime();
            server.sendLive(fullFrame(), false);
            return;
        }
        resendScheduled = true;
        server.later(() -> {
            resendScheduled = false;
            if (ended) return;
            lastFull = System.nanoTime();
            server.sendLive(fullFrame(), false);
        }, wait);
    }
}
