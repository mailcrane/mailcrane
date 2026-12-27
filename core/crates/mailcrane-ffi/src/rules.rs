//! Local rules for the apps (M4-09): list, save, delete, enable, reorder,
//! and run on a folder's existing mail. Rules run by themselves on new
//! inbox mail after each sync.
//!
//! Server-side rules (M4-23): where each rule runs ([`rule_locations`]),
//! accounts whose server runs another filter script
//! ([`server_rules_notices`]), and the user's explicit switch to
//! Mailcrane's script ([`use_server_rules`]).

use crate::actions::now;
use crate::sync::{ListenerAdapter, SyncEngine};
use mailcrane_core::rules;
use mailcrane_core::rules::suggest;
use mailcrane_store::{
    AccountId, FolderId, NewRule, RuleAction, RuleCondition, RuleId, ServerRulesState, Store,
};

/// Why a rule call failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum RulesFailure {
    /// A rule needs a name, at least one condition and at least one action
    /// (and a folder for "move"); or, outside `save_rule`, the rule doesn't
    /// exist.
    #[error("invalid rule")]
    Invalid,
    /// `save_rule` was given the id of a rule that no longer exists: deleted
    /// meanwhile, on another screen (#502).
    #[error("the rule no longer exists")]
    RuleGone,
    /// A folder the rule moves mail to can't take messages: a virtual folder
    /// such as Gmail's Starred (#390). Apart from [`RulesFailure::Invalid`],
    /// so the apps say this only when it's true (#502).
    #[error("a target folder can't take messages")]
    TargetCantTakeMessages,
    /// The local database failed.
    #[error("storage failure")]
    Storage,
}

/// What a rule looks at. Text is matched as "contains", ignoring case and
/// accents.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum RuleConditionInfo {
    From {
        text: String,
    },
    ToOrCc {
        text: String,
    },
    Subject {
        text: String,
    },
    HasAttachment,
    /// The List-Id contains this, ignoring case, for example
    /// `news.example.org` (#1366).
    ListId {
        id: String,
    },
    /// Only when running on existing mail.
    OlderThanDays {
        days: u32,
    },
}

/// What a rule does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RuleActionInfo {
    Move { folder_id: i64 },
    MarkRead,
    Flag,
    Archive,
    Delete,
}

/// A rule as the editor shows and saves it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RuleInput {
    /// `None`: every account.
    pub account_id: Option<i64>,
    pub name: String,
    pub enabled: bool,
    /// All conditions must match (`false`: any one).
    pub match_all: bool,
    /// Later rules don't run on a message this rule matched.
    pub stop_processing: bool,
    pub conditions: Vec<RuleConditionInfo>,
    pub actions: Vec<RuleActionInfo>,
}

/// A stored rule, in list order.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RuleInfo {
    pub id: i64,
    pub rule: RuleInput,
    /// The app turned this rule off because a folder it moved mail to was
    /// removed (#323): that folder's name, to explain why. Cleared when the
    /// rule is saved or turned back on.
    #[uniffi(default = None)]
    pub missing_folder: Option<String>,
}

impl From<&RuleConditionInfo> for RuleCondition {
    fn from(c: &RuleConditionInfo) -> Self {
        match c {
            RuleConditionInfo::From { text } => Self::From(text.trim().to_owned()),
            RuleConditionInfo::ToOrCc { text } => Self::ToCc(text.trim().to_owned()),
            RuleConditionInfo::Subject { text } => Self::Subject(text.trim().to_owned()),
            RuleConditionInfo::HasAttachment => Self::HasAttachment,
            RuleConditionInfo::ListId { id } => Self::ListId(id.trim().to_owned()),
            RuleConditionInfo::OlderThanDays { days } => Self::OlderThanDays(*days),
        }
    }
}

impl From<&RuleCondition> for RuleConditionInfo {
    fn from(c: &RuleCondition) -> Self {
        match c {
            RuleCondition::From(t) => Self::From { text: t.clone() },
            RuleCondition::ToCc(t) => Self::ToOrCc { text: t.clone() },
            RuleCondition::Subject(t) => Self::Subject { text: t.clone() },
            RuleCondition::HasAttachment => Self::HasAttachment,
            RuleCondition::ListId(t) => Self::ListId { id: t.clone() },
            RuleCondition::OlderThanDays(d) => Self::OlderThanDays { days: *d },
            // The block list's exact conditions (#3017) are built in memory
            // from its own table, never saved as a user's rule, so the rule
            // editor has no variant for them; a stored one shows as From.
            RuleCondition::FromAddress(t) | RuleCondition::FromDomain(t) => {
                Self::From { text: t.clone() }
            }
        }
    }
}

impl From<RuleActionInfo> for RuleAction {
    fn from(a: RuleActionInfo) -> Self {
        match a {
            RuleActionInfo::Move { folder_id } => Self::Move(FolderId(folder_id)),
            RuleActionInfo::MarkRead => Self::MarkRead,
            RuleActionInfo::Flag => Self::Flag,
            RuleActionInfo::Archive => Self::Archive,
            RuleActionInfo::Delete => Self::Delete,
        }
    }
}

impl From<RuleAction> for RuleActionInfo {
    fn from(a: RuleAction) -> Self {
        match a {
            RuleAction::Move(f) => Self::Move { folder_id: f.0 },
            RuleAction::MarkRead => Self::MarkRead,
            RuleAction::Flag => Self::Flag,
            RuleAction::Archive => Self::Archive,
            RuleAction::Delete => Self::Delete,
        }
    }
}

