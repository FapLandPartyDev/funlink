// SPDX-License-Identifier: LGPL-3.0-or-later

/**
 * The local network transports of Funlink v1: DNS-SD over multicast DNS and the UDP beacon.
 * Peers and hubs use this module through `announce({ lan: true })` and `startHub({ lan: true })`.
 */

import type { RemoteInfo, Socket, SocketOptions } from "node:dgram";
import { isIP } from "node:net";
import {
  decodeMessage,
  encodeMessage,
  isResponse,
  sameName,
  TYPE_ANY,
  TYPE_PTR,
  TYPE_SRV,
  TYPE_TXT,
  type DnsName,
  type DnsRecord,
} from "./dns.js";
import { FunlinkError, isLocalEndpoint, parseLanRecord, type PeerRecord } from "./protocol.js";

/** The beacon's UDP port. `FUNLINK_LAN_PORT` replaces it. */
export const LAN_PORT = 37420;
/** The beacon's multicast group. */
export const BEACON_GROUP = "239.255.37.20";
const BROADCAST = "255.255.255.255";
export const MDNS_GROUP = "224.0.0.251";
export const MDNS_PORT = 5353;
/** The DNS-SD service type `_funlink._udp.local`. */
export const SERVICE_TYPE: DnsName = Object.freeze(["_funlink", "_udp", "local"]);
/** The largest beacon datagram and the largest TXT record. */
export const MAX_LAN_RECORD = 1200;

const RECORD_TTL = 15;
const ADDRESS_TTL = 120;
const QUERY_INTERVAL_MS = 5000;
const ANSWER_GAP_MS = 1000;

/** Ports for tests, so that they need neither 5353 nor 37420. */
export interface LanPorts {
  /** The beacon port. Defaults to `FUNLINK_LAN_PORT`, then 37420. */
  readonly lanPort?: number;
  /** The mDNS port. Defaults to 5353. */
  readonly mdnsPort?: number;
}

/** The beacon port: `FUNLINK_LAN_PORT` when set, otherwise {@link LAN_PORT}. */
export function lanPort(): number {
  const raw = process.env.FUNLINK_LAN_PORT;
  const port = Number(raw);
  return raw && Number.isInteger(port) && port > 0 && port < 65536 ? port : LAN_PORT;
}

/**
 * Whether a hub accepts local network packets from an address: loopback, private IPv4,
 * link-local or unique local IPv6.
 */
export function isLanAddress(address: string): boolean {
  const bare = address.split("%")[0]!.toLowerCase();
  const mapped = /^::ffff:(\d+\.\d+\.\d+\.\d+)$/.exec(bare);
  if (mapped) return isLanAddress(mapped[1]!);
  if (isIP(bare) === 4) {
    const [a, b] = bare.split(".").map(Number) as [number, number];
    return a === 127 || a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168) || (a === 169 && b === 254);
  }
  if (isIP(bare) === 6) {
    if (bare === "::1") return true;
    const first = parseInt(bare.split(":")[0] || "0", 16);
    return (first & 0xffc0) === 0xfe80 || (first & 0xfe00) === 0xfc00;
  }
  return false;
}

// ---------------------------------------------------------------------------------------------
// Records

/** What a peer sends on the local network, encoded once per record. */
export interface LanPayload {
  readonly id: string;
  readonly session: string;
  /** The beacon `announce` datagram. */
  readonly beacon: Buffer;
  readonly txt: readonly Buffer[];
  /** The DNS-SD instance label, such as `Stroker f3a91c0e`. */
  readonly instance: string;
  /** The port of the first service, for the SRV record. */
  readonly port: number;
}

const DEFAULT_PORTS: Readonly<Record<string, number>> = { "ws:": 80, "wss:": 443, "http:": 80, "https:": 443 };

/**
 * Encodes a record for the local network: no icon, endpoint hosts `0.0.0.0`, no `unix` or
 * `serial` services. Throws `invalid_announce` when it does not fit in 1200 bytes.
 */
