//! The sender shown where only one name fits: list, conversation and
//! search rows, new-mail notifications, the widget and conversation
//! participants (#1466).
//!
//! A From name that claims an address or domain of another organisation
//! than the real address (`"security@yourbank.example" <x@attacker.example>`)
//! is dropped there, so the real address shows instead. The rule is the
//! reader's banner rule, [`phishing::display_name_warning`] (M5-07). The
//! reader itself keeps showing both, with the banner. The address alone is
//! shown, not "name <address>", because a padded name would push the address
//! out of a one-line row.

use crate::messages::{address_line, display_line};
use mailcrane_core::phishing;

/// `name` as shown on one line, or `""` when it claims another organisation
/// than `addr`, or claims any address or domain when `addr` has none to
/// compare with (#2665: a missing or unparseable address backs no claim).
/// Clients then fall back to the address, as they already do for a blank
/// name, or to what they show for a message with no sender.
pub(crate) fn shown_sender_name(name: &str, addr: &str) -> String {
    let shown = name_line(name);
    // The address as shown, each hidden character a U+FFFD (so a forged
    // domain is another organisation's), but uncut (#2575 review): the
    // check reads only the domain after the last '@', and a quoted local
    // part padded past the shown line's cut would push the '@' out of it.
    let addr = mailcrane_mime::address_chars(addr);
    // The raw name for what bidi controls make it look like (an RLO-reversed
    // address), and the shown one for what is left once they are gone: a
    // name padded with thousands of them would hide its address from the
    // check's 4,096-character cap.
    let claims = |name: &str| {
        phishing::display_name_warning(name, &addr).is_some()
            || phishing::unbacked_claim(name, &addr).is_some()
    };
    if claims(name) || claims(&shown) {
        return String::new();
    }
    shown
}

/// Whether `name`, from `addr`, claims `claimed` as the From check reads
/// it (the raw name, then the shown one): the reader keeps a look-alike
/// only beside the banner naming that claim (#2674).
pub(crate) fn name_claims(name: &str, addr: &str, claimed: &str) -> bool {
    let addr = mailcrane_mime::address_chars(addr);
    [name, &name_line(name)]
        .into_iter()
        .any(|n| phishing::display_name_warning(n, &addr).is_some_and(|w| w.claimed == claimed))
}

/// The reader's sender name: [`name_line`], which keeps a look-alike of
/// another organisation for the reader's banner to name, but `""` for a
/// name that claims an address or domain with no usable address beside it
/// (#2665, [`phishing::unbacked_claim`]): there is no real address for the
/// banner to set against it, so it would stand as the sender unchallenged.
pub(crate) fn reader_name(name: &str, addr: &str) -> String {
    let shown = name_line(name);
    let addr = mailcrane_mime::address_chars(addr);
    if phishing::unbacked_claim(name, &addr).is_some()
        || phishing::unbacked_claim(&shown, &addr).is_some()
    {
        return String::new();
    }
    shown
}

/// `name` as shown on one line ([`display_line`]), or `""` when that line
/// shows nothing: every character is whitespace or invisible
/// ([`mailcrane_mime::is_invisible`]), as with a name of joiners only, or one
/// whose visible text the line's cut pushed out past invisible padding
/// (#2625). `display_line` keeps ZWNJ and ZWJ because a script needs them
/// (#2555, #2616), so such a name would otherwise be shown as a blank sender
/// where the address belongs. Clients show the address for `""`.
pub(crate) fn name_line(name: &str) -> String {
    // The same test the core makes of a snoozed sender, so the two agree.
    if mailcrane_mime::line_shows_nothing(name) {
        return String::new();
    }
    display_line(name)
}

/// `addr` as shown on one line ([`address_line`]), or `""` when it has no
/// organisation and shows one by itself (#2672, [`phishing::self_claim`]):
/// a parser can return `yourbank.example` for `<yourbank.example>`, which
/// would stand as the sender unchecked. Clients then show their no-sender
/// text.
pub(crate) fn shown_sender_addr(addr: &str) -> String {
    if phishing::self_claim(addr).is_some() {
        return String::new();
    }
    address_line(addr)
}

/// The reader's sender address, also the real sender its banner names
/// (#2672 review): [`address_line`], but for an address that shows another
/// organisation's by itself ([`phishing::self_claim`]) only the domain after
/// its last `@`, the real organisation, which the banner then sets against
/// the claim ([`phishing::address_claim_warning`]). `""` for such an address
/// with no organisation: nothing could challenge it, so it doesn't show.
pub(crate) fn reader_addr(addr: &str) -> String {
    if phishing::self_claim(addr).is_none() {
        return address_line(addr);
    }
    if phishing::address_claim_warning(addr).is_none() {
        return String::new();
    }
    // The domain as the check read it (#2672 self-review): trimmed, each
    // hidden character a U+FFFD.
    phishing::real_domain(addr)
        .map(|domain| address_line(&domain))
        .unwrap_or_default()
}

/// The address a rule may be made from or prefilled with (#2672
/// self-review): [`address_line`], but `""` for an address with no
/// organisation that shows one by itself ([`phishing::self_claim`]): a From
/// rule `contains yourbank.example` would catch the real bank's mail and put
/// the claim in the rules list. One that claims another organisation through
/// a second `@` has its own organisation, which a rule then files.
pub(crate) fn rule_addr(addr: &str) -> String {
    if !rule_addr_usable(addr) {
        return String::new();
    }
    address_line(addr)
}

/// The address the crypto banner names as the signer's (#2702): the whole
/// stored address, which the signature check compares with a key's user id
/// (a key is on file for an address, not a domain). `""`, so the banner names
/// no one, wherever showing it would differ from what was checked or show
/// what the reader hides (#2861 review):
/// - an address that shows another organisation's by itself
///   ([`phishing::self_claim`]), with a real domain or not: the reader shows
///   only that domain, and a key learnt for the claim (Autocrypt) would put
///   the claim in a trusted banner;
/// - one with whitespace: visible padding wraps the real domain out of view;
/// - one [`address_line`] would cut or mark a hidden character in, which
///   could drop the real domain at the end.
pub(crate) fn crypto_addr(addr: &str) -> String {
    if phishing::self_claim(addr).is_some() || addr.chars().any(char::is_whitespace) {
        return String::new();
    }
    let shown = address_line(addr);
    if shown == addr {
        shown
    } else {
        String::new()
    }
}

/// Whether [`rule_addr`] keeps `addr`.
pub(crate) fn rule_addr_usable(addr: &str) -> bool {
    phishing::self_claim(addr).is_none() || phishing::real_domain(addr).is_some()
}

/// The one label for a sender: the name if it shows (see
/// [`shown_sender_name`]) and shows something, else the address (see
/// [`shown_sender_addr`]), else `""`.
pub(crate) fn sender_label(name: Option<&str>, addr: Option<&str>) -> String {
    let addr = addr.unwrap_or_default();
    let name = shown_sender_name(name.unwrap_or_default(), addr);
    if name.trim().is_empty() {
        shown_sender_addr(addr)
    } else {
        name
    }
}

#[cfg(test)]
mod tests;
