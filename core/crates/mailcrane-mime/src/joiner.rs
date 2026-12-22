//! Where a zero-width joiner (U+200D) is kept in a name that is shown (#1411).
//!
//! A joiner is invisible ([`crate::is_invisible`]), so most of the time it
//! only hides what a name really is: `Rec<U+200D>eipts` looks like
//! `Receipts` (#1397). It has two real uses, and [`is_kept_joiner`] keeps it
//! for exactly those:
//!
//! - between two emoji, where it builds one picture such as 👩‍💻. This is
//!   the shape of UAX #29 rule GB11: `Extended_Pictographic Extend* ZWJ ×
//!   Extended_Pictographic`;
//! - between two letters (or marks) of the same script that isn't Latin,
//!   both of which show something (a Hangul filler, say, doesn't).
//!   Malayalam, Sinhala, Devanagari and other scripts need it to spell some
//!   words (UAX #31 §2.3 lists the contexts where it changes how a word
//!   looks). A joiner between Latin letters, or between letters of two
//!   scripts, changes nothing that can be seen, so it's only a way to hide
//!   (UTS #39 §5, mixed-script detection).
//!
//! Everywhere else, at the start or end of a name included, it's removed.
//!
//! The emoji variation selectors VS15 and VS16 (U+FE0E, U+FE0F) are
//! invisible too (default-ignorable, #1498), and are kept by the same
//! function in their one real use: right after an emoji, where they pick
//! text or emoji presentation (UTS #51, `emoji-variation-sequences.txt`),
//! and as the VS16 of a keycap, `1<U+FE0F><U+20E3>` (UTS #51
//! `Emoji_Keycap_Sequence`). Extended_Pictographic stands in for the list of
//! standardized variation sequences: a selector after a pictograph changes
//! at most how that pictograph is drawn, never what a letter looks like.
//! After a letter, a digit, another selector or at the start, it's removed.
//!
//! The folder list, typed folder names and attachment names share this one
//! rule.

// A path from this file's folder, so mailcrane-jmap, which includes this file
// with `#[path]` (#2486), finds the tables too.
#[path = "joiner/tables.rs"]
mod tables;

/// U+200D ZERO WIDTH JOINER.
pub const ZWJ: char = '\u{200D}';

/// U+FE0E VARIATION SELECTOR-15, text presentation.
pub const VS15: char = '\u{FE0E}';

/// U+FE0F VARIATION SELECTOR-16, emoji presentation.
pub const VS16: char = '\u{FE0F}';

/// U+20E3 COMBINING ENCLOSING KEYCAP.
const KEYCAP: char = '\u{20E3}';

/// Whether the zero-width joiner or emoji variation selector at `chars[i]`
/// is kept (see the module docs). `false` when `chars[i]` is neither. Looks
/// at the raw neighbours, so another invisible or bidi character next to it
/// breaks the join even though it is removed itself: `👩<U+200B><U+200D>💻`
/// keeps neither, and `❤<U+200B><U+FE0F>` drops the selector.
pub fn is_kept_joiner(chars: &[char], i: usize) -> bool {
    match chars.get(i) {
        Some(&ZWJ) => is_kept_zwj(chars, i),
        Some(&c) if c == VS15 || c == VS16 => is_kept_selector(chars, i, c),
        _ => false,
    }
}

/// [`is_kept_joiner`] for VS15 or VS16 `vs` at `chars[i]`: right after an
/// emoji, or a VS16 between a keycap base (`0`-`9`, `#`, `*`) and U+20E3.
fn is_kept_selector(chars: &[char], i: usize, vs: char) -> bool {
    let Some(&prev) = i.checked_sub(1).and_then(|j| chars.get(j)) else {
        return false;
    };
    if is_extended_pictographic(prev) {
        return true;
    }
    let next = i.checked_add(1).and_then(|j| chars.get(j)).copied();
    vs == VS16 && matches!(prev, '0'..='9' | '#' | '*') && next == Some(KEYCAP)
}

