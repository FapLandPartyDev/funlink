/* SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception */

/* Shared setup of the libFuzzer harnesses: a started SR6 peer with session 1234abcd1234abcd. */

#ifndef FUZZ_COMMON_H
#define FUZZ_COMMON_H

#include <stdlib.h>
#include <string.h>

#include "../../src/funlink_internal.h"

static size_t fuzz_sent;

static int fuzz_send(void *context, funlink_socket socket, uint32_t address, uint16_t port,
                     const uint8_t *data, size_t length) {
  size_t i;
  unsigned sum = 0;
  (void)context;
  (void)address;
  if (port == 0 || length == 0 || length > FUNLINK_MDNS_MAX) abort();
  if (socket != FUNLINK_SOCKET_MDNS && length > FUNLINK_MAX_RECORD) abort();
  for (i = 0; i < length; i++) sum += data[i]; /* touch every byte for ASan */
  (void)sum;
  fuzz_sent++;
  return 0;
}

static uint32_t fuzz_random(void *context) {
  (void)context;
  return 0x1234ABCDu;
}

static uint32_t fuzz_local(void *context) {
  (void)context;
  return 0xC0A80142u;
}

static void fuzz_status(void *context, const funlink_hub *hub) {
  (void)context;
  if (strlen(hub->name) >= sizeof hub->name || strlen(hub->id) >= sizeof hub->id) abort();
}

static funlink_peer fuzz_peer;

static void fuzz_start(void) {
  static const funlink_service services[2] = {{"tcode-udp", NULL, 8000, NULL, "a,b"},
                                              {"ofs-ws", NULL, 8080, "/ofs", NULL}};
  funlink_platform platform;
  funlink_record record;
  memset(&platform, 0, sizeof platform);
  platform.send = fuzz_send;
  platform.random = fuzz_random;
  platform.local_address = fuzz_local;
  platform.on_status = fuzz_status;
  memset(&record, 0, sizeof record);
  record.id = "sr6-a41c";
  record.name = "SR6";
  record.version = "1.0.0";
  record.services = services;
  record.service_count = 2;
  record.ext = "{\"org.example\":1}";
  if (funlink_peer_init(&fuzz_peer, &platform) != FUNLINK_OK) abort();
  if (funlink_peer_configure(&fuzz_peer, &record, 0) != FUNLINK_OK) abort();
  if (funlink_peer_start(&fuzz_peer, 0) != FUNLINK_OK) abort();
}

#endif