export function lanPayload(record: PeerRecord): LanPayload {
  const invalid = (message: string): never => {
    throw new FunlinkError("invalid_announce", message);
  };
  const services = record.services
    .filter((service) => !isLocalEndpoint(service.endpoint))
    .map((service) => {
      const url = new URL(service.endpoint);
      url.hostname = "0.0.0.0";
      return { ...service, endpoint: url.href };
    });
  if (services.length === 0) invalid("the local network needs a service that is not unix or serial");
  const lan = {
    id: record.id,
    session: record.session,
    name: record.name,
    ...(record.version === undefined ? {} : { version: record.version }),
    services,
    ...(record.ext === undefined ? {} : { ext: record.ext }),
  };
  const beacon = Buffer.from(JSON.stringify({ funlink: 1, type: "announce", ...lan }));
  if (beacon.length > MAX_LAN_RECORD) invalid("the local network record exceeds 1200 bytes");

  if (services.some((service) => service.features?.some((feature) => feature.includes(",")))) {
    invalid("features on the local network must not contain commas");
  }
  const txt = [
    "v=1",
    `id=${record.id}`,
    `s=${record.session}`,
    `n=${record.name}`,
    ...(record.version === undefined ? [] : [`ver=${record.version}`]),
    ...services.map((service, i) => `p${i}=${service.protocol} ${service.endpoint}`),
    ...services.flatMap((service, i) => (service.features?.length ? [`f${i}=${service.features.join(",")}`] : [])),
  ].map((entry) => Buffer.from(entry, "utf8"));
  if (txt.some((entry) => entry.length > 255)) invalid("a TXT entry of the local network record exceeds 255 bytes");
  if (txt.reduce((sum, entry) => sum + 1 + entry.length, 0) > MAX_LAN_RECORD) {
    invalid("the local network record exceeds 1200 bytes");
  }

  let cut = "";
  for (const char of record.name) {
    if (Buffer.byteLength(cut + char) > 54) break;
    cut += char;
  }
  const first = new URL(services[0]!.endpoint);
  return {
    id: record.id,
    session: record.session,
    beacon,
    txt,
    instance: `${cut} ${record.session.slice(0, 8)}`,
    port: first.port ? Number(first.port) : (DEFAULT_PORTS[first.protocol] ?? 0),
  };
}

/** Reads the record fields of a DNS-SD TXT record, or `undefined` when it is not Funlink v1. */
export function txtToRecord(strings: readonly Uint8Array[]): Record<string, unknown> | undefined {
  if (strings.reduce((sum, entry) => sum + 1 + entry.length, 0) > MAX_LAN_RECORD) return undefined;
  const values = new Map<string, string>();
  for (const entry of strings) {
    const text = Buffer.from(entry).toString("utf8");
    const eq = text.indexOf("=");
    // RFC 6763: keys ignore case, and only the first occurrence counts.
    const key = text.slice(0, eq).toLowerCase();
    if (eq > 0 && !values.has(key)) values.set(key, text.slice(eq + 1));
  }
  if (values.get("v") !== "1") return undefined;
  const services: Record<string, unknown>[] = [];
  for (let n = 0; n < 8; n++) {
    const service = values.get(`p${n}`);
    if (service === undefined) break;
    const space = service.indexOf(" ");
    const features = values.get(`f${n}`);
    services.push({
      protocol: space < 0 ? service : service.slice(0, space),
      endpoint: space < 0 ? undefined : service.slice(space + 1),
      ...(features ? { features: features.split(",") } : {}),
    });
  }
  const version = values.get("ver");
  return {
    id: values.get("id"),
    session: values.get("s"),
    name: values.get("n"),
    ...(version === undefined ? {} : { version }),
    services,
  };
}

/** A beacon datagram that passed the common checks. */
export type BeaconMessage =
  | { readonly type: "announce" | "status"; readonly body: Readonly<Record<string, unknown>> }
  | { readonly type: "bye"; readonly id: unknown; readonly session: unknown }
  | { readonly type: "query" };

const UTF8 = new TextDecoder("utf-8", { fatal: true });

