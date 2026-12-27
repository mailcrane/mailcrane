//! Free-mail domains (#3017, shared with #3020): domains where anyone can
//! get an address, so the domain says nothing about who sent a message.
//! Blocking one of them would bin mail from everyone who uses it; the app
//! blocks the address instead.

/// The free-mail domains, lower case, as A-labels.
pub const FREEMAIL_DOMAINS: &[&str] = &[
    "aol.com",
    "gmail.com",
    "gmx.com",
    "gmx.net",
    "googlemail.com",
    "hotmail.com",
    "icloud.com",
    "live.com",
    "mail.com",
    "me.com",
    "msn.com",
    "outlook.com",
    "proton.me",
    "protonmail.com",
    "web.de",
    "yahoo.com",
    "yandex.com",
    "zoho.com",
];

/// Whether `domain` (lower case, A-labels, no trailing dot) is a free-mail
/// domain. Exact: a subdomain such as `mail.gmail.com` is not one.
pub fn is_freemail(domain: &str) -> bool {
    FREEMAIL_DOMAINS.contains(&domain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_normalised_and_exact() {
        for d in FREEMAIL_DOMAINS {
            assert_eq!(*d, d.to_ascii_lowercase());
            assert!(is_freemail(d));
        }
        assert!(!is_freemail("example.org"));
        assert!(!is_freemail("notgmail.com"));
    }
}
