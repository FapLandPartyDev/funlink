// SPDX-License-Identifier: LGPL-3.0-or-later

import {
  funlinkPorts,
  newSession,
  parseRecord,
  type Announcement,
  type HubStatus,
  type PeerRecord,
  type PeerState,
} from "./protocol.js";

const INTERVAL_MS = 5000;
// Hubs refuse announces of one ID less than 200 ms apart.
const MIN_GAP_MS = 250;
const TIMEOUT_MS = 1000;
const STATES: readonly PeerState[] = ["available", "connected", "dismissed", "unsupported"];

export interface AnnounceOptions {
  /** Called whenever the set of hubs that know this app, or their answers, change. */
  readonly onHubs?: (hubs: readonly HubStatus[]) => void;
}

/** A running announcement. Dispose it, or call {@link Announcer.close}, on exit. */
export interface Announcer extends AsyncDisposable {
  /** This launch's session. */
  readonly session: string;
  /** The hubs that answered the latest round. */
  readonly hubs: readonly HubStatus[];
  /** Replaces the announcement, for example when a service starts or stops, and sends it at once. */
  update(announcement: Announcement): void;
  /** Stops announcing and tells every hub that this app left. */
  close(): Promise<void>;
}

/**
 * Announces an app to every Funlink hub on this machine, now and every 5 seconds.
 *
 * ```ts
 * const funlink = announce({
 *   id: "my-player",
 *   name: "My Player",
 *   services: [{ protocol: "ofs-ws", endpoint: "ws://127.0.0.1:8080/ofs" }],
 * });
 * ```
 */
export function announce(announcement: Announcement, options: AnnounceOptions = {}): Announcer {
  const session = newSession();
  const ports = funlinkPorts();
  let body = toBody(announcement, session);
  let hubs: readonly HubStatus[] = [];
  let closed = false;
  let lastRound = 0;
  let pending: ReturnType<typeof setTimeout> | undefined;

  const post = async (port: number, path: string, payload: string): Promise<Response | undefined> => {
    try {
      return await fetch(`http://127.0.0.1:${port}/funlink/v1/${path}`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: payload,
        signal: AbortSignal.timeout(TIMEOUT_MS),
      });
    } catch {
      return undefined;
    }
  };

  const round = async (): Promise<void> => {
    lastRound = Date.now();
    const answers = await Promise.all(ports.map((port) => post(port, "announce", body).then(readStatus)));
    if (closed) return;
    const next = answers.filter((status): status is HubStatus => status !== undefined);
    if (JSON.stringify(next) !== JSON.stringify(hubs)) {
      hubs = next;
      try {
        options.onHubs?.(hubs);
      } catch (error) {
        console.error("funlink: onHubs threw", error);
      }
    }
  };

  const timer = setInterval(() => void round(), INTERVAL_MS);
  (timer as { unref?: () => void }).unref?.();
  void round();

  const close = async (): Promise<void> => {
    if (closed) return;
    closed = true;
    clearInterval(timer);
    clearTimeout(pending);
    const bye = JSON.stringify({ id: announcement.id, session });
    await Promise.all(ports.map((port) => post(port, "bye", bye)));
  };

  return {
    session,
    get hubs() {
      return hubs;
    },
    update(next) {
      body = toBody(next, session);
      announcement = next;
      if (closed || pending) return;
      pending = setTimeout(() => {
        pending = undefined;
        void round();
      }, Math.max(0, lastRound + MIN_GAP_MS - Date.now()));
    },
    close,
    [Symbol.asyncDispose]: close,
  };
}

function toBody(announcement: Announcement, session: string): string {
  const record: PeerRecord = { ...parseRecord(announcement, false), session };
  return JSON.stringify(record);
}

async function readStatus(response: Response | undefined): Promise<HubStatus | undefined> {
  if (response?.status !== 200) return undefined;
  try {
    const value = (await response.json()) as Partial<Record<keyof HubStatus, unknown>>;
    const hub = value.hub as Partial<Record<string, unknown>> | undefined;
    if (typeof hub?.id !== "string" || typeof hub.name !== "string") return undefined;
    const state = STATES.find((known) => known === value.state) ?? "available";
    return {
      hub: { id: hub.id, name: hub.name, ...(typeof hub.version === "string" ? { version: hub.version } : {}) },
      supported: Array.isArray(value.supported) ? value.supported.filter((p) => typeof p === "string") : [],
      state,
    };
  } catch {
    return undefined;
  }
}
