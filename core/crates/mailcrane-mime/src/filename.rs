//! File names that came from a sender, made safe: one set of rules for a
//! received attachment saved to disk and for every attachment name that goes
//! out, forwarded ones included (#711). Before, the two directions had their
//! own copies, and the outgoing one let bidi controls through.

use crate::bidi::is_bidi_control;
use crate::joiner::{VS15, VS16};

/// Windows device names, with or without an extension (`CON.txt` too),
/// the superscript-digit ports and console names included (#755 review).
const RESERVED: &[&str] = &[
    "con",
    "prn",
    "aux",
    "nul",
    "com1",
    "com2",
    "com3",
    "com4",
    "com5",
    "com6",
    "com7",
    "com8",
    "com9",
    "lpt1",
    "lpt2",
    "lpt3",
    "lpt4",
    "lpt5",
    "lpt6",
    "lpt7",
    "lpt8",
    "lpt9",
    "com\u{b9}",
    "com\u{b2}",
    "com\u{b3}",
    "lpt\u{b9}",
    "lpt\u{b2}",
    "lpt\u{b3}",
    "conin$",
    "conout$",
];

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
/// emoji ([`crate::is_kept_joiner`]).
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

/// Whether [`safe_filename`] drops `c` from a name: control characters, bidi
/// controls, anything invisible ([`is_invisible`]) and `< > : " | ? *`. Public
/// so a check on a name (the "open this file?" question, #1264) uses these
/// rules and keeps no second copy of them. The one exception needs the
/// characters around `c`, so it isn't here: [`safe_filename`] keeps an
/// emoji's own variation selector (VS15 or VS16 that
/// [`crate::is_kept_joiner`] keeps, as in ❤️, #1498 review).
pub fn is_dropped_from_name(c: char) -> bool {
    c.is_control()
        || is_bidi_control(c)
        || is_invisible(c)
        || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
}

/// Whether `chars[i]` is an emoji's own variation selector: VS15 or VS16
/// that [`crate::is_kept_joiner`] keeps, so a name on disk or in a sent
/// message reads as the message view shows it (#1498 review). The
/// zero-width joiner of an emoji sequence still goes, as it always has.
///
/// It also needs its base to stay (#1498 review round 2): in
/// `pay*<U+FE0F><U+20E3>` the keycap's `*` goes, and its VS16 would land
/// after the `y`. A keycap's U+20E3 after it always stays.
fn is_kept_emoji_selector(chars: &[char], i: usize) -> bool {
    let base_stays = i
        .checked_sub(1)
        .and_then(|j| chars.get(j))
        .is_some_and(|&b| !is_dropped_from_name(b));
    base_stays
        && chars
            .get(i)
            .is_some_and(|&c| matches!(c, VS15 | VS16) && crate::is_kept_joiner(chars, i))
}

/// The first characters of `stem` that fit in `room` bytes, never splitting
/// a character, and without a variation selector the cut left with
/// nothing to belong to (a keycap's VS16 cut off from its U+20E3).
fn cut_stem(stem: &str, room: usize) -> String {
    let mut out = String::new();
    for c in stem.chars() {
        if out.len() + c.len_utf8() > room {
            break;
        }
        out.push(c);
    }
    let chars: Vec<char> = out.chars().collect();
    let lone = chars.len().checked_sub(1).is_some_and(|j| {
        matches!(chars.get(j), Some(&(VS15 | VS16))) && !is_kept_emoji_selector(&chars, j)
    });
    if lone {
        out.pop();
    }
    out
}

/// Most bytes in a file name (common file systems allow 255).
pub const MAX_NAME_BYTES: usize = 255;