/// Whether the Mongolian free variation selector or ideographic variation
/// selector at `chars[i]` belongs to the letter before it, so a name typed
/// with it keeps it (#1498 review). Like [`is_kept_joiner`]'s emoji
/// selectors, these are Default_Ignorable_Code_Point (UAX #44) but pick
/// how the character before them is drawn (Unicode §23.4, Variation
/// Selectors):
///
/// - U+180B..U+180D and U+180F, MONGOLIAN FREE VARIATION SELECTOR ONE to
///   FOUR, right after a Mongolian letter, where they pick one of the
///   letter's written forms (the core spec's Mongolian section, "Free
///   Variation Selectors"; `StandardizedVariants.txt` lists them only
///   after letters);
/// - U+E0100..U+E01EF, VARIATION SELECTOR-17 to 256, right after a
///   Unified_Ideograph, where they pick a registered glyph such as the
///   Katsushika form of 葛, `葛<U+E0100>` (UTS #37, Ideographic Variation
///   Database: the base of an ideographic variation sequence is always a
///   Unified_Ideograph, PropList.txt);
/// - U+FE00..U+FE02, VARIATION SELECTOR-1 to 3, right after a
///   Unified_Ideograph, where they pick the glyph of a CJK compatibility
///   ideograph (`StandardizedVariants.txt`, "CJK compatibility ideographs
///   variation sequences", whose selectors are only these three).
///
/// The other standardized sequences on U+FE00..U+FE0F (math symbols,
/// Myanmar, Phags-pa and so on) aren't kept: none is needed to spell a
/// name.
///
/// After any other character, a Latin letter included (`a<U+E0100>b`
/// looks just like `ab`), at the start, or after another selector, it is
/// only a way to hide, and `false`. `false` when `chars[i]` is neither.
/// U+180E MONGOLIAN VOWEL SEPARATOR is not a selector and is never kept.
/// Typed folder and rule names and the folder list use this; attachment
/// and other shown names don't.
pub fn is_kept_variation_selector(chars: &[char], i: usize) -> bool {
    let Some(&c) = chars.get(i) else {
        return false;
    };
    let Some(&prev) = i.checked_sub(1).and_then(|j| chars.get(j)) else {
        return false;
    };
    match c {
        '\u{180B}'..='\u{180D}' | '\u{180F}' => is_mongolian_letter(prev),
        '\u{FE00}'..='\u{FE02}' | '\u{E0100}'..='\u{E01EF}' => is_unified_ideograph(prev),
        _ => false,
    }
}

/// Whether `chars[i]` is a joiner, selector or space that belongs in the
/// word around it, the one rule for a typed folder or rule name and a JMAP
/// identity's name and signature (#2506; it was the core's
/// `folder_admin::joiner_in_word`). A zero-width joiner (U+200D) or emoji
/// variation selector follows [`is_kept_joiner`] (#1411): between two emoji,
/// as in 👩‍💻, or two letters of one non-Latin script, as Indic words need;
/// right after an emoji, as in ❤️ (#1498). A Mongolian free variation
/// selector or an ideographic one follows [`is_kept_variation_selector`],
/// as in `葛<U+E0100>` (#1498 review).
///
/// A zero-width non-joiner (U+200C) or an ideographic space (U+3000) is
/// kept between two non-ASCII letters or symbols: Persian words need the
/// non-joiner (`می<U+200C>خواهم`), and an IME types U+3000 between CJK words
/// (#1399 review). A kept selector ends its emoji or letter, so
/// `❤️<U+200C>م` keeps it as `❤<U+200C>م` does (#1498 self-review). Between
/// ASCII letters, as in `Rec<U+200C>eipts`, next to an ASCII letter, next
/// to another invisible character (so of two in a row neither is kept), or
/// at either end, each only hides.
///
/// No bidi check is needed: every bidi control is invisible
/// (`crate::is_invisible`) and none is a kept selector.
pub fn joiner_in_word(chars: &[char], i: usize) -> bool {
    let Some(&c) = chars.get(i) else {
        return false;
    };
    if kept_selector(chars, i) {
        return true;
    }
    let letter = |j: Option<usize>| {
        j.and_then(|j| chars.get(j).map(|&x| (j, x)))
            .is_some_and(|(j, x)| {
                !x.is_ascii()
                    && !x.is_whitespace()
                    && !x.is_control()
                    && (!crate::invisible::is_invisible(x) || (x != ZWJ && kept_selector(chars, j)))
            })
    };
    matches!(c, '\u{200C}' | '\u{3000}') && letter(i.checked_sub(1)) && letter(i.checked_add(1))
}

