// SPDX-License-Identifier: LGPL-3.0-or-later WITH LGPL-3.0-linking-exception
// Writes the seed corpora of the libFuzzer harnesses: node test/corpus/make-seeds.mjs
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const write = (fuzzer, name, data) => {
  mkdirSync(join(here, fuzzer), { recursive: true });
  writeFileSync(join(here, fuzzer, name), data);
};

const status = (extra = {}) =>
  JSON.stringify({ funlink: 1, type: "status", id: "sr6-a41c", session: "1234abcd1234abcd",
    hub: { id: "4b1e", name: "RustyFunPlayer", version: "0.1.0" }, supported: ["tcode-udp"], state: "connected", ...extra });
const beacon = {
  query: '{"funlink":1,"type":"query"}',
  "query-escaped": '{"funlink":1.0,"type":"\\u0071uery","x":[1,{"y":null}]}',
  status: status(),
  "status-unicode": status({ hub: { id: "hä", name: "Hub 😀 \"q\"" }, state: "dismissed" }),
  announce: '{"funlink":1,"type":"announce","id":"sr6-a41c","session":"f3a91c0e5b7d","name":"SR6","services":[{"protocol":"tcode-udp","endpoint":"udp://0.0.0.0:8000"}]}',
  bye: '{"funlink":1,"type":"bye","id":"sr6-a41c","session":"1234abcd1234abcd"}',
  deep: '{"a":' + "[".repeat(14) + "]".repeat(14) + "}",
};
for (const [name, text] of Object.entries(beacon)) {
  write("fuzz_beacon", name, text);
  write("fuzz_json", name, text);
}
write("fuzz_json", "ext", '{"org.example":{"a":[1,-2.5e3,true,false,null,"\\n"]}}');

const label = (text) => { const b = Buffer.from(text); return Buffer.concat([Buffer.of(b.length), b]); };
const name = (...labels) => Buffer.concat([...labels.map(label), Buffer.of(0)]);
const u16 = (v) => Buffer.of(v >> 8, v & 0xff);
const service = name("_funlink", "_udp", "local");
const header = (flags, qd, an = 0, ns = 0, ar = 0) => Buffer.concat([u16(0), u16(flags), u16(qd), u16(an), u16(ns), u16(ar)]);
const question = (n, type, klass = 1) => Buffer.concat([n, u16(type), u16(klass)]);
write("fuzz_mdns", "ptr", Buffer.concat([header(0, 1), question(service, 12)]));
write("fuzz_mdns", "txt-instance", Buffer.concat([header(0, 1), question(name("SR6 1234abcd", "_funlink", "_udp", "local"), 16, 0x8001)]));
write("fuzz_mdns", "a-host", Buffer.concat([header(0, 1), question(name("funlink-1234abcd1234abcd", "local"), 1)]));
// two questions, the second compressed onto the first
write("fuzz_mdns", "compressed", Buffer.concat([header(0, 2), question(name("other", "local"), 12), Buffer.concat([label("SR6 1234abcd"), Buffer.of(0xc0, 12 + 7 + 0), u16(255), u16(1)])]));
write("fuzz_mdns", "two", Buffer.concat([header(0, 2), question(name("a", "local"), 1), Buffer.of(0xc0, 12), u16(12), u16(1)]));
// a response with records, which the peer ignores
const ptr = Buffer.concat([service, u16(12), u16(1), Buffer.of(0, 0, 0, 15), u16(5), label("abc"), Buffer.of(0xc0, 12)]);
write("fuzz_mdns", "response", Buffer.concat([header(0x8400, 0, 1), ptr]));
write("fuzz_mdns", "known-answer", Buffer.concat([header(0, 1, 1), question(service, 12), Buffer.concat([Buffer.of(0xc0, 12), u16(12), u16(1), Buffer.of(0, 0, 0, 15), u16(2), Buffer.of(0xc0, 12)])]));

// name reader: first byte is the offset
const packet = Buffer.concat([Buffer.alloc(12), service, label("x"), Buffer.of(0xc0, 12)]);
write("fuzz_dns_name", "plain", Buffer.concat([Buffer.of(12), packet]));
write("fuzz_dns_name", "pointer", Buffer.concat([Buffer.of(33), packet]));
write("fuzz_dns_name", "chain", Buffer.concat([Buffer.of(16), Buffer.alloc(12), Buffer.of(0, 0, 0xc0, 12, 0xc0, 14)]));
