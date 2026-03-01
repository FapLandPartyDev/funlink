/* SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception */

/* The Funlink peer: record validation, encoding of both transports, timers and answers. */

#include <string.h>

#include "funlink_internal.h"

#define TYPE_A 1u
#define TYPE_PTR 12u
#define TYPE_TXT 16u
#define TYPE_SRV 33u
#define TYPE_ANY 255u
#define CLASS_IN 1u
#define CLASS_ANY 255u
#define CACHE_FLUSH 0x8000u
#define RECORD_TTL 15u
#define ADDRESS_TTL 120u
#define ANSWER_GAP_MS 1000u
#define MDNS_GAP_MS 1000u
#define SECOND_ANNOUNCE_MS 1000u
#define MAX_FEATURES 16u
#define MAX_PATH 128u
#define MAX_SCHEME 16u
#define INSTANCE_NAME_BYTES 54u
#define A_RECORD_SIZE 16u

/* ---- Protocol registry ------------------------------------------------------------------ */

typedef struct registered_protocol {
  const char *name;
  const char *schemes[2];
} registered_protocol;

static const registered_protocol registry[] = {
    {"ofs-ws", {"ws", "wss"}},        {"ofs-ws-extended", {"ws", "wss"}},
    {"ofs-ws-fapland", {"ws", "wss"}}, {"buttplug-ws", {"ws", "wss"}},
    {"vlc-http", {"http", NULL}},      {"mpc-http", {"http", NULL}},
    {"whirligig-tcp", {"tcp", NULL}},  {"tcode-ws", {"ws", "wss"}},
    {"tcode-tcp", {"tcp", NULL}},      {"tcode-udp", {"udp", NULL}},
    {"edi", {"http", NULL}},           {"mpv-ipc", {"unix", NULL}},
    {"tcode-serial", {"serial", NULL}},
};

static int same_text(const char *a, const char *b) { return strcmp(a, b) == 0; }

static const registered_protocol *find_protocol(const char *protocol) {
  size_t i;
  for (i = 0; i < sizeof registry / sizeof registry[0]; i++) {
    if (same_text(registry[i].name, protocol)) return &registry[i];
  }
  return NULL;
}

