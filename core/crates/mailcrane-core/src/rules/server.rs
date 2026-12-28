//! Server-side rules through ManageSieve (M4-23, ADR 0004).
//!
//! Mailcrane keeps one script named [`SCRIPT_NAME`] on the account's
//! ManageSieve server, compiled from the account's enabled rules, so they
//! run when the phone is off. A rule the server can't express stays on the
//! device. Mailcrane never overwrites, deletes or deactivates another
//! script: if another one is active, the rules stay local until the user
//! explicitly asks to switch ([`Store::request_server_rules_switch`]).
//!
//! While the script is active, rules in it are not applied again locally
//! ([`on_server`]); a rule edited since the last upload runs locally until
//! the new script is up. A failed upload leaves the server's old script in
//! place and changes nothing locally.
//!
//! The account's blocked senders (#3017) go first in the script, in groups
//! of [`script::BLOCK_GROUP`]: a match is filed into the Trash and stops
//! there. They are no rows in the user's rules. The device still bins a
//! blocked sender's mail it finds in the inbox, which got there before the
//! upload; [`blocked_on_server`] tells whether the server holds the current
//! list.

use crate::account::autoconfig::dns::{parse_srv, RecordType};
use crate::account::autoconfig::mx::{held_by, site};
use crate::account::autoconfig::DnsResolver;
pub use mailcrane_sieve::script::Extensions;
use mailcrane_sieve::script::{self, Field, Flag, Moving, ScriptRule, Test};
pub use mailcrane_sieve::{Secret, SieveError};
use mailcrane_sieve::{Session, SieveConfig, DEFAULT_PORT};
use mailcrane_store::{
    AccountId, BlockKind, FolderRole, NewRule, RuleAction, RuleCondition, RuleId, ServerRules,
    ServerRulesState, Store, StoreError,
};
use std::collections::{HashMap, HashSet};

/// The only script Mailcrane writes.
pub const SCRIPT_NAME: &str = "mailcrane";

/// Most rules put in the script; later ones stay on the device.
pub const MAX_SERVER_RULES: usize = 200;

/// How long "no ManageSieve server" is believed before checking again.
pub const RECHECK_UNAVAILABLE_SECS: i64 = 3 * 86_400;
/// How often an account with a server is checked again (another client may
/// have changed the active script).
pub const RECHECK_SECS: i64 = 86_400;
/// After a failed attempt, how long until changed rules are tried again.
pub const RETRY_SECS: i64 = 15 * 60;

/// Which rules go to the server, for one account.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// In order, with each compiled rule's fingerprint.
    pub server: Vec<(RuleId, ScriptRule, String)>,
    /// Enabled rules that stay on the device.
    pub device: Vec<RuleId>,
    /// The block list (#3017), put before the rules; empty when it stays
    /// on the device (no Trash, no `fileinto`, or no room in the script).
    pub blocked: Vec<script::Blocked>,
    /// The Trash folder's name, for the block list.
    pub trash: String,
}

impl Plan {
    /// The script for the server rules.
    pub fn script(&self, ext: &Extensions) -> Result<String, script::ScriptError> {
        let rules: Vec<ScriptRule> = self.server.iter().map(|(_, r, _)| r.clone()).collect();
        script::compile_with_blocked(&self.blocked, &self.trash, &rules, ext)
    }

    fn fingerprints(&self) -> Vec<(RuleId, String)> {
        self.server
            .iter()
            .map(|(id, _, f)| (*id, f.clone()))
            .collect()
    }
}

