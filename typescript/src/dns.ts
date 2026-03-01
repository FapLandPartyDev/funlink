// SPDX-License-Identifier: LGPL-3.0-or-later

/**
 * Just enough DNS for DNS-SD over multicast DNS (RFC 1035, 6762 and 6763): messages with
 * questions and PTR, SRV, TXT and A records. Other record types pass through as raw data.
 */

/** A domain name as its labels, such as `["_funlink", "_udp", "local"]`. Labels may hold dots. */
export type DnsName = readonly string[];

export const TYPE_A = 1;
export const TYPE_PTR = 12;
export const TYPE_TXT = 16;
export const TYPE_SRV = 33;
export const TYPE_ANY = 255;
const CLASS_IN = 1;
const FLUSH = 0x8000;
const UNICAST = 0x8000;

export interface DnsQuestion {
  readonly name: DnsName;
  readonly type: number;
  /** The mDNS QU bit: the asker prefers a unicast answer. */
  readonly unicastResponse?: boolean;
}

interface RecordBase {
  readonly name: DnsName;
  readonly ttl: number;
  /** The mDNS cache-flush bit, set on records unique to one host. */
  readonly cacheFlush?: boolean;
}

export type DnsRecord =
  | (RecordBase & { readonly type: "PTR"; readonly target: DnsName })
  | (RecordBase & {
      readonly type: "SRV";
      readonly priority: number;
      readonly weight: number;
      readonly port: number;
      readonly target: DnsName;
    })
  | (RecordBase & { readonly type: "TXT"; readonly strings: readonly Uint8Array[] })
  | (RecordBase & { readonly type: "A"; readonly address: string })
  | (RecordBase & { readonly type: "OTHER"; readonly code: number; readonly data: Uint8Array });

export interface DnsMessage {
  readonly id?: number;
  /** QR, opcode, AA and the other header flags. A response sets 0x8400. */
  readonly flags: number;
  readonly questions?: readonly DnsQuestion[];
  readonly answers?: readonly DnsRecord[];
  readonly authorities?: readonly DnsRecord[];
  readonly additionals?: readonly DnsRecord[];
}

export const isResponse = (message: DnsMessage): boolean => (message.flags & 0x8000) !== 0;

/** Compares two names as DNS does: ASCII letters ignore case. */
export const sameName = (a: DnsName, b: DnsName): boolean =>
  a.length === b.length && a.every((label, i) => asciiLower(label) === asciiLower(b[i] ?? ""));

const asciiLower = (label: string): string => label.replace(/[A-Z]/g, (c) => c.toLowerCase());

const CODES = { PTR: TYPE_PTR, SRV: TYPE_SRV, TXT: TYPE_TXT, A: TYPE_A } as const;

/** Encodes a message, compressing repeated name suffixes. */
export function encodeMessage(message: DnsMessage): Buffer {
  const out = new Writer();
  const sections = [message.answers ?? [], message.authorities ?? [], message.additionals ?? []];
  out.u16(message.id ?? 0);
  out.u16(message.flags);
  out.u16(message.questions?.length ?? 0);
  for (const section of sections) out.u16(section.length);
  for (const question of message.questions ?? []) {
    out.name(question.name);
    out.u16(question.type);
    out.u16(CLASS_IN | (question.unicastResponse ? UNICAST : 0));
  }
  for (const section of sections) for (const record of section) writeRecord(out, record);
  return out.done();
}

function writeRecord(out: Writer, record: DnsRecord): void {
  out.name(record.name);
  out.u16(record.type === "OTHER" ? record.code : CODES[record.type]);
  out.u16(CLASS_IN | (record.cacheFlush ? FLUSH : 0));
  out.u32(record.ttl);
  const lengthAt = out.reserve(2);
  const start = out.length;
  switch (record.type) {
    case "PTR":
      out.name(record.target);
      break;
    case "SRV":
      out.u16(record.priority);
      out.u16(record.weight);
      out.u16(record.port);
      // RFC 2782 forbids compressing the target in unicast DNS; mDNS readers accept both.
      out.name(record.target, false);
      break;
    case "TXT":
      if (record.strings.length === 0) out.bytes(Uint8Array.of(0));
      for (const string of record.strings) {
        if (string.length > 255) throw new RangeError("a TXT string has at most 255 bytes");
        out.bytes(Uint8Array.of(string.length));
        out.bytes(string);
      }
      break;
    case "A":
      out.bytes(Uint8Array.from(record.address.split(".").map(Number)));
      break;
    case "OTHER":
      out.bytes(record.data);
      break;
  }
  out.patch16(lengthAt, out.length - start);
}

class Writer {
  private chunks: Buffer[] = [];
  length = 0;
  private readonly offsets = new Map<string, number>();

