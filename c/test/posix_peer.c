/* SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception */

/*
 * A Funlink peer on real sockets for Linux, for interoperability tests against hubs, avahi
 * and the TypeScript library. Build with `make peer`.
 *
 *   build/funlink-peer [--id ID] [--name NAME] [--port 8000] [--transports all|beacon|mdns]
 *                      [--lan-port 37420] [--mdns-port 5353] [--seconds N]
 *
 * FUNLINK_LAN_PORT replaces the beacon port as the spec says. SIGINT or SIGTERM stops the
 * peer cleanly with a bye and an mDNS goodbye.
 */

#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <ifaddrs.h>
#include <net/if.h>
#include <netinet/in.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

#include "../src/funlink_core.h"

static volatile sig_atomic_t stopping;
static void on_signal(int sig) {
  (void)sig;
  stopping = 1;
}

typedef struct host {
  int fds[3]; /* indexed by funlink_socket */
  int urandom;
} host;

static uint32_t now_ms(void) {
  struct timespec ts;
  clock_gettime(CLOCK_MONOTONIC, &ts);
  return (uint32_t)((uint64_t)ts.tv_sec * 1000u + (uint64_t)ts.tv_nsec / 1000000u);
}

/* Calls `each` for every IPv4 interface address that can carry multicast. */
static void for_each_ipv4(void (*each)(void *, struct in_addr), void *context) {
  struct ifaddrs *list, *it;
  if (getifaddrs(&list) != 0) return;
  for (it = list; it != NULL; it = it->ifa_next) {
    if (it->ifa_addr == NULL || it->ifa_addr->sa_family != AF_INET) continue;
    if (!(it->ifa_flags & IFF_UP)) continue;
    if (!(it->ifa_flags & (IFF_MULTICAST | IFF_LOOPBACK))) continue;
    each(context, ((struct sockaddr_in *)it->ifa_addr)->sin_addr);
  }
  freeifaddrs(list);
}

typedef struct join {
  int fd;
  struct in_addr group;
} join;

static void join_on(void *context, struct in_addr address) {
  join *j = (join *)context;
  struct ip_mreq request;
  request.imr_multiaddr = j->group;
  request.imr_interface = address;
  (void)setsockopt(j->fd, IPPROTO_IP, IP_ADD_MEMBERSHIP, &request, sizeof request);
}

static int open_socket(uint16_t port, uint32_t group, int shared) {
  int fd = socket(AF_INET, SOCK_DGRAM, 0), one = 1, ttl = 255;
  struct sockaddr_in address;
  if (fd < 0) return -1;
  if (shared) {
    (void)setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
#ifdef SO_REUSEPORT
    (void)setsockopt(fd, SOL_SOCKET, SO_REUSEPORT, &one, sizeof one);
#endif
  }
  (void)setsockopt(fd, SOL_SOCKET, SO_BROADCAST, &one, sizeof one);
  (void)setsockopt(fd, IPPROTO_IP, IP_MULTICAST_LOOP, &one, sizeof one);
  if (group == FUNLINK_MDNS_GROUP) (void)setsockopt(fd, IPPROTO_IP, IP_MULTICAST_TTL, &ttl, sizeof ttl);
  memset(&address, 0, sizeof address);
  address.sin_family = AF_INET;
  address.sin_port = htons(port);
  address.sin_addr.s_addr = htonl(INADDR_ANY);
  if (bind(fd, (struct sockaddr *)&address, sizeof address) != 0) {
#ifdef SO_REUSEPORT
    /* Another socket without SO_REUSEPORT (avahi, say) holds the port: share by address only. */
    int zero = 0;
    close(fd);
    fd = socket(AF_INET, SOCK_DGRAM, 0);
    if (fd < 0) return -1;
    (void)setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
    (void)setsockopt(fd, SOL_SOCKET, SO_REUSEPORT, &zero, sizeof zero);
    (void)setsockopt(fd, SOL_SOCKET, SO_BROADCAST, &one, sizeof one);
    if (group == FUNLINK_MDNS_GROUP) (void)setsockopt(fd, IPPROTO_IP, IP_MULTICAST_TTL, &ttl, sizeof ttl);
    if (bind(fd, (struct sockaddr *)&address, sizeof address) != 0) {
      close(fd);
      return -1;
    }
#else
    close(fd);
    return -1;
#endif
  }
  if (group != 0) {
    join j;
    j.fd = fd;
    j.group.s_addr = htonl(group);
    for_each_ipv4(join_on, &j);
  }
  (void)fcntl(fd, F_SETFL, O_NONBLOCK);
  return fd;
}

