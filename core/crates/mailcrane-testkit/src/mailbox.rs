use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use tokio::sync::{Mutex, Notify};

#[derive(Debug, Clone)]
pub struct Message {
    pub uid: u32,
    pub raw: Vec<u8>,
    /// IMAP flags, such as `\\Seen`.
    pub flags: Vec<String>,
    /// When set, the server sends an `ENVELOPE` that is not valid IMAP.
    pub corrupt_envelope: bool,
    /// When set, the server leaves `UID` out of its FETCH answers for this
    /// message, as a broken server can (#3219 review).
    pub uidless: bool,
    /// When set, the server answers `BODY[]` for this message with `NIL`,
    /// as a server that can't read it just then does (#2466).
    pub nil_body: bool,
    /// The message's mod-sequence (RFC 7162 §3.1): raised whenever it is
    /// delivered or its flags change.
    pub modseq: u64,
    /// Its `INTERNALDATE`, in seconds since 1970: when it reached the server.
    /// A `COPY` keeps it (RFC 3501 §6.4.7), and so does a `MOVE` (RFC 6851).
    pub internal_date: u64,
}

/// Now, in seconds since 1970: the internal date of a message delivered now.
pub(crate) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug)]
struct Folder {
    messages: Vec<Message>,
    next_uid: u32,
    /// `HIGHESTMODSEQ`: the largest mod-sequence handed out in the folder.
    highest_modseq: u64,
    /// Expunged UIDs with the mod-sequence of the expunge, for `VANISHED`.
    vanished: Vec<(u32, u64)>,
    /// When set, `SELECT` answers `NOMODSEQ` (RFC 7162 §3.1.2.2).
    nomodseq: bool,
}

impl Folder {
    fn new(raws: Vec<Vec<u8>>) -> Self {
        let messages: Vec<Message> = raws
            .into_iter()
            .enumerate()
            .map(|(index, raw)| {
                let n = u32::try_from(index).unwrap_or(u32::MAX).saturating_add(1);
                Message {
                    uid: n,
                    raw,
                    flags: Vec::new(),
                    corrupt_envelope: false,
                    uidless: false,
                    nil_body: false,
                    modseq: u64::from(n),
                    internal_date: unix_now(),
                }
            })
            .collect();
        let len = u32::try_from(messages.len()).unwrap_or(u32::MAX);
        Folder {
            messages,
            next_uid: len.saturating_add(1),
            highest_modseq: u64::from(len).max(1),
            vanished: Vec::new(),
            nomodseq: false,
        }
    }

    fn bump(&mut self) -> u64 {
        self.highest_modseq = self.highest_modseq.saturating_add(1);
        self.highest_modseq
    }
}

/// What changed in a folder since a mod-sequence (RFC 7162 §3.2.5).
#[derive(Debug, Clone, Default)]
pub struct Changes {
    /// Messages whose mod-sequence is higher, with their sequence numbers.
    pub changed: Vec<(usize, Message)>,
    /// UIDs expunged since then.
    pub vanished: Vec<u32>,
}

#[derive(Debug, Clone)]
pub struct Mailbox {
    inner: Arc<Mutex<MailboxInner>>,
    uidvalidity: Arc<AtomicU32>,
    pub notify: Arc<Notify>,
}

/// How an armed flags response is broken (#971, #1994).
#[derive(Debug)]
enum Spoil {
    /// The `FLAGS` item is broken; the `UID` item stays.
    KeepUid,
    /// The `UID` item is left out.
    DropUid,
    /// The whole line is replaced with this one (without its CRLF).
    Line(String),
}

