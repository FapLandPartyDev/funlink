// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

import java.util.Locale;

/** Why a Funlink operation failed. Hubs send the lowercase wire value with the HTTP status. */
public enum ErrorCode {
    /** The record does not follow the specification (400). */
    INVALID_ANNOUNCE(400),
    /** The {@code Host} or {@code Origin} header, or the sending user, was rejected (403). */
    FORBIDDEN(403),
    /** Unknown path (404). */
    NOT_FOUND(404),
    /** The body exceeds 96 KiB (413). */
    TOO_LARGE(413),
    /** Announces of one ID less than 200 ms apart, or more than 64 peers (429). */
    RATE_LIMITED(429),
    /** Every Funlink port is taken, so the hub could not start, or an OFS server found no free port. */
    NO_PORT(500),
    /** A library call got an invalid argument, such as a non-finite number. Hubs never send it. */
    INVALID_ARGUMENT(400);

    private final int status;

    ErrorCode(int status) {
        this.status = status;
    }

    /** {@return the HTTP status a hub answers with} */
    public int status() {
        return status;
    }

    /** {@return the wire value, such as {@code invalid_announce}} */
    public String wire() {
        return name().toLowerCase(Locale.ROOT);
    }
}