/** Parses a beacon datagram, or returns `undefined` for anything a receiver must ignore. */
export function parseBeacon(data: Uint8Array): BeaconMessage | undefined {
  if (data.length > MAX_LAN_RECORD) return undefined;
  let value: unknown;
  try {
    value = JSON.parse(UTF8.decode(data));
  } catch {
    return undefined;
  }
  if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
  const body = value as Record<string, unknown>;
  if (body.funlink !== 1) return undefined;
  switch (body.type) {
    case "announce":
    case "status":
      return { type: body.type, body };
    case "bye":
      return { type: "bye", id: body.id, session: body.session };
    case "query":
      return { type: "query" };
    default:
      return undefined;
  }
}

// ---------------------------------------------------------------------------------------------
// Sockets

const REUSE_PORT = supportsReusePort();

/**
 * Node added `reusePort` in 22.12 and 23.1, and libuv supports it on Linux and FreeBSD. On
 * macOS and the other BSDs libuv's `reuseAddr` already sets `SO_REUSEPORT`; Windows has none.
 */
function supportsReusePort(): boolean {
  if (process.platform !== "linux" && process.platform !== "freebsd") return false;
  const [major = 0, minor = 0] = process.versions.node.split(".").map(Number);
  return major > 23 || (major === 23 && minor >= 1) || (major === 22 && minor >= 12);
}

/** The IPv4 addresses of this machine's interfaces, loopback included. */
function ipv4Interfaces(os: typeof import("node:os")): string[] {
  const addresses = new Set<string>(["127.0.0.1"]);
  for (const entries of Object.values(os.networkInterfaces())) {
    for (const entry of entries ?? []) {
      if (entry.family === "IPv4" || (entry.family as unknown) === 4) addresses.add(entry.address);
    }
  }
  return [...addresses];
}

/** A socket bound to a shared port and joined to a group on every IPv4 interface. */
interface SharedSocket {
  readonly socket: Socket;
  /** Joins interfaces that appeared since the last call. */
  refresh(): void;
}

class Net {
  private constructor(
    private readonly dgram: typeof import("node:dgram"),
    private readonly os: typeof import("node:os"),
  ) {}

  static async load(): Promise<Net> {
    return new Net(await import("node:dgram"), await import("node:os"));
  }

  interfaces(): string[] {
    return ipv4Interfaces(this.os);
  }

  async shared(port: number, group: string, onMessage: (data: Buffer, from: RemoteInfo) => void): Promise<SharedSocket> {
    let socket: Socket | undefined;
    for (const reusePort of REUSE_PORT ? [true, false] : [false]) {
      const options = { type: "udp4", reuseAddr: true, ...(reusePort ? { reusePort: true } : {}) } as SocketOptions;
      const candidate = this.dgram.createSocket(options);
      try {
        await bind(candidate, port);
        socket = candidate;
        break;
      } catch (error) {
        candidate.close();
        if (!reusePort) throw error;
      }
    }
    const bound = socket!;
    bound.on("message", onMessage);
    bound.setMulticastLoopback(true);
    if (port === MDNS_PORT || group === MDNS_GROUP) bound.setMulticastTTL(255);
    const joined = new Set<string>();
    const refresh = (): void => {
      for (const address of this.interfaces()) {
        if (joined.has(address)) continue;
        try {
          bound.addMembership(group, address);
          joined.add(address);
        } catch {
          // An interface without multicast; try again on the next refresh.
        }
      }
    };
    refresh();
    return { socket: bound, refresh };
  }

  async sender(onMessage: (data: Buffer, from: RemoteInfo) => void): Promise<Socket> {
    const socket = this.dgram.createSocket({ type: "udp4" });
    await bind(socket, 0);
    socket.on("message", onMessage);
    socket.setBroadcast(true);
    socket.setMulticastLoopback(true);
    return socket;
  }

  /** Sends to a multicast group once on each IPv4 interface. */
  async toGroup(socket: Socket, data: Uint8Array, port: number, group: string): Promise<void> {
    for (const address of this.interfaces()) {
      try {
        socket.setMulticastInterface(address);
      } catch {
        continue;
      }
      // Wait for each datagram so that the next interface choice does not overtake it.
      await sendTo(socket, data, port, group);
    }
  }
}

function bind(socket: Socket, port: number): Promise<void> {
  return new Promise((resolve, reject) => {
    socket.once("error", reject);
    socket.bind(port, () => {
      socket.off("error", reject);
      // Late errors, such as ICMP unreachable reports, must not crash the app.
      socket.on("error", () => {});
      resolve();
    });
  });
}