#[derive(Debug)]
struct MailboxInner {
    folders: HashMap<String, Folder>,
    /// Armed by [`Mailbox::unreadable_flags_once`] and
    /// [`Mailbox::replace_flags_line_once`]: the UID, and how its response
    /// is broken.
    unreadable: Vec<(u32, Spoil)>,
    /// Set by [`Mailbox::report_uidnext`]: the `UIDNEXT` SELECT reports in
    /// place of the real one.
    reported_uidnext: Option<u32>,
    /// Folders whose new keywords the server keeps for the session only
    /// (#1112): no `\*` in PERMANENTFLAGS, and a keyword a connection stores
    /// is forgotten when that connection ends (RFC 9051 §7.1).
    session_only: Vec<String>,
    /// The keywords stored for a session only: (connection, folder, UID, keyword).
    session_keywords: Vec<(u64, String, u32, String)>,
    /// Whether forgetting a session's keywords bumps the messages' MODSEQ.
    bump_on_session_end: bool,
    /// Armed by [`Mailbox::refuse_next_keyword_store`].
    refuse_keyword_store: bool,
    /// Connections open now.
    live_connections: usize,
    /// A connection that drops without `LOGOUT` leaves its session half-open,
    /// keeping its session-only keywords until [`Mailbox::server_autologout`]
    /// (#1129, RFC 9051 §5.4). Off: a drop ends the session at once.
    half_open_on_drop: bool,
    /// Connections whose `LOGOUT` was answered: their session ended cleanly.
    logged_out: Vec<u64>,
    /// Connections dropped without `LOGOUT` whose session the server still holds.
    half_open: Vec<u64>,
    /// Folders renumbered on their own ([`Mailbox::set_folder_uidvalidity`]):
    /// their `UIDVALIDITY` in place of the mailbox-wide one.
    folder_uidvalidity: HashMap<String, u32>,
}

impl Mailbox {
    pub fn new(folders: &[(&str, Vec<Vec<u8>>)]) -> Self {
        let mut map = HashMap::new();
        for (name, raws) in folders {
            map.insert((*name).to_string(), Folder::new(raws.clone()));
        }
        Self {
            inner: Arc::new(Mutex::new(MailboxInner {
                folders: map,
                unreadable: Vec::new(),
                reported_uidnext: None,
                session_only: Vec::new(),
                session_keywords: Vec::new(),
                bump_on_session_end: false,
                refuse_keyword_store: false,
                live_connections: 0,
                half_open_on_drop: false,
                logged_out: Vec::new(),
                half_open: Vec::new(),
                folder_uidvalidity: HashMap::new(),
            })),
            uidvalidity: Arc::new(AtomicU32::new(1)),
            notify: Arc::new(Notify::new()),
        }
    }

    pub async fn deliver(&self, folder: &str, raw: Vec<u8>) {
        let mut inner = self.inner.lock().await;
        let target = inner
            .folders
            .entry(folder.to_string())
            .or_insert_with(|| Folder::new(Vec::new()));
        let uid = target.next_uid;
        target.next_uid = target.next_uid.saturating_add(1);
        let modseq = target.bump();
        target.messages.push(Message {
            uid,
            raw,
            flags: Vec::new(),
            corrupt_envelope: false,
            uidless: false,
            nil_body: false,
            modseq,
            internal_date: unix_now(),
        });
        drop(inner);
        self.notify.notify_waiters();
    }

    /// The folder's `UIDVALIDITY` (the same for every folder).
    pub fn uidvalidity(&self) -> u32 {
        self.uidvalidity.load(Ordering::SeqCst)
    }

    /// Changes `UIDVALIDITY`, as a server does when it renumbers UIDs.
    pub fn set_uidvalidity(&self, value: u32) {
        self.uidvalidity.store(value, Ordering::SeqCst);
    }

    /// `folder`'s `UIDVALIDITY`: its own if [`Self::set_folder_uidvalidity`]
    /// set one, or else the mailbox-wide [`Self::uidvalidity`].
    pub async fn folder_uidvalidity(&self, folder: &str) -> u32 {
        let own = self
            .inner
            .lock()
            .await
            .folder_uidvalidity
            .get(folder)
            .copied();
        own.unwrap_or_else(|| self.uidvalidity())
    }

    /// Changes `folder`'s `UIDVALIDITY` alone, as a server does when it
    /// renumbers one folder's UIDs (#3167). The other folders keep theirs.
    pub async fn set_folder_uidvalidity(&self, folder: &str, value: u32) {
        self.inner
            .lock()
            .await
            .folder_uidvalidity
            .insert(folder.to_string(), value);
    }

    /// The UID the next delivered message gets, or 1 for an unknown folder.
    pub async fn uidnext(&self, folder: &str) -> u32 {
        let inner = self.inner.lock().await;
        inner.folders.get(folder).map_or(1, |f| f.next_uid)
    }

