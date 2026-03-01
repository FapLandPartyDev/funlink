// SPDX-License-Identifier: LGPL-3.0-or-later

//! Just enough RFC 6455 for an OFS server: the handshake hash, and masked client frames in,
//! unmasked server frames out. No extensions.

use std::io::{self, Read};

const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

pub(crate) const TEXT: u8 = 0x1;
pub(crate) const BINARY: u8 = 0x2;
pub(crate) const CONTINUATION: u8 = 0x0;
pub(crate) const CLOSE: u8 = 0x8;
pub(crate) const PING: u8 = 0x9;
pub(crate) const PONG: u8 = 0xA;

/// The `Sec-WebSocket-Accept` value for a client's `Sec-WebSocket-Key`.
pub(crate) fn accept_key(key: &str) -> String {
    base64(&sha1(format!("{}{GUID}", key.trim()).as_bytes()))
}

/// SHA-1 as in FIPS 180-4. Only used for the handshake, where it is not a security measure.
pub(crate) fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((data.len() as u64).wrapping_mul(8)).to_be_bytes());
    for block in message.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, word) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = next;
        }
        for (value, add) in h.iter_mut().zip([a, b, c, d, e]) {
            *value = value.wrapping_add(add);
        }
    }
    let mut digest = [0; 20];
    for (chunk, value) in digest.chunks_exact_mut(4).zip(h) {
        chunk.copy_from_slice(&value.to_be_bytes());
    }
    digest
}

