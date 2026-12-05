//! Cyrillic and Greek letters that look like a Latin letter (#1446): one
//! list for link hosts ([`crate::links`]) and folder names.
//!
//! Deliberately short: letters that only resemble Latin in some fonts (п,
//! г, м) are left out, so real words such as `пример` keep their own look.
//! Upper case is listed on its own, because folding case first would turn
//! `В` (which looks like `B`) into `в` (which doesn't look like `b`).

/// Each look-alike letter and the Latin letter it reads as.
const LATIN_LOOKALIKES: &[(char, char)] = &[
    // Cyrillic, lower case.
    ('\u{0430}', 'a'), // а
    ('\u{0435}', 'e'), // е
    ('\u{043E}', 'o'), // о
    ('\u{0440}', 'p'), // р
    ('\u{0441}', 'c'), // с
    ('\u{0443}', 'y'), // у
    ('\u{0445}', 'x'), // х
    ('\u{0455}', 's'), // ѕ
    ('\u{0456}', 'i'), // і
    ('\u{0458}', 'j'), // ј
    ('\u{04CF}', 'l'), // ӏ
    ('\u{0501}', 'd'), // ԁ
    ('\u{04BB}', 'h'), // һ
    ('\u{051B}', 'q'), // ԛ
    ('\u{051D}', 'w'), // ԝ
    ('\u{0475}', 'v'), // ѵ
    ('\u{04AF}', 'y'), // ү
    // Greek, lower case.
    ('\u{03B1}', 'a'), // α
    ('\u{03B9}', 'i'), // ι
    ('\u{03BA}', 'k'), // κ
    ('\u{03BD}', 'v'), // ν
    ('\u{03BF}', 'o'), // ο
    ('\u{03C1}', 'p'), // ρ
    ('\u{03C5}', 'u'), // υ
    ('\u{03C7}', 'x'), // χ
    ('\u{03F2}', 'c'), // ϲ
    ('\u{03F3}', 'j'), // ϳ
    // Cyrillic, upper case.
    ('\u{0410}', 'A'), // А
    ('\u{0412}', 'B'), // В
    ('\u{0415}', 'E'), // Е
    ('\u{041A}', 'K'), // К
    ('\u{041C}', 'M'), // М
    ('\u{041D}', 'H'), // Н
    ('\u{041E}', 'O'), // О
    ('\u{0420}', 'P'), // Р
    ('\u{0421}', 'C'), // С
    ('\u{0422}', 'T'), // Т
    ('\u{0425}', 'X'), // Х
    ('\u{0405}', 'S'), // Ѕ
    ('\u{0406}', 'I'), // І
    ('\u{0408}', 'J'), // Ј
    ('\u{04AE}', 'Y'), // Ү
    ('\u{0423}', 'Y'), // У
    // A capital that looks lower case.
    ('\u{04BA}', 'h'), // Һ
    ('\u{04C0}', 'I'), // Ӏ
    ('\u{051A}', 'Q'), // Ԛ
    ('\u{051C}', 'W'), // Ԝ
    ('\u{0474}', 'V'), // Ѵ
    // Greek, upper case.
    ('\u{0391}', 'A'), // Α
    ('\u{0392}', 'B'), // Β
    ('\u{0395}', 'E'), // Ε
    ('\u{0396}', 'Z'), // Ζ
    ('\u{0397}', 'H'), // Η
    ('\u{0399}', 'I'), // Ι
    ('\u{039A}', 'K'), // Κ
    ('\u{039C}', 'M'), // Μ
    ('\u{039D}', 'N'), // Ν
    ('\u{039F}', 'O'), // Ο
    ('\u{03A1}', 'P'), // Ρ
    ('\u{03A4}', 'T'), // Τ
    ('\u{03A5}', 'Y'), // Υ
    ('\u{03A7}', 'X'), // Χ
    ('\u{03F9}', 'C'), // Ϲ
    ('\u{037F}', 'J'), // Ϳ
];

/// The code points [`LATIN_LOOKALIKES`] lies within: Greek and Coptic,
/// Cyrillic and Cyrillic Supplement.
const LOOKALIKE_RANGE: std::ops::RangeInclusive<char> = '\u{0370}'..='\u{052F}';

/// The Latin letter `c` reads as, when it's a listed look-alike.
#[must_use]
pub fn latin_for(c: char) -> Option<char> {
    if !LOOKALIKE_RANGE.contains(&c) {
        return None;
    }
    LATIN_LOOKALIKES
        .iter()
        .find(|&&(from, _)| from == c)
        .map(|&(_, to)| to)
}

/// `s` with each look-alike letter replaced by the Latin letter it reads as;
/// every other character, case included, is kept. Fold case afterwards, not
/// before.
#[must_use]
pub fn latin_skeleton(s: &str) -> String {
    s.chars().map(|c| latin_for(c).unwrap_or(c)).collect()
}

