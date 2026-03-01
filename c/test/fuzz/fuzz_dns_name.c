/* SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception */

/* The DNS name reader on its own: the first byte picks the start offset. */

#include <stdlib.h>

#include "../../src/funlink_internal.h"

int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size);

int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size) {
  uint8_t out[FL_DNS_MAX_NAME];
  size_t offset, length = 0, k, at;
  if (size < 1) return 0;
  offset = data[0];
  data++;
  size--;
  at = offset;
  if (fl_dns_read_name(data, size, &at, out, &length) == 0) {
    /* well formed: within bounds, ends with the root label, labels add up */
    if (length == 0 || length > FL_DNS_MAX_NAME || at > size || at <= offset) abort();
    if (out[length - 1] != 0) abort();
    for (k = 0; out[k] != 0; k += (size_t)out[k] + 1u) {
      if (out[k] > 63 || k + out[k] + 1u >= length) abort();
    }
    if (k != length - 1) abort();
  }
  return 0;
}
