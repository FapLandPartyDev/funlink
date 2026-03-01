// SPDX-License-Identifier: LGPL-3.0-or-later

/** Ports a hub may bind, in order. `FUNLINK_PORT` replaces them with one port. */
export const DEFAULT_PORTS: readonly number[] = Array.from({ length: 10 }, (_, i) => 37420 + i);

/** Protocols from the Funlink registry, and their endpoint schemes. */
export const REGISTERED_PROTOCOLS = {
  "ofs-ws": ["ws", "wss"],
  "ofs-ws-extended": ["ws", "wss"],
  "ofs-ws-fapland": ["ws", "wss"],
  "buttplug-ws": ["ws", "wss"],
  "vlc-http": ["http"],
  "mpc-http": ["http"],
  "whirligig-tcp": ["tcp"],
  "tcode-ws": ["ws", "wss"],
  "tcode-tcp": ["tcp"],
  "tcode-udp": ["udp"],
  edi: ["http"],
  "mpv-ipc": ["unix"],
  "tcode-serial": ["serial"],
} as const satisfies Record<string, readonly string[]>;

export type RegisteredProtocol = keyof typeof REGISTERED_PROTOCOLS;

declare const custom: unique symbol;

/** An unregistered protocol, made only by {@link customProtocol}. */
export type CustomProtocol = `x-${string}-${string}` & { readonly [custom]: true };

/** A registered protocol, or an unregistered one from {@link customProtocol}. */
export type Protocol = RegisteredProtocol | CustomProtocol;

/**
 * Names an unregistered protocol `x-<vendor>-<name>`. Use it only for a protocol of your own
 * that the registry does not list; hubs only connect to it if they support it by the same name.
 *
 * ```ts
 * const sync = customProtocol("funsync", "sync-ws"); // "x-funsync-sync-ws"
 * ```
 */
export function customProtocol(vendor: string, name: string): CustomProtocol {
  if (!/^[a-z0-9]+$/.test(vendor)) throw new FunlinkError("invalid_announce", "vendor must be lowercase letters and digits");
  if (!/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(name)) {
    throw new FunlinkError("invalid_announce", "name must be lowercase words joined by -");
  }
  const protocol = `x-${vendor}-${name}`;
  if (protocol.length > 64) throw new FunlinkError("invalid_announce", "a protocol name has at most 64 characters");
  return protocol as CustomProtocol;
}

/**
 * One endpoint that a peer offers. Services received from other apps carry any protocol
 * name as a string, since newer apps may use protocols this version does not know.
 */
export interface Service<P extends string = Protocol> {
  readonly protocol: P;
  /** Absolute URL on a loopback host, such as `ws://127.0.0.1:8080/ofs`. */
  readonly endpoint: string;
  readonly features?: readonly string[];
}

/** What a peer tells hubs about itself. The library adds the session. */
export interface Announcement {
  /** Stable for one installation: 1 to 64 characters from `A-Z a-z 0-9 . _ -`. */
  readonly id: string;
  /** Display name, 1 to 64 characters. */
  readonly name: string;
  readonly version?: string;
  /** `data:image/png;base64,...`, at most 64 KiB. */
  readonly icon?: string;
  readonly services: readonly [Service, ...Service[]];
  /** Application data under reverse domain keys such as `org.example`. */
  readonly ext?: Readonly<Record<`${string}.${string}`, unknown>>;
}

/** The record on the wire: an announcement plus the launch's session. */
export interface PeerRecord extends Omit<Announcement, "services"> {
  readonly session: string;
  readonly services: readonly Service<string>[];
}

export type PeerState = "available" | "connected" | "dismissed" | "unsupported";

export interface HubInfo {
  readonly id: string;
  readonly name: string;
  readonly version?: string;
}

/** A hub's answer to an announce. */
export interface HubStatus {
  readonly hub: HubInfo;
  readonly supported: readonly string[];
  readonly state: PeerState;
}

