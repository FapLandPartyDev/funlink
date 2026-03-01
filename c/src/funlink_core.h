/* SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception */

/*
 * Funlink v1 local network announcing for small devices: the peer side of the
 * Funlink beacon and of DNS-SD over multicast DNS, in portable C99.
 *
 * The core allocates nothing, keeps no global state and never touches a socket.
 * All state lives in a caller-owned funlink_peer. The platform sends datagrams
 * through callbacks and hands every received datagram to
 * funlink_peer_on_datagram(). Time is passed in as a free-running millisecond
 * counter such as Arduino's millis(); wrap-around is handled.
 *
 * IPv4 addresses are uint32_t in host order: 192.168.1.2 is 0xC0A80102.
 *
 * Not thread-safe: call every function of one peer from the same thread, or
 * guard the peer with a lock.
 */

#ifndef FUNLINK_CORE_H
#define FUNLINK_CORE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ---- Compile-time configuration -------------------------------------------------------- */

/* 0 removes the multicast DNS responder and its buffer. */
#ifndef FUNLINK_ENABLE_MDNS
#define FUNLINK_ENABLE_MDNS 1
#endif

/* Services in one record. The spec allows 1 to 8. */
#ifndef FUNLINK_MAX_SERVICES
#define FUNLINK_MAX_SERVICES 8
#endif

/* Sources that may wait for a beacon query answer at the same time. */
#ifndef FUNLINK_ANSWER_SLOTS
#define FUNLINK_ANSWER_SLOTS 8
#endif

/* Hubs whose status is remembered. */
#ifndef FUNLINK_MAX_HUBS
#define FUNLINK_MAX_HUBS 2
#endif

/* Bytes kept of a hub's name and id, cut at a UTF-8 character boundary. */
#ifndef FUNLINK_HUB_NAME_BYTES
#define FUNLINK_HUB_NAME_BYTES 96
#endif
#ifndef FUNLINK_HUB_ID_BYTES
#define FUNLINK_HUB_ID_BYTES 48
#endif

/* Nesting depth of incoming JSON; deeper datagrams are ignored. At most 32. */
#ifndef FUNLINK_JSON_MAX_DEPTH
#define FUNLINK_JSON_MAX_DEPTH 16
#endif

#if FUNLINK_MAX_SERVICES < 1 || FUNLINK_MAX_SERVICES > 8
#error "FUNLINK_MAX_SERVICES must be 1 to 8"
#endif
#if FUNLINK_ANSWER_SLOTS < 1 || FUNLINK_MAX_HUBS < 1
#error "FUNLINK_ANSWER_SLOTS and FUNLINK_MAX_HUBS must be at least 1"
#endif
#if FUNLINK_JSON_MAX_DEPTH < 2 || FUNLINK_JSON_MAX_DEPTH > 32
#error "FUNLINK_JSON_MAX_DEPTH must be 2 to 32"
#endif
#if FUNLINK_HUB_NAME_BYTES < 8 || FUNLINK_HUB_ID_BYTES < 8
#error "FUNLINK_HUB_NAME_BYTES and FUNLINK_HUB_ID_BYTES must be at least 8"
#endif

/* ---- Protocol constants ----------------------------------------------------------------- */

#define FUNLINK_LAN_PORT 37420u
#define FUNLINK_BEACON_GROUP 0xEFFF2514u /* 239.255.37.20 */
#define FUNLINK_BROADCAST 0xFFFFFFFFu    /* 255.255.255.255 */
#define FUNLINK_MDNS_PORT 5353u
#define FUNLINK_MDNS_GROUP 0xE00000FBu /* 224.0.0.251 */

/* The largest beacon datagram and the largest TXT record. */
#define FUNLINK_MAX_RECORD 1200u
#define FUNLINK_ANNOUNCE_INTERVAL_MS 5000u
#define FUNLINK_SESSION_LENGTH 16u
/* A hub that sent no status for this long no longer counts. */
#define FUNLINK_HUB_EXPIRY_MS 15000u

/* An mDNS response: header, PTR, SRV, TXT and one A record (see funlink_dns.c). */
#define FUNLINK_MDNS_MAX (12u + 97u + 50u + 12u + FUNLINK_MAX_RECORD + 16u)

/* ---- Types ------------------------------------------------------------------------------ */