    /// Makes SELECT report `UIDNEXT` as `value` (or the real one again for
    /// `None`), as a buggy server does (#1993). The UID the next delivered
    /// message gets is unchanged.
    pub async fn report_uidnext(&self, value: Option<u32>) {
        self.inner.lock().await.reported_uidnext = value;
    }

    /// The `UIDNEXT` SELECT reports: the one set by [`Self::report_uidnext`],
    /// or the real one.
    pub(crate) async fn selected_uidnext(&self, folder: &str) -> u32 {
        let inner = self.inner.lock().await;
        inner
            .reported_uidnext
            .unwrap_or_else(|| inner.folders.get(folder).map_or(1, |f| f.next_uid))
    }

    /// Raises the UID the next delivered message gets, as a server whose
    /// folder had a long run of expunged UIDs does. Never lowers it.
    pub async fn set_uidnext(&self, folder: &str, value: u32) {
        let mut inner = self.inner.lock().await;
        if let Some(f) = inner.folders.get_mut(folder) {
            f.next_uid = f.next_uid.max(value);
        }
    }

    /// The folder's `HIGHESTMODSEQ`, or `None` if it answers `NOMODSEQ` or
    /// does not exist.
    pub async fn highest_modseq(&self, folder: &str) -> Option<u64> {
        let inner = self.inner.lock().await;
        inner
            .folders
            .get(folder)
            .filter(|f| !f.nomodseq)
            .map(|f| f.highest_modseq)
    }

    /// Replaces the folder's messages and numbers them from 1 again.
    pub async fn replace_folder(&self, folder: &str, raws: Vec<Vec<u8>>) {
        let mut inner = self.inner.lock().await;
        inner.folders.insert(folder.to_string(), Folder::new(raws));
    }

    /// Makes the server send an invalid `ENVELOPE` for this message.
    pub async fn corrupt_envelope(&self, folder: &str, uid: u32) {
        let mut inner = self.inner.lock().await;
        if let Some(message) = inner
            .folders
            .get_mut(folder)
            .and_then(|f| f.messages.iter_mut().find(|m| m.uid == uid))
        {
            message.corrupt_envelope = true;
        }
    }

    /// Makes the server leave `UID` out of its FETCH answers for this
    /// message (`on` true), or put it back (`on` false).
    pub async fn set_uidless(&self, folder: &str, uid: u32, on: bool) {
        let mut inner = self.inner.lock().await;
        if let Some(message) = inner
            .folders
            .get_mut(folder)
            .and_then(|f| f.messages.iter_mut().find(|m| m.uid == uid))
        {
            message.uidless = on;
        }
    }

    /// Undoes `corrupt_envelope`: the server answers this message properly.
    pub async fn repair_envelope(&self, folder: &str, uid: u32) {
        let mut inner = self.inner.lock().await;
        if let Some(message) = inner
            .folders
            .get_mut(folder)
            .and_then(|f| f.messages.iter_mut().find(|m| m.uid == uid))
        {
            message.corrupt_envelope = false;
        }
    }

    /// Makes the server answer `BODY[]` for this message with `NIL`
    /// (`nil` true), or with the message again (`nil` false; #2466).
    pub async fn set_nil_body(&self, folder: &str, uid: u32, nil: bool) {
        let mut inner = self.inner.lock().await;
        if let Some(message) = inner
            .folders
            .get_mut(folder)
            .and_then(|f| f.messages.iter_mut().find(|m| m.uid == uid))
        {
            message.nil_body = nil;
        }
    }

    /// The flags of a message, or `None` if it does not exist.
    pub async fn flags(&self, folder: &str, uid: u32) -> Option<Vec<String>> {
        let inner = self.inner.lock().await;
        inner
            .folders
            .get(folder)?
            .messages
            .iter()
            .find(|m| m.uid == uid)
            .map(|m| m.flags.clone())
    }

    /// Adds a flag to a message, as another client or a `\Seen`-setting
    /// fetch would. Raises its mod-sequence if anything changed.
    pub async fn add_flag(&self, folder: &str, uid: u32, flag: &str) {
        self.change_flags(folder, uid, |flags| {
            if flags.iter().any(|f| f == flag) {
                false
            } else {
                flags.push(flag.to_string());
                true
            }
        })
        .await;
    }

