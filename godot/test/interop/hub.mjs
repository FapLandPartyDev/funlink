// SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception
// A TypeScript Funlink hub for interop tests: logs every event as one JSON line and marks
// each found peer as connected, so that the next answer tells the Godot peer.
//   FUNLINK_PORT=<port> node test/interop/hub.mjs [lanPort] [seconds]
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";

const library = process.env.FUNLINK_TS ?? resolve(import.meta.dirname, "../../../typescript/dist/index.js");
const { startHub } = await import(pathToFileURL(library).href);
const [lanPort, seconds = 20] = process.argv.slice(2).map(Number);

const hub = await startHub({
  name: "TS Interop Hub",
  supports: ["ofs-ws"],
  lan: lanPort > 0,
  ...(lanPort > 0 ? { lanPort, mdnsPort: lanPort + 1 } : {}),
  onEvent(event) {
    const { peer } = event;
    console.log(JSON.stringify({ event: event.type, reason: event.reason, id: peer.id, session: peer.session,
      name: peer.name, version: peer.version, address: peer.address, services: peer.services, ext: peer.ext }));
    if (event.type === "found") setTimeout(() => hub.setState(peer, "connected"), 100);
  },
});
console.log(JSON.stringify({ event: "listening", port: hub.port, lanPort }));
setTimeout(async () => {
  await hub.close();
  process.exit(0);
}, seconds * 1000);