typedef enum funlink_err {
  FUNLINK_OK = 0,
  FUNLINK_ERR_ARGUMENT,      /* NULL pointer or unknown flag */
  FUNLINK_ERR_ID,            /* id: 1 to 64 of A-Z a-z 0-9 . _ - */
  FUNLINK_ERR_NAME,          /* name: 1 to 64 characters of valid UTF-8 */
  FUNLINK_ERR_VERSION,       /* version: up to 32 characters of valid UTF-8 */
  FUNLINK_ERR_SERVICES,      /* service count outside 1..FUNLINK_MAX_SERVICES */
  FUNLINK_ERR_PROTOCOL,      /* not registered and not x-<vendor>-<name> */
  FUNLINK_ERR_SCHEME,        /* scheme missing, malformed or not the protocol's */
  FUNLINK_ERR_LOCAL_SCHEME,  /* unix or serial: not reachable on the network */
  FUNLINK_ERR_PORT,          /* port 0 */
  FUNLINK_ERR_PATH,          /* path not empty, not starting with '/' or bad characters */
  FUNLINK_ERR_FEATURES,      /* more than 16, an empty one, or one over 64 characters */
  FUNLINK_ERR_EXT,           /* ext is not a JSON object with reverse domain keys */
  FUNLINK_ERR_TXT_ENTRY,     /* one TXT key=value string exceeds 255 bytes */
  FUNLINK_ERR_TOO_LARGE,     /* beacon datagram or TXT data exceeds 1200 bytes */
  FUNLINK_ERR_TRANSPORTS,    /* no transport selected, or mDNS compiled out */
  FUNLINK_ERR_STATE          /* call not allowed now, such as start() before configure() */
} funlink_err;

/* Which socket a datagram goes out of or came in on. */
typedef enum funlink_socket {
  FUNLINK_SOCKET_BEACON = 0, /* shared port 37420, joined to 239.255.37.20 */
  FUNLINK_SOCKET_SENDER = 1, /* random port: sends beacon datagrams, receives status */
  FUNLINK_SOCKET_MDNS = 2    /* shared port 5353, joined to 224.0.0.251 */
} funlink_socket;

#define FUNLINK_TRANSPORT_BEACON 1u
#define FUNLINK_TRANSPORT_MDNS 2u
#define FUNLINK_TRANSPORT_ALL 3u

typedef enum funlink_state {
  FUNLINK_STATE_AVAILABLE = 0,
  FUNLINK_STATE_CONNECTED,
  FUNLINK_STATE_DISMISSED,
  FUNLINK_STATE_UNSUPPORTED
} funlink_state;

/* What one hub said about this peer in its latest `status` datagram. */
typedef struct funlink_hub {
  uint32_t address;  /* source IPv4 address of the status */
  uint32_t heard_at; /* `now` when it arrived */
  funlink_state state;
  uint8_t used;      /* nonzero for a live entry */
  uint8_t truncated; /* name or id was cut to fit */
  char name[FUNLINK_HUB_NAME_BYTES]; /* NUL-terminated UTF-8, may hold any character */
  char id[FUNLINK_HUB_ID_BYTES];
} funlink_hub;

typedef struct funlink_platform {
  /* Passed to every callback. */
  void *context;
  /*
   * Sends one datagram from `socket` to `address`:`port`. Returns 0 on success.
   * Must not call back into the peer. Errors are ignored; the next timer retries.
   */
  int (*send)(void *context, funlink_socket socket, uint32_t address, uint16_t port,
              const uint8_t *data, size_t length);
  /* 32 random bits. Use a hardware generator where there is one. Required. */
  uint32_t (*random)(void *context);
  /* This device's IPv4 address for the mDNS A record, or 0 to leave it out. Optional. */
  uint32_t (*local_address)(void *context);
  /* A hub sent a valid status for this peer. Optional. May call funlink_peer_* functions. */
  void (*on_status)(void *context, const funlink_hub *hub);
  /* For tests: the beacon port (FUNLINK_LAN_PORT) and the mDNS port. 0 means the default. */
  uint16_t beacon_port;
  uint16_t mdns_port;
} funlink_platform;

