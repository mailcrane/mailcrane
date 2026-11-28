//! File names that came from a sender, made safe: one set of rules for a
//! received attachment saved to disk and for every attachment name that goes
//! out, forwarded ones included (#711). Before, the two directions had their
//! own copies, and the outgoing one let bidi controls through.

use crate::bidi::is_bidi_control;

/// Windows device names, with or without an extension (`CON.txt` too).
const RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Most bytes in a file name (common file systems allow 255).
pub const MAX_NAME_BYTES: usize = 255;

/// A safe file name made from a sender's: only its last path component, no
/// control characters, no bidi controls (U+202A–U+202E, U+2066–U+2069,
/// U+200E/F, U+061C) that could disguise the extension, no BOM, none of
/// `< > : " | ? *`, no leading dots or spaces, no trailing spaces or dots, not
/// a Windows reserved name, at most [`MAX_NAME_BYTES`] with the extension
/// kept; `attachment` if nothing is left.
pub fn safe_filename(name: &str) -> String {
    // Only the last path component counts.
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut cleaned: String = last
        .chars()
        .filter(|c| {
            !c.is_control()
                && !is_bidi_control(*c)
                && *c != '\u{feff}'
                && !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
        })
        .collect();
    cleaned = cleaned
        .trim_start_matches(|c: char| c == '.' || c.is_whitespace())
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
        .to_owned();
    if cleaned.is_empty() {
        return "attachment".to_owned();
    }
    let stem = cleaned
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    if RESERVED.contains(&stem.as_str()) {
        cleaned = format!("_{cleaned}");
    }
    fit_filename(&cleaned)
}

/// `name` cut to at most [`MAX_NAME_BYTES`], keeping a sensible extension
/// (short, and after some name) and never splitting a character.
pub fn fit_filename(name: &str) -> String {
    if name.len() <= MAX_NAME_BYTES {
        return name.to_owned();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i <= 16 => name.split_at(i),
        _ => (name, ""),
    };
    let room = MAX_NAME_BYTES.saturating_sub(ext.len());
    let mut out = String::new();
    for c in stem.chars() {
        if out.len() + c.len_utf8() > room {
            break;
        }
        out.push(c);
    }
    out.push_str(ext);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_bidi_override_cant_disguise_the_extension() {
        assert_eq!(safe_filename("invoice\u{202E}fdp.exe"), "invoicefdp.exe");
        assert_eq!(safe_filename("\u{2067}\u{202E}\u{200F}"), "attachment");
    }

    #[test]
    fn paths_reserved_names_and_dots() {
        assert_eq!(safe_filename("../../etc/passwd"), "passwd");
        assert_eq!(safe_filename("a/b\\c.pdf"), "c.pdf");
        assert_eq!(safe_filename("CON.txt"), "_CON.txt");
        assert_eq!(safe_filename("..hidden. "), "hidden");
        assert_eq!(safe_filename(""), "attachment");
    }

    #[test]
    fn a_long_name_keeps_its_extension() {
        let long = format!("{}.pdf", "é".repeat(300));
        let out = safe_filename(&long);
        assert!(out.len() <= MAX_NAME_BYTES);
        assert!(out.ends_with(".pdf"));
    }

    proptest! {
        // #711: for any name, nothing that could break a header, a path or
        // the displayed extension survives, and something is always left.
        #[test]
        fn any_name_comes_out_safe(name in any::<String>()) {
            let out = safe_filename(&name);
            prop_assert!(!out.is_empty());
            prop_assert!(out.len() <= MAX_NAME_BYTES);
            prop_assert!(!out.chars().any(|c| c.is_control() || is_bidi_control(c)));
            prop_assert!(!out.contains(['/', '\\', '"']));
        }
    }
}
