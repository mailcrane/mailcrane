//! "Forgot the attachment?" (#3019): whether a draft's own text says it
//! carries a file while nothing is attached.
//!
//! Only what the user wrote counts: a new message's subject (a reply's or
//! forward's is the original's), and the body less its quotes (and the
//! attribution line above each), its signature and a forwarded message. So a mention in someone else's words never asks.
//! Rich text is judged on its plain `body_text`. Every step is linear in the
//! text, with no regular expressions.

use mailcrane_store::Store;

use super::{forwarded_files, ComposeDraft, Original, SendError};

/// The word lists, one per language tag, each a file of one word or phrase
/// per line with `#` comments. A draft is matched against all of them, as
/// its language isn't known.
const LISTS: &[(&str, &str)] = &[("en", include_str!("attachment_words/en.txt"))];

/// Whether `draft` mentions a file in its own text and carries none, so
/// compose asks before sending. The store is read only when the text
/// mentions one, for a forward's files.
pub fn forgot_attachment(store: &Store, draft: &ComposeDraft) -> Result<bool, SendError> {
    if !mentions_attachment(draft) {
        return Ok(false);
    }
    Ok(!has_attachment(store, draft)?)
}

/// Whether the draft's own subject, or its own body text, mentions a file.
pub fn mentions_attachment(draft: &ComposeDraft) -> bool {
    (own_subject(draft) && mentions_attachment_text(&draft.subject))
        || mentions_attachment_text(&own_text(&draft.body_text))
}

/// Whether the subject is the user's own (#3019 review): not a reply's or a
/// forward's, which carries the original's words ("Re: Invoice attached").
/// Those are known by the draft's link to the original, or by a `Re:` /
/// `Fwd:` prefix (a forward of a message with no files has no link).
fn own_subject(draft: &ComposeDraft) -> bool {
    draft.in_reply_to.is_none()
        && draft.forward_attachments_of.is_none()
        && crate::threading::strip_reply_prefixes(&draft.subject).len()
            == draft.subject.trim().len()
}

/// Whether the draft goes with a file: one of its own, or one of a
/// forward's original files the user kept. An original whose body isn't
/// downloaded counts as having some, so that case never asks; a deleted
/// one has none (the forward is sent without them).
pub fn has_attachment(store: &Store, draft: &ComposeDraft) -> Result<bool, SendError> {
    if !draft.attachments.is_empty() {
        return Ok(true);
    }
    let Some(original) = draft.forward_attachments_of else {
        return Ok(false);
    };
    Ok(match forwarded_files(store, original)? {
        Original::Gone => false,
        Original::Unread => true,
        Original::Files(files) => files
            .iter()
            .any(|(position, _)| !draft.forward_excluded.contains(position)),
    })
}

/// The part of `body` the user wrote: without a forwarded message (from
/// its first marker line on), quote lines (`>`), the attribution line above
/// a quote ("On Tue, Ann wrote:", any line ending with a colon whose next
/// non-blank line is a quote), and a signature (from its `-- ` line up to
/// the next quote or attribution, so text written below a reply's quote
/// still counts).
pub fn own_text(body: &str) -> String {
    let body = body.replace("\r\n", "\n").replace('\r', "\n");
    let body = match mailcrane_mime::forward_marker_start(&body) {
        Some(at) => body.get(..at).unwrap_or_default(),
        None => body.as_str(),
    };
    let lines: Vec<&str> = body.split('\n').collect();
    // Which lines are attributions, found from the end: a line ending with a
    // colon whose next non-blank line is a quote.
    let mut attribution = vec![false; lines.len()];
    let mut quote_next = false;
    for (line, mark) in lines.iter().zip(attribution.iter_mut()).rev() {
        if line.trim().is_empty() {
            continue;
        }
        if is_quote(line) {
            quote_next = true;
            continue;
        }
        *mark = quote_next && ends_with_colon(line);
        quote_next = false;
    }
    let mut own = String::with_capacity(body.len());
    let mut in_signature = false;
    for (line, is_attribution) in lines.iter().zip(attribution) {
        if is_quote(line) || is_attribution {
            in_signature = false;
            continue;
        }
        if line.trim_end() == super::signature::SEPARATOR.trim_end() {
            in_signature = true;
            continue;
        }
        if !in_signature {
            own.push_str(line);
            own.push('\n');
        }
    }
    own
}

