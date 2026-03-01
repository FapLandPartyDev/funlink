// SPDX-License-Identifier: LGPL-3.0-or-later

import assert from "node:assert/strict";
import { createHash, randomBytes } from "node:crypto";
import { connect, createServer, type Socket } from "node:net";
import { test } from "node:test";
import { FunlinkError, ofsPort, serveOfs, startHub, type HubEvent, type OfsEvent } from "../src/index.js";

/** A fresh ID per server, so parallel runs probe different ports. */
const uid = (): string => `test-${randomBytes(6).toString("hex")}`;

/** The ports a server with this ID may bind, in probing order. */
const probed = (id: string): number[] => Array.from({ length: 100 }, (_, i) => 20000 + ((ofsPort(id) - 20000 + i) % 10000));

interface Message {
  readonly type: string;
  readonly name: string;
  readonly data: Record<string, unknown>;
}

interface Frame {
  readonly opcode: number;
  readonly payload: Buffer;
}

/** A minimal WebSocket client that masks its frames, as RFC 6455 demands of clients. */
class RawClient {
  private buffer = Buffer.alloc(0);
  private readonly frames: Frame[] = [];
  private waiters: (() => void)[] = [];
  closed = false;

  private constructor(
    private readonly socket: Socket,
    readonly status: number,
  ) {
    socket.on("data", (chunk: Buffer) => {
      this.buffer = Buffer.concat([this.buffer, chunk]);
      this.parse();
    });
    socket.on("close", () => {
      this.closed = true;
      this.wake();
    });
  }

