// SPDX-License-Identifier: LGPL-3.0-or-later

//! Just enough of the DNS message format (RFC 1035) for DNS-SD over multicast DNS:
//! questions and A, PTR, SRV and TXT records, with name compression both ways.

use std::collections::HashMap;
use std::net::Ipv4Addr;

pub(crate) const A: u16 = 1;
pub(crate) const PTR: u16 = 12;
pub(crate) const TXT: u16 = 16;
pub(crate) const SRV: u16 = 33;
pub(crate) const ANY: u16 = 255;
pub(crate) const IN: u16 = 1;
/// The mDNS cache-flush bit of a record class, and the unicast-response bit of a question class.
pub(crate) const FLUSH: u16 = 0x8000;
/// Flags of an authoritative response.
pub(crate) const RESPONSE: u16 = 0x8400;
const QR: u16 = 0x8000;

/// A domain name as its labels, such as `["_funlink", "_udp", "local"]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Name(pub Vec<String>);

impl Name {
    pub(crate) fn new<S: Into<String>>(labels: impl IntoIterator<Item = S>) -> Self {
        Self(labels.into_iter().map(Into::into).collect())
    }

    /// Compares names as DNS does, ignoring ASCII case.
    pub(crate) fn same(&self, other: &Name) -> bool {
        self.0.len() == other.0.len()
            && self
                .0
                .iter()
                .zip(&other.0)
                .all(|(a, b)| a.eq_ignore_ascii_case(b))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Question {
    pub name: Name,
    pub kind: u16,
    pub class: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Data {
    A(Ipv4Addr),
    Ptr(Name),
    Txt(Vec<Vec<u8>>),
    Srv {
        priority: u16,
        weight: u16,
        port: u16,
        target: Name,
    },
    Other(u16, Vec<u8>),
}

impl Data {
    fn kind(&self) -> u16 {
        match self {
            Self::A(_) => A,
            Self::Ptr(_) => PTR,
            Self::Txt(_) => TXT,
            Self::Srv { .. } => SRV,
            Self::Other(kind, _) => *kind,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Record {
    pub name: Name,
    pub class: u16,
    pub ttl: u32,
    pub data: Data,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Message {
    pub id: u16,
    pub flags: u16,
    pub questions: Vec<Question>,
    pub answers: Vec<Record>,
    pub authorities: Vec<Record>,
    pub additionals: Vec<Record>,
}

impl Message {
    pub(crate) fn is_response(&self) -> bool {
        self.flags & QR != 0
    }

    /// Every record of the answer, authority and additional sections.
    pub(crate) fn records(&self) -> impl Iterator<Item = &Record> {
        self.answers
            .iter()
            .chain(&self.authorities)
            .chain(&self.additionals)
    }

    /// The wire form, with compressed names. `None` when a label, name or string is too long.
    pub(crate) fn encode(&self) -> Option<Vec<u8>> {
        let mut writer = Writer {
            out: Vec::with_capacity(512),
            names: HashMap::new(),
        };
        writer.u16(self.id);
        writer.u16(self.flags);
        for count in [
            self.questions.len(),
            self.answers.len(),
            self.authorities.len(),
            self.additionals.len(),
        ] {
            writer.u16(u16::try_from(count).ok()?);
        }
        for question in &self.questions {
            writer.name(&question.name)?;
            writer.u16(question.kind);
            writer.u16(question.class);
        }
        for record in self.records() {
            writer.record(record)?;
        }
        Some(writer.out)
    }

    /// Reads a message. `None` when it is malformed.
    pub(crate) fn decode(packet: &[u8]) -> Option<Message> {
        let mut reader = Reader { packet, pos: 0 };
        let id = reader.u16()?;
        let flags = reader.u16()?;
        let counts = [reader.u16()?, reader.u16()?, reader.u16()?, reader.u16()?];
        let mut message = Message {
            id,
            flags,
            ..Message::default()
        };
        for _ in 0..counts[0] {
            message.questions.push(Question {
                name: reader.name()?,
                kind: reader.u16()?,
                class: reader.u16()?,
            });
        }
        for (count, section) in counts[1..].iter().zip([
            &mut message.answers,
            &mut message.authorities,
            &mut message.additionals,
        ]) {
            for _ in 0..*count {
                section.push(reader.record()?);
            }
        }
        Some(message)
    }
}

struct Writer {
    out: Vec<u8>,
    /// Offsets of names written so far, by their lowercase labels.
    names: HashMap<Vec<String>, u16>,
}

impl Writer {
    fn u16(&mut self, value: u16) {
        self.out.extend_from_slice(&value.to_be_bytes());
    }

    fn name(&mut self, name: &Name) -> Option<()> {
        let total: usize = name.0.iter().map(|label| label.len() + 1).sum::<usize>() + 1;
        if total > 255 {
            return None;
        }
        for i in 0..name.0.len() {
            let suffix: Vec<String> = name.0[i..]
                .iter()
                .map(|label| label.to_ascii_lowercase())
                .collect();
            if let Some(&offset) = self.names.get(&suffix) {
                self.u16(0xC000 | offset);
                return Some(());
            }
            if let Ok(offset) = u16::try_from(self.out.len()) {
                if offset < 0x4000 {
                    self.names.insert(suffix, offset);
                }
            }
            let label = name.0[i].as_bytes();
            if label.is_empty() || label.len() > 63 {
                return None;
            }
            self.out.push(label.len() as u8);
            self.out.extend_from_slice(label);
        }
        self.out.push(0);
        Some(())
    }

    fn record(&mut self, record: &Record) -> Option<()> {
        self.name(&record.name)?;
        self.u16(record.data.kind());
        self.u16(record.class);
        self.out.extend_from_slice(&record.ttl.to_be_bytes());
        let length_at = self.out.len();
        self.u16(0);
        match &record.data {
            Data::A(ip) => self.out.extend_from_slice(&ip.octets()),
            Data::Ptr(name) => self.name(name)?,
            Data::Txt(strings) => {
                for string in strings {
                    self.out.push(u8::try_from(string.len()).ok()?);
                    self.out.extend_from_slice(string);
                }
                if strings.is_empty() {
                    self.out.push(0);
                }
            }
            Data::Srv {
                priority,
                weight,
                port,
                target,
            } => {
                self.u16(*priority);
                self.u16(*weight);
                self.u16(*port);
                self.name(target)?;
            }
            Data::Other(_, data) => self.out.extend_from_slice(data),
        }
        let length = u16::try_from(self.out.len() - length_at - 2).ok()?;
        self.out[length_at..length_at + 2].copy_from_slice(&length.to_be_bytes());
        Some(())
    }
}

struct Reader<'a> {
    packet: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let bytes = self.packet.get(self.pos..self.pos.checked_add(n)?)?;
        self.pos += n;
        Some(bytes)
    }

    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Reads a possibly compressed name. Pointers must point backwards, which rules out loops.
    fn name(&mut self) -> Option<Name> {
        let mut labels = Vec::new();
        let mut pos = self.pos;
        let mut end = None;
        let mut total = 1;
        loop {
            let length = usize::from(*self.packet.get(pos)?);
            match length & 0xC0 {
                0 if length == 0 => {
                    pos += 1;
                    break;
                }
                0 => {
                    let label = self.packet.get(pos + 1..pos + 1 + length)?;
                    total += length + 1;
                    if total > 255 {
                        return None;
                    }
                    labels.push(String::from_utf8_lossy(label).into_owned());
                    pos += 1 + length;
                }
                0xC0 => {
                    let target = ((length & 0x3F) << 8) | usize::from(*self.packet.get(pos + 1)?);
                    if target >= pos {
                        return None;
                    }
                    end.get_or_insert(pos + 2);
                    pos = target;
                }
                _ => return None,
            }
        }
        self.pos = end.unwrap_or(pos);
        Some(Name(labels))
    }

    fn record(&mut self) -> Option<Record> {
        let name = self.name()?;
        let kind = self.u16()?;
        let class = self.u16()?;
        let ttl = self.u32()?;
        let length = usize::from(self.u16()?);
        let packet = self.packet;
        let start = self.pos;
        let end = start.checked_add(length)?;
        let rdata = packet.get(start..end)?;
        let data = match kind {
            A if length == 4 => Data::A(Ipv4Addr::new(rdata[0], rdata[1], rdata[2], rdata[3])),
            PTR => Data::Ptr(self.name()?),
            SRV => Data::Srv {
                priority: self.u16()?,
                weight: self.u16()?,
                port: self.u16()?,
                target: self.name()?,
            },
            TXT => {
                let mut strings = Vec::new();
                let mut rest = rdata;
                while let Some((&n, tail)) = rest.split_first() {
                    let string = tail.get(..usize::from(n))?;
                    if !string.is_empty() {
                        strings.push(string.to_vec());
                    }
                    rest = &tail[usize::from(n)..];
                }
                Data::Txt(strings)
            }
            _ => Data::Other(kind, rdata.to_vec()),
        };
        if self.pos > end {
            return None;
        }
        self.pos = end;
        Some(Record {
            name,
            class,
            ttl,
            data,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service() -> Name {
        Name::new(["_funlink", "_udp", "local"])
    }

    #[test]
    fn messages_round_trip_with_compressed_names() {
        let instance = Name::new(["Stroker.v2 f3a91c0e", "_funlink", "_udp", "local"]);
        let host = Name::new(["funlink-f3a91c0e", "local"]);
        let message = Message {
            id: 0,
            flags: RESPONSE,
            questions: vec![Question {
                name: service(),
                kind: PTR,
                class: IN,
            }],
            answers: vec![Record {
                name: service(),
                class: IN,
                ttl: 15,
                data: Data::Ptr(instance.clone()),
            }],
            authorities: Vec::new(),
            additionals: vec![
                Record {
                    name: instance.clone(),
                    class: IN | FLUSH,
                    ttl: 15,
                    data: Data::Srv {
                        priority: 0,
                        weight: 0,
                        port: 8080,
                        target: host.clone(),
                    },
                },
                Record {
                    name: instance.clone(),
                    class: IN | FLUSH,
                    ttl: 15,
                    data: Data::Txt(vec![b"v=1".to_vec(), b"id=sr6".to_vec()]),
                },
                Record {
                    name: host,
                    class: IN | FLUSH,
                    ttl: 120,
                    data: Data::A(Ipv4Addr::new(10, 0, 0, 2)),
                },
                Record {
                    name: Name::new(["x", "local"]),
                    class: IN,
                    ttl: 1,
                    data: Data::Other(99, vec![1, 2, 3]),
                },
            ],
        };
        let packet = message.encode().unwrap();
        // "_funlink._udp.local" appears once in full; later uses are pointers.
        let full = b"\x08_funlink\x04_udp\x05local\x00";
        assert_eq!(packet.windows(full.len()).filter(|w| w == full).count(), 1);
        assert!(packet.windows(2).any(|w| w == [0xC0, 12]));
        let decoded = Message::decode(&packet).unwrap();
        assert_eq!(decoded, message);
        assert!(decoded.is_response());
        assert!(decoded.answers[0]
            .name
            .same(&Name::new(["_FUNLINK", "_udp", "LOCAL"])));
    }

    #[test]
    fn malformed_messages_are_refused() {
        // A pointer to itself.
        let mut looped = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        looped.extend_from_slice(&[0xC0, 12, 0, 12, 0, 1]);
        assert_eq!(Message::decode(&looped), None);
        // Truncated header and truncated record.
        assert_eq!(Message::decode(&[0; 5]), None);
        let mut packet = Message {
            answers: vec![Record {
                name: service(),
                class: IN,
                ttl: 1,
                data: Data::A(Ipv4Addr::LOCALHOST),
            }],
            ..Message::default()
        }
        .encode()
        .unwrap();
        packet.pop();
        assert_eq!(Message::decode(&packet), None);
        // Labels longer than 63 bytes cannot be encoded.
        let long = Message {
            questions: vec![Question {
                name: Name::new(["x".repeat(64)]),
                kind: PTR,
                class: IN,
            }],
            ..Message::default()
        };
        assert_eq!(long.encode(), None);
    }
}
