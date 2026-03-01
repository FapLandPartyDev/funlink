// SPDX-License-Identifier: LGPL-3.0-or-later

//! Just enough HTTP/1.1 for Funlink: `Content-Length` bodies and `Connection: close`.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

const MAX_HEAD: usize = 16 * 1024;
const MAX_RESPONSE: usize = 1024 * 1024;

pub(crate) struct Head {
    pub method: String,
    pub path: String,
    headers: Vec<(String, String)>,
    /// Body bytes read together with the head.
    pub rest: Vec<u8>,
}

impl Head {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

fn find_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_headers(text: &str) -> Vec<(String, String)> {
    text.split("\r\n")
        .filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
        .collect()
}

/// Reads a request line and headers. `None` when the client sent garbage or nothing.
pub(crate) fn read_head(stream: &mut TcpStream) -> Option<Head> {
    let mut buffer = Vec::new();
    let mut chunk = [0; 4096];
    let end = loop {
        if let Some(end) = find_end(&buffer) {
            break end;
        }
        if buffer.len() > MAX_HEAD {
            return None;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    };
    let text = String::from_utf8_lossy(&buffer[..end]).into_owned();
    let (line, headers) = text.split_once("\r\n").unwrap_or((&text, ""));
    let mut parts = line.split(' ');
    let method = parts.next()?.to_owned();
    let target = parts.next()?;
    Some(Head {
        method,
        path: target.split('?').next().unwrap_or_default().to_owned(),
        headers: parse_headers(headers),
        rest: buffer[end + 4..].to_vec(),
    })
}

pub(crate) fn read_body(stream: &mut TcpStream, head: &Head, length: usize) -> io::Result<Vec<u8>> {
    let mut body = head.rest.clone();
    if body.len() < length {
        let missing = length - body.len();
        Read::take(&mut *stream, missing as u64).read_to_end(&mut body)?;
    }
    if body.len() < length {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    body.truncate(length);
    Ok(body)
}

/// Writes a response, then waits briefly for the client to close so unread data cannot reset it.
pub(crate) fn respond(
    stream: &mut TcpStream,
    status: (u16, &str),
    headers: &[(&str, String)],
    body: &[u8],
) {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nConnection: close\r\n",
        status.0, status.1
    );
    if status.0 != 204 {
        head += &format!("Content-Length: {}\r\n", body.len());
    }
    for (name, value) in headers {
        head += &format!("{name}: {value}\r\n");
    }
    head += "\r\n";
    if stream.write_all(head.as_bytes()).is_err() || stream.write_all(body).is_err() {
        return;
    }
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Write);
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut chunk = [0; 4096];
    while let Some(left) = remaining(deadline) {
        let _ = stream.set_read_timeout(Some(left));
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}

fn remaining(deadline: Instant) -> Option<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
}

/// Posts JSON to `127.0.0.1:<port>/funlink/v1/<path>` and returns the status and body.
pub(crate) fn post(port: u16, path: &str, body: &str, timeout: Duration) -> Option<(u16, Vec<u8>)> {
    let deadline = Instant::now() + timeout;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, timeout).ok()?;
    stream.set_write_timeout(Some(remaining(deadline)?)).ok()?;
    let request = format!(
        "POST /funlink/v1/{path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut response = Vec::new();
    let mut chunk = [0; 4096];
    let mut closed = false;
    loop {
        if let Some(end) = find_end(&response) {
            let head = String::from_utf8_lossy(&response[..end]).into_owned();
            let (line, headers) = head.split_once("\r\n").unwrap_or((&head, ""));
            let status = line.split(' ').nth(1)?.parse().ok()?;
            let headers = parse_headers(headers);
            let header = |name: &str| {
                headers
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(name))
                    .map(|(_, value)| value.as_str())
            };
            let length = header("content-length").and_then(|value| value.parse::<usize>().ok());
            let chunked = header("transfer-encoding")
                .is_some_and(|value| value.eq_ignore_ascii_case("chunked"));
            let body = &response[end + 4..];
            if chunked {
                if let Some(body) = dechunk(body) {
                    return Some((status, body));
                }
            } else if closed || status == 204 || length.is_some_and(|length| body.len() >= length) {
                return Some((
                    status,
                    body[..length.unwrap_or(body.len()).min(body.len())].to_vec(),
                ));
            }
        }
        if closed {
            return None;
        }
        stream.set_read_timeout(Some(remaining(deadline)?)).ok()?;
        match stream.read(&mut chunk) {
            Ok(0) => closed = true,
            Ok(n) if response.len() + n <= MAX_RESPONSE => response.extend_from_slice(&chunk[..n]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            _ => return None,
        }
    }
}

/// Decodes a complete chunked body, or returns `None` while chunks are missing.
fn dechunk(mut data: &[u8]) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let line = data.windows(2).position(|pair| pair == b"\r\n")?;
        let size = std::str::from_utf8(&data[..line])
            .ok()?
            .split(';')
            .next()?
            .trim();
        let size = usize::from_str_radix(size, 16).ok()?;
        data = &data[line + 2..];
        if size == 0 {
            return Some(body);
        }
        body.extend_from_slice(data.get(..size)?);
        data = data.get(size + 2..)?;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn decodes_chunked_bodies() {
        assert_eq!(
            super::dechunk(b"3\r\nabc\r\n2;x=1\r\nde\r\n0\r\n\r\n").as_deref(),
            Some(&b"abcde"[..])
        );
        assert_eq!(super::dechunk(b"3\r\nab"), None);
    }
}
