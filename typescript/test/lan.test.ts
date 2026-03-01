// SPDX-License-Identifier: LGPL-3.0-or-later

import assert from "node:assert/strict";
import { createSocket, type RemoteInfo, type Socket } from "node:dgram";
import { createServer } from "node:net";
import { test } from "node:test";
import { decodeMessage, encodeMessage, TYPE_PTR, type DnsMessage } from "../src/dns.js";
import { announce, FunlinkError, isLanAddress, startHub, type HubEvent, type HubOptions } from "../src/index.js";
import { lanPayload, MDNS_GROUP, parseBeacon, SERVICE_TYPE, txtToRecord } from "../src/lan.js";

async function freeTcpPort(): Promise<number> {
  const server = createServer();
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address() as { port: number };
  await new Promise<void>((resolve) => server.close(() => resolve()));
  return port;
}

/** A socket on a random port that records what it receives. */
async function probe(port = 0, group?: string): Promise<{ socket: Socket; port: number; got: { data: Buffer; from: RemoteInfo }[]; close(): Promise<void> }> {
  const socket = createSocket({ type: "udp4", reuseAddr: true });
  const got: { data: Buffer; from: RemoteInfo }[] = [];
  socket.on("message", (data, from) => got.push({ data, from }));
  await new Promise<void>((resolve) => socket.bind(port, resolve));
  if (group) socket.addMembership(group, "127.0.0.1");
  socket.setMulticastInterface("127.0.0.1");
  return {
    socket,
    port: socket.address().port,
    got,
    close: () => new Promise<void>((resolve) => socket.close(() => resolve())),
  };
}

async function freeUdpPort(): Promise<number> {
  const p = await probe();
  await p.close();
  return p.port;
}

const send = (socket: Socket, data: string | Uint8Array, port: number, host = "127.0.0.1"): Promise<void> =>
  new Promise((resolve, reject) => socket.send(data, port, host, (error) => (error ? reject(error) : resolve())));

const beacon = (body: Record<string, unknown>): string => JSON.stringify({ funlink: 1, ...body });

const sleep = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms));

