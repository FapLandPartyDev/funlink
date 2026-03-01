// SPDX-License-Identifier: LGPL-3.0-or-later

import type { IncomingMessage, Server, ServerResponse } from "node:http";
import {
  FunlinkError,
  funlinkPorts,
  parseRecord,
  type ErrorCode,
  type HubInfo,
  type PeerRecord,
  type PeerState,
  type Protocol,
  type Service,
} from "./protocol.js";

const EXPIRY_MS = 15_000;
const MIN_GAP_MS = 200;
const MAX_PEERS = 64;
const MAX_BODY = 96 * 1024;

/** An app that announced itself to this hub. Snapshots are immutable. */
export interface Peer extends PeerRecord {
  /** The browser origin that sent the announce, when browsers are allowed. */
  readonly origin?: string;
  readonly state: PeerState;
  /** The announced services this hub supports, in announced order. */
  readonly usable: readonly Service[];
}

export type HubEvent =
  | { readonly type: "found"; readonly peer: Peer }
  | { readonly type: "updated"; readonly peer: Peer }
  | { readonly type: "lost"; readonly peer: Peer; readonly reason: "bye" | "expired" | "restarted" };

export interface HubOptions {
  readonly name: string;
  readonly version?: string;
  /** Stable hub ID. Defaults to a random ID per start. */
  readonly id?: string;
  /** Protocols this hub can connect to. Peers offering none of them are `unsupported`. */
  readonly supports: readonly Protocol[];
  /** Called for every peer that appears, changes or leaves. */
  readonly onEvent: (event: HubEvent) => void;
  /** Accept announces from web pages. Off by default. */
  readonly allowBrowsers?: boolean;
}

/** A running hub. Dispose it, or call {@link Hub.close}, on exit. */
export interface Hub extends AsyncDisposable {
  readonly info: HubInfo;
  readonly port: number;
  readonly peers: readonly Peer[];
  /**
   * Records what the user did with a peer. `dismissed` lasts until the peer restarts.
   * Returns the new snapshot, or `undefined` when the peer is gone.
   */
  setState(peer: Peer, state: Exclude<PeerState, "unsupported">): Peer | undefined;
  close(): Promise<void>;
}

interface Entry {
  peer: Peer;
  seen: number;
}

/**
 * Starts a hub on the first free Funlink port.
 *
 * ```ts
 * const hub = await startHub({
 *   name: "My Player",
 *   supports: ["buttplug-ws"],
 *   onEvent: (event) => console.log(event.type, event.peer.name),
 * });
 * ```
 */
export async function startHub(options: HubOptions): Promise<Hub> {
  const { createServer } = await import("node:http");
  const info: HubInfo = Object.freeze({
    id: options.id ?? crypto.randomUUID(),
    name: options.name,
    ...(options.version === undefined ? {} : { version: options.version }),
  });
  const supported: ReadonlySet<string> = new Set(options.supports);
  const entries = new Map<string, Entry>();
  const emit = (event: HubEvent): void => {
    try {
      options.onEvent(event);
    } catch (error) {
      // A failing listener must not take the hub down.
      console.error("funlink: onEvent threw", error);
    }
  };

  const snapshot = (record: PeerRecord, origin: string | undefined, state: PeerState): Peer => {
    const usable = record.services.filter((service): service is Service => supported.has(service.protocol));
    return Object.freeze({
      ...record,
      ...(origin === undefined ? {} : { origin }),
      state: usable.length === 0 ? "unsupported" : state === "unsupported" ? "available" : state,
      usable: Object.freeze(usable),
    });
  };

  let port = 0;
  const server = createServer((request, response) => {
    handle(request, response).catch((error: unknown) => {
      const known = error instanceof FunlinkError ? error : new FunlinkError("invalid_announce", "bad request");
      fail(response, known.code, known.message);
    });
  });

  async function handle(request: IncomingMessage, response: ServerResponse): Promise<void> {
    const host = request.headers.host;
    if (host !== `127.0.0.1:${port}` && host !== `localhost:${port}` && host !== `[::1]:${port}`) {
      throw new FunlinkError("forbidden", "the Host header was rejected");
    }
    const origin = request.headers.origin;
    if (origin !== undefined) {
      if (!options.allowBrowsers) throw new FunlinkError("forbidden", "the Origin header was rejected");
      response.setHeader("Access-Control-Allow-Origin", origin);
      response.setHeader("Vary", "Origin");
    }
    if (!(await sameUser(request))) throw new FunlinkError("forbidden", "the request came from another user");
    const path = request.url?.split("?")[0];
    if (request.method === "OPTIONS" && origin !== undefined && (path === "/funlink/v1/announce" || path === "/funlink/v1/bye")) {
      response.setHeader("Access-Control-Allow-Methods", "POST");
      response.setHeader("Access-Control-Allow-Headers", "Content-Type");
      response.writeHead(204).end();
      return;
    }
    if (request.method !== "POST" || (path !== "/funlink/v1/announce" && path !== "/funlink/v1/bye")) {
      throw new FunlinkError("not_found", "unknown path");
    }
    const body = await readJson(request);
    const key = `${origin ?? ""}\n`;
    if (path === "/funlink/v1/bye") {
      const { id, session } = (body ?? {}) as { id?: unknown; session?: unknown };
      const entry = typeof id === "string" ? entries.get(key + id) : undefined;
      if (entry && entry.peer.session === session) {
        entries.delete(key + entry.peer.id);
        emit({ type: "lost", peer: entry.peer, reason: "bye" });
      }
      response.writeHead(204).end();
      return;
    }

    const record = parseRecord(body);
    const now = Date.now();
    const entry = entries.get(key + record.id);
    if (entry && now - entry.seen < MIN_GAP_MS) throw new FunlinkError("rate_limited", "announces are too frequent");
    if (!entry && entries.size >= MAX_PEERS) throw new FunlinkError("rate_limited", "too many peers");

    let peer: Peer;
    if (!entry || entry.peer.session !== record.session) {
      peer = snapshot(record, origin, "available");
      entries.set(key + record.id, { peer, seen: now });
      if (entry) emit({ type: "lost", peer: entry.peer, reason: "restarted" });
      emit({ type: "found", peer });
    } else {
      peer = snapshot(record, origin, entry.peer.state);
      entry.seen = now;
      if (JSON.stringify(peer) !== JSON.stringify(entry.peer)) {
        entry.peer = peer;
        emit({ type: "updated", peer });
      }
    }
    send(response, 200, { hub: info, supported: [...supported], state: peer.state });
  }

  port = await listen(server);
  const sweep = setInterval(() => {
    const now = Date.now();
    for (const [key, entry] of entries) {
      if (now - entry.seen > EXPIRY_MS) {
        entries.delete(key);
        emit({ type: "lost", peer: entry.peer, reason: "expired" });
      }
    }
  }, 1000);
  sweep.unref();

  const close = async (): Promise<void> => {
    clearInterval(sweep);
    if (!server.listening) return;
    const closed = new Promise<void>((resolve) => server.close(() => resolve()));
    server.closeAllConnections();
    await closed;
  };

  return {
    info,
    port,
    get peers() {
      return [...entries.values()].map((entry) => entry.peer);
    },
    setState(peer, state) {
      const key = `${peer.origin ?? ""}\n${peer.id}`;
      const entry = entries.get(key);
      if (!entry || entry.peer.session !== peer.session) return undefined;
      const next = snapshot(entry.peer, peer.origin, state);
      if (next.state !== entry.peer.state) {
        entry.peer = next;
        emit({ type: "updated", peer: next });
      }
      return next;
    },
    close,
    [Symbol.asyncDispose]: close,
  };
}