/// Standard base64 with padding (RFC 4648).
pub(crate) fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let bytes = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = u32::from_be_bytes([0, bytes[0], bytes[1], bytes[2]]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// An unmasked server frame with FIN set.
pub(crate) fn frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 10);
    out.push(0x80 | opcode);
    match payload.len() {
        len @ 0..=125 => out.push(len as u8),
        len @ 126..=0xFFFF => {
            out.push(126);
            out.extend_from_slice(&(len as u16).to_be_bytes());
        }
        len => {
            out.push(127);
            out.extend_from_slice(&(len as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(payload);
    out
}

/// A close frame with a status code.
pub(crate) fn close_frame(code: u16) -> Vec<u8> {
    frame(CLOSE, &code.to_be_bytes())
}

/// Why reading stopped.
#[derive(Debug)]
pub(crate) enum Failure {
    /// The socket failed or closed.
    Io,
    /// The client broke the protocol: answer with this close code.
    Protocol(u16),
}

impl From<io::Error> for Failure {
    fn from(_: io::Error) -> Self {
        Self::Io
    }
}

/// One complete message, or a control frame, from the client.
#[derive(Debug)]
pub(crate) enum Message {
    /// A text or binary message, reassembled from its fragments.
    Data(Vec<u8>),
    Ping(Vec<u8>),
    Pong,
    /// The client's close frame, with its status code when it sent one.
    Close(Option<u16>),
}

/// Reads client frames and reassembles fragmented messages.
pub(crate) struct Reader<R> {
    source: R,
    limit: usize,
    partial: Option<Vec<u8>>,
}

impl<R: Read> Reader<R> {
    pub fn new(source: R, limit: usize) -> Self {
        Self {
            source,
            limit,
            partial: None,
        }
    }

    pub fn next(&mut self) -> Result<Message, Failure> {
        loop {
            let mut head = [0; 2];
            self.source.read_exact(&mut head)?;
            let fin = head[0] & 0x80 != 0;
            let opcode = head[0] & 0x0F;
            if head[0] & 0x70 != 0 || head[1] & 0x80 == 0 {
                // Reserved bits without an extension, or an unmasked client frame.
                return Err(Failure::Protocol(1002));
            }
            let length = match head[1] & 0x7F {
                126 => {
                    let mut bytes = [0; 2];
                    self.source.read_exact(&mut bytes)?;
                    u64::from(u16::from_be_bytes(bytes))
                }
                127 => {
                    let mut bytes = [0; 8];
                    self.source.read_exact(&mut bytes)?;
                    u64::from_be_bytes(bytes)
                }
                length => u64::from(length),
            };
            let control = opcode & 0x8 != 0;
            if control && (!fin || length > 125) {
                return Err(Failure::Protocol(1002));
            }
            let buffered = self.partial.as_ref().map_or(0, Vec::len) as u64;
            if buffered + length > self.limit as u64 {
                return Err(Failure::Protocol(1009));
            }
            let mut mask = [0; 4];
            self.source.read_exact(&mut mask)?;
            let mut payload = vec![0; length as usize];
            self.source.read_exact(&mut payload)?;
            for (i, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[i % 4];
            }
            match opcode {
                CLOSE => {
                    let code =
                        (payload.len() >= 2).then(|| u16::from_be_bytes([payload[0], payload[1]]));
                    return Ok(Message::Close(code));
                }
                PING => return Ok(Message::Ping(payload)),
                PONG => return Ok(Message::Pong),
                TEXT | BINARY if self.partial.is_none() => {
                    if fin {
                        return Ok(Message::Data(payload));
                    }
                    self.partial = Some(payload);
                }
                CONTINUATION => {
                    let Some(partial) = self.partial.as_mut() else {
                        return Err(Failure::Protocol(1002));
                    };
                    partial.extend_from_slice(&payload);
                    if fin {
                        return Ok(Message::Data(self.partial.take().unwrap_or_default()));
                    }
                }
                _ => return Err(Failure::Protocol(1002)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn sha1_matches_the_fips_vectors() {
        assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            hex(&sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex(&sha1(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        assert_eq!(
            hex(&sha1(&vec![b'a'; 1_000_000])),
            "34aa973cd4c4daa4f61eeb2bdbad27316534016f"
        );
    }

    #[test]
    fn base64_matches_the_rfc_vectors() {
        let cases = [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ];
        for (input, output) in cases {
            assert_eq!(base64(input.as_bytes()), output);
        }
    }

    #[test]
    fn accept_key_matches_rfc_6455() {
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    fn masked(first: u8, payload: &[u8]) -> Vec<u8> {
        let mask = [1, 2, 3, 4];
        let mut out = vec![first];
        if payload.len() < 126 {
            out.push(0x80 | payload.len() as u8);
        } else {
            out.push(0x80 | 126);
            out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        out.extend_from_slice(&mask);
        out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        out
    }

    #[test]
    fn reads_fragments_and_interleaved_control_frames() {
        let mut data = masked(TEXT, b"he");
        data.extend(masked(0x80 | PING, b"p"));
        data.extend(masked(0x80 | CONTINUATION, b"llo"));
        data.extend(masked(0x80 | CLOSE, &1000u16.to_be_bytes()));
        let mut reader = Reader::new(&data[..], 1024);
        assert!(matches!(reader.next(), Ok(Message::Ping(p)) if p == b"p"));
        assert!(matches!(reader.next(), Ok(Message::Data(d)) if d == b"hello"));
        assert!(matches!(reader.next(), Ok(Message::Close(Some(1000)))));
    }

    #[test]
    fn refuses_unmasked_oversized_and_stray_frames() {
        let unmasked = [0x81, 0x01, b'x'];
        assert!(matches!(
            Reader::new(&unmasked[..], 16).next(),
            Err(Failure::Protocol(1002))
        ));
        let big = masked(0x81, &[b'x'; 200]);
        assert!(matches!(
            Reader::new(&big[..], 100).next(),
            Err(Failure::Protocol(1009))
        ));
        let stray = masked(0x80 | CONTINUATION, b"x");
        assert!(matches!(
            Reader::new(&stray[..], 16).next(),
            Err(Failure::Protocol(1002))
        ));
    }

    #[test]
    fn writes_all_length_forms() {
        assert_eq!(frame(TEXT, b"hi"), [0x81, 2, b'h', b'i']);
        assert_eq!(&frame(TEXT, &[0; 300])[..4], [0x81, 126, 1, 44]);
        assert_eq!(
            &frame(BINARY, &[0; 70_000])[..10],
            [0x82, 127, 0, 0, 0, 0, 0, 1, 17, 112]
        );
    }
}
