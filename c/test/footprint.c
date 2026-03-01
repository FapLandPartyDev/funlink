/* SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception */

/* Prints the RAM the core needs: `make footprint`. */

#include <stdio.h>

#include "../src/funlink_core.h"

int main(void) {
  printf("sizeof(funlink_peer)          %zu bytes (FUNLINK_ENABLE_MDNS=%d)\n", sizeof(funlink_peer), FUNLINK_ENABLE_MDNS);
  printf("  beacon announce buffer      %zu\n", sizeof(((funlink_peer *)0)->beacon));
#if FUNLINK_ENABLE_MDNS
  printf("  mDNS response buffer        %zu\n", sizeof(((funlink_peer *)0)->mdns));
#endif
  printf("  answer slots                %zu (%d x %zu)\n", sizeof(((funlink_peer *)0)->answers), FUNLINK_ANSWER_SLOTS,
         sizeof(funlink_answer_slot));
  printf("  hubs                        %zu (%d x %zu)\n", sizeof(((funlink_peer *)0)->hubs), FUNLINK_MAX_HUBS,
         sizeof(funlink_hub));
  return 0;
}
