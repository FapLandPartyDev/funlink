/* SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception */

/* Bounded writer, UTF-8 helpers and the strict JSON scanner of the Funlink core. */

#include <string.h>

#include "funlink_internal.h"

/* ---- Bounded writer ---------------------------------------------------------------------- */

void fl_writer_init(fl_writer *w, uint8_t *buffer, size_t capacity) {
  w->buffer = buffer;
  w->capacity = capacity;
  w->length = 0;
  w->failed = 0;
}

void fl_put(fl_writer *w, const void *data, size_t size) {
  if (w->failed) return;
  /* length <= capacity always holds, so the subtraction cannot wrap. */
  if (size > w->capacity - w->length) {
    w->failed = 1;
    return;
  }
  if (w->buffer != NULL && size > 0) memcpy(w->buffer + w->length, data, size);
  w->length += size;
}

void fl_put_byte(fl_writer *w, uint8_t byte) { fl_put(w, &byte, 1); }

void fl_put_u16(fl_writer *w, uint16_t value) {
  uint8_t bytes[2];
  bytes[0] = (uint8_t)(value >> 8);
  bytes[1] = (uint8_t)(value & 0xFFu);
  fl_put(w, bytes, sizeof bytes);
}

void fl_put_u32(fl_writer *w, uint32_t value) {
  uint8_t bytes[4];
  bytes[0] = (uint8_t)(value >> 24);
  bytes[1] = (uint8_t)((value >> 16) & 0xFFu);
  bytes[2] = (uint8_t)((value >> 8) & 0xFFu);
  bytes[3] = (uint8_t)(value & 0xFFu);
  fl_put(w, bytes, sizeof bytes);
}

void fl_put_text(fl_writer *w, const char *text) {
  /* Callers pass validated strings of known bounded length; the bound keeps this safe even so. */
  fl_put(w, text, fl_strnlen(text, w->capacity + 1u));
}

void fl_put_decimal(fl_writer *w, uint32_t value) {
  char digits[10];
  size_t count = 0;
  do {
    digits[sizeof digits - 1u - count] = (char)('0' + (char)(value % 10u));
    value /= 10u;
    count++;
  } while (value != 0u && count < sizeof digits);
  fl_put(w, digits + sizeof digits - count, count);
}

void fl_put_json_string(fl_writer *w, const char *text, size_t size) {
  static const char hex[] = "0123456789abcdef";
  size_t i;
  fl_put_byte(w, '"');
  for (i = 0; i < size && !w->failed; i++) {
    uint8_t c = (uint8_t)text[i];
    if (c == '"' || c == '\\') {
      fl_put_byte(w, '\\');
      fl_put_byte(w, c);
    } else if (c < 0x20u) {
      char escape[6] = {'\\', 'u', '0', '0', '0', '0'};
      switch (c) {
        case '\b': fl_put(w, "\\b", 2); break;
        case '\f': fl_put(w, "\\f", 2); break;
        case '\n': fl_put(w, "\\n", 2); break;
        case '\r': fl_put(w, "\\r", 2); break;
        case '\t': fl_put(w, "\\t", 2); break;
        default:
          escape[4] = hex[c >> 4];
          escape[5] = hex[c & 0x0Fu];
          fl_put(w, escape, sizeof escape);
          break;
      }
    } else {
      /* ASCII and the bytes of UTF-8 characters, which were validated before. */
      fl_put_byte(w, c);
    }
  }
  fl_put_byte(w, '"');
}

void fl_patch_u16(fl_writer *w, size_t at, uint16_t value) {
  if (w->failed || w->buffer == NULL || at > w->length || w->length - at < 2u) return;
  w->buffer[at] = (uint8_t)(value >> 8);
  w->buffer[at + 1u] = (uint8_t)(value & 0xFFu);
}

/* ---- Strings ------------------------------------------------------------------------------ */

size_t fl_strnlen(const char *text, size_t max) {
  size_t n = 0;
  while (n < max && text[n] != '\0') n++;
  return n;
}

static int in_range(uint8_t byte, uint8_t low, uint8_t high) { return byte >= low && byte <= high; }

