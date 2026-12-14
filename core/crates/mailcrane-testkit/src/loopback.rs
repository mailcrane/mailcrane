//! Listening on every address that `localhost` can resolve to.
//!
//! Tests connect to the fake servers as `localhost`, because that is the name
//! in their certificate. `localhost` resolves to `::1` as well as
//! `127.0.0.1`, and Windows tries `::1` first. A server that listens only on
//! `127.0.0.1:<port>` leaves `[::1]:<port>` free for any other process, and
//! a client that reaches that process fails with a TLS error instead of
//! talking to the fake server. So the fake servers listen on both loopback
//! addresses with the same port.

use std::future::Future;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};

/// How many ports to try before giving up on finding one that is free on
/// both loopback addresses.
const ATTEMPTS: usize = 32;

pub(crate) struct Loopback {
    v4: TcpListener,
    /// `None` only when this machine has no IPv6 loopback, in which case
    /// `localhost` cannot reach `::1` either.
    v6: Option<TcpListener>,
    addr: SocketAddr,
}

impl Loopback {
    /// Binds `127.0.0.1` and `::1` to the same free port.
    pub(crate) async fn bind() -> Result<Self, String> {
        for _ in 0..ATTEMPTS {
            let v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .await
                .map_err(|error| error.to_string())?;
            let addr = v4.local_addr().map_err(|error| error.to_string())?;
            match TcpListener::bind((Ipv6Addr::LOCALHOST, addr.port())).await {
                Ok(v6) => {
                    return Ok(Self {
                        v4,
                        v6: Some(v6),
                        addr,
                    })
                }
                // Something else has `[::1]:<port>`, or Windows reserves the
                // port: try another one.
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
                    ) => {}
                // No IPv6 loopback on this machine.
                Err(_) => return Ok(Self { v4, v6: None, addr }),
            }
        }
        Err("no port free on both 127.0.0.1 and ::1".into())
    }

    /// Binds `127.0.0.1` and `::1` to `port` (for `cargo xtask dev-mail`,
    /// which needs ports the emulator setup can name). If another process
    /// already holds `[::1]:port`, this fails rather than leave a host client
    /// on `localhost` talking to it; only a machine with no IPv6 loopback at
    /// all goes without `::1`.
    pub(crate) async fn bind_port(port: u16) -> Result<Self, String> {
        let v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .await
            .map_err(|error| format!("127.0.0.1:{port}: {error}"))?;
        let addr = v4.local_addr().map_err(|error| error.to_string())?;
        let v6 = match TcpListener::bind((Ipv6Addr::LOCALHOST, port)).await {
            Ok(listener) => Some(listener),
            // Taken, or held exclusively (Windows says PermissionDenied), as
            // in `bind` above.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
                ) =>
            {
                return Err(format!("[::1]:{port}: {error}"));
            }
            Err(_) => None,
        };
        Ok(Self { v4, v6, addr })
    }

    /// Binds a fixed port when one is given, otherwise any free one.
    pub(crate) async fn bind_or_any(port: Option<u16>) -> Result<Self, String> {
        match port {
            Some(port) => Self::bind_port(port).await,
            None => Self::bind().await,
        }
    }

    /// The `127.0.0.1` address; the port is the same on `::1`.
    pub(crate) fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The next client on either address (#2356). A failed accept ends
    /// nothing: a client that reset before it was accepted (common on
    /// Windows) or a passing limit is logged and skipped, and the next
    /// client is still served. The listener is only closed by dropping it.
    pub(crate) async fn accept(&self) -> (TcpStream, SocketAddr) {
        next_client(|| self.try_accept()).await
    }

    /// The next connection on either address, or why accepting failed.
    async fn try_accept(&self) -> io::Result<(TcpStream, SocketAddr)> {
        match &self.v6 {
            // `TcpListener::accept` is cancel safe, so losing the race drops
            // no connection.
            Some(v6) => tokio::select! {
                accepted = self.v4.accept() => accepted,
                accepted = v6.accept() => accepted,
            },
            None => self.v4.accept().await,
        }
    }
}

/// How long to wait after a failed accept, so an error that lasts (no file
/// handles left) doesn't spin the loop.
const AFTER_FAILED_ACCEPT: Duration = Duration::from_millis(10);

/// Calls `accept` until it gives a client, logging each failure (#2356).
async fn next_client<T, F, Fut>(mut accept: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = io::Result<T>>,
{
    loop {
        match accept().await {
            Ok(client) => return client,
            Err(error) => {
                eprintln!("testkit: accept failed ({error}); waiting for the next client");
                tokio::time::sleep(AFTER_FAILED_ACCEPT).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A failed accept is skipped: the next client is returned (#2356).
    #[tokio::test]
    async fn a_failed_accept_waits_for_the_next_client() {
        let calls = AtomicUsize::new(0);
        let client = next_client(|| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            async move {
                match call {
                    0 => Err(io::Error::from(io::ErrorKind::ConnectionReset)),
                    1 => Err(io::Error::from(io::ErrorKind::ConnectionAborted)),
                    n => Ok(n),
                }
            }
        })
        .await;
        assert_eq!(client, 2);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }
}