/// Whether `text` holds one of the words or phrases of any list, as whole
/// words: in any case, with accents and full-width letters folded.
pub fn mentions_attachment_text(text: &str) -> bool {
    let normal = normalise(text);
    let text_words: Vec<&str> = words(&normal).collect();
    let phrases: Vec<Vec<String>> = LISTS
        .iter()
        .flat_map(|(_, list)| list.lines())
        .map(|line| line.split('#').next().unwrap_or_default())
        .filter(|line| !line.trim().is_empty())
        .map(|line| words(&normalise(line)).map(str::to_owned).collect())
        .collect();
    (0..text_words.len()).any(|at| {
        phrases.iter().any(|phrase| {
            !phrase.is_empty()
                && text_words
                    .get(at..at + phrase.len())
                    .is_some_and(|here| here.iter().zip(phrase).all(|(w, p)| *w == p))
        })
    })
}

/// Lower case, accents gone and full-width forms (U+FF01–U+FF5E) as their
/// ASCII letters, so "ＡＴＴＡＣＨＥＤ" and "Attachéd" read as "attached".
fn normalise(text: &str) -> String {
    let narrow: String = text
        .chars()
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(u32::from(c) - 0xFEE0).unwrap_or(c),
            other => other,
        })
        .collect();
    crate::contacts::fold(&narrow)
}

/// The words of `text`: its runs of letters and digits.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
}

/// A quoted line: one that starts with `>`, leading spaces aside.
fn is_quote(line: &str) -> bool {
    line.trim_start().starts_with('>')
}

