// SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception
//
// A TCode device that takes commands over UDP and announces itself to Funlink hubs on the
// local network, such as RustyFunPlayer with "Find apps and devices on the local network" on.
// Works on ESP32 and ESP8266; replace the Wi-Fi credentials and the TCode handling.

#include <Funlink.h>

const char *WIFI_SSID = "your-network";
const char *WIFI_PASSWORD = "your-password";  // gitleaks:allow (placeholder)
const uint16_t TCODE_PORT = 8000;  // where the device takes TCode over UDP

Funlink funlink;
WiFiUDP tcode;
char id[32];
const char *lastHub = nullptr;

void setup() {
  Serial.begin(115200);
  WiFi.mode(WIFI_STA);
  WiFi.begin(WIFI_SSID, WIFI_PASSWORD);
  while (WiFi.status() != WL_CONNECTED) delay(100);
#if defined(ARDUINO_ARCH_ESP32)
  WiFi.setSleep(false);  // modem sleep misses multicast queries
#elif defined(ARDUINO_ARCH_ESP8266)
  WiFi.setSleepMode(WIFI_NONE_SLEEP);
#endif

  // A stable id from the MAC address; the session changes at every boot by itself.
  uint8_t mac[6];
  WiFi.macAddress(mac);
  snprintf(id, sizeof id, "sr6-%02x%02x%02x", mac[3], mac[4], mac[5]);

  tcode.begin(TCODE_PORT);
  if (!funlink.addService("tcode-udp", TCODE_PORT) || !funlink.begin(id, "SR6", "1.0.0")) {
    Serial.printf("funlink: %s\n", funlink_strerror(funlink.lastError()));
    return;
  }
  Serial.printf("announcing %s, session %s\n", id, funlink.session());
}

void loop() {
  funlink.loop();

  const char *hub = funlink.connectedHub();
  if ((hub == nullptr) != (lastHub == nullptr)) {
    if (hub != nullptr) Serial.printf("connected to %s\n", hub);
    else Serial.println("no hub connected");
  }
  lastHub = hub;

  int size = tcode.parsePacket();
  if (size > 0) {
    char command[256];
    int length = tcode.read((uint8_t *)command, sizeof command - 1);
    command[length > 0 ? length : 0] = '\0';
    // ... drive the motors with the TCode in `command` ...
    Serial.print(command);
  }
}
