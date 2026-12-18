//! The one list of characters that show as nothing (#1498): [`is_invisible`]
//! and the Default_Ignorable_Code_Point set under it.
//!
//! This file has no dependencies, and two crates compile it: `mailcrane-mime`
//! (`mod invisible`, re-exported as `mailcrane_mime::is_invisible`) and
//! `mailcrane-jmap`, which doesn't depend on `mailcrane-mime` and includes
//! the same file by `#[path]` (as it does `org.rs` and `psl.rs`) to clean a
//! JMAP identity's name and signature (#2486). A change here changes both.
//! Its tests stay in `filename.rs`.

/// Whether `c` is a Unicode Default_Ignorable_Code_Point: the
/// `Default_Ignorable_Code_Point` section of DerivedCoreProperties.txt
/// (Unicode 15; the property is defined in UAX #44). These render as
/// nothing, so they can hide what a name, an address or a type really is:
/// the zero-width characters, bidi controls, soft hyphen, fillers,
/// variation selectors (U+FE00..U+FE0F, U+E0100..U+E01EF), Mongolian free
/// variation selectors, Khmer inherent vowels and tags. The list goes by the
/// file's ranges, unassigned code points included (U+2065, U+FFF0..U+FFF8,
/// most of U+E0000..U+E0FFF), so a later assignment needs no patch.
///
/// The core's only copy of this list (#1498); the app's `Bidi.kt` mirrors
/// it, and `DefaultIgnorableParityTest` checks the two read alike.
pub fn is_default_ignorable(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fff8}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

/// A character that shows as nothing, so it can hide what a name really is
/// (#755 review, #1498): every default-ignorable code point
/// ([`is_default_ignorable`]), the Unicode format characters (general
/// category Cf) that aren't default-ignorable, and the letters that draw as
/// blank. Callers that show a name keep a variation selector right after an
/// emoji (`mailcrane_mime::is_kept_joiner`).
pub fn is_invisible(c: char) -> bool {
    is_default_ignorable(c)
        || matches!(
            c,
            // Cf (Unicode 15) that isn't default-ignorable: the prepended
            // concatenation marks, interlinear annotation and Egyptian
            // hieroglyph format controls.
            '\u{600}'..='\u{605}'
                | '\u{6dd}'
                | '\u{70f}'
                | '\u{890}'..='\u{891}'
                | '\u{8e2}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{110bd}'
                | '\u{110cd}'
                | '\u{13430}'..='\u{1343f}'
                // Blank letters that aren't default-ignorable: the Braille
                // blank and KHITAN SMALL SCRIPT FILLER.
                | '\u{2800}'
                | '\u{16fe4}'
        )
}