function sendTo(socket: Socket, data: Uint8Array, port: number, host: string): Promise<void> {
  return new Promise((resolve) => {
    try {
      socket.send(data, port, host, () => resolve());
    } catch {
      resolve();
    }
  });
}

function closeSocket(socket: Socket | undefined): Promise<void> {
  return new Promise((resolve) => {
    if (!socket) return resolve();
    try {
      socket.close(() => resolve());
    } catch {
      resolve();
    }
  });
}

const randomDelay = (): number => 20 + Math.random() * 100;

// ---------------------------------------------------------------------------------------------
// Peer side

/** The local network half of an announcer. */
export interface LanPeer {
  /** Sends the beacon announce, as the announcer does every 5 seconds. */
  beacon(): void;
  /** Replaces the record and announces it at once on both transports. */
  update(payload: LanPayload): void;
  /** Sends the mDNS goodbye and the beacon `bye`, then closes the sockets. */
  close(): Promise<void>;
}

export interface LanPeerOptions extends LanPorts {
  readonly payload: LanPayload;
  /** A `status` datagram for this peer, from `address`. */
  readonly onStatus: (address: string, body: Readonly<Record<string, unknown>>) => void;
}

/** Starts announcing on the local network. Binding happens in the background. */
export function startLanPeer(options: LanPeerOptions): LanPeer {
  const beaconPort = options.lanPort ?? lanPort();
  const mdnsPort = options.mdnsPort ?? MDNS_PORT;
  let payload = options.payload;
  let closed = false;
  let net: Net | undefined;
  let beaconSocket: SharedSocket | undefined;
  let sender: Socket | undefined;
  let mdns: SharedSocket | undefined;
  let mdnsAnswer: ReturnType<typeof setTimeout> | undefined;
  const answered = new Map<string, number>();
  /** The hubs answered directly, such as one on this machine over loopback; they hear the bye the same way. */
  const asked = new Map<string, { address: string; port: number }>();
  const timers = new Set<ReturnType<typeof setTimeout>>();

  const later = (ms: number, run: () => void): void => {
    const timer = setTimeout(() => {
      timers.delete(timer);
      if (!closed) run();
    }, ms);
    timer.unref?.();
    timers.add(timer);
  };

  const sendBeacon = async (data: Uint8Array): Promise<void> => {
    if (!net || !sender) return;
    beaconSocket?.refresh();
    await net.toGroup(sender, data, beaconPort, BEACON_GROUP);
    await sendTo(sender, data, beaconPort, BROADCAST);
  };

  const mdnsMessage = (alive: boolean): Buffer => {
    const instance: DnsName = [payload.instance, ...SERVICE_TYPE];
    const host: DnsName = [`funlink-${payload.session}`, "local"];
    const life = (seconds: number): number => (alive ? seconds : 0);
    const own = net?.interfaces().filter((address) => !address.startsWith("127.")) ?? [];
    const addresses = own.length > 0 ? own : ["127.0.0.1"];
    return encodeMessage({
      flags: 0x8400,
      answers: [{ type: "PTR", name: SERVICE_TYPE, ttl: life(RECORD_TTL), target: instance }],
      additionals: [
        { type: "SRV", name: instance, ttl: life(RECORD_TTL), cacheFlush: true, priority: 0, weight: 0, port: payload.port, target: host },
        { type: "TXT", name: instance, ttl: life(RECORD_TTL), cacheFlush: true, strings: payload.txt },
        ...addresses.map((address): DnsRecord => ({ type: "A", name: host, ttl: life(ADDRESS_TTL), cacheFlush: true, address })),
      ],
    });
  };

  const sendMdns = async (alive = true): Promise<void> => {
    if (!net || !mdns) return;
    mdns.refresh();
    await net.toGroup(mdns.socket, mdnsMessage(alive), mdnsPort, MDNS_GROUP);
  };

  const onBeacon = (data: Buffer, from: RemoteInfo): void => {
    if (closed || !isLanAddress(from.address)) return;
    const message = parseBeacon(data);
    if (message?.type === "query") {
      const now = Date.now();
      if (now - (answered.get(from.address) ?? -Infinity) < ANSWER_GAP_MS) return;
      if (answered.size > 256) for (const [address, at] of answered) if (now - at >= ANSWER_GAP_MS) answered.delete(address);
      answered.set(from.address, now);
      later(randomDelay(), () => {
        if (!sender) return;
        void sendTo(sender, payload.beacon, from.port, from.address);
        const key = `${from.address}:${from.port}`;
        if (!asked.has(key)) {
          if (asked.size >= 64) asked.delete(asked.keys().next().value as string);
          asked.set(key, { address: from.address, port: from.port });
        }
      });
    } else if (message?.type === "status" && message.body.id === payload.id && message.body.session === payload.session) {
      options.onStatus(from.address, message.body);
    }
  };

  const onMdns = (data: Buffer, from: RemoteInfo): void => {
    if (closed || mdnsAnswer || !isLanAddress(from.address)) return;
    let message;
    try {
      message = decodeMessage(data);
    } catch {
      return;
    }
    if (isResponse(message)) return;
    const instance: DnsName = [payload.instance, ...SERVICE_TYPE];
    const asked = message.questions?.some(
      (q) =>
        (sameName(q.name, SERVICE_TYPE) && (q.type === TYPE_PTR || q.type === TYPE_ANY)) ||
        (sameName(q.name, instance) && (q.type === TYPE_SRV || q.type === TYPE_TXT || q.type === TYPE_ANY)),
    );
    if (!asked) return;
    mdnsAnswer = setTimeout(() => {
      mdnsAnswer = undefined;
      if (!closed) void sendMdns();
    }, randomDelay());
    mdnsAnswer.unref?.();
  };

  const ready = (async () => {
    try {
      net = await Net.load();
      [beaconSocket, sender, mdns] = await Promise.all([
        net.shared(beaconPort, BEACON_GROUP, onBeacon),
        net.sender(onBeacon),
        net.shared(mdnsPort, MDNS_GROUP, onMdns),
      ]);
    } catch (error) {
      console.error("funlink: cannot announce on the local network", error);
      return;
    }
    if (closed) return;
    void sendBeacon(payload.beacon);
    void sendMdns();
    later(1000, () => void sendMdns());
  })();

  return {
    beacon() {
      if (!closed) void sendBeacon(payload.beacon);
    },
    update(next) {
      payload = next;
      if (closed) return;
      void sendBeacon(payload.beacon);
      void sendMdns();
    },
    async close() {
      if (closed) return;
      closed = true;
      for (const timer of timers) clearTimeout(timer);
      clearTimeout(mdnsAnswer);
      await ready;
      const bye = Buffer.from(JSON.stringify({ funlink: 1, type: "bye", id: payload.id, session: payload.session }));
      const direct = [...asked.values()].map(({ address, port }) => (sender ? sendTo(sender, bye, port, address) : undefined));
      await Promise.all([sendMdns(false), sendBeacon(bye), ...direct]);
      await Promise.all([closeSocket(beaconSocket?.socket), closeSocket(sender), closeSocket(mdns?.socket)]);
    },
  };
}

