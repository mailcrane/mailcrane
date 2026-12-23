//! Text another sender wrote, as Mailcrane may show or quote it
//! ([`shown_chars`]), use it as a signature ([`draft_chars`]) or put it on
//! one line such as a Subject ([`line_chars`]) (#2506, #2539, #2549); the
//! user's own draft text keeps more ([`own_chars`], [`own_line_chars`]).

/// `text` with every character that breaks a line (CR LF, a lone CR, NEL
/// U+0085, VT, FF, and the line and paragraph separators U+2028 and
/// U+2029) as a line feed, so the words either side stay apart (#2538
/// review) and a quote's `> ` covers each shown line (#2550 review), and
/// `tab` for a tab. Lazy, so a whole message body is never held as 4-byte
/// chars (#2550 review).
fn lines_of(text: &str, tab: char) -> impl Iterator<Item = char> + '_ {
    let mut it = text.chars().peekable();
    std::iter::from_fn(move || {
        let c = it.next()?;
        Some(match c {
            '\t' => tab,
            '\r' => {
                // CR LF is one line break, not two.
                it.next_if_eq(&'\n');
                '\n'
            }
            '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}' => '\n',
            c => c,
        })
    })
}

/// `text` as the reader may show or share it, or a reply or forward quote
/// it (#2539): a character that breaks a line is a line feed
/// ([`lines_of`]); every other control character (ESC, BEL, NUL, the other
/// C1 controls) is dropped, since one can recolour or hide text where it is
/// shown or copied; so are bidi embeddings, overrides and isolates
/// ([`crate::is_bidi_override`]), which can reverse a quoted line (#2550
/// review). Tabs stay, and so do other invisible characters such as the
/// bidi marks (LRM, RLM, ALM), which keep an RTL line in order. Run it
/// after entities are decoded: `&#x1B;` and `&#13;` are only characters
/// then. It only takes characters out (and a CR LF for a line feed), so
/// the text never gets longer, and it streams: the body is copied once.
#[must_use]
pub fn shown_chars(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    out.extend(
        lines_of(text, '\t').filter(|&c| {
            (matches!(c, '\n' | '\t') || !c.is_control()) && !crate::is_bidi_override(c)
        }),
    );
    out
}

/// `text` as an identity's signature in a draft (#2506): as
/// [`shown_chars`], but a tab is a
/// space, and invisible characters go too, apart from a joiner or selector
/// the word around it needs ([`crate::joiner_in_word`]).
#[must_use]
pub fn draft_chars(text: &str) -> String {
    // A signature is capped, so holding its chars for the look-around
    // that [`crate::joiner_in_word`] needs is cheap.
    let chars: Vec<char> = lines_of(text, ' ').collect();
    chars
        .iter()
        .enumerate()
        .filter(|&(i, &c)| {
            (c == '\n' || !c.is_control())
                && (!crate::is_invisible(c) || crate::joiner_in_word(&chars, i))
        })
        .map(|(_, &c)| c)
        .collect()
}

/// Whether `text` shows nothing on one line (#2625): every character of its
/// [`line_chars`], up to [`crate::limits::MAX_SHOWN_CHARS`], is whitespace,
/// [`crate::is_invisible`] or a non-spacing mark ([`crate::is_non_spacing_mark`],
/// #2648: with no letter to sit on, marks only float). A mark after a letter
/// keeps the line, as the letter shows. Controls and bidi controls count as nothing,
/// as `line_chars` drops them, and so does visible text pushed past the cut
/// by invisible padding. A sender name that shows nothing gives way to the
/// address wherever it is shown.
#[must_use]
pub fn line_shows_nothing(text: &str) -> bool {
    line_chars(text)
        .chars()
        .take(crate::limits::MAX_SHOWN_CHARS)
        .all(|c| c.is_whitespace() || crate::is_invisible(c) || crate::is_non_spacing_mark(c))
}

/// `text` as one line, such as a reply's or forward's Subject (#2549): as
/// [`shown_chars`], but a character that breaks a line, and a tab, is a
/// space, so a decoded `=0D=0A` can't start a header line of its own in a
/// forwarded block; and every bidi control goes, the marks too
/// ([`crate::strip_bidi`], #333), so one can't reorder the field.
#[must_use]
pub fn line_chars(text: &str) -> String {
    lines_of(text, ' ')
        .map(|c| if c == '\n' { ' ' } else { c })
        .filter(|&c| !c.is_control() && !crate::is_bidi_control(c))
        .collect()
}

/// The two overrides, LRO and RLO, which force a run of text into one
/// direction and so can show it reversed. Embeddings and isolates only set
/// a run's base direction, and the marks only steer neutral characters.
fn reverses(c: char) -> bool {
    matches!(c, '\u{202D}' | '\u{202E}')
}