/// Whether `s` holds a look-alike letter.
#[must_use]
pub fn has_latin_lookalike(s: &str) -> bool {
    s.chars().any(|c| latin_for(c).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pair, written out, as Unicode's `confusables.txt` (UTS #39)
    /// maps it, with three noted exceptions.
    #[test]
    fn every_pair_matches_the_confusables_list() {
        let expected: &[(char, char)] = &[
            ('а', 'a'),
            ('е', 'e'),
            ('о', 'o'),
            ('р', 'p'),
            ('с', 'c'),
            ('у', 'y'),
            ('х', 'x'),
            ('ѕ', 's'),
            ('і', 'i'),
            ('ј', 'j'),
            ('ӏ', 'l'),
            ('ԁ', 'd'),
            ('һ', 'h'),
            ('ԛ', 'q'),
            ('ԝ', 'w'),
            ('ѵ', 'v'),
            ('ү', 'y'),
            ('α', 'a'),
            ('ι', 'i'),
            // confusables.txt maps κ to ĸ (U+0138, a small-capital k).
            ('κ', 'k'),
            ('ν', 'v'),
            ('ο', 'o'),
            ('ρ', 'p'),
            ('υ', 'u'),
            // Not in confusables.txt; kept from the link check's list.
            ('χ', 'x'),
            ('ϲ', 'c'),
            ('ϳ', 'j'),
            ('А', 'A'),
            ('В', 'B'),
            ('Е', 'E'),
            ('К', 'K'),
            ('М', 'M'),
            ('Н', 'H'),
            ('О', 'O'),
            ('Р', 'P'),
            ('С', 'C'),
            ('Т', 'T'),
            ('Х', 'X'),
            ('Ѕ', 'S'),
            // confusables.txt maps І and Ι to l, as it maps Latin I.
            ('І', 'I'),
            ('Ј', 'J'),
            ('Ү', 'Y'),
            ('У', 'Y'),
            // A capital that looks lower case.
            ('Һ', 'h'),
            // confusables.txt maps Ӏ to l, as it maps Latin I.
            ('Ӏ', 'I'),
            ('Ԛ', 'Q'),
            ('Ԝ', 'W'),
            ('Ѵ', 'V'),
            ('Α', 'A'),
            ('Β', 'B'),
            ('Ε', 'E'),
            ('Ζ', 'Z'),
            ('Η', 'H'),
            ('Ι', 'I'),
            ('Κ', 'K'),
            ('Μ', 'M'),
            ('Ν', 'N'),
            ('Ο', 'O'),
            ('Ρ', 'P'),
            ('Τ', 'T'),
            ('Υ', 'Y'),
            ('Χ', 'X'),
            ('Ϲ', 'C'),
            ('Ϳ', 'J'),
        ];
        assert_eq!(LATIN_LOOKALIKES, expected);
        for &(from, to) in expected {
            assert!(!from.is_ascii() && to.is_ascii_alphabetic(), "{from}");
            if from != 'Һ' {
                assert_eq!(from.is_lowercase(), to.is_ascii_lowercase(), "{from}");
            }
            assert!(LOOKALIKE_RANGE.contains(&from), "{from}");
        }
        // Every lower-case letter's capital is listed too, so a name is
        // mapped whatever its case; but for Ԁ, which looks like no Latin
        // letter (confusables.txt doesn't list it).
        for &(from, to) in expected.iter().filter(|(f, _)| f.is_lowercase()) {
            let upper: Vec<char> = from.to_uppercase().collect();
            if let [upper] = upper[..] {
                if upper != from && upper != 'Ԁ' {
                    assert!(latin_for(upper).is_some(), "{from} -> {upper} ({to})");
                }
            }
        }
    }

    #[test]
    fn the_skeleton_maps_look_alikes_and_keeps_the_rest() {
        assert_eq!(latin_skeleton("QA\u{0430}f9"), "QAaf9");
        // Upper case is mapped before any folding: В reads as B.
        assert_eq!(latin_skeleton("\u{0412}\u{0415}\u{0422}"), "BET");
        assert_eq!(latin_skeleton("\u{039F}\u{03C1}en"), "Open");
        // Letters with no Latin look-alike, digits and marks stay.
        assert_eq!(latin_skeleton("пример-1 例え"), "пpимep-1 例え");
        assert_eq!(latin_skeleton(""), "");
    }

    #[test]
    fn only_listed_letters_count_as_look_alikes() {
        assert!(has_latin_lookalike("QA\u{0430}f9"));
        assert!(has_latin_lookalike("\u{0422}EST"));
        assert!(!has_latin_lookalike("QAaf9"));
        assert!(!has_latin_lookalike("пимгл"));
        assert!(!has_latin_lookalike("例え"));
        assert_eq!(latin_for('a'), None);
        assert_eq!(latin_for('\u{0432}'), None, "в doesn't read as b");
    }
}
