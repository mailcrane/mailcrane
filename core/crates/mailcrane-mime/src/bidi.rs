//! Unicode bidirectional formatting characters in text from a sender.
//!
//! An override such as U+202E (RLO) makes everything after it display right
//! to left, so `invoice\u{202E}fdp.exe` shows as `invoiceexe.pdf`. Text from a
//! message that the app shows on its own line (a subject, an attachment name,
//! a sender's name, a list preview) has no use for these characters, so they
//! are removed before display (#315, #314, #1468). Text inside a message body,
//! once the message is open, is left alone:
//! right-to-left languages rely on them there, and the body renders in a
//! sandboxed view.

use std::borrow::Cow;

/// Whether `c` is a bidi embedding, override, isolate or mark: U+202A–U+202E
/// (LRE, RLE, PDF, LRO, RLO), U+2066–U+2069 (LRI, RLI, FSI, PDI), U+200E and
/// U+200F (LRM, RLM) and U+061C (ALM). Everything [`strip_bidi`] removes from
/// text a sender wrote; for a name the user types, see [`is_bidi_override`].
pub fn is_bidi_control(c: char) -> bool {
    is_bidi_override(c) || matches!(c, '\u{200e}' | '\u{200f}' | '\u{061c}')
}

/// Whether `c` is a bidi embedding, override or isolate: U+202A–U+202E and
/// U+2066–U+2069. That is [`is_bidi_control`] without the three marks. These
/// reorder the text after them, so a sender name holding one reads
/// differently in every recipient's client (#1775). For the marks in a name,
/// see [`name_reorders`].
pub fn is_bidi_override(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Whether `c` is RLM (U+200F) or ALM (U+061C): strong right-to-left
/// characters (Bidi_Class R and AL, UAX #9), so one at the start of a name
/// makes it read right to left where direction comes from the first strong
/// character, and ones between Latin words reverse their order.
fn is_right_to_left_mark(c: char) -> bool {
    matches!(c, '\u{200f}' | '\u{061c}')
}

/// Whether `c` is a letter of a script written right to left: Hebrew,
/// Arabic, Syriac, Thaana, N'Ko, Samaritan, Mandaic and the historic
/// scripts of the right-to-left blocks (Bidi_Class R or AL, UAX #9). Without
/// a bidi table this takes the alphabetic characters of those blocks, minus
/// every combining mark in them (General_Category M, Unicode 16): a mark
/// such as Samaritan U+0816 is alphabetic but has no direction of its own,
/// so it must not let a mark-only "right-to-left" name keep RLM.
pub fn is_right_to_left_letter(c: char) -> bool {
    let rtl_block = matches!(
        u32::from(c),
        0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF
    );
    let combining = matches!(
        u32::from(c),
        0x0591..=0x05BD
            | 0x05BF
            | 0x05C1..=0x05C2
            | 0x05C4..=0x05C5
            | 0x05C7
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x06DF..=0x06E4
            | 0x06E7..=0x06E8
            | 0x06EA..=0x06ED
            | 0x0711
            | 0x0730..=0x074A
            | 0x07A6..=0x07B0
            | 0x07EB..=0x07F3
            | 0x07FD
            | 0x0816..=0x0819
            | 0x081B..=0x0823
            | 0x0825..=0x0827
            | 0x0829..=0x082D
            | 0x0859..=0x085B
            | 0x0897..=0x089F
            | 0x08CA..=0x08E1
            | 0x08E3..=0x08FF
            | 0xFB1E
            | 0x10A01..=0x10A03
            | 0x10A05..=0x10A06
            | 0x10A0C..=0x10A0F
            | 0x10A38..=0x10A3A
            | 0x10A3F
            | 0x10AE5..=0x10AE6
            | 0x10D24..=0x10D27
            | 0x10D69..=0x10D6D
            | 0x10EAB..=0x10EAC
            | 0x10EFA..=0x10EFF
            | 0x10F46..=0x10F50
            | 0x10F82..=0x10F85
            | 0x1E8D0..=0x1E8D6
            | 0x1E944..=0x1E94A
    );
    rtl_block && !combining && c.is_alphabetic()
}

/// Whether a sender name the user typed holds a character that makes it read
/// differently from how it is stored (#1775): a bidi override, embedding or
/// isolate anywhere, or RLM or ALM in a name with no right-to-left letter.
/// Real names in Hebrew and Arabic use RLM and ALM, so a name with a
/// right-to-left letter keeps them; LRM always passes, as it can't make a
/// name read right to left.
pub fn name_reorders(name: &str) -> bool {
    name.chars().any(is_bidi_override)
        || (name.chars().any(is_right_to_left_mark) && !name.chars().any(is_right_to_left_letter))
}

/// `name` without what [`name_reorders`] refuses: the overrides, embeddings
/// and isolates, and RLM and ALM when it has no right-to-left letter. For a
/// name stored before #1775. Borrows when there is nothing to remove.
pub fn strip_name_reordering(name: &str) -> Cow<'_, str> {
    if !name_reorders(name) {
        return Cow::Borrowed(name);
    }
    let marks_go = !name.chars().any(is_right_to_left_letter);
    Cow::Owned(
        name.chars()
            .filter(|&c| !is_bidi_override(c) && !(marks_go && is_right_to_left_mark(c)))
            .collect(),
    )
}

