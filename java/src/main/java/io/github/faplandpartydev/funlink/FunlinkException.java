// SPDX-License-Identifier: LGPL-3.0-or-later

package io.github.faplandpartydev.funlink;

/** A Funlink rule was broken, or a hub could not start. */
public final class FunlinkException extends RuntimeException {
    private static final long serialVersionUID = 1L;

    /** The reason. */
    private final ErrorCode code;

    /**
     * Creates an exception.
     *
     * @param code the reason
     * @param message what went wrong
     */
    public FunlinkException(ErrorCode code, String message) {
        super(message);
        this.code = code;
    }

    /** {@return the reason} */
    public ErrorCode code() {
        return code;
    }
}
