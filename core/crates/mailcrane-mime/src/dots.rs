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

/// Whether `c`, at `at` in `chars`, reads as a dot. Its neighbours are the
/// characters that show next to it: one that shows as nothing (an
/// invisible or a bidi control) or draws on the character before it (a
/// combining mark) is passed over, so it can't hide what is next to a dot
/// (#2689 self-review).
///
/// - Every character [`reads_as_dot`] names, wherever it is.
/// - In text a bidi override, embedding or isolate reorders, every
///   character below, wherever it is: the order shown isn't the order
///   stored, so the neighbours here aren't the ones on screen.
/// - The Arabic-Indic zero (U+0660), the extended Arabic-Indic zero
///   (U+06F0) and the Lisu tone mark (U+A4F8) next to a letter or digit
///   not of their own script: in `yourbank۰example`,
///   `ｙｏｕｒｂａｎｋ۰ｅｘａｍｐｌｅ` or `paypa\u{0627}۰com` (an alef drawn as
///   `l`) the zero is a dot, in `۲۰۲۴` a digit (#2700 review).
/// - The middle dot (U+00B7) and the katakana middle dots (U+30FB, U+FF65)
///   in a word that holds an `@` (or its fullwidth or small form) or a
///   dot: an address is no name. Elsewhere
///   the middle dot except between two `l`s (Catalan `l·l`), and all three
///   except between CJK characters (`列夫·托尔斯泰`, `ジョン・スミス`),
///   where Chinese and Japanese write them between the parts of a name.
fn reads_as_dot_at(chars: &[char], at: usize, reordered: bool) -> bool {
    let Some(&c) = chars.get(at) else {
        return false;
    };
    if reads_as_dot(c) {
        return true;
    }
    if !matches!(
        c,
        '\u{0660}' | '\u{06F0}' | '\u{A4F8}' | '\u{00B7}' | '\u{30FB}' | '\u{FF65}'
    ) {
        return false;
    }
    if reordered {
        return true;
    }
    let passed = |c: &&char| !shows_as_nothing(**c) && !is_combining_mark(**c);
    let prev = chars
        .get(..at)
        .unwrap_or_default()
        .iter()
        .rev()
        .find(passed)
        .copied();
    let next = chars
        .get(at.saturating_add(1)..)
        .unwrap_or_default()
        .iter()
        .find(passed)
        .copied();
    let either = |f: fn(char) -> bool| prev.is_some_and(f) || next.is_some_and(f);
    // Every neighbour there is CJK, and there is one.
    let between_cjk =
        (prev.is_some() || next.is_some()) && prev.is_none_or(is_cjk) && next.is_none_or(is_cjk);
    match c {
        '\u{0660}' | '\u{06F0}' => either(|c| c.is_alphanumeric() && !is_arabic(c)),
        '\u{A4F8}' => either(|c| c.is_alphanumeric() && !is_lisu(c)),
        '\u{00B7}' => {
            in_an_address(chars, at)
                || !(prev.is_some_and(is_l) && next.is_some_and(is_l) || between_cjk)
        }
        _ => in_an_address(chars, at) || !between_cjk,
    }
}

/// Whether the word around `at` (up to the white space on each side) holds
/// an `@`, its fullwidth or small form (which the sender-name check reads
/// as `@`, #2700 review), or a character that reads as a dot anywhere.
fn in_an_address(chars: &[char], at: usize) -> bool {
    let word = |c: &&char| !c.is_whitespace();
    let before = chars
        .get(..at)
        .unwrap_or_default()
        .iter()
        .rev()
        .take_while(word);
    let after = chars
        .get(at.saturating_add(1)..)
        .unwrap_or_default()
        .iter()
        .take_while(word);
    before
        .chain(after)
        .any(|&c| matches!(c, '@' | '\u{FF20}' | '\u{FE6B}') || reads_as_dot(c))
}