static int is_lower_alnum(char c) { return (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9'); }

/* x-<vendor>-<name>: lowercase words of letters and digits joined by single dashes. */
static int is_custom_protocol(const char *protocol, size_t size) {
  size_t i, words = 0;
  if (size < 5u || protocol[0] != 'x' || protocol[1] != '-') return 0;
  i = 2;
  while (i < size) {
    size_t start = i;
    while (i < size && is_lower_alnum(protocol[i])) i++;
    if (i == start) return 0;
    words++;
    if (i < size) {
      if (protocol[i] != '-') return 0;
      i++;
      if (i == size) return 0;
    }
  }
  return words >= 2u;
}

/* ---- Validation --------------------------------------------------------------------------- */

static funlink_err check_id(const char *id) {
  size_t size, i;
  if (id == NULL) return FUNLINK_ERR_ID;
  size = fl_strnlen(id, 65);
  if (size == 0u || size > 64u) return FUNLINK_ERR_ID;
  for (i = 0; i < size; i++) {
    char c = id[i];
    int ok = (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') ||
             c == '.' || c == '_' || c == '-';
    if (!ok) return FUNLINK_ERR_ID;
  }
  return FUNLINK_OK;
}

/* Valid UTF-8 of `min` to `max` characters. */
static int check_text(const char *text, size_t min, size_t max) {
  size_t size = fl_strnlen(text, max * 4u + 1u), count;
  if (size > max * 4u) return 0;
  count = fl_utf8_count((const uint8_t *)text, size);
  return count != SIZE_MAX && count >= min && count <= max;
}

static int is_hex(char c) { return (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F'); }

static funlink_err check_path(const char *path) {
  size_t size, i;
  if (path == NULL || path[0] == '\0') return FUNLINK_OK;
  size = fl_strnlen(path, MAX_PATH + 1u);
  if (size > MAX_PATH || path[0] != '/') return FUNLINK_ERR_PATH;
  for (i = 0; i < size; i++) {
    char c = path[i];
    if (c == '%') {
      if (size - i < 3u || !is_hex(path[i + 1u]) || !is_hex(path[i + 2u])) return FUNLINK_ERR_PATH;
      i += 2u;
    } else if (!((c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') ||
                 strchr("-._~!$&'()*+,;=:@/?", c) != NULL)) {
      return FUNLINK_ERR_PATH;
    }
  }
  return FUNLINK_OK;
}

#define MAX_FEATURE_TEXT ((size_t)MAX_FEATURES * (64u * 4u + 1u))

static funlink_err check_features(const char *features) {
  size_t size, start = 0, count = 0;
  if (features == NULL || features[0] == '\0') return FUNLINK_OK;
  size = fl_strnlen(features, MAX_FEATURE_TEXT + 1u);
  if (size > MAX_FEATURE_TEXT) return FUNLINK_ERR_FEATURES;
  while (start <= size) {
    size_t end = start, chars;
    while (end < size && features[end] != ',') end++;
    chars = fl_utf8_count((const uint8_t *)features + start, end - start);
    if (chars == SIZE_MAX || chars < 1u || chars > 64u) return FUNLINK_ERR_FEATURES;
    if (++count > MAX_FEATURES) return FUNLINK_ERR_FEATURES;
    start = end + 1u;
  }
  return FUNLINK_OK;
}

static int is_scheme(const char *scheme) {
  size_t size = fl_strnlen(scheme, MAX_SCHEME + 1u), i;
  if (size == 0u || size > MAX_SCHEME || !(scheme[0] >= 'a' && scheme[0] <= 'z')) return 0;
  for (i = 1; i < size; i++) {
    char c = scheme[i];
    if (!is_lower_alnum(c) && c != '+' && c != '-' && c != '.') return 0;
  }
  return 1;
}

/* Finds the scheme a service uses, or an error. */
static funlink_err service_scheme(const funlink_service *service, const char **scheme) {
  const registered_protocol *known;
  size_t size;
  if (service->protocol == NULL) return FUNLINK_ERR_PROTOCOL;
  size = fl_strnlen(service->protocol, 65);
  known = size <= 64u ? find_protocol(service->protocol) : NULL;
  if (known == NULL && (size > 64u || !is_custom_protocol(service->protocol, size))) {
    return FUNLINK_ERR_PROTOCOL;
  }
  if (service->scheme == NULL) {
    if (known == NULL) return FUNLINK_ERR_SCHEME;
    *scheme = known->schemes[0];
  } else {
    if (!is_scheme(service->scheme)) return FUNLINK_ERR_SCHEME;
    *scheme = service->scheme;
  }
  if (same_text(*scheme, "unix") || same_text(*scheme, "serial")) return FUNLINK_ERR_LOCAL_SCHEME;
  if (known != NULL && !same_text(*scheme, known->schemes[0]) &&
      (known->schemes[1] == NULL || !same_text(*scheme, known->schemes[1]))) {
    return FUNLINK_ERR_SCHEME;
  }
  return FUNLINK_OK;
}

/* Reverse domain name: labels of letters, digits and dashes, at least two. */
static int is_reverse_domain(const char *key, size_t size) {
  size_t i, labels = 1, label = 0;
  if (size == 0u) return 0;
  for (i = 0; i < size; i++) {
    char c = key[i];
    if (c == '.') {
      if (label == 0u) return 0;
      labels++;
      label = 0;
    } else if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '-') {
      label++;
    } else {
      return 0;
    }
  }
  return label > 0u && labels >= 2u;
}

static int check_ext_member(void *context, const uint8_t *data, const fl_json_event *event) {
  char key[128];
  int truncated;
  size_t size;
  (void)context;
  if (event->depth != 1u) return 0;
  size = fl_json_decode(data, event->key, key, sizeof key, &truncated);
  return truncated || !is_reverse_domain(key, size);
}

static funlink_err check_ext(const char *ext) {
  size_t size;
  if (ext == NULL) return FUNLINK_OK;
  size = fl_strnlen(ext, FUNLINK_MAX_RECORD + 1u);
  if (size > FUNLINK_MAX_RECORD) return FUNLINK_ERR_TOO_LARGE;
  return fl_json_walk((const uint8_t *)ext, size, check_ext_member, NULL) == 0 ? FUNLINK_OK : FUNLINK_ERR_EXT;
}

static unsigned transports_of(const funlink_record *record);

static funlink_err check_record(const funlink_record *record) {
  size_t i;
  funlink_err err;
  if (record == NULL) return FUNLINK_ERR_ARGUMENT;
  if ((record->transports & ~FUNLINK_TRANSPORT_ALL) != 0u) return FUNLINK_ERR_ARGUMENT;
#if !FUNLINK_ENABLE_MDNS
  if ((transports_of(record) & FUNLINK_TRANSPORT_MDNS) != 0u) return FUNLINK_ERR_TRANSPORTS;
#endif
  err = check_id(record->id);
  if (err != FUNLINK_OK) return err;
  if (record->name == NULL || !check_text(record->name, 1, 64)) return FUNLINK_ERR_NAME;
  if (record->version != NULL && !check_text(record->version, 0, 32)) return FUNLINK_ERR_VERSION;
  if (record->services == NULL || record->service_count < 1u || record->service_count > FUNLINK_MAX_SERVICES) {
    return FUNLINK_ERR_SERVICES;
  }
  for (i = 0; i < record->service_count; i++) {
    const funlink_service *service = &record->services[i];
    const char *scheme;
    err = service_scheme(service, &scheme);
    if (err != FUNLINK_OK) return err;
    if (service->port == 0u) return FUNLINK_ERR_PORT;
    err = check_path(service->path);
    if (err != FUNLINK_OK) return err;
    err = check_features(service->features);
    if (err != FUNLINK_OK) return err;
  }
  return check_ext(record->ext);
}

static unsigned transports_of(const funlink_record *record) {
  return record->transports == 0u ? FUNLINK_TRANSPORT_ALL : record->transports;
}

/* ---- Encoding ----------------------------------------------------------------------------- */

/* scheme://0.0.0.0:port/path. Every byte was validated as URL-safe, so JSON needs no escapes. */
static void put_endpoint(fl_writer *w, const funlink_service *service) {
  const char *scheme = "";
  (void)service_scheme(service, &scheme);
  fl_put_text(w, scheme);
  fl_put_text(w, "://0.0.0.0:");
  fl_put_decimal(w, service->port);
  if (service->path != NULL) fl_put_text(w, service->path);
}

static void put_member(fl_writer *w, const char *key) {
  fl_put_byte(w, ',');
  fl_put_json_string(w, key, strlen(key));
  fl_put_byte(w, ':');
}

static funlink_err encode_beacon(fl_writer *w, const funlink_record *record, const char *session) {
  size_t i;
  fl_put_text(w, "{\"funlink\":1,\"type\":\"announce\"");
  put_member(w, "id");
  fl_put_json_string(w, record->id, strlen(record->id));
  put_member(w, "session");
  fl_put_json_string(w, session, strlen(session));
  put_member(w, "name");
  fl_put_json_string(w, record->name, strlen(record->name));
  if (record->version != NULL) {
    put_member(w, "version");
    fl_put_json_string(w, record->version, strlen(record->version));
  }
  put_member(w, "services");
  fl_put_byte(w, '[');
  for (i = 0; i < record->service_count; i++) {
    const funlink_service *service = &record->services[i];
    if (i > 0u) fl_put_byte(w, ',');
    fl_put_text(w, "{\"protocol\":");
    fl_put_json_string(w, service->protocol, strlen(service->protocol));
    fl_put_text(w, ",\"endpoint\":\"");
    put_endpoint(w, service);
    fl_put_byte(w, '"');
    if (service->features != NULL && service->features[0] != '\0') {
      const char *features = service->features;
      size_t start = 0, size = strlen(features);
      fl_put_text(w, ",\"features\":[");
      while (start <= size) {
        size_t end = start;
        while (end < size && features[end] != ',') end++;
        if (start > 0u) fl_put_byte(w, ',');
        fl_put_json_string(w, features + start, end - start);
        start = end + 1u;
      }
      fl_put_byte(w, ']');
    }
    fl_put_byte(w, '}');
  }
  fl_put_byte(w, ']');
  if (record->ext != NULL) {
    put_member(w, "ext");
    fl_put_text(w, record->ext);
  }
  fl_put_byte(w, '}');
  return w->failed ? FUNLINK_ERR_TOO_LARGE : FUNLINK_OK;
}

#if FUNLINK_ENABLE_MDNS

/* The instance label: the name cut to 54 bytes at a character boundary, a space, 8 session characters. */
static void instance_label(const char *name, const char *session, uint8_t out[64]) {
  const uint8_t *bytes = (const uint8_t *)name;
  size_t size = strlen(name), at = 0, cut = 0;
  uint32_t code_point;
  memset(out, 0, 64); /* the whole label buffer is compared and copied */
  while (at < size && fl_utf8_next(bytes, size, &at, &code_point) == 0 && at <= INSTANCE_NAME_BYTES) cut = at;
  memcpy(out + 1, name, cut);
  out[1u + cut] = ' ';
  memcpy(out + 2u + cut, session, 8);
  out[0] = (uint8_t)(cut + 9u);
}

/* Starts a TXT string; returns where its length byte is. */
static size_t txt_begin(fl_writer *w, const char *key) {
  size_t at = w->length;
  fl_put_byte(w, 0);
  fl_put_text(w, key);
  fl_put_byte(w, '=');
  return at;
}

static funlink_err txt_end(fl_writer *w, size_t at) {
  size_t size;
  if (w->failed) return FUNLINK_ERR_TOO_LARGE;
  size = w->length - at - 1u;
  if (size > 255u) return FUNLINK_ERR_TXT_ENTRY;
  if (w->buffer != NULL) w->buffer[at] = (uint8_t)size;
  return FUNLINK_OK;
}

static funlink_err txt_text(fl_writer *w, const char *key, const char *value) {
  size_t entry = txt_begin(w, key);
  fl_put_text(w, value);
  return txt_end(w, entry);
}

/* p<N>=<protocol> <endpoint> */
static funlink_err txt_service(fl_writer *w, size_t index, const funlink_service *service) {
  char key[3] = {'p', '0', '\0'};
  size_t entry;
  key[1] = (char)('0' + (char)index);
  entry = txt_begin(w, key);
  fl_put_text(w, service->protocol);
  fl_put_byte(w, ' ');
  put_endpoint(w, service);
  return txt_end(w, entry);
}

typedef struct mdns_layout {
  size_t ttl_at[3];
  size_t host_at;
} mdns_layout;

static void put_record_head(fl_writer *w, uint16_t name_pointer, uint16_t type, uint16_t klass, size_t *ttl_at) {
  fl_put_u16(w, name_pointer);
  fl_put_u16(w, type);
  fl_put_u16(w, klass);
  *ttl_at = w->length;
  fl_put_u32(w, RECORD_TTL);
}

/* rdlength placeholder, patched by end_rdata. */
static size_t begin_rdata(fl_writer *w) {
  size_t at = w->length;
  fl_put_u16(w, 0);
  return at;
}

static void end_rdata(fl_writer *w, size_t at) {
  if (!w->failed) fl_patch_u16(w, at, (uint16_t)(w->length - at - 2u));
}

static funlink_err encode_mdns(fl_writer *w, const funlink_record *record, const char *session,
                               const uint8_t instance[64], mdns_layout *layout) {
  size_t i, at, instance_at, txt_start;
  funlink_err err;
  static const uint8_t header[12] = {0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 2};
  char key[3] = {'f', '0', '\0'};

  fl_put(w, header, sizeof header);
  /* PTR _funlink._udp.local -> instance */
  fl_put(w, fl_service_name, sizeof fl_service_name);
  fl_put_u16(w, TYPE_PTR);
  fl_put_u16(w, CLASS_IN);
  layout->ttl_at[0] = w->length;
  fl_put_u32(w, RECORD_TTL);
  at = begin_rdata(w);
  instance_at = w->length;
  fl_put(w, instance, (size_t)instance[0] + 1u);
  fl_put_u16(w, 0xC000u | 12u);
  end_rdata(w, at);

  /* SRV instance -> funlink-<session>.local:port, target uncompressed as RFC 2782 asks */
  put_record_head(w, (uint16_t)(0xC000u | instance_at), TYPE_SRV, CACHE_FLUSH | CLASS_IN, &layout->ttl_at[1]);
  at = begin_rdata(w);
  fl_put_u16(w, 0);
  fl_put_u16(w, 0);
  fl_put_u16(w, record->services[0].port);
  layout->host_at = w->length;
  fl_put_byte(w, 24);
  fl_put_text(w, "funlink-");
  fl_put(w, session, FUNLINK_SESSION_LENGTH);
  fl_put_byte(w, 5);
  fl_put_text(w, "local");
  fl_put_byte(w, 0);
  end_rdata(w, at);

  /* TXT instance, with v first */
  put_record_head(w, (uint16_t)(0xC000u | instance_at), TYPE_TXT, CACHE_FLUSH | CLASS_IN, &layout->ttl_at[2]);
  at = begin_rdata(w);
  txt_start = w->length;
  fl_put_text(w, "\x03v=1");
  err = txt_text(w, "id", record->id);
  if (err == FUNLINK_OK) err = txt_text(w, "s", session);
  if (err == FUNLINK_OK) err = txt_text(w, "n", record->name);
  if (err == FUNLINK_OK && record->version != NULL) err = txt_text(w, "ver", record->version);
  for (i = 0; err == FUNLINK_OK && i < record->service_count; i++) {
    err = txt_service(w, i, &record->services[i]);
  }
  for (i = 0; err == FUNLINK_OK && i < record->service_count; i++) {
    const char *features = record->services[i].features;
    if (features != NULL && features[0] != '\0') {
      key[1] = (char)('0' + (char)i);
      err = txt_text(w, key, features);
    }
  }
  if (err != FUNLINK_OK) return err;
  if (w->failed || w->length - txt_start > FUNLINK_MAX_RECORD) return FUNLINK_ERR_TOO_LARGE;
  end_rdata(w, at);
  return w->failed ? FUNLINK_ERR_TOO_LARGE : FUNLINK_OK;
}

#endif /* FUNLINK_ENABLE_MDNS */

/* Measures both encodings; nothing is written. */
static funlink_err measure(const funlink_record *record, const char *session, unsigned transports) {
  fl_writer w;
  funlink_err err = FUNLINK_OK;
  if ((transports & FUNLINK_TRANSPORT_BEACON) != 0u) {
    fl_writer_init(&w, NULL, FUNLINK_MAX_RECORD);
    err = encode_beacon(&w, record, session);
  }
#if FUNLINK_ENABLE_MDNS
  if (err == FUNLINK_OK && (transports & FUNLINK_TRANSPORT_MDNS) != 0u) {
    uint8_t instance[64];
    mdns_layout layout;
    instance_label(record->name, session, instance);
    fl_writer_init(&w, NULL, FUNLINK_MDNS_MAX - A_RECORD_SIZE);
    err = encode_mdns(&w, record, session, instance, &layout);
  }
#endif
  return err;
}

funlink_err funlink_record_validate(const funlink_record *record) {
  funlink_err err = check_record(record);
  if (err != FUNLINK_OK) return err;
  return measure(record, "0123456789abcdef", transports_of(record));
}

/* ---- Sending ------------------------------------------------------------------------------ */

static uint16_t beacon_port(const funlink_peer *peer) {
  return peer->platform.beacon_port != 0u ? peer->platform.beacon_port : (uint16_t)FUNLINK_LAN_PORT;
}

static void send_datagram(funlink_peer *peer, funlink_socket socket, uint32_t address, uint16_t port,
                          const uint8_t *data, size_t length) {
  if (peer->platform.send != NULL && length > 0u) {
    (void)peer->platform.send(peer->platform.context, socket, address, port, data, length);
  }
}

static void send_beacon_everywhere(funlink_peer *peer, const uint8_t *data, size_t length) {
  send_datagram(peer, FUNLINK_SOCKET_SENDER, FUNLINK_BEACON_GROUP, beacon_port(peer), data, length);
  send_datagram(peer, FUNLINK_SOCKET_SENDER, FUNLINK_BROADCAST, beacon_port(peer), data, length);
}

static void send_bye(funlink_peer *peer) {
  uint8_t buffer[160];
  fl_writer w;
  fl_writer_init(&w, buffer, sizeof buffer);
  fl_put_text(&w, "{\"funlink\":1,\"type\":\"bye\",\"id\":");
  fl_put_json_string(&w, peer->id, strlen(peer->id));
  fl_put_text(&w, ",\"session\":");
  fl_put_json_string(&w, peer->session, strlen(peer->session));
  fl_put_byte(&w, '}');
  if (!w.failed) send_beacon_everywhere(peer, buffer, w.length);
}

#if FUNLINK_ENABLE_MDNS
static void set_u32(uint8_t *at, uint32_t value) {
  at[0] = (uint8_t)(value >> 24);
  at[1] = (uint8_t)((value >> 16) & 0xFFu);
  at[2] = (uint8_t)((value >> 8) & 0xFFu);
  at[3] = (uint8_t)(value & 0xFFu);
}

static void send_mdns(funlink_peer *peer, int alive, uint32_t now) {
  size_t i, length = peer->mdns_length;
  uint32_t address = peer->platform.local_address != NULL ? peer->platform.local_address(peer->platform.context) : 0u;
  uint16_t port = peer->platform.mdns_port != 0u ? peer->platform.mdns_port : (uint16_t)FUNLINK_MDNS_PORT;
  if (length == 0u || length > FUNLINK_MDNS_MAX - A_RECORD_SIZE) return;
  for (i = 0; i < 3u; i++) set_u32(peer->mdns + peer->mdns_ttl_at[i], alive ? RECORD_TTL : 0u);
  peer->mdns[11] = 2;
  if (address != 0u) {
    fl_writer w;
    fl_writer_init(&w, peer->mdns + length, A_RECORD_SIZE);
    fl_put_u16(&w, (uint16_t)(0xC000u | peer->mdns_host_at));
    fl_put_u16(&w, TYPE_A);
    fl_put_u16(&w, CACHE_FLUSH | CLASS_IN);
    fl_put_u32(&w, alive ? ADDRESS_TTL : 0u);
    fl_put_u16(&w, 4);
    fl_put_u32(&w, address);
    if (!w.failed) {
      length += w.length;
      peer->mdns[11] = 3;
    }
  }
  send_datagram(peer, FUNLINK_SOCKET_MDNS, FUNLINK_MDNS_GROUP, port, peer->mdns, length);
  if (alive) {
    peer->mdns_last = now;
    peer->mdns_sent_once = 1;
  }
}
#endif

/* ---- Peer --------------------------------------------------------------------------------- */

/* Whether `now` has reached `at`, for times less than 24 days apart. */
static int reached(uint32_t now, uint32_t at) { return (uint32_t)(now - at) < 0x80000000u; }

static uint32_t answer_delay(funlink_peer *peer) {
  return 20u + peer->platform.random(peer->platform.context) % 101u;
}

funlink_err funlink_peer_init(funlink_peer *peer, const funlink_platform *platform) {
  static const char hex[] = "0123456789abcdef";
  size_t i;
  if (peer == NULL || platform == NULL || platform->random == NULL || platform->send == NULL) {
    return FUNLINK_ERR_ARGUMENT;
  }
  memset(peer, 0, sizeof *peer);
  peer->platform = *platform;
  for (i = 0; i < FUNLINK_SESSION_LENGTH; i += 8u) {
    uint32_t bits = platform->random(platform->context);
    size_t k;
    for (k = 0; k < 8u; k++) {
      peer->session[i + k] = hex[(bits >> (28u - 4u * k)) & 0x0Fu];
    }
  }
  peer->session[FUNLINK_SESSION_LENGTH] = '\0';
  return FUNLINK_OK;
}

static void announce_now(funlink_peer *peer, uint32_t now) {
  if ((peer->transports & FUNLINK_TRANSPORT_BEACON) != 0u) {
    send_beacon_everywhere(peer, peer->beacon, peer->beacon_length);
    peer->next_beacon = now + FUNLINK_ANNOUNCE_INTERVAL_MS;
  }
#if FUNLINK_ENABLE_MDNS
  if ((peer->transports & FUNLINK_TRANSPORT_MDNS) != 0u) send_mdns(peer, 1, now);
#endif
}

funlink_err funlink_peer_configure(funlink_peer *peer, const funlink_record *record, uint32_t now) {
  funlink_err err;
  unsigned transports;
  fl_writer w;
#if FUNLINK_ENABLE_MDNS
  uint8_t instance[64];
  mdns_layout layout;
  int mdns_was_on;
#endif
  if (peer == NULL) return FUNLINK_ERR_ARGUMENT;
  err = check_record(record);
  if (err != FUNLINK_OK) return err;
  transports = transports_of(record);
  err = measure(record, peer->session, transports);
  if (err != FUNLINK_OK) return err;

#if FUNLINK_ENABLE_MDNS
  instance_label(record->name, peer->session, instance);
  mdns_was_on = peer->running && (peer->transports & FUNLINK_TRANSPORT_MDNS) != 0u;
  /* A new instance name or the end of DNS-SD withdraws the old instance. */
  if (mdns_was_on && ((transports & FUNLINK_TRANSPORT_MDNS) == 0u || memcmp(instance, peer->instance, sizeof instance) != 0)) {
    send_mdns(peer, 0, now);
  }
#endif
  if (peer->running && (peer->transports & FUNLINK_TRANSPORT_BEACON) != 0u &&
      ((transports & FUNLINK_TRANSPORT_BEACON) == 0u || strcmp(record->id, peer->id) != 0)) {
    send_bye(peer);
  }

  /* Measured above, so these cannot fail. */
  fl_writer_init(&w, peer->beacon, sizeof peer->beacon);
  peer->beacon_length = 0;
  if ((transports & FUNLINK_TRANSPORT_BEACON) != 0u && encode_beacon(&w, record, peer->session) == FUNLINK_OK) {
    peer->beacon_length = w.length;
  }
#if FUNLINK_ENABLE_MDNS
  memcpy(peer->instance, instance, sizeof instance);
  peer->mdns_length = 0;
  if ((transports & FUNLINK_TRANSPORT_MDNS) != 0u) {
    fl_writer_init(&w, peer->mdns, FUNLINK_MDNS_MAX - A_RECORD_SIZE);
    if (encode_mdns(&w, record, peer->session, instance, &layout) == FUNLINK_OK) {
      peer->mdns_length = w.length;
      memcpy(peer->mdns_ttl_at, layout.ttl_at, sizeof layout.ttl_at);
      peer->mdns_host_at = layout.host_at;
    }
  }
#endif
  memcpy(peer->id, record->id, strlen(record->id) + 1u);
  peer->transports = (uint8_t)transports;
  peer->configured = 1;

  if (peer->running) {
    announce_now(peer, now);
#if FUNLINK_ENABLE_MDNS
    if (!mdns_was_on && (transports & FUNLINK_TRANSPORT_MDNS) != 0u) {
      peer->mdns_second_pending = 1;
      peer->mdns_second_at = now + SECOND_ANNOUNCE_MS;
    }
#endif
  }
  return FUNLINK_OK;
}

funlink_err funlink_peer_start(funlink_peer *peer, uint32_t now) {
  if (peer == NULL) return FUNLINK_ERR_ARGUMENT;
  if (!peer->configured) return FUNLINK_ERR_STATE;
  if (peer->running) return FUNLINK_OK;
  peer->running = 1;
  peer->mdns_pending = 0;
  memset(peer->answers, 0, sizeof peer->answers);
  announce_now(peer, now);
  peer->mdns_second_pending = (peer->transports & FUNLINK_TRANSPORT_MDNS) != 0u;
  peer->mdns_second_at = now + SECOND_ANNOUNCE_MS;
  return FUNLINK_OK;
}

void funlink_peer_stop(funlink_peer *peer, uint32_t now) {
  (void)now;
  if (peer == NULL || !peer->running) return;
  if ((peer->transports & FUNLINK_TRANSPORT_BEACON) != 0u) send_bye(peer);
#if FUNLINK_ENABLE_MDNS
  if ((peer->transports & FUNLINK_TRANSPORT_MDNS) != 0u) send_mdns(peer, 0, now);
#endif
  peer->running = 0;
  peer->mdns_pending = 0;
  peer->mdns_second_pending = 0;
  memset(peer->answers, 0, sizeof peer->answers);
  memset(peer->hubs, 0, sizeof peer->hubs);
}

void funlink_peer_poll(funlink_peer *peer, uint32_t now) {
  size_t i;
  if (peer == NULL || !peer->running) return;
  for (i = 0; i < FUNLINK_ANSWER_SLOTS; i++) {
    funlink_answer_slot *slot = &peer->answers[i];
    if (!slot->used) continue;
    if (slot->pending && reached(now, slot->due)) {
      slot->pending = 0;
      send_datagram(peer, FUNLINK_SOCKET_SENDER, slot->address, slot->port, peer->beacon, peer->beacon_length);
    }
    if (!slot->pending && reached(now, slot->answered_at + ANSWER_GAP_MS)) slot->used = 0;
  }
  if ((peer->transports & FUNLINK_TRANSPORT_BEACON) != 0u && reached(now, peer->next_beacon)) {
    send_beacon_everywhere(peer, peer->beacon, peer->beacon_length);
    peer->next_beacon = now + FUNLINK_ANNOUNCE_INTERVAL_MS;
  }
#if FUNLINK_ENABLE_MDNS
  if (peer->mdns_second_pending && reached(now, peer->mdns_second_at)) {
    peer->mdns_second_pending = 0;
    if ((peer->transports & FUNLINK_TRANSPORT_MDNS) != 0u) send_mdns(peer, 1, now);
  }
  if (peer->mdns_pending && reached(now, peer->mdns_due)) {
    peer->mdns_pending = 0;
    if ((peer->transports & FUNLINK_TRANSPORT_MDNS) != 0u) send_mdns(peer, 1, now);
  }
#endif
  for (i = 0; i < FUNLINK_MAX_HUBS; i++) {
    if (peer->hubs[i].used && (uint32_t)(now - peer->hubs[i].heard_at) > FUNLINK_HUB_EXPIRY_MS) {
      peer->hubs[i].used = 0;
    }
  }
}

/* Loopback, private IPv4 and link-local, as hubs accept. */
static int is_lan_address(uint32_t address) {
  uint32_t a = address >> 24, b = (address >> 16) & 0xFFu;
  return a == 127u || a == 10u || (a == 172u && b >= 16u && b <= 31u) || (a == 192u && b == 168u) ||
         (a == 169u && b == 254u);
}

/* ---- Beacon input --------------------------------------------------------------------------- */

typedef struct beacon_fields {
  int funlink_one;
  int type_ok, id_ok, session_ok, state_ok;
  fl_span type, id, session, state;
  int hub_object, hub_name_ok, hub_id_ok;
  fl_span hub_name, hub_id;
} beacon_fields;

/* The number 1, also written 1.0 or 1e0. */
static int is_one(const uint8_t *data, fl_span span) {
  size_t i = span.start;
  if (i >= span.end || data[i] != '1') return 0;
  i++;
  if (i < span.end && data[i] == '.') {
    i++;
    while (i < span.end && data[i] == '0') i++;
  }
  if (i < span.end && (data[i] == 'e' || data[i] == 'E')) {
    i++;
    if (i < span.end && (data[i] == '+' || data[i] == '-')) i++;
    while (i < span.end && data[i] == '0') i++;
  }
  return i == span.end;
}

static void take_string(const fl_json_event *event, int *ok, fl_span *span) {
  *ok = event->type == FL_JSON_STRING;
  *span = event->value;
}

static int on_beacon_member(void *context, const uint8_t *data, const fl_json_event *event) {
  beacon_fields *fields = (beacon_fields *)context;
  if (event->depth == 1u) {
    /* Repeated keys: the last one counts, as with JSON.parse. */
    if (fl_json_equals(data, event->key, "funlink")) {
      fields->funlink_one = event->type == FL_JSON_NUMBER && is_one(data, event->value);
    } else if (fl_json_equals(data, event->key, "type")) {
      take_string(event, &fields->type_ok, &fields->type);
    } else if (fl_json_equals(data, event->key, "id")) {
      take_string(event, &fields->id_ok, &fields->id);
    } else if (fl_json_equals(data, event->key, "session")) {
      take_string(event, &fields->session_ok, &fields->session);
    } else if (fl_json_equals(data, event->key, "state")) {
      take_string(event, &fields->state_ok, &fields->state);
    } else if (fl_json_equals(data, event->key, "hub")) {
      fields->hub_object = event->type == FL_JSON_OBJECT;
      fields->hub_name_ok = 0;
      fields->hub_id_ok = 0;
    }
  } else if (event->depth == 2u && !event->in_array && fields->hub_object &&
             fl_json_equals(data, event->top_key, "hub")) {
    if (fl_json_equals(data, event->key, "name")) {
      take_string(event, &fields->hub_name_ok, &fields->hub_name);
    } else if (fl_json_equals(data, event->key, "id")) {
      take_string(event, &fields->hub_id_ok, &fields->hub_id);
    }
  }
  return 0;
}

static void schedule_answer(funlink_peer *peer, uint32_t address, uint16_t port, uint32_t now) {
  size_t i;
  funlink_answer_slot *free_slot = NULL;
  for (i = 0; i < FUNLINK_ANSWER_SLOTS; i++) {
    funlink_answer_slot *slot = &peer->answers[i];
    if (slot->used && slot->address == address) {
      if (slot->pending || !reached(now, slot->answered_at + ANSWER_GAP_MS)) return;
      free_slot = slot;
      break;
    }
    if (free_slot == NULL && (!slot->used || (!slot->pending && reached(now, slot->answered_at + ANSWER_GAP_MS)))) {
      free_slot = slot;
    }
  }
  if (free_slot == NULL) return; /* every slot answered within the last second: drop, never amplify */
  free_slot->used = 1;
  free_slot->pending = 1;
  free_slot->address = address;
  free_slot->port = port;
  free_slot->answered_at = now;
  free_slot->due = now + answer_delay(peer);
}

static void record_status(funlink_peer *peer, const uint8_t *data, const beacon_fields *fields,
                          uint32_t address, uint32_t now) {
  funlink_hub hub;
  int truncated_id, truncated_name;
  size_t i;
  funlink_hub *slot = NULL;
  memset(&hub, 0, sizeof hub);
  hub.address = address;
  hub.heard_at = now;
  hub.used = 1;
  hub.state = FUNLINK_STATE_AVAILABLE;
  if (fields->state_ok) {
    if (fl_json_equals(data, fields->state, "connected")) hub.state = FUNLINK_STATE_CONNECTED;
    else if (fl_json_equals(data, fields->state, "dismissed")) hub.state = FUNLINK_STATE_DISMISSED;
    else if (fl_json_equals(data, fields->state, "unsupported")) hub.state = FUNLINK_STATE_UNSUPPORTED;
  }
  (void)fl_json_decode(data, fields->hub_id, hub.id, sizeof hub.id, &truncated_id);
  (void)fl_json_decode(data, fields->hub_name, hub.name, sizeof hub.name, &truncated_name);
  hub.truncated = (uint8_t)(truncated_id || truncated_name);

  for (i = 0; i < FUNLINK_MAX_HUBS; i++) {
    funlink_hub *entry = &peer->hubs[i];
    if (entry->used && entry->address == address && strcmp(entry->id, hub.id) == 0) {
      slot = entry;
      break;
    }
  }
  for (i = 0; slot == NULL && i < FUNLINK_MAX_HUBS; i++) {
    if (!peer->hubs[i].used) slot = &peer->hubs[i];
  }
  if (slot == NULL) { /* replace the hub heard longest ago */
    slot = &peer->hubs[0];
    for (i = 1; i < FUNLINK_MAX_HUBS; i++) {
      if ((uint32_t)(now - peer->hubs[i].heard_at) > (uint32_t)(now - slot->heard_at)) slot = &peer->hubs[i];
    }
  }
  *slot = hub;
  /* The callback gets a copy, so it may call back into the peer. */
  if (peer->platform.on_status != NULL) peer->platform.on_status(peer->platform.context, &hub);
}

static void on_beacon(funlink_peer *peer, uint32_t address, uint16_t port, const uint8_t *data,
                      size_t length, uint32_t now) {
  beacon_fields fields;
  if (length > FUNLINK_MAX_RECORD) return;
  memset(&fields, 0, sizeof fields);
  if (fl_json_walk(data, length, on_beacon_member, &fields) != 0) return;
  if (!fields.funlink_one || !fields.type_ok) return;
  if (fl_json_equals(data, fields.type, "query")) {
    schedule_answer(peer, address, port, now);
  } else if (fl_json_equals(data, fields.type, "status")) {
    if (!fields.id_ok || !fields.session_ok || !fields.hub_object || !fields.hub_id_ok || !fields.hub_name_ok) return;
    if (!fl_json_equals(data, fields.id, peer->id) || !fl_json_equals(data, fields.session, peer->session)) return;
    record_status(peer, data, &fields, address, now);
  }
}

/* ---- mDNS input ----------------------------------------------------------------------------- */

#if FUNLINK_ENABLE_MDNS
static uint16_t read_u16(const uint8_t *at) { return (uint16_t)(((unsigned)at[0] << 8) | at[1]); }

/* Whether `name` is <instance>._funlink._udp.local. */
static int is_instance(const funlink_peer *peer, const uint8_t *name, size_t size) {
  size_t label = (size_t)peer->instance[0] + 1u;
  return size == label + sizeof fl_service_name &&
         fl_dns_name_equal(name, label, peer->instance, label) &&
         fl_dns_name_equal(name + label, sizeof fl_service_name, fl_service_name, sizeof fl_service_name);
}

/* Whether `name` is funlink-<session>.local. */
static int is_host(const funlink_peer *peer, const uint8_t *name, size_t size) {
  uint8_t host[32];
  host[0] = 24;
  memcpy(host + 1, "funlink-", 8);
  memcpy(host + 9, peer->session, FUNLINK_SESSION_LENGTH);
  host[25] = 5;
  memcpy(host + 26, "local", 5);
  host[31] = 0;
  return fl_dns_name_equal(name, size, host, sizeof host);
}

static void on_mdns(funlink_peer *peer, const uint8_t *data, size_t length, uint32_t now) {
  uint16_t flags, questions, i;
  size_t at = 12;
  int asked = 0;
  if (length < 12u) return;
  flags = read_u16(data + 2);
  if ((flags & 0x8000u) != 0u || ((flags >> 11) & 0x0Fu) != 0u) return; /* responses, other opcodes */
  questions = read_u16(data + 4);
  for (i = 0; i < questions && i < FL_DNS_MAX_QUESTIONS && !asked; i++) {
    uint8_t name[FL_DNS_MAX_NAME];
    size_t size;
    uint16_t type, klass;
    if (fl_dns_read_name(data, length, &at, name, &size) != 0) return;
    if (length - at < 4u) return;
    type = read_u16(data + at);
    klass = (uint16_t)(read_u16(data + at + 2u) & 0x7FFFu); /* without the QU bit */
    at += 4u;
    if (klass != CLASS_IN && klass != CLASS_ANY) continue;
    if (fl_dns_name_equal(name, size, fl_service_name, sizeof fl_service_name)) {
      asked = type == TYPE_PTR || type == TYPE_ANY;
    } else if (is_instance(peer, name, size)) {
      asked = type == TYPE_SRV || type == TYPE_TXT || type == TYPE_ANY;
    } else if (is_host(peer, name, size)) {
      asked = type == TYPE_A || type == TYPE_ANY;
    }
  }
  if (!asked || peer->mdns_pending) return;
  peer->mdns_due = now + answer_delay(peer);
  /* RFC 6762: the same record goes out at most once a second; answer late rather than not. */
  if (peer->mdns_sent_once && !reached(now, peer->mdns_last + MDNS_GAP_MS) &&
      !reached(peer->mdns_due, peer->mdns_last + MDNS_GAP_MS)) {
    peer->mdns_due = peer->mdns_last + MDNS_GAP_MS;
  }
  peer->mdns_pending = 1;
}
#endif

void funlink_peer_on_datagram(funlink_peer *peer, funlink_socket socket, uint32_t address,
                              uint16_t port, const uint8_t *data, size_t length, uint32_t now) {
  if (peer == NULL || data == NULL || !peer->running || port == 0u || !is_lan_address(address)) return;
  if (socket == FUNLINK_SOCKET_MDNS) {
#if FUNLINK_ENABLE_MDNS
    if ((peer->transports & FUNLINK_TRANSPORT_MDNS) != 0u) on_mdns(peer, data, length, now);
#endif
  } else if (socket == FUNLINK_SOCKET_BEACON || socket == FUNLINK_SOCKET_SENDER) {
    if ((peer->transports & FUNLINK_TRANSPORT_BEACON) != 0u) on_beacon(peer, address, port, data, length, now);
  }
}

const char *funlink_peer_session(const funlink_peer *peer) { return peer != NULL ? peer->session : ""; }

const funlink_hub *funlink_peer_hub(const funlink_peer *peer, uint32_t now) {
  const funlink_hub *best = NULL;
  size_t i;
  if (peer == NULL) return NULL;
  for (i = 0; i < FUNLINK_MAX_HUBS; i++) {
    const funlink_hub *hub = &peer->hubs[i];
    if (!hub->used || (uint32_t)(now - hub->heard_at) > FUNLINK_HUB_EXPIRY_MS) continue;
    if (best == NULL || (hub->state == FUNLINK_STATE_CONNECTED && best->state != FUNLINK_STATE_CONNECTED) ||
        (hub->state == best->state && (uint32_t)(now - hub->heard_at) < (uint32_t)(now - best->heard_at))) {
      best = hub;
    }
  }
  return best;
}

const char *funlink_strerror(funlink_err err) {
  switch (err) {
    case FUNLINK_OK: return "ok";
    case FUNLINK_ERR_ARGUMENT: return "missing argument or unknown flag";
    case FUNLINK_ERR_ID: return "id must be 1 to 64 characters from A-Z a-z 0-9 . _ -";
    case FUNLINK_ERR_NAME: return "name must be 1 to 64 characters of valid UTF-8";
    case FUNLINK_ERR_VERSION: return "version must be up to 32 characters of valid UTF-8";
    case FUNLINK_ERR_SERVICES: return "a record needs 1 to FUNLINK_MAX_SERVICES services";
    case FUNLINK_ERR_PROTOCOL: return "protocol must be registered or x-<vendor>-<name>";
    case FUNLINK_ERR_SCHEME: return "scheme is missing, malformed or not the protocol's";
    case FUNLINK_ERR_LOCAL_SCHEME: return "unix and serial services cannot be announced on the network";
    case FUNLINK_ERR_PORT: return "port must be 1 to 65535";
    case FUNLINK_ERR_PATH: return "path must be empty or start with / and use URL characters";
    case FUNLINK_ERR_FEATURES: return "features must be up to 16 comma-separated items of 1 to 64 characters";
    case FUNLINK_ERR_EXT: return "ext must be a JSON object with reverse domain keys";
    case FUNLINK_ERR_TXT_ENTRY: return "a TXT entry exceeds 255 bytes";
    case FUNLINK_ERR_TOO_LARGE: return "the record exceeds 1200 bytes";
    case FUNLINK_ERR_TRANSPORTS: return "transport not available in this build";
    case FUNLINK_ERR_STATE: return "not allowed in this state";
  }
  return "unknown error";
}
