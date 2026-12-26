//! The folder list, as the apps show it in the folder drawer: `list_folders`
//! returns an account's folders already in display order, with their depth
//! and unread counts.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use mailcrane_store::{AccountId, Folder, FolderRole as StoreRole, NewFolder, Store, VirtualRole};

use crate::messages::one_line;
use crate::sync::{SyncErrorKind, SyncFailure};
use mailcrane_core::folder_admin;
use mailcrane_core::lookalike::{has_latin_lookalike, latin_skeleton};
use mailcrane_mime::joiner::{VS15, VS16, ZWJ};

/// A zero-width non-joiner, which a Persian word can need (#2540).
const ZWNJ: char = '\u{200C}';

mod role_names {
    //! `ROLE_NAMES`: every name the apps show a standard folder by, in every
    //! shipped language (the `folder_*` strings `roleName()` uses), read
    //! from `android/app/src/main/res/values*/strings*.xml` by `build.rs`
    //! when the core builds (#1408). Sorted and without duplicates.
    //! `UNNAMED_NAMES` likewise: every language's name for a folder with no
    //! name (`folder_unnamed`, #2871).
    include!(concat!(env!("OUT_DIR"), "/role_names.rs"));
}
use role_names::{ROLE_NAMES, UNNAMED_NAMES};

/// A folder name as the apps show it (#1397). Modified UTF-7 (RFC 3501
/// §5.1.3) can encode any character, so a server can name a folder to look
/// like another: bidi controls (`&IC4-XOBNI`, U+202E then `XOBNI`, shows as
/// `INBOX`) and invisible characters ([`mailcrane_mime::is_invisible`],
/// such as a zero-width space in `IN&IAs-BOX`) are removed, and every other
/// control or blank, such as a TAB from `&AAk-` or a line separator, is a
/// space. A zero-width joiner stays where it joins two emoji, as in 👩‍💻, or
/// two letters of one non-Latin script ([`mailcrane_mime::is_kept_joiner`],
/// #1411); it can't sit next to a Latin letter, a digit or a blank there.
/// The variation selectors and every other default-ignorable code point go
/// too (#1498), except VS15 or VS16 right after an emoji, as in ❤️, or in a
/// keycap, and a variation selector the letter before it uses
/// ([`mailcrane_mime::is_kept_variation_selector`]: Mongolian after a
/// Mongolian letter, ideographic after a CJK ideograph), so a name typed
/// with one ([`folder_admin::joiner_in_word`]) shows as typed (#1498
/// review). So does a zero-width non-joiner inside a word of a non-Latin
/// script, as in Persian `می<U+200C>خواهم` (#2540): the same rule
/// ([`mailcrane_mime::joiner_in_word`]) as a typed name's.
/// Cut to length as [`one_line`] cuts it.
pub(crate) fn folder_name_line(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let visible: String = chars
        .iter()
        .enumerate()
        .filter(|&(i, &c)| {
            let hidden = mailcrane_mime::is_bidi_control(c) || mailcrane_mime::is_invisible(c);
            !hidden || mailcrane_mime::joiner_in_word(&chars, i)
        })
        .map(|(_, &c)| {
            if c.is_control() || c.is_whitespace() {
                ' '
            } else {
                c
            }
        })
        .collect();
    without_final_joiner(one_line(&visible))
}

/// A deleted folder's name, as [`folder_name_line`] shows it, unless it only
/// reads like the name the apps show a folder with no name by
/// ([`UNNAMED_NAMES`], #2871 review): cleaned, or a look-alike spelled
/// differently, it's shown in modified UTF-7 instead, as the folder list
/// shows it ([`tell_apart`]), so it can't pass for a deleted folder that had
/// no name. Only the decoded name is kept, so it's encoded from that. A name
/// that shows nothing at all is the rules line's to spell out (#2750).
pub(crate) fn shown_not_unnamed(name: &str) -> String {
    let shown = folder_name_line(name);
    let key = look_key(&shown);
    let reads_unnamed = !key.is_empty()
        && UNNAMED_NAMES
            .iter()
            .any(|n| look_key(&folder_name_line(n)) == key);
    if !reads_unnamed {
        return shown;
    }
    let cleaned = name.chars().any(cleaned_away);
    let spelled_apart = has_latin_lookalike(name)
        && !UNNAMED_NAMES
            .iter()
            .any(|n| spelling_key(&folder_name_line(n)) == spelling_key(&shown));
    if cleaned || spelled_apart {
        one_line(&mailcrane_imap::mutf7::encode(name))
    } else {
        shown
    }
}

/// `name` without a zero-width joiner or non-joiner at its end, where
/// cutting to length can leave one with nothing to join (#2540).
fn without_final_joiner(mut name: String) -> String {
    while name.ends_with([ZWJ, ZWNJ]) {
        name.pop();
    }
    name
}

/// Folders nested deeper than this are shown at this depth, so a hostile
/// server can't push names off the screen.
pub const MAX_DEPTH: u32 = 8;

/// What a standard folder is for. The apps show a translated name and an
/// icon for these instead of the server's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FolderRole {
    /// Inbox.
    Inbox,
    /// Drafts.
    Drafts,
    /// Sent mail.
    Sent,
    /// Archive.
    Archive,
    /// Spam or junk.
    Spam,
    /// Trash.
    Trash,
    /// All mail.
    AllMail,
    /// Starred (flagged) mail, a virtual folder such as Gmail's (#390).
    Starred,
    /// Gmail's Important, a virtual folder (#390).
    Important,
}

impl From<StoreRole> for FolderRole {
    fn from(role: StoreRole) -> Self {
        match role {
            StoreRole::Inbox => Self::Inbox,
            StoreRole::Drafts => Self::Drafts,
            StoreRole::Sent => Self::Sent,
            StoreRole::Archive => Self::Archive,
            StoreRole::Spam => Self::Spam,
            StoreRole::Trash => Self::Trash,
            StoreRole::All => Self::AllMail,
        }
    }
}

impl FolderRole {
    /// What the apps show the folder as: its role, or for a virtual folder
    /// such as Gmail's Starred, that (#390). The store keeps the two apart,
    /// so a virtual folder never has a role that actions look up.
    fn of(details: &NewFolder) -> Option<Self> {
        details.role.map(Self::from).or(match details.virtual_role {
            Some(VirtualRole::Starred) => Some(Self::Starred),
            Some(VirtualRole::Important) => Some(Self::Important),
            None => None,
        })
    }

    /// Position among the standard folders, which come before all others.
    /// Starred and Important follow the inbox, where Gmail shows them (#390).
    fn rank(self) -> u8 {
        match self {
            Self::Inbox => 0,
            Self::Starred => 1,
            Self::Important => 2,
            Self::Drafts => 3,
            Self::Sent => 4,
            Self::Archive => 5,
            Self::Spam => 6,
            Self::Trash => 7,
            Self::AllMail => 8,
        }
    }
}

/// One row of the folder list.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FolderSummary {
    /// Row id of the folder.
    pub id: i64,
    /// Decoded name to show, relative to the folder it's nested under. For
    /// standard folders the apps show a translated name instead.
    pub display_name: String,
    /// What the apps show the folder as: its standard role, or for a virtual
    /// folder `Starred` or `Important` (#390). Not "can take moves": see
    /// [`FolderSummary::can_take_moves`].
    pub role: Option<FolderRole>,
    /// How far to indent: 0 for top-level and standard folders, at most
    /// [`MAX_DEPTH`].
    pub depth: u32,
    /// Messages in the folder that are not `\Seen`.
    pub unread_count: u32,
    /// Whether it can be renamed, moved and deleted (M4-22): not a standard
    /// folder or one holding one, and the account supports it.
    #[uniffi(default = false)]
    pub can_change: bool,
    /// Whether messages can be moved into it. `false` for a virtual folder
    /// such as Gmail's Starred or Important (#390): the core refuses such a
    /// move or rule, and the apps leave it out of their pickers.
    #[uniffi(default = true)]
    pub can_take_moves: bool,
    /// Whether a folder can be created under it: `false` for a virtual
    /// folder, which the core refuses as a parent (#461). Decided by the core
    /// (`folder_admin::can_hold_subfolders`), so the apps don't (#502).
    #[uniffi(default = true)]
    pub can_hold_subfolders: bool,
    /// Which of several siblings the app shows as "Unnamed folder" this one
    /// is, counting from 1 in list order; 0 for any other row (#2757). Set
    /// only when the name shows nothing (`display_name` is then empty) and
    /// another sibling shows nothing too, so the apps can show "Unnamed
    /// folder 2" and "Unnamed folder 3" instead of two identical rows. The
    /// number is the row's place among them, so it can change when a
    /// sibling is added or removed.
    #[uniffi(default = 0)]
    pub unnamed_number: u32,
    /// The folder's own name, for the apps to start a Rename field with,
    /// when [`FolderSummary::display_name`] is not a name the user typed:
    /// a name that shows nothing shows its encoded form instead (#2653),
    /// and renaming to that text would rename the folder on the server
    /// (#2653 review). `None` when `display_name` is the one to start with.
    #[uniffi(default = None)]
    pub editable_name: Option<String>,
}

/// Lists the account's folders in display order: Inbox, Starred, Important,
/// Drafts, Sent, Archive, Spam, Trash, All mail, then every other folder alphabetically
/// (ignoring case) with children right under their parent. An unknown
/// account gives an empty list. Reads only the local database.
///
/// `db_path` is the same database file the app gives `SyncEngine`.
#[uniffi::export]
pub fn list_folders(db_path: String, account_id: i64) -> Result<Vec<FolderSummary>, SyncFailure> {
    list_folders_with(db_path, account_id, ROLE_NAMES)
}

/// Whether the folder is still stored. A sync that finds a folder gone from
/// the server removes it and fails with `NotFound`; a JMAP folder with no
/// mailbox fails with `NotFound` too but is kept. The app tells them apart
/// with this (#1447 review). Reads only the local database.
#[uniffi::export]
pub fn folder_exists(db_path: String, folder_id: i64) -> Result<bool, SyncFailure> {
    let storage = |_| SyncFailure::Failed {
        kind: SyncErrorKind::Storage,
    };
    let store = Store::open(&db_path).map_err(storage)?;
    Ok(store
        .get_folder(mailcrane_store::FolderId(folder_id))
        .map_err(storage)?
        .is_some())
}

/// [`list_folders`], telling rows apart from the standard folders' names in
/// `role_names` ([`tell_apart`]).
fn list_folders_with(
    db_path: String,
    account_id: i64,
    role_names: &[&str],
) -> Result<Vec<FolderSummary>, SyncFailure> {
    let storage = || SyncFailure::Failed {
        kind: SyncErrorKind::Storage,
    };
    let store = Store::open(&db_path).map_err(|_| storage())?;
    let folders = store
        .list_folders(AccountId(account_id))
        .map_err(|_| storage())?;
    let manageable = folders_manageable(&store, AccountId(account_id)).map_err(|_| storage())?;
    let mut rows = Vec::with_capacity(folders.len());
    // Shown without the personal namespace prefix (#325), as the folder
    // list suggests it; nothing is asked of the server here.
    let jmap = is_jmap(&store, AccountId(account_id));
    let namespace = if jmap {
        None
    } else {
        folder_admin::derive_namespace(&folders)
    };
    let arranged = arrange(&folders, namespace.as_deref(), jmap);
    let mut looks = Vec::with_capacity(arranged.len());
    for (folder, place) in arranged {
        let unread = store.count_unread(folder.id).map_err(|_| storage())?;
        looks.push(Look::of(folder, &place));
        rows.push(FolderSummary {
            id: folder.id.0,
            display_name: shown_name(&place),
            role: FolderRole::of(&folder.details),
            can_take_moves: folder.details.virtual_role.is_none(),
            depth: place.depth,
            unread_count: u32::try_from(unread).unwrap_or(u32::MAX),
            can_change: manageable && folder_admin::can_change(&folders, folder),
            can_hold_subfolders: folder_admin::can_hold_subfolders(folder),
            unnamed_number: 0,
            editable_name: editable_name(folder, &place.name),
        });
    }
    tell_apart(&mut rows, &looks, role_names);
    Ok(rows)
}

/// What [`tell_apart`] needs to know about a row.
struct Look {
    /// The nearest listed ancestor's path, empty at the top level.
    parent: Vec<String>,
    /// The row's name as compared ([`look_key`]); `inbox` for every
    /// standard Inbox.
    key: String,
    /// The row's name as compared, but with look-alike letters left as they
    /// are ([`spelling_key`]); `inbox` for every standard Inbox.
    spelled: String,
    /// Whether cleaning changed the name shown ([`folder_name_line`]), or
    /// left only marks that show nothing, so the row shows its encoded name
    /// (#2653).
    cleaned: bool,
    /// The row's raw name in modified UTF-7, when cleaning changed the name
    /// shown or it holds a letter that looks like a Latin one
    /// ([`has_latin_lookalike`], #1446), or when it shows nothing and the
    /// row shows this already ([`shown_name`], #2653 review); `None` when
    /// none of these.
    encoded: Option<String>,
    /// Whether the app shows this row as "Unnamed folder" (#2871): nothing
    /// to show from the name or the server name, and no role to show
    /// instead.
    unnamed: bool,
    /// Whether the name itself is blanks or invisible characters, with no
    /// role to show instead: the server name may still show something
    /// (`Work/  `), but two such rows read alike when their keys match
    /// (#2757).
    blank: bool,
}

impl Look {
    fn of(folder: &Folder, place: &Place) -> Self {
        let shown = folder_name_line(&place.name);
        let shows = !shows_nothing(&shown);
        // Any character cleaning removes or turns into a space, CR, LF and
        // NUL included (#1399 review). An emoji variation selector cleaning
        // keeps isn't one (#1498), nor is a Mongolian or ideographic one it
        // keeps for its letter (#1498 review): each is told apart by
        // spelling, below.
        let chars: Vec<char> = place.name.chars().collect();
        let kept_selector = |i: usize| {
            (matches!(chars[i], VS15 | VS16) && mailcrane_mime::is_kept_joiner(&chars, i))
                || mailcrane_mime::is_kept_variation_selector(&chars, i)
        };
        // A name of marks that shows nothing shows its encoded form instead
        // ([`shown_name`]), a change like any other (#2653 review): a
        // sibling whose own name reads `&AwEDAQ-` is then told apart from
        // the row of marks `&AwEDAQ-` stands for. A name that cleans to
        // blanks only is left to the app's "Unnamed folder" and never
        // encoded (#2871).
        let falls_back = shown_encoding(&place.name, &shown).is_some();
        let cleaned = falls_back
            || (shows && (0..chars.len()).any(|i| cleaned_away(chars[i]) && !kept_selector(i)));
        // A look-alike letter counts as a change too (#1446): `QAаf9`, with
        // a Cyrillic а, would read as a plain `QAaf9`. So does a kept emoji
        // variation selector (#1498): `❤︎ Work` reads as `❤ Work`, but
        // `⭐️ Work` next to `⭐️ WORK` is only a case variant.
        let selected = (0..chars.len()).any(kept_selector);
        let changed = cleaned || (shows && (has_latin_lookalike(&place.name) || selected));
        let (key, spelled) = if FolderRole::of(&folder.details) == Some(FolderRole::Inbox) {
            ("inbox".to_owned(), "inbox".to_owned())
        } else {
            let name = shown_name(place);
            (look_key(&name), spelling_key(&name))
        };
        let unnamed = key.is_empty() && FolderRole::of(&folder.details).is_none();
        // Not a name of marks: it shows its encoded form (#2653), which reads as no other row.
        let blank = !shows
            && !falls_back
            && !place.name.is_empty()
            && FolderRole::of(&folder.details).is_none();
        Self {
            parent: place.parent.clone(),
            key,
            spelled,
            cleaned,
            encoded: changed.then(|| encoded_name(&place.name)),
            unnamed,
            blank,
        }
    }
}