/// `text` with every character that reads as a dot where it is replaced by
/// `.` (see [`reads_as_dot_at`]). Every other character is kept as it is.
#[must_use]
pub fn map_dots(text: &str) -> String {
    map_dots_as(text, reorders_text(text))
}

/// [`map_dots`] for `text` whose controls are already gone, with
/// `reordered` saying whether the text it came from had one that reorders
/// ([`reorders_text`]): the sender-name check and the link check drop the
/// bidi controls first, and the rule for reordered text still holds (#2700
/// review).
#[must_use]
pub fn map_dots_as(text: &str, reordered: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    dots_as(&chars, reordered)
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

/// Whether `text` holds a bidi embedding, override or isolate (or their
/// terminators), so the order it shows in isn't the order it is stored in.
#[must_use]
pub fn reorders_text(text: &str) -> bool {
    text.chars().any(reorders)
}

/// For each of `chars`, whether it reads as a dot where it is.
fn dots(chars: &[char]) -> impl Iterator<Item = bool> + '_ {
    dots_as(chars, chars.iter().any(|&c| reorders(c)))
}

fn dots_as(chars: &[char], reordered: bool) -> impl Iterator<Item = bool> + '_ {
    (0..chars.len()).map(move |at| reads_as_dot_at(chars, at, reordered))
}

fn shows_as_nothing(c: char) -> bool {
    is_invisible(c) || is_bidi_control(c)
}

/// A bidi embedding, override or isolate, or their terminators: the
/// controls that change the order text shows in, not the marks.
fn reorders(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// A combining mark that draws on the character before it: the general
/// combining blocks, the Hebrew points and cantillation, the Arabic marks
/// (with Arabic Extended-B and -A's), the ideographic tone marks and the
/// kana voicing marks (#2700 review).
fn is_combining_mark(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036F}'
            | '\u{0483}'..='\u{0489}'
            | '\u{0591}'..='\u{05BD}'
            | '\u{05BF}'
            | '\u{05C1}'..='\u{05C2}'
            | '\u{05C4}'..='\u{05C5}'
            | '\u{05C7}'
            | '\u{0610}'..='\u{061A}'
            | '\u{064B}'..='\u{065F}'
            | '\u{0670}'
            | '\u{06D6}'..='\u{06DC}'
            | '\u{06DF}'..='\u{06E4}'
            | '\u{06E7}'..='\u{06E8}'
            | '\u{06EA}'..='\u{06ED}'
            | '\u{0897}'..='\u{089F}'
            | '\u{08CA}'..='\u{08E1}'
            | '\u{08E3}'..='\u{08FF}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{302A}'..='\u{302F}'
            | '\u{3099}'..='\u{309A}'
            | '\u{FE20}'..='\u{FE2F}'
    )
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

