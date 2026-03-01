/* SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception */

/* The Arduino wrapper of the Funlink core: WiFiUDP sockets, millis() and a hardware RNG. */

#include "Funlink.h"

#include <string.h>

#if defined(ARDUINO_ARCH_ESP32)
#include <esp_random.h>
#endif

namespace {

uint32_t toAddress(const IPAddress &ip) {
  return ((uint32_t)ip[0] << 24) | ((uint32_t)ip[1] << 16) | ((uint32_t)ip[2] << 8) | (uint32_t)ip[3];
}

IPAddress fromAddress(uint32_t address) {
  return IPAddress((uint8_t)(address >> 24), (uint8_t)(address >> 16), (uint8_t)(address >> 8), (uint8_t)address);
}

bool isIpv4(const IPAddress &ip) {
#if defined(ESP_ARDUINO_VERSION_MAJOR) && ESP_ARDUINO_VERSION_MAJOR >= 3
  return ip.type() == IPv4;
#else
  (void)ip;
  return true;
#endif
}

uint32_t currentAddress() { return WiFi.status() == WL_CONNECTED ? toAddress(WiFi.localIP()) : 0u; }

}  // namespace

Funlink::Funlink()
    : serviceCount_(0),
      id_(nullptr),
      name_(nullptr),
      version_(nullptr),
      ext_(nullptr),
      transports_(FUNLINK_TRANSPORT_ALL),
      initialized_(false),
      running_(false),
      socketsOpen_(false),
      address_(0),
      error_(FUNLINK_OK),
      poolUsed_(0) {
  memset(&peer_, 0, sizeof peer_);
  memset(services_, 0, sizeof services_);
}

bool Funlink::keep(const char *text, const char *current, const char **out) {
  size_t size;
  if (text == nullptr) {
    *out = nullptr;
    return true;
  }
  if (current != nullptr && strcmp(current, text) == 0) {
    *out = current; /* unchanged: no second copy */
    return true;
  }
  size = 0;
  while (size < sizeof pool_ && text[size] != '\0') size++;
  if (size >= sizeof pool_ - poolUsed_) {
    error_ = FUNLINK_ERR_TOO_LARGE; /* the pool is full: raise FUNLINK_ARDUINO_POOL */
    return false;
  }
  memcpy(pool_ + poolUsed_, text, size);
  pool_[poolUsed_ + size] = '\0';
  *out = pool_ + poolUsed_;
  poolUsed_ += size + 1;
  return true;
}

funlink_record Funlink::record() const {
  funlink_record r;
  memset(&r, 0, sizeof r);
  r.id = id_;
  r.name = name_;
  r.version = version_;
  r.services = services_;
  r.service_count = serviceCount_;
  r.ext = ext_;
  r.transports = transports_;
  return r;
}

/* Checks the record, and announces it when running. */
bool Funlink::apply() {
  funlink_record r = record();
  if (id_ == nullptr) { /* before begin(): check the services with a stand-in identity */
    r.id = "x";
    r.name = "x";
  }
  error_ = running_ ? funlink_peer_configure(&peer_, &r, millis()) : funlink_record_validate(&r);
  return error_ == FUNLINK_OK;
}

bool Funlink::addService(const char *protocol, uint16_t port, const char *path, const char *features,
                         const char *scheme) {
  size_t mark = poolUsed_;
  funlink_service service;
  memset(&service, 0, sizeof service);
  if (serviceCount_ >= FUNLINK_MAX_SERVICES) {
    error_ = FUNLINK_ERR_SERVICES;
    return false;
  }
  service.port = port;
  if (!keep(protocol, nullptr, &service.protocol) || !keep(scheme, nullptr, &service.scheme) ||
      !keep(path, nullptr, &service.path) || !keep(features, nullptr, &service.features)) {
    poolUsed_ = mark;
    return false;
  }
  services_[serviceCount_++] = service;
  if (!apply()) {
    serviceCount_--;
    poolUsed_ = mark;
    return false;
  }
  return true;
}

bool Funlink::setExt(const char *json) {
  size_t mark = poolUsed_;
  const char *previous = ext_;
  if (!keep(json, ext_, &ext_)) return false;
  if (!apply()) {
    ext_ = previous;
    poolUsed_ = mark;
    return false;
  }
  return true;
}

bool Funlink::begin(const char *id, const char *name, const char *version, unsigned transports) {
  size_t mark = poolUsed_;
  const char *previous[3] = {id_, name_, version_};
  unsigned previousTransports = transports_;
  funlink_record r;
  if (running_) {
    error_ = FUNLINK_ERR_STATE;
    return false;
  }
  if (!keep(id, id_, &id_) || !keep(name, name_, &name_) || !keep(version, version_, &version_)) {
    id_ = previous[0];
    name_ = previous[1];
    version_ = previous[2];
    poolUsed_ = mark;
    return false;
  }
  transports_ = transports;
  if (!initialized_) {
    funlink_platform platform;
    memset(&platform, 0, sizeof platform);
    platform.context = this;
    platform.send = platformSend;
    platform.random = platformRandom;
    platform.local_address = platformAddress;
    error_ = funlink_peer_init(&peer_, &platform);
    if (error_ != FUNLINK_OK) return false;
    initialized_ = true;
  }
  r = record();
  error_ = funlink_peer_configure(&peer_, &r, millis());
  if (error_ != FUNLINK_OK) {
    id_ = previous[0];
    name_ = previous[1];
    version_ = previous[2];
    transports_ = previousTransports;
    poolUsed_ = mark;
    return false;
  }
  address_ = currentAddress();
  if (!openSockets()) {
    error_ = FUNLINK_ERR_STATE; /* no Wi-Fi yet, or no free socket */
    return false;
  }
  error_ = funlink_peer_start(&peer_, millis());
  running_ = error_ == FUNLINK_OK;
  return running_;
}

