// SPDX-License-Identifier: LGPL-3.0-or-later

/** Funlink v1 peers and hubs. No dependencies beyond the JDK. */
module io.github.faplandpartydev.funlink {
    requires java.net.http;
    requires jdk.httpserver;

    exports io.github.faplandpartydev.funlink;
}