/// Whether a line ends with a colon (ASCII or full-width), trailing
/// whitespace aside.
fn ends_with_colon(line: &str) -> bool {
    line.trim_end().ends_with([':', '\u{FF1A}'])
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_store::AccountId;
    use proptest::prelude::*;

    fn draft(subject: &str, body: &str) -> ComposeDraft {
        ComposeDraft {
            account_id: AccountId(1),
            to: vec!["bob@example.net".into()],
            cc: vec![],
            bcc: vec![],
            subject: subject.into(),
            body_text: body.into(),
            in_reply_to: None,
            references: vec![],
            attachments: Vec::new(),
            forward_attachments_of: None,
            forward_excluded: Vec::new(),
            rich: None,
            priority: Default::default(),
            request_read_receipt: false,
            keep_photo_details: false,
            security: Default::default(),
            identity: None,
        }
    }

    fn file() -> mailcrane_mime::OutgoingAttachment {
        mailcrane_mime::OutgoingAttachment {
            filename: "report.pdf".into(),
            mime_type: "application/pdf".into(),
            bytes: b"%PDF-1.4".to_vec(),
        }
    }

    /// The oracle (#3019 spec): (subject, body, a file attached, asks).
    #[test]
    fn the_table_of_drafts() {
        let reply_quote = "\n\nOn Tue, Ann wrote:\n> Here is the attachment you asked for.\n";
        let signed = "Hi Bob,\n\nSee you soon.\n\n-- \nSent with attachments enabled";
        let forward = "FYI\n\n---------- Forwarded message ---------\nFrom: Ann <ann@example.org>\n\nI have attached the report.";
        let cases: &[(&str, &str, bool, bool)] = &[
            ("", "Hi, I attached the report.", false, true),
            ("", "Hi, I attached the report.", true, false),
            ("", "", false, false),
            ("Attachment", "", false, true),
            // A reply's or forward's subject is the original's words (#3019 review).
            ("Re: Invoice attached", "Thanks!", false, false),
            ("Fwd: Invoice attached", "FYI", false, false),
            ("AW: Invoice attached", "Danke", false, false),
            ("Re: Invoice", "I attached it.", false, true),
            ("", "The file is in the shared folder.", false, true),
            ("", "Please find attached the minutes.", false, true),
            ("", "ENCLOSED you'll find the invoice.", false, true),
            ("", "No attachment needed this time.", false, true),
            ("", "The box came unattached.", false, false),
            ("", "Her detachment was obvious.", false, false),
            ("", "I'll attach it tomorrow.", false, false),
            ("", "attachedness", false, false),
            ("", "Thanks!", false, false),
            ("", &format!("Thanks!{reply_quote}"), false, false),
            (
                "",
                &format!("Thanks, attached it.{reply_quote}"),
                false,
                true,
            ),
            ("", signed, false, false),
            ("", forward, false, false),
            // A quote with no blank line before it.
            (
                "",
                "Thanks!\nOn Tue, Ann wrote:\n> see the attachment\n",
                false,
                false,
            ),
            // An inline reply: the user's lines between quotes count, the quotes don't.
            (
                "",
                "Ann wrote:\n> Is it attached?\nYes.\n> And the slides?\nTomorrow.\n",
                false,
                false,
            ),
            (
                "",
                "Ann wrote:\n> Where is it?\nAttached now.\n> Thanks\n",
                false,
                true,
            ),
            // Written below a reply's quote, after the signature above it.
            (
                "",
                "\n\n-- \nBob\n\nOn Tue, Ann wrote:\n> hi\n\nI attached it.\n",
                false,
                true,
            ),
            // Right to left: an Arabic sentence with an English word in it.
            ("", "\u{202B}مرحبا attached\u{202C}", false, true),
            ("", "مرحبا بك", false, false),
            // Accented and full-width letters.
            ("", "ATTACHÉD", false, true),
            (
                "",
                "\u{FF21}\u{FF34}\u{FF34}\u{FF21}\u{FF23}\u{FF28}\u{FF25}\u{FF24}",
                false,
                true,
            ),
            // A language with no list never asks.
            ("", "Ich habe die Datei angehängt.", false, false),
            (
                "",
                "Hi, I attached the report.\r\n\r\n-- \r\nBob",
                false,
                true,
            ),
        ];
        for (subject, body, attached, asks) in cases {
            let mut d = draft(subject, body);
            if *attached {
                d.attachments.push(file());
            }
            let got = mentions_attachment(&d) && d.attachments.is_empty();
            assert_eq!(got, *asks, "subject {subject:?}, body {body:?}");
        }
    }

    /// A reply keeps the original's subject even with no prefix left: its
    /// link to the original says so (#3019 review).
    #[test]
    fn a_replys_subject_is_not_the_users() {
        let mut d = draft("Invoice attached", "Thanks!");
        assert!(mentions_attachment(&d));
        d.in_reply_to = Some("<1@example.org>".into());
        assert!(!mentions_attachment(&d));
        d.body_text = "Thanks, attached the receipt.".into();
        assert!(mentions_attachment(&d));
    }

    #[test]
    fn own_text_keeps_only_the_users_lines() {
        let body = "Top\n\n-- \nSig\n\nOn Tue, Ann wrote:\n> q1\n>\n> q2\n\nBottom\n";
        assert_eq!(own_text(body), "Top\n\n\nBottom\n\n");
        assert_eq!(own_text("Just text"), "Just text\n");
        // A colon line not above a quote is the user's.
        assert_eq!(own_text("Here:\nthe list"), "Here:\nthe list\n");
    }

    /// 1 MB of text is checked in well under a second: the check is linear.
    #[test]
    fn a_megabyte_is_quick() {
        let big = "word ".repeat(200_000);
        let started = std::time::Instant::now();
        assert!(!mentions_attachment(&draft("", &big)));
        let quoted = format!("Hi\n{}", "> attach-ment line\n".repeat(60_000));
        assert!(!mentions_attachment(&draft("", &quoted)));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    proptest! {
        /// Any text: no panic, and adding a quote (with its attribution) that
        /// mentions a file changes nothing. A text whose last line ends with
        /// a colon is left out: that line would rightly read as the quote's
        /// attribution.
        #[test]
        fn a_quote_never_changes_the_answer(text in any::<String>()) {
            let last = text.replace("\r\n", "\n").replace('\r', "\n");
            prop_assume!(!last.trim_end().lines().last().is_some_and(ends_with_colon));
            let before = mentions_attachment(&draft("", &text));
            let quoted = format!("{text}\n\nOn Tue, Ann wrote:\n> I attached it.\n> the file is here\n");
            prop_assert_eq!(mentions_attachment(&draft("", &quoted)), before);
        }
    }
}