/* One service. Strings are read during funlink_peer_configure() only. */
typedef struct funlink_service {
  /* A registered protocol such as "tcode-udp", or "x-<vendor>-<name>". */
  const char *protocol;
  /* NULL takes the protocol's first scheme; required for x- protocols. */
  const char *scheme;
  /* The service's port, 1 to 65535. The endpoint's host is always 0.0.0.0. */
  uint16_t port;
  /* NULL, "" or a path (and query) starting with '/', printable URL characters only. */
  const char *path;
  /* NULL, "" or features separated by commas, such as "range,speed". */
  const char *features;
} funlink_service;

/* A record. Strings are copied into the peer's buffers; nothing is retained. */
typedef struct funlink_record {
  const char *id;      /* stable, such as "sr6-" plus the chip's MAC address */
  const char *name;    /* display name */
  const char *version; /* NULL to leave it out */
  const funlink_service *services;
  size_t service_count;
  /* NULL, or a JSON object with reverse domain keys. Beacon only; DNS-SD has no ext. */
  const char *ext;
  /* FUNLINK_TRANSPORT_* flags; 0 means FUNLINK_TRANSPORT_ALL. */
  unsigned transports;
} funlink_record;

/* The whole peer. Treat the fields as private; they are public only for sizeof. */
typedef struct funlink_answer_slot {
  uint32_t address;
  uint32_t answered_at;
  uint32_t due;
  uint16_t port;
  uint8_t used;
  uint8_t pending;
} funlink_answer_slot;

typedef struct funlink_peer {
  funlink_platform platform;
  uint8_t configured;
  uint8_t running;
  uint8_t transports;
  uint8_t mdns_pending;
  uint8_t mdns_second_pending;
  uint8_t mdns_sent_once;
  uint32_t next_beacon;
  uint32_t mdns_due;
  uint32_t mdns_second_at;
  uint32_t mdns_last;
  char id[65];
  char session[FUNLINK_SESSION_LENGTH + 1];
  size_t beacon_length;
  uint8_t beacon[FUNLINK_MAX_RECORD];
#if FUNLINK_ENABLE_MDNS
  uint8_t instance[64]; /* length-prefixed DNS label */
  size_t mdns_length;   /* without the A record */
  size_t mdns_ttl_at[3]; /* TTL offsets of the PTR, SRV and TXT records */
  size_t mdns_host_at;   /* offset of the SRV target, for the A record */
  uint8_t mdns[FUNLINK_MDNS_MAX];
#endif
  funlink_answer_slot answers[FUNLINK_ANSWER_SLOTS];
  funlink_hub hubs[FUNLINK_MAX_HUBS];
} funlink_peer;

/* ---- Peer API --------------------------------------------------------------------------- */

/* Clears the peer and creates the session from platform->random. */
funlink_err funlink_peer_init(funlink_peer *peer, const funlink_platform *platform);

/*
 * Validates the record and encodes both transports. On error the previous
 * record stays in force. While running, a changed record is announced at once.
 */
funlink_err funlink_peer_configure(funlink_peer *peer, const funlink_record *record, uint32_t now);

/* Checks a record without a peer. */
funlink_err funlink_record_validate(const funlink_record *record);

/* Announces now, then on schedule from funlink_peer_poll(). */
funlink_err funlink_peer_start(funlink_peer *peer, uint32_t now);

/* Runs timers. Call it often, at least every 10 ms for accurate answer delays. */
void funlink_peer_poll(funlink_peer *peer, uint32_t now);

/*
 * Hands over one received datagram. `length` must be the datagram's full size:
 * drop datagrams that did not fit the receive buffer instead of passing them cut.
 */
void funlink_peer_on_datagram(funlink_peer *peer, funlink_socket socket, uint32_t address,
                              uint16_t port, const uint8_t *data, size_t length, uint32_t now);

/* Sends the beacon `bye` and the mDNS goodbye, then stops. funlink_peer_start() resumes. */
void funlink_peer_stop(funlink_peer *peer, uint32_t now);

/* The session, 16 hexadecimal characters. */
const char *funlink_peer_session(const funlink_peer *peer);

/*
 * The most relevant hub heard in the last 15 seconds, a connected one first,
 * or NULL. The pointer stays valid until the next call into the peer.
 */
const funlink_hub *funlink_peer_hub(const funlink_peer *peer, uint32_t now);

/* An English description of an error code. */
const char *funlink_strerror(funlink_err err);

#ifdef __cplusplus
}
#endif

#endif /* FUNLINK_CORE_H */