/// FNV-1a, 64 bits, as hex: a change detector, not a security measure.
fn fnv(text: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// The account's folder names for `fileinto`: the full name, decoded to
/// UTF-8 (RFC 5228 §4.1 takes UTF-8; the server converts).
struct Folders {
    names: HashMap<i64, String>,
    archive: Option<String>,
    trash: Option<String>,
    /// A Trash folder exists but can't be named in Sieve (#3192): a delete
    /// rule then stays on the device rather than becoming `discard`.
    trash_unusable: bool,
    /// Virtual folders (#390), such as Starred: a rule's move into one is
    /// skipped, here as on the device.
    virtual_ids: HashSet<i64>,
}

impl Folders {
    fn load(store: &Store, account: AccountId) -> Result<Self, StoreError> {
        let mut names = HashMap::new();
        let mut archive = None;
        let mut trash = None;
        let mut trash_unusable = false;
        let mut virtual_ids = HashSet::new();
        for f in store.list_folders(account)? {
            // A virtual folder (#390) takes no moves: a rule's move into one
            // is dropped, as the device skips it.
            if f.details.virtual_role.is_some() {
                virtual_ids.insert(f.id.0);
                continue;
            }
            if !f.details.selectable {
                continue;
            }
            // A name that isn't valid modified UTF-7 (RFC 3501 §5.1.3) has no
            // UTF-8 form, and the raw one would be encoded again by the server
            // (RFC 5228 §2.7.2: `Caf&` becomes `Caf&-`, another folder), so the
            // folder gets no `fileinto` and its rules stay on the device (#3192).
            let name = match mailcrane_imap::mutf7::decode(&f.details.remote_name) {
                Ok(name) if !name.chars().any(char::is_control) => name,
                Ok(_) | Err(_) => {
                    tracing::warn!(
                        role = ?f.details.role,
                        "a folder name Sieve can't take: its rules stay on the device"
                    );
                    if f.details.role == Some(FolderRole::Trash) {
                        trash_unusable = true;
                    }
                    continue;
                }
            };
            match f.details.role {
                Some(FolderRole::Archive) => archive = Some(name.clone()),
                Some(FolderRole::Trash) => trash = Some(name.clone()),
                _ => {}
            }
            names.insert(f.id.0, name);
        }
        Ok(Self {
            names,
            archive,
            trash,
            trash_unusable,
            virtual_ids,
        })
    }
}

/// The rule as Sieve, or `None` if only the device can run it.
fn to_script_rule(rule: &NewRule, folders: &Folders) -> Option<ScriptRule> {
    let mut tests = Vec::with_capacity(rule.conditions.len());
    for c in &rule.conditions {
        let (field, text) = match c {
            RuleCondition::From(t) => (Field::From, t),
            RuleCondition::ToCc(t) => (Field::ToCc, t),
            RuleCondition::Subject(t) => (Field::Subject, t),
            RuleCondition::ListId(t) => (Field::ListId, t),
            RuleCondition::FromAddress(t) => (Field::FromAddress, t),
            RuleCondition::FromDomain(t) => (Field::FromDomain, t),
            // Needs the MIME structure, or only applies to existing mail.
            RuleCondition::HasAttachment | RuleCondition::OlderThanDays(_) => return None,
        };
        tests.push(Test {
            field,
            text: text.clone(),
        });
    }
    let mut flags = Vec::new();
    let mut moving: Option<Moving> = None;
    for a in &rule.actions {
        match a {
            RuleAction::MarkRead => flags.push(Flag::Seen),
            RuleAction::Flag => flags.push(Flag::Flagged),
            // A rule saved before #390 can move into a virtual folder: the
            // device skips that move, and it doesn't take the first-move slot.
            RuleAction::Move(f) if folders.virtual_ids.contains(&f.0) => {}
            // The first moving action wins, as locally.
            _ if moving.is_some() => {}
            RuleAction::Move(f) => {
                moving = Some(Moving::FileInto(folders.names.get(&f.0)?.clone()))
            }
            RuleAction::Archive => moving = Some(Moving::FileInto(folders.archive.clone()?)),
            // Locally: to Trash, or deleted for good when there is none. A
            // Trash folder Sieve can't name is not "none" (#3192).
            RuleAction::Delete => {
                moving = Some(match &folders.trash {
                    Some(t) => Moving::FileInto(t.clone()),
                    None if folders.trash_unusable => return None,
                    None => Moving::Discard,
                });
            }
        }
    }
    Some(ScriptRule {
        match_all: rule.match_all,
        tests,
        flags,
        moving,
        stop: rule.stop_processing,
    })
}

/// Whether `r` has a List-Id test, which the app wrote differently before
/// #1366.
fn has_list_id(r: &ScriptRule) -> bool {
    r.tests.iter().any(|t| t.field == Field::ListId)
}

/// What a deployed rule is known by. A List-Id rule's also holds its
/// compiled test: the server runs the old one until the new script is up,
/// so meanwhile the device runs the rule. A rule after a List-Id rule that
/// stops processing or moves mail also holds those rules' compiled
/// conditions (`list_id_guards`), since the old script guards it with the
/// old test, through `stop` or the elsif chain of moving rules: a new List-Id
/// test sends it to the device too, so the earlier rule's stop still holds
/// (#1734 review). Other rules keep the fingerprint they had, so an update
/// doesn't move them all back to the device until the next upload.
fn fingerprint(r: &ScriptRule, ext: &Extensions, list_id_guards: &str) -> String {
    if has_list_id(r) || !list_id_guards.is_empty() {
        fnv(&format!("{r:?} {}{list_id_guards}", r.sieve_condition(ext)))
    } else {
        fnv(&format!("{r:?}"))
    }
}

/// Decides, for `account`'s enabled rules in order, which go to the server.
///
/// A rule stays on the device if the server can't express it. After a
/// device rule that moves mail or stops processing, every later rule stays
/// on the device too, so the order the rules run in still holds.
pub fn plan(store: &Store, account: AccountId, ext: &Extensions) -> Result<Plan, StoreError> {
    let mut folders = Folders::load(store, account)?;
    let rules = store.list_rules(Some(account))?;
    // A rule for every account can move into another account's virtual
    // folder: decided by id, as the device does (`rules::is_virtual`).
    for rule in rules.iter().filter(|r| r.rule.enabled) {
        for action in &rule.rule.actions {
            if let RuleAction::Move(to) = action {
                if crate::rules::is_virtual(store, *to)? {
                    folders.virtual_ids.insert(to.0);
                }
            }
        }
    }
    let mut plan = Plan::default();
    let mut rest_local = false;
    // The compiled conditions of the List-Id rules so far that stop or move.
    let mut list_id_guards = String::new();
    for rule in rules {
        if !rule.rule.enabled || rule.rule.conditions.is_empty() || rule.rule.actions.is_empty() {
            continue;
        }
        let compiled = if rest_local || plan.server.len() >= MAX_SERVER_RULES {
            None
        } else {
            to_script_rule(&rule.rule, &folders).filter(|r| r.supported(ext))
        };
        match compiled {
            // Nothing left for a script, such as a rule whose only action is
            // a move into a virtual folder (#390): kept off the server (no
            // empty script uploaded for it). It moves nothing on the device,
            // so later rules may still go to the server, unless it stops
            // processing: then they stay here too, so the order still holds.
            Some(r) if r.flags.is_empty() && r.moving.is_none() => {
                if r.stop {
                    rest_local = true;
                }
                plan.device.push(rule.id);
            }
            Some(r) => {
                let fingerprint = fingerprint(&r, ext, &list_id_guards);
                if (r.stop || r.moving.is_some()) && has_list_id(&r) {
                    list_id_guards.push('\n');
                    list_id_guards.push_str(&r.sieve_condition(ext));
                }
                plan.server.push((rule.id, r, fingerprint));
            }
            None => {
                // A move into a virtual folder (#390) is skipped on the device,
                // so it's no move to keep in order.
                let moves = rule.rule.actions.iter().any(|a| match a {
                    RuleAction::Move(f) => !folders.virtual_ids.contains(&f.0),
                    RuleAction::Archive | RuleAction::Delete => true,
                    RuleAction::MarkRead | RuleAction::Flag => false,
                });
                if moves || rule.rule.stop_processing {
                    rest_local = true;
                }
                plan.device.push(rule.id);
            }
        }
    }
    if let Some(trash) = folders.trash.filter(|_| ext.fileinto) {
        plan.blocked = script_blocked(store, account)?;
        plan.trash = trash;
        // A list too large for the script stays on the device, so the rules
        // can still go up.
        if !plan.blocked.is_empty() && plan.script(ext).is_err() {
            plan.blocked.clear();
        }
    }
    Ok(plan)
}

/// The block list for the script: each entry as stored (A-labels), and an
/// IDN domain once more in its Unicode form, since the server compares the
/// From header as it came (RFC 6532 allows UTF-8 there).
fn script_blocked(store: &Store, account: AccountId) -> Result<Vec<script::Blocked>, StoreError> {
    let mut out = Vec::new();
    for b in store.blocked_senders(account)? {
        let unicode = |domain: &str| {
            let u = url::quirks::domain_to_unicode(domain);
            (!u.is_empty() && u != domain).then_some(u)
        };
        match b.kind {
            BlockKind::Address => {
                let other = b
                    .value
                    .rsplit_once('@')
                    .and_then(|(local, d)| unicode(d).map(|u| format!("{local}@{u}")));
                out.push(script::Blocked::Address(b.value));
                out.extend(other.map(script::Blocked::Address));
            }
            BlockKind::Domain => {
                let other = unicode(&b.value);
                out.push(script::Blocked::Domain(b.value));
                out.extend(other.map(script::Blocked::Domain));
            }
        }
    }
    Ok(out)
}

/// Whether the server runs the account's current block list (#3017):
/// Mailcrane's script is active and is the one for the current block list
/// and rules, with the block list in it. False until a change is uploaded,
/// and after a failed upload.
pub fn blocked_on_server(store: &Store, account: AccountId) -> Result<bool, StoreError> {
    let Some(state) = store.server_rules(account)? else {
        return Ok(false);
    };
    if state.state != ServerRulesState::Active {
        return Ok(false);
    }
    let ext = Extensions::from_list(&state.extensions);
    let plan = plan(store, account, &ext)?;
    if plan.blocked.is_empty() {
        return Ok(false);
    }
    let hash = plan.script(&ext).ok().map(|s| fnv(&s));
    Ok(hash.is_some() && state.script_hash == hash)
}

/// The block list changed (#3017): the next sync checks the server at once
/// instead of after [`RETRY_SECS`], so an unblocked sender's mail stops
/// going to the Trash there. A failed attempt still backs off as before.
pub fn block_list_changed(store: &Store, account: AccountId) -> Result<(), StoreError> {
    if let Some(mut s) = store.server_rules(account)? {
        if s.state == ServerRulesState::Active {
            s.checked_at = 0;
            store.save_server_rules(&s)?;
        }
    }
    Ok(())
}

/// The rules the server runs for `account` right now, so the device
/// doesn't run them again: the ones in the active script whose settings
/// haven't changed since it was uploaded.
pub fn on_server(store: &Store, account: AccountId) -> Result<HashSet<RuleId>, StoreError> {
    let Some(state) = store.server_rules(account)? else {
        return Ok(HashSet::new());
    };
    if state.state != ServerRulesState::Active || state.deployed.is_empty() {
        return Ok(HashSet::new());
    }
    let ext = Extensions::from_list(&state.extensions);
    let now: HashMap<RuleId, String> = plan(store, account, &ext)?
        .server
        .into_iter()
        .map(|(id, _, f)| (id, f))
        .collect();
    Ok(state
        .deployed
        .into_iter()
        .filter(|(id, f)| now.get(id) == Some(f))
        .map(|(id, _)| id)
        .collect())
}

/// How to log in to the account's ManageSieve server.
#[derive(Debug, Clone)]
pub struct SieveLogin {
    pub username: String,
    pub password: Secret,
    pub imap_host: String,
    /// The address's domain, for the `_sieve._tcp` SRV record.
    pub email_domain: String,
    /// Tests only: the testkit's root certificate.
    pub extra_root_cert: Option<Vec<u8>>,
    /// Tests only: the port to use instead of 4190 on the IMAP host.
    pub port_override: Option<u16>,
}

/// What [`sync`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncOutcome {
    /// Checked recently; nothing to do.
    Skipped,
    /// No usable server (cached).
    Unavailable(SieveError),
    /// Another script is active; rules stay on the device.
    OtherActive,
    /// The server already has the current script.
    UpToDate,
    /// The script was uploaded and is active.
    Uploaded,
    /// Something failed; the server and the device are as before.
    Failed(SieveError),
}