/// Hiragana, katakana (with its phonetic extensions and halfwidth forms),
/// Hangul, and the CJK ideographs with their extensions and compatibility
/// forms.
fn is_cjk(c: char) -> bool {
    matches!(
        c,
        '\u{1100}'..='\u{11FF}'
            | '\u{3040}'..='\u{30FF}'
            | '\u{3130}'..='\u{318F}'
            | '\u{31F0}'..='\u{31FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF66}'..='\u{FF9F}'
            | '\u{20000}'..='\u{2FFFF}'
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
    fn the_self_review_cases_read_as_they_show() {
        for (text, want) in [
            // Chinese writes the middle dot between the parts of a name.
            (
                "\u{5217}\u{592B}\u{00B7}\u{6258}\u{5C14}\u{65AF}\u{6CF0}",
                "\u{5217}\u{592B}\u{00B7}\u{6258}\u{5C14}\u{65AF}\u{6CF0}",
            ),
            // In an address it is a dot, l·l or not.
            ("security@paypal\u{00B7}lu", "security@paypal.lu"),
            ("mail\u{00B7}lloydsbank.co.uk", "mail.lloydsbank.co.uk"),
            (
                "info@\u{4F8B}\u{3048}\u{30FB}\u{30B3}\u{30E0}",
                "info@\u{4F8B}\u{3048}.\u{30B3}\u{30E0}",
            ),
            // Before Latin a katakana middle dot is a dot.
            ("\u{4F8B}\u{3048}\u{30FB}jp", "\u{4F8B}\u{3048}.jp"),
            // A combining mark draws on the zero: it is still a dot.
            (
                "yourbank\u{06F0}\u{0670}example",
                "yourbank.\u{0670}example",
            ),
            // Latin look-alikes and fullwidth letters are letters too.
            (
                "\u{FF59}\u{FF4F}\u{FF55}\u{06F0}\u{FF45}\u{FF58}",
                "\u{FF59}\u{FF4F}\u{FF55}.\u{FF45}\u{FF58}",
            ),
            (
                "p\u{0430}ypal\u{06F0}\u{0441}om",
                "p\u{0430}ypal.\u{0441}om",
            ),
            // Text a bidi override reorders: every look-alike is a dot.
            (
                "x\u{202E}a\u{0660}\u{060C}\u{202C}",
                "x\u{202E}a.\u{060C}\u{202C}",
            ),
            // #2700 review: a letter of its own script drawn as Latin beside
            // it cancels nothing while another neighbour is Latin.
            ("PAYPA\u{A4E1}\u{A4F8}COM", "PAYPA\u{A4E1}.COM"),
            ("paypa\u{0627}\u{06F0}com", "paypa\u{0627}.com"),
            ("shop\u{0660}\u{0661}", "shop.\u{0661}"),
            // A fullwidth or small `@` makes an address too.
            (
                "security\u{FF20}paypal\u{00B7}lu",
                "security\u{FF20}paypal.lu",
            ),
            (
                "info\u{FE6B}\u{4F8B}\u{3048}\u{30FB}\u{30B3}\u{30E0}",
                "info\u{FE6B}\u{4F8B}\u{3048}.\u{30B3}\u{30E0}",
            ),
            // Marks drawn on the zero or the middle dot are passed over.
            (
                "yourbank\u{06F0}\u{08CA}example",
                "yourbank.\u{08CA}example",
            ),
            (
                "yourbank\u{0898}\u{06F0}\u{0898}example",
                "yourbank\u{0898}.\u{0898}example",
            ),
            (
                "yourbank\u{0591}\u{0660}\u{302A}example",
                "yourbank\u{0591}.\u{302A}example",
            ),
        ] {
            assert_eq!(map_dots(text), want, "{text:?}");
            assert_eq!(holds_a_dot(text), text != want, "{text:?}");
        }
        // With the controls already gone, the caller says the text was
        // reordered (#2700 review).
        assert_eq!(map_dots_as("a\u{0660}\u{0627}", true), "a.\u{0627}");
        assert_eq!(map_dots_as("\u{06F2}\u{06F0}", false), "\u{06F2}\u{06F0}");
        assert!(reorders_text("goo\u{202B}e"));
        assert!(!reorders_text("goo\u{200F}e"));
        // A mark only drawing direction reorders nothing.
        assert_eq!(
            map_dots("\u{200F}\u{06F2}\u{06F0}"),
            "\u{200F}\u{06F2}\u{06F0}"
        );
    }

    #[test]
    fn the_dots_that_are_dots_anywhere_stay_dots() {
        for c in ['.', '\u{FF61}', '\u{3002}', '\u{2024}', '\u{2E31}'] {
            let text = format!("\u{30A2}{c}\u{0661}");
            assert!(holds_a_dot(&text), "{c:?}");
            assert!(holds_a_dot(&c.to_string()), "{c:?}");
        }
        assert!(!holds_a_dot("Alice Example"));
        assert!(!holds_a_dot(""));
    }
}