/// The user's own text from a draft, as another device or an outbox copy
/// stored it, put back for editing (#2557 review): a character that breaks
/// a line is a line feed, except the line and paragraph separators, which
/// stay; every other control character but tab is dropped, and so are LRO
/// and RLO; everything else stays as the user wrote it, bidi marks,
/// embeddings and isolates included, so the next save uploads what was
/// there.
#[must_use]
pub fn own_chars(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\r' => {
                it.next_if_eq(&'\n');
                out.push('\n');
            }
            '\u{0B}' | '\u{0C}' | '\u{85}' => out.push('\n'),
            '\n' | '\t' => out.push(c),
            c if c.is_control() || reverses(c) => {}
            c => out.push(c),
        }
    }
    out
}

/// A draft's own Subject (#2557 review): one line, as [`line_chars`], but
/// of the bidi controls only LRO and RLO go; the marks, embeddings and
/// isolates keep a mixed RTL and LTR Subject in the order the user saved
/// it.
#[must_use]
pub fn own_line_chars(text: &str) -> String {
    lines_of(text, ' ')
        .map(|c| if c == '\n' { ' ' } else { c })
        .filter(|&c| !c.is_control() && !reverses(c))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{draft_chars, line_chars, own_chars, own_line_chars, shown_chars};

    #[test]
    fn own_text_drops_controls_but_keeps_bidi_and_separators() {
        assert_eq!(
            own_chars("a\u{1B}[1m\r\nb\rc\t\u{7}d\u{2067}e\u{2069}\u{200F}f\u{2028}g"),
            "a[1m\nb\nc\td\u{2067}e\u{2069}\u{200F}f\u{2028}g"
        );
        // A line break that is a control character stays one, so words
        // don't run together; an override goes.
        assert_eq!(
            own_chars("a\u{0B}b\u{0C}c\u{85}d\u{202E}e\u{202B}f"),
            "a\nb\nc\nde\u{202B}f"
        );
    }

    #[test]
    fn an_own_subject_is_one_line_and_keeps_the_marks() {
        assert_eq!(
            own_line_chars("a\u{202E}b\u{200F}c\r\nTo: x\u{1B}\ty"),
            "ab\u{200F}c To: x y"
        );
        assert_eq!(
            own_line_chars("\u{5E9} \u{2066}v2.1\u{2069}\u{202B}x\u{202C}"),
            "\u{5E9} \u{2066}v2.1\u{2069}\u{202B}x\u{202C}"
        );
    }

    #[test]
    fn one_line_has_spaces_for_line_breaks_and_no_controls() {
        assert_eq!(line_chars(RAW), "Ann[31m Bob  x y z\u{200B}!");
        assert_eq!(
            line_chars("Hi\r\nTo: boss@example.org"),
            "Hi To: boss@example.org"
        );
        assert_eq!(line_chars("a\u{202E}b\u{200F}c"), "abc");
    }

    const RAW: &str = "Ann\u{1B}[31m\r\nBob\r\u{7}\tx\u{0C}y\u{85}z\u{200B}!";

    #[test]
    fn shown_text_drops_controls_but_line_breaks_and_tabs() {
        assert_eq!(shown_chars(RAW), "Ann[31m\nBob\n\tx\ny\nz\u{200B}!");
    }

    #[test]
    fn line_and_paragraph_separators_break_the_line() {
        // #2550 review: otherwise the quote's `> ` covers only the first half.
        assert_eq!(shown_chars("ok\u{2028}I agree\u{2029}x"), "ok\nI agree\nx");
        assert_eq!(draft_chars("a\u{2028}b"), "a\nb");
    }

    #[test]
    fn shown_text_drops_bidi_overrides_but_keeps_the_marks() {
        // #2550 review: U+202E would reverse the quoted line; LRM, RLM and
        // ALM keep an RTL line in order.
        assert_eq!(
            shown_chars("a\u{202A}b\u{202E}c\u{2066}d\u{2069}e\u{200E}f\u{200F}g\u{061C}h"),
            "abcde\u{200E}f\u{200F}g\u{061C}h"
        );
    }

    #[test]
    fn a_draft_also_has_spaces_for_tabs_and_only_needed_joiners() {
        assert_eq!(draft_chars(RAW), "Ann[31m\nBob\n x\ny\nz!");
        // The joiner inside an emoji stays.
        assert_eq!(
            draft_chars("\u{1F469}\u{200D}\u{1F4BB}"),
            "\u{1F469}\u{200D}\u{1F4BB}"
        );
    }
}
