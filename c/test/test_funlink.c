/* SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception */

/* Unit tests of the Funlink core. Plain C, no framework: `make test` or `make sanitize`. */

#include <stdio.h>
#include <string.h>

#include "../src/funlink_internal.h"

static int checks, failures;

#define CHECK(condition)                                                     \
  do {                                                                       \
    checks++;                                                                \
    if (!(condition)) {                                                      \
      failures++;                                                            \
      fprintf(stderr, "%s:%d: CHECK failed: %s\n", __FILE__, __LINE__, #condition); \
    }                                                                        \
  } while (0)

/* ---- Mock platform ------------------------------------------------------------------------ */

#define MAX_SENT 64

typedef struct sent {
  funlink_socket socket;
  uint32_t address;
  uint16_t port;
  size_t length;
  uint8_t data[FUNLINK_MDNS_MAX];
} sent;

typedef struct mock {
  sent sent[MAX_SENT];
  size_t count;
  uint32_t random_value;
  uint32_t local;
  int statuses;
  funlink_hub last_hub;
} mock;

static mock m;

static int mock_send(void *context, funlink_socket socket, uint32_t address, uint16_t port,
                     const uint8_t *data, size_t length) {
  mock *self = (mock *)context;
  if (self->count < MAX_SENT && length <= sizeof self->sent[0].data) {
    sent *s = &self->sent[self->count++];
    s->socket = socket;
    s->address = address;
    s->port = port;
    s->length = length;
    memcpy(s->data, data, length);
  }
  return 0;
}

static uint32_t mock_random(void *context) {
  mock *self = (mock *)context;
  return self->random_value;
}

static uint32_t mock_local(void *context) { return ((mock *)context)->local; }

static void mock_status(void *context, const funlink_hub *hub) {
  mock *self = (mock *)context;
  self->statuses++;
  self->last_hub = *hub;
}

static funlink_platform platform(void) {
  funlink_platform p;
  memset(&p, 0, sizeof p);
  p.context = &m;
  p.send = mock_send;
  p.random = mock_random;
  p.local_address = mock_local;
  p.on_status = mock_status;
  return p;
}

static void reset_mock(void) {
  memset(&m, 0, sizeof m);
  m.random_value = 0x1234ABCDu; /* answer delay 20 + 0x1234ABCD % 101 */
  m.local = 0xC0A80142u;        /* 192.168.1.66 */
}

static uint32_t expected_delay(void) { return 20u + m.random_value % 101u; }

static const funlink_service sr6_service = {"tcode-udp", NULL, 8000, NULL, NULL};

static funlink_record sr6_record(void) {
  funlink_record r;
  memset(&r, 0, sizeof r);
  r.id = "sr6-a41c";
  r.name = "SR6";
  r.version = "1.0.0";
  r.services = &sr6_service;
  r.service_count = 1;
  return r;
}

static funlink_peer peer; /* large; keep it off the stack */

static void start_sr6(uint32_t now) {
  funlink_platform p = platform();
  funlink_record r = sr6_record();
  reset_mock();
  CHECK(funlink_peer_init(&peer, &p) == FUNLINK_OK);
  CHECK(funlink_peer_configure(&peer, &r, now) == FUNLINK_OK);
  CHECK(funlink_peer_start(&peer, now) == FUNLINK_OK);
}

static void datagram(funlink_socket socket, uint32_t address, uint16_t port, const char *text, uint32_t now) {
  funlink_peer_on_datagram(&peer, socket, address, port, (const uint8_t *)text, strlen(text), now);
}

static int sent_equals(size_t index, const char *text) {
  return index < m.count && m.sent[index].length == strlen(text) &&
         memcmp(m.sent[index].data, text, m.sent[index].length) == 0;
}

/* ---- Validation ----------------------------------------------------------------------------- */

static funlink_err validate_service(funlink_service service) {
  funlink_record r = sr6_record();
  r.services = &service;
  return funlink_record_validate(&r);
}

static void test_validation(void) {
  funlink_record r = sr6_record();
  funlink_service s = sr6_service;
  funlink_service many[FUNLINK_MAX_SERVICES + 1];
  char text[400];
  size_t i;

  CHECK(funlink_record_validate(&r) == FUNLINK_OK);
  CHECK(funlink_record_validate(NULL) == FUNLINK_ERR_ARGUMENT);

  r.id = "";
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_ID);
  r.id = "has space";
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_ID);
  r.id = NULL;
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_ID);
  memset(text, 'a', 65);
  text[65] = '\0';
  r.id = text;
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_ID);
  text[64] = '\0';
  CHECK(funlink_record_validate(&r) == FUNLINK_OK);
  r.id = "org.Example_player-2";
  CHECK(funlink_record_validate(&r) == FUNLINK_OK);

  r = sr6_record();
  r.name = "";
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_NAME);
  r.name = "bad \xC3\x28 utf8";
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_NAME);
  r.name = "overlong \xC0\xAF";
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_NAME);
  r.name = "surrogate \xED\xA0\x80";
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_NAME);
  /* 64 two-byte characters are fine, 65 are not */
  for (i = 0; i < 65; i++) memcpy(text + 2 * i, "\xC3\xA4", 2);
  text[130] = '\0';
  r.name = text;
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_NAME);
  text[128] = '\0';
  CHECK(funlink_record_validate(&r) == FUNLINK_OK);

  r = sr6_record();
  r.version = "123456789012345678901234567890123";
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_VERSION);
  r.version = "";
  CHECK(funlink_record_validate(&r) == FUNLINK_OK);

  r = sr6_record();
  r.service_count = 0;
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_SERVICES);
  for (i = 0; i < FUNLINK_MAX_SERVICES + 1u; i++) many[i] = sr6_service;
  r.services = many;
  r.service_count = FUNLINK_MAX_SERVICES + 1u;
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_SERVICES);
  r.service_count = FUNLINK_MAX_SERVICES;
  CHECK(funlink_record_validate(&r) == FUNLINK_OK);
  r.services = NULL;
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_SERVICES);

  s.protocol = "unknown";
  CHECK(validate_service(s) == FUNLINK_ERR_PROTOCOL);
  s.protocol = NULL;
  CHECK(validate_service(s) == FUNLINK_ERR_PROTOCOL);
  s.protocol = "x-acme";
  CHECK(validate_service(s) == FUNLINK_ERR_PROTOCOL);
  s.protocol = "x-acme-";
  CHECK(validate_service(s) == FUNLINK_ERR_PROTOCOL);
  s.protocol = "x--acme-a";
  CHECK(validate_service(s) == FUNLINK_ERR_PROTOCOL);
  s.protocol = "x-Acme-sync";
  CHECK(validate_service(s) == FUNLINK_ERR_PROTOCOL);
  s.protocol = "x-acme-sync-ws";
  CHECK(validate_service(s) == FUNLINK_ERR_SCHEME); /* custom protocols need a scheme */
  s.scheme = "ws";
  CHECK(validate_service(s) == FUNLINK_OK);
  s.scheme = "Ws";
  CHECK(validate_service(s) == FUNLINK_ERR_SCHEME);
  s.scheme = "unix";
  CHECK(validate_service(s) == FUNLINK_ERR_LOCAL_SCHEME);
  s = sr6_service;
  s.scheme = "http";
  CHECK(validate_service(s) == FUNLINK_ERR_SCHEME);
  s.protocol = "ofs-ws";
  s.scheme = "wss";
  CHECK(validate_service(s) == FUNLINK_OK);
  s.scheme = NULL;
  s.protocol = "mpv-ipc";
  CHECK(validate_service(s) == FUNLINK_ERR_LOCAL_SCHEME);
  s.protocol = "tcode-serial";
  CHECK(validate_service(s) == FUNLINK_ERR_LOCAL_SCHEME);

  s = sr6_service;
  s.port = 0;
  CHECK(validate_service(s) == FUNLINK_ERR_PORT);
  s.port = 65535;
  CHECK(validate_service(s) == FUNLINK_OK);

  s = sr6_service;
  s.path = "ofs";
  CHECK(validate_service(s) == FUNLINK_ERR_PATH);
  s.path = "/a b";
  CHECK(validate_service(s) == FUNLINK_ERR_PATH);
  s.path = "/a\"b";
  CHECK(validate_service(s) == FUNLINK_ERR_PATH);
  s.path = "/a%2";
  CHECK(validate_service(s) == FUNLINK_ERR_PATH);
  s.path = "/a%zz";
  CHECK(validate_service(s) == FUNLINK_ERR_PATH);
  s.path = "/ofs/a%20b?x=1&y=@";
  CHECK(validate_service(s) == FUNLINK_OK);
  s.path = "";
  CHECK(validate_service(s) == FUNLINK_OK);

  s = sr6_service;
  s.features = "range,speed";
  CHECK(validate_service(s) == FUNLINK_OK);
  s.features = ",range";
  CHECK(validate_service(s) == FUNLINK_ERR_FEATURES);
  s.features = "range,";
  CHECK(validate_service(s) == FUNLINK_ERR_FEATURES);
  s.features = "a,,b";
  CHECK(validate_service(s) == FUNLINK_ERR_FEATURES);
  s.features = "a,b,c,d,e,f,g,h,i,j,k,l,m,n,o,p";
  CHECK(validate_service(s) == FUNLINK_OK);
  s.features = "a,b,c,d,e,f,g,h,i,j,k,l,m,n,o,p,q";
  CHECK(validate_service(s) == FUNLINK_ERR_FEATURES);
  memset(text, 'f', 65);
  text[65] = '\0';
  s.features = text;
  CHECK(validate_service(s) == FUNLINK_ERR_FEATURES);
  /* 16 features of 16 characters: f0 is 3 + 16 * 17 - 1 = 274 bytes */
  for (i = 0; i < 16; i++) {
    memset(text + i * 17, 'a' + (int)i, 16);
    text[i * 17 + 16] = ',';
  }
  text[16 * 17 - 1] = '\0';
  s.features = text;
  CHECK(validate_service(s) == FUNLINK_ERR_TXT_ENTRY);
  r = sr6_record();
  r.services = &s;
  r.transports = FUNLINK_TRANSPORT_BEACON; /* no TXT: fine */
  CHECK(funlink_record_validate(&r) == FUNLINK_OK);

  r = sr6_record();
  r.ext = "{\"org.example\":{\"a\":[1,2,{\"b\":null}]},\"org.fapland.x-y\":true}";
  CHECK(funlink_record_validate(&r) == FUNLINK_OK);
  r.ext = "{}";
  CHECK(funlink_record_validate(&r) == FUNLINK_OK);
  r.ext = "[]";
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_EXT);
  r.ext = "{\"example\":1}";
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_EXT);
  r.ext = "{\"org..example\":1}";
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_EXT);
  r.ext = "{\"org.example\":1,}";
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_EXT);
  r.ext = "{\"org.example\":1} x";
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_EXT);
  r.ext = "{\"org\\u002eexample\":1}"; /* escapes in keys are decoded */
  CHECK(funlink_record_validate(&r) == FUNLINK_OK);
  /* An ext that pushes the beacon over 1200 bytes */
  memcpy(text, "{\"org.example\":\"", 16);
  memset(text + 16, 'x', 300);
  memcpy(text + 316, "\"}", 3);
  r.ext = text;
  CHECK(funlink_record_validate(&r) == FUNLINK_OK);
  r.name = "1234567890123456789012345678901234567890123456789012345678901234";
  for (i = 0; i < FUNLINK_MAX_SERVICES; i++) {
    many[i] = sr6_service;
    many[i].path = "/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
  }
  r.services = many;
  r.service_count = FUNLINK_MAX_SERVICES;
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_TOO_LARGE);

  r = sr6_record();
  r.transports = 4;
  CHECK(funlink_record_validate(&r) == FUNLINK_ERR_ARGUMENT);
  CHECK(strcmp(funlink_strerror(FUNLINK_ERR_TOO_LARGE), "the record exceeds 1200 bytes") == 0);
}

