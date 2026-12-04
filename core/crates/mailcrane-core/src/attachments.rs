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

    #[test]
    fn free_paths_never_overwrite() {
        let dir = tempfile::tempdir().expect("dir");
        let p1 = free_path(dir.path(), "a.txt");
        std::fs::write(&p1, b"1").expect("write");
        let p2 = free_path(dir.path(), "a.txt");
        assert_eq!(p2.file_name().and_then(|n| n.to_str()), Some("a (2).txt"));
    }
}
