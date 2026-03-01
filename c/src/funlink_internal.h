/* SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception */

/*
 * Internal helpers of the Funlink core, shared by its source files and its tests.
 * Not part of the public API.
 */

#ifndef FUNLINK_INTERNAL_H
#define FUNLINK_INTERNAL_H

#include "funlink_core.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ---- Bounded writer ----------------------------------------------------------------------
 * Every write checks the remaining capacity. A write that does not fit writes nothing and
 * marks the writer failed; all later writes are ignored. With `buffer` NULL the writer only
 * measures, with the same capacity checks. */
typedef struct fl_writer {
  uint8_t *buffer;
  size_t capacity;
  size_t length;
  int failed;
} fl_writer;

void fl_writer_init(fl_writer *w, uint8_t *buffer, size_t capacity);
void fl_put(fl_writer *w, const void *data, size_t size);
void fl_put_byte(fl_writer *w, uint8_t byte);
void fl_put_u16(fl_writer *w, uint16_t value);
void fl_put_u32(fl_writer *w, uint32_t value);
/* A NUL-terminated string without its NUL. */
void fl_put_text(fl_writer *w, const char *text);
void fl_put_decimal(fl_writer *w, uint32_t value);
/* A JSON string with quotes: escapes '"', '\\' and control characters; keeps UTF-8. */
void fl_put_json_string(fl_writer *w, const char *text, size_t size);
/* Overwrites two bytes at `at`, which must be below the current length. */
void fl_patch_u16(fl_writer *w, size_t at, uint16_t value);

/* ---- Strings ------------------------------------------------------------------------------ */

/* strlen that stops at `max`; returns `max` when no NUL comes earlier. */
size_t fl_strnlen(const char *text, size_t max);
/* Decodes one UTF-8 character at *at strictly (no overlongs, surrogates or > U+10FFFF). */
int fl_utf8_next(const uint8_t *data, size_t length, size_t *at, uint32_t *code_point);
/* Counts the characters of valid UTF-8, or returns SIZE_MAX for invalid input. */
size_t fl_utf8_count(const uint8_t *data, size_t length);

/* ---- JSON reader --------------------------------------------------------------------------
 * A strict, non-recursive RFC 8259 scanner. The top-level value must be an object. Strings
 * must be valid UTF-8 with valid escapes (lone surrogates are rejected). Nesting deeper than
 * FUNLINK_JSON_MAX_DEPTH is rejected. Each value is reported to a callback. */
typedef struct fl_span {
  size_t start; /* first byte inside the quotes, or of the token */
  size_t end;   /* one past the last byte */
} fl_span;

typedef enum fl_json_type {
  FL_JSON_STRING = 1,
  FL_JSON_NUMBER,
  FL_JSON_TRUE,
  FL_JSON_FALSE,
  FL_JSON_NULL,
  FL_JSON_OBJECT, /* reported when it opens; value.end is unknown and equals value.start */
  FL_JSON_ARRAY
} fl_json_type;

typedef struct fl_json_event {
  unsigned depth;   /* containers open around the value; members of the top object have 1 */
  int in_array;     /* the value is an array element and `key` is meaningless */
  fl_span key;      /* the member's key, raw (escapes not decoded) */
  fl_span top_key;  /* the key of the enclosing member of the top-level object */
  fl_json_type type;
  fl_span value;    /* raw string contents without quotes, or the token */
} fl_json_event;

/* Returns 0 to continue, nonzero to reject the document. */
typedef int (*fl_json_callback)(void *context, const uint8_t *data, const fl_json_event *event);

/* 0 when `data` is one valid JSON object, optionally surrounded by whitespace; -1 otherwise. */
int fl_json_walk(const uint8_t *data, size_t length, fl_json_callback callback, void *context);

/*
 * Decodes a validated string span into `out` (NUL-terminated), cutting at a character
 * boundary. Returns the decoded length; sets *truncated when it did not fit.
 */
size_t fl_json_decode(const uint8_t *data, fl_span span, char *out, size_t capacity, int *truncated);
/* Whether a validated string span decodes to exactly `text`. */
int fl_json_equals(const uint8_t *data, fl_span span, const char *text);

/* ---- DNS ---------------------------------------------------------------------------------- */

#define FL_DNS_MAX_NAME 255u
#define FL_DNS_MAX_HOPS 16u
#define FL_DNS_MAX_QUESTIONS 32u

/*
 * Reads a possibly compressed name at *offset into `out` in uncompressed wire form
 * (length-prefixed labels and a final 0, at most 255 bytes). Pointers must point strictly
 * backwards and past the header, and at most FL_DNS_MAX_HOPS are followed. Advances *offset
 * past the name in the packet. Returns 0, or -1 for a malformed name.
 */
int fl_dns_read_name(const uint8_t *packet, size_t length, size_t *offset,
                     uint8_t out[FL_DNS_MAX_NAME], size_t *out_length);

/* Wire-form names equal, ASCII letters ignoring case. */
int fl_dns_name_equal(const uint8_t *a, size_t a_length, const uint8_t *b, size_t b_length);

/* Wire form of _funlink._udp.local. */
extern const uint8_t fl_service_name[21];

#ifdef __cplusplus
}
#endif

#endif /* FUNLINK_INTERNAL_H */
