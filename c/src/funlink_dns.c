/* SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception */

/* DNS name reading for the multicast DNS responder of the Funlink core (RFC 1035, 6762). */

#include <string.h>

#include "funlink_internal.h"

#define DNS_HEADER 12u

const uint8_t fl_service_name[21] = {8, '_', 'f', 'u', 'n', 'l', 'i', 'n', 'k', 4, '_', 'u',
                                     'd', 'p', 5, 'l', 'o', 'c', 'a', 'l', 0};

int fl_dns_read_name(const uint8_t *packet, size_t length, size_t *offset,
                     uint8_t out[FL_DNS_MAX_NAME], size_t *out_length) {
  size_t at = *offset;
  size_t written = 0;
  unsigned hops = 0;
  int jumped = 0;
  for (;;) {
    uint8_t size;
    if (at >= length) return -1;
    size = packet[at];
    if ((size & 0xC0u) == 0xC0u) {
      size_t target;
      if (length - at < 2u) return -1;
      target = ((size_t)(size & 0x3Fu) << 8) | packet[at + 1u];
      /* Only backwards, and never into the header: this alone rules out loops. */
      if (target >= at || target < DNS_HEADER) return -1;
      if (++hops > FL_DNS_MAX_HOPS) return -1;
      if (!jumped) *offset = at + 2u;
      jumped = 1;
      at = target;
      continue;
    }
    if ((size & 0xC0u) != 0u) return -1; /* the 0x40 and 0x80 label types are obsolete */
    if (size == 0u) {
      if (written >= FL_DNS_MAX_NAME) return -1;
      out[written++] = 0;
      if (!jumped) *offset = at + 1u;
      *out_length = written;
      return 0;
    }
    /* The label, its length byte and at least the final zero must fit in 255 bytes. */
    if (length - at - 1u < size) return -1;
    if (FL_DNS_MAX_NAME - written < (size_t)size + 2u) return -1;
    memcpy(out + written, packet + at, (size_t)size + 1u);
    written += (size_t)size + 1u;
    at += (size_t)size + 1u;
  }
}

static uint8_t ascii_lower(uint8_t c) { return (c >= 'A' && c <= 'Z') ? (uint8_t)(c + 32u) : c; }

int fl_dns_name_equal(const uint8_t *a, size_t a_length, const uint8_t *b, size_t b_length) {
  size_t i;
  if (a_length != b_length) return 0;
  /* Length bytes are at most 63 and never letters, so lowering everything compares them exactly. */
  for (i = 0; i < a_length; i++) {
    if (ascii_lower(a[i]) != ascii_lower(b[i])) return 0;
  }
  return 1;
}
