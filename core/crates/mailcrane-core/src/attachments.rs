//! Saving attachments of received mail (M2-04).
//!
//! File names come from the sender and are hostile until cleaned:
//! [`sanitize_filename`] makes a name that can't leave the target folder,
//! hide its real extension or be a reserved device name, and
//! [`save_attachment`] writes the decoded part only inside `dest_dir`.
//!
//! Deviation from the spec: the part is decoded from the message body that
//! was already downloaded (with `BODY.PEEK[]`, so `\Seen` doesn't change)
//! instead of fetching `BODY.PEEK[<part>]` again. The message view always
//! downloads the body first, so this works offline too.

use mailcrane_store::{MessageId, Store, StoreError};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Why an attachment couldn't be saved.
#[derive(Debug, thiserror::Error)]
pub enum AttachmentError {
    /// The message, its body or the part isn't stored.
    #[error("attachment not found")]
    NotFound,
    /// The body couldn't be read as a message.
    #[error("unreadable message")]
    Unreadable,
    /// Writing the file failed.
    #[error("could not write the file")]
    Io,
    /// The local database failed.
    #[error("store error: {0}")]
    Store(#[from] StoreError),
}

/// A safe file name made from a sender's: [`mailcrane_mime::safe_filename`],
/// the one set of rules for received and outgoing names (#711).
pub fn sanitize_filename(name: &str) -> String {
    // The same rules as every outgoing attachment name (#711).
    mailcrane_mime::safe_filename(name)
}

/// File extensions that can run code or scripts when opened, or that a
/// browser renders (HTML and its relatives); opening them asks first.
const RISKY_EXTENSIONS: &[&str] = &[
    "apk", "aab", "xapk", "exe", "msi", "bat", "cmd", "com", "scr", "ps1", "vbs", "js", "jse",
    "jar", "sh", "html", "htm", "xhtml", "svg", "hta", "lnk", "dll", "app", "dmg", "pkg", "deb",
    "rpm", "py", "wsf", "reg", // #1264: more pages a browser renders.
    "xht", "shtml", "mht", "mhtml", "svgz",
];

/// Active types a viewer may run (scripts, programs) or render (pages);
/// opening them asks first. Matched exactly, after [`normalised_type`]. Any
/// type containing `javascript` or `ecmascript` asks too (see
/// [`asks_before_opening`]).
const RISKY_MIME_TYPES: &[&str] = &[
    "application/vnd.android.package-archive",
    "application/x-msdownload",
    "text/html",
    "application/xhtml+xml",
    "image/svg+xml",
    // #1262: Java archives, shell and Python scripts, DOS programs, HTA.
    "application/java-archive",
    "application/x-java-archive",
    "application/x-sh",
    "application/x-shellscript",
    "text/x-shellscript",
    "text/x-sh",
    "text/x-python",
    "text/x-python-script",
    "application/x-python-code",
    "application/x-msdos-program",
    "application/x-msi",
    "application/hta",
    // #1264: MHTML, a web page in a mail format (RFC 2557).
    "multipart/related",
    "application/x-mimearchive",
];

/// `mime_type` as `type/subtype` in lower case: parameters dropped, blanks
/// trimmed. The stored types are already like this, but the FFI function is
/// a public entry.
fn normalised_type(mime_type: &str) -> String {
    mime_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase()
}

/// The extension a file called `name` gets on disk, lower case. It follows
/// [`mailcrane_mime::safe_filename`]'s character rules through
/// [`mailcrane_mime::filename::is_dropped_from_name`], so `update.apk.` and
/// `update.ap<U+200B>k` both give `apk` (#1258). Unlike `safe_filename` it
/// keeps a leading dot's extension: `.html` is saved as `html`, with no
/// extension on disk, but the sender called it HTML, so it counts. Linear in
/// the name's length.
fn extension_on_disk(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = last
        .chars()
        .filter(|c| !mailcrane_mime::filename::is_dropped_from_name(*c))
        .collect();
    let trimmed = cleaned.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    match trimmed.rsplit_once('.') {
        Some((_, ext)) => ext.to_lowercase(),
        None => String::new(),
    }
}

fn risky_extension(name: &str) -> bool {
    RISKY_EXTENSIONS.contains(&extension_on_disk(name).as_str())
}

/// Whether opening an attachment in another app asks the user first
/// (#1258, #1262, #1264): its type can run code or be rendered by a browser,
/// or its name ends in such an extension. `saved_name` is the name the file
/// was written under ([`sanitize_filename`]), the one the opening app sees;
/// the sender's `name` counts too, since cleaning can remove an extension
/// (`.html` is saved as `html`). Either may be empty. `mime_type` may have
/// parameters and any case.
///
/// Decided not to ask: `message/rfc822` (a forwarded message opens in a mail
/// app that sanitises it) and plain XML (browsers show it as a tree), so the
/// dialog isn't shown so often that people tap through it.
pub fn asks_before_opening(name: &str, saved_name: &str, mime_type: &str) -> bool {
    let ty = normalised_type(mime_type);
    RISKY_MIME_TYPES.contains(&ty.as_str())
        || ty.contains("javascript")
        || ty.contains("ecmascript")
        || risky_extension(saved_name)
        || risky_extension(name)
}

/// A path in `dir` for `name` that doesn't exist yet: `name`, then
/// `name (2).ext`, `name (3).ext` …
fn free_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    for n in 2..10_000 {
        // The stem is cut, never ` (n)`: a long name saved twice used to
        // come out the same and fail (#755 review).
        let candidate = dir.join(mailcrane_mime::filename::numbered_filename(name, n));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(mailcrane_mime::filename::numbered_filename(
        name,
        std::process::id(),
    ))
}

/// Decodes attachment `part_id` of `message` from its stored body and
/// writes it into `dest_dir` (which must exist) under a sanitised name,
/// never overwriting a file. Returns the path written.
pub fn save_attachment(
    store: &Store,
    message: MessageId,
    part_id: &str,
    dest_dir: &Path,
) -> Result<PathBuf, AttachmentError> {
    let raw = store.get_body(message)?.ok_or(AttachmentError::NotFound)?;
    save_attachment_from(&raw, part_id, dest_dir)
}

/// [`save_attachment`] from a message's bytes held in memory, such as an
/// OpenPGP message's decrypted entity (#526): decrypted per request, never
/// stored.
pub fn save_attachment_from(
    raw: &[u8],
    part_id: &str,
    dest_dir: &Path,
) -> Result<PathBuf, AttachmentError> {
    let part = mailcrane_mime::attachment_part(raw, part_id)
        .map_err(|_| AttachmentError::Unreadable)?
        .ok_or(AttachmentError::NotFound)?;
    let name = sanitize_filename(part.filename.as_deref().unwrap_or("attachment"));
    let dir = dest_dir.canonicalize().map_err(|_| AttachmentError::Io)?;
    let path = free_path(&dir, &name);
    // The name has no separators, but check anyway: the file must be a
    // direct child of the folder.
    if path.parent() != Some(dir.as_path()) {
        return Err(AttachmentError::Io);
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|_| AttachmentError::Io)?;
    file.write_all(&part.bytes)
        .map_err(|_| AttachmentError::Io)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_names() {
        let long = format!("{}.pdf", "a".repeat(400));
        let cases: &[(&str, &str)] = &[
            ("report.pdf", "report.pdf"),
            ("../../etc/passwd", "passwd"),
            ("..\\x.txt", "x.txt"),
            ("C:\\Windows\\system.ini", "system.ini"),
            ("CON", "_CON"),
            ("con.txt", "_con.txt"),
            ("LPT9.doc", "_LPT9.doc"),
            ("console.txt", "console.txt"),
            ("a\u{202e}gpj.exe", "agpj.exe"),
            ("invoice\u{2066}fdp.scr", "invoicefdp.scr"),
            ("nul\0byte.txt", "nulbyte.txt"),
            ("line\nbreak\r.txt", "linebreak.txt"),
            ("  .hidden  ", "hidden"),
            ("...", "attachment"),
            ("trailing. . ", "trailing"),
            ("", "attachment"),
            ("/", "attachment"),
            ("what?.txt", "what.txt"),
            ("Été à Paris.jpg", "Été à Paris.jpg"),
            // #1258: the risky-type check runs on the saved name, and its
            // Kotlin side mirrors these rules.
            ("update.apk.", "update.apk"),
            ("update.ap\u{200b}k", "update.apk"),
            ("page.html ", "page.html"),
            ("update.ap?k", "update.apk"),
            ("update.ap\r\nk", "update.apk"),
        ];
        for (input, want) in cases {
            assert_eq!(sanitize_filename(input), *want, "{input:?}");
        }
        let long_out = sanitize_filename(&long);
        assert!(long_out.len() <= 255);
        assert!(long_out.ends_with(".pdf"));
        let multibyte = format!("{}.txt", "é".repeat(200));
        let out = sanitize_filename(&multibyte);
        assert!(out.len() <= 255 && out.ends_with(".txt"));
    }

    const OCTET: &str = "application/octet-stream";

    #[test]
    fn risky_types_ask_first() {
        // #1258: safe_filename saves each of these under a risky name, so each asks.
        for name in [
            "app.apk",
            "SETUP.EXE",
            "page.html",
            "logo.svg",
            "run.js",
            "a.b.bat",
            "update.apk.",
            "update.ap\u{200b}k",
            "page.html ",
            "page.svg. . ",
            "update.ap?k",
            "update.ap\r\nk",
            "dir/update.apk.",
            "update.ap\u{e0020}k",
            // #1264: more pages a browser renders, also disguised.
            "page.xht",
            "PAGE.XHT",
            "page.xht.",
            "page.xh\u{200b}t",
            "a.shtml",
            "a.mht",
            "a.mhtml",
            "a.svgz",
        ] {
            assert!(asks_before_opening(name, name, OCTET), "{name:?}");
        }
        for ty in [
            "application/vnd.android.package-archive",
            "text/html",
            "application/xhtml+xml",
            "Application/XHTML+XML; charset=utf-8",
            "text/html; charset=utf-8",
            "multipart/related",
            "application/x-mimearchive",
        ] {
            assert!(asks_before_opening("a.pdf", "a.pdf", ty), "{ty:?}");
        }
    }

    #[test]
    fn a_kelvin_sign_in_a_type_or_extension_doesnt_hide_it() {
        // Android lower-cases the intent's type with Unicode rules (Locale.ROOT), where U+212A KELVIN SIGN
        // becomes `k`: the check has to see what the other app is given (#1547 review).
        assert!(asks_before_opening(
            "",
            "",
            "application/vnd.android.pac\u{212A}age-archive"
        ));
        assert!(asks_before_opening(
            "",
            "",
            "APPLICATION/VND.ANDROID.PAC\u{212A}AGE-ARCHIVE; x=1"
        ));
        // The extension: `.apK` with the Kelvin sign is `apk` once lower-cased.
        assert!(asks_before_opening("", "update.ap\u{212A}", "text/plain"));
        assert!(asks_before_opening("update.ap\u{212A}", "", "text/plain"));
    }

    #[test]
    fn the_active_types_of_1262_ask_whatever_the_name() {
        for ty in [
            "application/java-archive",
            "application/x-java-archive",
            "application/x-sh",
            "application/x-shellscript",
            "text/x-shellscript",
            "text/x-sh",
            "text/x-python",
            "text/x-python-script",
            "application/x-python-code",
            "application/x-msdos-program",
            "application/x-msi",
            "application/hta",
            "application/ecmascript",
            "text/ecmascript",
            "application/x-ecmascript",
            "application/javascript",
            "text/x-javascript",
        ] {
            let mixed = ty.to_uppercase();
            let with_param = format!("{ty}; x=1");
            let mixed_param = format!("{mixed}; charset=us-ascii");
            for t in [
                ty,
                mixed.as_str(),
                with_param.as_str(),
                mixed_param.as_str(),
            ] {
                assert!(asks_before_opening("notes.dat", "notes.dat", t), "{t:?}");
                // An empty name: the type alone triggers it.
                assert!(asks_before_opening("", "", t), "{t:?}");
            }
        }
    }

    #[test]
    fn ordinary_files_dont_ask() {
        for (name, ty) in [
            ("report.pdf", "application/pdf"),
            ("photo.png", "image/png"),
            ("notes.txt", "text/plain"),
            ("notes.dat", OCTET),
            ("report.pdf.", "application/pdf"),
            ("notes. txt", "application/pdf"),
            ("archive.tar.gz ", "application/pdf"),
            ("noextension", "application/pdf"),
            // Look-alikes: listed types match exactly, the substring match is only
            // on javascript and ecmascript, never on script.
            ("a.dat", "text/x-python-notebook"),
            ("a.dat", "application/json"),
            ("a.dat", "text/x-script-notes"),
            // Decided not to ask (#1264): forwarded mail and plain XML.
            ("fwd.eml", "message/rfc822"),
            ("invoice.xml", "application/xml"),
            ("invoice.xml", "text/xml"),
            ("", ""),
        ] {
            assert!(!asks_before_opening(name, name, ty), "{name:?} {ty:?}");
        }
    }

    #[test]
    fn the_senders_name_still_counts_when_cleaning_drops_the_extension() {
        // `.html` is saved as `html`: no extension on disk, but the sender called it HTML.
        assert_eq!(sanitize_filename(".html"), "html");
        assert!(asks_before_opening(".html", "html", OCTET));
        assert!(asks_before_opening("..apk", "apk", OCTET));
        assert!(asks_before_opening("update.apk.", "update.apk", OCTET));
        assert!(asks_before_opening(
            "a.pdf",
            "a.pdf",
            "application/xhtml+xml"
        ));
        assert!(!asks_before_opening(
            "report.pdf",
            "report.pdf",
            "application/pdf"
        ));
        // The saved name counts too, when the sender's is empty.
        assert!(asks_before_opening("", "update.apk", OCTET));
    }

    #[test]
    fn a_numbered_or_cut_name_keeps_its_extension() {
        assert!(asks_before_opening("update.apk", "update (2).apk", OCTET));
        let long = format!("{}.apk", "a".repeat(400));
        let saved = sanitize_filename(&long);
        assert!(saved.len() <= 255 && saved.ends_with(".apk"));
        assert!(asks_before_opening("x.dat", &saved, OCTET));
    }

    #[test]
    fn a_huge_name_is_no_problem() {
        let name = format!("{}.apk", "a\u{200b}".repeat(100_000));
        assert!(asks_before_opening(&name, "attachment", OCTET));
        assert!(!asks_before_opening(
            &"a".repeat(100_000),
            "attachment",
            OCTET
        ));
    }

    proptest::proptest! {
        /// What replaces keeping two copies of the name rules in step: whenever a
        /// name is saved with a risky extension, it asks first.
        #[test]
        fn a_saved_risky_extension_always_asks(
            n in "\\PC{0,80}",
            e in proptest::sample::select(RISKY_EXTENSIONS.to_vec()),
            glued in proptest::bool::ANY,
        ) {
            let name = if glued { format!("{n}.{e}") } else { n };
            let saved = sanitize_filename(&name);
            if saved.to_lowercase().ends_with(&format!(".{e}")) {
                proptest::prop_assert!(
                    asks_before_opening(&name, &saved, OCTET),
                    "{name:?} saved as {saved:?}"
                );
            }
        }
    }

    #[test]
    fn free_paths_never_overwrite() {
        let dir = tempfile::tempdir().expect("dir");
        let p1 = free_path(dir.path(), "a.txt");
        std::fs::write(&p1, b"1").expect("write");
        let p2 = free_path(dir.path(), "a.txt");
        assert_eq!(p2.file_name().and_then(|n| n.to_str()), Some("a (2).txt"));
    }
}