fn needs_check(state: Option<&ServerRules>, script_hash: Option<&str>, now: i64) -> bool {
    let Some(s) = state else {
        return true;
    };
    let age = now.saturating_sub(s.checked_at);
    match s.state {
        ServerRulesState::Unavailable => age >= RECHECK_UNAVAILABLE_SECS,
        ServerRulesState::OtherActive => s.switch_requested || age >= RECHECK_SECS,
        ServerRulesState::Active => {
            age >= RECHECK_SECS || (s.script_hash.as_deref() != script_hash && age >= RETRY_SECS)
        }
    }
}

/// Whether an SRV target may receive the account's password. DNS answers
/// aren't authenticated (ADR 0004), and anyone can register a name under
/// `co.uk` or `herokuapp.com` and get a certificate for it, so only these
/// count (#1415):
///
/// 1. the IMAP host itself;
/// 2. the address's domain or a host under it that the domain's owner
///    holds ([`held_by`]): a domain that is itself a public suffix (`co.uk`,
///    `herokuapp.com`, and since #1651 every suffix of the Public Suffix
///    List, such as `github.io`) covers only itself, and no suffix may lie
///    between them (`app.os.fedoraproject.org`, #1682 review);
/// 3. a host at or under the IMAP host's parent that has the same
///    registrable domain as the IMAP host, when the public suffix above it
///    is positively known ([`site`]:
///    [`mailcrane_mime::org::known_registrable_domain`], or the Public
///    Suffix List's when it knows a deeper suffix, #1651, the same rule
///    JMAP credentials use, #1678): `sieve.example.co.uk` for `imap.example.co.uk` and
///    `sieve.alice.pythonanywhere.com` for `mail.alice.pythonanywhere.com`,
///    but never `evil.co.uk`, nor another tenant of a hosting suffix
///    (`mallory.herokuapp.com` for `tenant.herokuapp.com`), nor of a
///    private suffix (`mallory.pythonanywhere.com` for
///    `mail.alice.pythonanywhere.com` or `alice.pythonanywhere.com`,
///    `mallory.dyn.cosidns.de` for `alice.dyn.cosidns.de`).
///
/// All three names are compared lowercase with one trailing dot removed.
/// An IMAP host that is a suffix, an IP address, or under a suffix we don't
/// list (`imap.example.fr`, `mail.tenant.herokuapp.com`, `a.run.app`)
/// trusts only itself. That fails closed on purpose: the fallback to the
/// IMAP host on port 4190 in [`endpoints`] still finds a server that lives
/// there.
fn trusted_target(target: &str, login: &SieveLogin) -> bool {
    let norm = |name: &str| {
        let n = name.to_ascii_lowercase();
        match n.strip_suffix('.') {
            Some(s) => s.to_owned(),
            None => n,
        }
    };
    let t = norm(target);
    let imap = norm(&login.imap_host);
    let domain = norm(&login.email_domain);
    // A name with an empty label (`.example.com`, `a..example.com`) is no
    // host at all.
    if t.split('.').any(str::is_empty) {
        return false;
    }
    if t == imap {
        return true;
    }
    let under = |d: &str| t.strip_suffix(d).is_some_and(|rest| rest.ends_with('.'));
    // Under the address domain only with no suffix in between: a tenant of
    // `app.os.fedoraproject.org` isn't `fedoraproject.org`'s (#1682 review).
    if !domain.is_empty() && held_by(&domain, &t) {
        return true;
    }
    let Some(r) = site(&imap) else {
        return false;
    };
    // Defence in depth: `site` reads the Public Suffix List, but a shared
    // domain the list doesn't name would still span tenants (#1553 review:
    // `mallory.pythonanywhere.com` for `mail.alice.pythonanywhere.com`, before
    // #1651). So the target must also be at or under the IMAP host's parent,
    // which was all the old rule trusted.
    let anchor = if imap == r {
        r.as_str()
    } else {
        imap.split_once('.')
            .map_or(r.as_str(), |(_, parent)| parent)
    };
    (t == anchor || under(anchor)) && site(&t).as_deref() == Some(r.as_str())
}

