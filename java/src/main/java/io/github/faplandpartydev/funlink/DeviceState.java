// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Optional;
import java.util.OptionalDouble;

/**
 * The complete device state a player reported with {@code device_state}. Unknown fields are ignored and
 * missing ones get empty defaults.
 *
 * @param outputs the device outputs
 * @param axes every axis the player knows
 * @param playback what the player plays
 */
public record DeviceState(List<DeviceOutput> outputs, List<DeviceAxis> axes, Optional<PlaybackState> playback) {
    private static final int MAX_ITEMS = 64;

    /** Copies the lists and checks that no component is null. */
    public DeviceState {
        outputs = List.copyOf(outputs);
        axes = List.copyOf(axes);
        Objects.requireNonNull(playback, "playback");
    }

    /** Reads the {@code data} of a {@code device_state} command, or empty when it is not an object. */
    static Optional<DeviceState> parse(Object data) {
        if (!(data instanceof Map<?, ?> map)) return Optional.empty();
        var outputs = new ArrayList<DeviceOutput>();
        for (var item : list(map.get("outputs"))) {
            if (!(item instanceof Map<?, ?> output) || !(output.get("id") instanceof String id)) continue;
            var axes = new ArrayList<DeviceOutputAxis>();
            for (var entry : list(output.get("axes"))) {
                if (!(entry instanceof Map<?, ?> axis) || !(axis.get("axis") instanceof String name)) continue;
                axes.add(new DeviceOutputAxis(name, bool(axis.get("enabled")),
                        number(axis.get("minimum")).orElse(0), number(axis.get("maximum")).orElse(1)));
            }
            outputs.add(new DeviceOutput(id, text(output.get("kind")).orElse(""), text(output.get("detail")).orElse(""),
                    text(output.get("status")).orElse("disconnected"), text(output.get("error")), number(output.get("rate")), axes));
            if (outputs.size() == MAX_ITEMS) break;
        }
        var axes = new ArrayList<DeviceAxis>();
        for (var item : list(map.get("axes"))) {
            if (!(item instanceof Map<?, ?> axis) || !(axis.get("axis") instanceof String name)) continue;
            axes.add(new DeviceAxis(name, text(axis.get("name")).orElse(name), text(axis.get("script")),
                    text(axis.get("motionProvider")), text(axis.get("link")), bool(axis.get("syncing"))));
            if (axes.size() == MAX_ITEMS) break;
        }
        Optional<PlaybackState> playback = Optional.empty();
        if (map.get("playback") instanceof Map<?, ?> p) {
            playback = Optional.of(new PlaybackState(text(p.get("media")), bool(p.get("playing")),
                    number(p.get("position")).orElse(0), number(p.get("duration")), number(p.get("speed")).orElse(1)));
        }
        return Optional.of(new DeviceState(outputs, axes, playback));
    }

    private static List<?> list(Object value) {
        return value instanceof List<?> items ? items : List.of();
    }

    private static Optional<String> text(Object value) {
        return value instanceof String s ? Optional.of(s) : Optional.empty();
    }

    private static boolean bool(Object value) {
        return Boolean.TRUE.equals(value);
    }

    private static OptionalDouble number(Object value) {
        return value instanceof Number n ? OptionalDouble.of(n.doubleValue()) : OptionalDouble.empty();
    }
}
