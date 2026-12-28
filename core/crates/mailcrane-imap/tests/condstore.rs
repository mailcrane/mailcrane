//! CONDSTORE and QRESYNC (RFC 7162) against the testkit's fake IMAP
//! server. Never a real mailbox.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

mod condstore {
    use mailcrane_imap::{ImapConfig, ImapError, ImapSecurity, QresyncParams, Secret, Session};
    use mailcrane_testkit::{FakeImap, Fault, Quirk};
    use std::time::Duration;

    const USER: &str = "alice@example.org";
    const PASSWORD: &str = "s3cret-value";
    /// Each connect's and command's limit, only a hang guard: a busy machine
    /// (a Gradle build, disk or memory pressure) can stall the fake server
    /// for seconds, and a short limit would fail the test for that alone (#409).
    const HANG_GUARD: Duration = Duration::from_secs(60);

    fn raws(count: usize) -> Vec<Vec<u8>> {
        (1..=count)
            .map(|n| {
                format!("From: alice@example.org\r\nSubject: M{n}\r\n\r\n{n}\r\n").into_bytes()
            })
            .collect()
    }

    async fn fake(count: usize, quirks: &[Quirk]) -> FakeImap {
        let mut builder = FakeImap::builder()
            .user(USER, PASSWORD)
            .folder("INBOX", raws(count));
        for quirk in quirks {
            builder = builder.quirk(*quirk);
        }
        builder.start().await.expect("fake imap starts")
    }

    async fn connect(imap: &FakeImap) -> Session {
        let mut config =
            ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
                .with_extra_root_cert(imap.root_cert_der().to_vec());
        config.command_timeout = HANG_GUARD;
        config.connect_timeout = HANG_GUARD;
        Session::connect(&config, USER, &Secret::new(PASSWORD))
            .await
            .expect("connects")
    }

    #[tokio::test]
    async fn select_reports_highestmodseq_or_none() {
        let imap = fake(3, &[]).await;
        let mut session = connect(&imap).await;
        let info = session.select("INBOX").await.expect("select");
        assert_eq!(info.highestmodseq, Some(3));

        imap.mailbox().set_nomodseq("INBOX", true).await;
        let info = session.select("INBOX").await.expect("select");
        assert_eq!(info.highestmodseq, None);

        let imap = fake(3, &[Quirk::NoCondstore]).await;
        let mut session = connect(&imap).await;
        assert!(!session.supports_condstore());
        let info = session.select("INBOX").await.expect("select");
        assert_eq!(info.highestmodseq, None);
    }

    #[tokio::test]
    async fn qresync_is_enabled_only_where_offered() {
        let imap = fake(1, &[]).await;
        let mut session = connect(&imap).await;
        assert!(session.supports_qresync() && session.supports_condstore());
        assert!(session.enable_qresync().await.expect("enable"));
        // Once per session.
        assert!(session.enable_qresync().await.expect("enable again"));
        let enables = imap
            .received_commands()
            .await
            .iter()
            .filter(|c| *c == "ENABLE")
            .count();
        assert_eq!(enables, 1);

        let imap = fake(1, &[Quirk::NoQresync]).await;
        let mut session = connect(&imap).await;
        assert!(!session.supports_qresync());
        assert!(session.supports_condstore());
        assert!(!session.enable_qresync().await.expect("not offered"));
        assert!(!imap.received_commands().await.iter().any(|c| c == "ENABLE"));
    }

    #[tokio::test]
    async fn select_qresync_needs_enable_and_sends_nothing_without_it() {
        let imap = fake(2, &[]).await;
        let mut session = connect(&imap).await;
        let params = QresyncParams {
            uidvalidity: 1,
            modseq: 1,
            known_uids: None,
        };
        let before = imap.received_commands().await.len();
        assert!(matches!(
            session.select_qresync("INBOX", params).await,
            Err(ImapError::InvalidInput)
        ));
        assert_eq!(imap.received_commands().await.len(), before);
    }

