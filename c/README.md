# Funlink for microcontrollers (C and Arduino)

Announces a Wi-Fi device, such as a TCode stroker that takes commands over UDP, to
[Funlink](../SPEC.md) hubs on the local network. A hub with local network discovery turned
on, such as RustyFunPlayer, then offers to use the device.

This is the peer side of the spec's [Local network](../SPEC.md#local-network) section:

- **Beacon**: the record as JSON on UDP port 37420, sent to `239.255.37.20` and
  `255.255.255.255` at start and every 5 seconds, answers to hub `query` datagrams
  (unicast, 20 to 120 ms later, at most once a second per address), `bye` on stop, and
  hub `status` datagrams read into "connected to <hub>".
- **DNS-SD** over multicast DNS: `_funlink._udp.local` with the record in TXT, announced at
  start, 1 second later and on change, answers to queries, and a goodbye with TTL 0 on stop.
  The responder can be left out at build time (`FUNLINK_ENABLE_MDNS=0`) or at run time,
  for example to use ESPmDNS instead.

It is a portable C99 core (`src/funlink_core.h`) with an Arduino wrapper (`src/Funlink.h`)
for ESP32, ESP8266, Raspberry Pi Pico W and other boards whose `WiFiUDP` has
`beginMulticast()`. It replaces the hand-written sketch of the
[Wi-Fi device guide](../website/src/guides/wifi-device.md).

## Install

