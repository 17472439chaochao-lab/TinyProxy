//! Lightweight node TCP latency testing (zero extra dependencies).

use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// Measure TCP connect round-trip latency in milliseconds to `server:port`.
///
/// Returns `None` if DNS resolution fails, connection is refused, or it times out.
pub fn measure_tcp_latency(server: &str, port: u16, timeout: Duration) -> Option<u64> {
    let target = (server, port);
    let mut addrs = target.to_socket_addrs().ok()?;
    let addr = addrs.next()?;
    let start = Instant::now();
    TcpStream::connect_timeout(&addr, timeout).ok()?;
    let elapsed_ms = start.elapsed().as_millis() as u64;
    Some(elapsed_ms.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn measures_local_listener_latency() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let ms = measure_tcp_latency("127.0.0.1", port, Duration::from_secs(2));
        assert!(ms.is_some());
        assert!(ms.unwrap() >= 1);
    }

    #[test]
    fn returns_none_for_invalid_host() {
        // A just-closed local port refuses connections deterministically,
        // unlike unroutable IPs which some networks intercept/proxy.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let ms = measure_tcp_latency("127.0.0.1", port, Duration::from_millis(300));
        assert!(ms.is_none());
    }
}