/// A typed rule name as stored (#1399): without bidi controls or invisible
/// characters, except a joiner inside a word
/// ([`mailcrane_core::folder_admin::joiner_in_word`]), with every other
/// control or blank as a space, trimmed, on one line.
fn rule_name(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let kept: String = chars
        .iter()
        .enumerate()
        .filter(|&(i, &c)| {
            let hidden = mailcrane_mime::is_bidi_control(c) || mailcrane_mime::is_invisible(c);
            !hidden || mailcrane_core::folder_admin::joiner_in_word(&chars, i)
        })
        .map(|(_, &c)| {
            if c.is_control() || (c.is_whitespace() && c != '\u{3000}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    crate::messages::one_line(kept.trim()).trim().to_owned()
}

fn to_store(input: &RuleInput) -> Result<NewRule, RulesFailure> {
    let rule = NewRule {
        account_id: input.account_id.map(AccountId),
        name: rule_name(&input.name),
        enabled: input.enabled,
        match_all: input.match_all,
        stop_processing: input.stop_processing,
        conditions: input.conditions.iter().map(RuleCondition::from).collect(),
        actions: input
            .actions
            .iter()
            .copied()
            .map(RuleAction::from)
            .collect(),
    };
    if rule.name.is_empty() || !conditions_complete(&rule.conditions) || rule.actions.is_empty() {
        return Err(RulesFailure::Invalid);
    }
    Ok(rule)
}

/// At least one condition, and no text condition with empty text.
fn conditions_complete(conditions: &[RuleCondition]) -> bool {
    let empty_text = conditions.iter().any(|c| match c {
        RuleCondition::From(t)
        | RuleCondition::ToCc(t)
        | RuleCondition::Subject(t)
        | RuleCondition::ListId(t)
        | RuleCondition::FromAddress(t)
        | RuleCondition::FromDomain(t) => t.is_empty(),
        RuleCondition::HasAttachment | RuleCondition::OlderThanDays(_) => false,
    });
    !conditions.is_empty() && !empty_text
}

fn open(db_path: &str) -> Result<Store, RulesFailure> {
    Store::open(db_path).map_err(|_| RulesFailure::Storage)
}

/// Every rule, in the order they run.
#[uniffi::export]
pub fn list_rules(db_path: String) -> Result<Vec<RuleInfo>, RulesFailure> {
    let store = open(&db_path)?;
    let rules = store.list_rules(None).map_err(|_| RulesFailure::Storage)?;
    Ok(rules
        .into_iter()
        .map(|r| RuleInfo {
            id: r.id.0,
            rule: RuleInput {
                account_id: r.rule.account_id.map(|a| a.0),
                name: r.rule.name,
                enabled: r.rule.enabled,
                match_all: r.rule.match_all,
                stop_processing: r.rule.stop_processing,
                conditions: r
                    .rule
                    .conditions
                    .iter()
                    .map(RuleConditionInfo::from)
                    .collect(),
                actions: r
                    .rule
                    .actions
                    .into_iter()
                    .map(RuleActionInfo::from)
                    .collect(),
            },
            missing_folder: r.missing_folder.map(|n| missing_folder_line(&n)),
        })
        .collect())
}

/// The removed folder's name as a rule's line shows it (#1397): cleaned as
/// the folder list cleans it ([`crate::folders::folder_name_line`]); when
/// nothing shows of it (only marks or invisible characters, #2750, as
/// #2653's `shown_name`), the name in modified UTF-7, as a server would
/// have sent it, so the user can still tell which folder it was. One that
/// only reads like "Unnamed folder" is encoded too (#2871 review,
/// [`crate::folders::shown_not_unnamed`]).
fn missing_folder_line(name: &str) -> String {
    let shown = crate::folders::folder_name_line(name);
    if mailcrane_mime::line_shows_nothing(&shown) {
        let encoded = crate::folders::folder_name_line(&mailcrane_imap::mutf7::encode(name));
        if mailcrane_mime::line_shows_nothing(&encoded) {
            // Spaces and the like stay as they are in modified UTF-7:
            // spell the characters out.
            crate::folders::folder_name_line(&name.escape_unicode().to_string())
        } else {
            encoded
        }
    } else {
        crate::folders::shown_not_unnamed(name)
    }
}

/// Saves a rule: a new one (at the end) when `id` is `None`. Returns its id.
#[uniffi::export]
pub fn save_rule(db_path: String, id: Option<i64>, rule: RuleInput) -> Result<i64, RulesFailure> {
    let store = open(&db_path)?;
    // A rule deleted meanwhile says so first, whatever else is wrong with it,
    // incomplete or a folder that can't take messages, so the app doesn't ask
    // to fix a rule that's gone (#502, #1110 review).
    if let Some(id) = id {
        match store.get_rule(RuleId(id)) {
            Ok(Some(_)) => {}
            Ok(None) => return Err(RulesFailure::RuleGone),
            Err(_) => return Err(RulesFailure::Storage),
        }
    }
    let new = to_store(&rule)?;
    // Nothing moves into a virtual folder such as Gmail's Starred (#390).
    match mailcrane_core::rules::targets_take_moves(&store, &new) {
        Ok(true) => {}
        Ok(false) => return Err(RulesFailure::TargetCantTakeMessages),
        Err(_) => return Err(RulesFailure::Storage),
    }
    match id {
        None => store
            .insert_rule(&new)
            .map(|r| r.0)
            .map_err(|_| RulesFailure::Storage),
        Some(id) => match store.update_rule(RuleId(id), &new) {
            Ok(true) => Ok(id),
            // Deleted between the check above and here.
            Ok(false) => Err(RulesFailure::RuleGone),
            Err(_) => Err(RulesFailure::Storage),
        },
    }
}

#[uniffi::export]
pub fn delete_rule(db_path: String, id: i64) -> Result<(), RulesFailure> {
    open(&db_path)?
        .delete_rule(RuleId(id))
        .map_err(|_| RulesFailure::Storage)
}

#[uniffi::export]
pub fn set_rule_enabled(db_path: String, id: i64, enabled: bool) -> Result<(), RulesFailure> {
    open(&db_path)?
        .set_rule_enabled(RuleId(id), enabled)
        .map_err(|e| match e {
            // A rule with no actions can't be turned on (#323).
            mailcrane_store::StoreError::Invalid { .. } => RulesFailure::Invalid,
            _ => RulesFailure::Storage,
        })
}

/// Moves a rule to `index` in the list (0 = runs first).
#[uniffi::export]
pub fn move_rule(db_path: String, id: i64, index: u32) -> Result<(), RulesFailure> {
    open(&db_path)?
        .move_rule(RuleId(id), index)
        .map_err(|_| RulesFailure::Storage)
}

/// The condition a suggested value is for (#2332).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RuleField {
    From,
    ToOrCc,
    Subject,
    ListId,
}

impl From<RuleField> for suggest::SuggestField {
    fn from(f: RuleField) -> Self {
        match f {
            RuleField::From => Self::From,
            RuleField::ToOrCc => Self::ToOrCc,
            RuleField::Subject => Self::Subject,
            RuleField::ListId => Self::ListId,
        }
    }
}

/// A value the rule editor can offer for a text condition, from stored
/// mail (#2332). Any sender writes it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RuleValueSuggestion {
    /// What picking it fills in: the text the rule will compare.
    pub value: String,
    /// `value` as shown: without controls, bidi controls or invisible
    /// characters.
    pub shown: String,
    /// The sender's (or identity's) display name as one shown line, or
    /// empty.
    pub detail: String,
    /// Messages it was seen on (0 for the account's own addresses).
    pub messages: u32,
}

/// Up to `limit` (clamped to 1..=50) suggested values for `field`, from the
/// mail of `account_id` (`None`: every account's, merged by value). An
/// empty `prefix` gives the top values; otherwise those containing it,
/// ignoring case and accents. Writes nothing.
#[uniffi::export]
pub fn suggest_rule_values(
    db_path: String,
    account_id: Option<i64>,
    field: RuleField,
    prefix: String,
    limit: u32,
) -> Result<Vec<RuleValueSuggestion>, RulesFailure> {
    let store = open(&db_path)?;
    let found = suggest::suggest_values(
        &store,
        account_id.map(AccountId),
        field.into(),
        &prefix,
        limit,
        match field {
            RuleField::Subject => &subject_shows_as_compared,
            RuleField::From | RuleField::ToOrCc => &address_offered,
            RuleField::ListId => &shows_as_compared,
        },
    )
    .map_err(|_| RulesFailure::Storage)?;
    Ok(found
        .into_iter()
        .map(|s| RuleValueSuggestion {
            shown: match field {
                RuleField::Subject => shown_line(&s.value),
                RuleField::From | RuleField::ToOrCc | RuleField::ListId => {
                    crate::messages::display_bare(&s.value)
                }
            },
            detail: match field {
                // The name beside an address gets the list's phishing check
                // against that address (#2654).
                RuleField::From | RuleField::ToOrCc => sender_name(&s.name, &s.value),
                // None: only the id inside the brackets is stored, never the
                // list's description, which the sender writes and which
                // could name another organisation's domain (#2665). One
                // shown here would first need the id's own domain check.
                RuleField::ListId => String::new(),
                RuleField::Subject => crate::sender::name_line(&shown_line(&s.name)),
            },
            messages: s.messages,
            value: s.value,
        })
        .collect())
}

/// A sender's `name` as the rule editor shows it ([`shown_line`], then
/// [`crate::sender::name_line`]), or `""` when the message list would not
/// show it either: it claims another organisation's address than `addr`
/// ([`crate::sender::shown_sender_name`], #2654). Checked on the raw name and
/// on the line shown, which has lost the hidden characters that could have
/// split the claimed address. Clients show the address for `""`.
fn sender_name(name: &str, addr: &str) -> String {
    let shown = crate::sender::name_line(&shown_line(name));
    if shown.is_empty()
        || crate::sender::shown_sender_name(name, addr).is_empty()
        || crate::sender::shown_sender_name(&shown, addr).is_empty()
    {
        return String::new();
    }
    shown
}

/// Whether a From or To/Cc address may be suggested: it [`shows_as_compared`]
/// and shows no other organisation's address or domain by itself
/// ([`mailcrane_core::phishing::self_claim`], #2672 self-review), which the
/// list would offer as `yourbank.example` beside the name `Your Bank`.
/// "Create rule from this message" differs on purpose: it prefills a
/// claim that has its own organisation (`security@yourbank.example@x`) as
/// stored, beside the reader's warning, since only the exact address
/// files only that sender; a suggestion is picked from a list of others
/// with no warning beside it.
fn address_offered(value: &str) -> bool {
    shows_as_compared(value) && mailcrane_core::phishing::self_claim(value).is_none()
}

/// Whether `value` holds no hidden character (controls, bidi controls,
/// zero-width and other default-ignorable or invisible characters). One
/// that does would show like the clean text but the rule compares it as
/// stored, so it would never match the mail the user meant (review of
/// #2339): it is not suggested or prefilled.
fn shows_as_compared(value: &str) -> bool {
    !value.chars().any(crate::messages::is_hidden)
}

/// [`shows_as_compared`] for a subject, which is text people write: a tab,
/// ZWNJ and ZWJ (Persian, Indic and emoji sequences), variation selectors
/// and emoji tag characters are part of how it reads, so they don't keep it
/// out (review of #2339). Bidi controls, zero-width spaces and the rest do.
fn subject_shows_as_compared(value: &str) -> bool {
    !value.chars().any(|c| {
        !matches!(
            c,
            '\t' | '\u{200c}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0020}'..='\u{e007f}'
        ) && crate::messages::is_hidden(c)
    })
}

/// [`crate::messages::display_line`] without the default-ignorable
/// characters too (zero-width and the like), for a name or Subject that is
/// shown. A joiner or selector the word or emoji around it needs stays
/// ([`mailcrane_mime::joiner_in_word`], #2631), as in a Persian `می‌خواهم`
/// or `👩‍💻`, the rule the sender names (#2616) and typed rule names use.
/// They go before `display_line`'s length cut and the trim, so padding can't
/// push the real text out of what's shown; a joiner the cut left at the end,
/// joining nothing, is taken off.
fn shown_line(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let kept: String = chars
        .iter()
        .enumerate()
        .filter(|&(i, &c)| {
            !mailcrane_mime::is_default_ignorable(c) || mailcrane_mime::joiner_in_word(&chars, i)
        })
        .map(|(_, &c)| c)
        .collect();
    let mut line = crate::messages::display_line(&kept).trim().to_owned();
    while line.ends_with(['\u{200C}', '\u{200D}']) {
        line.pop();
        line.truncate(line.trim_end().len());
    }
    line
}

/// What a rule made from one message starts with (#2332). The values are
/// as stored, for the rule to compare (the sender writes all of them); a
/// value holding a hidden character is left out (`None`), so what the editor
/// shows is what the rule compares (#315). The name is only shown, so it is
/// cleaned itself.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RulePrefill {
    pub account_id: i64,
    pub folder_id: i64,
    /// Lower-case.
    pub from_address: Option<String>,
    /// For showing: one line, without bidi controls or zero-width
    /// characters; may be empty.
    pub from_name: String,
    /// `@` and the part after the address's last `@`.
    pub from_domain: Option<String>,
    /// The part inside the brackets.
    pub list_id: Option<String>,
    /// Without reply prefixes; `None` when nothing is left.
    pub subject: Option<String>,
}

/// The prefill for a rule made from message `message_id`, of whatever
/// account; `None` when the message is gone. Writes nothing.
#[uniffi::export]
pub fn rule_prefill_for_message(
    db_path: String,
    message_id: i64,
) -> Result<Option<RulePrefill>, RulesFailure> {
    let store = open(&db_path)?;
    let found = rules::prefill_for_message(&store, mailcrane_store::MessageId(message_id))
        .map_err(|_| RulesFailure::Storage)?;
    let clean = |v: Option<String>| v.filter(|v| shows_as_compared(v));
    Ok(found.map(|p| {
        // Never an address with no organisation that shows one by itself
        // (#2695, [`crate::sender::rule_addr`]), nor its domain: a rule from
        // it would catch the real organisation's mail.
        let usable = crate::sender::rule_addr_usable(p.from_address.as_deref().unwrap_or_default());
        RulePrefill {
            from_name: sender_name(&p.from_name, p.from_address.as_deref().unwrap_or_default()),
            account_id: p.account_id.0,
            folder_id: p.folder_id.0,
            from_address: clean(p.from_address).filter(|_| usable),
            from_domain: clean(p.from_domain).filter(|_| usable),
            list_id: clean(p.list_id),
            subject: p.subject.filter(|v| subject_shows_as_compared(v)),
        }
    }))
}