/* ---- Writer and JSON ----------------------------------------------------------------------- */

static void test_writer(void) {
  uint8_t buffer[8];
  fl_writer w;
  char out[8];
  int truncated;
  const uint8_t text[] = "x\xC3\xA4\xC3\xA4\xC3\xA4\xC3\xA4"; /* x and 4 umlauts: 9 bytes */
  fl_span span = {0, 9};

  fl_writer_init(&w, buffer, sizeof buffer);
  fl_put_text(&w, "12345");
  fl_put_u32(&w, 1); /* does not fit: nothing written */
  CHECK(w.failed && w.length == 5);
  fl_put_byte(&w, 'x');
  CHECK(w.length == 5); /* stays failed */

  fl_writer_init(&w, buffer, sizeof buffer);
  fl_put_json_string(&w, "a\"b\"cdef", 8);
  CHECK(w.failed && w.length <= sizeof buffer);

  fl_writer_init(&w, NULL, 4);
  fl_put_text(&w, "1234");
  CHECK(!w.failed && w.length == 4);
  fl_put_byte(&w, '5');
  CHECK(w.failed);

  fl_writer_init(&w, buffer, sizeof buffer);
  fl_put_decimal(&w, 0);
  fl_put_decimal(&w, 4294967u);
  CHECK(!w.failed && w.length == 8 && memcmp(buffer, "04294967", 8) == 0);

  /* Decoding cuts at a character boundary: x + 3 umlauts = 7 bytes + NUL */
  CHECK(fl_json_decode(text, span, out, sizeof out, &truncated) == 7 && truncated && strcmp(out, "x\xC3\xA4\xC3\xA4\xC3\xA4") == 0);
  CHECK(fl_json_decode(text, span, out, 1, &truncated) == 0 && truncated && out[0] == '\0');
}