typedef struct multicast_send {
  int fd;
  struct sockaddr_in to;
  const uint8_t *data;
  size_t length;
} multicast_send;

static void send_on(void *context, struct in_addr address) {
  multicast_send *s = (multicast_send *)context;
  if (setsockopt(s->fd, IPPROTO_IP, IP_MULTICAST_IF, &address, sizeof address) != 0) return;
  (void)sendto(s->fd, s->data, s->length, 0, (struct sockaddr *)&s->to, sizeof s->to);
}

static int host_send(void *context, funlink_socket socket, uint32_t address, uint16_t port,
                     const uint8_t *data, size_t length) {
  host *h = (host *)context;
  multicast_send s;
  memset(&s, 0, sizeof s);
  s.fd = h->fds[socket];
  s.to.sin_family = AF_INET;
  s.to.sin_port = htons(port);
  s.to.sin_addr.s_addr = htonl(address);
  s.data = data;
  s.length = length;
  if ((address >> 28) == 0xEu) {
    for_each_ipv4(send_on, &s); /* a multicast group: once on each interface */
    return 0;
  }
  return sendto(s.fd, data, length, 0, (struct sockaddr *)&s.to, sizeof s.to) == (ssize_t)length ? 0 : -1;
}

static uint32_t host_random(void *context) {
  host *h = (host *)context;
  uint32_t value = 0;
  if (read(h->urandom, &value, sizeof value) != (ssize_t)sizeof value) {
    fprintf(stderr, "cannot read /dev/urandom\n");
    exit(1);
  }
  return value;
}

static void first_lan(void *context, struct in_addr address) {
  uint32_t *found = (uint32_t *)context;
  uint32_t value = ntohl(address.s_addr);
  if (*found == 0 && (value >> 24) != 127u) *found = value;
}

static uint32_t host_local(void *context) {
  uint32_t found = 0;
  (void)context;
  for_each_ipv4(first_lan, &found);
  return found != 0 ? found : 0x7F000001u;
}

static const char *state_name(funlink_state state) {
  switch (state) {
    case FUNLINK_STATE_AVAILABLE: return "available";
    case FUNLINK_STATE_CONNECTED: return "connected";
    case FUNLINK_STATE_DISMISSED: return "dismissed";
    case FUNLINK_STATE_UNSUPPORTED: return "unsupported";
  }
  return "?";
}

static void host_status(void *context, const funlink_hub *hub) {
  struct in_addr address;
  (void)context;
  address.s_addr = htonl(hub->address);
  printf("status hub=\"%s\" id=%s state=%s from=%s\n", hub->name, hub->id, state_name(hub->state), inet_ntoa(address));
  fflush(stdout);
}

