//! A port on the loopback addresses that refuses connections and stays
//! reserved.
//!
//! Binding `127.0.0.1:0`, reading the port and dropping the listener frees
//! the port: a test running in parallel can bind it before the connection,
//! and the test then reaches that server, not a refusal (#2546). A socket
//! bound without `listen()` refuses connections on Linux, macOS and
//! Windows, and keeps the port out of the ephemeral pool while it lives.
//! As with the fake servers (`loopback.rs`), `[::1]` is held on the same
//! port too, since `localhost` reaches it first on Windows.

use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use tokio::net::TcpSocket;

/// How many ports to try before giving up on one free on both addresses.
const ATTEMPTS: usize = 32;

/// A port nothing answers on, reserved until this is dropped. Hold it for
/// the whole test.
pub struct ClosedPort {
    // Bound, never listening. No `SO_REUSEADDR`: a second bind must fail.
    _v4: TcpSocket,
    /// `None` only on a machine with no IPv6 loopback, where `localhost`
    /// can't reach `::1` either.
    _v6: Option<TcpSocket>,
    port: u16,
}

impl ClosedPort {
    /// Reserves a port free on both `127.0.0.1` and `::1`.
    pub fn new() -> io::Result<Self> {
        for _ in 0..ATTEMPTS {
            let v4 = TcpSocket::new_v4()?;
            v4.bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
            let port = v4.local_addr()?.port();
            let v6 = match TcpSocket::new_v6() {
                Ok(v6) => v6,
                // No IPv6 on this machine.
                Err(_) => {
                    return Ok(Self {
                        _v4: v4,
                        _v6: None,
                        port,
                    })
                }
            };
            match v6.bind(SocketAddr::from((Ipv6Addr::LOCALHOST, port))) {
                Ok(()) => {
                    return Ok(Self {
                        _v4: v4,
                        _v6: Some(v6),
                        port,
                    })
                }
                // Something else has `[::1]:<port>`, or Windows reserves
                // it: try another port.
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
                    ) => {}
                // No IPv6 loopback on this machine.
                Err(_) => {
                    return Ok(Self {
                        _v4: v4,
                        _v6: None,
                        port,
                    })
                }
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "no port free on both 127.0.0.1 and ::1",
        ))
    }

    /// The reserved port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Keeps the port reserved until the process ends, for a helper that
    /// returns only the port.
    pub fn leak(self) -> u16 {
        let port = self.port;
        std::mem::forget(self);
        port
    }
}

#[cfg(test)]
mod tests {
    use super::ClosedPort;
    use std::io::ErrorKind;
    use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, TcpStream};

    #[test]
    fn a_connection_is_refused() {
        let closed = ClosedPort::new().expect("reserve");
        let err =
            TcpStream::connect((Ipv4Addr::LOCALHOST, closed.port())).expect_err("nothing listens");
        assert_eq!(err.kind(), ErrorKind::ConnectionRefused, "{err}");
        // Through `localhost`, as the tests connect: `::1` refuses too. Only
        // where `::1` works: with no IPv6 loopback, `localhost` can still
        // list `::1`, whose error (not a refusal) comes last.
        if TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).is_ok() {
            let err = TcpStream::connect((Ipv6Addr::LOCALHOST, closed.port()))
                .expect_err("nothing listens");
            assert_eq!(err.kind(), ErrorKind::ConnectionRefused, "{err}");
            let err =
                TcpStream::connect(("localhost", closed.port())).expect_err("nothing listens");
            assert_eq!(err.kind(), ErrorKind::ConnectionRefused, "{err}");
        }
    }

    #[test]
    fn nothing_else_can_bind_the_port_while_it_lives() {
        let closed = ClosedPort::new().expect("reserve");
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, closed.port())).is_err());
        if TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).is_ok() {
            assert!(TcpListener::bind((Ipv6Addr::LOCALHOST, closed.port())).is_err());
        }
    }
}