static void test_json_escape(void) {
  uint8_t buffer[128];
  fl_writer w;
  const char *input = "q\"b\\s/\x01\x1f\b\f\n\r\t\x7f \xC3\xA4\xF0\x9F\x98\x80";
  const char *expected = "\"q\\\"b\\\\s/\\u0001\\u001f\\b\\f\\n\\r\\t\x7f \xC3\xA4\xF0\x9F\x98\x80\"";
  fl_writer_init(&w, buffer, sizeof buffer);
  fl_put_json_string(&w, input, strlen(input));
  CHECK(!w.failed && w.length == strlen(expected) && memcmp(buffer, expected, w.length) == 0);
  /* and it reads back to the same bytes */
  {
    fl_span span = {1, w.length - 1};
    char out[64];
    int truncated;
    CHECK(fl_json_decode(buffer, span, out, sizeof out, &truncated) == strlen(input) && !truncated &&
          strcmp(out, input) == 0);
  }
}

static int count_values(void *context, const uint8_t *data, const fl_json_event *event) {
  (void)data;
  (void)event;
  (*(int *)context)++;
  return 0;
}

static int json_ok(const char *text) {
  int count = 0;
  return fl_json_walk((const uint8_t *)text, strlen(text), count_values, &count) == 0;
}

static void test_json_reader(void) {
  char deep[80];
  int count = 0;
  CHECK(json_ok("{}"));
  CHECK(json_ok(" \t\r\n{ \"a\" : [ 1 , -0.5e+3 , true , false , null , \"\\u00e4\\ud83d\\ude00\" , { } , [ ] ] } \n"));
  CHECK(fl_json_walk((const uint8_t *)"{\"a\":[1,{\"b\":2}],\"c\":\"d\"}", 25, count_values, &count) == 0 && count == 5);
  CHECK(!json_ok(""));
  CHECK(!json_ok("[]"));
  CHECK(!json_ok("\"x\""));
  CHECK(!json_ok("{"));
  CHECK(!json_ok("{\"a\"}"));
  CHECK(!json_ok("{\"a\":}"));
  CHECK(!json_ok("{\"a\":1,}"));
  CHECK(!json_ok("{\"a\":[1,]}"));
  CHECK(!json_ok("{\"a\":1}}"));
  CHECK(!json_ok("{\"a\":1]"));
  CHECK(!json_ok("{\"a\":[1}"));
  CHECK(!json_ok("{\"a\":01}"));
  CHECK(!json_ok("{\"a\":1.}"));
  CHECK(!json_ok("{\"a\":.5}"));
  CHECK(!json_ok("{\"a\":1e}"));
  CHECK(!json_ok("{\"a\":-}"));
  CHECK(!json_ok("{\"a\":+1}"));
  CHECK(!json_ok("{\"a\":tru}"));
  CHECK(!json_ok("{\"a\":truex}"));
  CHECK(!json_ok("{\"a\":\"\x01\"}"));
  CHECK(!json_ok("{\"a\":\"\\x\"}"));
  CHECK(!json_ok("{\"a\":\"\\u12\"}"));
  CHECK(!json_ok("{\"a\":\"\\ud800\"}"));
  CHECK(!json_ok("{\"a\":\"\\udc00\"}"));
  CHECK(!json_ok("{\"a\":\"\\ud800\\u0041\"}"));
  CHECK(!json_ok("{\"a\":\"\xC0\xAF\"}"));
  CHECK(!json_ok("{\"a\":\"\xFF\"}"));
  CHECK(!json_ok("{\"a\":\"\xE2\x82\"}"));
  CHECK(!json_ok("{\"a\":\"unterminated}"));
  CHECK(!json_ok("{'a':1}"));
  CHECK(!json_ok("\xEF\xBB\xBF{}"));
  CHECK(!json_ok("{\"a\":1} {}"));
  CHECK(fl_json_walk((const uint8_t *)"{\"a\":1}\0", 8, NULL, NULL) != 0); /* NUL after the object */
  CHECK(fl_json_walk(NULL, 0, NULL, NULL) != 0);
  /* Nesting: the top object and FUNLINK_JSON_MAX_DEPTH - 1 arrays pass, one more array fails */
  for (count = FUNLINK_JSON_MAX_DEPTH - 1; count <= FUNLINK_JSON_MAX_DEPTH; count++) {
    size_t at = 0, k;
    memcpy(deep, "{\"a\":", 5);
    at = 5;
    for (k = 0; k < (size_t)count; k++) deep[at++] = '[';
    for (k = 0; k < (size_t)count; k++) deep[at++] = ']';
    deep[at++] = '}';
    deep[at] = '\0';
    CHECK(json_ok(deep) == (count < FUNLINK_JSON_MAX_DEPTH));
  }
}

/* ---- Beacon ------------------------------------------------------------------------------------ */

static const char *sr6_announce =
    "{\"funlink\":1,\"type\":\"announce\",\"id\":\"sr6-a41c\",\"session\":\"1234abcd1234abcd\","
    "\"name\":\"SR6\",\"version\":\"1.0.0\",\"services\":[{\"protocol\":\"tcode-udp\","
    "\"endpoint\":\"udp://0.0.0.0:8000\"}]}";