/// Numbers the rows the app shows as "Unnamed folder" when two or more of a
/// sibling group read alike (#2757): blanks, or a blank name whose server
/// name shows nothing more (`Work/  ` and `Work/   ` both read `Work/`).
/// Their names are left empty for the app to translate; each gets the next
/// number in list order, from 1. The count runs over the whole list, not per
/// parent, so no two numbered rows read alike in a flat list such as the
/// move picker or the rules' folder menu (#2757 review), and it skips a
/// number a row already reads as (`Unnamed folder 1`, [`taken_number`]). A
/// lone one keeps 0, and so does a row with a role.
fn number_unnamed(rows: &mut [FolderSummary], looks: &[Look]) {
    let taken: HashSet<u32> = rows
        .iter()
        .filter_map(|r| taken_number(&r.display_name))
        .collect();
    let mut sizes: HashMap<(&[String], &str), usize> = HashMap::new();
    for look in looks.iter().filter(|l| l.unnamed || l.blank) {
        let n = sizes.entry(unnamed_group(look)).or_default();
        *n = n.saturating_add(1);
    }
    let mut next = 0_u32;
    for (row, look) in rows.iter_mut().zip(looks) {
        let group = unnamed_group(look);
        if !(look.unnamed || look.blank) || sizes.get(&group).copied().unwrap_or(0) < 2 {
            continue;
        }
        next = next.saturating_add(1);
        while taken.contains(&next) && next < u32::MAX {
            next = next.saturating_add(1);
        }
        row.display_name = String::new();
        row.unnamed_number = next;
    }
}

/// The rows that read alike for numbering. Rows the app shows as plain
/// "Unnamed folder" read alike under any parent, since the flat lists (the
/// move picker, the rules' folder menu) show no parent; a blank name that
/// still shows its server name reads alike only within its parent.
fn unnamed_group(look: &Look) -> (&[String], &str) {
    let parent: &[String] = if look.unnamed { &[] } else { &look.parent };
    (parent, look.key.as_str())
}

/// The `N` of a shown name that reads as "Unnamed folder N" in any language
/// ([`UNNAMED_NAMES`]), case aside: a number the app's own numbered name
/// would collide with.
fn taken_number(shown: &str) -> Option<u32> {
    let lower = shown.trim().to_lowercase();
    UNNAMED_NAMES.iter().find_map(|name| {
        let rest = lower.strip_prefix(name.to_lowercase().as_str())?;
        let digits = rest.trim_start();
        if rest.len() == digits.len()
            || digits.is_empty()
            || !digits.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        digits.parse().ok()
    })
}

/// What two shown names are compared by (#1399, #1408): blanks at the ends
/// or in a run look like none or one, so they go; a letter that looks like
/// a Latin one reads as that letter ([`latin_skeleton`], #1446), before
/// case is folded, since `В` looks like `B` but `в` doesn't look like `b`;
/// case is folded; and a zero-width joiner or emoji variation selector
/// [`folder_name_line`] kept is dropped, since `👨‍👩` can look like `👨👩`
/// (#1411) and `❤︎` like `❤` (#1498); so is a kept zero-width non-joiner,
/// since `Кор<U+200C>зина` looks like `Корзина` (#2540); so is a Mongolian or ideographic
/// variation selector it kept, since `葛<U+E0100>飾` can look like `葛飾`
/// (#1498 review). Rows and role names
/// go through this same function, so a translation's own case or blanks
/// don't matter.
fn look_key(shown: &str) -> String {
    if shown.is_ascii() {
        // Nothing to map; the common case, and every encoded name.
        return spelling_key(shown);
    }
    let shown: String = shown
        .chars()
        .filter(|&c| !is_variation_selector(c))
        .collect();
    spelling_key(&latin_skeleton(&shown))
}

/// A variation selector [`folder_name_line`] can keep: VS15 or VS16 after
/// an emoji, or one [`mailcrane_mime::is_kept_variation_selector`] keeps.
fn is_variation_selector(c: char) -> bool {
    matches!(
        c,
        '\u{180B}'..='\u{180D}' | '\u{180F}' | '\u{FE00}'..='\u{FE0F}' | '\u{E0100}'..='\u{E01EF}'
    )
}

/// [`look_key`] with look-alike letters left as they are: `qaаf9` (Cyrillic
/// а) and `qaaf9` are spelled differently, `почта` and `ПОЧТА` aren't. A
/// kept emoji variation selector counts (#1498): `❤️ x` isn't `❤ x`.
fn spelling_key(shown: &str) -> String {
    let unjoined: String = shown.chars().filter(|&c| c != ZWJ && c != ZWNJ).collect();
    unjoined
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Whether [`folder_name_line`] removes `c` or shows it as a space. A
/// joiner it keeps counts too; an emoji variation selector it keeps is
/// handled apart, by spelling ([`Look::of`], #1498).
fn cleaned_away(c: char) -> bool {
    mailcrane_mime::is_bidi_control(c)
        || mailcrane_mime::is_invisible(c)
        || c.is_control()
        || (c.is_whitespace() && c != ' ')
}

/// Folders that look the same once cleaned are told apart (#1399): a row
/// whose name cleaning changed, and that matches a sibling's name ignoring
/// case and reading look-alike letters as Latin ([`look_key`]), shows its
/// raw name in modified UTF-7 instead (RFC 3501 §5.1.3, printable ASCII:
/// `Rec&IA4-eipts`). So does a row cleaning didn't change but that holds a
/// look-alike letter (#1446, `QA&BDA-f9` with a Cyrillic а), when it matches
/// a sibling spelled differently ([`spelling_key`]): `Почта` next to
/// `ПОЧТА` is only a case variant, as `Work` next to `WORK` is. Any other
/// row keeps its name, so a server can't make the real folder show an
/// encoded one, and the outcome doesn't depend on the order or the row ids.
/// The one exception is a row with a kept variation selector ([`Look::of`],
/// #1498): `⭐️ Work`, as a phone keyboard types it, is encoded next to a
/// plain `⭐ Work`, since the two read alike and nothing tells which one
/// the user made. Before #1498 such a row was cleaned, so any sibling
/// with its key had it encoded; now only one spelled differently does.
/// Siblings share the nearest listed ancestor, or are both at the top level.
///
/// The apps show standard folders by a translated name (#1408), so at the
/// top level, where standard folders are shown, a changed row that matches
/// any of `role_names` (every shipped language's, [`ROLE_NAMES`]) is
/// encoded too, whether or not the account has that standard folder:
/// `Tr&IAs-ash` must not read "Trash" next to a Trash named `Deleted Items`.
/// The name the apps show a folder with no name by ([`UNNAMED_NAMES`],
/// #2871) is reserved the same way in every sibling group, since a blank
/// folder can sit at any level: `Unnamed&IAs- folder` must not read like
/// one.
/// A row changed only by look-alike letters counts when it's spelled
/// differently from that role name: `Trаsh` does, a translation's own
/// `Корзина` doesn't.
///
/// Then an encoded name that matches an unchanged sibling, or at the top
/// level a role name, is encoded again (`Rec&IA4-eipts` to `Rec&-IA4-eipts`)
/// until it matches neither. Each round adds a character, because a changed
/// name's encoding always holds `&`, so one row stops within siblings + 1
/// rounds; two encoded names can't be equal, modified UTF-7 being one to
/// one, and an unchanged row still never changes. A changed row left as it
/// was that reads like an encoded row's final name is encoded too
/// (#1487 review).
///
/// The rounds a name needs depend only on its key, so they're remembered per
/// sibling group and key ([`rounds_for`]): many rows that share a key, or
/// whose rounds pass through the same keys, walk the chain of matching
/// siblings once between them, and `list_folders` stays near linear on a
/// hostile list (#1487 review). Only a name cut at the length limit can end
/// on a different key than its rounds predict; it's then encoded again one
/// round at a time, within one budget shared by every row.
fn tell_apart(rows: &mut [FolderSummary], looks: &[Look], role_names: &[&str]) {
    let roles: HashSet<String> = role_names
        .iter()
        .map(|n| look_key(&folder_name_line(n)))
        .filter(|k| !k.is_empty())
        .collect();
    let unnamed: HashSet<String> = UNNAMED_NAMES
        .iter()
        .map(|n| look_key(&folder_name_line(n)))
        .filter(|k| !k.is_empty())
        .collect();
    let role_spellings: HashSet<String> = role_names
        .iter()
        .chain(UNNAMED_NAMES)
        .map(|n| spelling_key(&folder_name_line(n)))
        .collect();
    let is_role = |parent: &[String], key: &str| {
        (parent.is_empty() && roles.contains(key)) || unnamed.contains(key)
    };
    let mut seen: HashMap<(&[String], &str), usize> = HashMap::new();
    // How each key is spelled in each sibling group: the first spelling,
    // and whether any other differs.
    let mut spellings: HashMap<(&[String], &str), (&str, bool)> = HashMap::new();
    for look in looks {
        let group = (look.parent.as_slice(), look.key.as_str());
        let n = seen.entry(group).or_default();
        *n = n.saturating_add(1);
        let spelled = spellings
            .entry(group)
            .or_insert((look.spelled.as_str(), false));
        spelled.1 |= spelled.0 != look.spelled;
    }
    // Whether `look` reads like a sibling or, at the top level, a role
    // name: by key alone for a cleaned row, and only when spelled
    // differently for a row with nothing but look-alike letters.
    let matches = |look: &Look| {
        let parent = look.parent.as_slice();
        let key = look.key.as_str();
        if look.cleaned {
            seen.get(&(parent, key)).copied().unwrap_or(0) > 1 || is_role(parent, key)
        } else {
            spellings.get(&(parent, key)).is_some_and(|s| s.1)
                || (is_role(parent, key) && !role_spellings.contains(&look.spelled))
        }
    };
    number_unnamed(rows, looks);
    let plain: HashSet<(&[String], &str)> = looks
        .iter()
        .filter(|l| l.encoded.is_none())
        .map(|l| (l.parent.as_slice(), l.key.as_str()))
        .collect();
    let taken =
        |parent: &[String], key: &str| plain.contains(&(parent, key)) || is_role(parent, key);
    let mut walk = Rounds {
        memo: HashMap::new(),
        budget: rows.len().saturating_add(plain.len()),
    };
    // The final names shown so far, still to check the changed rows left
    // as they were against.
    let mut finals: Vec<(&[String], String)> = Vec::new();
    let mut left: LeftAsTheyWere = HashMap::new();
    for (row, look) in rows.iter_mut().zip(looks) {
        let Some(encoded) = look.encoded.as_ref() else {
            continue;
        };
        let parent = look.parent.as_slice();
        if matches(look) {
            row.display_name = walk.final_name(parent, encoded, &taken);
            finals.push((parent, look_key(&row.display_name)));
        } else {
            left.entry((parent, look.key.clone()))
                .or_default()
                .push((row, encoded.as_str()));
        }
    }
    // Each row leaves `left` when it's encoded, so this ends within one pass
    // over the rows, whatever their names.
    while let Some((parent, key)) = finals.pop() {
        let Some(matching) = left.remove(&(parent, key)) else {
            continue;
        };
        for (row, encoded) in matching {
            row.display_name = walk.final_name(parent, encoded, &taken);
            finals.push((parent, look_key(&row.display_name)));
        }
    }
}

/// Changed rows [`tell_apart`] left as they were, by sibling group and key,
/// with their encoded names.
type LeftAsTheyWere<'a> = HashMap<(&'a [String], String), Vec<(&'a mut FolderSummary, &'a str)>>;

/// [`tell_apart`]'s second pass: how many rounds each key needs, and what's
/// left of the shared budget for names cut at the length limit.
struct Rounds<'a> {
    memo: HashMap<&'a [String], HashMap<String, usize>>,
    budget: usize,
}

impl<'a> Rounds<'a> {
    /// `encoded`, encoded again until it matches no `taken` name.
    fn final_name(
        &mut self,
        parent: &'a [String],
        encoded: &str,
        taken: &impl Fn(&[String], &str) -> bool,
    ) -> String {
        let rounds = self.rounds_for(parent, look_key(encoded), taken);
        let mut name = one_line(&with_dashes(encoded, rounds));
        while self.budget > 0 && taken(parent, &look_key(&name)) {
            self.budget -= 1;
            // `one_line` may cut a name at the length limit back to what it
            // was; stop rather than go round.
            let again = one_line(&mailcrane_imap::mutf7::encode(&name));
            if again == name {
                break;
            }
            name = again;
        }
        name
    }

    /// How many rounds `key` needs to match no `taken` name. A round turns
    /// each `&` into `&-`, in the key as in the name (both are printable
    /// ASCII, and folding case doesn't touch `&` or `-`), so the rounds are
    /// counted on keys alone. Every key passed on the way is remembered with
    /// its own count. A key with no `&` can't change and needs none.
    fn rounds_for(
        &mut self,
        parent: &'a [String],
        start: String,
        taken: &impl Fn(&[String], &str) -> bool,
    ) -> usize {
        let memo = self.memo.entry(parent).or_default();
        let mut passed: Vec<String> = Vec::new();
        let mut key = start;
        let mut after = 0;
        loop {
            if let Some(&n) = memo.get(&key) {
                after = n;
                break;
            }
            if !taken(parent, &key) {
                break;
            }
            let next = key.replace('&', "&-");
            if next == key {
                break;
            }
            passed.push(std::mem::replace(&mut key, next));
        }
        memo.entry(key).or_insert(after);
        let mut total = after;
        for key in passed.into_iter().rev() {
            total = total.saturating_add(1);
            memo.insert(key, total);
        }
        total
    }
}

/// `name` after `rounds` rounds of modified UTF-7 encoding, uncut: for
/// printable ASCII, each round only turns `&` into `&-`.
fn with_dashes(name: &str, rounds: usize) -> String {
    let dashes = "-".repeat(rounds);
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        out.push(c);
        if c == '&' {
            out.push_str(&dashes);
        }
    }
    out
}

/// The name `list_folders` shows for a folder at `place`: its name
/// cleaned ([`folder_name_line`]). When that shows nothing
/// ([`shows_nothing`]) but isn't blank, non-spacing marks with no letter to
/// sit on, it's the name encoded in modified UTF-7 ([`encoded_name`]), so
/// the row isn't blank (#2653). That is the folder's own segment, printable
/// ASCII, on IMAP and JMAP alike: an IMAP fallback is the whole server path,
/// and a JMAP one the raw segment, which can show nothing too (#2653 review).
/// A name that cleans to blanks only (empty, spaces, invisible characters)
/// shows [`Place::fallback`], and is empty when that shows nothing either:
/// the apps then show a translated "Unnamed folder" (#2871), as they show a
/// standard folder's translated name.
fn shown_name(place: &Place) -> String {
    let shown = folder_name_line(&place.name);
    if !shows_nothing(&shown) {
        return shown;
    }
    if let Some(encoded) = shown_encoding(&place.name, &shown) {
        return encoded;
    }
    let fallback = folder_name_line(&place.fallback);
    if shows_nothing(&fallback) {
        String::new()
    } else {
        fallback
    }
}

/// What a row named `name`, cleaned into `shown`, shows in its place: its
/// encoding ([`readable_encoding`]) when `shown` shows nothing but isn't
/// blank, non-spacing marks with no letter to sit on (#2653). `None` for a
/// name that shows something, and for one that cleans to blanks only, which
/// is left to its fallback or the app's "Unnamed folder" and never encoded
/// (#2871). [`shown_name`], [`Look::of`] and [`path_key`] all ask this, so a
/// row sorts and is told apart by the name it shows.
fn shown_encoding(name: &str, shown: &str) -> Option<String> {
    if shows_nothing(shown) && !shown.trim().is_empty() {
        readable_encoding(name)
    } else {
        None
    }
}

/// What a Rename field starts with for `folder`, named `name`, when the row
/// shows something else ([`shown_encoding`], #2653): its own name, when
/// that is a valid folder name as it is, so a Rename left as it was plans
/// no change; otherwise nothing, so the user types a name rather than
/// saving a long one or one with bidi controls that a rename refuses
/// ([`folder_admin::clean_folder_name`], #2653 review). `None` for every
/// other row: its field starts with the name it shows.
fn editable_name(folder: &Folder, name: &str) -> Option<String> {
    shown_encoding(name, &folder_name_line(name))?;
    let delimiter = folder
        .details
        .delimiter
        .as_deref()
        .and_then(|d| d.chars().next());
    let valid = folder_admin::clean_folder_name(name, delimiter).is_ok_and(|c| c == name);
    Some(if valid {
        name.to_owned()
    } else {
        String::new()
    })
}

/// `name` encoded ([`encoded_name`]) and cleaned, when that shows
/// something: not for an empty name or one of ASCII blanks, which modified
/// UTF-7 leaves as they are (#2653 review).
fn readable_encoding(name: &str) -> Option<String> {
    Some(folder_name_line(&encoded_name(name))).filter(|e| !shows_nothing(e))
}

/// `name` in modified UTF-7 on one line: what a row shows when its name
/// shows nothing ([`shown_name`]) or is told apart ([`Look::encoded`]).
fn encoded_name(name: &str) -> String {
    one_line(&mailcrane_imap::mutf7::encode(name))
}

