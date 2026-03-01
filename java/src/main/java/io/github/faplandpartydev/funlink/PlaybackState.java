// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.Objects;
import java.util.Optional;
import java.util.OptionalDouble;

/**
 * What a player plays, from {@code device_state}.
 *
 * @param media the media
 * @param playing whether it plays
 * @param position the position in seconds
 * @param duration the duration in seconds
 * @param speed the playback speed
 */
public record PlaybackState(
        Optional<String> media, boolean playing, double position, OptionalDouble duration, double speed) {
    /** Checks that no component is null. */
    public PlaybackState {
        Objects.requireNonNull(media, "media");
        Objects.requireNonNull(duration, "duration");
    }
}