int main(int argc, char **argv) {
  static funlink_peer peer;
  static uint8_t buffer[9000];
  host h;
  funlink_platform platform;
  funlink_record record;
  funlink_service service;
  funlink_err err;
  const char *id = "c-peer-test", *name = "C Peer", *env = getenv("FUNLINK_LAN_PORT");
  unsigned transports = FUNLINK_TRANSPORT_ALL;
  long seconds = 0, lan_port = env != NULL ? atol(env) : (long)FUNLINK_LAN_PORT, mdns_port = FUNLINK_MDNS_PORT;
  long service_port = 8000;
  int i;
  uint32_t started;
  struct sigaction action;

  for (i = 1; i + 1 < argc; i += 2) {
    if (strcmp(argv[i], "--id") == 0) id = argv[i + 1];
    else if (strcmp(argv[i], "--name") == 0) name = argv[i + 1];
    else if (strcmp(argv[i], "--port") == 0) service_port = atol(argv[i + 1]);
    else if (strcmp(argv[i], "--lan-port") == 0) lan_port = atol(argv[i + 1]);
    else if (strcmp(argv[i], "--mdns-port") == 0) mdns_port = atol(argv[i + 1]);
    else if (strcmp(argv[i], "--seconds") == 0) seconds = atol(argv[i + 1]);
    else if (strcmp(argv[i], "--transports") == 0) {
      transports = strcmp(argv[i + 1], "beacon") == 0 ? FUNLINK_TRANSPORT_BEACON
                   : strcmp(argv[i + 1], "mdns") == 0 ? FUNLINK_TRANSPORT_MDNS
                                                      : FUNLINK_TRANSPORT_ALL;
    } else {
      fprintf(stderr, "unknown option %s\n", argv[i]);
      return 2;
    }
  }
  if (lan_port <= 0 || lan_port > 65535 || mdns_port <= 0 || mdns_port > 65535 || service_port <= 0 || service_port > 65535) {
    fprintf(stderr, "bad port\n");
    return 2;
  }

  h.urandom = open("/dev/urandom", O_RDONLY);
  h.fds[FUNLINK_SOCKET_BEACON] = open_socket((uint16_t)lan_port, FUNLINK_BEACON_GROUP, 1);
  h.fds[FUNLINK_SOCKET_SENDER] = open_socket(0, 0, 0);
  h.fds[FUNLINK_SOCKET_MDNS] = open_socket((uint16_t)mdns_port, FUNLINK_MDNS_GROUP, 1);
  if (h.urandom < 0 || h.fds[0] < 0 || h.fds[1] < 0 || h.fds[2] < 0) {
    fprintf(stderr, "cannot open sockets: %s\n", strerror(errno));
    return 1;
  }

  memset(&platform, 0, sizeof platform);
  platform.context = &h;
  platform.send = host_send;
  platform.random = host_random;
  platform.local_address = host_local;
  platform.on_status = host_status;
  platform.beacon_port = (uint16_t)lan_port;
  platform.mdns_port = (uint16_t)mdns_port;

  memset(&service, 0, sizeof service);
  service.protocol = "tcode-udp";
  service.port = (uint16_t)service_port;
  service.features = "linear,vibrate";
  memset(&record, 0, sizeof record);
  record.id = id;
  record.name = name;
  record.version = "0.1.0";
  record.services = &service;
  record.service_count = 1;
  record.ext = "{\"org.example.test\":{\"c\":true}}";
  record.transports = transports;

  if ((err = funlink_peer_init(&peer, &platform)) != FUNLINK_OK ||
      (err = funlink_peer_configure(&peer, &record, now_ms())) != FUNLINK_OK ||
      (err = funlink_peer_start(&peer, now_ms())) != FUNLINK_OK) {
    fprintf(stderr, "funlink: %s\n", funlink_strerror(err));
    return 1;
  }
  printf("started id=%s session=%s lan=%ld mdns=%ld\n", id, funlink_peer_session(&peer), lan_port, mdns_port);
  fflush(stdout);

  memset(&action, 0, sizeof action);
  action.sa_handler = on_signal;
  sigaction(SIGINT, &action, NULL);
  sigaction(SIGTERM, &action, NULL);
  started = now_ms();
  while (!stopping && (seconds <= 0 || now_ms() - started < (uint32_t)seconds * 1000u)) {
    struct pollfd fds[3];
    int k;
    for (k = 0; k < 3; k++) {
      fds[k].fd = h.fds[k];
      fds[k].events = POLLIN;
      fds[k].revents = 0;
    }
    (void)poll(fds, 3, 10);
    for (k = 0; k < 3; k++) {
      for (;;) {
        struct sockaddr_in from;
        socklen_t from_length = sizeof from;
        ssize_t got = recvfrom(h.fds[k], buffer, sizeof buffer, MSG_TRUNC, (struct sockaddr *)&from, &from_length);
        if (got < 0) break;
        if ((size_t)got > sizeof buffer) continue; /* cut datagrams are dropped, never passed on */
        funlink_peer_on_datagram(&peer, (funlink_socket)k, ntohl(from.sin_addr.s_addr), ntohs(from.sin_port),
                                 buffer, (size_t)got, now_ms());
      }
    }
    funlink_peer_poll(&peer, now_ms());
  }
  funlink_peer_stop(&peer, now_ms());
  printf("stopped\n");
  return 0;
}