/// A safe file name made from a sender's: only its last path component; no
/// control characters and nothing invisible ([`is_invisible`]: format
/// characters such as the bidi controls, zero-width characters, the BOM and
/// fillers) that could disguise the extension, except an emoji's own
/// variation selector as in ❤️ (#1498 review); every run of blanks one space,
/// so blanks can't push the real extension out of sight; none of
/// `< > : " | ? *`; no leading dots or spaces, no trailing spaces or dots; not
/// a Windows reserved name; at most [`MAX_NAME_BYTES`] with the extension
/// kept; `attachment` if nothing is left.
pub fn safe_filename(name: &str) -> String {
    // Only the last path component counts.
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let chars: Vec<char> = last.chars().collect();
    let mut cleaned = String::with_capacity(last.len());
    for (i, &c) in chars.iter().enumerate() {
        if is_dropped_from_name(c) && !is_kept_emoji_selector(&chars, i) {
            continue;
        }
        // One space for any run of blanks (#755 review).
        if c.is_whitespace() {
            if !cleaned.ends_with(' ') {
                cleaned.push(' ');
            }
        } else {
            cleaned.push(c);
        }
    }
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
    let mut out = cut_stem(stem, room);
    out.push_str(ext);
    // A cut can leave a dot or space at the end (#755 review).
    let trimmed = out.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    if trimmed.is_empty() {
        "attachment".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// `name` with ` (n)` before its extension, at most [`MAX_NAME_BYTES`]: the
/// stem is cut, never the number or the extension (#755 review), so a long
/// name saved twice gets a different name.
pub fn numbered_filename(name: &str, n: u32) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i <= 16 => name.split_at(i),
        _ => (name, ""),
    };
    let suffix = format!(" ({n}){ext}");
    let room = MAX_NAME_BYTES.saturating_sub(suffix.len());
    let mut out = cut_stem(stem, room);
    out.push_str(&suffix);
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
    fn invisible_and_blank_characters_cant_hide_the_extension() {
        // #755 review: each of these survived, and `invoice.pdf` + a long run of blanks + `.exe` showed as a
        // PDF in a one-line row.
        for hidden in [
            '\u{200b}',
            '\u{2060}',
            '\u{ad}',
            '\u{3164}',
            '\u{2800}',
            '\u{e0041}',
            '\u{34f}',
        ] {
            assert_eq!(
                safe_filename(&format!("invoice{hidden}.exe")),
                "invoice.exe",
                "{hidden:?}"
            );
        }
        let fillers = format!("invoice.pdf{}.exe", "\u{3164}".repeat(200));
        assert_eq!(safe_filename(&fillers), "invoice.pdf.exe");
        let blanks = format!("invoice.pdf{}.exe", "\u{2003}".repeat(200));
        assert_eq!(safe_filename(&blanks), "invoice.pdf .exe");
        assert_eq!(safe_filename("a  \t b.txt"), "a b.txt");
    }

    /// One code point of each Default_Ignorable_Code_Point range, from
    /// Unicode 15's DerivedCoreProperties.txt (copied from the file's
    /// published ranges, not generated by the code under test), plus KHITAN
    /// SMALL SCRIPT FILLER U+16FE4, which draws as blank (#1498).
    const DEFAULT_IGNORABLE_SAMPLES: &[char] = &[
        '\u{ad}',    // 00AD          Cf
        '\u{34f}',   // 034F          Mn
        '\u{61c}',   // 061C          Cf
        '\u{115f}',  // 115F..1160    Lo
        '\u{1160}',  //
        '\u{17b4}',  // 17B4..17B5    Mn
        '\u{17b5}',  //
        '\u{180b}',  // 180B..180D    Mn
        '\u{180d}',  //
        '\u{180e}',  // 180E          Cf
        '\u{180f}',  // 180F          Mn
        '\u{200b}',  // 200B..200F    Cf
        '\u{202a}',  // 202A..202E    Cf
        '\u{2060}',  // 2060..2064    Cf
        '\u{2065}',  // 2065          Cn
        '\u{2066}',  // 2066..206F    Cf
        '\u{206f}',  //
        '\u{3164}',  // 3164          Lo
        '\u{fe00}',  // FE00..FE0F    Mn
        '\u{fe0e}',  //
        '\u{fe0f}',  //
        '\u{feff}',  // FEFF          Cf
        '\u{ffa0}',  // FFA0          Lo
        '\u{fff0}',  // FFF0..FFF8    Cn
        '\u{fff8}',  //
        '\u{1bca0}', // 1BCA0..1BCA3  Cf
        '\u{1d17a}', // 1D173..1D17A  Cf
        '\u{e0000}', // E0000         Cn
        '\u{e0001}', // E0001         Cf
        '\u{e0002}', // E0002..E001F  Cn
        '\u{e001f}', //
        '\u{e0020}', // E0020..E007F  Cf
        '\u{e0080}', // E0080..E00FF  Cn
        '\u{e0100}', // E0100..E01EF  Mn
        '\u{e01ef}', //
        '\u{e01f0}', // E01F0..E0FFF  Cn
        '\u{e0fff}', //
        '\u{16fe4}', // not DICP: a blank-looking filler
    ];

    #[test]
    fn every_default_ignorable_is_invisible() {
        // #1498: the variation selectors, Mongolian FVS, Khmer inherent
        // vowels and the unassigned ranges got past.
        for &c in DEFAULT_IGNORABLE_SAMPLES {
            assert!(is_invisible(c), "{c:?}");
            assert!(is_dropped_from_name(c), "{c:?}");
        }
        // Just outside the ranges: visible.
        for c in [
            'a',
            '\u{ac}',
            '\u{17b3}',
            '\u{17b6}',
            '\u{180a}',
            '\u{1810}',
            '\u{200a}',
            '\u{2070}',
            '\u{fdff}',
            '\u{fe10}',
            '\u{e1000}',
        ] {
            assert!(!is_invisible(c), "{c:?}");
        }
    }

    #[test]
    fn variation_selectors_cant_hide_the_extension() {
        for hidden in ['\u{fe00}', '\u{fe0f}', '\u{e0100}', '\u{180b}', '\u{fff0}'] {
            assert_eq!(
                safe_filename(&format!("invoice{hidden}.exe")),
                "invoice.exe",
                "{hidden:?}"
            );
        }
        assert_eq!(safe_filename("\u{fe0f}\u{fe00}\u{e0100}"), "attachment");
    }

    #[test]
    fn an_emoji_keeps_its_variation_selector() {
        // #1498 review: saved and sent as the message view shows it.
        for name in [
            "\u{2764}\u{fe0f} notes.pdf",
            "1\u{fe0f}\u{20e3} Intro.pdf",
            "\u{2764}\u{fe0e}.txt",
        ] {
            assert_eq!(safe_filename(name), name, "{name:?}");
        }
        // After a letter, or with something hidden between, it goes; so
        // does the joiner of an emoji sequence, as before.
        assert_eq!(safe_filename("paypa\u{fe0f}l.pdf"), "paypal.pdf");
        // Round 2: a keycap whose `*` base goes loses its VS16 with it, so
        // no VS16 lands after the `y` or at the start.
        assert_eq!(safe_filename("pay*\u{fe0f}\u{20e3}.pdf"), "pay\u{20e3}.pdf");
        assert_eq!(safe_filename("*\u{fe0f}\u{20e3}.txt"), "\u{20e3}.txt");
        assert_eq!(
            safe_filename("#\u{fe0f}\u{20e3}.txt"),
            "#\u{fe0f}\u{20e3}.txt"
        );
        assert_eq!(safe_filename("invoice.pd\u{fe0f}f"), "invoice.pdf");
        assert_eq!(
            safe_filename("\u{2764}\u{200b}\u{fe0f}.txt"),
            "\u{2764}.txt"
        );
        assert_eq!(
            safe_filename("\u{1f469}\u{200d}\u{1f4bb}.txt"),
            "\u{1f469}\u{1f4bb}.txt"
        );
    }

    #[test]
    fn more_reserved_names() {
        for name in ["COM\u{b9}.txt", "lpt\u{b3}", "CONIN$", "conout$.log"] {
            assert!(safe_filename(name).starts_with('_'), "{name}");
        }
    }

    #[test]
    fn a_cut_leaves_no_lone_variation_selector() {
        // #1498 review: a keycap cut before its U+20E3 leaves a VS16 after
        // a digit, which hides nothing but is no longer a keycap.
        let name = format!("{}1\u{fe0f}\u{20e3}.pdf", "a".repeat(247));
        assert_eq!(safe_filename(&name), format!("{}1.pdf", "a".repeat(247)));
        let name = format!("{}1\u{fe0f}\u{20e3}.pdf", "a".repeat(243));
        assert_eq!(
            numbered_filename(&name, 2),
            format!("{}1 (2).pdf", "a".repeat(243))
        );
        // An emoji's own selector stays when the cut falls right after it.
        let name = format!("{}\u{2764}\u{fe0f}{}.pdf", "a".repeat(245), "b".repeat(20));
        assert_eq!(
            safe_filename(&name),
            format!("{}\u{2764}\u{fe0f}.pdf", "a".repeat(245))
        );
    }

    #[test]
    fn a_cut_leaves_no_trailing_dot_or_space() {
        let name = format!("{}. x", "a".repeat(254));
        let out = fit_filename(&name);
        assert!(!out.ends_with('.') && !out.ends_with(' '), "{out:?}");
    }

    #[test]
    fn a_numbered_long_name_keeps_its_number_and_extension() {
        let long = format!("{}.pdf", "é".repeat(300));
        let two = numbered_filename(&long, 2);
        assert!(two.len() <= MAX_NAME_BYTES);
        assert!(two.ends_with(" (2).pdf"), "{two}");
        assert_ne!(two, numbered_filename(&long, 3));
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
            let chars: Vec<char> = out.chars().collect();
            prop_assert!(!chars.iter().enumerate().any(|(i, &c)| c.is_control()
                || is_bidi_control(c)
                || (is_invisible(c)
                    && !(matches!(c, crate::joiner::VS15 | crate::joiner::VS16)
                        && crate::is_kept_joiner(&chars, i)))));
            prop_assert!(!out.contains("  "));
            prop_assert!(!out.contains(['/', '\\', '"']));
        }
    }
}