Every [release](https://github.com/FapLandPartyDev/funlink/releases) carries
`Funlink-arduino-<version>.zip`: add it in the Arduino IDE with
*Sketch > Include Library > Add .ZIP Library*, install it with
`arduino-cli lib install --zip-path`, or put its URL in PlatformIO's `lib_deps`.

From a checkout instead:

**Arduino IDE.** Make a zip whose top folder is named `Funlink`, then use
*Sketch > Include Library > Add .ZIP Library*:

```sh
cd funlink && cp -r c /tmp/Funlink && (cd /tmp && zip -r Funlink.zip Funlink -x 'Funlink/build/*')
```

**arduino-cli.** Install that zip with `arduino-cli lib install --zip-path /tmp/Funlink.zip`
(after `arduino-cli config set library.enable_unsafe_install true`), or point a single build
at the folder: `arduino-cli compile -b esp32:esp32:esp32 --library path/to/funlink/c MySketch`.

**PlatformIO.** Copy or symlink this folder to `lib/Funlink` in your project, or add
`lib_deps = symlink://path/to/funlink/c` to `platformio.ini`. PlatformIO reads
`library.properties`.

**Other C projects.** Add `src/funlink_core.c`, `src/funlink_json.c` and `src/funlink_dns.c`
to the build and include `funlink_core.h`. Leave out `FunlinkArduino.cpp`.

## Arduino usage

```cpp
#include <Funlink.h>

Funlink funlink;

void setup() {
  // ... connect to Wi-Fi first; WiFi.setSleep(false) on ESP32 so multicast arrives ...
  funlink.addService("tcode-udp", 8000);                      // udp://0.0.0.0:8000
  funlink.addService("ofs-ws", 8080, "/ofs", "range,speed");  // optional path and features
  if (!funlink.begin("sr6-a41c", "SR6", "1.0.0")) {
    Serial.println(funlink_strerror(funlink.lastError()));
  }
}

void loop() {
  funlink.loop();                       // call at least every 10 ms or so
  if (const char *hub = funlink.connectedHub()) { /* "connected to <hub>" */ }
}
```

See [`examples/TCodeUdpDevice`](examples/TCodeUdpDevice/TCodeUdpDevice.ino) for a whole sketch.

| Method | Does |
| --- | --- |
| `addService(protocol, port, path = nullptr, features = nullptr, scheme = nullptr)` | Adds a service. `features` is a comma-separated list. `scheme` is only needed for `x-<vendor>-<name>` protocols. Before or after `begin()`. |
| `setExt(json)` | Sets `ext`, a JSON object with reverse domain keys, sent over the beacon only. |
| `begin(id, name, version = nullptr, transports = FUNLINK_TRANSPORT_ALL)` | Opens the sockets and announces. `FUNLINK_TRANSPORT_BEACON` skips the mDNS responder. |
| `loop()` | Reads packets, runs timers, rejoins the groups after a Wi-Fi reconnect. |
| `end()` | Sends `bye` and the mDNS goodbye, closes the sockets. |
| `connectedHub()` | The name of a hub connected to the device, or `nullptr`. |
| `hub()` | The most relevant hub (`funlink_hub`: name, id, address, state), or `nullptr`. |
| `session()`, `lastError()` | The session; why the last call returned `false`. |

The wrapper copies every string into a pool of `FUNLINK_ARDUINO_POOL` (512) bytes, so
`String` temporaries are fine. It uses three `WiFiUDP` sockets: port 37420 joined to the
beacon group, port 5353 joined to `224.0.0.251`, and a random port from 49152 up for sending,
which also receives hub answers.

Do not run ESPmDNS or another mDNS responder together with the built-in one, since both want
port 5353. To keep ESPmDNS, pass `FUNLINK_TRANSPORT_BEACON` and register `_funlink._udp` with
the TXT keys of the spec yourself.

## C usage

```c
#include "funlink_core.h"

static funlink_peer peer;   /* about 3.3 KB: keep it static, not on a small stack */

static int send(void *ctx, funlink_socket sock, uint32_t ip, uint16_t port, const uint8_t *data, size_t len);
static uint32_t random32(void *ctx);
static uint32_t my_ip(void *ctx);                       /* for the mDNS A record */
static void on_status(void *ctx, const funlink_hub *hub);

void start(void) {
  funlink_platform platform = {0};
  funlink_service service = {"tcode-udp", NULL, 8000, NULL, NULL};
  funlink_record record = {0};
  platform.send = send;
  platform.random = random32;
  platform.local_address = my_ip;
  platform.on_status = on_status;
  record.id = "sr6-a41c";
  record.name = "SR6";
  record.services = &service;
  record.service_count = 1;
  funlink_peer_init(&peer, &platform);
  if (funlink_peer_configure(&peer, &record, millis()) == FUNLINK_OK) funlink_peer_start(&peer, millis());
}

/* For every datagram on the three sockets; drop datagrams that did not fit your buffer. */
funlink_peer_on_datagram(&peer, FUNLINK_SOCKET_BEACON, from_ip, from_port, data, length, millis());
/* Often, for the timers: */
funlink_peer_poll(&peer, millis());
/* On exit: */
funlink_peer_stop(&peer, millis());
```

Addresses are `uint32_t` in host order (`192.168.1.2` is `0xC0A80102`). `send` gets the
socket to send from: `FUNLINK_SOCKET_SENDER` for beacon datagrams and `FUNLINK_SOCKET_MDNS`
for multicast DNS, whose responses must come from port 5353. Multicast should go out of the
interface the device is on. `test/posix_peer.c` is a complete Linux host.

`funlink_peer_configure()` validates the whole record first and returns an error code without
changing anything when it breaks a rule; while running, a changed record is announced at
once (and the old DNS-SD instance withdrawn when the name changes). `funlink_record_validate()`
checks a record without a peer. The checks follow the spec: `id` 1 to 64 of `A-Z a-z 0-9 . _ -`;
`name` 1 to 64 characters and `version` up to 32, valid UTF-8; 1 to 8 services; registered
protocols with their schemes, or `x-<vendor>-<name>` with a scheme; no `unix` or `serial`
services; port 1 to 65535; a path of URL characters starting with `/`; up to 16 features of 1 to
64 characters (comma-separated in the API, so a feature can never contain a comma); `ext` a
JSON object with reverse domain keys; each TXT string at most 255 bytes and the TXT data and
the beacon datagram at most 1200 bytes each. Endpoints are always written with host `0.0.0.0`.

Compile-time settings, all in `funlink_core.h`: `FUNLINK_ENABLE_MDNS`,
`FUNLINK_MAX_SERVICES` (8), `FUNLINK_ANSWER_SLOTS` (8 sources answered per second),
`FUNLINK_MAX_HUBS` (2), `FUNLINK_HUB_NAME_BYTES` (96), `FUNLINK_HUB_ID_BYTES` (48) and
`FUNLINK_JSON_MAX_DEPTH` (16).

## Memory footprint

Measured on 2026-12-03 with the default settings.

| | 32-bit (Xtensa GCC) | 64-bit host |
| --- | --- | --- |
| `sizeof(funlink_peer)` | 3256 B | 3312 B |
| ... with `FUNLINK_ENABLE_MDNS=0` | 1784 B | 1816 B |

The peer holds the encoded beacon `announce` (1200 B), the encoded mDNS response without its A
record (1387 B), 8 answer slots (128 B) and 2 hubs (320 B). Stack use stays small: the largest
local buffers are 255 B (a DNS name) and 160 B (the `bye` datagram).

The Arduino `Funlink` object adds the string pool (512 B), the receive buffer
(`FUNLINK_ARDUINO_RX`, 1460 B) and three `WiFiUDP` objects. Against the same sketch without
Funlink, the `TCodeUdpDevice` example grows by:

| Board (core) | Flash | RAM |
| --- | --- | --- |
| ESP32 (esp32 4.0.0) | +13.9 KB | +5.7 KB |
| ESP8266 (esp8266 3.1.2) | +13.6 KB | +7.2 KB, of which 1.6 KB are constants, which the ESP8266 keeps in RAM |
| Raspberry Pi Pico W (rp2040 6.4.0) | +12.8 KB | +5.6 KB |

Object code of the core alone at `-Os`: 13.2 KB for the ESP8266 (Xtensa), 15.9 KB on x86-64.

## Safety

The core parses packets from anyone on the network on devices without memory protection, so:

- No `malloc`, recursion, VLAs, stdio or global mutable state. All state is in the caller's
  `funlink_peer`; constant tables are `static const`.
- Every write goes through a bounded writer that checks the remaining capacity and fails
  closed: a write that does not fit writes nothing and marks the result failed. Records are
  measured completely before anything is written, so a failed configure changes nothing.
- The DNS reader checks every length against the end of the packet, follows at most 16
  compression pointers, accepts only pointers that point strictly backwards and past the
  header (which rules out loops), rejects the reserved label types and names over 255 bytes,
  and handles at most 32 questions per packet whatever `qdcount` says. Answer sections are
  never parsed.
- The JSON reader is a strict, non-recursive RFC 8259 scanner with a fixed nesting limit:
  it rejects malformed input, invalid UTF-8 (overlongs, surrogates, over U+10FFFF), lone
  surrogate escapes and trailing data, and ignores unknown fields. Beacon datagrams over 1200
  bytes are dropped before parsing.
- Hostile traffic cannot make the device send more than it otherwise would: query answers are
  rate limited per source address, and when all answer slots are busy further queries are
  dropped, not queued. mDNS answers go out at most once a second (RFC 6762). Packets from
  addresses outside loopback, private IPv4 and link-local are ignored.
- Hub names and ids from `status` are cut to fixed buffers at a UTF-8 character boundary
  and always NUL-terminated.

The services you announce listen on the network, so anyone there can connect to them; keep
such devices on a network you trust and do not forward their ports.

## Testing

`make test sanitize fuzz lint` on a host with gcc, clang (with libFuzzer), cppcheck and
clang-tidy; on NixOS, `nix shell nixpkgs#gcc nixpkgs#clang nixpkgs#cppcheck nixpkgs#clang-tools nixpkgs#gnumake`.

- `test`: every core file with `-std=c99 -Wall -Wextra -Wpedantic -Wconversion -Wshadow -Werror`
  under gcc and clang, with and without mDNS, then the unit tests (`test/test_funlink.c`).
- `sanitize`: the unit tests under AddressSanitizer + UndefinedBehaviorSanitizer (gcc and
  clang) and MemorySanitizer.
- `fuzz`: libFuzzer harnesses for beacon datagrams on both beacon sockets, mDNS packets, the
  DNS name reader and the JSON reader, `FUZZ_SECONDS` each, from the seeds in `test/corpus`
  (`node test/corpus/make-seeds.mjs` rewrites them). `replay-msan` replays the corpora under
  MemorySanitizer.
- `lint`: cppcheck (`warning,style,portability`) and clang-tidy (`bugprone-*`, `cert-*`,
  `clang-analyzer-*`).
- `interop`: `build/funlink-peer` against the TypeScript hub in `../typescript` on each
  transport; `make interop INTEROP=--real` uses ports 37420 and 5353 and also checks the TXT
  record with `avahi-browse -rpt _funlink._udp`.

## License

LGPL-3.0-or-later with the LGPL-3.0 linking exception
(`LGPL-3.0-or-later WITH LGPL-3.0-linking-exception`): see [COPYING.LESSER](COPYING.LESSER),
[COPYING](COPYING) and [LICENSE-EXCEPTION](LICENSE-EXCEPTION).

The exception is there for firmware, which is linked statically into one image that users
usually cannot relink. You may ship firmware that links this library statically or
dynamically under the terms of your choice, without providing object files for relinking
or installation information (sections 4d and 4e of the LGPL). Changes to the library
itself stay under the LGPL.
