// SPDX-License-Identifier: LGPL-3.0-or-later

import { createHash } from "node:crypto";
import type { IncomingMessage, Server } from "node:http";
import type { Duplex } from "node:stream";
import { sameUser } from "./hub.js";
import { announce as announceApp, type Announcer } from "./peer.js";
import { FunlinkError, parseRecord, type Announcement, type HubStatus, type Service } from "./protocol.js";

const MAX_MESSAGE = 256 * 1024;
const MAX_PLAYERS = 16;
const MAX_QUEUE = 1024 * 1024;
const MAX_ITEMS = 64;
const CLOSE_WAIT_MS = 1000;
const PORT_BASE = 20000;
const PORT_SPAN = 10000;
const PORT_ATTEMPTS = 100;
const LIVE_FLUSH_MS = 50;
const LIVE_RESEND_MS = 250;
const LIVE_CHUNK = 1000;
// About 190 KB as funscript_change, within the 256 KiB message limit.
const LIVE_MAX_ACTIONS = 8000;
const APPEND = "funscript_append";
const GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/** One TCode axis of an output: whether the output drives it, and its travel range from 0 to 1. */
export interface DeviceOutputAxis {
  readonly axis: string;
  readonly enabled: boolean;
  readonly minimum: number;
  readonly maximum: number;
}

/** A device output of the player, such as a serial port or a Handy. */
export interface DeviceOutput {
  /** Stable for the player's session. Pass it to {@link OfsServer.setRange}. */
  readonly id: string;
  /** Display text for the device type. */
  readonly kind: string;
  /** Display text for the device address. */
  readonly detail: string;
  /** `connected`, `connecting`, `disconnecting`, `disconnected`, `failed`, or a newer value. */
  readonly status: string;
  /** Display text while `failed`. */
  readonly error: string | null;
  /** Update rate in Hz. */
  readonly rate: number | null;
  readonly axes: readonly DeviceOutputAxis[];
}

/** An axis the player knows. */
export interface DeviceAxis {
  readonly axis: string;
  readonly name: string;
  /** The script that drives the axis. */
  readonly script: string | null;
  readonly motionProvider: string | null;
  /** The axis this one follows. */
  readonly link: string | null;
  /** Whether the axis blends back to its script after a seek or media change. */
  readonly syncing: boolean;
}

/** What the player plays, in seconds. */
export interface PlaybackState {
  readonly media: string | null;
  readonly playing: boolean;
  readonly position: number;
  readonly duration: number | null;
  readonly speed: number;
}

/** The latest `device_state` of a player. */
export interface DeviceState {
  readonly outputs: readonly DeviceOutput[];
  readonly axes: readonly DeviceAxis[];
  readonly playback: PlaybackState | null;
}

/** A connected player. Snapshots are immutable. */
export interface OfsPlayer {
  /** Assigned by the library, unique per connection. */
  readonly id: string;
  /** The player's name, known once it said hello. */
  readonly application?: string;
  readonly version?: string;
  /** Whether the player speaks ofs-ws-extended. */
  readonly extended: boolean;
  /** Optional capabilities from the player's `device_hello`, such as `funscript_append`. */
  readonly features: readonly string[];
  /** The latest device state. */
  readonly devices?: DeviceState;
}

export type OfsEvent =
  | { readonly type: "connected"; readonly player: OfsPlayer }
  | { readonly type: "hello"; readonly player: OfsPlayer }
  | { readonly type: "devices"; readonly player: OfsPlayer; readonly state: DeviceState }
  | { readonly type: "command"; readonly player: OfsPlayer; readonly name: string; readonly data: unknown }
  | { readonly type: "disconnected"; readonly player: OfsPlayer };