/// One message an unsaved rule matches.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RulePreviewRow {
    pub message_id: i64,
    /// The sender's name, else address, as one shown line.
    pub from: String,
    /// As one shown line.
    pub subject: String,
    /// Unix seconds.
    pub date: i64,
}

/// What an unsaved rule matches in a folder (#2332).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RulePreview {
    /// What `count_rule_matches` gives once the rule is saved.
    pub matched: u32,
    /// Up to the asked number of matches, newest first.
    pub sample: Vec<RulePreviewRow>,
}

/// What `rule`'s conditions match now in `folder_id`, as `count_rule_matches`
/// counts it once saved, with up to `limit` (clamped to 0..=50) sample rows,
/// newest first. The name and actions aren't needed. No conditions, or a
/// text condition with empty text, is `Invalid`. 0 for a folder that is
/// gone or a rule tied to another account. Writes nothing.
#[uniffi::export]
pub fn preview_rule(
    db_path: String,
    rule: RuleInput,
    folder_id: i64,
    limit: u32,
) -> Result<RulePreview, RulesFailure> {
    let draft = NewRule {
        account_id: rule.account_id.map(AccountId),
        name: String::new(),
        enabled: true,
        match_all: rule.match_all,
        stop_processing: false,
        conditions: rule.conditions.iter().map(RuleCondition::from).collect(),
        actions: Vec::new(),
    };
    if !conditions_complete(&draft.conditions) {
        return Err(RulesFailure::Invalid);
    }
    let store = open(&db_path)?;
    let found = rules::preview(&store, &draft, FolderId(folder_id), now(), limit)
        .map_err(|_| RulesFailure::Storage)?;
    Ok(RulePreview {
        matched: found.matched,
        sample: found
            .sample
            .into_iter()
            .map(|h| {
                let d = h.details;
                // Cleaned first: a name of hidden characters only falls
                // back to the address, which shows each hidden character
                // as U+FFFD, as everywhere else an address is shown (#2561
                // self-review).
                // `name_line` on top: a name of blanks that aren't
                // default-ignorable (the Braille blank, a Cf mark) shows
                // nothing either, so it gives way to the address (#2625
                // review).
                // And the list's phishing check (#2654).
                let name = sender_name(
                    d.from_name.as_deref().unwrap_or_default(),
                    d.from_addr.as_deref().unwrap_or_default(),
                );
                let from = if name.is_empty() {
                    crate::sender::shown_sender_addr(d.from_addr.as_deref().unwrap_or_default())
                } else {
                    name
                };
                RulePreviewRow {
                    message_id: h.id.0,
                    from,
                    subject: shown_line(&d.subject),
                    date: d.date,
                }
            })
            .collect(),
    })
}

/// Where a rule runs (M4-23).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RuleRunsOn {
    /// No account it applies to has server rules: it runs on the device, as
    /// all rules do; nothing to show.
    Unmarked,
    /// On the mail server, also while the phone is off.
    Server,
    /// On this device only: the server can't run it (or not yet).
    Device,
}

/// Where one rule runs.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RuleLocation {
    pub rule_id: i64,
    pub runs_on: RuleRunsOn,
}

/// An account whose server already runs another filter script, so its
/// rules stay on the device until the user switches.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ServerRulesNotice {
    pub account_id: i64,
    pub account_email: String,
    /// The other script's name, as one line of plain text.
    pub script_name: String,
    /// The user already asked to switch; it happens at the next sync.
    pub switch_requested: bool,
}

/// Where each rule runs, in list order.
#[uniffi::export]
pub fn rule_locations(db_path: String) -> Result<Vec<RuleLocation>, RulesFailure> {
    let store = open(&db_path)?;
    let storage = |_| RulesFailure::Storage;
    let active: Vec<AccountId> = store
        .list_server_rules()
        .map_err(storage)?
        .into_iter()
        .filter(|s| s.state == ServerRulesState::Active)
        .map(|s| s.account_id)
        .collect();
    // Every account, with the rules its server runs (empty when it has no
    // server rules).
    let mut on_server = Vec::new();
    for account in store.list_accounts().map_err(storage)? {
        let ids = if active.contains(&account.id) {
            rules::server::on_server(&store, account.id).map_err(storage)?
        } else {
            Default::default()
        };
        on_server.push((account.id, active.contains(&account.id), ids));
    }
    let rules = store.list_rules(None).map_err(storage)?;
    Ok(rules
        .into_iter()
        .map(|r| {
            let applies: Vec<_> = on_server
                .iter()
                .filter(|(a, _, _)| r.rule.account_id.is_none_or(|x| x == *a))
                .collect();
            let any_server = applies.iter().any(|(_, active, _)| *active);
            // "On the server" only if it runs there for every account it
            // applies to; for any other account it runs on the device.
            let runs_on = if !r.rule.enabled || !any_server {
                RuleRunsOn::Unmarked
            } else if applies.iter().all(|(_, _, ids)| ids.contains(&r.id)) {
                RuleRunsOn::Server
            } else {
                RuleRunsOn::Device
            };
            RuleLocation {
                rule_id: r.id.0,
                runs_on,
            }
        })
        .collect())
}

/// Accounts whose server runs another filter script.
#[uniffi::export]
pub fn server_rules_notices(db_path: String) -> Result<Vec<ServerRulesNotice>, RulesFailure> {
    let store = open(&db_path)?;
    let storage = |_| RulesFailure::Storage;
    let mut out = Vec::new();
    for s in store.list_server_rules().map_err(storage)? {
        if s.state != ServerRulesState::OtherActive {
            continue;
        }
        let Some(account) = store.get_account(s.account_id).map_err(storage)? else {
            continue;
        };
        out.push(ServerRulesNotice {
            account_id: s.account_id.0,
            account_email: account.details.email,
            script_name: crate::messages::one_line(s.other_script.as_deref().unwrap_or_default()),
            switch_requested: s.switch_requested,
        });
    }
    Ok(out)
}

/// The user's explicit choice to run Mailcrane's rules on the account's
/// server instead of its other filter script. At the next sync, Mailcrane's
/// script is uploaded and made the active one; the other script is kept on
/// the server, only no longer active.
#[uniffi::export]
pub fn use_server_rules(db_path: String, account_id: i64) -> Result<(), RulesFailure> {
    match open(&db_path)?.request_server_rules_switch(AccountId(account_id)) {
        Ok(true) => Ok(()),
        Ok(false) => Err(RulesFailure::Invalid),
        Err(_) => Err(RulesFailure::Storage),
    }
}

#[uniffi::export]
impl SyncEngine {
    /// Runs one rule on the messages now in `folder_id` (changes show at
    /// once; then call `replay_actions`). Returns how many messages it
    /// changed.
    pub fn run_rule_on_existing(&self, rule_id: i64, folder_id: i64) -> Result<u32, RulesFailure> {
        let store = self.open_store().map_err(|_| RulesFailure::Storage)?;
        let listener = ListenerAdapter(self.listener.clone());
        let report = rules::run_on_existing(
            &store,
            RuleId(rule_id),
            FolderId(folder_id),
            now(),
            &listener,
        )
        .map_err(|_| RulesFailure::Storage)?;
        Ok(u32::try_from(report.matched).unwrap_or(u32::MAX))
    }

