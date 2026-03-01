/* SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception */

/* Multicast DNS packets, as they reach port 5353. */

#include "fuzz_common.h"

int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size);

int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size) {
  fuzz_start();
  funlink_peer_on_datagram(&fuzz_peer, FUNLINK_SOCKET_MDNS, 0xC0A80105u, 5353, data, size, 1500);
  funlink_peer_poll(&fuzz_peer, 2700);
  funlink_peer_stop(&fuzz_peer, 3000);
  return 0;
}