static void test_beacon_announce(void) {
  size_t i;
  start_sr6(1000);
  CHECK(strcmp(funlink_peer_session(&peer), "1234abcd1234abcd") == 0);
  /* start: beacon to group and broadcast, then the mDNS announce */
  CHECK(m.count == 3);
  CHECK(sent_equals(0, sr6_announce));
  CHECK(m.sent[0].socket == FUNLINK_SOCKET_SENDER && m.sent[0].address == FUNLINK_BEACON_GROUP && m.sent[0].port == 37420);
  CHECK(sent_equals(1, sr6_announce));
  CHECK(m.sent[1].socket == FUNLINK_SOCKET_SENDER && m.sent[1].address == FUNLINK_BROADCAST && m.sent[1].port == 37420);
  CHECK(m.sent[2].socket == FUNLINK_SOCKET_MDNS && m.sent[2].address == FUNLINK_MDNS_GROUP && m.sent[2].port == 5353);

  m.count = 0;
  funlink_peer_poll(&peer, 5999);
  CHECK(m.count == 1); /* only the second mDNS announce at +1 s */
  CHECK(m.sent[0].socket == FUNLINK_SOCKET_MDNS);
  m.count = 0;
  funlink_peer_poll(&peer, 6000);
  CHECK(m.count == 2 && sent_equals(0, sr6_announce));
  m.count = 0;
  for (i = 6001; i < 11000; i += 7) funlink_peer_poll(&peer, (uint32_t)i);
  CHECK(m.count == 0);
  funlink_peer_poll(&peer, 11000);
  CHECK(m.count == 2);

  /* escaping and features */
  {
    funlink_platform p = platform();
    funlink_service services[2] = {{"ofs-ws", NULL, 8080, "/ofs", "range,\xC3\xA4"}, {"x-acme-sync", "udp", 9, NULL, NULL}};
    funlink_record r = sr6_record();
    const char *expected =
        "{\"funlink\":1,\"type\":\"announce\",\"id\":\"sr6-a41c\",\"session\":\"1234abcd1234abcd\","
        "\"name\":\"A \\\"q\\\" \\\\ \\n\\u0001 \xC3\xA4\",\"services\":[{\"protocol\":\"ofs-ws\","
        "\"endpoint\":\"ws://0.0.0.0:8080/ofs\",\"features\":[\"range\",\"\xC3\xA4\"]},"
        "{\"protocol\":\"x-acme-sync\",\"endpoint\":\"udp://0.0.0.0:9\"}],\"ext\":{\"org.example\":[1]}}";
    reset_mock();
    r.name = "A \"q\" \\ \n\x01 \xC3\xA4";
    r.version = NULL;
    r.services = services;
    r.service_count = 2;
    r.ext = "{\"org.example\":[1]}";
    r.transports = FUNLINK_TRANSPORT_BEACON;
    CHECK(funlink_peer_init(&peer, &p) == FUNLINK_OK);
    CHECK(funlink_peer_configure(&peer, &r, 0) == FUNLINK_OK);
    CHECK(funlink_peer_start(&peer, 0) == FUNLINK_OK);
    CHECK(m.count == 2 && sent_equals(0, expected));
    CHECK(json_ok(expected));
  }

  /* stop sends bye */
  start_sr6(0);
  m.count = 0;
  funlink_peer_stop(&peer, 10);
  CHECK(m.count == 3);
  CHECK(sent_equals(0, "{\"funlink\":1,\"type\":\"bye\",\"id\":\"sr6-a41c\",\"session\":\"1234abcd1234abcd\"}"));
  CHECK(m.sent[1].address == FUNLINK_BROADCAST);
  m.count = 0;
  funlink_peer_poll(&peer, 100000);
  datagram(FUNLINK_SOCKET_BEACON, 0xC0A80105u, 4000, "{\"funlink\":1,\"type\":\"query\"}", 100000);
  funlink_peer_poll(&peer, 100200);
  CHECK(m.count == 0); /* silent once stopped */
}

static void test_query_answers(void) {
  const uint32_t hub = 0xC0A80105u; /* 192.168.1.5 */
  uint32_t delay;
  size_t i;
  start_sr6(0);
  funlink_peer_poll(&peer, 1000); /* second mDNS announce */
  m.count = 0;
  delay = expected_delay();
  CHECK(delay >= 20 && delay <= 120);

  datagram(FUNLINK_SOCKET_BEACON, hub, 41000, "{\"funlink\":1,\"type\":\"query\"}", 2000);
  CHECK(m.count == 0);
  funlink_peer_poll(&peer, 2000 + delay - 1);
  CHECK(m.count == 0);
  funlink_peer_poll(&peer, 2000 + delay);
  CHECK(m.count == 1 && sent_equals(0, sr6_announce));
  CHECK(m.sent[0].socket == FUNLINK_SOCKET_SENDER && m.sent[0].address == hub && m.sent[0].port == 41000);

  /* at most once per second for each source */
  m.count = 0;
  datagram(FUNLINK_SOCKET_BEACON, hub, 41000, "{\"funlink\":1,\"type\":\"query\"}", 2500);
  funlink_peer_poll(&peer, 2900);
  CHECK(m.count == 0);
  datagram(FUNLINK_SOCKET_SENDER, hub, 41001, "{\"type\":\"query\",\"funlink\":1.0,\"x\":[{}]}", 3000);
  funlink_peer_poll(&peer, 3000 + delay);
  CHECK(m.count == 1 && m.sent[0].port == 41001);

  /* things to ignore */
  funlink_peer_poll(&peer, 5000); /* the periodic announce */
  m.count = 0;
  datagram(FUNLINK_SOCKET_BEACON, 0x08080808u, 41000, "{\"funlink\":1,\"type\":\"query\"}", 5000); /* public */
  datagram(FUNLINK_SOCKET_BEACON, 0xC0A80106u, 0, "{\"funlink\":1,\"type\":\"query\"}", 5000);     /* port 0 */
  datagram(FUNLINK_SOCKET_BEACON, 0xC0A80107u, 1, "{\"funlink\":2,\"type\":\"query\"}", 5000);
  datagram(FUNLINK_SOCKET_BEACON, 0xC0A80108u, 1, "{\"funlink\":\"1\",\"type\":\"query\"}", 5000);
  datagram(FUNLINK_SOCKET_BEACON, 0xC0A80109u, 1, "{\"funlink\":1,\"type\":\"query\"", 5000);
  datagram(FUNLINK_SOCKET_BEACON, 0xC0A8010Au, 1, "{\"funlink\":1,\"type\":\"shout\"}", 5000);
  datagram(FUNLINK_SOCKET_BEACON, 0xC0A8010Bu, 1, "{\"funlink\":1,\"type\":\"query\",\"funlink\":2}", 5000);
  datagram(FUNLINK_SOCKET_BEACON, 0xC0A8010Cu, 1, "[{\"funlink\":1,\"type\":\"query\"}]", 5000);
  datagram(FUNLINK_SOCKET_MDNS, 0xC0A8010Du, 1, "{\"funlink\":1,\"type\":\"query\"}", 5000);
  {
    char big[1300];
    memset(big, ' ', sizeof big);
    memcpy(big, "{\"funlink\":1,\"type\":\"query\"}", 28);
    funlink_peer_on_datagram(&peer, FUNLINK_SOCKET_BEACON, 0xC0A8010Eu, 1, (const uint8_t *)big, 1201, 5000);
    funlink_peer_on_datagram(&peer, FUNLINK_SOCKET_BEACON, 0xC0A8010Eu, 2, (const uint8_t *)big, 1200, 5000);
  }
  funlink_peer_poll(&peer, 5200);
  CHECK(m.count == 1 && m.sent[0].port == 2); /* only the 1200-byte one */

  /* escaped type, and private ranges */
  m.count = 0;
  datagram(FUNLINK_SOCKET_BEACON, 0x0A000001u, 7, "{\"funlink\":1e0,\"type\":\"\\u0071uery\"}", 6000);
  datagram(FUNLINK_SOCKET_BEACON, 0xAC100001u, 8, "{\"funlink\":1,\"type\":\"query\"}", 6000);
  datagram(FUNLINK_SOCKET_BEACON, 0xAC200001u, 9, "{\"funlink\":1,\"type\":\"query\"}", 6000); /* 172.32: public */
  datagram(FUNLINK_SOCKET_BEACON, 0xA9FE0001u, 10, "{\"funlink\":1,\"type\":\"query\"}", 6000);
  datagram(FUNLINK_SOCKET_BEACON, 0x7F000001u, 11, "{\"funlink\":1,\"type\":\"query\"}", 6000);
  funlink_peer_poll(&peer, 6200);
  CHECK(m.count == 4);

  /* a flood from many sources fills the slots; the rest is dropped, never queued */
  m.count = 0;
  for (i = 0; i < FUNLINK_ANSWER_SLOTS + 5u; i++) {
    datagram(FUNLINK_SOCKET_BEACON, 0xC0A80200u + (uint32_t)i, 5, "{\"funlink\":1,\"type\":\"query\"}", 8000);
  }
  funlink_peer_poll(&peer, 8200);
  CHECK(m.count == FUNLINK_ANSWER_SLOTS);
  /* a second later the slots are free again */
  m.count = 0;
  funlink_peer_poll(&peer, 9100);
  datagram(FUNLINK_SOCKET_BEACON, 0xC0A80300u, 5, "{\"funlink\":1,\"type\":\"query\"}", 9100);
  funlink_peer_poll(&peer, 9300);
  CHECK(m.count == 1);
}

