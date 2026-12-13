//! BER to DER (ADR 0015, decision 3).
//!
//! `der` reads strict DER, but S/MIME in the wild is often BER: OpenSSL's `-stream`, Outlook and
//! Apple Mail write indefinite lengths and constructed OCTET STRINGs, and some PKCS#12 files do
//! too. [`to_der`] rewrites the encoding without knowing the schema (X.690 §8 and §10):
//!
//! - every length becomes definite and minimal (X.690 §10.1);
//! - a constructed universal string (OCTET STRING, BIT STRING and the character strings) becomes
//!   one primitive string holding its pieces in order (X.690 §8.7.3, §8.6.3, §8.23.5, §10.2);
//! - everything else, context-specific and application tags included, keeps its form.
//!
//! Content that was already DER comes out byte for byte the same, so a SET OF (signed attributes
//! in particular, whose exact bytes a signature covers) is never reordered. Sizes, nesting depth
//! and the number of elements are capped before and while reading, each with its own error.
//!
//! A PKCS#12 file's key bag can pass through here in the clear, so every buffer that holds
//! contents is a [`Buf`]: sized once from lengths worked out first, never grown (growing frees the
//! old copy unwiped), and zeroised on drop, on the error path too (#2147). The result is
//! [`Zeroizing`] for the same reason.

use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

/// The most elements (tag-length-value triples) one input may hold.
pub const MAX_BER_ELEMENTS: usize = 200_000;

/// The most direct members of one SET or SET OF, or of one constructed context-specific element
/// (an IMPLICIT SET such as signedAttrs) other than an IMPLICIT constructed OCTET STRING. `der` sorts a SET OF when decoding it, in time
/// that grows with the square of its length, so a hostile message must not hold a huge one.
pub const MAX_SET_ELEMENTS: usize = 1024;

/// Universal tag of a constructed SET (X.690 §8.12).
const SET_CONSTRUCTED: u8 = 0x31;

/// Universal tag of a primitive OCTET STRING (X.690 §8.7).
const OCTET_STRING: u8 = 0x04;

/// The caps one call works under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The most bytes of input, and of output.
    pub max_bytes: usize,
    /// The deepest nesting of constructed elements.
    pub max_depth: usize,
    /// The most elements in all.
    pub max_elements: usize,
}

impl Limits {
    /// Caps for `max_bytes` of input, with the crate's depth and element limits.
    pub const fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            max_depth: crate::MAX_DEPTH,
            max_elements: MAX_BER_ELEMENTS,
        }
    }
}

/// Why an encoding was refused. Never carries input bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum BerError {
    /// The input, or the DER written from it, is over `max_bytes`.
    #[error("encoding over the size limit")]
    TooLarge,
    /// Constructed elements nest deeper than `max_depth`.
    #[error("encoding nests too deep")]
    TooDeep,
    /// More than `max_elements` elements, or a SET or constructed context-specific element with
    /// more than [`MAX_SET_ELEMENTS`] members.
    #[error("encoding has too many elements")]
    TooManyElements,
    /// The input ends inside an element, or a length claims more bytes than there are.
    #[error("encoding is truncated")]
    Truncated,
    /// An indefinite length on a primitive element, or a reserved length octet (X.690 §8.1.3.6).
    #[error("invalid length")]
    BadLength,
    /// A tag number that doesn't fit, or an end-of-contents marker where none may be.
    #[error("invalid tag")]
    BadTag,
    /// A constructed string holding something other than pieces of its own type, or a BIT
    /// STRING piece with unused bits before the last piece.
    #[error("invalid constructed string")]
    BadString,
    /// Bytes after the outermost element.
    #[error("data after the end of the encoding")]
    TrailingData,
}

/// Rewrites one BER element as DER. See the module documentation.
pub fn to_der(input: &[u8], limits: &Limits) -> Result<Zeroizing<Vec<u8>>, BerError> {
    if input.len() > limits.max_bytes {
        return Err(BerError::TooLarge);
    }
    let mut state = State {
        input,
        pos: 0,
        elements: 0,
        limits: *limits,
    };
    let element = state.element(0)?;
    if state.pos != input.len() {
        return Err(BerError::TrailingData);
    }
    let mut out = Buf::sized(element.encoded_len(), limits.max_bytes)?;
    element.write(&mut out, limits.max_bytes)?;
    Ok(Zeroizing::new(std::mem::take(&mut out.0)))
}

