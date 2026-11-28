//! #614: a session marks itself unusable after an error that leaves its
//! connection in an unknown state, and only then. The server is scripted.

use crate::{ImapError, Session};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

fn pair(timeout: Duration) -> (Session, BufReader<DuplexStream>) {
    let (client, server) = tokio::io::duplex(64 * 1024);
    let session = Session::from_io(Box::new(client), &["IMAP4rev1"], timeout);
    (session, BufReader::new(server))
}

/// Reads one command line and returns its tag.
async fn tag(server: &mut BufReader<DuplexStream>) -> String {
    let mut line = String::new();
    server.read_line(&mut line).await.expect("read");
    line.split_once(' ').expect("tagged").0.to_owned()
}

async fn send(server: &mut BufReader<DuplexStream>, text: &str) {
    server
        .get_mut()
        .write_all(text.as_bytes())
        .await
        .expect("write");
}

#[tokio::test]
async fn a_refused_command_leaves_the_session_usable() {
    let (mut session, mut server) = pair(Duration::from_secs(10));
    let script = tokio::spawn(async move {
        let t = tag(&mut server).await;
        send(&mut server, &format!("{t} NO not now\r\n")).await;
        let t = tag(&mut server).await;
        send(&mut server, &format!("{t} OK done\r\n")).await;
        server
    });
    assert!(matches!(
        session.noop().await,
        Err(ImapError::CommandFailed)
    ));
    assert!(!session.is_poisoned());
    assert!(session.noop().await.is_ok());
    assert!(!session.is_poisoned());
    drop(script.await);
}

#[tokio::test]
async fn a_timed_out_command_poisons_the_session() {
    let (mut session, mut server) = pair(Duration::from_millis(100));
    let script = tokio::spawn(async move {
        // Reads the command and never answers in time.
        let _ = tag(&mut server).await;
        server
    });
    assert!(matches!(session.noop().await, Err(ImapError::Timeout)));
    assert!(session.is_poisoned(), "the late reply could still arrive");
    drop(script.await);
}

#[tokio::test]
async fn a_reply_with_the_wrong_tag_poisons_the_session() {
    let (mut session, mut server) = pair(Duration::from_secs(10));
    let script = tokio::spawn(async move {
        let _ = tag(&mut server).await;
        // The late reply of an earlier, abandoned command.
        send(&mut server, "Z9999 OK late\r\n").await;
        server
    });
    assert!(matches!(session.noop().await, Err(ImapError::Protocol)));
    assert!(session.is_poisoned());
    drop(script.await);
}

#[tokio::test]
async fn a_closed_connection_poisons_the_session() {
    let (mut session, server) = pair(Duration::from_secs(10));
    drop(server);
    assert!(matches!(
        session.noop().await,
        Err(ImapError::ConnectionClosed)
    ));
    assert!(session.is_poisoned());
}

#[tokio::test]
async fn garbage_from_the_server_poisons_the_session() {
    let (mut session, mut server) = pair(Duration::from_secs(10));
    let script = tokio::spawn(async move {
        let _ = tag(&mut server).await;
        server
            .get_mut()
            .write_all(b"\xFF\xFEgarbage\r\n")
            .await
            .expect("write");
        server
    });
    assert!(matches!(session.noop().await, Err(ImapError::Protocol)));
    assert!(session.is_poisoned());
    drop(script.await);
}