int fl_utf8_next(const uint8_t *data, size_t length, size_t *at, uint32_t *code_point) {
  size_t i = *at;
  uint8_t lead;
  size_t extra;
  uint8_t low = 0x80u, high = 0xBFu;
  uint32_t value;
  size_t k;
  if (i >= length) return -1;
  lead = data[i];
  if (lead < 0x80u) {
    *code_point = lead;
    *at = i + 1u;
    return 0;
  }
  if (in_range(lead, 0xC2u, 0xDFu)) {
    extra = 1;
    value = lead & 0x1Fu;
  } else if (in_range(lead, 0xE0u, 0xEFu)) {
    extra = 2;
    value = lead & 0x0Fu;
    if (lead == 0xE0u) low = 0xA0u;  /* overlong */
    if (lead == 0xEDu) high = 0x9Fu; /* surrogates */
  } else if (in_range(lead, 0xF0u, 0xF4u)) {
    extra = 3;
    value = lead & 0x07u;
    if (lead == 0xF0u) low = 0x90u;  /* overlong */
    if (lead == 0xF4u) high = 0x8Fu; /* above U+10FFFF */
  } else {
    return -1;
  }
  if (length - i - 1u < extra) return -1;
  for (k = 1; k <= extra; k++) {
    uint8_t c = data[i + k];
    if (k == 1u ? !in_range(c, low, high) : !in_range(c, 0x80u, 0xBFu)) return -1;
    value = (value << 6) | (uint32_t)(c & 0x3Fu);
  }
  *code_point = value;
  *at = i + 1u + extra;
  return 0;
}

size_t fl_utf8_count(const uint8_t *data, size_t length) {
  size_t at = 0, count = 0;
  uint32_t code_point;
  while (at < length) {
    if (fl_utf8_next(data, length, &at, &code_point) != 0) return SIZE_MAX;
    count++;
  }
  return count;
}

/* ---- JSON scanner ------------------------------------------------------------------------ */

static int is_space(uint8_t c) { return c == ' ' || c == '\t' || c == '\n' || c == '\r'; }
static int is_digit(uint8_t c) { return c >= '0' && c <= '9'; }

static size_t skip_space(const uint8_t *data, size_t length, size_t at) {
  while (at < length && is_space(data[at])) at++;
  return at;
}

static int hex_digit(uint8_t c) {
  if (c >= '0' && c <= '9') return c - '0';
  if (c >= 'a' && c <= 'f') return c - 'a' + 10;
  if (c >= 'A' && c <= 'F') return c - 'A' + 10;
  return -1;
}

/* Four hex digits at `at`, all before `end`. */
static int read_hex4(const uint8_t *data, size_t end, size_t at, uint32_t *value) {
  size_t k;
  uint32_t v = 0;
  if (at > end || end - at < 4u) return -1;
  for (k = 0; k < 4u; k++) {
    int digit = hex_digit(data[at + k]);
    if (digit < 0) return -1;
    v = (v << 4) | (uint32_t)digit;
  }
  *value = v;
  return 0;
}

/*
 * Reads one escape starting at data[at] == '\\' before `end`. Stores the character and the
 * index after the escape (and after a low surrogate). Rejects unknown escapes and lone
 * surrogates.
 */
static int read_escape(const uint8_t *data, size_t end, size_t at, uint32_t *code_point, size_t *next) {
  uint32_t value, low;
  if (at >= end || end - at < 2u) return -1;
  switch (data[at + 1u]) {
    case '"': *code_point = '"'; break;
    case '\\': *code_point = '\\'; break;
    case '/': *code_point = '/'; break;
    case 'b': *code_point = '\b'; break;
    case 'f': *code_point = '\f'; break;
    case 'n': *code_point = '\n'; break;
    case 'r': *code_point = '\r'; break;
    case 't': *code_point = '\t'; break;
    case 'u':
      if (read_hex4(data, end, at + 2u, &value) != 0) return -1;
      at += 6u;
      if (value >= 0xDC00u && value <= 0xDFFFu) return -1;
      if (value >= 0xD800u && value <= 0xDBFFu) {
        if (end - at < 6u || data[at] != '\\' || data[at + 1u] != 'u') return -1;
        if (read_hex4(data, end, at + 2u, &low) != 0 || low < 0xDC00u || low > 0xDFFFu) return -1;
        value = 0x10000u + ((value - 0xD800u) << 10) + (low - 0xDC00u);
        at += 6u;
      }
      *code_point = value;
      *next = at;
      return 0;
    default:
      return -1;
  }
  *next = at + 2u;
  return 0;
}

