// SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception
// A TypeScript Funlink hub for interop tests: logs every event as one JSON line and marks
// each found peer as connected, so that the next status tells the C peer.
//   node test/interop/hub.mjs [lanPort] [mdnsPort] [seconds]
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";

const library = process.env.FUNLINK_TS ?? resolve(import.meta.dirname, "../../../typescript/dist/index.js");
const { startHub } = await import(pathToFileURL(library).href);
const [lanPort, mdnsPort, seconds = "20"] = process.argv.slice(2).map(Number);

const hub = await startHub({
  name: "TS Interop Hub",
  supports: ["tcode-udp"],
  lan: true,
  ...(lanPort ? { lanPort } : {}),
  ...(mdnsPort ? { mdnsPort } : {}),
  onEvent(event) {
    const { peer } = event;
    console.log(JSON.stringify({ event: event.type, reason: event.reason, id: peer.id, session: peer.session, name: peer.name,
      version: peer.version, address: peer.address, state: peer.state, services: peer.services, ext: peer.ext }));
    if (event.type === "found") setTimeout(() => hub.setState(peer, "connected"), 100);
  },
});
console.log(JSON.stringify({ event: "listening", lanPort: lanPort || 37420, mdnsPort: mdnsPort || 5353 }));
setTimeout(async () => {
  await hub.close();
  process.exit(0);
}, seconds * 1000);
