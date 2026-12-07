use std::net::{SocketAddr, ToSocketAddrs};

use socket2::{Domain, Protocol, Socket, Type};

pub fn valid_port(text: &str) -> Option<u16> {
    if text.is_empty() || text.len() > 5 || !text.bytes().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    let value: u32 = text.parse().ok()?;
    if (1..=65535).contains(&value) {
        Some(value as u16)
    } else {
        None
    }
}

/// 尝试绑定 host:port；设置 SO_REUSEADDR，避免 TIME_WAIT 误判占用。
pub fn port_available(host: &str, port: u16) -> bool {
    let host = if host.is_empty() { "127.0.0.1" } else { host };
    let Ok(addresses) = (host, port).to_socket_addrs() else {
        return false;
    };
    for address in addresses {
        if bind_available(address) {
            return true;
        }
    }
    false
}

fn bind_available(address: SocketAddr) -> bool {
    let domain = Domain::for_address(address);
    let Ok(socket) = Socket::new(domain, Type::STREAM, Some(Protocol::TCP)) else {
        return false;
    };
    let _ = socket.set_reuse_address(true);
    socket.bind(&address.into()).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_ports() {
        assert_eq!(valid_port("8000"), Some(8000));
        assert_eq!(valid_port("0"), None);
        assert_eq!(valid_port("65536"), None);
        assert_eq!(valid_port("abc"), None);
    }
}