static void test_status(void) {
  const funlink_hub *hub;
  char long_name[600];
  start_sr6(0);
  CHECK(funlink_peer_hub(&peer, 0) == NULL);
  datagram(FUNLINK_SOCKET_SENDER, 0xC0A80105u, 37420,
           "{\"funlink\":1,\"type\":\"status\",\"id\":\"sr6-a41c\",\"session\":\"1234abcd1234abcd\","
           "\"hub\":{\"id\":\"4b1e\",\"name\":\"RustyFunPlayer\",\"version\":\"0.1.0\"},"
           "\"supported\":[\"tcode-udp\"],\"state\":\"connected\"}",
           100);
  hub = funlink_peer_hub(&peer, 100);
  CHECK(hub != NULL && strcmp(hub->name, "RustyFunPlayer") == 0 && strcmp(hub->id, "4b1e") == 0);
  CHECK(hub != NULL && hub->state == FUNLINK_STATE_CONNECTED && hub->address == 0xC0A80105u && !hub->truncated);
  CHECK(m.statuses == 1 && strcmp(m.last_hub.name, "RustyFunPlayer") == 0);

  /* wrong session, wrong id, missing hub id, hub not an object, unknown type: ignored */
  datagram(FUNLINK_SOCKET_SENDER, 0xC0A80106u, 1,
           "{\"funlink\":1,\"type\":\"status\",\"id\":\"sr6-a41c\",\"session\":\"other\",\"hub\":{\"id\":\"x\",\"name\":\"X\"}}", 200);
  datagram(FUNLINK_SOCKET_SENDER, 0xC0A80106u, 1,
           "{\"funlink\":1,\"type\":\"status\",\"id\":\"sr6\",\"session\":\"1234abcd1234abcd\",\"hub\":{\"id\":\"x\",\"name\":\"X\"}}", 200);
  datagram(FUNLINK_SOCKET_SENDER, 0xC0A80106u, 1,
           "{\"funlink\":1,\"type\":\"status\",\"id\":\"sr6-a41c\",\"session\":\"1234abcd1234abcd\",\"hub\":{\"name\":\"X\"}}", 200);
  datagram(FUNLINK_SOCKET_SENDER, 0xC0A80106u, 1,
           "{\"funlink\":1,\"type\":\"status\",\"id\":\"sr6-a41c\",\"session\":\"1234abcd1234abcd\",\"hub\":{\"id\":\"x\",\"name\":\"X\"},\"hub\":1}", 200);
  datagram(FUNLINK_SOCKET_SENDER, 0xC0A80106u, 1,
           "{\"funlink\":1,\"type\":\"status\",\"id\":\"sr6-a41c\",\"session\":\"1234abcd1234abcd\",\"hub\":[{\"id\":\"x\",\"name\":\"X\"}]}", 200);
  CHECK(m.statuses == 1);

  /* second hub, unknown state counts as available; the connected one stays preferred */
  datagram(FUNLINK_SOCKET_BEACON, 0xC0A80107u, 1,
           "{\"funlink\":1,\"type\":\"status\",\"id\":\"sr6-a41c\",\"session\":\"1234abcd1234abcd\","
           "\"hub\":{\"id\":\"h2\",\"name\":\"Other \\\"Hub\\\"\"},\"state\":\"weird\"}",
           300);
  CHECK(m.statuses == 2 && m.last_hub.state == FUNLINK_STATE_AVAILABLE && strcmp(m.last_hub.name, "Other \"Hub\"") == 0);
  hub = funlink_peer_hub(&peer, 300);
  CHECK(hub != NULL && strcmp(hub->name, "RustyFunPlayer") == 0);

  /* a long name is cut at a character boundary */
  {
    size_t i, at;
    static const char head[] = "{\"funlink\":1,\"type\":\"status\",\"id\":\"sr6-a41c\",\"session\":\"1234abcd1234abcd\",\"hub\":{\"id\":\"h3\",\"name\":\"";
    memcpy(long_name, head, sizeof head);
    at = sizeof head - 1;
    for (i = 0; i < 60; i++) {
      memcpy(long_name + at, "\\u00e4", 6);
      at += 6;
      if (at > sizeof long_name - 16) break;
    }
    memcpy(long_name + at, "\"}}", 4);
    reset_mock();
    funlink_peer_on_datagram(&peer, FUNLINK_SOCKET_SENDER, 0xC0A80108u, 1, (const uint8_t *)long_name, strlen(long_name), 400);
    CHECK(m.statuses == 1 && m.last_hub.truncated);
    CHECK(fl_utf8_count((const uint8_t *)m.last_hub.name, strlen(m.last_hub.name)) != SIZE_MAX);
    CHECK(strlen(m.last_hub.name) < FUNLINK_HUB_NAME_BYTES);
  }

  /* expiry after 15 seconds */
  CHECK(funlink_peer_hub(&peer, 15100) != NULL);
  CHECK(funlink_peer_hub(&peer, 15500) == NULL);
  funlink_peer_poll(&peer, 15500);
  CHECK(!peer.hubs[0].used && !peer.hubs[1].used);
}