/// Where to look for the server, in order: a trusted `_sieve._tcp` SRV
/// target (RFC 5804 §1.8), then the IMAP host on port 4190.
pub async fn endpoints<R: DnsResolver>(dns: &R, login: &SieveLogin) -> Vec<(String, u16)> {
    let mut out = Vec::new();
    if let Some(port) = login.port_override {
        out.push((login.imap_host.clone(), port));
        return out;
    }
    let name = format!("_sieve._tcp.{}", login.email_domain);
    if let Some(answer) = dns.query(&name, RecordType::Srv).await {
        if let Some(srvs) = parse_srv(&answer) {
            if let Some(s) = srvs
                .into_iter()
                .find(|s| s.port != 0 && !s.target.is_empty() && trusted_target(&s.target, login))
            {
                out.push((s.target.trim_end_matches('.').to_owned(), s.port));
            }
        }
    }
    let default = (login.imap_host.clone(), DEFAULT_PORT);
    // Compared without a trailing dot on either side, so the same server
    // isn't tried, and sent the password, twice (#1553 review).
    let bare = |h: &str| h.trim_end_matches('.').to_ascii_lowercase();
    if !out
        .iter()
        .any(|(h, p)| bare(h) == bare(&default.0) && *p == default.1)
    {
        out.push(default);
    }
    out
}