    /// Removes a flag from a message, as another client would. Raises its
    /// mod-sequence if anything changed.
    pub async fn remove_flag(&self, folder: &str, uid: u32, flag: &str) {
        self.change_flags(folder, uid, |flags| {
            let before = flags.len();
            flags.retain(|f| f != flag);
            flags.len() != before
        })
        .await;
    }

    async fn change_flags(
        &self,
        folder: &str,
        uid: u32,
        change: impl FnOnce(&mut Vec<String>) -> bool,
    ) {
        let mut inner = self.inner.lock().await;
        let Some(target) = inner.folders.get_mut(folder) else {
            return;
        };
        let next = target.highest_modseq.saturating_add(1);
        let Some(message) = target.messages.iter_mut().find(|m| m.uid == uid) else {
            return;
        };
        if change(&mut message.flags) {
            message.modseq = next;
            target.highest_modseq = next;
            drop(inner);
            self.notify.notify_waiters();
        }
    }

    /// Expunges a message, as another client would, remembering it for
    /// `VANISHED`.
    pub async fn expunge(&self, folder: &str, uid: u32) {
        let mut inner = self.inner.lock().await;
        let Some(target) = inner.folders.get_mut(folder) else {
            return;
        };
        if target.messages.iter().any(|m| m.uid == uid) {
            target.messages.retain(|m| m.uid != uid);
            let modseq = target.bump();
            target.vanished.push((uid, modseq));
            drop(inner);
            self.notify.notify_waiters();
        }
    }

    /// Makes `SELECT` answer `NOMODSEQ` for the folder (or stop doing so).
    pub async fn set_nomodseq(&self, folder: &str, nomodseq: bool) {
        let mut inner = self.inner.lock().await;
        if let Some(target) = inner.folders.get_mut(folder) {
            target.nomodseq = nomodseq;
        }
    }

    /// The next `FETCH` response that carries `uid`'s flags (a `UID FETCH`
    /// or a QRESYNC `SELECT`) can't be read, once (#971). With `keep_uid`,
    /// its `FLAGS` item is broken, so the client knows which message it lost
    /// (`FetchMalformed { uid: Some(uid) }`); without, the `UID` item is left
    /// out, so it could be any message (a `None` skip). The server's state is
    /// unchanged.
    pub async fn unreadable_flags_once(&self, uid: u32, keep_uid: bool) {
        let spoil = if keep_uid {
            Spoil::KeepUid
        } else {
            Spoil::DropUid
        };
        self.inner.lock().await.unreadable.push((uid, spoil));
    }

    /// The next `FETCH` response that carries `uid`'s flags, as for
    /// [`Self::unreadable_flags_once`], is replaced whole with `line` (given
    /// without its CRLF), once (#1994). The server's state is unchanged.
    pub async fn replace_flags_line_once(&self, uid: u32, line: &str) {
        self.inner
            .lock()
            .await
            .unreadable
            .push((uid, Spoil::Line(line.to_string())));
    }

    /// Forgets every armed [`Self::unreadable_flags_once`] that hasn't fired.
    pub async fn disarm_unreadable(&self) {
        self.inner.lock().await.unreadable.clear();
    }