export type ErrorCode =
  | "invalid_announce"
  | "forbidden"
  | "not_found"
  | "too_large"
  | "rate_limited"
  | "no_port"
  | "invalid_argument";

export class FunlinkError extends Error {
  override readonly name = "FunlinkError";
  constructor(
    readonly code: ErrorCode,
    message: string,
  ) {
    super(message);
  }
}

const ID = /^[A-Za-z0-9._-]{1,64}$/;
const SESSION = /^[A-Za-z0-9]{8,32}$/;
const PROTOCOL = /^(?:[a-z0-9]+(?:-[a-z0-9]+)*)$/;
const MAX_ICON = 64 * 1024;

const isObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const isText = (value: unknown, min: number, max: number): value is string =>
  typeof value === "string" && [...value].length >= min && [...value].length <= max;

const isLoopback = (host: string): boolean =>
  host === "[::1]" ||
  (/^127(?:\.\d{1,3}){3}$/.test(host) && host.split(".").every((octet) => Number(octet) <= 255));

/** Whether a protocol is in the registry. */
export const isRegistered = (protocol: string): protocol is RegisteredProtocol =>
  Object.hasOwn(REGISTERED_PROTOCOLS, protocol);

function invalid(message: string): never {
  throw new FunlinkError("invalid_announce", message);
}

const CUSTOM = /^x-[a-z0-9]+-[a-z0-9]+(?:-[a-z0-9]+)*$/;

function parseService(value: unknown, at: string, outgoing: boolean, host?: string): Service<string> {
  if (!isObject(value)) invalid(`${at} must be an object`);
  const { protocol, endpoint, features } = value;
  if (typeof protocol !== "string" || !PROTOCOL.test(protocol) || protocol.length > 64) {
    invalid(`${at}.protocol must be a protocol name`);
  }
  // Received records may name protocols from newer registries; our own may not.
  if (outgoing && !isRegistered(protocol) && !CUSTOM.test(protocol)) {
    invalid(`${at}.protocol ${protocol} is not registered; name your own with customProtocol()`);
  }
  if (typeof endpoint !== "string") invalid(`${at}.endpoint must be a URL`);
  let url: URL;
  try {
    url = new URL(endpoint);
  } catch {
    invalid(`${at}.endpoint must be an absolute URL`);
  }
  if (host === undefined) {
    if (!isLoopback(url.hostname)) invalid(`${at}.endpoint must use a loopback host`);
  } else {
    // A local network record cannot know its host; the packet's source replaces it.
    const wanted = host.includes(":") ? `[${host}]` : host;
    if (url.host === "") invalid(`${at}.endpoint must name a host`);
    url.hostname = wanted;
    if (url.hostname !== wanted) invalid(`${at}.endpoint must name a host`);
  }
  if (isRegistered(protocol)) {
    const schemes: readonly string[] = REGISTERED_PROTOCOLS[protocol];
    if (!schemes.includes(url.protocol.slice(0, -1))) {
      invalid(`${at}.endpoint must use ${schemes.join(" or ")} for ${protocol}`);
    }
  }
  if (features !== undefined) {
    if (!Array.isArray(features) || features.length > 16 || !features.every((f) => isText(f, 1, 64))) {
      invalid(`${at}.features must be up to 16 strings`);
    }
  }
  return {
    protocol,
    endpoint: host === undefined ? endpoint : url.href,
    ...(features === undefined ? {} : { features: Object.freeze([...(features as string[])]) }),
  };
}

/** Checks a record against Funlink v1 and returns a frozen copy without unknown fields. */
export function parseRecord(value: unknown, requireSession: false): Announcement;
export function parseRecord(value: unknown, requireSession?: true): PeerRecord;
export function parseRecord(value: unknown, requireSession = true): Announcement | PeerRecord {
  return parse(value, requireSession);
}

/** Whether an endpoint names something on this machine only, such as `unix:` or `serial:`. */
export function isLocalEndpoint(endpoint: unknown): boolean {
  if (typeof endpoint !== "string") return false;
  try {
    const scheme = new URL(endpoint).protocol;
    return scheme === "unix:" || scheme === "serial:";
  } catch {
    return false;
  }
}

