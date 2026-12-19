//! Text another sender wrote, as Mailcrane may show or quote it
//! ([`shown_chars`]) or use it as a signature ([`draft_chars`]) (#2506,
//! #2539).

/// `text` with every control that breaks a line (CR LF, a lone CR, NEL
/// U+0085, VT, FF) as a line feed, so the words either side stay apart
/// (#2538 review), and `tab` for a tab.
fn lines_of(text: &str, tab: char) -> Vec<char> {
    let mut chars: Vec<char> = Vec::with_capacity(text.len());
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        chars.push(match c {
            '\t' => tab,
            '\r' => {
                // CR LF is one line break, not two.
                it.next_if_eq(&'\n');
                '\n'
            }
            '\u{0B}' | '\u{0C}' | '\u{85}' => '\n',
            c => c,
        });
    }
    chars
}

/// `text` as the reader may show or share it, or a reply or forward quote
/// it (#2539): a control that
/// breaks a line is a line feed; every other control character (ESC, BEL,
/// NUL, the other C1 controls) is dropped, since one can recolour or hide
/// text where it is shown or copied; tabs stay, and so do invisible
/// characters such as bidi marks, which keep an RTL line in order. Run it after entities are
/// decoded: `&#x1B;` and `&#13;` are only characters then. It only takes
/// characters out (and a CR LF for a line feed), so the text never gets
/// longer.
#[must_use]
pub fn shown_chars(text: &str) -> String {
    lines_of(text, '\t')
        .into_iter()
        .filter(|&c| matches!(c, '\n' | '\t') || !c.is_control())
        .collect()
}

/// `text` as an identity's signature in a draft (#2506): as
/// [`shown_chars`], but a tab is a
/// space, and invisible characters go too, apart from a joiner or selector
/// the word around it needs ([`crate::joiner_in_word`]).
#[must_use]
pub fn draft_chars(text: &str) -> String {
    let chars = lines_of(text, ' ');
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

#[cfg(test)]
mod tests {
    use super::{draft_chars, shown_chars};

    const RAW: &str = "Ann\u{1B}[31m\r\nBob\r\u{7}\tx\u{0C}y\u{85}z\u{200B}!";

    #[test]
    fn shown_text_drops_controls_but_line_breaks_and_tabs() {
        assert_eq!(shown_chars(RAW), "Ann[31m\nBob\n\tx\ny\nz\u{200B}!");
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