async fn connect(
    endpoints: &[(String, u16)],
    login: &SieveLogin,
) -> Result<(Session, String, u16), SieveError> {
    let mut last = SieveError::CannotConnect;
    for (host, port) in endpoints {
        let mut config = SieveConfig::new(host.clone(), *port);
        // Inside a sync: don't hold it up long for a port nobody answers.
        config.connect_timeout = std::time::Duration::from_secs(10);
        if let Some(der) = &login.extra_root_cert {
            config = config.with_extra_root_cert(der.clone());
        }
        match Session::connect(&config, &login.username, &login.password).await {
            Ok(s) => return Ok((s, host.clone(), *port)),
            // A wrong password is the same on every host; don't send it again.
            Err(SieveError::AuthFailed) => return Err(SieveError::AuthFailed),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Brings the account's server script up to date with its rules, when it's
/// time to check. Only a local database failure is an error; anything the
/// server does is reported in the outcome, and leaves the mailbox and the
/// server as they were.
pub async fn sync<R: DnsResolver>(
    store: &Store,
    account: AccountId,
    login: &SieveLogin,
    dns: &R,
    now: i64,
) -> Result<SyncOutcome, StoreError> {
    let state = store.server_rules(account)?;
    let known_ext = state
        .as_ref()
        .map(|s| Extensions::from_list(&s.extensions))
        .unwrap_or_default();
    let known_hash = plan(store, account, &known_ext)?
        .script(&known_ext)
        .ok()
        .map(|s| fnv(&s));
    if !needs_check(state.as_ref(), known_hash.as_deref(), now) {
        // Keep the device's view of what runs where in step with edits that
        // didn't change the script (a rename, say).
        if let Some(mut s) = state.filter(|s| s.state == ServerRulesState::Active) {
            if s.script_hash == known_hash {
                let fresh = plan(store, account, &known_ext)?.fingerprints();
                if fresh != s.deployed {
                    s.deployed = fresh;
                    store.save_server_rules(&s)?;
                }
            }
        }
        return Ok(SyncOutcome::Skipped);
    }

    // Signed out (#766): ManageSieve logs in with the same credentials, and
    // RFC 5804 has no code for a rejected password, so it waits for the
    // account to sign in again rather than risk a lockout. (Nothing records
    // the Rules scope on its own, for the same reason.)
    if store.needs_sign_in_for(account, mailcrane_store::SignInScope::Receiving)? {
        return Ok(SyncOutcome::Skipped);
    }
    let targets = endpoints(dns, login).await;
    let (mut session, host, port) = match connect(&targets, login).await {
        Ok(s) => s,
        Err(e) => return record_failure(store, account, state, e, now),
    };
    let outcome = talk(
        store,
        account,
        &mut session,
        state.clone(),
        &host,
        port,
        now,
    )
    .await;
    session.logout().await;
    match outcome {
        Ok(o) => Ok(o),
        Err(TalkError::Store(e)) => Err(e),
        Err(TalkError::Sieve(e)) => record_failure(store, account, state, e, now),
    }
}

enum TalkError {
    Store(StoreError),
    Sieve(SieveError),
}

impl From<StoreError> for TalkError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}

impl From<SieveError> for TalkError {
    fn from(e: SieveError) -> Self {
        Self::Sieve(e)
    }
}

async fn talk(
    store: &Store,
    account: AccountId,
    session: &mut Session,
    previous: Option<ServerRules>,
    host: &str,
    port: u16,
    now: i64,
) -> Result<SyncOutcome, TalkError> {
    let extensions = session.capabilities().sieve.clone();
    let ext = Extensions::from_list(&extensions);
    let scripts = session.list_scripts().await?;
    let active = scripts.iter().find(|s| s.active).map(|s| s.name.clone());
    let switch_requested = previous.as_ref().is_some_and(|p| p.switch_requested);
    let mut row = ServerRules {
        account_id: account,
        state: ServerRulesState::Active,
        host: Some(host.to_owned()),
        port: Some(port),
        extensions,
        other_script: None,
        script_hash: None,
        checked_at: now,
        switch_requested: false,
        deployed: Vec::new(),
    };
    if let Some(other) = active.as_deref().filter(|a| *a != SCRIPT_NAME) {
        if !switch_requested {
            // Never touch another active script without the user's say-so.
            row.state = ServerRulesState::OtherActive;
            row.other_script = Some(clean_name(other));
            store.save_server_rules(&row)?;
            return Ok(SyncOutcome::OtherActive);
        }
    }
    let plan = plan(store, account, &ext)?;
    // A script too large to send keeps every rule on the device.
    let script = plan.script(&ext).map_err(|_| SieveError::InvalidInput)?;
    let hash = fnv(&script);
    let ours_active = active.as_deref() == Some(SCRIPT_NAME);
    let ours_exists = scripts.iter().any(|s| s.name == SCRIPT_NAME);
    if plan.server.is_empty() && plan.blocked.is_empty() && !ours_exists {
        // Nothing for the server: don't create a script, or touch anything.
        row.state = if active.is_some() {
            row.other_script = active.as_deref().map(clean_name);
            ServerRulesState::OtherActive
        } else {
            ServerRulesState::Active
        };
        row.switch_requested = switch_requested && active.is_some();
        row.script_hash = Some(hash);
        store.save_server_rules(&row)?;
        return Ok(SyncOutcome::UpToDate);
    }
    let up_to_date = ours_active
        && previous
            .as_ref()
            .is_some_and(|p| p.script_hash.as_deref() == Some(hash.as_str()))
        && session.get_script(SCRIPT_NAME).await.ok().as_deref() == Some(script.as_str());
    if !up_to_date {
        // RFC 5804 §2.12 and §2.5 first, so a refusal leaves the old script.
        session.check_script(&script).await?;
        session.have_space(SCRIPT_NAME, script.len()).await?;
        session.put_script(SCRIPT_NAME, &script).await?;
        if !ours_active {
            // Only reached with no script active, or when the user asked to
            // switch: SETACTIVE deactivates the other one (RFC 5804 §2.8).
            session.set_active(SCRIPT_NAME).await?;
        }
    }
    row.script_hash = Some(hash);
    row.deployed = plan.fingerprints();
    store.save_server_rules(&row)?;
    Ok(if up_to_date {
        SyncOutcome::UpToDate
    } else {
        SyncOutcome::Uploaded
    })
}

/// A server-supplied script name, safe to show as one line of plain text:
/// without control characters, everything the core calls invisible
/// ([`mailcrane_mime::is_invisible`], the one shared list, #2486: zero-width
/// characters, variation selectors, tag characters, blank letters and the
/// bidi controls) or the line and paragraph separators U+2028/2029. A
/// joiner or selector a word or an emoji needs stays, by the rule
/// [`crate::folder_admin::joiner_in_word`] keeps (#2489 review), as in a
/// Persian `می‌خواهم` or `👩‍💻`; one the 64-character cut left at the end,
/// joining nothing, is taken off. Only the first 256 characters are read,
/// plus one to judge the joiner at the last place.
fn clean_name(name: &str) -> String {
    const MAX: usize = 64;
    const WINDOW: usize = MAX * 4;
    let chars: Vec<char> = name.chars().take(WINDOW + 1).collect();
    let mut out: String = chars
        .iter()
        .take(WINDOW)
        .enumerate()
        .filter(|&(i, &c)| {
            !c.is_control()
                && c != '\u{2028}'
                && c != '\u{2029}'
                && (!mailcrane_mime::is_invisible(c)
                    || crate::folder_admin::joiner_in_word(&chars, i))
        })
        .map(|(_, &c)| c)
        .take(MAX)
        .collect();
    while out.ends_with(['\u{200C}', '\u{200D}']) {
        out.pop();
    }
    out
}

fn record_failure(
    store: &Store,
    account: AccountId,
    previous: Option<ServerRules>,
    error: SieveError,
    now: i64,
) -> Result<SyncOutcome, StoreError> {
    tracing::warn!(
        error = error.name(),
        "server rules: ManageSieve step failed"
    );
    match previous {
        // The server may still run the script from before; keep everything
        // and only wait before trying again.
        Some(mut p) if p.state != ServerRulesState::Unavailable => {
            p.checked_at = now;
            store.save_server_rules(&p)?;
            Ok(SyncOutcome::Failed(error))
        }
        // Never set up: remember there's no usable server, so every sync
        // doesn't wait for a connection or send a wrong password again. It
        // is checked again after `RECHECK_UNAVAILABLE_SECS`.
        _ => {
            store.save_server_rules(&ServerRules {
                account_id: account,
                state: ServerRulesState::Unavailable,
                host: None,
                port: None,
                extensions: Vec::new(),
                other_script: None,
                script_hash: None,
                checked_at: now,
                switch_requested: false,
                deployed: Vec::new(),
            })?;
            Ok(SyncOutcome::Unavailable(error))
        }
    }
}

#[cfg(test)]
mod tests;