    /// Applies an armed [`Self::unreadable_flags_once`] or
    /// [`Self::replace_flags_line_once`] to a reply about to be written: the
    /// first line with that UID's flags is broken, and the arm is used up.
    pub(crate) async fn spoil_flags(&self, reply: Vec<u8>) -> Vec<u8> {
        let mut inner = self.inner.lock().await;
        if inner.unreadable.is_empty() {
            return reply;
        }
        let Ok(mut text) = String::from_utf8(reply.clone()) else {
            return reply;
        };
        let mut used = Vec::new();
        for (i, (uid, spoil)) in inner.unreadable.iter().enumerate() {
            let needle = format!("FETCH (UID {uid} FLAGS (");
            // Only a flags reply (a flag fetch or a QRESYNC change), never one carrying
            // headers or a body, and never a line already broken (#1052 review).
            let found = text.match_indices(&needle).map(|(at, _)| at).find(|&at| {
                let line_end = text[at..].find('\n').map_or(text.len(), |n| at + n);
                let line = &text[at..line_end];
                !line.contains("FLAGS ((")
                    && !["BODY", "ENVELOPE", "RFC822", "INTERNALDATE"]
                        .iter()
                        .any(|item| line.contains(item))
            });
            if let Some(at) = found {
                match spoil {
                    Spoil::KeepUid => text.replace_range(
                        at..at + needle.len(),
                        &format!("FETCH (UID {uid} FLAGS (("),
                    ),
                    Spoil::DropUid => {
                        text.replace_range(at..at + needle.len(), "FETCH (FLAGS (");
                    }
                    Spoil::Line(line) => {
                        let start = text[..at].rfind('\n').map_or(0, |n| n + 1);
                        let end = text[at..].find("\r\n").map_or(text.len(), |n| at + n);
                        text.replace_range(start..end, line);
                    }
                }
                used.push(i);
            }
        }
        for i in used.into_iter().rev() {
            inner.unreadable.remove(i);
        }
        text.into_bytes()
    }

    /// Forgets every mod-sequence, as a server that lost its database
    /// would: `HIGHESTMODSEQ` goes back to 1 and the expunge history is
    /// gone. UIDs and flags are kept.
    pub async fn reset_modseq(&self, folder: &str) {
        let mut inner = self.inner.lock().await;
        if let Some(target) = inner.folders.get_mut(folder) {
            for message in &mut target.messages {
                message.modseq = 1;
            }
            target.highest_modseq = 1;
            target.vanished.clear();
        }
    }

    /// What changed since `modseq`, limited to UIDs `known` accepts.
    pub async fn changes_since(
        &self,
        folder: &str,
        modseq: u64,
        known: impl Fn(u32) -> bool,
    ) -> Changes {
        let inner = self.inner.lock().await;
        let Some(target) = inner.folders.get(folder) else {
            return Changes::default();
        };
        Changes {
            changed: target
                .messages
                .iter()
                .enumerate()
                .filter(|(_, m)| m.modseq > modseq && known(m.uid))
                .map(|(i, m)| (i + 1, m.clone()))
                .collect(),
            vanished: target
                .vanished
                .iter()
                .filter(|(uid, m)| *m > modseq && known(*uid))
                .map(|(uid, _)| *uid)
                .collect(),
        }
    }

    /// Makes `folder` keep new keywords for the session only (#1112): no `\*`
    /// in its PERMANENTFLAGS, and a keyword a connection stores there is
    /// forgotten when that connection logs out or drops (RFC 9051 §7.1).
    pub async fn set_session_only(&self, folder: &str, on: bool) {
        let mut inner = self.inner.lock().await;
        inner.session_only.retain(|f| f != folder);
        if on {
            inner.session_only.push(folder.to_string());
        }
    }

    /// Whether `folder` keeps new keywords for the session only.
    pub async fn is_session_only(&self, folder: &str) -> bool {
        self.inner
            .lock()
            .await
            .session_only
            .iter()
            .any(|f| f == folder)
    }

    /// Whether forgetting a session's keywords bumps the messages' MODSEQ. Off
    /// by default: a keyword never stored for good doesn't "change".
    pub async fn set_bump_modseq_on_session_end(&self, on: bool) {
        self.inner.lock().await.bump_on_session_end = on;
    }

    /// The next `UID STORE +FLAGS ($labelN)` is answered `NO` and not carried out.
    pub async fn refuse_next_keyword_store(&self) {
        self.inner.lock().await.refuse_keyword_store = true;
    }

    /// Takes back an armed refusal that no STORE used: true if it was still armed.
    pub async fn take_keyword_refusal(&self) -> bool {
        std::mem::take(&mut self.inner.lock().await.refuse_keyword_store)
    }

    /// The flags `folder`'s message `uid` holds for good: its flags without
    /// the keywords a connection stored for its session only (#1112).
    pub async fn permanent_flags(&self, folder: &str, uid: u32) -> Vec<String> {
        let inner = self.inner.lock().await;
        let Some(message) = inner
            .folders
            .get(folder)
            .and_then(|f| f.messages.iter().find(|m| m.uid == uid))
        else {
            return Vec::new();
        };
        message
            .flags
            .iter()
            .filter(|flag| {
                !inner
                    .session_keywords
                    .iter()
                    .any(|(_, f, u, k)| f == folder && *u == uid && k.eq_ignore_ascii_case(flag))
            })
            .cloned()
            .collect()
    }