async function listen(server: Server): Promise<number> {
  for (const port of funlinkPorts()) {
    const bound = await new Promise<boolean>((resolve, reject) => {
      const onError = (error: NodeJS.ErrnoException): void => {
        server.off("listening", onListening);
        if (error.code === "EADDRINUSE" || error.code === "EACCES") resolve(false);
        else reject(error);
      };
      const onListening = (): void => {
        server.off("error", onError);
        resolve(true);
      };
      server.once("error", onError);
      server.once("listening", onListening);
      server.listen(port, "127.0.0.1");
    });
    if (bound) return port;
  }
  throw new FunlinkError("no_port", "every Funlink port is taken");
}

async function readJson(request: IncomingMessage): Promise<unknown> {
  if (Number(request.headers["content-length"] ?? 0) > MAX_BODY) {
    throw new FunlinkError("too_large", "the body exceeds 96 KiB");
  }
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of request as AsyncIterable<Buffer>) {
    size += chunk.length;
    if (size > MAX_BODY) throw new FunlinkError("too_large", "the body exceeds 96 KiB");
    chunks.push(chunk);
  }
  try {
    return JSON.parse(Buffer.concat(chunks).toString("utf8"));
  } catch {
    throw new FunlinkError("invalid_announce", "the body is not JSON");
  }
}

const STATUS: Record<ErrorCode, number> = {
  invalid_announce: 400,
  forbidden: 403,
  not_found: 404,
  too_large: 413,
  rate_limited: 429,
  no_port: 500,
  invalid_argument: 400,
};

function fail(response: ServerResponse, code: ErrorCode, message: string): void {
  if (response.headersSent) return;
  send(response, STATUS[code], { code, message });
}

function send(response: ServerResponse, status: number, body: unknown): void {
  const json = Buffer.from(JSON.stringify(body));
  response.writeHead(status, { "Content-Type": "application/json", "Content-Length": json.length, Connection: "close" });
  response.end(json);
}

/** On Linux, whether the connecting process runs as this user. Elsewhere always true. */
export async function sameUser(request: IncomingMessage): Promise<boolean> {
  if (process.platform !== "linux" || typeof process.getuid !== "function") return true;
  const { remotePort, localPort } = request.socket;
  if (remotePort === undefined || localPort === undefined) return true;
  const hex = (port: number): string => port.toString(16).toUpperCase().padStart(4, "0");
  try {
    const { readFile } = await import("node:fs/promises");
    for (const line of (await readFile("/proc/net/tcp", "utf8")).split("\n").slice(1)) {
      const fields = line.trim().split(/\s+/);
      if (fields[1]?.endsWith(`:${hex(remotePort)}`) && fields[2]?.endsWith(`:${hex(localPort)}`)) {
        return Number(fields[7]) === process.getuid();
      }
    }
  } catch {
    // Without /proc the owner is unknown.
  }
  return true;
}