  bytes(data: Uint8Array): void {
    this.chunks.push(Buffer.from(data));
    this.length += data.length;
  }
  u16(value: number): void {
    const buffer = Buffer.alloc(2);
    buffer.writeUInt16BE(value);
    this.bytes(buffer);
  }
  u32(value: number): void {
    const buffer = Buffer.alloc(4);
    buffer.writeUInt32BE(value);
    this.bytes(buffer);
  }
  reserve(size: number): number {
    const at = this.length;
    this.bytes(Buffer.alloc(size));
    return at;
  }
  patch16(at: number, value: number): void {
    this.chunks = [this.done()];
    this.chunks[0]!.writeUInt16BE(value, at);
  }
  name(name: DnsName, compress = true): void {
    for (let i = 0; i < name.length; i++) {
      const suffix = name.slice(i).map(asciiLower).join("\u0000");
      const known = this.offsets.get(suffix);
      if (compress && known !== undefined) {
        this.u16(0xc000 | known);
        return;
      }
      const label = Buffer.from(name[i]!, "utf8");
      if (label.length === 0 || label.length > 63) throw new RangeError("a DNS label has 1 to 63 bytes");
      if (this.length < 0x4000) this.offsets.set(suffix, this.length);
      this.bytes(Uint8Array.of(label.length));
      this.bytes(label);
    }
    this.bytes(Uint8Array.of(0));
  }
  done(): Buffer {
    return Buffer.concat(this.chunks);
  }
}

/** Decodes a message. Throws a `RangeError` when it is malformed. */
export function decodeMessage(data: Uint8Array): DnsMessage {
  const buffer = Buffer.from(data.buffer, data.byteOffset, data.byteLength);
  let at = 0;
  const need = (size: number): void => {
    if (at + size > buffer.length) throw new RangeError("truncated DNS message");
  };
  const u16 = (): number => {
    need(2);
    at += 2;
    return buffer.readUInt16BE(at - 2);
  };
  const u32 = (): number => {
    need(4);
    at += 4;
    return buffer.readUInt32BE(at - 4);
  };
  const name = (): DnsName => {
    const labels: string[] = [];
    let pos = at;
    let jumped = false;
    for (let jumps = 0; ; ) {
      if (pos >= buffer.length) throw new RangeError("truncated DNS name");
      const length = buffer[pos]!;
      if ((length & 0xc0) === 0xc0) {
        if (pos + 1 >= buffer.length) throw new RangeError("truncated DNS name");
        if (++jumps > 32) throw new RangeError("DNS name pointers loop");
        if (!jumped) at = pos + 2;
        jumped = true;
        pos = ((length & 0x3f) << 8) | buffer[pos + 1]!;
        continue;
      }
      if (length & 0xc0) throw new RangeError("unknown DNS label type");
      if (length === 0) {
        if (!jumped) at = pos + 1;
        return labels;
      }
      if (pos + 1 + length > buffer.length) throw new RangeError("truncated DNS label");
      labels.push(buffer.toString("utf8", pos + 1, pos + 1 + length));
      if (labels.length > 128) throw new RangeError("DNS name too long");
      pos += 1 + length;
    }
  };
  const record = (): DnsRecord => {
    const owner = name();
    const code = u16();
    const klass = u16();
    const ttl = u32();
    const length = u16();
    need(length);
    const end = at + length;
    const base = { name: owner, ttl, ...((klass & FLUSH) !== 0 ? { cacheFlush: true } : {}) };
    let result: DnsRecord;
    switch (code) {
      case TYPE_PTR:
        result = { ...base, type: "PTR", target: name() };
        break;
      case TYPE_SRV:
        result = { ...base, type: "SRV", priority: u16(), weight: u16(), port: u16(), target: name() };
        break;
      case TYPE_TXT: {
        const strings: Uint8Array[] = [];
        while (at < end) {
          const size = buffer[at]!;
          if (at + 1 + size > end) throw new RangeError("truncated TXT string");
          strings.push(new Uint8Array(buffer.subarray(at + 1, at + 1 + size)));
          at += 1 + size;
        }
        result = { ...base, type: "TXT", strings };
        break;
      }
      case TYPE_A:
        if (length !== 4) throw new RangeError("an A record has 4 bytes");
        result = { ...base, type: "A", address: [...buffer.subarray(at, at + 4)].join(".") };
        break;
      default:
        result = { ...base, type: "OTHER", code, data: new Uint8Array(buffer.subarray(at, end)) };
    }
    if (at > end) throw new RangeError("DNS record overruns its data");
    at = end;
    return result;
  };

  const id = u16();
  const flags = u16();
  const counts = [u16(), u16(), u16(), u16()] as const;
  const questions: DnsQuestion[] = [];
  for (let i = 0; i < counts[0]; i++) {
    const qname = name();
    const type = u16();
    const klass = u16();
    questions.push({ name: qname, type, ...((klass & UNICAST) !== 0 ? { unicastResponse: true } : {}) });
  }
  const section = (count: number): DnsRecord[] => Array.from({ length: count }, record);
  return { id, flags, questions, answers: section(counts[1]), authorities: section(counts[2]), additionals: section(counts[3]) };
}
