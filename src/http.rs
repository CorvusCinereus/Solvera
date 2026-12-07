use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

struct Url {
    host: String,
    path: String,
    port: u16,
}

fn parse_http_url(url: &str) -> Option<Url> {
    let rest = url.strip_prefix("http://")?;
    if rest.is_empty() {
        return None;
    }
    let slash = rest.find(['/', '?', '#']);
    let authority = match slash {
        Some(index) => &rest[..index],
        None => rest,
    };
    if authority.is_empty() {
        return None;
    }
    let mut path = "/".to_string();
    if let Some(index) = slash {
        if rest.as_bytes()[index] == b'/' {
            path = rest[index..].to_string();
        }
    }

    let (host, port_text) = if authority.starts_with('[') {
        let close = authority.find(']')?;
        let host = &authority[1..close];
        let port = if authority.as_bytes().get(close + 1) == Some(&b':') {
            &authority[close + 2..]
        } else {
            ""
        };
        (host, port)
    } else {
        match authority.rfind(':') {
            Some(index) => (&authority[..index], &authority[index + 1..]),
            None => (authority, ""),
        }
    };
    if host.is_empty() {
        return None;
    }

    let mut port = 80u16;
    if !port_text.is_empty() {
        if !port_text.bytes().all(|ch| ch.is_ascii_digit()) {
            return None;
        }
        let value: u32 = port_text.parse().ok()?;
        if value == 0 || value > 65535 {
            return None;
        }
        port = value as u16;
    }

    Some(Url {
        host: host.to_string(),
        path,
        port,
    })
}

fn decode_chunked(body: &[u8]) -> String {
    let mut result = Vec::new();
    let mut position = 0usize;
    while position < body.len() {
        let Some(line_end_offset) = body[position..]
            .windows(2)
            .position(|window| window == b"\r\n")
        else {
            break;
        };
        let line_end = position + line_end_offset;
        let size_text = String::from_utf8_lossy(&body[position..line_end]);
        let Ok(size) = usize::from_str_radix(size_text.trim(), 16) else {
            break;
        };
        if size == 0 {
            break;
        }
        position = line_end + 2;
        if position + size > body.len() {
            break;
        }
        result.extend_from_slice(&body[position..position + size]);
        position += size;
        if body.get(position..position + 2) == Some(b"\r\n") {
            position += 2;
        }
    }
    String::from_utf8_lossy(&result).into_owned()
}

fn extract_body(response: &[u8]) -> Option<String> {
    let header_end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")?;
    let headers = String::from_utf8_lossy(&response[..header_end]).to_ascii_lowercase();
    let body = &response[header_end + 4..];
    if headers.contains("transfer-encoding: chunked") {
        return Some(decode_chunked(body));
    }
    Some(String::from_utf8_lossy(body).into_owned())
}

/// 只读 GET /health；2xx 返回响应体，其余返回 None。
pub fn get(url: &str, timeout: Duration) -> Option<String> {
    let parsed = parse_http_url(url)?;
    let timeout = timeout.max(Duration::from_millis(1));
    let addresses = (parsed.host.as_str(), parsed.port).to_socket_addrs().ok()?;

    let mut stream = None;
    for address in addresses {
        if let Ok(value) = TcpStream::connect_timeout(&address, timeout) {
            stream = Some(value);
            break;
        }
    }
    let mut stream = stream?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n\r\n",
        parsed.path, parsed.host, parsed.port
    );
    stream.write_all(request.as_bytes()).ok()?;

    let mut response = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                response.extend_from_slice(&chunk[..count]);
                if response.len() > 1024 * 1024 {
                    break;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }

    let text = String::from_utf8_lossy(&response);
    if !text.starts_with("HTTP/") {
        return None;
    }
    let mut parts = text.split_whitespace();
    parts.next()?;
    let status: u32 = parts.next()?.parse().ok()?;
    if !(200..300).contains(&status) {
        return None;
    }
    extract_body(&response)
}