/// A buffer that may hold key bytes (#2147). It is made at its final size and never grows, since
/// a `Vec` that grows frees its old copy without wiping it, and it is zeroised when dropped.
struct Buf(Vec<u8>);

impl Buf {
    /// An empty buffer for `size` bytes, refused past `max` (or on overflow, `None`).
    fn sized(size: Option<usize>, max: usize) -> Result<Self, BerError> {
        let size = size.filter(|n| *n <= max).ok_or(BerError::TooLarge)?;
        #[cfg(test)]
        tracking::made();
        Ok(Self(Vec::with_capacity(size)))
    }

    /// Appends `bytes`. Every size is worked out before a buffer is made, so this never needs
    /// more room; if it ever did, it fails rather than grow.
    fn put(&mut self, bytes: &[u8]) -> Result<(), BerError> {
        if self.0.capacity() - self.0.len() < bytes.len() {
            return Err(BerError::TooLarge);
        }
        self.0.extend_from_slice(bytes);
        Ok(())
    }
}

impl Drop for Buf {
    fn drop(&mut self) {
        #[cfg(test)]
        tracking::dropped(self.0.len() == self.0.capacity());
        // `Vec::zeroize` wipes the whole allocation, spare capacity included.
        self.0.zeroize();
    }
}

/// One element read from the input, ready to be written as DER.
struct Element {
    /// The identifier octets as read, with the constructed bit cleared for a flattened string.
    tag: Vec<u8>,
    /// The DER contents (already including the children's own headers).
    contents: Buf,
}

impl Element {
    /// The size of this element written as DER: tag, length and contents.
    fn encoded_len(&self) -> Option<usize> {
        self.tag
            .len()
            .checked_add(encode_length(self.contents.0.len()).len())
            .and_then(|n| n.checked_add(self.contents.0.len()))
    }

    fn write(&self, out: &mut Buf, max: usize) -> Result<(), BerError> {
        let len = encode_length(self.contents.0.len());
        let total = self
            .encoded_len()
            .and_then(|n| n.checked_add(out.0.len()))
            .ok_or(BerError::TooLarge)?;
        if total > max {
            return Err(BerError::TooLarge);
        }
        out.put(&self.tag)?;
        out.put(&len)?;
        out.put(&self.contents.0)
    }
}

/// A definite length in DER form (X.690 §10.1: the shortest form).
fn encode_length(len: usize) -> Vec<u8> {
    if len < 0x80 {
        return vec![len as u8];
    }
    let bytes = (len as u64).to_be_bytes();
    let first = bytes
        .iter()
        .position(|b| *b != 0)
        .unwrap_or(bytes.len() - 1);
    let significant = bytes.get(first..).unwrap_or(&[]);
    let mut out = Vec::with_capacity(significant.len() + 1);
    out.push(0x80 | significant.len() as u8);
    out.extend_from_slice(significant);
    out
}

/// How long an element's contents are.
enum Length {
    Definite(usize),
    Indefinite,
}

struct State<'a> {
    input: &'a [u8],
    pos: usize,
    elements: usize,
    limits: Limits,
}

/// The universal string types whose constructed form is flattened (X.690 §8.21, §10.2).
fn is_universal_string(tag_number: u8) -> bool {
    matches!(tag_number, 3 | 4 | 12 | 18..=22 | 25..=30)
}