/// Whether `chars[i]` is a joiner or variation selector kept for the
/// character before it: [`is_kept_joiner`] or [`is_kept_variation_selector`].
/// The same selector after a Latin letter, as in `a<U+E0100>b`, isn't kept.
fn kept_selector(chars: &[char], i: usize) -> bool {
    is_kept_joiner(chars, i) || is_kept_variation_selector(chars, i)
}

/// A letter of the Mongolian block (Scripts.txt, general category Lo):
/// U+1820..U+1878 and the Todo, Sibe, Manchu and Ali Gali letters
/// U+1880..U+18AA. The vowel separator, the selectors, digits,
/// punctuation and the Ali Gali marks (Mn) are not.
fn is_mongolian_letter(c: char) -> bool {
    matches!(c, '\u{1820}'..='\u{1878}' | '\u{1880}'..='\u{1884}' | '\u{1887}'..='\u{18A8}' | '\u{18AA}')
}

/// Unified_Ideograph (PropList.txt, Unicode 16): CJK Unified Ideographs,
/// Extensions A to I, and the twelve unified ideographs in the
/// compatibility block.
fn is_unified_ideograph(c: char) -> bool {
    matches!(
        c,
        '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{FA0E}'..='\u{FA0F}'
            | '\u{FA11}'
            | '\u{FA13}'..='\u{FA14}'
            | '\u{FA1F}'
            | '\u{FA21}'
            | '\u{FA23}'..='\u{FA24}'
            | '\u{FA27}'..='\u{FA29}'
            | '\u{20000}'..='\u{2A6DF}'
            | '\u{2A700}'..='\u{2B739}'
            | '\u{2B740}'..='\u{2B81D}'
            | '\u{2B820}'..='\u{2CEA1}'
            | '\u{2CEB0}'..='\u{2EBE0}'
            | '\u{2EBF0}'..='\u{2EE5D}'
            | '\u{30000}'..='\u{3134A}'
            | '\u{31350}'..='\u{323AF}'
    )
}

/// [`is_kept_joiner`] for the zero-width joiner at `chars[i]`.
fn is_kept_zwj(chars: &[char], i: usize) -> bool {
    let Some(&next) = i.checked_add(1).and_then(|j| chars.get(j)) else {
        return false;
    };
    let Some(before) = i.checked_sub(1).and_then(|j| chars.get(..=j)) else {
        return false;
    };
    let Some(&prev) = before.last() else {
        return false;
    };
    // UAX #29 GB11: the nearest character before it that isn't Extend.
    let emoji = is_extended_pictographic(next)
        && before
            .iter()
            .rev()
            .find(|&&c| !is_emoji_extend(c))
            .is_some_and(|&c| is_extended_pictographic(c));
    // A letter that shows nothing, such as the Hangul filler U+3164 or the
    // Khmer inherent vowels, has a script but joins nothing that can be
    // seen: callers drop it, which would leave the joiner between whatever
    // is around it, as in `Rec<U+3164><U+200D><U+3164>eipts` (#2631 review).
    // A Mongolian selector kept for its letter is part of that letter, so
    // the joiner after it still joins.
    let prev_shown = !crate::invisible::is_invisible(prev)
        || is_kept_variation_selector(chars, i.saturating_sub(1));
    emoji
        || (prev_shown
            && !crate::invisible::is_invisible(next)
            && matches!((letter_script(prev), letter_script(next)), (Some(a), Some(b)) if a == b))
}