/* `*at` is just after the opening quote; on success it is the closing quote's index. */
static int scan_string(const uint8_t *data, size_t length, size_t *at) {
  size_t i = *at;
  uint32_t code_point;
  while (i < length) {
    uint8_t c = data[i];
    if (c == '"') {
      *at = i;
      return 0;
    }
    if (c < 0x20u) return -1;
    if (c == '\\') {
      if (read_escape(data, length, i, &code_point, &i) != 0) return -1;
    } else if (fl_utf8_next(data, length, &i, &code_point) != 0) {
      return -1;
    }
  }
  return -1;
}

/* RFC 8259 number grammar. `*at` is its first byte; on success it is one past the last. */
static int scan_number(const uint8_t *data, size_t length, size_t *at) {
  size_t i = *at;
  if (i < length && data[i] == '-') i++;
  if (i >= length) return -1;
  if (data[i] == '0') {
    i++;
  } else if (data[i] >= '1' && data[i] <= '9') {
    while (i < length && is_digit(data[i])) i++;
  } else {
    return -1;
  }
  if (i < length && data[i] == '.') {
    i++;
    if (i >= length || !is_digit(data[i])) return -1;
    while (i < length && is_digit(data[i])) i++;
  }
  if (i < length && (data[i] == 'e' || data[i] == 'E')) {
    i++;
    if (i < length && (data[i] == '+' || data[i] == '-')) i++;
    if (i >= length || !is_digit(data[i])) return -1;
    while (i < length && is_digit(data[i])) i++;
  }
  *at = i;
  return 0;
}

static int scan_literal(const uint8_t *data, size_t length, size_t *at, const char *word, size_t size) {
  if (*at > length || length - *at < size || memcmp(data + *at, word, size) != 0) return -1;
  *at += size;
  return 0;
}

enum walk_state { EXPECT_FIRST_KEY, EXPECT_KEY, EXPECT_COLON, EXPECT_FIRST_VALUE, EXPECT_VALUE, AFTER_VALUE };

int fl_json_walk(const uint8_t *data, size_t length, fl_json_callback callback, void *context) {
  uint32_t objects = 1u; /* bit d-1 is set when the container at depth d is an object */
  unsigned depth = 1;
  enum walk_state state = EXPECT_FIRST_KEY;
  fl_span key = {0, 0}, top_key = {0, 0};
  size_t i;
  if (data == NULL) return -1;
  i = skip_space(data, length, 0);
  if (i >= length || data[i] != '{') return -1;
  i++;
  for (;;) {
    uint8_t c;
    int in_object;
    i = skip_space(data, length, i);
    if (depth == 0u) return i == length ? 0 : -1;
    if (i >= length) return -1;
    c = data[i];
    in_object = (int)((objects >> (depth - 1u)) & 1u);

    if ((state == EXPECT_FIRST_KEY && c == '}') || (state == EXPECT_FIRST_VALUE && c == ']')) {
      depth--;
      i++;
      state = AFTER_VALUE;
    } else if (state == EXPECT_FIRST_KEY || state == EXPECT_KEY) {
      size_t end = i + 1u;
      if (c != '"' || scan_string(data, length, &end) != 0) return -1;
      key.start = i + 1u;
      key.end = end;
      if (depth == 1u) top_key = key;
      i = end + 1u;
      state = EXPECT_COLON;
    } else if (state == EXPECT_COLON) {
      if (c != ':') return -1;
      i++;
      state = EXPECT_VALUE;
    } else if (state == EXPECT_FIRST_VALUE || state == EXPECT_VALUE) {
      fl_json_event event;
      event.depth = depth;
      event.in_array = !in_object;
      event.key = key;
      event.top_key = top_key;
      event.value.start = i;
      if (c == '{' || c == '[') {
        if (depth >= (unsigned)FUNLINK_JSON_MAX_DEPTH) return -1;
        event.type = c == '{' ? FL_JSON_OBJECT : FL_JSON_ARRAY;
        event.value.end = i;
        if (callback != NULL && callback(context, data, &event) != 0) return -1;
        depth++;
        if (c == '{') {
          objects |= 1u << (depth - 1u);
          state = EXPECT_FIRST_KEY;
        } else {
          objects &= ~(1u << (depth - 1u));
          state = EXPECT_FIRST_VALUE;
        }
        i++;
        continue;
      }
      if (c == '"') {
        size_t end = i + 1u;
        if (scan_string(data, length, &end) != 0) return -1;
        event.type = FL_JSON_STRING;
        event.value.start = i + 1u;
        event.value.end = end;
        i = end + 1u;
      } else if (c == '-' || is_digit(c)) {
        if (scan_number(data, length, &i) != 0) return -1;
        event.type = FL_JSON_NUMBER;
        event.value.end = i;
      } else if (c == 't') {
        if (scan_literal(data, length, &i, "true", 4) != 0) return -1;
        event.type = FL_JSON_TRUE;
        event.value.end = i;
      } else if (c == 'f') {
        if (scan_literal(data, length, &i, "false", 5) != 0) return -1;
        event.type = FL_JSON_FALSE;
        event.value.end = i;
      } else if (c == 'n') {
        if (scan_literal(data, length, &i, "null", 4) != 0) return -1;
        event.type = FL_JSON_NULL;
        event.value.end = i;
      } else {
        return -1;
      }
      if (callback != NULL && callback(context, data, &event) != 0) return -1;
      state = AFTER_VALUE;
    } else { /* AFTER_VALUE */
      if (c == ',') {
        state = in_object ? EXPECT_KEY : EXPECT_VALUE;
      } else if ((c == '}' && in_object) || (c == ']' && !in_object)) {
        depth--;
      } else {
        return -1;
      }
      i++;
    }
  }
}