function waitFor<T>(check: () => T | undefined, ms = 4000): Promise<T> {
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

/** A LAN hub on test ports. Only events for ids starting with `t-` count, so real peers do not interfere. */
async function lanHub(extra: Partial<HubOptions> = {}) {
  process.env.FUNLINK_PORT = String(await freeTcpPort());
  const lanPort = await freeUdpPort();
  const mdnsPort = await freeUdpPort();
  const events: HubEvent[] = [];
  const hub = await startHub({
    name: "Hub",
    supports: ["ofs-ws"],
    onEvent: (event) => event.peer.id.startsWith("t-") && events.push(event),
    lan: true,
    lanPort,
    mdnsPort,
    ...extra,
  });
  return { hub, events, lanPort, mdnsPort };
}

const services = [
  { protocol: "ofs-ws", endpoint: "ws://0.0.0.0:8080/ofs", features: ["a", "b"] },
  { protocol: "mpv-ipc", endpoint: "unix://127.0.0.1/run/mpv.sock" },
  { protocol: "tcode-serial", endpoint: "serial://127.0.0.1/dev/ttyUSB0" },
];

test("DNS messages survive a round trip, with compression pointers", () => {
  const instance = ["Stroker. One f3a91c0e", ...SERVICE_TYPE];
  const host = ["funlink-f3a91c0e5b7d", "local"];
  const message: DnsMessage = {
    id: 0,
    flags: 0x8400,
    questions: [{ name: SERVICE_TYPE, type: TYPE_PTR, unicastResponse: true }],
    answers: [{ type: "PTR", name: SERVICE_TYPE, ttl: 15, target: instance }],
    authorities: [],
    additionals: [
      { type: "SRV", name: instance, ttl: 15, cacheFlush: true, priority: 0, weight: 0, port: 8080, target: host },
      { type: "TXT", name: instance, ttl: 15, cacheFlush: true, strings: [new TextEncoder().encode("v=1"), new TextEncoder().encode("n=Stroker")] },
      { type: "A", name: host, ttl: 120, cacheFlush: true, address: "192.168.1.20" },
      { type: "OTHER", code: 28, name: host, ttl: 120, data: new Uint8Array(16) },
    ],
  };
  const encoded = encodeMessage(message);
  const decoded = decodeMessage(encoded);
  const plain = (value: unknown): unknown =>
    JSON.parse(JSON.stringify(value, (_key, v: unknown) => (v instanceof Uint8Array ? [...v] : v)));
  assert.deepEqual(plain(decoded), plain(message));
  // The repeated `_funlink._udp.local` is written once and then pointed to.
  assert.equal(encoded.toString("latin1").split("_funlink").length - 1, 1);
  assert.ok(encoded.includes(0xc0));

  // A name that is only a pointer, as other responders write it.
  // An answer whose owner points into the question.
  const owner = Buffer.concat([
    Buffer.from([0, 0, 0x84, 0, 0, 1, 0, 1, 0, 0, 0, 0]),
    Buffer.from([4, ...Buffer.from("host"), 5, ...Buffer.from("local"), 0, 0, 1, 0, 1]), // question at 12
    Buffer.from([0xc0, 12, 0, 1, 0x80, 1, 0, 0, 0, 120, 0, 4, 10, 0, 0, 1]),
  ]);
  const read = decodeMessage(owner);
  assert.deepEqual(read.answers?.[0], { type: "A", name: ["host", "local"], ttl: 120, cacheFlush: true, address: "10.0.0.1" });
  // A pointer to itself must not hang.
  const loop = Buffer.from([0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0xc0, 12, 0, 12, 0, 1]);
  assert.throws(() => decodeMessage(loop), RangeError);
  assert.throws(() => decodeMessage(owner.subarray(0, 20)), RangeError);
});

test("the address filter accepts only local network sources", () => {
  for (const ok of ["127.0.0.1", "10.1.2.3", "172.16.0.1", "172.31.255.255", "192.168.1.5", "169.254.3.4", "::1", "fe80::1%eth0", "fd12::1", "fc00::5", "::ffff:192.168.0.1"]) {
    assert.ok(isLanAddress(ok), ok);
  }
  for (const bad of ["8.8.8.8", "172.32.0.1", "172.15.0.1", "192.169.0.1", "100.64.0.1", "2001:db8::1", "fec0::1", "::ffff:8.8.8.8", "", "nope"]) {
    assert.ok(!isLanAddress(bad), bad);
  }
});

test("local network records drop unix and serial, the icon, and must fit 1200 bytes", () => {
  const record = { id: "t-x", session: "abcdefgh", name: "X", icon: "data:image/png;base64,AA", services: [{ protocol: "ofs-ws", endpoint: "ws://127.0.0.1:8080/ofs" }, ...services.slice(1)] } as const;
  const payload = lanPayload(record);
  const sent = parseBeacon(payload.beacon);
  assert.equal(sent?.type, "announce");
  assert.deepEqual(sent?.type === "announce" && sent.body.services, [{ protocol: "ofs-ws", endpoint: "ws://0.0.0.0:8080/ofs" }]);
  assert.equal(sent?.type === "announce" && sent.body.icon, undefined);
  assert.equal(payload.instance, "X abcdefgh");
  assert.equal(payload.port, 8080);
  assert.deepEqual(txtToRecord(payload.txt), { id: "t-x", session: "abcdefgh", name: "X", services: [{ protocol: "ofs-ws", endpoint: "ws://0.0.0.0:8080/ofs" }] });
  assert.equal(lanPayload({ ...record, name: "ä".repeat(40) }).instance, `${"ä".repeat(27)} abcdefgh`);

  const big = { id: "t-big", name: "Big", services: [{ protocol: "ofs-ws", endpoint: "ws://127.0.0.1:8080/ofs" }], ext: { "org.example": "x".repeat(1200) } } as const;
  assert.throws(() => announce(big, { lan: true }), (error: unknown) => error instanceof FunlinkError && error.code === "invalid_announce");
  assert.throws(
    () => announce({ id: "t-unix", name: "U", services: [{ protocol: "mpv-ipc", endpoint: "unix://127.0.0.1/run/mpv.sock" }] }, { lan: true }),
    FunlinkError,
  );
});

test("a hub finds a beacon peer, answers with status and forgets it on bye", async () => {
  const { hub, events, lanPort } = await lanHub();
  await using _hub = hub;
  const peer = await probe();
  try {
    // Ignored without an answer: oversized, not JSON, not an object, another version, unknown type.
    const valid = { type: "announce", id: "t-beacon", session: "abcdefgh", name: "Beacon", services };
    await send(peer.socket, beacon({ ...valid, pad: "x".repeat(1200) }), lanPort);
    await send(peer.socket, "{nope", lanPort);
    await send(peer.socket, "[1]", lanPort);
    await send(peer.socket, JSON.stringify({ ...valid, funlink: 2 }), lanPort);
    await send(peer.socket, beacon({ ...valid, type: "shout" }), lanPort);
    await send(peer.socket, Buffer.from([0xff, 0xfe, 0x7b, 0x7d]), lanPort);
    await send(peer.socket, beacon({ ...valid, services: services.slice(1) }), lanPort);
    await sleep(300);
    assert.equal(events.length, 0);
    assert.equal(peer.got.filter(({ data }) => parseBeacon(data)?.type === "status").length, 0);

    await send(peer.socket, beacon(valid), lanPort);
    const found = await waitFor(() => events.find((e) => e.type === "found"));
    assert.equal(found.peer.address, "127.0.0.1");
    assert.deepEqual(found.peer.services, [{ protocol: "ofs-ws", endpoint: "ws://127.0.0.1:8080/ofs", features: ["a", "b"] }]);
    assert.equal(found.peer.usable.length, 1);
    const status = await waitFor(() => peer.got.map(({ data }) => parseBeacon(data)).find((m) => m?.type === "status"));
    assert.ok(status.type === "status");
    assert.deepEqual(
      { id: status.body.id, session: status.body.session, state: status.body.state, hub: (status.body.hub as { name: string }).name },
      { id: "t-beacon", session: "abcdefgh", state: "available", hub: "Hub" },
    );

    // setState works for local network peers, and the next status says so.
    assert.equal(hub.setState(found.peer, "connected")?.state, "connected");
    await sleep(1000);
    peer.got.length = 0;
    await send(peer.socket, beacon(valid), lanPort);
    const next = await waitFor(() => peer.got.map(({ data }) => parseBeacon(data)).find((m) => m?.type === "status"));
    assert.equal(next.type === "status" && next.body.state, "connected");
    assert.equal(events.filter((e) => e.type === "found").length, 1);

    await send(peer.socket, beacon({ type: "bye", id: "t-beacon", session: "abcdefgh" }), lanPort);
    const lost = await waitFor(() => events.find((e) => e.type === "lost"));
    assert.equal(lost.type === "lost" && lost.reason, "bye");
    assert.equal(hub.peers.filter((p) => p.id.startsWith("t-")).length, 0);
  } finally {
    await peer.close();
  }
});

test("a hub limits local network entries to 8 per address", async () => {
  const { hub, events, lanPort } = await lanHub();
  await using _hub = hub;
  const peer = await probe();
  try {
    for (let i = 0; i < 10; i++) {
      await send(peer.socket, beacon({ type: "announce", id: `t-many-${i}`, session: "abcdefgh", name: "Many", services }), lanPort);
    }
    await waitFor(() => (events.length >= 8 ? true : undefined));
    await sleep(200);
    assert.equal(events.length, 8);
  } finally {
    await peer.close();
  }
});

test("a hub queries DNS-SD, finds an mDNS-only peer and forgets it on goodbye", async () => {
  const mdnsPort = await freeUdpPort();
  // Joined before the hub starts, to see its first query.
  const listener = await probe(mdnsPort, MDNS_GROUP);
  const { hub, events } = await lanHub({ mdnsPort });
  await using _hub = hub;
  try {
    const query = await waitFor(() =>
      listener.got.map(({ data }) => decodeMessage(data)).find((m) => (m.flags & 0x8000) === 0 && m.questions?.length),
    );
    assert.equal(query.questions?.[0]?.type, TYPE_PTR);
    assert.deepEqual(query.questions?.[0]?.name, SERVICE_TYPE);
    assert.equal(query.answers?.length, 0);

    const payload = lanPayload({ id: "t-mdns", session: "mdnssession1", name: "Mdns Peer", services: [{ protocol: "ofs-ws", endpoint: "ws://127.0.0.1:9000/ofs" }] });
    const instance = [payload.instance, ...SERVICE_TYPE];
    const response = (ttl: number): Buffer =>
      encodeMessage({
        flags: 0x8400,
        answers: [{ type: "PTR", name: SERVICE_TYPE, ttl, target: instance }],
        additionals: [{ type: "TXT", name: instance, ttl, cacheFlush: true, strings: payload.txt }],
      });
    await send(listener.socket, response(15), mdnsPort, MDNS_GROUP);
    const found = await waitFor(() => events.find((e) => e.type === "found"));
    assert.equal(found.peer.address, "127.0.0.1");
    assert.equal(found.peer.services[0]?.endpoint, "ws://127.0.0.1:9000/ofs");

    await send(listener.socket, response(0), mdnsPort, MDNS_GROUP);
    const lost = await waitFor(() => events.find((e) => e.type === "lost"));
    assert.equal(lost.type === "lost" && lost.reason, "bye");
  } finally {
    await listener.close();
  }
});

test("an announcer reaches a local network hub over both transports as one entry", async () => {
  const { hub, events, lanPort, mdnsPort } = await lanHub();
  await using _hub = hub;
  // Keep the loopback HTTP announce from reaching the hub, which would hide the LAN entry.
  process.env.FUNLINK_PORT = String(await freeTcpPort());
  const local = (): typeof hub.peers => hub.peers.filter((p) => p.id === "t-both" && p.address === "127.0.0.1");
  const mdns = await probe(mdnsPort, MDNS_GROUP);
  const peer = announce(
    { id: "t-both", name: "Both", services: [{ protocol: "ofs-ws", endpoint: "ws://127.0.0.1:8080/ofs" }], ext: { "org.example": { a: 1 } } },
    { lan: true, lanPort, mdnsPort },
  );
  try {
    await waitFor(() => local()[0]);
    // The second mDNS announcement and the answer to the hub's query arrive after 1 second.
    await sleep(1500);
    assert.equal(local().length, 1);
    const [entry] = local();
    assert.equal(entry?.services[0]?.endpoint, "ws://127.0.0.1:8080/ofs");
    // The beacon's ext stays although DNS-SD records lack it.
    assert.deepEqual(entry?.ext, { "org.example": { a: 1 } });
    assert.equal(events.filter((e) => e.type === "found" && e.peer.address === "127.0.0.1").length, 1);
    // DNS-SD did reach the hub's group, twice, without a second entry or a lost ext.
    const responses = mdns.got.map(({ data }) => decodeMessage(data)).filter((m) => (m.flags & 0x8000) !== 0);
    assert.ok(responses.length >= 2);
    assert.equal(events.filter((e) => e.type === "updated").length, 0);

    const status = await waitFor(() => peer.hubs.find((h) => h.hub.id === hub.info.id));
    assert.equal(status.state, "available");
  } finally {
    await peer.close();
    await mdns.close();
  }
  await waitFor(() => (local().length === 0 ? true : undefined));
  assert.ok(events.some((e) => e.type === "lost" && e.reason === "bye" && e.peer.address === "127.0.0.1"));
});

test("an announcer answers DNS-SD queries", async () => {
  const lanPort = await freeUdpPort();
  const mdnsPort = await freeUdpPort();
  process.env.FUNLINK_PORT = String(await freeTcpPort());
  const listener = await probe(mdnsPort, MDNS_GROUP);
  const peer = announce({ id: "t-answer", name: "Answer", services: [{ protocol: "ofs-ws", endpoint: "ws://127.0.0.1:8080/ofs" }] }, { lan: true, lanPort, mdnsPort });
  try {
    await sleep(1300);
    listener.got.length = 0;
    await send(listener.socket, encodeMessage({ flags: 0, questions: [{ name: SERVICE_TYPE, type: TYPE_PTR }] }), mdnsPort, MDNS_GROUP);
    const answer = await waitFor(() =>
      listener.got.map(({ data }) => decodeMessage(data)).find((m) => (m.flags & 0x8000) !== 0),
    );
    assert.equal(answer.answers?.[0]?.type, "PTR");
    const txt = answer.additionals?.find((r) => r.type === "TXT");
    assert.ok(txt?.type === "TXT");
    assert.equal(txtToRecord(txt.strings)?.session, peer.session);
    assert.ok(answer.additionals?.some((r) => r.type === "SRV" && r.port === 8080));
    assert.ok(answer.additionals?.some((r) => r.type === "A"));
  } finally {
    await peer.close();
    await listener.close();
  }
});

test("a hub ignores a local network record of a peer that announces over loopback HTTP", async () => {
  const { hub, events, lanPort } = await lanHub();
  await using _hub = hub;
  const record = { id: "t-dup", session: "abcdefgh", name: "Dup", services: [{ protocol: "ofs-ws", endpoint: "ws://127.0.0.1:8080/ofs" }] };
  const reply = await fetch(`http://127.0.0.1:${hub.port}/funlink/v1/announce`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(record),
  });
  assert.equal(reply.status, 200);
  const peer = await probe();
  try {
    await send(peer.socket, beacon({ type: "announce", ...record }), lanPort);
    await sleep(300);
    assert.deepEqual(hub.peers.filter((p) => p.id === "t-dup").map((p) => p.address), [undefined]);
    assert.equal(peer.got.length, 0);
    // Another session of the same id is another launch.
    await send(peer.socket, beacon({ type: "announce", ...record, session: "zyxwvuts" }), lanPort);
    await waitFor(() => hub.peers.find((p) => p.id === "t-dup" && p.address === "127.0.0.1"));
    assert.equal(events.filter((e) => e.type === "found").length, 2);
  } finally {
    await peer.close();
  }
});