    /// How many connections are open now.
    pub async fn live_connections(&self) -> usize {
        self.inner.lock().await.live_connections
    }

    pub(crate) async fn connection_opened(&self) {
        let mut inner = self.inner.lock().await;
        inner.live_connections = inner.live_connections.saturating_add(1);
    }

    /// A connection opened here logged in as another user, whose mailbox
    /// counts it from now on (#1403).
    pub(crate) async fn connection_moved_away(&self) {
        let mut inner = self.inner.lock().await;
        inner.live_connections = inner.live_connections.saturating_sub(1);
    }

    /// Adds `flag` for connection `conn`'s session only, to the messages of
    /// `folder` that `selected` picks and don't have it (#1112).
    pub(crate) async fn store_session_keyword(
        &self,
        conn: u64,
        folder: &str,
        selected: impl Fn(u32) -> bool,
        flag: &str,
    ) {
        let mut inner = self.inner.lock().await;
        let Some(target) = inner.folders.get_mut(folder) else {
            return;
        };
        let mut highest = target.highest_modseq;
        let mut added = Vec::new();
        let mut shared = Vec::new();
        for message in target.messages.iter_mut().filter(|m| selected(m.uid)) {
            if message.flags.iter().any(|f| f.eq_ignore_ascii_case(flag)) {
                shared.push(message.uid);
                continue;
            }
            message.flags.push(flag.to_string());
            highest = highest.saturating_add(1);
            message.modseq = highest;
            added.push(message.uid);
        }
        target.highest_modseq = highest;
        // Already there: held for good (no session holds it), or by other sessions too, and
        // then this one holds it as well, so it stays until the last of them ends (#1129).
        let held = |inner: &MailboxInner, uid: u32| {
            inner
                .session_keywords
                .iter()
                .any(|(_, f, u, k)| f == folder && *u == uid && k.eq_ignore_ascii_case(flag))
        };
        let shared: Vec<u32> = shared
            .into_iter()
            .filter(|uid| held(&inner, *uid))
            .collect();
        for uid in added.into_iter().chain(shared) {
            if !inner.session_keywords.iter().any(|(c, f, u, k)| {
                *c == conn && f == folder && *u == uid && k.eq_ignore_ascii_case(flag)
            }) {
                inner
                    .session_keywords
                    .push((conn, folder.to_string(), uid, flag.to_string()));
            }
        }
    }

    /// Connections that drop without `LOGOUT` leave their session half-open until
    /// [`Mailbox::server_autologout`] (#1129).
    pub async fn set_half_open_on_drop(&self, on: bool) {
        self.inner.lock().await.half_open_on_drop = on;
    }

    /// Sessions the server still holds for connections that dropped without `LOGOUT`.
    pub async fn half_open_sessions(&self) -> usize {
        self.inner.lock().await.half_open.len()
    }

    /// The server's autologout timer fires for every half-open session: their
    /// session-only keywords are forgotten (#1129, RFC 9051 §5.4).
    pub async fn server_autologout(&self) {
        let ending = std::mem::take(&mut self.inner.lock().await.half_open);
        for conn in ending {
            self.forget_session(conn).await;
        }
    }

    /// Connection `conn`'s `LOGOUT` was answered: its session ends cleanly.
    pub(crate) async fn connection_logged_out(&self, conn: u64) {
        self.inner.lock().await.logged_out.push(conn);
    }

    /// Connection `conn` ended: the keywords it stored for the session only
    /// are forgotten (#1112).
    pub(crate) async fn end_session(&self, conn: u64) {
        {
            let mut inner = self.inner.lock().await;
            inner.live_connections = inner.live_connections.saturating_sub(1);
            if inner.half_open_on_drop && !inner.logged_out.contains(&conn) {
                inner.half_open.push(conn);
                return;
            }
        }
        self.forget_session(conn).await;
    }