impl State<'_> {
    fn byte(&mut self) -> Result<u8, BerError> {
        let b = *self.input.get(self.pos).ok_or(BerError::Truncated)?;
        self.pos += 1;
        Ok(b)
    }

    fn at_end_of_contents(&self) -> bool {
        matches!(self.input.get(self.pos..self.pos + 2), Some([0, 0]))
    }

    /// The identifier octets (X.690 §8.1.2), as read.
    fn tag(&mut self) -> Result<Vec<u8>, BerError> {
        let first = self.byte()?;
        let mut tag = vec![first];
        if first & 0x1f == 0x1f {
            // High tag number form: base-128, at most 4 octets (tag numbers up to 2^28).
            loop {
                let b = self.byte()?;
                tag.push(b);
                if tag.len() > 5 {
                    return Err(BerError::BadTag);
                }
                if b & 0x80 == 0 {
                    break;
                }
            }
        }
        Ok(tag)
    }

    /// The length octets (X.690 §8.1.3).
    fn length(&mut self) -> Result<Length, BerError> {
        let first = self.byte()?;
        if first < 0x80 {
            return Ok(Length::Definite(usize::from(first)));
        }
        if first == 0x80 {
            return Ok(Length::Indefinite);
        }
        if first == 0xff {
            return Err(BerError::BadLength);
        }
        let count = usize::from(first & 0x7f);
        let mut len: u64 = 0;
        for _ in 0..count {
            let b = self.byte()?;
            len = len
                .checked_mul(256)
                .and_then(|l| l.checked_add(u64::from(b)))
                .ok_or(BerError::Truncated)?;
        }
        let len = usize::try_from(len).map_err(|_| BerError::Truncated)?;
        let remaining = self.input.len().saturating_sub(self.pos);
        if len > remaining {
            return Err(BerError::Truncated);
        }
        Ok(Length::Definite(len))
    }

    fn element(&mut self, depth: usize) -> Result<Element, BerError> {
        self.elements += 1;
        if self.elements > self.limits.max_elements {
            return Err(BerError::TooManyElements);
        }
        let mut tag = self.tag()?;
        let length = self.length()?;
        let first = tag.first().copied().unwrap_or(0);
        if first & 0xdf == 0 {
            // Universal tag 0 is reserved for end-of-contents (X.690 §8.1.5): one where an
            // element was expected, or with contents, is malformed.
            return Err(BerError::BadTag);
        }
        let constructed = first & 0x20 != 0;
        if !constructed {
            let Length::Definite(len) = length else {
                return Err(BerError::BadLength);
            };
            let end = self.pos.checked_add(len).ok_or(BerError::Truncated)?;
            let read = self.input.get(self.pos..end).ok_or(BerError::Truncated)?;
            self.pos = end;
            let mut contents = Buf::sized(Some(read.len()), self.limits.max_bytes)?;
            contents.put(read)?;
            return Ok(Element { tag, contents });
        }
        if depth >= self.limits.max_depth {
            return Err(BerError::TooDeep);
        }
        let children = self.children(length, depth + 1)?;
        let universal = first & 0xc0 == 0 && tag.len() == 1;
        let number = first & 0x1f;
        if universal && is_universal_string(number) {
            // X.690 §8.7.3 / §10.2: a constructed string is written as one primitive string.
            let contents = flatten(number, children, self.limits.max_bytes)?;
            if let Some(t) = tag.first_mut() {
                *t &= !0x20;
            }
            return Ok(Element { tag, contents });
        }
        // `der` sorts IMPLICIT SETs too (signedAttrs [0], certificates [0], unprotectedAttrs
        // [1]), so the cap covers every constructed context-specific element as well, except
        // one made only of OCTET STRING pieces: that is an IMPLICIT constructed OCTET STRING,
        // such as a streamed EnvelopedData `encryptedContent [0]` (RFC 5652 §6.1), which
        // nothing sorts and which can hold any number of pieces (#2146 review).
        let context_specific = first & 0xc0 == 0x80;
        let string_pieces = children.iter().all(|c| c.tag.as_slice() == [OCTET_STRING]);
        let sorted = first == SET_CONSTRUCTED || (context_specific && !string_pieces);
        if sorted && children.len() > MAX_SET_ELEMENTS {
            return Err(BerError::TooManyElements);
        }
        let size = children.iter().try_fold(0usize, |n, c| {
            c.encoded_len().and_then(|l| n.checked_add(l))
        });
        let mut contents = Buf::sized(size, self.limits.max_bytes)?;
        for child in &children {
            child.write(&mut contents, self.limits.max_bytes)?;
        }
        Ok(Element { tag, contents })
    }

    fn children(&mut self, length: Length, depth: usize) -> Result<Vec<Element>, BerError> {
        let mut children = Vec::new();
        match length {
            Length::Definite(len) => {
                let end = self.pos.checked_add(len).ok_or(BerError::Truncated)?;
                if end > self.input.len() {
                    return Err(BerError::Truncated);
                }
                while self.pos < end {
                    let child = self.element(depth)?;
                    if self.pos > end {
                        return Err(BerError::Truncated);
                    }
                    children.push(child);
                }
            }
            Length::Indefinite => loop {
                if self.pos >= self.input.len() {
                    return Err(BerError::Truncated);
                }
                if self.at_end_of_contents() {
                    self.pos += 2;
                    break;
                }
                children.push(self.element(depth)?);
            },
        }
        Ok(children)
    }
}