static size_t put_utf8(uint32_t code_point, uint8_t out[4]) {
  if (code_point < 0x80u) {
    out[0] = (uint8_t)code_point;
    return 1;
  }
  if (code_point < 0x800u) {
    out[0] = (uint8_t)(0xC0u | (code_point >> 6));
    out[1] = (uint8_t)(0x80u | (code_point & 0x3Fu));
    return 2;
  }
  if (code_point < 0x10000u) {
    out[0] = (uint8_t)(0xE0u | (code_point >> 12));
    out[1] = (uint8_t)(0x80u | ((code_point >> 6) & 0x3Fu));
    out[2] = (uint8_t)(0x80u | (code_point & 0x3Fu));
    return 3;
  }
  out[0] = (uint8_t)(0xF0u | ((code_point >> 18) & 0x07u));
  out[1] = (uint8_t)(0x80u | ((code_point >> 12) & 0x3Fu));
  out[2] = (uint8_t)(0x80u | ((code_point >> 6) & 0x3Fu));
  out[3] = (uint8_t)(0x80u | (code_point & 0x3Fu));
  return 4;
}

size_t fl_json_decode(const uint8_t *data, fl_span span, char *out, size_t capacity, int *truncated) {
  size_t written = 0, i = span.start;
  *truncated = 0;
  if (capacity == 0u) {
    *truncated = 1;
    return 0;
  }
  while (i < span.end) {
    uint32_t code_point;
    size_t next = i, size;
    uint8_t bytes[4];
    int bad = data[i] == '\\' ? read_escape(data, span.end, i, &code_point, &next)
                              : fl_utf8_next(data, span.end, &next, &code_point);
    if (bad != 0) {
      *truncated = 1; /* not reachable for validated spans */
      break;
    }
    size = put_utf8(code_point, bytes);
    if (size > capacity - 1u - written) {
      *truncated = 1;
      break;
    }
    memcpy(out + written, bytes, size);
    written += size;
    i = next;
  }
  out[written] = '\0';
  return written;
}

int fl_json_equals(const uint8_t *data, fl_span span, const char *text) {
  char decoded[80];
  int truncated;
  size_t size = fl_json_decode(data, span, decoded, sizeof decoded, &truncated);
  size_t text_size = fl_strnlen(text, sizeof decoded);
  return !truncated && size == text_size && memcmp(decoded, text, size) == 0;
}