/** A socket on 127.0.0.2, which Linux routes to loopback like 127.0.0.1: a second interface of a peer. */
async function secondAddress(): Promise<{ socket: Socket; got: { data: Buffer; from: RemoteInfo }[]; close(): Promise<void> }> {
  const socket = createSocket({ type: "udp4" });
  const got: { data: Buffer; from: RemoteInfo }[] = [];
  socket.on("message", (data, from) => got.push({ data, from }));
  await new Promise<void>((resolve) => socket.bind(0, "127.0.0.2", resolve));
  return { socket, got, close: () => new Promise<void>((resolve) => socket.close(() => resolve())) };
}

test("a hub keeps the same launch from another address as one entry", { skip: process.platform !== "linux" }, async () => {
  const { hub, events, lanPort } = await lanHub();
  await using _hub = hub;
  const first = await probe();
  const second = await secondAddress();
  const record = { type: "announce", id: "t-alias", session: "abcdefgh", name: "Alias", services };
  try {
    await send(first.socket, beacon(record), lanPort);
    await waitFor(() => events.find((e) => e.type === "found"));
    await send(second.socket, beacon({ ...record, name: "Changed" }), lanPort);
    await sleep(300);
    assert.deepEqual(events.map((e) => e.type), ["found"]);
    const entries = hub.peers.filter((p) => p.id === "t-alias");
    assert.deepEqual(entries.map((p) => [p.address, p.name]), [["127.0.0.1", "Alias"]]);
    // A beacon from the second address still gets a status, at most once a second per entry.
    await sleep(1000);
    await send(second.socket, beacon(record), lanPort);
    const status = await waitFor(() => second.got.map(({ data }) => parseBeacon(data)).find((m) => m?.type === "status"));
    assert.equal(status.type === "status" && status.body.session, "abcdefgh");
    assert.deepEqual(events.map((e) => e.type), ["found"]);

    // Another launch with the same id from the second address is a separate entry.
    await send(second.socket, beacon({ ...record, session: "zyxwvuts" }), lanPort);
    await waitFor(() => (events.length === 2 ? true : undefined));
    assert.equal(hub.peers.filter((p) => p.id === "t-alias").length, 2);

    // A bye from the second address removes the first entry.
    await send(second.socket, beacon({ type: "bye", id: "t-alias", session: "abcdefgh" }), lanPort);
    const lost = await waitFor(() => events.find((e) => e.type === "lost"));
    assert.equal(lost.peer.session, "abcdefgh");
    assert.deepEqual(hub.peers.filter((p) => p.id === "t-alias").map((p) => p.session), ["zyxwvuts"]);
  } finally {
    await first.close();
    await second.close();
  }
});

test("an announcer says bye to each hub it answered directly", { skip: process.platform !== "linux" }, async () => {
  const lanPort = await freeUdpPort();
  const mdnsPort = await freeUdpPort();
  process.env.FUNLINK_PORT = String(await freeTcpPort());
  // A hub socket in no multicast group hears only what is sent to it directly.
  const asker = await secondAddress();
  const peer = announce({ id: "t-direct", name: "Direct", services: [{ protocol: "ofs-ws", endpoint: "ws://127.0.0.1:8080/ofs" }] }, { lan: true, lanPort, mdnsPort });
  try {
    await sleep(300);
    await send(asker.socket, beacon({ type: "query" }), lanPort);
    await waitFor(() => asker.got.find(({ data }) => parseBeacon(data)?.type === "announce"));
    await peer.close();
    const bye = await waitFor(() => asker.got.map(({ data }) => parseBeacon(data)).find((m) => m?.type === "bye"));
    assert.ok(bye.type === "bye");
    assert.deepEqual([bye.id, bye.session], ["t-direct", peer.session]);
  } finally {
    await peer.close();
    await asker.close();
  }
});