// ---------------------------------------------------------------------------------------------
// Hub side

export type LanTransport = "beacon" | "mdns";

export interface LanHubOptions extends LanPorts {
  /** Extra addresses that receive beacon queries by unicast. */
  readonly queryHosts?: readonly string[];
  /**
   * A valid record from a local network address. `port` is the beacon sender's port for
   * the `status` answer; `instance` names the DNS-SD instance.
   */
  readonly onRecord: (address: string, record: PeerRecord, via: LanTransport, port: number, instance?: string) => void;
  /** A beacon `bye` or a DNS-SD goodbye. The goodbye may lack `id` and `session` when it has no TXT. */
  readonly onBye: (address: string, id: string | undefined, session: string | undefined, instance?: string) => void;
}

/** The local network half of a hub. */
export interface LanHub {
  /** Sends mDNS and beacon queries now. */
  search(): void;
  /** Sends a `status` datagram to a peer's beacon sender. */
  status(address: string, port: number, body: Readonly<Record<string, unknown>>): void;
  close(): Promise<void>;
}

const instanceKey = (name: DnsName): string => JSON.stringify(name.map((label) => label.toLowerCase()));

/** Listens on both transports. Rejects when the sockets cannot be opened. */
export async function startLanHub(options: LanHubOptions): Promise<LanHub> {
  const beaconPort = options.lanPort ?? lanPort();
  const mdnsPort = options.mdnsPort ?? MDNS_PORT;
  let closed = false;

  const onBeacon = (data: Buffer, from: RemoteInfo): void => {
    if (closed || !isLanAddress(from.address)) return;
    const message = parseBeacon(data);
    if (message?.type === "announce") {
      let record: PeerRecord;
      try {
        record = parseLanRecord(message.body, from.address);
      } catch {
        return;
      }
      options.onRecord(from.address, record, "beacon", from.port);
    } else if (message?.type === "bye" && typeof message.id === "string" && typeof message.session === "string") {
      options.onBye(from.address, message.id, message.session);
    }
  };

  const onMdns = (data: Buffer, from: RemoteInfo): void => {
    if (closed || !isLanAddress(from.address)) return;
    let message;
    try {
      message = decodeMessage(data);
    } catch {
      return;
    }
    if (!isResponse(message)) return;
    const records = [...(message.answers ?? []), ...(message.authorities ?? []), ...(message.additionals ?? [])];
    for (const ptr of records) {
      if (ptr.type !== "PTR" || !sameName(ptr.name, SERVICE_TYPE)) continue;
      const txt = records.find((r) => r.type === "TXT" && sameName(r.name, ptr.target));
      const raw = txt?.type === "TXT" ? txtToRecord(txt.strings) : undefined;
      const instance = instanceKey(ptr.target);
      if (ptr.ttl === 0 || txt?.ttl === 0) {
        const id = typeof raw?.id === "string" ? raw.id : undefined;
        const session = typeof raw?.session === "string" ? raw.session : undefined;
        options.onBye(from.address, id, session, instance);
        continue;
      }
      if (!raw) continue;
      try {
        options.onRecord(from.address, parseLanRecord(raw, from.address), "mdns", from.port, instance);
      } catch {
        // Not a valid record; ignore it like any other.
      }
    }
  };

  const net = await Net.load();
  const [beaconSocket, sender, mdns] = await Promise.all([
    net.shared(beaconPort, BEACON_GROUP, onBeacon),
    net.sender(onBeacon),
    net.shared(mdnsPort, MDNS_GROUP, onMdns),
  ]);

  const query = encodeMessage({ flags: 0, questions: [{ name: SERVICE_TYPE, type: TYPE_PTR }] });
  const beaconQuery = Buffer.from(JSON.stringify({ funlink: 1, type: "query" }));
  const queryMdns = (): void => {
    mdns.refresh();
    void net.toGroup(mdns.socket, query, mdnsPort, MDNS_GROUP);
  };
  const queryHosts = (): void => {
    for (const host of options.queryHosts ?? []) void sendTo(sender, beaconQuery, beaconPort, host);
  };
  const search = (): void => {
    if (closed) return;
    queryMdns();
    beaconSocket.refresh();
    void net.toGroup(sender, beaconQuery, beaconPort, BEACON_GROUP).then(() => sendTo(sender, beaconQuery, beaconPort, BROADCAST));
    queryHosts();
  };

  search();
  const again = setTimeout(search, 1000);
  again.unref?.();
  // Peers on other subnets hear only the unicast queries, so those repeat with the mDNS query.
  const timer = setInterval(() => {
    if (closed) return;
    queryMdns();
    queryHosts();
  }, QUERY_INTERVAL_MS);
  timer.unref?.();

  return {
    search,
    status(address, port, body) {
      if (!closed) void sendTo(sender, Buffer.from(JSON.stringify({ funlink: 1, type: "status", ...body })), port, address);
    },
    async close() {
      if (closed) return;
      closed = true;
      clearTimeout(again);
      clearInterval(timer);
      await Promise.all([closeSocket(beaconSocket.socket), closeSocket(sender), closeSocket(mdns.socket)]);
    },
  };
}