/// Whether a cleaned name `shown` shows nothing readable: blanks only, or
/// non-spacing marks with no letter to sit on (#2653). The same test a
/// sender name gets ([`mailcrane_mime::line_shows_nothing`], #2648), so the
/// two agree. A spacing or enclosing mark draws something, so it stays.
fn shows_nothing(shown: &str) -> bool {
    mailcrane_mime::line_shows_nothing(shown)
}

/// Whether folders can be created, renamed, moved and deleted in this
/// account (M4-22): IMAP and local-only accounts, not JMAP ones yet.
fn folders_manageable(
    store: &Store,
    account: AccountId,
) -> Result<bool, mailcrane_store::StoreError> {
    if store.get_account(account)?.is_none() {
        return Ok(false);
    }
    if store.is_local_account(account)? {
        return Ok(true);
    }
    // IMAP, and JMAP through Mailbox/set (M4-26).
    Ok(true)
}

/// Whether the apps should offer "New folder" for this account (M4-22).
#[uniffi::export]
pub fn can_manage_folders(db_path: String, account_id: i64) -> Result<bool, SyncFailure> {
    let store = Store::open(&db_path).map_err(|_| SyncFailure::Failed {
        kind: SyncErrorKind::Storage,
    })?;
    folders_manageable(&store, AccountId(account_id)).map_err(|_| SyncFailure::Failed {
        kind: SyncErrorKind::Storage,
    })
}

/// Where a folder can be moved to (M4-22).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MoveTargets {
    /// It can move to the top level.
    pub to_top: bool,
    /// The folders it can move under, in display order.
    pub folders: Vec<FolderSummary>,
}

/// The places `folder_id` can move to, for the move picker. Places it is
/// already in, itself and its subfolders are left out.
#[uniffi::export]
pub fn move_targets(db_path: String, folder_id: i64) -> Result<MoveTargets, SyncFailure> {
    let storage = || SyncFailure::Failed {
        kind: SyncErrorKind::Storage,
    };
    let store = Store::open(&db_path).map_err(|_| storage())?;
    let Some(folder) = store
        .get_folder(mailcrane_store::FolderId(folder_id))
        .map_err(|_| storage())?
    else {
        return Err(SyncFailure::Failed {
            kind: SyncErrorKind::NotFound,
        });
    };
    let account = folder.details.account_id;
    let all = list_folders(db_path, account.0)?;
    let folders = store.list_folders(account).map_err(|_| storage())?;
    let namespace = imap_namespace(&store, &folders);
    let (to_top, under) = folder_admin::move_targets_in(&folders, folder.id, namespace.as_deref());
    Ok(MoveTargets {
        to_top,
        folders: all
            .into_iter()
            .filter(|f| under.contains(&mailcrane_store::FolderId(f.id)))
            .collect(),
    })
}

/// How many leading path segments of `f` are the namespace prefix: 1 for
/// `INBOX.Projects` under `INBOX.`, 0 when it isn't under the prefix (or
/// would be nothing but the prefix).
fn namespace_levels(f: &Folder, namespace: Option<&str>) -> usize {
    let (Some(prefix), Some(d)) = (namespace, f.details.delimiter.as_deref()) else {
        return 0;
    };
    let remote = f.details.remote_name.as_str();
    match remote.strip_prefix(prefix) {
        Some(rest) if !rest.is_empty() && !d.is_empty() => {
            prefix.trim_end_matches(d).split(d).count()
        }
        _ => 0,
    }
}

/// Where a folder sits in the list: its indent, the name to show there,
/// and the path of the listed folder it's nested under (empty at the top).
#[derive(Debug, PartialEq, Eq)]
struct Place {
    depth: u32,
    name: String,
    parent: Vec<String>,
    /// Shown when nothing is left of `name` once cleaned: the server's
    /// encoded name, printable ASCII for IMAP; for JMAP, the folder's own
    /// mailbox name read from its path, not its whole path (#1434 review).
    fallback: String,
}

/// The fallback name of `folder` ([`Place::fallback`]). For JMAP, the last
/// segment of its path unescaped ([`mailcrane_core::sync::jmap_path_names`]):
/// `a/b` for `a%2Fb`, and empty for a mailbox named "" (#2871), never the
/// raw path, which reads `Parent/` for such a mailbox under "Parent".
fn fallback_name(folder: &Folder, jmap: bool) -> String {
    let remote = folder.details.remote_name.as_str();
    if jmap {
        return mailcrane_core::sync::jmap_path_names(remote)
            .last()
            .map(ToString::to_string)
            .unwrap_or_default();
    }
    remote.to_owned()
}

/// Whether `account` is a JMAP one. An unreadable protocol counts as not,
/// as [`imap_namespace`] reads it, so the list still shows.
fn is_jmap(store: &Store, account: AccountId) -> bool {
    matches!(
        store.account_protocol(account),
        Ok(Some(mailcrane_store::Protocol::Jmap { .. }))
    )
}

/// The folder's decoded path split at its delimiter. A JMAP folder shows
/// only its own name, so its path is its mailbox names, read from the
/// escaped remote name: a name holding `/` stays one segment (#1434).
fn segments(folder: &Folder, jmap: bool) -> Vec<Cow<'_, str>> {
    if jmap {
        return mailcrane_core::sync::jmap_path_names(&folder.details.remote_name);
    }
    let name = folder.details.display_name.as_str();
    match folder
        .details
        .delimiter
        .as_deref()
        .filter(|d| !d.is_empty())
    {
        Some(d) => name.split(d).map(Cow::Borrowed).collect(),
        None => vec![Cow::Borrowed(name)],
    }
}

/// Sorts the folders into display order and works out each one's place.
/// `namespace` is the account's personal namespace prefix (#325, such as
/// `INBOX.`): folders under it are labelled without it. `jmap`: the
/// folders are a JMAP account's ([`segments`]).
fn arrange<'a>(
    folders: &'a [Folder],
    namespace: Option<&str>,
    jmap: bool,
) -> Vec<(&'a Folder, Place)> {
    let (mut standard, mut other): (Vec<&Folder>, Vec<&Folder>) = folders
        .iter()
        .partition(|f| FolderRole::of(&f.details).is_some());

    standard.sort_by(|a, b| {
        let rank = |f: &Folder| FolderRole::of(&f.details).map(FolderRole::rank);
        rank(a)
            .cmp(&rank(b))
            .then_with(|| by_path(a, b, jmap))
            .then_with(|| a.id.cmp(&b.id))
    });
    // Comparing paths segment by segment puts each child right after its
    // parent and before the parent's next sibling. Each key is built once:
    // a hostile list can hold many thousands of folders (#1487).
    other.sort_by_cached_key(|f| (path_key(f, jmap), f.details.remote_name.clone(), f.id));

    // A folder is indented under another only if that one is listed among
    // the other folders; a standard parent (as in `INBOX/Receipts`) is
    // shown at the top, so its children are not indented under it.
    let shown: HashSet<Vec<Cow<'_, str>>> = other.iter().map(|f| segments(f, jmap)).collect();

    let mut out = Vec::with_capacity(folders.len());
    for f in standard {
        let name = segments(f, jmap)
            .last()
            .filter(|s| !s.is_empty())
            .map_or_else(|| f.details.display_name.clone(), |s| s.to_string());
        out.push((
            f,
            Place {
                depth: 0,
                name,
                parent: Vec::new(),
                fallback: fallback_name(f, jmap),
            },
        ));
    }
    for f in other {
        let path = segments(f, jmap);
        let ancestors: Vec<usize> = (1..path.len())
            .filter(|&n| path.get(..n).is_some_and(|p| shown.contains(p)))
            .collect();
        let depth = u32::try_from(ancestors.len())
            .unwrap_or(u32::MAX)
            .min(MAX_DEPTH);
        // Shown relative to the nearest listed ancestor; if folders in
        // between are missing, their names stay in the label. The personal
        // namespace's own levels (`INBOX` in `INBOX.Projects`) never do.
        let start = ancestors
            .last()
            .copied()
            .unwrap_or(0)
            .max(namespace_levels(f, namespace));
        // A JMAP folder is labelled by its own name only: its path is
        // mailbox names joined with `/`, and a name can hold `/` itself, so
        // a joined label (`Inbox/a/b` under a standard Inbox) would be as
        // ambiguous as the paths before #1434.
        let name = if jmap {
            None
        } else {
            let delimiter = f.details.delimiter.as_deref().unwrap_or_default();
            path.get(start..).map(|rest| rest.join(delimiter))
        };
        let name = name
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| f.details.display_name.clone());
        let parent = ancestors
            .last()
            .and_then(|&n| path.get(..n))
            .map(|p| p.iter().map(|s| s.to_string()).collect())
            .unwrap_or_default();
        out.push((
            f,
            Place {
                depth,
                name,
                parent,
                fallback: fallback_name(f, jmap),
            },
        ));
    }
    out
}

/// Orders folders by their path as shown ([`folder_name_line`]), segment
/// by segment, ignoring case; the exact server name breaks ties so the
/// order is stable.
///
/// Each segment's tie (`QAF1` and `qaf1`, or `Receipts` and a look-alike of
/// it, fold equal) is broken by that segment's server name before the next
/// segment is compared: a child then comes straight after its own parent,
/// never after a case variant of it (#1443).
fn by_path(a: &Folder, b: &Folder, jmap: bool) -> Ordering {
    path_key(a, jmap)
        .cmp(&path_key(b, jmap))
        .then_with(|| a.details.remote_name.cmp(&b.details.remote_name))
}

/// [`by_path`]'s key: per segment, the folded name as shown (without a
/// kept zero-width non-joiner, #2540), then that segment's server name.
///
/// With an ASCII delimiter the server name splits into as many segments as
/// the shown name, since modified UTF-7 never encodes ASCII (RFC 3501
/// §5.1.3). Otherwise (a non-ASCII delimiter, or a hand-set name) the shown
/// segments break the ties, for the whole path.
fn path_key(f: &Folder, jmap: bool) -> Vec<(String, String)> {
    let shown = segments(f, jmap);
    let remote = remote_segments(f, jmap).filter(|r| r.len() == shown.len());
    shown
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let exact = remote
                .as_deref()
                .and_then(|r| r.get(i).copied())
                .unwrap_or(s.as_ref());
            // Sorted as shown: a name that shows nothing by its encoded
            // form ([`shown_name`], #2653 review), and one that cleans to
            // blanks by its fallback, the server's own segment (IMAP shows
            // the server name; for JMAP that is the raw name again, which
            // sorts as "", the app's "Unnamed folder", #2871). A kept
            // non-joiner draws nothing, so it doesn't sort (#2551 review); a
            // kept ZWJ still does, as it did.
            let line = folder_name_line(s);
            let line = shown_encoding(s, &line).unwrap_or(line);
            let line = if line.trim().is_empty() {
                folder_name_line(exact)
            } else {
                line
            };
            let folded: String = line.chars().filter(|&c| c != ZWNJ).collect();
            (folded.to_lowercase(), exact.to_owned())
        })
        .collect()
}

/// The server name's own segments (IMAP: still encoded), to break ties
/// between segments that fold equal. `None` for JMAP, whose [`segments`]
/// already are the server's names, and for a non-ASCII delimiter, which
/// the encoded name doesn't hold as such: the account's shown segments
/// then break every tie, so parents and children are keyed alike.
fn remote_segments(f: &Folder, jmap: bool) -> Option<Vec<&str>> {
    if jmap {
        return None;
    }
    let d = f.details.delimiter.as_deref().filter(|d| !d.is_empty());
    if d.is_some_and(|d| !d.is_ascii()) {
        return None;
    }
    let remote = f.details.remote_name.as_str();
    Some(match d {
        Some(d) => remote.split(d).collect(),
        None => vec![remote],
    })
}