/* ---- DNS -------------------------------------------------------------------------------------- */

typedef struct dns_record {
  uint8_t name[FL_DNS_MAX_NAME];
  size_t name_length;
  uint16_t type, klass;
  uint32_t ttl;
  size_t rdata_at, rdata_length;
} dns_record;

static uint16_t u16_at(const uint8_t *p) { return (uint16_t)((p[0] << 8) | p[1]); }
static uint32_t u32_at(const uint8_t *p) { return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) | ((uint32_t)p[2] << 8) | p[3]; }

/* Decodes all records of a response; returns their count or -1. */
static int decode_response(const uint8_t *p, size_t length, dns_record *records, int max) {
  size_t at = 12;
  int count, i;
  if (length < 12) return -1;
  count = u16_at(p + 6) + u16_at(p + 8) + u16_at(p + 10);
  if (u16_at(p + 4) != 0 || count > max) return -1;
  for (i = 0; i < count; i++) {
    dns_record *r = &records[i];
    if (fl_dns_read_name(p, length, &at, r->name, &r->name_length) != 0 || length - at < 10) return -1;
    r->type = u16_at(p + at);
    r->klass = u16_at(p + at + 2);
    r->ttl = u32_at(p + at + 4);
    r->rdata_length = u16_at(p + at + 8);
    r->rdata_at = at + 10;
    at += 10;
    if (length - at < r->rdata_length) return -1;
    at += r->rdata_length;
  }
  return at == length ? count : -1;
}

static int txt_has(const uint8_t *p, const dns_record *r, const char *entry) {
  size_t at = r->rdata_at, end = r->rdata_at + r->rdata_length;
  while (at < end) {
    size_t size = p[at];
    if (size == strlen(entry) && memcmp(p + at + 1, entry, size) == 0) return 1;
    at += 1 + size;
  }
  return 0;
}

static size_t mdns_sent(void) {
  size_t i, n = 0;
  for (i = 0; i < m.count; i++) n += m.sent[i].socket == FUNLINK_SOCKET_MDNS;
  return n;
}

static const uint8_t ptr_query[] = {0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 8, '_', 'f', 'u', 'n', 'l', 'i', 'n', 'k',
                                    4, '_', 'u', 'd', 'p', 5, 'l', 'o', 'c', 'a', 'l', 0, 0, 12, 0, 1};