export interface OfsServerOptions {
  /**
   * Funlink ID, stable for one installation. It also seeds the port, see {@link ofsPort}.
   * Required unless `manualPort` is given and `announce` is off.
   */
  readonly id?: string;
  /** Display name for Funlink and the `device_hello` answer. */
  readonly name: string;
  readonly version?: string;
  /**
   * Only for users who must pin a port; the default derives a stable port from the id.
   * Binds exactly this port on 127.0.0.1 and fails with `no_port` when it is taken.
   */
  readonly manualPort?: number;
  /** Defaults to `/ofs`. */
  readonly path?: string;
  /** Announce the socket over Funlink. On unless set to `false`. */
  readonly announce?: boolean;
  /** Speak ofs-ws-extended. On by default; off serves plain OFS only. */
  readonly extended?: boolean;
  /**
   * Called for players that connect, say hello, report devices, send commands or leave.
   * The server does not apply commands such as `change_time` to its own state.
   */
  readonly onEvent?: (event: OfsEvent) => void;
}

/** One point of a funscript: `at` in whole milliseconds of media time, `pos` from 0 to 100. */
export interface LiveAction {
  readonly at: number;
  readonly pos: number;
}

export interface LiveScriptOptions {
  /** How many actions the server keeps for new players and full resends. Defaults to 8000; older ones are dropped. */
  readonly maxActions?: number;
}

/**
 * A script the app generates while it runs, from {@link OfsServer.liveScript}. Pushed actions go out
 * every 50 ms: as `funscript_append` to players that support it, and otherwise as the whole script
 * at most every 250 ms. Push them about 100 to 250 ms ahead of the media time.
 */
export interface LiveScript extends Disposable {
  readonly name: string;
  /** Whether the script still runs. `remove()`, `setScript`, `removeScript` and `clearScripts` on its name end it. */
  readonly active: boolean;
  /** Adds one action. `at` must be later than the last pushed action. */
  push(at: number, pos: number): void;
  /** Adds several actions in order, all or none. */
  pushAll(actions: readonly LiveAction[]): void;
  /** Sends the pushed actions now instead of at the next 50 ms tick. */
  flush(): void;
  /** Drops every action; players reset the script. */
  clear(): void;
  /** Removes the script from every player. Disposing does the same. */
  remove(): void;
}

/** A running OFS WebSocket server. Dispose it, or call {@link OfsServer.close}, on exit. */
export interface OfsServer extends AsyncDisposable {
  /** Such as `ws://127.0.0.1:21976/ofs`. */
  readonly endpoint: string;
  readonly port: number;
  /** The connected players. */
  readonly players: readonly OfsPlayer[];
  /** The Funlink hubs that answered the latest announcement. Empty without `announce`. */
  readonly hubs: readonly HubStatus[];
  /** The media path, or `null` when nothing plays. */
  setMedia(path: string | null): void;
  /** In seconds. */
  setDuration(duration: number): void;
  setPlaying(playing: boolean): void;
  /** In seconds. */
  setTime(time: number): void;
  setSpeed(speed: number): void;
  /** Sends a whole script. `name` reads like a file name, such as `round.funscript`. */
  setScript(name: string, funscript: unknown): void;
  removeScript(name: string): void;
  /** Forgets every script. */
  clearScripts(): void;
  /**
   * Starts an empty script that grows as the app pushes actions, replacing any script of that name.
   *
   * ```ts
   * const live = ofs.liveScript("live.funscript");
   * live.push(12_500, 80);
   * ```
   */
  liveScript(name: string, options?: LiveScriptOptions): LiveScript;
  /**
   * Moves both travel bounds of one output axis, as fractions with `0 <= minimum < maximum <= 1`.
   * Goes to one player, or to every extended player when `player` is `undefined`.
   * Players that are gone or plain OFS are skipped.
   */
  setRange(player: OfsPlayer | string | undefined, output: string, axis: string, minimum: number, maximum: number): void;
  /** Closes the players' sockets, stops listening and stops announcing. */
  close(): Promise<void>;
}

interface Connection {
  readonly id: string;
  readonly socket: Duplex;
  player: OfsPlayer;
  /** Whether the player said hello under an earlier name and expects the earlier names. */
  legacy: boolean;
  /** Whether the player sent `device_hello`. */
  current: boolean;
  buffer: Buffer;
  fragments: Buffer[] | undefined;
  fragmentSize: number;
  closing: boolean;
  closeTimer?: ReturnType<typeof setTimeout>;
}