/// Extended_Pictographic (UTS #51, `emoji-data.txt`).
pub fn is_extended_pictographic(c: char) -> bool {
    let c = u32::from(c);
    tables::EXTENDED_PICTOGRAPHIC
        .binary_search_by(|&(first, last)| {
            if last < c {
                std::cmp::Ordering::Less
            } else if first > c {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// What can sit between an emoji and its joiner: the variation selectors
/// U+FE0E and U+FE0F, the skin-tone modifiers U+1F3FB..=U+1F3FF and the
/// combining enclosing keycap U+20E3.
fn is_emoji_extend(c: char) -> bool {
    matches!(c, VS15 | VS16 | '\u{1F3FB}'..='\u{1F3FF}' | KEYCAP)
}

/// The script of a letter or mark, when it isn't Latin, Common or
/// Inherited; only equality of two results means anything.
fn letter_script(c: char) -> Option<u8> {
    let c = u32::from(c);
    tables::LETTER_SCRIPTS
        .binary_search_by(|&(first, last, _)| {
            if last < c {
                std::cmp::Ordering::Less
            } else if first > c {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .ok()
        .and_then(|n| tables::LETTER_SCRIPTS.get(n))
        .map(|&(_, _, script)| script)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The characters of `s` with each joiner that isn't kept removed.
    fn kept(s: &str) -> String {
        let chars: Vec<char> = s.chars().collect();
        chars
            .iter()
            .enumerate()
            .filter(|&(i, &c)| c != ZWJ || is_kept_joiner(&chars, i))
            .map(|(_, &c)| c)
            .collect()
    }

    #[test]
    fn emoji_sequences_keep_their_joiners() {
        // Code points from Unicode's emoji-zwj-sequences.txt.
        for s in [
            "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} Family",
            // Skin tone between the emoji and the joiner.
            "\u{1F469}\u{1F3FD}\u{200D}\u{1F4BB}",
            // VS16 between.
            "\u{1F3F3}\u{FE0F}\u{200D}\u{1F308}",
            // BMP pictographs: U+2764 before, U+2695 and U+2640 after.
            "\u{2764}\u{FE0F}\u{200D}\u{1F525}",
            "\u{1F468}\u{200D}\u{2695}\u{FE0F}",
            "\u{1F3C3}\u{200D}\u{2640}\u{FE0F}",
        ] {
            assert_eq!(kept(s), s, "{s:?}");
        }
    }

    #[test]
    fn same_script_letters_keep_their_joiners() {
        for s in [
            // Devanagari half form: KA, VIRAMA, ZWJ, SSA.
            "\u{915}\u{94D}\u{200D}\u{937}",
            // Malayalam chillu (old encoding): NA, VIRAMA, ZWJ, then a letter.
            "\u{D28}\u{D4D}\u{200D}\u{D2E}",
            // Sinhala yansaya: RA, AL-LAKUNA, ZWJ, YA.
            "\u{DBB}\u{DCA}\u{200D}\u{DBA}",
            // Arabic, Han and Cyrillic: one script on each side.
            "\u{644}\u{200D}\u{627}",
            "\u{65E5}\u{200D}\u{672C}",
            "\u{430}\u{200D}\u{431}",
            // A Mongolian letter with its free variation selector, then a
            // letter (#2631 review: the selector is part of the letter).
            "\u{1820}\u{180B}\u{200D}\u{1821}",
        ] {
            assert_eq!(kept(s), s, "{s:?}");
        }
    }

    #[test]
    fn other_joiners_are_removed() {
        for (s, want) in [
            ("Rec\u{200D}eipts", "Receipts"),
            ("IN\u{200D}BOX", "INBOX"),
            ("\u{200D}\u{1F469}", "\u{1F469}"),
            ("\u{1F469}\u{200D}", "\u{1F469}"),
            ("\u{1F469}\u{200D}\u{200D}\u{1F4BB}", "\u{1F469}\u{1F4BB}"),
            ("\u{1F469}\u{200D}a", "\u{1F469}a"),
            ("a\u{200D}\u{1F469}", "a\u{1F469}"),
            // The ZWSP and bidi control stay here; callers remove them.
            (
                "\u{1F469}\u{200B}\u{200D}\u{1F4BB}",
                "\u{1F469}\u{200B}\u{1F4BB}",
            ),
            (
                "\u{1F469}\u{200D}\u{202E}\u{1F4BB}",
                "\u{1F469}\u{202E}\u{1F4BB}",
            ),
            ("\u{200D}", ""),
            // Two scripts, or a Latin letter, on one side.
            ("\u{430}\u{200D}b", "\u{430}b"),
            ("\u{915}\u{200D}\u{644}", "\u{915}\u{644}"),
            ("\u{65E5}\u{200D} ", "\u{65E5} "),
            // Digits and spaces aren't letters.
            ("\u{915}\u{200D}1", "\u{915}1"),
            // #2631 review: blank letters and selectors that have a script
            // are invisible, so they join nothing (Hangul fillers, Khmer
            // inherent vowels, a Mongolian selector).
            (
                "Rec\u{3164}\u{200D}\u{3164}eipts",
                "Rec\u{3164}\u{3164}eipts",
            ),
            ("\u{115F}\u{200D}\u{1160}", "\u{115F}\u{1160}"),
            ("\u{FFA0}\u{200D}\u{FFA0}", "\u{FFA0}\u{FFA0}"),
            ("\u{17B4}\u{200D}\u{17B5}", "\u{17B4}\u{17B5}"),
            ("\u{1820}\u{200D}\u{180B}", "\u{1820}\u{180B}"),
            ("\u{180B}\u{200D}\u{1820}", "\u{180B}\u{1820}"),
            ("a\u{180B}\u{200D}\u{1820}", "a\u{180B}\u{1820}"),
            ("\u{AC00}\u{200D}\u{3164}", "\u{AC00}\u{3164}"),
        ] {
            assert_eq!(kept(s), want, "{s:?}");
        }
    }

    /// The characters of `s` with each variation selector that isn't kept
    /// removed.
    fn kept_selectors(s: &str) -> String {
        let chars: Vec<char> = s.chars().collect();
        chars
            .iter()
            .enumerate()
            .filter(|&(i, &c)| !matches!(c, VS15 | VS16) || is_kept_joiner(&chars, i))
            .map(|(_, &c)| c)
            .collect()
    }

    #[test]
    fn emoji_variation_selectors_are_kept_and_others_removed() {
        // #1498: from emoji-variation-sequences.txt and the keycaps of
        // emoji-sequences.txt.
        for s in [
            "\u{2764}\u{FE0F}",
            "\u{2764}\u{FE0E}",
            "\u{A9}\u{FE0F}",
            "\u{1F3F3}\u{FE0F}\u{200D}\u{1F308}",
            "1\u{FE0F}\u{20E3}",
            "#\u{FE0F}\u{20E3}",
            "*\u{FE0F}\u{20E3}",
        ] {
            assert_eq!(kept_selectors(s), s, "{s:?}");
        }
        for (s, want) in [
            ("a\u{FE0F}", "a"),
            ("1\u{FE0F}", "1"),
            ("1\u{FE0E}\u{20E3}", "1\u{20E3}"),
            ("a\u{FE0F}\u{20E3}", "a\u{20E3}"),
            ("\u{FE0F}", ""),
            ("\u{FE0F}a", "a"),
            ("\u{2764}\u{FE0F}\u{FE0F}", "\u{2764}\u{FE0F}"),
            ("\u{2764}\u{200B}\u{FE0F}", "\u{2764}\u{200B}"),
            ("Tra\u{FE0F}sh", "Trash"),
        ] {
            assert_eq!(kept_selectors(s), want, "{s:?}");
        }
        // Only VS15 and VS16: the other selectors are never kept.
        let chars: Vec<char> = "\u{2764}\u{FE00}".chars().collect();
        assert!(!is_kept_joiner(&chars, 1));
        let chars: Vec<char> = "\u{2764}\u{E0100}".chars().collect();
        assert!(!is_kept_joiner(&chars, 1));
    }

    #[test]
    fn mongolian_and_ideographic_selectors_are_kept_after_their_letter() {
        // #1498 review: kept at `chars[1]`.
        for s in [
            "\u{182D}\u{180B}",
            "\u{1820}\u{180C}",
            "\u{1828}\u{180D}",
            "\u{1828}\u{180F}",
            "\u{18AA}\u{180B}",
            "\u{845B}\u{E0100}",
            "\u{3400}\u{E01EF}",
            "\u{FA0E}\u{E0100}",
            "\u{20B9F}\u{E0100}",
            "\u{323AF}\u{E0100}",
            "\u{795E}\u{FE00}",
            "\u{4E0D}\u{FE02}",
        ] {
            let chars: Vec<char> = s.chars().collect();
            assert!(is_kept_variation_selector(&chars, 1), "{s:?}");
        }
        // Not kept at `chars[1]`.
        for s in [
            "a\u{180B}",
            "a\u{E0100}",
            "\u{845B}\u{180B}",
            "\u{182D}\u{E0100}",
            "\u{1810}\u{180B}",
            "\u{1885}\u{180B}",
            "\u{182D}\u{180E}",
            "\u{F900}\u{E0100}",
            "\u{3000}\u{E0100}",
            "\u{2764}\u{E0100}",
            "\u{845B}\u{FE03}",
            "\u{845B}\u{FE0F}",
            "a\u{FE00}",
            "\u{2229}\u{FE00}",
            "\u{180B}\u{180B}",
            "\u{E0100}\u{E0100}",
        ] {
            let chars: Vec<char> = s.chars().collect();
            assert!(!is_kept_variation_selector(&chars, 1), "{s:?}");
        }
        let chars: Vec<char> = "\u{180B}\u{E0100}".chars().collect();
        assert!(!is_kept_variation_selector(&chars, 0));
        assert!(!is_kept_variation_selector(&chars, 5));
    }

    #[test]
    fn only_a_joiner_can_be_kept() {
        let chars: Vec<char> = "\u{1F469}\u{200C}\u{1F4BB}".chars().collect();
        assert!(!is_kept_joiner(&chars, 1));
        assert!(!is_kept_joiner(&chars, 9));
    }

    #[test]
    fn the_tables_are_sorted_and_disjoint() {
        assert!(tables::EXTENDED_PICTOGRAPHIC
            .windows(2)
            .all(|w| matches!(w, [a, b] if a.0 <= a.1 && a.1 < b.0)));
        assert!(tables::LETTER_SCRIPTS
            .windows(2)
            .all(|w| matches!(w, [a, b] if a.0 <= a.1 && a.1 < b.0)));
        // Spot checks against emoji-data.txt and Scripts.txt.
        assert!(is_extended_pictographic('\u{A9}'));
        assert!(is_extended_pictographic('\u{1F4BB}'));
        assert!(!is_extended_pictographic('a'));
        assert!(!is_extended_pictographic('\u{1F3FB}'));
        assert_eq!(letter_script('a'), None);
        assert_eq!(letter_script('\u{301}'), None);
        assert_eq!(letter_script('1'), None);
        assert_eq!(letter_script('\u{915}'), letter_script('\u{94D}'));
        assert_ne!(letter_script('\u{915}'), letter_script('\u{D28}'));
    }

    proptest! {
        /// A kept joiner never has a Latin letter, a blank, another
        /// invisible character or nothing on either side.
        #[test]
        fn kept_joiners_have_a_reason(s in "[a\u{915}\u{94D}\u{644}\u{1F469}\u{1F4BB}\u{2764}\u{FE0F}\u{1F3FD}\u{200B}\u{200D} ]{0,12}") {
            let chars: Vec<char> = s.chars().collect();
            for (i, &c) in chars.iter().enumerate() {
                if c != ZWJ || !is_kept_joiner(&chars, i) {
                    continue;
                }
                let prev = i.checked_sub(1).and_then(|j| chars.get(j)).copied();
                let next = chars.get(i + 1).copied();
                prop_assert!(prev.is_some() && next.is_some());
                prop_assert!(!matches!(prev, Some('a' | ' ' | '\u{200B}' | '\u{200D}')), "before: {:?}", prev);
                prop_assert!(!matches!(next, Some('a' | ' ' | '\u{200B}' | '\u{200D}' | '\u{FE0F}' | '\u{1F3FD}')), "after: {:?}", next);
            }
        }
    }
}