/// Joins the pieces of a constructed string. Each piece must be the same universal type (itself
/// already flattened, so primitive). For a BIT STRING every piece but the last has no unused bits
/// (X.690 §8.6.4).
fn flatten(number: u8, pieces: Vec<Element>, max: usize) -> Result<Buf, BerError> {
    let count = pieces.len();
    // A BIT STRING's first byte, its unused-bits count, is written once the last piece is read;
    // each piece's own count byte is dropped.
    let lead = usize::from(number == 3);
    let size = pieces.iter().try_fold(lead, |n, p| {
        n.checked_add(p.contents.0.len().saturating_sub(lead))
    });
    let mut out = Buf::sized(size, max)?;
    out.put(&[0][..lead])?;
    let mut unused = 0u8;
    for (i, piece) in pieces.into_iter().enumerate() {
        // X.690 §8.23.5: the pieces of a constructed restricted character string are OCTET
        // STRINGs (a nested constructed one is already flattened to primitive 0x04 here).
        let character = number != 3 && number != 4;
        let tag = piece.tag.as_slice();
        if tag != [number] && !(character && tag == [4]) {
            return Err(BerError::BadString);
        }
        if number == 3 {
            let (&bits, rest) = piece.contents.0.split_first().ok_or(BerError::BadString)?;
            if bits > 7 || (bits != 0 && i + 1 != count) || (bits != 0 && rest.is_empty()) {
                return Err(BerError::BadString);
            }
            unused = bits;
            out.put(rest)?;
        } else {
            out.put(&piece.contents.0)?;
        }
    }
    if let Some(first) = out.0.first_mut().filter(|_| number == 3) {
        *first = unused;
    }
    Ok(out)
}

/// Counts, per thread, the buffers made and dropped, so a test can check each one was wiped.
#[cfg(test)]
mod tracking {
    use std::cell::Cell;

