/* SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception */

/*
 * Funlink for Arduino: announces a Wi-Fi device to Funlink hubs on the local network over
 * the Funlink beacon and DNS-SD, so that a player such as RustyFunPlayer offers to use it.
 *
 *   Funlink funlink;
 *   void setup() {
 *     // ... connect to Wi-Fi first ...
 *     funlink.addService("tcode-udp", 8000);
 *     funlink.begin("sr6-a41c", "SR6", "1.0.0");
 *   }
 *   void loop() { funlink.loop(); }
 *
 * Works with ESP32, ESP8266, Raspberry Pi Pico W and other boards with a WiFiUDP class that
 * has beginMulticast(). The built-in mDNS responder shares port 5353; do not run ESPmDNS
 * or another responder at the same time, or pass FUNLINK_TRANSPORT_BEACON to begin() and
 * register `_funlink._udp` with that responder yourself.
 */

#ifndef FUNLINK_ARDUINO_H
#define FUNLINK_ARDUINO_H

#include <Arduino.h>

#if defined(ARDUINO_ARCH_ESP8266)
#include <ESP8266WiFi.h>
#else /* ESP32, Raspberry Pi Pico W (arduino-pico), and most other Wi-Fi cores */
#include <WiFi.h>
#endif
#include <WiFiUdp.h>

#include "funlink_core.h"

/* Bytes for copies of the strings given to addService(), setExt() and begin(). */
#ifndef FUNLINK_ARDUINO_POOL
#define FUNLINK_ARDUINO_POOL 512
#endif

/* The receive buffer. Larger datagrams are dropped whole. */
#ifndef FUNLINK_ARDUINO_RX
#define FUNLINK_ARDUINO_RX 1460
#endif

/* Datagrams read from each socket per loop() call. */
#ifndef FUNLINK_ARDUINO_READS
#define FUNLINK_ARDUINO_READS 4
#endif

class Funlink {
 public:
  Funlink();

  /*
   * Adds a service on this device, such as addService("tcode-udp", 8000) or
   * addService("ofs-ws", 8080, "/ofs", "range,speed"). `scheme` is needed only for
   * x-<vendor>-<name> protocols. Strings are copied. Before or after begin(); after begin()
   * the new record is announced at once. Returns false and leaves the record unchanged when
   * the service is invalid or the string pool is full; lastError() says why.
   */
  bool addService(const char *protocol, uint16_t port, const char *path = nullptr,
                  const char *features = nullptr, const char *scheme = nullptr);

  /* Sets the beacon's `ext`: a JSON object with reverse domain keys, or nullptr. */
  bool setExt(const char *json);

  /*
   * Opens the sockets and starts announcing. Call it once Wi-Fi is connected, after at least
   * one addService(). `transports` is FUNLINK_TRANSPORT_ALL, _BEACON or _MDNS.
   */
  bool begin(const char *id, const char *name, const char *version = nullptr,
             unsigned transports = FUNLINK_TRANSPORT_ALL);

  /* Reads packets and runs timers. Call it from loop() at least every 10 ms or so. */
  void loop();

  /* Says bye and closes the sockets. begin() starts again with the same session. */
  void end();

  /* The name of a hub that is connected to this device, or nullptr. */
  const char *connectedHub() const;

  /* The most relevant hub heard in the last 15 s, a connected one first, or nullptr. */
  const funlink_hub *hub() const;

  /* This launch's session, 16 hexadecimal characters ("" before begin()). */
  const char *session() const;

  /* Why the last call returned false. */
  funlink_err lastError() const { return error_; }

 private:
  Funlink(const Funlink &);            /* not copyable: the peer points at itself */
  Funlink &operator=(const Funlink &);

  bool keep(const char *text, const char *current, const char **out);
  funlink_record record() const;
  bool apply();
  bool openSockets();
  void closeSockets();
  void readFrom(WiFiUDP &udp, funlink_socket socket);

  static int platformSend(void *context, funlink_socket socket, uint32_t address, uint16_t port,
                          const uint8_t *data, size_t length);
  static uint32_t platformRandom(void *context);
  static uint32_t platformAddress(void *context);

  funlink_peer peer_;
  WiFiUDP beacon_;
  WiFiUDP sender_;
  WiFiUDP mdns_;
  funlink_service services_[FUNLINK_MAX_SERVICES];
  size_t serviceCount_;
  const char *id_;
  const char *name_;
  const char *version_;
  const char *ext_;
  unsigned transports_;
  bool initialized_;
  bool running_;
  bool socketsOpen_;
  uint32_t address_;
  funlink_err error_;
  size_t poolUsed_;
  char pool_[FUNLINK_ARDUINO_POOL];
  uint8_t rx_[FUNLINK_ARDUINO_RX];
};

#endif /* FUNLINK_ARDUINO_H */
