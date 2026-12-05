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

use crate::messages::display_line;
use mailcrane_core::phishing;

/// `name` as shown on one line, or `""` when it claims another organisation
/// than `addr`. Clients then fall back to the address, as they already do for
/// a blank name.
pub(crate) fn shown_sender_name(name: &str, addr: &str) -> String {
    if phishing::display_name_warning(name, &display_line(addr)).is_some() {
        return String::new();
    }
    display_line(name)
}

/// The one label for a sender: the name if it shows (see
/// [`shown_sender_name`]) and isn't blank, else the address, else `""`.
pub(crate) fn sender_label(name: Option<&str>, addr: Option<&str>) -> String {
    let addr = addr.unwrap_or_default();
    let name = shown_sender_name(name.unwrap_or_default(), addr);
    if name.trim().is_empty() {
        display_line(addr)
    } else {
        name
    }
}

#[cfg(test)]
mod tests;