    thread_local! {
        static MADE: Cell<usize> = const { Cell::new(0) };
        static DROPPED: Cell<usize> = const { Cell::new(0) };
        static NOT_FULL: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn made() {
        MADE.with(|n| n.set(n.get() + 1));
    }

    pub(super) fn dropped(full: bool) {
        DROPPED.with(|n| n.set(n.get() + 1));
        if !full {
            NOT_FULL.with(|n| n.set(n.get() + 1));
        }
    }

    /// (made, dropped, dropped before they were filled) on this thread so far.
    pub(super) fn counts() -> (usize, usize, usize) {
        (
            MADE.with(Cell::get),
            DROPPED.with(Cell::get),
            NOT_FULL.with(Cell::get),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn der(input: &[u8]) -> Result<Vec<u8>, BerError> {
        to_der(input, &Limits::new(1 << 20)).map(|d| d.to_vec())
    }

    #[test]
    fn der_input_comes_out_unchanged() -> Result<(), BerError> {
        // SEQUENCE { INTEGER 5, SET { INTEGER 2, INTEGER 1 } }: an unsorted SET stays as it was.
        let input = [
            0x30, 0x0b, 0x02, 0x01, 0x05, 0x31, 0x06, 0x02, 0x01, 0x02, 0x02, 0x01, 0x01,
        ];
        assert_eq!(der(&input)?, input);
        Ok(())
    }

    #[test]
    fn indefinite_lengths_become_definite() -> Result<(), BerError> {
        let input = [0x30, 0x80, 0x02, 0x01, 0x05, 0x00, 0x00];
        assert_eq!(der(&input)?, [0x30, 0x03, 0x02, 0x01, 0x05]);
        Ok(())
    }

    #[test]
    fn a_constructed_octet_string_becomes_one_piece() -> Result<(), BerError> {
        let input = [
            0x24, 0x80, 0x04, 0x01, b'a', 0x24, 0x80, 0x04, 0x01, b'b', 0x00, 0x00, 0x00, 0x00,
        ];
        assert_eq!(der(&input)?, [0x04, 0x02, b'a', b'b']);
        Ok(())
    }

    #[test]
    fn ten_thousand_one_byte_pieces_join() -> Result<(), BerError> {
        let mut input = vec![0x24, 0x80];
        for _ in 0..10_000 {
            input.extend_from_slice(&[0x04, 0x01, b'x']);
        }
        input.extend_from_slice(&[0x00, 0x00]);
        let out = der(&input)?;
        assert_eq!(out.get(..4), Some(&[0x04, 0x82, 0x27, 0x10][..]));
        assert_eq!(out.len(), 4 + 10_000);
        Ok(())
    }

    #[test]
    fn a_bit_string_keeps_the_last_piece_unused_bits() -> Result<(), BerError> {
        let input = [
            0x23, 0x80, 0x03, 0x02, 0x00, 0xaa, 0x03, 0x02, 0x04, 0xf0, 0x00, 0x00,
        ];
        assert_eq!(der(&input)?, [0x03, 0x03, 0x04, 0xaa, 0xf0]);
        let bad = [
            0x23, 0x80, 0x03, 0x02, 0x04, 0xa0, 0x03, 0x02, 0x00, 0xf0, 0x00, 0x00,
        ];
        assert_eq!(der(&bad), Err(BerError::BadString));
        Ok(())
    }

    #[test]
    fn non_minimal_lengths_are_shortened() -> Result<(), BerError> {
        assert_eq!(der(&[0x04, 0x81, 0x01, b'a'])?, [0x04, 0x01, b'a']);
        Ok(())
    }

    #[test]
    fn hostile_lengths_and_nesting_are_refused() {
        // A length that claims 2^63 bytes.
        let huge = [0x04, 0x88, 0x80, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(der(&huge), Err(BerError::Truncated));
        // Nine length octets overflow u64.
        let overflow = [0x04, 0x89, 1, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(der(&overflow), Err(BerError::Truncated));
        // 10 000 nested indefinite SEQUENCEs.
        let mut deep = Vec::new();
        for _ in 0..10_000 {
            deep.extend_from_slice(&[0x30, 0x80]);
        }
        assert_eq!(der(&deep), Err(BerError::TooDeep));
        // A missing end-of-contents.
        assert_eq!(
            der(&[0x30, 0x80, 0x02, 0x01, 0x05]),
            Err(BerError::Truncated)
        );
        assert_eq!(
            der(&[0x30, 0x80, 0x02, 0x01, 0x05, 0x00]),
            Err(BerError::Truncated)
        );
        // An end-of-contents marker with a non-zero length.
        assert_eq!(
            der(&[0x30, 0x80, 0x00, 0x01, 0x00, 0x00, 0x00]),
            Err(BerError::BadTag)
        );
        // An indefinite primitive.
        assert_eq!(der(&[0x04, 0x80, 0x00, 0x00]), Err(BerError::BadLength));
        // Trailing bytes.
        assert_eq!(der(&[0x05, 0x00, 0x05]), Err(BerError::TrailingData));
        // A string holding another type.
        assert_eq!(
            der(&[0x24, 0x03, 0x02, 0x01, 0x05]),
            Err(BerError::BadString)
        );
    }

    #[test]
    fn limits_are_enforced() {
        let limits = Limits {
            max_bytes: 4,
            max_depth: 16,
            max_elements: 10,
        };
        assert_eq!(
            to_der(&[0x04, 0x03, 1, 2, 3], &limits),
            Err(BerError::TooLarge)
        );
        let mut many = vec![0x30, 0x80];
        for _ in 0..20 {
            many.extend_from_slice(&[0x05, 0x00]);
        }
        many.extend_from_slice(&[0x00, 0x00]);
        assert_eq!(
            to_der(&many, &Limits::new(1 << 20).with_elements(10)),
            Err(BerError::TooManyElements)
        );
        let mut set = vec![0x31, 0x80];
        for _ in 0..=MAX_SET_ELEMENTS {
            set.extend_from_slice(&[0x05, 0x00]);
        }
        set.extend_from_slice(&[0x00, 0x00]);
        assert_eq!(der(&set), Err(BerError::TooManyElements));
        // An IMPLICIT SET such as signedAttrs [0] is sorted by `der` too.
        let mut implicit = vec![0xa0, 0x80];
        for _ in 0..=MAX_SET_ELEMENTS {
            implicit.extend_from_slice(&[0x05, 0x00]);
        }
        implicit.extend_from_slice(&[0x00, 0x00]);
        assert_eq!(der(&implicit), Err(BerError::TooManyElements));
        let mut sequence = vec![0x30, 0x80];
        for _ in 0..=MAX_SET_ELEMENTS {
            sequence.extend_from_slice(&[0x05, 0x00]);
        }
        sequence.extend_from_slice(&[0x00, 0x00]);
        assert!(der(&sequence).is_ok());
    }

    /// #2146 review: a streamed EnvelopedData `encryptedContent [0] IMPLICIT OCTET STRING`
    /// comes in many OCTET STRING pieces; it isn't a SET, so the SET cap doesn't apply.
    #[test]
    fn a_streamed_implicit_octet_string_may_have_many_pieces() -> Result<(), BerError> {
        let pieces = 4 * MAX_SET_ELEMENTS;
        let mut streamed = vec![0xa0, 0x80];
        for i in 0..pieces {
            streamed.extend_from_slice(&[0x04, 0x02, (i >> 8) as u8, i as u8]);
        }
        streamed.extend_from_slice(&[0x00, 0x00]);
        let out = der(&streamed)?;
        // Each piece is kept, so `implicit_octets` can join them.
        assert_eq!(out.len(), 4 + 4 * pieces);
        assert_eq!(&out[..4], &[0xa0, 0x82, 0x40, 0x00]);
        // One piece of another type makes it a set-like element again.
        let mut mixed = streamed.clone();
        let end = mixed.len() - 2;
        mixed.splice(end..end, [0x05, 0x00]);
        assert_eq!(der(&mixed), Err(BerError::TooManyElements));
        Ok(())
    }

    #[test]
    fn a_character_string_may_be_built_from_octet_strings() -> Result<(), BerError> {
        // X.690 §8.23.5: a constructed UTF8String whose pieces are OCTET STRINGs, one of them
        // itself constructed.
        let input = [
            0x2c, 0x80, 0x04, 0x01, b'a', 0x24, 0x80, 0x04, 0x01, b'b', 0x00, 0x00, 0x0c, 0x01,
            b'c', 0x00, 0x00,
        ];
        assert_eq!(der(&input)?, [0x0c, 0x03, b'a', b'b', b'c']);
        // An OCTET STRING may not be built from UTF8String pieces.
        assert_eq!(
            der(&[0x24, 0x80, 0x0c, 0x01, b'a', 0x00, 0x00]),
            Err(BerError::BadString)
        );
        // Nor a BIT STRING from OCTET STRINGs.
        assert_eq!(
            der(&[0x23, 0x80, 0x04, 0x02, 0x00, 0x01, 0x00, 0x00]),
            Err(BerError::BadString)
        );
        Ok(())
    }

    /// A BER keyBag-like value: an indefinite SEQUENCE holding a version, a constructed OCTET
    /// STRING whose pieces join to `KEY` (as a streamed PKCS#8 key would), and a BIT STRING in two
    /// pieces. `cut` drops that many bytes from the end, for the error path.
    fn streamed_key(cut: usize) -> Vec<u8> {
        let mut input = vec![0x30, 0x80, 0x02, 0x01, 0x00, 0x24, 0x80];
        for piece in KEY.chunks(5) {
            input.extend_from_slice(&[0x04, piece.len() as u8]);
            input.extend_from_slice(piece);
        }
        input.extend_from_slice(&[0x00, 0x00, 0x23, 0x80, 0x03, 0x02, 0x00, 0xaa]);
        input.extend_from_slice(&[0x03, 0x02, 0x04, 0xf0, 0x00, 0x00, 0x00, 0x00]);
        input.truncate(input.len() - cut);
        input
    }

    const KEY: &[u8] = b"private-key-bytes-in-the-clear";

    #[test]
    fn every_buffer_is_sized_once_and_wiped() -> Result<(), BerError> {
        // #2147: each buffer is made at its final size (none dropped part-filled, so none grew and
        // left an unwiped copy behind) and every one made is dropped, which wipes it.
        let before = tracking::counts();
        let out = to_der(&streamed_key(0), &Limits::new(1 << 20))?;
        assert!(out.windows(KEY.len()).any(|w| w == KEY));
        assert_eq!(out.len(), out.capacity());
        drop(out);
        let (made, dropped, not_full) = tracking::counts();
        assert!(
            made - before.0 > 5,
            "the input has nested and flattened elements"
        );
        assert_eq!(
            made - before.0,
            dropped - before.1,
            "a buffer was never dropped"
        );
        assert_eq!(
            not_full, before.2,
            "a buffer was dropped before it was filled"
        );
        Ok(())
    }

    #[test]
    fn buffers_are_wiped_when_the_input_is_refused() {
        // #2147: an error part-way through drops (and so wipes) what was already read.
        for cut in [1, 2, 9] {
            let before = tracking::counts();
            assert!(
                to_der(&streamed_key(cut), &Limits::new(1 << 20)).is_err(),
                "cut {cut}"
            );
            let (made, dropped, _) = tracking::counts();
            assert!(made > before.0, "cut {cut}: the key's pieces were read");
            assert_eq!(made - before.0, dropped - before.1, "cut {cut}");
        }
    }

    impl Limits {
        fn with_elements(mut self, n: usize) -> Self {
            self.max_elements = n;
            self
        }
    }
}
