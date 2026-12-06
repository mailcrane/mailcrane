//! An account moved to new servers (#1460): only its reused connection
//! closes, and its live update starts again at once on the new servers,
//! while the other accounts keep theirs. Against the fake IMAP server.

use super::prefetch_tests::runtime_for_fakes;
use super::remove_tests::{add_account, commands, engine, fake, wait_for};
use super::tests::{Collect, Platform};
use super::*;
use crate::secrets::install_secret_store;
use mailcrane_core::account::setup::ServerConfig;
use mailcrane_core::account::stored::plan_server_move;

#[test]
fn servers_changed_moves_only_that_account_to_its_new_server() {
    let runtime = runtime_for_fakes();
    let old_a = fake(&runtime, "alice@example.org");
    let new_a = fake(&runtime, "alice@example.org");
    let imap_b = fake(&runtime, "bob@example.org");
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("s.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let platform = Arc::new(Platform::default());
    let (a, inbox_a) = add_account(&store, &old_a, "alice@example.org", &platform);
    let (b, inbox_b) = add_account(&store, &imap_b, "bob@example.org", &platform);
    let collect = Arc::new(Collect::default());
    let engine = engine(&path, &old_a, collect);
    install_secret_store(platform.clone());
    // Tests alongside install stores of their own: put this one back.
    let reinstall = || install_secret_store(platform.clone());

    assert_eq!(engine.start_live_updates(a.0), Ok(()));
    assert_eq!(engine.start_live_updates(b.0), Ok(()));
    let uids = |f: FolderId| store.list_uids(f).map(|u| u.len()).unwrap_or(0);
    wait_for("both idle", || {
        for id in [a.0, b.0] {
            if engine.live_finished(id) == Some(true) {
                reinstall();
                let _ = engine.start_live_updates(id);
            }
        }
        uids(inbox_a) == 2
            && uids(inbox_b) == 2
            && commands(&runtime, &old_a, "IDLE") >= 1
            && commands(&runtime, &imap_b, "IDLE") >= 1
    });
    let nth = |f: FolderId, i: usize| store.list_messages(f, 10, 0).expect("list")[i].id.0;
    let first = |f: FolderId| nth(f, 0);
    let fetch = |id: i64| {
        let mut result = engine.fetch_body(id);
        for _ in 0..50 {
            if result != Err(failed(events::SyncErrorKind::Auth)) {
                break;
            }
            reinstall();
            result = engine.fetch_body(id);
        }
        result
    };
    assert_eq!(fetch(first(inbox_a)), Ok(()));
    assert_eq!(fetch(first(inbox_b)), Ok(()));
    assert!(engine.pool.is_open(a) && engine.pool.is_open(b));
    let (b_opened, b_connections) = (engine.pool.opened(b), imap_b.connections_accepted());

    // The same host on a new port, as checked by `update_account_servers`
    // (the check itself is covered in `account.rs`).
    reinstall();
    let secrets = crate::secrets::secret_store().expect("secrets");
    let server = |port, security| ServerConfig {
        host: "localhost".into(),
        port,
        security,
    };
    let planned = plan_server_move(
        &store,
        secrets.as_ref(),
        a,
        server(
            u32::from(new_a.addr().port()),
            mailcrane_core::account::setup::Security::Tls,
        ),
        server(587, mailcrane_core::account::setup::Security::StartTls),
        None,
    )
    .expect("planned")
    .expect("a change");
    assert_eq!(new_a.connections_accepted(), 0);

    assert_eq!(
        engine.apply_server_move(secrets.as_ref(), a, &planned),
        Ok(())
    );
    assert!(!engine.pool.has_slot(a), "a's reused connection is closed");
    assert_eq!(
        store
            .get_account(a)
            .expect("read")
            .expect("row")
            .details
            .imap_port,
        new_a.addr().port()
    );
    wait_for("a idles on its new server", || {
        if engine.live_finished(a.0) == Some(true) {
            reinstall();
            let _ = engine.start_live_updates(a.0);
        }
        commands(&runtime, &new_a, "IDLE") >= 1
    });
    // b is untouched: same reused connection, no new one on its server.
    assert!(engine.pool.is_open(b));
    assert_eq!(engine.pool.opened(b), b_opened);
    assert_eq!(imap_b.connections_accepted(), b_connections);

    // a's next fetch goes to the new server too: the old one sees nothing
    // more (its reused connection was closed above).
    let old_before = (
        old_a.connections_accepted(),
        commands(&runtime, &old_a, "UID FETCH"),
    );
    let new_fetches = commands(&runtime, &new_a, "UID FETCH");
    // A body not downloaded yet: the first one is cached.
    assert_eq!(fetch(nth(inbox_a, 1)), Ok(()));
    assert_eq!(
        (
            old_a.connections_accepted(),
            commands(&runtime, &old_a, "UID FETCH")
        ),
        old_before
    );
    assert!(commands(&runtime, &new_a, "UID FETCH") > new_fetches);
    assert!(engine.pool.is_open(a));
    engine.stop_live_updates(a.0);
    engine.stop_live_updates(b.0);
}
