// SPDX-License-Identifier: LGPL-3.0-or-later

import { lanPayload, startLanPeer, type LanPayload, type LanPeer } from "./lan.js";
import {
  funlinkPorts,
  newSession,
  parseHubStatus,
  parseRecord,
  type Announcement,
  type HubStatus,
  type PeerRecord,
} from "./protocol.js";

const INTERVAL_MS = 5000;
// Hubs refuse announces of one ID less than 200 ms apart.
const MIN_GAP_MS = 250;
const TIMEOUT_MS = 1000;
// Hubs answer every beacon announce, so a status older than three rounds is gone.
const LAN_STATUS_MS = 15_000;

export interface AnnounceOptions {
  /** Called whenever the set of hubs that know this app, or their answers, change. */
  readonly onHubs?: (hubs: readonly HubStatus[]) => void;
  /**
   * Also announce to hubs on other machines of the local network, over DNS-SD and the
   * Funlink beacon. Endpoint hosts become `0.0.0.0`, and the services must then listen on a
   * network interface, not only on loopback. Off by default.
   */
  readonly lan?: boolean;
  /** For tests: the beacon port instead of `FUNLINK_LAN_PORT` or 37420. */
  readonly lanPort?: number;
  /** For tests: the mDNS port instead of 5353. */
  readonly mdnsPort?: number;
}

/** A running announcement. Dispose it, or call {@link Announcer.close}, on exit. */
export interface Announcer extends AsyncDisposable {
  /** This launch's session. */
  readonly session: string;
  /** The hubs that answered the latest round, on this machine and, with `lan`, the local network. */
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
 *
 * With `{ lan: true }` it also announces to hubs on the local network.
 */
export function announce(announcement: Announcement, options: AnnounceOptions = {}): Announcer {
  const session = newSession();
  const ports = funlinkPorts();
  let record = toRecord(announcement, session);
  let body = JSON.stringify(record);
  let payload: LanPayload | undefined = options.lan ? lanPayload(record) : undefined;
  let localHubs: readonly HubStatus[] = [];
  const lanHubs = new Map<string, { status: HubStatus; at: number }>();
  let hubs: readonly HubStatus[] = [];
  let closed = false;
  let lastRound = 0;
  let pending: ReturnType<typeof setTimeout> | undefined;

  const publish = (): void => {
    const now = Date.now();
    for (const [key, entry] of lanHubs) if (now - entry.at > LAN_STATUS_MS) lanHubs.delete(key);
    // A hub on this machine that also hears the local network answers both ways; keep one.
    const seen = new Set(localHubs.map((status) => status.hub.id));
    const next = [...localHubs];
    for (const { status } of lanHubs.values()) {
      if (!seen.has(status.hub.id)) {
        seen.add(status.hub.id);
        next.push(status);
      }
    }
    if (JSON.stringify(next) !== JSON.stringify(hubs)) {
      hubs = next;
      try {
        options.onHubs?.(hubs);
      } catch (error) {
        console.error("funlink: onHubs threw", error);
      }
    }
  };

  const lan: LanPeer | undefined =
    payload &&
    startLanPeer({
      payload,
      ...(options.lanPort === undefined ? {} : { lanPort: options.lanPort }),
      ...(options.mdnsPort === undefined ? {} : { mdnsPort: options.mdnsPort }),
      onStatus: (address, value) => {
        const status = parseHubStatus(value);
        if (closed || !status) return;
        lanHubs.set(`${address}\n${status.hub.id}`, { status, at: Date.now() });
        publish();
      },
    });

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

  const round = async (beacon = true): Promise<void> => {
    lastRound = Date.now();
    if (beacon) lan?.beacon();
    const answers = await Promise.all(ports.map((port) => post(port, "announce", body).then(readStatus)));
    if (closed) return;
    localHubs = answers.filter((status): status is HubStatus => status !== undefined);
    publish();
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
    await Promise.all([...ports.map((port) => post(port, "bye", bye)), lan?.close()]);
  };

  return {
    session,
    get hubs() {
      return hubs;
    },
    update(next) {
      const nextRecord = toRecord(next, session);
      // Check the local network record first, so that a failed update changes nothing.
      const nextPayload = lan ? lanPayload(nextRecord) : undefined;
      record = nextRecord;
      body = JSON.stringify(record);
      payload = nextPayload;
      announcement = next;
      if (closed || pending) return;
      pending = setTimeout(() => {
        pending = undefined;
        if (lan && payload) lan.update(payload);
        void round(false);
      }, Math.max(0, lastRound + MIN_GAP_MS - Date.now()));
    },
    close,
    [Symbol.asyncDispose]: close,
  };
}

function toRecord(announcement: Announcement, session: string): PeerRecord {
  return { ...parseRecord(announcement, false), session };
}

async function readStatus(response: Response | undefined): Promise<HubStatus | undefined> {
  if (response?.status !== 200) return undefined;
  try {
    return parseHubStatus(await response.json());
  } catch {
    return undefined;
  }
}
