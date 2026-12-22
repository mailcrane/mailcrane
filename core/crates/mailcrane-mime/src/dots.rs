//! Which characters read as a dot in a sender name, where they are (#2689).
//!
//! [`crate::reads_as_dot`] names the characters that read as a dot wherever
//! they are. Some others read as one only by what is around them: a digit
//! zero or a Lisu letter drawn as a dot between Latin letters, a middle dot
//! outside the words that write it. And a digit with a full stop
//! (`⒌`, U+248C) shows a digit and a dot in one character.
//!
//! The sender-name check (`mailcrane-core`'s `phishing::display_name`) maps
//! them with [`map_dots`], and the snooze store's kept sender asks
//! [`holds_a_dot`], so the two agree.

use crate::{is_bidi_control, is_invisible, reads_as_dot};

/// The digit and full stop that a digit-with-full-stop character shows, as
/// UTS #46 maps it: U+2488..=U+249B (`1.` to `20.`) and U+1F100 (`0.`). The
/// other characters from U+1F101 to U+1F10A are digit-with-comma forms, no
/// dot. `None` for any other character.
#[must_use]
pub fn digit_full_stop(c: char) -> Option<&'static str> {
    const FORMS: [&str; 20] = [
        "1.", "2.", "3.", "4.", "5.", "6.", "7.", "8.", "9.", "10.", "11.", "12.", "13.", "14.",
        "15.", "16.", "17.", "18.", "19.", "20.",
    ];
    match c {
        '\u{1F100}' => Some("0."),
        '\u{2488}'..='\u{249B}' => {
            let at = usize::try_from(u32::from(c) - 0x2488).ok()?;
            FORMS.get(at).copied()
        }
        _ => None,
    }
}

/// Whether `c` reads as a dot between `prev` and `next`, the characters
/// that show next to it (`None` at either end):
///
/// - every character [`reads_as_dot`] names, wherever it is;
/// - the Arabic-Indic zero (U+0660), the extended Arabic-Indic zero
///   (U+06F0) and the Lisu tone mark (U+A4F8) next to a Latin letter or a
///   digit 0-9, unless the other side is of their own script: in
///   `yourbank۰example` the zero is a dot, in `۲۰۲۴` or `shop٠١` it is a
///   digit;
/// - the middle dot (U+00B7), except between two `l`s (Catalan `l·l`);
/// - the katakana middle dot (U+30FB) and its halfwidth form (U+FF65),
///   except next to Japanese (kana or a CJK ideograph), which writes it
///   between the parts of a name.
#[must_use]
pub fn reads_as_dot_between(prev: Option<char>, c: char, next: Option<char>) -> bool {
    let either = |f: fn(char) -> bool| prev.is_some_and(f) || next.is_some_and(f);
    match c {
        '\u{0660}' | '\u{06F0}' => either(is_latin_or_digit) && !either(is_arabic),
        '\u{A4F8}' => either(is_latin_or_digit) && !either(is_lisu),
        '\u{00B7}' => !(prev.is_some_and(is_l) && next.is_some_and(is_l)),
        '\u{30FB}' | '\u{FF65}' => !either(is_japanese),
        c => reads_as_dot(c),
    }
}

/// `text` with every character that reads as a dot where it is
/// ([`reads_as_dot_between`]) replaced by `.`. Its neighbours are the
/// characters that show: one that shows as nothing (an invisible or a bidi
/// control) is passed over, so it can't hide what is next to a dot. Those
/// are kept as they are, and so is every other character.
#[must_use]
pub fn map_dots(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    dots(&chars)
        .zip(&chars)
        .map(|(dot, &c)| if dot { '.' } else { c })
        .collect()
}

/// Whether `text` holds a character that reads as a dot where it is
/// ([`map_dots`]) or a digit with a full stop ([`digit_full_stop`]).
#[must_use]
pub fn holds_a_dot(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    chars.iter().any(|&c| digit_full_stop(c).is_some()) || dots(&chars).any(|dot| dot)
}

/// For each of `chars`, whether it reads as a dot between the characters
/// that show on each side of it.
fn dots(chars: &[char]) -> impl Iterator<Item = bool> + '_ {
    let shows = |c: &&char| !shows_as_nothing(**c);
    chars.iter().enumerate().map(move |(i, &c)| {
        if shows_as_nothing(c) {
            return false;
        }
        let prev = chars.get(..i).unwrap_or_default().iter().rev().find(shows);
        let next = chars
            .get(i.saturating_add(1)..)
            .unwrap_or_default()
            .iter()
            .find(shows);
        reads_as_dot_between(prev.copied(), c, next.copied())
    })
}

fn shows_as_nothing(c: char) -> bool {
    is_invisible(c) || is_bidi_control(c)
}

/// A digit 0-9 or a Latin letter: ASCII, Latin-1, Latin Extended-A and -B,
/// and Latin Extended Additional.
fn is_latin_or_digit(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || (c.is_alphabetic() && matches!(c, '\u{00C0}'..='\u{024F}' | '\u{1E00}'..='\u{1EFF}'))
}