    #[tokio::test]
    async fn select_qresync_returns_vanished_and_changed_flags() {
        let imap = fake(10, &[]).await;
        let mailbox = imap.mailbox();
        let mut session = connect(&imap).await;
        let modseq = session
            .select("INBOX")
            .await
            .expect("select")
            .highestmodseq
            .expect("modseq");
        mailbox.add_flag("INBOX", 2, "\\Seen").await;
        mailbox.expunge("INBOX", 4).await;
        mailbox.expunge("INBOX", 5).await;
        // Outside the known UIDs below: not reported.
        mailbox.add_flag("INBOX", 9, "\\Flagged").await;

        assert!(session.enable_qresync().await.expect("enable"));
        let answer = session
            .select_qresync(
                "INBOX",
                QresyncParams {
                    uidvalidity: 1,
                    modseq,
                    known_uids: Some((1, 8)),
                },
            )
            .await
            .expect("select qresync");
        assert_eq!(answer.vanished, [(4, 4), (5, 5)]);
        assert_eq!(answer.changed.updates.len(), 1);
        let update = answer.changed.updates.first().expect("one update");
        assert_eq!(update.uid, 2);
        assert_eq!(update.flags, ["\\Seen"]);
        assert!(update.modseq.is_some_and(|m| m > modseq));
        assert_eq!(
            answer.info.highestmodseq,
            mailbox.highest_modseq("INBOX").await
        );

        // RFC 7162 §3.2.5.2: another UIDVALIDITY gets no changes.
        mailbox.set_uidvalidity(7);
        let answer = session
            .select_qresync(
                "INBOX",
                QresyncParams {
                    uidvalidity: 1,
                    modseq,
                    known_uids: None,
                },
            )
            .await
            .expect("select qresync");
        assert_eq!(answer.info.uidvalidity, 7);
        assert!(answer.vanished.is_empty() && answer.changed.updates.is_empty());
    }

    #[tokio::test]
    async fn uid_fetch_flags_with_and_without_changedsince() {
        let imap = fake(6, &[Quirk::NoQresync]).await;
        let mailbox = imap.mailbox();
        let mut session = connect(&imap).await;
        let modseq = session
            .select("INBOX")
            .await
            .expect("select")
            .highestmodseq
            .expect("modseq");
        mailbox.add_flag("INBOX", 3, "$Label").await;

        let changed = session
            .uid_fetch_flags(1, 6, Some(modseq))
            .await
            .expect("changed since");
        let uids: Vec<u32> = changed.updates.iter().map(|u| u.uid).collect();
        assert_eq!(uids, [3]);

        let all = session.uid_fetch_flags(2, 5, None).await.expect("all");
        let uids: Vec<u32> = all.updates.iter().map(|u| u.uid).collect();
        assert_eq!(uids, [2, 3, 4, 5]);
        assert!(all.skipped.is_empty());

        assert!(session
            .uid_fetch_flags(5, 2, None)
            .await
            .expect("empty range")
            .updates
            .is_empty());
    }

    /// What a server still owes for folder A when it closes it: A's expunge
    /// of UID 42, A's flag change on UID 9, and A's size (RFC 7162 §3.2.11).
    const A_PENDING: &str =
        "* VANISHED 42\r\n* 7 FETCH (UID 9 FLAGS (\\Seen) MODSEQ (90))\r\n* 3 EXISTS\r\n";

    /// Folders A (12 messages) and B (10). Each of `pending` is sent before
    /// `OK [CLOSED]` once, on the closing SELECTs in turn.
    async fn two_folders(pending: &[&str]) -> FakeImap {
        let mut builder = FakeImap::builder()
            .user(USER, PASSWORD)
            .folder("INBOX", raws(3))
            .folder("A", raws(12))
            .folder("B", raws(10));
        for lines in pending {
            builder = builder.fault(Fault::BeforeClosedOnce((*lines).to_string()));
        }
        builder.start().await.expect("fake imap starts")
    }