    /// The server ends `conn`'s session: the keywords it alone held for the session are
    /// forgotten; one another session still holds stays (#1129).
    async fn forget_session(&self, conn: u64) {
        let mut inner = self.inner.lock().await;
        let bump = inner.bump_on_session_end;
        let (ending, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut inner.session_keywords)
            .into_iter()
            .partition(|(c, ..)| *c == conn);
        inner.session_keywords = kept;
        for (_, folder, uid, flag) in ending {
            let still_held = inner
                .session_keywords
                .iter()
                .any(|(_, f, u, k)| *f == folder && *u == uid && k.eq_ignore_ascii_case(&flag));
            if still_held {
                continue;
            }
            let Some(target) = inner.folders.get_mut(&folder) else {
                continue;
            };
            let mut highest = target.highest_modseq;
            if let Some(message) = target.messages.iter_mut().find(|m| m.uid == uid) {
                message.flags.retain(|f| !f.eq_ignore_ascii_case(&flag));
                if bump {
                    highest = highest.saturating_add(1);
                    message.modseq = highest;
                }
            }
            target.highest_modseq = highest;
        }
        drop(inner);
        self.notify.notify_waiters();
    }

    /// Adds (`add`) or removes `flag` on every message of `folder` whose UID
    /// `selected` accepts, raising mod-sequences of messages that changed.
    /// Returns false if the folder doesn't exist.
    pub async fn store_flag(
        &self,
        folder: &str,
        selected: impl Fn(u32) -> bool,
        flag: &str,
        add: bool,
    ) -> bool {
        let mut inner = self.inner.lock().await;
        let Some(target) = inner.folders.get_mut(folder) else {
            return false;
        };
        let mut highest = target.highest_modseq;
        let mut touched = Vec::new();
        for message in target.messages.iter_mut().filter(|m| selected(m.uid)) {
            touched.push(message.uid);
            let has = message.flags.iter().any(|f| f.eq_ignore_ascii_case(flag));
            if add && !has {
                message.flags.push(flag.to_string());
            } else if !add && has {
                message.flags.retain(|f| !f.eq_ignore_ascii_case(flag));
            } else {
                continue;
            }
            highest = highest.saturating_add(1);
            message.modseq = highest;
        }
        target.highest_modseq = highest;
        // Stored or removed for good now: no longer the session's (#1112).
        inner.session_keywords.retain(|(_, f, uid, k)| {
            !(f == folder && touched.contains(uid) && k.eq_ignore_ascii_case(flag))
        });
        true
    }

    /// Copies the messages of `from` whose UID `selected` accepts to `to`,
    /// with new UIDs and the same flags, as `COPY` does. Returns false (and
    /// copies nothing) if either folder doesn't exist.
    pub async fn copy(&self, from: &str, selected: impl Fn(u32) -> bool, to: &str) -> bool {
        let mut inner = self.inner.lock().await;
        if !inner.folders.contains_key(to) {
            return false;
        }
        let Some(source) = inner.folders.get(from) else {
            return false;
        };
        let picked: Vec<Message> = source
            .messages
            .iter()
            .filter(|m| selected(m.uid))
            .cloned()
            .collect();
        let Some(target) = inner.folders.get_mut(to) else {
            return false;
        };
        for mut message in picked {
            message.uid = target.next_uid;
            target.next_uid = target.next_uid.saturating_add(1);
            message.modseq = target.bump();
            target.messages.push(message);
        }
        drop(inner);
        self.notify.notify_waiters();
        true
    }

    /// Removes the messages of `folder` that have `\Deleted` and whose UID
    /// `selected` accepts, remembering them for `VANISHED`. Returns the
    /// removed UIDs.
    pub async fn expunge_deleted(&self, folder: &str, selected: impl Fn(u32) -> bool) -> Vec<u32> {
        let mut inner = self.inner.lock().await;
        let Some(target) = inner.folders.get_mut(folder) else {
            return Vec::new();
        };
        let gone: Vec<u32> = target
            .messages
            .iter()
            .filter(|m| {
                selected(m.uid) && m.flags.iter().any(|f| f.eq_ignore_ascii_case("\\Deleted"))
            })
            .map(|m| m.uid)
            .collect();
        target.messages.retain(|m| !gone.contains(&m.uid));
        for uid in &gone {
            let modseq = target.bump();
            target.vanished.push((*uid, modseq));
        }
        gone
    }