/**
 * Checks a record heard on the local network from `address`: drops `unix` and `serial`
 * services and the icon, and replaces every endpoint host with `address`.
 */
export function parseLanRecord(value: unknown, address: string): PeerRecord {
  if (!isObject(value)) invalid("the record must be an object");
  const { icon: _icon, services, ...rest } = value;
  const kept = Array.isArray(services)
    ? services.filter((service) => !(isObject(service) && isLocalEndpoint(service.endpoint)))
    : services;
  return parse({ ...rest, services: kept }, true, address) as PeerRecord;
}

function parse(value: unknown, requireSession: boolean, host?: string): Announcement | PeerRecord {
  if (!isObject(value)) invalid("the record must be an object");
  const { id, session, name, version, icon, services, ext } = value;
  if (typeof id !== "string" || !ID.test(id)) invalid("id must be 1 to 64 characters from A-Z a-z 0-9 . _ -");
  if (requireSession && (typeof session !== "string" || !SESSION.test(session))) {
    invalid("session must be 8 to 32 characters from A-Z a-z 0-9");
  }
  if (!isText(name, 1, 64)) invalid("name must be 1 to 64 characters");
  if (version !== undefined && !isText(version, 0, 32)) invalid("version must be up to 32 characters");
  if (
    icon !== undefined &&
    (typeof icon !== "string" || !icon.startsWith("data:image/png;base64,") || icon.length > MAX_ICON)
  ) {
    invalid("icon must be a data:image/png;base64 URI of at most 64 KiB");
  }
  if (!Array.isArray(services) || services.length < 1 || services.length > 8) {
    invalid("services must hold 1 to 8 services");
  }
  if (ext !== undefined && (!isObject(ext) || !Object.keys(ext).every((key) => /^[a-z0-9-]+(\.[a-z0-9-]+)+$/i.test(key)))) {
    invalid("ext keys must be reverse domain names such as org.example");
  }
  return Object.freeze({
    id,
    ...(requireSession ? { session: session as string } : {}),
    name,
    ...(version === undefined ? {} : { version }),
    ...(icon === undefined ? {} : { icon }),
    services: Object.freeze(services.map((service, i) => Object.freeze(parseService(service, `services[${i}]`, !requireSession, host)))) as unknown as readonly [Service, ...Service[]],
    ...(ext === undefined ? {} : { ext: Object.freeze({ ...(ext as Record<string, unknown>) }) }),
  });
}

const STATES: readonly PeerState[] = ["available", "connected", "dismissed", "unsupported"];

/** Reads a hub's answer, from HTTP or a beacon `status`, or `undefined` when it has no hub. */
export function parseHubStatus(value: unknown): HubStatus | undefined {
  if (!isObject(value)) return undefined;
  const hub = value.hub;
  if (!isObject(hub) || typeof hub.id !== "string" || typeof hub.name !== "string") return undefined;
  const state = STATES.find((known) => known === value.state) ?? "available";
  return {
    hub: { id: hub.id, name: hub.name, ...(typeof hub.version === "string" ? { version: hub.version } : {}) },
    supported: Array.isArray(value.supported) ? value.supported.filter((p): p is string => typeof p === "string") : [],
    state,
  };
}

/** The ports to use: `FUNLINK_PORT` when set, otherwise {@link DEFAULT_PORTS}. */
export function funlinkPorts(): readonly number[] {
  const raw = (globalThis as { process?: { env?: Record<string, string | undefined> } }).process?.env?.FUNLINK_PORT;
  const port = Number(raw);
  return raw && Number.isInteger(port) && port > 0 && port < 65536 ? [port] : DEFAULT_PORTS;
}

/** A random session for one launch: 32 hexadecimal characters. */
export const newSession = (): string => crypto.randomUUID().replaceAll("-", "");
