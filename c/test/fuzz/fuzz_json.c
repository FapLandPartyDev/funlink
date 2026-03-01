/* SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception */

/* The JSON scanner and decoder, and record validation of an ext object. */

#include <stdlib.h>
#include <string.h>

#include "../../src/funlink_internal.h"

int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size);

typedef struct walk {
  size_t size;
} walk;

static int visit(void *context, const uint8_t *data, const fl_json_event *event) {
  const walk *w = (const walk *)context;
  char out[24];
  int truncated;
  size_t length;
  if (event->value.start > event->value.end || event->value.end > w->size) abort();
  if (event->depth < 1 || event->depth > FUNLINK_JSON_MAX_DEPTH) abort();
  if (event->type == FL_JSON_STRING) {
    length = fl_json_decode(data, event->value, out, sizeof out, &truncated);
    if (length >= sizeof out || out[length] != '\0') abort();
    if (fl_utf8_count((const uint8_t *)out, length) == SIZE_MAX && memchr(out, 0, length) == NULL) abort();
  }
  if (!event->in_array) {
    if (event->key.end > w->size) abort();
    (void)fl_json_equals(data, event->key, "funlink");
  }
  return 0;
}

int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size) {
  static char text[FUNLINK_MAX_RECORD + 1];
  static const funlink_service service = {"tcode-udp", NULL, 8000, NULL, NULL};
  funlink_record record;
  walk w;
  w.size = size;
  (void)fl_json_walk(data, size, visit, &w);
  if (size <= FUNLINK_MAX_RECORD) {
    memcpy(text, data, size);
    text[size] = '\0';
    memset(&record, 0, sizeof record);
    record.id = "x";
    record.name = text; /* arbitrary bytes as a name */
    record.services = &service;
    record.service_count = 1;
    (void)funlink_record_validate(&record);
    record.name = "n";
    record.ext = text;
    (void)funlink_record_validate(&record);
  }
  return 0;
}