    /// #1624: A's VANISHED and FETCH sent before `OK [CLOSED]` never reach B,
    /// and A's EXISTS is not B's count; B's own changes after `[CLOSED]` are
    /// still applied.
    #[tokio::test]
    async fn select_qresync_ignores_the_old_folders_answers() {
        let imap = two_folders(&[A_PENDING]).await;
        let mailbox = imap.mailbox();
        let modseq = mailbox.highest_modseq("B").await.expect("modseq");
        let mut session = connect(&imap).await;
        assert!(session.enable_qresync().await.expect("enable"));
        // The first SELECT closes nothing, so the fault waits for the
        // QRESYNC one below.
        session.select("A").await.expect("select A");
        // B's own changes, reported after `[CLOSED]`.
        mailbox.add_flag("B", 2, "\\Flagged").await;
        mailbox.expunge("B", 7).await;
        let answer = session
            .select_qresync(
                "B",
                QresyncParams {
                    uidvalidity: 1,
                    modseq,
                    known_uids: None,
                },
            )
            .await
            .expect("select qresync");
        assert_eq!(answer.vanished, [(7, 7)], "only B's own expunge");
        assert!(
            !answer.changed.updates.iter().any(|u| u.uid == 9),
            "A's flag change is not B's: {:?}",
            answer.changed.updates
        );
        assert!(answer
            .changed
            .updates
            .iter()
            .any(|u| u.uid == 2 && u.flags == ["\\Flagged"]));
        assert_eq!(answer.info.exists, 9, "B's count, not A's 3");
    }

    /// #1624: `in_folder` from A to B and back reads each folder's own count,
    /// never the one owed for the folder it left: A's 3 on the way to B, and
    /// B's 1 on the way back to A.
    #[tokio::test]
    async fn in_folder_round_trip_reads_each_folders_own_count() {
        let imap = two_folders(&["* 3 EXISTS\r\n", "* 1 EXISTS\r\n"]).await;
        let mut session = connect(&imap).await;
        assert!(session.enable_qresync().await.expect("enable"));
        session.select("A").await.expect("select A");
        let in_b = session
            .in_folder::<_, ImapError>("B", async |_, info| Ok(info.exists))
            .await
            .expect("in B");
        assert_eq!(in_b, 10);
        assert_eq!(session.selected_folder(), Some("A"));
        assert_eq!(session.selected_info().expect("A selected").exists, 12);
    }

    /// #3193: B's QRESYNC answer holds `* VANISHED` lines, after `OK
    /// [CLOSED]`, read and unread. The SELECT still works, and the answer
    /// says one couldn't be read, so the caller compares UIDs. An unreadable
    /// line before `[CLOSED]` is A's, not B's, and is ignored as the rest of
    /// A's answers are. Before the fix each case failed with a parse error.
    #[tokio::test]
    async fn select_qresync_says_when_a_vanished_line_cant_be_read() {
        for (before, lines, unreadable) in [
            ("", "* VANISHED (EARLIER) 0\r\n", true),
            (
                "",
                "* VANISHED (EARLIER) 5\r\n* VANISHED (EARLIER) 7:0\r\n",
                true,
            ),
            ("* VANISHED 0\r\n", "", false),
        ] {
            let mut builder = FakeImap::builder()
                .user(USER, PASSWORD)
                .folder("A", raws(12))
                .folder("B", raws(10));
            if !before.is_empty() {
                builder = builder.fault(Fault::BeforeClosedOnce(before.to_string()));
            }
            if !lines.is_empty() {
                builder = builder.fault(Fault::QresyncSelectLinesOnce(lines.to_string()));
            }
            let imap = builder.start().await.expect("fake imap starts");
            let modseq = imap.mailbox().highest_modseq("B").await.expect("modseq");
            let mut session = connect(&imap).await;
            assert!(session.enable_qresync().await.expect("enable"));
            session.select("A").await.expect("select A");
            let answer = session
                .select_qresync(
                    "B",
                    QresyncParams {
                        uidvalidity: 1,
                        modseq,
                        known_uids: None,
                    },
                )
                .await
                .expect("select qresync");
            assert_eq!(
                answer.vanished_unreadable, unreadable,
                "{before:?} {lines:?}"
            );
            assert_eq!(answer.info.exists, 10, "{before:?} {lines:?}");
            assert!(!session.is_poisoned(), "{before:?} {lines:?}");
            session.noop().await.expect("the next command runs");
        }
    }
}