static void test_mdns(void) {
  dns_record records[8];
  const uint8_t *p;
  uint8_t name[FL_DNS_MAX_NAME];
  size_t name_length, at;
  uint32_t delay;
  static const uint8_t instance_name[] = {12, 'S', 'R', '6', ' ', '1', '2', '3', '4', 'a', 'b', 'c', 'd',
                                          8, '_', 'f', 'u', 'n', 'l', 'i', 'n', 'k', 4, '_', 'u', 'd', 'p', 5, 'l', 'o', 'c', 'a', 'l', 0};
  static const uint8_t host_name[] = {24, 'f', 'u', 'n', 'l', 'i', 'n', 'k', '-', '1', '2', '3', '4', 'a', 'b', 'c', 'd',
                                      '1', '2', '3', '4', 'a', 'b', 'c', 'd', 5, 'l', 'o', 'c', 'a', 'l', 0};

  start_sr6(0);
  CHECK(m.count == 3);
  p = m.sent[2].data;
  CHECK(u16_at(p + 2) == 0x8400);
  CHECK(decode_response(p, m.sent[2].length, records, 8) == 4);
  CHECK(records[0].type == 12 && records[0].ttl == 15 && records[0].klass == 1);
  CHECK(fl_dns_name_equal(records[0].name, records[0].name_length, fl_service_name, sizeof fl_service_name));
  at = records[0].rdata_at;
  CHECK(fl_dns_read_name(p, m.sent[2].length, &at, name, &name_length) == 0 &&
        fl_dns_name_equal(name, name_length, instance_name, sizeof instance_name));
  CHECK(records[1].type == 33 && records[1].ttl == 15 && records[1].klass == 0x8001);
  CHECK(fl_dns_name_equal(records[1].name, records[1].name_length, instance_name, sizeof instance_name));
  CHECK(u16_at(p + records[1].rdata_at + 4) == 8000);
  at = records[1].rdata_at + 6;
  CHECK(fl_dns_read_name(p, m.sent[2].length, &at, name, &name_length) == 0 &&
        fl_dns_name_equal(name, name_length, host_name, sizeof host_name));
  CHECK(records[2].type == 16 && records[2].ttl == 15 && records[2].klass == 0x8001);
  CHECK(p[records[2].rdata_at] == 3 && memcmp(p + records[2].rdata_at + 1, "v=1", 3) == 0); /* v first */
  CHECK(txt_has(p, &records[2], "id=sr6-a41c") && txt_has(p, &records[2], "s=1234abcd1234abcd"));
  CHECK(txt_has(p, &records[2], "n=SR6") && txt_has(p, &records[2], "ver=1.0.0"));
  CHECK(txt_has(p, &records[2], "p0=tcode-udp udp://0.0.0.0:8000") && !txt_has(p, &records[2], "f0="));
  CHECK(records[3].type == 1 && records[3].ttl == 120 && records[3].rdata_length == 4 &&
        u32_at(p + records[3].rdata_at) == 0xC0A80142u);
  CHECK(fl_dns_name_equal(records[3].name, records[3].name_length, host_name, sizeof host_name));

  /* second announce at +1 s; then a PTR query answered after the delay */
  m.count = 0;
  funlink_peer_poll(&peer, 999);
  CHECK(m.count == 0);
  funlink_peer_poll(&peer, 1000);
  CHECK(m.count == 1 && m.sent[0].socket == FUNLINK_SOCKET_MDNS);
  m.count = 0;
  delay = expected_delay();
  funlink_peer_on_datagram(&peer, FUNLINK_SOCKET_MDNS, 0xC0A80105u, 5353, ptr_query, sizeof ptr_query, 3000);
  funlink_peer_on_datagram(&peer, FUNLINK_SOCKET_MDNS, 0xC0A80106u, 5353, ptr_query, sizeof ptr_query, 3001);
  funlink_peer_poll(&peer, 3000 + delay - 1);
  CHECK(m.count == 0);
  funlink_peer_poll(&peer, 3000 + delay);
  CHECK(m.count == 1 && m.sent[0].address == FUNLINK_MDNS_GROUP && m.sent[0].port == 5353);
  funlink_peer_poll(&peer, 3500);
  CHECK(m.count == 1); /* both queries, one answer */

  /* a query within a second of the last answer waits for that second */
  m.count = 0;
  funlink_peer_on_datagram(&peer, FUNLINK_SOCKET_MDNS, 0xC0A80105u, 5353, ptr_query, sizeof ptr_query, 3200);
  funlink_peer_poll(&peer, 3000 + delay + 999);
  CHECK(m.count == 0);
  funlink_peer_poll(&peer, 3000 + delay + 1000);
  CHECK(m.count == 1);

  /* questions for the instance (TXT, case-insensitive), the host (A) and others */
  {
    uint8_t q[128];
    size_t n = 0;
    static const uint8_t head[12] = {0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0};
    memcpy(q, head, 12);
    n = 12;
    memcpy(q + n, instance_name, sizeof instance_name);
    q[n + 1] = 's'; /* "sR6" */
    q[n + 15] = 'F'; /* "_Funlink" */
    n += sizeof instance_name;
    q[n++] = 0;
    q[n++] = 16;
    q[n++] = 0x80; /* QU bit */
    q[n++] = 1;
    m.count = 0;
    funlink_peer_on_datagram(&peer, FUNLINK_SOCKET_MDNS, 0xC0A80105u, 5353, q, n, 10000);
    funlink_peer_poll(&peer, 10200);
    CHECK(mdns_sent() == 1);

    n = 12;
    memcpy(q + n, host_name, sizeof host_name);
    n += sizeof host_name;
    q[n++] = 0;
    q[n++] = 1;
    q[n++] = 0;
    q[n++] = 1;
    m.count = 0;
    funlink_peer_on_datagram(&peer, FUNLINK_SOCKET_MDNS, 0xC0A80105u, 5353, q, n, 20000);
    funlink_peer_poll(&peer, 20200);
    CHECK(mdns_sent() == 1);

    /* PTR for the instance name, TXT for the service type, a response, class CH: no answer */
    m.count = 0;
    q[n - 3] = 12;
    funlink_peer_on_datagram(&peer, FUNLINK_SOCKET_MDNS, 0xC0A80105u, 5353, q, n, 30000);
    memcpy(q, ptr_query, sizeof ptr_query);
    q[34] = 16;
    funlink_peer_on_datagram(&peer, FUNLINK_SOCKET_MDNS, 0xC0A80105u, 5353, q, sizeof ptr_query, 30000);
    memcpy(q, ptr_query, sizeof ptr_query);
    q[2] = 0x84;
    funlink_peer_on_datagram(&peer, FUNLINK_SOCKET_MDNS, 0xC0A80105u, 5353, q, sizeof ptr_query, 30000);
    memcpy(q, ptr_query, sizeof ptr_query);
    q[36] = 3;
    funlink_peer_on_datagram(&peer, FUNLINK_SOCKET_MDNS, 0xC0A80105u, 5353, q, sizeof ptr_query, 30000);
    funlink_peer_on_datagram(&peer, FUNLINK_SOCKET_MDNS, 0x08080808u, 5353, ptr_query, sizeof ptr_query, 30000);
    funlink_peer_on_datagram(&peer, FUNLINK_SOCKET_MDNS, 0xC0A80105u, 5353, ptr_query, sizeof ptr_query - 1, 30000);
    funlink_peer_on_datagram(&peer, FUNLINK_SOCKET_BEACON, 0xC0A80105u, 5353, ptr_query, sizeof ptr_query, 30000);
    funlink_peer_poll(&peer, 30500);
    CHECK(mdns_sent() == 0);
    /* the matching question may come second; ANY matches too */
    memcpy(q, ptr_query, sizeof ptr_query);
    q[5] = 2;
    q[34] = 16;
    memcpy(q + sizeof ptr_query, "\xC0\x0C\x00\xFF\x00\x01", 6);
    funlink_peer_on_datagram(&peer, FUNLINK_SOCKET_MDNS, 0xC0A80105u, 5353, q, sizeof ptr_query + 6, 31000);
    funlink_peer_poll(&peer, 31500);
    CHECK(mdns_sent() == 1);
  }

  /* goodbye: same records with TTL 0, and the beacon bye */
  m.count = 0;
  funlink_peer_stop(&peer, 40000);
  CHECK(m.count == 3 && m.sent[2].socket == FUNLINK_SOCKET_MDNS);
  p = m.sent[2].data;
  CHECK(decode_response(p, m.sent[2].length, records, 8) == 4);
  CHECK(records[0].ttl == 0 && records[1].ttl == 0 && records[2].ttl == 0 && records[3].ttl == 0);

  /* without a local address there is no A record */
  {
    funlink_platform pl = platform();
    funlink_record r = sr6_record();
    reset_mock();
    m.local = 0;
    CHECK(funlink_peer_init(&peer, &pl) == FUNLINK_OK);
    r.transports = FUNLINK_TRANSPORT_MDNS;
    CHECK(funlink_peer_configure(&peer, &r, 0) == FUNLINK_OK);
    CHECK(funlink_peer_start(&peer, 0) == FUNLINK_OK);
    CHECK(m.count == 1 && decode_response(m.sent[0].data, m.sent[0].length, records, 8) == 3);
    /* beacon datagrams are ignored without the beacon transport */
    datagram(FUNLINK_SOCKET_BEACON, 0xC0A80105u, 1, "{\"funlink\":1,\"type\":\"query\"}", 10);
    funlink_peer_poll(&peer, 1000);
    CHECK(m.count == 2); /* only the second announce */
  }
}