/// Arabic, Arabic Supplement, Arabic Extended-A and the presentation forms.
fn is_arabic(c: char) -> bool {
    matches!(
        c,
        '\u{0600}'..='\u{06FF}'
            | '\u{0750}'..='\u{077F}'
            | '\u{08A0}'..='\u{08FF}'
            | '\u{FB50}'..='\u{FDFF}'
            | '\u{FE70}'..='\u{FEFF}'
    )
}

/// Lisu and the Lisu supplement.
fn is_lisu(c: char) -> bool {
    matches!(c, '\u{A4D0}'..='\u{A4FF}' | '\u{11FB0}')
}

fn is_l(c: char) -> bool {
    matches!(c, 'l' | 'L')
}

/// Hiragana, katakana (with its phonetic extensions and halfwidth forms)
/// and the CJK ideographs.
fn is_japanese(c: char) -> bool {
    matches!(
        c,
        '\u{3040}'..='\u{30FF}'
            | '\u{31F0}'..='\u{31FF}'
            | '\u{FF66}'..='\u{FF9F}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digit_full_stops_expand_to_the_digit_and_a_dot() {
        assert_eq!(digit_full_stop('\u{2488}'), Some("1."));
        assert_eq!(digit_full_stop('\u{248C}'), Some("5."));
        assert_eq!(digit_full_stop('\u{249B}'), Some("20."));
        assert_eq!(digit_full_stop('\u{1F100}'), Some("0."));
        // Digit-with-comma forms and their neighbours are no dot.
        for c in ['\u{1F101}', '\u{1F10A}', '\u{2487}', '\u{249C}', '5', '.'] {
            assert_eq!(digit_full_stop(c), None, "{c:?}");
        }
        assert!(holds_a_dot("office36\u{248C}com"));
    }

    #[test]
    fn digit_and_letter_look_alikes_are_a_dot_only_between_latin() {
        for (text, want) in [
            ("yourbank\u{0660}example", "yourbank.example"),
            ("yourbank\u{06F0}example", "yourbank.example"),
            ("yourbank\u{A4F8}example", "yourbank.example"),
            ("office365\u{06F0}com", "office365.com"),
            // An invisible next to it hides nothing.
            (
                "yourbank\u{200B}\u{0660}\u{200B}example",
                "yourbank\u{200B}.\u{200B}example",
            ),
            // Among digits or letters of its own script it is one of them.
            (
                "\u{06F2}\u{06F0}\u{06F2}\u{06F4}",
                "\u{06F2}\u{06F0}\u{06F2}\u{06F4}",
            ),
            ("shop\u{0660}\u{0661}", "shop\u{0660}\u{0661}"),
            (
                "\u{A4EB}\u{A4F3}\u{A4F8}\u{A4DF}",
                "\u{A4EB}\u{A4F3}\u{A4F8}\u{A4DF}",
            ),
            // Alone, or next to a space, it is a digit.
            ("Room \u{0660}", "Room \u{0660}"),
        ] {
            assert_eq!(map_dots(text), want, "{text:?}");
            assert_eq!(holds_a_dot(text), text != want, "{text:?}");
        }
    }

    #[test]
    fn middle_dots_are_a_dot_outside_the_words_that_write_them() {
        for (text, want) in [
            ("yourbank\u{00B7}example", "yourbank.example"),
            ("yourbank\u{0387}example", "yourbank.example"),
            ("yourbank\u{2027}example", "yourbank.example"),
            ("yourbank\u{2219}example", "yourbank.example"),
            ("yourbank\u{22C5}example", "yourbank.example"),
            ("yourbank\u{30FB}example", "yourbank.example"),
            ("yourbank\u{FF65}example", "yourbank.example"),
            ("mail\u{00B7}example", "mail.example"),
            // Catalan writes l·l, and Japanese writes the katakana middle
            // dot between the parts of a name.
            (
                "Gemma Col\u{00B7}lecci\u{00F3}",
                "Gemma Col\u{00B7}lecci\u{00F3}",
            ),
            ("PARAL\u{00B7}LEL", "PARAL\u{00B7}LEL"),
            (
                "\u{30B8}\u{30E7}\u{30F3}\u{30FB}\u{30B9}\u{30DF}\u{30B9}",
                "\u{30B8}\u{30E7}\u{30F3}\u{30FB}\u{30B9}\u{30DF}\u{30B9}",
            ),
            (
                "\u{FF7C}\u{FF9E}\u{FF6E}\u{FF9D}\u{FF65}\u{FF7D}",
                "\u{FF7C}\u{FF9E}\u{FF6E}\u{FF9D}\u{FF65}\u{FF7D}",
            ),
        ] {
            assert_eq!(map_dots(text), want, "{text:?}");
            assert_eq!(holds_a_dot(text), text != want, "{text:?}");
        }
    }

    #[test]
    fn the_dots_that_are_dots_anywhere_stay_dots() {
        for c in ['.', '\u{FF61}', '\u{3002}', '\u{2024}', '\u{2E31}'] {
            assert!(reads_as_dot_between(None, c, None), "{c:?}");
            assert!(
                reads_as_dot_between(Some('\u{30A2}'), c, Some('\u{0661}')),
                "{c:?}"
            );
        }
        assert!(!holds_a_dot("Alice Example"));
        assert!(!holds_a_dot(""));
    }
}