    /// How many messages now in `folder_id` the rule matches, so the app
    /// can ask before `run_rule_on_existing` (#1369). Writes nothing. 0 for
    /// a rule or folder that is gone, or a rule tied to another account.
    pub fn count_rule_matches(&self, rule_id: i64, folder_id: i64) -> Result<u32, RulesFailure> {
        let store = self.open_store().map_err(|_| RulesFailure::Storage)?;
        rules::count_matches_on_existing(&store, RuleId(rule_id), FolderId(folder_id), now())
            .map_err(|_| RulesFailure::Storage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::{CoreEvent, CoreEventListener};
    use mailcrane_store::{Flags, NewAccount, NewFolder, NewMessageHeader, Security};

    struct Quiet;
    impl CoreEventListener for Quiet {
        fn on_event(&self, _event: CoreEvent) {}
    }

    /// #1369: the count the app shows before a run agrees with what the run
    /// then reports, and queues nothing.
    #[test]
    fn count_rule_matches_agrees_with_the_run() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("m.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "A".into(),
                email: "a@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "a@example.org".into(),
            })
            .expect("account");
        let inbox = store
            .upsert_folder(&NewFolder {
                account_id: account,
                remote_name: "INBOX".into(),
                display_name: "Inbox".into(),
                delimiter: Some("/".into()),
                role: None,
                uidvalidity: None,
                uidnext: None,
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("folder");
        for (uid, subject) in [(1, "Invoice 1"), (2, "Lunch"), (3, "Your invoice")] {
            store
                .upsert_message_header(&NewMessageHeader {
                    folder_id: inbox,
                    uid,
                    message_id_header: Some(format!("m{uid}@example.net")),
                    in_reply_to: None,
                    references_json: "[]".into(),
                    thread_id: None,
                    subject: subject.into(),
                    from_name: Some("Ana".into()),
                    from_addr: Some("ana@example.net".into()),
                    to_json: "[]".into(),
                    cc_json: "[]".into(),
                    date: 1_000,
                    internal_date: 1_000,
                    size: 100,
                    flags: Flags::default(),
                    keywords_json: "[]".into(),
                    has_attachments: false,
                    snippet: "Hello".into(),
                    attachment_names: None,
                })
                .expect("message");
        }
        drop(store);
        let rule = save_rule(path.clone(), None, input("Invoices")).expect("save");
        let engine = SyncEngine::new(path.clone(), std::sync::Arc::new(Quiet));
        let ops = || {
            Store::open(&path)
                .expect("store")
                .count_pending_ops(account)
                .expect("ops")
        };

        assert_eq!(engine.count_rule_matches(rule, inbox.0), Ok(2));
        assert_eq!(ops(), 0, "counting queues nothing");
        assert_eq!(engine.count_rule_matches(rule + 1000, inbox.0), Ok(0));
        assert_eq!(engine.count_rule_matches(rule, inbox.0 + 1000), Ok(0));
        assert_eq!(engine.run_rule_on_existing(rule, inbox.0), Ok(2));
    }

    fn input(name: &str) -> RuleInput {
        RuleInput {
            account_id: None,
            name: name.into(),
            enabled: true,
            match_all: true,
            stop_processing: false,
            conditions: vec![RuleConditionInfo::Subject {
                text: " Invoice ".into(),
            }],
            actions: vec![RuleActionInfo::Flag],
        }
    }

    #[test]
    fn save_list_reorder_and_delete() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("m.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        store
            .insert_account(&NewAccount {
                display_name: "A".into(),
                email: "a@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "a@example.org".into(),
            })
            .expect("account");
        drop(store);
        let a = save_rule(path.clone(), None, input("Invoices")).expect("save");
        let b = save_rule(path.clone(), None, input("Second")).expect("save");
        let listed = list_rules(path.clone()).expect("list");
        assert_eq!(listed.iter().map(|r| r.id).collect::<Vec<_>>(), [a, b]);
        assert_eq!(
            listed[0].rule.conditions,
            [RuleConditionInfo::Subject {
                text: "Invoice".into()
            }],
            "trimmed"
        );
        move_rule(path.clone(), b, 0).expect("move");
        set_rule_enabled(path.clone(), a, false).expect("disable");
        let listed = list_rules(path.clone()).expect("list");
        assert_eq!(listed[0].id, b);
        assert!(!listed[1].rule.enabled);
        let mut changed = input("Renamed");
        changed.actions = vec![RuleActionInfo::Archive];
        assert_eq!(save_rule(path.clone(), Some(a), changed.clone()), Ok(a));
        assert_eq!(
            save_rule(path.clone(), Some(999), changed),
            Err(RulesFailure::RuleGone)
        );
        delete_rule(path.clone(), b).expect("delete");
        let listed = list_rules(path).expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].rule.name, "Renamed");
        assert_eq!(listed[0].rule.actions, [RuleActionInfo::Archive]);
    }

