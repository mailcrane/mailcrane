//! Fake IMAP, SMTP, JMAP and ManageSieve servers for tests, able to misbehave on purpose.

#![forbid(unsafe_code)]

mod closed_port;
pub mod fault;
pub mod https;
pub mod imap;
pub mod jmap;
pub mod key_wrap;
mod loopback;
pub mod mailbox;
pub mod oauth;
pub mod secrets;
pub mod sieve;
pub mod smtp;
pub mod text_budget;
mod tls;

pub use closed_port::ClosedPort;
pub use fault::{Fault, Hold, Quirk};
pub use https::{FakeHttps, HttpsRequest};
pub use imap::{FakeImap, FakeImapBuilder};
pub use jmap::{FakeEmail, FakeJmap, FakeMailbox, FakePush, FakePushSubscription, JmapSentRequest};
pub use key_wrap::MemoryKeyWrap;
pub use mailbox::{Mailbox, Message};
pub use oauth::{FakeTokenEndpoint, RawReply};
pub use secrets::MemorySecretStore;
pub use sieve::{FakeSieve, FakeSieveBuilder, SieveFault};
pub use smtp::{FakeSmtp, SentMessage};
pub use tls::{DevCertificates, TestTls};

/// `raw` with every bare LF made CRLF (#982): a fixture checked out with LF
/// line endings (a Windows checkout, or a file saved that way) loads as the
/// message it is. Mail on the wire is CRLF (RFC 5322 §2.1, RFC 9051 §2.2), so
/// this is done where a fake server is built with a message (a fixture or any
/// bytes a test passes in), never in the parser. CRLF already there is kept,
/// and so is every other byte. It doesn't look at `Content-Transfer-Encoding`,
/// so a `binary` part holding bare 0x0A bytes would change: a test that needs
/// exact bytes, such as a server sending bare LF, delivers them to the running
/// server instead (`Mailbox::deliver`, `FakeJmap::deliver`), which stores them
/// as given.
pub fn crlf(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + raw.len() / 32);
    let mut previous = 0u8;
    for &b in raw {
        if b == b'\n' && previous != b'\r' {
            out.push(b'\r');
        }
        out.push(b);
        previous = b;
    }
    out
}

/// Start a fake IMAP server, deliver a synthetic message, and inspect the mailbox.
///
/// ```no_run
/// # #[tokio::main]
/// # async fn main() -> Result<(), String> {
/// use mailcrane_testkit::{FakeImap, Fault};
///
/// let imap = FakeImap::builder()
///     .user("alice@example.org", "password")
///     .folder("INBOX", Vec::new())
///     .fault(Fault::Delay(std::time::Duration::from_millis(10)))
///     .start()
///     .await?;
///
/// imap.mailbox()
///     .deliver("INBOX", b"From: sender@example.com\r\n\r\nHello".to_vec())
///     .await;
/// assert_eq!(imap.mailbox().exists("INBOX").await, 1);
/// imap.shutdown().await;
/// # Ok(())
/// # }
/// ```
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

#[cfg(test)]
mod tests;