bool Funlink::openSockets() {
  const IPAddress group(239, 255, 37, 20);
  const IPAddress mdnsGroup(224, 0, 0, 251);
  bool ok;
  int tries;
  closeSockets();
#if defined(ARDUINO_ARCH_ESP8266)
  ok = beacon_.beginMulticast(WiFi.localIP(), group, FUNLINK_LAN_PORT) != 0;
  if (ok && (transports_ & FUNLINK_TRANSPORT_MDNS) != 0) {
    ok = mdns_.beginMulticast(WiFi.localIP(), mdnsGroup, FUNLINK_MDNS_PORT) != 0;
  }
#else
  ok = beacon_.beginMulticast(group, FUNLINK_LAN_PORT) != 0;
  if (ok && (transports_ & FUNLINK_TRANSPORT_MDNS) != 0) ok = mdns_.beginMulticast(mdnsGroup, FUNLINK_MDNS_PORT) != 0;
#endif
  /* The sender takes a random port, so that hub answers reach this device and no other program. */
  for (tries = 0; ok && tries < 8; tries++) {
    if (sender_.begin((uint16_t)(49152u + platformRandom(this) % 16384u)) != 0) break;
  }
  ok = ok && tries < 8;
  if (!ok) closeSockets();
  socketsOpen_ = ok;
  return ok;
}

void Funlink::closeSockets() {
  beacon_.stop();
  sender_.stop();
  mdns_.stop();
  socketsOpen_ = false;
}

void Funlink::readFrom(WiFiUDP &udp, funlink_socket socket) {
  for (int i = 0; i < FUNLINK_ARDUINO_READS; i++) {
    int size = udp.parsePacket();
    if (size <= 0) return;
    /* Too large: skip it whole, never pass on a cut datagram. The next parsePacket() drops it. */
    if ((size_t)size > sizeof rx_) continue;
    if (udp.read(rx_, (size_t)size) != size) continue;
    IPAddress from = udp.remoteIP();
    if (!isIpv4(from)) continue;
    funlink_peer_on_datagram(&peer_, socket, toAddress(from), udp.remotePort(), rx_, (size_t)size, millis());
  }
}

void Funlink::loop() {
  if (!running_) return;
  uint32_t address = currentAddress();
  if (address != address_) {
    /* A new address after a reconnect: rejoin the groups and announce at once. */
    address_ = address;
    if (address != 0 && openSockets()) {
      funlink_record r = record();
      (void)funlink_peer_configure(&peer_, &r, millis());
    }
  }
  if (socketsOpen_) {
    readFrom(beacon_, FUNLINK_SOCKET_BEACON);
    readFrom(sender_, FUNLINK_SOCKET_SENDER);
    if ((transports_ & FUNLINK_TRANSPORT_MDNS) != 0) readFrom(mdns_, FUNLINK_SOCKET_MDNS);
  }
  funlink_peer_poll(&peer_, millis());
}

void Funlink::end() {
  if (!running_) return;
  funlink_peer_stop(&peer_, millis());
  closeSockets();
  running_ = false;
}

const char *Funlink::connectedHub() const {
  const funlink_hub *found = hub();
  return found != nullptr && found->state == FUNLINK_STATE_CONNECTED ? found->name : nullptr;
}

const funlink_hub *Funlink::hub() const { return running_ ? funlink_peer_hub(&peer_, millis()) : nullptr; }

const char *Funlink::session() const { return initialized_ ? funlink_peer_session(&peer_) : ""; }

int Funlink::platformSend(void *context, funlink_socket socket, uint32_t address, uint16_t port,
                          const uint8_t *data, size_t length) {
  Funlink *self = static_cast<Funlink *>(context);
  WiFiUDP &udp = socket == FUNLINK_SOCKET_MDNS ? self->mdns_ : socket == FUNLINK_SOCKET_SENDER ? self->sender_ : self->beacon_;
  int ok;
  if (!self->socketsOpen_) return -1;
#if defined(ARDUINO_ARCH_ESP8266)
  if ((address >> 28) == 0xEu) {
    ok = udp.beginPacketMulticast(fromAddress(address), port, WiFi.localIP(), socket == FUNLINK_SOCKET_MDNS ? 255 : 1);
  } else {
    ok = udp.beginPacket(fromAddress(address), port);
  }
#else
  ok = udp.beginPacket(fromAddress(address), port);
#endif
  if (!ok) return -1;
  if (udp.write(data, length) != length) {
    (void)udp.endPacket();
    return -1;
  }
  return udp.endPacket() ? 0 : -1;
}

uint32_t Funlink::platformRandom(void *context) {
  (void)context;
#if defined(ARDUINO_ARCH_ESP32)
  return esp_random();
#elif defined(ARDUINO_ARCH_ESP8266)
  return ESP.random();
#elif defined(ARDUINO_ARCH_RP2040)
  return rp2040.hwrand32();
#else
#warning "Funlink: no hardware random number generator known for this board; sessions use random() and micros()"
  return ((uint32_t)random(0x10000) << 16) ^ (uint32_t)random(0x10000) ^ (uint32_t)micros();
#endif
}

uint32_t Funlink::platformAddress(void *context) {
  (void)context;
  return currentAddress();
}
