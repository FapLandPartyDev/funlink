/* SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception */

/* Beacon datagrams, as they reach the shared port and the sender socket. */

#include "fuzz_common.h"

int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size);

int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size) {
  fuzz_start();
  funlink_peer_on_datagram(&fuzz_peer, FUNLINK_SOCKET_BEACON, 0xC0A80105u, 41000, data, size, 10);
  funlink_peer_on_datagram(&fuzz_peer, FUNLINK_SOCKET_SENDER, 0xC0A80106u, 41001, data, size, 20);
  funlink_peer_poll(&fuzz_peer, 200);
  (void)funlink_peer_hub(&fuzz_peer, 200);
  funlink_peer_stop(&fuzz_peer, 300);
  return 0;
}