/// Whether `name` has nothing to show: only white space, bidi marks and
/// characters that draw as nothing ([`crate::is_invisible`]). A name with any
/// visible character isn't blank, hidden characters around it included.
pub fn name_is_blank(name: &str) -> bool {
    name.chars()
        .all(|c| c.is_whitespace() || is_bidi_control(c) || crate::is_invisible(c))
}

/// A stored account or identity name as it is shown (#1831, #2629):
/// without what [`name_reorders`] refuses ([`strip_name_reordering`]),
/// trimmed, and empty when [`name_is_blank`]. The one rule for the app's
/// screens, From and the local search's `account:` match.
pub fn shown_name(stored: &str) -> String {
    let clean = strip_name_reordering(stored);
    let clean = clean.trim();
    if name_is_blank(clean) {
        String::new()
    } else {
        clean.to_owned()
    }
}

/// `text` without bidi controls ([`is_bidi_control`]), so it displays in the
/// order it is stored. Borrows when there is nothing to remove.
pub fn strip_bidi(text: &str) -> Cow<'_, str> {
    if text.chars().any(is_bidi_control) {
        Cow::Owned(text.chars().filter(|&c| !is_bidi_control(c)).collect())
    } else {
        Cow::Borrowed(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_overrides_isolates_and_marks() {
        let cases = [
            ("RLO", "invoice\u{202e}fdp.exe", "invoicefdp.exe"),
            ("LRO", "\u{202d}abc\u{202c}", "abc"),
            ("RLI", "pay \u{2067}cba\u{2069} now", "pay cba now"),
            ("FSI", "\u{2068}x\u{2069}", "x"),
            ("PDI alone", "a\u{2069}b", "ab"),
            ("LRE/RLE/PDF", "\u{202a}a\u{202b}b\u{202c}", "ab"),
            ("LRI", "\u{2066}a", "a"),
            ("marks", "a\u{200e}b\u{200f}c\u{061c}d", "abcd"),
        ];
        for (what, input, want) in cases {
            assert_eq!(strip_bidi(input), want, "{what}");
        }
    }

    #[test]
    fn keeps_right_to_left_letters_and_borrows_clean_text() {
        let hebrew = "שלום עולם";
        assert!(matches!(strip_bidi(hebrew), Cow::Borrowed(s) if s == hebrew));
        let arabic = "مرحبا.pdf";
        assert_eq!(strip_bidi(arabic), arabic);
        // Zero-width joiners matter for emoji and some scripts; not bidi.
        assert_eq!(strip_bidi("👩\u{200d}💻"), "👩\u{200d}💻");
    }

    #[test]
    fn detects_each_control() {
        for c in [
            '\u{202a}', '\u{202e}', '\u{2066}', '\u{2069}', '\u{200e}', '\u{200f}', '\u{061c}',
        ] {
            assert!(is_bidi_control(c), "{:04X}", u32::from(c));
        }
        for c in ['a', '\u{2029}', '\u{2065}', '\u{200d}', '\u{202f}'] {
            assert!(!is_bidi_control(c), "{:04X}", u32::from(c));
        }
    }

    #[test]
    fn right_to_left_letters_are_told_from_marks_digits_and_latin() {
        for c in [
            '\u{05d0}',
            '\u{05ea}',
            '\u{0627}',
            '\u{064a}',
            '\u{06cc}',
            '\u{0710}',
            '\u{0780}',
            '\u{07ca}',
            '\u{fb2a}',
            '\u{fe8d}',
            '\u{10900}',
            '\u{1e900}',
        ] {
            assert!(is_right_to_left_letter(c), "{:04X}", u32::from(c));
        }
        for c in [
            'a',
            '\u{00e9}',
            '\u{200f}',
            '\u{061c}',
            '\u{200e}',
            '\u{0661}',
            '\u{06f1}',
            '\u{05b0}',
            '\u{064b}',
            '\u{0670}',
            '\u{060c}',
            '\u{0f40}',
            '\u{4e00}',
            // Alphabetic combining marks of the rarer right-to-left scripts.
            '\u{0816}',
            '\u{0825}',
            '\u{0859}',
            '\u{08d4}',
            '\u{10a01}',
            '\u{10d24}',
            '\u{1e8d0}',
            '\u{1e944}',
        ] {
            assert!(!is_right_to_left_letter(c), "{:04X}", u32::from(c));
        }
    }

    #[test]
    fn a_name_reorders_with_an_override_or_a_right_to_left_mark_and_no_right_to_left_letter() {
        let cases = [
            ("RLO", "Ann \u{202e}moc", true, "Ann moc"),
            (
                "RLM, Latin",
                "\u{200f}com\u{200f}.\u{200f}bank",
                true,
                "com.bank",
            ),
            ("ALM, Latin", "Ann\u{061c}", true, "Ann"),
            ("RLM, digits only", "\u{0661}\u{200f}", true, "\u{0661}"),
            ("LRM", "Ann\u{200e}", false, "Ann\u{200e}"),
            (
                "RLM, Hebrew",
                "\u{200f}\u{05d3}\u{05d5}\u{05d3}",
                false,
                "\u{200f}\u{05d3}\u{05d5}\u{05d3}",
            ),
            (
                "ALM, Arabic",
                "\u{0639}\u{0644}\u{064a}\u{061c} Ali",
                false,
                "\u{0639}\u{0644}\u{064a}\u{061c} Ali",
            ),
            (
                "RLO and RLM, Hebrew",
                "\u{05d3}\u{202e}x\u{200f}",
                true,
                "\u{05d3}x\u{200f}",
            ),
            (
                "RLM, Latin and a Samaritan mark",
                "\u{200f}com\u{200f}.\u{200f}bank\u{0816}",
                true,
                "com.bank\u{0816}",
            ),
            ("plain", "Ann Example", false, "Ann Example"),
        ];
        for (what, name, reorders, stripped) in cases {
            assert_eq!(name_reorders(name), reorders, "{what}");
            assert_eq!(strip_name_reordering(name), stripped, "{what}");
            assert!(!name_reorders(&strip_name_reordering(name)), "{what}");
        }
    }

    #[test]
    fn overrides_are_the_controls_without_the_marks() {
        for c in [
            '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}',
            '\u{2068}', '\u{2069}',
        ] {
            assert!(is_bidi_override(c), "{:04X}", u32::from(c));
            assert!(is_bidi_control(c), "{:04X}", u32::from(c));
        }
        for c in [
            '\u{200e}', '\u{200f}', '\u{061c}', 'a', '\u{2065}', '\u{202f}',
        ] {
            assert!(!is_bidi_override(c), "{:04X}", u32::from(c));
        }
    }
}
