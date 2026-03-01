// SPDX-License-Identifier: LGPL-3.0-or-later

import assert from "node:assert/strict";
import { createServer } from "node:net";
import { test } from "node:test";
import { announce, customProtocol, FunlinkError, startHub, type HubEvent, type Protocol } from "../src/index.js";

async function freePort(): Promise<number> {
  const server = createServer();
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address() as { port: number };
  await new Promise<void>((resolve) => server.close(() => resolve()));
  return port;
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

const post = (port: number, path: string, body: unknown, headers: Record<string, string> = {}): Promise<Response> =>
  fetch(`http://127.0.0.1:${port}/funlink/v1/${path}`, {
    method: "POST",
    headers: { "Content-Type": "application/json", ...headers },
    body: JSON.stringify(body),
  });

const record = {
  id: "test-app",
  session: "abcdefgh",
  name: "Test",
  services: [{ protocol: "ofs-ws", endpoint: "ws://127.0.0.1:8080/ofs" }],
};

test("a peer announces to a hub, which reports it found, connected and gone", async () => {
  process.env.FUNLINK_PORT = String(await freePort());
  const events: HubEvent[] = [];
  await using hub = await startHub({ name: "Hub", supports: ["ofs-ws"], onEvent: (e) => events.push(e) });
  const peer = announce({
    id: "player",
    name: "Player",
    version: "1.0.0",
    services: [{ protocol: "ofs-ws", endpoint: "ws://127.0.0.1:8080/ofs" }],
  });

  const found = await waitFor(() => events.find((e) => e.type === "found"));
  assert.equal(found.peer.name, "Player");
  assert.equal(found.peer.session, peer.session);
  assert.deepEqual(found.peer.usable.map((s) => s.protocol), ["ofs-ws"]);

  hub.setState(found.peer, "connected");
  peer.update({ id: "player", name: "Player", services: [{ protocol: "ofs-ws", endpoint: "ws://127.0.0.1:8081/ofs" }] });
  const status = await waitFor(() => peer.hubs.find((h) => h.state === "connected"));
  assert.equal(status.hub.name, "Hub");
  assert.deepEqual(status.supported, ["ofs-ws"]);

  await peer.close();
  const lost = await waitFor(() => events.find((e) => e.type === "lost"));
  assert.equal(lost.type === "lost" && lost.reason, "bye");
  assert.equal(hub.peers.length, 0);
});

test("a new session counts as a restart", async () => {
  process.env.FUNLINK_PORT = String(await freePort());
  const events: HubEvent[] = [];
  await using hub = await startHub({ name: "Hub", supports: ["tcode-ws"], onEvent: (e) => events.push(e) });
  assert.equal((await post(hub.port, "announce", record)).status, 200);
  await new Promise((resolve) => setTimeout(resolve, 250));
  const reply = await post(hub.port, "announce", { ...record, session: "zyxwvuts" });
  assert.equal(((await reply.json()) as { state: string }).state, "unsupported");
  assert.deepEqual(
    events.map((e) => e.type),
    ["found", "lost", "found"],
  );
});

test("the hub enforces the transport rules", async () => {
  process.env.FUNLINK_PORT = String(await freePort());
  await using hub = await startHub({ name: "Hub", supports: ["ofs-ws"], onEvent: () => {} });
  const bad = await post(hub.port, "announce", { ...record, services: [{ protocol: "ofs-ws", endpoint: "ws://10.0.0.1/" }] });
  assert.equal(bad.status, 400);
  assert.equal(((await bad.json()) as { code: string }).code, "invalid_announce");
  assert.equal((await post(hub.port, "announce", record, { Origin: "https://example.org" })).status, 403);
  assert.equal((await post(hub.port, "nope", record)).status, 404);
  assert.equal((await post(hub.port, "announce", { ...record, pad: "x".repeat(100_000) })).status, 413);
  assert.equal((await post(hub.port, "announce", record)).status, 200);
  assert.equal((await post(hub.port, "announce", record)).status, 429);
});

test("invalid announcements fail before anything is sent", () => {
  assert.throws(
    () => announce({ id: "bad id", name: "X", services: [{ protocol: "ofs-ws", endpoint: "ws://127.0.0.1/" }] }),
    FunlinkError,
  );
  assert.throws(
    () => announce({ id: "ok", name: "X", services: [{ protocol: "edi", endpoint: "ws://127.0.0.1/" }] }),
    /must use http/,
  );
});

test("custom protocols must be made explicitly", async () => {
  // @ts-expect-error A misspelled protocol does not compile.
  const typo: Protocol = "ofs-wss";
  // @ts-expect-error Custom protocols need customProtocol().
  const bare: Protocol = "x-funsync-sync";
  // At run time a well-formed x- name passes; only the type demands customProtocol().
  assert.equal(bare, "x-funsync-sync");
  const service = (protocol: Protocol) => ({ id: "ok", name: "X", services: [{ protocol, endpoint: "ws://127.0.0.1/" }] as const });
  assert.throws(() => announce(service(typo)), /not registered; name your own with customProtocol/);
  assert.throws(() => announce(service("future-thing" as Protocol)), /not registered/);
  assert.throws(() => customProtocol("Fun Sync", "sync"), FunlinkError);
  assert.throws(() => customProtocol("funsync", "-sync"), FunlinkError);

  process.env.FUNLINK_PORT = String(await freePort());
  const sync = customProtocol("funsync", "sync-ws");
  assert.equal(sync, "x-funsync-sync-ws");
  const events: HubEvent[] = [];
  await using hub = await startHub({ name: "Hub", supports: [sync], onEvent: (e) => events.push(e) });
  const peer = announce(service(sync));
  await waitFor(() => events.find((e) => e.peer.usable[0]?.protocol === sync));
  await peer.close();
  // Hubs still accept protocols they do not know, as the specification requires.
  const future = await post(hub.port, "announce", { ...record, services: [{ protocol: "future-thing", endpoint: "ws://127.0.0.1:1/" }] });
  assert.equal(((await future.json()) as { state: string }).state, "unsupported");
});