static void test_reconfigure(void) {
  funlink_record r = sr6_record();
  dns_record records[8];
  start_sr6(0);
  m.count = 0;
  /* invalid record: refused, old one stays */
  r.id = "bad id";
  CHECK(funlink_peer_configure(&peer, &r, 100) == FUNLINK_ERR_ID);
  CHECK(m.count == 0 && peer.beacon_length == strlen(sr6_announce));
  /* new name while running: old instance withdrawn, new one announced at once */
  r = sr6_record();
  r.name = "SR6 Pro";
  CHECK(funlink_peer_configure(&peer, &r, 200) == FUNLINK_OK);
  CHECK(m.count == 4);
  CHECK(m.sent[0].socket == FUNLINK_SOCKET_MDNS && decode_response(m.sent[0].data, m.sent[0].length, records, 8) == 4 &&
        records[0].ttl == 0);
  CHECK(m.sent[1].socket == FUNLINK_SOCKET_SENDER && m.sent[3].socket == FUNLINK_SOCKET_MDNS);
  CHECK(decode_response(m.sent[3].data, m.sent[3].length, records, 8) == 4 && records[0].ttl == 15);
  /* a new id says bye for the old one */
  m.count = 0;
  r.id = "sr6-b";
  CHECK(funlink_peer_configure(&peer, &r, 300) == FUNLINK_OK);
  CHECK(sent_equals(0, "{\"funlink\":1,\"type\":\"bye\",\"id\":\"sr6-a41c\",\"session\":\"1234abcd1234abcd\"}"));
  CHECK(m.count == 5);
  /* start before configure */
  {
    funlink_platform p = platform();
    CHECK(funlink_peer_init(&peer, &p) == FUNLINK_OK);
    CHECK(funlink_peer_start(&peer, 0) == FUNLINK_ERR_STATE);
    p.random = NULL;
    CHECK(funlink_peer_init(&peer, &p) == FUNLINK_ERR_ARGUMENT);
  }
}

static void test_time_wrap(void) {
  const uint32_t start = 0xFFFFF000u;
  start_sr6(start);
  m.count = 0;
  funlink_peer_poll(&peer, start + 999u);
  CHECK(m.count == 0);
  funlink_peer_poll(&peer, start + 1000u);
  CHECK(m.count == 1);
  m.count = 0;
  funlink_peer_poll(&peer, start + 4999u);
  CHECK(m.count == 0);
  funlink_peer_poll(&peer, start + 5000u); /* past zero */
  CHECK(m.count == 2);
  datagram(FUNLINK_SOCKET_BEACON, 0xC0A80105u, 9, "{\"funlink\":1,\"type\":\"query\"}", start + 5000u);
  funlink_peer_poll(&peer, start + 5000u + expected_delay());
  CHECK(m.count == 3);
}

static void test_dns_names(void) {
  uint8_t packet[600];
  uint8_t out[FL_DNS_MAX_NAME];
  size_t at, size, i;

  memset(packet, 0, sizeof packet);
  /* valid: _funlink._udp.local at 12, then "x" + pointer to 12 at 33 */
  memcpy(packet + 12, fl_service_name, sizeof fl_service_name);
  memcpy(packet + 33, "\x01x\xC0\x0C", 4);
  at = 33;
  CHECK(fl_dns_read_name(packet, 37, &at, out, &size) == 0 && at == 37 && size == 23);
  CHECK(out[0] == 1 && out[1] == 'x' && memcmp(out + 2, fl_service_name, 21) == 0);
  /* truncation: pointer cut, label cut, missing end */
  at = 33;
  CHECK(fl_dns_read_name(packet, 36, &at, out, &size) != 0);
  at = 33;
  CHECK(fl_dns_read_name(packet, 34, &at, out, &size) != 0);
  at = 12;
  CHECK(fl_dns_read_name(packet, 32, &at, out, &size) != 0);
  at = 37;
  CHECK(fl_dns_read_name(packet, 37, &at, out, &size) != 0);
  /* pointer to itself, forward, into the header */
  memcpy(packet + 40, "\xC0\x28", 2);
  at = 40;
  CHECK(fl_dns_read_name(packet, 42, &at, out, &size) != 0);
  memcpy(packet + 40, "\xC0\x2A\x00", 3);
  at = 40;
  CHECK(fl_dns_read_name(packet, 43, &at, out, &size) != 0);
  memcpy(packet + 40, "\xC0\x05", 2);
  at = 40;
  CHECK(fl_dns_read_name(packet, 42, &at, out, &size) != 0);
  /* a two-pointer loop: 50 -> 52 is forward, 52 -> 50 backward: still rejected */
  memcpy(packet + 50, "\xC0\x34\xC0\x32", 4);
  at = 52;
  CHECK(fl_dns_read_name(packet, 54, &at, out, &size) != 0);
  /* reserved label types */
  packet[60] = 0x40;
  at = 60;
  CHECK(fl_dns_read_name(packet, 62, &at, out, &size) != 0);
  packet[60] = 0x80;
  at = 60;
  CHECK(fl_dns_read_name(packet, 62, &at, out, &size) != 0);
  /* a chain of 16 backward pointers works, 17 do not */
  packet[100] = 0;
  for (i = 0; i < 17; i++) {
    packet[102 + 2 * i] = 0xC0;
    packet[103 + 2 * i] = (uint8_t)(100 + 2 * i);
  }
  at = 102 + 2 * 15;
  CHECK(fl_dns_read_name(packet, 200, &at, out, &size) == 0 && size == 1);
  at = 102 + 2 * 16;
  CHECK(fl_dns_read_name(packet, 200, &at, out, &size) != 0);
  /* names over 255 bytes: 4 labels of 63 = 256 with the final zero */
  for (i = 0; i < 4; i++) {
    packet[300 + 64 * i] = 63;
    memset(packet + 301 + 64 * i, 'a', 63);
  }
  packet[556] = 0;
  at = 300;
  CHECK(fl_dns_read_name(packet, 557, &at, out, &size) != 0);
  packet[300 + 64 * 3] = 0; /* three labels: 193 bytes */
  at = 300;
  CHECK(fl_dns_read_name(packet, 557, &at, out, &size) == 0 && size == 193);
  /* the same through pointers that each add a label: still limited */
  CHECK(!fl_dns_name_equal(fl_service_name, 21, fl_service_name, 20));
}

int main(void) {
  test_validation();
  test_writer();
  test_json_escape();
  test_json_reader();
  test_beacon_announce();
  test_query_answers();
  test_status();
  test_mdns();
  test_reconfigure();
  test_time_wrap();
  test_dns_names();
  printf("%d checks, %d failures; sizeof(funlink_peer) = %zu bytes\n", checks, failures, sizeof(funlink_peer));
  return failures == 0 ? 0 : 1;
}