/**
 * Serves the OpenFunscripter WebSocket API with the ofs-ws-extended extension on 127.0.0.1
 * and announces it over Funlink, so device players can follow playback and drive devices.
 *
 * ```ts
 * const ofs = await serveOfs({ id: "my-game", name: "My Game" });
 * ofs.setMedia("/videos/round.mp4");
 * ofs.setScript("round.funscript", funscript);
 * ofs.setPlaying(true);
 * ```
 */
export async function serveOfs(options: OfsServerOptions): Promise<OfsServer> {
  const { createServer } = await import("node:http");
  const path = options.path ?? "/ofs";
  const extended = options.extended ?? true;
  const announcing = options.announce ?? true;
  const version = options.version;
  if (!path.startsWith("/") || /[\s?#]/.test(path)) argument("path must start with / and hold no spaces, ? or #");
  const manualPort = options.manualPort;
  if (manualPort !== undefined && !(Number.isInteger(manualPort) && manualPort > 0 && manualPort < 65536)) {
    argument("manualPort must be an integer from 1 to 65535");
  }
  if (manualPort === undefined && options.id === undefined) argument("id is required, since it seeds the port");
  const services = (endpoint: string): Announcement["services"] => {
    const ofs: Service = { protocol: "ofs-ws", endpoint };
    return extended ? [{ protocol: "ofs-ws-extended", endpoint }, ofs] : [ofs];
  };
  const announcement = (endpoint: string): Announcement => {
    if (options.id === undefined) argument("id is required while announce is on");
    return {
      id: options.id,
      name: options.name,
      ...(version === undefined ? {} : { version }),
      services: services(endpoint),
    };
  };
  // Fail on a bad announcement before binding anything.
  if (announcing) parseRecord(announcement(`ws://127.0.0.1:1${path}`), false);

  const emit = (event: OfsEvent): void => {
    try {
      options.onEvent?.(event);
    } catch (error) {
      // A failing listener must not take the server down.
      console.error("funlink: onEvent threw", error);
    }
  };

  // Kept state, replayed to every new player.
  let media: string | null | undefined;
  let duration: number | undefined;
  let playing: boolean | undefined;
  let time: number | undefined;
  let speed: number | undefined;
  const scripts = new Map<string, Buffer | Live>();

  /** Internal state of a live script. */
  interface Live {
    /** The whole script as kept, for new players. */
    frame(): Buffer;
    /** Stops timers and refuses further pushes. */
    end(): void;
  }

  const appends = (connection: Connection): boolean =>
    connection.player.extended && !connection.legacy && connection.player.features.includes(APPEND);

  /** Ends the live script under this name, if any, before something else takes the name. */
  const endLive = (name: string): void => {
    const entry = scripts.get(name);
    if (entry !== undefined && !Buffer.isBuffer(entry)) entry.end();
  };

  function startLive(name: string, liveOptions: LiveScriptOptions = {}): LiveScript {
    if (typeof name !== "string" || name.length === 0) argument("name must be a non-empty string");
    const max = liveOptions.maxActions ?? LIVE_MAX_ACTIONS;
    if (!Number.isInteger(max) || max < 1) argument("maxActions must be a positive integer");
    if (closed) argument("the server is closed");
    let actions: LiveAction[] = [];
    let pending: LiveAction[] = [];
    let last = -Infinity;
    let active = true;
    let flushTimer: ReturnType<typeof setTimeout> | undefined;
    let resendTimer: ReturnType<typeof setTimeout> | undefined;
    let lastResend = -Infinity;

    /** The whole script, or only its newest actions when all of them would exceed 256 KiB. */
    const whole = (): Buffer => {
      const message = (list: readonly LiveAction[]): unknown => ({
        type: "event",
        name: "funscript_change",
        data: { name, funscript: { version: "1.0", inverted: false, range: 100, actions: list } },
      });
      let size = Buffer.byteLength(JSON.stringify(message([])));
      let first = actions.length;
      while (first > 0) {
        // Each action adds its JSON and, after the first, a comma.
        const next = size + JSON.stringify(actions[first - 1]).length + (first === actions.length ? 0 : 1);
        if (next > MAX_MESSAGE) break;
        size = next;
        first--;
      }
      return frame(0x1, Buffer.from(JSON.stringify(message(first === 0 ? actions : actions.slice(first)))));
    };
    const live: Live = {
      frame: whole,
      end() {
        active = false;
        clearTimeout(flushTimer);
        clearTimeout(resendTimer);
        flushTimer = resendTimer = undefined;
        if (scripts.get(name) === live) scripts.delete(name);
      },
    };
    const check = (): void => {
      if (!active) argument(`the live script ${name} has ended`);
    };
    const resend = (): void => {
      resendTimer = undefined;
      lastResend = Date.now();
      const message = whole();
      for (const connection of connections.values()) if (!appends(connection)) send(connection, message);
    };
    const flush = (): void => {
      clearTimeout(flushTimer);
      flushTimer = undefined;
      if (!active || pending.length === 0) return;
      const fresh = pending;
      pending = [];
      actions = actions.concat(fresh);
      // Players that already have the dropped actions keep them.
      if (actions.length > max) actions = actions.slice(actions.length - max);
      const chunks: Buffer[] = [];
      for (let i = 0; i < fresh.length; i += LIVE_CHUNK) {
        chunks.push(event(APPEND, { name, actions: fresh.slice(i, i + LIVE_CHUNK) }));
      }
      let others = false;
      for (const connection of connections.values()) {
        if (appends(connection)) for (const chunk of chunks) send(connection, chunk);
        else others = true;
      }
      if (!others || resendTimer !== undefined) return;
      const wait = lastResend + LIVE_RESEND_MS - Date.now();
      if (wait <= 0) resend();
      else resendTimer = setTimeout(resend, wait);
    };
    const add = (list: readonly LiveAction[]): void => {
      check();
      let previous = last;
      for (const action of list) {
        const { at, pos } = action ?? {};
        if (typeof at !== "number" || !Number.isInteger(at) || at < 0) argument("at must be a whole number of milliseconds");
        if (typeof pos !== "number" || !(pos >= 0 && pos <= 100)) argument("pos must be a number from 0 to 100");
        if (at <= previous) argument(`at ${at} must be later than the previous action at ${previous}`);
        previous = at;
      }
      if (list.length === 0) return;
      last = previous;
      for (const { at, pos } of list) pending.push({ at, pos });
      flushTimer ??= setTimeout(flush, LIVE_FLUSH_MS);
    };
    const remove = (): void => {
      if (!active) return;
      live.end();
      broadcast(event("funscript_remove", { name }));
    };

    endLive(name);
    scripts.delete(name);
    scripts.set(name, live);
    broadcast(whole());
    lastResend = Date.now();
    return {
      name,
      get active() {
        return active;
      },
      push: (at, pos) => add([{ at, pos }]),
      pushAll: (list) => add(list),
      flush,
      clear() {
        check();
        clearTimeout(flushTimer);
        clearTimeout(resendTimer);
        flushTimer = resendTimer = undefined;
        actions = [];
        pending = [];
        last = -Infinity;
        lastResend = Date.now();
        broadcast(whole());
      },
      remove,
      [Symbol.dispose]: remove,
    };
  }

  const connections = new Map<string, Connection>();
  let port = 0;
  let closed = false;
  const server = createServer((request, response) => {
    const status = refusal(request) ?? 426;
    response.writeHead(status, { Connection: "close", "Content-Length": 0, ...(status === 426 ? { Upgrade: "websocket" } : {}) });
    response.end();
  });

  /** The HTTP status that refuses a request before the user check, if any. */
  function refusal(request: IncomingMessage): number | undefined {
    const host = request.headers.host;
    if (host !== `127.0.0.1:${port}` && host !== `localhost:${port}` && host !== `[::1]:${port}`) return 403;
    // Players are native apps; web pages may not connect.
    if (request.headers.origin !== undefined) return 403;
    if (request.url?.split("?")[0] !== path) return 404;
    return undefined;
  }

  server.on("upgrade", (request: IncomingMessage, socket: Duplex, head: Buffer) => {
    socket.on("error", () => socket.destroy());
    void upgrade(request, socket, head).catch(() => socket.destroy());
  });

  async function upgrade(request: IncomingMessage, socket: Duplex, head: Buffer): Promise<void> {
    const early = refusal(request);
    if (early !== undefined) return reject(socket, early);
    if (!(await sameUser(request))) return reject(socket, 403);
    if (closed) return reject(socket, 503);
    if (connections.size >= MAX_PLAYERS) return reject(socket, 503);
    const key = request.headers["sec-websocket-key"];
    if (
      request.method !== "GET" ||
      request.headers.upgrade?.toLowerCase() !== "websocket" ||
      request.headers["sec-websocket-version"] !== "13" ||
      typeof key !== "string" ||
      Buffer.from(key, "base64").length !== 16
    ) {
      return reject(socket, 400);
    }
    const accept = createHash("sha1").update(key + GUID).digest("base64");
    socket.write(
      "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n" +
        `Sec-WebSocket-Accept: ${accept}\r\n\r\n`,
    );
    (socket as { setNoDelay?: (on: boolean) => void }).setNoDelay?.(true);

    const id = crypto.randomUUID();
    const connection: Connection = {
      id,
      socket,
      player: Object.freeze({ id, extended: false, features: Object.freeze([]) }),
      legacy: false,
      current: false,
      buffer: Buffer.alloc(0),
      fragments: undefined,
      fragmentSize: 0,
      closing: false,
    };
    connections.set(id, connection);
    // HTTP sockets stay half open; a player that ends its side has left.
    socket.on("end", () => socket.end());
    socket.on("close", () => {
      clearTimeout(connection.closeTimer);
      if (connections.delete(id)) emit({ type: "disconnected", player: connection.player });
    });
    emit({ type: "connected", player: connection.player });
    replay(connection);
    socket.on("data", (chunk: Buffer) => receive(connection, chunk));
    if (head.length > 0) receive(connection, head);
  }

  function replay(connection: Connection): void {
    if (media !== undefined) send(connection, event("media_change", { path: media }));
    if (duration !== undefined) send(connection, event("duration_change", { duration }));
    for (const script of scripts.values()) send(connection, Buffer.isBuffer(script) ? script : script.frame());
    if (speed !== undefined) send(connection, event("playbackspeed_change", { speed }));
    if (playing !== undefined) send(connection, event("play_change", { playing }));
    if (time !== undefined) send(connection, event("time_change", { time }));
  }

  function broadcast(frame: Buffer): void {
    for (const connection of connections.values()) send(connection, frame);
  }

  function send(connection: Connection, frame: Buffer): void {
    if (connection.closing || connection.socket.destroyed) return;
    connection.socket.write(frame);
    // A player that does not read must not hold memory for everyone else.
    if (connection.socket.writableLength > MAX_QUEUE) connection.socket.destroy();
  }

  function closeConnection(connection: Connection, code: number): void {
    if (connection.closing) return;
    const payload = Buffer.alloc(2);
    payload.writeUInt16BE(code);
    connection.socket.write(frame(0x8, payload));
    connection.closing = true;
    connection.closeTimer = setTimeout(() => connection.socket.destroy(), CLOSE_WAIT_MS);
    connection.closeTimer.unref();
  }

  function receive(connection: Connection, chunk: Buffer): void {
    connection.buffer = connection.buffer.length === 0 ? chunk : Buffer.concat([connection.buffer, chunk]);
    while (!connection.socket.destroyed && connection.buffer.length > 0) {
      const buffer = connection.buffer;
      if (buffer.length < 2) return;
      const first = buffer[0]!;
      const second = buffer[1]!;
      const fin = (first & 0x80) !== 0;
      const opcode = first & 0x0f;
      let length = second & 0x7f;
      let offset = 2;
      if (length === 126) {
        if (buffer.length < 4) return;
        length = buffer.readUInt16BE(2);
        offset = 4;
      } else if (length === 127) {
        if (buffer.length < 10) return;
        const big = buffer.readBigUInt64BE(2);
        length = big > BigInt(MAX_MESSAGE) ? MAX_MESSAGE + 1 : Number(big);
        offset = 10;
      }
      if ((first & 0x70) !== 0 || (second & 0x80) === 0) return fail(connection, 1002);
      if (length > MAX_MESSAGE) return fail(connection, 1009);
      if (buffer.length < offset + 4 + length) return;
      const mask = buffer.subarray(offset, offset + 4);
      const payload = Buffer.from(buffer.subarray(offset + 4, offset + 4 + length));
      for (let i = 0; i < payload.length; i++) payload[i]! ^= mask[i & 3]!;
      connection.buffer = buffer.subarray(offset + 4 + length);
      onFrame(connection, fin, opcode, payload);
    }
  }

  function fail(connection: Connection, code: number): void {
    closeConnection(connection, code);
    connection.buffer = Buffer.alloc(0);
    connection.socket.removeAllListeners("data");
    connection.socket.resume();
    connection.socket.end();
  }

  function onFrame(connection: Connection, fin: boolean, opcode: number, payload: Buffer): void {
    if (opcode >= 0x8) {
      if (!fin || payload.length > 125) return fail(connection, 1002);
      if (opcode === 0x8) {
        if (!connection.closing) {
          connection.socket.write(frame(0x8, payload.subarray(0, 2)));
          connection.closing = true;
        }
        connection.socket.end();
      } else if (opcode === 0x9) {
        if (!connection.closing) connection.socket.write(frame(0xa, payload));
      } else if (opcode !== 0xa) {
        fail(connection, 1002);
      }
      return;
    }
    if (opcode === 0x0) {
      if (connection.fragments === undefined) return fail(connection, 1002);
      connection.fragmentSize += payload.length;
      if (connection.fragmentSize > MAX_MESSAGE) return fail(connection, 1009);
      connection.fragments.push(payload);
      if (fin) {
        const message = Buffer.concat(connection.fragments);
        connection.fragments = undefined;
        connection.fragmentSize = 0;
        onMessage(connection, message);
      }
      return;
    }
    if (opcode !== 0x1 && opcode !== 0x2) return fail(connection, 1002);
    if (connection.fragments !== undefined) return fail(connection, 1002);
    if (fin) return onMessage(connection, payload);
    connection.fragments = [payload];
    connection.fragmentSize = payload.length;
  }

  function onMessage(connection: Connection, bytes: Buffer): void {
    if (connection.closing) return;
    let value: unknown;
    try {
      value = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
    } catch {
      return;
    }
    if (!isObject(value) || value.type !== "command" || typeof value.name !== "string") return;
    const { name, data } = value;
    if (extended) {
      if (name === "device_hello" || name === "rfp_hello" || name === "mfp_hello") return hello(connection, name, data);
      if (name === "device_state" || name === "rfp_state" || name === "mfp_state") {
        const state = parseState(data);
        if (state === undefined) return;
        connection.player = Object.freeze({ ...connection.player, devices: state });
        emit({ type: "devices", player: connection.player, state });
        return;
      }
    }
    emit({ type: "command", player: connection.player, name, data });
  }

  function hello(connection: Connection, name: string, data: unknown): void {
    if (!isObject(data) || !Number.isInteger(data.protocol) || (data.protocol as number) < 1) return;
    const earlier = name !== "device_hello";
    // A player that sent device_hello keeps the new names.
    if (earlier && connection.current) return;
    connection.current ||= !earlier;
    connection.legacy = earlier;
    send(
      connection,
      event(earlier ? "fapland_hello" : "device_hello", { protocol: 1, application: options.name, version: version ?? null }),
    );
    const application = typeof data.application === "string" ? [...data.application].slice(0, 200).join("") : undefined;
    const theirVersion = typeof data.version === "string" ? [...data.version].slice(0, 100).join("") : undefined;
    // Players that use the earlier names predate features.
    const features = Object.freeze(
      !earlier && Array.isArray(data.features) ? data.features.filter((f): f is string => typeof f === "string") : [],
    );
    const previous = connection.player;
    const { application: _a, version: _v, ...rest } = previous;
    connection.player = Object.freeze({
      ...rest,
      extended: true,
      features,
      ...(application === undefined ? {} : { application }),
      ...(theirVersion === undefined ? {} : { version: theirVersion }),
    });
    if (
      !previous.extended ||
      previous.application !== application ||
      previous.version !== theirVersion ||
      previous.features.join("\n") !== features.join("\n")
    ) {
      emit({ type: "hello", player: connection.player });
    }
  }

  port = await listenFirst(server, manualPort === undefined ? probes(ofsPort(options.id!)) : [manualPort]);
  const endpoint = `ws://127.0.0.1:${port}${path}`;
  let announcer: Announcer | undefined;
  if (announcing) {
    try {
      announcer = announceApp(announcement(endpoint));
    } catch (error) {
      await new Promise<void>((resolve) => server.close(() => resolve()));
      throw error;
    }
  }

  const finite = (value: number, what: string): void => {
    if (typeof value !== "number" || !Number.isFinite(value)) argument(`${what} must be a finite number`);
  };

  const close = async (): Promise<void> => {
    if (closed) return;
    closed = true;
    for (const script of scripts.values()) if (!Buffer.isBuffer(script)) script.end();
    const stopped = new Promise<void>((resolve) => server.close(() => resolve()));
    server.closeIdleConnections();
    const gone = [...connections.values()].map(
      (connection) => new Promise<void>((resolve) => {
        if (connection.socket.destroyed) return resolve();
        connection.socket.once("close", () => resolve());
        closeConnection(connection, 1001);
      }),
    );
    await Promise.all([...gone, announcer?.close()]);
    server.closeAllConnections();
    await stopped;
  };

  return {
    endpoint,
    port,
    get players() {
      return [...connections.values()].map((connection) => connection.player);
    },
    get hubs() {
      return announcer?.hubs ?? [];
    },
    setMedia(path) {
      if (path !== null && typeof path !== "string") argument("path must be a string or null");
      media = path;
      broadcast(event("media_change", { path }));
    },
    setDuration(value) {
      finite(value, "duration");
      duration = value;
      broadcast(event("duration_change", { duration: value }));
    },
    setPlaying(value) {
      playing = value === true;
      broadcast(event("play_change", { playing }));
    },
    setTime(value) {
      finite(value, "time");
      time = value;
      broadcast(event("time_change", { time: value }));
    },
    setSpeed(value) {
      finite(value, "speed");
      speed = value;
      broadcast(event("playbackspeed_change", { speed: value }));
    },
    setScript(name, funscript) {
      if (typeof name !== "string" || name.length === 0) argument("name must be a non-empty string");
      const message = event("funscript_change", { name, funscript });
      endLive(name);
      scripts.delete(name);
      scripts.set(name, message);
      broadcast(message);
    },
    removeScript(name) {
      endLive(name);
      scripts.delete(name);
      broadcast(event("funscript_remove", { name }));
    },
    clearScripts() {
      for (const name of [...scripts.keys()]) endLive(name);
      scripts.clear();
      broadcast(event("project_change", {}));
    },
    liveScript: startLive,
    setRange(player, output, axis, minimum, maximum) {
      if (typeof output !== "string" || output.length === 0) argument("output must be a non-empty string");
      if (typeof axis !== "string" || axis.length === 0) argument("axis must be a non-empty string");
      finite(minimum, "minimum");
      finite(maximum, "maximum");
      if (!(minimum >= 0 && minimum < maximum && maximum <= 1)) argument("the range must satisfy 0 <= minimum < maximum <= 1");
      const id = typeof player === "string" ? player : player?.id;
      const data = { output, axis, minimum, maximum };
      for (const connection of connections.values()) {
        if ((id !== undefined && connection.id !== id) || !connection.player.extended) continue;
        send(connection, event(connection.legacy ? "fapland_set_range" : "device_set_range", data));
      }
    },
    close,
    [Symbol.asyncDispose]: close,
  };
}

function argument(message: string): never {
  throw new FunlinkError("invalid_argument", message);
}

function reject(socket: Duplex, status: number): void {
  const text = { 400: "Bad Request", 403: "Forbidden", 404: "Not Found", 503: "Service Unavailable" }[status] ?? "Error";
  socket.end(`HTTP/1.1 ${status} ${text}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n`);
}

/**
 * The port an OFS server with this Funlink ID tries first: 20000 plus the 32-bit FNV-1a hash of
 * the ID's UTF-8 bytes modulo 10000. Lets an app show its port before it starts serving.
 *
 * ```ts
 * ofsPort("my-game"); // 21976
 * ```
 */
export function ofsPort(id: string): number {
  let hash = 0x811c9dc5;
  for (const byte of new TextEncoder().encode(id)) {
    hash ^= byte;
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return PORT_BASE + (hash % PORT_SPAN);
}

/** The ports to try from `first`, wrapping from 29999 to 20000. */
function probes(first: number): readonly number[] {
  return Array.from({ length: PORT_ATTEMPTS }, (_, i) => PORT_BASE + ((first - PORT_BASE + i) % PORT_SPAN));
}

/** Binds the first free port of `ports` on 127.0.0.1. */
async function listenFirst(server: Server, ports: readonly number[]): Promise<number> {
  for (const port of ports) {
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
    if (bound) return (server.address() as { port: number }).port;
  }
  throw new FunlinkError("no_port", ports.length === 1 ? `port ${ports[0]} is taken` : `ports ${ports[0]} to ${ports[ports.length - 1]} are taken`);
}

/** One unmasked, unfragmented server frame. */
function frame(opcode: number, payload: Buffer): Buffer {
  const length = payload.length;
  const header = length < 126 ? Buffer.alloc(2) : length < 65536 ? Buffer.alloc(4) : Buffer.alloc(10);
  header[0] = 0x80 | opcode;
  if (length < 126) {
    header[1] = length;
  } else if (length < 65536) {
    header[1] = 126;
    header.writeUInt16BE(length, 2);
  } else {
    header[1] = 127;
    header.writeBigUInt64BE(BigInt(length), 2);
  }
  return Buffer.concat([header, payload]);
}

function event(name: string, data: unknown): Buffer {
  return frame(0x1, Buffer.from(JSON.stringify({ type: "event", name, data })));
}

const isObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const text = (value: unknown, fallback = ""): string => (typeof value === "string" ? value : fallback);
const textOrNull = (value: unknown): string | null => (typeof value === "string" ? value : null);
const numberOr = <T>(value: unknown, fallback: T): number | T =>
  typeof value === "number" && Number.isFinite(value) ? value : fallback;
const list = (value: unknown): readonly Record<string, unknown>[] =>
  Array.isArray(value) ? value.slice(0, MAX_ITEMS).filter(isObject) : [];

/** Reads a `device_state`, ignoring unknown fields and filling in missing optional ones. */
function parseState(data: unknown): DeviceState | undefined {
  if (!isObject(data)) return undefined;
  const outputs = list(data.outputs)
    .filter((output) => typeof output.id === "string")
    .map(
      (output): DeviceOutput =>
        Object.freeze({
          id: output.id as string,
          kind: text(output.kind),
          detail: text(output.detail),
          status: text(output.status, "disconnected"),
          error: textOrNull(output.error),
          rate: numberOr(output.rate, null),
          axes: Object.freeze(
            list(output.axes)
              .filter((axis) => typeof axis.axis === "string")
              .map(
                (axis): DeviceOutputAxis =>
                  Object.freeze({
                    axis: axis.axis as string,
                    enabled: axis.enabled === true,
                    minimum: numberOr(axis.minimum, 0),
                    maximum: numberOr(axis.maximum, 1),
                  }),
              ),
          ),
        }),
    );
  const axes = list(data.axes)
    .filter((axis) => typeof axis.axis === "string")
    .map(
      (axis): DeviceAxis =>
        Object.freeze({
          axis: axis.axis as string,
          name: text(axis.name, axis.axis as string),
          script: textOrNull(axis.script),
          motionProvider: textOrNull(axis.motionProvider),
          link: textOrNull(axis.link),
          syncing: axis.syncing === true,
        }),
    );
  const playback = isObject(data.playback)
    ? Object.freeze({
        media: textOrNull(data.playback.media),
        playing: data.playback.playing === true,
        position: numberOr(data.playback.position, 0),
        duration: numberOr(data.playback.duration, null),
        speed: numberOr(data.playback.speed, 1),
      })
    : null;
  return Object.freeze({ outputs: Object.freeze(outputs), axes: Object.freeze(axes), playback });
}