    #[test]
    fn a_rule_moving_into_a_virtual_folder_is_refused() {
        // #390 review: nothing moves into a virtual folder such as Gmail's
        // Starred, so a rule can't be saved with one as its target.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("m.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "A".into(),
                email: "a@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "a@example.org".into(),
            })
            .expect("account");
        let folder = |name: &str, virtual_role| mailcrane_store::NewFolder {
            account_id: account,
            remote_name: name.into(),
            display_name: name.into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role,
        };
        let starred = store
            .upsert_folder(&folder(
                "[Gmail]/Starred",
                Some(mailcrane_store::VirtualRole::Starred),
            ))
            .expect("starred");
        let bills = store.upsert_folder(&folder("Bills", None)).expect("bills");
        drop(store);
        let mut r = input("To Starred");
        r.actions = vec![
            RuleActionInfo::MarkRead,
            RuleActionInfo::Move {
                folder_id: starred.0,
            },
        ];
        assert_eq!(
            save_rule(path.clone(), None, r.clone()),
            Err(RulesFailure::TargetCantTakeMessages)
        );
        assert!(
            list_rules(path.clone()).expect("list").is_empty(),
            "nothing saved"
        );
        r.actions[1] = RuleActionInfo::Move { folder_id: bills.0 };
        let id = save_rule(path.clone(), None, r.clone()).expect("saved");
        // #502: a rule deleted meanwhile is RuleGone, never "can't take
        // messages", even when it also moves into a virtual folder.
        delete_rule(path.clone(), id).expect("deleted");
        assert_eq!(
            save_rule(path.clone(), Some(id), r.clone()),
            Err(RulesFailure::RuleGone)
        );
        r.actions[1] = RuleActionInfo::Move {
            folder_id: starred.0,
        };
        assert_eq!(
            save_rule(path.clone(), Some(id), r.clone()),
            Err(RulesFailure::RuleGone)
        );
        // And when it's incomplete too (a name the core trims to nothing).
        r.name = "\u{85}".into();
        assert_eq!(save_rule(path, Some(id), r), Err(RulesFailure::RuleGone));
    }

    #[test]
    fn a_rule_name_loses_bidi_and_invisible_characters() {
        // #1399.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("m.db").to_string_lossy().into_owned();
        drop(Store::open(&path).expect("store"));
        save_rule(path.clone(), None, input("\u{202E}XOBNI")).expect("saved");
        save_rule(path.clone(), None, input("Bills\u{200B}\u{2028}2026")).expect("saved");
        // #1498: a variation selector after a letter, too.
        save_rule(path.clone(), None, input("Bi\u{FE00}lls\u{FE0F}")).expect("saved");
        let names: Vec<String> = list_rules(path.clone())
            .expect("list")
            .into_iter()
            .map(|r| r.rule.name)
            .collect();
        assert_eq!(names, ["XOBNI", "Bills 2026", "Bills"]);
        // Nothing visible left is no name; blanks left at the ends go.
        assert_eq!(
            save_rule(path.clone(), None, input("\u{202E}\u{200B}")),
            Err(RulesFailure::Invalid)
        );
        assert_eq!(
            save_rule(path.clone(), None, input("\u{200B}\u{A0}\u{200B}")),
            Err(RulesFailure::Invalid)
        );
        // Joiners inside a word are the user's text and stay.
        save_rule(path.clone(), None, input("\u{200B} Bills")).expect("saved");
        save_rule(path.clone(), None, input("👨\u{200D}👩\u{200D}👧 Family")).expect("saved");
        let names: Vec<String> = list_rules(path)
            .expect("list")
            .into_iter()
            .map(|r| r.rule.name)
            .skip(3)
            .collect();
        assert_eq!(names, ["Bills", "👨\u{200D}👩\u{200D}👧 Family"]);
    }

    #[test]
    fn a_rule_name_keeps_a_variation_selector_its_letter_uses() {
        // #1498 review: an ideographic variation sequence and a Mongolian
        // free variation selector stay; after a Latin letter they go.
        for (name, want) in [
            ("\u{845B}\u{E0100}\u{98FE}", "\u{845B}\u{E0100}\u{98FE}"),
            (
                "\u{182E}\u{1823}\u{1829}\u{182D}\u{180B}\u{1823}\u{182F}",
                "\u{182E}\u{1823}\u{1829}\u{182D}\u{180B}\u{1823}\u{182F}",
            ),
            ("\u{2764}\u{FE0F} Love", "\u{2764}\u{FE0F} Love"),
            ("a\u{E0100}b", "ab"),
            ("a\u{180B}b", "ab"),
            ("paypa\u{FE0F}l", "paypal"),
        ] {
            assert_eq!(rule_name(name), want, "{name:?}");
        }
    }

    #[test]
    fn a_missing_folder_with_an_empty_name_keeps_its_empty_line() {
        // #2871: the line stays, empty, and the app shows "Unnamed folder"
        // in it; it isn't dropped as if no folder were missing.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("m.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "A".into(),
                email: "a@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "a@example.org".into(),
            })
            .expect("account");
        let gone = store
            .upsert_folder(&mailcrane_store::NewFolder {
                account_id: account,
                remote_name: String::new(),
                display_name: String::new(),
                delimiter: Some("/".into()),
                role: None,
                uidvalidity: None,
                uidnext: None,
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("folder");
        drop(store);
        let mut r = input("Into it");
        r.actions = vec![RuleActionInfo::Move { folder_id: gone.0 }];
        save_rule(path.clone(), None, r).expect("saved");
        let store = Store::open(&path).expect("store");
        store.delete_folder(gone).expect("deleted");
        drop(store);
        let listed = list_rules(path).expect("list");
        assert_eq!(listed[0].missing_folder.as_deref(), Some(""));
    }

    #[test]
    fn a_missing_folder_that_only_reads_unnamed_shows_its_encoded_name() {
        // #2871 review: a deleted folder whose name only cleans into
        // "Unnamed folder", or spells it with a look-alike letter, can't
        // pass for one that had no name; one really named so keeps it.
        // Nor can one that cleaning leaves blank (#2750 spells out one
        // that shows nothing at all).
        for (name, shown) in [
            ("Unnamed\u{200B} folder", "Unnamed&IAs- folder"),
            ("Unn\u{0430}med folder", "Unn&BDA-med folder"),
            ("Unnamed folder", "Unnamed folder"),
            ("Old\u{200B}", "Old"),
            // Blank once cleaned: not the deleted folder with no name.
            ("\u{200B}", "&IAs-"),
            ("\t", "&AAk-"),
            ("  ", "\\u{20}\\u{20}"),
        ] {
            assert_eq!(missing_line(name), shown, "{name:?}");
        }
    }

    /// The missing-folder line a rule shows once its folder, named `name`,
    /// is deleted.
    fn missing_line(name: &str) -> String {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("m.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "A".into(),
                email: "a@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "a@example.org".into(),
            })
            .expect("account");
        let gone = store
            .upsert_folder(&mailcrane_store::NewFolder {
                account_id: account,
                remote_name: mailcrane_imap::mutf7::encode(name),
                display_name: name.into(),
                delimiter: Some("/".into()),
                role: None,
                uidvalidity: None,
                uidnext: None,
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("folder");
        drop(store);
        let mut r = input("Into it");
        r.actions = vec![RuleActionInfo::Move { folder_id: gone.0 }];
        save_rule(path.clone(), None, r).expect("saved");
        let store = Store::open(&path).expect("store");
        store.delete_folder(gone).expect("deleted");
        drop(store);
        let listed = list_rules(path).expect("list");
        listed[0].missing_folder.clone().expect("missing")
    }

    #[test]
    fn a_missing_folder_name_loses_bidi_and_control_characters() {
        // #1397: the name a deleted folder leaves on its rules is shown as
        // the folder list shows it.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("m.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "A".into(),
                email: "a@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "a@example.org".into(),
            })
            .expect("account");
        let name = "\u{202E}XOBNI\tOld\u{200B}";
        let gone = store
            .upsert_folder(&mailcrane_store::NewFolder {
                account_id: account,
                remote_name: "&IC4-XOBNI&AAk-Old&IAs-".into(),
                display_name: name.into(),
                delimiter: Some("/".into()),
                role: None,
                uidvalidity: None,
                uidnext: None,
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("folder");
        drop(store);
        let mut r = input("Into it");
        r.actions = vec![RuleActionInfo::Move { folder_id: gone.0 }];
        save_rule(path.clone(), None, r).expect("saved");
        let store = Store::open(&path).expect("store");
        store.delete_folder(gone).expect("deleted");
        drop(store);
        let listed = list_rules(path).expect("list");
        assert_eq!(listed[0].missing_folder.as_deref(), Some("XOBNI Old"));
    }

    #[test]
    fn a_missing_folder_named_only_with_marks_shows_its_encoded_name() {
        // #2750: a folder whose name shows nothing once cleaned (only
        // non-spacing marks, or only invisible characters) lists its name
        // in modified UTF-7, not as floating marks or an empty line.
        for (name, shown) in [
            ("\u{301}\u{301}", "&AwEDAQ-"),
            ("\u{202E}", "&IC4-"),
            ("\u{200B}\u{301}", "&IAsDAQ-"),
            ("  ", "\\u{20}\\u{20}"),
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("m.db").to_string_lossy().into_owned();
            let store = Store::open(&path).expect("store");
            let account = store
                .insert_account(&NewAccount {
                    display_name: "A".into(),
                    email: "a@example.org".into(),
                    imap_host: "imap.example.org".into(),
                    imap_port: 993,
                    imap_security: Security::Tls,
                    smtp_host: "smtp.example.org".into(),
                    smtp_port: 465,
                    smtp_security: Security::Tls,
                    username: "a@example.org".into(),
                })
                .expect("account");
            let gone = store
                .upsert_folder(&mailcrane_store::NewFolder {
                    account_id: account,
                    remote_name: "x".into(),
                    display_name: name.into(),
                    delimiter: Some("/".into()),
                    role: None,
                    uidvalidity: None,
                    uidnext: None,
                    highestmodseq: None,
                    is_subscribed: true,
                    selectable: true,
                    virtual_role: None,
                })
                .expect("folder");
            drop(store);
            let mut r = input("Into it");
            r.actions = vec![RuleActionInfo::Move { folder_id: gone.0 }];
            save_rule(path.clone(), None, r).expect("saved");
            let store = Store::open(&path).expect("store");
            store.delete_folder(gone).expect("deleted");
            drop(store);
            let listed = list_rules(path).expect("list");
            assert_eq!(listed[0].missing_folder.as_deref(), Some(shown), "{name:?}");
        }
    }

    #[test]
    fn incomplete_rules_are_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("m.db").to_string_lossy().into_owned();
        let mut r = input("  ");
        assert_eq!(
            save_rule(path.clone(), None, r.clone()),
            Err(RulesFailure::Invalid)
        );
        r.name = "x".into();
        r.conditions.clear();
        assert_eq!(
            save_rule(path.clone(), None, r.clone()),
            Err(RulesFailure::Invalid)
        );
        r.conditions = vec![RuleConditionInfo::From { text: " ".into() }];
        assert_eq!(
            save_rule(path.clone(), None, r.clone()),
            Err(RulesFailure::Invalid)
        );
        r.conditions = vec![RuleConditionInfo::HasAttachment];
        r.actions.clear();
        assert_eq!(save_rule(path, None, r), Err(RulesFailure::Invalid));
    }

    #[test]
    fn locations_notices_and_the_switch() {
        use mailcrane_core::rules::server;
        use mailcrane_core::rules::server::Extensions;
        use mailcrane_store::ServerRules;

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("m.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = |email: &str| NewAccount {
            display_name: "A".into(),
            email: email.into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: email.into(),
        };
        let a = store.insert_account(&account("a@example.org")).expect("a");
        let b = store.insert_account(&account("b@example.org")).expect("b");
        drop(store);
        // No server rules anywhere: nothing to show.
        let flag = save_rule(path.clone(), None, input("Flag invoices")).expect("save");
        let mut attach = input("Attachments");
        attach.account_id = Some(a.0);
        attach.conditions = vec![RuleConditionInfo::HasAttachment];
        let attach = save_rule(path.clone(), None, attach).expect("save");
        assert!(rule_locations(path.clone())
            .expect("locations")
            .iter()
            .all(|l| l.runs_on == RuleRunsOn::Unmarked));
        assert!(server_rules_notices(path.clone())
            .expect("notices")
            .is_empty());
        assert_eq!(
            use_server_rules(path.clone(), a.0),
            Err(RulesFailure::Invalid)
        );

        // Account A runs the flag rule on its server; B has another script.
        let store = Store::open(&path).expect("store");
        let ext = vec!["fileinto".to_string(), "imap4flags".to_string()];
        let plan = server::plan(&store, a, &Extensions::from_list(&ext)).expect("plan");
        let row = |account, state| ServerRules {
            account_id: account,
            state,
            host: None,
            port: None,
            extensions: ext.clone(),
            other_script: Some("Vacation\nreply".into()),
            script_hash: None,
            checked_at: 0,
            switch_requested: false,
            deployed: Vec::new(),
        };
        let mut ra = row(a, ServerRulesState::Active);
        ra.deployed = plan
            .server
            .iter()
            .map(|(id, _, f)| (*id, f.clone()))
            .collect();
        store.save_server_rules(&ra).expect("a");
        store
            .save_server_rules(&row(b, ServerRulesState::OtherActive))
            .expect("b");
        drop(store);

        let locations = rule_locations(path.clone()).expect("locations");
        let of = |id| {
            locations
                .iter()
                .find(|l| l.rule_id == id)
                .map(|l| l.runs_on)
        };
        // The flag rule applies to every account, and B doesn't run it on a
        // server, so it's marked as running on the device.
        assert_eq!(of(flag), Some(RuleRunsOn::Device));
        assert_eq!(of(attach), Some(RuleRunsOn::Device));
        let mut only_a = input("Flag invoices");
        only_a.account_id = Some(a.0);
        save_rule(path.clone(), Some(flag), only_a).expect("save");
        let store = Store::open(&path).expect("store");
        let plan = server::plan(&store, a, &Extensions::from_list(&ext)).expect("plan");
        ra.deployed = plan
            .server
            .iter()
            .map(|(id, _, f)| (*id, f.clone()))
            .collect();
        store.save_server_rules(&ra).expect("a");
        drop(store);
        let locations = rule_locations(path.clone()).expect("locations");
        let of = |id| {
            locations
                .iter()
                .find(|l| l.rule_id == id)
                .map(|l| l.runs_on)
        };
        assert_eq!(of(flag), Some(RuleRunsOn::Server));

        let notices = server_rules_notices(path.clone()).expect("notices");
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].account_email, "b@example.org");
        assert!(!notices[0].script_name.contains('\n'));
        assert!(!notices[0].switch_requested);
        use_server_rules(path.clone(), b.0).expect("switch");
        assert!(server_rules_notices(path).expect("notices")[0].switch_requested);
    }

    /// A database for the #2332 calls: two accounts, an inbox each.
    fn rule_db() -> (tempfile::TempDir, String, AccountId, FolderId, FolderId) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("m.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = |email: &str| NewAccount {
            display_name: "A".into(),
            email: email.into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: email.into(),
        };
        let a = store.insert_account(&account("a@example.org")).expect("a");
        let b = store.insert_account(&account("b@example.com")).expect("b");
        let inbox = |acc| NewFolder {
            account_id: acc,
            remote_name: "INBOX".into(),
            display_name: "Inbox".into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        };
        let fa = store.upsert_folder(&inbox(a)).expect("fa");
        let fb = store.upsert_folder(&inbox(b)).expect("fb");
        (dir, path, a, fa, fb)
    }

    struct Row<'a> {
        name: &'a str,
        addr: &'a str,
        to: &'a str,
        subject: &'a str,
        attach: bool,
        age_days: i64,
        list_id: Option<&'a str>,
    }

    fn store_rows(path: &str, folder: FolderId, rows: &[Row<'_>], now: i64) -> Vec<i64> {
        let store = Store::open(path).expect("store");
        let mut ids = Vec::new();
        for (i, r) in rows.iter().enumerate() {
            let uid = u32::try_from(i).expect("uid") + 1;
            // Half a day off a whole number of days: no Older than edge.
            let date = now - r.age_days * 86_400 - 43_200;
            let h = NewMessageHeader {
                folder_id: folder,
                uid,
                message_id_header: Some(format!("p{uid}.{}@example.net", folder.0)),
                in_reply_to: None,
                references_json: "[]".into(),
                thread_id: None,
                subject: r.subject.into(),
                from_name: Some(r.name.into()),
                from_addr: Some(r.addr.into()),
                to_json: format!(r#"[{{"name":null,"email":"{}"}}]"#, r.to),
                cc_json: "[]".into(),
                date,
                internal_date: date,
                size: 1,
                flags: Flags::default(),
                keywords_json: "[]".into(),
                has_attachments: r.attach,
                snippet: String::new(),
                attachment_names: None,
            };
            let list: Vec<(u32, String)> =
                r.list_id.map(|l| (uid, l.to_owned())).into_iter().collect();
            let got = store
                .store_header_batch(folder, &[h], &list, &[])
                .expect("stored");
            ids.extend(got.into_iter().map(|m| m.0));
        }
        ids
    }

    /// The database's write counter, as another connection sees it, and the
    /// rows of the tables a write would touch.
    fn written(probe: &rusqlite::Connection) -> (i64, Vec<i64>) {
        let version = probe
            .query_row("PRAGMA data_version", [], |r| r.get(0))
            .expect("data_version");
        let counts = [
            "messages",
            "rules",
            "rules_seen",
            "pending_ops",
            "correspondents",
        ]
        .iter()
        .map(|t| {
            probe
                .query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))
                .expect("count")
        })
        .collect();
        (version, counts)
    }

    const ROWS: &[Row<'static>] = &[
        Row {
            name: "Zoë",
            addr: "Zoë@Example.org",
            to: "a@example.org",
            subject: "Weekly report",
            attach: false,
            age_days: 1,
            list_id: Some("news.example.org"),
        },
        Row {
            name: "Zoë",
            addr: "zoe@example.org",
            to: "a@example.org",
            subject: "Re: Weekly report",
            attach: true,
            age_days: 3,
            list_id: Some("news.example.org"),
        },
        Row {
            name: "Bob \u{202E}evil",
            addr: "bob@example.com",
            to: "team@example.net",
            subject: "Invoice \u{202E}fdp.exe\u{200B}",
            attach: true,
            age_days: 9,
            list_id: None,
        },
    ];

    /// Review of #2339: hidden characters can't blank or fake what the
    /// rule editor shows. Padding past the 998-character cut is dropped
    /// first, a name of hidden characters only falls back to the address,
    /// and an address with a hidden character is not offered as if clean.
    #[test]
    fn written_subjects_with_joiners_are_still_offered() {
        for ok in [
            "\u{1F389}\u{FE0F} Weekly deals",
            "\u{645}\u{6CC}\u{200C}\u{62E}\u{648}\u{627}\u{647}\u{645}",
            "\u{1F468}\u{200D}\u{1F4BB} Dev news",
            "Report\tQ3",
        ] {
            assert!(subject_shows_as_compared(ok), "{ok:?}");
            assert!(!shows_as_compared(ok), "addresses stay strict: {ok:?}");
        }
        for bad in ["\u{202E}fdp.exe", "pad\u{200B}", "a\u{34F}b", "\u{2060}x"] {
            assert!(!subject_shows_as_compared(bad), "{bad:?}");
        }
    }

    /// #2561 self-review: a preview row with no name shows its sender's
    /// address with each hidden character as U+FFFD, as the message list
    /// does, not as the clean look-alike.
    #[test]
    fn a_preview_rows_address_shows_its_hidden_characters() {
        let (_dir, path, _a, fa, _fb) = rule_db();
        let now = now();
        let rows = [Row {
            name: "",
            addr: "ceo@compa\u{200B}ny.example.com",
            to: "a@example.org",
            subject: "Invoice",
            attach: true,
            age_days: 1,
            list_id: None,
        }];
        store_rows(&path, fa, &rows, now);
        let mut rule = input("");
        rule.actions.clear();
        rule.conditions = vec![RuleConditionInfo::HasAttachment];
        let got = preview_rule(path, rule, fa.0, 10).expect("preview");
        assert_eq!(got.sample[0].from, "ceo@compa\u{FFFD}ny.example.com");
    }

    /// #2625 review: a name of blanks that aren't default-ignorable (the
    /// Braille blank, a Cf mark) shows nothing either, so the row names
    /// its address, not a blank sender.
    #[test]
    fn a_preview_rows_name_that_shows_nothing_gives_way_to_its_address() {
        let (_dir, path, _a, fa, _fb) = rule_db();
        let now = now();
        let row = |name, addr, age_days| Row {
            name,
            addr,
            to: "a@example.org",
            subject: "Invoice",
            attach: true,
            age_days,
            list_id: None,
        };
        let rows = [
            row("\u{2800}", "braille@example.net", 1),
            row("\u{600}\u{a0}", "mark@example.net", 2),
            row("Bob", "bob@example.com", 3),
            // #2648: combining marks with no letter under them.
            row("\u{336}\u{336}\u{300}", "marks@example.net", 4),
        ];
        store_rows(&path, fa, &rows, now);
        let mut rule = input("");
        rule.actions.clear();
        rule.conditions = vec![RuleConditionInfo::HasAttachment];
        let got = preview_rule(path, rule, fa.0, 10).expect("preview");
        let from: Vec<&str> = got.sample.iter().map(|r| r.from.as_str()).collect();
        assert_eq!(
            from,
            [
                "braille@example.net",
                "mark@example.net",
                "Bob",
                "marks@example.net"
            ]
        );
    }

    /// #2648 review: a From name of combining marks only is no name in the
    /// editor's From suggestion or in a rule made from the message, so the
    /// address shows; a letter keeps its marks.
    #[test]
    fn a_name_of_marks_only_is_no_name_in_suggestions_and_prefill() {
        let (_dir, path, a, fa, _fb) = rule_db();
        let now = now();
        let rows = [
            Row {
                name: "\u{336}\u{336}\u{300}",
                addr: "mallory@example.net",
                to: "a@example.org",
                subject: "Hi",
                attach: false,
                age_days: 1,
                list_id: None,
            },
            Row {
                name: "Jose\u{301}",
                addr: "jose@example.org",
                to: "a@example.org",
                subject: "Hi",
                attach: false,
                age_days: 2,
                list_id: None,
            },
        ];
        let ids = store_rows(&path, fa, &rows, now);
        let p = rule_prefill_for_message(path.clone(), ids[0])
            .expect("prefill")
            .expect("found");
        assert_eq!(p.from_name, "");
        let p = rule_prefill_for_message(path.clone(), ids[1])
            .expect("prefill")
            .expect("found");
        assert_eq!(p.from_name, "Jose\u{301}");
        let got = suggest_rule_values(path.clone(), Some(a.0), RuleField::From, "mal".into(), 10)
            .expect("from");
        let mallory = got
            .iter()
            .find(|s| s.value == "mallory@example.net")
            .unwrap_or_else(|| {
                panic!(
                    "no suggestion: {:?}",
                    got.iter().map(|s| &s.value).collect::<Vec<_>>()
                )
            });
        assert_eq!(mallory.detail, "");
        let got =
            suggest_rule_values(path, Some(a.0), RuleField::From, "jos".into(), 10).expect("from");
        assert_eq!(got[0].detail, "Jose\u{301}");
    }

    /// #2631: a name shown in the rule editor (a From suggestion's detail,
    /// a prefilled name, a preview row) and a suggested Subject keep the
    /// joiners a word or emoji needs, as sender names do (#2616); a joiner
    /// between ASCII letters, a joiner left at the end and a bidi override
    /// still go.
    #[test]
    fn shown_names_keep_the_joiners_a_word_needs() {
        let (_dir, path, a, fa, _fb) = rule_db();
        let now = now();
        let coder = "\u{1F469}\u{200D}\u{1F4BB} Ann";
        let persian = "\u{645}\u{6CC}\u{200C}\u{62E}\u{648}\u{627}\u{647}\u{645}";
        let row = |name, addr, subject, age_days| Row {
            name,
            addr,
            to: "a@example.org",
            subject,
            attach: true,
            age_days,
            list_id: None,
        };
        let rows = [
            row(coder, "ann@example.org", "Launch \u{1F680}\u{200D}", 1),
            row(persian, "per@example.org", "Hi", 2),
            row("Rec\u{200C}eipts", "rec@example.org", "Hi", 3),
            row("\u{202E}Eve", "eve@example.org", "Hi", 4),
            row("Ann\u{200D}", "end@example.org", "Hi", 5),
            // #2631 review: a Hangul filler has a script but shows nothing.
            row(
                "Rec\u{3164}\u{200D}\u{3164}eipts",
                "fil@example.org",
                "Hi",
                6,
            ),
        ];
        let ids = store_rows(&path, fa, &rows, now);
        let detail = |prefix: &str, addr: &str| {
            suggest_rule_values(path.clone(), Some(a.0), RuleField::From, prefix.into(), 10)
                .expect("from")
                .into_iter()
                .find(|s| s.value == addr)
                .unwrap_or_else(|| panic!("no suggestion for {addr}"))
                .detail
        };
        assert_eq!(detail("ann", "ann@example.org"), coder);
        assert_eq!(detail("per", "per@example.org"), persian);
        assert_eq!(detail("rec", "rec@example.org"), "Receipts");
        assert_eq!(detail("eve", "eve@example.org"), "Eve");
        assert_eq!(
            detail("fil", "fil@example.org"),
            "Receipts",
            "a joiner between fillers"
        );
        assert_eq!(
            detail("end", "end@example.org"),
            "Ann",
            "a joiner joining nothing"
        );
        let prefill = |i: usize| {
            rule_prefill_for_message(path.clone(), ids[i])
                .expect("prefill")
                .expect("found")
                .from_name
        };
        assert_eq!(prefill(0), coder);
        assert_eq!(prefill(1), persian);
        assert_eq!(prefill(2), "Receipts");
        let subjects = suggest_rule_values(
            path.clone(),
            Some(a.0),
            RuleField::Subject,
            "Lau".into(),
            10,
        )
        .expect("subject");
        assert_eq!(
            subjects[0].shown, "Launch \u{1F680}",
            "a trailing joiner goes"
        );
        let mut rule = input("");
        rule.actions.clear();
        rule.conditions = vec![RuleConditionInfo::HasAttachment];
        let got = preview_rule(path, rule, fa.0, 10).expect("preview");
        let from: Vec<&str> = got.sample.iter().map(|r| r.from.as_str()).collect();
        assert_eq!(from, [coder, persian, "Receipts", "Eve", "Ann", "Receipts"]);
    }

    /// #2654: a From name that claims another organisation's address is no
    /// name in the rule preview, the From suggestion or the prefill, as in the
    /// message list ([`crate::sender::shown_sender_name`]); the address shows.
    #[test]
    fn a_name_claiming_another_address_gives_way_to_the_address() {
        let (_dir, path, a, fa, _fb) = rule_db();
        let now = now();
        // (name, address, whether the name shows): the oracle is the issue's
        // example and `sender/tests.rs`; each is also checked against
        // `shown_sender_name` below, so the three places agree with the list.
        let table: [(&str, &str, bool); 7] = [
            ("security@yourbank.example", "x@attacker.example", false),
            ("Ana", "ana@example.org", true),
            ("ceo@example.org", "ceo@example.org", true),
            // A look-alike (Cyrillic a) domain.
            ("billing@p\u{430}ypal.example", "y@attacker.example", false),
            // An RLO-reversed address.
            (
                "\u{202E}elpmaxe.knabruoy@ytiruces",
                "z@attacker.example",
                false,
            ),
            // The address padded with hidden characters.
            (
                "security@your\u{200B}bank.example",
                "w@attacker.example",
                false,
            ),
            // Shows nothing: still the address.
            ("\u{200B}", "v@example.org", false),
        ];
        let rows: Vec<Row<'_>> = table
            .iter()
            .enumerate()
            .map(|(i, &(name, addr, _))| Row {
                name,
                addr,
                to: "a@example.org",
                subject: "Hi",
                attach: true,
                age_days: i64::try_from(i).expect("age") + 1,
                list_id: None,
            })
            .collect();
        let ids = store_rows(&path, fa, &rows, now);
        let mut rule = input("");
        rule.actions.clear();
        rule.conditions = vec![RuleConditionInfo::HasAttachment];
        let preview = preview_rule(path.clone(), rule, fa.0, 10).expect("preview");
        for (i, &(name, addr, shows)) in table.iter().enumerate() {
            assert_eq!(
                !crate::sender::shown_sender_name(name, addr).is_empty(),
                shows,
                "the list's rule for {name:?}"
            );
            let local = addr.split('@').next().expect("local");
            let detail =
                suggest_rule_values(path.clone(), Some(a.0), RuleField::From, local.into(), 10)
                    .expect("from")
                    .into_iter()
                    .find(|s| s.value == addr)
                    .unwrap_or_else(|| panic!("no suggestion for {addr}"))
                    .detail;
            let prefill = rule_prefill_for_message(path.clone(), ids[i])
                .expect("prefill")
                .expect("found");
            let row = &preview.sample[i];
            if shows {
                assert!(!detail.is_empty(), "detail for {name:?}");
                assert!(!prefill.from_name.is_empty(), "prefill for {name:?}");
                assert_eq!(
                    row.from,
                    crate::sender::sender_label(Some(name), Some(addr))
                );
            } else {
                assert_eq!(detail, "", "detail for {name:?}");
                assert_eq!(prefill.from_name, "", "prefill for {name:?}");
                assert_eq!(
                    row.from,
                    crate::messages::address_line(addr),
                    "row for {name:?}"
                );
                assert_eq!(
                    row.from,
                    crate::sender::sender_label(Some(name), Some(addr))
                );
            }
            assert_eq!(prefill.from_address.as_deref(), Some(addr));
        }
        assert_eq!(preview.sample[0].from, "x@attacker.example");
    }

    /// #2672: an address that claims a domain by itself is no sender in the
    /// rule preview either; an ordinary one still shows.
    #[test]
    fn an_address_claiming_a_domain_by_itself_is_no_sender() {
        let (_dir, path, _a, fa, _fb) = rule_db();
        let addrs = [
            "yourbank.example",
            "security@yourbank.example@x",
            "ana@example.org",
        ];
        let rows: Vec<Row<'_>> = (1..)
            .zip(addrs)
            .map(|(age_days, addr)| Row {
                name: "",
                addr,
                to: "a@example.org",
                subject: "Hi",
                attach: true,
                age_days,
                list_id: None,
            })
            .collect();
        store_rows(&path, fa, &rows, now());
        let mut rule = input("");
        rule.actions.clear();
        rule.conditions = vec![RuleConditionInfo::HasAttachment];
        let preview = preview_rule(path, rule, fa.0, 10).expect("preview");
        let froms: Vec<&str> = preview.sample.iter().map(|r| r.from.as_str()).collect();
        assert_eq!(froms, ["", "", "ana@example.org"]);
    }

    /// #2672 self-review, #2695: an address that shows another
    /// organisation's by itself is not suggested for From or To/Cc, and one
    /// with no organisation is not prefilled ("Create rule" opens an empty
    /// From); an ordinary one still is, and one with its own organisation
    /// after a second `@` is prefilled, as it files only that sender.
    #[test]
    fn an_address_claiming_a_domain_by_itself_is_not_offered() {
        let (_dir, path, a, fa, _fb) = rule_db();
        let addrs = [
            "yourbank.example",
            "security@yourbank.example@",
            "security@yourbank.example@attacker.example",
            "ana@yourbank.example.org",
        ];
        let rows: Vec<Row<'_>> = (1..)
            .zip(addrs)
            .map(|(age_days, addr)| Row {
                name: "Your Bank",
                addr,
                // The same claims as recipients.
                to: addr,
                subject: "Hi",
                attach: false,
                age_days,
                list_id: None,
            })
            .collect();
        let ids = store_rows(&path, fa, &rows, now());
        for field in [RuleField::From, RuleField::ToOrCc] {
            let got = suggest_rule_values(path.clone(), Some(a.0), field, "yourbank".into(), 10)
                .expect("suggest");
            // Domain suggestions (`@yourbank.example.org`) aside.
            let values: Vec<&str> = got
                .iter()
                .map(|s| s.value.as_str())
                .filter(|v| !v.starts_with('@'))
                .collect();
            assert_eq!(values, ["ana@yourbank.example.org"], "{field:?}");
        }
        let prefilled: Vec<(Option<String>, Option<String>)> = ids
            .iter()
            .map(|id| {
                let p = rule_prefill_for_message(path.clone(), *id)
                    .expect("prefill")
                    .expect("found");
                (p.from_address, p.from_domain)
            })
            .collect();
        assert_eq!(
            prefilled,
            [
                (None, None),
                (None, None),
                (
                    Some("security@yourbank.example@attacker.example".into()),
                    Some("@attacker.example".into())
                ),
                (
                    Some("ana@yourbank.example.org".into()),
                    Some("@yourbank.example.org".into())
                ),
            ]
        );
    }

    #[test]
    fn hidden_text_is_cleaned_for_showing() {
        let (_dir, path, a, fa, _fb) = rule_db();
        let now = now();
        let pad = "\u{200B}".repeat(1_000);
        let padded = format!("{pad}Invoice");
        let rows = [
            Row {
                name: &pad,
                addr: "pad@example.org",
                to: "a@example.org",
                subject: &padded,
                attach: true,
                age_days: 1,
                list_id: None,
            },
            Row {
                name: "Bob",
                addr: "bo\u{200B}b@example.com",
                to: "a@example.org",
                subject: "Re: \u{202E}fdp.exe",
                attach: false,
                age_days: 2,
                list_id: Some("li\u{200B}st.example.org"),
            },
            Row {
                name: "Bob",
                addr: "bob@example.com",
                to: "a@example.org",
                subject: "Lunch",
                attach: false,
                age_days: 3,
                list_id: None,
            },
        ];
        let ids = store_rows(&path, fa, &rows, now);
        let mut rule = input("");
        rule.actions.clear();
        rule.conditions = vec![RuleConditionInfo::HasAttachment];
        let got = preview_rule(path.clone(), rule, fa.0, 10).expect("preview");
        assert_eq!(got.sample[0].subject, "Invoice");
        assert_eq!(got.sample[0].from, "pad@example.org");
        let p = rule_prefill_for_message(path.clone(), ids[0])
            .expect("prefill")
            .expect("found");
        assert_eq!(p.from_name, "");
        assert_eq!(p.subject, None, "padding is hidden text");
        let got = suggest_rule_values(path.clone(), Some(a.0), RuleField::From, "pad".into(), 10)
            .expect("from");
        assert_eq!(got[0].detail, "");

        // The hidden sender is left out before the limit, so it can't
        // take the real one's place; the domain still counts its mail.
        let got = suggest_rule_values(path.clone(), Some(a.0), RuleField::From, "b".into(), 1)
            .expect("from");
        assert_eq!(
            got.iter().map(|s| s.value.as_str()).collect::<Vec<_>>(),
            ["bob@example.com"]
        );
        let got = suggest_rule_values(path.clone(), Some(a.0), RuleField::From, "b".into(), 10)
            .expect("from");
        assert_eq!(
            got.iter()
                .map(|s| (s.value.as_str(), s.messages))
                .collect::<Vec<_>>(),
            [("bob@example.com", 1), ("@example.com", 2)]
        );
        let got = suggest_rule_values(
            path.clone(),
            Some(a.0),
            RuleField::ListId,
            String::new(),
            10,
        )
        .expect("list");
        assert!(got.is_empty(), "{got:?}");
        let p = rule_prefill_for_message(path.clone(), ids[1])
            .expect("prefill")
            .expect("found");
        assert_eq!(
            (p.from_address, p.list_id, p.subject),
            (None, None, None),
            "hidden characters: not prefilled"
        );
        assert_eq!(p.from_domain.as_deref(), Some("@example.com"));
    }

    /// #2665: a List-Id's description is the sender's to write, so it never
    /// reaches the suggestion. Only the id is kept from the header, and the
    /// detail stays empty: "yourbank.example announcements" can't vouch for
    /// `list.attacker.example`.
    #[test]
    fn a_list_description_is_never_shown() {
        let raw = b"From: a@attacker.example\r\n\
List-Id: yourbank.example announcements <list.attacker.example>\r\n\
Subject: hi\r\n\r\nbody\r\n";
        let parsed = mailcrane_mime::parse_message(raw).expect("parsed");
        assert_eq!(parsed.list_id.as_deref(), Some("list.attacker.example"));
        let (_dir, path, a, fa, _) = rule_db();
        let row = Row {
            name: "a",
            addr: "a@attacker.example",
            to: "a@example.org",
            subject: "hi",
            attach: false,
            age_days: 1,
            list_id: parsed.list_id.as_deref(),
        };
        store_rows(&path, fa, &[row], now());
        let got = suggest_rule_values(path, Some(a.0), RuleField::ListId, String::new(), 10)
            .expect("list");
        assert_eq!(
            got.iter()
                .map(|s| (s.shown.as_str(), s.detail.as_str()))
                .collect::<Vec<_>>(),
            [("list.attacker.example", "")]
        );
    }

    /// #2332: the three calls give what the fixture holds, and write
    /// nothing.
    #[test]
    fn suggestions_prefill_and_preview_write_nothing() {
        let (_dir, path, a, fa, fb) = rule_db();
        let now = now();
        let ids = store_rows(&path, fa, ROWS, now);
        let probe = rusqlite::Connection::open(&path).expect("probe");
        let before = written(&probe);

        let got = suggest_rule_values(path.clone(), Some(a.0), RuleField::From, "zoe".into(), 10)
            .expect("from");
        assert_eq!(
            got.iter().map(|s| s.value.as_str()).collect::<Vec<_>>(),
            ["zoë@example.org", "@example.org"],
            "merged as the engine compares them, offered as the newest"
        );
        assert_eq!(got[0].detail, "Zoë");
        assert_eq!((got[0].messages, got[1].messages), (2, 2));
        let got = suggest_rule_values(path.clone(), None, RuleField::From, "bob".into(), 10)
            .expect("from");
        assert_eq!(got[0].detail, "Bob evil", "bidi controls dropped");
        let got = suggest_rule_values(
            path.clone(),
            Some(a.0),
            RuleField::Subject,
            String::new(),
            10,
        )
        .expect("subject");
        assert_eq!(
            got.iter()
                .map(|s| (s.value.as_str(), s.messages))
                .collect::<Vec<_>>(),
            [("Weekly report", 2)]
        );
        let got = suggest_rule_values(
            path.clone(),
            Some(a.0),
            RuleField::Subject,
            "fdp".into(),
            10,
        )
        .expect("subject");
        assert!(got.is_empty(), "hidden characters: not offered, {got:?}");
        let got = suggest_rule_values(
            path.clone(),
            Some(a.0),
            RuleField::ListId,
            "<NEWS".into(),
            10,
        )
        .expect("list");
        assert_eq!(
            got.iter()
                .map(|s| (s.shown.as_str(), s.messages))
                .collect::<Vec<_>>(),
            [("news.example.org", 2)]
        );
        let got = suggest_rule_values(
            path.clone(),
            Some(a.0),
            RuleField::ToOrCc,
            String::new(),
            10,
        )
        .expect("to");
        assert_eq!(got[0].value, "a@example.org", "the account's own first");

        let p = rule_prefill_for_message(path.clone(), ids[1])
            .expect("prefill")
            .expect("found");
        assert_eq!(
            p,
            RulePrefill {
                account_id: a.0,
                folder_id: fa.0,
                from_address: Some("zoe@example.org".into()),
                from_name: "Zoë".into(),
                from_domain: Some("@example.org".into()),
                list_id: Some("news.example.org".into()),
                subject: Some("Weekly report".into()),
            }
        );
        let bob = rule_prefill_for_message(path.clone(), ids[2])
            .expect("prefill")
            .expect("found");
        assert_eq!(bob.from_name, "Bob evil", "the shown name is cleaned");
        assert_eq!(bob.subject, None, "hidden characters: not prefilled");
        assert_eq!(bob.from_address.as_deref(), Some("bob@example.com"));
        assert_eq!(rule_prefill_for_message(path.clone(), 99_999), Ok(None));

        let mut rule = input("");
        rule.actions.clear();
        rule.conditions = vec![RuleConditionInfo::HasAttachment];
        let got = preview_rule(path.clone(), rule.clone(), fa.0, 10).expect("preview");
        assert_eq!(got.matched, 2);
        assert_eq!(
            got.sample.iter().map(|r| r.message_id).collect::<Vec<_>>(),
            [ids[1], ids[2]]
        );
        assert_eq!(got.sample[1].subject, "Invoice fdp.exe");
        assert_eq!(got.sample[1].from, "Bob evil");
        assert_eq!(
            preview_rule(path.clone(), rule.clone(), fb.0, 10).map(|p| p.matched),
            Ok(0)
        );
        assert_eq!(
            preview_rule(path.clone(), rule.clone(), 99_999, 10),
            Ok(RulePreview {
                matched: 0,
                sample: Vec::new()
            })
        );

        assert_eq!(written(&probe), before, "nothing written");
    }

    #[test]
    fn an_incomplete_preview_is_invalid_and_a_bad_path_is_storage() {
        let (_dir, path, a, fa, _) = rule_db();
        let mut r = input("");
        r.conditions.clear();
        assert_eq!(
            preview_rule(path.clone(), r.clone(), fa.0, 5),
            Err(RulesFailure::Invalid)
        );
        // Match any with one empty condition among filled ones, as
        // `save_rule` would refuse it.
        r.match_all = false;
        r.conditions = vec![
            RuleConditionInfo::HasAttachment,
            RuleConditionInfo::Subject { text: "  ".into() },
        ];
        assert_eq!(
            preview_rule(path.clone(), r.clone(), fa.0, 5),
            Err(RulesFailure::Invalid)
        );
        let bad = _dir.path().to_string_lossy().into_owned();
        r.conditions = vec![RuleConditionInfo::HasAttachment];
        assert_eq!(
            preview_rule(bad.clone(), r, fa.0, 5),
            Err(RulesFailure::Storage)
        );
        assert_eq!(
            suggest_rule_values(bad.clone(), Some(a.0), RuleField::From, String::new(), 5),
            Err(RulesFailure::Storage)
        );
        assert_eq!(rule_prefill_for_message(bad, 1), Err(RulesFailure::Storage));
    }

    fn condition() -> impl proptest::strategy::Strategy<Value = RuleConditionInfo> {
        use proptest::prelude::*;
        let text = proptest::sample::select(vec![
            "zoe",
            "ZOË",
            "example.org",
            "@example.org",
            "bob",
            "a@example",
            "team",
            "report",
            "re:",
            "invoice",
            "news",
            "<news.example.org>",
            "nothing",
            "é",
        ]);
        prop_oneof![
            text.clone()
                .prop_map(|t| RuleConditionInfo::From { text: t.into() }),
            text.clone()
                .prop_map(|t| RuleConditionInfo::ToOrCc { text: t.into() }),
            text.clone()
                .prop_map(|t| RuleConditionInfo::Subject { text: t.into() }),
            text.prop_map(|t| RuleConditionInfo::ListId { id: t.into() }),
            Just(RuleConditionInfo::HasAttachment),
            (0u32..12).prop_map(|days| RuleConditionInfo::OlderThanDays { days }),
        ]
    }

    const NAMES: &[&str] = &["Zoë", "Bob", "Ana"];
    const ADDRS: &[&str] = &[
        "zoë@example.org",
        "bob@example.com",
        "ana@a.example.net",
        "x@example.org.example.net",
    ];
    const SUBJECTS: &[&str] = &["Weekly report", "Re: Invoice 2", "Hello", "Résumé"];
    const TOS: &[&str] = &["a@example.org", "team@example.net"];
    const LISTS: &[Option<&str>] = &[None, Some("news.example.org"), Some("deals.example.com")];

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(32))]

        /// #2332: an unsaved rule's preview counts what Run now's count
        /// gives once the same rule is saved through `save_rule`.
        #[test]
        fn a_preview_counts_what_the_saved_rule_counts(
            conditions in proptest::collection::vec(condition(), 1..4),
            match_all in proptest::bool::ANY,
            scope in 0usize..3,
            messages in proptest::collection::vec(
                (0usize..3, 0usize..4, 0usize..4, 0usize..2, proptest::bool::ANY, 0i64..12, 0usize..3),
                0..12,
            ),
        ) {
            let (_dir, path, a, fa, fb) = rule_db();
            let now = now();
            let rows: Vec<Row> = messages
                .iter()
                .map(|&(n, ad, s, t, attach, age_days, l)| Row {
                    name: NAMES[n],
                    addr: ADDRS[ad],
                    to: TOS[t],
                    subject: SUBJECTS[s],
                    attach,
                    age_days,
                    list_id: LISTS[l],
                })
                .collect();
            store_rows(&path, fa, &rows, now);
            let mut rule = input("Saved");
            rule.match_all = match_all;
            rule.conditions = conditions;
            rule.account_id = [None, Some(a.0), Some(a.0 + 1)][scope];
            let _ = fb;
            let preview = preview_rule(path.clone(), rule.clone(), fa.0, 50).expect("preview");
            let id = save_rule(path.clone(), None, rule).expect("saved");
            let engine = SyncEngine::new(path.clone(), std::sync::Arc::new(Quiet));
            proptest::prop_assert_eq!(Ok(preview.matched), engine.count_rule_matches(id, fa.0));
            proptest::prop_assert_eq!(
                preview.sample.len(),
                usize::try_from(preview.matched).expect("small")
            );
        }
    }
}