    /// Moves messages from `from` to `to`, as `MOVE` does: a copy, then an
    /// expunge of the originals. Returns false if either folder doesn't exist.
    pub async fn move_messages(
        &self,
        from: &str,
        selected: impl Fn(u32) -> bool + Copy,
        to: &str,
    ) -> bool {
        if !self.copy(from, selected, to).await {
            return false;
        }
        let mut inner = self.inner.lock().await;
        if let Some(source) = inner.folders.get_mut(from) {
            let gone: Vec<u32> = source
                .messages
                .iter()
                .filter(|m| selected(m.uid))
                .map(|m| m.uid)
                .collect();
            source.messages.retain(|m| !gone.contains(&m.uid));
            for uid in gone {
                let modseq = source.bump();
                source.vanished.push((uid, modseq));
            }
        }
        true
    }

    /// Appends a message with `flags` to an existing folder, as `APPEND`
    /// does. Returns its UID, or `None` if the folder doesn't exist.
    pub async fn append(&self, folder: &str, raw: Vec<u8>, flags: Vec<String>) -> Option<u32> {
        self.append_dated(folder, raw, flags, None).await
    }

    /// [`Mailbox::append`] with the internal date the client gave (RFC 9051
    /// §6.3.12), or now without one.
    pub async fn append_dated(
        &self,
        folder: &str,
        raw: Vec<u8>,
        flags: Vec<String>,
        internal_date: Option<u64>,
    ) -> Option<u32> {
        let mut inner = self.inner.lock().await;
        let target = inner.folders.get_mut(folder)?;
        let uid = target.next_uid;
        target.next_uid = target.next_uid.saturating_add(1);
        let modseq = target.bump();
        target.messages.push(Message {
            uid,
            raw,
            flags,
            corrupt_envelope: false,
            uidless: false,
            nil_body: false,
            modseq,
            internal_date: internal_date.unwrap_or_else(unix_now),
        });
        drop(inner);
        self.notify.notify_waiters();
        Some(uid)
    }

    /// Creates an empty folder if it doesn't exist.
    pub async fn create_folder(&self, folder: &str) {
        let mut inner = self.inner.lock().await;
        inner
            .folders
            .entry(folder.to_string())
            .or_insert_with(|| Folder::new(Vec::new()));
    }

    /// Renames a folder and every folder under it (`old/…`), keeping their
    /// messages (RFC 9051 §6.3.6). Returns whether `old` existed.
    pub async fn rename_folder(&self, old: &str, new: &str) -> bool {
        self.rename_folder_with(old, new, '/').await
    }

    /// [`Mailbox::rename_folder`] with folders under `old` separated by
    /// `delimiter`.
    pub async fn rename_folder_with(&self, old: &str, new: &str, delimiter: char) -> bool {
        let mut inner = self.inner.lock().await;
        if !inner.folders.contains_key(old) {
            return false;
        }
        let prefix = format!("{old}{delimiter}");
        let names: Vec<String> = inner
            .folders
            .keys()
            .filter(|n| *n == old || n.starts_with(&prefix))
            .cloned()
            .collect();
        for name in names {
            if let Some(folder) = inner.folders.remove(&name) {
                let renamed = format!("{new}{}", &name[old.len()..]);
                inner.folders.insert(renamed, folder);
            }
        }
        true
    }

    /// Deletes a folder and its messages, as another client would.
    pub async fn delete_folder(&self, folder: &str) {
        let mut inner = self.inner.lock().await;
        inner.folders.remove(folder);
    }

    pub async fn messages(&self, folder: &str) -> Vec<Message> {
        let inner = self.inner.lock().await;
        inner
            .folders
            .get(folder)
            .map(|folder| folder.messages.clone())
            .unwrap_or_default()
    }

    /// Names of all folders, sorted.
    pub async fn folder_names(&self) -> Vec<String> {
        let inner = self.inner.lock().await;
        let mut names: Vec<String> = inner.folders.keys().cloned().collect();
        names.sort();
        names
    }

    pub async fn exists(&self, folder: &str) -> usize {
        self.messages(folder).await.len()
    }
}