/// The personal namespace the folder list suggests (#325), for IMAP and
/// local accounts. JMAP has none (its Inbox is stored as `Inbox`).
fn imap_namespace(store: &Store, folders: &[Folder]) -> Option<String> {
    let account = folders.first()?.details.account_id;
    if is_jmap(store, account) {
        None
    } else {
        folder_admin::derive_namespace(folders)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_store::{Flags, FolderId, NewAccount, NewFolder, NewMessageHeader, Security};

    #[test]
    fn folder_exists_until_the_folder_is_removed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mail.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = new_account(&store);
        let work = store
            .upsert_folder(&folder(account, "Work", None))
            .expect("folder");
        assert_eq!(folder_exists(path.clone(), work.0), Ok(true));
        assert!(store.delete_folder(work).expect("delete"));
        assert_eq!(folder_exists(path.clone(), work.0), Ok(false));
        assert_eq!(folder_exists(path, 9999), Ok(false));
    }

    fn new_account(store: &Store) -> AccountId {
        store
            .insert_account(&NewAccount {
                display_name: "Alice".into(),
                email: "alice@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 587,
                smtp_security: Security::Starttls,
                username: "alice@example.org".into(),
            })
            .expect("account")
    }

    fn folder(account: AccountId, name: &str, role: Option<StoreRole>) -> NewFolder {
        NewFolder {
            account_id: account,
            remote_name: name.into(),
            display_name: name.into(),
            delimiter: Some("/".into()),
            role,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        }
    }

    fn header(folder: FolderId, uid: u32, seen: bool) -> NewMessageHeader {
        NewMessageHeader {
            folder_id: folder,
            uid,
            message_id_header: None,
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: format!("Message {uid}"),
            from_name: Some("Ana".into()),
            from_addr: Some("ana@example.org".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: 1_000,
            internal_date: 1_000,
            size: 100,
            flags: Flags {
                seen,
                ..Flags::default()
            },
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: "Hello".into(),
            attachment_names: None,
        }
    }

    /// A database holding one account with `folders` (name, role); returns
    /// the guard, path, account and folder ids in the same order.
    fn setup(
        folders: &[(&str, Option<StoreRole>)],
    ) -> (tempfile::TempDir, String, AccountId, Vec<FolderId>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("f.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = new_account(&store);
        let rows: Vec<NewFolder> = folders
            .iter()
            .map(|(name, role)| folder(account, name, *role))
            .collect();
        let ids = store.upsert_folders(&rows).expect("folders");
        (dir, path, account, ids)
    }

    fn names_and_depths(rows: &[FolderSummary]) -> Vec<(String, u32)> {
        rows.iter()
            .map(|r| (r.display_name.clone(), r.depth))
            .collect()
    }

    /// Each row's server name and depth, in display order.
    fn remotes_and_depths(path: &str, account: AccountId) -> Vec<(String, u32)> {
        let store = Store::open(path).expect("store");
        let remote: HashMap<i64, String> = store
            .list_folders(account)
            .expect("folders")
            .into_iter()
            .map(|f| (f.id.0, f.details.remote_name))
            .collect();
        list_folders(path.to_owned(), account.0)
            .expect("list")
            .into_iter()
            .map(|r| (remote.get(&r.id).cloned().unwrap_or_default(), r.depth))
            .collect()
    }

    fn pairs(rows: &[(&str, u32)]) -> Vec<(String, u32)> {
        rows.iter().map(|(n, d)| ((*n).to_owned(), *d)).collect()
    }

    #[test]
    fn case_variant_parents_keep_their_children() {
        // #1443: the three parents fold equal; each child comes straight after its own parent.
        let (_dir, path, account, ids) = setup(&[
            ("qaf1", None),
            ("QAf1/kid", None),
            ("QAF1", None),
            ("QAF1/child", None),
            ("QAf1", None),
        ]);
        let rows = list_folders(path.clone(), account.0).expect("list");
        // Case-only differences are visible, so the names stay plain (no encoding).
        assert_eq!(
            names_and_depths(&rows),
            pairs(&[
                ("QAF1", 0),
                ("child", 1),
                ("QAf1", 0),
                ("kid", 1),
                ("qaf1", 0)
            ])
        );
        // The move picker reuses the rows, in the same order.
        let targets = move_targets(path, ids[0].0).expect("targets");
        let order: Vec<i64> = targets.folders.iter().map(|r| r.id).collect();
        let listed: Vec<i64> = rows
            .iter()
            .map(|r| r.id)
            .filter(|id| order.contains(id))
            .collect();
        assert!(order.len() >= 3, "{order:?}");
        assert_eq!(order, listed);
    }

    #[test]
    fn case_variants_with_and_without_children_and_case_variant_children() {
        let (_dir, path, account, _) = setup(&[
            ("b", None),
            ("B/y", None),
            ("A/Kid", None),
            ("a", None),
            ("A", None),
            ("A/kid", None),
            ("B", None),
            ("Ä/x", None),
            ("ä", None),
            ("Ä", None),
        ]);
        let rows = list_folders(path, account.0).expect("list");
        assert_eq!(
            names_and_depths(&rows),
            pairs(&[
                ("A", 0),
                ("Kid", 1),
                ("kid", 1),
                ("a", 0),
                ("B", 0),
                ("y", 1),
                ("b", 0),
                ("Ä", 0),
                ("x", 1),
                ("ä", 0),
            ])
        );
    }

    #[test]
    fn case_variant_paths_two_levels_down_keep_their_children() {
        // Neither `A` nor `a` is listed: `A/x` and `a/x` are labelled with their parent's name.
        let (_dir, path, account, _) = setup(&[("a/x", None), ("A/x/deep", None), ("A/x", None)]);
        let rows = list_folders(path, account.0).expect("list");
        assert_eq!(
            names_and_depths(&rows),
            pairs(&[("A/x", 0), ("deep", 1), ("a/x", 0)])
        );
    }

    #[test]
    fn look_alike_parents_keep_their_children() {
        let (_dir, path, account, _) = setup_remote(&[
            ("Rec\u{200E}eipts/child", "Rec&IA4-eipts/child", None),
            ("Receipts/child", "Receipts/child", None),
            ("Rec\u{200E}eipts", "Rec&IA4-eipts", None),
            ("Receipts", "Receipts", None),
        ]);
        assert_eq!(
            remotes_and_depths(&path, account),
            pairs(&[
                ("Rec&IA4-eipts", 0),
                ("Rec&IA4-eipts/child", 1),
                ("Receipts", 0),
                ("Receipts/child", 1),
            ])
        );
    }

    #[test]
    fn case_variants_under_the_namespace_keep_their_children() {
        let (_dir, path, account, _) = setup_with(
            &[
                ("INBOX", "INBOX", Some(StoreRole::Inbox)),
                ("INBOX.qaf1", "INBOX.qaf1", None),
                ("INBOX.QAF1.child", "INBOX.QAF1.child", None),
                ("INBOX.QAF1", "INBOX.QAF1", None),
            ],
            ".",
        );
        assert_eq!(
            remotes_and_depths(&path, account),
            pairs(&[
                ("INBOX", 0),
                ("INBOX.QAF1", 0),
                ("INBOX.QAF1.child", 1),
                ("INBOX.qaf1", 0),
            ])
        );
    }

    #[test]
    fn ordinary_names_keep_case_insensitive_order() {
        let (_dir, path, account, _) =
            setup(&[("cherry", None), ("apple", None), ("Banana", None)]);
        assert_eq!(shown_names(&path, account), ["apple", "Banana", "cherry"]);
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(16))]

        /// Every row at depth d > 0 comes after its parent's row, with only the parent's other
        /// descendants between: the nearest row above it at depth d - 1 is its parent.
        #[test]
        fn children_follow_their_own_parent(
            paths in proptest::collection::btree_set(
                proptest::collection::vec(proptest::sample::select(vec!["a", "A", "b", "B"]), 1..=3),
                1..10,
            )
        ) {
            let names: Vec<String> = paths.iter().map(|p| p.join("/")).collect();
            let folders: Vec<(&str, Option<StoreRole>)> =
                names.iter().map(|n| (n.as_str(), None)).collect();
            let (_dir, path, account, _) = setup(&folders);
            let store = Store::open(&path).expect("store");
            let stored = store.list_folders(account).expect("folders");
            let rows = arrange(&stored, None, false);
            for (i, (folder, place)) in rows.iter().enumerate() {
                if place.depth == 0 {
                    continue;
                }
                let above = rows
                    .get(..i)
                    .unwrap_or_default()
                    .iter()
                    .rev()
                    .find(|(_, p)| p.depth + 1 == place.depth);
                let Some((parent, _)) = above else {
                    proptest::prop_assert!(false, "no row above {}", folder.details.remote_name);
                    continue;
                };
                let parent_path: Vec<String> =
                    segments(parent, false).iter().map(|s| s.to_string()).collect();
                proptest::prop_assert_eq!(
                    &parent_path,
                    &place.parent,
                    "{} is under {}",
                    folder.details.remote_name,
                    parent.details.remote_name
                );
            }
        }
    }

    #[test]
    fn gmails_starred_and_important_come_straight_after_the_inbox() {
        // #390: with roles they're system folders, named by the app, not
        // "[Gmail]/Starred" sorted in among the user's own folders.
        let (_dir, path, account, _) = setup(&[
            ("Work", None),
            ("[Gmail]/Important", None),
            ("[Gmail]/Sent Mail", Some(StoreRole::Sent)),
            ("[Gmail]/Starred", None),
            ("INBOX", Some(StoreRole::Inbox)),
        ]);
        let store = Store::open(&path).expect("store");
        for (name, kind) in [
            ("[Gmail]/Starred", VirtualRole::Starred),
            ("[Gmail]/Important", VirtualRole::Important),
        ] {
            let mut row = folder(account, name, None);
            row.virtual_role = Some(kind);
            store.upsert_folder(&row).expect("virtual folder");
        }
        drop(store);
        let rows = list_folders(path, account.0).expect("list");
        let roles: Vec<_> = rows.iter().map(|r| r.role).collect();
        assert_eq!(
            roles,
            [
                Some(FolderRole::Inbox),
                Some(FolderRole::Starred),
                Some(FolderRole::Important),
                Some(FolderRole::Sent),
                None,
            ]
        );
        assert!(rows.iter().all(|r| r.depth == 0));
        // #390 review: the apps leave these out of every move and rule
        // picker by this alone.
        let takes: Vec<_> = rows.iter().map(|r| r.can_take_moves).collect();
        assert_eq!(takes, [true, false, false, true, true]);
        // #502: the core says which can hold subfolders, so the apps don't
        // decide it themselves.
        let parents: Vec<_> = rows.iter().map(|r| r.can_hold_subfolders).collect();
        assert_eq!(parents, [true, false, false, true, true]);
    }

    #[test]
    fn sorts_standard_folders_first_then_others_nested_alphabetically() {
        // Deliberately shuffled, with mixed case and a standard folder
        // nested under INBOX.
        let (_dir, path, account, _) = setup(&[
            ("Work/b-team", None),
            ("Trash", Some(StoreRole::Trash)),
            ("archive-2020", None),
            ("INBOX/Sent", Some(StoreRole::Sent)),
            ("Work", None),
            ("Spam", Some(StoreRole::Spam)),
            ("Work/A-team/2026", None),
            ("Drafts", Some(StoreRole::Drafts)),
            ("Archive", Some(StoreRole::Archive)),
            ("INBOX", Some(StoreRole::Inbox)),
            ("Work/A-team", None),
            ("Workshop", None),
            ("[Gmail]/All Mail", Some(StoreRole::All)),
            ("Banana", None),
        ]);
        let rows = list_folders(path, account.0).expect("list");
        assert_eq!(
            names_and_depths(&rows),
            [
                ("INBOX".to_string(), 0),
                ("Drafts".to_string(), 0),
                ("Sent".to_string(), 0),
                ("Archive".to_string(), 0),
                ("Spam".to_string(), 0),
                ("Trash".to_string(), 0),
                ("All Mail".to_string(), 0),
                ("archive-2020".to_string(), 0),
                ("Banana".to_string(), 0),
                ("Work".to_string(), 0),
                ("A-team".to_string(), 1),
                ("2026".to_string(), 2),
                ("b-team".to_string(), 1),
                ("Workshop".to_string(), 0),
            ]
        );
        let roles: Vec<_> = rows.iter().map(|r| r.role).collect();
        assert_eq!(
            roles.get(..8),
            Some(
                &[
                    Some(FolderRole::Inbox),
                    Some(FolderRole::Drafts),
                    Some(FolderRole::Sent),
                    Some(FolderRole::Archive),
                    Some(FolderRole::Spam),
                    Some(FolderRole::Trash),
                    Some(FolderRole::AllMail),
                    None,
                ][..]
            )
        );
    }

    #[test]
    fn children_of_unlisted_or_standard_parents_are_not_indented() {
        let (_dir, path, account, _) = setup(&[
            ("INBOX", Some(StoreRole::Inbox)),
            ("INBOX/Receipts", None),
            ("Projects/2026/Q1", None),
            ("Projects", None),
        ]);
        let rows = list_folders(path, account.0).expect("list");
        assert_eq!(
            names_and_depths(&rows),
            [
                ("INBOX".to_string(), 0),
                ("INBOX/Receipts".to_string(), 0),
                ("Projects".to_string(), 0),
                // "Projects/2026" isn't listed, so its name stays in the label.
                ("2026/Q1".to_string(), 1),
            ]
        );
    }

    #[test]
    fn counts_unread_per_folder() {
        let (_dir, path, account, ids) =
            setup(&[("INBOX", Some(StoreRole::Inbox)), ("Lists", None)]);
        let (inbox, lists) = (ids[0], ids[1]);
        let store = Store::open(&path).expect("store");
        store
            .upsert_message_headers(&[
                header(inbox, 1, false),
                header(inbox, 2, true),
                header(inbox, 3, false),
                header(lists, 1, true),
            ])
            .expect("messages");
        drop(store);

        let rows = list_folders(path, account.0).expect("list");
        let unread: Vec<_> = rows.iter().map(|r| (r.id, r.unread_count)).collect();
        assert_eq!(unread, [(inbox.0, 2), (lists.0, 0)]);
    }

    #[test]
    fn hostile_names_are_one_line_and_depth_is_capped() {
        let deep: Vec<String> = (1..=20)
            .map(|n| {
                (1..=n)
                    .map(|i| format!("d{i:02}"))
                    .collect::<Vec<_>>()
                    .join("/")
            })
            .collect();
        let mut folders: Vec<(&str, Option<StoreRole>)> =
            deep.iter().map(|n| (n.as_str(), None)).collect();
        folders.push(("Evil\r\nName\0", None));
        folders.push(("Trailing/", None));
        let (_dir, path, account, _) = setup(&folders);

        let rows = list_folders(path, account.0).expect("list");
        assert!(rows.iter().all(|r| r.depth <= MAX_DEPTH));
        assert_eq!(rows.iter().map(|r| r.depth).max(), Some(MAX_DEPTH));
        assert!(rows
            .iter()
            .all(|r| !r.display_name.contains(['\r', '\n', '\0'])));
        assert!(rows.iter().any(|r| r.display_name == "Evil  Name "));
        // An empty last segment keeps the whole name.
        assert!(rows.iter().any(|r| r.display_name == "Trailing/"));
    }

    #[test]
    fn folder_names_lose_bidi_and_control_characters() {
        // `&IC4-XOBNI` decodes to U+202E and `XOBNI`, shown as "INBOX"
        // (#1397); `&AAk-` is a TAB.
        let (_dir, path, account, _) = setup(&[
            ("\u{202E}XOBNI", None),
            ("Tab\tand\u{1}bell", None),
            ("a\u{2066}b\u{200F}c", None),
            ("IN\u{200B}B\u{FEFF}O\u{AD}X", None),
            ("Work\u{2028}Mail", None),
            ("\u{2066}Aardvark", None),
            ("Alpha", None),
        ]);
        let names: Vec<String> = list_folders(path, account.0)
            .expect("list")
            .into_iter()
            .map(|r| r.display_name)
            .collect();
        // In the order of the names as shown, not as stored.
        assert_eq!(
            names,
            [
                "Aardvark",
                "abc",
                "Alpha",
                // Cleaned it would read as the standard Inbox's name, so it
                // shows encoded (#1408).
                "IN&IAs-B&,v8-O&AK0-X",
                "Tab and bell",
                "Work Mail",
                "XOBNI",
            ]
        );
    }

    #[test]
    fn a_folder_name_with_nothing_visible_shows_the_server_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("f.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = new_account(&store);
        let mut f = folder(account, "\u{202E}", None);
        f.remote_name = "&IC4-".into();
        store.upsert_folders(&[f]).expect("folders");
        drop(store);
        let rows = list_folders(path, account.0).expect("list");
        let names: Vec<&str> = rows.iter().map(|r| r.display_name.as_str()).collect();
        assert_eq!(names, ["&IC4-"]);
    }

    /// #2653: a name of non-spacing marks only, which have no letter to sit
    /// on, shows nothing readable either, so the row shows the server name
    /// ([`mailcrane_mime::line_shows_nothing`], as a sender name gives way
    /// to the address, #2648). A spacing or enclosing mark draws something
    /// (U+20DD is a circle), as the app's rule reads it, and a mark on a
    /// letter shows with it, so those names stay.
    #[test]
    fn a_folder_name_of_marks_only_shows_the_server_name() {
        for (name, falls_back) in [
            ("\u{301}\u{301}\u{301}", true),
            ("\u{20DD}", false),
            ("\u{301} \u{200B}\u{323}", true),
            ("\u{202E}\u{332}\u{332}", true),
            ("\u{200B}\u{301}", true),
            ("\u{654}\u{654}", true),
            ("\u{0903}", false),
            ("e\u{301}", false),
            ("\u{301}Work", false),
            ("Re\u{301}c\u{327}us", false),
            ("\u{0915}\u{093F}\u{0924}\u{093E}\u{092C}", false),
            ("\u{0E01}\u{0E34}\u{0E19}", false),
            ("Th\u{1B0}\u{301} m\u{1EDB}i", false),
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("f.db").to_string_lossy().into_owned();
            let store = Store::open(&path).expect("store");
            let account = new_account(&store);
            let mut f = folder(account, name, None);
            let remote = mailcrane_imap::mutf7::encode(name);
            f.remote_name = remote.clone();
            store.upsert_folders(&[f]).expect("folders");
            drop(store);
            let want = if falls_back {
                remote
            } else {
                folder_name_line(name)
            };
            assert_eq!(shown_names(&path, account), [want], "{name:?}");
        }
    }

    /// #2653: two marks-only folders each show their own server name, so
    /// they still tell apart, and neither is flagged as cleaned: a flagged
    /// row reading like another would be renamed with dashes.
    /// A zalgo name whose only letter sits past the cut shows nothing
    /// either (#2625).
    #[test]
    fn marks_only_folders_tell_apart_by_their_server_names() {
        let zalgo = format!(
            "{}x",
            "\u{301}".repeat(mailcrane_mime::limits::MAX_SHOWN_CHARS + 10)
        );
        let names = ["\u{301}\u{301}", "\u{300}\u{300}", zalgo.as_str()];
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("f.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = new_account(&store);
        let folders: Vec<NewFolder> = names
            .iter()
            .map(|n| {
                let mut f = folder(account, n, None);
                f.remote_name = mailcrane_imap::mutf7::encode(n);
                f
            })
            .collect();
        store.upsert_folders(&folders).expect("folders");
        drop(store);
        let rows = list_folders(path, account.0).expect("list");
        let mut shown: Vec<&str> = rows.iter().map(|r| r.display_name.as_str()).collect();
        shown.sort_unstable();
        // The server name, cut to the shown length as any name is.
        let mut want: Vec<String> = names
            .iter()
            .map(|n| folder_name_line(&mailcrane_imap::mutf7::encode(n)))
            .collect();
        want.sort_unstable();
        assert_eq!(shown, want);
    }

    /// #2653 on JMAP: the row shows the folder's own name encoded, not its
    /// whole path, nor the raw segment, which is marks too.
    #[test]
    fn a_jmap_folder_of_marks_only_shows_a_readable_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("f.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = store
            .insert_jmap_account(
                &NewAccount {
                    display_name: "Alice".into(),
                    email: "alice@example.org".into(),
                    imap_host: String::new(),
                    imap_port: 0,
                    imap_security: Security::Tls,
                    smtp_host: String::new(),
                    smtp_port: 0,
                    smtp_security: Security::Tls,
                    username: "alice@example.org".into(),
                },
                "https://jmap.example.org/.well-known/jmap",
            )
            .expect("account");
        let mut child = folder(account, "Work/\u{301}\u{301}", None);
        child.display_name = "\u{301}\u{301}".into();
        store
            .upsert_folders(&[folder(account, "Work", None), child])
            .expect("folders");
        drop(store);
        let rows = list_folders(path, account.0).expect("list");
        assert_eq!(
            names_and_depths(&rows),
            [("Work".to_string(), 0), ("&AwEDAQ-".to_string(), 1)]
        );
    }

    /// #2653 review: a nested IMAP folder of marks shows its own name
    /// encoded under its parent, not the whole server path, whether the
    /// server sends the path encoded or, not following RFC 3501 5.1.3, raw.
    #[test]
    fn a_nested_folder_of_marks_only_shows_its_own_name_encoded() {
        for remote in ["Work/&AwEDAQ-", "Work/\u{301}\u{301}"] {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("f.db").to_string_lossy().into_owned();
            let store = Store::open(&path).expect("store");
            let account = new_account(&store);
            let mut child = folder(account, "Work/\u{301}\u{301}", None);
            child.remote_name = remote.into();
            store
                .upsert_folders(&[folder(account, "Work", None), child])
                .expect("folders");
            drop(store);
            let rows = list_folders(path, account.0).expect("list");
            assert_eq!(
                names_and_depths(&rows),
                [("Work".to_string(), 0), ("&AwEDAQ-".to_string(), 1)],
                "{remote:?}"
            );
        }
    }

    /// #2653 review: a row of marks showing `&AwEDAQ-` next to a sibling
    /// whose own name is the text `&AwEDAQ-` is told apart, so the two
    /// rows never read the same.
    #[test]
    fn a_folder_of_marks_is_told_apart_from_a_sibling_named_its_encoding() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("f.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = new_account(&store);
        let mut marks = folder(account, "\u{301}\u{301}", None);
        marks.remote_name = "&AwEDAQ-".into();
        let mut text = folder(account, "&AwEDAQ-", None);
        text.remote_name = "&-AwEDAQ-".into();
        store.upsert_folders(&[marks, text]).expect("folders");
        drop(store);
        let names = shown_names(&path, account);
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"&AwEDAQ-".to_owned()), "{names:?}");
        assert_ne!(names[0], names[1], "{names:?}");
    }

    /// #2653 review: a name of ASCII blanks encodes to the same blanks, so
    /// it shows its fallback as before: nested, the server path.
    #[test]
    fn a_folder_name_of_spaces_still_shows_the_server_name() {
        // A blank server name is empty, for the app's "Unnamed folder" (#2871).
        let (_dir, path, account, _) = setup_remote(&[
            ("  ", "  ", None),
            ("Work", "Work", None),
            ("Work/  ", "Work/  ", None),
        ]);
        let rows = list_folders(path, account.0).expect("list");
        assert_eq!(
            names_and_depths(&rows),
            [
                (String::new(), 0),
                ("Work".to_string(), 0),
                ("Work/  ".to_string(), 1)
            ]
        );
    }

    /// #2653 review: a marks-only folder shows `&AwEDAQ-`, but its Rename
    /// field starts with its own name, so a Rename left as it was plans no
    /// change; with the shown name it would rename it on the server.
    #[test]
    fn a_folder_of_marks_renamed_as_it_was_stays_as_it_is() {
        let (_dir, path, account, ids) =
            setup_remote(&[("\u{301}\u{301}", "&AwEDAQ-", None), ("Work", "Work", None)]);
        let rows = list_folders(path.clone(), account.0).expect("list");
        let marks = rows.iter().find(|r| r.id == ids[0].0).expect("marks row");
        assert_eq!(marks.display_name, "&AwEDAQ-");
        assert_eq!(marks.editable_name.as_deref(), Some("\u{301}\u{301}"));
        let work = rows.iter().find(|r| r.id == ids[1].0).expect("work row");
        assert_eq!(work.editable_name, None);

        let folders = Store::open(&path)
            .expect("store")
            .list_folders(account)
            .expect("folders");
        let start = marks
            .editable_name
            .as_deref()
            .unwrap_or(&marks.display_name);
        let plan = folder_admin::plan_rename(&folders, ids[0], start).expect("plan");
        assert!(plan.is_noop(), "{plan:?}");
    }

    /// #2653 self-review of the #2871 merge: a name that cleans to nothing
    /// is an "Unnamed folder" (#2871): it sorts by the empty name it lists
    /// with, first, not by an encoding it never shows, and its Rename field
    /// starts empty, not with the invisible characters.
    #[test]
    fn a_folder_that_cleans_to_nothing_sorts_and_renames_as_unnamed() {
        let (_dir, path, store, account) = jmap_setup();
        store
            .upsert_folders(&[
                jmap_folder(account, "#Bar", "#Bar"),
                jmap_folder(account, "!Foo", "!Foo"),
                jmap_folder(account, "\u{200B}", "\u{200B}"),
            ])
            .expect("folders");
        drop(store);
        let rows = list_folders(path, account.0).expect("list");
        assert_eq!(
            names_and_depths(&rows),
            [
                (String::new(), 0),
                ("!Foo".to_string(), 0),
                ("#Bar".to_string(), 0)
            ]
        );
        assert_eq!(rows[0].editable_name, None);
    }

    /// #2758 review: an IMAP folder that cleans to blanks shows its server
    /// name, `&IAs-`, so it sorts by that, after `!Foo` and `#Bar`, as
    /// shown; a JMAP one shows "" and sorts first (the test above).
    #[test]
    fn an_imap_folder_that_cleans_to_nothing_sorts_by_the_server_name_it_shows() {
        let zwsp = mailcrane_imap::mutf7::encode("\u{200B}");
        let (_dir, path, account, _) = setup_remote(&[
            ("\u{200B}", zwsp.as_str(), None),
            ("#Bar", "#Bar", None),
            ("!Foo", "!Foo", None),
        ]);
        assert_eq!(shown_names(&path, account), ["!Foo", "#Bar", "&IAs-"]);
    }

    /// #2653 self-review: a marks-only name that a rename would refuse as
    /// it is, with a bidi control or too long, starts its Rename field
    /// empty, so the user types a name instead of saving one that fails.
    #[test]
    fn a_marks_folder_a_rename_would_refuse_starts_its_rename_empty() {
        let long = "\u{301}".repeat(folder_admin::MAX_FOLDER_NAME_CHARS + 1);
        for name in ["\u{202E}\u{332}\u{332}", long.as_str()] {
            let remote = mailcrane_imap::mutf7::encode(name);
            let (_dir, path, account, _) = setup_remote(&[(name, remote.as_str(), None)]);
            let rows = list_folders(path, account.0).expect("list");
            assert_eq!(rows[0].display_name, folder_name_line(&remote), "{name:?}");
            assert_eq!(rows[0].editable_name.as_deref(), Some(""), "{name:?}");
        }
    }

    /// #2653 review: a marks-only folder sorts by the name it shows,
    /// `&AwEDAQ-`, so it lands before `Archive` (`&` sorts before letters),
    /// not after `Zeta` as its marks would; a child of it sorts under it.
    #[test]
    fn a_folder_of_marks_sorts_by_the_name_it_shows() {
        let (_dir, path, account, _) = setup_remote(&[
            ("Zeta", "Zeta", None),
            ("\u{301}\u{301}", "&AwEDAQ-", None),
            ("\u{301}\u{301}/Notes", "&AwEDAQ-/Notes", None),
            ("Archive", "Archive", None),
        ]);
        let rows = list_folders(path, account.0).expect("list");
        assert_eq!(
            names_and_depths(&rows),
            [
                ("&AwEDAQ-".to_string(), 0),
                ("Notes".to_string(), 1),
                ("Archive".to_string(), 0),
                ("Zeta".to_string(), 0)
            ]
        );
    }

    fn shown_names(path: &str, account: AccountId) -> Vec<String> {
        list_folders(path.to_owned(), account.0)
            .expect("list")
            .into_iter()
            .map(|r| r.display_name)
            .collect()
    }

    /// Folders (decoded name, server name, role) in one account; the
    /// database guard, path, account and ids.
    fn setup_remote(
        folders: &[(&str, &str, Option<StoreRole>)],
    ) -> (tempfile::TempDir, String, AccountId, Vec<FolderId>) {
        setup_with(folders, "/")
    }

    /// [`setup_remote`] with another hierarchy delimiter.
    fn setup_with(
        folders: &[(&str, &str, Option<StoreRole>)],
        delimiter: &str,
    ) -> (tempfile::TempDir, String, AccountId, Vec<FolderId>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("f.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = new_account(&store);
        let rows: Vec<NewFolder> = folders
            .iter()
            .map(|(name, remote, role)| NewFolder {
                remote_name: (*remote).into(),
                delimiter: Some(delimiter.into()),
                ..folder(account, name, *role)
            })
            .collect();
        let ids = store.upsert_folders(&rows).expect("folders");
        (dir, path, account, ids)
    }

    #[test]
    fn a_look_alike_folder_shows_its_encoded_name() {
        // #1399: `Rec&IA4-eipts` is `Rec`, U+200E, `eipts`.
        let (_dir, path, account, ids) = setup_remote(&[
            ("Receipts", "Receipts", None),
            ("Rec\u{200E}eipts", "Rec&IA4-eipts", None),
            ("Notes", "Notes", None),
        ]);
        assert_eq!(
            shown_names(&path, account),
            ["Notes", "Rec&IA4-eipts", "Receipts"]
        );
        // The move picker reuses the rows.
        let notes = ids.get(2).expect("notes").0;
        let mut targets: Vec<String> = move_targets(path, notes)
            .expect("targets")
            .folders
            .into_iter()
            .map(|r| r.display_name)
            .collect();
        targets.sort();
        assert_eq!(targets, ["Rec&IA4-eipts", "Receipts"]);
    }

    #[test]
    fn a_latin_look_alike_folder_shows_its_encoded_name() {
        // #1446: `QA&BDA-f9` is `QA`, Cyrillic а (U+0430), `f9`.
        let (_dir, path, account, ids) = setup_remote(&[
            ("QAaf9", "QAaf9", None),
            ("QA\u{0430}f9", "QA&BDA-f9", None),
            ("Notes", "Notes", None),
        ]);
        let mut names = shown_names(&path, account);
        names.sort();
        assert_eq!(names, ["Notes", "QA&BDA-f9", "QAaf9"]);
        // The move picker reuses the rows.
        let notes = ids.get(2).expect("notes").0;
        let mut targets: Vec<String> = move_targets(path, notes)
            .expect("targets")
            .folders
            .into_iter()
            .map(|r| r.display_name)
            .collect();
        targets.sort();
        assert_eq!(targets, ["QA&BDA-f9", "QAaf9"]);
    }

    #[test]
    fn upper_case_and_greek_look_alikes_are_encoded() {
        let (_dir, path, account, _) = setup(&[
            // Cyrillic Т, Е, Latin S, Cyrillic Т.
            ("TEST", None),
            ("\u{0422}\u{0415}S\u{0422}", None),
            // Greek Ο and ρ.
            ("Open", None),
            ("\u{039F}\u{03C1}en", None),
            // Case is folded too: `qaaf9` next to `QA` Cyrillic а `f9`.
            ("qaaf9", None),
            ("QA\u{0430}f9", None),
            // A capital with no small Latin look-alike: Cyrillic Ԛ, U+051A.
            ("\u{051A}Aaf9", None),
        ]);
        let mut names = shown_names(&path, account);
        names.sort();
        assert_eq!(
            names,
            [
                "&A58DwQ-en",
                "&BCIEFQ-S&BCI-",
                "&BRo-Aaf9",
                "Open",
                "QA&BDA-f9",
                "TEST",
                "qaaf9"
            ]
        );
    }

    #[test]
    fn a_look_alike_with_a_hidden_character_is_encoded_once_in_full() {
        // Cyrillic а then U+200B: `QA&BDAgCw-f9`.
        let (_dir, path, account, _) = setup(&[("QAaf9", None), ("QA\u{0430}\u{200B}f9", None)]);
        let mut names = shown_names(&path, account);
        names.sort();
        assert_eq!(names, ["QA&BDAgCw-f9", "QAaf9"]);
    }

    #[test]
    fn real_cyrillic_and_greek_names_keep_their_names() {
        // Nothing Latin reads the same, so none is encoded, though they
        // hold look-alike letters and sit next to each other.
        let (_dir, path, account, _) = setup(&[
            ("\u{041F}\u{043E}\u{0447}\u{0442}\u{0430}", None),
            ("\u{0420}\u{0430}\u{0431}\u{043E}\u{0442}\u{0430}", None),
            ("\u{0391}\u{03C1}\u{03C7}\u{03B5}\u{03AF}\u{03BF}", None),
            ("Work", None),
        ]);
        let mut names = shown_names(&path, account);
        names.sort();
        assert_eq!(names, ["Work", "Αρχείο", "Почта", "Работа"]);
        // Case variants are spelled the same, as `Work` and `WORK` are.
        let (_dir, path, account, _) = setup(&[
            ("\u{041F}\u{043E}\u{0447}\u{0442}\u{0430}", None),
            ("\u{041F}\u{041E}\u{0427}\u{0422}\u{0410}", None),
        ]);
        let mut names = shown_names(&path, account);
        names.sort();
        assert_eq!(names, ["ПОЧТА", "Почта"]);
    }

    #[test]
    fn a_look_alike_of_a_role_name_is_encoded_but_not_the_role_name_itself() {
        // `Tr&BDA-sh` (Cyrillic а) reads as "Trash"; a folder spelled as a
        // translation's own `Корзина` is the #1408 case, not this one.
        let (_dir, path, account, _) = setup_remote(&[
            ("INBOX", "INBOX", Some(StoreRole::Inbox)),
            ("Tr\u{0430}sh", "Tr&BDA-sh", None),
            (
                "\u{041A}\u{043E}\u{0440}\u{0437}\u{0438}\u{043D}\u{0430}",
                "&BBoEPgRABDcEOAQ9BDA-",
                None,
            ),
        ]);
        let mut names: Vec<String> = list_folders_with(path, account.0, &["Trash", "Корзина"])
            .expect("list")
            .into_iter()
            .map(|r| r.display_name)
            .collect();
        names.sort();
        assert_eq!(names, ["INBOX", "Tr&BDA-sh", "Корзина"]);
    }

    #[test]
    fn look_alikes_of_each_other_are_all_encoded() {
        // Cyrillic а and Greek α, with no Latin `QAaf9`: both are marked.
        let (_dir, path, account, _) = setup(&[("QA\u{0430}f9", None), ("QA\u{03B1}f9", None)]);
        let mut names = shown_names(&path, account);
        names.sort();
        assert_eq!(names, ["QA&A7E-f9", "QA&BDA-f9"]);
        // An all-Cyrillic `сосо` next to a Latin `coco`: only it is marked.
        let (_dir, path, account, _) =
            setup(&[("coco", None), ("\u{0441}\u{043E}\u{0441}\u{043E}", None)]);
        let mut names = shown_names(&path, account);
        names.sort();
        assert_eq!(names, ["&BEEEPgRBBD4-", "coco"]);
        // `Работа-Work` next to `Работа-Wоrk` (Cyrillic о): both hold
        // look-alikes and read the same, so neither is the plain one.
        let (_dir, path, account, _) = setup(&[
            (
                "\u{0420}\u{0430}\u{0431}\u{043E}\u{0442}\u{0430}-Work",
                None,
            ),
            (
                "\u{0420}\u{0430}\u{0431}\u{043E}\u{0442}\u{0430}-W\u{043E}rk",
                None,
            ),
        ]);
        let mut names = shown_names(&path, account);
        names.sort();
        assert_eq!(
            names,
            ["&BCAEMAQxBD4EQgQw--W&BD4-rk", "&BCAEMAQxBD4EQgQw--Work"]
        );
    }

    #[test]
    fn a_latin_look_alike_inbox_or_under_another_parent() {
        // A top-level `Inbох` (Cyrillic о) next to the Inbox.
        let (_dir, path, account, _) = setup_remote(&[
            ("INBOX", "INBOX", Some(StoreRole::Inbox)),
            ("Inb\u{043E}x", "Inb&BD4-x", None),
        ]);
        assert_eq!(shown_names(&path, account), ["INBOX", "Inb&BD4-x"]);
        // Only siblings count.
        let (_dir, path, account, _) = setup(&[
            ("Home", None),
            ("Home/QA\u{0430}f9", None),
            ("Work", None),
            ("Work/QAaf9", None),
        ]);
        assert_eq!(
            shown_names(&path, account),
            ["Home", "QA\u{0430}f9", "Work", "QAaf9"]
        );
        // Under the namespace, only its own level is shown.
        let (_dir, path, account, _) = setup_with(
            &[
                ("INBOX", "INBOX", Some(StoreRole::Inbox)),
                ("INBOX.QAaf9", "INBOX.QAaf9", None),
                ("INBOX.QA\u{0430}f9", "INBOX.QA&BDA-f9", None),
            ],
            ".",
        );
        let mut names = shown_names(&path, account);
        names.sort();
        assert_eq!(names, ["INBOX", "QA&BDA-f9", "QAaf9"]);
    }

    #[test]
    fn a_hidden_inbox_next_to_the_inbox_is_encoded() {
        let (_dir, path, account, _) = setup_remote(&[
            ("INBOX", "INBOX", Some(StoreRole::Inbox)),
            ("IN\u{200B}BOX", "IN&IAs-BOX", None),
            ("\u{202E}XOBNI", "&IC4-XOBNI", None),
        ]);
        // A zero-width space would make it a second "INBOX"; the reversed
        // one shows as "XOBNI" once its bidi control is gone (#1397), so it
        // looks like nothing else and keeps that name.
        assert_eq!(
            shown_names(&path, account),
            ["INBOX", "IN&IAs-BOX", "XOBNI"]
        );
    }

    #[test]
    fn plain_names_and_other_parents_are_left_alone() {
        // Neither was changed by cleaning.
        let (_dir, path, account, _) = setup(&[("Receipts", None), ("receipts", None)]);
        assert_eq!(shown_names(&path, account), ["Receipts", "receipts"]);
        // Not siblings: one is under Work.
        let (_dir, path, account, _) = setup(&[
            ("Receipts", None),
            ("Work", None),
            ("Work/Rec\u{200E}eipts", None),
        ]);
        assert_eq!(
            shown_names(&path, account),
            ["Receipts", "Work", "Receipts"]
        );
    }

    #[test]
    fn every_changed_look_alike_is_encoded() {
        let folders = [
            ("Receipts", None),
            ("Rec\u{200E}eipts", None),
            ("R\u{200B}eceipts", None),
            ("A\u{200B}B", None),
            ("A\u{200C}B", None),
            ("rec\u{200E}eipts", None),
            ("Receipts\u{A0}", None),
            ("\u{2028}Receipts", None),
            ("Work Mail", None),
            ("Work\nMail", None),
            // Look-alike letters (#1446): Cyrillic е, Greek ϲ, Cyrillic Е.
            ("R\u{0435}ceipts", None),
            ("Re\u{03F2}eipts", None),
            ("R\u{0415}CEIPTS", None),
            ("Notes", None),
            ("N\u{043E}tes", None),
        ];
        // The outcome depends on neither the order nor the row ids.
        let mut reversed = folders;
        reversed.reverse();
        for list in [folders, reversed] {
            let (_dir, path, account, _) = setup(&list);
            let mut names = shown_names(&path, account);
            names.sort();
            assert_eq!(
                names,
                [
                    "&ICg-Receipts",
                    "A&IAs-B",
                    "A&IAw-B",
                    "N&BD4-tes",
                    "Notes",
                    "R&BBU-CEIPTS",
                    "R&BDU-ceipts",
                    "R&IAs-eceipts",
                    "Re&A,I-eipts",
                    "Rec&IA4-eipts",
                    "Receipts",
                    "Receipts&AKA-",
                    "Work Mail",
                    "Work&AAo-Mail",
                    "rec&IA4-eipts",
                ]
            );
        }
    }

    #[test]
    fn a_look_alike_under_the_namespace_shows_only_its_own_level() {
        let (_dir, path, account, _) = setup_with(
            &[
                ("INBOX", "INBOX", Some(StoreRole::Inbox)),
                ("INBOX.Receipts", "INBOX.Receipts", None),
                ("INBOX.Rec\u{200E}eipts", "INBOX.Rec&IA4-eipts", None),
            ],
            ".",
        );
        assert_eq!(
            shown_names(&path, account),
            ["INBOX", "Rec&IA4-eipts", "Receipts"]
        );
    }

    #[test]
    fn a_jmap_name_with_a_slash_is_one_folder_at_its_own_place() {
        // #1434: JMAP stores each mailbox's own name to show and the
        // escaped path; "a/b" at the top is not a child of "a".
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("f.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = store
            .insert_jmap_account(
                &NewAccount {
                    display_name: "Alice".into(),
                    email: "alice@example.org".into(),
                    imap_host: String::new(),
                    imap_port: 0,
                    imap_security: Security::Tls,
                    smtp_host: String::new(),
                    smtp_port: 0,
                    smtp_security: Security::Tls,
                    username: "alice@example.org".into(),
                },
                "https://jmap.example.org/.well-known/jmap",
            )
            .expect("account");
        let mut child = folder(account, "a/b", None);
        child.display_name = "b".into();
        let mut slashed = folder(account, "a%2Fb", None);
        slashed.display_name = "a/b".into();
        // Children of the standard Inbox, which isn't indented over them,
        // show their own names, not "Inbox/..." (#1434 review).
        let mut receipts = folder(account, "Inbox/Receipts", None);
        receipts.display_name = "Receipts".into();
        let mut under_inbox = folder(account, "Inbox/x%2Fy", None);
        under_inbox.display_name = "x/y".into();
        store
            .upsert_folders(&[
                folder(account, "Inbox", Some(StoreRole::Inbox)),
                folder(account, "a", None),
                child,
                slashed,
                receipts,
                under_inbox,
            ])
            .expect("folders");
        drop(store);

        let rows = list_folders(path, account.0).expect("list");
        assert_eq!(
            names_and_depths(&rows),
            [
                ("Inbox".to_string(), 0),
                ("a".to_string(), 0),
                ("b".to_string(), 1),
                ("a/b".to_string(), 0),
                ("Receipts".to_string(), 0),
                ("x/y".to_string(), 0)
            ]
        );
    }

    #[test]
    fn a_jmap_look_alike_is_encoded_too() {
        // JMAP keeps the raw Unicode path as the remote name.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("f.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = store
            .insert_jmap_account(
                &NewAccount {
                    display_name: "Alice".into(),
                    email: "alice@example.org".into(),
                    imap_host: String::new(),
                    imap_port: 0,
                    imap_security: Security::Tls,
                    smtp_host: String::new(),
                    smtp_port: 0,
                    smtp_security: Security::Tls,
                    username: "alice@example.org".into(),
                },
                "https://jmap.example.org/.well-known/jmap",
            )
            .expect("account");
        store
            .upsert_folders(&[
                folder(account, "Receipts", None),
                folder(account, "Rec\u{200E}eipts", None),
                // And a look-alike letter, Cyrillic о (#1446).
                folder(account, "Invoices", None),
                folder(account, "Inv\u{043E}ices", None),
            ])
            .expect("folders");
        drop(store);
        let mut names = shown_names(&path, account);
        names.sort();
        assert_eq!(
            names,
            ["Inv&BD4-ices", "Invoices", "Rec&IA4-eipts", "Receipts"]
        );
    }

    /// A JMAP account in a new database: the database guard, path and
    /// account.
    fn jmap_setup() -> (tempfile::TempDir, String, Store, AccountId) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("f.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = store
            .insert_jmap_account(
                &NewAccount {
                    display_name: "Alice".into(),
                    email: "alice@example.org".into(),
                    imap_host: String::new(),
                    imap_port: 0,
                    imap_security: Security::Tls,
                    smtp_host: String::new(),
                    smtp_port: 0,
                    smtp_security: Security::Tls,
                    username: "alice@example.org".into(),
                },
                "https://jmap.example.org/.well-known/jmap",
            )
            .expect("account");
        (dir, path, store, account)
    }

    /// A JMAP folder at the escaped path `remote` whose mailbox name is
    /// `name`.
    fn jmap_folder(account: AccountId, remote: &str, name: &str) -> NewFolder {
        let mut f = folder(account, remote, None);
        f.display_name = name.into();
        f
    }

    /// Each row's (name shown, depth), by the folder's server path.
    fn shown_by_path(path: &str, account: AccountId, remotes: &[&str]) -> Vec<(String, u32)> {
        let rows = list_folders(path.to_owned(), account.0).expect("list");
        let stored = Store::open(path)
            .expect("store")
            .list_folders(account)
            .expect("folders");
        remotes
            .iter()
            .map(|remote| {
                let id = stored
                    .iter()
                    .find(|f| f.details.remote_name == *remote)
                    .expect("stored")
                    .id
                    .0;
                let row = rows.iter().find(|r| r.id == id).expect("listed");
                (row.display_name.clone(), row.depth)
            })
            .collect()
    }

    #[test]
    fn an_empty_jmap_folder_name_leaves_the_name_to_the_app() {
        // #2871: a mailbox named "" showed blank at the top level, and as
        // its raw path `Parent/` under "Parent". Nothing is left to show, so
        // the row's name is empty and the app shows "Unnamed folder".
        let (_dir, path, store, account) = jmap_setup();
        store
            .upsert_folders(&[
                jmap_folder(account, "", ""),
                jmap_folder(account, "Parent", "Parent"),
                jmap_folder(account, "Parent/", ""),
            ])
            .expect("folders");
        drop(store);
        assert_eq!(
            shown_by_path(&path, account, &["", "Parent", "Parent/"]),
            [
                (String::new(), 0),
                ("Parent".to_owned(), 0),
                (String::new(), 1)
            ]
        );
    }

    #[test]
    fn an_empty_jmap_name_falls_back_to_the_folders_own_mailbox_name() {
        // The last segment of the path, unescaped: `Work`, not
        // `Parent/Work`, and `a/b`, not `a%2Fb` (#2871).
        let (_dir, path, store, account) = jmap_setup();
        store
            .upsert_folders(&[
                jmap_folder(account, "Parent/Work", ""),
                jmap_folder(account, "a%2Fb", ""),
                // A name of only a slash, or of `%2F`, is one visible
                // segment.
                jmap_folder(account, "%2F", "/"),
                jmap_folder(account, "%252F", "%2F"),
            ])
            .expect("folders");
        drop(store);
        assert_eq!(
            shown_by_path(&path, account, &["Parent/Work", "a%2Fb", "%2F", "%252F"]),
            [
                ("Work".to_owned(), 0),
                ("a/b".to_owned(), 0),
                ("/".to_owned(), 0),
                ("%2F".to_owned(), 0)
            ]
        );
    }

    /// Each row's (name shown, number) in list order.
    fn shown_and_numbered(path: &str, account: AccountId) -> Vec<(String, u32)> {
        list_folders(path.to_owned(), account.0)
            .expect("list")
            .into_iter()
            .map(|r| (r.display_name, r.unnamed_number))
            .collect()
    }

    fn unnamed(n: u32) -> (String, u32) {
        (String::new(), n)
    }

    fn named(name: &str) -> (String, u32) {
        (name.to_owned(), 0)
    }

    #[test]
    fn jmap_blank_names_that_collide_are_numbered_in_list_order() {
        // Blanks, invisible characters and the empty name all show nothing:
        // the names stay empty for the app to translate, and the three read
        // alike, so each gets its place (#2757, #2871). Ids stay their own.
        let (_dir, path, store, account) = jmap_setup();
        store
            .upsert_folders(&[
                jmap_folder(account, "", ""),
                jmap_folder(account, "   ", "   "),
                jmap_folder(account, "\u{200B}", "\u{200B}"),
            ])
            .expect("folders");
        drop(store);
        assert_eq!(
            shown_and_numbered(&path, account),
            [unnamed(1), unnamed(2), unnamed(3)]
        );
        let rows = list_folders(path, account.0).expect("list");
        let ids: HashSet<i64> = rows.iter().map(|r| r.id).collect();
        assert_eq!(ids.len(), 3);
    }

    #[test]
    fn two_blank_siblings_at_the_top_level_are_numbered() {
        let (_dir, path, account, _) = setup_remote(&[
            ("Work", "Work", None),
            ("  ", "  ", None),
            ("   ", "   ", None),
        ]);
        assert_eq!(
            shown_and_numbered(&path, account),
            [unnamed(1), unnamed(2), named("Work")]
        );
    }

    #[test]
    fn a_folder_of_marks_beside_blank_siblings_keeps_its_encoded_name() {
        // #2653 and #2757 merged: a name of marks shows nothing either, but it
        // shows its encoding, so it is no blank to number with the others.
        let marks = "\u{301}\u{301}\u{301}";
        let (_dir, path, account, _) = setup_remote(&[
            ("Work", "Work", None),
            ("  ", "  ", None),
            ("   ", "   ", None),
            (marks, marks, None),
        ]);
        let rows = shown_and_numbered(&path, account);
        assert_eq!(rows.len(), 4);
        assert!(rows.contains(&named(&encoded_name(marks))), "{rows:?}");
        assert!(
            rows.contains(&unnamed(1)) && rows.contains(&unnamed(2)),
            "{rows:?}"
        );
        assert!(!rows.contains(&unnamed(3)), "{rows:?}");
    }

    #[test]
    fn two_blank_siblings_under_a_parent_are_numbered() {
        // On IMAP each would show its server path, `Work/` for both.
        let (_dir, path, account, _) = setup_remote(&[
            ("Work", "Work", None),
            ("Work/  ", "Work/  ", None),
            ("Work/   ", "Work/   ", None),
        ]);
        let rows = list_folders(path, account.0).expect("list");
        let shown: Vec<(&str, u32, u32)> = rows
            .iter()
            .map(|r| (r.display_name.as_str(), r.unnamed_number, r.depth))
            .collect();
        assert_eq!(shown, [("Work", 0, 0), ("", 1, 1), ("", 2, 1)]);
    }

    #[test]
    fn the_numbers_follow_the_list_order() {
        let (_dir, path, account, _) = setup_remote(&[
            ("     ", "     ", None),
            ("  ", "  ", None),
            ("   ", "   ", None),
        ]);
        let again = shown_and_numbered(&path, account);
        assert_eq!(again, [unnamed(1), unnamed(2), unnamed(3)]);
        assert_eq!(shown_and_numbered(&path, account), again);
    }

    #[test]
    fn unnamed_folders_under_different_parents_are_numbered_apart() {
        // The move picker shows no parent: `a/` and `b/` (nothing to show
        // from the name or the server name) must not read alike (#2757).
        let (_dir, path, store, account) = jmap_setup();
        store
            .upsert_folders(&[
                jmap_folder(account, "a", "a"),
                jmap_folder(account, "a/", ""),
                jmap_folder(account, "b", "b"),
                jmap_folder(account, "b/", ""),
            ])
            .expect("folders");
        drop(store);
        let shown = shown_by_path(&path, account, &["a/", "b/"]);
        assert!(shown.iter().all(|(name, _)| name.is_empty()), "{shown:?}");
        let rows = list_folders(path, account.0).expect("list");
        let mut numbers: Vec<u32> = rows
            .iter()
            .filter(|r| r.display_name.is_empty())
            .map(|r| r.unnamed_number)
            .collect();
        numbers.sort_unstable();
        assert_eq!(numbers, [1, 2]);
    }

    #[test]
    fn a_single_blank_folder_is_left_unnumbered() {
        let (_dir, path, account, _) = setup_remote(&[("Work", "Work", None), ("  ", "  ", None)]);
        assert_eq!(
            shown_and_numbered(&path, account),
            [unnamed(0), named("Work")]
        );
    }

    #[test]
    fn a_blank_in_each_of_two_groups_is_left_unnumbered() {
        // One per parent: nothing to tell apart. The nested one still shows
        // its server name.
        let (_dir, path, account, _) = setup_remote(&[
            ("Work", "Work", None),
            ("  ", "  ", None),
            ("Work/  ", "Work/  ", None),
        ]);
        assert_eq!(
            shown_and_numbered(&path, account),
            [unnamed(0), named("Work"), named("Work/  ")]
        );
    }

    #[test]
    fn a_blank_folder_with_a_role_is_not_counted() {
        // The app shows the role's name for it, so it doesn't read alike.
        let (_dir, path, account, _) =
            setup_remote(&[("  ", "  ", Some(StoreRole::Trash)), ("   ", "   ", None)]);
        assert_eq!(shown_and_numbered(&path, account), [unnamed(0), unnamed(0)]);
    }

    #[test]
    fn a_folder_named_like_a_number_keeps_its_name() {
        let (_dir, path, account, _) = setup_remote(&[
            ("Unnamed folder 1", "Unnamed folder 1", None),
            ("  ", "  ", None),
            ("   ", "   ", None),
        ]);
        assert_eq!(
            shown_and_numbered(&path, account),
            [unnamed(2), unnamed(3), named("Unnamed folder 1")]
        );
    }

    #[test]
    fn numbers_run_over_the_whole_list_not_per_parent() {
        // Two parents each with two blanks: the move picker and the rules
        // menu show no indent, so every numbered row needs its own number.
        let (_dir, path, account, _) = setup_remote(&[
            ("Work", "Work", None),
            ("Work/ ", "Work/ ", None),
            ("Work/  ", "Work/  ", None),
            ("Home", "Home", None),
            ("Home/ ", "Home/ ", None),
            ("Home/  ", "Home/  ", None),
        ]);
        let numbers: Vec<u32> = shown_and_numbered(&path, account)
            .into_iter()
            .map(|(_, n)| n)
            .filter(|n| *n > 0)
            .collect();
        let mut unique = numbers.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(numbers.len(), unique.len(), "{numbers:?}");
        assert!(numbers.len() >= 2, "{numbers:?}");
    }

    #[test]
    fn a_numbered_name_never_reads_like_a_sibling_that_has_it() {
        let (_dir, path, account, _) = setup_remote(&[
            ("Unnamed folder 2", "Unnamed folder 2", None),
            ("unnamed folder  1", "unnamed folder  1", None),
            ("  ", "  ", None),
            ("   ", "   ", None),
        ]);
        let shown = shown_and_numbered(&path, account);
        let free: Vec<u32> = shown.iter().map(|(_, n)| *n).filter(|n| *n > 0).collect();
        assert_eq!(free, [3, 4], "{shown:?}");
    }

    #[test]
    fn taken_number_reads_the_numbered_form_only() {
        assert_eq!(taken_number("Unnamed folder 7"), Some(7));
        assert_eq!(taken_number("UNNAMED FOLDER   12"), Some(12));
        assert_eq!(taken_number("Unnamed folder"), None);
        assert_eq!(taken_number("Unnamed folder7"), None);
        assert_eq!(taken_number("Unnamed folder 7a"), None);
        assert_eq!(taken_number("Unnamed folder 99999999999"), None);
        assert_eq!(taken_number("Work 3"), None);
    }

    #[test]
    fn very_long_blank_siblings_are_numbered_without_growing_work() {
        let long = " ".repeat(1000);
        let longer = " ".repeat(1001);
        let (_dir, path, account, _) =
            setup_remote(&[(&long, &long, None), (&longer, &longer, None)]);
        assert_eq!(shown_and_numbered(&path, account), [unnamed(1), unnamed(2)]);
    }

    #[test]
    fn an_empty_jmap_parent_leaves_its_named_child_its_name() {
        let (_dir, path, store, account) = jmap_setup();
        let mut inbox = jmap_folder(account, "/", "");
        inbox.role = Some(StoreRole::Inbox);
        store
            .upsert_folders(&[
                jmap_folder(account, "", ""),
                jmap_folder(account, "/Work", "Work"),
                // An empty name with a role: the app shows the role's name.
                inbox,
            ])
            .expect("folders");
        drop(store);
        assert_eq!(
            shown_by_path(&path, account, &["", "/Work"]),
            [(String::new(), 0), ("Work".to_owned(), 1)]
        );
        let rows = list_folders(path, account.0).expect("list");
        assert_eq!(
            rows.first().map(|r| (r.role, r.display_name.as_str())),
            Some((Some(FolderRole::Inbox), ""))
        );
    }

    #[test]
    fn an_empty_jmap_name_past_the_depth_limit_is_empty_too() {
        let (_dir, path, store, account) = jmap_setup();
        let mut folders = Vec::new();
        let mut remote = String::from("x");
        for _ in 0..10 {
            folders.push(jmap_folder(account, &remote, "x"));
            remote.push_str("/x");
        }
        let deepest = format!("{remote}/");
        folders.push(jmap_folder(account, &deepest, ""));
        store.upsert_folders(&folders).expect("folders");
        drop(store);
        assert_eq!(
            shown_by_path(&path, account, &[deepest.as_str()]),
            [(String::new(), MAX_DEPTH)]
        );
    }

    #[test]
    fn an_imap_folder_whose_name_and_server_name_show_nothing_is_empty() {
        // The IMAP fallback is still the server name (#2750); when that
        // shows nothing too, the app shows "Unnamed folder" (#2871).
        let (_dir, path, account, _) = setup_remote(&[("   ", "   ", None)]);
        assert_eq!(shown_names(&path, account), [String::new()]);
    }

    #[test]
    fn folders_without_a_delimiter_are_flat() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("f.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = new_account(&store);
        let mut a = folder(account, "a/b", None);
        a.delimiter = None;
        let mut b = folder(account, "a", None);
        b.delimiter = None;
        store.upsert_folders(&[a, b]).expect("folders");
        drop(store);

        let rows = list_folders(path, account.0).expect("list");
        assert_eq!(
            names_and_depths(&rows),
            [("a".to_string(), 0), ("a/b".to_string(), 0)]
        );
    }

    #[test]
    fn unknown_account_is_empty_and_bad_database_is_a_storage_error() {
        let (_dir, path, _, _) = setup(&[("INBOX", Some(StoreRole::Inbox))]);
        assert_eq!(list_folders(path, 9_999), Ok(Vec::new()));

        let dir = tempfile::tempdir().expect("tempdir");
        let not_a_db = dir.path().to_string_lossy().into_owned();
        assert_eq!(
            list_folders(not_a_db, 1),
            Err(SyncFailure::Failed {
                kind: SyncErrorKind::Storage
            })
        );
    }

    /// Server name → shown name, for comparing lists in any order.
    fn shown_by_remote(path: &str, account: AccountId) -> Vec<(String, String)> {
        let store = Store::open(path).expect("store");
        let remote: HashMap<i64, String> = store
            .list_folders(account)
            .expect("folders")
            .into_iter()
            .map(|f| (f.id.0, f.details.remote_name))
            .collect();
        let mut out: Vec<(String, String)> = list_folders(path.to_owned(), account.0)
            .expect("list")
            .into_iter()
            .map(|r| {
                (
                    remote.get(&r.id).cloned().unwrap_or_default(),
                    r.display_name,
                )
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn a_hidden_role_name_next_to_a_translated_standard_folder_is_encoded() {
        // #1408: the apps show "Trash" for the standard Trash, whatever its
        // server name. `Tr&IAs-ash` is `Tr`, U+200B, `ash`.
        let (_dir, path, account, _) = setup_remote(&[
            ("Deleted Items", "Deleted Items", Some(StoreRole::Trash)),
            ("Tr\u{200B}ash", "Tr&IAs-ash", None),
        ]);
        assert_eq!(shown_names(&path, account), ["Deleted Items", "Tr&IAs-ash"]);
    }

    #[test]
    fn a_hidden_role_name_is_encoded_even_without_that_standard_folder() {
        let (_dir, path, account, _) = setup_remote(&[
            ("INBOX", "INBOX", Some(StoreRole::Inbox)),
            ("Sp\u{200B}am", "Sp&IAs-am", None),
            ("All\u{A0}mail", "All&AKA-mail", None),
            ("\u{202E}Starred", "&IC4-Starred", None),
        ]);
        let mut names = shown_names(&path, account);
        names.sort();
        assert_eq!(
            names,
            ["&IC4-Starred", "All&AKA-mail", "INBOX", "Sp&IAs-am"]
        );
    }

    #[test]
    fn a_hidden_role_name_under_a_parent_and_plain_role_names_keep_their_names() {
        // Standard folders are only ever shown at the top level.
        let (_dir, path, account, _) = setup_remote(&[
            ("Work", "Work", None),
            ("Work/Tr\u{200B}ash", "Work/Tr&IAs-ash", None),
            ("Trash", "Trash", None),
            ("Spam", "Spam", None),
        ]);
        assert_eq!(
            shown_names(&path, account),
            ["Spam", "Trash", "Work", "Trash"]
        );
    }

    #[test]
    fn a_name_that_reads_unnamed_folder_is_encoded_at_any_level() {
        // #2871 review: the apps show a folder with no name as "Unnamed
        // folder"; a server name that only cleans into it mustn't pass for
        // one, at the top level or under a parent, with or without a plain
        // sibling of that name. The plain name stays.
        let (_dir, path, account, _) = setup_remote(&[
            ("Archive", "Archive", None),
            (
                "Archive/Unnamed\u{200B} folder",
                "Archive/Unnamed&IAs- folder",
                None,
            ),
            ("Unnamed\u{200B} folder", "Unnamed&IAs- folder", None),
            ("Work", "Work", None),
            (
                "Work/Unnamed\u{200B} folder",
                "Work/Unnamed&IAs- folder",
                None,
            ),
            ("Work/Unnamed folder", "Work/Unnamed folder", None),
        ]);
        assert_eq!(
            shown_names(&path, account),
            [
                "Archive",
                "Unnamed&IAs- folder",
                "Unnamed&IAs- folder",
                "Work",
                "Unnamed folder",
                "Unnamed&IAs- folder"
            ]
        );
    }

    #[test]
    fn role_names_in_any_shipped_language_count() {
        // A German UI shows the Inbox as "Posteingang".
        let (_dir, path, account, _) = setup_remote(&[
            ("INBOX", "INBOX", Some(StoreRole::Inbox)),
            ("Post\u{200B}eingang", "Post&IAs-eingang", None),
            ("Pa\u{200B}pierkorb", "Pa&IAs-pierkorb", None),
        ]);
        let names = |role_names: &[&str]| -> Vec<String> {
            list_folders_with(path.clone(), account.0, role_names)
                .expect("list")
                .into_iter()
                .map(|r| r.display_name)
                .collect()
        };
        assert_eq!(
            names(&["Posteingang"]),
            ["INBOX", "Papierkorb", "Post&IAs-eingang"]
        );
        // Escaped, quoted or spaced translations match once cleaned.
        assert_eq!(
            names(&[" Papier\u{200B}korb ", "POSTEINGANG"]),
            ["INBOX", "Pa&IAs-pierkorb", "Post&IAs-eingang"]
        );
    }

    #[test]
    fn an_encoded_name_never_matches_a_literal_sibling() {
        // `Rec&-IA4-eipts` is the server name of a folder literally named
        // `Rec&IA4-eipts` (RFC 3501 §5.1.3: `&` is `&-`).
        let (_dir, path, account, _) = setup_remote(&[
            ("Receipts", "Receipts", None),
            ("Rec&IA4-eipts", "Rec&-IA4-eipts", None),
            ("Rec\u{200E}eipts", "Rec&IA4-eipts", None),
        ]);
        assert_eq!(
            shown_by_remote(&path, account),
            [
                ("Rec&-IA4-eipts".to_owned(), "Rec&IA4-eipts".to_owned()),
                ("Rec&IA4-eipts".to_owned(), "Rec&-IA4-eipts".to_owned()),
                ("Receipts".to_owned(), "Receipts".to_owned()),
            ]
        );
        // A third literal pushes it one step further.
        let (_dir, path, account, _) = setup_remote(&[
            ("Receipts", "Receipts", None),
            ("Rec&IA4-eipts", "Rec&-IA4-eipts", None),
            ("Rec&-IA4-eipts", "Rec&--IA4-eipts", None),
            ("Rec\u{200E}eipts", "Rec&IA4-eipts", None),
        ]);
        assert_eq!(
            shown_by_remote(&path, account),
            [
                ("Rec&--IA4-eipts".to_owned(), "Rec&-IA4-eipts".to_owned()),
                ("Rec&-IA4-eipts".to_owned(), "Rec&IA4-eipts".to_owned()),
                ("Rec&IA4-eipts".to_owned(), "Rec&--IA4-eipts".to_owned()),
                ("Receipts".to_owned(), "Receipts".to_owned()),
            ]
        );
    }

    #[test]
    fn the_outcome_does_not_depend_on_order_or_ids() {
        let folders = [
            ("Receipts", "Receipts", None),
            ("Rec&IA4-eipts", "Rec&-IA4-eipts", None),
            ("Rec&-IA4-eipts", "Rec&--IA4-eipts", None),
            ("Rec\u{200E}eipts", "Rec&IA4-eipts", None),
            ("Tr\u{200B}ash", "Tr&IAs-ash", None),
            ("Trash", "Trash", None),
            ("Deleted Items", "Deleted Items", Some(StoreRole::Trash)),
        ];
        let (_dir, path, account, _) = setup_remote(&folders);
        let forward = shown_by_remote(&path, account);
        let mut reversed = folders;
        reversed.reverse();
        let (_dir, path, account, _) = setup_remote(&reversed);
        assert_eq!(shown_by_remote(&path, account), forward);
    }

    #[test]
    fn a_standard_folder_with_a_hidden_character_encodes_nothing_else() {
        // The apps show the role name for it, so its own name doesn't matter.
        let (_dir, path, account, _) = setup_remote(&[
            ("Tr\u{200B}ash", "Tr&IAs-ash", Some(StoreRole::Trash)),
            ("Notes", "Notes", None),
            ("Trash", "Trash", None),
        ]);
        let names = shown_names(&path, account);
        assert_eq!(
            names.get(1..),
            Some(&["Notes".to_owned(), "Trash".to_owned()][..])
        );
    }

    #[test]
    fn a_hidden_role_name_under_the_namespace_or_on_jmap_is_encoded() {
        let (_dir, path, account, _) = setup_with(
            &[
                ("INBOX", "INBOX", Some(StoreRole::Inbox)),
                ("INBOX.Tr\u{200B}ash", "INBOX.Tr&IAs-ash", None),
            ],
            ".",
        );
        assert_eq!(shown_names(&path, account), ["INBOX", "Tr&IAs-ash"]);

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("f.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = store
            .insert_jmap_account(
                &NewAccount {
                    display_name: "Alice".into(),
                    email: "alice@example.org".into(),
                    imap_host: String::new(),
                    imap_port: 0,
                    imap_security: Security::Tls,
                    smtp_host: String::new(),
                    smtp_port: 0,
                    smtp_security: Security::Tls,
                    username: "alice@example.org".into(),
                },
                "https://jmap.example.org/.well-known/jmap",
            )
            .expect("account");
        store
            .upsert_folders(&[folder(account, "Tr\u{200B}ash", None)])
            .expect("folders");
        drop(store);
        assert_eq!(shown_names(&path, account), ["Tr&IAs-ash"]);
    }

    #[test]
    fn the_move_picker_shows_a_hidden_role_name_encoded() {
        let (_dir, path, _account, ids) = setup_remote(&[
            ("Deleted Items", "Deleted Items", Some(StoreRole::Trash)),
            ("Tr\u{200B}ash", "Tr&IAs-ash", None),
            ("Notes", "Notes", None),
        ]);
        let notes = ids.get(2).expect("notes").0;
        let targets: Vec<String> = move_targets(path.clone(), notes)
            .expect("targets")
            .folders
            .into_iter()
            .map(|r| r.display_name)
            .collect();
        assert!(targets.contains(&"Tr&IAs-ash".to_owned()), "{targets:?}");
        assert!(!targets.contains(&"Trash".to_owned()), "{targets:?}");
    }

    #[test]
    fn the_role_name_table_holds_the_english_names() {
        // Copied by hand from values/strings.xml (folder_inbox ... folder_important).
        let keys: HashSet<String> = ROLE_NAMES
            .iter()
            .map(|n| look_key(&folder_name_line(n)))
            .collect();
        for name in [
            "inbox",
            "drafts",
            "sent",
            "archive",
            "spam",
            "trash",
            "all mail",
            "starred",
            "important",
        ] {
            assert!(keys.contains(name), "{name}");
        }
        // Sorted and without duplicates, whatever the directory order.
        assert!(ROLE_NAMES.windows(2).all(|w| matches!(w, [a, b] if a < b)));
        assert!(UNNAMED_NAMES.contains(&"Unnamed folder"));
    }

    #[test]
    fn a_cut_folder_name_does_not_end_in_a_joiner() {
        let long = "\u{1F469}\u{200D}".repeat(600);
        let want = format!("{}\u{1F469}", "\u{1F469}\u{200D}".repeat(498));
        assert_eq!(folder_name_line(&long), want);
        // #2540: nor in a non-joiner a Persian word kept.
        let long = "\u{0645}\u{200C}".repeat(600);
        let want = format!("{}\u{0645}", "\u{0645}\u{200C}".repeat(498));
        assert_eq!(folder_name_line(&long), want);
    }

    #[test]
    fn emoji_joiners_stay_in_folder_names() {
        // #1411, code points from Unicode's emoji-zwj-sequences.txt.
        for name in [
            "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} Family",
            "\u{1F469}\u{1F3FD}\u{200D}\u{1F4BB}",
            "\u{1F3F3}\u{FE0F}\u{200D}\u{1F308}",
            "\u{2764}\u{FE0F}\u{200D}\u{1F525}",
            "\u{1F468}\u{200D}\u{2695}\u{FE0F}",
            // Letters of one non-Latin script (the lead's rule on #1411).
            "\u{915}\u{94D}\u{200D}\u{937}",
            "\u{D28}\u{D4D}\u{200D}\u{D2E}",
        ] {
            assert_eq!(folder_name_line(name), name, "{name:?}");
        }
        for (name, shown) in [
            ("Rec\u{200D}eipts", "Receipts"),
            ("IN\u{200D}BOX", "INBOX"),
            ("\u{200D}\u{1F469}", "\u{1F469}"),
            ("\u{1F469}\u{200D}", "\u{1F469}"),
            ("\u{1F469}\u{200D}\u{200D}\u{1F4BB}", "\u{1F469}\u{1F4BB}"),
            ("\u{1F469}\u{200D}a", "\u{1F469}a"),
            ("a\u{200D}\u{1F469}", "a\u{1F469}"),
            ("\u{1F469}\u{200B}\u{200D}\u{1F4BB}", "\u{1F469}\u{1F4BB}"),
            ("\u{1F469}\u{200D}\u{202E}\u{1F4BB}", "\u{1F469}\u{1F4BB}"),
            ("\u{430}\u{200D}b", "\u{430}b"),
        ] {
            assert_eq!(folder_name_line(name), shown, "{name:?}");
        }
    }

    #[test]
    fn variation_selectors_stay_only_after_an_emoji() {
        // #1498: a variation selector or other default-ignorable is removed,
        // except VS15/VS16 right after an emoji or in a keycap.
        for name in [
            "\u{2764}\u{FE0F}",
            "\u{2764}\u{FE0E} Love",
            "\u{1F3F3}\u{FE0F}\u{200D}\u{1F308}",
            "1\u{FE0F}\u{20E3} First",
            "#\u{FE0F}\u{20E3}",
        ] {
            assert_eq!(folder_name_line(name), name, "{name:?}");
        }
        for (name, shown) in [
            ("Tra\u{FE00}sh", "Trash"),
            ("a\u{FE0F}", "a"),
            ("1\u{FE0F}", "1"),
            ("\u{FE0F}Inbox", "Inbox"),
            ("\u{2764}\u{FE0F}\u{FE0F}", "\u{2764}\u{FE0F}"),
            ("\u{2764}\u{FE00}", "\u{2764}"),
            ("Tra\u{E0100}sh", "Trash"),
            ("Sp\u{180B}am", "Spam"),
            ("Sp\u{180F}am", "Spam"),
            ("Ar\u{17B4}chive", "Archive"),
            ("Ar\u{16FE4}chive", "Archive"),
            ("Dr\u{2065}afts", "Drafts"),
            ("Dr\u{FFF0}afts", "Drafts"),
            ("Dr\u{E0000}afts", "Drafts"),
            ("Dr\u{E0080}afts", "Drafts"),
            ("Dr\u{E0FFF}afts", "Drafts"),
            ("\u{FE00}\u{E0100}\u{180B}", ""),
            // #1498 review: after a Latin letter they only hide.
            ("a\u{E0100}b", "ab"),
            ("a\u{180B}b", "ab"),
            ("a\u{FE00}b", "ab"),
            // #2540: a non-joiner at an edge, next to an ASCII letter or
            // beside a space only hides.
            ("\u{200C}\u{0645}\u{06CC}", "\u{0645}\u{06CC}"),
            ("\u{0645}\u{06CC}\u{200C}", "\u{0645}\u{06CC}"),
            ("\u{0645}\u{200C}a", "\u{0645}a"),
            ("\u{0645} \u{200C}\u{062E}", "\u{0645} \u{062E}"),
        ] {
            assert_eq!(folder_name_line(name), shown, "{name:?}");
        }
        // #1498 review: shown as typed ([`folder_admin::joiner_in_word`]),
        // a variation selector the letter before it uses; #2540: a non-joiner
        // a Persian word needs.
        for name in [
            "\u{0645}\u{06CC}\u{200C}\u{062E}\u{0648}\u{0627}\u{0647}\u{0645}",
            "\u{845B}\u{E0100}\u{98FE}",
            "\u{795E}\u{FE00}\u{793E}",
            "\u{182E}\u{1823}\u{1829}\u{182D}\u{180B}\u{1823}\u{182F}",
        ] {
            assert_eq!(folder_name_line(name), name, "{name:?}");
        }
    }

    #[test]
    fn an_ideographic_variant_is_told_apart_from_its_plain_twin() {
        // #1498 review: `葛<U+E0100>飾` keeps its selector, and next to a
        // plain `葛飾` it is the one shown encoded.
        let variant = "\u{845B}\u{E0100}\u{98FE}";
        let plain = "\u{845B}\u{98FE}";
        let variant_remote = mailcrane_imap::mutf7::encode(variant);
        let plain_remote = mailcrane_imap::mutf7::encode(plain);
        let (_dir, path, account, _) = setup_remote(&[
            (variant, variant_remote.as_str(), None),
            (plain, plain_remote.as_str(), None),
        ]);
        let mut names = shown_names(&path, account);
        names.sort();
        let mut want = [variant_remote.clone(), plain.to_owned()];
        want.sort();
        assert_eq!(names, want);
        // Alone, it shows as typed.
        let (_dir, path, account, _) = setup_remote(&[(variant, variant_remote.as_str(), None)]);
        assert_eq!(shown_names(&path, account), [variant]);
    }

    #[test]
    fn a_variation_selector_look_alike_of_trash_is_encoded() {
        // #1498: `Tra&,gA-sh` is `Tra`, U+FE00, `sh`; `Tra&20DdAA-sh` holds
        // U+E0100 as the surrogate pair DB40 DD00 (RFC 3501 §5.1.3).
        let (_dir, path, account, _) = setup_remote(&[
            ("Trash", "Trash", None),
            ("Tra\u{FE00}sh", "Tra&,gA-sh", None),
            ("Tra\u{E0100}sh", "Tra&20DdAA-sh", None),
            ("Deleted Items", "Deleted Items", Some(StoreRole::Trash)),
        ]);
        let mut names = shown_names(&path, account);
        names.sort();
        assert_eq!(
            names,
            ["Deleted Items", "Tra&,gA-sh", "Tra&20DdAA-sh", "Trash"]
        );
    }

    #[test]
    fn an_emoji_selector_is_told_apart_by_spelling() {
        // #1498 self-review: a kept VS16 alone doesn't make case variants
        // encoded, but `❤︎ Work` and `❤️ Work` don't pass for the real
        // `❤ Work`.
        let (_dir, path, account, _) = setup_remote(&[
            ("\u{2B50}\u{FE0F} Work", "&K1D+Dw- Work", None),
            ("\u{2B50}\u{FE0F} WORK", "&K1D+Dw- WORK", None),
        ]);
        let mut names = shown_names(&path, account);
        names.sort();
        assert_eq!(names, ["\u{2B50}\u{FE0F} WORK", "\u{2B50}\u{FE0F} Work"]);

        let (_dir, path, account, _) = setup_remote(&[
            ("\u{2764} Work", "&J2Q- Work", None),
            ("\u{2764}\u{FE0E} Work", "&J2T+Dg- Work", None),
            ("\u{2764}\u{FE0F} Work", "&J2T+Dw- Work", None),
        ]);
        let mut names = shown_names(&path, account);
        names.sort();
        assert_eq!(names, ["&J2T+Dg- Work", "&J2T+Dw- Work", "\u{2764} Work"]);
    }

    #[test]
    fn only_joiners_and_emoji_selectors_differ_from_the_old_cleaning() {
        // Every string of up to 4 chars from an alphabet of joiners, emoji,
        // modifiers, letters and other hidden characters: removing every
        // ZWJ and VS16 from the output gives what #1400's cleaning (which
        // removed them all; VS16 is invisible since #1498) gave.
        let alphabet = [
            '\u{200D}',
            '\u{1F469}',
            '\u{1F4BB}',
            '\u{FE0F}',
            '\u{1F3FD}',
            'a',
            '\u{915}',
            '\u{94D}',
            '\u{200B}',
            '\u{202E}',
            ' ',
            '\t',
        ];
        let old = |name: &str| -> String {
            let visible: String = name
                .chars()
                .filter(|&c| {
                    !mailcrane_mime::is_bidi_control(c) && !mailcrane_mime::is_invisible(c)
                })
                .map(|c| {
                    if c.is_control() || c.is_whitespace() {
                        ' '
                    } else {
                        c
                    }
                })
                .collect();
            one_line(&visible)
        };
        let mut names = vec![String::new()];
        let mut level = vec![String::new()];
        for _ in 0..4 {
            level = level
                .iter()
                .flat_map(|n| alphabet.iter().map(move |c| format!("{n}{c}")))
                .collect();
            names.extend(level.iter().cloned());
        }
        for name in &names {
            let shown: String = folder_name_line(name)
                .chars()
                .filter(|&c| c != '\u{200D}' && c != '\u{FE0F}')
                .collect();
            assert_eq!(shown, old(name), "{name:?}");
        }
    }

    #[test]
    fn an_emoji_name_sorts_as_shown_and_is_told_apart_from_its_unjoined_twin() {
        let (_dir, path, account, _) = setup_remote(&[
            ("\u{1F468}\u{1F466} Boys", "&2D3caNg93GY- Boys", None),
            (
                "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} Family",
                "&2D3caCAN2D3caSAN2D3cZw- Family",
                None,
            ),
        ]);
        // U+200D sorts before U+1F466, so the family comes first.
        assert_eq!(
            shown_names(&path, account),
            [
                "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} Family",
                "\u{1F468}\u{1F466} Boys",
            ]
        );
        // `&2D3caCAN2D3caQ-` is U+1F468 U+200D U+1F469 (RFC 3501 §5.1.3).
        let (_dir, path, account, _) = setup_remote(&[
            ("\u{1F468}\u{200D}\u{1F469}", "&2D3caCAN2D3caQ-", None),
            ("\u{1F468}\u{1F469}", "&2D3caNg93Gk-", None),
        ]);
        let mut names = shown_names(&path, account);
        names.sort();
        assert_eq!(names, ["&2D3caCAN2D3caQ-", "\u{1F468}\u{1F469}"]);
    }

    #[test]
    fn a_name_with_a_kept_non_joiner_is_told_apart_from_its_twin() {
        // #2540 self-review: the kept U+200C draws nothing between these
        // letters, so the row with it shows its raw name.
        let (_dir, path, account, _) = setup_remote(&[
            (
                "\u{041A}\u{043E}\u{0440}\u{200C}\u{0437}\u{0438}\u{043D}\u{0430}",
                "&BBoEPgRAIAwENwQ4BD0EMA-",
                None,
            ),
            (
                "\u{041A}\u{043E}\u{0440}\u{0437}\u{0438}\u{043D}\u{0430}",
                "&BBoEPgRABDcEOAQ9BDA-",
                None,
            ),
        ]);
        let mut names = shown_names(&path, account);
        names.sort();
        assert_eq!(
            names,
            [
                "&BBoEPgRAIAwENwQ4BD0EMA-",
                "\u{041A}\u{043E}\u{0440}\u{0437}\u{0438}\u{043D}\u{0430}",
            ]
        );
        // Nor can one pass for a role folder: Cyrillic а and ѕ with a
        // non-joiner between them read as `Trash`.
        let shown = folder_name_line("Tr\u{0430}\u{200C}\u{0455}h");
        assert!(shown.contains('\u{200C}'), "{shown:?}");
        assert_eq!(look_key(&shown), look_key("Trash"));
    }

    #[test]
    fn a_kept_non_joiner_does_not_move_a_name_in_the_sort() {
        // #2551 review: `می<U+200C>ا` sorts as `میا`, before `میب`; with the
        // non-joiner (U+200C, after every Arabic letter) it would come last.
        let (_dir, path, account, _) = setup_remote(&[
            ("\u{0645}\u{06CC}\u{0628}", "&BkUGzAYo-", None),
            ("\u{0645}\u{06CC}\u{200C}\u{0627}", "&BkUGzCAMBic-", None),
        ]);
        assert_eq!(
            shown_names(&path, account),
            [
                "\u{0645}\u{06CC}\u{200C}\u{0627}",
                "\u{0645}\u{06CC}\u{0628}"
            ]
        );
    }

    fn row(id: i64, name: &str) -> FolderSummary {
        FolderSummary {
            id,
            display_name: name.to_owned(),
            role: None,
            depth: 0,
            unread_count: 0,
            can_change: false,
            can_take_moves: true,
            can_hold_subfolders: true,
            unnamed_number: 0,
            editable_name: None,
        }
    }

    #[test]
    fn many_look_alikes_over_a_chain_of_siblings_stay_fast() {
        // #1487 review: 9,000 case variants of `abcdefghijklmn<U+200E>`
        // share one key, and 900 unchanged siblings read like each round of
        // their encoding. Walked row by row, that's 8.1M rounds.
        let base = "abcdefghijklmn";
        let mut rows = Vec::new();
        let mut looks = Vec::new();
        for i in 0..9_000_u32 {
            let variant: String = base
                .chars()
                .enumerate()
                .map(|(bit, c)| {
                    if i >> bit & 1 == 1 {
                        c.to_ascii_uppercase()
                    } else {
                        c
                    }
                })
                .collect();
            let shown = format!("{variant}&IA4-");
            rows.push(row(i64::from(i), &variant));
            looks.push(Look {
                parent: Vec::new(),
                key: base.to_owned(),
                spelled: base.to_owned(),
                cleaned: true,
                encoded: Some(shown),
                unnamed: false,
                blank: false,
            });
        }
        for dashes in 0..900 {
            let name = format!("{base}&{}IA4-", "-".repeat(dashes));
            rows.push(row(100_000 + i64::try_from(dashes).expect("small"), &name));
            looks.push(Look {
                parent: Vec::new(),
                key: look_key(&name),
                spelled: look_key(&name),
                cleaned: false,
                encoded: None,
                unnamed: false,
                blank: false,
            });
        }
        let started = std::time::Instant::now();
        tell_apart(&mut rows, &looks, &[]);
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(10), "{took:?}");
        let want_tail = format!("&{}IA4-", "-".repeat(900));
        let plain: HashSet<String> = looks
            .iter()
            .filter(|l| l.encoded.is_none())
            .map(|l| l.key.clone())
            .collect();
        for r in rows.iter().take(9_000) {
            assert!(r.display_name.ends_with(&want_tail), "{}", r.display_name);
            assert!(!plain.contains(&look_key(&r.display_name)));
        }
    }

    #[test]
    fn rounds_are_the_same_as_encoding_one_at_a_time() {
        // A row next to `Rec&IA4-eipts` and `Rec&-IA4-eipts` needs two rounds.
        let (_dir, path, account, _) = setup_remote(&[
            ("Receipts", "Receipts", None),
            ("Rec\u{200E}eipts", "Rec&IA4-eipts", None),
            ("Rec&IA4-eipts", "Rec&-IA4-eipts", None),
            ("Rec&-IA4-eipts", "Rec&--IA4-eipts", None),
        ]);
        let names = shown_names(&path, account);
        assert!(names.contains(&"Rec&--IA4-eipts".to_owned()), "{names:?}");
        assert_eq!(
            names
                .iter()
                .filter(|n| n.as_str() == "Rec&-IA4-eipts")
                .count(),
            1,
            "{names:?}"
        );
    }

    #[test]
    fn a_changed_row_reading_like_an_encoded_one_is_encoded_too() {
        // #1487 review nit: `Rec&IA4-eipts<U+200B>` cleans to the name the
        // look-alike of `Receipts` is shown by.
        let (_dir, path, account, _) = setup_remote(&[
            ("Receipts", "Receipts", None),
            ("Rec\u{200E}eipts", "Rec&IA4-eipts", None),
            ("Rec&IA4-eipts\u{200B}", "Rec&-IA4-eipts&IAs-", None),
            // And one that reads like that row's new name, in turn.
            (
                "Rec&-IA4-eipts&IAs-\u{200C}",
                "Rec&--IA4-eipts&-IAs-&IAw-",
                None,
            ),
        ]);
        let names = shown_names(&path, account);
        assert_eq!(
            names
                .iter()
                .filter(|n| n.as_str() == "Rec&IA4-eipts")
                .count(),
            1,
            "{names:?}"
        );
        assert!(
            names.contains(&"Rec&-IA4-eipts&IAs-".to_owned()),
            "{names:?}"
        );
        assert!(
            names.contains(&"Rec&--IA4-eipts&-IAs-&IAw-".to_owned()),
            "{names:?}"
        );
    }
}