  /** Opens the handshake and resolves with the client, or with its HTTP status when refused. */
  static open(port: number, options: { path?: string; headers?: Record<string, string> } = {}): Promise<RawClient> {
    const key = randomBytes(16).toString("base64");
    const headers: Record<string, string> = {
      Host: `127.0.0.1:${port}`,
      Upgrade: "websocket",
      Connection: "Upgrade",
      "Sec-WebSocket-Key": key,
      "Sec-WebSocket-Version": "13",
      ...options.headers,
    };
    const request =
      `GET ${options.path ?? "/ofs"} HTTP/1.1\r\n` +
      Object.entries(headers)
        .map(([name, value]) => `${name}: ${value}\r\n`)
        .join("") +
      "\r\n";
    return new Promise((resolve, reject) => {
      const socket = connect(port, "127.0.0.1", () => socket.write(request));
      let head = Buffer.alloc(0);
      const onData = (chunk: Buffer): void => {
        head = Buffer.concat([head, chunk]);
        const end = head.indexOf("\r\n\r\n");
        if (end < 0) return;
        socket.off("data", onData);
        const lines = head.subarray(0, end).toString("latin1").split("\r\n");
        const status = Number(lines[0]?.split(" ")[1]);
        if (status === 101) {
          const accept = createHash("sha1").update(`${key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).digest("base64");
          assert.ok(lines.includes(`Sec-WebSocket-Accept: ${accept}`), "the accept hash matches");
        }
        const client = new RawClient(socket, status);
        const rest = head.subarray(end + 4);
        if (rest.length > 0) socket.emit("data", rest);
        resolve(client);
      };
      socket.on("data", onData);
      socket.on("error", reject);
    });
  }

  private wake(): void {
    const waiters = this.waiters;
    this.waiters = [];
    for (const waiter of waiters) waiter();
  }

  private parse(): void {
    for (;;) {
      if (this.buffer.length < 2) return;
      const second = this.buffer[1]!;
      assert.equal(second & 0x80, 0, "server frames are not masked");
      let length = second & 0x7f;
      let offset = 2;
      if (length === 126) {
        if (this.buffer.length < 4) return;
        length = this.buffer.readUInt16BE(2);
        offset = 4;
      } else if (length === 127) {
        if (this.buffer.length < 10) return;
        length = Number(this.buffer.readBigUInt64BE(2));
        offset = 10;
      }
      if (this.buffer.length < offset + length) return;
      this.frames.push({ opcode: this.buffer[0]! & 0x0f, payload: this.buffer.subarray(offset, offset + length) });
      this.buffer = this.buffer.subarray(offset + length);
      this.wake();
    }
  }

  /** Sends one masked frame. */
  frame(opcode: number, payload: Buffer | string, fin = true): void {
    const data = typeof payload === "string" ? Buffer.from(payload) : payload;
    const header =
      data.length < 126 ? Buffer.from([0, 0x80 | data.length]) : Buffer.from([0, 0x80 | 126, data.length >> 8, data.length & 0xff]);
    header[0] = (fin ? 0x80 : 0) | opcode;
    const mask = randomBytes(4);
    const masked = Buffer.from(data.map((byte, i) => byte ^ mask[i & 3]!));
    this.socket.write(Buffer.concat([header, mask, masked]));
  }

  command(name: string, data: unknown): void {
    this.frame(0x1, JSON.stringify({ type: "command", name, data }));
  }

  /** The next frame, of any kind. */
  async next(ms = 3000): Promise<Frame> {
    const deadline = Date.now() + ms;
    while (this.frames.length === 0) {
      if (this.closed) throw new Error("closed");
      const left = deadline - Date.now();
      if (left <= 0) throw new Error("timed out");
      await new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, left);
        this.waiters.push(() => {
          clearTimeout(timer);
          resolve();
        });
      });
    }
    return this.frames.shift()!;
  }

  /** The next text message. */
  async message(): Promise<Message> {
    const frame = await this.next();
    assert.equal(frame.opcode, 0x1);
    return JSON.parse(frame.payload.toString("utf8")) as Message;
  }

  /** Waits for the socket to close. */
  async ended(ms = 3000): Promise<void> {
    const deadline = Date.now() + ms;
    while (!this.closed) {
      if (Date.now() > deadline) throw new Error("timed out");
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
  }

  /** Every text message that arrives within `ms`, with its arrival time. */
  async collect(ms: number): Promise<(Message & { readonly time: number })[]> {
    const deadline = Date.now() + ms;
    const messages: (Message & { readonly time: number })[] = [];
    for (;;) {
      const left = deadline - Date.now();
      if (left <= 0) return messages;
      let frame: Frame;
      try {
        frame = await this.next(left);
      } catch {
        return messages;
      }
      messages.push({ ...(JSON.parse(frame.payload.toString("utf8")) as Message), time: Date.now() });
    }
  }

  destroy(): void {
    this.socket.destroy();
  }
}

function waitFor<T>(check: () => T | undefined, ms = 3000): Promise<T> {
  return new Promise((resolve, reject) => {
    const started = Date.now();
    const tick = (): void => {
      const value = check();
      if (value !== undefined) resolve(value);
      else if (Date.now() - started > ms) reject(new Error("timed out"));
      else setTimeout(tick, 10);
    };
    tick();
  });
}

async function freePort(): Promise<number> {
  const server = createServer();
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address() as { port: number };
  await new Promise<void>((resolve) => server.close(() => resolve()));
  return port;
}

const state = {
  outputs: [
    {
      id: "serial:0",
      kind: "Serial",
      detail: "/dev/ttyUSB0",
      status: "warming-up",
      error: null,
      rate: 60,
      future: true,
      axes: [{ axis: "L0", enabled: true, minimum: 0.1, maximum: 0.9 }],
    },
  ],
  axes: [{ axis: "L0", name: "Up/Down", script: "round.funscript", motionProvider: null, link: null, syncing: false }],
  playback: { media: "round.mp4", playing: true, position: 12.3, duration: 60, speed: 1 },
};

test("a new player gets the kept state in order", async () => {
  await using ofs = await serveOfs({ id: uid(), name: "Game", announce: false });
  assert.equal(ofs.endpoint, `ws://127.0.0.1:${ofs.port}/ofs`);
  ofs.setTime(12.5);
  ofs.setSpeed(1.25);
  ofs.setPlaying(true);
  ofs.setScript("round.funscript", { actions: [{ at: 0, pos: 50 }] });
  ofs.setDuration(60);
  ofs.setMedia("/videos/round.mp4");
  ofs.setScript("round.twist.funscript", { actions: [] });

  const client = await RawClient.open(ofs.port);
  assert.equal(client.status, 101);
  const replay = await Promise.all(Array.from({ length: 7 }, () => client.message()));
  assert.deepEqual(replay, [
    { type: "event", name: "media_change", data: { path: "/videos/round.mp4" } },
    { type: "event", name: "duration_change", data: { duration: 60 } },
    { type: "event", name: "funscript_change", data: { name: "round.funscript", funscript: { actions: [{ at: 0, pos: 50 }] } } },
    { type: "event", name: "funscript_change", data: { name: "round.twist.funscript", funscript: { actions: [] } } },
    { type: "event", name: "playbackspeed_change", data: { speed: 1.25 } },
    { type: "event", name: "play_change", data: { playing: true } },
    { type: "event", name: "time_change", data: { time: 12.5 } },
  ]);
  ofs.removeScript("round.twist.funscript");
  assert.deepEqual(await client.message(), { type: "event", name: "funscript_remove", data: { name: "round.twist.funscript" } });
  ofs.clearScripts();
  assert.deepEqual(await client.message(), { type: "event", name: "project_change", data: {} });
  client.destroy();
});

test("setters reach every player", async () => {
  await using ofs = await serveOfs({ id: uid(), name: "Game", announce: false });
  const first = await RawClient.open(ofs.port);
  const second = await RawClient.open(ofs.port);
  await waitFor(() => (ofs.players.length === 2 ? true : undefined));
  ofs.setTime(3.25);
  for (const client of [first, second]) {
    assert.deepEqual(await client.message(), { type: "event", name: "time_change", data: { time: 3.25 } });
  }
  ofs.setSpeed(1.5);
  assert.equal((await second.message()).name, "playbackspeed_change");
  first.destroy();
  second.destroy();
});

test("an extended player says hello, reports devices and takes range edits", async () => {
  const events: OfsEvent[] = [];
  await using ofs = await serveOfs({ id: uid(), name: "Game", version: "1.2.3", announce: false, onEvent: (e) => events.push(e) });
  const client = await RawClient.open(ofs.port);
  client.command("device_hello", { protocol: 3, application: "RustyFunPlayer", version: "0.2.0" });
  client.command("rfp_hello", { protocol: 1, application: "RustyFunPlayer", version: "0.2.0" });
  assert.deepEqual(await client.message(), {
    type: "event",
    name: "device_hello",
    data: { protocol: 1, application: "Game", version: "1.2.3" },
  });
  const hello = await waitFor(() => events.find((e) => e.type === "hello"));
  assert.equal(hello.player.application, "RustyFunPlayer");
  assert.equal(hello.player.version, "0.2.0");
  assert.equal(hello.player.extended, true);

  client.command("device_state", state);
  const devices = await waitFor(() => events.find((e) => e.type === "devices"));
  assert.ok(devices.type === "devices");
  assert.deepEqual(devices.state, {
    outputs: [
      {
        id: "serial:0",
        kind: "Serial",
        detail: "/dev/ttyUSB0",
        status: "warming-up",
        error: null,
        rate: 60,
        axes: [{ axis: "L0", enabled: true, minimum: 0.1, maximum: 0.9 }],
      },
    ],
    axes: state.axes,
    playback: state.playback,
  });
  assert.deepEqual(ofs.players[0]?.devices, devices.state);

  const player = ofs.players[0]!;
  ofs.setRange(player, "serial:0", "L0", 0.2, 0.8);
  assert.deepEqual(await client.message(), {
    type: "event",
    name: "device_set_range",
    data: { output: "serial:0", axis: "L0", minimum: 0.2, maximum: 0.8 },
  });
  ofs.setRange(undefined, "serial:0", "R1", 0, 1);
  assert.equal((await client.message()).data.axis, "R1");
  for (const [min, max] of [[0.5, 0.5], [-0.1, 0.5], [0.2, 1.1], [Number.NaN, 1]] as const) {
    assert.throws(
      () => ofs.setRange(player, "serial:0", "L0", min, max),
      (error: unknown) => error instanceof FunlinkError && error.code === "invalid_argument",
    );
  }
  assert.throws(() => ofs.setRange(player, "serial:0", "", 0, 1), FunlinkError);
  assert.equal(events.filter((e) => e.type === "hello").length, 1);
  client.destroy();
});

test("a player with an earlier hello gets the earlier names", async () => {
  const events: OfsEvent[] = [];
  await using ofs = await serveOfs({ id: uid(), name: "Game", announce: false, onEvent: (e) => events.push(e) });
  const plain = await RawClient.open(ofs.port);
  const client = await RawClient.open(ofs.port);
  client.command("rfp_hello", { protocol: 1, application: "RustyFunPlayer", version: null });
  assert.deepEqual(await client.message(), {
    type: "event",
    name: "fapland_hello",
    data: { protocol: 1, application: "Game", version: null },
  });
  client.command("rfp_state", { outputs: [{ id: "handy:0" }], playback: null });
  const devices = await waitFor(() => events.find((e) => e.type === "devices"));
  assert.ok(devices.type === "devices");
  assert.deepEqual(devices.state.outputs, [
    { id: "handy:0", kind: "", detail: "", status: "disconnected", error: null, rate: null, axes: [] },
  ]);
  assert.equal(devices.state.playback, null);

  ofs.setRange(undefined, "handy:0", "L0", 0.1, 0.9);
  assert.deepEqual(await client.message(), {
    type: "event",
    name: "fapland_set_range",
    data: { output: "handy:0", axis: "L0", minimum: 0.1, maximum: 0.9 },
  });
  // The plain player gets no range edits; the next event it sees is this one.
  ofs.setPlaying(false);
  assert.equal((await plain.message()).name, "play_change");
  plain.destroy();
  client.destroy();
});

test("player commands become events and leave the kept state alone", async () => {
  const events: OfsEvent[] = [];
  await using ofs = await serveOfs({ id: uid(), name: "Game", announce: false, onEvent: (e) => events.push(e) });
  const client = await RawClient.open(ofs.port);
  client.command("change_time", { time: 42 });
  client.frame(0x1, "not json");
  client.frame(0x1, Buffer.from([0xff, 0xfe]));
  client.command("device_hello", { protocol: 0, application: "Old" });
  client.frame(0x2, JSON.stringify({ type: "command", name: "change_play", data: { playing: true } }));
  const commands = await waitFor(() => {
    const found = events.filter((e) => e.type === "command");
    return found.length === 2 ? found : undefined;
  });
  assert.deepEqual(
    commands.map((e) => e.type === "command" && [e.name, e.data]),
    [
      ["change_time", { time: 42 }],
      ["change_play", { playing: true }],
    ],
  );
  assert.deepEqual(
    events.map((e) => e.type),
    ["connected", "command", "command"],
  );
  client.destroy();
  await waitFor(() => events.find((e) => e.type === "disconnected"));
  assert.equal(ofs.players.length, 0);
  // Commands did not touch the kept state: a new player gets no replay.
  const next = await RawClient.open(ofs.port);
  ofs.setSpeed(2);
  assert.equal((await next.message()).name, "playbackspeed_change");
  next.destroy();
});

test("a plain server forwards extension commands untouched", async () => {
  const events: OfsEvent[] = [];
  await using ofs = await serveOfs({ id: uid(), name: "Game", announce: false, extended: false, onEvent: (e) => events.push(e) });
  const client = await RawClient.open(ofs.port);
  client.command("device_hello", { protocol: 1, application: "RustyFunPlayer", version: null });
  const command = await waitFor(() => events.find((e) => e.type === "command"));
  assert.ok(command.type === "command" && command.name === "device_hello");
  assert.equal(ofs.players[0]?.extended, false);
  client.destroy();
});

test("the server refuses web pages, other hosts, other paths and plain HTTP", async () => {
  await using ofs = await serveOfs({ id: uid(), name: "Game", announce: false });
  assert.equal((await RawClient.open(ofs.port, { headers: { Origin: "https://example.org" } })).status, 403);
  assert.equal((await RawClient.open(ofs.port, { headers: { Host: "evil.example:80" } })).status, 403);
  assert.equal((await RawClient.open(ofs.port, { headers: { Host: `localhost:${ofs.port}` } })).status, 101);
  assert.equal((await RawClient.open(ofs.port, { path: "/other" })).status, 404);
  assert.equal((await RawClient.open(ofs.port, { headers: { "Sec-WebSocket-Version": "8" } })).status, 400);
  assert.equal((await fetch(`http://127.0.0.1:${ofs.port}/ofs`)).status, 426);
});

test("the server limits players and message sizes", async () => {
  await using ofs = await serveOfs({ id: uid(), name: "Game", announce: false });
  const clients = await Promise.all(Array.from({ length: 16 }, () => RawClient.open(ofs.port)));
  assert.ok(clients.every((client) => client.status === 101));
  assert.equal((await RawClient.open(ofs.port)).status, 503);

  const big = clients[0]!;
  const payload = Buffer.alloc(256 * 1024 + 1, 0x20);
  // A 64-bit length header announces the oversized frame.
  const header = Buffer.alloc(10);
  header[0] = 0x81;
  header[1] = 0x80 | 127;
  header.writeBigUInt64BE(BigInt(payload.length), 2);
  (big as unknown as { socket: Socket }).socket.write(Buffer.concat([header, randomBytes(4)]));
  const close = await big.next();
  assert.equal(close.opcode, 0x8);
  assert.equal(close.payload.readUInt16BE(0), 1009);
  await big.ended();
  for (const client of clients) client.destroy();
});

test("fragmented messages are joined and pings are answered", async () => {
  const events: OfsEvent[] = [];
  await using ofs = await serveOfs({ id: uid(), name: "Game", announce: false, onEvent: (e) => events.push(e) });
  const client = await RawClient.open(ofs.port);
  const text = JSON.stringify({ type: "command", name: "change_time", data: { time: 7 } });
  client.frame(0x1, text.slice(0, 10), false);
  client.frame(0x9, "hi");
  client.frame(0x0, text.slice(10, 20), false);
  client.frame(0x0, text.slice(20), true);
  const pong = await client.next();
  assert.equal(pong.opcode, 0xa);
  assert.equal(pong.payload.toString(), "hi");
  const command = await waitFor(() => events.find((e) => e.type === "command"));
  assert.ok(command.type === "command");
  assert.deepEqual(command.data, { time: 7 });

  client.frame(0x8, Buffer.from([0x03, 0xe8]));
  const close = await client.next();
  assert.equal(close.opcode, 0x8);
  assert.equal(close.payload.readUInt16BE(0), 1000);
  await client.ended();
});

test("the server announces itself to Funlink hubs", async () => {
  process.env.FUNLINK_PORT = String(await freePort());
  const events: HubEvent[] = [];
  await using hub = await startHub({ name: "Hub", supports: ["ofs-ws-extended", "ofs-ws"], onEvent: (e) => events.push(e) });
  const id = uid();
  const ofs = await serveOfs({ id, name: "My Game", version: "1.0.0" });
  const found = await waitFor(() => events.find((e) => e.type === "found"));
  assert.equal(found.peer.id, id);
  assert.equal(found.peer.version, "1.0.0");
  assert.deepEqual(found.peer.usable, [
    { protocol: "ofs-ws-extended", endpoint: ofs.endpoint },
    { protocol: "ofs-ws", endpoint: ofs.endpoint },
  ]);
  await waitFor(() => (ofs.hubs.length === 1 ? true : undefined));
  await ofs.close();
  const lost = await waitFor(() => events.find((e) => e.type === "lost"));
  assert.equal(lost.type === "lost" && lost.reason, "bye");
  assert.equal(hub.peers.length, 0);

  await assert.rejects(serveOfs({ id: uid(), name: "Game", announce: false, path: "ofs" }), FunlinkError);
});

const invalidArgument = (error: unknown): boolean => error instanceof FunlinkError && error.code === "invalid_argument";

test("the default port derives from the id", async () => {
  assert.equal(ofsPort("my-game"), 21976);
  assert.equal(ofsPort("fapland"), 20445);
  assert.equal(ofsPort("org.fapland.app"), 25112);
  assert.equal(ofsPort("a"), 22220);
  assert.equal(ofsPort("Castle-of-Temptation"), 20087);

  const id = uid();
  await using ofs = await serveOfs({ id, name: "Game", announce: false });
  // The hashed port, or a later probe when another program holds it.
  assert.ok(probed(id).includes(ofs.port), `port ${ofs.port}`);
  assert.equal(ofs.endpoint, `ws://127.0.0.1:${ofs.port}/ofs`);

  await assert.rejects(serveOfs({ name: "No ID", announce: false }), invalidArgument);
  await assert.rejects(serveOfs({ name: "No ID" }), invalidArgument);
});

test("a taken port makes the server probe the next one", async () => {
  const id = uid();
  const ports = probed(id);
  const blocker = createServer();
  await new Promise<void>((resolve, reject) => {
    blocker.once("error", reject);
    blocker.listen(ports[0], "127.0.0.1", resolve);
  });
  try {
    await using ofs = await serveOfs({ id, name: "Game", announce: false });
    assert.ok(ports.slice(1).includes(ofs.port), `port ${ofs.port}`);
    // Usually the very next one, unless something else holds that too.
    await using second = await serveOfs({ id, name: "Game", announce: false });
    assert.ok(ports.indexOf(second.port) > ports.indexOf(ofs.port));
  } finally {
    await new Promise<void>((resolve) => blocker.close(() => resolve()));
  }
});

test("a manual port is bound exactly or fails", async () => {
  const port = await freePort();
  await using ofs = await serveOfs({ name: "Game", announce: false, manualPort: port, path: "/game" });
  assert.equal(ofs.endpoint, `ws://127.0.0.1:${port}/game`);
  assert.equal((await RawClient.open(port, { path: "/game" })).status, 101);
  await assert.rejects(
    serveOfs({ id: uid(), name: "Game", announce: false, manualPort: port }),
    (error: unknown) => error instanceof FunlinkError && error.code === "no_port",
  );
  await assert.rejects(serveOfs({ id: uid(), name: "Game", announce: false, manualPort: 0 }), invalidArgument);
});

test("close() closes the players and can be called twice", async () => {
  const events: OfsEvent[] = [];
  const ofs = await serveOfs({ id: uid(), name: "Game", announce: false, onEvent: (e) => events.push(e) });
  const client = await RawClient.open(ofs.port);
  await waitFor(() => (ofs.players.length === 1 ? true : undefined));
  const closing = ofs.close();
  const close = await client.next();
  assert.equal(close.opcode, 0x8);
  assert.equal(close.payload.readUInt16BE(0), 1001);
  client.frame(0x8, close.payload);
  await closing;
  await ofs.close();
  await client.ended();
  assert.ok(events.some((e) => e.type === "disconnected"));
  await assert.rejects(RawClient.open(ofs.port));
});

const sleep = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms));

/** A player that says hello with these features and has read the answer. */
async function featurePlayer(port: number, features: unknown[] = ["funscript_append"]): Promise<RawClient> {
  const client = await RawClient.open(port);
  client.command("device_hello", { protocol: 1, application: "Player", version: null, features });
  assert.equal((await client.message()).name, "device_hello");
  return client;
}

const actionsOf = (message: Message): unknown => (message.data.funscript as { actions: unknown }).actions;

test("players list their features in device_hello", async () => {
  await using ofs = await serveOfs({ id: uid(), name: "Game", announce: false });
  const modern = await featurePlayer(ofs.port, ["funscript_append", 5, "future"]);
  const legacy = await RawClient.open(ofs.port);
  legacy.command("rfp_hello", { protocol: 1, application: "Old", version: null, features: ["funscript_append"] });
  assert.equal((await legacy.message()).name, "fapland_hello");
  const players = ofs.players;
  assert.deepEqual(players.map((player) => player.features), [["funscript_append", "future"], []]);
  modern.destroy();
  legacy.destroy();
});

test("a live script appends new actions in batches to players that support it", async () => {
  await using ofs = await serveOfs({ id: uid(), name: "Game", announce: false });
  const client = await featurePlayer(ofs.port);
  const live = ofs.liveScript("live.funscript");
  const created = await client.message();
  assert.equal(created.name, "funscript_change");
  assert.deepEqual(created.data.funscript, { version: "1.0", inverted: false, range: 100, actions: [] });

  const started = Date.now();
  live.push(100, 10);
  live.push(200, 20);
  const batch = await client.message();
  assert.ok(Date.now() - started < 200);
  assert.deepEqual(batch, { type: "event", name: "funscript_append", data: { name: "live.funscript", actions: [{ at: 100, pos: 10 }, { at: 200, pos: 20 }] } });

  live.pushAll(Array.from({ length: 2500 }, (_, i) => ({ at: 300 + i, pos: i % 101 })));
  live.flush();
  const chunks = await client.collect(150);
  assert.deepEqual(chunks.map((m) => [m.name, (m.data.actions as unknown[]).length]), [
    ["funscript_append", 1000],
    ["funscript_append", 1000],
    ["funscript_append", 500],
  ]);
  assert.deepEqual((chunks[0]!.data.actions as unknown[])[0], { at: 300, pos: 0 });
  client.destroy();
});

test("a live script resends the whole script at most every 250 ms to other players", async () => {
  await using ofs = await serveOfs({ id: uid(), name: "Game", announce: false });
  const client = await RawClient.open(ofs.port);
  const live = ofs.liveScript("live.funscript");
  assert.deepEqual(actionsOf(await client.message()), []);
  const listening = client.collect(1200);
  const pushed: { at: number; pos: number }[] = [];
  for (let i = 0; i < 60; i++) {
    pushed.push({ at: i * 10, pos: i });
    live.push(i * 10, i);
    await sleep(10);
  }
  const messages = await listening;
  assert.ok(messages.length >= 2, `${messages.length} resends`);
  assert.ok(messages.every((m) => m.name === "funscript_change"));
  for (let i = 1; i < messages.length; i++) {
    assert.ok(messages[i]!.time - messages[i - 1]!.time >= 200, "resends are throttled");
  }
  assert.deepEqual(actionsOf(messages.at(-1)!), pushed);
  client.destroy();
});

test("a late player gets a live script in the replay, then only new actions", async () => {
  await using ofs = await serveOfs({ id: uid(), name: "Game", announce: false });
  ofs.setScript("static.funscript", { actions: [] });
  const live = ofs.liveScript("live.funscript");
  live.pushAll([{ at: 0, pos: 0 }, { at: 100, pos: 100 }]);
  live.flush();
  ofs.setPlaying(true);
  const client = await RawClient.open(ofs.port);
  const replay = [await client.message(), await client.message(), await client.message()];
  assert.deepEqual(replay.map((m) => [m.name, m.data.name]), [
    ["funscript_change", "static.funscript"],
    ["funscript_change", "live.funscript"],
    ["play_change", undefined],
  ]);
  assert.deepEqual(actionsOf(replay[1]!), [{ at: 0, pos: 0 }, { at: 100, pos: 100 }]);
  client.command("device_hello", { protocol: 1, application: "Player", version: null, features: ["funscript_append"] });
  assert.equal((await client.message()).name, "device_hello");
  live.push(200, 50);
  live.flush();
  assert.deepEqual((await client.message()).data, { name: "live.funscript", actions: [{ at: 200, pos: 50 }] });
  client.destroy();
});

test("a live script keeps at most maxActions for new players", async () => {
  await using ofs = await serveOfs({ id: uid(), name: "Game", announce: false });
  const live = ofs.liveScript("live.funscript", { maxActions: 3 });
  live.pushAll([0, 1, 2, 3, 4].map((i) => ({ at: i * 100, pos: i * 10 })));
  live.flush();
  const client = await RawClient.open(ofs.port);
  assert.deepEqual(actionsOf(await client.message()), [
    { at: 200, pos: 20 },
    { at: 300, pos: 30 },
    { at: 400, pos: 40 },
  ]);
  assert.throws(() => ofs.liveScript("x", { maxActions: 0 }), invalidArgument);
  client.destroy();
});

test("a live script rejects actions out of order or out of range", async () => {
  await using ofs = await serveOfs({ id: uid(), name: "Game", announce: false });
  const client = await featurePlayer(ofs.port);
  const live = ofs.liveScript("live.funscript");
  await client.message();
  live.push(100, 10);
  for (const [at, pos] of [[100, 20], [50, 20], [200, 101], [200, -1], [200, Number.NaN], [200.5, 10], [Number.POSITIVE_INFINITY, 10]] as const) {
    assert.throws(() => live.push(at, pos), invalidArgument, `${at} ${pos}`);
  }
  // A bad action anywhere rejects the whole batch.
  assert.throws(() => live.pushAll([{ at: 200, pos: 0 }, { at: 150, pos: 0 }]), invalidArgument);
  live.push(150, 15);
  live.flush();
  assert.deepEqual((await client.message()).data.actions, [{ at: 100, pos: 10 }, { at: 150, pos: 15 }]);
  client.destroy();
});

test("a live script can be flushed, cleared and removed", async () => {
  await using ofs = await serveOfs({ id: uid(), name: "Game", announce: false });
  const client = await featurePlayer(ofs.port);
  {
    using live = ofs.liveScript("live.funscript");
    await client.message();
    live.push(100, 10);
    live.flush();
    assert.equal((await client.message()).name, "funscript_append");
    // flush() sent everything; the 50 ms tick has nothing left.
    assert.deepEqual(await client.collect(120), []);

    live.clear();
    const cleared = await client.message();
    assert.equal(cleared.name, "funscript_change");
    assert.deepEqual(actionsOf(cleared), []);
    live.push(10, 5); // After clear() the script may start over.
    live.flush();
    assert.deepEqual((await client.message()).data.actions, [{ at: 10, pos: 5 }]);
  }
  // Leaving the block disposed the handle.
  assert.deepEqual(await client.message(), { type: "event", name: "funscript_remove", data: { name: "live.funscript" } });

  const live = ofs.liveScript("other.funscript");
  await client.message();
  live.remove();
  assert.equal((await client.message()).name, "funscript_remove");
  assert.equal(live.active, false);
  assert.throws(() => live.push(1, 1), invalidArgument);
  live.remove(); // Idempotent.

  const replaced = ofs.liveScript("third.funscript");
  await client.message();
  ofs.setScript("third.funscript", { actions: [] });
  await client.message();
  assert.equal(replaced.active, false);
  assert.throws(() => replaced.push(1, 1), invalidArgument);
  client.destroy();
});

test("a live script keeps 8000 actions by default and fits every message in 256 KiB", async () => {
  await using ofs = await serveOfs({ id: uid(), name: "Game", announce: false });
  const kept = ofs.liveScript("kept.funscript");
  kept.pushAll(Array.from({ length: 8001 }, (_, i) => ({ at: i, pos: 50 })));
  kept.flush();
  // Large timestamps make 20000 actions far larger than one message may be.
  const big = ofs.liveScript("big.funscript", { maxActions: 20_000 });
  const pushed = Array.from({ length: 20_000 }, (_, i) => ({ at: 1_000_000_000_000 + i, pos: 33.333 }));
  big.pushAll(pushed);
  big.flush();

  const client = await RawClient.open(ofs.port);
  const replay = [await client.next(), await client.next()];
  for (const frame of replay) assert.ok(frame.payload.length <= 256 * 1024, `${frame.payload.length} bytes`);
  const [first, second] = replay.map((frame) => JSON.parse(frame.payload.toString("utf8")) as Message);
  const keptActions = actionsOf(first!) as { at: number }[];
  assert.equal(keptActions.length, 8000);
  assert.equal(keptActions[0]!.at, 1);
  const bigActions = actionsOf(second!) as { at: number }[];
  assert.ok(bigActions.length > 1000 && bigActions.length < 20_000, `${bigActions.length} actions`);
  assert.deepEqual(bigActions, pushed.slice(pushed.length - bigActions.length));
  // The newest action that did not fit would have pushed the message over the limit.
  const older = pushed[pushed.length - bigActions.length - 1];
  assert.ok(replay[1]!.payload.length + JSON.stringify(older).length + 1 > 256 * 1024);
  client.destroy();
});
